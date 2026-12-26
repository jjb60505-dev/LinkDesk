//! Monitor-scoped reverse input injector for Extended Virtual Display.
//! Maps normalized `(nx, ny)` coordinates from the viewer `<canvas>` strictly onto
//! the streamed host monitor's bounding rectangle inside Windows' virtual desktop.

use anyhow::{bail, Result};
use linkdesk_proto::{DisplayInputEvent, PeerGuiAction};

use crate::monitors::DisplayInfo;

/// Map pixel coordinates `(x, y)` (either in screenshot coordinate space `coord_width x coord_height`
/// or native monitor pixels) into normalized `(0.0..=1.0, 0.0..=1.0)` inside `monitor`.
pub fn map_pixel_to_normalized(
    x: i32,
    y: i32,
    monitor: &DisplayInfo,
    coord_width: Option<u32>,
    coord_height: Option<u32>,
) -> (f32, f32) {
    let w = coord_width.filter(|&v| v > 0).unwrap_or(monitor.width).max(1);
    let h = coord_height.filter(|&v| v > 0).unwrap_or(monitor.height).max(1);
    let nx = (x as f32 / (w.saturating_sub(1).max(1) as f32)).clamp(0.0, 1.0);
    let ny = (y as f32 / (h.saturating_sub(1).max(1) as f32)).clamp(0.0, 1.0);
    (nx, ny)
}

/// Parse common human-readable key names ("ctrl", "alt", "shift", "win", "enter", "f5", "a", "1")
/// into Win32 Virtual-Key codes (`VK_*`).
pub fn parse_vk_code(raw: &str) -> Option<u16> {
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "ctrl" | "control" | "lctrl" => Some(0x11),
        "shift" | "lshift" => Some(0x10),
        "alt" | "menu" | "lalt" => Some(0x12),
        "win" | "meta" | "super" | "lwin" | "cmd" => Some(0x5B),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "backspace" | "bs" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "space" => Some(0x20),
        "up" | "arrowup" => Some(0x26),
        "down" | "arrowdown" => Some(0x28),
        "left" | "arrowleft" => Some(0x25),
        "right" | "arrowright" => Some(0x27),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        _ => {
            let mut chars = k.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            match ch {
                'a'..='z' => Some((ch as u8 - b'a' + 0x41) as u16),
                '0'..='9' => Some((ch as u8 - b'0' + 0x30) as u16),
                '-' => Some(0xBD),
                '=' => Some(0xBB),
                '[' => Some(0xDB),
                ']' => Some(0xDD),
                '\\' => Some(0xDC),
                ';' => Some(0xBA),
                '\'' => Some(0xDE),
                ',' => Some(0xBC),
                '.' => Some(0xBE),
                '/' => Some(0xBF),
                '`' => Some(0xC0),
                _ => None,
            }
        }
    }
}

/// Pure geometry helper mapping normalized `(nx, ny)` inside `monitor` into Windows
/// `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` `0..=65535` integer coordinates.
pub fn map_normalized_to_virtual_desktop(
    nx: f32,
    ny: f32,
    monitor: &DisplayInfo,
    virtual_bounds: (i32, i32, i32, i32),
) -> (i32, i32) {
    let cx = nx.clamp(0.0, 1.0);
    let cy = ny.clamp(0.0, 1.0);
    let target_x = monitor.x as f64 + (cx as f64) * (monitor.width.saturating_sub(1) as f64);
    let target_y = monitor.y as f64 + (cy as f64) * (monitor.height.saturating_sub(1) as f64);

    let (vx, vy, vw, vh) = virtual_bounds;
    let denom_x = (vw - 1).max(1) as f64;
    let denom_y = (vh - 1).max(1) as f64;
    let abs_x = (((target_x - vx as f64) * 65535.0) / denom_x).round() as i32;
    let abs_y = (((target_y - vy as f64) * 65535.0) / denom_y).round() as i32;
    (abs_x.clamp(0, 65535), abs_y.clamp(0, 65535))
}

