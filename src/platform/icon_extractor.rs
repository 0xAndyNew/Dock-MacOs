use super::macos_icons::{
    frame_in_macos_squircle, macos_control_center_icon, macos_trash_icon, windows_start_icon,
};
use super::to_wide;
use std::collections::HashMap;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, S_OK, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellItemImageFactory, SHCreateItemFromParsingName, SHDefExtractIconW,
    SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetClassLongPtrW, GetIconInfo, SendMessageTimeoutW, GCLP_HICON, HICON, ICON_BIG,
    ICON_SMALL2, SMTO_ABORTIFHUNG, WM_GETICON,
};

/// 32-bit premultiplied BGRA bitmap ready for Direct2D `CreateBitmap`.
#[derive(Debug, Clone)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub premul_bgra: Vec<u8>,
}

pub struct IconCache {
    cache: HashMap<String, IconImage>,
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    /// Loads the authentic high-DPI Windows icon for `path`, automatically cropping excess
    /// transparent padding so small legacy icons and 256x256 modern icons share uniform crisp proportions.
    pub fn get_or_load_path(
        &mut self,
        path: &str,
        fallback_hwnd: Option<isize>,
        macos_squircle: bool,
        dark_mode: bool,
    ) -> IconImage {
        let lower = path.to_ascii_lowercase();
        let key = format!(
            "{}|sq:{}|dk:{}",
            lower, macos_squircle as u8, dark_mode as u8
        );
        if let Some(img) = self.cache.get(&key) {
            return img.clone();
        }

        let raw = extract_best_windows_icon(path, fallback_hwnd)
            .unwrap_or_else(|| generate_fallback_squircle_icon(path));
        let polished = trim_and_normalize_icon(&raw, 160);

        let final_img = if macos_squircle {
            frame_in_macos_squircle(&polished, dark_mode)
        } else {
            polished
        };

        self.cache.insert(key, final_img.clone());
        final_img
    }

    /// Loads the real Windows 11 Shell folder icon (preserving Downloads/Documents special icons!).
    pub fn get_folder_icon(&mut self, folder_path: &str) -> IconImage {
        let key = format!("__win_folder__:{}", folder_path.to_ascii_lowercase());
        if let Some(img) = self.cache.get(&key) {
            return img.clone();
        }
        let raw = extract_shell_parsing_icon(folder_path, 256)
            .or_else(|| extract_shgetfileinfo_icon(folder_path))
            .unwrap_or_else(|| generate_fallback_squircle_icon(folder_path));
        let polished = trim_and_normalize_icon(&raw, 160);
        self.cache.insert(key, polished.clone());
        polished
    }

    pub fn get_start_icon(&mut self) -> IconImage {
        let key = "__win11_start__";
        if let Some(img) = self.cache.get(key) {
            return img.clone();
        }
        let img = windows_start_icon();
        self.cache.insert(key.to_string(), img.clone());
        img
    }

    pub fn get_control_center_icon(&mut self, dark_mode: bool) -> IconImage {
        let key = if dark_mode {
            "__macos_cc_dark__"
        } else {
            "__macos_cc_light__"
        };
        if let Some(img) = self.cache.get(key) {
            return img.clone();
        }
        let img = macos_control_center_icon(dark_mode);
        self.cache.insert(key.to_string(), img.clone());
        img
    }

    /// Loads the real Windows 11 Recycle Bin icon (automatically reflects Empty vs Full!).
    pub fn get_trash_icon(&mut self, is_empty: bool) -> IconImage {
        let key = if is_empty {
            "__trash_empty__"
        } else {
            "__trash_full__"
        };
        if let Some(img) = self.cache.get(key) {
            return img.clone();
        }
        let raw = extract_shell_parsing_icon("::{645FF040-5081-101B-9F08-00AA002F954E}", 256)
            .unwrap_or_else(|| macos_trash_icon(is_empty));
        let polished = trim_and_normalize_icon(&raw, 160);
        self.cache.insert(key.to_string(), polished.clone());
        polished
    }

