use super::monitors::MonitorInfo;
use super::{from_wide_slice, to_wide, RectI};
use crate::config::DockPosition;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{GUID, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_TRANSITIONS_FORCEDISABLED,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, IsWindowEnabled, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VK_LBUTTON, VK_MENU,
};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, PROPERTYKEY, SHGetPropertyStoreForWindow,
};
use windows::Win32::UI::Shell::{
    IVirtualDesktopManager, SHQueryUserNotificationState, VirtualDesktopManager, QUNS_BUSY,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumChildWindows, EnumWindows, GetAncestor,
    GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetLastActivePopup, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    PostMessageW, SendNotifyMessageW, SetForegroundWindow, SetWindowPos, ShowWindow,
    ShowWindowAsync, SwitchToThisWindow, ASFW_ANY, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_CREATE,
    EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, GA_ROOTOWNER, GUITHREADINFO, GUI_INMOVESIZE, GWL_EXSTYLE, GWL_STYLE,
    GW_OWNER, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, OBJID_WINDOW, SC_MINIMIZE, SC_RESTORE,
    SPI_SETWORKAREA, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_CLOSE, WM_SETTINGCHANGE, WM_SYSCOMMAND, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_THICKFRAME,
};

#[derive(Debug, Clone)]
pub struct TrackedWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe_path: String,
    pub app_key: String, // normalized lowercase exe path (or UWP real exe)
    pub app_name: String,
    pub aumid: Option<String>,
    pub is_minimized: bool,
    pub is_foreground: bool,
    pub rect: RectI,
}

pub fn normalize_app_key(path: &str) -> String {
    path.trim().trim_matches('"').to_ascii_lowercase()
}

pub fn friendly_app_name(exe_path: &str, fallback_title: &str) -> String {
    let stem = Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    match stem.to_ascii_lowercase().as_str() {
        "explorer" => "Explorer".into(),
        "control" => "Control Panel".into(),
        "chrome" => "Google Chrome".into(),
        "msedge" => "Microsoft Edge".into(),
        "firefox" => "Firefox".into(),
        "code" => "Visual Studio Code".into(),
        "wt" | "windowsterminal" => "Terminal".into(),
        "powershell" => "Windows PowerShell".into(),
        "pwsh" => "PowerShell".into(),
        "cmd" => "Command Prompt".into(),
        "notepad" => "Notepad".into(),
        "taskmgr" => "Task Manager".into(),
        "regedit" => "Registry Editor".into(),
        "msconfig" => "System Configuration".into(),
        "resmon" => "Resource Monitor".into(),
        "perfmon" => "Performance Monitor".into(),
        "dxdiag" => "DirectX Diagnostic".into(),
        "mstsc" => "Remote Desktop".into(),
        "mmc" | "rundll32" | "msiexec" => {
            if !fallback_title.trim().is_empty() {
                fallback_title.trim().to_string()
            } else {
                stem.to_uppercase()
            }
        }
        "mspaint" => "Paint".into(),
        "calculatorapp" | "calc" => "Calculator".into(),
        "snippingtool" => "Snipping Tool".into(),
        "photos" => "Photos".into(),
        "discord" => "Discord".into(),
        "leagueclientux" | "leagueclient" | "league of legends" => "League of Legends".into(),
        "riotclientux" | "riotclientservices" => "Riot Client".into(),
        "valorant" | "valorant-win64-shipping" => "VALORANT".into(),
        "spotify" => "Spotify".into(),
        "zalo" => "Zalo".into(),
        "telegram" => "Telegram".into(),
        "slack" => "Slack".into(),
        "unikeynt" | "unikey" => "UniKey".into(),
        "evkey64" | "evkey32" | "evkey" => "EVKey".into(),
        "lightshot" => "Lightshot".into(),
        "onedrive" => "OneDrive".into(),
        "keepass" => "KeePass".into(),
        "winword" => "Microsoft Word".into(),
        "excel" => "Microsoft Excel".into(),
        "powerpnt" => "PowerPoint".into(),
        "systemsettings" => "Settings".into(),
        "" => fallback_title.to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                None => fallback_title.to_string(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        }
    }
}

pub fn query_process_exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && size > 0 {
            Some(String::from_utf16_lossy(&buf[..size as usize]))
        } else {
            None
        }
    }
}

/// Queries the official Windows Package / Store Application User Model ID (AUMID) for a live process,
/// e.g. `Microsoft.WindowsTerminal_8wekyb3d8bbwe!App`. Returns `None` for non-packaged Win32 apps.
pub fn query_process_aumid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    type GetAumidFn = unsafe extern "system" fn(HANDLE, *mut u32, *mut u16) -> u32;
    static FN_CELL: OnceLock<Option<GetAumidFn>> = OnceLock::new();
    let get_aumid = (*FN_CELL.get_or_init(|| unsafe {
        let k32_name = to_wide("kernel32.dll");
        let k32 = GetModuleHandleW(PCWSTR(k32_name.as_ptr())).ok()?;
        let proc = GetProcAddress(k32, PCSTR(b"GetApplicationUserModelId\0".as_ptr()))?;
        Some(std::mem::transmute::<_, GetAumidFn>(proc))
    }))?;

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut len: u32 = 0;
        let first = get_aumid(handle, &mut len, std::ptr::null_mut());
        // ERROR_INSUFFICIENT_BUFFER (122) means the process has an AUMID and `len` is the required UTF-16 buffer length
        if first != 122 || len <= 1 || len > 1024 {
            let _ = CloseHandle(handle);
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        let rc = get_aumid(handle, &mut len, buf.as_mut_ptr());
        let _ = CloseHandle(handle);
        if rc == 0 {
            let aumid = from_wide_slice(&buf).trim().to_string();
            if !aumid.is_empty() {
                return Some(aumid);
            }
        }
        None
    }
}

fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let written = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

fn get_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    unsafe {
        let written = GetClassNameW(hwnd, &mut buf);
        from_wide_slice(&buf[..written as usize])
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn get_extended_window_rect(hwnd: HWND) -> RectI {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            return RectI::from(r);
        }
        let _ = GetWindowRect(hwnd, &mut r);
    }
    RectI::from(r)
}

