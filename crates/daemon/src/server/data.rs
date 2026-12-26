//! Authenticated bulk file, tunnel, audio PCM, and hot-update data streams.

use super::*;

pub(super) async fn handle_data_conn(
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

pub(super) async fn receive_verified_binary<S>(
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
