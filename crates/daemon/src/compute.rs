//! Host hardware telemetry, controlled whitelisted remote command runner (with process-tree
//! Kill Switch), and encrypted TLS 1.3 localhost port tunneling for LinkDesk Agent Compute Bridge.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context as TaskContext, Poll};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use linkdesk_proto::{
    read_json_frame, write_json_frame, AgentTaskLogsResponse, AgentTaskStatus, AgentTaskSummary,
    DataStreamHeader, DataStreamResponse, GpuStat, HostHardwareStats, ManagedServiceConfig,
    ManagedServiceLogsResponse, ManagedServiceStatus, ManagedServiceView,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch, RwLock};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::client::connect_tls;
use crate::state::AppState;

const MAX_TASK_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_RETAINED_TASKS: usize = 40;

pub fn default_allowed_tunnel_ports() -> Vec<u16> {
    vec![11434, 1234, 8188, 7860, 8888, 3000, 5173, 8000]
}

fn default_true() -> bool {
    true
}

fn default_max_concurrent_tasks() -> u32 {
    3
}

fn default_timeout_secs() -> u32 {
    600
}

fn default_approval_timeout_secs() -> u32 {
    60
}

/// Host-side policy controlling whether paired peers' AI Agents can collaborate on this PC.
/// Strictly opt-in (`enabled = false` by default) with transparent audit & 1-click Kill Switch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentComputeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub allow_commands: bool,
    #[serde(default = "default_true")]
    pub allow_file_write: bool,
    #[serde(default = "default_true")]
    pub allow_port_tunnels: bool,
    /// Separate strictly opt-in high-privilege permission for remote GUI screenshot & mouse/keyboard automation.
    #[serde(default)]
    pub allow_gui_control: bool,
    /// When empty, all whitelisted shares are accessible; when non-empty, restricts Agent access
    /// strictly to the selected share IDs.
    #[serde(default)]
    pub allowed_share_ids: Vec<Uuid>,
    #[serde(default = "default_allowed_tunnel_ports")]
    pub allowed_tunnel_ports: Vec<u16>,
    #[serde(default)]
    pub allow_any_localhost_port: bool,
    #[serde(default = "default_max_concurrent_tasks")]
    pub max_concurrent_tasks: u32,
    #[serde(default = "default_timeout_secs")]
    pub default_timeout_secs: u32,
    /// Queue excess remote tasks FIFO when `max_concurrent_tasks` is reached instead of rejecting.
    #[serde(default = "default_true")]
    pub queue_excess_tasks: bool,
    /// Require host UI confirmation (or an active temporary lease) before executing high-risk commands.
    #[serde(default = "default_true")]
    pub require_approval_for_high_risk: bool,
    /// Seconds to wait for host approval before failing closed (default 60s).
    #[serde(default = "default_approval_timeout_secs")]
    pub approval_timeout_secs: u32,
    /// Optional time-limited host authorization lease (auto-expires via background watchdog).
    #[serde(default)]
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// When true, the active temporary lease also enables GUI control until expiration.
    #[serde(default)]
    pub lease_includes_gui: bool,
    /// Host-preconfigured long-running compute services (ComfyUI, Ollama, Jupyter, etc.).
    #[serde(default)]
    pub services: Vec<ManagedServiceConfig>,
}

impl Default for AgentComputeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_commands: true,
            allow_file_write: true,
            allow_port_tunnels: true,
            allow_gui_control: false,
            allowed_share_ids: Vec::new(),
            allowed_tunnel_ports: default_allowed_tunnel_ports(),
            allow_any_localhost_port: false,
            max_concurrent_tasks: default_max_concurrent_tasks(),
            default_timeout_secs: default_timeout_secs(),
            queue_excess_tasks: true,
            require_approval_for_high_risk: true,
            approval_timeout_secs: default_approval_timeout_secs(),
            lease_expires_at: None,
            lease_includes_gui: false,
            services: Vec::new(),
        }
    }
}

impl AgentComputeConfig {
    pub fn is_share_allowed(&self, share_id: Uuid) -> bool {
        self.allowed_share_ids.is_empty() || self.allowed_share_ids.contains(&share_id)
    }

    pub fn has_active_lease(&self) -> bool {
        self.lease_expires_at
            .map(|exp| exp > Utc::now())
            .unwrap_or(false)
    }

    pub fn effective_gui_control_allowed(&self) -> bool {
        self.enabled
            && (self.allow_gui_control || (self.lease_includes_gui && self.has_active_lease()))
    }

    /// Strict tunnel guard: never exposes port 0 or LinkDesk's own IPC/control/data ports.
    pub fn is_tunnel_port_allowed(
        &self,
        target_port: u16,
        forbidden_ports: &[u16],
    ) -> bool {
        if !self.enabled || !self.allow_port_tunnels || target_port == 0 {
            return false;
        }
        if forbidden_ports.contains(&target_port) {
            return false;
        }
        self.allow_any_localhost_port
            || self.allowed_tunnel_ports.contains(&target_port)
            || self.services.iter().any(|s| s.port == target_port)
    }
}

/// Deterministic classifier detecting destructive or system-modifying shell commands
/// that require explicit host confirmation (or an active scoped lease).
pub fn classify_high_risk_command(command: &str) -> Option<&'static str> {
    let lower = command.to_ascii_lowercase();
    let padded = format!(" {lower} ");
    const PATTERNS: &[(&str, &str)] = &[
        ("rm -rf", "递归强制删除 (rm -rf)"),
        ("rm -fr", "递归强制删除 (rm -fr)"),
        ("remove-item", "PowerShell 删除文件/目录 (Remove-Item)"),
        ("rmdir /s", "递归删除目录 (rmdir /s)"),
        ("rd /s", "递归删除目录 (rd /s)"),
        ("del /", "批量删除文件 (del)"),
        (" format ", "磁盘格式化命令 (format)"),
        ("shutdown", "系统关机/重启命令 (shutdown)"),
        ("restart-computer", "重启计算机 (Restart-Computer)"),
        ("stop-computer", "关闭计算机 (Stop-Computer)"),
        ("reg delete", "删除注册表项 (reg delete)"),
        ("reg add", "修改注册表项 (reg add)"),
        ("bcdedit", "修改启动配置 (bcdedit)"),
        ("diskpart", "磁盘分区操作 (diskpart)"),
        ("netsh ", "网络配置修改 (netsh)"),
        ("sc delete", "删除系统服务 (sc delete)"),
        ("taskkill", "强杀进程 (taskkill)"),
        ("icacls ", "修改文件权限 (icacls)"),
        ("takeown ", "接管文件所有权 (takeown)"),
    ];
    for (needle, reason) in PATTERNS {
        if padded.contains(needle) {
            return Some(*reason);
        }
    }
    None
}

// ---------- High-Risk Operation Approval Queue (Fail-Closed + Scoped Lease) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalView {
    pub approval_id: Uuid,
    pub requester_name: String,
    pub kind: String,
    pub summary: String,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowWithLease {
        minutes: u32,
        #[serde(default)]
        include_gui: bool,
    },
    Deny,
}

struct PendingApprovalEntry {
    view: PendingApprovalView,
    responder: oneshot::Sender<ApprovalDecision>,
}

#[derive(Default)]
pub struct ApprovalManager {
    pending: Arc<RwLock<HashMap<Uuid, PendingApprovalEntry>>>,
}

impl ApprovalManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list_pending(&self) -> Vec<PendingApprovalView> {
        let mut list: Vec<PendingApprovalView> = self
            .pending
            .read()
            .await
            .values()
            .map(|e| e.view.clone())
            .collect();
        list.sort_by_key(|v| v.created_at);
        list
    }

    /// Blocks awaiting host UI decision up to `timeout_secs`; strictly Fail-Closed on timeout.
    pub async fn request_approval(
        &self,
        requester_name: String,
        kind: &str,
        summary: String,
        reason: String,
        timeout_secs: u32,
    ) -> ApprovalDecision {
        let clamped = timeout_secs.clamp(3, 300);
        let approval_id = Uuid::new_v4();
        let now = Utc::now();
        let expires_at = now + chrono::Duration::seconds(clamped as i64);
        let (tx, rx) = oneshot::channel();
        let view = PendingApprovalView {
            approval_id,
            requester_name,
            kind: kind.to_string(),
            summary,
            reason,
            created_at: now,
            expires_at,
        };
        self.pending
            .write()
            .await
            .insert(approval_id, PendingApprovalEntry { view, responder: tx });

        let decision = match tokio::time::timeout(
            std::time::Duration::from_secs(clamped as u64),
            rx,
        )
        .await
        {
            Ok(Ok(d)) => d,
            _ => ApprovalDecision::Deny,
        };
        self.pending.write().await.remove(&approval_id);
        decision
    }

    pub async fn respond(&self, approval_id: Uuid, decision: ApprovalDecision) -> Result<()> {
        let entry = self
            .pending
            .write()
            .await
            .remove(&approval_id)
            .context("未找到该待审批请求（可能已超时或已被处理）")?;
        let _ = entry.responder.send(decision);
        Ok(())
    }

    pub async fn deny_all(&self) -> usize {
        let entries: Vec<PendingApprovalEntry> =
            self.pending.write().await.drain().map(|(_, v)| v).collect();
        let count = entries.len();
        for entry in entries {
            let _ = entry.responder.send(ApprovalDecision::Deny);
        }
        count
    }
}