/// Resolves the real UWP app PID hosted inside `ApplicationFrameHost.exe`.
fn resolve_uwp_child_pid(host_hwnd: HWND, host_pid: u32) -> Option<u32> {
    struct Ctx {
        host_pid: u32,
        found_pid: Option<u32>,
    }
    unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(child, Some(&mut pid));
        if pid != 0 && pid != ctx.host_pid {
            ctx.found_pid = Some(pid);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        host_pid,
        found_pid: None,
    };
    unsafe {
        let _ = EnumChildWindows(host_hwnd, Some(child_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.found_pid
}

const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

fn get_window_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let val = store.GetValue(&PKEY_APPUSERMODEL_ID).ok()?;
        let s = val.to_string();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

/// Detects Windows Control Panel windows hosted inside `explorer.exe` (`CabinetWClass`)
/// so Control Panel gets its own dedicated Dock icon instead of being swallowed by File Explorer.
pub fn is_control_panel_window(
    exe_path: &str,
    class_name: &str,
    window_aumid: Option<&str>,
    title: &str,
) -> bool {
    let fname = Path::new(exe_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if !fname.eq_ignore_ascii_case("explorer.exe") {
        return false;
    }
    if let Some(id) = window_aumid {
        if id.eq_ignore_ascii_case("Microsoft.Windows.ControlPanel") {
            return true;
        }
    }
    if !class_name.eq_ignore_ascii_case("CabinetWClass") {
        return false;
    }
    let tl = title.trim().to_ascii_lowercase();
    matches!(
        tl.as_str(),
        "control panel"
            | "all control panel items"
            | "bảng điều khiển"
            | "tất cả các mục trong bảng điều khiển"
            | "programs and features"
            | "chương trình và tính năng"
            | "uninstall or change a program"
            | "network connections"
            | "kết nối mạng"
            | "power options"
            | "tùy chọn nguồn"
            | "hardware and sound"
            | "system and security"
            | "user accounts"
            | "clock and region"
            | "ease of access"
            | "appearance and personalization"
            | "devices and printers"
            | "windows tools"
            | "administrative tools"
    )
}

#[derive(Debug, Clone)]
struct CachedUwpHostInfo {
    pid: u32,
    exe_path: String,
    aumid: Option<String>,
}

/// Caches resolved UWP app metadata (`ApplicationFrameHost.exe` HWND -> real child PID / exe / AUMID)
/// so minimizing or suspending a Store/UWP window never drops it from the Dock when Windows detaches
/// its child `CoreWindow`.
fn uwp_host_cache() -> &'static Mutex<HashMap<isize, CachedUwpHostInfo>> {
    static CACHE: OnceLock<Mutex<HashMap<isize, CachedUwpHostInfo>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_window_on_current_virtual_desktop(
    vdm: Option<&IVirtualDesktopManager>,
    hwnd: HWND,
) -> Option<bool> {
    let vdm = vdm?;
    unsafe { vdm.IsWindowOnCurrentVirtualDesktop(hwnd).ok().map(|b| b.as_bool()) }
}

/// Pure Taskbar eligibility policy for cloaked state and owner relationships so edge cases
/// (minimized UWP/Win11 windows temporarily cloaked on the current desktop, or borderless
/// custom-chrome apps owned by an invisible helper window) are unit-tested deterministically.
pub fn is_window_eligible_policy(
    is_minimized: bool,
    is_cloaked: bool,
    on_current_virtual_desktop: Option<bool>,
    title_empty: bool,
    style: u32,
    ex_style: u32,
    has_owner: bool,
    owner_visible: bool,
    has_visible_root_owner: bool,
) -> bool {
    const WS_CAPTION_MASK: u32 = 0x00C0_0000;
    const WS_SYSMENU_MASK: u32 = 0x0008_0000;
    const WS_MINIMIZEBOX_MASK: u32 = 0x0002_0000;

    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return false;
    }
    if (ex_style & WS_EX_NOACTIVATE.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        return false;
    }
    if title_empty && !is_minimized {
        return false;
    }

    // Cloaking rules:
    // - Non-minimized cloaked windows are either UWP prelaunched background shells or live on
    //   another Virtual Desktop -> skip.
    // - Minimized windows (`IsIconic == true`) are never prelaunched ghost shells; some UWP/Win11
    //   apps are briefly shell-cloaked while minimized/suspended on the CURRENT desktop -> keep
    //   them unless VirtualDesktopManager confirms they belong to another Virtual Desktop!
    if is_cloaked {
        if !is_minimized {
            return false;
        }
        if on_current_virtual_desktop != Some(true) {
            return false;
        }
    }

    // Windows Taskbar ownership rule:
    // - If owned by a VISIBLE window (e.g. Find/Save As modal dialog), skip unless WS_EX_APPWINDOW.
    // - If owned by an INVISIBLE stub window (Control Panel `.cpl` / `rundll32` / Delphi / MFC /
    //   WinForms / Electron / Qt custom-chrome apps), allow it when it has standard window chrome
    //   (`WS_CAPTION`, `WS_SYSMENU`, or `WS_MINIMIZEBOX`) and a non-empty title or is minimized.
    if has_owner && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        let has_app_chrome = (style & WS_CAPTION_MASK) == WS_CAPTION_MASK
            || (style & (WS_SYSMENU_MASK | WS_MINIMIZEBOX_MASK)) != 0;
        if owner_visible || !has_app_chrome {
            return false;
        }
    }

    if has_visible_root_owner && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        return false;
    }

    true
}

fn is_taskbar_eligible_window(
    hwnd: HWND,
    own_pid: u32,
    vdm: Option<&IVirtualDesktopManager>,
) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }

        // Ignore desktop shell windows
        let cls = get_window_class(hwnd);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "Shell_InputSwitchTopLevelWindow"
                | "XamlExplorerHostIslandWindow"
                | "TopLevelWindowForOverflowXamlIsland"
        ) {
            return false;
        }

        let is_minimized = IsIconic(hwnd).as_bool();
        let is_cloaked = is_window_cloaked(hwnd);
        let on_current_vd = if is_cloaked && is_minimized {
            is_window_on_current_virtual_desktop(vdm, hwnd)
        } else {
            None
        };

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let title_empty = GetWindowTextLengthW(hwnd) <= 0;

        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        let has_owner = !owner.0.is_null();
        let owner_visible = has_owner && IsWindowVisible(owner).as_bool();

        let root_owner = GetAncestor(hwnd, GA_ROOTOWNER);
        let has_visible_root_owner =
            root_owner != hwnd && !root_owner.0.is_null() && IsWindowVisible(root_owner).as_bool();

        is_window_eligible_policy(
            is_minimized,
            is_cloaked,
            on_current_vd,
            title_empty,
            style,
            ex_style,
            has_owner,
            owner_visible,
            has_visible_root_owner,
        )
    }
}

