//! Host-side GUI Vision (screenshot PNG capture) and controlled SendInput action execution
//! for LinkDesk Agent Compute Bridge. Strictly gated behind host opt-in `allow_gui_control=true`.

use anyhow::{bail, Context, Result};
use base64::Engine;
use chrono::Utc;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{resize, FilterType};
use image::{ColorType, ImageEncoder, RgbaImage};
use linkdesk_display_engine::{inject_gui_action, list_displays, DisplayInfo, MonitorCapturer};
use linkdesk_proto::{PeerGuiAction, PeerScreenshotResponse};

fn pick_monitor(monitor_index: Option<u32>) -> Result<(DisplayInfo, u32, u32)> {
    let displays = list_displays();
    if displays.is_empty() {
        bail!("未检测到可用的主机显示器");
    }
    let total = displays.len() as u32;
    if let Some(idx) = monitor_index {
        let Some(mon) = displays.get(idx as usize) else {
            bail!("显示器索引 {idx} 超出范围（共 {total} 个显示器）");
        };
        return Ok((mon.clone(), idx, total));
    }
    if let Some((idx, mon)) = displays.iter().enumerate().find(|(_, d)| d.is_primary) {
        return Ok((mon.clone(), idx as u32, total));
    }
    Ok((displays[0].clone(), 0, total))
}

/// Capture a single PNG screenshot of the selected host display, scaled to `max_width` pixels
/// while preserving crisp UI text legibility for multimodal AI Agents.
pub async fn capture_host_screenshot(
    monitor_index: Option<u32>,
    max_width: u32,
) -> Result<PeerScreenshotResponse> {
    let clamped_max = max_width.clamp(320, 2560);
    tokio::task::spawn_blocking(move || {
        let (mon, actual_idx, total) = pick_monitor(monitor_index)?;
        let mut capturer = MonitorCapturer::new(&mon)?;
        let rgba = capturer.capture_rgba()?.to_vec();
        let native_w = mon.width;
        let native_h = mon.height;

        let img = RgbaImage::from_raw(native_w, native_h, rgba)
            .context("构建截屏 RGBA 缓冲区失败")?;

        let out_img = if native_w > clamped_max {
            let target_h = ((native_h as f64) * (clamped_max as f64) / (native_w as f64))
                .round()
                .max(1.0) as u32;
            resize(&img, clamped_max, target_h, FilterType::Triangle)
        } else {
            img
        };

        let out_w = out_img.width();
        let out_h = out_img.height();
        let mut png_bytes = Vec::with_capacity((out_w * out_h / 3) as usize);
        let encoder = PngEncoder::new_with_quality(
            &mut png_bytes,
            CompressionType::Fast,
            PngFilter::Sub,
        );
        encoder
            .write_image(out_img.as_raw(), out_w, out_h, ColorType::Rgba8.into())
            .context("编码截屏 PNG 失败")?;

        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
        Ok(PeerScreenshotResponse {
            width: out_w,
            height: out_h,
            native_width: native_w,
            native_height: native_h,
            monitor_index: actual_idx,
            monitor_name: mon.friendly_name,
            monitor_count: total,
            mime_type: "image/png".into(),
            data_base64,
            captured_at: Utc::now(),
        })
    })
    .await
    .context("截屏任务意外中断")?
}

/// Execute a single GUI mouse/keyboard action on the host desktop.
pub async fn execute_host_gui_action(action: PeerGuiAction) -> Result<String> {
    let monitor_index = match &action {
        PeerGuiAction::Click { monitor_index, .. }
        | PeerGuiAction::Move { monitor_index, .. }
        | PeerGuiAction::Drag { monitor_index, .. }
        | PeerGuiAction::Scroll { monitor_index, .. } => *monitor_index,
        PeerGuiAction::TypeText { .. } | PeerGuiAction::Hotkey { .. } => None,
    };
    let desc = summarize_gui_action(&action);
    tokio::task::spawn_blocking(move || {
        let (mon, _, _) = pick_monitor(monitor_index)?;
        inject_gui_action(&mon, &action)
    })
    .await
    .context("GUI 操控任务意外中断")??;
    Ok(desc)
}

pub fn summarize_gui_action(action: &PeerGuiAction) -> String {
    match action {
        PeerGuiAction::Click {
            x,
            y,
            button,
            double,
            ..
        } => format!(
            "[GUI] {}({},{}, btn={})",
            if *double { "double_click" } else { "click" },
            x,
            y,
            button
        ),
        PeerGuiAction::Move { x, y, .. } => format!("[GUI] move({x},{y})"),
        PeerGuiAction::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
            button,
            ..
        } => format!("[GUI] drag({from_x},{from_y} -> {to_x},{to_y}, btn={button})"),
        PeerGuiAction::Scroll { delta_y, .. } => format!("[GUI] scroll(delta_y={delta_y})"),
        PeerGuiAction::TypeText { text } => {
            let preview: String = text.chars().take(48).collect();
            format!("[GUI] type_text(\"{preview}\")")
        }
        PeerGuiAction::Hotkey { keys } => format!("[GUI] hotkey({})", keys.join("+")),
    }
}
