//! KVM input/clipboard and extended virtual display TLS 1.3 server streams.

use super::*;

pub(super) async fn handle_kvm_server_conn(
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

pub(super) async fn handle_display_server_conn(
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
