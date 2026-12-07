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
use windows::core::{Interface, BSTR, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HGLOBAL, HWND, RECT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, IPersistFile, IServiceProvider,
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    STGM_READ,
};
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
use windows::Win32::UI::Shell::{
    IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellLinkDataList, IShellLinkW,
    IShellWindows, ShellExecuteExW, ShellLink, ShellWindows, CSIDL_DESKTOP,
    SEE_MASK_FLAG_LOG_USAGE, SEE_MASK_UNICODE, SHELLEXECUTEINFOW, SID_STopLevelBrowser,
    SLDF_RUNAS_USER, SLGP_RAWPATH, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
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

/// Returns `true` when the current process is running elevated (Administrator privileges).
/// Used to enable UIPI-safe `WM_DROPFILES` / `WM_CLOSE` message filters so MacDock works
/// seamlessly in BOTH Standard User and Administrator modes!
pub fn is_process_elevated() -> bool {
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

/// Allows essential Explorer/Installer Win32 messages (`WM_DROPFILES`, `WM_COPYDATA`,
/// `WM_COPYGLOBALDATA`, `WM_CLOSE`) to cross Windows UIPI boundaries when MacDock is
/// running elevated (Administrator), so dragging files from Explorer and upgrading from
/// a standard-user `MacDock-Setup.exe` both work cleanly.
pub fn allow_uipi_messages_for_window(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, MSGFLT_ALLOW, WM_CLOSE, WM_COPYDATA, WM_DROPFILES,
    };
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    unsafe {
        for msg in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA, WM_CLOSE] {
            let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
        }
    }
}

/// Returns `true` when Windows 11 desktop glass transparency is active:
/// "Transparency effects" (`EnableTransparency`) is ON and Energy Saver is OFF.
/// When `false`, `HostBackdropBrush` renders solid black on Windows 11, so the Dock
/// must draw clean solid light/dark glass instead of attaching a host backdrop brush.
pub fn is_windows_transparency_enabled() -> bool {
    unsafe {
        // Check Windows Energy Saver / Battery Saver (`SystemStatusFlag & 1`)
        use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut pwr = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut pwr).is_ok() && (pwr.SystemStatusFlag & 1) != 0 {
            return false;
        }

        // Check Settings -> Personalization -> Colors -> Transparency effects
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let value_name = to_wide("EnableTransparency");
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
            let mut data: u32 = 1;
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
                return data != 0;
            }
        }
    }
    true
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

/// Computes the proper working directory (`lpDirectory`) for `ShellExecuteW`:
/// - For executable/file paths on disk (not `.lnk`, not directories, not URIs), returns the file's
///   parent folder so apps never inherit MacDock's own CWD (`System32`, `Downloads`, etc.).
/// - For `.lnk` shortcuts, returns `None` so Windows Shell honors the shortcut's own `Start in` directory.
/// - For URIs (`ms-settings:`, `shell:`, `http:`) and folders, returns `None`.
pub fn infer_launch_working_dir(target: &str) -> Option<String> {
    let trimmed = target.trim().trim_matches('"');
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || lower.ends_with(".lnk")
        || lower.starts_with("shell:")
        || lower.starts_with("ms-settings:")
        || lower.contains("://")
    {
        return None;
    }
    let path = std::path::Path::new(trimmed);
    if path.is_dir() {
        return None;
    }
    let parent = path.parent()?;
    if parent.as_os_str().is_empty() || !parent.is_dir() {
        return None;
    }
    Some(parent.to_string_lossy().into_owned())
}

/// Delegates execution directly to the running Windows Desktop Explorer (`explorer.exe`) via
/// `IShellWindows` -> `SWC_DESKTOP` -> `IShellBrowser` -> `IShellFolderViewDual` -> `IShellDispatch2::ShellExecute`.
///
/// This opens applications 100% identically to double-clicking in Windows Explorer / Start Menu:
/// - Exact parent process (`explorer.exe`) and Explorer's standard environment & security token.
/// - Native Windows default verb, `.lnk` `Start in`, `ShowCmd` (Maximized/Normal), and `Run as administrator` UAC.
/// - Native handling of `shell:AppsFolder\<AUMID>`, `ms-settings:`, folders, URLs, `.bat`, `.msc`, `.cpl`.
unsafe fn try_explorer_shell_execute(
    file: &str,
    args: Option<&str>,
    work_dir: Option<&str>,
) -> bool {
    let Ok(shell_windows) =
        CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_LOCAL_SERVER)
    else {
        return false;
    };
    let mut desktop_hwnd = 0i32;
    let loc = VARIANT::from(CSIDL_DESKTOP as i32);
    let empty = VARIANT::default();
    let Ok(disp) = shell_windows.FindWindowSW(
        &loc,
        &empty,
        SWC_DESKTOP,
        &mut desktop_hwnd,
        SWFO_NEEDDISPATCH,
    ) else {
        return false;
    };
    let Ok(sp) = disp.cast::<IServiceProvider>() else {
        return false;
    };
    let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
        return false;
    };
    let Ok(view) = browser.QueryActiveShellView() else {
        return false;
    };
    let Ok(bg_disp) = view.GetItemObject::<IDispatch>(SVGIO_BACKGROUND) else {
        return false;
    };
    let Ok(folder_view) = bg_disp.cast::<IShellFolderViewDual>() else {
        return false;
    };
    let Ok(app_disp) = folder_view.Application() else {
        return false;
    };
    let Ok(shell_dispatch) = app_disp.cast::<IShellDispatch2>() else {
        return false;
    };

    let bstr_file = BSTR::from(file);
    let v_args = args.map(VARIANT::from).unwrap_or_default();
    let v_dir = work_dir.map(VARIANT::from).unwrap_or_default();
    let v_verb = VARIANT::default(); // empty -> native Windows default verb
    let v_show = VARIANT::from(SW_SHOWNORMAL.0);

    shell_dispatch
        .ShellExecute(&bstr_file, &v_args, &v_dir, &v_verb, &v_show)
        .is_ok()
}

