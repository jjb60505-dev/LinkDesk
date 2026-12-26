//! Outbound extended virtual display host and peer hot self-update client.

use super::*;

/// Stops any active Extended Display host or viewer session.
pub async fn stop_display_session(state: &AppState) {
    if let Some(tx) = state.display_shutdown.write().await.take() {
        let _ = tx.send(true);
    }
    *state.display_input_tx.write().await = None;
    let mut st = state.display_status.write().await;
    *st = DisplaySessionStatus::default();
}

pub(super) async fn connect_display_tls(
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
