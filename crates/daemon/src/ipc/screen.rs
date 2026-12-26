//! Screen brightness, eye-care color temperature, and quick action IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct ScreenControlQuery {
    #[serde(default)]
    peer_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(super) struct ScreenControlBothResponse {
    local: ScreenControlState,
    remote: Option<ScreenControlState>,
    remote_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ScreenControlApplyReq {
    host: String,
    #[serde(flatten)]
    patch: ScreenControlPatch,
}

#[derive(Debug, Deserialize)]
pub(super) struct ScreenControlSyncReq {
    peer_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub(super) struct ScreenControlActionReq {
    host: String,
    action: QuickScreenAction,
}

pub(super) async fn get_screen_control_state(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ScreenControlQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let local = state.local_screen_control_state().await;
    let (remote, remote_error) = if let Some(pid) = query.peer_id {
        match tokio::time::timeout(
            std::time::Duration::from_secs(3),
            client::remote_screen_control_state(&state, pid),
        )
        .await
        {
            Ok(Ok(st)) => (Some(st), None),
            Ok(Err(err)) => (None, Some(err.to_string())),
            Err(_) => (None, Some("获取对端屏幕控制状态超时".into())),
        }
    } else {
        (None, None)
    };
    Json(ScreenControlBothResponse {
        local,
        remote,
        remote_error,
    })
    .into_response()
}

pub(super) async fn post_screen_control_apply(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ScreenControlApplyReq>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if req.host == "local" {
        match state.apply_local_screen_control(req.patch).await {
            Ok(st) => Json(st).into_response(),
            Err(err) => bad_request(err.to_string()),
        }
    } else {
        let Ok(peer_id) = Uuid::parse_str(&req.host) else {
            return bad_request("无效的 peer_id");
        };
        match client::remote_apply_screen_control(&state, peer_id, req.patch).await {
            Ok(st) => Json(st).into_response(),
            Err(err) => bad_request(err.to_string()),
        }
    }
}

pub(super) async fn post_screen_control_sync(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ScreenControlSyncReq>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let local = state.local_screen_control_state().await;
    let patch = ScreenControlPatch {
        brightness: Some(local.brightness),
        eye_care_enabled: Some(local.eye_care_enabled),
        eye_care_strength: Some(local.eye_care_strength),
        volume: None,
        muted: None,
    };
    match client::remote_apply_screen_control(&state, req.peer_id, patch).await {
        Ok(remote) => Json(serde_json::json!({ "ok": true, "local": local, "remote": remote }))
            .into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_screen_control_action(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ScreenControlActionReq>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if req.host == "local" {
        let mgr = state.screen_ctrl.clone();
        let act = req.action;
        match tokio::task::spawn_blocking(move || mgr.execute_quick_action(act)).await {
            Ok(Ok(())) => {
                if act == QuickScreenAction::ResetDisplay {
                    {
                        let mut cfg = state.config.write().await;
                        cfg.screen_prefs.brightness = Some(100);
                        cfg.screen_prefs.eye_care_enabled = false;
                        cfg.screen_prefs.eye_care_strength = 45;
                    }
                    let _ = state.persist_config().await;
                }
                Json(serde_json::json!({ "ok": true })).into_response()
            }
            Ok(Err(err)) => bad_request(err.to_string()),
            Err(err) => bad_request(err.to_string()),
        }
    } else {
        let Ok(peer_id) = Uuid::parse_str(&req.host) else {
            return bad_request("无效的 peer_id");
        };
        match client::remote_execute_quick_screen_action(&state, peer_id, req.action).await {
            Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
            Err(err) => bad_request(err.to_string()),
        }
    }
}

pub(super) async fn post_screen_control_toggle_eye_care_both(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let cur = state.local_screen_control_state().await;
    let next_enabled = !cur.eye_care_enabled;
    let strength = if cur.eye_care_strength == 0 {
        45
    } else {
        cur.eye_care_strength
    };
    let patch = ScreenControlPatch {
        brightness: None,
        eye_care_enabled: Some(next_enabled),
        eye_care_strength: Some(strength),
        volume: None,
        muted: None,
    };
    let local = match state.apply_local_screen_control(patch.clone()).await {
        Ok(st) => st,
        Err(err) => return bad_request(err.to_string()),
    };

    // Best-effort sync to all currently online trusted peers
    let peer_ids: Vec<Uuid> = {
        let discovered = state.discovered_peers.read().await;
        let cfg = state.config.read().await;
        cfg.trusted_peers
            .keys()
            .filter(|id| discovered.contains_key(id))
            .copied()
            .collect()
    };
    let mut synced_peers = 0usize;
    for pid in peer_ids {
        if client::remote_apply_screen_control(&state, pid, patch.clone())
            .await
            .is_ok()
        {
            synced_peers += 1;
        }
    }

    Json(serde_json::json!({
        "ok": true,
        "eye_care_enabled": local.eye_care_enabled,
        "synced_peers": synced_peers,
        "local": local,
    }))
    .into_response()
}