/// Enumerates all user-facing application windows currently open across all monitors.
pub fn enumerate_app_windows() -> Vec<TrackedWindow> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let fg = unsafe { GetForegroundWindow() };
    let vdm: Option<IVirtualDesktopManager> =
        unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER).ok() };

    struct EnumCtx {
        own_pid: u32,
        fg_hwnd: isize,
        vdm: Option<IVirtualDesktopManager>,
        out: Vec<TrackedWindow>,
        pid_exe_cache: HashMap<u32, String>,
        pid_aumid_cache: HashMap<u32, Option<String>>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if !is_taskbar_eligible_window(hwnd, ctx.own_pid, ctx.vdm.as_ref()) {
            return BOOL(1);
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));

        let title = get_window_title(hwnd);
        let cls = get_window_class(hwnd);
        let window_aumid = get_window_aumid(hwnd);

        let mut exe_path = ctx
            .pid_exe_cache
            .entry(pid)
            .or_insert_with(|| query_process_exe_path(pid).unwrap_or_default())
            .clone();
        let mut cached_uwp_aumid: Option<String> = None;

        // Unwrap UWP ApplicationFrameHost -> actual app process (or keep cached metadata / AUMID when suspended/minimized)
        if exe_path.to_ascii_lowercase().ends_with("applicationframehost.exe") {
            let hwnd_key = hwnd.0 as isize;
            if let Some(real_pid) = resolve_uwp_child_pid(hwnd, pid) {
                pid = real_pid;
                exe_path = ctx
                    .pid_exe_cache
                    .entry(real_pid)
                    .or_insert_with(|| query_process_exe_path(real_pid).unwrap_or_default())
                    .clone();
                let real_aumid = ctx
                    .pid_aumid_cache
                    .entry(real_pid)
                    .or_insert_with(|| query_process_aumid(real_pid))
                    .clone()
                    .or_else(|| window_aumid.clone());
                if !exe_path.is_empty() {
                    if let Ok(mut cache) = uwp_host_cache().lock() {
                        cache.insert(
                            hwnd_key,
                            CachedUwpHostInfo {
                                pid: real_pid,
                                exe_path: exe_path.clone(),
                                aumid: real_aumid,
                            },
                        );
                    }
                }
            } else if let Some(cached) = uwp_host_cache()
                .lock()
                .ok()
                .and_then(|c| c.get(&hwnd_key).cloned())
            {
                pid = cached.pid;
                exe_path = cached.exe_path;
                cached_uwp_aumid = cached.aumid;
            } else if let Some(ref waumid) = window_aumid {
                if !title.is_empty() || IsIconic(hwnd).as_bool() {
                    exe_path = format!("shell:AppsFolder\\{}", waumid);
                } else {
                    return BOOL(1);
                }
            } else {
                // Suspended/empty UWP frame shell without cached identity or AUMID — skip
                return BOOL(1);
            }
        }

        let proc_aumid = ctx
            .pid_aumid_cache
            .entry(pid)
            .or_insert_with(|| query_process_aumid(pid))
            .clone();
        let mut aumid = window_aumid.clone().or(cached_uwp_aumid).or(proc_aumid);

        // Separate Windows Control Panel (hosted inside explorer.exe) into its own Control Panel icon!
        let (app_key, app_name) = if is_control_panel_window(&exe_path, &cls, aumid.as_deref(), &title) {
            exe_path = r"C:\Windows\System32\control.exe".to_string();
            aumid = Some("Microsoft.Windows.ControlPanel".to_string());
            (normalize_app_key(&exe_path), "Control Panel".to_string())
        } else if exe_path.is_empty() {
            if title.is_empty() {
                return BOOL(1);
            }
            (format!("hwnd-pid:{}", pid), title.clone())
        } else {
            let fname_lower = Path::new(&exe_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            // Separate distinct Control Panel dialogs / MMC snap-ins hosted by rundll32.exe / mmc.exe
            if matches!(fname_lower.as_str(), "rundll32.exe" | "mmc.exe") && !title.is_empty() {
                let key = format!("{}::{}", normalize_app_key(&exe_path), title.to_ascii_lowercase());
                (key, title.clone())
            } else {
                (normalize_app_key(&exe_path), friendly_app_name(&exe_path, &title))
            }
        };

        let is_minimized = IsIconic(hwnd).as_bool();
        let rect = if is_minimized {
            RectI::default()
        } else {
            get_extended_window_rect(hwnd)
        };

        ctx.out.push(TrackedWindow {
            hwnd: hwnd.0 as isize,
            pid,
            title,
            exe_path,
            app_key,
            app_name,
            aumid,
            is_minimized,
            is_foreground: hwnd.0 as isize == ctx.fg_hwnd,
            rect,
        });
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        own_pid,
        fg_hwnd: fg.0 as isize,
        vdm,
        out: Vec::new(),
        pid_exe_cache: HashMap::new(),
        pid_aumid_cache: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    if let Ok(mut cache) = uwp_host_cache().lock() {
        cache.retain(|&h, _| unsafe { IsWindow(HWND(h as *mut _)).as_bool() });
    }
    ctx.out
}

/// Returns the foreground window's friendly application name (for the macOS Top Menu Bar).
pub fn get_foreground_app_info() -> Option<(String, isize, u32)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let own_pid = GetCurrentProcessId();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return None;
        }
        let mut exe = query_process_exe_path(pid).unwrap_or_default();
        if exe.to_ascii_lowercase().ends_with("applicationframehost.exe") {
            if let Some(real_pid) = resolve_uwp_child_pid(fg, pid) {
                pid = real_pid;
                exe = query_process_exe_path(real_pid).unwrap_or_default();
            }
        }
        let title = get_window_title(fg);
        let name = friendly_app_name(&exe, &title);
        if name.is_empty() {
            None
        } else {
            Some((name, fg.0 as isize, pid))
        }
    }
}

/// Fast (< 0.01ms) LIVE check whether the current Win32 foreground window overlaps `dock_rect`
/// or is fullscreen on `monitor_bounds`. Prevents stale window-list snapshots from ever keeping
/// the Dock stuck open over a newly focused or maximized app!
pub fn live_foreground_overlaps_rect(dock_rect: RectI, monitor_bounds: RectI) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null()
            || !IsWindow(fg).as_bool()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || is_window_cloaked(fg)
        {
            return false;
        }
        let own_pid = GetCurrentProcessId();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }
        let cls = get_window_class(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "Shell_InputSwitchTopLevelWindow"
                | "XamlExplorerHostIslandWindow"
                | "TopLevelWindowForOverflowXamlIsland"
        ) {
            return false;
        }
        let rect = get_extended_window_rect(fg);
        if rect.width() <= 0 || rect.height() <= 0 {
            return false;
        }
        let covers_monitor = rect.left <= monitor_bounds.left + 2
            && rect.top <= monitor_bounds.top + 2
            && rect.right >= monitor_bounds.right - 2
            && rect.bottom >= monitor_bounds.bottom - 2;
        covers_monitor || rect.intersects(&dock_rect)
    }
}

