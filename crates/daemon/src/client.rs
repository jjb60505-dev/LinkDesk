//! Outbound TLS 1.3 client for pairing, remote directory RPCs, streaming transfers,
//! and Range-aware remote previews.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use linkdesk_display_engine::{
    find_best_matching_mode, inject_display_input, list_display_modes, list_displays,
    set_monitor_resolution, DisplayInfo, DisplayRole, DisplaySessionStatus, EncodedPacket,
    MonitorCapturer, TileEncoder,
};
use linkdesk_kvm_engine::{
    spawn_clipboard_watcher, start_capture, stop_capture, ClipboardGuard,
};
use linkdesk_proto::{
    derive_pairing_code, read_json_frame, sha256_hex, write_binary_frame, write_json_frame,
    AudioInventorySnapshot, ChannelKind, ControlMessage, DataStreamHeader, DataStreamResponse,
    DisplayInputEvent, FileEntry, KvmFrame, PeerSummary, QuickScreenAction, ScreenControlPatch,
    ScreenControlState, ShareSummary,
};
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tracing::{debug, info};
use uuid::Uuid;

use crate::config::TrustedPeer;
use crate::state::{AppState, PairAttemptStatus, TransferDirection, TransferRecord, TransferStatus};
use crate::updater::{inspect_local_build, PeerUpdatePushResult};

const STREAM_BUF_SIZE: usize = 256 * 1024;

pub async fn connect_tls(
    state: &AppState,
    ip: &str,
    port: u16,
    expected_fp: Option<String>,
) -> Result<TlsStream<TcpStream>> {
    let addr = format!("{ip}:{port}");
    let tcp = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("failed to connect to {addr}"))?;
    let _ = tcp.set_nodelay(true);
    let client_cfg = state.identity.build_client_config(expected_fp);
    let connector = TlsConnector::from(client_cfg);
    let server_name = ServerName::try_from("linkdesk.local".to_string())?;
    let tls = connector
        .connect(server_name, tcp)
        .await
        .with_context(|| format!("TLS handshake failed with {addr}"))?;
    Ok(tls)
}

async fn open_control_session(
    state: &AppState,
    ip: &str,
    control_port: u16,
    expected_fp: &str,
) -> Result<(TlsStream<TcpStream>, PeerSummary, bool)> {
    let mut tls = connect_tls(state, ip, control_port, Some(expected_fp.to_string())).await?;
    let local_peer = state.local_peer_summary().await;
    write_json_frame(
        &mut tls,
        &ControlMessage::Hello {
            channel: ChannelKind::Control,
            peer: local_peer,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::HelloAck { peer, trusted } => Ok((tls, peer, trusted)),
        other => bail!("unexpected handshake reply: {other:?}"),
    }
}

/// Start an outbound 6-digit pairing handshake in the background, returning the code immediately.
pub async fn start_pairing(
    state: Arc<AppState>,
    device_id: Uuid,
    display_name: String,
    ip: String,
    control_port: u16,
    expected_fingerprint: String,
) -> Result<String> {
    let code = derive_pairing_code(&state.cert_fingerprint, &expected_fingerprint);
    state.pair_attempts.write().await.insert(
        device_id,
        PairAttemptStatus {
            device_id,
            display_name: display_name.clone(),
            pairing_code: code.clone(),
            status: "connecting".into(),
            message: None,
            updated_at: Utc::now(),
        },
    );

    let code_ret = code.clone();
    tokio::spawn(async move {
        let result: Result<()> = async {
            let (mut tls, remote_peer, already_trusted) =
                open_control_session(&state, &ip, control_port, &expected_fingerprint).await?;

            if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                entry.status = "waiting_approval".into();
                entry.message = Some("等待对端确认 6 位配对码…".into());
                entry.updated_at = Utc::now();
            }

            let _ = already_trusted;
            write_json_frame(
                &mut tls,
                &ControlMessage::PairRequest {
                    pairing_code: code.clone(),
                },
            )
            .await?;

            match read_json_frame(&mut tls).await? {
                ControlMessage::PairResponse {
                    accepted: true,
                    data_secret,
                    ..
                } => {
                    let secret = data_secret.unwrap_or_default();
                    {
                        let mut cfg = state.config.write().await;
                        cfg.trusted_peers.insert(
                            remote_peer.device_id.0,
                            TrustedPeer {
                                device_id: remote_peer.device_id.clone(),
                                display_name: remote_peer.display_name.clone(),
                                cert_fingerprint: remote_peer.cert_fingerprint.clone(),
                                last_known_ip: Some(ip.clone()),
                                control_port: remote_peer.control_port,
                                data_port: remote_peer.data_port,
                                data_secret: secret,
                                paired_at: Utc::now(),
                            },
                        );
                    }
                    let _ = state.persist_config().await;
                    if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                        entry.status = "accepted".into();
                        entry.message = Some("配对成功，已建立 TOFU 信任".into());
                        entry.updated_at = Utc::now();
                    }
                    info!(device = %remote_peer.display_name, "outbound pairing accepted");
                }
                ControlMessage::PairResponse {
                    accepted: false,
                    reason,
                    ..
                } => {
                    if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                        entry.status = "rejected".into();
                        entry.message = reason;
                        entry.updated_at = Utc::now();
                    }
                }
                other => bail!("unexpected pairing response: {other:?}"),
            }
            Ok(())
        }
        .await;

        if let Err(err) = result {
            if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                entry.status = "failed".into();
                entry.message = Some(err.to_string());
                entry.updated_at = Utc::now();
            }
        }
    });

    Ok(code_ret)
}

pub async fn remote_list_shares(state: &AppState, peer_id: Uuid) -> Result<Vec<ShareSummary>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    write_json_frame(&mut tls, &ControlMessage::ListShares).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::SharesList { shares } => Ok(shares),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