    pub fn invalidate(&mut self, key: &str) {
        self.cache.remove(&key.to_ascii_lowercase());
        self.cache.remove(key);
    }
}

pub fn extract_icon_for_path(path: &str, fallback_hwnd: Option<isize>) -> Option<IconImage> {
    extract_best_windows_icon(path, fallback_hwnd).map(|raw| trim_and_normalize_icon(&raw, 128))
}

fn extract_best_windows_icon(path: &str, fallback_hwnd: Option<isize>) -> Option<IconImage> {
    if path.eq_ignore_ascii_case("ms-settings:") {
        let settings_exe = r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe";
        if Path::new(settings_exe).exists() {
            if let Some(img) = extract_program_resource_icon(settings_exe, 256)
                .or_else(|| extract_shell_parsing_icon(settings_exe, 256))
            {
                return Some(img);
            }
        }
        return Some(generate_fallback_squircle_icon("Settings"));
    }

    // 1. Muelle's proven strategy: for .exe programs, extract directly from the program's own
    // PE resources via SHDefExtractIconW(256) FIRST! IShellItemImageFactory returns a blank white
    // document page for certain Chrome/Electron/modern executables with PNG icon entries.
    if path.to_ascii_lowercase().ends_with(".exe") {
        if let Some(img) = extract_program_resource_icon(path, 256) {
            return Some(img);
        }
    }

    // 2. Shell ImageFactory at 256x256 (folders, .lnk shortcuts, Recycle Bin, UWP items)
    let shell_img = extract_shell_parsing_icon(path, 256);

    // 3. Live window icon fallback for Java/wrapper apps
    if let Some(hwnd) = fallback_hwnd {
        if let Some(hwnd_img) = extract_icon_from_hwnd(hwnd) {
            match &shell_img {
                Some(si) => {
                    let si_cov = opaque_coverage_ratio(si);
                    if si_cov < 0.14 && opaque_coverage_ratio(&hwnd_img) > 0.25 {
                        return Some(hwnd_img);
                    }
                    return Some(si.clone());
                }
                None => return Some(hwnd_img),
            }
        }
    }

    if let Some(si) = shell_img {
        return Some(si);
    }

    // 4. Fallback: ExtractIconExW & SHGetFileInfoW
    extract_pe_large_icon(path).or_else(|| extract_shgetfileinfo_icon(path))
}

/// Extracts an executable's highest-resolution resource icon via `SHDefExtractIconW` (exact Muelle technique).
fn extract_program_resource_icon(path: &str, size: u32) -> Option<IconImage> {
    let wide = to_wide(path);
    let mut icon = HICON::default();
    unsafe {
        let hr = SHDefExtractIconW(
            PCWSTR(wide.as_ptr()),
            0,
            0,
            Some(&mut icon),
            None,
            size,
        );
        if hr != S_OK || icon.0.is_null() {
            return None;
        }
        let img = hicon_to_premul_bgra(icon);
        let _ = DestroyIcon(icon);
        img
    }
}

/// Shell item icon extractor: `IShellItemImageFactory::GetImage(256x256, SIIGBF_ICONONLY)`.
pub fn extract_shell_parsing_icon(parsing_name: &str, size: i32) -> Option<IconImage> {
    let wide = to_wide(parsing_name);
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbm = factory
            .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY)
            .ok()?;
        let res = hbitmap_to_premul_bgra(hbm);
        let _ = DeleteObject(hbm);
        res
    }
}

fn extract_pe_large_icon(path: &str) -> Option<IconImage> {
    let wide = to_wide(path);
    let mut large = HICON::default();
    unsafe {
        let count = ExtractIconExW(PCWSTR(wide.as_ptr()), 0, Some(&mut large), None, 1);
        if count > 0 && !large.0.is_null() {
            let img = hicon_to_premul_bgra(large);
            let _ = DestroyIcon(large);
            return img;
        }
    }
    None
}

