//! Shared wire protocol, permission model, and framing helpers for LinkDesk.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u16 = 1;

/// Default UDP port for local link discovery beacons.
pub const DEFAULT_DISCOVERY_PORT: u16 = 45820;

/// Default TCP+TLS port for control signaling.
pub const DEFAULT_CONTROL_PORT: u16 = 45821;

/// Default TCP+TLS port for bulk file streaming data channels.
pub const DEFAULT_DATA_PORT: u16 = 45822;

/// Default local loopback port for daemon <-> Tauri IPC (when not dynamically assigned).
pub const DEFAULT_IPC_PORT: u16 = 45830;

/// Hard upper bound for a single framed JSON control packet (16 MiB).
pub const MAX_CONTROL_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Hard upper bound for a single binary display stream packet (48 MiB).
pub const MAX_BINARY_FRAME_BYTES: usize = 48 * 1024 * 1024;

/// Default chunk size for Gigabit streaming file transfers (1 MiB).
pub const FILE_CHUNK_SIZE: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("frame too large: {size} bytes (max {max})")]
    FrameTooLarge { size: usize, max: usize },
    #[error("protocol version mismatch: peer={peer}, local={local}")]
    VersionMismatch { peer: u16, local: u16 },
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("invalid frame: {0}")]
    InvalidFrame(String),
}

/// Stable device identifier persisted per machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub Uuid);

impl DeviceId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for DeviceId {
    fn default() -> Self {
        Self::new()
    }
}

/// Summary of a LinkDesk peer advertised via discovery or handshake.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSummary {
    pub device_id: DeviceId,
    pub display_name: String,
    pub os: String,
    pub protocol_version: u16,
    pub control_port: u16,
    pub data_port: u16,
    /// SHA-256 hex fingerprint of the peer's TLS certificate.
    pub cert_fingerprint: String,
    /// Semantic package version (e.g. "0.1.0"); optional for backwards compatibility.
    #[serde(default)]
    pub app_version: String,
    /// Short deterministic SHA-256 fingerprint of the peer's running LinkDesk binaries.
    #[serde(default)]
    pub build_fingerprint: String,
}

/// Per-share access permissions.
/// Default matches the agreed LinkDesk policy: browse + download + upload enabled,
/// destructive manage operations (delete/rename/mkdir) disabled until opted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharePermissions {
    pub browse: bool,
    pub download: bool,
    pub upload: bool,
    /// Gates delete, rename, and create-directory operations.
    pub allow_manage: bool,
}

impl Default for SharePermissions {
    fn default() -> Self {
        Self {
            browse: true,
            download: true,
            upload: true,
            allow_manage: false,
        }
    }
}

/// A whitelisted shared directory exposed to trusted peers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareSummary {
    pub share_id: Uuid,
    pub label: String,
    pub permissions: SharePermissions,
}

/// Single entry inside a shared directory listing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    /// Path relative to the share root using forward slashes (`/`).
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_at: Option<DateTime<Utc>>,
    pub mime_hint: Option<String>,
}

/// Discovery UDP beacon payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub magic: String,
    pub peer: PeerSummary,
    /// True when sent over a preferred wired direct-link interface.
    pub direct_link_hint: bool,
    pub timestamp: DateTime<Utc>,
}

impl DiscoveryBeacon {
    pub const MAGIC: &'static str = "LINKDESK_V1";

    pub fn new(peer: PeerSummary, direct_link_hint: bool) -> Self {
        Self {
            magic: Self::MAGIC.to_string(),
            peer,
            direct_link_hint,
            timestamp: Utc::now(),
        }
    }
}

/// Channel selector sent as the very first frame on a TLS connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Control,
    Data,
    Kvm,
    Display,
}

