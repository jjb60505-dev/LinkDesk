use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

static DAEMON_START_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConnection {
    pub ipc_addr: String,
    pub ipc_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutostartStatus {
    pub enabled: bool,
    pub silent_to_tray: bool,
    pub registered_command: Option<String>,
    pub current_exe: String,
    pub path_matches: bool,
}

#[derive(Debug, Deserialize)]
struct RuntimeFile {
    ipc_addr: String,
    ipc_token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct DesktopUiRuntime {
    pid: u32,
    wake_port: u16,
}

fn state_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("LINKDESK_STATE_DIR") {
        return PathBuf::from(custom);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LinkDesk")
}

fn desktop_ui_file() -> PathBuf {
    state_dir().join("desktop_ui.json")
}

fn cleanup_desktop_ui_file() {
    let _ = std::fs::remove_file(desktop_ui_file());
}

fn try_wake_existing_instance(start_minimized: bool) -> bool {
    let Ok(raw) = std::fs::read_to_string(desktop_ui_file()) else {
        return false;
    };
    let Ok(info) = serde_json::from_str::<DesktopUiRuntime>(&raw) else {
        return false;
    };
    if info.pid == std::process::id() || info.wake_port == 0 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], info.wake_port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let cmd = if start_minimized { "NOOP\n" } else { "SHOW\n" };
    if stream.write_all(cmd.as_bytes()).is_err() {
        return false;
    }
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply).is_ok() && reply.trim() == "OK"
}

fn start_single_instance_listener(app: &tauri::AppHandle) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        return;
    };
    let Ok(local_addr) = listener.local_addr() else {
        return;
    };
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let info = DesktopUiRuntime {
        pid: std::process::id(),
        wake_port: local_addr.port(),
    };
    if let Ok(raw) = serde_json::to_string_pretty(&info) {
        let tmp = dir.join("desktop_ui.json.tmp");
        let target = desktop_ui_file();
        if std::fs::write(&tmp, raw).is_ok() {
            let _ = std::fs::rename(&tmp, &target);
        }
    }

    let handle = app.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() {
                let cmd = line.trim();
                let mut stream = reader.into_inner();
                let _ = stream.write_all(b"OK\n");
                let _ = stream.flush();
                match cmd {
                    "SHOW" => {
                        if let Some(win) = handle.get_webview_window("main") {
                            let _ = win.unminimize();
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "HIDE" => {
                        if let Some(win) = handle.get_webview_window("main") {
                            let _ = win.hide();
                        }
                    }
                    "QUIT" => {
                        cleanup_desktop_ui_file();
                        handle.exit(0);
                        break;
                    }
                    _ => {}
                }
            }
        }
    });
}

