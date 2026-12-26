//! Pure-Rust Windows KVM engine (Phase 2).
//! All low-level keyboard/mouse capture, bidirectional edge crossing, injection,
//! and text+image clipboard sync stay strictly inside `linkdesk-daemon`.

use std::borrow::Cow;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use image::{ColorType, ImageEncoder};
use linkdesk_proto::KvmFrame;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{debug, info};
#[cfg(not(windows))]
use tracing::warn;
use uuid::Uuid;

/// Maximum raw RGBA clipboard buffer size we will encode & sync (40 MiB, covers 4K screenshots).
const MAX_CLIPBOARD_RGBA_BYTES: usize = 40 * 1024 * 1024;
/// Grace period after entering client screen before pushing back over the entry edge returns control.
const EDGE_RETURN_GRACE_MS: u64 = 180;
/// Cooldown on host after returning from client before re-crossing is allowed.
const HOST_REENTRY_COOLDOWN_MS: u64 = 200;

#[derive(Debug, Error)]
pub enum KvmError {
    #[error("KVM platform backend error: {0}")]
    Platform(String),
    #[error("KVM capture is already running")]
    AlreadyRunning,
    #[error("clipboard error: {0}")]
    Clipboard(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl ScreenEdge {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s {
            "left" => Self::Left,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            _ => Self::Right,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KvmConfig {
    pub enabled: bool,
    pub peer_edge: ScreenEdge,
    pub target_peer_id: Option<Uuid>,
    pub release_modifiers_on_disconnect: bool,
    pub sync_clipboard_text: bool,
    #[serde(default = "default_true")]
    pub sync_clipboard_images: bool,
    /// Corner deadzone in pixels to avoid accidental edge-crossing when aiming at window Close/Start buttons.
    #[serde(default = "default_corner_deadzone")]
    pub corner_deadzone_px: u16,
    /// Optional dwell delay in milliseconds before crossing screen edge (0 = instant).
    #[serde(default)]
    pub switch_delay_ms: u16,
    /// Automatically attempt reconnection if the peer restarts or Ethernet briefly disconnects.
    #[serde(default = "default_true")]
    pub auto_reconnect: bool,
}

fn default_true() -> bool {
    true
}

fn default_corner_deadzone() -> u16 {
    48
}

impl Default for KvmConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            peer_edge: ScreenEdge::Right,
            target_peer_id: None,
            release_modifiers_on_disconnect: true,
            sync_clipboard_text: true,
            sync_clipboard_images: true,
            corner_deadzone_px: default_corner_deadzone(),
            switch_delay_ms: 0,
            auto_reconnect: true,
        }
    }
}

/// Detected third-party cross-screen or virtual display utility that may compete for global mouse hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictingApp {
    pub display_name: String,
    pub process_names: Vec<String>,
    pub pids: Vec<u32>,
    pub reason: String,
}

/// Pure geometry guard: returns true if `(x, y)` sits within `deadzone_px` of either end
/// of the active crossing edge (e.g. top-right window Close button or bottom-right taskbar corner).
pub fn is_in_corner_deadzone(
    edge: ScreenEdge,
    x: i32,
    y: i32,
    bounds: (i32, i32, i32, i32),
    deadzone_px: i32,
) -> bool {
    if deadzone_px <= 0 {
        return false;
    }
    let (min_x, min_y, max_x, max_y) = bounds;
    match edge {
        ScreenEdge::Left | ScreenEdge::Right => {
            y < min_y + deadzone_px || y > max_y - deadzone_px
        }
        ScreenEdge::Top | ScreenEdge::Bottom => {
            x < min_x + deadzone_px || x > max_x - deadzone_px
        }
    }
}

/// Parse Windows `tasklist /FO CSV /NH` output and identify competing cross-screen KVM apps.
/// Read-only inspection — never terminates any third-party process.
pub fn parse_tasklist_conflicts(csv_output: &str) -> Vec<ConflictingApp> {
    use std::collections::BTreeMap;

    let known: &[(&str, &str, &str)] = &[
        (
            "deskflow",
            "Deskflow",
            "注册了全局鼠标钩子，可能与 LinkDesk 跨屏或拖拽窗口到扩展副屏冲突",
        ),
        (
            "mousewithoutborders",
            "Mouse Without Borders",
            "注册了全局鼠标边缘钩子，可能会拦截跨屏鼠标与窗口拖拽",
        ),
        (
            "synergy",
            "Synergy",
            "注册了全局键鼠跨屏钩子，可能与 LinkDesk KVM 冲突",
        ),
        (
            "barrier",
            "Barrier",
            "注册了全局键鼠跨屏钩子，可能与 LinkDesk KVM 冲突",
        ),
        (
            "input-leap",
            "Input Leap",
            "注册了全局键鼠跨屏钩子，可能与 LinkDesk KVM 冲突",
        ),
        (
            "spacedeskservice",
            "spacedesk",
            "虚拟显示器服务可能与 LinkDesk 扩展副屏驱动存在冲突",
        ),
    ];

    let mut grouped: BTreeMap<&'static str, (Vec<String>, Vec<u32>, &'static str)> =
        BTreeMap::new();

    for line in csv_output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // CSV format: "ImageName.exe","1234","Console","1","12,345 K"
        let mut fields = trimmed.split("\",\"");
        let Some(raw_name) = fields.next() else {
            continue;
        };
        let Some(raw_pid) = fields.next() else {
            continue;
        };
        let proc_name = raw_name.trim_matches('"');
        let pid = raw_pid.trim_matches('"').parse::<u32>().unwrap_or(0);
        let lower = proc_name.to_ascii_lowercase();

        for &(needle, display_name, reason) in known {
            if lower.contains(needle) {
                let entry = grouped
                    .entry(display_name)
                    .or_insert_with(|| (Vec::new(), Vec::new(), reason));
                if !entry.0.iter().any(|p| p.eq_ignore_ascii_case(proc_name)) {
                    entry.0.push(proc_name.to_string());
                }
                if pid > 0 {
                    entry.1.push(pid);
                }
                break;
            }
        }
    }

    grouped
        .into_iter()
        .map(|(display_name, (process_names, pids, reason))| ConflictingApp {
            display_name: display_name.to_string(),
            process_names,
            pids,
            reason: reason.to_string(),
        })
        .collect()
}

