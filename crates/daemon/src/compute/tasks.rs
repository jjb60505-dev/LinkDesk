//! Controlled remote command execution, FIFO queue, and process-tree kill switch.

use super::*;

pub(super) struct ManagedTask {
    summary: AgentTaskSummary,
    output: Arc<Mutex<String>>,
    truncated: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
    cancel_tx: Option<oneshot::Sender<()>>,
}

pub(super) struct QueuedTaskSpec {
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

pub(super) fn append_capped_output(buf: &Arc<Mutex<String>>, truncated: &Arc<AtomicBool>, chunk: &[u8]) {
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
pub(super) fn kill_process_tree(pid: u32) {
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
pub(super) fn kill_process_tree(_pid: u32) {}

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
