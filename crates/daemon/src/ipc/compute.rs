//! Compute stats, agent tasks, approvals, managed services, sync watches, tunnels, and MCP IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct TaskLogsQuery {
    #[serde(default = "default_tail_bytes")]
    tail_bytes: usize,
}

pub(super) fn default_tail_bytes() -> usize {
    64 * 1024
}

#[derive(Debug, Deserialize)]
pub(super) struct OpenTunnelRequest {
    peer_id: Uuid,
    local_port: u16,
    remote_port: u16,
    label: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct McpInfoResponse {
    http_url: String,
    mcp_token: String,
    daemon_exe_path: String,
    stdio_config_json: String,
    http_config_json: String,
}

pub(super) async fn get_local_compute_stats(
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

pub(super) async fn get_remote_compute_stats(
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

pub(super) async fn get_agent_config(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.config.read().await.agent_compute.clone()).into_response()
}

pub(super) async fn post_agent_config(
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

pub(super) async fn get_agent_tasks(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.remote_tasks.list_summaries().await).into_response()
}

pub(super) async fn get_agent_task_logs(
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

pub(super) async fn post_kill_agent_task(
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

pub(super) async fn post_agent_emergency_stop(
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
pub(super) struct GrantLeaseRequest {
    /// Minutes to grant temporary authorization (0 revokes immediately).
    minutes: u32,
    #[serde(default)]
    include_gui: bool,
}

pub(super) async fn get_agent_approvals(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.approvals.list_pending().await).into_response()
}

pub(super) async fn post_respond_agent_approval(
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

pub(super) async fn post_agent_lease(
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
pub(super) struct LocalManagedServiceItem {
    config: ManagedServiceConfig,
    runtime: ManagedServiceView,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpsertManagedServiceRequest {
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
pub(super) struct RemoteStartServiceRequest {
    #[serde(default)]
    auto_tunnel: bool,
    #[serde(default)]
    local_port: Option<u16>,
}

pub(super) async fn get_local_managed_services(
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

pub(super) async fn detect_local_managed_services(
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

pub(super) async fn upsert_local_managed_service(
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

pub(super) async fn delete_local_managed_service(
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

pub(super) async fn start_local_managed_service(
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

pub(super) async fn stop_local_managed_service(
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

pub(super) async fn get_local_managed_service_logs(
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

pub(super) async fn get_remote_managed_services(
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

pub(super) async fn start_remote_managed_service(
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

pub(super) async fn stop_remote_managed_service(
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

pub(super) async fn get_remote_managed_service_logs(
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
pub(super) struct StartWatchRequest {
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

pub(super) fn default_true_ipc() -> bool {
    true
}

pub(super) async fn get_sync_watches(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<WatchRuleStatus> = state.watch_sync.list().await;
    Json(list).into_response()
}

pub(super) async fn post_start_sync_watch(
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

pub(super) async fn delete_sync_watch(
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

pub(super) async fn get_tunnels(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let list: Vec<ActiveTunnelInfo> = state.tunnels.list().await;
    Json(list).into_response()
}

pub(super) async fn post_open_tunnel(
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

pub(super) async fn delete_tunnel(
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

pub(super) fn build_mcp_info(ipc_port: u16, mcp_token: String) -> McpInfoResponse {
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

pub(super) async fn get_mcp_info(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let token = state.config.read().await.mcp_token.clone();
    Json(build_mcp_info(state.ipc_port, token)).into_response()
}

pub(super) fn default_compute_skill_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".agents")
        .join("skills")
        .join("linkdesk-compute")
        .join("SKILL.md")
}

pub(super) async fn get_mcp_skill(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

pub(super) async fn post_install_mcp_skill(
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

pub(super) async fn post_rotate_mcp_token(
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