/// Framed messages exchanged over the TLS 1.3 control channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
    Hello {
        channel: ChannelKind,
        peer: PeerSummary,
    },
    HelloAck {
        peer: PeerSummary,
        trusted: bool,
    },
    /// First-time pairing handshake using a 6-digit confirmation code derived/verified by users.
    PairRequest {
        pairing_code: String,
    },
    PairResponse {
        accepted: bool,
        reason: Option<String>,
        /// Shared per-pair secret used to authenticate bulk data-channel streams over TLS 1.3.
        #[serde(default)]
        data_secret: Option<String>,
    },
    Ping {
        seq: u64,
    },
    Pong {
        seq: u64,
    },
    ListShares,
    SharesList {
        shares: Vec<ShareSummary>,
    },
    ListDir {
        request_id: Uuid,
        share_id: Uuid,
        rel_path: String,
    },
    DirListing {
        request_id: Uuid,
        share_id: Uuid,
        rel_path: String,
        entries: Vec<FileEntry>,
    },
    /// Recursively search entries inside a whitelisted share by case-insensitive substring.
    SearchFiles {
        request_id: Uuid,
        share_id: Uuid,
        query: String,
        #[serde(default = "default_search_limit")]
        max_results: u32,
    },
    SearchResults {
        request_id: Uuid,
        share_id: Uuid,
        query: String,
        entries: Vec<FileEntry>,
    },
    CreateDir {
        request_id: Uuid,
        share_id: Uuid,
        rel_path: String,
    },
    RenameEntry {
        request_id: Uuid,
        share_id: Uuid,
        from_rel_path: String,
        to_rel_path: String,
    },
    DeleteEntry {
        request_id: Uuid,
        share_id: Uuid,
        rel_path: String,
    },
    /// Push a standalone clipboard text snippet to a paired peer even when KVM is idle.
    PushClipboard {
        text: String,
    },
    ActionOk {
        request_id: Uuid,
    },
    /// Authenticates a dedicated low-latency `ChannelKind::Kvm` TLS stream using the pair secret.
    KvmAuth {
        sender_device_id: Uuid,
        auth_token: String,
    },
    KvmAuthAck {
        accepted: bool,
        reason: Option<String>,
    },
    /// Authenticates a dedicated low-latency `ChannelKind::Display` TLS stream.
    DisplayAuth {
        sender_device_id: Uuid,
        auth_token: String,
        width: u16,
        height: u16,
        fps: u8,
        monitor_name: String,
        #[serde(default)]
        allow_reverse_input: bool,
    },
    DisplayAuthAck {
        accepted: bool,
        reason: Option<String>,
        #[serde(default)]
        receiver_width: Option<u16>,
        #[serde(default)]
        receiver_height: Option<u16>,
    },
    /// Query whether a paired peer currently has Windows ICS network sharing enabled.
    QueryNetworkShare,
    /// Broadcast or reply with local Windows ICS network-sharing state so the peer can
    /// offer one-click gateway/DNS join or hide the prompt when sharing stops.
    NetworkShareNotice {
        active: bool,
        #[serde(default)]
        gateway_ip: Option<String>,
        #[serde(default)]
        uplink_name: Option<String>,
    },
    /// Query live host hardware telemetry (CPU, RAM, GPU, VRAM, Temp) & Agent Bridge policy.
    QueryHardwareStats,
    HardwareStats {
        stats: HostHardwareStats,
    },
    /// Read a UTF-8 text file directly from a whitelisted share (for Agent Bridge / MCP).
    ReadShareFileText {
        request_id: Uuid,
        share_id: Uuid,
        rel_path: String,
        #[serde(default = "default_read_text_limit")]
        max_bytes: u32,
    },
    ShareFileText {
        request_id: Uuid,
        rel_path: String,
        content: String,
        total_bytes: u64,
        truncated: bool,
    },
    /// Write or update a UTF-8 text file inside a whitelisted share (requires allow_file_write + upload).
    WriteShareFileText {
        request_id: Uuid,
        share_id: Uuid,
        rel_path: String,
        content: String,
    },
    /// Start a controlled command inside a whitelisted share directory on the host PC.
    StartRemoteCommand {
        request_id: Uuid,
        share_id: Uuid,
        rel_cwd: String,
        command: String,
        #[serde(default = "default_cmd_timeout_secs")]
        timeout_secs: u32,
    },
    RemoteCommandStarted {
        request_id: Uuid,
        task: AgentTaskSummary,
    },
    /// List recent & running remote Agent tasks on the host PC.
    QueryRemoteTasks,
    RemoteTasksList {
        tasks: Vec<AgentTaskSummary>,
    },
    /// Fetch live or final output logs for a specific remote Agent task.
    GetRemoteTaskLogs {
        request_id: Uuid,
        task_id: Uuid,
        #[serde(default = "default_log_tail_bytes")]
        tail_bytes: u32,
    },
    RemoteTaskLogs {
        request_id: Uuid,
        logs: AgentTaskLogsResponse,
    },
    /// Terminate a running remote Agent task and its entire child process tree.
    KillRemoteTask {
        request_id: Uuid,
        task_id: Uuid,
    },
    /// List preconfigured long-running managed services (e.g. ComfyUI, Ollama, Jupyter) on the host PC.
    QueryManagedServices,
    ManagedServicesList {
        services: Vec<ManagedServiceView>,
    },
    /// Start a preconfigured managed service on the host PC (no hard timeout; lives until stopped).
    StartManagedService {
        request_id: Uuid,
        service_id: Uuid,
    },
    /// Stop a running managed service on the host PC and free its process tree / VRAM.
    StopManagedService {
        request_id: Uuid,
        service_id: Uuid,
    },
    ManagedServiceActionResult {
        request_id: Uuid,
        service: ManagedServiceView,
    },
    /// Fetch recent stdout/stderr logs for a managed service on the host PC.
    GetManagedServiceLogs {
        request_id: Uuid,
        service_id: Uuid,
        #[serde(default = "default_log_tail_bytes")]
        tail_bytes: u32,
    },
    ManagedServiceLogs {
        request_id: Uuid,
        logs: ManagedServiceLogsResponse,
    },
    /// Capture a screenshot of the paired host PC's display (strictly requires host `allow_gui_control=true`).
    CapturePeerScreen {
        request_id: Uuid,
        #[serde(default)]
        monitor_index: Option<u32>,
        #[serde(default = "default_screenshot_max_width")]
        max_width: u32,
    },
    PeerScreenCaptured {
        request_id: Uuid,
        screenshot: PeerScreenshotResponse,
    },
    /// Inject a high-level GUI mouse/keyboard action on the paired host PC (requires `allow_gui_control=true`).
    ExecutePeerGuiAction {
        request_id: Uuid,
        action: PeerGuiAction,
    },
    /// Query all active audio playback/capture devices and running audio apps on the peer PC.
    QueryAudioInventory,
    AudioInventory {
        inventory: AudioInventorySnapshot,
    },
    /// Adjust volume or mute on a specific audio playback/capture device on the peer PC.
    SetAudioEndpointState {
        request_id: Uuid,
        device_id: String,
        #[serde(default)]
        volume: Option<f32>,
        #[serde(default)]
        muted: Option<bool>,
    },
    /// Adjust volume or mute on a specific running application's audio session on the peer PC.
    SetAudioSessionState {
        request_id: Uuid,
        pid: u32,
        #[serde(default)]
        volume: Option<f32>,
        #[serde(default)]
        muted: Option<bool>,
    },
    /// Query local/peer screen brightness, eye-care (warm blue-light filter), and quick volume state.
    QueryScreenControl,
    ScreenControlStatus {
        state: ScreenControlState,
    },
    /// Apply screen brightness and/or eye-care warmth updates on the peer PC.
    ApplyScreenControl {
        request_id: Uuid,
        patch: ScreenControlPatch,
    },
    /// Execute a quick screen/power utility action (screen off, lock screen, reset display).
    ExecuteQuickScreenAction {
        request_id: Uuid,
        action: QuickScreenAction,
    },
    Error {
        request_id: Option<Uuid>,
        code: String,
        message: String,
    },
}