/// Detect running third-party cross-screen software on Windows (read-only).
#[cfg(windows)]
pub fn detect_conflicting_kvm_apps() -> Vec<ConflictingApp> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let Ok(out) = Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    parse_tasklist_conflicts(&text)
}

#[cfg(not(windows))]
pub fn detect_conflicting_kvm_apps() -> Vec<ConflictingApp> {
    Vec::new()
}

/// Status snapshot surfaced to the Tauri UI without touching the input hot path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KvmStatus {
    pub available: bool,
    pub active: bool,
    pub capturing_remote: bool,
    #[serde(default)]
    pub cursor_locked: bool,
    pub connected_peer_id: Option<Uuid>,
    pub active_target: Option<String>,
    pub escape_hotkey: String,
    pub last_error: Option<String>,
    pub phase_note: String,
}

impl Default for KvmStatus {
    fn default() -> Self {
        Self {
            available: cfg!(windows),
            active: false,
            capturing_remote: false,
            cursor_locked: false,
            connected_peer_id: None,
            active_target: None,
            escape_hotkey: "Ctrl+Alt+Shift+Q".into(),
            last_error: None,
            phase_note: "纯 Rust 钩子/SendInput，支持双边自动滑回、光标锁定(Ctrl+Alt+Shift+L)与剪贴板图文同步".into(),
        }
    }
}

/// Tracks client-side screen entry edge so pushing back across that edge seamlessly returns
/// cursor control to the host without installing a second Windows hook on the client PC.
#[derive(Debug, Default)]
pub struct ClientEdgeTracker {
    entry_edge: Option<ScreenEdge>,
    entered_at: Option<Instant>,
}

impl ClientEdgeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_enter(&mut self, edge: ScreenEdge) {
        self.entry_edge = Some(edge);
        self.entered_at = Some(Instant::now());
    }

    pub fn clear(&mut self) {
        self.entry_edge = None;
        self.entered_at = None;
    }

    /// Pure geometry helper checking whether relative movement `(dx, dy)` at cursor `(x, y)`
    /// inside virtual screen bounds `(min_x, min_y, max_x, max_y)` should return control to host.
    pub fn check_return_edge(
        &mut self,
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
        bounds: (i32, i32, i32, i32),
        now: Instant,
    ) -> Option<f32> {
        let edge = self.entry_edge?;
        if let Some(entered) = self.entered_at {
            if now.duration_since(entered) < Duration::from_millis(EDGE_RETURN_GRACE_MS) {
                return None;
            }
        }
        let (min_x, min_y, max_x, max_y) = bounds;
        let crossed = match edge {
            ScreenEdge::Left => x <= min_x + 1 && dx < 0,
            ScreenEdge::Right => x >= max_x - 1 && dx > 0,
            ScreenEdge::Top => y <= min_y + 1 && dy < 0,
            ScreenEdge::Bottom => y >= max_y - 1 && dy > 0,
        };
        if !crossed {
            return None;
        }
        let norm = match edge {
            ScreenEdge::Left | ScreenEdge::Right => {
                (y - min_y) as f32 / (max_y - min_y).max(1) as f32
            }
            ScreenEdge::Top | ScreenEdge::Bottom => {
                (x - min_x) as f32 / (max_x - min_x).max(1) as f32
            }
        }
        .clamp(0.0, 1.0);
        self.clear();
        Some(norm)
    }
}