// ---------- Fast Zero-Overhead Windows Hardware Telemetry (CPU, RAM, GPU) ----------

#[cfg(windows)]
mod win_hw {
    use super::*;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(
            idle: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }

    fn ft_to_u64(ft: &FileTime) -> u64 {
        ((ft.high as u64) << 32) | (ft.low as u64)
    }

    fn read_cpu_times() -> Option<(u64, u64, u64)> {
        let mut idle = FileTime { low: 0, high: 0 };
        let mut kernel = FileTime { low: 0, high: 0 };
        let mut user = FileTime { low: 0, high: 0 };
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        Some((ft_to_u64(&idle), ft_to_u64(&kernel), ft_to_u64(&user)))
    }

    pub fn sample_cpu_percent() -> f32 {
        static PREV: OnceLock<Mutex<Option<(u64, u64, u64)>>> = OnceLock::new();
        let lock = PREV.get_or_init(|| Mutex::new(None));
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());

        let prev = match *guard {
            Some(p) => p,
            None => {
                let Some(first) = read_cpu_times() else {
                    return 0.0;
                };
                std::thread::sleep(std::time::Duration::from_millis(60));
                first
            }
        };

        let Some(curr) = read_cpu_times() else {
            return 0.0;
        };
        *guard = Some(curr);

        let idle_delta = curr.0.saturating_sub(prev.0);
        let kernel_delta = curr.1.saturating_sub(prev.1);
        let user_delta = curr.2.saturating_sub(prev.2);
        let total = kernel_delta.saturating_add(user_delta);
        if total == 0 {
            return 0.0;
        }
        let busy = total.saturating_sub(idle_delta);
        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
    }

    pub fn sample_memory_bytes() -> (u64, u64) {
        let mut st = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
        if ok == 0 {
            return (0, 0);
        }
        let used = st.ull_total_phys.saturating_sub(st.ull_avail_phys);
        (used, st.ull_total_phys)
    }

    pub fn sample_gpus() -> Vec<GpuStat> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let out = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu",
                "--format=csv,noheader,nounits",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        let Ok(output) = out else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        parse_nvidia_smi_csv(&String::from_utf8_lossy(&output.stdout))
    }
}

#[cfg(not(windows))]
mod win_hw {
    use super::*;

    pub fn sample_cpu_percent() -> f32 {
        0.0
    }

    pub fn sample_memory_bytes() -> (u64, u64) {
        (0, 0)
    }

    pub fn sample_gpus() -> Vec<GpuStat> {
        Vec::new()
    }
}

pub fn parse_nvidia_smi_csv(raw: &str) -> Vec<GpuStat> {
    let mut gpus = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').map(|s| s.trim()).collect();
        if cols.len() < 5 {
            continue;
        }
        gpus.push(GpuStat {
            name: cols[0].to_string(),
            utilization_percent: cols[1].parse::<f32>().ok(),
            memory_used_mb: cols[2].parse::<f64>().ok().map(|v| v.round() as u64),
            memory_total_mb: cols[3].parse::<f64>().ok().map(|v| v.round() as u64),
            temperature_c: cols[4].parse::<f32>().ok(),
        });
    }
    gpus
}

pub fn sample_local_hardware_stats(
    hostname: String,
    cfg: &AgentComputeConfig,
    running_task_count: u32,
) -> HostHardwareStats {
    let cpu_usage_percent = win_hw::sample_cpu_percent();
    let (memory_used_bytes, memory_total_bytes) = win_hw::sample_memory_bytes();
    let gpus = win_hw::sample_gpus();
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    HostHardwareStats {
        hostname,
        os: std::env::consts::OS.to_string(),
        cpu_usage_percent: (cpu_usage_percent * 10.0).round() / 10.0,
        cpu_cores,
        memory_used_bytes,
        memory_total_bytes,
        gpus,
        agent_bridge_enabled: cfg.enabled,
        allow_commands: cfg.allow_commands,
        allow_file_write: cfg.allow_file_write,
        allow_port_tunnels: cfg.allow_port_tunnels,
        allow_gui_control: cfg.allow_gui_control,
        running_task_count,
        allowed_tunnel_ports: cfg.allowed_tunnel_ports.clone(),
        sampled_at: Utc::now(),
    }
}

// ---------- Controlled Remote Command Runner & Process-Tree Kill Switch ----------

struct ManagedTask {
    summary: AgentTaskSummary,
    output: Arc<Mutex<String>>,
    truncated: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
    cancel_tx: Option<oneshot::Sender<()>>,
}

struct QueuedTaskSpec {
    task_id: Uuid,
    abs_cwd: PathBuf,
    command: String,
    timeout_secs: u32,
    max_concurrent: u32,
}

#[derive(Default)]
pub struct RemoteTaskManager {
    tasks: Arc<RwLock<HashMap<Uuid, ManagedTask>>>,
    pending_queue: Arc<RwLock<VecDeque<QueuedTaskSpec>>>,
}

fn append_capped_output(buf: &Arc<Mutex<String>>, truncated: &Arc<AtomicBool>, chunk: &[u8]) {
    let text = String::from_utf8_lossy(chunk);
    let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() + text.len() > MAX_TASK_OUTPUT_BYTES {
        truncated.store(true, Ordering::Relaxed);
        let keep = MAX_TASK_OUTPUT_BYTES / 2;
        if guard.len() > keep {
            let mut cut = guard.len() - keep;
            while cut < guard.len() && !guard.is_char_boundary(cut) {
                cut += 1;
            }
            guard.drain(..cut);
        }
    }
    guard.push_str(&text);
}

#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

#[cfg(not(windows))]
fn kill_process_tree(_pid: u32) {}