fn default_search_limit() -> u32 {
    200
}

fn default_read_text_limit() -> u32 {
    256 * 1024
}

fn default_cmd_timeout_secs() -> u32 {
    600
}

fn default_log_tail_bytes() -> u32 {
    64 * 1024
}

fn default_screenshot_max_width() -> u32 {
    1280
}

fn default_left_button() -> String {
    "left".to_string()
}

/// Real-time GPU telemetry sampled from the host PC (e.g. via nvidia-smi).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuStat {
    pub name: String,
    pub utilization_percent: Option<f32>,
    pub memory_used_mb: Option<u64>,
    pub memory_total_mb: Option<u64>,
    pub temperature_c: Option<f32>,
}

/// Real-time host hardware telemetry + Agent Compute Bridge policy summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostHardwareStats {
    pub hostname: String,
    pub os: String,
    pub cpu_usage_percent: f32,
    pub cpu_cores: u32,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub gpus: Vec<GpuStat>,
    pub agent_bridge_enabled: bool,
    pub allow_commands: bool,
    pub allow_file_write: bool,
    pub allow_port_tunnels: bool,
    #[serde(default)]
    pub allow_gui_control: bool,
    pub running_task_count: u32,
    pub allowed_tunnel_ports: Vec<u16>,
    pub sampled_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTaskStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTaskSummary {
    pub task_id: Uuid,
    pub requester_name: String,
    pub share_id: Uuid,
    pub share_label: String,
    pub rel_cwd: String,
    pub command: String,
    pub status: AgentTaskStatus,
    pub exit_code: Option<i32>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub output_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTaskLogsResponse {
    pub task: AgentTaskSummary,
    pub output: String,
    pub truncated: bool,
}

/// Host-side persisted configuration for a long-running compute service (ComfyUI, Ollama, Jupyter, etc.).
/// Only editable by the local host PC's authenticated Desktop UI / IPC; remote peers can only trigger
/// start/stop on preconfigured service IDs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedServiceConfig {
    pub service_id: Uuid,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub work_dir: String,
    pub command: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub health_path: String,
    #[serde(default)]
    pub notes: String,
    /// When true, starting this service automatically stops other LinkDesk-managed
    /// exclusive-GPU services first to prevent VRAM OOM (e.g. ComfyUI vs Ollama on 8GB GPU).
    #[serde(default)]
    pub exclusive_gpu: bool,
    /// Automatically stop this LinkDesk-managed service to free VRAM after N idle minutes
    /// (0 = disabled; requires 0 active tunnels, 0 running tasks, and GPU utilization < 10%).
    #[serde(default)]
    pub idle_auto_stop_mins: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedServiceStatus {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}

/// Safe runtime view of a managed host service exposed over local IPC, TLS, and MCP.
/// Never exposes raw host filesystem paths or shell command strings to remote peers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedServiceView {
    pub service_id: Uuid,
    pub name: String,
    pub kind: String,
    pub port: u16,
    pub health_path: String,
    pub notes: String,
    pub status: ManagedServiceStatus,
    pub ready: bool,
    /// True when the target port is already listening via an external process (e.g. Comfy Desktop).
    pub external_running: bool,
    pub pid: Option<u32>,
    pub started_at: Option<DateTime<Utc>>,
    pub stopped_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub last_error: Option<String>,
    pub output_bytes: usize,
    #[serde(default)]
    pub exclusive_gpu: bool,
    #[serde(default)]
    pub idle_auto_stop_mins: u32,
    #[serde(default)]
    pub idle_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedServiceLogsResponse {
    pub service: ManagedServiceView,
    pub output: String,
    pub truncated: bool,
}

/// Captured display screenshot returned by `CapturePeerScreen`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerScreenshotResponse {
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub monitor_index: u32,
    pub monitor_name: String,
    pub monitor_count: u32,
    pub mime_type: String,
    pub data_base64: String,
    pub captured_at: DateTime<Utc>,
}

