//! Persistent daemon state, whitelisted share configs, and trusted TOFU peers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use linkdesk_display_engine::DisplayConfig;
use linkdesk_file_engine::ShareConfig;
use linkdesk_kvm_engine::KvmConfig;
use linkdesk_proto::{DeviceId, DEFAULT_CONTROL_PORT, DEFAULT_DATA_PORT, DEFAULT_DISCOVERY_PORT};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::audio_hub::AudioConfig;
use crate::compute::AgentComputeConfig;
use crate::netshare::NetShareConfig;
use crate::qos::QosConfig;

pub fn generate_mcp_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub device_id: DeviceId,
    pub display_name: String,
    pub cert_fingerprint: String,
    pub last_known_ip: Option<String>,
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    #[serde(default = "default_data_port")]
    pub data_port: u16,
    /// Shared secret exchanged during pairing to authenticate bulk data streams over TLS 1.3.
    #[serde(default)]
    pub data_secret: String,
    pub paired_at: DateTime<Utc>,
}

fn default_control_port() -> u16 {
    DEFAULT_CONTROL_PORT
}

fn default_data_port() -> u16 {
    DEFAULT_DATA_PORT
}

fn default_true() -> bool {
    true
}

fn default_eye_care_strength() -> u8 {
    45
}

/// Persisted display brightness & eye-care preferences restored automatically on startup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenControlPrefs {
    #[serde(default)]
    pub brightness: Option<u8>,
    #[serde(default)]
    pub eye_care_enabled: bool,
    #[serde(default = "default_eye_care_strength")]
    pub eye_care_strength: u8,
    #[serde(default = "default_true")]
    pub restore_on_startup: bool,
}

impl Default for ScreenControlPrefs {
    fn default() -> Self {
        Self {
            brightness: None,
            eye_care_enabled: false,
            eye_care_strength: default_eye_care_strength(),
            restore_on_startup: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub device_id: DeviceId,
    pub display_name: String,
    pub discovery_port: u16,
    pub control_port: u16,
    pub data_port: u16,
    pub shares: Vec<ShareConfig>,
    pub trusted_peers: HashMap<Uuid, TrustedPeer>,
    #[serde(default)]
    pub kvm: KvmConfig,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub netshare: NetShareConfig,
    #[serde(default)]
    pub agent_compute: AgentComputeConfig,
    #[serde(default)]
    pub qos: QosConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub screen_prefs: ScreenControlPrefs,
    #[serde(default = "default_true")]
    pub allow_peer_updates: bool,
    #[serde(default = "generate_mcp_token")]
    pub mcp_token: String,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "LinkDesk-PC".to_string());
        Self {
            device_id: DeviceId::new(),
            display_name: host,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            control_port: DEFAULT_CONTROL_PORT,
            data_port: DEFAULT_DATA_PORT,
            shares: Vec::new(),
            trusted_peers: HashMap::new(),
            kvm: KvmConfig::default(),
            display: DisplayConfig::default(),
            netshare: NetShareConfig::default(),
            agent_compute: AgentComputeConfig::default(),
            qos: QosConfig::default(),
            audio: AudioConfig::default(),
            screen_prefs: ScreenControlPrefs::default(),
            allow_peer_updates: true,
            mcp_token: generate_mcp_token(),
        }
    }
}

/// Written atomically so the Tauri desktop host can discover and authenticate with the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub pid: u32,
    pub ipc_addr: String,
    pub ipc_token: String,
    pub started_at: DateTime<Utc>,
}

pub fn default_state_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("LINKDESK_STATE_DIR") {
        return PathBuf::from(custom);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LinkDesk")
}

pub fn config_path(state_dir: &Path) -> PathBuf {
    state_dir.join("config.json")
}

pub fn runtime_info_path(state_dir: &Path) -> PathBuf {
    state_dir.join("runtime.json")
}

pub fn load_or_create_config(state_dir: &Path) -> Result<DaemonConfig> {
    std::fs::create_dir_all(state_dir)
        .with_context(|| format!("failed to create state dir {}", state_dir.display()))?;
    let path = config_path(state_dir);
    if path.exists() {
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        let mut cfg: DaemonConfig = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse config {}", path.display()))?;
        if cfg.mcp_token.trim().is_empty() {
            cfg.mcp_token = generate_mcp_token();
            let _ = save_config(state_dir, &cfg);
        }
        return Ok(cfg);
    }
    let cfg = DaemonConfig::default();
    save_config(state_dir, &cfg)?;
    Ok(cfg)
}

pub fn save_config(state_dir: &Path, cfg: &DaemonConfig) -> Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let path = config_path(state_dir);
    let tmp = state_dir.join("config.json.tmp");
    let raw = serde_json::to_string_pretty(cfg)?;
    std::fs::write(&tmp, raw)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn write_runtime_info(state_dir: &Path, info: &RuntimeInfo) -> Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let path = runtime_info_path(state_dir);
    let tmp = state_dir.join("runtime.json.tmp");
    let raw = serde_json::to_string_pretty(info)?;
    std::fs::write(&tmp, raw)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}