/// Native Win32 launcher using `ShellExecuteExW` with `lpVerb = NULL` (Windows default verb)
/// and `SEE_MASK_FLAG_LOG_USAGE`. Returns `true` on success; when `verb` is `None` and Windows
/// reports `ERROR_ELEVATION_REQUIRED` (740), automatically retries with `"runas"` UAC elevation.
unsafe fn shell_execute_ex_fallback(
    file: &str,
    args: Option<&str>,
    work_dir: Option<&str>,
    verb: Option<&str>,
) -> bool {
    let w_file = to_wide(file);
    let w_args = args.map(to_wide);
    let w_dir = work_dir.map(to_wide);
    let w_verb = verb.map(to_wide);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_LOG_USAGE | SEE_MASK_UNICODE,
        hwnd: HWND::default(),
        lpVerb: w_verb
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpFile: PCWSTR(w_file.as_ptr()),
        lpParameters: w_args
            .as_ref()
            .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        lpDirectory: w_dir
            .as_ref()
            .map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    if ShellExecuteExW(&mut sei).is_ok() {
        return true;
    }
    if verb.is_none() {
        let err = windows::Win32::Foundation::GetLastError().0;
        // ERROR_ELEVATION_REQUIRED (740): app/game manifest or compatibility requires Admin UAC
        if err == 740 {
            let runas = to_wide("runas");
            sei.lpVerb = PCWSTR(runas.as_ptr());
            return ShellExecuteExW(&mut sei).is_ok();
        }
    }
    false
}

fn shell_open_impl(target: &str, args: Option<&str>) {
    let lower = target.to_ascii_lowercase();
    let (actual_file, actual_args, work_dir) = if lower.starts_with("shell:appsfolder\\") {
        ("explorer.exe".to_string(), Some(target.to_string()), None)
    } else {
        (
            target.to_string(),
            args.map(str::to_string),
            infer_launch_working_dir(target),
        )
    };

    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);

        // When MacDock runs as a standard (non-elevated) user, call native ShellExecuteExW directly!
        // It runs at medium integrity, preserves `.lnk` arguments / Start-in / ShowCmd / UAC flags
        // (crucial for Riot Games / League of Legends / game launchers), and reports real errors.
        if !is_process_elevated() {
            if !shell_execute_ex_fallback(
                &actual_file,
                actual_args.as_deref(),
                work_dir.as_deref(),
                None,
            ) {
                let _ = try_explorer_shell_execute(
                    &actual_file,
                    actual_args.as_deref(),
                    work_dir.as_deref(),
                );
            }
            return;
        }

        // When MacDock runs elevated (Admin), de-elevate normal apps through Explorer's shell —
        // EXCEPT shortcuts explicitly marked "Run as administrator", which launch cleanly via ShellExecuteExW.
        // For `.lnk` shortcuts with custom arguments (e.g. League of Legends.lnk), pass the resolved
        // target/args/working-dir to Explorer so IShellDispatch2 never drops embedded `.lnk` arguments!
        if lower.ends_with(".lnk") && actual_args.is_none() {
            if shortcut_is_runas(&actual_file) {
                let _ = shell_execute_ex_fallback(&actual_file, None, None, None);
                return;
            }
            if let Some((lnk_target, lnk_args)) = resolve_shortcut_target(&actual_file) {
                if std::path::Path::new(&lnk_target).exists() {
                    let lnk_wd = resolve_shortcut_working_dir(&actual_file)
                        .or_else(|| infer_launch_working_dir(&lnk_target));
                    if try_explorer_shell_execute(
                        &lnk_target,
                        lnk_args.as_deref(),
                        lnk_wd.as_deref(),
                    ) {
                        return;
                    }
                }
            }
        }

        if !try_explorer_shell_execute(
            &actual_file,
            actual_args.as_deref(),
            work_dir.as_deref(),
        ) {
            let _ = shell_execute_ex_fallback(
                &actual_file,
                actual_args.as_deref(),
                work_dir.as_deref(),
                None,
            );
        }
    }
}

/// Returns `true` when `path` can be launched elevated via Windows `"runas"` UAC verb
/// (desktop executables, shortcuts, scripts, consoles — excluding non-elevatable URIs).
pub fn can_launch_as_admin(path: &str) -> bool {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !(lower.starts_with("ms-settings:")
        || lower.starts_with("shell:")
        || lower.starts_with("http://")
        || lower.starts_with("https://"))
}

