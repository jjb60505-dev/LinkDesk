//! Shared in-memory daemon state coordinated across discovery, TLS server/client, and local IPC.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use linkdesk_discovery::DiscoveredPeer;
use linkdesk_display_engine::{
    DisplaySessionStatus, ScreenControlManager, TileDecoder, VirtualDriverStatus,
};
use linkdesk_file_engine::ShareRegistry;
use linkdesk_kvm_engine::{ConflictingApp, KvmStatus};
use linkdesk_proto::{
    DisplayInputEvent, PeerSummary, ScreenControlPatch, ScreenControlState, PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot, RwLock};
use uuid::Uuid;

use crate::audio_hub::AudioHub;
use crate::compute::{ApprovalManager, ManagedServiceManager, RemoteTaskManager, TunnelManager};
use crate::config::{save_config, DaemonConfig};
use crate::netshare::{probe_local_netshare, NetShareStatus, NetShareSummary, PeerNetShareOffer};
use crate::qos::{compute_effective_limit, QosController, QosStatus};
use crate::sync::WatchSyncManager;
use crate::tls::LocalIdentity;
use crate::updater::{inspect_local_build, LocalBuildInfo};

/// Inbound pairing request waiting for user approval in the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPairingView {
    pub device_id: Uuid,
    pub display_name: String,
    pub remote_ip: String,
    pub cert_fingerprint: String,
    pub pairing_code: String,
    pub requested_at: DateTime<Utc>,
}

pub struct PendingPairingEntry {
    pub view: PendingPairingView,
    pub responder: oneshot::Sender<bool>,
}