impl RemoteTaskManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn running_count(&self) -> u32 {
        self.tasks
            .read()
            .await
            .values()
            .filter(|t| t.summary.status == AgentTaskStatus::Running)
            .count() as u32
    }

    pub async fn queued_count(&self) -> u32 {
        self.tasks
            .read()
            .await
            .values()
            .filter(|t| t.summary.status == AgentTaskStatus::Queued)
            .count() as u32
    }

    pub async fn list_summaries(&self) -> Vec<AgentTaskSummary> {
        let mut list: Vec<AgentTaskSummary> = self
            .tasks
            .read()
            .await
            .values()
            .map(|t| {
                let mut s = t.summary.clone();
                s.output_bytes = t
                    .output
                    .lock()
                    .map(|g| g.len())
                    .unwrap_or(s.output_bytes);
                s
            })
            .collect();
        list.sort_by_key(|t| std::cmp::Reverse(t.started_at));
        list
    }

    pub async fn get_logs(&self, task_id: Uuid, tail_bytes: usize) -> Option<AgentTaskLogsResponse> {
        let tasks = self.tasks.read().await;
        let t = tasks.get(&task_id)?;
        let raw = t
            .output
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut summary = t.summary.clone();
        summary.output_bytes = raw.len();
        let was_truncated = t.truncated.load(Ordering::Relaxed);
        let cap = tail_bytes.clamp(1024, MAX_TASK_OUTPUT_BYTES);
        let (output, truncated) = if raw.len() > cap {
            let mut cut = raw.len() - cap;
            while cut < raw.len() && !raw.is_char_boundary(cut) {
                cut += 1;
            }
            (raw[cut..].to_string(), true)
        } else {
            (raw, was_truncated)
        };
        Some(AgentTaskLogsResponse {
            task: summary,
            output,
            truncated,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn spawn_command(
        &self,
        requester_name: String,
        share_id: Uuid,
        share_label: String,
        rel_cwd: String,
        abs_cwd: PathBuf,
        command: String,
        timeout_secs: u32,
        max_concurrent: u32,
        queue_excess: bool,
    ) -> Result<AgentTaskSummary> {
        if command.trim().is_empty() {
            bail!("命令不能为空");
        }
        if !abs_cwd.is_dir() {
            bail!("工作目录不存在: {}", abs_cwd.display());
        }
        let max_conc = max_concurrent.max(1);
        let timeout_clamped = timeout_secs.clamp(5, 3600);
        let task_id = Uuid::new_v4();
        let started_at = Utc::now();

        let should_queue = self.running_count().await >= max_conc;
        if should_queue && !queue_excess {
            bail!("已达到主机最大并发远程任务数 ({max_conc})，请等待当前任务完成或中止后再试");
        }
        if should_queue && self.pending_queue.read().await.len() >= 16 {
            bail!("算力任务排队队列已满（最多 16 个排队任务），请稍后再试");
        }

        let output = Arc::new(Mutex::new(String::new()));
        let truncated = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let initial_status = if should_queue {
            AgentTaskStatus::Queued
        } else {
            AgentTaskStatus::Running
        };

        let summary = AgentTaskSummary {
            task_id,
            requester_name,
            share_id,
            share_label,
            rel_cwd,
            command: command.clone(),
            status: initial_status,
            exit_code: None,
            started_at,
            finished_at: None,
            output_bytes: 0,
        };

        {
            let mut guard = self.tasks.write().await;
            guard.insert(
                task_id,
                ManagedTask {
                    summary: summary.clone(),
                    output: output.clone(),
                    truncated: truncated.clone(),
                    pid: pid.clone(),
                    cancel_tx: None,
                },
            );
            if guard.len() > MAX_RETAINED_TASKS {
                let mut finished: Vec<(Uuid, DateTime<Utc>)> = guard
                    .values()
                    .filter(|t| {
                        !matches!(
                            t.summary.status,
                            AgentTaskStatus::Running | AgentTaskStatus::Queued
                        )
                    })
                    .map(|t| (t.summary.task_id, t.summary.started_at))
                    .collect();
                finished.sort_by_key(|(_, ts)| *ts);
                for (old_id, _) in finished.into_iter().take(guard.len() - MAX_RETAINED_TASKS) {
                    guard.remove(&old_id);
                }
            }
        }

        let spec = QueuedTaskSpec {
            task_id,
            abs_cwd,
            command,
            timeout_secs: timeout_clamped,
            max_concurrent: max_conc,
        };

        if should_queue {
            append_capped_output(
                &output,
                &truncated,
                b"[LinkDesk] Task queued (waiting for available compute slot)...\n",
            );
            self.pending_queue.write().await.push_back(spec);
            return Ok(summary);
        }

        Self::launch_task_now(self.tasks.clone(), self.pending_queue.clone(), spec).await?;
        Ok(summary)
    }

    fn launch_task_now(
        tasks_ref: Arc<RwLock<HashMap<Uuid, ManagedTask>>>,
        queue_ref: Arc<RwLock<VecDeque<QueuedTaskSpec>>>,
        spec: QueuedTaskSpec,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>> {
        Box::pin(async move {
            let task_id = spec.task_id;
            let timeout_clamped = spec.timeout_secs;
            let command = spec.command.clone();
            let mut cmd = {
                #[cfg(windows)]
                {
                    let mut c = tokio::process::Command::new("powershell.exe");
                    let wrapped = format!(
                        "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false); {command}"
                    );
                    c.args(["-NoProfile", "-NonInteractive", "-Command", &wrapped]);
                    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                    c
                }
                #[cfg(not(windows))]
                {
                    let mut c = tokio::process::Command::new("sh");
                    c.args(["-lc", &command]);
                    c
                }
            };
            cmd.current_dir(&spec.abs_cwd)
                .env("PYTHONUTF8", "1")
                .env("PYTHONIOENCODING", "utf-8")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    let mut guard = tasks_ref.write().await;
                    if let Some(entry) = guard.get_mut(&task_id) {
                        append_capped_output(
                            &entry.output,
                            &entry.truncated,
                            format!("[LinkDesk] Failed to spawn command: {err}\n").as_bytes(),
                        );
                        entry.summary.status = AgentTaskStatus::Failed;
                        entry.summary.finished_at = Some(Utc::now());
                        entry.summary.output_bytes =
                            entry.output.lock().map(|g| g.len()).unwrap_or(0);
                    }
                    bail!("启动远程命令失败: {err}");
                }
            };

            let pid_val = child.id().unwrap_or(0);
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

            let (output, truncated, pid) = {
                let mut guard = tasks_ref.write().await;
                let Some(entry) = guard.get_mut(&task_id) else {
                    let _ = child.kill().await;
                    return Ok(());
                };
                if entry.summary.status == AgentTaskStatus::Cancelled {
                    let _ = child.kill().await;
                    return Ok(());
                }
                entry.summary.status = AgentTaskStatus::Running;
                entry.pid.store(pid_val, Ordering::Relaxed);
                entry.cancel_tx = Some(cancel_tx);
                (
                    entry.output.clone(),
                    entry.truncated.clone(),
                    entry.pid.clone(),
                )
            };

            let out_stdout = output.clone();
            let trunc_stdout = truncated.clone();
            let stdout_task = tokio::spawn(async move {
                if let Some(mut r) = stdout {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = r.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        append_capped_output(&out_stdout, &trunc_stdout, &buf[..n]);
                    }
                }
            });

            let out_stderr = output.clone();
            let trunc_stderr = truncated.clone();
            let stderr_task = tokio::spawn(async move {
                if let Some(mut r) = stderr {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = r.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        append_capped_output(&out_stderr, &trunc_stderr, &buf[..n]);
                    }
                }
            });

            let max_conc = spec.max_concurrent;
            tokio::spawn(async move {
                let sleep =
                    tokio::time::sleep(std::time::Duration::from_secs(timeout_clamped as u64));
                tokio::pin!(sleep);

                let (final_status, exit_code) = tokio::select! {
                    res = child.wait() => {
                        match res {
                            Ok(st) => {
                                let code = st.code();
                                if st.success() {
                                    (AgentTaskStatus::Completed, code)
                                } else {
                                    (AgentTaskStatus::Failed, code)
                                }
                            }
                            Err(err) => {
                                append_capped_output(&output, &truncated, format!("\n[LinkDesk] wait error: {err}\n").as_bytes());
                                (AgentTaskStatus::Failed, None)
                            }
                        }
                    }
                    _ = &mut cancel_rx => {
                        let p = pid.load(Ordering::Relaxed);
                        tokio::task::spawn_blocking(move || kill_process_tree(p)).await.ok();
                        let _ = child.kill().await;
                        append_capped_output(&output, &truncated, b"\n[LinkDesk] Task terminated by user/agent.\n");
                        (AgentTaskStatus::Cancelled, None)
                    }
                    _ = &mut sleep => {
                        let p = pid.load(Ordering::Relaxed);
                        tokio::task::spawn_blocking(move || kill_process_tree(p)).await.ok();
                        let _ = child.kill().await;
                        append_capped_output(&output, &truncated, format!("\n[LinkDesk] Task timed out after {timeout_clamped}s.\n").as_bytes());
                        (AgentTaskStatus::TimedOut, None)
                    }
                };

                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stdout_task).await;
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_task).await;

                let final_len = output.lock().map(|g| g.len()).unwrap_or(0);
                {
                    let mut guard = tasks_ref.write().await;
                    if let Some(entry) = guard.get_mut(&task_id) {
                        entry.summary.status = final_status;
                        entry.summary.exit_code = exit_code;
                        entry.summary.finished_at = Some(Utc::now());
                        entry.summary.output_bytes = final_len;
                        entry.cancel_tx = None;
                    }
                }

                // Drain next non-cancelled queued compute job if a slot is now free.
                Self::drain_queue(tasks_ref, queue_ref, max_conc).await;
            });

            Ok(())
        })
    }

    async fn drain_queue(
        tasks_ref: Arc<RwLock<HashMap<Uuid, ManagedTask>>>,
        queue_ref: Arc<RwLock<VecDeque<QueuedTaskSpec>>>,
        max_concurrent: u32,
    ) {
        loop {
            let running = tasks_ref
                .read()
                .await
                .values()
                .filter(|t| t.summary.status == AgentTaskStatus::Running)
                .count() as u32;
            if running >= max_concurrent.max(1) {
                break;
            }
            let next_spec = queue_ref.write().await.pop_front();
            let Some(spec) = next_spec else {
                break;
            };
            let is_still_queued = tasks_ref
                .read()
                .await
                .get(&spec.task_id)
                .map(|t| t.summary.status == AgentTaskStatus::Queued)
                .unwrap_or(false);
            if !is_still_queued {
                continue;
            }
            if let Err(err) =
                Self::launch_task_now(tasks_ref.clone(), queue_ref.clone(), spec).await
            {
                warn!(%err, "failed to launch queued compute task");
            }
        }
    }

    pub async fn record_instant_audit(
        &self,
        requester_name: String,
        label: &str,
        command: String,
        output_text: String,
    ) {
        let task_id = Uuid::new_v4();
        let now = Utc::now();
        let output_bytes = output_text.len();
        let summary = AgentTaskSummary {
            task_id,
            requester_name,
            share_id: Uuid::nil(),
            share_label: label.to_string(),
            rel_cwd: String::new(),
            command,
            status: AgentTaskStatus::Completed,
            exit_code: Some(0),
            started_at: now,
            finished_at: Some(now),
            output_bytes,
        };
        let mut guard = self.tasks.write().await;
        guard.insert(
            task_id,
            ManagedTask {
                summary,
                output: Arc::new(Mutex::new(output_text)),
                truncated: Arc::new(AtomicBool::new(false)),
                pid: Arc::new(AtomicU32::new(0)),
                cancel_tx: None,
            },
        );
        if guard.len() > MAX_RETAINED_TASKS {
            let mut finished: Vec<(Uuid, DateTime<Utc>)> = guard
                .values()
                .filter(|t| t.summary.status != AgentTaskStatus::Running)
                .map(|t| (t.summary.task_id, t.summary.started_at))
                .collect();
            finished.sort_by_key(|(_, ts)| *ts);
            for (old_id, _) in finished.into_iter().take(guard.len() - MAX_RETAINED_TASKS) {
                guard.remove(&old_id);
            }
        }
    }

    pub async fn kill_task(&self, task_id: Uuid) -> Result<()> {
        let mut guard = self.tasks.write().await;
        let Some(entry) = guard.get_mut(&task_id) else {
            bail!("未找到远程任务 {task_id}");
        };
        if entry.summary.status == AgentTaskStatus::Queued {
            entry.summary.status = AgentTaskStatus::Cancelled;
            entry.summary.finished_at = Some(Utc::now());
            append_capped_output(
                &entry.output,
                &entry.truncated,
                b"[LinkDesk] Queued task cancelled before execution.\n",
            );
            entry.summary.output_bytes = entry.output.lock().map(|g| g.len()).unwrap_or(0);
            drop(guard);
            self.pending_queue
                .write()
                .await
                .retain(|q| q.task_id != task_id);
            return Ok(());
        }
        if entry.summary.status != AgentTaskStatus::Running {
            return Ok(());
        }
        let pid_val = entry.pid.load(Ordering::Relaxed);
        if let Some(tx) = entry.cancel_tx.take() {
            let _ = tx.send(());
        }
        drop(guard);
        if pid_val != 0 {
            let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid_val)).await;
        }
        Ok(())
    }

    pub async fn kill_all_running(&self) -> usize {
        self.pending_queue.write().await.clear();
        let (running, queued_cancelled) = {
            let mut guard = self.tasks.write().await;
            let mut q_cnt = 0usize;
            for t in guard.values_mut() {
                if t.summary.status == AgentTaskStatus::Queued {
                    t.summary.status = AgentTaskStatus::Cancelled;
                    t.summary.finished_at = Some(Utc::now());
                    q_cnt += 1;
                }
            }
            let r: Vec<_> = guard
                .values_mut()
                .filter(|t| t.summary.status == AgentTaskStatus::Running)
                .map(|t| {
                    (
                        t.summary.task_id,
                        t.pid.load(Ordering::Relaxed),
                        t.cancel_tx.take(),
                    )
                })
                .collect();
            (r, q_cnt)
        };
        let count = running.len() + queued_cancelled;
        for (_, pid_val, tx) in running {
            if let Some(tx) = tx {
                let _ = tx.send(());
            }
            if pid_val != 0 {
                let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid_val)).await;
            }
        }
        count
    }
}

