//! Outbound KVM input and clipboard TLS 1.3 client session.

use super::*;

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

pub(super) async fn connect_kvm_tls(state: &AppState, peer_id: Uuid) -> Result<TlsStream<TcpStream>> {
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