fn extract_shgetfileinfo_icon(path: &str) -> Option<IconImage> {
    let wide = to_wide(path);
    let mut sfi = SHFILEINFOW::default();
    unsafe {
        let ok = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            Default::default(),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ok == 0 || sfi.hIcon.0.is_null() {
            return None;
        }
        let img = hicon_to_premul_bgra(sfi.hIcon);
        let _ = DestroyIcon(sfi.hIcon);
        img
    }
}

fn extract_icon_from_hwnd(hwnd_val: isize) -> Option<IconImage> {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        let mut res_ptr: usize = 0;
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_GETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut res_ptr),
        );
        if res_ptr == 0 {
            let _ = SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(ICON_SMALL2 as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                100,
                Some(&mut res_ptr),
            );
        }
        if res_ptr == 0 {
            res_ptr = GetClassLongPtrW(hwnd, GCLP_HICON);
        }
        if res_ptr == 0 {
            return None;
        }
        hicon_to_premul_bgra(HICON(res_ptr as *mut _))
    }
}

unsafe fn hicon_to_premul_bgra(hicon: HICON) -> Option<IconImage> {
    let mut info = Default::default();
    if GetIconInfo(hicon, &mut info).is_err() {
        return None;
    }
    let img = if !info.hbmColor.0.is_null() {
        hbitmap_to_premul_bgra(info.hbmColor)
    } else {
        None
    };
    if !info.hbmColor.0.is_null() {
        let _ = DeleteObject(info.hbmColor);
    }
    if !info.hbmMask.0.is_null() {
        let _ = DeleteObject(info.hbmMask);
    }
    img
}

unsafe fn hbitmap_to_premul_bgra(hbm: HBITMAP) -> Option<IconImage> {
    let mut bmp = BITMAP::default();
    if GetObjectW(
        hbm,
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut BITMAP as *mut _),
    ) == 0
    {
        return None;
    }

    let w = bmp.bmWidth.max(0) as u32;
    let h = bmp.bmHeight.max(0) as u32;
    if w == 0 || h == 0 {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let hdc = CreateCompatibleDC(None);
    if hdc.0.is_null() {
        return None;
    }

    let lines = GetDIBits(
        hdc,
        hbm,
        0,
        h,
        Some(pixels.as_mut_ptr() as *mut _),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);

    if lines == 0 {
        return None;
    }

    let has_any_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
    if !has_any_alpha {
        for p in pixels.chunks_exact_mut(4) {
            if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                p[3] = 255;
            }
        }
    } else {
        for p in pixels.chunks_exact_mut(4) {
            let a = p[3] as u16;
            if a < 255 {
                p[0] = ((p[0] as u16 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u16 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u16 * a + 127) / 255) as u8;
            }
        }
    }

    Some(IconImage {
        width: w,
        height: h,
        premul_bgra: pixels,
    })
}

fn opaque_coverage_ratio(img: &IconImage) -> f32 {
    if img.width == 0 || img.height == 0 {
        return 0.0;
    }
    let total = (img.width * img.height) as f32;
    let non_empty = img
        .premul_bgra
        .chunks_exact(4)
        .filter(|p| p[3] > 20)
        .count() as f32;
    non_empty / total
}