/// Pure classifier distinguishing a true fullscreen / borderless-fullscreen game or media app
/// from a normal maximized desktop window (e.g. Chrome/VS Code maximized while the Windows Taskbar is hidden).
pub fn is_borderless_fullscreen_window(
    rect: RectI,
    monitor_bounds: RectI,
    style: u32,
    is_zoomed: bool,
    quns_busy: bool,
) -> bool {
    let covers_monitor = rect.left <= monitor_bounds.left + 2
        && rect.top <= monitor_bounds.top + 2
        && rect.right >= monitor_bounds.right - 2
        && rect.bottom >= monitor_bounds.bottom - 2;
    if !covers_monitor || is_zoomed {
        return false;
    }
    const WS_CAPTION_MASK: u32 = 0x00C0_0000;
    const WS_THICKFRAME_MASK: u32 = 0x0004_0000;
    let has_standard_chrome =
        (style & WS_CAPTION_MASK) == WS_CAPTION_MASK && (style & WS_THICKFRAME_MASK) != 0;
    !has_standard_chrome || quns_busy
}

/// Returns `true` when an exclusive Direct3D fullscreen or borderless-fullscreen game/app
/// is currently the live foreground window on `monitor_bounds`.
pub fn is_fullscreen_game_on_monitor(monitor_bounds: RectI) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null()
            || !IsWindow(fg).as_bool()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || is_window_cloaked(fg)
        {
            return false;
        }
        let own_pid = GetCurrentProcessId();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }
        let cls = get_window_class(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "Shell_InputSwitchTopLevelWindow"
                | "XamlExplorerHostIslandWindow"
                | "TopLevelWindowForOverflowXamlIsland"
        ) {
            return false;
        }

        let rect = get_extended_window_rect(fg);
        if rect.width() <= 0 || rect.height() <= 0 {
            return false;
        }

        let quns = SHQueryUserNotificationState().ok();
        let is_d3d_fullscreen = quns == Some(QUNS_RUNNING_D3D_FULL_SCREEN);
        let is_quns_busy = quns == Some(QUNS_BUSY);

        // Verify the foreground window actually resides on this monitor before suppressing
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        if !monitor_bounds.contains(cx, cy) {
            return false;
        }
        if is_d3d_fullscreen {
            return true;
        }

        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        let zoomed = IsZoomed(fg).as_bool();
        is_borderless_fullscreen_window(rect, monitor_bounds, style, zoomed, is_quns_busy)
    }
}

/// Returns `true` when a fullscreen/borderless game is currently active in the foreground
/// on any connected monitor (used to block accidental Spotlight hotkey triggers inside games).
pub fn is_any_fullscreen_game_foreground(monitors: &[MonitorInfo]) -> bool {
    monitors
        .iter()
        .any(|m| is_fullscreen_game_on_monitor(m.bounds))
}

/// Checks whether ANY visible non-minimized user application window currently resides on `monitor_bounds`
/// (used by `AutoHideMode::DesktopOnly`: Dock stays pinned on the clean Windows Desktop, and hides once any app is open on that monitor).
pub fn any_visible_window_on_monitor(windows: &[TrackedWindow], monitor_bounds: RectI) -> bool {
    for w in windows {
        if w.is_minimized || w.rect.width() <= 0 || w.rect.height() <= 0 {
            continue;
        }
        let cx = (w.rect.left + w.rect.right) / 2;
        let cy = (w.rect.top + w.rect.bottom) / 2;
        if monitor_bounds.contains(cx, cy) {
            return true;
        }
    }
    false
}

/// Fast (< 0.01ms) LIVE check whether the current Win32 foreground window is a real user app on `monitor_bounds`.
pub fn live_foreground_on_monitor(monitor_bounds: RectI) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null()
            || !IsWindow(fg).as_bool()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || is_window_cloaked(fg)
        {
            return false;
        }
        let own_pid = GetCurrentProcessId();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }
        let cls = get_window_class(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "Shell_InputSwitchTopLevelWindow"
                | "XamlExplorerHostIslandWindow"
                | "TopLevelWindowForOverflowXamlIsland"
        ) {
            return false;
        }
        let rect = get_extended_window_rect(fg);
        if rect.width() <= 0 || rect.height() <= 0 {
            return false;
        }
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        monitor_bounds.contains(cx, cy)
    }
}

/// Checks if any visible non-minimized user window overlaps `dock_rect` OR is fullscreen on `monitor_bounds`.
pub fn any_window_overlaps_or_fullscreen(
    windows: &[TrackedWindow],
    dock_rect: RectI,
    monitor_bounds: RectI,
) -> bool {
    for w in windows {
        if w.is_minimized || w.rect.width() <= 0 || w.rect.height() <= 0 {
            continue;
        }
        // Fullscreen detection on this monitor
        let covers_monitor = w.rect.left <= monitor_bounds.left + 2
            && w.rect.top <= monitor_bounds.top + 2
            && w.rect.right >= monitor_bounds.right - 2
            && w.rect.bottom >= monitor_bounds.bottom - 2;
        if covers_monitor {
            return true;
        }
        // Direct overlap with Dock pill zone
        if w.rect.intersects(&dock_rect) {
            return true;
        }
    }
    false
}

fn work_area_has_reserved_strip(
    monitor_bounds: RectI,
    work_area: RectI,
    edge: DockPosition,
) -> bool {
    match edge {
        DockPosition::Bottom => monitor_bounds.bottom - work_area.bottom > 4,
        DockPosition::Left => work_area.left - monitor_bounds.left > 4,
        DockPosition::Right => monitor_bounds.right - work_area.right > 4,
    }
}

fn rect_encroaches_reserved_strip(
    ext_rect: RectI,
    work_area: RectI,
    edge: DockPosition,
) -> bool {
    const TOL: i32 = 2;
    match edge {
        DockPosition::Bottom => ext_rect.bottom > work_area.bottom + TOL,
        DockPosition::Left => ext_rect.left < work_area.left - TOL,
        DockPosition::Right => ext_rect.right > work_area.right + TOL,
    }
}

