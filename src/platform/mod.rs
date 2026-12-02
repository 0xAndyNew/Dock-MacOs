pub mod drag_drop;
pub mod dwm_thumbnail;
pub mod icon_extractor;
pub mod macos_icons;
pub mod monitors;
pub mod recycle_bin;
pub mod search_index;
pub mod system_info;
pub mod taskbar;
pub mod tray_bridge;
pub mod window_tracker;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, RECT};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_LWIN, VK_RWIN,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink, SLGP_RAWPATH};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, SetForegroundWindow, ASFW_ANY, SW_SHOWNORMAL,
};

/// Signed integer rectangle supporting negative multi-monitor coordinates (e.g. y = -43).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RectI {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn intersects(&self, other: &RectI) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
}

impl From<RECT> for RectI {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

impl From<RectI> for RECT {
    fn from(r: RectI) -> Self {
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn from_wide_slice(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

pub unsafe fn from_pwstr(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.0.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len))
}

/// Returns `true` when Windows is currently set to Dark Mode.
pub fn is_windows_dark_mode() -> bool {
    unsafe {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let value_name = to_wide("AppsUseLightTheme");
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok()
        {
            let mut data: u32 = 0;
            let mut data_size = std::mem::size_of::<u32>() as u32;
            let mut reg_type = REG_DWORD;
            let res = RegQueryValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut reg_type),
                Some(&mut data as *mut u32 as *mut u8),
                Some(&mut data_size),
            );
            let _ = RegCloseKey(hkey);
            if res.is_ok() {
                return data == 0;
            }
        }
    }
    true
}

/// Launches an application, folder, URI (`ms-settings:`, `shell:RecycleBinFolder`, `shell:AppsFolder\<AUMID>`), or document.
pub fn shell_open(target: &str, args: Option<&str>) {
    if target.to_ascii_lowercase().starts_with("shell:appsfolder\\") {
        let verb = to_wide("open");
        let file = to_wide("explorer.exe");
        let params = to_wide(target);
        unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }
    let verb = to_wide("open");
    let file = to_wide(target);
    let params = args.map(to_wide);
    unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            params.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Launches a classic Win32 or packaged WindowsApps/UWP application reliably.
/// When `aumid` is known and `path` points inside the ACL-protected `Program Files\WindowsApps`
/// directory (or no longer exists after a Microsoft Store auto-update), launches via `shell:AppsFolder\<AUMID>`.
pub fn launch_app(path: &str, args: Option<&str>, aumid: Option<&str>) {
    if let Some(id) = aumid.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = path.to_ascii_lowercase();
        let is_protected_windowsapps = lower.contains("\\program files\\windowsapps\\");
        let is_apps_folder = lower.starts_with("shell:appsfolder\\");
        let is_uri = lower.starts_with("ms-settings:") || lower.starts_with("shell:");
        let missing_on_disk = !is_uri && !std::path::Path::new(path).exists();
        if is_protected_windowsapps || is_apps_folder || missing_on_disk {
            let apps_uri = format!("shell:AppsFolder\\{}", id);
            shell_open(&apps_uri, None);
            return;
        }
    }
    shell_open(path, args);
}

/// Opens a file with a specific application executable (macOS drag-file-onto-Dock-icon behavior).
pub fn open_file_with_app(app_path: &str, file_path: &str) {
    let quoted = format!("\"{}\"", file_path);
    shell_open(app_path, Some(&quoted));
}

/// Opens Windows File Explorer with the target file selected (macOS "Reveal in Finder").
pub fn reveal_in_explorer(path: &str) {
    let args = format!("/select,\"{}\"", path);
    shell_open("explorer.exe", Some(&args));
}