/// Outbound pairing status tracked for the initiating UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairAttemptStatus {
    pub device_id: Uuid,
    pub display_name: String,
    pub pairing_code: String,
    /// One of: "connecting", "waiting_approval", "accepted", "rejected", "failed"
    pub status: String,
    pub message: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardHistoryItem {
    pub id: Uuid,
    /// "text" or "image"
    pub kind: String,
    pub preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing)]
    pub png_base64: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// "sent" or "received"
    pub direction: String,
    pub peer_name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferRecord {
    pub transfer_id: Uuid,
    pub direction: TransferDirection,
    pub peer_id: Uuid,
    pub peer_name: String,
    pub file_name: String,
    pub rel_path: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub status: TransferStatus,
    pub sha256: Option<String>,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

pub struct AppState {
    pub state_dir: PathBuf,
    pub identity: Arc<LocalIdentity>,
    pub cert_fingerprint: String,
    pub ipc_port: u16,
    pub ipc_token: String,
    pub config: RwLock<DaemonConfig>,
    pub shares: RwLock<ShareRegistry>,
    pub discovered_peers: RwLock<HashMap<Uuid, DiscoveredPeer>>,
    pub pending_pairings: RwLock<HashMap<Uuid, PendingPairingEntry>>,
    pub pair_attempts: RwLock<HashMap<Uuid, PairAttemptStatus>>,
    pub transfers: RwLock<HashMap<Uuid, TransferRecord>>,
    pub transfer_cancels: RwLock<HashMap<Uuid, Arc<AtomicBool>>>,
    pub kvm_status: RwLock<KvmStatus>,
    pub kvm_shutdown: RwLock<Option<tokio::sync::watch::Sender<bool>>>,
    pub cached_conflicts: RwLock<Option<(std::time::Instant, Vec<ConflictingApp>)>>,
    pub clipboard_history: RwLock<VecDeque<ClipboardHistoryItem>>,
    pub display_status: RwLock<DisplaySessionStatus>,
    pub display_shutdown: RwLock<Option<tokio::sync::watch::Sender<bool>>>,
    pub display_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    pub display_input_tx: RwLock<Option<mpsc::UnboundedSender<DisplayInputEvent>>>,
    pub display_decoder: Arc<std::sync::Mutex<TileDecoder>>,
    pub cached_vdd_status: RwLock<Option<(std::time::Instant, VirtualDriverStatus)>>,
    pub cached_netshare: RwLock<Option<(std::time::Instant, NetShareStatus)>>,
    pub peer_netshare_offers: RwLock<HashMap<Uuid, PeerNetShareOffer>>,
    pub remote_tasks: RemoteTaskManager,
    pub managed_services: ManagedServiceManager,
    pub approvals: ApprovalManager,
    pub tunnels: TunnelManager,
    pub watch_sync: WatchSyncManager,
    pub qos: QosController,
    pub audio_hub: AudioHub,
    pub screen_ctrl: Arc<ScreenControlManager>,
    pub build_info: LocalBuildInfo,
}

impl AppState {
    pub fn new(
        state_dir: PathBuf,
        identity: Arc<LocalIdentity>,
        ipc_port: u16,
        ipc_token: String,
        config: DaemonConfig,
        shares: ShareRegistry,
    ) -> Arc<Self> {
        let cert_fingerprint = identity.fingerprint.clone();
        let build_info = inspect_local_build();
        let (display_frame_tx, _) = broadcast::channel(8);
        Arc::new(Self {
            state_dir,
            identity,
            cert_fingerprint,
            ipc_port,
            ipc_token,
            config: RwLock::new(config),
            shares: RwLock::new(shares),
            discovered_peers: RwLock::new(HashMap::new()),
            pending_pairings: RwLock::new(HashMap::new()),
            pair_attempts: RwLock::new(HashMap::new()),
            transfers: RwLock::new(HashMap::new()),
            transfer_cancels: RwLock::new(HashMap::new()),
            kvm_status: RwLock::new(KvmStatus::default()),
            kvm_shutdown: RwLock::new(None),
            cached_conflicts: RwLock::new(None),
            clipboard_history: RwLock::new(VecDeque::with_capacity(24)),
            display_status: RwLock::new(DisplaySessionStatus::default()),
            display_shutdown: RwLock::new(None),
            display_frame_tx,
            display_input_tx: RwLock::new(None),
            display_decoder: Arc::new(std::sync::Mutex::new(TileDecoder::new())),
            cached_vdd_status: RwLock::new(None),
            cached_netshare: RwLock::new(None),
            peer_netshare_offers: RwLock::new(HashMap::new()),
            remote_tasks: RemoteTaskManager::new(),
            managed_services: ManagedServiceManager::new(),
            approvals: ApprovalManager::new(),
            tunnels: TunnelManager::new(),
            watch_sync: WatchSyncManager::new(),
            qos: QosController::new(),
            audio_hub: AudioHub::new(),
            screen_ctrl: Arc::new(ScreenControlManager::new()),
            build_info,
        })
    }

    pub async fn active_peer_netshare_offers(&self) -> Vec<PeerNetShareOffer> {
        let offers = self.peer_netshare_offers.read().await;
        let mut list: Vec<PeerNetShareOffer> =
            offers.values().filter(|o| o.active).cloned().collect();
        list.sort_by(|a, b| a.peer_name.cmp(&b.peer_name));
        list
    }

    pub async fn probe_netshare(&self, force: bool) -> NetShareStatus {
        let peer_offers = self.active_peer_netshare_offers().await;
        if !force {
            if let Some((at, cached)) = self.cached_netshare.read().await.as_ref() {
                if at.elapsed() < std::time::Duration::from_secs(12) {
                    let mut out = cached.clone();
                    out.peer_offers = peer_offers;
                    return out;
                }
            }
        }
        let cfg = self.config.read().await.netshare.clone();
        let offers_clone = peer_offers.clone();
        let probed = tokio::task::spawn_blocking(move || probe_local_netshare(&cfg, offers_clone))
            .await
            .unwrap_or_default();
        *self.cached_netshare.write().await = Some((std::time::Instant::now(), probed.clone()));
        probed
    }

    pub async fn cached_netshare_summary(&self) -> NetShareSummary {
        let peer_offers = self.active_peer_netshare_offers().await;
        if let Some((_, cached)) = self.cached_netshare.read().await.as_ref() {
            let mut summary = cached.to_summary();
            summary.peer_offers = peer_offers;
            return summary;
        }
        NetShareSummary {
            gateway_ip: "192.168.137.1".into(),
            peer_offers,
            ..Default::default()
        }
    }

    pub async fn qos_status(&self) -> QosStatus {
        let cfg = self.config.read().await.qos.clone();
        let display_active = self.display_status.read().await.active;
        let kvm_active = self.kvm_status.read().await.active;
        let audio_active = self.audio_hub.is_active().await;
        let (effective_limit_mbps, reason) =
            compute_effective_limit(&cfg, display_active, kvm_active, audio_active);
        QosStatus {
            config: cfg,
            throttling_active: effective_limit_mbps > 0,
            effective_limit_mbps,
            reason: reason.to_string(),
            paced_bytes_total: self.qos.paced_bytes_total(),
        }
    }

    pub async fn pace_bulk_transfer(&self, bytes: u64) {
        let cfg = self.config.read().await.qos.clone();
        if !cfg.enabled {
            return;
        }
        let display_active = self.display_status.read().await.active;
        let kvm_active = self.kvm_status.read().await.active;
        let audio_active = self.audio_hub.is_active().await;
        let (limit_mbps, _) =
            compute_effective_limit(&cfg, display_active, kvm_active, audio_active);
        self.qos.pace(bytes, limit_mbps).await;
    }

    pub async fn local_peer_summary(&self) -> PeerSummary {
        let cfg = self.config.read().await;
        PeerSummary {
            device_id: cfg.device_id.clone(),
            display_name: cfg.display_name.clone(),
            os: std::env::consts::OS.to_string(),
            protocol_version: PROTOCOL_VERSION,
            control_port: cfg.control_port,
            data_port: cfg.data_port,
            cert_fingerprint: self.cert_fingerprint.clone(),
            app_version: self.build_info.app_version.clone(),
            build_fingerprint: self.build_info.build_fingerprint.clone(),
        }
    }

    pub async fn persist_config(&self) -> anyhow::Result<()> {
        let shares_snapshot = self.shares.read().await.export_configs();
        let mut cfg = self.config.write().await;
        cfg.shares = shares_snapshot;
        save_config(&self.state_dir, &cfg)
    }

    pub async fn record_clipboard_text(&self, text: &str, direction: &str, peer_name: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let preview: String = trimmed.chars().take(160).collect();
        let mut hist = self.clipboard_history.write().await;
        if let Some(front) = hist.front() {
            if front.kind == "text" && front.text.as_deref() == Some(text) {
                return;
            }
        }
        hist.push_front(ClipboardHistoryItem {
            id: Uuid::new_v4(),
            kind: "text".into(),
            preview,
            text: Some(text.to_string()),
            png_base64: None,
            width: None,
            height: None,
            direction: direction.into(),
            peer_name: peer_name.into(),
            created_at: Utc::now(),
        });
        while hist.len() > 24 {
            hist.pop_back();
        }
    }

    pub async fn record_clipboard_image(
        &self,
        width: u32,
        height: u32,
        png_base64: String,
        direction: &str,
        peer_name: &str,
    ) {
        let mut hist = self.clipboard_history.write().await;
        hist.push_front(ClipboardHistoryItem {
            id: Uuid::new_v4(),
            kind: "image".into(),
            preview: format!("图片截图 ({width}×{height})"),
            text: None,
            png_base64: Some(png_base64),
            width: Some(width),
            height: Some(height),
            direction: direction.into(),
            peer_name: peer_name.into(),
            created_at: Utc::now(),
        });
        while hist.len() > 24 {
            hist.pop_back();
        }
    }

    /// Resolve a paired peer's last known IP/ports (prefers fresh discovery address).
    pub async fn local_screen_control_state(&self) -> ScreenControlState {
        let mgr = self.screen_ctrl.clone();
        let hostname = self.config.read().await.display_name.clone();
        tokio::task::spawn_blocking(move || {
            let mut st = mgr.current_state();
            if let Ok(inv) = linkdesk_audio_engine::enumerate_inventory(&hostname) {
                if let Some(def) = inv
                    .render_devices
                    .iter()
                    .find(|d| d.is_default)
                    .or_else(|| inv.render_devices.first())
                {
                    st.volume = (def.volume * 100.0).round().clamp(0.0, 100.0) as u8;
                    st.muted = def.muted;
                }
            }
            st
        })
        .await
        .unwrap_or_default()
    }

    pub async fn apply_local_screen_control(
        &self,
        patch: ScreenControlPatch,
    ) -> anyhow::Result<ScreenControlState> {
        let mgr = self.screen_ctrl.clone();
        let hostname = self.config.read().await.display_name.clone();
        let vol_patch = patch.volume;
        let mute_patch = patch.muted;
        let updated = tokio::task::spawn_blocking(move || -> anyhow::Result<ScreenControlState> {
            let mut st = mgr.apply_patch(patch)?;
            if let Ok(inv) = linkdesk_audio_engine::enumerate_inventory(&hostname) {
                if let Some(def) = inv
                    .render_devices
                    .iter()
                    .find(|d| d.is_default)
                    .or_else(|| inv.render_devices.first())
                {
                    if vol_patch.is_some() || mute_patch.is_some() {
                        let vol_scalar = vol_patch.map(|v| (v.min(100) as f32) / 100.0);
                        let _ = linkdesk_audio_engine::set_endpoint_state(
                            &def.id,
                            vol_scalar,
                            mute_patch,
                        );
                    }
                    st.volume = vol_patch
                        .unwrap_or_else(|| (def.volume * 100.0).round().clamp(0.0, 100.0) as u8);
                    st.muted = mute_patch.unwrap_or(def.muted);
                }
            }
            Ok(st)
        })
        .await??;

        // Persist user display brightness & eye-care preferences for next startup
        {
            let mut cfg = self.config.write().await;
            cfg.screen_prefs.brightness = Some(updated.brightness);
            cfg.screen_prefs.eye_care_enabled = updated.eye_care_enabled;
            cfg.screen_prefs.eye_care_strength = updated.eye_care_strength;
        }
        let _ = self.persist_config().await;
        Ok(updated)
    }

    pub async fn persist_audio_routes(&self) {
        let specs = self.audio_hub.export_persistent_routes().await;
        {
            let mut cfg = self.config.write().await;
            cfg.audio.saved_routes = specs;
        }
        let _ = self.persist_config().await;
    }

    pub async fn resolve_peer_endpoint(&self, peer_id: Uuid) -> Option<(String, u16, u16, String, String, String)> {
        let cfg = self.config.read().await;
        let trusted = cfg.trusted_peers.get(&peer_id)?.clone();
        drop(cfg);
        let discovered = self.discovered_peers.read().await.get(&peer_id).cloned();
        let (ip, control_port, data_port) = if let Some(d) = discovered {
            (d.addr.ip().to_string(), d.peer.control_port, d.peer.data_port)
        } else {
            let ip = trusted.last_known_ip?;
            (ip, trusted.control_port, trusted.data_port)
        };
        Some((
            ip,
            control_port,
            data_port,
            trusted.cert_fingerprint,
            trusted.data_secret,
            trusted.display_name,
        ))
    }
}
