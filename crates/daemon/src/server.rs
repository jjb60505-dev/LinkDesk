//! Dual-channel TLS 1.3 TCP listeners (control signaling + authenticated bulk file streams).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use linkdesk_audio_engine::{
    enumerate_inventory as enumerate_audio_inventory, pcm_i16_peak, set_endpoint_state,
    set_session_state, spawn_capture_stream, spawn_render_stream, AudioChunk, CaptureMode,
    RenderLiveParams,
};
use linkdesk_display_engine::{list_displays, DisplayRole, DisplaySessionStatus};
use linkdesk_kvm_engine::{
    apply_remote_frame, release_capture_at, spawn_clipboard_watcher, ClientEdgeTracker,
    ClipboardGuard,
};
use linkdesk_proto::{
    decode_audio_frame, derive_pairing_code, encode_audio_frame, read_binary_frame,
    read_json_frame, write_binary_frame, write_json_frame, AudioSourceKind, ChannelKind,
    ControlMessage, DataStreamHeader, DataStreamResponse, DisplayInputEvent, KvmFrame, PeerSummary,
    AUDIO_CANONICAL_CHANNELS, AUDIO_CANONICAL_SAMPLE_RATE,
};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::config::TrustedPeer;
use crate::state::{AppState, PendingPairingEntry, PendingPairingView};
use crate::updater::{
    spawn_detached_self_updater, validate_executable_header, MAX_UPDATE_BINARY_BYTES,
};

const STREAM_BUF_SIZE: usize = 256 * 1024;

fn generate_data_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub async fn run_control_server(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: Arc<AppState>,
) -> Result<()> {
    let bind_addr = listener.local_addr()?;
    info!(%bind_addr, "control TLS server listening");

    loop {
        let (tcp, peer_addr) = listener.accept().await?;
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_control_conn(tcp, peer_addr, acceptor, state).await {
                debug!(%peer_addr, %err, "control connection closed");
            }
        });
    }
}

