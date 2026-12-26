//! Extended virtual display, driver toggle, resolution, and WebSocket stream IPC handlers.

use super::*;

pub(super) async fn post_display_keyframe(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if let Some(tx) = state.display_input_tx.read().await.as_ref() {
        let _ = tx.send(DisplayInputEvent::RequestKeyframe);
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Debug, Serialize)]
pub(super) struct DisplayInfoResponse {
    pub(super) config: DisplayConfig,
    pub(super) status: DisplaySessionStatus,
    pub(super) monitors: Vec<DisplayInfo>,
    pub(super) virtual_driver: VirtualDriverStatus,
}

#[derive(Debug, Deserialize)]
pub(super) struct ToggleDriverRequest {
    enable: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct ExtendDisplayRequest {
    monitor_id: Option<String>,
    side: Option<MonitorSide>,
}

#[derive(Debug, Deserialize)]
pub(super) struct StartDisplayRequest {
    peer_id: Uuid,
    monitor_id: Option<String>,
    fps: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DisplayModesQuery {
    monitor_id: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct SetResolutionRequest {
    monitor_id: String,
    width: u32,
    height: u32,
    refresh_hz: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WsAuthQuery {
    token: Option<String>,
}

pub(super) async fn cached_virtual_driver(state: &AppState, force_refresh: bool) -> VirtualDriverStatus {
    if !force_refresh {
        let guard = state.cached_vdd_status.read().await;
        if let Some((at, status)) = guard.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(15) {
                return status.clone();
            }
        }
    }
    let fresh = tokio::task::spawn_blocking(detect_virtual_driver)
        .await
        .unwrap_or_default();
    *state.cached_vdd_status.write().await = Some((std::time::Instant::now(), fresh.clone()));
    fresh
}

pub(super) async fn get_display_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let config = state.config.read().await.display.clone();
    let status = state.display_status.read().await.clone();
    let monitors = list_displays();
    let virtual_driver = cached_virtual_driver(&state, false).await;
    Json(DisplayInfoResponse {
        config,
        status,
        monitors,
        virtual_driver,
    })
    .into_response()
}

pub(super) async fn update_display_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(next): Json<DisplayConfig>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    state.config.write().await.display = next.clone();
    let _ = state.persist_config().await;
    let status = state.display_status.read().await.clone();
    let monitors = list_displays();
    let virtual_driver = cached_virtual_driver(&state, false).await;
    Json(DisplayInfoResponse {
        config: next,
        status,
        monitors,
        virtual_driver,
    })
    .into_response()
}

pub(super) async fn post_toggle_virtual_driver(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ToggleDriverRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let res = tokio::task::spawn_blocking(move || toggle_virtual_driver(req.enable)).await;
    match res {
        Ok(Ok(vdd)) => {
            *state.cached_vdd_status.write().await = Some((std::time::Instant::now(), vdd.clone()));
            let monitors = list_displays();
            Json(serde_json::json!({
                "ok": true,
                "virtual_driver": vdd,
                "monitors": monitors,
            }))
            .into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_extend_display(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ExtendDisplayRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<DisplayInfo>> {
        let _ = apply_extend_topology();
        if let (Some(mon_id), Some(side)) = (req.monitor_id.as_deref(), req.side) {
            position_monitor(mon_id, side)?;
        }
        Ok(list_displays())
    })
    .await;
    match res {
        Ok(Ok(monitors)) => Json(serde_json::json!({ "ok": true, "monitors": monitors })).into_response(),
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_start_display(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartDisplayRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::start_display_host(state.clone(), req.peer_id, req.monitor_id, req.fps).await {
        Ok(()) => {
            let status = state.display_status.read().await.clone();
            Json(serde_json::json!({ "ok": true, "status": status })).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_stop_display(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    client::stop_display_session(&state).await;
    let status = state.display_status.read().await.clone();
    Json(serde_json::json!({ "ok": true, "status": status })).into_response()
}

pub(super) async fn get_display_modes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<DisplayModesQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let mon_id = query.monitor_id;
    let modes = tokio::task::spawn_blocking(move || list_display_modes(&mon_id))
        .await
        .unwrap_or_default();
    Json(modes).into_response()
}

pub(super) async fn post_set_display_resolution(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SetResolutionRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<DisplayInfo>> {
        set_monitor_resolution(&req.monitor_id, req.width, req.height, req.refresh_hz)?;
        std::thread::sleep(std::time::Duration::from_millis(200));
        Ok(list_displays())
    })
    .await;
    match res {
        Ok(Ok(monitors)) => {
            Json(serde_json::json!({ "ok": true, "monitors": monitors })).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn display_ws(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<WsAuthQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !check_auth_or_query(&headers, query.token.as_deref(), &state.ipc_token) {
        return unauthorized();
    }
    ws.on_upgrade(move |socket| handle_display_ws(socket, state))
}

pub(super) async fn handle_display_ws(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.display_frame_tx.subscribe();

    // Immediately push full framebuffer snapshot so newly opened viewer renders instantaneously.
    let initial_snapshot = {
        let dec = state.display_decoder.lock().unwrap();
        dec.snapshot_packet()
    };
    if let Some(snap) = initial_snapshot {
        if socket.send(Message::Binary(snap.into())).await.is_err() {
            return;
        }
    }

    loop {
        tokio::select! {
            recv = rx.recv() => {
                match recv {
                    Ok(frame) => {
                        if socket.send(Message::Binary(frame.as_ref().clone().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let snap = {
                            let dec = state.display_decoder.lock().unwrap();
                            dec.snapshot_packet()
                        };
                        if let Some(snap) = snap {
                            if socket.send(Message::Binary(snap.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(ev) = serde_json::from_str::<DisplayInputEvent>(txt.as_str()) {
                            if let Some(tx) = state.display_input_tx.read().await.as_ref() {
                                let _ = tx.send(ev);
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