pub async fn remote_list_dir(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
) -> Result<Vec<FileEntry>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    let request_id = Uuid::new_v4();
    write_json_frame(
        &mut tls,
        &ControlMessage::ListDir {
            request_id,
            share_id,
            rel_path,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::DirListing { entries, .. } => Ok(entries),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

pub async fn remote_search_files(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    query: String,
    max_results: u32,
) -> Result<Vec<FileEntry>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    let request_id = Uuid::new_v4();
    write_json_frame(
        &mut tls,
        &ControlMessage::SearchFiles {
            request_id,
            share_id,
            query,
            max_results,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::SearchResults { entries, .. } => Ok(entries),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

pub async fn remote_action(
    state: &AppState,
    peer_id: Uuid,
    msg: ControlMessage,
) -> Result<()> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    write_json_frame(&mut tls, &msg).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ActionOk { .. } => Ok(()),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

/// Push a text snippet directly to a paired peer's clipboard over TLS 1.3 (works even when KVM is idle).
pub async fn push_clipboard_text(state: &AppState, peer_id: Uuid, text: String) -> Result<()> {
    let (_, _, _, _, _, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    remote_action(
        state,
        peer_id,
        ControlMessage::PushClipboard { text: text.clone() },
    )
    .await?;
    state.record_clipboard_text(&text, "sent", &peer_name).await;
    Ok(())
}

/// Best-effort broadcast of our local ICS network sharing state to all paired peers over TLS 1.3.
pub async fn broadcast_network_share_notice(
    state: &Arc<AppState>,
    active: bool,
    gateway_ip: Option<String>,
    uplink_name: Option<String>,
) {
    let peer_ids: Vec<Uuid> = state
        .config
        .read()
        .await
        .trusted_peers
        .keys()
        .copied()
        .collect();
    for peer_id in peer_ids {
        let st = state.clone();
        let gw = gateway_ip.clone();
        let up = uplink_name.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(2500),
                remote_action(
                    &st,
                    peer_id,
                    ControlMessage::NetworkShareNotice {
                        active,
                        gateway_ip: gw,
                        uplink_name: up,
                    },
                ),
            )
            .await;
        });
    }
}

/// Best-effort pull of paired peers' live Windows ICS network sharing state over TLS 1.3.
pub async fn sync_peer_network_share_offers(state: &Arc<AppState>) {
    let peer_ids: Vec<Uuid> = {
        let cfg = state.config.read().await;
        let discovered = state.discovered_peers.read().await;
        cfg.trusted_peers
            .keys()
            .copied()
            .filter(|id| {
                discovered.contains_key(id)
                    || cfg
                        .trusted_peers
                        .get(id)
                        .and_then(|p| p.last_known_ip.as_ref())
                        .is_some()
            })
            .collect()
    };

    let mut handles = Vec::new();
    for peer_id in peer_ids {
        let st = state.clone();
        handles.push(tokio::spawn(async move {
            let Some((ip, control_port, _, fp, _, peer_name)) =
                st.resolve_peer_endpoint(peer_id).await
            else {
                return;
            };
            let res = tokio::time::timeout(std::time::Duration::from_millis(2200), async {
                let (mut tls, _, trusted) =
                    open_control_session(&st, &ip, control_port, &fp).await?;
                if !trusted {
                    return Ok::<_, anyhow::Error>(None);
                }
                write_json_frame(&mut tls, &ControlMessage::QueryNetworkShare).await?;
                match read_json_frame(&mut tls).await? {
                    ControlMessage::NetworkShareNotice {
                        active,
                        gateway_ip,
                        uplink_name,
                    } => Ok(Some((active, gateway_ip, uplink_name))),
                    _ => Ok(None),
                }
            })
            .await;

            if let Ok(Ok(Some((active, gateway_ip, uplink_name)))) = res {
                if active {
                    let gw = gateway_ip.unwrap_or(ip);
                    st.peer_netshare_offers.write().await.insert(
                        peer_id,
                        crate::netshare::PeerNetShareOffer {
                            peer_id,
                            peer_name,
                            active: true,
                            gateway_ip: gw,
                            uplink_name,
                            updated_at: Utc::now(),
                        },
                    );
                } else {
                    st.peer_netshare_offers.write().await.remove(&peer_id);
                }
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }
}

pub async fn remote_hardware_stats(
    state: &AppState,
    peer_id: Uuid,
) -> Result<linkdesk_proto::HostHardwareStats> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(&mut tls, &ControlMessage::QueryHardwareStats).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::HardwareStats { stats } => Ok(stats),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected hardware stats response: {other:?}"),
    }
}

pub async fn remote_read_file_text(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
    max_bytes: u32,
) -> Result<(String, u64, bool)> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::ReadShareFileText {
            request_id: Uuid::new_v4(),
            share_id,
            rel_path,
            max_bytes: max_bytes.clamp(1024, 512 * 1024),
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ShareFileText {
            content,
            total_bytes,
            truncated,
            ..
        } => Ok((content, total_bytes, truncated)),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected read file response: {other:?}"),
    }
}

pub async fn remote_write_file_text(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
    content: String,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::WriteShareFileText {
            request_id: Uuid::new_v4(),
            share_id,
            rel_path,
            content,
        },
    )
    .await
}

pub async fn remote_start_command(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_cwd: String,
    command: String,
    timeout_secs: u32,
) -> Result<linkdesk_proto::AgentTaskSummary> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::StartRemoteCommand {
            request_id: Uuid::new_v4(),
            share_id,
            rel_cwd,
            command,
            timeout_secs,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::RemoteCommandStarted { task, .. } => Ok(task),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected start command response: {other:?}"),
    }
}

pub async fn remote_list_tasks(
    state: &AppState,
    peer_id: Uuid,
) -> Result<Vec<linkdesk_proto::AgentTaskSummary>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(&mut tls, &ControlMessage::QueryRemoteTasks).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::RemoteTasksList { tasks } => Ok(tasks),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected list tasks response: {other:?}"),
    }
}

pub async fn remote_get_task_logs(
    state: &AppState,
    peer_id: Uuid,
    task_id: Uuid,
    tail_bytes: u32,
) -> Result<linkdesk_proto::AgentTaskLogsResponse> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::GetRemoteTaskLogs {
            request_id: Uuid::new_v4(),
            task_id,
            tail_bytes,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::RemoteTaskLogs { logs, .. } => Ok(logs),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected task logs response: {other:?}"),
    }
}

pub async fn remote_kill_task(state: &AppState, peer_id: Uuid, task_id: Uuid) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::KillRemoteTask {
            request_id: Uuid::new_v4(),
            task_id,
        },
    )
    .await
}

pub async fn remote_list_managed_services(
    state: &AppState,
    peer_id: Uuid,
) -> Result<Vec<linkdesk_proto::ManagedServiceView>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(&mut tls, &ControlMessage::QueryManagedServices).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServicesList { services } => Ok(services),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected list managed services response: {other:?}"),
    }
}

pub async fn remote_start_managed_service(
    state: &AppState,
    peer_id: Uuid,
    service_id: Uuid,
) -> Result<linkdesk_proto::ManagedServiceView> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::StartManagedService {
            request_id: Uuid::new_v4(),
            service_id,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServiceActionResult { service, .. } => Ok(service),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected start managed service response: {other:?}"),
    }
}

pub async fn remote_stop_managed_service(
    state: &AppState,
    peer_id: Uuid,
    service_id: Uuid,
) -> Result<linkdesk_proto::ManagedServiceView> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::StopManagedService {
            request_id: Uuid::new_v4(),
            service_id,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServiceActionResult { service, .. } => Ok(service),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected stop managed service response: {other:?}"),
    }
}

pub async fn remote_get_managed_service_logs(
    state: &AppState,
    peer_id: Uuid,
    service_id: Uuid,
    tail_bytes: u32,
) -> Result<linkdesk_proto::ManagedServiceLogsResponse> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::GetManagedServiceLogs {
            request_id: Uuid::new_v4(),
            service_id,
            tail_bytes,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServiceLogs { logs, .. } => Ok(logs),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected managed service logs response: {other:?}"),
    }
}

pub async fn remote_capture_screen(
    state: &AppState,
    peer_id: Uuid,
    monitor_index: Option<u32>,
    max_width: u32,
) -> Result<linkdesk_proto::PeerScreenshotResponse> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::CapturePeerScreen {
            request_id: Uuid::new_v4(),
            monitor_index,
            max_width,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::PeerScreenCaptured { screenshot, .. } => Ok(screenshot),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected capture screen response: {other:?}"),
    }
}

pub async fn remote_gui_action(
    state: &AppState,
    peer_id: Uuid,
    action: linkdesk_proto::PeerGuiAction,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::ExecutePeerGuiAction {
            request_id: Uuid::new_v4(),
            action,
        },
    )
    .await
}

pub async fn remote_audio_inventory(
    state: &AppState,
    peer_id: Uuid,
) -> Result<AudioInventorySnapshot> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端离线或未配对")?;
    let (mut tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    write_json_frame(&mut tls, &ControlMessage::QueryAudioInventory).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::AudioInventory { inventory } => Ok(inventory),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected audio inventory response: {other:?}"),
    }
}

pub async fn remote_set_audio_endpoint_state(
    state: &AppState,
    peer_id: Uuid,
    device_id: String,
    volume: Option<f32>,
    muted: Option<bool>,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::SetAudioEndpointState {
            request_id: Uuid::new_v4(),
            device_id,
            volume,
            muted,
        },
    )
    .await
}

pub async fn remote_set_audio_session_state(
    state: &AppState,
    peer_id: Uuid,
    pid: u32,
    volume: Option<f32>,
    muted: Option<bool>,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::SetAudioSessionState {
            request_id: Uuid::new_v4(),
            pid,
            volume,
            muted,
        },
    )
    .await
}