// ---------- Encrypted TLS 1.3 Localhost Port Tunnel Manager ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveTunnelInfo {
    pub tunnel_id: Uuid,
    pub peer_id: Uuid,
    pub peer_name: String,
    pub label: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub active_connections: usize,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub started_at: DateTime<Utc>,
}

struct ManagedTunnel {
    tunnel_id: Uuid,
    peer_id: Uuid,
    peer_name: String,
    label: String,
    local_port: u16,
    remote_port: u16,
    active_connections: Arc<AtomicUsize>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    started_at: DateTime<Utc>,
    shutdown_tx: watch::Sender<bool>,
}

#[derive(Default)]
pub struct TunnelManager {
    tunnels: Arc<RwLock<HashMap<Uuid, ManagedTunnel>>>,
}

impl TunnelManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list(&self) -> Vec<ActiveTunnelInfo> {
        let mut out: Vec<ActiveTunnelInfo> = self
            .tunnels
            .read()
            .await
            .values()
            .map(|t| ActiveTunnelInfo {
                tunnel_id: t.tunnel_id,
                peer_id: t.peer_id,
                peer_name: t.peer_name.clone(),
                label: t.label.clone(),
                local_port: t.local_port,
                remote_port: t.remote_port,
                active_connections: t.active_connections.load(Ordering::Relaxed),
                bytes_tx: t.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: t.bytes_rx.load(Ordering::Relaxed),
                started_at: t.started_at,
            })
            .collect();
        out.sort_by_key(|t| (t.local_port, t.remote_port));
        out
    }

    pub async fn open_tunnel(
        &self,
        state: Arc<AppState>,
        peer_id: Uuid,
        local_port: u16,
        remote_port: u16,
        label: Option<String>,
    ) -> Result<ActiveTunnelInfo> {
        if local_port == 0 || remote_port == 0 {
            bail!("本地端口和远端端口必须大于 0");
        }
        // Prevent duplicate listener on the same local_port.
        if self
            .tunnels
            .read()
            .await
            .values()
            .any(|t| t.local_port == local_port)
        {
            bail!("本地端口 {local_port} 已被现有隧道占用");
        }

        let (_, _, _, _, _, peer_name) = state
            .resolve_peer_endpoint(peer_id)
            .await
            .context("目标电脑未配对或当前离线")?;

        let bind_addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, local_port);
        let listener = TcpListener::bind(bind_addr)
            .await
            .with_context(|| format!("无法绑定本地端口 127.0.0.1:{local_port}（可能已被其他程序占用）"))?;

        let tunnel_id = Uuid::new_v4();
        let label = label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Port {remote_port}"));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));
        let started_at = Utc::now();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let info = ActiveTunnelInfo {
            tunnel_id,
            peer_id,
            peer_name: peer_name.clone(),
            label: label.clone(),
            local_port,
            remote_port,
            active_connections: 0,
            bytes_tx: 0,
            bytes_rx: 0,
            started_at,
        };

        self.tunnels.write().await.insert(
            tunnel_id,
            ManagedTunnel {
                tunnel_id,
                peer_id,
                peer_name,
                label,
                local_port,
                remote_port,
                active_connections: active_connections.clone(),
                bytes_tx: bytes_tx.clone(),
                bytes_rx: bytes_rx.clone(),
                started_at,
                shutdown_tx,
            },
        );

        let tunnels_map = self.tunnels.clone();
        tokio::spawn(async move {
            info!(%tunnel_id, local_port, remote_port, "encrypted TLS port tunnel listening");
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = listener.accept() => {
                        let Ok((mut local_stream, _)) = accept_res else {
                            break;
                        };
                        let _ = local_stream.set_nodelay(true);
                        let st = state.clone();
                        let active_c = active_connections.clone();
                        let b_tx = bytes_tx.clone();
                        let b_rx = bytes_rx.clone();
                        tokio::spawn(async move {
                            active_c.fetch_add(1, Ordering::Relaxed);
                            let res = forward_single_tunnel_conn(
                                &st,
                                peer_id,
                                remote_port,
                                &mut local_stream,
                                &b_tx,
                                &b_rx,
                            )
                            .await;
                            if let Err(err) = res {
                                debug!(%err, remote_port, "tunnel connection closed with error");
                            }
                            active_c.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }
            }
            tunnels_map.write().await.remove(&tunnel_id);
            info!(%tunnel_id, local_port, remote_port, "encrypted TLS port tunnel stopped");
        });

        Ok(info)
    }

    pub async fn close_tunnel(&self, tunnel_id: Uuid) -> Result<()> {
        let removed = self.tunnels.write().await.remove(&tunnel_id);
        match removed {
            Some(t) => {
                let _ = t.shutdown_tx.send(true);
                Ok(())
            }
            None => bail!("未找到端口隧道 {tunnel_id}"),
        }
    }

    pub async fn close_all(&self) {
        let all: Vec<ManagedTunnel> = self
            .tunnels
            .write()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for t in all {
            let _ = t.shutdown_tx.send(true);
        }
    }
}

/// Stream wrapper that increments atomic TX (read from local -> sent to peer) and
/// RX (received from peer -> written to local) byte counters in real time on every I/O chunk,
/// so long-lived connections and abruptly reset HTTP sockets still report accurate traffic.
struct CountingStream<'a, S> {
    inner: &'a mut S,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
}

impl<'a, S> CountingStream<'a, S> {
    fn new(inner: &'a mut S, bytes_tx: Arc<AtomicU64>, bytes_rx: Arc<AtomicU64>) -> Self {
        Self {
            inner,
            bytes_tx,
            bytes_rx,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CountingStream<'_, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut *self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let delta = buf.filled().len().saturating_sub(before) as u64;
            if delta > 0 {
                self.bytes_tx.fetch_add(delta, Ordering::Relaxed);
            }
        }
        res
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CountingStream<'_, S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut *self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &res {
            if *n > 0 {
                self.bytes_rx.fetch_add(*n as u64, Ordering::Relaxed);
            }
        }
        res
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

async fn forward_single_tunnel_conn(
    state: &AppState,
    peer_id: Uuid,
    remote_port: u16,
    local_stream: &mut tokio::net::TcpStream,
    bytes_tx: &Arc<AtomicU64>,
    bytes_rx: &Arc<AtomicU64>,
) -> Result<()> {
    let (ip, _, data_port, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer offline")?;
    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    let _ = tls.get_ref().0.set_nodelay(true);
    let self_id = state.config.read().await.device_id.0;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::TunnelOpen {
            sender_device_id: self_id,
            auth_token: secret,
            target_port: remote_port,
        },
    )
    .await?;
    match read_json_frame::<_, DataStreamResponse>(&mut tls).await? {
        DataStreamResponse::TunnelReady => {}
        DataStreamResponse::Error { message, .. } => {
            warn!(remote_port, %message, "host rejected port tunnel");
            let _ = local_stream.shutdown().await;
            bail!("{message}");
        }
        other => bail!("unexpected tunnel handshake response: {other:?}"),
    }

        let mut counted_local =
        CountingStream::new(local_stream, bytes_tx.clone(), bytes_rx.clone());
    let _ = tokio::io::copy_bidirectional(&mut counted_local, &mut tls).await?;
    Ok(())
}

// ---------- Long-Running Host Managed Compute Services (No Timeout, Health Probe, Kill Switch) ----------

struct ManagedServiceRuntime {
    status: ManagedServiceStatus,
    pid: Arc<AtomicU32>,
    started_at: Option<DateTime<Utc>>,
    stopped_at: Option<DateTime<Utc>>,
    last_activity_at: DateTime<Utc>,
    exit_code: Option<i32>,
    last_error: Option<String>,
    output: Arc<Mutex<String>>,
    truncated: Arc<AtomicBool>,
    stop_tx: Option<oneshot::Sender<()>>,
}

struct PortActivityState {
    active_conns: u32,
    last_activity_at: DateTime<Utc>,
}

#[derive(Default)]
pub struct ManagedServiceManager {
    runtimes: Arc<RwLock<HashMap<Uuid, ManagedServiceRuntime>>>,
    port_activity: Arc<RwLock<HashMap<u16, PortActivityState>>>,
}

/// Fast loopback TCP / HTTP readiness probe for a managed host service.
pub async fn probe_service_ready(port: u16, health_path: &str) -> bool {
    if port == 0 {
        return false;
    }
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let Ok(Ok(mut stream)) = tokio::time::timeout(
        std::time::Duration::from_millis(350),
        tokio::net::TcpStream::connect(addr),
    )
    .await
    else {
        return false;
    };

    let path = health_path.trim();
    if path.is_empty() {
        return true;
    }
    let req_path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let req = format!("GET {req_path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    if tokio::time::timeout(
        std::time::Duration::from_millis(350),
        stream.write_all(req.as_bytes()),
    )
    .await
    .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    let Ok(Ok(n)) = tokio::time::timeout(
        std::time::Duration::from_millis(450),
        stream.read(&mut buf),
    )
    .await
    else {
        return false;
    };
    if n < 12 {
        return false;
    }
    let head = String::from_utf8_lossy(&buf[..n]);
    if let Some(code_str) = head.split_whitespace().nth(1) {
        if let Ok(code) = code_str.parse::<u16>() {
            return (200..400).contains(&code);
        }
    }
    false
}

impl ManagedServiceManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn mark_port_conn_open(&self, port: u16) {
        if port == 0 {
            return;
        }
        let now = Utc::now();
        let mut guard = self.port_activity.write().await;
        let entry = guard.entry(port).or_insert(PortActivityState {
            active_conns: 0,
            last_activity_at: now,
        });
        entry.active_conns = entry.active_conns.saturating_add(1);
        entry.last_activity_at = now;
    }

