//! Pure-Rust extended virtual display capture, dirty-tile LZ4 codec, reverse input injection,
//! and Windows display management helpers.

pub mod capture;
pub mod codec;
pub mod input;
pub mod monitors;
pub mod screen_ctrl;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use capture::MonitorCapturer;
pub use codec::{
    EncodedPacket, TileDecoder, TileEncoder, FRAME_MAGIC, VIDEO_FRAME_MAGIC,
};
pub use input::{
    inject_display_input, inject_gui_action, map_normalized_to_virtual_desktop,
    map_pixel_to_normalized, parse_vk_code,
};
pub use monitors::{
    apply_extend_topology, detect_virtual_driver, enable_dpi_awareness, find_best_matching_mode,
    list_display_modes, list_displays, position_monitor, set_monitor_resolution,
    toggle_virtual_driver, DisplayInfo, DisplayMode, MonitorSide, VirtualDriverStatus,
};
pub use screen_ctrl::{
    build_gamma_ramp, compute_channel_multipliers, eye_care_kelvin, ScreenControlManager,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayStreamMode {
    /// Dynamically uses 100% lossless LDD1 dirty tiles for text/office work and seamlessly switches
    /// to high-FPS LDJ1 video frames when large areas are in motion.
    #[default]
    Auto,
    /// Always 100% lossless LDD1 dirty tiles (pixel-perfect Word/PPT/code).
    LosslessText,
    /// High-FPS LDJ1 adaptive JPEG video stream (ideal for 60fps movies/video playback).
    SmoothVideo,
}

fn default_video_quality() -> u8 {
    78
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayConfig {
    /// Optional preferred peer for extended display streaming.
    pub target_peer_id: Option<Uuid>,
    /// Preferred monitor device name (e.g. `\\.\DISPLAY2`). None = auto-pick virtual/secondary monitor.
    pub monitor_id: Option<String>,
    /// Target capture frame rate (typically 30 or 60).
    #[serde(default = "default_fps")]
    pub fps: u8,
    /// Streaming codec strategy: `auto` (dynamic LDD1/LDJ1), `lossless_text` (LDD1), or `smooth_video` (LDJ1).
    #[serde(default)]
    pub stream_mode: DisplayStreamMode,
    /// JPEG quality (50..=95) used when emitting LDJ1 smooth video frames.
    #[serde(default = "default_video_quality")]
    pub video_quality: u8,
    /// Preferred physical side of the extended monitor relative to the primary display.
    #[serde(default)]
    pub side: MonitorSide,
    /// When acting as viewer (peer PC), automatically open fullscreen viewer on incoming stream.
    #[serde(default = "default_true")]
    pub auto_open_viewer: bool,
    /// Automatically match virtual display resolution to the peer's native screen resolution.
    #[serde(default = "default_true")]
    pub auto_match_resolution: bool,
    /// Allow the viewer PC to click, scroll, and type back into the streamed virtual monitor.
    #[serde(default = "default_true")]
    pub allow_reverse_input: bool,
    /// Automatically attempt reconnection if the Ethernet link hiccups during Extended Display.
    #[serde(default = "default_true")]
    pub auto_reconnect: bool,
}

fn default_fps() -> u8 {
    30
}

fn default_true() -> bool {
    true
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            target_peer_id: None,
            monitor_id: None,
            fps: default_fps(),
            stream_mode: DisplayStreamMode::Auto,
            video_quality: default_video_quality(),
            side: MonitorSide::Right,
            auto_open_viewer: true,
            auto_match_resolution: true,
            allow_reverse_input: true,
            auto_reconnect: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayRole {
    #[default]
    Idle,
    Host,
    Viewer,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DisplaySessionStatus {
    pub active: bool,
    pub role: DisplayRole,
    pub peer_id: Option<Uuid>,
    pub peer_name: Option<String>,
    pub monitor_id: Option<String>,
    pub width: u16,
    pub height: u16,
    pub target_fps: u8,
    pub actual_fps: f32,
    pub bandwidth_bps: u64,
    #[serde(default)]
    pub raw_bandwidth_bps: u64,
    #[serde(default)]
    pub dirty_tiles_per_sec: u32,
    #[serde(default)]
    pub frames_skipped_idle: u64,
    #[serde(default)]
    pub receiver_width: Option<u16>,
    #[serde(default)]
    pub receiver_height: Option<u16>,
    #[serde(default)]
    pub allow_reverse_input: bool,
    #[serde(default)]
    pub resolution_matched: bool,
    #[serde(default)]
    pub active_codec: String,
    pub last_error: Option<String>,
}
