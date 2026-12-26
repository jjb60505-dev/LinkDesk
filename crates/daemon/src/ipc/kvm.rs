//! KVM control, conflict detection, and clipboard IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct SetKvmLockRequest {
    locked: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct PushClipboardRequest {
    peer_id: Uuid,
    text: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct StartKvmRequest {
    peer_id: Uuid,
}

#[derive(Debug, Serialize)]
pub(super) struct KvmInfoResponse {
    pub(super) config: KvmConfig,
    pub(super) status: KvmStatus,
    pub(super) conflicts: Vec<ConflictingApp>,
}

pub(super) async fn cached_kvm_conflicts(state: &AppState, force_refresh: bool) -> Vec<ConflictingApp> {
    if !force_refresh {
        let guard = state.cached_conflicts.read().await;
        if let Some((at, list)) = guard.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(12) {
                return list.clone();
            }
        }
    }
    let fresh = tokio::task::spawn_blocking(detect_conflicting_kvm_apps)
        .await
        .unwrap_or_default();
    *state.cached_conflicts.write().await = Some((std::time::Instant::now(), fresh.clone()));
    fresh
}

pub(super) async fn get_kvm_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let config = state.config.read().await.kvm.clone();
    let status = state.kvm_status.read().await.clone();
    let conflicts = cached_kvm_conflicts(&state, false).await;
    Json(KvmInfoResponse {
        config,
        status,
        conflicts,
    })
    .into_response()
}

pub(super) async fn get_kvm_conflicts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let conflicts = cached_kvm_conflicts(&state, true).await;
    Json(conflicts).into_response()
}

pub(super) async fn update_kvm_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(next): Json<KvmConfig>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    state.config.write().await.kvm = next.clone();
    let _ = state.persist_config().await;
    let status = state.kvm_status.read().await.clone();
    let conflicts = cached_kvm_conflicts(&state, false).await;
    Json(KvmInfoResponse {
        config: next,
        status,
        conflicts,
    })
    .into_response()
}

pub(super) async fn get_clipboard_history(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let items: Vec<ClipboardHistoryItem> =
        state.clipboard_history.read().await.iter().cloned().collect();
    Json(items).into_response()
}

pub(super) async fn apply_clipboard_history_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let found = state
        .clipboard_history
        .read()
        .await
        .iter()
        .find(|i| i.id == item_id)
        .cloned();
    let Some(item) = found else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "clipboard item not found" })),
        )
            .into_response();
    };

    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let guard = ClipboardGuard::new();
        if item.kind == "image" {
            if let Some(b64) = item.png_base64.as_deref() {
                guard.set_image_from_remote(b64, "")?;
            }
        } else if let Some(txt) = item.text.as_deref() {
            let h = hash_clipboard_text(txt);
            guard.set_text_from_remote(txt, &h)?;
        }
        Ok(())
    })
    .await;

    match res {
        Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn clear_clipboard_history(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    state.clipboard_history.write().await.clear();
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub(super) async fn start_kvm(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartKvmRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::start_kvm_session(state.clone(), req.peer_id).await {
        Ok(()) => {
            let status = state.kvm_status.read().await.clone();
            Json(serde_json::json!({ "ok": true, "status": status })).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn stop_kvm(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    client::stop_kvm_session(&state).await;
    let mut status = state.kvm_status.read().await.clone();
    status.cursor_locked = false;
    Json(serde_json::json!({ "ok": true, "status": status })).into_response()
}

pub(super) async fn post_kvm_lock(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SetKvmLockRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    linkdesk_kvm_engine::set_cursor_locked(req.locked);
    let mut status = state.kvm_status.read().await.clone();
    status.cursor_locked = linkdesk_kvm_engine::is_cursor_locked();
    Json(serde_json::json!({ "ok": true, "status": status })).into_response()
}

pub(super) async fn post_kvm_toggle_lock(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let next = !linkdesk_kvm_engine::is_cursor_locked();
    linkdesk_kvm_engine::set_cursor_locked(next);
    let mut status = state.kvm_status.read().await.clone();
    status.cursor_locked = linkdesk_kvm_engine::is_cursor_locked();
    Json(serde_json::json!({ "ok": true, "locked": status.cursor_locked, "status": status }))
        .into_response()
}

pub(super) async fn post_push_clipboard(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<PushClipboardRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if req.text.trim().is_empty() {
        return bad_request("要发送的文本不能为空");
    }
    match client::push_clipboard_text(&state, req.peer_id, req.text).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}
