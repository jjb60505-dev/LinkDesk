//! Device discovery, pairing, status, and peer hot-update IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct RenameDeviceRequest {
    display_name: String,
}

pub(super) async fn patch_device_name(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RenameDeviceRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let clean = req.display_name.trim();
    if clean.is_empty() || clean.chars().count() > 48 {
        return bad_request("设备名称长度需在 1 到 48 个字符之间");
    }
    {
        let mut cfg = state.config.write().await;
        cfg.display_name = clean.to_string();
    }
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(serde_json::json!({ "ok": true, "display_name": clean })).into_response()
}

pub(super) async fn get_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(build_status_response(&state).await).into_response()
}

pub(super) async fn get_peers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let mut peers: Vec<DiscoveredPeer> = state
        .discovered_peers
        .read()
        .await
        .values()
        .cloned()
        .collect();
    peers.sort_by_key(|a| std::cmp::Reverse(a.direct_link_hint));
    Json(peers).into_response()
}

pub(super) async fn get_trusted_peers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let discovered = state.discovered_peers.read().await;
    let cfg = state.config.read().await;
    let mut list: Vec<TrustedPeerView> = cfg
        .trusted_peers
        .values()
        .map(|p| {
            let disc = discovered.get(&p.device_id.0);
            TrustedPeerView {
                device_id: p.device_id.0,
                display_name: p.display_name.clone(),
                cert_fingerprint: p.cert_fingerprint.clone(),
                last_known_ip: disc
                    .map(|d| d.addr.ip().to_string())
                    .or_else(|| p.last_known_ip.clone()),
                control_port: p.control_port,
                data_port: p.data_port,
                paired_at: p.paired_at,
                online: disc.is_some(),
                app_version: disc
                    .map(|d| d.peer.app_version.clone())
                    .filter(|s| !s.is_empty()),
                build_fingerprint: disc
                    .map(|d| d.peer.build_fingerprint.clone())
                    .filter(|s| !s.is_empty()),
            }
        })
        .collect();
    list.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.display_name.cmp(&b.display_name)));
    Json(list).into_response()
}

pub(super) async fn remove_trusted_peer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(device_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let removed = state.config.write().await.trusted_peers.remove(&device_id);
    if removed.is_some() {
        let _ = state.persist_config().await;
        Json(serde_json::json!({ "ok": true })).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "trusted peer not found" })),
        )
            .into_response()
    }
}

pub(super) async fn probe_peer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ProbePeerRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let Ok(ip) = req.ip.trim().parse() else {
        return bad_request("invalid IP address");
    };
    let peer = state.local_peer_summary().await;
    let port = state.config.read().await.discovery_port;
    match probe_manual_peer(&peer, ip, port).await {
        Ok(()) => Json(serde_json::json!({ "ok": true, "probed": req.ip })).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn start_pair(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartPairRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::start_pairing(
        state.clone(),
        req.device_id,
        req.display_name,
        req.ip,
        req.control_port,
        req.cert_fingerprint,
    )
    .await
    {
        Ok(code) => Json(serde_json::json!({ "ok": true, "pairing_code": code })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn get_pending_pairings(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<PendingPairingView> = state
        .pending_pairings
        .read()
        .await
        .values()
        .map(|p| p.view.clone())
        .collect();
    Json(list).into_response()
}

pub(super) async fn get_pair_attempts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<PairAttemptStatus> = state.pair_attempts.read().await.values().cloned().collect();
    Json(list).into_response()
}

pub(super) async fn respond_pair(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RespondPairRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let entry = state.pending_pairings.write().await.remove(&req.device_id);
    if let Some(pending) = entry {
        let _ = pending.responder.send(req.accept);
        Json(serde_json::json!({ "ok": true, "accepted": req.accept })).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no pending pairing for device" })),
        )
            .into_response()
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdatePolicyRequest {
    allow_peer_updates: bool,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct PushPeerUpdateRequest {
    #[serde(default)]
    dry_run: bool,
}

pub(super) async fn get_system_build_info(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let view = crate::updater::LocalBuildView {
        build: state.build_info.clone(),
        allow_peer_updates: state.config.read().await.allow_peer_updates,
    };
    Json(view).into_response()
}

pub(super) async fn post_system_update_policy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdatePolicyRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    {
        let mut cfg = state.config.write().await;
        cfg.allow_peer_updates = req.allow_peer_updates;
    }
    if let Err(err) = state.persist_config().await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("保存更新策略失败: {err}") })),
        )
            .into_response();
    }
    let view = crate::updater::LocalBuildView {
        build: state.build_info.clone(),
        allow_peer_updates: req.allow_peer_updates,
    };
    Json(view).into_response()
}

pub(super) async fn post_system_push_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    body: Option<Json<PushPeerUpdateRequest>>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let dry_run = body.map(|b| b.dry_run).unwrap_or(false);
    match client::push_peer_update(&state, peer_id, dry_run).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_system_shutdown(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let exit_state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        client::stop_kvm_session(&exit_state).await;
        client::stop_display_session(&exit_state).await;
        let _ = exit_state.audio_hub.stop_all().await;
        exit_state.screen_ctrl.restore_on_shutdown();
        let _ = exit_state.tunnels.close_all().await;
        let _ = exit_state.watch_sync.stop_all().await;
        let _ = tokio::fs::remove_file(crate::config::runtime_info_path(&exit_state.state_dir))
            .await;
        std::process::exit(0);
    });
    Json(serde_json::json!({ "ok": true, "message": "linkdesk-daemon 正在平滑关闭" }))
        .into_response()
}