pub async fn remote_screen_control_state(
    state: &AppState,
    peer_id: Uuid,
) -> Result<ScreenControlState> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端离线或未配对")?;
    let (mut tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    write_json_frame(&mut tls, &ControlMessage::QueryScreenControl).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ScreenControlStatus { state } => Ok(state),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected screen control response: {other:?}"),
    }
}

pub async fn remote_apply_screen_control(
    state: &AppState,
    peer_id: Uuid,
    patch: ScreenControlPatch,
) -> Result<ScreenControlState> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端离线或未配对")?;
    let (mut tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    let request_id = Uuid::new_v4();
    write_json_frame(
        &mut tls,
        &ControlMessage::ApplyScreenControl { request_id, patch },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ScreenControlStatus { state } => Ok(state),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected screen control apply response: {other:?}"),
    }
}

pub async fn remote_execute_quick_screen_action(
    state: &AppState,
    peer_id: Uuid,
    action: QuickScreenAction,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::ExecuteQuickScreenAction {
            request_id: Uuid::new_v4(),
            action,
        },
    )
    .await
}

/// Open a live TLS download stream for Range-aware inline previewing without writing temp files.
pub async fn open_remote_range_stream(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
    offset: u64,
    max_bytes: Option<u64>,
) -> Result<(TlsStream<TcpStream>, u64, u64, Option<String>)> {
    let (ip, _, data_port, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let local_id = state.config.read().await.device_id.0;
    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::Download {
            transfer_id: Uuid::new_v4(),
            sender_device_id: local_id,
            auth_token: secret,
            share_id,
            rel_path,
            offset,
            max_bytes,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        DataStreamResponse::DownloadReady {
            total_size,
            stream_len,
            mime_hint,
            ..
        } => Ok((tls, total_size, stream_len, mime_hint)),
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("unexpected data response: {other:?}"),
    }
}

/// Cancel an active upload or download transfer by ID.
pub async fn cancel_transfer(state: &AppState, transfer_id: Uuid) -> bool {
    if let Some(flag) = state.transfer_cancels.read().await.get(&transfer_id) {
        flag.store(true, Ordering::Relaxed);
        return true;
    }
    false
}

/// Download a file from a paired peer into a local whitelisted destination path with progress.
pub async fn spawn_download_transfer(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
    local_dest_path: std::path::PathBuf,
) -> Result<Uuid> {
    let (ip, _, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let local_id = state.config.read().await.device_id.0;
    let transfer_id = Uuid::new_v4();
    let file_name = local_dest_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| remote_rel_path.clone());

    let cancel_flag = Arc::new(AtomicBool::new(false));
    state
        .transfer_cancels
        .write()
        .await
        .insert(transfer_id, cancel_flag.clone());

    state.transfers.write().await.insert(
        transfer_id,
        TransferRecord {
            transfer_id,
            direction: TransferDirection::Download,
            peer_id,
            peer_name,
            file_name,
            rel_path: remote_rel_path.clone(),
            bytes_done: 0,
            total_bytes: 0,
            speed_bps: 0,
            status: TransferStatus::Running,
            sha256: None,
            error: None,
            started_at: Utc::now(),
            finished_at: None,
        },
    );

    tokio::spawn(async move {
        let res: Result<(u64, String)> = async {
            if let Some(parent) = local_dest_path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let resume_key = sha256_hex(
                format!("{peer_id}:{remote_share_id}:{remote_rel_path}").as_bytes(),
            );
            let part_name = format!(".linkdesk-resume-{}.part", &resume_key[..16]);
            let part_path = local_dest_path
                .parent()
                .map(|p| p.join(&part_name))
                .unwrap_or_else(|| local_dest_path.with_extension("part"));

            let existing_len = tokio::fs::metadata(&part_path)
                .await
                .map(|m| if m.is_file() { m.len() } else { 0 })
                .unwrap_or(0);

            let open_download = |offset: u64| {
                let state = state.clone();
                let ip = ip.clone();
                let fp = fp.clone();
                let secret = secret.clone();
                let rel = remote_rel_path.clone();
                async move {
                    let mut tls = connect_tls(&state, &ip, data_port, Some(fp)).await?;
                    write_json_frame(
                        &mut tls,
                        &DataStreamHeader::Download {
                            transfer_id,
                            sender_device_id: local_id,
                            auth_token: secret,
                            share_id: remote_share_id,
                            rel_path: rel,
                            offset,
                            max_bytes: None,
                        },
                    )
                    .await?;
                    let resp: DataStreamResponse = read_json_frame(&mut tls).await?;
                    Ok::<_, anyhow::Error>((tls, resp))
                }
            };

            let (mut tls, total_size, resume_offset) = match open_download(existing_len).await? {
                (tls, DataStreamResponse::DownloadReady { total_size, offset, .. }) => {
                    (tls, total_size, offset)
                }
                (_, DataStreamResponse::Error { code, .. })
                    if code == "invalid_offset" && existing_len > 0 =>
                {
                    // Remote file shrank since last attempt; restart cleanly from 0.
                    let _ = tokio::fs::remove_file(&part_path).await;
                    match open_download(0).await? {
                        (tls, DataStreamResponse::DownloadReady { total_size, offset, .. }) => {
                            (tls, total_size, offset)
                        }
                        (_, DataStreamResponse::Error { message, .. }) => bail!(message),
                        (_, other) => bail!("unexpected download response: {other:?}"),
                    }
                }
                (_, DataStreamResponse::Error { message, .. }) => bail!(message),
                (_, other) => bail!("unexpected download response: {other:?}"),
            };

            if let Some(t) = state.transfers.write().await.get_mut(&transfer_id) {
                t.total_bytes = total_size;
                t.bytes_done = resume_offset;
            }

            let mut file = if resume_offset > 0 {
                let mut f = tokio::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&part_path)
                    .await?;
                f.seek(SeekFrom::Start(resume_offset)).await?;
                f
            } else {
                tokio::fs::File::create(&part_path).await?
            };

            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let mut done: u64 = resume_offset;
            let started = Instant::now();
            let mut last_update = Instant::now();

            while done < total_size {
                if cancel_flag.load(Ordering::Relaxed) {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    bail!("__CANCELLED__");
                }
                let to_read = ((total_size - done) as usize).min(buf.len());
                let n = tls.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    // Preserve `.part` file on unexpected EOF so next retry resumes cleanly!
                    let _ = file.flush().await;
                    bail!("unexpected EOF during download ({done}/{total_size})");
                }
                if resume_offset == 0 {
                    hasher.update(&buf[..n]);
                }
                file.write_all(&buf[..n]).await?;
                done += n as u64;
                state.pace_bulk_transfer(n as u64).await;

                if last_update.elapsed().as_millis() >= 150 || done == total_size {
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    let delta = done.saturating_sub(resume_offset);
                    if let Some(t) = state.transfers.write().await.get_mut(&transfer_id) {
                        t.bytes_done = done;
                        t.speed_bps = (delta as f64 / elapsed) as u64;
                    }
                    last_update = Instant::now();
                }
            }
            file.flush().await?;
            drop(file);

            let final_sha = if resume_offset > 0 {
                // Compute full SHA-256 across the complete resumed file.
                let mut f = tokio::fs::File::open(&part_path).await?;
                let mut full_hasher = Sha256::new();
                loop {
                    let n = f.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    full_hasher.update(&buf[..n]);
                }
                hex::encode(full_hasher.finalize())
            } else {
                hex::encode(hasher.finalize())
            };

            if local_dest_path.exists() {
                let _ = tokio::fs::remove_file(&local_dest_path).await;
            }
            tokio::fs::rename(&part_path, &local_dest_path).await?;
            Ok((done, final_sha))
        }
        .await;

        state.transfer_cancels.write().await.remove(&transfer_id);
        let mut map = state.transfers.write().await;
        if let Some(t) = map.get_mut(&transfer_id) {
            t.finished_at = Some(Utc::now());
            match res {
                Ok((bytes, sha)) => {
                    t.bytes_done = bytes;
                    t.total_bytes = bytes;
                    t.sha256 = Some(sha);
                    t.status = TransferStatus::Completed;
                }
                Err(err) if err.to_string() == "__CANCELLED__" => {
                    t.status = TransferStatus::Cancelled;
                    t.error = Some("已取消".into());
                }
                Err(err) => {
                    t.status = TransferStatus::Failed;
                    t.error = Some(err.to_string());
                }
            }
        }
    });

    Ok(transfer_id)
}

