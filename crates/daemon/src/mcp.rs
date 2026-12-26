//! Built-in Model Context Protocol (MCP) JSON-RPC 2.0 server for LinkDesk.
//!
//! Exposes both:
//! 1. Streamable HTTP MCP endpoint (`POST /mcp` on loopback `127.0.0.1` with Bearer `mcp_token` or `ipc_token`).
//! 2. Zero-config stdio bridge (`linkdesk-daemon.exe --mcp-stdio`) that reads `runtime.json`
//!    and forwards JSON-RPC lines to the running local daemon — works out of the box with
//!    Google Antigravity, DeepSeek Harness (DSH), Claude Code, Cursor, and any MCP client.

use std::sync::Arc;

use anyhow::{bail, Context, Result};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use linkdesk_proto::AgentTaskStatus;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

use crate::client;
use crate::config::{default_state_dir, runtime_info_path, RuntimeInfo};
use crate::state::AppState;
use crate::sync::{self, SyncDirection};

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    #[allow(dead_code)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

fn rpc_ok(id: Option<Value>, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(result),
        error: None,
    }
}

fn rpc_err(id: Option<Value>, code: i32, message: impl Into<String>) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
        }),
    }
}

fn tool_text_ok(payload: Value) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_text_err(msg: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg.into() }],
        "isError": true
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "linkdesk_list_peers",
            "description": "List paired and online LinkDesk peer PCs on the local direct Ethernet/LAN link. Call this first if you need a peer_id (if only one peer is paired, other tools default to it automatically).",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "linkdesk_host_stats",
            "description": "Query real-time hardware telemetry of a paired host PC (CPU %, cores, RAM, NVIDIA GPU utilization/VRAM/temp) and whether its Agent Compute Bridge, remote commands, and port tunnels are enabled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "peer_id": { "type": "string", "description": "Optional peer UUID (defaults to the first online paired peer)." }
                }
            }
        },
        {
            "name": "linkdesk_list_shares",
            "description": "List whitelisted shared directories on a paired host PC (or local PC if local=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "peer_id": { "type": "string", "description": "Optional peer UUID." },
                    "local": { "type": "boolean", "description": "Set true to list this local PC's shares instead of the remote peer." }
                }
            }
        },
        {
            "name": "linkdesk_list_dir",
            "description": "List files and subdirectories inside a whitelisted share on a paired host PC.",
            "inputSchema": {
                "type": "object",
                "required": ["share_id"],
                "properties": {
                    "peer_id": { "type": "string", "description": "Optional peer UUID." },
                    "share_id": { "type": "string", "description": "Share UUID or exact share label." },
                    "rel_path": { "type": "string", "description": "Relative path inside the share (empty for share root)." }
                }
            }
        },
        {
            "name": "linkdesk_search_files",
            "description": "Recursively search for files/folders by case-insensitive substring inside a paired host PC's whitelisted share.",
            "inputSchema": {
                "type": "object",
                "required": ["share_id", "query"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "share_id": { "type": "string", "description": "Share UUID or exact share label." },
                    "query": { "type": "string", "description": "Case-insensitive filename substring." },
                    "max_results": { "type": "integer", "description": "Max results (default 100)." }
                }
            }
        },
        {
            "name": "linkdesk_read_file",
            "description": "Read a UTF-8 text file directly from a paired host PC's whitelisted share (up to 512 KiB).",
            "inputSchema": {
                "type": "object",
                "required": ["share_id", "rel_path"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "share_id": { "type": "string", "description": "Share UUID or exact share label." },
                    "rel_path": { "type": "string", "description": "Forward-slash relative path inside the share." },
                    "max_bytes": { "type": "integer", "description": "Max bytes to read (default 262144, max 524288)." }
                }
            }
        },
        {
            "name": "linkdesk_write_file",
            "description": "Create or overwrite a UTF-8 text file inside a paired host PC's whitelisted share (requires host Agent Bridge allow_file_write and share upload permission).",
            "inputSchema": {
                "type": "object",
                "required": ["share_id", "rel_path", "content"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "share_id": { "type": "string", "description": "Share UUID or exact share label." },
                    "rel_path": { "type": "string", "description": "Forward-slash relative path inside the share." },
                    "content": { "type": "string", "description": "UTF-8 file content to write." }
                }
            }
        },
        {
            "name": "linkdesk_sync_folder",
            "description": "Compare or incrementally sync a local whitelisted share folder with a remote host share folder over Gigabit TLS 1.3.",
            "inputSchema": {
                "type": "object",
                "required": ["local_share_id", "remote_share_id"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "local_share_id": { "type": "string", "description": "Local share UUID or label." },
                    "local_rel_path": { "type": "string", "description": "Relative folder path in local share (default root)." },
                    "remote_share_id": { "type": "string", "description": "Remote share UUID or label." },
                    "remote_rel_path": { "type": "string", "description": "Relative folder path in remote share (default root)." },
                    "mode": {
                        "type": "string",
                        "enum": ["diff", "push_local", "pull_remote", "bidirectional_newest"],
                        "description": "diff = preview only; push_local = upload local changes; pull_remote = download remote changes; bidirectional_newest = two-way sync."
                    }
                }
            }
        },
        {
            "name": "linkdesk_run_command",
            "description": "Run a controlled PowerShell/shell command inside a whitelisted share directory on the paired host PC (requires host Agent Bridge enabled). Can wait briefly for short commands or return immediately with task_id for long-running builds/training.",
            "inputSchema": {
                "type": "object",
                "required": ["share_id", "command"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "share_id": { "type": "string", "description": "Whitelisted host share UUID or label used as execution sandbox." },
                    "rel_cwd": { "type": "string", "description": "Optional relative subdirectory inside the share." },
                    "command": { "type": "string", "description": "Command to execute on the host PC." },
                    "timeout_secs": { "type": "integer", "description": "Hard timeout in seconds (default 600, max 3600)." },
                    "wait_secs": { "type": "integer", "description": "Seconds to wait inline for completion before returning task_id (default 15, max 120; set 0 for immediate background start)." }
                }
            }
        },
        {
            "name": "linkdesk_task_status",
            "description": "Inspect running/recent remote commands on the paired host PC, fetch live stdout/stderr logs, or terminate a running task's process tree.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["list", "logs", "kill"] },
                    "task_id": { "type": "string", "description": "Task UUID (required for logs and kill)." },
                    "tail_bytes": { "type": "integer", "description": "Tail log bytes to return (default 65536)." }
                }
            }
        },
        {
            "name": "linkdesk_port_tunnel",
            "description": "Manage encrypted TLS 1.3 localhost port tunnels to services running on the paired host PC (e.g. Ollama 11434, LM Studio 1234, ComfyUI 8188, Jupyter 8888, DevServer 5173/3000).",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "open", "close"] },
                    "peer_id": { "type": "string" },
                    "local_port": { "type": "integer", "description": "Local 127.0.0.1 port to listen on (defaults to remote_port)." },
                    "remote_port": { "type": "integer", "description": "Target localhost port on the host PC (required for open)." },
                    "label": { "type": "string", "description": "Optional friendly name (e.g. Ollama, ComfyUI)." },
                    "tunnel_id": { "type": "string", "description": "Tunnel UUID (required for close)." }
                }
            }
        },
        {
            "name": "linkdesk_host_services",
            "description": "List, start, stop, or inspect logs of preconfigured long-running compute services on the paired host PC (e.g. ComfyUI, Ollama, Jupyter). Services run without hard timeouts until stopped; action='start' can wait until healthy and automatically open a TLS 1.3 localhost tunnel returning local_url.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "start", "stop", "logs"] },
                    "peer_id": { "type": "string", "description": "Optional peer UUID or display name." },
                    "service": { "type": "string", "description": "Service UUID or name (case-insensitive, e.g. 'ComfyUI', 'Ollama'); required for start/stop/logs." },
                    "auto_tunnel": { "type": "boolean", "description": "For start: automatically open or reuse a TLS 1.3 localhost tunnel to the service port (default true)." },
                    "local_port": { "type": "integer", "description": "For start with auto_tunnel: optional local 127.0.0.1 port override (defaults to service port)." },
                    "wait_ready_secs": { "type": "integer", "description": "For start: seconds to wait inline until the service port/health probe is ready (default 30, max 120; set 0 to return immediately)." },
                    "close_tunnel": { "type": "boolean", "description": "For stop: also close any local tunnel targeting this service's port (default true)." },
                    "tail_bytes": { "type": "integer", "description": "For logs: tail log bytes to return (default 32768)." }
                }
            }
        },
        {
            "name": "linkdesk_watch_sync",
            "description": "Manage real-time Workspace Watch Mode auto-sync rules that push local file edits over Gigabit TLS 1.3 automatically (ignoring .git, node_modules, target, __pycache__, .venv, dist by default).",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "start", "stop"] },
                    "peer_id": { "type": "string" },
                    "local_share_id": { "type": "string", "description": "Local share UUID or label (required for start)." },
                    "local_rel_path": { "type": "string", "description": "Optional relative subdirectory inside local share." },
                    "remote_share_id": { "type": "string", "description": "Remote share UUID or label (required for start)." },
                    "remote_rel_path": { "type": "string", "description": "Optional relative subdirectory inside remote share." },
                    "ignore_patterns": { "type": "array", "items": { "type": "string" }, "description": "Optional override ignore list." },
                    "debounce_ms": { "type": "integer", "description": "Debounce delay in ms (default 800)." },
                    "sync_on_start": { "type": "boolean", "description": "Run an initial push sync when starting (default true)." },
                    "watch_id": { "type": "string", "description": "Watch rule UUID (required for stop)." }
                }
            }
        },
        {
            "name": "linkdesk_peer_screenshot",
            "description": "Capture a live PNG screenshot of the paired host PC's desktop monitor for GUI visual inspection (strictly requires host opt-in allow_gui_control=true). Returns an image content block plus coordinate metadata.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "peer_id": { "type": "string" },
                    "monitor_index": { "type": "integer", "description": "Optional 0-based monitor index (defaults to host primary monitor)." },
                    "max_width": { "type": "integer", "description": "Max output width in pixels (default 1280, range 320..2560)." }
                }
            }
        },
        {
            "name": "linkdesk_peer_gui_action",
            "description": "Execute a controlled mouse/keyboard GUI action on the paired host PC (strictly requires host opt-in allow_gui_control=true). Use coordinates from linkdesk_peer_screenshot along with coord_width/coord_height for exact scaling.",
            "inputSchema": {
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "peer_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["click", "move", "drag", "scroll", "type_text", "hotkey"] },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "from_x": { "type": "integer" },
                    "from_y": { "type": "integer" },
                    "to_x": { "type": "integer" },
                    "to_y": { "type": "integer" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"] },
                    "double": { "type": "boolean" },
                    "delta_y": { "type": "integer", "description": "Wheel scroll notches (positive = up, negative = down)." },
                    "text": { "type": "string", "description": "Unicode text to type (for type_text)." },
                    "keys": { "type": "array", "items": { "type": "string" }, "description": "Key names e.g. ['ctrl','s'] or ['enter'] (for hotkey)." },
                    "monitor_index": { "type": "integer" },
                    "coord_width": { "type": "integer", "description": "Width of the screenshot image that coordinates came from." },
                    "coord_height": { "type": "integer", "description": "Height of the screenshot image that coordinates came from." }
                }
            }
        }
    ])
}

