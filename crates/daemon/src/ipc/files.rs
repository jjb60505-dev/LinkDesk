//! Shares, local/remote file browsing, search, transfers, previews, sync, and diagnostics IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct LocalMkdirRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct LocalRenameRequest {
    share_id: Uuid,
    from_rel_path: String,
    to_rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct LocalDeleteRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct SearchFilesQuery {
    share_id: Uuid,
    q: String,
    #[serde(default = "default_search_max")]
    max_results: u32,
}

pub(super) fn default_search_max() -> u32 {
    200
}

/// Local-only share view including `root_path` (NEVER exposed to remote peers).
#[derive(Debug, Serialize)]
pub(super) struct LocalShareDetail {
    pub(super) share_id: Uuid,
    pub(super) label: String,
    pub(super) root_path: PathBuf,
    pub(super) permissions: SharePermissions,
}

pub(super) async fn post_local_mkdir(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LocalMkdirRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    // Local user creating a folder inside their own whitelisted share (no remote manage restriction needed).
    let target = match state
        .shares
        .read()
        .await
        .resolve_for_create(req.share_id, &req.rel_path)
    {
        Ok((p, _)) => p,
        Err(err) => return bad_request(err.to_string()),
    };
    match tokio::fs::create_dir_all(&target).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_local_rename(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LocalRenameRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let reg = state.shares.read().await;
    let from_abs = match reg.resolve_existing(req.share_id, &req.from_rel_path) {
        Ok((p, _)) => p,
        Err(err) => return bad_request(err.to_string()),
    };
    let to_abs = match reg.resolve_for_create(req.share_id, &req.to_rel_path) {
        Ok((p, _)) => p,
        Err(err) => return bad_request(err.to_string()),
    };
    drop(reg);
    match tokio::fs::rename(from_abs, to_abs).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_local_delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LocalDeleteRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if req.rel_path.trim().is_empty() {
        return bad_request("禁止删除共享根目录");
    }
    let target = match state
        .shares
        .read()
        .await
        .resolve_existing(req.share_id, &req.rel_path)
    {
        Ok((p, _)) => p,
        Err(err) => return bad_request(err.to_string()),
    };
    match tokio::fs::metadata(&target).await {
        Ok(meta) if meta.is_dir() => match tokio::fs::remove_dir_all(&target).await {
            Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
            Err(err) => bad_request(err.to_string()),
        },
        Ok(_) => match tokio::fs::remove_file(&target).await {
            Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
            Err(err) => bad_request(err.to_string()),
        },
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn get_local_shares_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let items: Vec<LocalShareDetail> = state
        .shares
        .read()
        .await
        .export_configs()
        .into_iter()
        .map(|c| LocalShareDetail {
            share_id: c.share_id,
            label: c.label,
            root_path: c.root_path,
            permissions: c.permissions,
        })
        .collect();
    Json(items).into_response()
}

pub(super) async fn search_local_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<SearchFilesQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let reg = state.shares.read().await.clone();
    let res = tokio::task::spawn_blocking(move || {
        reg.search_files(query.share_id, &query.q, query.max_results as usize)
    })
    .await;
    match res {
        Ok(Ok(entries)) => Json(entries).into_response(),
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn search_remote_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    Query(query): Query<SearchFilesQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_search_files(
        &state,
        peer_id,
        query.share_id,
        query.q,
        query.max_results,
    )
    .await
    {
        Ok(entries) => Json(entries).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct SyncDiffRequest {
    peer_id: Uuid,
    local_share_id: Uuid,
    #[serde(default)]
    local_rel_path: String,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct SyncExecuteRequest {
    peer_id: Uuid,
    local_share_id: Uuid,
    #[serde(default)]
    local_rel_path: String,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_rel_path: String,
    direction: SyncDirection,
}

pub(super) async fn get_shares(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let shares: Vec<ShareSummary> = state.shares.read().await.list_summaries();
    Json(shares).into_response()
}

pub(super) async fn add_share(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<AddShareRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let cfg = ShareConfig {
        share_id: Uuid::new_v4(),
        label: req.label,
        root_path: req.root_path,
        permissions: req.permissions,
    };
    let added = state.shares.write().await.add_share(cfg);
    match added {
        Ok(summary) => {
            let _ = state.persist_config().await;
            (StatusCode::CREATED, Json(summary)).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn update_share_permissions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(share_id): Path<Uuid>,
    Json(perms): Json<SharePermissions>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let updated = state
        .shares
        .write()
        .await
        .update_permissions(share_id, perms);
    match updated {
        Ok(summary) => {
            let _ = state.persist_config().await;
            Json(summary).into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn remove_share(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(share_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let removed = state.shares.write().await.remove_share(share_id);
    if removed.is_some() {
        let _ = state.persist_config().await;
        Json(serde_json::json!({ "ok": true })).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "share not found" })),
        )
            .into_response()
    }
}

pub(super) async fn list_local_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListFilesQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let res: Result<Vec<FileEntry>, _> = state
        .shares
        .read()
        .await
        .list_dir(query.share_id, &query.rel_path)
        .await;
    match res {
        Ok(entries) => Json(entries).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn remote_list_shares(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_list_shares(&state, peer_id).await {
        Ok(shares) => Json(shares).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn remote_list_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    Query(query): Query<ListFilesQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_list_dir(&state, peer_id, query.share_id, query.rel_path).await {
        Ok(entries) => Json(entries).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn remote_mkdir(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    Json(req): Json<RemoteMkdirRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let msg = ControlMessage::CreateDir {
        request_id: Uuid::new_v4(),
        share_id: req.share_id,
        rel_path: req.rel_path,
    };
    match client::remote_action(&state, peer_id, msg).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn remote_rename(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    Json(req): Json<RemoteRenameRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let msg = ControlMessage::RenameEntry {
        request_id: Uuid::new_v4(),
        share_id: req.share_id,
        from_rel_path: req.from_rel_path,
        to_rel_path: req.to_rel_path,
    };
    match client::remote_action(&state, peer_id, msg).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn remote_delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    Json(req): Json<RemoteDeleteRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let msg = ControlMessage::DeleteEntry {
        request_id: Uuid::new_v4(),
        share_id: req.share_id,
        rel_path: req.rel_path,
    };
    match client::remote_action(&state, peer_id, msg).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct DownloadFolderRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_folder_rel: String,
    dest_share_id: Uuid,
    #[serde(default)]
    dest_base_rel: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct UploadFolderRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_base_rel: String,
    local_share_id: Uuid,
    local_folder_rel: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct OpenLocalFileRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct OpenRemoteFileRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct SpeedtestRequest {
    peer_id: Uuid,
    #[serde(default = "default_speedtest_mb")]
    megabytes: u64,
}

pub(super) fn default_speedtest_mb() -> u64 {
    24
}

#[derive(Debug, Serialize)]
pub(super) struct DiagnosticsResponse {
    device_name: String,
    discovery_port: u16,
    control_port: u16,
    data_port: u16,
    interfaces: Vec<LocalInterfaceInfo>,
    has_direct_wired: bool,
    conflicts: Vec<ConflictingApp>,
    virtual_driver: VirtualDriverStatus,
    monitors: Vec<DisplayInfo>,
    trusted_peer_count: usize,
    online_peer_count: usize,
    open_cache_bytes: u64,
}

pub(super) fn open_path_with_os_default(path: &std::path::Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let path_str = path.to_string_lossy();
        // Strip extended-length `\\?\` prefix if present so Explorer/Office apps open cleanly.
        let clean = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
        Command::new("cmd")
            .args(["/C", "start", "", clean])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        anyhow::bail!("open with OS app is only supported on Windows")
    }
}

pub(super) fn dir_size_bytes(path: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(m) = entry.metadata() {
            total = total.saturating_add(m.len());
        }
    }
    total
}

pub(super) async fn get_transfers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let mut items: Vec<TransferRecord> = state.transfers.read().await.values().cloned().collect();
    items.sort_by_key(|a| std::cmp::Reverse(a.started_at));
    Json(items).into_response()
}

pub(super) async fn post_cancel_transfer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(transfer_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let cancelled = client::cancel_transfer(&state, transfer_id).await;
    Json(serde_json::json!({ "ok": cancelled })).into_response()
}

pub(super) async fn clear_finished_transfers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    state
        .transfers
        .write()
        .await
        .retain(|_, t| t.status == TransferStatus::Running);
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub(super) async fn start_download_folder(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<DownloadFolderRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::spawn_download_folder(
        state.clone(),
        req.peer_id,
        req.remote_share_id,
        req.remote_folder_rel,
        req.dest_share_id,
        req.dest_base_rel,
    )
    .await
    {
        Ok(queued_files) => Json(serde_json::json!({ "ok": true, "queued_files": queued_files })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn start_upload_folder(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UploadFolderRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::spawn_upload_folder(
        state.clone(),
        req.peer_id,
        req.remote_share_id,
        req.remote_base_rel,
        req.local_share_id,
        req.local_folder_rel,
    )
    .await
    {
        Ok(queued_files) => Json(serde_json::json!({ "ok": true, "queued_files": queued_files })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_open_local_file(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<OpenLocalFileRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let resolved = state
        .shares
        .read()
        .await
        .resolve_for_preview(req.share_id, &req.rel_path);
    let (path, _, _) = match resolved {
        Ok(v) => v,
        Err(err) => return bad_request(err.to_string()),
    };
    match open_path_with_os_default(&path) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_open_remote_file(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<OpenRemoteFileRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::download_remote_to_open_cache(
        &state,
        req.peer_id,
        req.remote_share_id,
        req.rel_path,
    )
    .await
    {
        Ok(local_cached) => match open_path_with_os_default(&local_cached) {
            Ok(()) => Json(serde_json::json!({
                "ok": true,
                "cached_path": local_cached.to_string_lossy(),
            }))
            .into_response(),
            Err(err) => bad_request(err.to_string()),
        },
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn get_diagnostics(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let cfg = state.config.read().await.clone();
    let interfaces = list_local_interfaces(false).unwrap_or_default();
    let has_direct_wired = interfaces
        .iter()
        .any(|i| i.tier == linkdesk_discovery::InterfaceTier::DirectWired);
    let conflicts = cached_kvm_conflicts(&state, true).await;
    let virtual_driver = cached_virtual_driver(&state, true).await;
    let monitors = list_displays();
    let discovered = state.discovered_peers.read().await;
    let online_peer_count = cfg
        .trusted_peers
        .keys()
        .filter(|id| discovered.contains_key(id))
        .count();
    let cache_dir = state.state_dir.join("open-cache");
    let open_cache_bytes = tokio::task::spawn_blocking(move || dir_size_bytes(&cache_dir))
        .await
        .unwrap_or(0);

    Json(DiagnosticsResponse {
        device_name: cfg.display_name,
        discovery_port: cfg.discovery_port,
        control_port: cfg.control_port,
        data_port: cfg.data_port,
        interfaces,
        has_direct_wired,
        conflicts,
        virtual_driver,
        monitors,
        trusted_peer_count: cfg.trusted_peers.len(),
        online_peer_count,
        open_cache_bytes,
    })
    .into_response()
}

pub(super) async fn post_speedtest(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SpeedtestRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::run_peer_speedtest(&state, req.peer_id, req.megabytes).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn clear_open_cache(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let cache_dir = state.state_dir.join("open-cache");
    let _ = tokio::fs::remove_dir_all(&cache_dir).await;
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub(super) async fn start_download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<DownloadTransferRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let target_rel = req.dest_rel_path.unwrap_or_else(|| {
        std::path::Path::new(&req.rel_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download.bin".into())
    });
    let dest_path = match state
        .shares
        .read()
        .await
        .resolve_for_upload(req.dest_share_id, &target_rel)
    {
        Ok(p) => p,
        Err(err) => return bad_request(err.to_string()),
    };

    match client::spawn_download_transfer(
        state.clone(),
        req.peer_id,
        req.remote_share_id,
        req.rel_path,
        dest_path,
    )
    .await
    {
        Ok(transfer_id) => Json(serde_json::json!({ "transfer_id": transfer_id })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn start_upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UploadTransferRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let local_src = if let (Some(share_id), Some(rel)) = (req.local_share_id, req.local_rel_path) {
        match state.shares.read().await.resolve_for_download(share_id, &rel) {
            Ok((p, _, _)) => p,
            Err(err) => return bad_request(err.to_string()),
        }
    } else if let Some(p) = req.local_path {
        p
    } else {
        return bad_request("provide either local_share_id+local_rel_path or local_path");
    };

    match client::spawn_upload_transfer(
        state.clone(),
        req.peer_id,
        req.remote_share_id,
        req.remote_rel_path,
        local_src,
        false,
    )
    .await
    {
        Ok(transfer_id) => Json(serde_json::json!({ "transfer_id": transfer_id })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

/// Accept a streamed binary body from drag-and-drop inside the WebView2 UI,
/// spool to a temp file, and upload over TLS 1.3 to the peer.
pub(super) async fn upload_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<UploadStreamQuery>,
    body: Body,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let spool_dir = state.state_dir.join("uploads");
    if let Err(err) = tokio::fs::create_dir_all(&spool_dir).await {
        return bad_request(format!("failed to create spool dir: {err}"));
    }
    let spool_path = spool_dir.join(format!("upload-{}.tmp", Uuid::new_v4()));
    let mut file = match tokio::fs::File::create(&spool_path).await {
        Ok(f) => f,
        Err(err) => return bad_request(format!("failed to create spool file: {err}")),
    };

    use axum::body::HttpBody;
    let mut body = body;
    while let Some(frame_res) = std::future::poll_fn(|cx| {
        std::pin::Pin::new(&mut body).poll_frame(cx)
    })
    .await
    {
        match frame_res {
            Ok(frame) => {
                if let Ok(chunk) = frame.into_data() {
                    if let Err(err) = file.write_all(&chunk).await {
                        let _ = tokio::fs::remove_file(&spool_path).await;
                        return bad_request(format!("failed writing upload spool: {err}"));
                    }
                }
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&spool_path).await;
                return bad_request(format!("upload stream interrupted: {err}"));
            }
        }
    }
    if let Err(err) = file.flush().await {
        let _ = tokio::fs::remove_file(&spool_path).await;
        return bad_request(format!("failed flushing upload spool: {err}"));
    }
    drop(file);

    match client::spawn_upload_transfer(
        state.clone(),
        query.peer_id,
        query.remote_share_id,
        query.remote_rel_path,
        spool_path.clone(),
        true,
    )
    .await
    {
        Ok(transfer_id) => Json(serde_json::json!({ "transfer_id": transfer_id })).into_response(),
        Err(err) => {
            let _ = tokio::fs::remove_file(&spool_path).await;
            bad_request(err.to_string())
        }
    }
}

/// Range-aware local file preview endpoint (supports <img>, <video>, <audio>, <iframe>).
pub(super) async fn preview_local(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<PreviewQuery>,
) -> Response {
    if !check_auth_or_query(&headers, query.token.as_deref(), &state.ipc_token) {
        return unauthorized();
    }
    let resolved = state
        .shares
        .read()
        .await
        .resolve_for_preview(query.share_id, &query.rel_path);
    let (path, total_size, mime_hint) = match resolved {
        Ok(v) => v,
        Err(err) => return bad_request(err.to_string()),
    };

    let content_type = mime_hint.unwrap_or_else(|| "application/octet-stream".into());
    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (status, start, end) = if let Some(r) = range_hdr {
        match parse_byte_range(r, total_size) {
            Some((s, e)) => (StatusCode::PARTIAL_CONTENT, s, e),
            None => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{total_size}"))],
                )
                    .into_response();
            }
        }
    } else if total_size == 0 {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_LENGTH, "0")
            .header(header::ACCEPT_RANGES, "bytes")
            .body(Body::empty())
            .unwrap();
    } else {
        (StatusCode::OK, 0, total_size - 1)
    };

    let stream_len = end - start + 1;
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(err) => return bad_request(err.to_string()),
    };
    if start > 0 {
        if let Err(err) = file.seek(SeekFrom::Start(start)).await {
            return bad_request(err.to_string());
        }
    }
    let stream = ReaderStream::new(file.take(stream_len));
    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, stream_len.to_string())
        .header(header::ACCEPT_RANGES, "bytes");
    if status == StatusCode::PARTIAL_CONTENT {
        resp = resp.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total_size}"),
        );
    }
    resp.body(Body::from_stream(stream)).unwrap()
}

/// Range-aware remote file preview endpoint streaming straight from a paired peer over TLS 1.3.
pub(super) async fn preview_remote(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
    Query(query): Query<PreviewQuery>,
) -> Response {
    if !check_auth_or_query(&headers, query.token.as_deref(), &state.ipc_token) {
        return unauthorized();
    }
    let range_hdr = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // First determine requested range (for Range requests we pass offset+max_bytes to peer).
    let (req_offset, req_max) = if let Some(r) = &range_hdr {
        if let Some(spec) = r.trim().strip_prefix("bytes=") {
            if let Some((s, e)) = spec.split_once('-') {
                let start = s.parse::<u64>().unwrap_or(0);
                let max_bytes = e.parse::<u64>().ok().map(|end| end.saturating_sub(start) + 1);
                (start, max_bytes)
            } else {
                (0, None)
            }
        } else {
            (0, None)
        }
    } else {
        (0, None)
    };

    let (tls, total_size, stream_len, mime_hint) = match client::open_remote_range_stream(
        &state,
        peer_id,
        query.share_id,
        query.rel_path,
        req_offset,
        req_max,
    )
    .await
    {
        Ok(v) => v,
        Err(err) => return bad_request(err.to_string()),
    };

    let content_type = mime_hint.unwrap_or_else(|| "application/octet-stream".into());
    let is_partial = range_hdr.is_some() && total_size > 0;
    let status = if is_partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };

    let stream = ReaderStream::new(tls.take(stream_len));
    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, stream_len.to_string())
        .header(header::ACCEPT_RANGES, "bytes");
    if is_partial && stream_len > 0 {
        let end = req_offset + stream_len - 1;
        resp = resp.header(
            header::CONTENT_RANGE,
            format!("bytes {req_offset}-{end}/{total_size}"),
        );
    }
    resp.body(Body::from_stream(stream)).unwrap()
}

pub(super) async fn post_sync_diff(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SyncDiffRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match sync::diff_folders(
        &state,
        req.peer_id,
        req.local_share_id,
        &req.local_rel_path,
        req.remote_share_id,
        &req.remote_rel_path,
    )
    .await
    {
        Ok(report) => Json(report).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_sync_execute(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SyncExecuteRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match sync::execute_folder_sync(
        state.clone(),
        req.peer_id,
        req.local_share_id,
        req.local_rel_path,
        req.remote_share_id,
        req.remote_rel_path,
        req.direction,
    )
    .await
    {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}