/// High-level GUI automation action executed on the host desktop when `allow_gui_control=true`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeerGuiAction {
    Click {
        x: i32,
        y: i32,
        #[serde(default = "default_left_button")]
        button: String,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        monitor_index: Option<u32>,
        #[serde(default)]
        coord_width: Option<u32>,
        #[serde(default)]
        coord_height: Option<u32>,
    },
    Move {
        x: i32,
        y: i32,
        #[serde(default)]
        monitor_index: Option<u32>,
        #[serde(default)]
        coord_width: Option<u32>,
        #[serde(default)]
        coord_height: Option<u32>,
    },
    Drag {
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        #[serde(default = "default_left_button")]
        button: String,
        #[serde(default)]
        monitor_index: Option<u32>,
        #[serde(default)]
        coord_width: Option<u32>,
        #[serde(default)]
        coord_height: Option<u32>,
    },
    Scroll {
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
        delta_y: i32,
        #[serde(default)]
        monitor_index: Option<u32>,
        #[serde(default)]
        coord_width: Option<u32>,
        #[serde(default)]
        coord_height: Option<u32>,
    },
    TypeText {
        text: String,
    },
    Hotkey {
        keys: Vec<String>,
    },
}

/// Direction of a Windows Core Audio endpoint.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioFlow {
    Render,
    Capture,
}