async fn handle_control_conn(
    tcp: TcpStream,
    peer_addr: SocketAddr,
    acceptor: TlsAcceptor,
    state: Arc<AppState>,
) -> Result<()> {
    let mut tls = acceptor.accept(tcp).await?;
    let hello: ControlMessage = read_json_frame(&mut tls).await?;
    let remote_peer: PeerSummary = match hello {
        ControlMessage::Hello {
            channel: ChannelKind::Control,
            peer,
        } => peer,
        ControlMessage::Hello {
            channel: ChannelKind::Kvm,
            peer,
        } => {
            return handle_kvm_server_conn(tls, peer_addr, peer, state).await;
        }
        ControlMessage::Hello {
            channel: ChannelKind::Display,
            peer,
        } => {
            return handle_display_server_conn(tls, peer_addr, peer, state).await;
        }
        other => {
            warn!(%peer_addr, ?other, "unexpected initial control frame");
            return Ok(());
        }
    };

    let local_peer = state.local_peer_summary().await;
    let is_trusted = {
        let cfg = state.config.read().await;
        cfg.trusted_peers
            .get(&remote_peer.device_id.0)
            .map(|p| p.cert_fingerprint == remote_peer.cert_fingerprint)
            .unwrap_or(false)
    };

    write_json_frame(
        &mut tls,
        &ControlMessage::HelloAck {
            peer: local_peer.clone(),
            trusted: is_trusted,
        },
    )
    .await?;

    let mut session_trusted = is_trusted;
    let expected_code =
        derive_pairing_code(&local_peer.cert_fingerprint, &remote_peer.cert_fingerprint);

    loop {
        let msg: ControlMessage = read_json_frame(&mut tls).await?;
        match msg {
            ControlMessage::Ping { seq } => {
                write_json_frame(&mut tls, &ControlMessage::Pong { seq }).await?;
            }
            ControlMessage::PairRequest { pairing_code } => {
                if pairing_code != expected_code {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::PairResponse {
                            accepted: false,
                            reason: Some("6 位配对确认码不匹配".into()),
                            data_secret: None,
                        },
                    )
                    .await?;
                    continue;
                }

                // Queue pairing request for explicit user approval in the UI (60s timeout).
                let (tx, rx) = oneshot::channel::<bool>();
                let device_uuid = remote_peer.device_id.0;
                let view = PendingPairingView {
                    device_id: device_uuid,
                    display_name: remote_peer.display_name.clone(),
                    remote_ip: peer_addr.ip().to_string(),
                    cert_fingerprint: remote_peer.cert_fingerprint.clone(),
                    pairing_code: expected_code.clone(),
                    requested_at: Utc::now(),
                };
                state.pending_pairings.write().await.insert(
                    device_uuid,
                    PendingPairingEntry {
                        view,
                        responder: tx,
                    },
                );
                info!(%peer_addr, device = %remote_peer.display_name, code = %expected_code, "awaiting user pairing confirmation");

                let accepted = matches!(
                    tokio::time::timeout(Duration::from_secs(60), rx).await,
                    Ok(Ok(true))
                );
                state.pending_pairings.write().await.remove(&device_uuid);

                if accepted {
                    let data_secret = generate_data_secret();
                    {
                        let mut cfg = state.config.write().await;
                        cfg.trusted_peers.insert(
                            device_uuid,
                            TrustedPeer {
                                device_id: remote_peer.device_id.clone(),
                                display_name: remote_peer.display_name.clone(),
                                cert_fingerprint: remote_peer.cert_fingerprint.clone(),
                                last_known_ip: Some(peer_addr.ip().to_string()),
                                control_port: remote_peer.control_port,
                                data_port: remote_peer.data_port,
                                data_secret: data_secret.clone(),
                                paired_at: Utc::now(),
                            },
                        );
                    }
                    let _ = state.persist_config().await;
                    session_trusted = true;
                    info!(%peer_addr, device = %remote_peer.display_name, "pairing accepted and persisted");
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::PairResponse {
                            accepted: true,
                            reason: None,
                            data_secret: Some(data_secret),
                        },
                    )
                    .await?;
                } else {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::PairResponse {
                            accepted: false,
                            reason: Some("对端已拒绝或确认超时".into()),
                            data_secret: None,
                        },
                    )
                    .await?;
                }
            }
            ControlMessage::ListShares => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let shares = state.shares.read().await.list_summaries();
                write_json_frame(&mut tls, &ControlMessage::SharesList { shares }).await?;
            }
            ControlMessage::ListDir {
                request_id,
                share_id,
                rel_path,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let res = state.shares.read().await.list_dir(share_id, &rel_path).await;
                match res {
                    Ok(entries) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::DirListing {
                                request_id,
                                share_id,
                                rel_path,
                                entries,
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::SearchFiles {
                request_id,
                share_id,
                query,
                max_results,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let reg = state.shares.read().await.clone();
                let q_clone = query.clone();
                let res = tokio::task::spawn_blocking(move || {
                    reg.search_files(share_id, &q_clone, max_results as usize)
                })
                .await;
                match res {
                    Ok(Ok(entries)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::SearchResults {
                                request_id,
                                share_id,
                                query,
                                entries,
                            },
                        )
                        .await?;
                    }
                    Ok(Err(err)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "internal".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::CreateDir {
                request_id,
                share_id,
                rel_path,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let res = state
                    .shares
                    .read()
                    .await
                    .create_dir(share_id, &rel_path)
                    .await;
                match res {
                    Ok(()) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::RenameEntry {
                request_id,
                share_id,
                from_rel_path,
                to_rel_path,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let res = state
                    .shares
                    .read()
                    .await
                    .rename_entry(share_id, &from_rel_path, &to_rel_path)
                    .await;
                match res {
                    Ok(()) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::DeleteEntry {
                request_id,
                share_id,
                rel_path,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let res = state
                    .shares
                    .read()
                    .await
                    .delete_entry(share_id, &rel_path)
                    .await;
                match res {
                    Ok(()) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::PushClipboard { text } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                if text.len() > 2 * 1024 * 1024 {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "too_large".into(),
                            message: "clipboard payload exceeds 2 MiB".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                state
                    .record_clipboard_text(&text, "received", &remote_peer.display_name)
                    .await;
                let text_owned = text.clone();
                let set_res = tokio::task::spawn_blocking(move || {
                    let guard = ClipboardGuard::new();
                    let h = linkdesk_kvm_engine::hash_clipboard_text(&text_owned);
                    guard.set_text_from_remote(&text_owned, &h)
                })
                .await;
                match set_res {
                    Ok(Ok(())) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::ActionOk {
                                request_id: Uuid::new_v4(),
                            },
                        )
                        .await?;
                    }
                    Ok(Err(err)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: None,
                                code: "clipboard_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: None,
                                code: "clipboard_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::QueryNetworkShare => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let ns = state.probe_netshare(false).await;
                write_json_frame(
                    &mut tls,
                    &ControlMessage::NetworkShareNotice {
                        active: ns.ics_active,
                        gateway_ip: if ns.ics_active {
                            Some(ns.gateway_ip)
                        } else {
                            None
                        },
                        uplink_name: if ns.ics_active {
                            ns.public_adapter
                        } else {
                            None
                        },
                    },
                )
                .await?;
            }
            ControlMessage::NetworkShareNotice {
                active,
                gateway_ip,
                uplink_name,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let peer_uuid = remote_peer.device_id.0;
                if active {
                    let gw = gateway_ip.unwrap_or_else(|| peer_addr.ip().to_string());
                    state.peer_netshare_offers.write().await.insert(
                        peer_uuid,
                        crate::netshare::PeerNetShareOffer {
                            peer_id: peer_uuid,
                            peer_name: remote_peer.display_name.clone(),
                            active: true,
                            gateway_ip: gw,
                            uplink_name,
                            updated_at: Utc::now(),
                        },
                    );
                } else {
                    state.peer_netshare_offers.write().await.remove(&peer_uuid);
                }
                write_json_frame(
                    &mut tls,
                    &ControlMessage::ActionOk {
                        request_id: Uuid::new_v4(),
                    },
                )
                .await?;
            }
            ControlMessage::QueryHardwareStats => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let (hostname, agent_cfg) = {
                    let cfg = state.config.read().await;
                    (cfg.display_name.clone(), cfg.agent_compute.clone())
                };
                let running_count = state.remote_tasks.running_count().await;
                let stats = tokio::task::spawn_blocking(move || {
                    crate::compute::sample_local_hardware_stats(hostname, &agent_cfg, running_count)
                })
                .await?;
                write_json_frame(&mut tls, &ControlMessage::HardwareStats { stats }).await?;
            }
            ControlMessage::ReadShareFileText {
                request_id,
                share_id,
                rel_path,
                max_bytes,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let cap = (max_bytes as usize).clamp(1024, 512 * 1024);
                let resolved = state
                    .shares
                    .read()
                    .await
                    .resolve_for_download(share_id, &rel_path);
                match resolved {
                    Ok((abs_path, total_bytes, _)) => match tokio::fs::File::open(&abs_path).await {
                        Ok(mut f) => {
                            let to_read = (total_bytes as usize).min(cap);
                            let mut buf = vec![0u8; to_read];
                            let mut read_n = 0;
                            while read_n < to_read {
                                let n = f.read(&mut buf[read_n..]).await?;
                                if n == 0 {
                                    break;
                                }
                                read_n += n;
                            }
                            buf.truncate(read_n);
                            let content = String::from_utf8_lossy(&buf).to_string();
                            write_json_frame(
                                &mut tls,
                                &ControlMessage::ShareFileText {
                                    request_id,
                                    rel_path,
                                    content,
                                    total_bytes,
                                    truncated: total_bytes > read_n as u64,
                                },
                            )
                            .await?;
                        }
                        Err(err) => {
                            write_json_frame(
                                &mut tls,
                                &ControlMessage::Error {
                                    request_id: Some(request_id),
                                    code: "fs_error".into(),
                                    message: err.to_string(),
                                },
                            )
                            .await?;
                        }
                    },
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::WriteShareFileText {
                request_id,
                share_id,
                rel_path,
                content,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let agent_cfg = state.config.read().await.agent_compute.clone();
                if !agent_cfg.enabled || !agent_cfg.allow_file_write {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "agent_disabled".into(),
                            message: "主机未开启 Agent 协作或未允许文件写入，请在主机 LinkDesk「算力」页开启".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                if !agent_cfg.is_share_allowed(share_id) {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "share_denied".into(),
                            message: "该共享目录不在主机 Agent 白名单中".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                if content.len() > 2 * 1024 * 1024 {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "too_large".into(),
                            message: "文本写入大小不能超过 2 MiB，大文件请使用同步或文件上传".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let resolved = state
                    .shares
                    .read()
                    .await
                    .resolve_for_upload_with_parents(share_id, &rel_path);
                match resolved {
                    Ok(target_path) => match tokio::fs::write(&target_path, content.as_bytes()).await
                    {
                        Ok(()) => {
                            write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                                .await?;
                        }
                        Err(err) => {
                            write_json_frame(
                                &mut tls,
                                &ControlMessage::Error {
                                    request_id: Some(request_id),
                                    code: "fs_error".into(),
                                    message: err.to_string(),
                                },
                            )
                            .await?;
                        }
                    },
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "fs_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::StartRemoteCommand {
                request_id,
                share_id,
                rel_cwd,
                command,
                timeout_secs,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let agent_cfg = state.config.read().await.agent_compute.clone();
                if !agent_cfg.enabled || !agent_cfg.allow_commands {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "agent_disabled".into(),
                            message: "主机未开启 Agent 协作或未允许受控命令执行，请在主机 LinkDesk「算力」页开启".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                if !agent_cfg.is_share_allowed(share_id) {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "share_denied".into(),
                            message: "该共享目录不在主机 Agent 执行白名单中".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let (share_label, abs_cwd_res) = {
                    let shares = state.shares.read().await;
                    let label = shares
                        .list_summaries()
                        .into_iter()
                        .find(|s| s.share_id == share_id)
                        .map(|s| s.label)
                        .unwrap_or_else(|| share_id.to_string());
                    let resolved = shares
                        .resolve_existing(share_id, &rel_cwd)
                        .map(|(p, _)| p);
                    (label, resolved)
                };
                match abs_cwd_res {
                    Ok(abs_cwd) => {
                        if agent_cfg.require_approval_for_high_risk && !agent_cfg.has_active_lease()
                        {
                            if let Some(risk_reason) =
                                crate::compute::classify_high_risk_command(&command)
                            {
                                let decision = state
                                    .approvals
                                    .request_approval(
                                        remote_peer.display_name.clone(),
                                        "command",
                                        command.clone(),
                                        risk_reason.to_string(),
                                        agent_cfg.approval_timeout_secs,
                                    )
                                    .await;
                                match decision {
                                    crate::compute::ApprovalDecision::AllowOnce => {}
                                    crate::compute::ApprovalDecision::AllowWithLease {
                                        minutes,
                                        include_gui,
                                    } => {
                                        let mins = minutes.clamp(1, 240);
                                        let exp = Utc::now() + chrono::Duration::minutes(mins as i64);
                                        {
                                            let mut cfg = state.config.write().await;
                                            cfg.agent_compute.lease_expires_at = Some(exp);
                                            if include_gui {
                                                cfg.agent_compute.lease_includes_gui = true;
                                            }
                                        }
                                        let _ = state.persist_config().await;
                                        state
                                            .remote_tasks
                                            .record_instant_audit(
                                                remote_peer.display_name.clone(),
                                                "限时授权",
                                                format!(
                                                    "[LeaseGranted] 临时放行 {mins} 分钟 (include_gui={include_gui})"
                                                ),
                                                format!("Expires at {}", exp.to_rfc3339()),
                                            )
                                            .await;
                                    }
                                    crate::compute::ApprovalDecision::Deny => {
                                        state
                                            .remote_tasks
                                            .record_instant_audit(
                                                remote_peer.display_name.clone(),
                                                "高危拦截",
                                                format!("[ApprovalDenied] {command}"),
                                                format!("Rejected or timed out ({risk_reason})"),
                                            )
                                            .await;
                                        write_json_frame(
                                            &mut tls,
                                            &ControlMessage::Error {
                                                request_id: Some(request_id),
                                                code: "approval_denied".into(),
                                                message: format!(
                                                    "高危命令被主机拒绝或审批超时（风险项：{risk_reason}）"
                                                ),
                                            },
                                        )
                                        .await?;
                                        continue;
                                    }
                                }
                            }
                        }
                        let effective_timeout = if timeout_secs == 0 {
                            agent_cfg.default_timeout_secs
                        } else {
                            timeout_secs
                        };
                        match state
                            .remote_tasks
                            .spawn_command(
                                remote_peer.display_name.clone(),
                                share_id,
                                share_label,
                                rel_cwd,
                                abs_cwd,
                                command,
                                effective_timeout,
                                agent_cfg.max_concurrent_tasks,
                                agent_cfg.queue_excess_tasks,
                            )
                            .await
                        {
                            Ok(task) => {
                                info!(
                                    requester = %remote_peer.display_name,
                                    task_id = %task.task_id,
                                    command = %task.command,
                                    "started remote agent command"
                                );
                                write_json_frame(
                                    &mut tls,
                                    &ControlMessage::RemoteCommandStarted { request_id, task },
                                )
                                .await?;
                            }
                            Err(err) => {
                                write_json_frame(
                                    &mut tls,
                                    &ControlMessage::Error {
                                        request_id: Some(request_id),
                                        code: "exec_error".into(),
                                        message: err.to_string(),
                                    },
                                )
                                .await?;
                            }
                        }
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "invalid_cwd".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::QueryRemoteTasks => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let tasks = state.remote_tasks.list_summaries().await;
                write_json_frame(&mut tls, &ControlMessage::RemoteTasksList { tasks }).await?;
            }
            ControlMessage::GetRemoteTaskLogs {
                request_id,
                task_id,
                tail_bytes,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match state
                    .remote_tasks
                    .get_logs(task_id, tail_bytes as usize)
                    .await
                {
                    Some(logs) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::RemoteTaskLogs { request_id, logs },
                        )
                        .await?;
                    }
                    None => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "not_found".into(),
                                message: format!("未找到远程任务 {task_id}"),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::KillRemoteTask {
                request_id,
                task_id,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match state.remote_tasks.kill_task(task_id).await {
                    Ok(()) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "kill_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::QueryManagedServices => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let configs = state.config.read().await.agent_compute.services.clone();
                let services = state.managed_services.list_views(&configs).await;
                write_json_frame(
                    &mut tls,
                    &ControlMessage::ManagedServicesList { services },
                )
                .await?;
            }
            ControlMessage::StartManagedService {
                request_id,
                service_id,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let agent_cfg = state.config.read().await.agent_compute.clone();
                if !agent_cfg.enabled || !agent_cfg.allow_commands {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "agent_disabled".into(),
                            message: "对端未开启 Agent 算力协作或未允许启动托管服务".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let Some(svc_cfg) = agent_cfg
                    .services
                    .iter()
                    .find(|s| s.service_id == service_id)
                    .cloned()
                else {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "not_found".into(),
                            message: format!("未找到托管服务 {service_id}"),
                        },
                    )
                    .await?;
                    continue;
                };
                match state
                    .managed_services
                    .start_service_with_preemption(&svc_cfg, &agent_cfg.services)
                    .await
                {
                    Ok((service, preempted)) => {
                        state
                            .managed_services
                            .touch_service_activity(svc_cfg.service_id, svc_cfg.port)
                            .await;
                        if !preempted.is_empty() {
                            state
                                .remote_tasks
                                .record_instant_audit(
                                    remote_peer.display_name.clone(),
                                    "显存让位",
                                    format!(
                                        "[GpuPreempt] 启动 {} 前已自动释放: {}",
                                        svc_cfg.name,
                                        preempted.join(", ")
                                    ),
                                    format!("Preempted exclusive GPU services: {}", preempted.join(", ")),
                                )
                                .await;
                        }
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::ManagedServiceActionResult {
                                request_id,
                                service,
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "service_start_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::StopManagedService {
                request_id,
                service_id,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let agent_cfg = state.config.read().await.agent_compute.clone();
                if !agent_cfg.enabled || !agent_cfg.allow_commands {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "agent_disabled".into(),
                            message: "对端未开启 Agent 算力协作或未允许管理托管服务".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let Some(svc_cfg) = agent_cfg
                    .services
                    .iter()
                    .find(|s| s.service_id == service_id)
                    .cloned()
                else {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "not_found".into(),
                            message: format!("未找到托管服务 {service_id}"),
                        },
                    )
                    .await?;
                    continue;
                };
                match state.managed_services.stop_service(&svc_cfg).await {
                    Ok(service) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::ManagedServiceActionResult {
                                request_id,
                                service,
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "service_stop_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::GetManagedServiceLogs {
                request_id,
                service_id,
                tail_bytes,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let svc_opt = state
                    .config
                    .read()
                    .await
                    .agent_compute
                    .services
                    .iter()
                    .find(|s| s.service_id == service_id)
                    .cloned();
                match svc_opt {
                    Some(svc_cfg) => {
                        let logs = state
                            .managed_services
                            .get_logs(&svc_cfg, tail_bytes as usize)
                            .await;
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::ManagedServiceLogs { request_id, logs },
                        )
                        .await?;
                    }
                    None => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "not_found".into(),
                                message: format!("未找到托管服务 {service_id}"),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::CapturePeerScreen {
                request_id,
                monitor_index,
                max_width,
            } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let agent_cfg = state.config.read().await.agent_compute.clone();
                if !agent_cfg.effective_gui_control_allowed() {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "gui_disabled".into(),
                            message: "对端未开启高权限 GUI 视觉截屏与键鼠操控（需在对端「算力」页手动勾选授权或开启限时授权）".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match crate::gui::capture_host_screenshot(monitor_index, max_width).await {
                    Ok(screenshot) => {
                        state
                            .remote_tasks
                            .record_instant_audit(
                                remote_peer.display_name.clone(),
                                "GUI 视觉",
                                format!(
                                    "[GUI] screenshot(monitor={}, {}x{})",
                                    screenshot.monitor_index, screenshot.width, screenshot.height
                                ),
                                format!(
                                    "Captured monitor {} ({}) {}x{} (native {}x{})",
                                    screenshot.monitor_index,
                                    screenshot.monitor_name,
                                    screenshot.width,
                                    screenshot.height,
                                    screenshot.native_width,
                                    screenshot.native_height
                                ),
                            )
                            .await;
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::PeerScreenCaptured {
                                request_id,
                                screenshot,
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "gui_capture_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::ExecutePeerGuiAction { request_id, action } => {
                if !session_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let agent_cfg = state.config.read().await.agent_compute.clone();
                if !agent_cfg.effective_gui_control_allowed() {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "gui_disabled".into(),
                            message: "对端未开启高权限 GUI 视觉截屏与键鼠操控（需在对端「算力」页手动勾选授权或开启限时授权）".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match crate::gui::execute_host_gui_action(action).await {
                    Ok(desc) => {
                        info!(requester = %remote_peer.display_name, %desc, "executed remote agent GUI action");
                        state
                            .remote_tasks
                            .record_instant_audit(
                                remote_peer.display_name.clone(),
                                "GUI 操控",
                                desc.clone(),
                                format!("Executed {desc}"),
                            )
                            .await;
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "gui_action_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::QueryAudioInventory => {
                if !is_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let (hostname, allow_audio) = {
                    let cfg = state.config.read().await;
                    (cfg.display_name.clone(), cfg.audio.allow_peer_audio)
                };
                if !allow_audio {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "audio_disabled".into(),
                            message: "对端已关闭跨机音频路由共享（可在「音频路由」页重新开启）".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match tokio::task::spawn_blocking(move || enumerate_audio_inventory(&hostname))
                    .await
                {
                    Ok(Ok(inventory)) => {
                        write_json_frame(&mut tls, &ControlMessage::AudioInventory { inventory })
                            .await?;
                    }
                    Ok(Err(err)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: None,
                                code: "audio_inventory_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: None,
                                code: "audio_inventory_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::SetAudioEndpointState {
                request_id,
                device_id,
                volume,
                muted,
            } => {
                if !is_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                if !state.config.read().await.audio.allow_peer_audio {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "audio_disabled".into(),
                            message: "对端已关闭跨机音频控制".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match tokio::task::spawn_blocking(move || {
                    set_endpoint_state(&device_id, volume, muted)
                })
                .await
                {
                    Ok(Ok(())) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Ok(Err(err)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "audio_control_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "audio_control_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::SetAudioSessionState {
                request_id,
                pid,
                volume,
                muted,
            } => {
                if !is_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                if !state.config.read().await.audio.allow_peer_audio {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "audio_disabled".into(),
                            message: "对端已关闭跨机音频控制".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match tokio::task::spawn_blocking(move || set_session_state(pid, volume, muted))
                    .await
                {
                    Ok(Ok(())) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Ok(Err(err)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "audio_control_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "audio_control_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::QueryScreenControl => {
                if !is_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: None,
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let screen_state = state.local_screen_control_state().await;
                write_json_frame(
                    &mut tls,
                    &ControlMessage::ScreenControlStatus {
                        state: screen_state,
                    },
                )
                .await?;
            }
            ControlMessage::ApplyScreenControl { request_id, patch } => {
                if !is_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                match state.apply_local_screen_control(patch).await {
                    Ok(screen_state) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::ScreenControlStatus {
                                state: screen_state,
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "screen_control_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            ControlMessage::ExecuteQuickScreenAction { request_id, action } => {
                if !is_trusted {
                    write_json_frame(
                        &mut tls,
                        &ControlMessage::Error {
                            request_id: Some(request_id),
                            code: "untrusted".into(),
                            message: "peer is not paired yet".into(),
                        },
                    )
                    .await?;
                    continue;
                }
                let mgr = state.screen_ctrl.clone();
                match tokio::task::spawn_blocking(move || mgr.execute_quick_action(action)).await {
                    Ok(Ok(())) => {
                        write_json_frame(&mut tls, &ControlMessage::ActionOk { request_id })
                            .await?;
                    }
                    Ok(Err(err)) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "screen_action_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_json_frame(
                            &mut tls,
                            &ControlMessage::Error {
                                request_id: Some(request_id),
                                code: "screen_action_error".into(),
                                message: err.to_string(),
                            },
                        )
                        .await?;
                    }
                }
            }
            other => {
                debug!(%peer_addr, ?other, "ignoring unhandled control frame");
            }
        }
    }
}

pub async fn run_data_server(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: Arc<AppState>,
) -> Result<()> {
    let bind_addr = listener.local_addr()?;
    info!(%bind_addr, "bulk data TLS server listening");

    loop {
        let (tcp, peer_addr) = listener.accept().await?;
        let acceptor = acceptor.clone();
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_data_conn(tcp, peer_addr, acceptor, state).await {
                debug!(%peer_addr, %err, "data connection closed");
            }
        });
    }
}

async fn verify_data_auth(state: &AppState, sender_device_id: Uuid, auth_token: &str) -> bool {
    if auth_token.is_empty() {
        return false;
    }
    let cfg = state.config.read().await;
    cfg.trusted_peers
        .get(&sender_device_id)
        .map(|p| !p.data_secret.is_empty() && p.data_secret == auth_token)
        .unwrap_or(false)
}

async fn handle_kvm_server_conn(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    peer_addr: SocketAddr,
    remote_peer: PeerSummary,
    state: Arc<AppState>,
) -> Result<()> {
    let auth_msg: ControlMessage = read_json_frame(&mut tls).await?;
    let (sender_id, token) = match auth_msg {
        ControlMessage::KvmAuth {
            sender_device_id,
            auth_token,
        } => (sender_device_id, auth_token),
        _ => {
            write_json_frame(
                &mut tls,
                &ControlMessage::KvmAuthAck {
                    accepted: false,
                    reason: Some("expected KvmAuth frame".into()),
                },
            )
            .await?;
            return Ok(());
        }
    };

    if sender_id != remote_peer.device_id.0 || !verify_data_auth(&state, sender_id, &token).await {
        write_json_frame(
            &mut tls,
            &ControlMessage::KvmAuthAck {
                accepted: false,
                reason: Some("invalid pair secret".into()),
            },
        )
        .await?;
        return Ok(());
    }

    write_json_frame(
        &mut tls,
        &ControlMessage::KvmAuthAck {
            accepted: true,
            reason: None,
        },
    )
    .await?;

    info!(%peer_addr, peer = %remote_peer.display_name, "KVM session accepted (client mode)");
    {
        let mut st = state.kvm_status.write().await;
        st.active = true;
        st.connected_peer_id = Some(sender_id);
        st.active_target = Some(format!("被控自 {}", remote_peer.display_name));
        st.last_error = None;
    }

    let (mut reader, mut writer) = tokio::io::split(tls);
    let (tx, mut rx) = mpsc::unbounded_channel::<KvmFrame>();
    let running = Arc::new(AtomicBool::new(true));
    let cb_guard = Arc::new(ClipboardGuard::new());
    let (sync_text, sync_images) = {
        let kvm = &state.config.read().await.kvm;
        (kvm.sync_clipboard_text, kvm.sync_clipboard_images)
    };
    let cb_task = if sync_text || sync_images {
        Some(spawn_clipboard_watcher(
            tx.clone(),
            cb_guard.clone(),
            running.clone(),
            sync_text,
            sync_images,
        ))
    } else {
        None
    };

    let state_write = state.clone();
    let peer_name_write = remote_peer.display_name.clone();
    let write_task = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            match &frame {
                KvmFrame::ClipboardText { text, .. } => {
                    state_write
                        .record_clipboard_text(text, "sent", &peer_name_write)
                        .await;
                }
                KvmFrame::ClipboardImage {
                    width,
                    height,
                    png_base64,
                    ..
                } => {
                    state_write
                        .record_clipboard_image(
                            *width,
                            *height,
                            png_base64.clone(),
                            "sent",
                            &peer_name_write,
                        )
                        .await;
                }
                _ => {}
            }
            if write_json_frame(&mut writer, &frame).await.is_err() {
                break;
            }
        }
    });

    let mut edge_tracker = ClientEdgeTracker::new();
    while let Ok(frame) = read_json_frame::<_, KvmFrame>(&mut reader).await {
        match &frame {
            KvmFrame::ClipboardText { text, hash } => {
                if sync_text {
                    state
                        .record_clipboard_text(text, "received", &remote_peer.display_name)
                        .await;
                    if let Err(err) = cb_guard.set_text_from_remote(text, hash) {
                        debug!(%err, "failed applying remote clipboard text");
                    }
                }
            }
            KvmFrame::ClipboardImage {
                width,
                height,
                png_base64,
                hash,
            } => {
                if sync_images {
                    state
                        .record_clipboard_image(
                            *width,
                            *height,
                            png_base64.clone(),
                            "received",
                            &remote_peer.display_name,
                        )
                        .await;
                    let guard = cb_guard.clone();
                    let data = png_base64.clone();
                    let h = hash.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Err(err) = guard.set_image_from_remote(&data, &h) {
                            debug!(%err, "failed applying remote clipboard image");
                        }
                    });
                }
            }
            KvmFrame::Ping { seq } => {
                let _ = tx.send(KvmFrame::Pong { seq: *seq });
            }
            KvmFrame::Leave { normalized_pos } => {
                let _ = apply_remote_frame(&frame, &mut edge_tracker);
                release_capture_at(*normalized_pos);
            }
            _ => {
                if let Some(reply_leave) = apply_remote_frame(&frame, &mut edge_tracker) {
                    let _ = tx.send(reply_leave);
                }
            }
        }
    }

    running.store(false, Ordering::Relaxed);
    if let Some(t) = cb_task {
        t.abort();
    }
    write_task.abort();
    let _ = apply_remote_frame(&KvmFrame::ReleaseAllModifiers, &mut edge_tracker);
    {
        let mut st = state.kvm_status.write().await;
        st.active = false;
        st.capturing_remote = false;
        st.connected_peer_id = None;
        st.active_target = None;
    }
    info!(%peer_addr, "KVM session closed; modifiers released");
    Ok(())
}

async fn handle_display_server_conn(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    peer_addr: SocketAddr,
    remote_peer: PeerSummary,
    state: Arc<AppState>,
) -> Result<()> {
    let auth_msg: ControlMessage = read_json_frame(&mut tls).await?;
    let (sender_id, token, width, height, fps, monitor_name, allow_reverse_input) = match auth_msg {
        ControlMessage::DisplayAuth {
            sender_device_id,
            auth_token,
            width,
            height,
            fps,
            monitor_name,
            allow_reverse_input,
        } => (
            sender_device_id,
            auth_token,
            width,
            height,
            fps,
            monitor_name,
            allow_reverse_input,
        ),
        _ => {
            write_json_frame(
                &mut tls,
                &ControlMessage::DisplayAuthAck {
                    accepted: false,
                    reason: Some("expected DisplayAuth frame".into()),
                    receiver_width: None,
                    receiver_height: None,
                },
            )
            .await?;
            return Ok(());
        }
    };

    if sender_id != remote_peer.device_id.0 || !verify_data_auth(&state, sender_id, &token).await {
        write_json_frame(
            &mut tls,
            &ControlMessage::DisplayAuthAck {
                accepted: false,
                reason: Some("invalid pair secret".into()),
                receiver_width: None,
                receiver_height: None,
            },
        )
        .await?;
        return Ok(());
    }

    // Cancel any existing display session before activating this incoming stream.
    if let Some(prev_tx) = state.display_shutdown.write().await.take() {
        let _ = prev_tx.send(true);
    }

    let primary = list_displays().into_iter().find(|d| d.is_primary);
    let receiver_width = primary.as_ref().map(|d| d.width as u16);
    let receiver_height = primary.as_ref().map(|d| d.height as u16);
    write_json_frame(
        &mut tls,
        &ControlMessage::DisplayAuthAck {
            accepted: true,
            reason: None,
            receiver_width,
            receiver_height,
        },
    )
    .await?;

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    *state.display_shutdown.write().await = Some(shutdown_tx);
    let (mut reader, mut writer) = tokio::io::split(tls);
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<DisplayInputEvent>();
    *state.display_input_tx.write().await = Some(input_tx);

    {
        let mut st = state.display_status.write().await;
        st.active = true;
        st.role = DisplayRole::Viewer;
        st.peer_id = Some(sender_id);
        st.peer_name = Some(remote_peer.display_name.clone());
        st.monitor_id = Some(monitor_name);
        st.width = width;
        st.height = height;
        st.target_fps = fps;
        st.actual_fps = 0.0;
        st.bandwidth_bps = 0;
        st.raw_bandwidth_bps = 0;
        st.dirty_tiles_per_sec = 0;
        st.frames_skipped_idle = 0;
        st.receiver_width = receiver_width;
        st.receiver_height = receiver_height;
        st.allow_reverse_input = allow_reverse_input;
        st.resolution_matched = receiver_width == Some(width) && receiver_height == Some(height);
        st.last_error = None;
    }

    let input_writer_task = tokio::spawn(async move {
        while let Some(ev) = input_rx.recv().await {
            if write_json_frame(&mut writer, &ev).await.is_err() {
                break;
            }
        }
    });

    info!(
        %peer_addr,
        peer = %remote_peer.display_name,
        width,
        height,
        fps,
        allow_reverse_input,
        "extended display stream accepted (viewer mode)"
    );

    let mut stat_window = std::time::Instant::now();
    let mut frames_in_window: u32 = 0;
    let mut bytes_in_window: u64 = 0;
    let mut raw_bytes_in_window: u64 = 0;
    let mut tiles_in_window: u32 = 0;

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            pkt = read_binary_frame(&mut reader) => {
                let compressed = match pkt {
                    Ok(buf) => buf,
                    Err(err) => {
                        debug!(%peer_addr, %err, "extended display stream ended");
                        break;
                    }
                };
                bytes_in_window += compressed.len() as u64;
                let decoded_res = {
                    let mut dec = state.display_decoder.lock().unwrap();
                    dec.apply_compressed(&compressed)
                };
                match decoded_res {
                    Ok(raw_ldd1) => {
                        frames_in_window += 1;
                        raw_bytes_in_window += raw_ldd1.len() as u64;
                        if raw_ldd1.len() >= 14 {
                            let tc = u16::from_le_bytes([raw_ldd1[12], raw_ldd1[13]]) as u32;
                            tiles_in_window = tiles_in_window.saturating_add(tc);
                        }
                        let _ = state.display_frame_tx.send(Arc::new(raw_ldd1));
                    }
                    Err(err) => {
                        warn!(%peer_addr, %err, "failed to decode extended display frame");
                    }
                }

                let elapsed = stat_window.elapsed().as_secs_f32();
                if elapsed >= 1.0 {
                    let actual_fps = frames_in_window as f32 / elapsed;
                    let bps = (bytes_in_window as f32 / elapsed) as u64;
                    let raw_bps = (raw_bytes_in_window as f32 / elapsed) as u64;
                    let tiles_ps = (tiles_in_window as f32 / elapsed) as u32;
                    let (dw, dh) = {
                        let dec = state.display_decoder.lock().unwrap();
                        dec.dimensions()
                    };
                    let mut st = state.display_status.write().await;
                    if st.active && st.role == DisplayRole::Viewer {
                        st.actual_fps = actual_fps;
                        st.bandwidth_bps = bps;
                        st.raw_bandwidth_bps = raw_bps;
                        st.dirty_tiles_per_sec = tiles_ps;
                        if dw > 0 && dh > 0 {
                            st.width = dw;
                            st.height = dh;
                            st.resolution_matched =
                                st.receiver_width == Some(dw) && st.receiver_height == Some(dh);
                        }
                    }
                    stat_window = std::time::Instant::now();
                    frames_in_window = 0;
                    bytes_in_window = 0;
                    raw_bytes_in_window = 0;
                    tiles_in_window = 0;
                }
            }
        }
    }

    input_writer_task.abort();
    *state.display_input_tx.write().await = None;
    {
        let mut st = state.display_status.write().await;
        if st.role == DisplayRole::Viewer && st.peer_id == Some(sender_id) {
            *st = DisplaySessionStatus::default();
        }
    }
    info!(%peer_addr, "extended display viewer session closed");
    Ok(())
}

async fn handle_data_conn(
    tcp: TcpStream,
    peer_addr: SocketAddr,
    acceptor: TlsAcceptor,
    state: Arc<AppState>,
) -> Result<()> {
    let mut tls = acceptor.accept(tcp).await?;
    let header: DataStreamHeader = read_json_frame(&mut tls).await?;

    match header {
        DataStreamHeader::Download {
            sender_device_id,
            auth_token,
            share_id,
            rel_path,
            offset,
            max_bytes,
            ..
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer data secret".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let resolved = state
                .shares
                .read()
                .await
                .resolve_for_download(share_id, &rel_path);
            let (path, total_size, mime_hint) = match resolved {
                Ok(v) => v,
                Err(err) => {
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::Error {
                            code: "fs_error".into(),
                            message: err.to_string(),
                        },
                    )
                    .await?;
                    return Ok(());
                }
            };

            if offset > total_size {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "invalid_offset".into(),
                        message: "offset exceeds file size".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let remaining = total_size - offset;
            let stream_len = max_bytes.map(|m| m.min(remaining)).unwrap_or(remaining);
            write_json_frame(
                &mut tls,
                &DataStreamResponse::DownloadReady {
                    total_size,
                    offset,
                    stream_len,
                    mime_hint,
                },
            )
            .await?;

            let mut file = tokio::fs::File::open(&path).await?;
            if offset > 0 {
                file.seek(SeekFrom::Start(offset)).await?;
            }

            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let mut left = stream_len;
            while left > 0 {
                let to_read = (left as usize).min(buf.len());
                let n = file.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    break;
                }
                tls.write_all(&buf[..n]).await?;
                left -= n as u64;
                state.pace_bulk_transfer(n as u64).await;
            }
            tls.flush().await?;
            debug!(%peer_addr, stream_len, "download stream finished");
        }
        DataStreamHeader::Upload {
            sender_device_id,
            auth_token,
            share_id,
            rel_path,
            total_size,
            overwrite,
            ..
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer data secret".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let target_path = match state
                .shares
                .read()
                .await
                .resolve_for_upload_with_parents(share_id, &rel_path)
            {
                Ok(p) => p,
                Err(err) => {
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::Error {
                            code: "fs_error".into(),
                            message: err.to_string(),
                        },
                    )
                    .await?;
                    return Ok(());
                }
            };

            if target_path.exists() && !overwrite {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "exists".into(),
                        message: "target file already exists".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let part_name = format!(".linkdesk-{}.part", Uuid::new_v4());
            let part_path = target_path
                .parent()
                .map(|p| p.join(&part_name))
                .unwrap_or_else(|| target_path.with_extension("part"));

            let mut file = tokio::fs::File::create(&part_path).await?;
            write_json_frame(&mut tls, &DataStreamResponse::UploadReady).await?;

            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let mut received: u64 = 0;

            let stream_result: Result<()> = async {
                while received < total_size {
                    let to_read = ((total_size - received) as usize).min(buf.len());
                    let n = tls.read(&mut buf[..to_read]).await?;
                    if n == 0 {
                        anyhow::bail!("unexpected EOF during upload ({received}/{total_size})");
                    }
                    hasher.update(&buf[..n]);
                    file.write_all(&buf[..n]).await?;
                    received += n as u64;
                }
                file.flush().await?;
                Ok(())
            }
            .await;

            if let Err(err) = stream_result {
                let _ = tokio::fs::remove_file(&part_path).await;
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "stream_error".into(),
                        message: err.to_string(),
                    },
                )
                .await?;
                return Ok(());
            }

            drop(file);
            if target_path.exists() && overwrite {
                let _ = tokio::fs::remove_file(&target_path).await;
            }
            tokio::fs::rename(&part_path, &target_path).await?;
            let sha256 = hex::encode(hasher.finalize());
            info!(%peer_addr, bytes = received, %sha256, "upload completed");
            write_json_frame(
                &mut tls,
                &DataStreamResponse::Completed {
                    bytes_transferred: received,
                    sha256,
                },
            )
            .await?;
        }
        DataStreamHeader::Benchmark {
            sender_device_id,
            auth_token,
            bytes,
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer data secret".into(),
                    },
                )
                .await?;
                return Ok(());
            }
            let capped = bytes.clamp(1024 * 1024, 128 * 1024 * 1024);
            write_json_frame(&mut tls, &DataStreamResponse::BenchmarkReady { bytes: capped })
                .await?;
            let chunk = vec![0x5Au8; STREAM_BUF_SIZE];
            let mut left = capped;
            while left > 0 {
                let n = (left as usize).min(chunk.len());
                tls.write_all(&chunk[..n]).await?;
                left -= n as u64;
            }
            tls.flush().await?;
        }
        DataStreamHeader::TunnelOpen {
            sender_device_id,
            auth_token,
            target_port,
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer data secret".into(),
                    },
                )
                .await?;
                return Ok(());
            }
            let (agent_cfg, control_port, data_port) = {
                let cfg = state.config.read().await;
                (cfg.agent_compute.clone(), cfg.control_port, cfg.data_port)
            };
            let forbidden = [state.ipc_port, control_port, data_port];
            if !agent_cfg.is_tunnel_port_allowed(target_port, &forbidden) {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "tunnel_denied".into(),
                        message: format!(
                            "主机未授权转发端口 {target_port}（请在主机 LinkDesk「算力」页开启 Agent 协作并允许该端口）"
                        ),
                    },
                )
                .await?;
                return Ok(());
            }
            match tokio::net::TcpStream::connect(("127.0.0.1", target_port)).await {
                Ok(mut target) => {
                    let _ = target.set_nodelay(true);
                    state.managed_services.mark_port_conn_open(target_port).await;
                    write_json_frame(&mut tls, &DataStreamResponse::TunnelReady).await?;
                    let _ = tokio::io::copy_bidirectional(&mut tls, &mut target).await;
                    state.managed_services.mark_port_conn_close(target_port).await;
                }
                Err(err) => {
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::Error {
                            code: "connect_failed".into(),
                            message: format!("主机本地端口 127.0.0.1:{target_port} 未监听或连接失败: {err}"),
                        },
                    )
                    .await?;
                }
            }
        }
        DataStreamHeader::PushPeerUpdate {
            sender_device_id,
            auth_token,
            app_version,
            build_fingerprint,
            daemon_size,
            daemon_sha256,
            desktop_size,
            desktop_sha256,
            dry_run,
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer data secret".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let (allow_updates, sender_name) = {
                let cfg = state.config.read().await;
                let name = cfg
                    .trusted_peers
                    .get(&sender_device_id)
                    .map(|p| p.display_name.clone())
                    .unwrap_or_else(|| sender_device_id.to_string());
                (cfg.allow_peer_updates, name)
            };

            if !allow_updates {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "update_disabled".into(),
                        message: "对端未开启“允许已配对设备推送热更新”（可在对端设置页开启）".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let valid_sha = |s: &str| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit());
            if daemon_size == 0
                || daemon_size > MAX_UPDATE_BINARY_BYTES
                || desktop_size == 0
                || desktop_size > MAX_UPDATE_BINARY_BYTES
                || !valid_sha(&daemon_sha256)
                || !valid_sha(&desktop_sha256)
            {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "invalid_update_header".into(),
                        message: "热更新二进制大小或 SHA-256 校验参数非法".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let staging_dir = state
                .state_dir
                .join("staging-update")
                .join(Uuid::new_v4().to_string());
            if let Err(err) = tokio::fs::create_dir_all(&staging_dir).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "staging_error".into(),
                        message: format!("创建更新暂存目录失败: {err}"),
                    },
                )
                .await?;
                return Ok(());
            }

            write_json_frame(&mut tls, &DataStreamResponse::UpdateReady).await?;

            let recv_result: Result<()> = async {
                let daemon_dst = staging_dir.join("linkdesk-daemon.exe");
                receive_verified_binary(&mut tls, &daemon_dst, daemon_size, &daemon_sha256).await?;
                let desktop_dst = staging_dir.join("linkdesk-desktop.exe");
                receive_verified_binary(&mut tls, &desktop_dst, desktop_size, &desktop_sha256)
                    .await?;
                Ok(())
            }
            .await;

            if let Err(err) = recv_result {
                let _ = tokio::fs::remove_dir_all(&staging_dir).await;
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "verify_failed".into(),
                        message: format!("热更新包传输或校验失败: {err}"),
                    },
                )
                .await?;
                return Ok(());
            }

            let audit_cmd = format!(
                "[PeerHotUpdate] v{app_version} ({build_fingerprint}) dry_run={dry_run}"
            );
            state
                .remote_tasks
                .record_instant_audit(
                    sender_name.clone(),
                    "PeerHotUpdate",
                    audit_cmd,
                    format!(
                        "Verified linkdesk-daemon.exe ({daemon_size}B) + linkdesk-desktop.exe ({desktop_size}B)"
                    ),
                )
                .await;

            if dry_run {
                let _ = tokio::fs::remove_dir_all(&staging_dir).await;
                info!(
                    %peer_addr,
                    sender = %sender_name,
                    %build_fingerprint,
                    "peer hot-update dry_run verified successfully"
                );
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::UpdateAccepted {
                        staging_only: true,
                        message: format!(
                            "热更新演练校验通过：v{app_version} ({build_fingerprint}) 完整性与 PE 头验证成功（未重启）"
                        ),
                    },
                )
                .await?;
                return Ok(());
            }

            match spawn_detached_self_updater(&state.state_dir, &staging_dir) {
                Ok(script_path) => {
                    info!(
                        %peer_addr,
                        sender = %sender_name,
                        %build_fingerprint,
                        script = %script_path.display(),
                        "detached peer self-updater spawned; exiting daemon for binary swap"
                    );
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::UpdateAccepted {
                            staging_only: false,
                            message: format!(
                                "对端已接收并校验 v{app_version} ({build_fingerprint})，正在后台平滑替换并重启…"
                            ),
                        },
                    )
                    .await?;
                    let _ = tls.flush().await;

                    let exit_state = state.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(320)).await;
                        crate::client::stop_kvm_session(&exit_state).await;
                        crate::client::stop_display_session(&exit_state).await;
                        std::process::exit(0);
                    });
                }
                Err(err) => {
                    let _ = tokio::fs::remove_dir_all(&staging_dir).await;
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::Error {
                            code: "updater_spawn_failed".into(),
                            message: format!("启动自更新程序失败: {err}"),
                        },
                    )
                    .await?;
                }
            }
        }
        DataStreamHeader::AudioPush {
            sender_device_id,
            auth_token,
            route_id: _,
            target_device_id,
            sample_rate: _,
            channels: _,
            gain,
            delay_ms,
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer audio auth".into(),
                    },
                )
                .await?;
                return Ok(());
            }
            let sender_name = state
                .config
                .read()
                .await
                .trusted_peers
                .get(&sender_device_id)
                .map(|p| p.display_name.clone())
                .unwrap_or_else(|| sender_device_id.to_string());
            if !state.config.read().await.audio.allow_peer_audio {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "audio_disabled".into(),
                        message: "对端已关闭跨机音频路由共享".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let shutdown = Arc::new(AtomicBool::new(false));
            let params = RenderLiveParams::new(gain, false, delay_ms);
            let (tx, rx) = mpsc::channel::<AudioChunk>(48);
            let mut render_handle = match spawn_render_stream(
                target_device_id.clone(),
                params,
                rx,
                shutdown.clone(),
            ) {
                Ok(h) => h,
                Err(err) => {
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::Error {
                            code: "audio_render_error".into(),
                            message: format!("无法打开目标播放设备: {err}"),
                        },
                    )
                    .await?;
                    return Ok(());
                }
            };

            let stream_id = Uuid::new_v4();
            let dev_name = render_handle.device_name.clone();
            state
                .audio_hub
                .register_inbound(
                    stream_id,
                    sender_name.clone(),
                    "push_render",
                    dev_name.clone(),
                    false,
                    shutdown.clone(),
                )
                .await;

            write_json_frame(
                &mut tls,
                &DataStreamResponse::AudioStreamReady {
                    device_name: dev_name.clone(),
                    sample_rate: AUDIO_CANONICAL_SAMPLE_RATE,
                    channels: AUDIO_CANONICAL_CHANNELS,
                },
            )
            .await?;

            info!(%peer_addr, sender = %sender_name, device = %dev_name, "inbound AudioPush render stream active");
            while !shutdown.load(Ordering::Relaxed) {
                match tokio::time::timeout(Duration::from_millis(500), read_binary_frame(&mut tls))
                    .await
                {
                    Ok(Ok(payload)) => {
                        if let Ok((seq, pcm_i16)) = decode_audio_frame(&payload) {
                            let peak = pcm_i16_peak(&pcm_i16);
                            let _ = tx.try_send(AudioChunk { seq, pcm_i16, peak });
                        }
                    }
                    Ok(Err(_)) => break,
                    Err(_) => continue,
                }
            }

            shutdown.store(true, Ordering::Relaxed);
            drop(tx);
            render_handle.stop();
            state.audio_hub.unregister_inbound(stream_id).await;
            info!(%peer_addr, sender = %sender_name, device = %dev_name, "inbound AudioPush render stream ended");
        }
        DataStreamHeader::AudioPull {
            sender_device_id,
            auth_token,
            route_id: _,
            source_kind,
            source_device_id,
            target_pid,
            exclude_pid,
            mute_source_endpoint,
        } => {
            if !verify_data_auth(&state, sender_device_id, &auth_token).await {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "unauthorized".into(),
                        message: "invalid peer audio auth".into(),
                    },
                )
                .await?;
                return Ok(());
            }
            let sender_name = state
                .config
                .read()
                .await
                .trusted_peers
                .get(&sender_device_id)
                .map(|p| p.display_name.clone())
                .unwrap_or_else(|| sender_device_id.to_string());
            let audio_cfg = state.config.read().await.audio.clone();
            if !audio_cfg.allow_peer_audio {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "audio_disabled".into(),
                        message: "对端已关闭跨机音频路由共享".into(),
                    },
                )
                .await?;
                return Ok(());
            }
            if source_kind == AudioSourceKind::Microphone && !audio_cfg.allow_peer_mic_capture {
                write_json_frame(
                    &mut tls,
                    &DataStreamResponse::Error {
                        code: "mic_disabled".into(),
                        message: "对端已关闭跨机麦克风捕获权限（可在「音频路由」页开启）".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let mode = match source_kind {
                AudioSourceKind::SystemDevice => CaptureMode::RenderLoopback {
                    device_id: source_device_id,
                    mute_source_endpoint,
                },
                AudioSourceKind::Microphone => CaptureMode::Microphone {
                    device_id: source_device_id,
                },
                AudioSourceKind::AppProcess => match target_pid {
                    Some(pid) => CaptureMode::ProcessLoopback {
                        pid,
                        exclude_tree: exclude_pid,
                    },
                    None => {
                        write_json_frame(
                            &mut tls,
                            &DataStreamResponse::Error {
                                code: "invalid_pid".into(),
                                message: "按软件捕获必须指定 target_pid".into(),
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                },
            };

            let shutdown = Arc::new(AtomicBool::new(false));
            let (tx, mut rx) = mpsc::channel::<AudioChunk>(48);
            let mut capture_handle = match spawn_capture_stream(mode, tx, shutdown.clone()) {
                Ok(h) => h,
                Err(err) => {
                    write_json_frame(
                        &mut tls,
                        &DataStreamResponse::Error {
                            code: "audio_capture_error".into(),
                            message: format!("无法启动对端音频捕获: {err}"),
                        },
                    )
                    .await?;
                    return Ok(());
                }
            };

            let stream_id = Uuid::new_v4();
            let dev_name = capture_handle.device_name.clone();
            let is_mic = source_kind == AudioSourceKind::Microphone;
            state
                .audio_hub
                .register_inbound(
                    stream_id,
                    sender_name.clone(),
                    "pull_capture",
                    dev_name.clone(),
                    is_mic,
                    shutdown.clone(),
                )
                .await;

            write_json_frame(
                &mut tls,
                &DataStreamResponse::AudioStreamReady {
                    device_name: dev_name.clone(),
                    sample_rate: AUDIO_CANONICAL_SAMPLE_RATE,
                    channels: AUDIO_CANONICAL_CHANNELS,
                },
            )
            .await?;

            info!(%peer_addr, sender = %sender_name, device = %dev_name, is_mic, "inbound AudioPull capture stream active");
            while !shutdown.load(Ordering::Relaxed) {
                match tokio::time::timeout(Duration::from_millis(400), rx.recv()).await {
                    Ok(Some(chunk)) => {
                        let frame = encode_audio_frame(chunk.seq, &chunk.pcm_i16);
                        if write_binary_frame(&mut tls, &frame).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => continue,
                }
            }

            shutdown.store(true, Ordering::Relaxed);
            capture_handle.stop();
            state.audio_hub.unregister_inbound(stream_id).await;
            info!(%peer_addr, sender = %sender_name, device = %dev_name, "inbound AudioPull capture stream ended");
        }
    }

    Ok(())
}

async fn receive_verified_binary<S>(
    tls: &mut S,
    dest_path: &std::path::Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<()>
where
    S: AsyncReadExt + Unpin,
{
    let mut file = tokio::fs::File::create(dest_path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut received: u64 = 0;
    let mut header_checked = false;

    while received < expected_size {
        let to_read = ((expected_size - received) as usize).min(buf.len());
        let n = tls.read(&mut buf[..to_read]).await?;
        if n == 0 {
            anyhow::bail!("unexpected EOF while receiving binary ({received}/{expected_size})");
        }
        if !header_checked {
            header_checked = true;
            if !validate_executable_header(&buf[..n]) {
                anyhow::bail!("invalid executable header (expected Windows PE MZ)");
            }
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).await?;
        received += n as u64;
    }
    file.flush().await?;
    let actual_sha = hex::encode(hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
        anyhow::bail!("SHA-256 mismatch (expected {expected_sha256}, got {actual_sha})");
    }
    Ok(())
}