/// Crops excess transparent padding around any Windows icon and re-centers it cleanly inside
/// a uniform `target_size x target_size` canvas with 6% breathing room and smooth bilinear resampling.
/// Makes legacy 32x32 apps and modern 256x256 apps look equally crisp, balanced, and native!
pub fn trim_and_normalize_icon(src: &IconImage, target_size: u32) -> IconImage {
    if src.width == 0 || src.height == 0 {
        return src.clone();
    }

    let mut min_x = src.width;
    let mut min_y = src.height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for y in 0..src.height {
        for x in 0..src.width {
            let a = src.premul_bgra[((y * src.width + x) * 4 + 3) as usize];
            if a > 12 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    if min_x > max_x || min_y > max_y {
        return src.clone();
    }

    let crop_w = (max_x - min_x + 1) as f32;
    let crop_h = (max_y - min_y + 1) as f32;
    let pad = target_size as f32 * 0.06;
    let avail = target_size as f32 - pad * 2.0;
    let scale = avail / crop_w.max(crop_h).max(1.0);

    let dst_w = crop_w * scale;
    let dst_h = crop_h * scale;
    let off_x = (target_size as f32 - dst_w) * 0.5;
    let off_y = (target_size as f32 - dst_h) * 0.5;

    let mut out = vec![0u8; (target_size * target_size * 4) as usize];

    for y in 0..target_size {
        let fy = (y as f32 + 0.5 - off_y) / scale;
        if fy < 0.0 || fy >= crop_h {
            continue;
        }
        let sy = (min_y as f32 + fy).clamp(0.0, (src.height - 1) as f32);
        let sy0 = sy.floor() as u32;
        let sy1 = (sy0 + 1).min(src.height - 1);
        let ty = sy - sy0 as f32;

        for x in 0..target_size {
            let fx = (x as f32 + 0.5 - off_x) / scale;
            if fx < 0.0 || fx >= crop_w {
                continue;
            }
            let sx = (min_x as f32 + fx).clamp(0.0, (src.width - 1) as f32);
            let sx0 = sx.floor() as u32;
            let sx1 = (sx0 + 1).min(src.width - 1);
            let tx = sx - sx0 as f32;

            let sample = |px: u32, py: u32| -> [f32; 4] {
                let i = ((py * src.width + px) * 4) as usize;
                [
                    src.premul_bgra[i] as f32,
                    src.premul_bgra[i + 1] as f32,
                    src.premul_bgra[i + 2] as f32,
                    src.premul_bgra[i + 3] as f32,
                ]
            };

            let p00 = sample(sx0, sy0);
            let p10 = sample(sx1, sy0);
            let p01 = sample(sx0, sy1);
            let p11 = sample(sx1, sy1);

            let dst_idx = ((y * target_size + x) * 4) as usize;
            for ch in 0..4 {
                let top = p00[ch] * (1.0 - tx) + p10[ch] * tx;
                let bot = p01[ch] * (1.0 - tx) + p11[ch] * tx;
                out[dst_idx + ch] = (top * (1.0 - ty) + bot * ty).clamp(0.0, 255.0) as u8;
            }
        }
    }

    IconImage {
        width: target_size,
        height: target_size,
        premul_bgra: out,
    }
}

/// Generates a clean macOS-style gradient squircle icon only if an exe has no shell icon at all.
pub fn generate_fallback_squircle_icon(label: &str) -> IconImage {
    let size = 96u32;
    let mut bgra = vec![0u8; (size * size * 4) as usize];

    let hash = label
        .bytes()
        .fold(5381u32, |acc, b| acc.wrapping_mul(33).wrapping_add(b as u32));
    let palettes: &[(u8, u8, u8)] = &[
        (255, 132, 46),
        (214, 90, 175),
        (110, 200, 62),
        (60, 148, 255),
        (95, 80, 250),
        (225, 195, 70),
    ];
    let (b0, g0, r0) = palettes[(hash as usize) % palettes.len()];

    let half = size as f32 * 0.5;
    let rad = half * 0.86;
    for y in 0..size {
        for x in 0..size {
            let nx = ((x as f32 + 0.5 - half) / rad).abs();
            let ny = ((y as f32 + 0.5 - half) / rad).abs();
            let d = (nx.powf(4.5) + ny.powf(4.5)).powf(1.0 / 4.5);
            let alpha = ((1.02 - d) * 28.0).clamp(0.0, 1.0);
            if alpha > 0.0 {
                let v_grad = 1.08 - (y as f32 / size as f32) * 0.24;
                let a = (alpha * 255.0) as u8;
                let idx = ((y * size + x) * 4) as usize;
                bgra[idx] = (((b0 as f32 * v_grad).min(255.0)) * alpha) as u8;
                bgra[idx + 1] = (((g0 as f32 * v_grad).min(255.0)) * alpha) as u8;
                bgra[idx + 2] = (((r0 as f32 * v_grad).min(255.0)) * alpha) as u8;
                bgra[idx + 3] = a;
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}
