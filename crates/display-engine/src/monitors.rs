//! Windows display enumeration, virtual display driver detection/toggling,
//! and multi-monitor extend/positioning helpers.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorSide {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Win32 device name, e.g. `\\.\DISPLAY2`.
    pub id: String,
    pub friendly_name: String,
    pub adapter_name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualDriverStatus {
    pub installed: bool,
    pub enabled: bool,
    pub instance_id: Option<String>,
    pub driver_name: Option<String>,
    pub status_text: String,
}

impl Default for VirtualDriverStatus {
    fn default() -> Self {
        Self {
            installed: false,
            enabled: false,
            instance_id: None,
            driver_name: None,
            status_text: "未检测到虚拟显示器驱动".into(),
        }
    }
}

/// Enable Per-Monitor DPI Awareness V2 so display geometry and screen capture use native pixels.
pub fn enable_dpi_awareness() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn is_virtual_adapter_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("virtual")
        || low.contains("idd")
        || low.contains("mttvdd")
        || low.contains("parsec")
        || low.contains("indirect")
        || low.contains("spacedesk")
        || low.contains("suda")
}

#[cfg(windows)]
fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Enumerate all active monitors in the Windows virtual desktop.
#[cfg(windows)]
pub fn list_displays() -> Vec<DisplayInfo> {
    use std::collections::HashMap;
    use std::mem::size_of;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR,
        MONITORINFOEXW,
    };

    // First build a map of `\\.\DISPLAYx` -> adapter friendly name (`DeviceString`).
    let mut adapter_map: HashMap<String, String> = HashMap::new();
    unsafe {
        let mut idx = 0u32;
        loop {
            let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
            dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), idx, &mut dd, 0) == 0 {
                break;
            }
            let dev_name = wide_to_string(&dd.DeviceName);
            let adapter_str = wide_to_string(&dd.DeviceString);
            if !dev_name.is_empty() {
                adapter_map.insert(dev_name, adapter_str);
            }
            idx += 1;
        }
    }

    struct EnumCtx<'a> {
        adapter_map: &'a HashMap<String, String>,
        out: Vec<DisplayInfo>,
    }

    unsafe extern "system" fn callback(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let ctx = &mut *(lparam as *mut EnumCtx);
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _) != 0 {
            let rc = info.monitorInfo.rcMonitor;
            let width = (rc.right - rc.left).max(0) as u32;
            let height = (rc.bottom - rc.top).max(0) as u32;
            let id = wide_to_string(&info.szDevice);
            let is_primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY = 1
            let adapter_name = ctx
                .adapter_map
                .get(&id)
                .cloned()
                .unwrap_or_else(|| "显示器".to_string());
            let is_virtual = is_virtual_adapter_name(&adapter_name);
            let short = id.trim_start_matches(r"\\.\");
            let friendly_name = if is_virtual {
                format!("虚拟扩展屏 ({short})")
            } else if is_primary {
                format!("主显示器 ({short})")
            } else {
                format!("副显示器 ({short})")
            };
            ctx.out.push(DisplayInfo {
                id,
                friendly_name,
                adapter_name,
                x: rc.left,
                y: rc.top,
                width,
                height,
                is_primary,
                is_virtual,
            });
        }
        1
    }

    let mut ctx = EnumCtx {
        adapter_map: &adapter_map,
        out: Vec::new(),
    };
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            std::ptr::null(),
            Some(callback),
            (&mut ctx as *mut EnumCtx) as LPARAM,
        );
    }

    // Sort: virtual/secondary displays first or primary first? Keep primary first for clear visual order.
    ctx.out
        .sort_by(|a, b| b.is_primary.cmp(&a.is_primary).then_with(|| a.x.cmp(&b.x)));
    ctx.out
}

#[cfg(not(windows))]
pub fn list_displays() -> Vec<DisplayInfo> {
    Vec::new()
}