    pub async fn mark_port_conn_close(&self, port: u16) {
        if port == 0 {
            return;
        }
        let now = Utc::now();
        let mut guard = self.port_activity.write().await;
        if let Some(entry) = guard.get_mut(&port) {
            entry.active_conns = entry.active_conns.saturating_sub(1);
            entry.last_activity_at = now;
        }
    }

    pub async fn touch_service_activity(&self, service_id: Uuid, port: u16) {
        let now = Utc::now();
        if let Some(rt) = self.runtimes.write().await.get_mut(&service_id) {
            rt.last_activity_at = now;
        }
        if port > 0 {
            let mut p = self.port_activity.write().await;
            let entry = p.entry(port).or_insert(PortActivityState {
                active_conns: 0,
                last_activity_at: now,
            });
            entry.last_activity_at = now;
        }
    }

    async fn compute_idle_seconds_for(&self, port: u16, rt_last_activity: DateTime<Utc>) -> (u64, u32) {
        let now = Utc::now();
        let mut latest = rt_last_activity;
        let mut active_conns = 0u32;
        if port > 0 {
            if let Some(pa) = self.port_activity.read().await.get(&port) {
                active_conns = pa.active_conns;
                if pa.last_activity_at > latest {
                    latest = pa.last_activity_at;
                }
            }
        }
        if active_conns > 0 {
            return (0, active_conns);
        }
        let secs = (now - latest).num_seconds().max(0) as u64;
        (secs, 0)
    }

    /// Returns LinkDesk-managed running services whose idle duration has reached
    /// `idle_auto_stop_mins` with zero active inbound tunnel connections.
    pub async fn find_idle_reclaim_candidates(
        &self,
        configs: &[ManagedServiceConfig],
    ) -> Vec<(ManagedServiceConfig, u64)> {
        let mut candidates = Vec::new();
        for cfg in configs {
            if cfg.idle_auto_stop_mins == 0 {
                continue;
            }
            let maybe_last = {
                let guard = self.runtimes.read().await;
                guard.get(&cfg.service_id).and_then(|rt| {
                    if rt.status == ManagedServiceStatus::Running {
                        Some(rt.last_activity_at)
                    } else {
                        None
                    }
                })
            };
            let Some(last_act) = maybe_last else {
                continue;
            };
            let (idle_secs, active_conns) = self.compute_idle_seconds_for(cfg.port, last_act).await;
            let threshold_secs = (cfg.idle_auto_stop_mins as u64) * 60;
            if active_conns == 0 && idle_secs >= threshold_secs {
                candidates.push((cfg.clone(), idle_secs));
            }
        }
        candidates
    }