/// Upload a local file to a paired peer's whitelisted share with progress & SHA-256 verification.
pub async fn spawn_upload_transfer(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
    local_src_path: std::path::PathBuf,
    delete_src_after: bool,
) -> Result<Uuid> {
    let (ip, _, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let meta = tokio::fs::metadata(&local_src_path)
        .await
        .with_context(|| format!("local file not found: {}", local_src_path.display()))?;
    if !meta.is_file() {
        bail!("source path is not a regular file");
    }
    let total_size = meta.len();
    let local_id = state.config.read().await.device_id.0;
    let transfer_id = Uuid::new_v4();
    let file_name = Path::new(&remote_rel_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| remote_rel_path.clone());

    let cancel_flag = Arc::new(AtomicBool::new(false));
    state
        .transfer_cancels
        .write()
        .await
        .insert(transfer_id, cancel_flag.clone());

    state.transfers.write().await.insert(
        transfer_id,
        TransferRecord {
            transfer_id,
            direction: TransferDirection::Upload,
            peer_id,
            peer_name,
            file_name,
            rel_path: remote_rel_path.clone(),
            bytes_done: 0,
            total_bytes: total_size,
            speed_bps: 0,
            status: TransferStatus::Running,
            sha256: None,
            error: None,
            started_at: Utc::now(),
            finished_at: None,
        },
    );

    tokio::spawn(async move {
        let res: Result<(u64, String)> = async {
            let mut tls = connect_tls(&state, &ip, data_port, Some(fp)).await?;
            write_json_frame(
                &mut tls,
                &DataStreamHeader::Upload {
                    transfer_id,
                    sender_device_id: local_id,
                    auth_token: secret,
                    share_id: remote_share_id,
                    rel_path: remote_rel_path,
                    total_size,
                    overwrite: true,
                },
            )
            .await?;

            match read_json_frame(&mut tls).await? {
                DataStreamResponse::UploadReady => {}
                DataStreamResponse::Error { message, .. } => bail!(message),
                other => bail!("unexpected upload ready response: {other:?}"),
            }

            let mut file = tokio::fs::File::open(&local_src_path).await?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let mut sent: u64 = 0;
            let started = Instant::now();
            let mut last_update = Instant::now();

            while sent < total_size {
                if cancel_flag.load(Ordering::Relaxed) {
                    if delete_src_after {
                        let _ = tokio::fs::remove_file(&local_src_path).await;
                    }
                    bail!("__CANCELLED__");
                }
                let to_read = ((total_size - sent) as usize).min(buf.len());
                let n = file.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    bail!("unexpected EOF reading local file ({sent}/{total_size})");
                }
                hasher.update(&buf[..n]);
                tls.write_all(&buf[..n]).await?;
                sent += n as u64;
                state.pace_bulk_transfer(n as u64).await;

                if last_update.elapsed().as_millis() >= 150 || sent == total_size {
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    if let Some(t) = state.transfers.write().await.get_mut(&transfer_id) {
                        t.bytes_done = sent;
                        t.speed_bps = (sent as f64 / elapsed) as u64;
                    }
                    last_update = Instant::now();
                }
            }
            tls.flush().await?;
            drop(file);
            let local_sha = hex::encode(hasher.finalize());

            match read_json_frame(&mut tls).await? {
                DataStreamResponse::Completed {
                    bytes_transferred,
                    sha256,
                } => {
                    if sha256 != local_sha {
                        bail!("SHA-256 mismatch after upload: local={local_sha}, remote={sha256}");
                    }
                    if delete_src_after {
                        let _ = tokio::fs::remove_file(&local_src_path).await;
                    }
                    Ok((bytes_transferred, sha256))
                }
                DataStreamResponse::Error { message, .. } => bail!(message),
                other => bail!("unexpected upload completion response: {other:?}"),
            }
        }
        .await;

        state.transfer_cancels.write().await.remove(&transfer_id);
        let mut map = state.transfers.write().await;
        if let Some(t) = map.get_mut(&transfer_id) {
            t.finished_at = Some(Utc::now());
            match res {
                Ok((bytes, sha)) => {
                    t.bytes_done = bytes;
                    t.sha256 = Some(sha);
                    t.status = TransferStatus::Completed;
                }
                Err(err) if err.to_string() == "__CANCELLED__" => {
                    t.status = TransferStatus::Cancelled;
                    t.error = Some("已取消".into());
                }
                Err(err) => {
                    t.status = TransferStatus::Failed;
                    t.error = Some(err.to_string());
                }
            }
        }
    });

    Ok(transfer_id)
}

/// Recursively download an entire folder from a paired peer into a local share.
pub async fn spawn_download_folder(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_folder_rel: String,
    dest_share_id: Uuid,
    dest_base_rel: String,
) -> Result<usize> {
    let mut file_queue: Vec<(String, String)> = Vec::new();
    let mut dirs_to_walk: Vec<String> = vec![remote_folder_rel.clone()];
    let folder_name = Path::new(&remote_folder_rel)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    let norm_prefix = remote_folder_rel.trim_matches('/');

    while let Some(dir) = dirs_to_walk.pop() {
        let entries = remote_list_dir(&state, peer_id, remote_share_id, dir).await?;
        for entry in entries {
            if entry.is_dir {
                dirs_to_walk.push(entry.rel_path);
            } else {
                let suffix = entry
                    .rel_path
                    .strip_prefix(norm_prefix)
                    .unwrap_or(&entry.rel_path)
                    .trim_start_matches('/');
                let rel_under_folder = if suffix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{folder_name}/{suffix}")
                };
                let target_rel = if dest_base_rel.trim().is_empty() {
                    rel_under_folder
                } else {
                    format!("{}/{}", dest_base_rel.trim_matches('/'), rel_under_folder)
                };
                file_queue.push((entry.rel_path, target_rel));
                if file_queue.len() >= 10_000 {
                    break;
                }
            }
        }
    }

    let count = file_queue.len();
    if count == 0 {
        return Ok(0);
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(3));
    tokio::spawn(async move {
        for (remote_rel, local_rel) in file_queue {
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let dest_path = match state
                .shares
                .read()
                .await
                .resolve_for_upload_with_parents(dest_share_id, &local_rel)
            {
                Ok(p) => p,
                Err(_) => {
                    drop(permit);
                    continue;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(tid) = spawn_download_transfer(
                    st.clone(),
                    peer_id,
                    remote_share_id,
                    remote_rel,
                    dest_path,
                )
                .await
                {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let done = st
                            .transfers
                            .read()
                            .await
                            .get(&tid)
                            .map(|t| t.status != TransferStatus::Running)
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                }
            });
        }
    });

    Ok(count)
}

