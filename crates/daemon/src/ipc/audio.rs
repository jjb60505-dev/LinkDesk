//! Pure WASAPI audio matrix, device/session controls, and routing IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct AudioStateQuery {
    #[serde(default)]
    peer_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(super) struct AudioMatrixStateResponse {
    config: AudioConfig,
    local_inventory: AudioInventorySnapshot,
    remote_inventory: Option<AudioInventorySnapshot>,
    remote_error: Option<String>,
    routes: Vec<AudioRouteStatus>,
    inbound: Vec<InboundAudioStreamView>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SetAudioEndpointReq {
    host: String,
    device_id: String,
    #[serde(default)]
    volume: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SetAudioSessionReq {
    host: String,
    pid: u32,
    #[serde(default)]
    volume: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateAudioTargetReq {
    #[serde(default)]
    gain: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
    #[serde(default)]
    delay_ms: Option<u16>,
}

pub(super) async fn get_audio_state(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<AudioStateQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let (hostname, config) = {
        let cfg = state.config.read().await;
        (cfg.display_name.clone(), cfg.audio.clone())
    };
    let local_inventory =
        tokio::task::spawn_blocking(move || enumerate_audio_inventory(&hostname))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();

    let (remote_inventory, remote_error) = if let Some(pid) = query.peer_id {
        match tokio::time::timeout(
            std::time::Duration::from_secs(3),
            client::remote_audio_inventory(&state, pid),
        )
        .await
        {
            Ok(Ok(inv)) => (Some(inv), None),
            Ok(Err(err)) => (None, Some(err.to_string())),
            Err(_) => (None, Some("获取对端音频设备超时（对端可能离线或版本未更新）".into())),
        }
    } else {
        (None, None)
    };

    let routes = state.audio_hub.list_routes().await;
    let inbound = state.audio_hub.list_inbound().await;

    Json(AudioMatrixStateResponse {
        config,
        local_inventory,
        remote_inventory,
        remote_error,
        routes,
        inbound,
    })
    .into_response()
}

pub(super) async fn post_audio_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(cfg): Json<AudioConfig>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let prev_saved = state.config.read().await.audio.saved_routes.clone();
    let mut next_cfg = cfg;
    if next_cfg.saved_routes.is_empty() && !prev_saved.is_empty() {
        next_cfg.saved_routes = prev_saved;
    }
    state.config.write().await.audio = next_cfg.clone();
    if let Err(err) = state.persist_config().await {
        return bad_request(format!("保存音频配置失败: {err}"));
    }
    if !next_cfg.allow_peer_audio {
        let inbound_list = state.audio_hub.list_inbound().await;
        for item in inbound_list {
            state.audio_hub.stop_inbound(item.stream_id).await;
        }
    } else if !next_cfg.allow_peer_mic_capture {
        let inbound_list = state.audio_hub.list_inbound().await;
        for item in inbound_list {
            if item.is_microphone {
                state.audio_hub.stop_inbound(item.stream_id).await;
            }
        }
    }
    Json(next_cfg).into_response()
}

pub(super) async fn post_audio_endpoint_state(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SetAudioEndpointReq>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if req.host == "local" {
        let dev = req.device_id;
        let vol = req.volume;
        let muted = req.muted;
        match tokio::task::spawn_blocking(move || set_endpoint_state(&dev, vol, muted)).await {
            Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
            Ok(Err(err)) => bad_request(err.to_string()),
            Err(err) => bad_request(err.to_string()),
        }
    } else {
        let Ok(peer_id) = Uuid::parse_str(&req.host) else {
            return bad_request("无效的 peer_id");
        };
        match client::remote_set_audio_endpoint_state(
            &state,
            peer_id,
            req.device_id,
            req.volume,
            req.muted,
        )
        .await
        {
            Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
            Err(err) => bad_request(err.to_string()),
        }
    }
}

pub(super) async fn post_audio_session_state(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SetAudioSessionReq>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if req.host == "local" {
        let pid = req.pid;
        let vol = req.volume;
        let muted = req.muted;
        match tokio::task::spawn_blocking(move || set_session_state(pid, vol, muted)).await {
            Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
            Ok(Err(err)) => bad_request(err.to_string()),
            Err(err) => bad_request(err.to_string()),
        }
    } else {
        let Ok(peer_id) = Uuid::parse_str(&req.host) else {
            return bad_request("无效的 peer_id");
        };
        match client::remote_set_audio_session_state(
            &state,
            peer_id,
            req.pid,
            req.volume,
            req.muted,
        )
        .await
        {
            Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
            Err(err) => bad_request(err.to_string()),
        }
    }
}

pub(super) async fn post_audio_route(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(spec): Json<AudioRouteSpec>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.audio_hub.start_route(&state, spec).await {
        Ok(status) => {
            state.persist_audio_routes().await;
            Json(status).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn delete_audio_route(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(route_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let stopped = state.audio_hub.stop_route(route_id).await;
    state.persist_audio_routes().await;
    Json(serde_json::json!({ "ok": true, "stopped": stopped })).into_response()
}

pub(super) async fn post_audio_route_target(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(route_id): Path<Uuid>,
    Json(target): Json<AudioRouteTargetSpec>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.audio_hub.add_target(&state, route_id, target).await {
        Ok(status) => {
            state.persist_audio_routes().await;
            Json(status).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn patch_audio_route_target(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((route_id, target_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateAudioTargetReq>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state
        .audio_hub
        .update_target(route_id, target_id, req.gain, req.muted, req.delay_ms)
        .await
    {
        Ok(()) => {
            state.persist_audio_routes().await;
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn delete_audio_route_target(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((route_id, target_id)): Path<(Uuid, Uuid)>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.audio_hub.remove_target(route_id, target_id).await {
        Ok(route_closed) => {
            state.persist_audio_routes().await;
            Json(serde_json::json!({ "ok": true, "route_closed": route_closed })).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn delete_audio_inbound(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(stream_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let stopped = state.audio_hub.stop_inbound(stream_id).await;
    Json(serde_json::json!({ "ok": true, "stopped": stopped })).into_response()
}

pub(super) async fn post_audio_stop_all(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let (routes_stopped, inbound_stopped) = state.audio_hub.stop_all().await;
    state.persist_audio_routes().await;
    Json(serde_json::json!({
        "ok": true,
        "routes_stopped": routes_stopped,
        "inbound_stopped": inbound_stopped,
    }))
    .into_response()
}

pub(super) async fn post_audio_open_system_mixer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", "ms-settings:apps-volume"])
            .spawn();
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

// ---- Dual-PC Screen Control (Brightness, Eye-Care, Quick Power) IPC ----