async fn resolve_peer_id(state: &AppState, arg: Option<&str>) -> Result<Uuid> {
    if let Some(raw) = arg.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(id) = Uuid::parse_str(raw) {
            return Ok(id);
        }
        // Allow matching by display_name as a convenience for Agents.
        let cfg = state.config.read().await;
        if let Some(found) = cfg
            .trusted_peers
            .values()
            .find(|p| p.display_name.eq_ignore_ascii_case(raw))
        {
            return Ok(found.device_id.0);
        }
        bail!("未找到匹配的已配对设备: {raw}");
    }
    let cfg = state.config.read().await;
    let discovered = state.discovered_peers.read().await;
    if let Some(online) = cfg
        .trusted_peers
        .keys()
        .find(|id| discovered.contains_key(id))
    {
        return Ok(*online);
    }
    if let Some(first) = cfg.trusted_peers.keys().next() {
        return Ok(*first);
    }
    bail!("当前没有已配对的对端电脑，请先在 LinkDesk 中完成配对")
}

async fn resolve_remote_share_id(state: &AppState, peer_id: Uuid, raw: &str) -> Result<Uuid> {
    let trimmed = raw.trim();
    if let Ok(id) = Uuid::parse_str(trimmed) {
        return Ok(id);
    }
    let shares = client::remote_list_shares(state, peer_id).await?;
    shares
        .into_iter()
        .find(|s| s.label.eq_ignore_ascii_case(trimmed))
        .map(|s| s.share_id)
        .ok_or_else(|| anyhow::anyhow!("对端未找到共享目录: {trimmed}"))
}

