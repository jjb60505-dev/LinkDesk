//! Control-plane TLS 1.3 message dispatcher.

use super::*;

pub(super) async fn handle_control_conn(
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