/// Recursively upload a local whitelisted folder to a paired peer's share.
pub async fn spawn_upload_folder(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_base_rel: String,
    local_share_id: Uuid,
    local_folder_rel: String,
) -> Result<usize> {
    let collected = state
        .shares
        .read()
        .await
        .collect_files_recursive(local_share_id, &local_folder_rel)?;
    let count = collected.len();
    if count == 0 {
        return Ok(0);
    }

    let folder_name = Path::new(&local_folder_rel)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    let norm_prefix = local_folder_rel.trim_matches('/');

    let mut plan: Vec<(std::path::PathBuf, String)> = Vec::with_capacity(count);
    for (rel, abs_path, _) in collected {
        let suffix = rel
            .strip_prefix(norm_prefix)
            .unwrap_or(&rel)
            .trim_start_matches('/');
        let rel_under_folder = if suffix.is_empty() {
            folder_name.clone()
        } else {
            format!("{folder_name}/{suffix}")
        };
        let target_remote = if remote_base_rel.trim().is_empty() {
            rel_under_folder
        } else {
            format!("{}/{}", remote_base_rel.trim_matches('/'), rel_under_folder)
        };
        plan.push((abs_path, target_remote));
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(3));
    tokio::spawn(async move {
        for (abs_path, remote_rel) in plan {
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let st = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(tid) = spawn_upload_transfer(
                    st.clone(),
                    peer_id,
                    remote_share_id,
                    remote_rel,
                    abs_path,
                    false,
                )
                .await
                {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let done = st
                            .transfers
                            .read()
                            .await
                            .get(&tid)
                            .map(|t| t.status != TransferStatus::Running)
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                }
            });
        }
    });

    Ok(count)
}