async fn resolve_local_share_id(state: &AppState, raw: &str) -> Result<Uuid> {
    let trimmed = raw.trim();
    if let Ok(id) = Uuid::parse_str(trimmed) {
        return Ok(id);
    }
    let shares = state.shares.read().await.list_summaries();
    shares
        .into_iter()
        .find(|s| s.label.eq_ignore_ascii_case(trimmed))
        .map(|s| s.share_id)
        .ok_or_else(|| anyhow::anyhow!("本机未找到共享目录: {trimmed}"))
}

async fn dispatch_tool(state: &Arc<AppState>, name: &str, args: &Value) -> Result<Value> {
    match name {
        "linkdesk_list_peers" => {
            let local = state.local_peer_summary().await;
            let discovered = state.discovered_peers.read().await;
            let cfg = state.config.read().await;
            let peers: Vec<Value> = cfg
                .trusted_peers
                .values()
                .map(|p| {
                    let ip = discovered
                        .get(&p.device_id.0)
                        .map(|d| d.addr.ip().to_string())
                        .or_else(|| p.last_known_ip.clone());
                    json!({
                        "peer_id": p.device_id.0,
                        "display_name": p.display_name,
                        "online": discovered.contains_key(&p.device_id.0),
                        "ip": ip,
                        "control_port": p.control_port,
                        "data_port": p.data_port
                    })
                })
                .collect();
            Ok(json!({
                "local_device": {
                    "device_id": local.device_id.0,
                    "display_name": local.display_name,
                    "os": local.os
                },
                "trusted_peers": peers
            }))
        }
        "linkdesk_host_stats" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let stats = client::remote_hardware_stats(state, peer_id).await?;
            Ok(serde_json::to_value(stats)?)
        }
        "linkdesk_list_shares" => {
            if args.get("local").and_then(Value::as_bool).unwrap_or(false) {
                let shares = state.shares.read().await.list_summaries();
                return Ok(serde_json::to_value(shares)?);
            }
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let shares = client::remote_list_shares(state, peer_id).await?;
            Ok(serde_json::to_value(shares)?)
        }
        "linkdesk_list_dir" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let share_arg = args
                .get("share_id")
                .and_then(Value::as_str)
                .context("missing share_id")?;
            let share_id = resolve_remote_share_id(state, peer_id, share_arg).await?;
            let rel_path = args
                .get("rel_path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let entries = client::remote_list_dir(state, peer_id, share_id, rel_path).await?;
            Ok(serde_json::to_value(entries)?)
        }
        "linkdesk_search_files" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let share_arg = args
                .get("share_id")
                .and_then(Value::as_str)
                .context("missing share_id")?;
            let share_id = resolve_remote_share_id(state, peer_id, share_arg).await?;
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .context("missing query")?
                .to_string();
            let max_results = args
                .get("max_results")
                .and_then(Value::as_u64)
                .unwrap_or(100) as u32;
            let entries =
                client::remote_search_files(state, peer_id, share_id, query, max_results).await?;
            Ok(serde_json::to_value(entries)?)
        }
        "linkdesk_read_file" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let share_arg = args
                .get("share_id")
                .and_then(Value::as_str)
                .context("missing share_id")?;
            let share_id = resolve_remote_share_id(state, peer_id, share_arg).await?;
            let rel_path = args
                .get("rel_path")
                .and_then(Value::as_str)
                .context("missing rel_path")?
                .to_string();
            let max_bytes = args
                .get("max_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(256 * 1024) as u32;
            let (content, total_bytes, truncated) =
                client::remote_read_file_text(state, peer_id, share_id, rel_path.clone(), max_bytes)
                    .await?;
            Ok(json!({
                "rel_path": rel_path,
                "total_bytes": total_bytes,
                "truncated": truncated,
                "content": content
            }))
        }
        "linkdesk_write_file" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let share_arg = args
                .get("share_id")
                .and_then(Value::as_str)
                .context("missing share_id")?;
            let share_id = resolve_remote_share_id(state, peer_id, share_arg).await?;
            let rel_path = args
                .get("rel_path")
                .and_then(Value::as_str)
                .context("missing rel_path")?
                .to_string();
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .context("missing content")?
                .to_string();
            let bytes = content.len();
            client::remote_write_file_text(state, peer_id, share_id, rel_path.clone(), content)
                .await?;
            Ok(json!({
                "ok": true,
                "rel_path": rel_path,
                "bytes_written": bytes
            }))
        }
        "linkdesk_sync_folder" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let local_arg = args
                .get("local_share_id")
                .and_then(Value::as_str)
                .context("missing local_share_id")?;
            let remote_arg = args
                .get("remote_share_id")
                .and_then(Value::as_str)
                .context("missing remote_share_id")?;
            let local_share_id = resolve_local_share_id(state, local_arg).await?;
            let remote_share_id = resolve_remote_share_id(state, peer_id, remote_arg).await?;
            let local_rel = args
                .get("local_rel_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let remote_rel = args
                .get("remote_rel_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mode = args.get("mode").and_then(Value::as_str).unwrap_or("diff");
            match mode {
                "diff" => {
                    let report = sync::diff_folders(
                        state,
                        peer_id,
                        local_share_id,
                        local_rel,
                        remote_share_id,
                        remote_rel,
                    )
                    .await?;
                    Ok(serde_json::to_value(report)?)
                }
                "push_local" | "pull_remote" | "bidirectional_newest" => {
                    let direction = match mode {
                        "push_local" => SyncDirection::PushLocal,
                        "pull_remote" => SyncDirection::PullRemote,
                        _ => SyncDirection::BidirectionalNewest,
                    };
                    let summary = sync::execute_folder_sync(
                        state.clone(),
                        peer_id,
                        local_share_id,
                        local_rel.to_string(),
                        remote_share_id,
                        remote_rel.to_string(),
                        direction,
                    )
                    .await?;
                    Ok(serde_json::to_value(summary)?)
                }
                other => bail!("invalid sync mode: {other}"),
            }
        }
        "linkdesk_run_command" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let share_arg = args
                .get("share_id")
                .and_then(Value::as_str)
                .context("missing share_id")?;
            let share_id = resolve_remote_share_id(state, peer_id, share_arg).await?;
            let rel_cwd = args
                .get("rel_cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let command = args
                .get("command")
                .and_then(Value::as_str)
                .context("missing command")?
                .to_string();
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(Value::as_u64)
                .unwrap_or(600) as u32;
            let wait_secs = args
                .get("wait_secs")
                .and_then(Value::as_u64)
                .unwrap_or(15)
                .min(120);

            let task = client::remote_start_command(
                state,
                peer_id,
                share_id,
                rel_cwd,
                command,
                timeout_secs,
            )
            .await?;

            if wait_secs == 0 {
                return Ok(json!({ "task": task, "output": "", "waited": false }));
            }

            let deadline =
                tokio::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let logs =
                    client::remote_get_task_logs(state, peer_id, task.task_id, 64 * 1024).await?;
                if !matches!(
                    logs.task.status,
                    AgentTaskStatus::Running | AgentTaskStatus::Queued
                ) || tokio::time::Instant::now() >= deadline
                {
                    return Ok(serde_json::to_value(logs)?);
                }
            }
        }
        "linkdesk_task_status" => {
            let peer_id = resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .context("missing action")?;
            match action {
                "list" => {
                    let tasks = client::remote_list_tasks(state, peer_id).await?;
                    Ok(serde_json::to_value(tasks)?)
                }
                "logs" => {
                    let task_id = Uuid::parse_str(
                        args.get("task_id")
                            .and_then(Value::as_str)
                            .context("missing task_id")?,
                    )?;
                    let tail_bytes = args
                        .get("tail_bytes")
                        .and_then(Value::as_u64)
                        .unwrap_or(64 * 1024) as u32;
                    let logs =
                        client::remote_get_task_logs(state, peer_id, task_id, tail_bytes).await?;
                    Ok(serde_json::to_value(logs)?)
                }
                "kill" => {
                    let task_id = Uuid::parse_str(
                        args.get("task_id")
                            .and_then(Value::as_str)
                            .context("missing task_id")?,
                    )?;
                    client::remote_kill_task(state, peer_id, task_id).await?;
                    Ok(json!({ "ok": true, "killed_task_id": task_id }))
                }
                other => bail!("invalid action: {other}"),
            }
        }
        "linkdesk_port_tunnel" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .context("missing action")?;
            match action {
                "list" => Ok(serde_json::to_value(state.tunnels.list().await)?),
                "open" => {
                    let peer_id =
                        resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
                    let remote_port = args
                        .get("remote_port")
                        .and_then(Value::as_u64)
                        .context("missing remote_port")? as u16;
                    let local_port = args
                        .get("local_port")
                        .and_then(Value::as_u64)
                        .map(|p| p as u16)
                        .unwrap_or(remote_port);
                    let label = args.get("label").and_then(Value::as_str).map(String::from);
                    let info = state
                        .tunnels
                        .open_tunnel(state.clone(), peer_id, local_port, remote_port, label)
                        .await?;
                    Ok(serde_json::to_value(info)?)
                }
                "close" => {
                    let tunnel_id = Uuid::parse_str(
                        args.get("tunnel_id")
                            .and_then(Value::as_str)
                            .context("missing tunnel_id")?,
                    )?;
                    state.tunnels.close_tunnel(tunnel_id).await?;
                    Ok(json!({ "ok": true, "closed_tunnel_id": tunnel_id }))
                }
                other => bail!("invalid action: {other}"),
            }
        }
        "linkdesk_host_services" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .context("missing action")?;
            let peer_id =
                resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let services = client::remote_list_managed_services(state, peer_id).await?;

            let resolve_service = |raw: &str| -> Result<linkdesk_proto::ManagedServiceView> {
                let needle = raw.trim();
                if let Ok(id) = Uuid::parse_str(needle) {
                    if let Some(found) = services.iter().find(|s| s.service_id == id) {
                        return Ok(found.clone());
                    }
                }
                if let Some(found) = services
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(needle))
                {
                    return Ok(found.clone());
                }
                if let Some(found) = services
                    .iter()
                    .find(|s| s.kind.eq_ignore_ascii_case(needle))
                {
                    return Ok(found.clone());
                }
                bail!("未在对端找到托管服务: {needle}");
            };

            match action {
                "list" => {
                    let tunnels = state.tunnels.list().await;
                    let enriched: Vec<Value> = services
                        .into_iter()
                        .map(|svc| {
                            let tun = tunnels
                                .iter()
                                .find(|t| t.peer_id == peer_id && t.remote_port == svc.port && svc.port > 0);
                            json!({
                                "service": svc,
                                "local_url": tun.map(|t| format!("http://127.0.0.1:{}", t.local_port)),
                                "tunnel_id": tun.map(|t| t.tunnel_id),
                            })
                        })
                        .collect();
                    Ok(json!(enriched))
                }
                "start" => {
                    let raw = args
                        .get("service")
                        .and_then(Value::as_str)
                        .context("missing service (UUID or name)")?;
                    let target = resolve_service(raw)?;
                    let mut view =
                        client::remote_start_managed_service(state, peer_id, target.service_id)
                            .await?;
                    let wait_secs = args
                        .get("wait_ready_secs")
                        .and_then(Value::as_u64)
                        .unwrap_or(30)
                        .min(120);
                    if !view.ready && wait_secs > 0 {
                        let deadline =
                            tokio::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
                        while tokio::time::Instant::now() < deadline {
                            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
                            if let Ok(list) =
                                client::remote_list_managed_services(state, peer_id).await
                            {
                                if let Some(curr) =
                                    list.into_iter().find(|s| s.service_id == target.service_id)
                                {
                                    view = curr;
                                    if view.ready
                                        || matches!(
                                            view.status,
                                            linkdesk_proto::ManagedServiceStatus::Failed
                                                | linkdesk_proto::ManagedServiceStatus::Stopped
                                        )
                                    {
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    let auto_tunnel = args
                        .get("auto_tunnel")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let mut tunnel_info = None;
                    if auto_tunnel && view.port > 0 {
                        let existing = state
                            .tunnels
                            .list()
                            .await
                            .into_iter()
                            .find(|t| t.peer_id == peer_id && t.remote_port == view.port);
                        if let Some(ex) = existing {
                            tunnel_info = Some(ex);
                        } else {
                            let lp = args
                                .get("local_port")
                                .and_then(Value::as_u64)
                                .map(|p| p as u16)
                                .unwrap_or(view.port);
                            if let Ok(opened) = state
                                .tunnels
                                .open_tunnel(
                                    state.clone(),
                                    peer_id,
                                    lp,
                                    view.port,
                                    Some(view.name.clone()),
                                )
                                .await
                            {
                                tunnel_info = Some(opened);
                            }
                        }
                    }
                    let local_url = tunnel_info
                        .as_ref()
                        .map(|t| format!("http://127.0.0.1:{}", t.local_port));
                    Ok(json!({
                        "service": view,
                        "local_url": local_url,
                        "tunnel": tunnel_info,
                    }))
                }
                "stop" => {
                    let raw = args
                        .get("service")
                        .and_then(Value::as_str)
                        .context("missing service (UUID or name)")?;
                    let target = resolve_service(raw)?;
                    let view =
                        client::remote_stop_managed_service(state, peer_id, target.service_id)
                            .await?;
                    let close_tunnel = args
                        .get("close_tunnel")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let mut closed_tunnels = Vec::new();
                    if close_tunnel && target.port > 0 {
                        let matching: Vec<Uuid> = state
                            .tunnels
                            .list()
                            .await
                            .into_iter()
                            .filter(|t| t.peer_id == peer_id && t.remote_port == target.port)
                            .map(|t| t.tunnel_id)
                            .collect();
                        for tid in matching {
                            if state.tunnels.close_tunnel(tid).await.is_ok() {
                                closed_tunnels.push(tid);
                            }
                        }
                    }
                    Ok(json!({
                        "service": view,
                        "closed_tunnels": closed_tunnels,
                    }))
                }
                "logs" => {
                    let raw = args
                        .get("service")
                        .and_then(Value::as_str)
                        .context("missing service (UUID or name)")?;
                    let target = resolve_service(raw)?;
                    let tail = args
                        .get("tail_bytes")
                        .and_then(Value::as_u64)
                        .unwrap_or(32 * 1024) as u32;
                    let logs = client::remote_get_managed_service_logs(
                        state,
                        peer_id,
                        target.service_id,
                        tail,
                    )
                    .await?;
                    Ok(serde_json::to_value(logs)?)
                }
                other => bail!("invalid action: {other}"),
            }
        }
        "linkdesk_watch_sync" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .context("missing action")?;
            match action {
                "list" => Ok(serde_json::to_value(state.watch_sync.list().await)?),
                "start" => {
                    let peer_id =
                        resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
                    let local_share = resolve_local_share_id(
                        state,
                        args.get("local_share_id")
                            .and_then(Value::as_str)
                            .context("missing local_share_id")?,
                    )
                    .await?;
                    let remote_share = resolve_remote_share_id(
                        state,
                        peer_id,
                        args.get("remote_share_id")
                            .and_then(Value::as_str)
                            .context("missing remote_share_id")?,
                    )
                    .await?;
                    let local_rel = args
                        .get("local_rel_path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let remote_rel = args
                        .get("remote_rel_path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let ignore_patterns = args
                        .get("ignore_patterns")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        });
                    let debounce_ms = args.get("debounce_ms").and_then(Value::as_u64);
                    let sync_on_start = args
                        .get("sync_on_start")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let status = state
                        .watch_sync
                        .start_watch(
                            state.clone(),
                            peer_id,
                            local_share,
                            local_rel,
                            remote_share,
                            remote_rel,
                            ignore_patterns,
                            debounce_ms,
                            sync_on_start,
                        )
                        .await?;
                    Ok(serde_json::to_value(status)?)
                }
                "stop" => {
                    let watch_id = Uuid::parse_str(
                        args.get("watch_id")
                            .and_then(Value::as_str)
                            .context("missing watch_id")?,
                    )?;
                    state.watch_sync.stop_watch(watch_id).await?;
                    Ok(json!({ "ok": true, "stopped_watch_id": watch_id }))
                }
                other => bail!("invalid action: {other}"),
            }
        }
        "linkdesk_peer_screenshot" => {
            let peer_id =
                resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let monitor_index = args
                .get("monitor_index")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let max_width = args
                .get("max_width")
                .and_then(Value::as_u64)
                .unwrap_or(1280) as u32;
            let shot =
                client::remote_capture_screen(state, peer_id, monitor_index, max_width).await?;
            let meta_text = serde_json::to_string_pretty(&json!({
                "width": shot.width,
                "height": shot.height,
                "native_width": shot.native_width,
                "native_height": shot.native_height,
                "monitor_index": shot.monitor_index,
                "monitor_name": shot.monitor_name,
                "monitor_count": shot.monitor_count,
                "mime_type": shot.mime_type,
                "captured_at": shot.captured_at,
                "hint": "Pass coord_width=width and coord_height=height to linkdesk_peer_gui_action when clicking points seen in this image."
            }))?;
            Ok(json!({
                "__mcp_content": [
                    {
                        "type": "image",
                        "data": shot.data_base64,
                        "mimeType": shot.mime_type
                    },
                    {
                        "type": "text",
                        "text": meta_text
                    }
                ]
            }))
        }
        "linkdesk_peer_gui_action" => {
            let peer_id =
                resolve_peer_id(state, args.get("peer_id").and_then(Value::as_str)).await?;
            let action: linkdesk_proto::PeerGuiAction = serde_json::from_value(args.clone())
                .context("GUI 操控参数格式不正确，请检查 kind 及对应字段")?;
            let summary = crate::gui::summarize_gui_action(&action);
            client::remote_gui_action(state, peer_id, action).await?;
            Ok(json!({ "ok": true, "executed": summary }))
        }
        other => bail!("unknown MCP tool: {other}"),
    }
}

async fn check_mcp_auth(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(token) = auth.strip_prefix("Bearer ") else {
        return false;
    };
    if token == state.ipc_token {
        return true;
    }
    let mcp_token = state.config.read().await.mcp_token.clone();
    !mcp_token.is_empty() && token == mcp_token
}

/// Axum handler for `POST /mcp` (Streamable HTTP JSON-RPC 2.0 MCP Server).
pub async fn handle_mcp_http(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    if !check_mcp_auth(&state, &headers).await {
        return (
            StatusCode::UNAUTHORIZED,
            Json(rpc_err(req.id, -32001, "unauthorized: invalid MCP Bearer token")),
        )
            .into_response();
    }

    // Notifications (no id) like `notifications/initialized` return 202 Accepted cleanly.
    if req.id.is_none() && req.method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }

    let response = match req.method.as_str() {
        "initialize" => {
            let client_ver = req
                .params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            let negotiated = if client_ver == "2025-03-26" {
                "2025-03-26"
            } else {
                "2024-11-05"
            };
            rpc_ok(
                req.id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "linkdesk",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "LinkDesk dual-PC Gigabit TLS 1.3 Agent Bridge. Use linkdesk_list_peers to discover paired host PCs, linkdesk_host_stats for CPU/RAM/GPU telemetry, linkdesk_host_services to list/start/stop preconfigured long-running host services (ComfyUI, Ollama, Jupyter) with automatic port tunneling and readiness wait, linkdesk_watch_sync for real-time workspace auto-sync, linkdesk_read_file/write_file/sync_folder for whitelisted workspace files, linkdesk_run_command/task_status for controlled host command execution, linkdesk_port_tunnel for localhost access, and linkdesk_peer_screenshot/linkdesk_peer_gui_action for opt-in host GUI automation."
                }),
            )
        }
        "ping" => rpc_ok(req.id, json!({})),
        "tools/list" => rpc_ok(req.id, json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let tool_name = req
                .params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match dispatch_tool(&state, tool_name, &args).await {
                Ok(val) => {
                    if let Some(blocks) = val.get("__mcp_content") {
                        rpc_ok(
                            req.id,
                            json!({
                                "content": blocks,
                                "isError": false
                            }),
                        )
                    } else {
                        rpc_ok(req.id, tool_text_ok(val))
                    }
                }
                Err(err) => rpc_ok(req.id, tool_text_err(err.to_string())),
            }
        }
        other => rpc_err(req.id, -32601, format!("method not found: {other}")),
    };

    (StatusCode::OK, Json(response)).into_response()
}