/// Launches an application or shortcut elevated with Windows Administrator privileges (`"runas"` verb),
/// matching Windows right-click -> "Run as administrator" on a detached STA background thread.
pub fn launch_app_as_admin(path: &str, args: Option<&str>) {
    let (resolved_path, args_owned) =
        if let Some((riot_target, riot_args)) = resolve_riot_client_launch(path, args) {
            (riot_target, riot_args)
        } else {
            let lower = path.to_ascii_lowercase();
            let is_uri = lower.starts_with("ms-settings:")
                || lower.starts_with("shell:")
                || lower.contains("://");
            let rp = if !is_uri && !std::path::Path::new(path).exists() {
                resolve_moved_versioned_exe(path)
                    .or_else(|| heal_missing_pinned_path("", path))
                    .unwrap_or_else(|| path.to_string())
            } else {
                path.to_string()
            };
            (rp, args.map(str::to_string))
        };

    let work_dir = infer_launch_working_dir(&resolved_path);
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    std::thread::spawn(move || {
        let com_ok = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok()
        };
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            shell_execute_ex_fallback(
                &resolved_path,
                args_owned.as_deref(),
                work_dir.as_deref(),
                Some("runas"),
            );
        }
        if com_ok {
            unsafe {
                CoUninitialize();
            }
        }
    });
}

/// Launches an application, folder, URI (`ms-settings:`, `shell:RecycleBinFolder`, `shell:AppsFolder\<AUMID>`),
/// or document synchronously on the current STA thread (used by `MacDock-Setup` right before exiting).
pub fn shell_open_sync(target: &str, args: Option<&str>) {
    shell_open_impl(target, args);
}

/// Launches an application, folder, URI (`ms-settings:`, `shell:RecycleBinFolder`, `shell:AppsFolder\<AUMID>`),
/// or document identically to Windows Explorer on a detached STA background thread so slow/network/DDE/UAC
/// launches never stall or freeze the Dock UI thread.
pub fn shell_open(target: &str, args: Option<&str>) {
    let target_owned = target.to_string();
    let args_owned = args.map(str::to_string);
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    std::thread::spawn(move || {
        let com_ok = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok()
        };
        shell_open_impl(&target_owned, args_owned.as_deref());
        if com_ok {
            unsafe {
                CoUninitialize();
            }
        }
    });
}

/// Reads a Windows 10/11 App Execution Alias (`IO_REPARSE_TAG_APPEXECLINK`, e.g.
/// `%LOCALAPPDATA%\Microsoft\WindowsApps\wt.exe`) and returns `(aumid, real_target_exe)`.
pub fn read_app_exec_link(path: &str) -> Option<(String, String)> {
    let lower = path.to_ascii_lowercase();
    if !lower.contains("\\windowsapps\\") || !lower.ends_with(".exe") {
        return None;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            hdevice: HANDLE,
            dwiocontrolcode: u32,
            lpinbuffer: *const std::ffi::c_void,
            ninbuffersize: u32,
            lpoutbuffer: *mut std::ffi::c_void,
            noutbuffersize: u32,
            lpbytesreturned: *mut u32,
            lpoverlapped: *mut std::ffi::c_void,
        ) -> i32;
    }

    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;

    let wide = to_wide(path);
    unsafe {
        let handle = CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
        .ok()?;
        let mut buf = vec![0u8; 4096];
        let mut bytes_returned: u32 = 0;
        let ok = DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            buf.len() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        );
        let _ = CloseHandle(handle);
        if ok == 0 || bytes_returned < 16 {
            return None;
        }
        let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if tag != IO_REPARSE_TAG_APPEXECLINK {
            return None;
        }
        // Payload starts at byte 12 (after 8-byte reparse header + 4-byte AppExecLink version):
        // sequence of NUL-terminated UTF-16LE strings: [PackageId, EntryPoint(AUMID), TargetExe, AppType]
        let payload = &buf[12..(bytes_returned as usize).min(buf.len())];
        let u16s: Vec<u16> = payload
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let strings: Vec<String> = u16s
            .split(|&c| c == 0)
            .map(|s| String::from_utf16_lossy(s).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if strings.len() >= 3 {
            Some((strings[1].clone(), strings[2].clone()))
        } else if strings.len() == 2 {
            Some((strings[1].clone(), String::new()))
        } else {
            None
        }
    }
}

/// Infers a Store package AUMID from a `Program Files\WindowsApps\<Pkg>_<ver>_<arch>__<pubId>\...`
/// path or known alias (`wt.exe`) when `aumid` was not explicitly persisted in config.
pub fn infer_windowsapps_aumid_from_path(path: &str) -> Option<String> {
    let trimmed = path.trim().trim_matches('"');
    let lower = trimmed.to_ascii_lowercase();
    if let Some(fname) = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
    {
        if fname.eq_ignore_ascii_case("wt.exe") {
            return Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into());
        }
    }
    const MARKER: &str = "\\program files\\windowsapps\\";
    let pos = lower.find(MARKER)?;
    let after = &trimmed[pos + MARKER.len()..];
    let pkg_dir = after.split(['\\', '/']).next()?.trim();
    let (left, pub_id) = pkg_dir.split_once("__")?;
    let pkg_name = left.split('_').next()?.trim();
    if pkg_name.is_empty() || pub_id.is_empty() {
        return None;
    }
    Some(format!("{}_{}!App", pkg_name, pub_id))
}