/// Computes a clamped outer window rect (`whole_rect`) so `ext_rect` does not encroach
/// into the pinned Dock's reserved strip along `edge`, preserving invisible DWM borders.
pub fn compute_clamped_window_rect(
    whole_rect: RectI,
    ext_rect: RectI,
    monitor_bounds: RectI,
    work_area: RectI,
    edge: DockPosition,
    is_zoomed: bool,
    is_resizable: bool,
) -> Option<RectI> {
    if ext_rect.width() <= 0
        || ext_rect.height() <= 0
        || work_area.width() <= 0
        || work_area.height() <= 0
    {
        return None;
    }

    let cx = (ext_rect.left + ext_rect.right) / 2;
    let cy = (ext_rect.top + ext_rect.bottom) / 2;
    if !monitor_bounds.contains(cx, cy) {
        return None;
    }

    if !work_area_has_reserved_strip(monitor_bounds, work_area, edge)
        || !rect_encroaches_reserved_strip(ext_rect, work_area, edge)
    {
        return None;
    }

    let pad_l = (ext_rect.left - whole_rect.left).clamp(0, 32);
    let pad_t = (ext_rect.top - whole_rect.top).clamp(0, 32);
    let pad_r = (whole_rect.right - ext_rect.right).clamp(0, 32);
    let pad_b = (whole_rect.bottom - ext_rect.bottom).clamp(0, 32);

    let mut new_ext = ext_rect;
    if is_zoomed {
        new_ext.left = new_ext.left.max(work_area.left);
        new_ext.top = new_ext.top.max(work_area.top);
        new_ext.right = new_ext.right.min(work_area.right);
        new_ext.bottom = new_ext.bottom.min(work_area.bottom);
        if new_ext.width() < 200 || new_ext.height() < 120 {
            return None;
        }
    } else {
        match edge {
            DockPosition::Bottom => {
                let overflow = new_ext.bottom - work_area.bottom;
                if overflow > 0 {
                    let max_shift_up = (new_ext.top - work_area.top).max(0);
                    let shift = overflow.min(max_shift_up);
                    new_ext.top -= shift;
                    new_ext.bottom -= shift;
                    if new_ext.bottom > work_area.bottom && is_resizable {
                        new_ext.bottom = work_area.bottom.max(new_ext.top + 120);
                    }
                }
            }
            DockPosition::Left => {
                let overflow = work_area.left - new_ext.left;
                if overflow > 0 {
                    let max_shift_right = (work_area.right - new_ext.right).max(0);
                    let shift = overflow.min(max_shift_right);
                    new_ext.left += shift;
                    new_ext.right += shift;
                    if new_ext.left < work_area.left && is_resizable {
                        new_ext.left = work_area.left.min(new_ext.right - 200);
                    }
                }
            }
            DockPosition::Right => {
                let overflow = new_ext.right - work_area.right;
                if overflow > 0 {
                    let max_shift_left = (new_ext.left - work_area.left).max(0);
                    let shift = overflow.min(max_shift_left);
                    new_ext.left -= shift;
                    new_ext.right -= shift;
                    if new_ext.right > work_area.right && is_resizable {
                        new_ext.right = work_area.right.max(new_ext.left + 200);
                    }
                }
            }
        }
    }

    let new_whole = RectI::new(
        new_ext.left - pad_l,
        new_ext.top - pad_t,
        new_ext.right + pad_r,
        new_ext.bottom + pad_b,
    );
    if new_whole == whole_rect {
        None
    } else {
        Some(new_whole)
    }
}

/// Decides whether a visible window encroaching on the pinned Dock reservation should be
/// clamped to `work_area` (leaving fullscreen games & floating topmost overlays untouched).
#[allow(clippy::too_many_arguments)]
pub fn should_clamp_window_for_pinned_dock(
    ext_rect: RectI,
    monitor_bounds: RectI,
    work_area: RectI,
    edge: DockPosition,
    style: u32,
    ex_style: u32,
    is_zoomed: bool,
    quns_busy: bool,
    is_newly_seen: bool,
    force_all_overlapping: bool,
) -> bool {
    if ext_rect.width() <= 0 || ext_rect.height() <= 0 {
        return false;
    }
    if is_borderless_fullscreen_window(ext_rect, monitor_bounds, style, is_zoomed, quns_busy) {
        return false;
    }
    if !is_zoomed && (ex_style & WS_EX_TOPMOST.0) != 0 {
        return false;
    }
    let cx = (ext_rect.left + ext_rect.right) / 2;
    let cy = (ext_rect.top + ext_rect.bottom) / 2;
    if !monitor_bounds.contains(cx, cy) {
        return false;
    }
    if !work_area_has_reserved_strip(monitor_bounds, work_area, edge)
        || !rect_encroaches_reserved_strip(ext_rect, work_area, edge)
    {
        return false;
    }
    if force_all_overlapping || is_zoomed || is_newly_seen {
        return true;
    }
    match edge {
        DockPosition::Bottom => {
            ext_rect.top <= work_area.top + 28
                && ext_rect.height() >= (monitor_bounds.height() * 3) / 4
        }
        DockPosition::Left | DockPosition::Right => {
            (ext_rect.top <= work_area.top + 28
                && ext_rect.height() >= (monitor_bounds.height() * 3) / 4)
                || ext_rect.width() >= (monitor_bounds.width() * 3) / 4
        }
    }
}

#[derive(Debug, Clone)]
struct ClampedWindowRecord {
    last_work_area: RectI,
    last_attempted_ext: RectI,
    attempts: u8,
    last_attempt: Instant,
}

#[derive(Debug, Default)]
pub struct PinnedWindowClampState {
    seen_hwnds: HashSet<isize>,
    records: HashMap<isize, ClampedWindowRecord>,
}

impl PinnedWindowClampState {
    pub fn clear(&mut self) {
        self.seen_hwnds.clear();
        self.records.clear();
    }
}