/// Physical/virtual form factor of an audio endpoint for clear UI icons and badges.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioFormFactor {
    Speakers,
    Headphones,
    Headset,
    Microphone,
    HdmiDisplay,
    LineLevel,
    VirtualCable,
    Unknown,
}

/// Snapshot of a single playback (speaker/headphone) or capture (microphone) endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub name: String,
    pub flow: AudioFlow,
    pub form_factor: AudioFormFactor,
    pub is_default: bool,
    #[serde(default)]
    pub is_default_comm: bool,
    pub volume: f32,
    pub muted: bool,
    pub peak_level: f32,
    #[serde(default)]
    pub is_virtual_cable: bool,
    #[serde(default)]
    pub is_hdmi_display: bool,
}

/// Snapshot of an active application emitting audio on a host PC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioAppSessionInfo {
    pub pid: u32,
    pub process_name: String,
    pub display_name: String,
    pub endpoint_id: String,
    pub endpoint_name: String,
    pub active: bool,
    pub volume: f32,
    pub muted: bool,
    pub peak_level: f32,
}

/// Full local audio hardware & running application inventory for one PC.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AudioInventorySnapshot {
    pub hostname: String,
    pub captured_at: DateTime<Utc>,
    #[serde(default)]
    pub process_loopback_supported: bool,
    #[serde(default)]
    pub render_devices: Vec<AudioEndpointInfo>,
    #[serde(default)]
    pub capture_devices: Vec<AudioEndpointInfo>,
    #[serde(default)]
    pub app_sessions: Vec<AudioAppSessionInfo>,
}

/// Kind of audio source being captured for a route.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioSourceKind {
    /// Capture the full mix of a playback device (or system default output).
    SystemDevice,
    /// Capture only a specific application process tree (or exclude it when `exclude_pid` is true).
    AppProcess,
    /// Capture a physical or virtual microphone input device.
    Microphone,
}

/// Live display brightness, eye-care color warmth, and quick master audio state for one PC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenControlState {
    /// Screen brightness percentage (`10..=100`).
    pub brightness: u8,
    /// Active brightness backend: `"hardware_wmi"`, `"hardware_ddc"`, or `"gamma"`.
    pub brightness_mode: String,
    /// Whether eye-care blue-light filter is enabled.
    pub eye_care_enabled: bool,
    /// Eye-care warmth strength (`0..=100`, 0 = 6500K neutral, 100 = 2700K deep warm).
    pub eye_care_strength: u8,
    /// Effective color temperature in Kelvin (`2700..=6500`).
    pub color_temp_kelvin: u16,
    /// Default playback endpoint volume (`0..=100`).
    #[serde(default = "default_screen_volume")]
    pub volume: u8,
    /// Default playback endpoint mute flag.
    #[serde(default)]
    pub muted: bool,
}

fn default_screen_volume() -> u8 {
    100
}

impl Default for ScreenControlState {
    fn default() -> Self {
        Self {
            brightness: 100,
            brightness_mode: "gamma".into(),
            eye_care_enabled: false,
            eye_care_strength: 45,
            color_temp_kelvin: 6500,
            volume: 100,
            muted: false,
        }
    }
}

/// Partial update applied to a PC's brightness, eye-care mode, and quick master audio.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScreenControlPatch {
    #[serde(default)]
    pub brightness: Option<u8>,
    #[serde(default)]
    pub eye_care_enabled: Option<bool>,
    #[serde(default)]
    pub eye_care_strength: Option<u8>,
    #[serde(default)]
    pub volume: Option<u8>,
    #[serde(default)]
    pub muted: Option<bool>,
}

/// Quick power / display utility actions triggered from Workspace Home.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuickScreenAction {
    ScreenOff,
    LockScreen,
    ResetDisplay,
}