/// Inject a reverse input event strictly inside `monitor` on the host Windows desktop.
#[cfg(windows)]
pub fn inject_display_input(monitor: &DisplayInfo, event: &DisplayInputEvent) {
    use std::mem::size_of;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    unsafe {
        let vbounds = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        );

        let send_move = |nx: f32, ny: f32| {
            let (ax, ay) = map_normalized_to_virtual_desktop(nx, ny, monitor, vbounds);
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: ax,
                        dy: ay,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            SendInput(1, &input, size_of::<INPUT>() as i32);
        };

        match *event {
            DisplayInputEvent::MouseMove { nx, ny } => {
                send_move(nx, ny);
            }
            DisplayInputEvent::MouseButton {
                nx,
                ny,
                button,
                pressed,
            } => {
                send_move(nx, ny);
                let flag = match (button, pressed) {
                    (0, true) => MOUSEEVENTF_LEFTDOWN,
                    (0, false) => MOUSEEVENTF_LEFTUP,
                    (1, true) => MOUSEEVENTF_RIGHTDOWN,
                    (1, false) => MOUSEEVENTF_RIGHTUP,
                    (2, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (2, false) => MOUSEEVENTF_MIDDLEUP,
                    _ => return,
                };
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: 0,
                            dwFlags: flag,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                SendInput(1, &input, size_of::<INPUT>() as i32);
            }
            DisplayInputEvent::MouseWheel { nx, ny, dx, dy } => {
                send_move(nx, ny);
                if dy != 0 {
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: dy as u32,
                                dwFlags: MOUSEEVENTF_WHEEL,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, size_of::<INPUT>() as i32);
                }
                if dx != 0 {
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: dx as u32,
                                dwFlags: MOUSEEVENTF_HWHEEL,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, size_of::<INPUT>() as i32);
                }
            }
            DisplayInputEvent::Key { vk_code, pressed } => {
                if vk_code == 0 {
                    return;
                }
                let input = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk_code,
                            wScan: 0,
                            dwFlags: if pressed { 0 } else { KEYEVENTF_KEYUP },
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                SendInput(1, &input, size_of::<INPUT>() as i32);
            }
            DisplayInputEvent::RequestKeyframe => {}
        }
    }
}

#[cfg(not(windows))]
pub fn inject_display_input(_monitor: &DisplayInfo, _event: &DisplayInputEvent) {}