/// Sends a keyboard chord (e.g. Win+S for Search, Win+N for Notification Center, Win+A for Quick Settings)
/// with proper hardware scan codes and `KEYEVENTF_EXTENDEDKEY` for Win keys.
pub fn send_key_chord(keys: &[VIRTUAL_KEY]) {
    let mut inputs = Vec::with_capacity(keys.len() * 2);
    for &vk in keys {
        let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
        let ext = if vk == VK_LWIN || vk == VK_RWIN {
            KEYEVENTF_EXTENDEDKEY
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: ext,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    for &vk in keys.iter().rev() {
        let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
        let ext = if vk == VK_LWIN || vk == VK_RWIN {
            KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
        } else {
            KEYEVENTF_KEYUP
        };
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: ext,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Opens the Windows 11 Start Menu reliably even when an elevated window (Task Manager, Admin Terminal)
/// or Settings is in the foreground, and defers slightly past `WM_LBUTTONUP` so the trailing mouse-up
/// never dismisses the Start Menu as it opens!
pub fn open_start_menu_reliable(dock_hwnd: HWND) {
    let hwnd_raw = dock_hwnd.0 as isize;
    std::thread::spawn(move || {
        // Wait for WM_LBUTTONUP to completely drain from the Windows input queue
        std::thread::sleep(std::time::Duration::from_millis(35));
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            // Take focus briefly onto our own non-elevated Dock HWND so UIPI never drops VK_LWIN!
            let _ = SetForegroundWindow(HWND(hwnd_raw as *mut _));
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
        send_key_chord(&[VK_LWIN]);
    });
}


/// Copies UTF-8 text to the Windows clipboard (`CF_UNICODETEXT`).
pub fn copy_text_to_clipboard(text: &str) -> bool {
    let wide = to_wide(text);
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            return false;
        };
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr as *mut u16, wide.len());
        let _ = GlobalUnlock(hmem);

        if OpenClipboard(HWND::default()).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(13, HANDLE(hmem.0)).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

/// Reads UTF-16 text from the Windows clipboard (`CF_UNICODETEXT`), if present.
pub fn read_text_from_clipboard() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let result = GetClipboardData(13).ok().and_then(|h| {
            let ptr = GlobalLock(HGLOBAL(h.0));
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            let p16 = ptr as *const u16;
            while len < 4096 && *p16.add(len) != 0 {
                len += 1;
            }
            let txt = String::from_utf16_lossy(std::slice::from_raw_parts(p16, len));
            let _ = GlobalUnlock(HGLOBAL(h.0));
            Some(txt)
        });
        let _ = CloseClipboard();
        result
    }
}

/// Resolves a Windows `.lnk` shortcut to `(target_path, optional_arguments)`.
/// Returns `None` if `path` is not a `.lnk` file or cannot be resolved (e.g. UWP-only shell links).
pub fn resolve_shortcut_target(path: &str) -> Option<(String, Option<String>)> {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide_lnk = to_wide(path);
        persist.Load(PCWSTR(wide_lnk.as_ptr()), STGM_READ).ok()?;

        let mut target_buf = [0u16; 1024];
        let _ = link.GetPath(&mut target_buf, std::ptr::null_mut(), 0);
        let mut target = from_wide_slice(&target_buf).trim().to_string();
        if target.is_empty() {
            let mut raw_buf = [0u16; 1024];
            let _ = link.GetPath(&mut raw_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
            target = from_wide_slice(&raw_buf).trim().to_string();
        }
        if target.is_empty() {
            return None;
        }

        let mut args_buf = [0u16; 1024];
        let _ = link.GetArguments(&mut args_buf);
        let args_str = from_wide_slice(&args_buf).trim().to_string();
        let args = if args_str.is_empty() {
            None
        } else {
            Some(args_str)
        };
        Some((target, args))
    }
}

/// Extracts the real executable filename from Squirrel/Electron shortcut arguments such as
/// `--processStart Discord.exe` or `--processStart="Slack.exe"`.
pub fn extract_process_start_exe(args: &str) -> Option<String> {
    let lower = args.to_ascii_lowercase();
    let markers = ["--processstart=", "--processstart ", "--processstartandwait=", "--processstartandwait "];
    for marker in markers {
        if let Some(pos) = lower.find(marker) {
            let rest = args[pos + marker.len()..].trim_start();
            let raw_val = if let Some(after_quote) = rest.strip_prefix('"') {
                after_quote.split('"').next().unwrap_or("")
            } else {
                rest.split_whitespace().next().unwrap_or("")
            };
            let trimmed = raw_val.trim().trim_matches('"');
            if !trimmed.is_empty() {
                let fname = std::path::Path::new(trimmed)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(trimmed);
                if !fname.is_empty() {
                    return Some(fname.to_ascii_lowercase());
                }
            }
        }
    }
    None
}