/// Canonical PCM audio stream constants (48 kHz, stereo, 16-bit signed LE = 192 KB/s).
pub const AUDIO_CANONICAL_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CANONICAL_CHANNELS: u16 = 2;
pub const AUDIO_FRAME_MAGIC: [u8; 4] = *b"LDA1";

/// Pack a canonical stereo 48kHz i16 PCM chunk into an `LDA1` binary frame payload.
pub fn encode_audio_frame(seq: u32, pcm_i16: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + pcm_i16.len() * 2);
    out.extend_from_slice(&AUDIO_FRAME_MAGIC);
    out.extend_from_slice(&seq.to_le_bytes());
    let sample_pairs = (pcm_i16.len() / 2) as u16;
    out.extend_from_slice(&sample_pairs.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    for &s in pcm_i16 {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Decode an `LDA1` binary frame payload into `(seq, interleaved_stereo_i16_samples)`.
pub fn decode_audio_frame(payload: &[u8]) -> Result<(u32, Vec<i16>), ProtoError> {
    if payload.len() < 12 || payload[0..4] != AUDIO_FRAME_MAGIC {
        return Err(ProtoError::InvalidFrame("invalid LDA1 audio frame".into()));
    }
    let seq = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let pcm_bytes = &payload[12..];
    if !pcm_bytes.len().is_multiple_of(2) {
        return Err(ProtoError::InvalidFrame(
            "misaligned LDA1 PCM payload".into(),
        ));
    }
    let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
    for chunk in pcm_bytes.as_chunks::<2>().0 {
        samples.push(i16::from_le_bytes(*chunk));
    }
    Ok((seq, samples))
}

/// Low-latency framed messages exchanged over the dedicated `ChannelKind::Kvm` TLS (`TCP_NODELAY`) stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum KvmFrame {
    /// Host informs client that the cursor crossed into the client screen at `normalized_pos` (0.0..=1.0).
    Enter {
        entry_edge: String,
        normalized_pos: f32,
    },
    /// Host or client requests returning cursor control back to the host.
    Leave {
        #[serde(default)]
        normalized_pos: Option<f32>,
    },
    MouseMoveRelative {
        dx: i32,
        dy: i32,
    },
    MouseButton {
        button: u8,
        pressed: bool,
    },
    MouseWheel {
        dx: i32,
        dy: i32,
    },
    Key {
        vk_code: u16,
        scan_code: u16,
        extended: bool,
        pressed: bool,
    },
    ReleaseAllModifiers,
    ClipboardText {
        text: String,
        hash: String,
    },
    ClipboardImage {
        width: u32,
        height: u32,
        png_base64: String,
        hash: String,
    },
    Ping {
        seq: u64,
    },
    Pong {
        seq: u64,
    },
}

/// Reverse input events sent from an Extended Display viewer back to the host virtual monitor.
/// Coordinates `nx`, `ny` are normalized to `0.0..=1.0` within the streamed monitor rectangle.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum DisplayInputEvent {
    MouseMove {
        nx: f32,
        ny: f32,
    },
    MouseButton {
        nx: f32,
        ny: f32,
        /// 0 = left, 1 = right, 2 = middle
        button: u8,
        pressed: bool,
    },
    MouseWheel {
        nx: f32,
        ny: f32,
        dx: i32,
        dy: i32,
    },
    Key {
        vk_code: u16,
        pressed: bool,
    },
    /// Request the host to emit a full lossless keyframe immediately (e.g. viewer Refresh button).
    RequestKeyframe,
}