/// Ensures maximized, snapped, newly opened, and (on `force_all_overlapping`) existing
/// windows on `monitor_bounds` stay cleanly inside `work_area` above/beside the pinned Dock.
pub fn fit_windows_above_pinned_dock(
    windows: &[TrackedWindow],
    monitor_bounds: RectI,
    work_area: RectI,
    edge: DockPosition,
    force_all_overlapping: bool,
    clamp_state: &mut PinnedWindowClampState,
) {
    if !work_area_has_reserved_strip(monitor_bounds, work_area, edge) {
        return;
    }
    unsafe {
        if GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 {
            return;
        }
        let mut gti = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(0, &mut gti).is_ok() && (gti.flags.0 & GUI_INMOVESIZE.0) != 0 {
            return;
        }
    }
    if is_fullscreen_game_on_monitor(monitor_bounds) {
        return;
    }

    let live_set: HashSet<isize> = windows.iter().map(|w| w.hwnd).collect();
    clamp_state.seen_hwnds.retain(|h| live_set.contains(h));
    clamp_state.records.retain(|h, _| live_set.contains(h));

    let own_pid = unsafe { GetCurrentProcessId() };
    let quns_busy = unsafe { SHQueryUserNotificationState().ok() } == Some(QUNS_BUSY);

    for w in windows {
        if w.is_minimized || w.hwnd == 0 {
            continue;
        }
        let hwnd = HWND(w.hwnd as *mut _);
        unsafe {
            if !IsWindow(hwnd).as_bool()
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || is_window_cloaked(hwnd)
                || IsHungAppWindow(hwnd).as_bool()
            {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == own_pid {
                continue;
            }
            let cls = get_window_class(hwnd);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "Shell_InputSwitchTopLevelWindow"
                    | "XamlExplorerHostIslandWindow"
                    | "TopLevelWindowForOverflowXamlIsland"
            ) {
                continue;
            }

            let Some((whole_rect, ext_rect)) = get_window_flight_rects(w.hwnd) else {
                continue;
            };
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let is_zoomed = IsZoomed(hwnd).as_bool();
            let is_resizable = (style & WS_THICKFRAME.0) != 0;

            let is_newly_seen = clamp_state.seen_hwnds.insert(w.hwnd);
            if !should_clamp_window_for_pinned_dock(
                ext_rect,
                monitor_bounds,
                work_area,
                edge,
                style,
                ex_style,
                is_zoomed,
                quns_busy,
                is_newly_seen,
                force_all_overlapping,
            ) {
                continue;
            }

            let prev_attempts = if let Some(rec) = clamp_state.records.get(&w.hwnd) {
                if rec.last_work_area != work_area || rec.last_attempted_ext != ext_rect {
                    0
                } else if rec.attempts >= 2
                    || rec.last_attempt.elapsed() < Duration::from_millis(160)
                {
                    continue;
                } else {
                    rec.attempts
                }
            } else {
                0
            };

            let Some(new_whole) = compute_clamped_window_rect(
                whole_rect,
                ext_rect,
                monitor_bounds,
                work_area,
                edge,
                is_zoomed,
                is_resizable,
            ) else {
                continue;
            };

            if prev_attempts == 1 && is_zoomed {
                let _ = SendNotifyMessageW(
                    hwnd,
                    WM_SETTINGCHANGE,
                    WPARAM(SPI_SETWORKAREA.0 as usize),
                    LPARAM(0),
                );
            }

            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                new_whole.left,
                new_whole.top,
                new_whole.width().max(1),
                new_whole.height().max(1),
                SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_NOOWNERZORDER
                    | SWP_FRAMECHANGED
                    | SWP_ASYNCWINDOWPOS,
            );

            clamp_state.records.insert(
                w.hwnd,
                ClampedWindowRecord {
                    last_work_area: work_area,
                    last_attempted_ext: ext_rect,
                    attempts: prev_attempts + 1,
                    last_attempt: Instant::now(),
                },
            );
        }
    }
}

/// Exact Muelle `group_is_foreground`: checks the LIVE native Win32 foreground state,
/// NOT a stale tracker snapshot — because Windows can keep reporting a just-minimized
/// window as foreground until another window activates!
/// Also treats an app's active owned modal popup (`GA_ROOTOWNER`) as belonging to that group.
pub fn is_group_foreground_live(hwnds: &[isize]) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let fg_val = fg.0 as isize;
        let root_owner_val = GetAncestor(fg, GA_ROOTOWNER).0 as isize;
        if !hwnds.contains(&fg_val) && !hwnds.contains(&root_owner_val) {
            return false;
        }
        IsWindow(fg).as_bool() && IsWindowVisible(fg).as_bool() && !IsIconic(fg).as_bool()
    }
}

pub fn is_window_minimized_live(hwnd_val: isize) -> bool {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe { IsWindow(hwnd).as_bool() && IsIconic(hwnd).as_bool() }
}

pub fn is_window_valid_live(hwnd_val: isize) -> bool {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        // Reject non-minimized cloaked ghost/other-desktop windows so they never shadow real windows
        if !IsIconic(hwnd).as_bool() && is_window_cloaked(hwnd) {
            return false;
        }
        true
    }
}

/// Returns `true` when `hwnd_val` is a real visible non-minimized window (larger than 32x32px),
/// excluding tiny invisible/helper windows created by browsers and Electron apps.
pub fn is_real_visible_window_live(hwnd_val: isize) -> bool {
    if !is_window_valid_live(hwnd_val) || is_window_minimized_live(hwnd_val) {
        return false;
    }
    let hwnd = HWND(hwnd_val as *mut _);
    let r = get_extended_window_rect(hwnd);
    r.width() > 32 && r.height() > 32
}

/// Pure selector for `focus_app_windows`: picks the highest-priority window from
/// `(hwnd, is_minimized, width, height)` candidates:
/// 1. First real visible non-minimized window (`width > 32 && height > 32`).
/// 2. Otherwise first minimized window (so a tiny 0x0/1x1 helper never shadows a minimized main window!).
/// 3. Otherwise first live window.
pub fn select_best_window_to_focus(candidates: &[(isize, bool, i32, i32)]) -> Option<isize> {
    if candidates.is_empty() {
        return None;
    }
    if let Some(&(hwnd, _, _, _)) = candidates
        .iter()
        .find(|&&(_, iconic, w, h)| !iconic && w > 32 && h > 32)
    {
        return Some(hwnd);
    }
    if let Some(&(hwnd, _, _, _)) = candidates.iter().find(|&&(_, iconic, _, _)| iconic) {
        return Some(hwnd);
    }
    Some(candidates[0].0)
}

/// Orders minimized window HWNDs from newest (most recently active/minimized) to oldest.
/// Uses tracked MRU sequence numbers first, falling back to reverse `EnumWindows` order
/// (Windows pushes each newly minimized window to `HWND_BOTTOM`, so larger index = newer).
pub fn order_minimized_windows_newest_first(
    minimized_hwnds: &[isize],
    mru_seq: &HashMap<isize, u64>,
) -> Vec<isize> {
    let mut indexed: Vec<(usize, isize)> = minimized_hwnds.iter().copied().enumerate().collect();
    indexed.sort_by(|&(ia, ha), &(ib, hb)| {
        let sa = mru_seq.get(&ha).copied().unwrap_or(0);
        let sb = mru_seq.get(&hb).copied().unwrap_or(0);
        sb.cmp(&sa).then_with(|| ib.cmp(&ia))
    });
    indexed.into_iter().map(|(_, h)| h).collect()
}

/// Orders live window HWNDs from newest (most recently active) to oldest.
/// Uses tracked MRU sequence numbers first, falling back to `EnumWindows` Z-order
/// (smaller index = closer to top of Z-order).
pub fn order_visible_windows_newest_first(
    live_hwnds: &[isize],
    mru_seq: &HashMap<isize, u64>,
) -> Vec<isize> {
    let mut indexed: Vec<(usize, isize)> = live_hwnds.iter().copied().enumerate().collect();
    indexed.sort_by(|&(ia, ha), &(ib, hb)| {
        let sa = mru_seq.get(&ha).copied().unwrap_or(0);
        let sb = mru_seq.get(&hb).copied().unwrap_or(0);
        sb.cmp(&sa).then_with(|| ia.cmp(&ib))
    });
    indexed.into_iter().map(|(_, h)| h).collect()
}

