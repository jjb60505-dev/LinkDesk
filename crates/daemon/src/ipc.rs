//! Local authenticated loopback IPC API for the Tauri 2 desktop app.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, patch, post};
use axum::Router;
use chrono::{DateTime, Utc};
use linkdesk_audio_engine::{
    enumerate_inventory as enumerate_audio_inventory, set_endpoint_state, set_session_state,
};
use linkdesk_discovery::{list_local_interfaces, probe_manual_peer, DiscoveredPeer, LocalInterfaceInfo};
use linkdesk_display_engine::{
    apply_extend_topology, detect_virtual_driver, list_display_modes, list_displays,
    position_monitor, set_monitor_resolution, toggle_virtual_driver, DisplayConfig, DisplayInfo,
    DisplaySessionStatus, MonitorSide, VirtualDriverStatus,
};
use linkdesk_file_engine::{parse_byte_range, ShareConfig};
use linkdesk_kvm_engine::{
    detect_conflicting_kvm_apps, hash_clipboard_text, ClipboardGuard, ConflictingApp, KvmConfig,
    KvmStatus,
};
use linkdesk_proto::{
    AudioInventorySnapshot, ControlMessage, DisplayInputEvent, FileEntry, ManagedServiceConfig,
    ManagedServiceView, PeerSummary, QuickScreenAction, ScreenControlPatch, ScreenControlState,
    SharePermissions, ShareSummary,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio_util::io::ReaderStream;
use tower_http::cors::{Any, CorsLayer};
use tracing::info;
use uuid::Uuid;

use crate::audio_hub::{
    AudioConfig, AudioHubSummary, AudioRouteSpec, AudioRouteStatus, AudioRouteTargetSpec,
    InboundAudioStreamView,
};
use crate::client;
use crate::compute::{self, ActiveTunnelInfo, AgentComputeConfig};
use crate::config::generate_mcp_token;
use crate::mcp;
use crate::netshare::{
    self, AdapterBackup, NetShareStatus, NetShareSummary,
};
use crate::qos::{QosConfig, QosStatus};
use crate::state::{
    AppState, ClipboardHistoryItem, PairAttemptStatus, PendingPairingView, TransferRecord,
    TransferStatus,
};
use crate::sync::{self, SyncDirection, WatchRuleStatus};

#[derive(Debug, Serialize)]
struct StatusResponse {
    peer: PeerSummary,
    interfaces: Vec<LocalInterfaceInfo>,
    trusted_peer_count: usize,
    discovered_peer_count: usize,
    share_count: usize,
    pending_pairing_count: usize,
    kvm: KvmStatus,
    display: DisplaySessionStatus,
}

#[derive(Debug, Serialize)]
struct TrustedPeerView {
    device_id: Uuid,
    display_name: String,
    cert_fingerprint: String,
    last_known_ip: Option<String>,
    control_port: u16,
    data_port: u16,
    paired_at: DateTime<Utc>,
    online: bool,
    app_version: Option<String>,
    build_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AddShareRequest {
    label: String,
    root_path: PathBuf,
    #[serde(default)]
    permissions: SharePermissions,
}

#[derive(Debug, Deserialize)]
struct ListFilesQuery {
    share_id: Uuid,
    #[serde(default)]
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct ProbePeerRequest {
    ip: String,
}

#[derive(Debug, Deserialize)]
struct StartPairRequest {
    device_id: Uuid,
    display_name: String,
    ip: String,
    control_port: u16,
    cert_fingerprint: String,
}

#[derive(Debug, Deserialize)]
struct RespondPairRequest {
    device_id: Uuid,
    accept: bool,
}

#[derive(Debug, Deserialize)]
struct RemoteMkdirRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct RemoteRenameRequest {
    share_id: Uuid,
    from_rel_path: String,
    to_rel_path: String,
}

#[derive(Debug, Deserialize)]
struct RemoteDeleteRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct DownloadTransferRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    rel_path: String,
    dest_share_id: Uuid,
    dest_rel_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UploadTransferRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
    /// Either an absolute local file path OR (local_share_id + local_rel_path).
    local_path: Option<PathBuf>,
    local_share_id: Option<Uuid>,
    local_rel_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UploadStreamQuery {
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
}

#[derive(Debug, Deserialize)]
struct PreviewQuery {
    share_id: Uuid,
    rel_path: String,
    token: Option<String>,
}

fn check_auth(headers: &HeaderMap, expected_token: &str) -> bool {
    let Some(raw) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    raw.strip_prefix("Bearer ")
        .map(|tok| tok == expected_token)
        .unwrap_or(false)
}

fn check_auth_or_query(headers: &HeaderMap, query_token: Option<&str>, expected: &str) -> bool {
    if check_auth(headers, expected) {
        return true;
    }
    query_token.map(|t| t == expected).unwrap_or(false)
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

fn bad_request(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true, "service": "linkdesk-daemon" }))
}

#[derive(Debug, Deserialize)]
struct RenameDeviceRequest {
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct LocalMkdirRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct LocalRenameRequest {
    share_id: Uuid,
    from_rel_path: String,
    to_rel_path: String,
}

#[derive(Debug, Deserialize)]
struct LocalDeleteRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct SearchFilesQuery {
    share_id: Uuid,
    q: String,
    #[serde(default = "default_search_max")]
    max_results: u32,
}

fn default_search_max() -> u32 {
    200
}

/// Local-only share view including `root_path` (NEVER exposed to remote peers).
#[derive(Debug, Serialize)]
struct LocalShareDetail {
    share_id: Uuid,
    label: String,
    root_path: PathBuf,
    permissions: SharePermissions,
}

async fn patch_device_name(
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

async fn post_local_mkdir(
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

async fn post_local_rename(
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

async fn post_local_delete(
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

async fn get_local_shares_detail(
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

async fn search_local_files(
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

async fn search_remote_files(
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
struct SetKvmLockRequest {
    locked: bool,
}

#[derive(Debug, Deserialize)]
struct PushClipboardRequest {
    peer_id: Uuid,
    text: String,
}

#[derive(Debug, Deserialize)]
struct SyncDiffRequest {
    peer_id: Uuid,
    local_share_id: Uuid,
    #[serde(default)]
    local_rel_path: String,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_rel_path: String,
}

#[derive(Debug, Deserialize)]
struct SyncExecuteRequest {
    peer_id: Uuid,
    local_share_id: Uuid,
    #[serde(default)]
    local_rel_path: String,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_rel_path: String,
    direction: SyncDirection,
}

#[derive(Debug, Serialize)]
struct ComputeSummary {
    agent_bridge_enabled: bool,
    running_host_tasks: u32,
    queued_host_tasks: u32,
    running_managed_services: u32,
    active_tunnel_count: usize,
    active_watch_count: usize,
    pending_approval_count: usize,
    lease_expires_at: Option<DateTime<Utc>>,
    lease_includes_gui: bool,
}

#[derive(Debug, Serialize)]
struct SnapshotResponse {
    status: StatusResponse,
    peers: Vec<DiscoveredPeer>,
    trusted_peers: Vec<TrustedPeerView>,
    shares: Vec<ShareSummary>,
    local_shares: Vec<LocalShareDetail>,
    pending_pairings: Vec<PendingPairingView>,
    pair_attempts: Vec<PairAttemptStatus>,
    transfers: Vec<TransferRecord>,
    kvm: KvmInfoResponse,
    display: DisplayInfoResponse,
    clipboard_history: Vec<ClipboardHistoryItem>,
    netshare: NetShareSummary,
    compute: ComputeSummary,
    pending_approvals: Vec<compute::PendingApprovalView>,
    qos: QosStatus,
    audio: AudioHubSummary,
    build_info: crate::updater::LocalBuildView,
}

async fn build_status_response(state: &AppState) -> StatusResponse {
    let peer = state.local_peer_summary().await;
    let interfaces = list_local_interfaces(false).unwrap_or_default();
    let trusted_peer_count = state.config.read().await.trusted_peers.len();
    let discovered_peer_count = state.discovered_peers.read().await.len();
    let share_count = state.shares.read().await.list_summaries().len();
    let pending_pairing_count = state.pending_pairings.read().await.len();
    let mut kvm = state.kvm_status.read().await.clone();
    kvm.cursor_locked = linkdesk_kvm_engine::is_cursor_locked();
    let display = state.display_status.read().await.clone();
    StatusResponse {
        peer,
        interfaces,
        trusted_peer_count,
        discovered_peer_count,
        share_count,
        pending_pairing_count,
        kvm,
        display,
    }
}

async fn get_snapshot(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let status = build_status_response(&state).await;

    let mut peers: Vec<DiscoveredPeer> = state
        .discovered_peers
        .read()
        .await
        .values()
        .cloned()
        .collect();
    peers.sort_by_key(|a| std::cmp::Reverse(a.direct_link_hint));

    let trusted_peers = {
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
        list.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        list
    };

    let shares = state.shares.read().await.list_summaries();
    let local_shares: Vec<LocalShareDetail> = state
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
    let pending_pairings: Vec<PendingPairingView> = state
        .pending_pairings
        .read()
        .await
        .values()
        .map(|p| p.view.clone())
        .collect();
    let pair_attempts: Vec<PairAttemptStatus> =
        state.pair_attempts.read().await.values().cloned().collect();
    let mut transfers: Vec<TransferRecord> =
        state.transfers.read().await.values().cloned().collect();
    transfers.sort_by_key(|a| std::cmp::Reverse(a.started_at));

    let kvm_config = state.config.read().await.kvm.clone();
    let conflicts = cached_kvm_conflicts(&state, false).await;
    let kvm = KvmInfoResponse {
        config: kvm_config,
        status: status.kvm.clone(),
        conflicts,
    };

    let display_config = state.config.read().await.display.clone();
    let monitors = list_displays();
    let virtual_driver = cached_virtual_driver(&state, false).await;
    let display = DisplayInfoResponse {
        config: display_config,
        status: status.display.clone(),
        monitors,
        virtual_driver,
    };

    let clipboard_history: Vec<ClipboardHistoryItem> =
        state.clipboard_history.read().await.iter().cloned().collect();
    let netshare = state.cached_netshare_summary().await;
    let pending_approvals = state.approvals.list_pending().await;
    let (agent_bridge_enabled, lease_expires_at, lease_includes_gui) = {
        let ac = &state.config.read().await.agent_compute;
        let active_exp = ac.lease_expires_at.filter(|t| *t > Utc::now());
        (ac.enabled, active_exp, active_exp.is_some() && ac.lease_includes_gui)
    };
    let compute = ComputeSummary {
        agent_bridge_enabled,
        running_host_tasks: state.remote_tasks.running_count().await,
        queued_host_tasks: state.remote_tasks.queued_count().await,
        running_managed_services: state.managed_services.running_count().await,
        active_tunnel_count: state.tunnels.list().await.len(),
        active_watch_count: state.watch_sync.list().await.len(),
        pending_approval_count: pending_approvals.len(),
        lease_expires_at,
        lease_includes_gui,
    };
    let qos = state.qos_status().await;
    let audio = state.audio_hub.summary().await;
    let build_info = crate::updater::LocalBuildView {
        build: state.build_info.clone(),
        allow_peer_updates: state.config.read().await.allow_peer_updates,
    };

    Json(SnapshotResponse {
        status,
        peers,
        trusted_peers,
        shares,
        local_shares,
        pending_pairings,
        pair_attempts,
        transfers,
        kvm,
        display,
        clipboard_history,
        netshare,
        compute,
        pending_approvals,
        qos,
        audio,
        build_info,
    })
    .into_response()
}

async fn get_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(build_status_response(&state).await).into_response()
}

async fn get_peers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

async fn get_trusted_peers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

async fn remove_trusted_peer(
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

async fn probe_peer(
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

async fn start_pair(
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

async fn get_pending_pairings(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

async fn get_pair_attempts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<PairAttemptStatus> = state.pair_attempts.read().await.values().cloned().collect();
    Json(list).into_response()
}

async fn respond_pair(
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

async fn get_shares(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let shares: Vec<ShareSummary> = state.shares.read().await.list_summaries();
    Json(shares).into_response()
}

async fn add_share(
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

async fn update_share_permissions(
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

async fn remove_share(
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

async fn list_local_files(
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

async fn remote_list_shares(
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

async fn remote_list_files(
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

async fn remote_mkdir(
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

async fn remote_rename(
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

async fn remote_delete(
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
struct DownloadFolderRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_folder_rel: String,
    dest_share_id: Uuid,
    #[serde(default)]
    dest_base_rel: String,
}

#[derive(Debug, Deserialize)]
struct UploadFolderRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_base_rel: String,
    local_share_id: Uuid,
    local_folder_rel: String,
}

#[derive(Debug, Deserialize)]
struct OpenLocalFileRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct OpenRemoteFileRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct SpeedtestRequest {
    peer_id: Uuid,
    #[serde(default = "default_speedtest_mb")]
    megabytes: u64,
}

fn default_speedtest_mb() -> u64 {
    24
}

#[derive(Debug, Serialize)]
struct DiagnosticsResponse {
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

fn open_path_with_os_default(path: &std::path::Path) -> anyhow::Result<()> {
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

fn dir_size_bytes(path: &std::path::Path) -> u64 {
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

async fn get_transfers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let mut items: Vec<TransferRecord> = state.transfers.read().await.values().cloned().collect();
    items.sort_by_key(|a| std::cmp::Reverse(a.started_at));
    Json(items).into_response()
}

async fn post_cancel_transfer(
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

async fn clear_finished_transfers(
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

async fn start_download_folder(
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

async fn start_upload_folder(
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

async fn post_open_local_file(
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

async fn post_open_remote_file(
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

async fn get_diagnostics(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

async fn post_speedtest(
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

async fn clear_open_cache(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let cache_dir = state.state_dir.join("open-cache");
    let _ = tokio::fs::remove_dir_all(&cache_dir).await;
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn start_download(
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

async fn start_upload(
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
async fn upload_stream(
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
async fn preview_local(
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
async fn preview_remote(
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

#[derive(Debug, Deserialize)]
struct StartKvmRequest {
    peer_id: Uuid,
}

#[derive(Debug, Serialize)]
struct KvmInfoResponse {
    config: KvmConfig,
    status: KvmStatus,
    conflicts: Vec<ConflictingApp>,
}

async fn cached_kvm_conflicts(state: &AppState, force_refresh: bool) -> Vec<ConflictingApp> {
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

async fn get_kvm_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

async fn get_kvm_conflicts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let conflicts = cached_kvm_conflicts(&state, true).await;
    Json(conflicts).into_response()
}

async fn update_kvm_config(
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

async fn get_clipboard_history(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let items: Vec<ClipboardHistoryItem> =
        state.clipboard_history.read().await.iter().cloned().collect();
    Json(items).into_response()
}

async fn apply_clipboard_history_item(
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

async fn clear_clipboard_history(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    state.clipboard_history.write().await.clear();
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn start_kvm(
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

async fn stop_kvm(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    client::stop_kvm_session(&state).await;
    let mut status = state.kvm_status.read().await.clone();
    status.cursor_locked = false;
    Json(serde_json::json!({ "ok": true, "status": status })).into_response()
}

async fn post_kvm_lock(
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

async fn post_kvm_toggle_lock(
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

#[derive(Debug, Deserialize)]
struct UpdatePolicyRequest {
    allow_peer_updates: bool,
}

#[derive(Debug, Deserialize, Default)]
struct PushPeerUpdateRequest {
    #[serde(default)]
    dry_run: bool,
}

async fn get_system_build_info(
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

async fn post_system_update_policy(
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

async fn post_system_push_update(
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

async fn post_system_shutdown(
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

async fn post_push_clipboard(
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

async fn post_sync_diff(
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

async fn post_sync_execute(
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

async fn post_display_keyframe(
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
struct DisplayInfoResponse {
    config: DisplayConfig,
    status: DisplaySessionStatus,
    monitors: Vec<DisplayInfo>,
    virtual_driver: VirtualDriverStatus,
}

#[derive(Debug, Deserialize)]
struct ToggleDriverRequest {
    enable: bool,
}

#[derive(Debug, Deserialize)]
struct ExtendDisplayRequest {
    monitor_id: Option<String>,
    side: Option<MonitorSide>,
}

#[derive(Debug, Deserialize)]
struct StartDisplayRequest {
    peer_id: Uuid,
    monitor_id: Option<String>,
    fps: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct DisplayModesQuery {
    monitor_id: String,
}

#[derive(Debug, Deserialize)]
struct SetResolutionRequest {
    monitor_id: String,
    width: u32,
    height: u32,
    refresh_hz: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct WsAuthQuery {
    token: Option<String>,
}

async fn cached_virtual_driver(state: &AppState, force_refresh: bool) -> VirtualDriverStatus {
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

async fn get_display_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

async fn update_display_config(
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

async fn post_toggle_virtual_driver(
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

async fn post_extend_display(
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

async fn post_start_display(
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

async fn post_stop_display(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    client::stop_display_session(&state).await;
    let status = state.display_status.read().await.clone();
    Json(serde_json::json!({ "ok": true, "status": status })).into_response()
}

async fn get_display_modes(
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

async fn post_set_display_resolution(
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

async fn display_ws(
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

async fn handle_display_ws(mut socket: WebSocket, state: Arc<AppState>) {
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

#[derive(Debug, Deserialize)]
struct NetShareStatusQuery {
    #[serde(default)]
    refresh: bool,
}

#[derive(Debug, Deserialize)]
struct NetShareEnableRequest {
    public_adapter: Option<String>,
    private_adapter: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NetShareJoinRequest {
    adapter_name: Option<String>,
    gateway_ip: Option<String>,
    #[serde(default)]
    dns_servers: Vec<String>,
}

#[derive(Debug, Serialize)]
struct NetShareActionResponse {
    message: String,
    status: NetShareStatus,
}

async fn get_netshare_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<NetShareStatusQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if q.refresh || state.peer_netshare_offers.read().await.is_empty() {
        client::sync_peer_network_share_offers(&state).await;
    }
    let status = state.probe_netshare(q.refresh).await;
    Json(status).into_response()
}

async fn post_netshare_enable(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NetShareEnableRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let current = state.probe_netshare(true).await;
    let public = req
        .public_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.suggested_public_adapter)
        .or(current.public_adapter);
    let private = req
        .private_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.suggested_private_adapter)
        .or(current.private_adapter);

    let (Some(pub_name), Some(priv_name)) = (public, private) else {
        return bad_request("未检测到可用的上网出口网卡或直连有线网卡，请先确认 Wi-Fi 和直连网线已连接");
    };

    let state_dir = state.state_dir.clone();
    let pub_clone = pub_name.clone();
    let priv_clone = priv_name.clone();
    let res = tokio::task::spawn_blocking(move || {
        netshare::enable_ics(&state_dir, &pub_clone, &priv_clone)
    })
    .await;

    match res {
        Ok(Ok(message)) => {
            {
                let mut cfg = state.config.write().await;
                cfg.netshare.preferred_public_adapter = Some(pub_name.clone());
                cfg.netshare.preferred_private_adapter = Some(priv_name.clone());
            }
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            client::broadcast_network_share_notice(
                &state,
                status.ics_active,
                if status.ics_active {
                    Some(status.gateway_ip.clone())
                } else {
                    None
                },
                status.public_adapter.clone(),
            )
            .await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn post_netshare_disable(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let state_dir = state.state_dir.clone();
    let res = tokio::task::spawn_blocking(move || netshare::disable_ics(&state_dir)).await;
    match res {
        Ok(Ok(message)) => {
            let status = state.probe_netshare(true).await;
            client::broadcast_network_share_notice(&state, false, None, None).await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn post_netshare_reactivate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NetShareEnableRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let current = state.probe_netshare(true).await;
    let public = req
        .public_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.public_adapter)
        .or(current.suggested_public_adapter);
    let private = req
        .private_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.private_adapter)
        .or(current.suggested_private_adapter);

    let (Some(pub_name), Some(priv_name)) = (public, private) else {
        return bad_request("未检测到可用于重新激活的上网出口网卡或直连网卡");
    };

    let state_dir = state.state_dir.clone();
    let pub_clone = pub_name.clone();
    let priv_clone = priv_name.clone();
    let res = tokio::task::spawn_blocking(move || {
        netshare::reactivate_ics(&state_dir, &pub_clone, &priv_clone)
    })
    .await;

    match res {
        Ok(Ok(message)) => {
            {
                let mut cfg = state.config.write().await;
                cfg.netshare.preferred_public_adapter = Some(pub_name);
                cfg.netshare.preferred_private_adapter = Some(priv_name);
            }
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            client::broadcast_network_share_notice(
                &state,
                status.ics_active,
                if status.ics_active {
                    Some(status.gateway_ip.clone())
                } else {
                    None
                },
                status.public_adapter.clone(),
            )
            .await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn post_netshare_join(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NetShareJoinRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let current = state.probe_netshare(true).await;
    let gateway_ip = req
        .gateway_ip
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            current
                .peer_offers
                .first()
                .map(|o| o.gateway_ip.clone())
        })
        .unwrap_or_else(|| "192.168.137.1".into());

    let preferred_priv = state
        .config
        .read()
        .await
        .netshare
        .preferred_private_adapter
        .clone();
    let adapter_name = req
        .adapter_name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            netshare::suggest_peer_join_adapter(
                &current.adapters,
                preferred_priv.as_deref(),
                &gateway_ip,
            )
        });

    let Some(adapter_name) = adapter_name else {
        return bad_request("未找到可用的有线直连网卡，请先插好网线或手动选择网卡");
    };

    // Save pre-join backup if we don't already have one so repeated joins never overwrite the original state.
    let need_backup = state.config.read().await.netshare.client_backup.is_none();
    if need_backup {
        if let Some(nic) = current.adapters.iter().find(|a| a.name == adapter_name) {
            let backup = AdapterBackup {
                adapter_name: nic.name.clone(),
                dhcp_enabled: nic.dhcp_enabled,
                ipv4: nic.ipv4.clone(),
                prefix_length: nic.prefix_length,
                default_gateway: nic.default_gateway.clone(),
                dns_servers: nic.dns_servers.clone(),
                saved_at: Utc::now(),
            };
            state.config.write().await.netshare.client_backup = Some(backup);
            let _ = state.persist_config().await;
        }
    }

    let state_dir = state.state_dir.clone();
    let adapter_clone = adapter_name.clone();
    let gw_clone = gateway_ip.clone();
    let dns = req.dns_servers;
    let res = tokio::task::spawn_blocking(move || {
        netshare::join_peer_network(&state_dir, &adapter_clone, &gw_clone, dns)
    })
    .await;

    match res {
        Ok(Ok(message)) => {
            state.config.write().await.netshare.preferred_private_adapter = Some(adapter_name);
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn post_netshare_restore(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let backup = state.config.read().await.netshare.client_backup.clone();
    let Some(backup) = backup else {
        return bad_request("当前没有可还原的网卡备份快照");
    };

    let state_dir = state.state_dir.clone();
    let res =
        tokio::task::spawn_blocking(move || netshare::restore_peer_network(&state_dir, &backup))
            .await;

    match res {
        Ok(Ok(message)) => {
            state.config.write().await.netshare.client_backup = None;
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct TaskLogsQuery {
    #[serde(default = "default_tail_bytes")]
    tail_bytes: usize,
}

fn default_tail_bytes() -> usize {
    64 * 1024
}

#[derive(Debug, Deserialize)]
struct OpenTunnelRequest {
    peer_id: Uuid,
    local_port: u16,
    remote_port: u16,
    label: Option<String>,
}

#[derive(Debug, Serialize)]
struct McpInfoResponse {
    http_url: String,
    mcp_token: String,
    daemon_exe_path: String,
    stdio_config_json: String,
    http_config_json: String,
}

async fn get_local_compute_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let (hostname, cfg) = {
        let c = state.config.read().await;
        (c.display_name.clone(), c.agent_compute.clone())
    };
    let running = state.remote_tasks.running_count().await;
    match tokio::task::spawn_blocking(move || {
        compute::sample_local_hardware_stats(hostname, &cfg, running)
    })
    .await
    {
        Ok(stats) => Json(stats).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn get_remote_compute_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_hardware_stats(&state, peer_id).await {
        Ok(stats) => Json(stats).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn get_agent_config(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.config.read().await.agent_compute.clone()).into_response()
}

async fn post_agent_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut req): Json<AgentComputeConfig>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    req.max_concurrent_tasks = req.max_concurrent_tasks.clamp(1, 10);
    req.default_timeout_secs = req.default_timeout_secs.clamp(10, 3600);
    req.approval_timeout_secs = req.approval_timeout_secs.clamp(5, 300);
    req.allowed_tunnel_ports.retain(|&p| p > 0 && p != state.ipc_port);
    req.allowed_tunnel_ports.sort_unstable();
    req.allowed_tunnel_ports.dedup();
    {
        let mut cfg = state.config.write().await;
        // Managed services are edited via `/api/agent/services`; preserve existing definitions if omitted.
        if req.services.is_empty() && !cfg.agent_compute.services.is_empty() {
            req.services = cfg.agent_compute.services.clone();
        }
        cfg.agent_compute = req.clone();
    }
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(req).into_response()
}

async fn get_agent_tasks(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.remote_tasks.list_summaries().await).into_response()
}

async fn get_agent_task_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    Query(q): Query<TaskLogsQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.remote_tasks.get_logs(task_id, q.tail_bytes).await {
        Some(logs) => Json(logs).into_response(),
        None => bad_request(format!("未找到任务 {task_id}")),
    }
}

async fn post_kill_agent_task(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.remote_tasks.kill_task(task_id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn post_agent_emergency_stop(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let killed = state.remote_tasks.kill_all_running().await;
    let stopped_services = state.managed_services.stop_all_running().await;
    let denied_approvals = state.approvals.deny_all().await;
    state.tunnels.close_all().await;
    state.watch_sync.stop_all().await;
    {
        let mut cfg = state.config.write().await;
        cfg.agent_compute.enabled = false;
        cfg.agent_compute.allow_gui_control = false;
        cfg.agent_compute.lease_expires_at = None;
        cfg.agent_compute.lease_includes_gui = false;
    }
    let _ = state.persist_config().await;
    info!(
        killed,
        stopped_services,
        denied_approvals,
        "Agent Compute Bridge emergency Kill Switch triggered"
    );
    Json(serde_json::json!({
        "ok": true,
        "killed_tasks": killed,
        "stopped_services": stopped_services,
        "denied_approvals": denied_approvals
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct GrantLeaseRequest {
    /// Minutes to grant temporary authorization (0 revokes immediately).
    minutes: u32,
    #[serde(default)]
    include_gui: bool,
}

async fn get_agent_approvals(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.approvals.list_pending().await).into_response()
}

async fn post_respond_agent_approval(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
    Json(decision): Json<compute::ApprovalDecision>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.approvals.respond(approval_id, decision).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn post_agent_lease(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GrantLeaseRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let updated = {
        let mut cfg = state.config.write().await;
        if req.minutes == 0 {
            let had_gui = cfg.agent_compute.lease_includes_gui;
            cfg.agent_compute.lease_expires_at = None;
            cfg.agent_compute.lease_includes_gui = false;
            if had_gui {
                cfg.agent_compute.allow_gui_control = false;
            }
        } else {
            let mins = req.minutes.clamp(1, 240);
            cfg.agent_compute.lease_expires_at =
                Some(Utc::now() + chrono::Duration::minutes(mins as i64));
            cfg.agent_compute.lease_includes_gui = req.include_gui;
            if req.include_gui {
                cfg.agent_compute.allow_gui_control = true;
            }
        }
        cfg.agent_compute.clone()
    };
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(updated).into_response()
}

/// Local-only managed service record combining editable config + live runtime status.
#[derive(Debug, Serialize)]
struct LocalManagedServiceItem {
    config: ManagedServiceConfig,
    runtime: ManagedServiceView,
}

#[derive(Debug, Deserialize)]
struct UpsertManagedServiceRequest {
    #[serde(default)]
    service_id: Option<Uuid>,
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    work_dir: String,
    command: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    health_path: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    exclusive_gpu: bool,
    #[serde(default)]
    idle_auto_stop_mins: u32,
}

#[derive(Debug, Deserialize, Default)]
struct RemoteStartServiceRequest {
    #[serde(default)]
    auto_tunnel: bool,
    #[serde(default)]
    local_port: Option<u16>,
}

async fn get_local_managed_services(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let configs = state.config.read().await.agent_compute.services.clone();
    let views = state.managed_services.list_views(&configs).await;
    let items: Vec<LocalManagedServiceItem> = configs
        .into_iter()
        .zip(views)
        .map(|(config, runtime)| LocalManagedServiceItem { config, runtime })
        .collect();
    Json(items).into_response()
}

async fn detect_local_managed_services(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match tokio::task::spawn_blocking(compute::detect_local_service_presets).await {
        Ok(presets) => Json(presets).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn upsert_local_managed_service(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpsertManagedServiceRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let name = req.name.trim().to_string();
    let command = req.command.trim().to_string();
    if name.is_empty() || command.is_empty() {
        return bad_request("服务名称和启动命令不能为空");
    }
    if req.port == state.ipc_port {
        return bad_request("服务端口不能与 LinkDesk 本地 IPC 端口冲突");
    }
    let service_id = req.service_id.unwrap_or_else(Uuid::new_v4);
    let item = ManagedServiceConfig {
        service_id,
        name,
        kind: if req.kind.trim().is_empty() {
            "custom".into()
        } else {
            req.kind.trim().to_string()
        },
        work_dir: req.work_dir.trim().to_string(),
        command,
        port: req.port,
        health_path: req.health_path.trim().to_string(),
        notes: req.notes.trim().to_string(),
        exclusive_gpu: req.exclusive_gpu,
        idle_auto_stop_mins: req.idle_auto_stop_mins.min(1440),
    };
    {
        let mut cfg = state.config.write().await;
        if let Some(existing) = cfg
            .agent_compute
            .services
            .iter_mut()
            .find(|s| s.service_id == service_id)
        {
            *existing = item.clone();
        } else {
            cfg.agent_compute.services.push(item.clone());
        }
        if item.port > 0
            && item.port != state.ipc_port
            && !cfg.agent_compute.allowed_tunnel_ports.contains(&item.port)
        {
            cfg.agent_compute.allowed_tunnel_ports.push(item.port);
            cfg.agent_compute.allowed_tunnel_ports.sort_unstable();
        }
    }
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    let runtime = state
        .managed_services
        .list_views(std::slice::from_ref(&item))
        .await
        .into_iter()
        .next()
        .unwrap();
    Json(LocalManagedServiceItem {
        config: item,
        runtime,
    })
    .into_response()
}

async fn delete_local_managed_service(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(service_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    state.managed_services.remove_runtime(service_id).await;
    {
        let mut cfg = state.config.write().await;
        cfg.agent_compute
            .services
            .retain(|s| s.service_id != service_id);
    }
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn start_local_managed_service(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(service_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let all_services = state.config.read().await.agent_compute.services.clone();
    let Some(svc_cfg) = all_services
        .iter()
        .find(|s| s.service_id == service_id)
        .cloned()
    else {
        return bad_request(format!("未找到本机托管服务 {service_id}"));
    };
    match state
        .managed_services
        .start_service_with_preemption(&svc_cfg, &all_services)
        .await
    {
        Ok((view, preempted)) => {
            state
                .managed_services
                .touch_service_activity(svc_cfg.service_id, svc_cfg.port)
                .await;
            if !preempted.is_empty() {
                state
                    .remote_tasks
                    .record_instant_audit(
                        "本机主机".into(),
                        "显存让位",
                        format!(
                            "[GpuPreempt] 启动 {} 前已自动释放: {}",
                            svc_cfg.name,
                            preempted.join(", ")
                        ),
                        format!("Preempted exclusive GPU services: {}", preempted.join(", ")),
                    )
                    .await;
            }
            Json(view).into_response()
        }
        Err(err) => bad_request(err.to_string()),
    }
}

async fn stop_local_managed_service(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(service_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let Some(svc_cfg) = state
        .config
        .read()
        .await
        .agent_compute
        .services
        .iter()
        .find(|s| s.service_id == service_id)
        .cloned()
    else {
        return bad_request(format!("未找到本机托管服务 {service_id}"));
    };
    match state.managed_services.stop_service(&svc_cfg).await {
        Ok(view) => Json(view).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn get_local_managed_service_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(service_id): Path<Uuid>,
    Query(q): Query<TaskLogsQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let Some(svc_cfg) = state
        .config
        .read()
        .await
        .agent_compute
        .services
        .iter()
        .find(|s| s.service_id == service_id)
        .cloned()
    else {
        return bad_request(format!("未找到本机托管服务 {service_id}"));
    };
    let logs = state
        .managed_services
        .get_logs(&svc_cfg, q.tail_bytes)
        .await;
    Json(logs).into_response()
}

async fn get_remote_managed_services(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(peer_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_list_managed_services(&state, peer_id).await {
        Ok(list) => Json(list).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn start_remote_managed_service(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((peer_id, service_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<RemoteStartServiceRequest>>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let opts = body.map(|b| b.0).unwrap_or_default();
    let service = match client::remote_start_managed_service(&state, peer_id, service_id).await {
        Ok(s) => s,
        Err(err) => return bad_request(err.to_string()),
    };
    let mut tunnel: Option<ActiveTunnelInfo> = None;
    if opts.auto_tunnel && service.port > 0 {
        let lp = opts.local_port.unwrap_or(service.port);
        let existing = state
            .tunnels
            .list()
            .await
            .into_iter()
            .find(|t| t.peer_id == peer_id && t.remote_port == service.port);
        if let Some(ex) = existing {
            tunnel = Some(ex);
        } else if let Ok(opened) = state
            .tunnels
            .open_tunnel(
                state.clone(),
                peer_id,
                lp,
                service.port,
                Some(service.name.clone()),
            )
            .await
        {
            tunnel = Some(opened);
        }
    }
    Json(serde_json::json!({
        "service": service,
        "tunnel": tunnel,
    }))
    .into_response()
}

async fn stop_remote_managed_service(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((peer_id, service_id)): Path<(Uuid, Uuid)>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_stop_managed_service(&state, peer_id, service_id).await {
        Ok(service) => Json(service).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn get_remote_managed_service_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((peer_id, service_id)): Path<(Uuid, Uuid)>,
    Query(q): Query<TaskLogsQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match client::remote_get_managed_service_logs(&state, peer_id, service_id, q.tail_bytes as u32)
        .await
    {
        Ok(logs) => Json(logs).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct StartWatchRequest {
    peer_id: Uuid,
    local_share_id: Uuid,
    #[serde(default)]
    local_rel_path: String,
    remote_share_id: Uuid,
    #[serde(default)]
    remote_rel_path: String,
    #[serde(default)]
    ignore_patterns: Option<Vec<String>>,
    #[serde(default)]
    debounce_ms: Option<u64>,
    #[serde(default = "default_true_ipc")]
    sync_on_start: bool,
}

fn default_true_ipc() -> bool {
    true
}

async fn get_sync_watches(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<WatchRuleStatus> = state.watch_sync.list().await;
    Json(list).into_response()
}

async fn post_start_sync_watch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartWatchRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state
        .watch_sync
        .start_watch(
            state.clone(),
            req.peer_id,
            req.local_share_id,
            req.local_rel_path,
            req.remote_share_id,
            req.remote_rel_path,
            req.ignore_patterns,
            req.debounce_ms,
            req.sync_on_start,
        )
        .await
    {
        Ok(status) => Json(status).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn delete_sync_watch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(watch_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.watch_sync.stop_watch(watch_id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn get_qos_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.qos_status().await).into_response()
}

async fn post_qos_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut req): Json<QosConfig>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    req.realtime_limit_mbps = req.realtime_limit_mbps.clamp(5, 200);
    req.manual_limit_mbps = req.manual_limit_mbps.min(200);
    state.config.write().await.qos = req;
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(state.qos_status().await).into_response()
}

async fn get_tunnels(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<ActiveTunnelInfo> = state.tunnels.list().await;
    Json(list).into_response()
}

async fn post_open_tunnel(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<OpenTunnelRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state
        .tunnels
        .open_tunnel(
            state.clone(),
            req.peer_id,
            req.local_port,
            req.remote_port,
            req.label,
        )
        .await
    {
        Ok(info) => Json(info).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

async fn delete_tunnel(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(tunnel_id): Path<Uuid>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    match state.tunnels.close_tunnel(tunnel_id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => bad_request(err.to_string()),
    }
}

fn build_mcp_info(ipc_port: u16, mcp_token: String) -> McpInfoResponse {
    let http_url = format!("http://127.0.0.1:{ipc_port}/mcp");
    let daemon_exe_path = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "linkdesk-daemon.exe".into());
    let stdio_config_json = serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "linkdesk": {
                "command": daemon_exe_path,
                "args": ["--mcp-stdio"]
            }
        }
    }))
    .unwrap_or_default();
    let http_config_json = serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "linkdesk": {
                "url": http_url,
                "headers": {
                    "Authorization": format!("Bearer {mcp_token}")
                }
            }
        }
    }))
    .unwrap_or_default();
    McpInfoResponse {
        http_url,
        mcp_token,
        daemon_exe_path,
        stdio_config_json,
        http_config_json,
    }
}

async fn get_mcp_info(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let token = state.config.read().await.mcp_token.clone();
    Json(build_mcp_info(state.ipc_port, token)).into_response()
}

fn default_compute_skill_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".agents")
        .join("skills")
        .join("linkdesk-compute")
        .join("SKILL.md")
}

async fn get_mcp_skill(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let path = default_compute_skill_path();
    let installed = path.is_file();
    let markdown = mcp::render_compute_skill_markdown();
    Json(serde_json::json!({
        "skill_name": "linkdesk-compute",
        "default_install_path": path.to_string_lossy(),
        "installed": installed,
        "markdown": markdown,
    }))
    .into_response()
}

async fn post_install_mcp_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let path = default_compute_skill_path();
    if let Some(parent) = path.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            return bad_request(format!("创建 Skill 目录失败: {err}"));
        }
    }
    let markdown = mcp::render_compute_skill_markdown();
    if let Err(err) = std::fs::write(&path, markdown.as_bytes()) {
        return bad_request(format!("写入 SKILL.md 失败: {err}"));
    }
    info!(path = %path.display(), "installed linkdesk-compute Agent Skill");
    Json(serde_json::json!({
        "ok": true,
        "skill_name": "linkdesk-compute",
        "path": path.to_string_lossy(),
        "bytes": markdown.len(),
    }))
    .into_response()
}

async fn post_rotate_mcp_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let new_token = generate_mcp_token();
    state.config.write().await.mcp_token = new_token.clone();
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(build_mcp_info(state.ipc_port, new_token)).into_response()
}

// ---- Dual-PC Audio Matrix IPC ----

#[derive(Debug, Deserialize)]
struct AudioStateQuery {
    #[serde(default)]
    peer_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
struct AudioMatrixStateResponse {
    config: AudioConfig,
    local_inventory: AudioInventorySnapshot,
    remote_inventory: Option<AudioInventorySnapshot>,
    remote_error: Option<String>,
    routes: Vec<AudioRouteStatus>,
    inbound: Vec<InboundAudioStreamView>,
}

#[derive(Debug, Deserialize)]
struct SetAudioEndpointReq {
    host: String,
    device_id: String,
    #[serde(default)]
    volume: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct SetAudioSessionReq {
    host: String,
    pid: u32,
    #[serde(default)]
    volume: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct UpdateAudioTargetReq {
    #[serde(default)]
    gain: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
    #[serde(default)]
    delay_ms: Option<u16>,
}

async fn get_audio_state(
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

async fn post_audio_config(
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

async fn post_audio_endpoint_state(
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

async fn post_audio_session_state(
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

async fn post_audio_route(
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

async fn delete_audio_route(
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

async fn post_audio_route_target(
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

async fn patch_audio_route_target(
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

async fn delete_audio_route_target(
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

async fn delete_audio_inbound(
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

async fn post_audio_stop_all(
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

async fn post_audio_open_system_mixer(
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

#[derive(Debug, Deserialize)]
struct ScreenControlQuery {
    #[serde(default)]
    peer_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
struct ScreenControlBothResponse {
    local: ScreenControlState,
    remote: Option<ScreenControlState>,
    remote_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ScreenControlApplyReq {
    host: String,
    #[serde(flatten)]
    patch: ScreenControlPatch,
}

#[derive(Debug, Deserialize)]
struct ScreenControlSyncReq {
    peer_id: Uuid,
}

#[derive(Debug, Deserialize)]
struct ScreenControlActionReq {
    host: String,
    action: QuickScreenAction,
}

async fn get_screen_control_state(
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

async fn post_screen_control_apply(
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

async fn post_screen_control_sync(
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

async fn post_screen_control_action(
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

async fn post_screen_control_toggle_eye_care_both(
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

pub async fn run_ipc_server(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
) -> Result<()> {
    let bind_addr = listener.local_addr()?;
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::RANGE,
            HeaderName::from_static("x-requested-with"),
        ]);

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/snapshot", get(get_snapshot))
        .route("/api/status", get(get_status))
        .route("/api/device/name", patch(patch_device_name))
        .route("/api/peers", get(get_peers))
        .route("/api/peers/probe", post(probe_peer))
        .route("/api/peers/trusted", get(get_trusted_peers))
        .route("/api/peers/trusted/{device_id}", delete(remove_trusted_peer))
        .route("/api/pair/start", post(start_pair))
        .route("/api/pair/pending", get(get_pending_pairings))
        .route("/api/pair/attempts", get(get_pair_attempts))
        .route("/api/pair/respond", post(respond_pair))
        .route("/api/shares", get(get_shares).post(add_share))
        .route("/api/shares/local", get(get_local_shares_detail))
        .route("/api/shares/{share_id}", delete(remove_share))
        .route(
            "/api/shares/{share_id}/permissions",
            patch(update_share_permissions),
        )
        .route("/api/files/list", get(list_local_files))
        .route("/api/files/search", get(search_local_files))
        .route("/api/files/mkdir", post(post_local_mkdir))
        .route("/api/files/rename", post(post_local_rename))
        .route("/api/files/delete", post(post_local_delete))
        .route("/api/files/open-local", post(post_open_local_file))
        .route("/api/files/open-remote", post(post_open_remote_file))
        .route("/api/remote/{peer_id}/shares", get(remote_list_shares))
        .route("/api/remote/{peer_id}/files/list", get(remote_list_files))
        .route("/api/remote/{peer_id}/files/search", get(search_remote_files))
        .route("/api/remote/{peer_id}/files/mkdir", post(remote_mkdir))
        .route("/api/remote/{peer_id}/files/rename", post(remote_rename))
        .route("/api/remote/{peer_id}/files/delete", post(remote_delete))
        .route("/api/transfers", get(get_transfers))
        .route("/api/transfers/finished", delete(clear_finished_transfers))
        .route("/api/transfers/{transfer_id}/cancel", post(post_cancel_transfer))
        .route("/api/transfers/download", post(start_download))
        .route("/api/transfers/download-folder", post(start_download_folder))
        .route("/api/transfers/upload", post(start_upload))
        .route("/api/transfers/upload-folder", post(start_upload_folder))
        .route("/api/diagnostics", get(get_diagnostics))
        .route("/api/diagnostics/speedtest", post(post_speedtest))
        .route("/api/diagnostics/open-cache", delete(clear_open_cache))
        .route("/api/netshare/status", get(get_netshare_status))
        .route("/api/netshare/enable", post(post_netshare_enable))
        .route("/api/netshare/disable", post(post_netshare_disable))
        .route("/api/netshare/reactivate", post(post_netshare_reactivate))
        .route("/api/netshare/join", post(post_netshare_join))
        .route("/api/netshare/restore", post(post_netshare_restore))
        .route("/api/compute/local-stats", get(get_local_compute_stats))
        .route("/api/compute/remote-stats/{peer_id}", get(get_remote_compute_stats))
        .route("/api/agent/config", get(get_agent_config).post(post_agent_config))
        .route("/api/agent/tasks", get(get_agent_tasks))
        .route("/api/agent/tasks/{task_id}/logs", get(get_agent_task_logs))
        .route("/api/agent/tasks/{task_id}/kill", post(post_kill_agent_task))
        .route("/api/agent/emergency-stop", post(post_agent_emergency_stop))
        .route("/api/agent/approvals", get(get_agent_approvals))
        .route(
            "/api/agent/approvals/{approval_id}/respond",
            post(post_respond_agent_approval),
        )
        .route("/api/agent/lease", post(post_agent_lease))
        .route(
            "/api/agent/services",
            get(get_local_managed_services).post(upsert_local_managed_service),
        )
        .route("/api/agent/services/detect", get(detect_local_managed_services))
        .route(
            "/api/agent/services/{service_id}",
            delete(delete_local_managed_service),
        )
        .route(
            "/api/agent/services/{service_id}/start",
            post(start_local_managed_service),
        )
        .route(
            "/api/agent/services/{service_id}/stop",
            post(stop_local_managed_service),
        )
        .route(
            "/api/agent/services/{service_id}/logs",
            get(get_local_managed_service_logs),
        )
        .route(
            "/api/remote/{peer_id}/services",
            get(get_remote_managed_services),
        )
        .route(
            "/api/remote/{peer_id}/services/{service_id}/start",
            post(start_remote_managed_service),
        )
        .route(
            "/api/remote/{peer_id}/services/{service_id}/stop",
            post(stop_remote_managed_service),
        )
        .route(
            "/api/remote/{peer_id}/services/{service_id}/logs",
            get(get_remote_managed_service_logs),
        )
        .route("/api/tunnels", get(get_tunnels))
        .route("/api/tunnels/open", post(post_open_tunnel))
        .route("/api/tunnels/{tunnel_id}", delete(delete_tunnel))
        .route(
            "/api/sync/watches",
            get(get_sync_watches).post(post_start_sync_watch),
        )
        .route("/api/sync/watches/{watch_id}", delete(delete_sync_watch))
        .route("/api/qos/status", get(get_qos_status))
        .route("/api/qos/config", post(post_qos_config))
        .route("/api/audio/state", get(get_audio_state))
        .route("/api/audio/config", post(post_audio_config))
        .route("/api/audio/endpoint-state", post(post_audio_endpoint_state))
        .route("/api/audio/session-state", post(post_audio_session_state))
        .route("/api/audio/routes", post(post_audio_route))
        .route("/api/audio/routes/{route_id}", delete(delete_audio_route))
        .route(
            "/api/audio/routes/{route_id}/targets",
            post(post_audio_route_target),
        )
        .route(
            "/api/audio/routes/{route_id}/targets/{target_id}",
            patch(patch_audio_route_target).delete(delete_audio_route_target),
        )
        .route("/api/audio/inbound/{stream_id}", delete(delete_audio_inbound))
        .route("/api/audio/stop-all", post(post_audio_stop_all))
        .route(
            "/api/audio/open-system-mixer",
            post(post_audio_open_system_mixer),
        )
        .route("/api/screen-control/state", get(get_screen_control_state))
        .route("/api/screen-control/apply", post(post_screen_control_apply))
        .route(
            "/api/screen-control/sync-to-peer",
            post(post_screen_control_sync),
        )
        .route(
            "/api/screen-control/action",
            post(post_screen_control_action),
        )
        .route(
            "/api/screen-control/toggle-eye-care-both",
            post(post_screen_control_toggle_eye_care_both),
        )
        .route("/api/mcp/info", get(get_mcp_info))
        .route("/api/mcp/skill", get(get_mcp_skill))
        .route("/api/mcp/skill/install", post(post_install_mcp_skill))
        .route("/api/mcp/rotate-token", post(post_rotate_mcp_token))
        .route("/mcp", post(mcp::handle_mcp_http))
        .route(
            "/api/transfers/upload-stream",
            post(upload_stream).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/preview/local", get(preview_local))
        .route("/api/preview/remote/{peer_id}", get(preview_remote))
        .route("/api/kvm/status", get(get_kvm_status))
        .route("/api/kvm/conflicts", get(get_kvm_conflicts))
        .route("/api/kvm/config", post(update_kvm_config))
        .route("/api/kvm/start", post(start_kvm))
        .route("/api/kvm/stop", post(stop_kvm))
        .route("/api/kvm/lock", post(post_kvm_lock))
        .route("/api/kvm/toggle-lock", post(post_kvm_toggle_lock))
        .route("/api/system/build-info", get(get_system_build_info))
        .route("/api/system/update-policy", post(post_system_update_policy))
        .route("/api/system/push-update/{peer_id}", post(post_system_push_update))
        .route("/api/system/shutdown", post(post_system_shutdown))
        .route(
            "/api/clipboard/history",
            get(get_clipboard_history).delete(clear_clipboard_history),
        )
        .route("/api/clipboard/push", post(post_push_clipboard))
        .route(
            "/api/clipboard/apply/{item_id}",
            post(apply_clipboard_history_item),
        )
        .route("/api/sync/diff", post(post_sync_diff))
        .route("/api/sync/execute", post(post_sync_execute))
        .route("/api/display/status", get(get_display_status))
        .route("/api/display/config", post(update_display_config))
        .route("/api/display/modes", get(get_display_modes))
        .route("/api/display/resolution", post(post_set_display_resolution))
        .route("/api/display/keyframe", post(post_display_keyframe))
        .route("/api/display/driver", post(post_toggle_virtual_driver))
        .route("/api/display/extend", post(post_extend_display))
        .route("/api/display/start", post(post_start_display))
        .route("/api/display/stop", post(post_stop_display))
        .route("/api/display/ws", get(display_ws))
        .layer(cors)
        .with_state(state);

    info!(%bind_addr, "local IPC server listening");
    axum::serve(listener, app).await?;
    Ok(())
}
