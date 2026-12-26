//! Pure-Rust Windows screen brightness (WMI laptop backlight + DDC/CI external monitors +
//! GPU Gamma fallback), hardware-accelerated Eye-Care blue-light filter (`SetDeviceGammaRamp`),
//! and quick power/display utility actions (`ScreenOff`, `LockScreen`, `ResetDisplay`).

use std::sync::Mutex;

use anyhow::Result;
use linkdesk_proto::{QuickScreenAction, ScreenControlPatch, ScreenControlState};

/// Compute effective color temperature in Kelvin (`2700..=6500`).
pub fn eye_care_kelvin(enabled: bool, strength: u8) -> u16 {
    if !enabled {
        return 6500;
    }
    let s = strength.min(100) as f32 / 100.0;
    (6500.0 - s * 3800.0).round() as u16
}

/// Compute RGB channel multipliers `(r, g, b)` for Eye-Care warmth + optional Gamma dimming.
/// Clamped safely inside Windows ICM/GDI accepted gamma ramp slopes so `SetDeviceGammaRamp`
/// succeeds reliably across Intel/NVIDIA/AMD drivers.
pub fn compute_channel_multipliers(
    eye_care_enabled: bool,
    eye_care_strength: u8,
    gamma_brightness_pct: Option<u8>,
) -> (f32, f32, f32) {
    let warm = if eye_care_enabled {
        (eye_care_strength.min(100) as f32) / 100.0
    } else {
        0.0
    };

    // Smooth Planckian-inspired warm curve: 6500K (1.0, 1.0, 1.0) -> 2700K (1.0, 0.76, 0.48)
    let r_warm = 1.0f32;
    let g_warm = 1.0 - warm * 0.24;
    let b_warm = 1.0 - warm * 0.52;

    let dim = match gamma_brightness_pct {
        Some(pct) => {
            let p = pct.clamp(10, 100) as f32 / 100.0;
            // Map 10%..100% -> 0.30..1.00 for clearly visible, smooth dimming
            0.30 + 0.70 * p
        }
        None => 1.0,
    };

    (
        (r_warm * dim).clamp(0.28, 1.0),
        (g_warm * dim).clamp(0.24, 1.0),
        (b_warm * dim).clamp(0.20, 1.0),
    )
}

/// Build a standard Win32 `[3][256]` 16-bit RGB Gamma LUT (`WORD Ramp[3][256]`).
pub fn build_gamma_ramp(r_mul: f32, g_mul: f32, b_mul: f32) -> [[u16; 256]; 3] {
    let mut ramp = [[0u16; 256]; 3];
    for i in 0..256usize {
        let base = (i as f32) * 256.0;
        ramp[0][i] = (base * r_mul).round().clamp(0.0, 65535.0) as u16;
        ramp[1][i] = (base * g_mul).round().clamp(0.0, 65535.0) as u16;
        ramp[2][i] = (base * b_mul).round().clamp(0.0, 65535.0) as u16;
    }
    ramp
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrightnessBackend {
    HardwareWmi,
    HardwareDdc,
    Gamma,
}

impl BrightnessBackend {
    fn as_str(self) -> &'static str {
        match self {
            Self::HardwareWmi => "hardware_wmi",
            Self::HardwareDdc => "hardware_ddc",
            Self::Gamma => "gamma",
        }
    }
}

struct ScreenControlInner {
    initialized: bool,
    backend: BrightnessBackend,
    brightness: u8,
    eye_care_enabled: bool,
    eye_care_strength: u8,
}

impl Default for ScreenControlInner {
    fn default() -> Self {
        Self {
            initialized: false,
            backend: BrightnessBackend::Gamma,
            brightness: 100,
            eye_care_enabled: false,
            eye_care_strength: 45,
        }
    }
}

/// Thread-safe local screen brightness & eye-care controller.
#[derive(Default)]
pub struct ScreenControlManager {
    inner: Mutex<ScreenControlInner>,
}