/// Header sent on the dedicated bulk data channel before streaming raw file bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DataStreamHeader {
    Download {
        transfer_id: Uuid,
        sender_device_id: Uuid,
        auth_token: String,
        share_id: Uuid,
        rel_path: String,
        offset: u64,
        /// Optional byte cap for HTTP Range streaming previews (None = stream to EOF).
        #[serde(default)]
        max_bytes: Option<u64>,
    },
    Upload {
        transfer_id: Uuid,
        sender_device_id: Uuid,
        auth_token: String,
        share_id: Uuid,
        rel_path: String,
        total_size: u64,
        overwrite: bool,
    },
    /// Synthetic Gigabit link speedtest stream over TLS 1.3 (no disk I/O).
    Benchmark {
        sender_device_id: Uuid,
        auth_token: String,
        bytes: u64,
    },
    /// Open an encrypted TCP port tunnel to `127.0.0.1:<target_port>` on the host PC
    /// (for Ollama, ComfyUI, Jupyter, DevServers, etc., gated by host port policy).
    TunnelOpen {
        sender_device_id: Uuid,
        auth_token: String,
        target_port: u16,
    },
    /// Push local LinkDesk Release binaries (`linkdesk-daemon.exe` + `linkdesk-desktop.exe`)
    /// to a paired trusted peer over TLS 1.3 for verified one-click hot self-update.
    PushPeerUpdate {
        sender_device_id: Uuid,
        auth_token: String,
        app_version: String,
        build_fingerprint: String,
        daemon_size: u64,
        daemon_sha256: String,
        desktop_size: u64,
        desktop_sha256: String,
        /// When true, verifies transfer, SHA-256, PE headers, and staging without restarting the peer.
        #[serde(default)]
        dry_run: bool,
    },
    /// Push a real-time canonical 48kHz stereo PCM audio stream to a specific playback device on the peer.
    AudioPush {
        sender_device_id: Uuid,
        auth_token: String,
        route_id: Uuid,
        #[serde(default)]
        target_device_id: Option<String>,
        #[serde(default = "default_audio_sample_rate")]
        sample_rate: u32,
        #[serde(default = "default_audio_channels")]
        channels: u16,
        #[serde(default = "default_audio_gain")]
        gain: f32,
        #[serde(default)]
        delay_ms: u16,
    },
    /// Pull a real-time canonical 48kHz stereo PCM audio stream captured from a device, app, or microphone on the peer.
    AudioPull {
        sender_device_id: Uuid,
        auth_token: String,
        route_id: Uuid,
        source_kind: AudioSourceKind,
        #[serde(default)]
        source_device_id: Option<String>,
        #[serde(default)]
        target_pid: Option<u32>,
        #[serde(default)]
        exclude_pid: bool,
        #[serde(default)]
        mute_source_endpoint: bool,
    },
}

fn default_audio_sample_rate() -> u32 {
    AUDIO_CANONICAL_SAMPLE_RATE
}

fn default_audio_channels() -> u16 {
    AUDIO_CANONICAL_CHANNELS
}

fn default_audio_gain() -> f32 {
    1.0
}