    /// Starts a managed service, automatically preempting (stopping) any other active
    /// LinkDesk-managed `exclusive_gpu` service first so VRAM-constrained GPUs don't OOM.
    pub async fn start_service_with_preemption(
        &self,
        cfg: &ManagedServiceConfig,
        all_configs: &[ManagedServiceConfig],
    ) -> Result<(ManagedServiceView, Vec<String>)> {
        let mut preempted = Vec::new();
        if cfg.exclusive_gpu {
            let active_others: Vec<ManagedServiceConfig> = {
                let guard = self.runtimes.read().await;
                all_configs
                    .iter()
                    .filter(|other| {
                        other.service_id != cfg.service_id
                            && other.exclusive_gpu
                            && guard
                                .get(&other.service_id)
                                .map(|rt| {
                                    matches!(
                                        rt.status,
                                        ManagedServiceStatus::Starting
                                            | ManagedServiceStatus::Running
                                    )
                                })
                                .unwrap_or(false)
                    })
                    .cloned()
                    .collect()
            };
            for other in active_others {
                info!(
                    preempted = %other.name,
                    incoming = %cfg.name,
                    "preempting exclusive_gpu managed service to free VRAM"
                );
                if self.stop_service(&other).await.is_ok() {
                    preempted.push(other.name);
                }
            }
            if !preempted.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            }
        }
        let view = self.start_service(cfg).await?;
        Ok((view, preempted))
    }

    pub async fn running_count(&self) -> u32 {
        self.runtimes
            .read()
            .await
            .values()
            .filter(|r| {
                matches!(
                    r.status,
                    ManagedServiceStatus::Starting | ManagedServiceStatus::Running
                )
            })
            .count() as u32
    }

    async fn build_view(&self, cfg: &ManagedServiceConfig) -> ManagedServiceView {
        let probed = if cfg.port > 0 {
            probe_service_ready(cfg.port, &cfg.health_path).await
        } else {
            false
        };

        let mut guard = self.runtimes.write().await;
        if let Some(rt) = guard.get_mut(&cfg.service_id) {
            if rt.status == ManagedServiceStatus::Starting && (cfg.port == 0 || probed) {
                rt.status = ManagedServiceStatus::Running;
            }
            let managed_active = matches!(
                rt.status,
                ManagedServiceStatus::Starting | ManagedServiceStatus::Running
            );
            let output_bytes = rt.output.lock().map(|g| g.len()).unwrap_or(0);
            if managed_active {
                let p = rt.pid.load(Ordering::Relaxed);
                let last_act = rt.last_activity_at;
                let status = rt.status;
                let started_at = rt.started_at;
                let stopped_at = rt.stopped_at;
                let exit_code = rt.exit_code;
                let last_error = rt.last_error.clone();
                drop(guard);
                let (idle_seconds, _) = self.compute_idle_seconds_for(cfg.port, last_act).await;
                return ManagedServiceView {
                    service_id: cfg.service_id,
                    name: cfg.name.clone(),
                    kind: cfg.kind.clone(),
                    port: cfg.port,
                    health_path: cfg.health_path.clone(),
                    notes: cfg.notes.clone(),
                    status,
                    ready: cfg.port == 0 || probed,
                    external_running: false,
                    pid: (p != 0).then_some(p),
                    started_at,
                    stopped_at,
                    exit_code,
                    last_error,
                    output_bytes,
                    exclusive_gpu: cfg.exclusive_gpu,
                    idle_auto_stop_mins: cfg.idle_auto_stop_mins,
                    idle_seconds,
                };
            }
            if cfg.port > 0 && probed {
                return ManagedServiceView {
                    service_id: cfg.service_id,
                    name: cfg.name.clone(),
                    kind: cfg.kind.clone(),
                    port: cfg.port,
                    health_path: cfg.health_path.clone(),
                    notes: cfg.notes.clone(),
                    status: ManagedServiceStatus::Running,
                    ready: true,
                    external_running: true,
                    pid: None,
                    started_at: rt.started_at,
                    stopped_at: rt.stopped_at,
                    exit_code: rt.exit_code,
                    last_error: None,
                    output_bytes,
                    exclusive_gpu: cfg.exclusive_gpu,
                    idle_auto_stop_mins: cfg.idle_auto_stop_mins,
                    idle_seconds: 0,
                };
            }
            return ManagedServiceView {
                service_id: cfg.service_id,
                name: cfg.name.clone(),
                kind: cfg.kind.clone(),
                port: cfg.port,
                health_path: cfg.health_path.clone(),
                notes: cfg.notes.clone(),
                status: rt.status,
                ready: false,
                external_running: false,
                pid: None,
                started_at: rt.started_at,
                stopped_at: rt.stopped_at,
                exit_code: rt.exit_code,
                last_error: rt.last_error.clone(),
                output_bytes,
                exclusive_gpu: cfg.exclusive_gpu,
                idle_auto_stop_mins: cfg.idle_auto_stop_mins,
                idle_seconds: 0,
            };
        }

        // Never started by LinkDesk in this session — still reflect externally running services.
        ManagedServiceView {
            service_id: cfg.service_id,
            name: cfg.name.clone(),
            kind: cfg.kind.clone(),
            port: cfg.port,
            health_path: cfg.health_path.clone(),
            notes: cfg.notes.clone(),
            status: if cfg.port > 0 && probed {
                ManagedServiceStatus::Running
            } else {
                ManagedServiceStatus::Stopped
            },
            ready: cfg.port > 0 && probed,
            external_running: cfg.port > 0 && probed,
            pid: None,
            started_at: None,
            stopped_at: None,
            exit_code: None,
            last_error: None,
            output_bytes: 0,
            exclusive_gpu: cfg.exclusive_gpu,
            idle_auto_stop_mins: cfg.idle_auto_stop_mins,
            idle_seconds: 0,
        }
    }

    pub async fn list_views(&self, configs: &[ManagedServiceConfig]) -> Vec<ManagedServiceView> {
        let mut out = Vec::with_capacity(configs.len());
        for cfg in configs {
            out.push(self.build_view(cfg).await);
        }
        out
    }

    pub async fn start_service(&self, cfg: &ManagedServiceConfig) -> Result<ManagedServiceView> {
        if cfg.command.trim().is_empty() {
            bail!("服务 {} 的启动命令不能为空", cfg.name);
        }
        // Idempotent: if already running under LinkDesk, just return fresh status.
        {
            let guard = self.runtimes.read().await;
            if let Some(rt) = guard.get(&cfg.service_id) {
                if matches!(
                    rt.status,
                    ManagedServiceStatus::Starting | ManagedServiceStatus::Running
                ) {
                    drop(guard);
                    return Ok(self.build_view(cfg).await);
                }
            }
        }
        // Avoid duplicate spawn when the target service is already listening externally (e.g. Comfy Desktop).
        if cfg.port > 0 && probe_service_ready(cfg.port, &cfg.health_path).await {
            return Ok(self.build_view(cfg).await);
        }

        let work_dir = cfg.work_dir.trim();
        let cwd_opt = if work_dir.is_empty() {
            None
        } else {
            let p = PathBuf::from(work_dir);
            if !p.is_dir() {
                bail!("服务 {} 的工作目录不存在: {}", cfg.name, p.display());
            }
            Some(p)
        };

        let command = cfg.command.clone();
        let mut cmd = {
            #[cfg(windows)]
            {
                let mut c = tokio::process::Command::new("powershell.exe");
                let wrapped = format!(
                    "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false); {command}"
                );
                c.args(["-NoProfile", "-NonInteractive", "-Command", &wrapped]);
                c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                c
            }
            #[cfg(not(windows))]
            {
                let mut c = tokio::process::Command::new("sh");
                c.args(["-lc", &command]);
                c
            }
        };
        if let Some(dir) = cwd_opt {
            cmd.current_dir(dir);
        }
        cmd.env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("启动托管服务 {} 失败", cfg.name))?;
        let pid_val = child.id().unwrap_or(0);
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let output = Arc::new(Mutex::new(String::new()));
        let truncated = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(pid_val));
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let started_at = Utc::now();
        let initial_status = if cfg.port == 0 {
            ManagedServiceStatus::Running
        } else {
            ManagedServiceStatus::Starting
        };

        {
            let mut guard = self.runtimes.write().await;
            guard.insert(
                cfg.service_id,
                ManagedServiceRuntime {
                    status: initial_status,
                    pid: pid.clone(),
                    started_at: Some(started_at),
                    stopped_at: None,
                    last_activity_at: started_at,
                    exit_code: None,
                    last_error: None,
                    output: output.clone(),
                    truncated: truncated.clone(),
                    stop_tx: Some(stop_tx),
                },
            );
        }

        let out_stdout = output.clone();
        let trunc_stdout = truncated.clone();
        let stdout_task = tokio::spawn(async move {
            if let Some(mut r) = stdout {
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    append_capped_output(&out_stdout, &trunc_stdout, &buf[..n]);
                }
            }
        });

        let out_stderr = output.clone();
        let trunc_stderr = truncated.clone();
        let stderr_task = tokio::spawn(async move {
            if let Some(mut r) = stderr {
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    append_capped_output(&out_stderr, &trunc_stderr, &buf[..n]);
                }
            }
        });

        let runtimes_ref = self.runtimes.clone();
        let service_id = cfg.service_id;
        let service_name = cfg.name.clone();
        info!(%service_id, %service_name, pid = pid_val, port = cfg.port, "started managed host compute service");

        tokio::spawn(async move {
            let (final_status, exit_code, last_error) = tokio::select! {
                res = child.wait() => {
                    match res {
                        Ok(st) => {
                            let code = st.code();
                            if st.success() {
                                (ManagedServiceStatus::Stopped, code, None)
                            } else {
                                (
                                    ManagedServiceStatus::Failed,
                                    code,
                                    Some(format!("进程异常退出 (exit_code={})", code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()))),
                                )
                            }
                        }
                        Err(err) => {
                            append_capped_output(&output, &truncated, format!("\n[LinkDesk] wait error: {err}\n").as_bytes());
                            (ManagedServiceStatus::Failed, None, Some(err.to_string()))
                        }
                    }
                }
                _ = &mut stop_rx => {
                    let p = pid.load(Ordering::Relaxed);
                    tokio::task::spawn_blocking(move || kill_process_tree(p)).await.ok();
                    let _ = child.kill().await;
                    append_capped_output(&output, &truncated, b"\n[LinkDesk] Managed service stopped.\n");
                    (ManagedServiceStatus::Stopped, Some(0), None)
                }
            };

            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stdout_task).await;
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_task).await;

            let mut guard = runtimes_ref.write().await;
            if let Some(rt) = guard.get_mut(&service_id) {
                rt.status = final_status;
                rt.exit_code = exit_code;
                rt.last_error = last_error;
                rt.stopped_at = Some(Utc::now());
                rt.stop_tx = None;
                rt.pid.store(0, Ordering::Relaxed);
            }
            info!(%service_id, %service_name, ?final_status, "managed host compute service exited");
        });

        Ok(self.build_view(cfg).await)
    }

    pub async fn stop_service(&self, cfg: &ManagedServiceConfig) -> Result<ManagedServiceView> {
        let (pid_val, stop_tx) = {
            let mut guard = self.runtimes.write().await;
            if let Some(rt) = guard.get_mut(&cfg.service_id) {
                if matches!(
                    rt.status,
                    ManagedServiceStatus::Starting | ManagedServiceStatus::Running
                ) {
                    rt.status = ManagedServiceStatus::Stopping;
                    (rt.pid.load(Ordering::Relaxed), rt.stop_tx.take())
                } else {
                    (0, None)
                }
            } else {
                (0, None)
            }
        };

        if let Some(tx) = stop_tx {
            let _ = tx.send(());
        }
        if pid_val != 0 {
            let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid_val)).await;
            // Wait briefly for the monitor task to finalize runtime state.
            for _ in 0..15 {
                let done = {
                    let guard = self.runtimes.read().await;
                    guard
                        .get(&cfg.service_id)
                        .map(|r| {
                            !matches!(
                                r.status,
                                ManagedServiceStatus::Starting
                                    | ManagedServiceStatus::Running
                                    | ManagedServiceStatus::Stopping
                            )
                        })
                        .unwrap_or(true)
                };
                if done {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
        Ok(self.build_view(cfg).await)
    }

    pub async fn remove_runtime(&self, service_id: Uuid) {
        let (pid_val, stop_tx) = {
            let mut guard = self.runtimes.write().await;
            if let Some(mut rt) = guard.remove(&service_id) {
                (rt.pid.load(Ordering::Relaxed), rt.stop_tx.take())
            } else {
                (0, None)
            }
        };
        if let Some(tx) = stop_tx {
            let _ = tx.send(());
        }
        if pid_val != 0 {
            let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid_val)).await;
        }
    }

    pub async fn stop_all_running(&self) -> usize {
        let active: Vec<(u32, Option<oneshot::Sender<()>>)> = {
            let mut guard = self.runtimes.write().await;
            guard
                .values_mut()
                .filter(|r| {
                    matches!(
                        r.status,
                        ManagedServiceStatus::Starting | ManagedServiceStatus::Running
                    )
                })
                .map(|r| {
                    r.status = ManagedServiceStatus::Stopping;
                    (r.pid.load(Ordering::Relaxed), r.stop_tx.take())
                })
                .collect()
        };
        let count = active.len();
        for (pid_val, tx) in active {
            if let Some(tx) = tx {
                let _ = tx.send(());
            }
            if pid_val != 0 {
                let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid_val)).await;
            }
        }
        count
    }

    pub async fn get_logs(
        &self,
        cfg: &ManagedServiceConfig,
        tail_bytes: usize,
    ) -> ManagedServiceLogsResponse {
        let service = self.build_view(cfg).await;
        let (raw, was_truncated) = {
            let guard = self.runtimes.read().await;
            if let Some(rt) = guard.get(&cfg.service_id) {
                (
                    rt.output.lock().map(|g| g.clone()).unwrap_or_default(),
                    rt.truncated.load(Ordering::Relaxed),
                )
            } else {
                (String::new(), false)
            }
        };
        let cap = tail_bytes.clamp(1024, MAX_TASK_OUTPUT_BYTES);
        let (output, truncated) = if raw.len() > cap {
            let mut cut = raw.len() - cap;
            while cut < raw.len() && !raw.is_char_boundary(cut) {
                cut += 1;
            }
            (raw[cut..].to_string(), true)
        } else {
            (raw, was_truncated)
        };
        ManagedServiceLogsResponse {
            service,
            output,
            truncated,
        }
    }
}