/// Zero-config MCP stdio bridge mode (`linkdesk-daemon.exe --mcp-stdio`).
/// Reads JSON-RPC 2.0 lines from stdin, dynamically loads `runtime.json` for the live
/// local daemon's loopback address & token, posts to `/mcp`, and writes responses to stdout.
pub async fn run_stdio_bridge() -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let err_json = serde_json::to_string(&rpc_err(
                    None,
                    -32700,
                    format!("invalid JSON-RPC input: {err}"),
                ))?;
                stdout.write_all(err_json.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                continue;
            }
        };

        let is_notification = parsed.get("id").is_none()
            && parsed
                .get("method")
                .and_then(Value::as_str)
                .map(|m| m.starts_with("notifications/"))
                .unwrap_or(false);

        match forward_to_local_daemon(trimmed).await {
            Ok(Some(body)) if !is_notification => {
                stdout.write_all(body.trim().as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
            Ok(_) => {}
            Err(err) if !is_notification => {
                let id = parsed.get("id").cloned();
                let err_json = serde_json::to_string(&rpc_err(
                    id,
                    -32000,
                    format!("LinkDesk daemon unavailable: {err}"),
                ))?;
                stdout.write_all(err_json.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
            Err(_) => {}
        }
    }
    Ok(())
}

async fn forward_to_local_daemon(body: &str) -> Result<Option<String>> {
    let runtime_path = runtime_info_path(&default_state_dir());
    let raw = std::fs::read_to_string(&runtime_path)
        .with_context(|| format!("请先启动 LinkDesk（未找到 {}）", runtime_path.display()))?;
    let info: RuntimeInfo = serde_json::from_str(&raw)?;
    let host_port = info
        .ipc_addr
        .trim_start_matches("http://")
        .trim_end_matches('/');

    let mut stream = tokio::net::TcpStream::connect(host_port)
        .await
        .with_context(|| format!("无法连接本机 LinkDesk 服务 ({host_port})"))?;
    let req_bytes = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        info.ipc_token,
        body.len(),
        body
    );
    stream.write_all(req_bytes.as_bytes()).await?;
    stream.flush().await?;

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await?;
    let resp_str = String::from_utf8_lossy(&resp);
    let Some((head, resp_body)) = resp_str.split_once("\r\n\r\n") else {
        bail!("invalid HTTP response from LinkDesk daemon");
    };
    if head.starts_with("HTTP/1.1 202") || resp_body.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(resp_body.to_string()))
}