pub fn hash_clipboard_text(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"TXT:");
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn hash_clipboard_rgba(width: usize, height: usize, bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"IMG:");
    hasher.update((width as u32).to_be_bytes());
    hasher.update((height as u32).to_be_bytes());
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn encode_rgba_to_png_base64(width: u32, height: u32, rgba: &[u8]) -> Result<String, KvmError> {
    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
    encoder
        .write_image(rgba, width, height, ColorType::Rgba8.into())
        .map_err(|e| KvmError::Clipboard(format!("PNG encode failed: {e}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&png_bytes))
}

pub fn decode_png_base64_to_rgba(png_base64: &str) -> Result<(usize, usize, Vec<u8>), KvmError> {
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(png_base64)
        .map_err(|e| KvmError::Clipboard(format!("base64 decode failed: {e}")))?;
    let img = image::load(Cursor::new(png_bytes), image::ImageFormat::Png)
        .map_err(|e| KvmError::Clipboard(format!("PNG decode failed: {e}")))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Ok((w as usize, h as usize, img.into_raw()))
}

/// Shared clipboard anti-loop tracker handling both text and image payloads independently.
#[derive(Debug, Default)]
pub struct ClipboardGuard {
    last_text_hash: Mutex<Option<String>>,
    last_image_hash: Mutex<Option<String>>,
}

impl ClipboardGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_text_if_new(&self, hash: &str) -> bool {
        let mut guard = self.last_text_hash.lock().unwrap();
        if guard.as_deref() == Some(hash) {
            return false;
        }
        *guard = Some(hash.to_string());
        true
    }

    pub fn mark_image_if_new(&self, hash: &str) -> bool {
        let mut guard = self.last_image_hash.lock().unwrap();
        if guard.as_deref() == Some(hash) {
            return false;
        }
        *guard = Some(hash.to_string());
        true
    }

    pub fn set_text_from_remote(&self, text: &str, hash: &str) -> Result<(), KvmError> {
        {
            let mut guard = self.last_text_hash.lock().unwrap();
            *guard = Some(hash.to_string());
        }
        let mut cb = arboard::Clipboard::new().map_err(|e| KvmError::Clipboard(e.to_string()))?;
        cb.set_text(text.to_string())
            .map_err(|e| KvmError::Clipboard(e.to_string()))?;
        Ok(())
    }

    pub fn set_image_from_remote(&self, png_base64: &str, hash: &str) -> Result<(), KvmError> {
        let (width, height, rgba) = decode_png_base64_to_rgba(png_base64)?;
        let actual_hash = hash_clipboard_rgba(width, height, &rgba);
        {
            let mut guard = self.last_image_hash.lock().unwrap();
            *guard = Some(actual_hash);
            let _ = hash;
        }
        let mut cb = arboard::Clipboard::new().map_err(|e| KvmError::Clipboard(e.to_string()))?;
        cb.set_image(arboard::ImageData {
            width,
            height,
            bytes: Cow::Owned(rgba),
        })
        .map_err(|e| KvmError::Clipboard(e.to_string()))?;
        Ok(())
    }
}

enum ClipboardSample {
    Text(String),
    Image {
        width: usize,
        height: usize,
        bytes: Vec<u8>,
    },
    None,
}

/// Spawns a background clipboard watcher pushing new text and/or screenshot images to `tx`.
pub fn spawn_clipboard_watcher(
    tx: mpsc::UnboundedSender<KvmFrame>,
    guard: Arc<ClipboardGuard>,
    running: Arc<AtomicBool>,
    sync_text: bool,
    sync_images: bool,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if !sync_text && !sync_images {
            return;
        }
        let mut ticker = tokio::time::interval(Duration::from_millis(450));
        loop {
            ticker.tick().await;
            if !running.load(Ordering::Relaxed) {
                break;
            }
            let sample = tokio::task::spawn_blocking(move || {
                let Ok(mut cb) = arboard::Clipboard::new() else {
                    return ClipboardSample::None;
                };
                if sync_text {
                    if let Ok(t) = cb.get_text() {
                        if !t.is_empty() && t.len() <= 2 * 1024 * 1024 {
                            return ClipboardSample::Text(t);
                        }
                    }
                }
                if sync_images {
                    if let Ok(img) = cb.get_image() {
                        if img.width > 0
                            && img.height > 0
                            && img.bytes.len() <= MAX_CLIPBOARD_RGBA_BYTES
                        {
                            return ClipboardSample::Image {
                                width: img.width,
                                height: img.height,
                                bytes: img.bytes.into_owned(),
                            };
                        }
                    }
                }
                ClipboardSample::None
            })
            .await
            .unwrap_or(ClipboardSample::None);

            match sample {
                ClipboardSample::Text(text) => {
                    let hash = hash_clipboard_text(&text);
                    if guard.mark_text_if_new(&hash)
                        && tx.send(KvmFrame::ClipboardText { text, hash }).is_err()
                    {
                        break;
                    }
                }
                ClipboardSample::Image {
                    width,
                    height,
                    bytes,
                } => {
                    let hash = hash_clipboard_rgba(width, height, &bytes);
                    if guard.mark_image_if_new(&hash) {
                        let enc = tokio::task::spawn_blocking(move || {
                            encode_rgba_to_png_base64(width as u32, height as u32, &bytes)
                        })
                        .await;
                        if let Ok(Ok(png_base64)) = enc {
                            let frame = KvmFrame::ClipboardImage {
                                width: width as u32,
                                height: height as u32,
                                png_base64,
                                hash,
                            };
                            if tx.send(frame).is_err() {
                                break;
                            }
                        }
                    }
                }
                ClipboardSample::None => {}
            }
        }
    })
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
        MOUSEEVENTF_XUP, MOUSEINPUT, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
        VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
        PostThreadMessageW, SetCursorPos, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLMHF_INJECTED, LLKHF_EXTENDED, LLKHF_INJECTED,
        MSLLHOOKSTRUCT, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
        WM_XBUTTONUP,
    };

    const XBUTTON1: u32 = 0x0001;
    const XBUTTON2: u32 = 0x0002;
    const VK_L: u16 = 0x4C;
    const VK_Q: u16 = 0x51;

    type CaptureCallback = Arc<dyn Fn(bool) + Send + Sync>;

    struct HookState {
        capturing: AtomicBool,
        cursor_locked: AtomicBool,
        anchor_x: Mutex<i32>,
        anchor_y: Mutex<i32>,
        reentry_cooldown_until: Mutex<Option<Instant>>,
        edge_hover_since: Mutex<Option<Instant>>,
        ctrl_down: AtomicBool,
        alt_down: AtomicBool,
        shift_down: AtomicBool,
        tx: Mutex<Option<mpsc::UnboundedSender<KvmFrame>>>,
        on_capture_change: Mutex<Option<CaptureCallback>>,
    }

    static HOOK_STATE: OnceLock<HookState> = OnceLock::new();
    static HOOK_THREAD_ID: Mutex<Option<u32>> = Mutex::new(None);
    static EDGE_SLOT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
    static DEADZONE_PX: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(48);
    static SWITCH_DELAY_MS: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

    fn state() -> &'static HookState {
        HOOK_STATE.get_or_init(|| HookState {
            capturing: AtomicBool::new(false),
            cursor_locked: AtomicBool::new(false),
            anchor_x: Mutex::new(0),
            anchor_y: Mutex::new(0),
            reentry_cooldown_until: Mutex::new(None),
            edge_hover_since: Mutex::new(None),
            ctrl_down: AtomicBool::new(false),
            alt_down: AtomicBool::new(false),
            shift_down: AtomicBool::new(false),
            tx: Mutex::new(None),
            on_capture_change: Mutex::new(None),
        })
    }

    fn edge_to_u8(edge: ScreenEdge) -> u8 {
        match edge {
            ScreenEdge::Left => 0,
            ScreenEdge::Right => 1,
            ScreenEdge::Top => 2,
            ScreenEdge::Bottom => 3,
        }
    }

    fn current_edge() -> ScreenEdge {
        match EDGE_SLOT.load(Ordering::Relaxed) {
            0 => ScreenEdge::Left,
            2 => ScreenEdge::Top,
            3 => ScreenEdge::Bottom,
            _ => ScreenEdge::Right,
        }
    }

    fn emit(frame: KvmFrame) {
        if let Some(tx) = state().tx.lock().unwrap().as_ref() {
            let _ = tx.send(frame);
        }
    }

    fn set_capturing(val: bool) {
        let prev = state().capturing.swap(val, Ordering::SeqCst);
        if prev != val {
            if let Some(cb) = state().on_capture_change.lock().unwrap().as_ref() {
                cb(val);
            }
        }
    }

    fn virtual_screen() -> (i32, i32, i32, i32) {
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
            (x, y, x + w - 1, y + h - 1)
        }
    }

    fn cursor_pos() -> Option<(i32, i32)> {
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) != 0 {
                Some((pt.x, pt.y))
            } else {
                None
            }
        }
    }

    unsafe extern "system" fn mouse_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        if (info.flags & LLMHF_INJECTED) != 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let st = state();
        let msg = wparam as u32;
        if !st.capturing.load(Ordering::Relaxed) {
            if msg == WM_MOUSEMOVE {
                if st.cursor_locked.load(Ordering::Relaxed) {
                    return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
                }
                if let Some(until) = *st.reentry_cooldown_until.lock().unwrap() {
                    if Instant::now() < until {
                        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
                    }
                }
                let (min_x, min_y, max_x, max_y) = virtual_screen();
                let edge = current_edge();
                let hit = match edge {
                    ScreenEdge::Right => info.pt.x >= max_x,
                    ScreenEdge::Left => info.pt.x <= min_x,
                    ScreenEdge::Top => info.pt.y <= min_y,
                    ScreenEdge::Bottom => info.pt.y >= max_y,
                };
                let deadzone = DEADZONE_PX.load(Ordering::Relaxed) as i32;
                let in_deadzone = hit
                    && is_in_corner_deadzone(
                        edge,
                        info.pt.x,
                        info.pt.y,
                        (min_x, min_y, max_x, max_y),
                        deadzone,
                    );
                if hit && !in_deadzone {
                    let delay_ms = SWITCH_DELAY_MS.load(Ordering::Relaxed) as u64;
                    if delay_ms > 0 {
                        let mut hover = st.edge_hover_since.lock().unwrap();
                        let now = Instant::now();
                        match *hover {
                            None => {
                                *hover = Some(now);
                                return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
                            }
                            Some(since) if now.duration_since(since) < Duration::from_millis(delay_ms) => {
                                return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
                            }
                            Some(_) => {
                                *hover = None;
                            }
                        }
                    }
                    let norm = match edge {
                        ScreenEdge::Left | ScreenEdge::Right => {
                            (info.pt.y - min_y) as f32 / (max_y - min_y).max(1) as f32
                        }
                        ScreenEdge::Top | ScreenEdge::Bottom => {
                            (info.pt.x - min_x) as f32 / (max_x - min_x).max(1) as f32
                        }
                    }
                    .clamp(0.0, 1.0);
                    let cx = (min_x + max_x) / 2;
                    let cy = (min_y + max_y) / 2;
                    *st.anchor_x.lock().unwrap() = cx;
                    *st.anchor_y.lock().unwrap() = cy;
                    SetCursorPos(cx, cy);
                    set_capturing(true);
                    emit(KvmFrame::Enter {
                        entry_edge: edge.opposite().as_str().to_string(),
                        normalized_pos: norm,
                    });
                    return 1;
                } else {
                    *st.edge_hover_since.lock().unwrap() = None;
                }
            }
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        match msg {
            WM_MOUSEMOVE => {
                let ax = *st.anchor_x.lock().unwrap();
                let ay = *st.anchor_y.lock().unwrap();
                let dx = info.pt.x - ax;
                let dy = info.pt.y - ay;
                if dx != 0 || dy != 0 {
                    emit(KvmFrame::MouseMoveRelative { dx, dy });
                    SetCursorPos(ax, ay);
                }
            }
            WM_LBUTTONDOWN => emit(KvmFrame::MouseButton { button: 0, pressed: true }),
            WM_LBUTTONUP => emit(KvmFrame::MouseButton { button: 0, pressed: false }),
            WM_RBUTTONDOWN => emit(KvmFrame::MouseButton { button: 1, pressed: true }),
            WM_RBUTTONUP => emit(KvmFrame::MouseButton { button: 1, pressed: false }),
            WM_MBUTTONDOWN => emit(KvmFrame::MouseButton { button: 2, pressed: true }),
            WM_MBUTTONUP => emit(KvmFrame::MouseButton { button: 2, pressed: false }),
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let xbtn = (info.mouseData >> 16) & 0xffff;
                let button = if xbtn == XBUTTON2 { 4 } else { 3 };
                emit(KvmFrame::MouseButton {
                    button,
                    pressed: msg == WM_XBUTTONDOWN,
                });
            }
            WM_MOUSEWHEEL => {
                let delta = ((info.mouseData >> 16) as i16) as i32;
                emit(KvmFrame::MouseWheel { dx: 0, dy: delta });
            }
            WM_MOUSEHWHEEL => {
                let delta = ((info.mouseData >> 16) as i16) as i32;
                emit(KvmFrame::MouseWheel { dx: delta, dy: 0 });
            }
            _ => {}
        }
        1
    }

    unsafe extern "system" fn keyboard_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        if (info.flags & LLKHF_INJECTED) != 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let msg = wparam as u32;
        let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let released = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if !pressed && !released {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let st = state();
        let vk = info.vkCode as u16;
        match vk {
            x if x == VK_CONTROL || x == VK_LCONTROL || x == VK_RCONTROL => {
                st.ctrl_down.store(pressed, Ordering::Relaxed);
            }
            x if x == VK_MENU || x == VK_LMENU || x == VK_RMENU => {
                st.alt_down.store(pressed, Ordering::Relaxed);
            }
            x if x == VK_SHIFT || x == VK_LSHIFT || x == VK_RSHIFT => {
                st.shift_down.store(pressed, Ordering::Relaxed);
            }
            _ => {}
        }

        // Toggle cursor lock to current screen: Ctrl+Alt+Shift+L
        if pressed
            && vk == VK_L
            && st.ctrl_down.load(Ordering::Relaxed)
            && st.alt_down.load(Ordering::Relaxed)
            && st.shift_down.load(Ordering::Relaxed)
        {
            let next_locked = !st.cursor_locked.load(Ordering::Relaxed);
            st.cursor_locked.store(next_locked, Ordering::SeqCst);
            info!(locked = next_locked, "KVM cursor lock toggled via hotkey");
            if next_locked && st.capturing.load(Ordering::Relaxed) {
                emit(KvmFrame::ReleaseAllModifiers);
                emit(KvmFrame::Leave {
                    normalized_pos: None,
                });
                release_capture_at(None);
            }
            return 1;
        }

        if !st.capturing.load(Ordering::Relaxed) {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        // Emergency escape hotkey: Ctrl+Alt+Shift+Q always returns control to host immediately.
        if pressed
            && vk == VK_Q
            && st.ctrl_down.load(Ordering::Relaxed)
            && st.alt_down.load(Ordering::Relaxed)
            && st.shift_down.load(Ordering::Relaxed)
        {
            info!("KVM emergency escape hotkey pressed");
            emit(KvmFrame::ReleaseAllModifiers);
            emit(KvmFrame::Leave {
                normalized_pos: None,
            });
            release_capture_at(None);
            return 1;
        }

        emit(KvmFrame::Key {
            vk_code: vk,
            scan_code: info.scanCode as u16,
            extended: (info.flags & LLKHF_EXTENDED) != 0,
            pressed,
        });
        1
    }

    pub fn start_capture(
        edge: ScreenEdge,
        corner_deadzone_px: u16,
        switch_delay_ms: u16,
        tx: mpsc::UnboundedSender<KvmFrame>,
        on_capture_change: Arc<dyn Fn(bool) + Send + Sync>,
    ) -> Result<(), KvmError> {
        let mut tid_guard = HOOK_THREAD_ID.lock().unwrap();
        if tid_guard.is_some() {
            return Err(KvmError::AlreadyRunning);
        }
        let st = state();
        *st.tx.lock().unwrap() = Some(tx);
        *st.on_capture_change.lock().unwrap() = Some(on_capture_change);
        *st.reentry_cooldown_until.lock().unwrap() = None;
        *st.edge_hover_since.lock().unwrap() = None;
        st.capturing.store(false, Ordering::SeqCst);
        st.cursor_locked.store(false, Ordering::SeqCst);
        EDGE_SLOT.store(edge_to_u8(edge), Ordering::SeqCst);
        DEADZONE_PX.store(corner_deadzone_px, Ordering::SeqCst);
        SWITCH_DELAY_MS.store(switch_delay_ms, Ordering::SeqCst);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, KvmError>>();
        std::thread::Builder::new()
            .name("linkdesk-kvm-hook".into())
            .spawn(move || unsafe {
                let mouse =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), std::ptr::null_mut(), 0);
                let kbd = SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(keyboard_hook_proc),
                    std::ptr::null_mut(),
                    0,
                );
                if mouse.is_null() || kbd.is_null() {
                    if !mouse.is_null() {
                        UnhookWindowsHookEx(mouse);
                    }
                    if !kbd.is_null() {
                        UnhookWindowsHookEx(kbd);
                    }
                    let _ =
                        ready_tx.send(Err(KvmError::Platform("SetWindowsHookExW failed".into())));
                    return;
                }
                let tid = GetCurrentThreadId();
                let _ = ready_tx.send(Ok(tid));
                info!(tid, "Windows LL mouse/keyboard hooks installed");

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                UnhookWindowsHookEx(mouse);
                UnhookWindowsHookEx(kbd);
                set_capturing(false);
                info!("Windows LL mouse/keyboard hooks removed");
            })
            .map_err(|e| KvmError::Platform(e.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(tid)) => {
                *tid_guard = Some(tid);
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(KvmError::Platform("hook thread exited unexpectedly".into())),
        }
    }

    /// Return control to the host and position the cursor just inside the crossing edge at
    /// `normalized_pos` (0.0..=1.0) with a brief anti-bounce cooldown.
    pub fn release_capture_at(normalized_pos: Option<f32>) {
        *state().reentry_cooldown_until.lock().unwrap() =
            Some(Instant::now() + Duration::from_millis(HOST_REENTRY_COOLDOWN_MS));
        set_capturing(false);

        if let Some(p) = normalized_pos {
            let p = p.clamp(0.0, 1.0);
            let (min_x, min_y, max_x, max_y) = virtual_screen();
            let (x, y) = match current_edge() {
                ScreenEdge::Right => (max_x - 10, min_y + ((max_y - min_y) as f32 * p) as i32),
                ScreenEdge::Left => (min_x + 10, min_y + ((max_y - min_y) as f32 * p) as i32),
                ScreenEdge::Top => (min_x + ((max_x - min_x) as f32 * p) as i32, min_y + 10),
                ScreenEdge::Bottom => (min_x + ((max_x - min_x) as f32 * p) as i32, max_y - 10),
            };
            unsafe {
                SetCursorPos(x, y);
            }
        }
    }

    pub fn set_cursor_locked(locked: bool) {
        let st = state();
        st.cursor_locked.store(locked, Ordering::SeqCst);
        if locked && st.capturing.load(Ordering::Relaxed) {
            emit(KvmFrame::ReleaseAllModifiers);
            emit(KvmFrame::Leave {
                normalized_pos: None,
            });
            release_capture_at(None);
        }
    }

    pub fn is_cursor_locked() -> bool {
        state().cursor_locked.load(Ordering::Relaxed)
    }

    pub fn stop_capture() {
        set_capturing(false);
        state().cursor_locked.store(false, Ordering::SeqCst);
        if let Some(tid) = HOOK_THREAD_ID.lock().unwrap().take() {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        *state().tx.lock().unwrap() = None;
        *state().on_capture_change.lock().unwrap() = None;
    }

    /// Applies a remote KVM frame on the client PC and returns `Some(KvmFrame::Leave { .. })`
    /// if the user pushed the cursor back over the entry edge to return to the host PC.
    pub fn apply_frame(frame: &KvmFrame, tracker: &mut ClientEdgeTracker) -> Option<KvmFrame> {
        unsafe {
            match frame {
                KvmFrame::Enter {
                    entry_edge,
                    normalized_pos,
                } => {
                    let edge = ScreenEdge::from_name(entry_edge);
                    let (min_x, min_y, max_x, max_y) = virtual_screen();
                    let p = normalized_pos.clamp(0.0, 1.0);
                    let (x, y) = match edge {
                        ScreenEdge::Left => (min_x + 8, min_y + ((max_y - min_y) as f32 * p) as i32),
                        ScreenEdge::Right => (max_x - 8, min_y + ((max_y - min_y) as f32 * p) as i32),
                        ScreenEdge::Top => (min_x + ((max_x - min_x) as f32 * p) as i32, min_y + 8),
                        ScreenEdge::Bottom => (min_x + ((max_x - min_x) as f32 * p) as i32, max_y - 8),
                    };
                    SetCursorPos(x, y);
                    tracker.on_enter(edge);
                    None
                }
                KvmFrame::MouseMoveRelative { dx, dy } => {
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: *dx,
                                dy: *dy,
                                mouseData: 0,
                                dwFlags: MOUSEEVENTF_MOVE,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, size_of::<INPUT>() as i32);

                    if let Some((x, y)) = cursor_pos() {
                        if let Some(norm) = tracker.check_return_edge(
                            x,
                            y,
                            *dx,
                            *dy,
                            virtual_screen(),
                            Instant::now(),
                        ) {
                            release_all_modifiers_raw();
                            return Some(KvmFrame::Leave {
                                normalized_pos: Some(norm),
                            });
                        }
                    }
                    None
                }
                KvmFrame::MouseButton { button, pressed } => {
                    let (dw_flags, mouse_data) = match (*button, *pressed) {
                        (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                        (0, false) => (MOUSEEVENTF_LEFTUP, 0),
                        (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                        (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
                        (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                        (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                        (3, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
                        (3, false) => (MOUSEEVENTF_XUP, XBUTTON1),
                        (4, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
                        (4, false) => (MOUSEEVENTF_XUP, XBUTTON2),
                        _ => return None,
                    };
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: mouse_data,
                                dwFlags: dw_flags,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, size_of::<INPUT>() as i32);
                    None
                }
                KvmFrame::MouseWheel { dx, dy } => {
                    if *dy != 0 {
                        let input = INPUT {
                            r#type: INPUT_MOUSE,
                            Anonymous: INPUT_0 {
                                mi: MOUSEINPUT {
                                    dx: 0,
                                    dy: 0,
                                    mouseData: *dy as u32,
                                    dwFlags: MOUSEEVENTF_WHEEL,
                                    time: 0,
                                    dwExtraInfo: 0,
                                },
                            },
                        };
                        SendInput(1, &input, size_of::<INPUT>() as i32);
                    }
                    if *dx != 0 {
                        let input = INPUT {
                            r#type: INPUT_MOUSE,
                            Anonymous: INPUT_0 {
                                mi: MOUSEINPUT {
                                    dx: 0,
                                    dy: 0,
                                    mouseData: *dx as u32,
                                    dwFlags: MOUSEEVENTF_HWHEEL,
                                    time: 0,
                                    dwExtraInfo: 0,
                                },
                            },
                        };
                        SendInput(1, &input, size_of::<INPUT>() as i32);
                    }
                    None
                }
                KvmFrame::Key {
                    vk_code,
                    scan_code,
                    extended,
                    pressed,
                } => {
                    let mut flags = 0u32;
                    if *scan_code != 0 {
                        flags |= KEYEVENTF_SCANCODE;
                    }
                    if *extended {
                        flags |= KEYEVENTF_EXTENDEDKEY;
                    }
                    if !*pressed {
                        flags |= KEYEVENTF_KEYUP;
                    }
                    let input = INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: if *scan_code != 0 { 0 } else { *vk_code },
                                wScan: *scan_code,
                                dwFlags: flags,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, size_of::<INPUT>() as i32);
                    None
                }
                KvmFrame::ReleaseAllModifiers => {
                    release_all_modifiers_raw();
                    None
                }
                KvmFrame::Leave { .. } => {
                    tracker.clear();
                    release_all_modifiers_raw();
                    None
                }
                _ => None,
            }
        }
    }

    unsafe fn release_all_modifiers_raw() {
        let mods = [
            VK_LCONTROL,
            VK_RCONTROL,
            VK_LSHIFT,
            VK_RSHIFT,
            VK_LMENU,
            VK_RMENU,
            VK_LWIN,
            VK_RWIN,
        ];
        let inputs: Vec<INPUT> = mods
            .into_iter()
            .map(|vk| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            })
            .collect();
        let sent = SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32);
        debug!(sent, "released all modifier keys");
    }
}

pub fn start_capture(
    edge: ScreenEdge,
    corner_deadzone_px: u16,
    switch_delay_ms: u16,
    tx: mpsc::UnboundedSender<KvmFrame>,
    on_capture_change: Arc<dyn Fn(bool) + Send + Sync>,
) -> Result<(), KvmError> {
    #[cfg(windows)]
    {
        win::start_capture(edge, corner_deadzone_px, switch_delay_ms, tx, on_capture_change)
    }
    #[cfg(not(windows))]
    {
        let _ = (edge, corner_deadzone_px, switch_delay_ms, tx, on_capture_change);
        Err(KvmError::Platform(
            "only Windows is supported currently".into(),
        ))
    }
}

pub fn release_capture_at(normalized_pos: Option<f32>) {
    #[cfg(windows)]
    win::release_capture_at(normalized_pos);
    #[cfg(not(windows))]
    {
        let _ = normalized_pos;
    }
}

pub fn stop_capture() {
    #[cfg(windows)]
    win::stop_capture();
}

pub fn set_cursor_locked(locked: bool) {
    #[cfg(windows)]
    win::set_cursor_locked(locked);
    #[cfg(not(windows))]
    {
        let _ = locked;
    }
}

pub fn is_cursor_locked() -> bool {
    #[cfg(windows)]
    {
        win::is_cursor_locked()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn apply_remote_frame(frame: &KvmFrame, tracker: &mut ClientEdgeTracker) -> Option<KvmFrame> {
    #[cfg(windows)]
    {
        win::apply_frame(frame, tracker)
    }
    #[cfg(not(windows))]
    {
        let _ = tracker;
        warn!(?frame, "ignoring KVM frame on non-Windows platform");
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_guard_tracks_text_and_image_independently() {
        let guard = ClipboardGuard::new();
        let t1 = hash_clipboard_text("hello linkdesk");
        let i1 = hash_clipboard_rgba(2, 2, &[255; 16]);
        assert!(guard.mark_text_if_new(&t1));
        assert!(!guard.mark_text_if_new(&t1));
        assert!(guard.mark_image_if_new(&i1));
        assert!(!guard.mark_image_if_new(&i1));
        assert!(!guard.mark_text_if_new(&t1));
    }

    #[test]
    fn png_base64_roundtrip_preserves_pixels() {
        let rgba: Vec<u8> = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 10, 20, 30, 128,
        ];
        let b64 = encode_rgba_to_png_base64(2, 2, &rgba).unwrap();
        let (w, h, decoded) = decode_png_base64_to_rgba(&b64).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, rgba);
    }

    #[test]
    fn client_edge_return_respects_grace_and_direction() {
        let mut tracker = ClientEdgeTracker::new();
        tracker.on_enter(ScreenEdge::Left);
        let bounds = (0, 0, 1919, 1079);
        let entered = tracker.entered_at.unwrap();

        // Still inside grace period -> must NOT return.
        assert_eq!(
            tracker.check_return_edge(0, 540, -5, 0, bounds, entered + Duration::from_millis(50)),
            None
        );

        let after_grace = entered + Duration::from_millis(EDGE_RETURN_GRACE_MS + 20);
        // Moving right (away from left edge) -> must NOT return.
        assert_eq!(
            tracker.check_return_edge(0, 540, 5, 0, bounds, after_grace),
            None
        );
        // Pushing left at left edge after grace -> returns normalized Y (~0.5).
        let norm = tracker
            .check_return_edge(0, 540, -4, 0, bounds, after_grace)
            .expect("should trigger return to host");
        assert!((norm - 0.5).abs() < 0.01);
        // Cleared after returning so duplicate frames don't re-trigger.
        assert_eq!(
            tracker.check_return_edge(0, 540, -4, 0, bounds, after_grace),
            None
        );
    }

    #[test]
    fn corner_deadzone_blocks_top_and_bottom_corners_only() {
        let bounds = (0, 0, 1919, 1079);
        // Top-right close button area (y=12) -> blocked by 48px deadzone
        assert!(is_in_corner_deadzone(ScreenEdge::Right, 1919, 12, bounds, 48));
        // Bottom-right taskbar corner (y=1060) -> blocked
        assert!(is_in_corner_deadzone(ScreenEdge::Right, 1919, 1060, bounds, 48));
        // Middle of right edge (y=500) -> allowed
        assert!(!is_in_corner_deadzone(ScreenEdge::Right, 1919, 500, bounds, 48));
        // Disabled deadzone -> always allowed
        assert!(!is_in_corner_deadzone(ScreenEdge::Right, 1919, 0, bounds, 0));
    }

    #[test]
    fn detects_deskflow_and_mouse_without_borders_from_tasklist() {
        let sample = r#""deskflow-core.exe","10348","Console","1","28,120 K"
"deskflow-daemon.exe","3684","Services","0","11,020 K"
"MouseWithoutBorders.exe","7500","Console","1","45,100 K"
"MouseWithoutBordersHelper.exe","8240","Console","1","9,012 K"
"linkdesk-daemon.exe","13992","Console","1","22,000 K""#;
        let found = parse_tasklist_conflicts(sample);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].display_name, "Deskflow");
        assert_eq!(found[0].pids, vec![10348, 3684]);
        assert_eq!(found[1].display_name, "Mouse Without Borders");
        assert_eq!(found[1].pids, vec![7500, 8240]);
    }
}