/// Download a remote file synchronously into `<state_dir>/open-cache/<peer_id>/`
/// so the user can open a remote Word/PPT/PDF directly with their native Windows app.
pub async fn download_remote_to_open_cache(
    state: &AppState,
    peer_id: Uuid,
    remote_share_id: Uuid,
    rel_path: String,
) -> Result<std::path::PathBuf> {
    let (ip, _, data_port, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let local_id = state.config.read().await.device_id.0;
    let file_name = Path::new(&rel_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && !n.contains(".."))
        .unwrap_or_else(|| "remote-file.bin".into());

    let cache_dir = state.state_dir.join("open-cache").join(peer_id.to_string());
    tokio::fs::create_dir_all(&cache_dir).await?;
    let dest = cache_dir.join(&file_name);

    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::Download {
            transfer_id: Uuid::new_v4(),
            sender_device_id: local_id,
            auth_token: secret,
            share_id: remote_share_id,
            rel_path,
            offset: 0,
            max_bytes: None,
        },
    )
    .await?;

    let total_size = match read_json_frame(&mut tls).await? {
        DataStreamResponse::DownloadReady { total_size, .. } => total_size,
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("unexpected download response: {other:?}"),
    };

    let part = cache_dir.join(format!(".open-{}.part", Uuid::new_v4()));
    let mut file = tokio::fs::File::create(&part).await?;
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut done: u64 = 0;
    while done < total_size {
        let to_read = ((total_size - done) as usize).min(buf.len());
        let n = tls.read(&mut buf[..to_read]).await?;
        if n == 0 {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("下载中断 ({done}/{total_size})");
        }
        file.write_all(&buf[..n]).await?;
        done += n as u64;
    }
    file.flush().await?;
    drop(file);
    if dest.exists() {
        let _ = tokio::fs::remove_file(&dest).await;
    }
    tokio::fs::rename(&part, &dest).await?;
    Ok(dest)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SpeedtestResult {
    pub peer_id: Uuid,
    pub peer_name: String,
    pub peer_ip: String,
    pub rtt_min_ms: f64,
    pub rtt_avg_ms: f64,
    pub rtt_max_ms: f64,
    pub bytes_transferred: u64,
    pub duration_ms: u64,
    pub throughput_mbps: f64,
    pub throughput_mbytes_per_sec: f64,
}

/// Measure real TLS 1.3 control RTT (5 Ping/Pong rounds) + bulk Data channel throughput.
pub async fn run_peer_speedtest(
    state: &AppState,
    peer_id: Uuid,
    megabytes: u64,
) -> Result<SpeedtestResult> {
    let (ip, control_port, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;

    // 1. Measure 5 RTT Ping/Pong samples over TLS 1.3 Control channel
    let (mut ctrl_tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    let mut rtts = Vec::with_capacity(5);
    for seq in 1..=5u64 {
        let t0 = Instant::now();
        write_json_frame(&mut ctrl_tls, &ControlMessage::Ping { seq }).await?;
        match read_json_frame(&mut ctrl_tls).await? {
            ControlMessage::Pong { seq: s } if s == seq => {
                rtts.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            other => bail!("unexpected ping reply: {other:?}"),
        }
    }
    let rtt_min_ms = rtts.iter().copied().fold(f64::INFINITY, f64::min);
    let rtt_max_ms = rtts.iter().copied().fold(0.0_f64, f64::max);
    let rtt_avg_ms = rtts.iter().sum::<f64>() / rtts.len().max(1) as f64;

    // 2. Measure Gigabit TLS 1.3 synthetic data channel throughput (no disk bottleneck)
    let target_bytes = (megabytes.clamp(4, 64)) * 1024 * 1024;
    let local_id = state.config.read().await.device_id.0;
    let mut data_tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut data_tls,
        &DataStreamHeader::Benchmark {
            sender_device_id: local_id,
            auth_token: secret,
            bytes: target_bytes,
        },
    )
    .await?;

    let stream_bytes = match read_json_frame(&mut data_tls).await? {
        DataStreamResponse::BenchmarkReady { bytes } => bytes,
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("unexpected benchmark response: {other:?}"),
    };

    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let started = Instant::now();
    let mut received: u64 = 0;
    while received < stream_bytes {
        let to_read = ((stream_bytes - received) as usize).min(buf.len());
        let n = data_tls.read(&mut buf[..to_read]).await?;
        if n == 0 {
            bail!("speedtest stream ended early ({received}/{stream_bytes})");
        }
        received += n as u64;
    }
    let elapsed_secs = started.elapsed().as_secs_f64().max(0.0001);
    let duration_ms = started.elapsed().as_millis() as u64;
    let mbytes_per_sec = (received as f64 / (1024.0 * 1024.0)) / elapsed_secs;
    let mbps = (received as f64 * 8.0 / 1_000_000.0) / elapsed_secs;

    Ok(SpeedtestResult {
        peer_id,
        peer_name,
        peer_ip: ip,
        rtt_min_ms,
        rtt_avg_ms,
        rtt_max_ms,
        bytes_transferred: received,
        duration_ms,
        throughput_mbps: mbps,
        throughput_mbytes_per_sec: mbytes_per_sec,
    })
}

/// Stops any active outbound KVM host session and removes Windows LL hooks.
pub async fn stop_kvm_session(state: &AppState) {
    if let Some(tx) = state.kvm_shutdown.write().await.take() {
        let _ = tx.send(true);
    }
    stop_capture();
    let mut st = state.kvm_status.write().await;
    st.active = false;
    st.capturing_remote = false;
    st.connected_peer_id = None;
    st.active_target = None;
}

/// Connects a dedicated low-latency `ChannelKind::Kvm` TLS stream to a paired peer,
/// arms Windows LL mouse/keyboard edge-crossing capture, syncs clipboard text/images,
/// and optionally auto-reconnects if the Ethernet link hiccups or the peer restarts.
pub async fn start_kvm_session(state: Arc<AppState>, peer_id: Uuid) -> Result<()> {
    stop_kvm_session(&state).await;

    let (_, _, _, _, _, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;

    let initial_tls = connect_kvm_tls(&state, peer_id).await?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    *state.kvm_shutdown.write().await = Some(shutdown_tx);

    let state_bg = state.clone();
    let peer_name_bg = peer_name.clone();
    let kvm_cfg_initial = state.config.read().await.kvm.clone();

    // Arm hooks immediately on the initial connection so any hook failure surfaces to caller.
    let (init_tx, init_rx) = mpsc::unbounded_channel::<KvmFrame>();
    let state_cb = state.clone();
    let rt_handle = tokio::runtime::Handle::current();
    let on_capture = Arc::new(move |capturing: bool| {
        let st_ref = state_cb.clone();
        rt_handle.spawn(async move {
            st_ref.kvm_status.write().await.capturing_remote = capturing;
        });
    });

    if let Err(err) = start_capture(
        kvm_cfg_initial.peer_edge,
        kvm_cfg_initial.corner_deadzone_px,
        kvm_cfg_initial.switch_delay_ms,
        init_tx.clone(),
        on_capture.clone(),
    ) {
        let mut st = state.kvm_status.write().await;
        st.active = false;
        st.last_error = Some(err.to_string());
        bail!(err);
    }

    tokio::spawn(async move {
        let mut current_tls = Some((initial_tls, init_tx, init_rx, true));
        let mut reconnect_attempts: u32 = 0;

        loop {
            let kvm_cfg = state_bg.config.read().await.kvm.clone();
            let (tls, tx, mut rx, hooks_armed) = match current_tls.take() {
                Some(v) => v,
                None => {
                    if !kvm_cfg.auto_reconnect || reconnect_attempts >= 12 {
                        break;
                    }
                    reconnect_attempts += 1;
                    {
                        let mut st = state_bg.kvm_status.write().await;
                        st.active = true;
                        st.capturing_remote = false;
                        st.active_target = Some(format!(
                            "连接中断，正在重连 {peer_name_bg} ({reconnect_attempts}/12)…"
                        ));
                    }
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
                    }
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    match connect_kvm_tls(&state_bg, peer_id).await {
                        Ok(new_tls) => {
                            let (new_tx, new_rx) = mpsc::unbounded_channel::<KvmFrame>();
                            if start_capture(
                                kvm_cfg.peer_edge,
                                kvm_cfg.corner_deadzone_px,
                                kvm_cfg.switch_delay_ms,
                                new_tx.clone(),
                                on_capture.clone(),
                            )
                            .is_err()
                            {
                                break;
                            }
                            reconnect_attempts = 0;
                            (new_tls, new_tx, new_rx, true)
                        }
                        Err(_) => continue,
                    }
                }
            };

            let _ = hooks_armed;
            {
                let mut st = state_bg.kvm_status.write().await;
                st.active = true;
                st.capturing_remote = false;
                st.connected_peer_id = Some(peer_id);
                st.active_target = Some(format!(
                    "主控 → {peer_name_bg} ({} 边缘)",
                    kvm_cfg.peer_edge.as_str()
                ));
                st.last_error = None;
            }

            let (mut reader, mut writer) = tokio::io::split(tls);
            let running = Arc::new(AtomicBool::new(true));
            let cb_guard = Arc::new(ClipboardGuard::new());
            let cb_task = if kvm_cfg.sync_clipboard_text || kvm_cfg.sync_clipboard_images {
                Some(spawn_clipboard_watcher(
                    tx.clone(),
                    cb_guard.clone(),
                    running.clone(),
                    kvm_cfg.sync_clipboard_text,
                    kvm_cfg.sync_clipboard_images,
                ))
            } else {
                None
            };

            let state_writer = state_bg.clone();
            let peer_writer = peer_name_bg.clone();
            let writer_task = tokio::spawn(async move {
                while let Some(frame) = rx.recv().await {
                    match &frame {
                        KvmFrame::ClipboardText { text, .. } => {
                            state_writer
                                .record_clipboard_text(text, "sent", &peer_writer)
                                .await;
                        }
                        KvmFrame::ClipboardImage {
                            width,
                            height,
                            png_base64,
                            ..
                        } => {
                            state_writer
                                .record_clipboard_image(
                                    *width,
                                    *height,
                                    png_base64.clone(),
                                    "sent",
                                    &peer_writer,
                                )
                                .await;
                        }
                        _ => {}
                    }
                    if write_json_frame(&mut writer, &frame).await.is_err() {
                        break;
                    }
                }
                let _ = write_json_frame(&mut writer, &KvmFrame::ReleaseAllModifiers).await;
                let _ = write_json_frame(
                    &mut writer,
                    &KvmFrame::Leave {
                        normalized_pos: None,
                    },
                )
                .await;
            });

            let mut manual_stop = false;
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            manual_stop = true;
                            break;
                        }
                    }
                    incoming = read_json_frame::<_, KvmFrame>(&mut reader) => {
                        match incoming {
                            Ok(KvmFrame::ClipboardText { text, hash }) => {
                                if kvm_cfg.sync_clipboard_text {
                                    state_bg.record_clipboard_text(&text, "received", &peer_name_bg).await;
                                    if let Err(err) = cb_guard.set_text_from_remote(&text, &hash) {
                                        debug!(%err, "failed applying clipboard text from client");
                                    }
                                }
                            }
                            Ok(KvmFrame::ClipboardImage { width, height, png_base64, hash }) => {
                                if kvm_cfg.sync_clipboard_images {
                                    state_bg
                                        .record_clipboard_image(width, height, png_base64.clone(), "received", &peer_name_bg)
                                        .await;
                                    let guard = cb_guard.clone();
                                    tokio::task::spawn_blocking(move || {
                                        if let Err(err) = guard.set_image_from_remote(&png_base64, &hash) {
                                            debug!(%err, "failed applying clipboard image from client");
                                        }
                                    });
                                }
                            }
                            Ok(KvmFrame::Leave { normalized_pos }) => {
                                linkdesk_kvm_engine::release_capture_at(normalized_pos);
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                }
            }

            running.store(false, Ordering::Relaxed);
            stop_capture();
            if let Some(t) = cb_task {
                t.abort();
            }
            writer_task.abort();

            if manual_stop || !state_bg.config.read().await.kvm.auto_reconnect {
                break;
            }
        }

        let mut st = state_bg.kvm_status.write().await;
        st.active = false;
        st.capturing_remote = false;
        st.connected_peer_id = None;
        st.active_target = None;
    });

    info!(peer = %peer_name, edge = %kvm_cfg_initial.peer_edge.as_str(), "KVM host session armed");
    Ok(())
}

async fn connect_kvm_tls(state: &AppState, peer_id: Uuid) -> Result<TlsStream<TcpStream>> {
    let (ip, control_port, _, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let local_peer = state.local_peer_summary().await;
    let local_id = local_peer.device_id.0;

    let mut tls = connect_tls(state, &ip, control_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &ControlMessage::Hello {
            channel: ChannelKind::Kvm,
            peer: local_peer,
        },
    )
    .await?;
    write_json_frame(
        &mut tls,
        &ControlMessage::KvmAuth {
            sender_device_id: local_id,
            auth_token: secret,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::KvmAuthAck { accepted: true, .. } => Ok(tls),
        ControlMessage::KvmAuthAck {
            accepted: false,
            reason,
        } => bail!("KVM auth rejected: {}", reason.unwrap_or_default()),
        other => bail!("unexpected KVM auth ack: {other:?}"),
    }
}

/// Stops any active Extended Display host or viewer session.
pub async fn stop_display_session(state: &AppState) {
    if let Some(tx) = state.display_shutdown.write().await.take() {
        let _ = tx.send(true);
    }
    *state.display_input_tx.write().await = None;
    let mut st = state.display_status.write().await;
    *st = DisplaySessionStatus::default();
}

async fn connect_display_tls(
    state: &AppState,
    peer_id: Uuid,
    target: &DisplayInfo,
    fps: u8,
    allow_reverse_input: bool,
) -> Result<(TlsStream<TcpStream>, Option<u16>, Option<u16>, String)> {
    let (ip, control_port, _, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前不可达")?;
    let local_peer = state.local_peer_summary().await;
    let local_id = local_peer.device_id.0;

    let mut tls = connect_tls(state, &ip, control_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &ControlMessage::Hello {
            channel: ChannelKind::Display,
            peer: local_peer,
        },
    )
    .await?;
    write_json_frame(
        &mut tls,
        &ControlMessage::DisplayAuth {
            sender_device_id: local_id,
            auth_token: secret,
            width: target.width as u16,
            height: target.height as u16,
            fps,
            monitor_name: target.friendly_name.clone(),
            allow_reverse_input,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::DisplayAuthAck {
            accepted: true,
            receiver_width,
            receiver_height,
            ..
        } => Ok((tls, receiver_width, receiver_height, peer_name)),
        ControlMessage::DisplayAuthAck {
            accepted: false,
            reason,
            ..
        } => bail!("对端拒绝扩展屏连接: {}", reason.unwrap_or_default()),
        other => bail!("意外的扩展屏握手响应: {other:?}"),
    }
}

/// Starts capturing a local (virtual/secondary) monitor and streaming lossless dirty tiles
/// over TLS 1.3 (`ChannelKind::Display`) to a paired peer PC acting as an extended monitor.
/// Supports automatic resolution matching to the peer's native screen, live geometry recovery,
/// optional reverse mouse/keyboard input from the viewer canvas, and automatic reconnection.
pub async fn start_display_host(
    state: Arc<AppState>,
    peer_id: Uuid,
    requested_monitor_id: Option<String>,
    requested_fps: Option<u8>,
) -> Result<()> {
    // Automatically pause KVM hooks so the mouse moves natively across the extended desktop.
    stop_kvm_session(&state).await;
    stop_display_session(&state).await;

    let displays = list_displays();
    if displays.is_empty() {
        bail!("未检测到可用的本地显示器");
    }

    let cfg_display = state.config.read().await.display.clone();
    let desired_id = requested_monitor_id.or(cfg_display.monitor_id);
    let mut target = desired_id
        .as_deref()
        .and_then(|id| displays.iter().find(|d| d.id == id).cloned())
        .or_else(|| displays.iter().find(|d| d.is_virtual).cloned())
        .or_else(|| displays.iter().find(|d| !d.is_primary).cloned())
        .unwrap_or_else(|| displays[0].clone());

    let fps = requested_fps.unwrap_or(cfg_display.fps).clamp(10, 60);
    let allow_reverse_input = cfg_display.allow_reverse_input;

    let (initial_tls, receiver_width, receiver_height, peer_name) =
        connect_display_tls(&state, peer_id, &target, fps, allow_reverse_input).await?;

    // Auto-match non-primary (virtual) display resolution to the peer's native screen for 1:1 sharpness.
    if cfg_display.auto_match_resolution && !target.is_primary {
        if let (Some(rw), Some(rh)) = (receiver_width, receiver_height) {
            if target.width != rw as u32 || target.height != rh as u32 {
                let target_id = target.id.clone();
                let matched = tokio::task::spawn_blocking(move || -> Option<DisplayInfo> {
                    let modes = list_display_modes(&target_id);
                    let best = find_best_matching_mode(&modes, rw as u32, rh as u32)?;
                    if set_monitor_resolution(&target_id, best.width, best.height, Some(best.refresh_hz)).is_ok() {
                        std::thread::sleep(std::time::Duration::from_millis(280));
                        list_displays().into_iter().find(|d| d.id == target_id)
                    } else {
                        None
                    }
                })
                .await
                .ok()
                .flatten();
                if let Some(updated) = matched {
                    info!(
                        monitor = %updated.id,
                        from = %format!("{}x{}", target.width, target.height),
                        to = %format!("{}x{}", updated.width, updated.height),
                        "auto-matched extended display resolution to peer native screen"
                    );
                    target = updated;
                }
            }
        }
    }

    let width = target.width as u16;
    let height = target.height as u16;
    let resolution_matched = receiver_width == Some(width) && receiver_height == Some(height);

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    *state.display_shutdown.write().await = Some(shutdown_tx);
    {
        let mut st = state.display_status.write().await;
        st.active = true;
        st.role = DisplayRole::Host;
        st.peer_id = Some(peer_id);
        st.peer_name = Some(peer_name.clone());
        st.monitor_id = Some(target.id.clone());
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
        st.resolution_matched = resolution_matched;
        st.last_error = None;
    }

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_capture_flag = stop_flag.clone();
    let force_kf_flag = Arc::new(AtomicBool::new(true));
    let capture_kf_flag = force_kf_flag.clone();
    // Bounded to 2 frames so capture naturally backpressures with zero latency buildup.
    let (frame_tx, mut frame_rx) = mpsc::channel::<(EncodedPacket, u64)>(2);
    let shared_target = Arc::new(std::sync::RwLock::new(target.clone()));
    let capture_target_lock = shared_target.clone();
    let capture_state = state.clone();

    std::thread::Builder::new()
        .name("linkdesk-display-capture".into())
        .spawn(move || {
            let mut active_mon = capture_target_lock.read().unwrap().clone();
            let mut capturer = match MonitorCapturer::new(&active_mon) {
                Ok(c) => c,
                Err(err) => {
                    let msg = format!("初始化抓屏失败: {err}");
                    if let Ok(mut st) = capture_state.display_status.try_write() {
                        st.last_error = Some(msg);
                    }
                    return;
                }
            };
            let (mut cw, mut ch) = capturer.dimensions();
            let mut encoder = TileEncoder::new(cw, ch);
            let frame_interval = std::time::Duration::from_micros(1_000_000 / fps as u64);
            let mut last_geo_check = Instant::now();
            let mut idle_skipped: u64 = 0;

            while !stop_capture_flag.load(Ordering::Relaxed) {
                let tick = Instant::now();

                // Periodically detect live resolution/position changes so mid-stream edits recover cleanly.
                if last_geo_check.elapsed() >= std::time::Duration::from_millis(1200) {
                    last_geo_check = Instant::now();
                    if let Some(fresh) = list_displays().into_iter().find(|d| d.id == active_mon.id) {
                        if fresh.x != active_mon.x
                            || fresh.y != active_mon.y
                            || fresh.width != active_mon.width
                            || fresh.height != active_mon.height
                        {
                            if let Ok(new_cap) = MonitorCapturer::new(&fresh) {
                                capturer = new_cap;
                                (cw, ch) = capturer.dimensions();
                                encoder = TileEncoder::new(cw, ch);
                                active_mon = fresh.clone();
                                *capture_target_lock.write().unwrap() = fresh;
                                capture_kf_flag.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }

                let want_kf = capture_kf_flag.swap(false, Ordering::Relaxed);
                let (stream_mode, video_quality) = capture_state
                    .config
                    .try_read()
                    .map(|c| (c.display.stream_mode, c.display.video_quality))
                    .unwrap_or((linkdesk_display_engine::DisplayStreamMode::Auto, 78));
                match capturer.capture_bgra() {
                    Ok(bgra) => match encoder.encode_bgra_adaptive(
                        cw,
                        ch,
                        bgra,
                        want_kf,
                        stream_mode,
                        video_quality,
                    ) {
                        Ok(Some(packet)) => {
                            let skipped = std::mem::take(&mut idle_skipped);
                            if frame_tx.blocking_send((packet, skipped)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {
                            idle_skipped = idle_skipped.saturating_add(1);
                        }
                        Err(err) => {
                            debug!(%err, "display tile encode error");
                        }
                    },
                    Err(err) => {
                        debug!(%err, "display capture error");
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
                let elapsed = tick.elapsed();
                if elapsed < frame_interval {
                    std::thread::sleep(frame_interval - elapsed);
                }
            }
        })?;

    let state_bg = state.clone();
    let status_target_lock = shared_target.clone();
    let kf_on_reconnect = force_kf_flag.clone();
    tokio::spawn(async move {
        let mut active_tls = Some(initial_tls);
        let mut reconnect_attempts: u32 = 0;

        loop {
            let tls = match active_tls.take() {
                Some(t) => t,
                None => {
                    let allow_reconn = state_bg.config.read().await.display.auto_reconnect;
                    if !allow_reconn || reconnect_attempts >= 10 {
                        break;
                    }
                    reconnect_attempts += 1;
                    {
                        let mut st = state_bg.display_status.write().await;
                        if st.role == DisplayRole::Host {
                            st.actual_fps = 0.0;
                            st.bandwidth_bps = 0;
                            st.last_error = Some(format!(
                                "扩展副屏链路中断，正在重连 ({reconnect_attempts}/10)…"
                            ));
                        }
                    }
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(2500)) => {}
                    }
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    let cur_mon = status_target_lock.read().unwrap().clone();
                    match connect_display_tls(
                        &state_bg,
                        peer_id,
                        &cur_mon,
                        fps,
                        allow_reverse_input,
                    )
                    .await
                    {
                        Ok((new_tls, _, _, _)) => {
                            reconnect_attempts = 0;
                            kf_on_reconnect.store(true, Ordering::Relaxed);
                            let mut st = state_bg.display_status.write().await;
                            if st.role == DisplayRole::Host {
                                st.last_error = None;
                            }
                            new_tls
                        }
                        Err(_) => continue,
                    }
                }
            };

            let (mut reader, mut writer) = tokio::io::split(tls);
            let input_target_lock = status_target_lock.clone();
            let kf_from_viewer = kf_on_reconnect.clone();
            let reverse_input_task = tokio::spawn(async move {
                while let Ok(ev) = read_json_frame::<_, DisplayInputEvent>(&mut reader).await {
                    match ev {
                        DisplayInputEvent::RequestKeyframe => {
                            kf_from_viewer.store(true, Ordering::Relaxed);
                        }
                        other if allow_reverse_input => {
                            let mon = input_target_lock.read().unwrap().clone();
                            inject_display_input(&mon, &other);
                        }
                        _ => {}
                    }
                }
            });

            let mut stat_window = Instant::now();
            let mut frames_sent: u32 = 0;
            let mut bytes_sent: u64 = 0;
            let mut raw_bytes_sent: u64 = 0;
            let mut tiles_sent: u32 = 0;
            let mut total_idle_skipped: u64 = 0;
            let mut manual_stop = false;

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            manual_stop = true;
                            break;
                        }
                    }
                    maybe_pkt = frame_rx.recv() => {
                        let Some((pkt, skipped)) = maybe_pkt else {
                            manual_stop = true;
                            break;
                        };
                        total_idle_skipped = total_idle_skipped.saturating_add(skipped);
                        let nbytes = pkt.compressed.len() as u64;
                        if let Err(err) = write_binary_frame(&mut writer, &pkt.compressed).await {
                            debug!(%err, "extended display host send failed");
                            break;
                        }
                        frames_sent += 1;
                        bytes_sent += nbytes;
                        raw_bytes_sent += pkt.raw_bytes as u64;
                        tiles_sent = tiles_sent.saturating_add(pkt.dirty_tiles as u32);
                        let last_codec = pkt.codec;

                        let elapsed = stat_window.elapsed().as_secs_f32();
                        if elapsed >= 1.0 {
                            let cur_mon = status_target_lock.read().unwrap().clone();
                            let mut st = state_bg.display_status.write().await;
                            if st.active && st.role == DisplayRole::Host {
                                st.actual_fps = frames_sent as f32 / elapsed;
                                st.bandwidth_bps = (bytes_sent as f32 / elapsed) as u64;
                                st.raw_bandwidth_bps = (raw_bytes_sent as f32 / elapsed) as u64;
                                st.dirty_tiles_per_sec = (tiles_sent as f32 / elapsed) as u32;
                                st.frames_skipped_idle = total_idle_skipped;
                                st.active_codec = last_codec.to_string();
                                st.width = cur_mon.width as u16;
                                st.height = cur_mon.height as u16;
                                st.resolution_matched = st.receiver_width == Some(st.width)
                                    && st.receiver_height == Some(st.height);
                            }
                            stat_window = Instant::now();
                            frames_sent = 0;
                            bytes_sent = 0;
                            raw_bytes_sent = 0;
                            tiles_sent = 0;
                        }
                    }
                }
            }

            reverse_input_task.abort();
            if manual_stop {
                break;
            }
        }

        stop_flag.store(true, Ordering::Relaxed);
        let mut st = state_bg.display_status.write().await;
        if st.role == DisplayRole::Host {
            *st = DisplaySessionStatus::default();
        }
    });

    info!(
        peer = %peer_name,
        monitor = %target.id,
        width,
        height,
        fps,
        allow_reverse_input,
        resolution_matched,
        "extended display host streaming started"
    );
    Ok(())
}

/// Push local LinkDesk Release binaries (`linkdesk-daemon.exe` + `linkdesk-desktop.exe`)
/// to a paired trusted peer over the existing TLS 1.3 data channel for one-click hot update.
pub async fn push_peer_update(
    state: &AppState,
    peer_id: Uuid,
    dry_run: bool,
) -> Result<PeerUpdatePushResult> {
    let build = inspect_local_build();
    let Some(desktop_path) = build.desktop_path.clone() else {
        bail!("未在本机 daemon 同级目录找到 linkdesk-desktop.exe，无法推送完整双端更新包");
    };
    let Some(desktop_sha256) = build.desktop_sha256.clone() else {
        bail!("无法读取 linkdesk-desktop.exe 校验和");
    };
    let desktop_size = build.desktop_size.unwrap_or(0);
    if !build.can_push_update || desktop_size == 0 || build.daemon_size == 0 {
        bail!("本机二进制构建信息不完整，无法推送热更新");
    }

    let (ip, _, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线（地址未知）")?;
    let local_id = state.config.read().await.device_id.0;

    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::PushPeerUpdate {
            sender_device_id: local_id,
            auth_token: secret,
            app_version: build.app_version.clone(),
            build_fingerprint: build.build_fingerprint.clone(),
            daemon_size: build.daemon_size,
            daemon_sha256: build.daemon_sha256.clone(),
            desktop_size,
            desktop_sha256: desktop_sha256.clone(),
            dry_run,
        },
    )
    .await?;

    let ready: DataStreamResponse = read_json_frame(&mut tls).await.map_err(|err| {
        anyhow::anyhow!(
            "对端未响应热更新握手（{err}）。若对端仍为旧版本，请先在对端运行一次 update.ps1 升级，之后即可永久一键热更新。"
        )
    })?;

    match ready {
        DataStreamResponse::UpdateReady => {}
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("对端返回了意外的热更新响应: {other:?}"),
    }

    stream_file_exact(&mut tls, Path::new(&build.daemon_path), build.daemon_size).await?;
    stream_file_exact(&mut tls, Path::new(&desktop_path), desktop_size).await?;
    tls.flush().await?;

    match read_json_frame(&mut tls).await? {
        DataStreamResponse::UpdateAccepted {
            staging_only,
            message,
        } => {
            let bytes_transferred = build.daemon_size + desktop_size;
            info!(
                peer = %peer_name,
                bytes = bytes_transferred,
                fingerprint = %build.build_fingerprint,
                dry_run,
                "peer hot update accepted"
            );
            Ok(PeerUpdatePushResult {
                peer_id,
                peer_name,
                app_version: build.app_version,
                build_fingerprint: build.build_fingerprint,
                bytes_transferred,
                daemon_sha256: build.daemon_sha256,
                desktop_sha256,
                staging_only,
                message,
            })
        }
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("对端返回了意外的热更新结果: {other:?}"),
    }
}

async fn stream_file_exact<W>(writer: &mut W, path: &Path, expected_size: u64) -> Result<()>
where
    W: AsyncWriteExt + Unpin,
{
    let mut file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("failed to open {}", path.display()))?;
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut sent: u64 = 0;
    while sent < expected_size {
        let to_read = ((expected_size - sent) as usize).min(buf.len());
        let n = file.read(&mut buf[..to_read]).await?;
        if n == 0 {
            bail!(
                "local binary {} truncated during stream ({sent}/{expected_size})",
                path.display()
            );
        }
        writer.write_all(&buf[..n]).await?;
        sent += n as u64;
    }
    Ok(())
}