/// Server response frame sent immediately after `DataStreamHeader` (and after upload completes).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DataStreamResponse {
    DownloadReady {
        total_size: u64,
        offset: u64,
        stream_len: u64,
        mime_hint: Option<String>,
    },
    UploadReady,
    BenchmarkReady {
        bytes: u64,
    },
    TunnelReady,
    UpdateReady,
    UpdateAccepted {
        staging_only: bool,
        message: String,
    },
    AudioStreamReady {
        device_name: String,
        sample_rate: u32,
        channels: u16,
    },
    Completed {
        bytes_transferred: u64,
        sha256: String,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Compute a deterministic lowercase SHA-256 hex fingerprint from raw bytes (e.g. DER cert).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Derive a user-friendly 6-digit pairing verification code from both peers' fingerprints.
/// Order-independent so both PCs display the exact same code.
pub fn derive_pairing_code(fp_a: &str, fp_b: &str) -> String {
    let (first, second) = if fp_a <= fp_b { (fp_a, fp_b) } else { (fp_b, fp_a) };
    let mut hasher = Sha256::new();
    hasher.update(b"LINKDESK_PAIR_V1:");
    hasher.update(first.as_bytes());
    hasher.update(b":");
    hasher.update(second.as_bytes());
    let digest = hasher.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{num:06}")
}

/// Write a single 4-byte big-endian length-prefixed JSON frame.
pub async fn write_json_frame<W, T>(writer: &mut W, msg: &T) -> Result<(), ProtoError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = serde_json::to_vec(msg)?;
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: payload.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Read a single 4-byte big-endian length-prefixed JSON frame.
pub async fn read_json_frame<R, T>(reader: &mut R) -> Result<T, ProtoError>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: len,
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

/// Write a single 4-byte big-endian length-prefixed binary packet (e.g., LZ4 display tiles).
pub async fn write_binary_frame<W>(writer: &mut W, payload: &[u8]) -> Result<(), ProtoError>
where
    W: AsyncWrite + Unpin,
{
    if payload.len() > MAX_BINARY_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: payload.len(),
            max: MAX_BINARY_FRAME_BYTES,
        });
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Read a single 4-byte big-endian length-prefixed binary packet.
pub async fn read_binary_frame<R>(reader: &mut R) -> Result<Vec<u8>, ProtoError>
where
    R: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_BINARY_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: len,
            max: MAX_BINARY_FRAME_BYTES,
        });
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_is_symmetric_and_six_digits() {
        let a = sha256_hex(b"cert-a");
        let b = sha256_hex(b"cert-b");
        let code_ab = derive_pairing_code(&a, &b);
        let code_ba = derive_pairing_code(&b, &a);
        assert_eq!(code_ab, code_ba);
        assert_eq!(code_ab.len(), 6);
        assert!(code_ab.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn peer_summary_backwards_compat_and_update_header_roundtrip() {
        // Older peers omit app_version and build_fingerprint.
        let legacy_json = r#"{
            "device_id": "00000000-0000-0000-0000-000000000001",
            "display_name": "LEGACY-PC",
            "os": "windows",
            "protocol_version": 1,
            "control_port": 45821,
            "data_port": 45822,
            "cert_fingerprint": "abcd"
        }"#;
        let peer: PeerSummary = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(peer.display_name, "LEGACY-PC");
        assert!(peer.app_version.is_empty());
        assert!(peer.build_fingerprint.is_empty());

        let hdr = DataStreamHeader::PushPeerUpdate {
            sender_device_id: Uuid::new_v4(),
            auth_token: "secret".into(),
            app_version: "0.1.0".into(),
            build_fingerprint: "96504879ec44".into(),
            daemon_size: 1234,
            daemon_sha256: "aa".repeat(32),
            desktop_size: 5678,
            desktop_sha256: "bb".repeat(32),
            dry_run: true,
        };
        let enc = serde_json::to_string(&hdr).unwrap();
        let dec: DataStreamHeader = serde_json::from_str(&enc).unwrap();
        match dec {
            DataStreamHeader::PushPeerUpdate {
                build_fingerprint,
                dry_run,
                ..
            } => {
                assert_eq!(build_fingerprint, "96504879ec44");
                assert!(dry_run);
            }
            other => panic!("unexpected header: {other:?}"),
        }
    }

    #[test]
    fn audio_frame_roundtrip() {
        let pcm = vec![0i16, 1200, -1200, 32767, -32768, 42];
        let encoded = encode_audio_frame(77, &pcm);
        assert_eq!(&encoded[0..4], b"LDA1");
        let (seq, decoded) = decode_audio_frame(&encoded).unwrap();
        assert_eq!(seq, 77);
        assert_eq!(decoded, pcm);
    }

    #[tokio::test]
    async fn json_frame_roundtrip() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let msg = ControlMessage::Ping { seq: 42 };
        write_json_frame(&mut client, &msg).await.unwrap();
        let decoded: ControlMessage = read_json_frame(&mut server).await.unwrap();
        match decoded {
            ControlMessage::Ping { seq } => assert_eq!(seq, 42),
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[tokio::test]
    async fn binary_frame_and_display_input_roundtrip() {
        let (mut client, mut server) = tokio::io::duplex(8192);
        let payload = vec![0x4C, 0x44, 0x44, 0x31, 9, 8, 7, 6];
        write_binary_frame(&mut client, &payload).await.unwrap();
        let got = read_binary_frame(&mut server).await.unwrap();
        assert_eq!(got, payload);

        let ev = DisplayInputEvent::MouseButton {
            nx: 0.42,
            ny: 0.75,
            button: 0,
            pressed: true,
        };
        write_json_frame(&mut client, &ev).await.unwrap();
        let decoded: DisplayInputEvent = read_json_frame(&mut server).await.unwrap();
        match decoded {
            DisplayInputEvent::MouseButton {
                nx,
                ny,
                button,
                pressed,
            } => {
                assert!((nx - 0.42).abs() < 1e-6);
                assert!((ny - 0.75).abs() < 1e-6);
                assert_eq!(button, 0);
                assert!(pressed);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
