//! Zero-allocation Windows GDI monitor capturer with live hardware cursor overlay.
//! Works reliably on both physical displays and IddCx virtual displays (`Root\MttVDD`, etc.).

use anyhow::{bail, Result};

use crate::monitors::DisplayInfo;

#[cfg(windows)]
pub struct MonitorCapturer {
    x: i32,
    y: i32,
    width: usize,
    height: usize,
    screen_dc: windows_sys::Win32::Graphics::Gdi::HDC,
    mem_dc: windows_sys::Win32::Graphics::Gdi::HDC,
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    old_obj: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    dib_ptr: *mut u8,
    rgba_buf: Vec<u8>,
}

#[cfg(windows)]
impl MonitorCapturer {
    pub fn new(display: &DisplayInfo) -> Result<Self> {
        use std::mem::size_of;
        use std::ptr::null_mut;
        use windows_sys::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, GetDC, ReleaseDC, SelectObject,
            BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };

        let width = display.width as usize;
        let height = display.height as usize;
        if width == 0 || height == 0 {
            bail!("invalid display dimensions: {width}x{height}");
        }

        unsafe {
            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                bail!("GetDC(NULL) failed");
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(null_mut(), screen_dc);
                bail!("CreateCompatibleDC failed");
            }

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = width as i32;
            // Negative height = top-down DIB so row 0 is the top scanline.
            bmi.bmiHeader.biHeight = -(height as i32);
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut bits: *mut core::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(null_mut(), screen_dc);
                bail!("CreateDIBSection failed for {width}x{height}");
            }

            let old_obj = SelectObject(mem_dc, bitmap as _);
            Ok(Self {
                x: display.x,
                y: display.y,
                width,
                height,
                screen_dc,
                mem_dc,
                bitmap,
                old_obj,
                dib_ptr: bits as *mut u8,
                rgba_buf: vec![0u8; width * height * 4],
            })
        }
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Zero-copy capture returning the raw top-down 32-bit BGRA DIB slice (`width * height * 4`)
    /// with the live Windows cursor overlaid. Pair with `TileEncoder::encode_bgra_detailed`
    /// so unchanged tiles incur zero BGRA->RGBA conversion overhead.
    pub fn capture_bgra(&mut self) -> Result<&[u8]> {
        use std::mem::size_of;
        use std::ptr::null_mut;
        use windows_sys::Win32::Graphics::Gdi::{
            BitBlt, DeleteObject, CAPTUREBLT, SRCCOPY,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
            ICONINFO,
        };

        unsafe {
            let ok = BitBlt(
                self.mem_dc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.screen_dc,
                self.x,
                self.y,
                SRCCOPY | CAPTUREBLT,
            );
            if ok == 0 {
                bail!("BitBlt screen capture failed");
            }

            // Draw the real Windows mouse cursor (arrow, Word I-beam, resize arrows, etc.).
            let mut ci: CURSORINFO = std::mem::zeroed();
            ci.cbSize = size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) != 0
                && (ci.flags & CURSOR_SHOWING) != 0
                && !ci.hCursor.is_null()
            {
                let rel_x = ci.ptScreenPos.x - self.x;
                let rel_y = ci.ptScreenPos.y - self.y;
                if rel_x >= -64
                    && rel_y >= -64
                    && rel_x < self.width as i32 + 64
                    && rel_y < self.height as i32 + 64
                {
                    let mut ii: ICONINFO = std::mem::zeroed();
                    let (hot_x, hot_y) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                        if !ii.hbmMask.is_null() {
                            DeleteObject(ii.hbmMask as _);
                        }
                        if !ii.hbmColor.is_null() {
                            DeleteObject(ii.hbmColor as _);
                        }
                        (ii.xHotspot as i32, ii.yHotspot as i32)
                    } else {
                        (0, 0)
                    };
                    let _ = DrawIconEx(
                        self.mem_dc,
                        rel_x - hot_x,
                        rel_y - hot_y,
                        ci.hCursor,
                        0,
                        0,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                }
            }

            let total_bytes = self.width * self.height * 4;
            Ok(std::slice::from_raw_parts(self.dib_ptr, total_bytes))
        }
    }

    /// Capture the monitor into an internal RGBA buffer (`width * height * 4` bytes)
    /// and draw the live Windows cursor onto it when the cursor is inside this monitor.
    pub fn capture_rgba(&mut self) -> Result<&[u8]> {
        let total_bytes = self.width * self.height * 4;
        let _ = self.capture_bgra()?;
        unsafe {
            let src = std::slice::from_raw_parts(self.dib_ptr, total_bytes);
            let (src_px, _) = src.as_chunks::<4>();
            let (dst_px, _) = self.rgba_buf.as_chunks_mut::<4>();
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        Ok(&self.rgba_buf)
    }
}

#[cfg(windows)]
impl Drop for MonitorCapturer {
    fn drop(&mut self) {
        use std::ptr::null_mut;
        use windows_sys::Win32::Graphics::Gdi::{
            DeleteDC, DeleteObject, ReleaseDC, SelectObject,
        };
        unsafe {
            if !self.mem_dc.is_null() && !self.old_obj.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap as _);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
            if !self.screen_dc.is_null() {
                ReleaseDC(null_mut(), self.screen_dc);
            }
        }
    }
}

#[cfg(not(windows))]
pub struct MonitorCapturer {
    width: usize,
    height: usize,
    rgba_buf: Vec<u8>,
}

#[cfg(not(windows))]
impl MonitorCapturer {
    pub fn new(display: &DisplayInfo) -> Result<Self> {
        let width = display.width.max(1) as usize;
        let height = display.height.max(1) as usize;
        Ok(Self {
            width,
            height,
            rgba_buf: vec![255u8; width * height * 4],
        })
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn capture_bgra(&mut self) -> Result<&[u8]> {
        Ok(&self.rgba_buf)
    }

    pub fn capture_rgba(&mut self) -> Result<&[u8]> {
        Ok(&self.rgba_buf)
    }
}
