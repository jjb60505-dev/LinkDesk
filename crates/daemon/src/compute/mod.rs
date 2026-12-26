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

mod approvals;
mod tasks;
mod tunnels;
mod services;
#[cfg(test)]
mod tests;

pub use approvals::*;
pub use tasks::*;
pub use tunnels::*;
pub use services::*;

pub(super) const MAX_TASK_OUTPUT_BYTES: usize = 512 * 1024;
pub(super) const MAX_RETAINED_TASKS: usize = 40;

pub fn default_allowed_tunnel_ports() -> Vec<u16> {
    vec![11434, 1234, 8188, 7860, 8888, 3000, 5173, 8000]
}

pub(super) fn default_true() -> bool {
    true
}

pub(super) fn default_max_concurrent_tasks() -> u32 {
    3
}

pub(super) fn default_timeout_secs() -> u32 {
    600
}

pub(super) fn default_approval_timeout_secs() -> u32 {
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
