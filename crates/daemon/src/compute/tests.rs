//! Unit tests for compute scheduling, risk classification, and telemetry parsing.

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
