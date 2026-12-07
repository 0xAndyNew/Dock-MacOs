use super::macos_icons::{
    frame_in_macos_squircle, macos_control_center_icon, macos_spotlight_icon, macos_trash_icon,
    macos_tray_icon, windows_start_icon,
};
use super::{
    from_wide_slice, infer_windowsapps_aumid_from_path, read_app_exec_link,
    resolve_moved_versioned_exe, to_wide,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, S_OK, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName,
    SHDefExtractIconW, SHGetFileInfoW, ShellLink, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    SHGFI_USEFILEATTRIBUTES, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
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
    fallback_keys: HashSet<String>,
    /// Timed retry schedule for icons that fell back to placeholders (e.g. during fast 0-delay
    /// Windows logon before Explorer's Shell Icon Cache finishes initializing).
    retry_after: HashMap<String, (Instant, u8)>,
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
            fallback_keys: HashSet::new(),
            retry_after: HashMap::new(),
        }
    }

    fn should_retry_fallback(&self, key: &str, force_now: bool) -> bool {
        if !self.fallback_keys.contains(key) {
            return false;
        }
        if force_now {
            return true;
        }
        self.retry_after
            .get(key)
            .map(|(when, attempts)| *attempts < 5 && Instant::now() >= *when)
            .unwrap_or(false)
    }

    fn record_fallback_result(&mut self, key: &str, is_fallback: bool) {
        if is_fallback {
            self.fallback_keys.insert(key.to_string());
            let prev_attempts = self.retry_after.get(key).map(|(_, n)| *n).unwrap_or(0);
            let next_attempts = prev_attempts.saturating_add(1);
            let delay_secs = match next_attempts {
                1 => 2,
                2 => 5,
                3 => 10,
                _ => 20,
            };
            self.retry_after.insert(
                key.to_string(),
                (Instant::now() + Duration::from_secs(delay_secs), next_attempts),
            );
        } else {
            self.fallback_keys.remove(key);
            self.retry_after.remove(key);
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
        self.get_or_load_app(path, None, fallback_hwnd, macos_squircle, dark_mode)
    }

    /// Loads an app icon with full UWP/MSIX `shell:AppsFolder\<AUMID>`, App Execution Alias (`wt.exe`),
    /// Squirrel auto-update path, and live `HWND` fallback so pinned/running apps never lose their icon.
    pub fn get_or_load_app(
        &mut self,
        path: &str,
        aumid: Option<&str>,
        fallback_hwnd: Option<isize>,
        macos_squircle: bool,
        dark_mode: bool,
    ) -> IconImage {
        self.get_or_load_app_with_status(path, aumid, fallback_hwnd, macos_squircle, dark_mode)
            .0
    }

    /// Same as `get_or_load_app`, also returning `is_real` (`true` when extracted natively, `false`
    /// when currently displaying a temporary fallback placeholder awaiting boot/HWND retry).
    pub fn get_or_load_app_with_status(
        &mut self,
        path: &str,
        aumid: Option<&str>,
        fallback_hwnd: Option<isize>,
        macos_squircle: bool,
        dark_mode: bool,
    ) -> (IconImage, bool) {
        let lower = path.to_ascii_lowercase();
        let aumid_norm = aumid
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let key = match &aumid_norm {
            Some(id) => format!(
                "{}|aumid:{}|sq:{}|dk:{}",
                lower, id, macos_squircle as u8, dark_mode as u8
            ),
            None => format!(
                "{}|sq:{}|dk:{}",
                lower, macos_squircle as u8, dark_mode as u8
            ),
        };
        if let Some(img) = self.cache.get(&key) {
            // If we previously cached a fallback squircle (e.g. at early Windows logon before Shell
            // was ready, or while an app was closed), retry on backoff or when a live HWND appears!
            if !self.should_retry_fallback(&key, fallback_hwnd.is_some()) {
                return (img.clone(), !self.fallback_keys.contains(&key));
            }
        }

        let extracted = extract_best_app_icon(path, aumid, fallback_hwnd);
        let is_fallback = extracted.is_none();
        let raw = extracted.unwrap_or_else(|| generate_fallback_squircle_icon(path));
        let polished = trim_and_normalize_icon(&raw, 160);

        let final_img = if macos_squircle {
            frame_in_macos_squircle(&polished, dark_mode)
        } else {
            polished
        };

        self.record_fallback_result(&key, is_fallback);
        self.cache.insert(key, final_img.clone());
        (final_img, !is_fallback)
    }

    /// Loads the real Windows 11 Shell folder icon (preserving Downloads/Documents special icons!).
    /// Automatically retries if Windows Shell wasn't ready yet at boot, and falls back to the
    /// genuine Windows generic folder icon rather than a blank colored square.
    pub fn get_folder_icon(&mut self, folder_path: &str) -> IconImage {
        self.get_folder_icon_with_status(folder_path).0
    }

    /// Same as `get_folder_icon`, also returning `is_real` so GPU caches refresh automatically
    /// once a boot-time fallback upgrades to the real Shell folder icon.
    pub fn get_folder_icon_with_status(&mut self, folder_path: &str) -> (IconImage, bool) {
        let key = format!("__win_folder__:{}", folder_path.to_ascii_lowercase());
        if let Some(img) = self.cache.get(&key) {
            if !self.should_retry_fallback(&key, false) {
                return (img.clone(), !self.fallback_keys.contains(&key));
            }
        }
        let extracted = extract_shell_parsing_icon(folder_path, 256)
            .or_else(|| extract_shgetfileinfo_icon(folder_path));
        let is_fallback = extracted.is_none();
        let raw = extracted
            .or_else(extract_generic_folder_icon)
            .unwrap_or_else(|| generate_fallback_squircle_icon(folder_path));
        let polished = trim_and_normalize_icon(&raw, 160);
        self.record_fallback_result(&key, is_fallback);
        self.cache.insert(key, polished.clone());
        (polished, !is_fallback)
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

    pub fn get_tray_icon(&mut self, dark_mode: bool) -> IconImage {
        let key = if dark_mode {
            "__macos_tray_dark__"
        } else {
            "__macos_tray_light__"
        };
        if let Some(img) = self.cache.get(key) {
            return img.clone();
        }
        let img = macos_tray_icon(dark_mode);
        self.cache.insert(key.to_string(), img.clone());
        img
    }

    pub fn get_spotlight_icon(&mut self, dark_mode: bool) -> IconImage {
        let key = if dark_mode {
            "__macos_spotlight_dark__"
        } else {
            "__macos_spotlight_light__"
        };
        if let Some(img) = self.cache.get(key) {
            return img.clone();
        }
        let img = macos_spotlight_icon(dark_mode);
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

pub fn extract_icon_for_app(
    path: &str,
    aumid: Option<&str>,
    fallback_hwnd: Option<isize>,
) -> Option<IconImage> {
    extract_best_app_icon(path, aumid, fallback_hwnd).map(|raw| trim_and_normalize_icon(&raw, 128))
}

fn expand_windows_env_vars(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    let mut out = String::with_capacity(trimmed.len());
    let mut rest = trimmed;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let var_name = &after_start[..end];
            if !var_name.is_empty() {
                if let Ok(val) = std::env::var(var_name) {
                    out.push_str(&val);
                    rest = &after_start[end + 1..];
                    continue;
                }
            }
            out.push('%');
            out.push_str(var_name);
            out.push('%');
            rest = &after_start[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.replace('/', "\\")
}

/// Resolves a `.lnk` shortcut into `(Option<(icon_file_path, icon_index)>, Option<target_exe_path>)`.
fn resolve_lnk_shortcut(lnk_path: &str) -> Option<(Option<(String, i32)>, Option<String>)> {
    let wide = to_wide(lnk_path);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut icon_buf = [0u16; 520];
        let mut icon_idx: i32 = 0;
        let custom_icon = if link.GetIconLocation(&mut icon_buf, &mut icon_idx).is_ok() {
            let p = expand_windows_env_vars(&from_wide_slice(&icon_buf));
            if !p.is_empty() && Path::new(&p).exists() {
                Some((p, icon_idx))
            } else {
                None
            }
        } else {
            None
        };

        let mut target_buf = [0u16; 520];
        let target_path = if link
            .GetPath(&mut target_buf, std::ptr::null_mut(), 0)
            .is_ok()
        {
            let p = expand_windows_env_vars(&from_wide_slice(&target_buf));
            if !p.is_empty() && Path::new(&p).exists() {
                Some(p)
            } else {
                None
            }
        } else {
            None
        };

        Some((custom_icon, target_path))
    }
}

fn extract_from_resource_file(path: &str, icon_index: i32) -> Option<IconImage> {
    let mut boxed_fallback: Option<IconImage> = None;
    for candidate in [
        extract_program_resource_icon_at(path, icon_index, 256),
        extract_program_resource_icon_at(path, icon_index, 64),
        extract_pe_large_icon_at(path, icon_index),
    ] {
        if let Some(img) = candidate {
            if !is_shell_boxed_tiny_icon(&img) {
                return Some(img);
            }
            if boxed_fallback.is_none() {
                boxed_fallback = Some(img);
            }
        }
    }
    boxed_fallback
        .map(|img| strip_shell_box_frame(&img).unwrap_or(img))
}

fn extract_best_app_icon(
    path: &str,
    aumid: Option<&str>,
    fallback_hwnd: Option<isize>,
) -> Option<IconImage> {
    let effective_path = resolve_moved_versioned_exe(path).unwrap_or_else(|| path.to_string());
    let lower = effective_path.to_ascii_lowercase();

    // For generic Windows host executables (`mmc.exe`, `rundll32.exe`) or protected-process placeholders,
    // prefer the live window's own icon (`WM_GETICON` / `GCLP_HICON`) first (e.g. Device Manager, Sound, Services).
    let fname = Path::new(&effective_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if effective_path.is_empty()
        || lower.starts_with("hwnd-pid:")
        || matches!(fname.as_str(), "mmc.exe" | "rundll32.exe")
    {
        if let Some(hwnd) = fallback_hwnd {
            if let Some(img) = extract_icon_from_hwnd(hwnd) {
                return Some(img);
            }
        }
    }

    // Resolve 0-byte WindowsApps App Execution Aliases (e.g. `%LOCALAPPDATA%\Microsoft\WindowsApps\wt.exe`)
    // directly to their official `(AUMID, real_target_exe)` so they NEVER turn into blank colored squircles!
    let exec_link = read_app_exec_link(&effective_path);
    let alias_exe = exec_link
        .as_ref()
        .map(|(_, exe)| exe.as_str())
        .filter(|s| !s.is_empty() && Path::new(s).exists());
    let resolved_aumid = aumid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| exec_link.as_ref().map(|(id, _)| id.clone()))
        .or_else(|| infer_windowsapps_aumid_from_path(&effective_path));

    if let Some(target_exe) = alias_exe {
        if let Some(img) = extract_from_resource_file(target_exe, 0) {
            return Some(img);
        }
    }

    let mut aumid_boxed_fallback: Option<IconImage> = None;
    if let Some(ref id) = resolved_aumid {
        let is_uri = lower.starts_with("ms-settings:") || lower.starts_with("shell:");
        let exists_on_disk = !is_uri && Path::new(&effective_path).exists();
        if exists_on_disk
            && (lower.ends_with(".exe") || lower.ends_with(".ico") || lower.ends_with(".dll"))
        {
            if let Some(img) = extract_from_resource_file(&effective_path, 0) {
                return Some(img);
            }
        }
        let apps_uri = format!("shell:AppsFolder\\{}", id);
        if let Some(img) = extract_shell_parsing_icon(&apps_uri, 256) {
            if !is_shell_boxed_tiny_icon(&img) {
                return Some(img);
            }
            aumid_boxed_fallback = Some(strip_shell_box_frame(&img).unwrap_or(img));
        }
    }

    extract_best_windows_icon(&effective_path, fallback_hwnd).or(aumid_boxed_fallback)
}

fn extract_best_windows_icon(path: &str, fallback_hwnd: Option<isize>) -> Option<IconImage> {
    if path.eq_ignore_ascii_case("ms-settings:") {
        let settings_exe = r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe";
        if Path::new(settings_exe).exists() {
            if let Some(img) = extract_from_resource_file(settings_exe, 0)
                .or_else(|| extract_shell_parsing_icon(settings_exe, 256))
            {
                return Some(img);
            }
        }
        return Some(generate_fallback_squircle_icon("Settings"));
    }

    let lower = path.to_ascii_lowercase();

    // 0. If pinned item is a `.lnk` shortcut (e.g. Desktop shortcut), resolve its real icon source
    //    or target `.exe` FIRST so Windows Shell never wraps a legacy 32/48px icon inside a giant white page!
    if lower.ends_with(".lnk") {
        if let Some((custom_icon, target_exe)) = resolve_lnk_shortcut(path) {
            if let Some((ic_path, ic_idx)) = custom_icon {
                if let Some(img) = extract_from_resource_file(&ic_path, ic_idx) {
                    return Some(img);
                }
            }
            if let Some(target) = target_exe {
                if let Some(img) = extract_from_resource_file(&target, 0) {
                    return Some(img);
                }
            }
        }
    }

    // 0b. If pinned item is a `.url` Internet Shortcut (Steam / Epic Games), resolve its explicit
    //     `IconFile=` + `IconIndex=` directly so game icons never render as generic browser globes!
    if lower.ends_with(".url") {
        if let Some((_, Some((ic_path, ic_idx)))) = crate::platform::parse_url_shortcut_info(path) {
            if let Some(img) = extract_from_resource_file(&ic_path, ic_idx) {
                return Some(img);
            }
        }
    }

    // 1. For .exe / .ico / .dll programs, extract directly from the file's own icon resources FIRST!
    //    Avoids IShellItemImageFactory returning a blank white document frame around 32/48px icons.
    if lower.ends_with(".exe") || lower.ends_with(".ico") || lower.ends_with(".dll") {
        if let Some(img) = extract_from_resource_file(path, 0) {
            return Some(img);
        }
    }

    // 2. Shell ImageFactory at 256x256 (folders, UWP items, shortcuts, Recycle Bin)
    let shell_img = extract_shell_parsing_icon(path, 256);
    let shell_is_boxed = shell_img
        .as_ref()
        .map_or(false, is_shell_boxed_tiny_icon);

    // 3. Live window icon fallback for Java/Electron/wrapper apps (and whenever Shell boxed the icon!)
    if let Some(hwnd) = fallback_hwnd {
        if let Some(hwnd_img) = extract_icon_from_hwnd(hwnd) {
            if !is_shell_boxed_tiny_icon(&hwnd_img) {
                match &shell_img {
                    Some(si) if !shell_is_boxed => {
                        let si_cov = opaque_coverage_ratio(si);
                        if si_cov < 0.14 && opaque_coverage_ratio(&hwnd_img) > 0.25 {
                            return Some(hwnd_img);
                        }
                        return Some(si.clone());
                    }
                    _ => return Some(hwnd_img),
                }
            }
        }
    }

    // If Shell returned a clean unboxed 256x256 icon, use it directly
    if let Some(ref si) = shell_img {
        if !shell_is_boxed {
            return Some(si.clone());
        }
    }

    // 4. Fallback: ExtractIconExW & SHGetFileInfoW (NEVER discard a real icon to fall back to a blank squircle!)
    let mut legacy_boxed: Option<IconImage> = None;
    if let Some(img) = extract_pe_large_icon_at(path, 0) {
        if !is_shell_boxed_tiny_icon(&img) {
            return Some(img);
        }
        legacy_boxed = Some(img);
    }
    if let Some(img) = extract_shgetfileinfo_icon(path) {
        if !is_shell_boxed_tiny_icon(&img) {
            return Some(img);
        }
        if legacy_boxed.is_none() {
            legacy_boxed = Some(img);
        }
    }

    // 5. Last resort: strip the uniform white/gray Shell box frame around a tiny centered emblem!
    if let Some(si) = shell_img {
        if let Some(unboxed) = strip_shell_box_frame(&si) {
            return Some(unboxed);
        }
        return Some(si);
    }
    if let Some(img) = legacy_boxed {
        return Some(strip_shell_box_frame(&img).unwrap_or(img));
    }

    None
}

/// Extracts an executable's highest-resolution resource icon via `SHDefExtractIconW` (exact Muelle technique).
fn extract_program_resource_icon_at(path: &str, icon_index: i32, size: u32) -> Option<IconImage> {
    let wide = to_wide(path);
    let mut icon = HICON::default();
    unsafe {
        let hr = SHDefExtractIconW(
            PCWSTR(wide.as_ptr()),
            icon_index,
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

/// Shell item icon extractor: `IShellItemImageFactory::GetImage(256x256, SIIGBF_ICONONLY)`
/// with automatic `SIIGBF_BIGGERSIZEOK` fallback for Store/UWP/shortcut items that reject `SIIGBF_ICONONLY`.
pub fn extract_shell_parsing_icon(parsing_name: &str, size: i32) -> Option<IconImage> {
    let wide = to_wide(parsing_name);
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbm = factory
            .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY)
            .or_else(|_| factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_BIGGERSIZEOK))
            .ok()?;
        let res = hbitmap_to_premul_bgra(hbm, None);
        let _ = DeleteObject(hbm);
        res
    }
}

fn extract_pe_large_icon_at(path: &str, icon_index: i32) -> Option<IconImage> {
    let wide = to_wide(path);
    let mut large = HICON::default();
    unsafe {
        let count = ExtractIconExW(PCWSTR(wide.as_ptr()), icon_index, Some(&mut large), None, 1);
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

/// Extracts Windows' built-in generic folder icon without requiring a specific path on disk.
fn extract_generic_folder_icon() -> Option<IconImage> {
    let wide = to_wide("folder");
    let mut sfi = SHFILEINFOW::default();
    unsafe {
        let ok = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_DIRECTORY,
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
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
    let mask = if !info.hbmMask.0.is_null() {
        Some(info.hbmMask)
    } else {
        None
    };
    let img = if !info.hbmColor.0.is_null() {
        hbitmap_to_premul_bgra(info.hbmColor, mask)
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

unsafe fn read_raw_dib_bgra(hbm: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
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
    Some((w, h, pixels))
}

unsafe fn hbitmap_to_premul_bgra(hbm: HBITMAP, hbm_mask: Option<HBITMAP>) -> Option<IconImage> {
    let (w, h, mut pixels) = read_raw_dib_bgra(hbm)?;

    let has_any_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
    if !has_any_alpha {
        // Legacy Windows icons (16/24/32-bit without alpha channel) store transparency in `hbmMask`!
        let mask_pixels = hbm_mask
            .and_then(|mh| read_raw_dib_bgra(mh))
            .filter(|(mw, mh, _)| *mw == w && *mh >= h)
            .map(|(_, _, data)| data);

        if let Some(mp) = mask_pixels {
            for (p, m) in pixels.chunks_exact_mut(4).zip(mp.chunks_exact(4)) {
                // In Win32 AND-mask: white (255) = transparent, black (0) = opaque
                if m[0] > 128 && m[1] > 128 && m[2] > 128 {
                    p[0] = 0;
                    p[1] = 0;
                    p[2] = 0;
                    p[3] = 0;
                } else {
                    p[3] = 255;
                }
            }
        } else {
            for p in pixels.chunks_exact_mut(4) {
                if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                    p[3] = 255;
                }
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

/// Detects Windows Shell's infamous 256x256 light-gray/white bordered page wrapping a tiny 16–48px icon.
/// Returns `Some((bg_b, bg_g, bg_r, fg_min_x, fg_min_y, fg_max_x, fg_max_y))` when detected.
fn detect_shell_box_frame(img: &IconImage) -> Option<(u8, u8, u8, u32, u32, u32, u32)> {
    if img.width < 64
        || img.height < 64
        || img.premul_bgra.len() < (img.width * img.height * 4) as usize
    {
        return None;
    }
    let mut min_x = img.width;
    let mut min_y = img.height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in 0..img.height {
        for x in 0..img.width {
            let a = img.premul_bgra[((y * img.width + x) * 4 + 3) as usize];
            if a > 12 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return None;
    }
    let crop_w = max_x - min_x + 1;
    let crop_h = max_y - min_y + 1;
    if crop_w < (img.width * 7) / 10 || crop_h < (img.height * 7) / 10 {
        return None;
    }

    let inset = (crop_w.min(crop_h) / 10).max(4);
    let sample_pts = [
        (min_x + inset, min_y + inset),
        (max_x.saturating_sub(inset), min_y + inset),
        (min_x + inset, max_y.saturating_sub(inset)),
        (max_x.saturating_sub(inset), max_y.saturating_sub(inset)),
    ];
    let mut sum = [0u32; 3];
    let mut corners = [[0u8; 3]; 4];
    for (idx, (sx, sy)) in sample_pts.into_iter().enumerate() {
        let i = ((sy * img.width + sx) * 4) as usize;
        let a = img.premul_bgra[i + 3];
        if a < 180 {
            return None;
        }
        let b = img.premul_bgra[i];
        let g = img.premul_bgra[i + 1];
        let r = img.premul_bgra[i + 2];
        let cmin = b.min(g).min(r);
        let cmax = b.max(g).max(r);
        // Must be a bright neutral light-gray/white page surface
        if cmin < 190 || (cmax - cmin) > 24 {
            return None;
        }
        corners[idx] = [b, g, r];
        sum[0] += b as u32;
        sum[1] += g as u32;
        sum[2] += r as u32;
    }
    let bg = [(sum[0] / 4) as u8, (sum[1] / 4) as u8, (sum[2] / 4) as u8];
    for c in corners {
        if c[0].abs_diff(bg[0]) > 20 || c[1].abs_diff(bg[1]) > 20 || c[2].abs_diff(bg[2]) > 20 {
            return None;
        }
    }

    // Scan interior (skipping the outer 7% page border ring) for actual non-background icon pixels
    let ring_x = (crop_w * 7 / 100).max(3);
    let ring_y = (crop_h * 7 / 100).max(3);
    let ix0 = min_x + ring_x;
    let ix1 = max_x.saturating_sub(ring_x);
    let iy0 = min_y + ring_y;
    let iy1 = max_y.saturating_sub(ring_y);
    if ix0 >= ix1 || iy0 >= iy1 {
        return None;
    }

    let mut fg_min_x = img.width;
    let mut fg_min_y = img.height;
    let mut fg_max_x = 0u32;
    let mut fg_max_y = 0u32;
    for y in iy0..=iy1 {
        for x in ix0..=ix1 {
            let i = ((y * img.width + x) * 4) as usize;
            let a = img.premul_bgra[i + 3];
            if a < 30 {
                continue;
            }
            let diff = img.premul_bgra[i].abs_diff(bg[0]) as u32
                + img.premul_bgra[i + 1].abs_diff(bg[1]) as u32
                + img.premul_bgra[i + 2].abs_diff(bg[2]) as u32;
            if diff > 45 {
                fg_min_x = fg_min_x.min(x);
                fg_min_y = fg_min_y.min(y);
                fg_max_x = fg_max_x.max(x);
                fg_max_y = fg_max_y.max(y);
            }
        }
    }
    if fg_min_x > fg_max_x || fg_min_y > fg_max_y {
        return None;
    }
    let fg_w = fg_max_x - fg_min_x + 1;
    let fg_h = fg_max_y - fg_min_y + 1;
    // Tiny centered icon inside huge uniform white/gray box (< 48% width & height)
    if fg_w <= (crop_w * 48) / 100 && fg_h <= (crop_h * 48) / 100 && fg_w >= 6 && fg_h >= 6 {
        Some((bg[0], bg[1], bg[2], fg_min_x, fg_min_y, fg_max_x, fg_max_y))
    } else {
        None
    }
}

fn is_shell_boxed_tiny_icon(img: &IconImage) -> bool {
    detect_shell_box_frame(img).is_some()
}

fn strip_shell_box_frame(img: &IconImage) -> Option<IconImage> {
    let (bg_b, bg_g, bg_r, x0, y0, x1, y1) = detect_shell_box_frame(img)?;
    let pad = 2u32;
    let sx0 = x0.saturating_sub(pad);
    let sy0 = y0.saturating_sub(pad);
    let sx1 = (x1 + pad).min(img.width - 1);
    let sy1 = (y1 + pad).min(img.height - 1);
    let out_w = sx1 - sx0 + 1;
    let out_h = sy1 - sy0 + 1;
    let mut out = vec![0u8; (out_w * out_h * 4) as usize];

    for y in 0..out_h {
        for x in 0..out_w {
            let si = (((sy0 + y) * img.width + (sx0 + x)) * 4) as usize;
            let b = img.premul_bgra[si];
            let g = img.premul_bgra[si + 1];
            let r = img.premul_bgra[si + 2];
            let a = img.premul_bgra[si + 3];
            let diff = b.abs_diff(bg_b) as u32 + g.abs_diff(bg_g) as u32 + r.abs_diff(bg_r) as u32;
            // Keep non-background pixels cleanly; make outer box background transparent
            if a > 20 && diff > 24 {
                let di = ((y * out_w + x) * 4) as usize;
                out[di] = b;
                out[di + 1] = g;
                out[di + 2] = r;
                out[di + 3] = a;
            }
        }
    }
    Some(IconImage {
        width: out_w,
        height: out_h,
        premul_bgra: out,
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