impl ScreenControlManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_initialized(&self, inner: &mut ScreenControlInner) {
        if inner.initialized {
            return;
        }
        let (backend, cur_brightness) = imp::detect_brightness_backend();
        inner.backend = backend;
        inner.brightness = cur_brightness.clamp(10, 100);
        inner.initialized = true;
    }

    pub fn current_state(&self) -> ScreenControlState {
        let mut inner = self.inner.lock().unwrap();
        self.ensure_initialized(&mut inner);
        ScreenControlState {
            brightness: inner.brightness,
            brightness_mode: inner.backend.as_str().to_string(),
            eye_care_enabled: inner.eye_care_enabled,
            eye_care_strength: inner.eye_care_strength,
            color_temp_kelvin: eye_care_kelvin(inner.eye_care_enabled, inner.eye_care_strength),
            volume: 100,
            muted: false,
        }
    }

    pub fn apply_patch(&self, patch: ScreenControlPatch) -> Result<ScreenControlState> {
        let (backend, prev_brightness, next_brightness, eye_enabled, eye_strength) = {
            let mut inner = self.inner.lock().unwrap();
            self.ensure_initialized(&mut inner);
            let prev_b = inner.brightness;
            if let Some(b) = patch.brightness {
                inner.brightness = b.clamp(10, 100);
            }
            if let Some(en) = patch.eye_care_enabled {
                inner.eye_care_enabled = en;
            }
            if let Some(st) = patch.eye_care_strength {
                inner.eye_care_strength = st.min(100);
            }
            (
                inner.backend,
                prev_b,
                inner.brightness,
                inner.eye_care_enabled,
                inner.eye_care_strength,
            )
        };

        let mut effective_backend = backend;
        if patch.brightness.is_some() && next_brightness != prev_brightness {
            match backend {
                BrightnessBackend::HardwareWmi => {
                    if imp::set_wmi_brightness(next_brightness).is_err() {
                        effective_backend = BrightnessBackend::Gamma;
                    }
                }
                BrightnessBackend::HardwareDdc => {
                    if imp::set_ddc_brightness(next_brightness).is_err() {
                        effective_backend = BrightnessBackend::Gamma;
                    }
                }
                BrightnessBackend::Gamma => {}
            }
        }

        if effective_backend != backend {
            let mut inner = self.inner.lock().unwrap();
            inner.backend = effective_backend;
        }

        // Apply GPU Gamma LUT for Eye-Care warmth and (if needed) software brightness
        let gamma_dim = if effective_backend == BrightnessBackend::Gamma {
            Some(next_brightness)
        } else {
            None
        };
        let (r, g, b) = compute_channel_multipliers(eye_enabled, eye_strength, gamma_dim);
        let ramp = build_gamma_ramp(r, g, b);
        if imp::apply_gamma_ramp_all_monitors(&ramp).unwrap_or(0) == 0 {
            // Some strict GDI ICM drivers reject ramps below ~0.45 slope; retry with safer floor.
            let safe_ramp = build_gamma_ramp(r.max(0.48), g.max(0.45), b.max(0.42));
            let _ = imp::apply_gamma_ramp_all_monitors(&safe_ramp);
        }

        Ok(self.current_state())
    }

    pub fn execute_quick_action(&self, action: QuickScreenAction) -> Result<()> {
        match action {
            QuickScreenAction::ResetDisplay => {
                let _ = self.apply_patch(ScreenControlPatch {
                    brightness: Some(100),
                    eye_care_enabled: Some(false),
                    eye_care_strength: Some(45),
                    ..Default::default()
                })?;
                let identity = build_gamma_ramp(1.0, 1.0, 1.0);
                let _ = imp::apply_gamma_ramp_all_monitors(&identity);
                Ok(())
            }
            QuickScreenAction::LockScreen => imp::lock_workstation(),
            QuickScreenAction::ScreenOff => imp::turn_screen_off(),
        }
    }

    /// Cleanly restore neutral identity gamma when LinkDesk daemon exits.
    pub fn restore_on_shutdown(&self) {
        let should_restore = {
            let inner = self.inner.lock().unwrap();
            inner.eye_care_enabled
                || (inner.backend == BrightnessBackend::Gamma && inner.brightness < 100)
        };
        if should_restore {
            let identity = build_gamma_ramp(1.0, 1.0, 1.0);
            let _ = imp::apply_gamma_ramp_all_monitors(&identity);
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use anyhow::{anyhow, Context};
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateDCW, DeleteDC, EnumDisplayDevicesW, GetDC, MonitorFromPoint, ReleaseDC,
        DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PostMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PhysicalMonitor {
        h_physical_monitor: *mut c_void,
        sz_physical_monitor_description: [u16; 128],
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn SetDeviceGammaRamp(hdc: *mut c_void, lpramp: *const c_void) -> BOOL;
    }

    #[link(name = "user32")]
    extern "system" {
        fn LockWorkStation() -> BOOL;
    }

    #[link(name = "dxva2")]
    extern "system" {
        fn GetNumberOfPhysicalMonitorsFromHMONITOR(
            hmonitor: HMONITOR,
            pdw_number_of_physical_monitors: *mut u32,
        ) -> BOOL;
        fn GetPhysicalMonitorsFromHMONITOR(
            hmonitor: HMONITOR,
            dw_physical_monitor_array_size: u32,
            p_physical_monitor_array: *mut PhysicalMonitor,
        ) -> BOOL;
        fn DestroyPhysicalMonitors(
            dw_physical_monitor_array_size: u32,
            p_physical_monitor_array: *const PhysicalMonitor,
        ) -> BOOL;
        fn GetMonitorBrightness(
            hmonitor: *mut c_void,
            pdw_minimum_brightness: *mut u32,
            pdw_current_brightness: *mut u32,
            pdw_maximum_brightness: *mut u32,
        ) -> BOOL;
        fn SetMonitorBrightness(hmonitor: *mut c_void, dw_new_brightness: u32) -> BOOL;
    }

    pub(super) fn detect_brightness_backend() -> (BrightnessBackend, u8) {
        if let Ok(cur) = query_wmi_brightness() {
            return (BrightnessBackend::HardwareWmi, cur);
        }
        if let Ok(cur) = query_ddc_brightness() {
            return (BrightnessBackend::HardwareDdc, cur);
        }
        (BrightnessBackend::Gamma, 100)
    }

    fn query_wmi_brightness() -> Result<u8> {
        let out = Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction Stop | Select-Object -First 1).CurrentBrightness",
            ])
            .output()
            .context("query WmiMonitorBrightness")?;
        if !out.status.success() {
            return Err(anyhow!("WMI brightness unavailable"));
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let val: u8 = text.parse().context("parse WMI brightness")?;
        Ok(val.clamp(10, 100))
    }

    pub(super) fn set_wmi_brightness(pct: u8) -> Result<()> {
        let clamped = pct.clamp(10, 100);
        let script = format!(
            "$m = Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods -ErrorAction Stop | Select-Object -First 1; if (-not $m) {{ exit 1 }}; Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{ Timeout = [uint32]0; Brightness = [byte]{clamped} }} -ErrorAction Stop | Out-Null"
        );
        let out = Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .context("set WmiMonitorBrightness")?;
        if !out.status.success() {
            return Err(anyhow!("WmiSetBrightness failed"));
        }
        Ok(())
    }

    fn with_primary_physical_monitors<F, R>(f: F) -> Result<R>
    where
        F: FnOnce(&[PhysicalMonitor]) -> Result<R>,
    {
        unsafe {
            let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if hmon.is_null() {
                return Err(anyhow!("no primary HMONITOR"));
            }
            let mut count: u32 = 0;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) == 0 || count == 0 {
                return Err(anyhow!("no physical monitors"));
            }
            let mut arr = vec![
                PhysicalMonitor {
                    h_physical_monitor: std::ptr::null_mut(),
                    sz_physical_monitor_description: [0u16; 128],
                };
                count as usize
            ];
            if GetPhysicalMonitorsFromHMONITOR(hmon, count, arr.as_mut_ptr()) == 0 {
                return Err(anyhow!("GetPhysicalMonitorsFromHMONITOR failed"));
            }
            let res = f(&arr);
            let _ = DestroyPhysicalMonitors(count, arr.as_ptr());
            res
        }
    }

    fn query_ddc_brightness() -> Result<u8> {
        with_primary_physical_monitors(|mons| {
            for m in mons {
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 0u32;
                let ok = unsafe {
                    GetMonitorBrightness(
                        m.h_physical_monitor,
                        &mut min_b,
                        &mut cur_b,
                        &mut max_b,
                    )
                };
                if ok != 0 && max_b > min_b {
                    let pct = (((cur_b.saturating_sub(min_b)) as f32) / ((max_b - min_b) as f32)
                        * 100.0)
                        .round() as u8;
                    return Ok(pct.clamp(10, 100));
                }
            }
            Err(anyhow!("DDC/CI brightness unsupported"))
        })
    }

    pub(super) fn set_ddc_brightness(pct: u8) -> Result<()> {
        let clamped = pct.clamp(10, 100) as f32 / 100.0;
        with_primary_physical_monitors(|mons| {
            let mut verified = 0usize;
            for m in mons {
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 0u32;
                let ok = unsafe {
                    GetMonitorBrightness(
                        m.h_physical_monitor,
                        &mut min_b,
                        &mut cur_b,
                        &mut max_b,
                    )
                };
                if ok != 0 && max_b > min_b {
                    let target = min_b + (((max_b - min_b) as f32) * clamped).round() as u32;
                    if unsafe { SetMonitorBrightness(m.h_physical_monitor, target) } != 0 {
                        // Many desktop monitors (e.g. locked OSD/sRGB/Game presets) return TRUE
                        // for SetMonitorBrightness while silently ignoring the write. Read back
                        // to confirm the hardware backlight actually moved; otherwise trigger
                        // seamless GPU Gamma brightness fallback!
                        if target.abs_diff(cur_b) <= 2 {
                            verified += 1;
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(90));
                            let mut mn2 = 0u32;
                            let mut after_b = cur_b;
                            let mut mx2 = 0u32;
                            let read_ok = unsafe {
                                GetMonitorBrightness(
                                    m.h_physical_monitor,
                                    &mut mn2,
                                    &mut after_b,
                                    &mut mx2,
                                )
                            };
                            if read_ok != 0 && after_b != cur_b {
                                verified += 1;
                            }
                        }
                    }
                }
            }
            if verified == 0 {
                return Err(anyhow!(
                    "DDC/CI SetMonitorBrightness unsupported or ignored by monitor OSD"
                ));
            }
            Ok(())
        })
    }

    pub(super) fn apply_gamma_ramp_all_monitors(ramp: &[[u16; 256]; 3]) -> Result<usize> {
        let display_driver: Vec<u16> = "DISPLAY".encode_utf16().chain(std::iter::once(0)).collect();
        let mut applied = 0usize;

        unsafe {
            let mut idx: u32 = 0;
            loop {
                let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
                dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
                if EnumDisplayDevicesW(std::ptr::null(), idx, &mut dd, 0) == 0 {
                    break;
                }
                idx += 1;
                if (dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) == 0 {
                    continue;
                }
                let hdc = CreateDCW(
                    display_driver.as_ptr(),
                    dd.DeviceName.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                );
                if !hdc.is_null() {
                    if SetDeviceGammaRamp(hdc, ramp.as_ptr() as *const c_void) != 0 {
                        applied += 1;
                    }
                    DeleteDC(hdc);
                }
            }
            if applied == 0 {
                let hdc = GetDC(std::ptr::null_mut());
                if !hdc.is_null() {
                    if SetDeviceGammaRamp(hdc, ramp.as_ptr() as *const c_void) != 0 {
                        applied += 1;
                    }
                    ReleaseDC(std::ptr::null_mut(), hdc);
                }
            }
        }
        Ok(applied)
    }

    pub(super) fn lock_workstation() -> Result<()> {
        let ok = unsafe { LockWorkStation() };
        if ok == 0 {
            return Err(anyhow!("LockWorkStation failed"));
        }
        Ok(())
    }

    pub(super) fn turn_screen_off() -> Result<()> {
        let ok = unsafe {
            PostMessageW(
                HWND_BROADCAST as HWND,
                WM_SYSCOMMAND,
                SC_MONITORPOWER as WPARAM,
                2 as LPARAM,
            )
        };
        if ok == 0 {
            return Err(anyhow!("PostMessageW(SC_MONITORPOWER) failed"));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use anyhow::anyhow;

    pub(super) fn detect_brightness_backend() -> (BrightnessBackend, u8) {
        (BrightnessBackend::Gamma, 100)
    }
    pub(super) fn set_wmi_brightness(_: u8) -> Result<()> {
        Err(anyhow!("Windows only"))
    }
    pub(super) fn set_ddc_brightness(_: u8) -> Result<()> {
        Err(anyhow!("Windows only"))
    }
    pub(super) fn apply_gamma_ramp_all_monitors(_: &[[u16; 256]; 3]) -> Result<usize> {
        Ok(0)
    }
    pub(super) fn lock_workstation() -> Result<()> {
        Err(anyhow!("Windows only"))
    }
    pub(super) fn turn_screen_off() -> Result<()> {
        Err(anyhow!("Windows only"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eye_care_kelvin_and_gamma_ramp_are_monotonic_and_safe() {
        assert_eq!(eye_care_kelvin(false, 80), 6500);
        assert_eq!(eye_care_kelvin(true, 0), 6500);
        assert_eq!(eye_care_kelvin(true, 100), 2700);

        let (r, g, b) = compute_channel_multipliers(true, 70, Some(30));
        assert!(r >= g && g > b);
        assert!(b >= 0.20);

        let ramp = build_gamma_ramp(r, g, b);
        assert_eq!(ramp[0][0], 0);
        assert!(ramp[0][255] >= ramp[1][255]);
        assert!(ramp[1][255] > ramp[2][255]);
        for channel in &ramp {
            for i in 1..256 {
                assert!(channel[i] >= channel[i - 1]);
            }
        }
    }
}