/// Restores an iconic (minimized) window back onto the screen WITHOUT aggressively stealing
/// foreground focus or flashing topmost Z-order, so secondary older windows can be restored
/// underneath before the primary newest window is focused on top.
pub fn restore_window_background(hwnd_val: isize) {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsIconic(hwnd).as_bool() {
            return;
        }
        if !IsHungAppWindow(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0));
        }
    }
}

/// Returns `(whole_window_rect, visible_extended_frame_rect)` for a live non-minimized window.
/// Used by Muelle's Genie engine so the DWM stand-in thumbnail aligns pixel-perfectly while
/// the screen capture copies only the visible frame (without invisible Win11 resize borders).
pub fn get_window_flight_rects(hwnd_val: isize) -> Option<(RectI, RectI)> {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut whole = RECT::default();
        GetWindowRect(hwnd, &mut whole).ok()?;
        let mut visible = RECT::default();
        let framed = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut visible as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        );
        let vis_rect = if framed.is_ok() {
            RectI::from(visible)
        } else {
            RectI::from(whole)
        };
        Some((RectI::from(whole), vis_rect))
    }
}

/// Temporarily disables or re-enables Windows' built-in DWM minimize/restore transition
/// on a window so our macOS Genie animation never collides with Windows' native fade/zoom.
pub fn set_dwm_transitions_disabled(hwnd_val: isize, disabled: bool) {
    let hwnd = HWND(hwnd_val as *mut _);
    let val: BOOL = BOOL(if disabled { 1 } else { 0 });
    unsafe {
        if IsWindow(hwnd).as_bool() {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &val as *const BOOL as *const _,
                std::mem::size_of::<BOOL>() as u32,
            );
        }
    }
}

/// Resolves the actual window Windows Taskbar activates when clicking `hwnd`:
/// if `hwnd` currently has an enabled, visible owned modal popup (e.g. "Save As", "Open File",
/// login/unlock dialog, warning prompt), returns that popup via `GetLastActivePopup`.
unsafe fn resolve_focus_target_hwnd(hwnd: HWND) -> HWND {
    let popup = GetLastActivePopup(hwnd);
    if !popup.0.is_null()
        && popup != hwnd
        && IsWindow(popup).as_bool()
        && IsWindowVisible(popup).as_bool()
        && IsWindowEnabled(popup).as_bool()
    {
        popup
    } else {
        hwnd
    }
}

unsafe fn is_window_foreground_or_owned(base_hwnd: HWND, target: HWND) -> bool {
    let fg = GetForegroundWindow();
    if fg.0.is_null() {
        return false;
    }
    if fg == target || fg == base_hwnd {
        return true;
    }
    let root = GetAncestor(fg, GA_ROOTOWNER);
    root == target || root == base_hwnd
}

unsafe fn send_extended_alt_key(up: bool) {
    let flags = if up {
        KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
    } else {
        KEYEVENTF_EXTENDEDKEY
    };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_MENU,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
}

/// Brings a single window reliably to the foreground like the native Windows Taskbar:
/// - Resolves `GetLastActivePopup` so apps with open modal dialogs activate the dialog directly.
/// - Restores minimized windows synchronously (`ShowWindow(SW_RESTORE)` when responsive, falling
///   back to `ShowWindowAsync` / `WM_SYSCOMMAND(SC_RESTORE)` / `SwitchToThisWindow`) BEFORE activating.
/// - Bypasses Windows 11 Foreground Lock cleanly for our `WS_EX_NOACTIVATE` Dock and delayed Genie
///   restore timers via `AttachThreadInput`, safe non-topmost Z-order bump (`HWND_TOPMOST` ->
///   `HWND_NOTOPMOST`), benign extended `VK_MENU` foreground unlock, and `SwitchToThisWindow`.
pub fn focus_window(hwnd_val: isize) {
    let base_hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(base_hwnd).as_bool() {
            return;
        }

        let target = resolve_focus_target_hwnd(base_hwnd);
        let mut target_pid = 0u32;
        let target_tid = GetWindowThreadProcessId(target, Some(&mut target_pid));
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if target_pid != 0 {
            let _ = AllowSetForegroundWindow(target_pid);
        }

        let target_hung = IsHungAppWindow(target).as_bool();
        if IsIconic(base_hwnd).as_bool() {
            if !target_hung {
                let _ = ShowWindow(base_hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindowAsync(base_hwnd, SW_RESTORE);
            }
            if IsIconic(base_hwnd).as_bool() {
                let _ = PostMessageW(
                    base_hwnd,
                    WM_SYSCOMMAND,
                    WPARAM(SC_RESTORE as usize),
                    LPARAM(0),
                );
            }
            if IsIconic(base_hwnd).as_bool() {
                SwitchToThisWindow(base_hwnd, true);
            }
        }
        if target != base_hwnd && IsIconic(target).as_bool() {
            if !target_hung {
                let _ = ShowWindow(target, SW_RESTORE);
            } else {
                let _ = ShowWindowAsync(target, SW_RESTORE);
            }
            if IsIconic(target).as_bool() {
                SwitchToThisWindow(target, true);
            }
        }
        if !IsWindowVisible(target).as_bool() {
            let _ = ShowWindowAsync(target, SW_SHOW);
        }

        // Pass 1: Direct activation
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);

        // Pass 2: AttachThreadInput with current foreground & target threads
        if !is_window_foreground_or_owned(base_hwnd, target) {
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if !fg.0.is_null() && IsWindow(fg).as_bool() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };

            let fg_safe = !fg.0.is_null() && fg_tid != 0 && !IsHungAppWindow(fg).as_bool();
            let attached_fg =
                fg_safe && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let attached_target = !target_hung
                && target_tid != 0
                && target_tid != cur_tid
                && target_tid != fg_tid
                && AttachThreadInput(cur_tid, target_tid, true).as_bool();

            let _ = BringWindowToTop(target);
            let _ = SetWindowPos(
                target,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = SetForegroundWindow(target);

            if attached_target {
                let _ = AttachThreadInput(cur_tid, target_tid, false);
            }
            if attached_fg {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
        }

        // Pass 3: Guaranteed visual Z-order raise + benign Alt foreground-lock unlock
        // (defeats Windows 11 Foreground Lock when called from WS_EX_NOACTIVATE Dock or WM_TIMER!)
        if !is_window_foreground_or_owned(base_hwnd, target) {
            let was_topmost =
                (GetWindowLongPtrW(target, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize) != 0;
            if !was_topmost {
                let _ = SetWindowPos(
                    target,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = SetWindowPos(
                    target,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }

            send_extended_alt_key(false);
            let _ = BringWindowToTop(target);
            let _ = SetForegroundWindow(target);
            send_extended_alt_key(true);
        }

        // Pass 4: Final Shell SwitchToThisWindow fallback (also covers elevated UIPI targets)
        if !is_window_foreground_or_owned(base_hwnd, target) {
            SwitchToThisWindow(target, true);
            let _ = SetWindowPos(
                target,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = SetForegroundWindow(target);
        }
    }
}

/// macOS / Muelle Dock click activation: picks the best front window (preferring real visible
/// non-minimized windows > minimized windows > tiny helpers) and brings it reliably to front.
pub fn focus_app_windows(hwnds: &[isize]) {
    let candidates: Vec<(isize, bool, i32, i32)> = hwnds
        .iter()
        .copied()
        .filter(|&h| is_window_valid_live(h))
        .map(|h| {
            let iconic = is_window_minimized_live(h);
            let (w, h_px) = if iconic {
                (0, 0)
            } else {
                let r = get_extended_window_rect(HWND(h as *mut _));
                (r.width(), r.height())
            };
            (h, iconic, w, h_px)
        })
        .collect();
    if let Some(best) = select_best_window_to_focus(&candidates) {
        focus_window(best);
    }
}

/// Minimizes a window reliably across all monitors & app frameworks (Win32, Electron, UWP, WPF).
/// 1. Tries non-blocking `ShowWindowAsync(hwnd, SW_MINIMIZE)` first (preserves taskbar minimize
///    without accidentally triggering "minimize to tray").
/// 2. If `ShowWindowAsync` fails (e.g. UIPI / elevated app), returns `false` cleanly.
/// 3. Spawns an 85ms fallback check: if a custom-frame / UWP / Electron app ignored `SW_MINIMIZE`
///    and is still visible & non-iconic, sends `WM_SYSCOMMAND(SC_MINIMIZE)` (the exact message
///    sent by clicking the window's `_` button!).
pub fn minimize_window(hwnd_val: isize) -> bool {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool()
        {
            return false;
        }
        let queued = ShowWindowAsync(hwnd, SW_MINIMIZE).as_bool();
        if !queued {
            // Try WM_SYSCOMMAND(SC_MINIMIZE) directly if ShowWindowAsync was declined
            return PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0))
                .is_ok();
        }
        // Safe background fallback for custom-chrome / UWP / multi-monitor apps that ignore SW_MINIMIZE:
        // Sends WM_SYSCOMMAND(SC_MINIMIZE) — the exact titlebar `_` button message — without ever using
        // `SW_FORCEMINIMIZE` (which can corrupt Qt 6 / Electron / tray-enabled windows).
        std::thread::spawn(move || {
            let h = HWND(hwnd_val as *mut _);
            std::thread::sleep(std::time::Duration::from_millis(110));
            if IsWindow(h).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
            }
        });
        true
    }
}