/// Inject a high-level Agent GUI action (click, move, drag, scroll, Unicode text, hotkey)
/// scoped to `monitor` on the host Windows desktop.
#[cfg(windows)]
pub fn inject_gui_action(monitor: &DisplayInfo, action: &PeerGuiAction) -> Result<()> {
    use std::mem::size_of;
    use std::thread::sleep;
    use std::time::Duration;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    };

    fn parse_button(name: &str) -> u8 {
        match name.trim().to_ascii_lowercase().as_str() {
            "right" | "r" => 1,
            "middle" | "m" => 2,
            _ => 0,
        }
    }

    match action {
        PeerGuiAction::Click {
            x,
            y,
            button,
            double,
            coord_width,
            coord_height,
            ..
        } => {
            let (nx, ny) = map_pixel_to_normalized(*x, *y, monitor, *coord_width, *coord_height);
            let btn = parse_button(button);
            let clicks = if *double { 2 } else { 1 };
            for i in 0..clicks {
                inject_display_input(
                    monitor,
                    &DisplayInputEvent::MouseButton {
                        nx,
                        ny,
                        button: btn,
                        pressed: true,
                    },
                );
                sleep(Duration::from_millis(18));
                inject_display_input(
                    monitor,
                    &DisplayInputEvent::MouseButton {
                        nx,
                        ny,
                        button: btn,
                        pressed: false,
                    },
                );
                if i + 1 < clicks {
                    sleep(Duration::from_millis(45));
                }
            }
            Ok(())
        }
        PeerGuiAction::Move {
            x,
            y,
            coord_width,
            coord_height,
            ..
        } => {
            let (nx, ny) = map_pixel_to_normalized(*x, *y, monitor, *coord_width, *coord_height);
            inject_display_input(monitor, &DisplayInputEvent::MouseMove { nx, ny });
            Ok(())
        }
        PeerGuiAction::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
            button,
            coord_width,
            coord_height,
            ..
        } => {
            let (sx, sy) =
                map_pixel_to_normalized(*from_x, *from_y, monitor, *coord_width, *coord_height);
            let (ex, ey) =
                map_pixel_to_normalized(*to_x, *to_y, monitor, *coord_width, *coord_height);
            let btn = parse_button(button);
            inject_display_input(
                monitor,
                &DisplayInputEvent::MouseButton {
                    nx: sx,
                    ny: sy,
                    button: btn,
                    pressed: true,
                },
            );
            let steps = 10;
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                let nx = sx + (ex - sx) * t;
                let ny = sy + (ey - sy) * t;
                inject_display_input(monitor, &DisplayInputEvent::MouseMove { nx, ny });
                sleep(Duration::from_millis(12));
            }
            inject_display_input(
                monitor,
                &DisplayInputEvent::MouseButton {
                    nx: ex,
                    ny: ey,
                    button: btn,
                    pressed: false,
                },
            );
            Ok(())
        }
        PeerGuiAction::Scroll {
            x,
            y,
            delta_y,
            coord_width,
            coord_height,
            ..
        } => {
            let (nx, ny) = match (x, y) {
                (Some(px), Some(py)) => {
                    map_pixel_to_normalized(*px, *py, monitor, *coord_width, *coord_height)
                }
                _ => (0.5, 0.5),
            };
            let wheel_units = if delta_y.abs() <= 20 {
                delta_y.saturating_mul(120)
            } else {
                *delta_y
            };
            inject_display_input(
                monitor,
                &DisplayInputEvent::MouseWheel {
                    nx,
                    ny,
                    dx: 0,
                    dy: wheel_units,
                },
            );
            Ok(())
        }
        PeerGuiAction::TypeText { text } => {
            if text.is_empty() {
                return Ok(());
            }
            for unit in text.encode_utf16() {
                let inputs = [
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: 0,
                                wScan: unit,
                                dwFlags: KEYEVENTF_UNICODE,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    },
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: 0,
                                wScan: unit,
                                dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    },
                ];
                unsafe {
                    SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32);
                }
            }
            Ok(())
        }
        PeerGuiAction::Hotkey { keys } => {
            if keys.is_empty() {
                bail!("hotkey keys cannot be empty");
            }
            let mut vks = Vec::with_capacity(keys.len());
            for k in keys {
                let Some(vk) = parse_vk_code(k) else {
                    bail!("不支持的按键名称: {k}");
                };
                vks.push(vk);
            }
            for &vk in &vks {
                inject_display_input(
                    monitor,
                    &DisplayInputEvent::Key {
                        vk_code: vk,
                        pressed: true,
                    },
                );
                sleep(Duration::from_millis(12));
            }
            sleep(Duration::from_millis(25));
            for &vk in vks.iter().rev() {
                inject_display_input(
                    monitor,
                    &DisplayInputEvent::Key {
                        vk_code: vk,
                        pressed: false,
                    },
                );
                sleep(Duration::from_millis(10));
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
pub fn inject_gui_action(_monitor: &DisplayInfo, _action: &PeerGuiAction) -> Result<()> {
    bail!("GUI automation is only supported on Windows hosts")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_normalized_coords_strictly_inside_secondary_monitor() {
        // Primary: 0..1920 x 0..1200; Virtual Secondary on right: 1920..3840 x 0..1080
        let mon = DisplayInfo {
            id: r"\\.\DISPLAY2".into(),
            friendly_name: "虚拟扩展屏 (DISPLAY2)".into(),
            adapter_name: "Virtual Display Driver".into(),
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
            is_primary: false,
            is_virtual: true,
        };
        let vbounds = (0, 0, 3840, 1200);

        // Top-left corner of secondary monitor -> x = 1920/3839 * 65535 ≈ 32776, y = 0
        let (ax0, ay0) = map_normalized_to_virtual_desktop(0.0, 0.0, &mon, vbounds);
        assert!((ax0 - 32776).abs() <= 2);
        assert_eq!(ay0, 0);

        // Bottom-right corner -> clamped strictly to secondary right edge
        let (ax1, ay1) = map_normalized_to_virtual_desktop(1.5, 1.5, &mon, vbounds);
        assert_eq!(ax1, 65535);
        assert!((ay1 - ((1079.0_f64 * 65535.0_f64) / 1199.0_f64).round() as i32).abs() <= 2);

        // Negative values clamp to 0.0 (never leak left onto primary monitor)
        let (ax_neg, _) = map_normalized_to_virtual_desktop(-0.5, 0.5, &mon, vbounds);
        assert_eq!(ax_neg, ax0);
    }

    #[test]
    fn maps_scaled_screenshot_pixels_and_parses_hotkeys() {
        let mon = DisplayInfo {
            id: r"\\.\DISPLAY1".into(),
            friendly_name: "Primary".into(),
            adapter_name: "GPU".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            is_primary: true,
            is_virtual: false,
        };
        // Center of 1280x720 screenshot -> normalized ~ (0.5, 0.5)
        let (nx, ny) = map_pixel_to_normalized(640, 360, &mon, Some(1280), Some(720));
        assert!((nx - 0.5).abs() < 0.01);
        assert!((ny - 0.5).abs() < 0.01);

        assert_eq!(parse_vk_code("ctrl"), Some(0x11));
        assert_eq!(parse_vk_code("ALT"), Some(0x12));
        assert_eq!(parse_vk_code("Enter"), Some(0x0D));
        assert_eq!(parse_vk_code("f5"), Some(0x74));
        assert_eq!(parse_vk_code("s"), Some(0x53));
        assert_eq!(parse_vk_code("unknown_key_xyz"), None);
    }
}