/// Generates a production-ready `SKILL.md` teaching Antigravity / DSH / Claude Code / Cursor
/// how to orchestrate a paired high-compute host PC through LinkDesk's 15 MCP tools safely.
pub fn render_compute_skill_markdown() -> String {
    r#"---
name: linkdesk-compute
description: Orchestrate a paired high-compute Windows host PC (RTX GPU, ComfyUI, Ollama, builds, benchmarks) over direct Gigabit TLS 1.3 using LinkDesk MCP tools safely and efficiently. Use whenever a task benefits from offloading GPU inference, image generation, heavy compilation, or inspecting/operating the paired workstation.
---

# LinkDesk Dual-PC Compute Orchestrator Skill

Follow this disciplined workflow whenever orchestrating a paired host PC via the `linkdesk` MCP server:

## 1. Discover & Inspect Hardware First
1. Call `linkdesk_list_peers` to get the online paired host's `peer_id` and `display_name`.
2. Call `linkdesk_host_stats` on that `peer_id` to inspect CPU cores, free RAM, **GPU model / free VRAM / temperature**, and enabled host permissions (`agent_bridge_enabled`, `allow_commands`, `allow_port_tunnels`, `allow_gui_control`).
3. Never assume an 8 GB GPU can run two large models simultaneously — check VRAM usage first.

## 2. Prefer Managed Host Services (`linkdesk_host_services`) Over Raw Shell Launches
1. Call `linkdesk_host_services` with `action: "list"` first to see preconfigured services (ComfyUI, Ollama, Jupyter, etc.), their ports, `exclusive_gpu` status, and whether they are already running.
2. To start a service and open its encrypted localhost tunnel in **one step**, call:
   - `linkdesk_host_services` with `action: "start"`, `service_id`, `wait_ready_secs: 45`, `auto_tunnel: true`.
   - LinkDesk automatically preempts conflicting `exclusive_gpu` services to prevent VRAM OOM, waits for the loopback health probe, and binds `127.0.0.1:<port>` locally over TLS 1.3.
3. Inspect logs with `action: "logs"` if startup fails; stop manually with `action: "stop"` when you finish a large GPU job and want to immediately free VRAM (otherwise the host's Idle Auto-Stop watchdog will reclaim VRAM automatically after the configured idle window).

## 3. Sync Code & Pull Artifacts Cleanly
1. For one-off project syncs, call `linkdesk_list_shares` and `linkdesk_sync_folder` (incremental diff + SHA-256).
2. For active iterative editing on the secondary PC, enable `linkdesk_watch_sync` (`action: "start"`) so edits push automatically while skipping `.git`, `node_modules`, `target`, and `.venv`.
3. After remote inference or builds finish, pull final outputs back into the local share via `linkdesk_sync_folder` or `linkdesk_read_file`.

## 4. Controlled Remote Execution & Compute Job Queue
1. Use `linkdesk_run_command` inside a whitelisted share for scripts, builds, and benchmarks (UTF-8 Python environment is injected automatically).
2. Poll `linkdesk_task_status` until `status` is `completed` or `failed` (note: if the host's concurrency cap is reached, LinkDesk automatically places excess jobs in `queued` state and drains them FIFO).
3. Avoid destructive or system-modifying commands (`rm -rf`, `Remove-Item`, `shutdown`, `reg`, `taskkill`) unless explicitly requested by the user — the host's high-risk approval gate will prompt the host user and fail closed on timeout.

## 5. Opt-In GUI Vision & Action (Fallback Only)
- Prefer APIs, tunnels, and CLI commands whenever possible.
- Only when a host desktop window truly requires GUI inspection or interaction (and `allow_gui_control` is enabled or temporarily leased on the host), call `linkdesk_peer_screenshot` first to inspect coordinates, then issue targeted `linkdesk_peer_gui_action` steps and re-verify with a screenshot.
"#
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_skill_markdown_has_valid_frontmatter_and_tools() {
        let md = render_compute_skill_markdown();
        assert!(md.starts_with("---\nname: linkdesk-compute\n"));
        for tool in [
            "linkdesk_list_peers",
            "linkdesk_host_stats",
            "linkdesk_host_services",
            "linkdesk_watch_sync",
            "linkdesk_run_command",
            "linkdesk_peer_screenshot",
        ] {
            assert!(md.contains(tool), "skill missing {tool}");
        }
    }

    #[test]
    fn exposes_all_fifteen_mcp_tools_with_valid_schemas() {
        let defs = tool_definitions();
        let arr = defs.as_array().expect("tools list must be array");
        assert_eq!(arr.len(), 15);
        for required in [
            "linkdesk_host_services",
            "linkdesk_watch_sync",
            "linkdesk_peer_screenshot",
            "linkdesk_peer_gui_action",
        ] {
            assert!(
                arr.iter()
                    .any(|t| t.get("name").and_then(Value::as_str) == Some(required)),
                "missing MCP tool: {required}"
            );
        }
        for item in arr {
            assert!(item.get("name").and_then(Value::as_str).is_some());
            assert!(item.get("description").and_then(Value::as_str).is_some());
            assert_eq!(
                item.get("inputSchema")
                    .and_then(|s| s.get("type"))
                    .and_then(Value::as_str),
                Some("object")
            );
        }
    }
}