/// Safely hides app windows by minimizing them cleanly (`SW_MINIMIZE`) rather than calling
/// `ShowWindow(SW_HIDE)`. Calling `SW_HIDE` from an external process hides the HWND behind
/// frameworks like Qt 6 (Telegram Desktop) and Electron, leaving their internal `isVisible()`
/// desynced so even re-launching from Windows Start Menu cannot unhide the window!
pub fn hide_app_windows(hwnds: &[isize]) {
    for &h in hwnds {
        let _ = minimize_window(h);
    }
}

pub fn show_app_windows(hwnds: &[isize]) {
    for &h in hwnds {
        focus_window(h);
    }
}

/// Graceful Quit (`WM_CLOSE` to each top-level window of the app).
pub fn quit_app_windows(hwnds: &[isize]) {
    for &h in hwnds {
        let hwnd = HWND(h as *mut _);
        unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// macOS Option + Quit -> Force Quit (`TerminateProcess`).
pub fn force_quit_pids(pids: &[u32]) {
    let own = unsafe { GetCurrentProcessId() };
    for &pid in pids {
        if pid == 0 || pid == own {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
}

// --- Real-time WinEventHook integration ---

pub const WM_MACDOCK_WINEVENT: u32 = 0x8000 + 101; // WM_APP + 101

static TARGET_NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);
static PENDING_GENERIC_WINEVENT: AtomicBool = AtomicBool::new(false);

pub fn clear_pending_winevent_coalesce() {
    PENDING_GENERIC_WINEVENT.store(false, Ordering::Release);
}

pub struct WinEventWatcher {
    hooks: Vec<HWINEVENTHOOK>,
}

impl WinEventWatcher {
    pub fn start(notify_hwnd: HWND) -> Self {
        TARGET_NOTIFY_HWND.store(notify_hwnd.0 as isize, Ordering::SeqCst);
        PENDING_GENERIC_WINEVENT.store(false, Ordering::SeqCst);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];

        let mut hooks = Vec::new();
        unsafe {
            for (min, max) in ranges {
                let h = SetWinEventHook(min, max, None, Some(win_event_proc), 0, 0, flags);
                if !h.0.is_null() {
                    hooks.push(h);
                }
            }
        }
        Self { hooks }
    }
}

impl Drop for WinEventWatcher {
    fn drop(&mut self) {
        TARGET_NOTIFY_HWND.store(0, Ordering::SeqCst);
        PENDING_GENERIC_WINEVENT.store(false, Ordering::SeqCst);
        unsafe {
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != OBJID_WINDOW.0 || hwnd.0.is_null() {
        return;
    }
    let target = TARGET_NOTIFY_HWND.load(Ordering::Relaxed);
    if target == 0 {
        return;
    }
    // Always deliver EVENT_SYSTEM_MINIMIZESTART immediately with exact HWND (needed by Genie).
    // Coalesce high-frequency events (especially EVENT_OBJECT_LOCATIONCHANGE) so the Windows
    // message queue can never saturate and drop lifecycle events!
    if event != EVENT_SYSTEM_MINIMIZESTART {
        if event == EVENT_OBJECT_LOCATIONCHANGE
            && PENDING_GENERIC_WINEVENT.swap(true, Ordering::AcqRel)
        {
            return;
        }
        PENDING_GENERIC_WINEVENT.store(true, Ordering::Release);
    }
    let _ = PostMessageW(
        HWND(target as *mut _),
        WM_MACDOCK_WINEVENT,
        WPARAM(event as usize),
        LPARAM(hwnd.0 as isize),
    );
}
