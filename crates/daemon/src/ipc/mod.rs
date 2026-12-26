//! Local authenticated loopback IPC API for the Tauri 2 desktop app.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::middleware::{self, Next};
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


mod audio;
#[path = "compute.rs"]
mod compute_ipc;
mod display;
mod files;
mod kvm;
#[path = "netshare.rs"]
mod netshare_ipc;
mod peers;
mod screen;

use audio::*;
use compute_ipc::*;
use display::*;
use files::*;
use kvm::*;
use netshare_ipc::*;
use peers::*;
use screen::*;

#[derive(Debug, Serialize)]
pub(super) struct StatusResponse {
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
pub(super) struct TrustedPeerView {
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
pub(super) struct AddShareRequest {
    label: String,
    root_path: PathBuf,
    #[serde(default)]
    permissions: SharePermissions,
}

#[derive(Debug, Deserialize)]
pub(super) struct ListFilesQuery {
    share_id: Uuid,
    #[serde(default)]
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct ProbePeerRequest {
    ip: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct StartPairRequest {
    device_id: Uuid,
    display_name: String,
    ip: String,
    control_port: u16,
    cert_fingerprint: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct RespondPairRequest {
    device_id: Uuid,
    accept: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct RemoteMkdirRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct RemoteRenameRequest {
    share_id: Uuid,
    from_rel_path: String,
    to_rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct RemoteDeleteRequest {
    share_id: Uuid,
    rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct DownloadTransferRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    rel_path: String,
    dest_share_id: Uuid,
    dest_rel_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct UploadTransferRequest {
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
    /// Either an absolute local file path OR (local_share_id + local_rel_path).
    local_path: Option<PathBuf>,
    local_share_id: Option<Uuid>,
    local_rel_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct UploadStreamQuery {
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct PreviewQuery {
    share_id: Uuid,
    rel_path: String,
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn check_auth(headers: &HeaderMap, expected_token: &str) -> bool {
    let Some(raw) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    raw.strip_prefix("Bearer ")
        .map(|tok| ct_eq(tok, expected_token))
        .unwrap_or(false)
}

fn check_auth_or_query(headers: &HeaderMap, query_token: Option<&str>, expected: &str) -> bool {
    if check_auth(headers, expected) {
        return true;
    }
    query_token.map(|t| ct_eq(t, expected)).unwrap_or(false)
}

async fn require_ipc_auth(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !check_auth(req.headers(), &state.ipc_token) {
        return unauthorized();
    }
    next.run(req).await
}

async fn require_ipc_auth_or_query(
    State(state): State<Arc<AppState>>,
    query: Query<HashMap<String, String>>,
    req: Request,
    next: Next,
) -> Response {
    let query_tok = query.get("token").map(String::as_str);
    if !check_auth_or_query(req.headers(), query_tok, &state.ipc_token) {
        return unauthorized();
    }
    next.run(req).await
}

pub(super) fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

pub(super) fn bad_request(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

pub(super) async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true, "service": "linkdesk-daemon" }))
}

#[derive(Debug, Serialize)]
pub(super) struct ComputeSummary {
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
pub(super) struct SnapshotResponse {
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

pub(super) async fn build_status_response(state: &AppState) -> StatusResponse {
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

pub(super) async fn get_snapshot(State(state): State<Arc<AppState>>) -> Response {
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

    let public_routes = Router::new().route("/api/health", get(health));

    // `/mcp` authenticates independently using `mcp_token`.
    let mcp_routes = Router::new().route("/mcp", post(mcp::handle_mcp_http));

    // Browser <img>/<video>/<iframe> and WebSocket endpoints cannot set Authorization headers.
    let query_auth_routes = Router::new()
        .route("/api/preview/local", get(preview_local))
        .route("/api/preview/remote/{peer_id}", get(preview_remote))
        .route("/api/display/ws", get(display_ws))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_ipc_auth_or_query,
        ));

    let protected_routes = Router::new()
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
        .route(
            "/api/transfers/upload-stream",
            post(upload_stream).layer(DefaultBodyLimit::disable()),
        )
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
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_ipc_auth,
        ));

    let app = Router::new()
        .merge(public_routes)
        .merge(mcp_routes)
        .merge(query_auth_routes)
        .merge(protected_routes)
        .layer(cors)
        .with_state(state);

    info!(%bind_addr, "local IPC server listening");
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn ct_eq_matches_only_identical_tokens() {
        assert!(ct_eq("abc123", "abc123"));
        assert!(!ct_eq("abc123", "abc124"));
        assert!(!ct_eq("abc123", "abc12"));
        assert!(!ct_eq("abc123", ""));
    }

    #[test]
    fn check_auth_accepts_only_exact_bearer_token() {
        let mut h = HeaderMap::new();
        assert!(!check_auth(&h, "secret"));

        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic secret"));
        assert!(!check_auth(&h, "secret"));

        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer wrong"));
        assert!(!check_auth(&h, "secret"));

        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer secret"));
        assert!(check_auth(&h, "secret"));
    }

    #[test]
    fn check_auth_or_query_accepts_header_or_query_token() {
        let empty = HeaderMap::new();
        assert!(!check_auth_or_query(&empty, None, "secret"));
        assert!(!check_auth_or_query(&empty, Some("wrong"), "secret"));
        assert!(check_auth_or_query(&empty, Some("secret"), "secret"));

        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer secret"));
        assert!(check_auth_or_query(&h, Some("wrong"), "secret"));
    }
}