/// If a pinned Squirrel/Electron app path (`...\app-1.0.9181\Discord.exe`) was replaced by an
/// auto-update (`...\app-1.0.9182\Discord.exe`), locates the newest existing `app-*` sibling.
pub fn resolve_moved_versioned_exe(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if p.exists() {
        return None;
    }
    let exe_name = p.file_name()?.to_str()?;
    let parent = p.parent()?;
    let parent_name = parent.file_name()?.to_str()?;
    if !parent_name.to_ascii_lowercase().starts_with("app-") {
        return None;
    }
    let grandparent = parent.parent()?;
    let mut candidates: Vec<std::path::PathBuf> = std::fs::read_dir(grandparent)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|dir| {
            dir.is_dir()
                && dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase().starts_with("app-"))
                    .unwrap_or(false)
        })
        .map(|dir| dir.join(exe_name))
        .filter(|cand| cand.exists())
        .collect();
    candidates.sort();
    candidates
        .pop()
        .map(|c| c.to_string_lossy().into_owned())
}

/// Normalizes an app name or filename stem for fuzzy Start Menu matching
/// (lowercases and keeps only Unicode alphanumeric characters, so `"CA PAM Client"` matches `"CAPAMClient"`).
pub fn normalize_match_token(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Parses a Windows Internet Shortcut (`.url`, used by Steam, Epic Games, web shortcuts)
/// and extracts `(optional_url, optional_(icon_file, icon_index))`.
pub fn parse_url_shortcut_info(url_path: &str) -> Option<(Option<String>, Option<(String, i32)>)> {
    if !url_path.to_ascii_lowercase().ends_with(".url") {
        return None;
    }
    let bytes = std::fs::read(url_path).ok()?;
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };

    let mut url: Option<String> = None;
    let mut icon_file: Option<String> = None;
    let mut icon_index: i32 = 0;

    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('[') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            if key.eq_ignore_ascii_case("url") && !val.is_empty() {
                url = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("iconfile") && !val.is_empty() {
                icon_file = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("iconindex") {
                if let Ok(idx) = val.parse::<i32>() {
                    icon_index = idx;
                }
            }
        }
    }

    let icon = icon_file.map(|f| (f, icon_index));
    if url.is_none() && icon.is_none() {
        None
    } else {
        Some((url, icon))
    }
}

/// Returns `true` for auxiliary non-app shortcut names (Uninstallers, ReadMe, Manuals, Websites)
/// that must never be picked as the canonical launcher for an application or game.
pub fn is_auxiliary_shortcut_stem(stem: &str) -> bool {
    let lower = stem.trim().to_ascii_lowercase();
    const BLOCKLIST: &[&str] = &[
        "uninstall",
        "uninst",
        "gỡ cài đặt",
        "go cai dat",
        "readme",
        "read me",
        "manual",
        "documentation",
        "website",
        "web site",
        "release notes",
        "changelog",
        "crash reporter",
        "bug report",
        "support",
        "help",
    ];
    BLOCKLIST.iter().any(|w| lower.contains(w))
}

fn is_shortcut_ext(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"))
        .unwrap_or(false)
}

