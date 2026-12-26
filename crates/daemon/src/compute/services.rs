//! Managed compute services (ComfyUI / Ollama / Jupyter) lifecycle and auto-detection.

use super::*;

pub(super) struct ManagedServiceRuntime {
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

pub(super) struct PortActivityState {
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