/// Switch Windows multi-monitor mode to Extend (`SDC_TOPOLOGY_EXTEND | SDC_APPLY`).
#[cfg(windows)]
pub fn apply_extend_topology() -> Result<()> {
    use windows_sys::Win32::Devices::Display::{
        SetDisplayConfig, SDC_APPLY, SDC_TOPOLOGY_EXTEND,
    };
    let rc = unsafe {
        SetDisplayConfig(
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            SDC_TOPOLOGY_EXTEND | SDC_APPLY,
        )
    };
    if rc != 0 {
        bail!("SetDisplayConfig(EXTEND) failed with code {rc}");
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_extend_topology() -> Result<()> {
    Ok(())
}

/// Reposition an extended monitor relative to the primary monitor so cursor movement matches desk layout.
#[cfg(windows)]
pub fn position_monitor(device_name: &str, side: MonitorSide) -> Result<()> {
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_NORESET, CDS_UPDATEREGISTRY,
        DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_POSITION, ENUM_CURRENT_SETTINGS,
    };

    let displays = list_displays();
    let primary = displays
        .iter()
        .find(|d| d.is_primary)
        .ok_or_else(|| anyhow::anyhow!("未找到主显示器"))?;
    if primary.id == device_name {
        bail!("不能重新定位主显示器，请选择扩展副屏");
    }

    let wide_name = to_wide_null(device_name);
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsW(wide_name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) };
    if ok == 0 {
        bail!("无法读取显示器设置: {device_name}");
    }

    let mw = dm.dmPelsWidth as i32;
    let mh = dm.dmPelsHeight as i32;
    let (new_x, new_y) = match side {
        MonitorSide::Right => (primary.x + primary.width as i32, primary.y),
        MonitorSide::Left => (primary.x - mw, primary.y),
        MonitorSide::Top => (primary.x, primary.y - mh),
        MonitorSide::Bottom => (primary.x, primary.y + primary.height as i32),
    };

    dm.Anonymous1.Anonymous2.dmPosition.x = new_x;
    dm.Anonymous1.Anonymous2.dmPosition.y = new_y;
    dm.dmFields = DM_POSITION;

    let stage = unsafe {
        ChangeDisplaySettingsExW(
            wide_name.as_ptr(),
            &dm,
            std::ptr::null_mut(),
            CDS_UPDATEREGISTRY | CDS_NORESET,
            std::ptr::null(),
        )
    };
    if stage != DISP_CHANGE_SUCCESSFUL {
        bail!("设置显示器位置失败 (code={stage})");
    }
    let commit = unsafe {
        ChangeDisplaySettingsExW(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if commit != DISP_CHANGE_SUCCESSFUL {
        bail!("应用显示器布局失败 (code={commit})");
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn position_monitor(_device_name: &str, _side: MonitorSide) -> Result<()> {
    Ok(())
}

/// Enumerate supported 32-bit display modes (`>= 800x600`) for a given Windows display device.
#[cfg(windows)]
pub fn list_display_modes(device_name: &str) -> Vec<DisplayMode> {
    use std::collections::BTreeSet;
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW};

    let wide = to_wide_null(device_name);
    let mut seen: BTreeSet<(u32, u32, u32)> = BTreeSet::new();
    let mut idx: u32 = 0;

    unsafe {
        loop {
            let mut dm: DEVMODEW = std::mem::zeroed();
            dm.dmSize = size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(wide.as_ptr(), idx, &mut dm) == 0 {
                break;
            }
            if dm.dmBitsPerPel >= 32 && dm.dmPelsWidth >= 800 && dm.dmPelsHeight >= 600 {
                let hz = dm.dmDisplayFrequency.max(30);
                seen.insert((dm.dmPelsWidth, dm.dmPelsHeight, hz));
            }
            idx += 1;
            if idx > 2048 {
                break;
            }
        }
    }

    let mut modes: Vec<DisplayMode> = seen
        .into_iter()
        .map(|(width, height, refresh_hz)| DisplayMode {
            width,
            height,
            refresh_hz,
        })
        .collect();

    modes.sort_by(|a, b| {
        let area_a = (a.width as u64) * (a.height as u64);
        let area_b = (b.width as u64) * (b.height as u64);
        area_b
            .cmp(&area_a)
            .then_with(|| b.refresh_hz.cmp(&a.refresh_hz))
    });
    modes
}

#[cfg(not(windows))]
pub fn list_display_modes(_device_name: &str) -> Vec<DisplayMode> {
    Vec::new()
}

/// Pick the closest supported display mode to `(target_w, target_h)`:
/// 1. Exact resolution match (preferring 60Hz, then highest refresh).
/// 2. Same aspect ratio (within 2%) closest pixel area.
/// 3. Closest Euclidean resolution distance.
pub fn find_best_matching_mode(
    modes: &[DisplayMode],
    target_w: u32,
    target_h: u32,
) -> Option<DisplayMode> {
    if modes.is_empty() || target_w == 0 || target_h == 0 {
        return None;
    }

    // 1. Exact resolution match
    let exact: Vec<DisplayMode> = modes
        .iter()
        .copied()
        .filter(|m| m.width == target_w && m.height == target_h)
        .collect();
    if !exact.is_empty() {
        return exact
            .into_iter()
            .min_by_key(|m| (m.refresh_hz.abs_diff(60), u32::MAX - m.refresh_hz));
    }

    let target_ratio = target_w as f64 / target_h as f64;
    let target_area = (target_w as i64) * (target_h as i64);

    // 2. Same aspect ratio within 2%
    let same_aspect: Vec<DisplayMode> = modes
        .iter()
        .copied()
        .filter(|m| {
            let r = m.width as f64 / m.height.max(1) as f64;
            (r - target_ratio).abs() / target_ratio <= 0.02
        })
        .collect();
    if !same_aspect.is_empty() {
        return same_aspect.into_iter().min_by_key(|m| {
            let area = (m.width as i64) * (m.height as i64);
            ((area - target_area).abs(), m.refresh_hz.abs_diff(60))
        });
    }

    // 3. Fallback closest resolution distance
    modes.iter().copied().min_by_key(|m| {
        let dw = (m.width as i64) - (target_w as i64);
        let dh = (m.height as i64) - (target_h as i64);
        ((dw * dw + dh * dh) as u64, m.refresh_hz.abs_diff(60))
    })
}

/// Change a display's active resolution (and optional refresh rate) via Win32 `ChangeDisplaySettingsExW`.
#[cfg(windows)]
pub fn set_monitor_resolution(
    device_name: &str,
    width: u32,
    height: u32,
    refresh_hz: Option<u32>,
) -> Result<()> {
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_UPDATEREGISTRY, DEVMODEW,
        DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
        ENUM_CURRENT_SETTINGS,
    };

    if width < 640 || height < 480 {
        bail!("分辨率过小: {width}x{height}");
    }
    let wide_name = to_wide_null(device_name);
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsW(wide_name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) };
    if ok == 0 {
        bail!("无法读取显示器当前模式: {device_name}");
    }

    dm.dmPelsWidth = width;
    dm.dmPelsHeight = height;
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
    if let Some(hz) = refresh_hz {
        if hz >= 30 {
            dm.dmDisplayFrequency = hz;
            dm.dmFields |= DM_DISPLAYFREQUENCY;
        }
    }

    let rc = unsafe {
        ChangeDisplaySettingsExW(
            wide_name.as_ptr(),
            &dm,
            std::ptr::null_mut(),
            CDS_UPDATEREGISTRY,
            std::ptr::null(),
        )
    };
    if rc != DISP_CHANGE_SUCCESSFUL {
        bail!("切换分辨率到 {width}×{height} 失败 (code={rc})，该虚拟显示器驱动可能未配置此分辨率");
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_monitor_resolution(
    _device_name: &str,
    _width: u32,
    _height: u32,
    _refresh_hz: Option<u32>,
) -> Result<()> {
    Ok(())
}

/// Detect any installed Virtual Display Driver (`Root\MttVDD`, `IddSampleDriver`, `ParsecVDA`, etc.).
#[cfg(windows)]
pub fn detect_virtual_driver() -> VirtualDriverStatus {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script = r#"
$d = Get-PnpDevice -Class Display -ErrorAction SilentlyContinue | Where-Object {
    $_.InstanceId -match 'MTTVDD|IDD|PARSEC|ROOT\\DISPLAY' -or $_.FriendlyName -match 'Virtual Display|IddSample|Parsec Virtual|Suda'
} | Select-Object -First 1 Status, FriendlyName, InstanceId
if ($d) { $d | ConvertTo-Json -Compress }
"#;

    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let Ok(output) = out else {
        return VirtualDriverStatus::default();
    };
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return VirtualDriverStatus::default();
    }

    #[derive(Deserialize)]
    struct PnpRow {
        #[serde(rename = "Status")]
        status: Option<String>,
        #[serde(rename = "FriendlyName")]
        friendly_name: Option<String>,
        #[serde(rename = "InstanceId")]
        instance_id: Option<String>,
    }

    let Ok(row) = serde_json::from_str::<PnpRow>(&text) else {
        return VirtualDriverStatus::default();
    };

    let enabled = row
        .status
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("OK"))
        .unwrap_or(false);
    let name = row
        .friendly_name
        .unwrap_or_else(|| "Virtual Display Driver".into());
    let status_text = if enabled {
        format!("已启用 ({name})")
    } else {
        format!("已安装但当前停用 ({name})")
    };

    VirtualDriverStatus {
        installed: true,
        enabled,
        instance_id: row.instance_id,
        driver_name: Some(name),
        status_text,
    }
}

#[cfg(not(windows))]
pub fn detect_virtual_driver() -> VirtualDriverStatus {
    VirtualDriverStatus::default()
}

/// Enable or disable the installed Virtual Display Driver via Windows UAC elevation if needed,
/// and automatically apply Windows Extend topology when enabling.
#[cfg(windows)]
pub fn toggle_virtual_driver(enable: bool) -> Result<VirtualDriverStatus> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let current = detect_virtual_driver();
    if !current.installed {
        bail!("未检测到虚拟显示器驱动。请先安装开源 Virtual-Display-Driver (MttVDD) 驱动后再启用。");
    }
    let instance_id = current
        .instance_id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("无法获取虚拟显示器设备 InstanceId"))?;

    // Strict character allowlist so instance_id can never inject shell tokens.
    if !instance_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '\\' | '_' | '-' | '&' | '.'))
    {
        bail!("非法的虚拟显示器设备 ID: {instance_id}");
    }

    let cmdlet = if enable {
        "Enable-PnpDevice"
    } else {
        "Disable-PnpDevice"
    };
    let inner = format!("{cmdlet} -InstanceId '{instance_id}' -Confirm:$false");

    // Check if already running elevated; if not, request native Windows UAC via RunAs.
    let ps_wrapper = format!(
        "$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator); \
         if ($isAdmin) {{ {inner} }} else {{ \
           $p = Start-Process powershell -Verb RunAs -WindowStyle Hidden -PassThru -Wait -ArgumentList '-NoProfile','-Command',\"{inner}\"; \
           if ($p.ExitCode -ne 0) {{ exit $p.ExitCode }} \
         }}"
    );

    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps_wrapper])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;

    if !status.success() {
        bail!("切换虚拟显示器失败（可能取消了管理员授权弹窗）");
    }

    if enable {
        // Give Windows Display Manager a brief moment to enumerate the new virtual monitor.
        std::thread::sleep(std::time::Duration::from_millis(900));
        let _ = apply_extend_topology();
        std::thread::sleep(std::time::Duration::from_millis(300));
    } else {
        std::thread::sleep(std::time::Duration::from_millis(400));
    }

    Ok(detect_virtual_driver())
}

#[cfg(not(windows))]
pub fn toggle_virtual_driver(_enable: bool) -> Result<VirtualDriverStatus> {
    bail!("虚拟显示器控制仅支持 Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_or_same_aspect_display_mode() {
        let modes = vec![
            DisplayMode {
                width: 2560,
                height: 1440,
                refresh_hz: 60,
            },
            DisplayMode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
            },
            DisplayMode {
                width: 1920,
                height: 1080,
                refresh_hz: 30,
            },
            DisplayMode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
            },
        ];

        // Exact match prefers 60Hz
        let exact = find_best_matching_mode(&modes, 1920, 1080).unwrap();
        assert_eq!(exact.width, 1920);
        assert_eq!(exact.height, 1080);
        assert_eq!(exact.refresh_hz, 60);

        // 16:9 laptop screen (1366x768) matches nearest 16:9 (1280x720)
        let aspect = find_best_matching_mode(&modes, 1366, 768).unwrap();
        assert_eq!((aspect.width, aspect.height), (1280, 720));

        // 16:10 1920x1200 falls back to closest distance (1920x1080)
        let fallback = find_best_matching_mode(&modes, 1920, 1200).unwrap();
        assert_eq!((fallback.width, fallback.height), (1920, 1080));
    }
}