fn collect_shortcut_search_roots(include_desktop: bool) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        // 1. User's native Windows Taskbar pinned shortcuts (highest priority — exact Taskbar pins!)
        roots.push(
            std::path::Path::new(&appdata)
                .join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"),
        );
        // 2. Per-user Start Menu (Steam `.url`, Squirrel/Electron apps, Store shortcuts)
        roots.push(std::path::Path::new(&appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(progdata) = std::env::var("ProgramData") {
        // 3. Machine-wide Start Menu (Riot, Epic, Battle.net, EA, Ubisoft, Win32 apps)
        roots.push(std::path::Path::new(&progdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if include_desktop {
        if let Some(desk) = dirs::desktop_dir() {
            roots.push(desk);
        }
        if let Ok(public) = std::env::var("PUBLIC") {
            roots.push(std::path::Path::new(&public).join("Desktop"));
        }
    }
    roots.into_iter().filter(|r| r.is_dir()).collect()
}

fn enumerate_shortcuts_in_root(root: &std::path::Path, max_depth: usize) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if depth < max_depth {
                    stack.push((p, depth + 1));
                }
            } else if is_shortcut_ext(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Searches Windows Taskbar-pinned & Start Menu shortcut folders (`User Pinned\TaskBar`,
/// `APPDATA`, `ProgramData`) for a `.lnk` or `.url` matching `name` or `path`'s filename stem
/// (space- & case-insensitive), ignoring uninstallers and documentation shortcuts.
pub fn find_start_menu_shortcut_for_app(name: &str, path: &str) -> Option<String> {
    let mut targets: Vec<String> = Vec::new();
    let name_tok = normalize_match_token(name);
    if name_tok.len() >= 2 {
        targets.push(name_tok);
    }
    if let Some(stem) = std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
    {
        let stem_tok = normalize_match_token(stem);
        if stem_tok.len() >= 2 && !targets.iter().any(|t| t == &stem_tok) {
            targets.push(stem_tok);
        }
    }
    if targets.is_empty() {
        return None;
    }

    for root in collect_shortcut_search_roots(false) {
        for p in enumerate_shortcuts_in_root(&root, 4) {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                if is_auxiliary_shortcut_stem(stem) {
                    continue;
                }
                let cand_tok = normalize_match_token(stem);
                if targets.iter().any(|t| t == &cand_tok) {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

/// Persists a pinned Desktop `.lnk` or `.url` shortcut so deleting Desktop clutter never breaks
/// the Dock — matching Windows Taskbar's own `User Pinned\TaskBar\` design:
/// 1. Prefers an existing permanent shortcut in Windows Taskbar Pinned or Start Menu.
/// 2. Otherwise copies the small `.lnk`/`.url` file into `%APPDATA%\MacDock\Pinned\`.
pub fn preserve_desktop_shortcut(name: &str, shortcut_path: &str) -> String {
    let lower = shortcut_path.to_ascii_lowercase();
    if !(lower.ends_with(".lnk") || lower.ends_with(".url")) || !lower.contains("\\desktop\\") {
        return shortcut_path.to_string();
    }
    if let Some(perm) = find_start_menu_shortcut_for_app(name, shortcut_path) {
        return perm;
    }
    let src = std::path::Path::new(shortcut_path);
    if !src.is_file() {
        return shortcut_path.to_string();
    }
    if let (Some(cfg_dir), Some(file_name)) = (dirs::config_dir(), src.file_name()) {
        let pinned_dir = cfg_dir.join("MacDock").join("Pinned");
        if std::fs::create_dir_all(&pinned_dir).is_ok() {
            let dst = pinned_dir.join(file_name);
            if std::fs::copy(src, &dst).is_ok() {
                return dst.to_string_lossy().into_owned();
            }
        }
    }
    shortcut_path.to_string()
}

/// Pure token-collection helper extracting meaningful app/game tokens from a running executable's
/// display name, filename stem, and non-generic install folder names (e.g. `steamapps\common\<Game>`).
pub fn collect_running_app_match_tokens(name: &str, exe_path: &str) -> Vec<String> {
    const GENERIC_DIRS: &[&str] = &[
        "bin",
        "bin64",
        "bin32",
        "binaries",
        "win64",
        "win32",
        "x64",
        "x86",
        "game",
        "games",
        "common",
        "steamapps",
        "program files",
        "program files (x86)",
        "programs",
        "appdata",
        "local",
        "roaming",
        "windows",
        "system32",
        "users",
        "riot games",
        "epic games",
        "steam",
        "ubisoft",
        "ubisoft game launcher",
        "ea games",
        "electronic arts",
        "battle.net",
    ];
    let mut tokens: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let tok = normalize_match_token(raw);
        if tok.len() >= 3 && !tokens.iter().any(|t| t == &tok) {
            tokens.push(tok);
        }
    };
    push(name);
    let p = std::path::Path::new(exe_path);
    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
        push(stem);
    }
    let mut dir = p.parent();
    for _ in 0..3 {
        let Some(d) = dir else { break };
        if let Some(folder) = d.file_name().and_then(|s| s.to_str()) {
            let fl = folder.trim().to_ascii_lowercase();
            if !fl.starts_with("app-") && !GENERIC_DIRS.contains(&fl.as_str()) {
                push(folder);
            }
        }
        dir = d.parent();
    }
    tokens
}

/// Universal Windows-native shortcut lookup for ANY running application or game (Steam, Epic,
/// Riot, Battle.net, EA, Ubisoft, HoYoverse, Squirrel/Discord, Chrome profiles, etc.).
/// Searches `User Pinned\TaskBar`, Start Menu (`APPDATA` & `ProgramData`), and Desktop for the
/// canonical `.lnk` or `.url` shortcut so pinning a running app preserves all launcher args & icons!
pub fn find_canonical_shortcut_for_running_app(name: &str, exe_path: &str) -> Option<String> {
    let trimmed = exe_path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let lower_exe = trimmed.to_ascii_lowercase();
    if lower_exe.starts_with("ms-settings:")
        || lower_exe.starts_with("shell:")
        || lower_exe.ends_with(".lnk")
        || lower_exe.ends_with(".url")
        || lower_exe.contains("\\windows\\")
        || lower_exe.contains("\\program files\\windowsapps\\")
    {
        return None;
    }

    let exe_fname = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let tokens = collect_running_app_match_tokens(name, trimmed);
    let exe_dir = std::path::Path::new(trimmed)
        .parent()
        .map(|d| d.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let mut exact_target_match: Option<String> = None;
    let mut launcher_shortcut_match: Option<String> = None;

    for root in collect_shortcut_search_roots(true) {
        let is_desktop = root
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("\\desktop");
        let max_depth = if is_desktop { 0 } else { 4 };

        for p in enumerate_shortcuts_in_root(&root, max_depth) {
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if is_auxiliary_shortcut_stem(stem) {
                continue;
            }
            let p_str = p.to_string_lossy().into_owned();
            let p_lower = p_str.to_ascii_lowercase();

            if p_lower.ends_with(".lnk") {
                if let Some((target, args)) = resolve_shortcut_target(&p_str) {
                    let t_lower = target.trim().trim_matches('"').to_ascii_lowercase();
                    // 1. Direct target `.exe` match or Squirrel `--processStart=<exe>` match
                    let squirrel_match = args
                        .as_deref()
                        .and_then(extract_process_start_exe)
                        .map(|ps| !exe_fname.is_empty() && ps.eq_ignore_ascii_case(&exe_fname))
                        .unwrap_or(false);
                    if t_lower == lower_exe || squirrel_match {
                        if exact_target_match.is_none() {
                            exact_target_match = Some(p_str.clone());
                        }
                        // First hit in TaskBar Pinned / Start Menu is already canonical -> return immediately!
                        if !is_desktop {
                            return Some(p_str);
                        }
                        continue;
                    }
                    // 2. Launcher `.lnk` with custom arguments whose name matches the running game/app
                    if args.is_some() && launcher_shortcut_match.is_none() {
                        let cand_tok = normalize_match_token(stem);
                        if tokens.iter().any(|t| t == &cand_tok) {
                            launcher_shortcut_match = Some(p_str);
                        }
                    }
                }
            } else if p_lower.ends_with(".url") {
                if let Some((url, icon)) = parse_url_shortcut_info(&p_str) {
                    let is_game_protocol = url
                        .as_deref()
                        .map(|u| {
                            let ul = u.to_ascii_lowercase();
                            ul.starts_with("steam://")
                                || ul.starts_with("com.epicgames.launcher://")
                                || ul.starts_with("uplay://")
                                || ul.starts_with("battlenet://")
                                || ul.starts_with("origin://")
                                || ul.starts_with("ea://")
                                || ul.starts_with("roblox-player:")
                        })
                        .unwrap_or(false);
                    let icon_in_same_dir = icon
                        .as_ref()
                        .map(|(ic, _)| {
                            let icl = ic.to_ascii_lowercase();
                            icl == lower_exe
                                || (!exe_dir.is_empty() && icl.starts_with(&exe_dir))
                        })
                        .unwrap_or(false);
                    let cand_tok = normalize_match_token(stem);
                    let token_match = tokens.iter().any(|t| t == &cand_tok);

                    if icon_in_same_dir || (is_game_protocol && token_match) {
                        if !is_desktop {
                            return Some(p_str);
                        }
                        if launcher_shortcut_match.is_none() {
                            launcher_shortcut_match = Some(p_str);
                        }
                    }
                }
            }
        }
    }

    exact_target_match
        .or(launcher_shortcut_match)
        .map(|found| preserve_desktop_shortcut(name, &found))
}

/// Rewrites a stale user-profile path (`C:\Users\<old_user>\<subpath>`) to the current user's
/// home directory (`current_home\<subpath>`). Used to self-heal pinned apps & folders after a
/// Windows reset, account migration, or config transfer across Windows usernames.
pub fn relocate_user_profile_path_with_home(
    missing_path: &str,
    current_home: &str,
) -> Option<String> {
    let trimmed = missing_path.trim().trim_matches('"');
    let home = current_home.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() || home.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('/', "\\");
    let lower = normalized.to_ascii_lowercase();
    let users_marker = ":\\users\\";
    let marker_pos = lower.find(users_marker)?;
    let after_users = &normalized[marker_pos + users_marker.len()..];
    let slash_pos = after_users.find('\\')?;
    let rel_subpath = &after_users[slash_pos + 1..];
    if rel_subpath.is_empty() {
        return None;
    }
    let candidate = format!("{}\\{}", home, rel_subpath);
    if candidate.eq_ignore_ascii_case(trimmed) {
        return None;
    }
    Some(candidate)
}

/// Attempts to relocate a missing `C:\Users\<old_user>\...` path to the current `%USERPROFILE%`
/// and returns the relocated path if it exists on disk.
pub fn relocate_user_profile_path(missing_path: &str) -> Option<String> {
    let home = dirs::home_dir()?.to_string_lossy().into_owned();
    let candidate = relocate_user_profile_path_with_home(missing_path, &home)?;
    if std::path::Path::new(&candidate).exists() {
        Some(candidate)
    } else {
        None
    }
}

/// Attempts to heal a missing pinned folder (e.g. `Downloads` / `Documents` still pointing to an
/// old Windows username after a reset) via `%USERPROFILE%` relocation or Windows known folders.
pub fn heal_missing_pinned_folder(name: &str, missing_path: &str) -> Option<String> {
    let trimmed = missing_path.trim().trim_matches('"');
    if trimmed.is_empty() || std::path::Path::new(trimmed).is_dir() {
        return None;
    }
    if let Some(relocated) = relocate_user_profile_path(trimmed) {
        if std::path::Path::new(&relocated).is_dir() {
            return Some(relocated);
        }
    }
    let leaf = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name)
        .trim()
        .to_ascii_lowercase();
    let known = match leaf.as_str() {
        "downloads" => dirs::download_dir(),
        "documents" => dirs::document_dir(),
        "desktop" => dirs::desktop_dir(),
        "pictures" => dirs::picture_dir(),
        "videos" => dirs::video_dir(),
        "music" => dirs::audio_dir(),
        _ => None,
    };
    known
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Attempts to heal a missing pinned app path (e.g. a deleted Desktop `.lnk` shortcut, an old
/// Windows user profile after reset, or an auto-updated Squirrel `app-*` executable).
pub fn heal_missing_pinned_path(name: &str, missing_path: &str) -> Option<String> {
    let trimmed = missing_path.trim().trim_matches('"');
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || lower.starts_with("ms-settings:")
        || lower.starts_with("shell:")
        || std::path::Path::new(trimmed).exists()
    {
        return None;
    }

    if let Some(relocated) = relocate_user_profile_path(trimmed) {
        return Some(relocated);
    }

    if let Some(updated_exe) = resolve_moved_versioned_exe(trimmed) {
        return Some(updated_exe);
    }

    if let Some(start_shortcut) = find_start_menu_shortcut_for_app(name, trimmed) {
        // Keep the canonical Windows `.lnk`/`.url` shortcut intact (preserves arguments, Start-in,
        // RunAs UAC flags, and launcher protocols for Steam/Epic/Riot/Battle.net/etc.).
        return Some(start_shortcut);
    }

    None
}

/// Infers the Riot Client product ID when a pinned executable is a bare Riot game/UI binary
/// (`LeagueClientUx.exe`, `LeagueClient.exe`, `League of Legends.exe`, `VALORANT.exe`, etc.)
/// that exits silently unless launched via `RiotClientServices.exe --launch-product=<id>`.
pub fn infer_riot_launch_product(path: &str) -> Option<(&'static str, &'static str)> {
    infer_riot_launch_product_with_name("", path)
}

/// Infers the Riot Client product ID from either a bare Riot game binary (`LeagueClientUx.exe`,
/// `LeagueClient.exe`, `VALORANT.exe`) or a bare `RiotClientServices.exe` / `RiotClientUx.exe`
/// paired with a game display name (e.g. `"League of Legends"` / `"Liên Minh"`).
pub fn infer_riot_launch_product_with_name(
    name: &str,
    path: &str,
) -> Option<(&'static str, &'static str)> {
    let trimmed = path.trim().trim_matches('"');
    let fname = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    match fname.as_str() {
        "leagueclientux.exe" | "leagueclient.exe" | "league of legends.exe" => {
            Some(("league_of_legends", "League of Legends"))
        }
        "valorant.exe" | "valorant-win64-shipping.exe" => Some(("valorant", "VALORANT")),
        "riotclientservices.exe" | "riotclientux.exe" => {
            let nl = name.trim().to_ascii_lowercase();
            if nl.contains("league") || nl.contains("liên minh") || nl.contains("lien minh") || nl == "lol" {
                Some(("league_of_legends", "League of Legends"))
            } else if nl.contains("valorant") {
                Some(("valorant", "VALORANT"))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Locates `RiotClientServices.exe` relative to an installed Riot game path or standard Riot Games drives.
fn find_riot_client_services_exe(hint_path: &str) -> Option<String> {
    let mut dir = std::path::Path::new(hint_path).parent();
    for _ in 0..4 {
        let Some(d) = dir else { break };
        let cand1 = d.join("RiotClientServices.exe");
        if cand1.exists() {
            return Some(cand1.to_string_lossy().into_owned());
        }
        let cand2 = d.join("Riot Client").join("RiotClientServices.exe");
        if cand2.exists() {
            return Some(cand2.to_string_lossy().into_owned());
        }
        dir = d.parent();
    }
    for drive in ['C', 'D', 'E', 'F', 'G'] {
        let cand = std::path::PathBuf::from(format!(
            "{}:\\Riot Games\\Riot Client\\RiotClientServices.exe",
            drive
        ));
        if cand.exists() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

/// Resolves a bare Riot game binary (e.g. pinned `LeagueClientUx.exe` / `LeagueClient.exe` without args)
/// to its official Start Menu `.lnk` or `RiotClientServices.exe --launch-product=... --launch-patchline=live`.
pub fn resolve_riot_client_launch(
    path: &str,
    args: Option<&str>,
) -> Option<(String, Option<String>)> {
    resolve_riot_client_launch_with_name("", path, args)
}

pub fn resolve_riot_client_launch_with_name(
    name: &str,
    path: &str,
    args: Option<&str>,
) -> Option<(String, Option<String>)> {
    if args.map(|a| !a.trim().is_empty()).unwrap_or(false) {
        return None;
    }
    let (product, shortcut_name) = infer_riot_launch_product_with_name(name, path)?;
    if let Some(start_lnk) = find_start_menu_shortcut_for_app(shortcut_name, path) {
        return Some((start_lnk, None));
    }
    let rcs = find_riot_client_services_exe(path)?;
    Some((
        rcs,
        Some(format!(
            "--launch-product={} --launch-patchline=live",
            product
        )),
    ))
}

/// Launches a classic Win32 or packaged WindowsApps/UWP application identically to Windows Explorer.
/// - When `aumid` is known and `path` points inside ACL-protected `Program Files\WindowsApps`
///   (or no longer exists after a Microsoft Store auto-update), launches via `shell:AppsFolder\<AUMID>`.
/// - Automatically redirects bare Riot game binaries (`LeagueClientUx.exe` / `LeagueClient.exe`)
///   through `RiotClientServices.exe --launch-product=...` or Start Menu `.lnk` so League of Legends opens cleanly!
/// - If a pinned `.exe` or `.lnk` disappeared while MacDock was running (e.g. Electron/Squirrel
///   auto-update or cleaned Desktop shortcut), automatically heals via versioned exe / Start Menu `.lnk`
///   before delegating to Windows Explorer's shell launcher.
pub fn launch_app(path: &str, args: Option<&str>, aumid: Option<&str>) {
    if let Some((riot_target, riot_args)) = resolve_riot_client_launch(path, args) {
        shell_open(&riot_target, riot_args.as_deref());
        return;
    }
    let lower = path.to_ascii_lowercase();
    let is_protected_windowsapps = lower.contains("\\program files\\windowsapps\\");
    let is_apps_folder = lower.starts_with("shell:appsfolder\\");
    let is_uri =
        lower.starts_with("ms-settings:") || lower.starts_with("shell:") || lower.contains("://");
    let missing_on_disk = !is_uri && !std::path::Path::new(path).exists();

    let inferred = aumid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| read_app_exec_link(path).map(|(id, _)| id))
        .or_else(|| infer_windowsapps_aumid_from_path(path));

    if let Some(id) = inferred {
        if is_protected_windowsapps || is_apps_folder || missing_on_disk {
            let apps_uri = format!("shell:AppsFolder\\{}", id);
            shell_open(&apps_uri, None);
            return;
        }
    }
    if let Some(updated) = resolve_moved_versioned_exe(path) {
        shell_open(&updated, args);
        return;
    }
    if missing_on_disk {
        if let Some(healed) = heal_missing_pinned_path("", path) {
            shell_open(&healed, args);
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

/// Reads the `"Start in"` working directory of a `.lnk` shortcut, if set and existing on disk.
pub fn resolve_shortcut_working_dir(lnk_path: &str) -> Option<String> {
    if !lnk_path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide_lnk = to_wide(lnk_path);
        persist.Load(PCWSTR(wide_lnk.as_ptr()), STGM_READ).ok()?;
        let mut wd_buf = [0u16; 1024];
        link.GetWorkingDirectory(&mut wd_buf).ok()?;
        let wd = from_wide_slice(&wd_buf).trim().to_string();
        if !wd.is_empty() && std::path::Path::new(&wd).is_dir() {
            Some(wd)
        } else {
            None
        }
    }
}

/// Returns `true` when a `.lnk` shortcut has `"Run as administrator"` (`SLDF_RUNAS_USER`) enabled.
pub fn shortcut_is_runas(lnk_path: &str) -> bool {
    if !lnk_path.to_ascii_lowercase().ends_with(".lnk") {
        return false;
    }
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(persist) = link.cast::<IPersistFile>() else {
            return false;
        };
        let wide_lnk = to_wide(lnk_path);
        if persist.Load(PCWSTR(wide_lnk.as_ptr()), STGM_READ).is_err() {
            return false;
        }
        if let Ok(data_list) = link.cast::<IShellLinkDataList>() {
            if let Ok(flags) = data_list.GetFlags() {
                return (flags & (SLDF_RUNAS_USER.0 as u32)) != 0;
            }
        }
    }
    false
}

/// Returns `true` when a `.lnk` shortcut specifies a `WorkingDirectory` ("Start in") that differs
/// from `target_exe`'s parent folder — meaning unwrapping the `.lnk` to bare `.exe` would lose
/// required working-directory context.
pub fn shortcut_has_custom_working_dir(lnk_path: &str, target_exe: &str) -> bool {
    if !lnk_path.to_ascii_lowercase().ends_with(".lnk") {
        return false;
    }
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(persist) = link.cast::<IPersistFile>() else {
            return false;
        };
        let wide_lnk = to_wide(lnk_path);
        if persist.Load(PCWSTR(wide_lnk.as_ptr()), STGM_READ).is_err() {
            return false;
        }
        let mut wd_buf = [0u16; 1024];
        if link.GetWorkingDirectory(&mut wd_buf).is_err() {
            return false;
        }
        let wd = from_wide_slice(&wd_buf)
            .trim()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        if wd.is_empty() {
            return false;
        }
        let target_parent = std::path::Path::new(target_exe)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .trim()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        wd != target_parent
    }
}

/// Returns `true` when a `.lnk` shortcut carries Windows Shell properties that would be lost if
/// unwrapped to its bare target `.exe`:
/// - Custom `WorkingDirectory` ("Start in") differing from `target_exe`'s parent folder
/// - `"Run as administrator"` elevation flag (`SLDF_RUNAS_USER`)
/// - Non-default window `ShowCmd` (e.g. `SW_SHOWMAXIMIZED` or `SW_SHOWMINNOACTIVE`)
pub fn shortcut_needs_direct_launch(lnk_path: &str, target_exe: &str) -> bool {
    if !lnk_path.to_ascii_lowercase().ends_with(".lnk") {
        return false;
    }
    if shortcut_has_custom_working_dir(lnk_path, target_exe) {
        return true;
    }
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(persist) = link.cast::<IPersistFile>() else {
            return false;
        };
        let wide_lnk = to_wide(lnk_path);
        if persist.Load(PCWSTR(wide_lnk.as_ptr()), STGM_READ).is_err() {
            return false;
        }
        // Preserve shortcuts configured with "Run as administrator"
        if let Ok(data_list) = link.cast::<IShellLinkDataList>() {
            if let Ok(flags) = data_list.GetFlags() {
                if (flags & (SLDF_RUNAS_USER.0 as u32)) != 0 {
                    return true;
                }
            }
        }
        // Preserve shortcuts configured to launch Maximized / Minimized
        if let Ok(show_cmd) = link.GetShowCmd() {
            if show_cmd != SW_SHOWNORMAL && show_cmd.0 != 0 {
                return true;
            }
        }
    }
    false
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
