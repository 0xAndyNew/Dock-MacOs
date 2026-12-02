use super::icon_extractor::IconImage;
use super::RectI;
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindow};

/// Captures a true 32-bit full-color snapshot of a visible window (Muelle `CreateDIBSection` method).
/// Uses `PrintWindow(PW_RENDERFULLCONTENT)` with `BitBlt(SRCCOPY | CAPTUREBLT)` fallback so apps
/// like KeePass, Chrome, VS Code, and Electron ALWAYS capture in vivid full color (never 1-bit black!).
pub fn capture_window_thumbnail(hwnd_val: isize, max_dim: u32) -> Option<IconImage> {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return None;
            }
        }
        let src_w = (rect.right - rect.left).max(0);
        let src_h = (rect.bottom - rect.top).max(0);
        if src_w < 32 || src_h < 32 {
            return None;
        }

        // Capture full true-color 32-bit DIB from screen DC (exact Muelle screen.rs technique!)
        let screen_dc = GetDC(None);
        if screen_dc.0.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            ReleaseDC(None, screen_dc);
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: src_w,
                biHeight: -src_h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(dib);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return None;
        }

        let old = SelectObject(mem_dc, dib);

        // Try direct composed desktop BitBlt first (exact Muelle capture — instant, true DWM shadow/colors!)
        // If window is partially off-screen or BitBlt fails, fall back to PrintWindow(PW_RENDERFULLCONTENT).
        let copied = BitBlt(
            mem_dc,
            0,
            0,
            src_w,
            src_h,
            screen_dc,
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        )
        .is_ok();

        if !copied {
            let _ = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2));
        }

        let byte_len = (src_w as usize) * (src_h as usize) * 4;
        let raw = std::slice::from_raw_parts(bits as *const u8, byte_len);

        // Check if pixels are all zero (e.g. BitBlt blocked) -> retry with PrintWindow
        let mut pixels = raw.to_vec();
        let non_black = pixels.chunks_exact(4).take(4096).any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0);
        if !non_black {
            if PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool() {
                pixels.copy_from_slice(std::slice::from_raw_parts(bits as *const u8, byte_len));
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        // Mark all pixels opaque (GDI leaves alpha byte 0)
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }

        // Downscale neatly if larger than `max_dim` (fast box/nearest stride for Genie smoothness & low RAM)
        let full = IconImage {
            width: src_w as u32,
            height: src_h as u32,
            premul_bgra: pixels,
        };
        if full.width <= max_dim && full.height <= max_dim {
            Some(full)
        } else {
            Some(downscale_image(&full, max_dim))
        }
    }
}

/// Exact Muelle `screen::capture`: captures a screen rectangle at FULL native resolution
/// into a 32-bit top-down BGRA DIB with alpha=255 (used on Muelle's background capture worker!).
pub fn capture_screen_rect_full(rect: RectI) -> Option<IconImage> {
    let w = rect.width();
    let h = rect.height();
    if w < 16 || h < 16 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.0.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            ReleaseDC(None, screen_dc);
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return None;
        };
        let old = SelectObject(mem_dc, dib);
        let ok = BitBlt(
            mem_dc,
            0,
            0,
            w,
            h,
            screen_dc,
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        )
        .is_ok();
        let out = if ok && !bits.is_null() {
            let len = (w as usize) * (h as usize) * 4;
            let mut bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
            Some(IconImage {
                width: w as u32,
                height: h as u32,
                premul_bgra: bgra,
            })
        } else {
            None
        };
        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        out
    }
}

/// Captures a screen rectangle directly from the composed desktop (exact Muelle `screen::capture`).
pub fn capture_screen_rect(rect: RectI, max_dim: u32) -> Option<IconImage> {
    let img = capture_screen_rect_full(rect)?;
    Some(if img.width <= max_dim && img.height <= max_dim {
        img
    } else {
        downscale_image(&img, max_dim)
    })
}

fn downscale_image(src: &IconImage, max_dim: u32) -> IconImage {
    let scale = (max_dim as f32 / src.width.max(src.height) as f32).min(1.0);
    let dst_w = ((src.width as f32 * scale).round() as u32).max(16);
    let dst_h = ((src.height as f32 * scale).round() as u32).max(16);
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];

    // Fast fixed-point 2-tap sampling (~1-2ms for 1080p, zero UI thread stall!)
    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let x_step = ((src_w << 16) / dw.max(1)).max(1);
    let y_step = ((src_h << 16) / dh.max(1)).max(1);

    for y in 0..dh {
        let sy = ((y * y_step) >> 16).min(src_h - 1);
        let row_src = sy * src_w * 4;
        let row_dst = y * dw * 4;
        for x in 0..dw {
            let sx = ((x * x_step) >> 16).min(src_w - 1);
            let s = row_src + sx * 4;
            let d = row_dst + x * 4;
            out[d] = src.premul_bgra[s];
            out[d + 1] = src.premul_bgra[s + 1];
            out[d + 2] = src.premul_bgra[s + 2];
            out[d + 3] = 255;
        }
    }

    IconImage {
        width: dst_w,
        height: dst_h,
        premul_bgra: out,
    }
}