fn is_ipc_reachable(ipc_addr: &str) -> bool {
    let host_port = ipc_addr
        .strip_prefix("http://")
        .or_else(|| ipc_addr.strip_prefix("https://"))
        .unwrap_or(ipc_addr);
    let Ok(addr) = host_port.parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn read_live_runtime() -> Option<DaemonConnection> {
    let path = state_dir().join("runtime.json");
    let raw = std::fs::read_to_string(&path).ok()?;
    let runtime: RuntimeFile = serde_json::from_str(&raw).ok()?;
    if is_ipc_reachable(&runtime.ipc_addr) {
        Some(DaemonConnection {
            ipc_addr: runtime.ipc_addr,
            ipc_token: runtime.ipc_token,
        })
    } else {
        None
    }
}

fn find_daemon_binary() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let candidates = [
        exe_dir.join("linkdesk-daemon.exe"),
        exe_dir.join("linkdesk-daemon"),
        exe_dir.join("../../../../target/release/linkdesk-daemon.exe"),
        exe_dir.join("../../../../target/debug/linkdesk-daemon.exe"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn is_self_update_in_progress() -> bool {
    let lock_path = state_dir().join("updating.lock");
    let Ok(meta) = std::fs::metadata(&lock_path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    modified
        .elapsed()
        .map(|age| age < Duration::from_secs(30))
        .unwrap_or(false)
}

fn ensure_daemon_running() -> Option<DaemonConnection> {
    let _guard = DAEMON_START_LOCK.lock().ok()?;
    if let Some(live) = read_live_runtime() {
        return Some(live);
    }
    if is_self_update_in_progress() {
        // Wait briefly for the detached self-updater to finish replacing and launching the new daemon.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(live) = read_live_runtime() {
                return Some(live);
            }
            if !is_self_update_in_progress() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if let Some(live) = read_live_runtime() {
            return Some(live);
        }
    }
    let daemon_path = find_daemon_binary()?;
    let mut cmd = Command::new(&daemon_path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn().ok()?;

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(live) = read_live_runtime() {
            return Some(live);
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    None
}

fn post_daemon_endpoint(path: &str) {
    let Some(conn) = read_live_runtime() else {
        return;
    };
    let host_port = conn
        .ipc_addr
        .strip_prefix("http://")
        .or_else(|| conn.ipc_addr.strip_prefix("https://"))
        .unwrap_or(&conn.ipc_addr);
    let Ok(addr) = host_port.parse::<SocketAddr>() else {
        return;
    };
    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            conn.ipc_token
        );
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
    }
}

fn stop_active_sessions_best_effort() {
    post_daemon_endpoint("/api/kvm/stop");
    post_daemon_endpoint("/api/display/stop");
}

fn restart_daemon_blocking() -> Option<DaemonConnection> {
    if let Some(old) = read_live_runtime() {
        post_daemon_endpoint("/api/system/shutdown");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !is_ipc_reachable(&old.ipc_addr) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    ensure_daemon_running()
}

/// Returns the per-session IPC endpoint for `linkdesk-daemon`, auto-starting it if needed.
#[tauri::command]
fn get_daemon_connection() -> Result<DaemonConnection, String> {
    if let Some(conn) = ensure_daemon_running() {
        return Ok(conn);
    }
    let path = state_dir().join("runtime.json");
    Err(format!(
        "无法连接或自动启动 linkdesk-daemon（{}）。请确认 linkdesk-daemon.exe 与桌面端位于同一目录。",
        path.display()
    ))
}

/// Cleanly restarts `linkdesk-daemon` and returns the fresh IPC connection/token.
#[tauri::command]
fn restart_daemon() -> Result<DaemonConnection, String> {
    restart_daemon_blocking().ok_or_else(|| "重启 linkdesk-daemon 失败，请检查同级目录是否存在 linkdesk-daemon.exe".into())
}

/// Minimizes / hides the main window to the Windows system tray.
#[tauri::command]
fn hide_to_tray(window: tauri::Window) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

/// Opens a native OS folder picker so users don't have to type paths manually.
#[tauri::command]
fn pick_folder() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("选择要加入白名单的共享文件夹")
        .pick_folder()
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(windows)]
fn query_autostart_registry_value() -> Option<String> {
    let out = Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "LinkDesk",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if let Some(pos) = line.find("REG_SZ") {
            let val = line[pos + "REG_SZ".len()..].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn inspect_autostart_status() -> AutostartStatus {
    let current_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    #[cfg(windows)]
    {
        let registered = query_autostart_registry_value();
        let enabled = registered.is_some();
        let silent_to_tray = registered
            .as_deref()
            .map(|v| v.contains("--minimized") || v.contains("--autostart"))
            .unwrap_or(true);
        let expected_prefix = format!("\"{current_exe}\"");
        let path_matches = registered
            .as_deref()
            .map(|v| {
                let lower_v = v.trim().to_ascii_lowercase();
                let lower_expected = expected_prefix.to_ascii_lowercase();
                let lower_bare = current_exe.to_ascii_lowercase();
                lower_v.starts_with(&lower_expected) || lower_v.starts_with(&lower_bare)
            })
            .unwrap_or(true);

        AutostartStatus {
            enabled,
            silent_to_tray,
            registered_command: registered,
            current_exe,
            path_matches,
        }
    }
    #[cfg(not(windows))]
    {
        AutostartStatus {
            enabled: false,
            silent_to_tray: true,
            registered_command: None,
            current_exe,
            path_matches: true,
        }
    }
}

/// Returns detailed Windows current-user autostart configuration including silent-to-tray
/// mode and whether the registered binary path matches the current executable.
#[tauri::command]
fn get_autostart_status() -> Result<AutostartStatus, String> {
    Ok(inspect_autostart_status())
}

/// Enables or disables launch-at-login for the current Windows user, optionally starting
/// silently in the system tray (`--minimized`) with zero window flash.
#[tauri::command]
fn set_autostart_config(enabled: bool, silent_to_tray: bool) -> Result<AutostartStatus, String> {
    #[cfg(windows)]
    {
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let value = if silent_to_tray {
                format!("\"{}\" --minimized", exe.to_string_lossy())
            } else {
                format!("\"{}\"", exe.to_string_lossy())
            };
            let status = Command::new("reg")
                .args([
                    "add",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "LinkDesk",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &value,
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err("写入开机自启动注册表失败".into());
            }
        } else {
            let _ = Command::new("reg")
                .args([
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "LinkDesk",
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        Ok(inspect_autostart_status())
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, silent_to_tray);
        Ok(inspect_autostart_status())
    }
}

/// Backwards-compatible helper returning whether autostart is enabled.
#[tauri::command]
fn get_autostart_enabled() -> Result<bool, String> {
    Ok(inspect_autostart_status().enabled)
}

/// Backwards-compatible helper toggling autostart (defaults to silent-to-tray).
#[tauri::command]
fn set_autostart_enabled(enabled: bool) -> Result<bool, String> {
    let current = inspect_autostart_status();
    let updated = set_autostart_config(enabled, current.silent_to_tray)?;
    Ok(updated.enabled)
}

/// Toggles borderless fullscreen mode for the Extended Display receiver window.
#[tauri::command]
fn set_fullscreen(window: tauri::Window, fullscreen: bool) -> Result<(), String> {
    if fullscreen {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    window
        .set_fullscreen(fullscreen)
        .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimized" || a == "--autostart");
    let allow_multi = args.iter().any(|a| a == "--allow-multi");

    if !allow_multi && try_wake_existing_instance(start_minimized) {
        return;
    }

    tauri::Builder::default()
        .setup(move |app| {
            start_single_instance_listener(app.handle());

            std::thread::spawn(|| {
                let _ = ensure_daemon_running();
            });

            if !start_minimized {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }

            // Build rich system tray menu for resident daily operation.
            let show_i = MenuItem::with_id(app, "show", "打开 LinkDesk 主界面", true, None::<&str>)?;
            let hide_i = MenuItem::with_id(app, "hide", "隐藏到系统托盘", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let lock_i = MenuItem::with_id(
                app,
                "toggle_lock",
                "锁定 / 解锁跨屏指针",
                true,
                None::<&str>,
            )?;
            let stop_i = MenuItem::with_id(
                app,
                "stop_sessions",
                "停止跨屏与扩展副屏",
                true,
                None::<&str>,
            )?;
            let eye_care_i = MenuItem::with_id(
                app,
                "toggle_eye_care",
                "一键切换双机护眼模式",
                true,
                None::<&str>,
            )?;
            let stop_audio_i = MenuItem::with_id(
                app,
                "stop_audio",
                "关闭全部音频路由",
                true,
                None::<&str>,
            )?;
            let kill_agent_i = MenuItem::with_id(
                app,
                "agent_emergency_stop",
                "Agent 紧急急停（Kill Switch）",
                true,
                None::<&str>,
            )?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let restart_daemon_i = MenuItem::with_id(
                app,
                "restart_daemon",
                "重启后台服务（Daemon）",
                true,
                None::<&str>,
            )?;
            let quit_ui_i = MenuItem::with_id(
                app,
                "quit_ui",
                "仅关闭界面（保持后台与 MCP 服务）",
                true,
                None::<&str>,
            )?;
            let quit_all_i = MenuItem::with_id(
                app,
                "quit_all",
                "完全退出 LinkDesk（含后台服务）",
                true,
                None::<&str>,
            )?;

            let menu = Menu::with_items(
                app,
                &[
                    &show_i,
                    &hide_i,
                    &sep1,
                    &lock_i,
                    &stop_i,
                    &eye_care_i,
                    &stop_audio_i,
                    &kill_agent_i,
                    &sep2,
                    &restart_daemon_i,
                    &quit_ui_i,
                    &quit_all_i,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("LinkDesk — 双机直连共享工作台（托盘常驻）")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.unminimize();
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "hide" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.hide();
                        }
                    }
                    "toggle_lock" => {
                        std::thread::spawn(|| post_daemon_endpoint("/api/kvm/toggle-lock"));
                    }
                    "stop_sessions" => {
                        std::thread::spawn(stop_active_sessions_best_effort);
                    }
                    "toggle_eye_care" => {
                        std::thread::spawn(|| {
                            post_daemon_endpoint("/api/screen-control/toggle-eye-care-both")
                        });
                    }
                    "stop_audio" => {
                        std::thread::spawn(|| post_daemon_endpoint("/api/audio/stop-all"));
                    }
                    "agent_emergency_stop" => {
                        std::thread::spawn(|| post_daemon_endpoint("/api/agent/emergency-stop"));
                    }
                    "restart_daemon" => {
                        std::thread::spawn(|| {
                            let _ = restart_daemon_blocking();
                        });
                    }
                    "quit_ui" => {
                        cleanup_desktop_ui_file();
                        app.exit(0);
                    }
                    "quit_all" => {
                        stop_active_sessions_best_effort();
                        post_daemon_endpoint("/api/system/shutdown");
                        cleanup_desktop_ui_file();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        if let Some(win) = tray.app_handle().get_webview_window("main") {
                            let _ = win.unminimize();
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_icon(icon.clone());
                }
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _ = tray_builder.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Minimize to system tray instead of exiting so file sharing, KVM & MCP stay alive.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_daemon_connection,
            restart_daemon,
            hide_to_tray,
            pick_folder,
            set_fullscreen,
            get_autostart_enabled,
            set_autostart_enabled,
            get_autostart_status,
            set_autostart_config
        ])
        .run(tauri::generate_context!())
        .expect("error while running LinkDesk desktop");
}
