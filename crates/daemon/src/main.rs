//! LinkDesk background daemon entry point.
//! Runs pure-Rust discovery, TLS 1.3 control/data servers, whitelist file registry,
//! and an authenticated loopback IPC API for the Tauri 2 desktop UI.

mod audio_hub;
mod client;
mod compute;
mod config;
mod gui;
mod ipc;
mod mcp;
mod netshare;
mod qos;
mod server;
mod state;
mod sync;
mod tls;
mod updater;

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use linkdesk_discovery::{bind_discovery_socket, parse_beacon_packet, run_beacon_loop};
use linkdesk_file_engine::ShareRegistry;
use linkdesk_proto::DEFAULT_IPC_PORT;
use rand::RngCore;
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::{default_state_dir, load_or_create_config, write_runtime_info, RuntimeInfo};
use crate::state::AppState;
use crate::tls::LocalIdentity;

fn generate_ipc_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[allow(deprecated)]
#[tokio::main]
async fn main() -> Result<()> {
    // Zero-config MCP stdio bridge mode: `linkdesk-daemon.exe --mcp-stdio`
    // Must run BEFORE initializing stdout tracing or binding sockets.
    if std::env::args().any(|a| a == "--mcp-stdio") {
        return mcp::run_stdio_bridge().await;
    }

    linkdesk_display_engine::enable_dpi_awareness();
    let _ = rustls::crypto::ring::default_provider().install_default();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let state_dir = default_state_dir();
    let cfg = load_or_create_config(&state_dir)?;
    let identity = Arc::new(LocalIdentity::load_or_generate(&state_dir)?);
    let server_tls = identity.build_server_config()?;
    let acceptor = TlsAcceptor::from(server_tls);

    let share_registry = ShareRegistry::from_configs(cfg.shares.clone())?;
    let ipc_token = generate_ipc_token();
    let ipc_port = std::env::var("LINKDESK_IPC_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(DEFAULT_IPC_PORT);
    let ipc_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, ipc_port));

    let control_port = std::env::var("LINKDESK_CONTROL_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(cfg.control_port);
    let data_port = std::env::var("LINKDESK_DATA_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(cfg.data_port);
    let discovery_port = std::env::var("LINKDESK_DISCOVERY_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(cfg.discovery_port);
    let mut cfg = cfg;
    cfg.control_port = control_port;
    cfg.data_port = data_port;
    cfg.discovery_port = discovery_port;
    let control_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.control_port));
    let data_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.data_port));
    let self_device_id = cfg.device_id.clone();

    // Bind ALL TCP listeners BEFORE writing runtime.json so a duplicate daemon instance
    // fails immediately without clobbering the live daemon's IPC token.
    let control_listener = tokio::net::TcpListener::bind(control_addr).await?;
    let data_listener = tokio::net::TcpListener::bind(data_addr).await?;
    let ipc_listener = tokio::net::TcpListener::bind(ipc_addr).await?;

    let app_state = AppState::new(
        state_dir.clone(),
        identity.clone(),
        ipc_port,
        ipc_token.clone(),
        cfg,
        share_registry,
    );

    let runtime = RuntimeInfo {
        pid: std::process::id(),
        ipc_addr: format!("http://{ipc_addr}"),
        ipc_token,
        started_at: Utc::now(),
    };
    write_runtime_info(&state_dir, &runtime)?;

    info!(
        device_id = %self_device_id.0,
        fingerprint = %identity.fingerprint,
        state_dir = %state_dir.display(),
        ipc_addr = %runtime.ipc_addr,
        "linkdesk-daemon starting"
    );

    // Discovery UDP listener & beacon broadcaster.
    let discovery_state = app_state.clone();
    match bind_discovery_socket(discovery_port) {
        Ok(udp) => {
            let udp = Arc::new(udp);
            let local_peer = app_state.local_peer_summary().await;
            let udp_tx = udp.clone();
            tokio::spawn(async move {
                run_beacon_loop(udp_tx, local_peer, discovery_port, Duration::from_secs(2)).await;
            });

            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                loop {
                    match udp.recv_from(&mut buf).await {
                        Ok((len, from)) => {
                            if let Some(peer) =
                                parse_beacon_packet(&buf[..len], from, &self_device_id)
                            {
                                let mut peers = discovery_state.discovered_peers.write().await;
                                let keep_existing_direct = peers
                                    .get(&peer.peer.device_id.0)
                                    .map(|existing| {
                                        existing.direct_link_hint
                                            && !peer.direct_link_hint
                                            && (Utc::now() - existing.last_seen).num_seconds() < 10
                                    })
                                    .unwrap_or(false);
                                if !keep_existing_direct {
                                    peers.insert(peer.peer.device_id.0, peer);
                                }
                            }
                        }
                        Err(err) => {
                            warn!(%err, "discovery recv error");
                        }
                    }
                }
            });
        }
        Err(err) => {
            warn!(%err, port = discovery_port, "failed to bind discovery UDP socket");
        }
    }

    let control_task =
        server::run_control_server(control_listener, acceptor.clone(), app_state.clone());
    let data_task = server::run_data_server(data_listener, acceptor, app_state.clone());
    let warmup_state = app_state.clone();
    tokio::spawn(async move {
        let _ = warmup_state.probe_netshare(true).await;

        // Restore persisted display brightness & eye-care preferences on startup
        let screen_prefs = warmup_state.config.read().await.screen_prefs.clone();
        if screen_prefs.restore_on_startup
            && (screen_prefs.eye_care_enabled
                || screen_prefs.brightness.map(|b| b < 100).unwrap_or(false))
        {
            let patch = linkdesk_proto::ScreenControlPatch {
                brightness: screen_prefs.brightness,
                eye_care_enabled: Some(screen_prefs.eye_care_enabled),
                eye_care_strength: Some(screen_prefs.eye_care_strength),
                volume: None,
                muted: None,
            };
            let _ = warmup_state.apply_local_screen_control(patch).await;
            info!(
                brightness = ?screen_prefs.brightness,
                eye_care = screen_prefs.eye_care_enabled,
                "restored persisted screen control preferences"
            );
        }

        // Wait briefly for UDP discovery, then restore saved audio routes if configured
        let audio_cfg = warmup_state.config.read().await.audio.clone();
        if audio_cfg.auto_restore_routes && !audio_cfg.saved_routes.is_empty() {
            tokio::time::sleep(Duration::from_secs(4)).await;
            for spec in audio_cfg.saved_routes {
                if let Err(err) = warmup_state.audio_hub.start_route(&warmup_state, spec.clone()).await {
                    warn!(route = %spec.name, %err, "auto-restore audio route skipped");
                } else {
                    info!(route = %spec.name, "auto-restored saved audio route");
                }
            }
        }
    });

    // Background Smart Compute Scheduler Watchdog:
    // 1. Auto-expires scoped temporary leases (and revokes lease-granted GUI control).
    // 2. Auto-stops LinkDesk-managed idle GPU services (3-condition check: LinkDesk-managed +
    //    0 active tunnels for idle_auto_stop_mins + 0 running tasks & GPU utilization < 10%).
    let sched_state = app_state.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;

            // (1) Expire scoped temporary lease if elapsed
            let expired_lease_gui = {
                let mut cfg = sched_state.config.write().await;
                if let Some(exp) = cfg.agent_compute.lease_expires_at {
                    if exp <= Utc::now() {
                        let had_gui = cfg.agent_compute.lease_includes_gui;
                        cfg.agent_compute.lease_expires_at = None;
                        cfg.agent_compute.lease_includes_gui = false;
                        if had_gui {
                            cfg.agent_compute.allow_gui_control = false;
                        }
                        Some(had_gui)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(had_gui) = expired_lease_gui {
                let _ = sched_state.persist_config().await;
                sched_state
                    .remote_tasks
                    .record_instant_audit(
                        "LinkDesk Scheduler".into(),
                        "限时授权到期",
                        format!("[LeaseExpired] 临时授权已自动收回 (gui_revoked={had_gui})"),
                        "Scoped temporary authorization lease expired and was automatically revoked.".into(),
                    )
                    .await;
            }

            // (2) 3-condition Idle VRAM Auto-Reclaim
            let services = sched_state.config.read().await.agent_compute.services.clone();
            let candidates = sched_state
                .managed_services
                .find_idle_reclaim_candidates(&services)
                .await;
            if !candidates.is_empty() && sched_state.remote_tasks.running_count().await == 0 {
                let (hostname, agent_cfg) = {
                    let c = sched_state.config.read().await;
                    (c.display_name.clone(), c.agent_compute.clone())
                };
                let hw = tokio::task::spawn_blocking(move || {
                    compute::sample_local_hardware_stats(hostname, &agent_cfg, 0)
                })
                .await
                .ok();
                let max_gpu_util = hw
                    .as_ref()
                    .and_then(|s| {
                        s.gpus
                            .iter()
                            .filter_map(|g| g.utilization_percent)
                            .reduce(f32::max)
                    })
                    .unwrap_or(0.0);
                if max_gpu_util < 10.0 {
                    for (svc, idle_secs) in candidates {
                        info!(
                            service = %svc.name,
                            idle_secs,
                            max_gpu_util,
                            "idle VRAM watchdog stopping managed service"
                        );
                        if sched_state.managed_services.stop_service(&svc).await.is_ok() {
                            sched_state
                                .remote_tasks
                                .record_instant_audit(
                                    "LinkDesk Scheduler".into(),
                                    "显存回收",
                                    format!(
                                        "[IdleAutoStop] 自动停止空闲服务 {}（空闲 {} 分钟，GPU {:.0}%）",
                                        svc.name,
                                        idle_secs / 60,
                                        max_gpu_util
                                    ),
                                    format!(
                                        "Stopped managed service {} after {}s idle with GPU util {:.1}% to free VRAM.",
                                        svc.name, idle_secs, max_gpu_util
                                    ),
                                )
                                .await;
                        }
                    }
                }
            }
        }
    });

    let ipc_task = ipc::run_ipc_server(ipc_listener, app_state);

    tokio::try_join!(control_task, data_task, ipc_task)?;
    Ok(())
}