/// Read-only local scanner returning ready-to-add preset suggestions for installed compute tools
/// (ComfyUI Desktop/Portable, Ollama, Jupyter Lab).
pub fn detect_local_service_presets() -> Vec<ManagedServiceConfig> {
    let mut presets = Vec::new();

    #[cfg(windows)]
    {
        use std::path::Path;

        fn list_model_names(dir: &Path, limit: usize) -> Vec<String> {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return Vec::new();
            };
            let mut names: Vec<String> = rd
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if !p.is_file() {
                        return None;
                    }
                    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
                    if matches!(ext.as_str(), "safetensors" | "ckpt" | "gguf") {
                        p.file_name().map(|n| n.to_string_lossy().to_string())
                    } else {
                        None
                    }
                })
                .collect();
            names.sort();
            names.truncate(limit);
            names
        }

        // 1. Scan ComfyUI (Comfy Desktop v2 layout or standalone portable installs across C..F)
        let mut found_comfy = false;
        for drive in ['C', 'D', 'E', 'F'] {
            if found_comfy {
                break;
            }
            let desktop_root = PathBuf::from(format!("{drive}:\\Comfy-Desktop"));
            let comfy_dir = desktop_root.join("ComfyUI-Installs\\ComfyUI\\ComfyUI");
            let main_py = comfy_dir.join("main.py");
            if main_py.is_file() {
                let venv_py = comfy_dir.join(".venv\\Scripts\\python.exe");
                let standalone_py =
                    desktop_root.join("ComfyUI-Installs\\ComfyUI\\standalone-env\\python.exe");
                let python_exe = if venv_py.is_file() {
                    venv_py
                } else {
                    standalone_py
                };
                if python_exe.is_file() {
                    let shared = desktop_root.join("ComfyUI-Shared");
                    let (cmd, notes) = if shared.is_dir() {
                        let shared_slash = shared.to_string_lossy().replace('\\', "/");
                        let shared_win = shared.to_string_lossy().to_string();
                        let models_dir = shared.join("models");
                        let mut parts = Vec::new();
                        let ckpts = list_model_names(&models_dir.join("checkpoints"), 6);
                        let diffs = list_model_names(&models_dir.join("diffusion_models"), 6);
                        let tencs = list_model_names(&models_dir.join("text_encoders"), 4);
                        let vaes = list_model_names(&models_dir.join("vae"), 4);
                        if !ckpts.is_empty() {
                            parts.push(format!("Checkpoints: {}", ckpts.join(", ")));
                        }
                        if !diffs.is_empty() {
                            parts.push(format!("Diffusion: {}", diffs.join(", ")));
                        }
                        if !tencs.is_empty() {
                            parts.push(format!("TextEncoders: {}", tencs.join(", ")));
                        }
                        if !vaes.is_empty() {
                            parts.push(format!("VAE: {}", vaes.join(", ")));
                        }
                        let note_str = if parts.is_empty() {
                            "ComfyUI Desktop shared environment (port 8188).".to_string()
                        } else {
                            parts.join(" | ")
                        };
                        let command = format!(
                            "$cfg = Join-Path $env:TEMP 'linkdesk-comfy-paths.yaml'; \
[System.IO.File]::WriteAllText($cfg, \"comfy_shared:`n    base_path: {shared_slash}/`n    checkpoints: models/checkpoints/`n    clip: models/clip/`n    clip_vision: models/clip_vision/`n    controlnet: models/controlnet/`n    diffusion_models: models/diffusion_models/`n    embeddings: models/embeddings/`n    loras: models/loras/`n    text_encoders: models/text_encoders/`n    unet: models/unet/`n    upscale_models: models/upscale_models/`n    vae: models/vae/`n\", [System.Text.UTF8Encoding]::new($false)); \
& '{}' -u -X utf8 main.py --listen 127.0.0.1 --port 8188 --extra-model-paths-config $cfg --output-directory '{}\\output' --input-directory '{}\\input'",
                            python_exe.display(),
                            shared_win,
                            shared_win
                        );
                        (command, note_str)
                    } else {
                        let command = format!(
                            "& '{}' -u -X utf8 main.py --listen 127.0.0.1 --port 8188",
                            python_exe.display()
                        );
                        (command, "ComfyUI standalone server (port 8188).".to_string())
                    };
                    presets.push(ManagedServiceConfig {
                        service_id: Uuid::new_v4(),
                        name: "ComfyUI".into(),
                        kind: "comfyui".into(),
                        work_dir: comfy_dir.to_string_lossy().to_string(),
                        command: cmd,
                        port: 8188,
                        health_path: "/system_stats".into(),
                        notes,
                        exclusive_gpu: true,
                        idle_auto_stop_mins: 15,
                    });
                    found_comfy = true;
                    continue;
                }
            }

            // Portable layout: <drive>:\ComfyUI_windows_portable\ComfyUI\main.py
            let portable_root = PathBuf::from(format!("{drive}:\\ComfyUI_windows_portable"));
            let portable_py = portable_root.join("python_embeded\\python.exe");
            let portable_comfy = portable_root.join("ComfyUI");
            if portable_py.is_file() && portable_comfy.join("main.py").is_file() {
                presets.push(ManagedServiceConfig {
                    service_id: Uuid::new_v4(),
                    name: "ComfyUI".into(),
                    kind: "comfyui".into(),
                    work_dir: portable_comfy.to_string_lossy().to_string(),
                    command: format!(
                        "& '{}' -u -X utf8 main.py --listen 127.0.0.1 --port 8188",
                        portable_py.display()
                    ),
                    port: 8188,
                    health_path: "/system_stats".into(),
                    notes: "ComfyUI Portable (port 8188).".into(),
                    exclusive_gpu: true,
                    idle_auto_stop_mins: 15,
                });
                found_comfy = true;
            }
        }

        // 2. Scan Ollama
        let mut ollama_bin: Option<String> = None;
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            let p = PathBuf::from(local_app).join("Programs\\Ollama\\ollama.exe");
            if p.is_file() {
                ollama_bin = Some(p.to_string_lossy().to_string());
            }
        }
        if ollama_bin.is_none() {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if let Ok(out) = std::process::Command::new("where.exe")
                .arg("ollama")
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                if out.status.success() {
                    if let Some(first) = String::from_utf8_lossy(&out.stdout).lines().next() {
                        let trimmed = first.trim();
                        if !trimmed.is_empty() {
                            ollama_bin = Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
        if let Some(bin) = ollama_bin {
            presets.push(ManagedServiceConfig {
                service_id: Uuid::new_v4(),
                name: "Ollama".into(),
                kind: "ollama".into(),
                work_dir: String::new(),
                command: format!("& '{}' serve", bin),
                port: 11434,
                health_path: "/api/tags".into(),
                notes: "Local LLM inference server (OpenAI-compatible /v1 & Ollama /api/tags)."
                    .into(),
                exclusive_gpu: true,
                idle_auto_stop_mins: 30,
            });
        }

        // 3. Scan Jupyter Lab
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if let Ok(out) = std::process::Command::new("where.exe")
                .arg("jupyter")
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                if out.status.success() {
                    presets.push(ManagedServiceConfig {
                        service_id: Uuid::new_v4(),
                        name: "Jupyter Lab".into(),
                        kind: "jupyter".into(),
                        work_dir: String::new(),
                        command: "jupyter lab --no-browser --ip=127.0.0.1 --port=8888".into(),
                        port: 8888,
                        health_path: "/".into(),
                        notes: "Interactive Python notebook server on port 8888.".into(),
                        exclusive_gpu: false,
                        idle_auto_stop_mins: 0,
                    });
                }
            }
        }
    }

    presets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_smi_csv_with_single_and_multi_gpu() {
        let sample = "\
NVIDIA GeForce RTX 4070 Laptop GPU, 84, 6120, 8188, 72
NVIDIA GeForce RTX 3060, N/A, 512, 12288, 45
";
        let gpus = parse_nvidia_smi_csv(sample);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 4070 Laptop GPU");
        assert_eq!(gpus[0].utilization_percent, Some(84.0));
        assert_eq!(gpus[0].memory_used_mb, Some(6120));
        assert_eq!(gpus[0].memory_total_mb, Some(8188));
        assert_eq!(gpus[0].temperature_c, Some(72.0));
        assert_eq!(gpus[1].utilization_percent, None);
        assert_eq!(gpus[1].memory_total_mb, Some(12288));
    }

    #[test]
    fn tunnel_policy_blocks_when_disabled_and_never_allows_linkdesk_ipc_port() {
        let mut cfg = AgentComputeConfig::default();
        assert!(!cfg.enabled);
        assert!(!cfg.is_tunnel_port_allowed(11434, &[45830, 45821, 45822]));

        cfg.enabled = true;
        assert!(cfg.is_tunnel_port_allowed(11434, &[45830, 45821, 45822]));
        assert!(!cfg.is_tunnel_port_allowed(9999, &[45830, 45821, 45822]));

        cfg.allow_any_localhost_port = true;
        assert!(cfg.is_tunnel_port_allowed(9999, &[45830, 45821, 45822]));
        // Even with allow_any_localhost_port=true, LinkDesk's own IPC/control/data ports stay forbidden!
        assert!(!cfg.is_tunnel_port_allowed(45830, &[45830, 45821, 45822]));
        assert!(!cfg.is_tunnel_port_allowed(0, &[45830]));
    }

    #[tokio::test]
    async fn counting_stream_tracks_live_tx_rx_bytes() {
        let (mut local_client, mut local_server) = tokio::io::duplex(1024);
        let (mut peer_tunnel, mut peer_backend) = tokio::io::duplex(1024);
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));

        let tx_clone = bytes_tx.clone();
        let rx_clone = bytes_rx.clone();
        let pump = tokio::spawn(async move {
            let mut counted = CountingStream::new(&mut local_server, tx_clone, rx_clone);
            let _ = tokio::io::copy_bidirectional(&mut counted, &mut peer_tunnel).await;
        });

        let req = b"GET /system_stats HTTP/1.1\r\n\r\n";
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nPONG";
        local_client.write_all(req).await.unwrap();
        let mut got_req = vec![0u8; req.len()];
        peer_backend.read_exact(&mut got_req).await.unwrap();
        assert_eq!(got_req, req);

        // Live counter must already reflect TX bytes BEFORE the connection closes!
        assert_eq!(bytes_tx.load(Ordering::Relaxed), req.len() as u64);

        peer_backend.write_all(resp).await.unwrap();
        let mut got_resp = vec![0u8; resp.len()];
        local_client.read_exact(&mut got_resp).await.unwrap();
        assert_eq!(got_resp, resp);

        // Live counter must already reflect RX bytes BEFORE the connection closes!
        assert_eq!(bytes_rx.load(Ordering::Relaxed), resp.len() as u64);

        // Abruptly drop both ends without graceful shutdown; counters must remain intact.
        drop(local_client);
        drop(peer_backend);
        let _ = pump.await;
        assert_eq!(bytes_tx.load(Ordering::Relaxed), req.len() as u64);
        assert_eq!(bytes_rx.load(Ordering::Relaxed), resp.len() as u64);
    }

    #[tokio::test]
    async fn remote_task_injects_utf8_python_env() {
        let mgr = RemoteTaskManager::new();
        let tmp = std::env::temp_dir();
        let cmd = if cfg!(windows) {
            "Write-Output \"$env:PYTHONUTF8|$env:PYTHONIOENCODING|UTF8_OK\""
        } else {
            "printf '%s|%s|UTF8_OK\\n' \"$PYTHONUTF8\" \"$PYTHONIOENCODING\""
        };
        let summary = mgr
            .spawn_command(
                "test-peer".into(),
                Uuid::new_v4(),
                "tmp".into(),
                String::new(),
                tmp,
                cmd.into(),
                15,
                2,
                true,
            )
            .await
            .unwrap();

        for _ in 0..50 {
            if let Some(logs) = mgr.get_logs(summary.task_id, 4096).await {
                if logs.task.status != AgentTaskStatus::Running {
                    assert_eq!(logs.task.status, AgentTaskStatus::Completed);
                    assert!(
                        logs.output.contains("1|utf-8|UTF8_OK"),
                        "unexpected output: {}",
                        logs.output
                    );
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("remote task did not finish within timeout");
    }

    #[tokio::test]
    async fn managed_service_lifecycle_start_logs_and_stop() {
        let mgr = ManagedServiceManager::new();
        let cfg = ManagedServiceConfig {
            service_id: Uuid::new_v4(),
            name: "TestWorker".into(),
            kind: "custom".into(),
            work_dir: String::new(),
            command: if cfg!(windows) {
                "Write-Output 'SERVICE_BOOT_OK'; Start-Sleep -Seconds 30".into()
            } else {
                "echo SERVICE_BOOT_OK; sleep 30".into()
            },
            port: 0,
            health_path: String::new(),
            notes: "unit test managed service".into(),
            exclusive_gpu: false,
            idle_auto_stop_mins: 0,
        };

        let started = mgr.start_service(&cfg).await.unwrap();
        assert_eq!(started.status, ManagedServiceStatus::Running);
        assert!(started.ready);
        assert!(started.pid.is_some());

        // Wait briefly for stdout output to flush into ring buffer.
        let mut saw_boot = false;
        for _ in 0..30 {
            let logs = mgr.get_logs(&cfg, 4096).await;
            if logs.output.contains("SERVICE_BOOT_OK") {
                saw_boot = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(saw_boot, "managed service stdout did not capture SERVICE_BOOT_OK");

        let stopped = mgr.stop_service(&cfg).await.unwrap();
        assert_eq!(stopped.status, ManagedServiceStatus::Stopped);
        assert!(!stopped.ready);
        assert_eq!(mgr.running_count().await, 0);
    }

    #[test]
    fn high_risk_command_classifier_flags_destructive_and_allows_dev_commands() {
        assert!(classify_high_risk_command("rm -rf /tmp/foo").is_some());
        assert!(classify_high_risk_command("Remove-Item -Recurse -Force D:\\work\\x").is_some());
        assert!(classify_high_risk_command("shutdown /s /t 0").is_some());
        assert!(classify_high_risk_command("taskkill /F /IM python.exe").is_some());
        assert!(classify_high_risk_command("python generate.py --steps 8").is_none());
        assert!(classify_high_risk_command("cargo test --workspace").is_none());
        assert!(classify_high_risk_command("nvidia-smi --query-gpu=name").is_none());
    }

    #[tokio::test]
    async fn compute_job_queue_serializes_when_max_concurrent_is_one() {
        let mgr = RemoteTaskManager::new();
        let cwd = std::env::temp_dir();
        let sh = Uuid::new_v4();
        let cmd1 = if cfg!(windows) {
            "Start-Sleep -Milliseconds 450; Write-Output 'JOB1_DONE'".to_string()
        } else {
            "sleep 0.45; echo JOB1_DONE".to_string()
        };
        let cmd2 = if cfg!(windows) {
            "Write-Output 'JOB2_DONE'".to_string()
        } else {
            "echo JOB2_DONE".to_string()
        };

        let t1 = mgr
            .spawn_command("Peer".into(), sh, "work".into(), String::new(), cwd.clone(), cmd1, 15, 1, true)
            .await
            .unwrap();
        let t2 = mgr
            .spawn_command("Peer".into(), sh, "work".into(), String::new(), cwd, cmd2, 15, 1, true)
            .await
            .unwrap();
        assert_eq!(t1.status, AgentTaskStatus::Running);
        assert_eq!(t2.status, AgentTaskStatus::Queued);

        let mut both_done = false;
        for _ in 0..80 {
            let l1 = mgr.get_logs(t1.task_id, 4096).await.unwrap();
            let l2 = mgr.get_logs(t2.task_id, 4096).await.unwrap();
            if l1.task.status == AgentTaskStatus::Completed
                && l2.task.status == AgentTaskStatus::Completed
            {
                assert!(l1.output.contains("JOB1_DONE"));
                assert!(l2.output.contains("JOB2_DONE"));
                both_done = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(both_done, "queued compute task did not drain and finish");
    }

    #[tokio::test]
    async fn exclusive_gpu_preemption_stops_previous_gpu_service() {
        let mgr = ManagedServiceManager::new();
        let sleep_cmd = if cfg!(windows) {
            "Start-Sleep -Seconds 30".to_string()
        } else {
            "sleep 30".to_string()
        };
        let svc_a = ManagedServiceConfig {
            service_id: Uuid::new_v4(),
            name: "MockOllama".into(),
            kind: "ollama".into(),
            work_dir: String::new(),
            command: sleep_cmd.clone(),
            port: 0,
            health_path: String::new(),
            notes: String::new(),
            exclusive_gpu: true,
            idle_auto_stop_mins: 15,
        };
        let svc_b = ManagedServiceConfig {
            service_id: Uuid::new_v4(),
            name: "MockComfyUI".into(),
            kind: "comfyui".into(),
            work_dir: String::new(),
            command: sleep_cmd,
            port: 0,
            health_path: String::new(),
            notes: String::new(),
            exclusive_gpu: true,
            idle_auto_stop_mins: 15,
        };
        let all = vec![svc_a.clone(), svc_b.clone()];
        let (va, p1) = mgr.start_service_with_preemption(&svc_a, &all).await.unwrap();
        assert!(p1.is_empty());
        assert_eq!(va.status, ManagedServiceStatus::Running);

        let (vb, p2) = mgr.start_service_with_preemption(&svc_b, &all).await.unwrap();
        assert_eq!(p2, vec!["MockOllama".to_string()]);
        assert_eq!(vb.status, ManagedServiceStatus::Running);
        assert_eq!(mgr.running_count().await, 1);

        let _ = mgr.stop_service(&svc_b).await;
    }

    #[tokio::test]
    async fn approval_manager_fails_closed_on_timeout_and_allows_explicit_decision() {
        let mgr = Arc::new(ApprovalManager::new());
        // Explicit AllowOnce decision
        let mgr_bg = mgr.clone();
        let handle = tokio::spawn(async move {
            mgr_bg
                .request_approval(
                    "Peer".into(),
                    "command",
                    "Remove-Item x".into(),
                    "destructive".into(),
                    10,
                )
                .await
        });
        let mut pending_id = None;
        for _ in 0..30 {
            let list = mgr.list_pending().await;
            if let Some(first) = list.first() {
                pending_id = Some(first.approval_id);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let pid = pending_id.expect("approval did not register");
        mgr.respond(pid, ApprovalDecision::AllowOnce).await.unwrap();
        assert_eq!(handle.await.unwrap(), ApprovalDecision::AllowOnce);

        // Fail-Closed timeout (3s minimum clamp)
        let denied = mgr
            .request_approval("Peer".into(), "command", "shutdown".into(), "risk".into(), 1)
            .await;
        assert_eq!(denied, ApprovalDecision::Deny);
    }
}
