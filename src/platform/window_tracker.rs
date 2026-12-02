use super::monitors::MonitorInfo;
use super::{from_wide_slice, to_wide, RectI};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;
use windows::core::{PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_TRANSITIONS_FORCEDISABLED,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumChildWindows, EnumWindows, GetAncestor, GetClassNameW,
    GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    PostMessageW, SetForegroundWindow, ShowWindow, ShowWindowAsync, SwitchToThisWindow, ASFW_ANY,
    EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GA_ROOTOWNER,
    GWL_EXSTYLE, GWL_STYLE, GW_OWNER, OBJID_WINDOW, SW_HIDE, SW_MINIMIZE, SW_RESTORE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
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
        "mspaint" => "Paint".into(),
        "calculatorapp" | "calc" => "Calculator".into(),
        "snippingtool" => "Snipping Tool".into(),
        "photos" => "Photos".into(),
        "discord" => "Discord".into(),
        "spotify" => "Spotify".into(),
        "zalo" => "Zalo".into(),
        "telegram" => "Telegram".into(),
        "slack" => "Slack".into(),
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

fn is_taskbar_eligible_window(hwnd: HWND, own_pid: u32) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }
        if is_window_cloaked(hwnd) {
            return false;
        }

        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return false;
        }
        if (ex_style & WS_EX_NOACTIVATE.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0 {
            return false;
        }

        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        if !owner.0.is_null() && (ex_style & WS_EX_APPWINDOW.0) == 0 {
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

        // Check root owner isn't a hidden tool window
        let root_owner = GetAncestor(hwnd, GA_ROOTOWNER);
        if root_owner != hwnd && !root_owner.0.is_null() && (ex_style & WS_EX_APPWINDOW.0) == 0 {
            return false;
        }

        let title = get_window_title(hwnd);
        if title.is_empty() && !IsIconic(hwnd).as_bool() {
            return false;
        }

        true
    }
}

/// Enumerates all user-facing application windows currently open across all monitors.
pub fn enumerate_app_windows() -> Vec<TrackedWindow> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let fg = unsafe { GetForegroundWindow() };

    struct EnumCtx {
        own_pid: u32,
        fg_hwnd: isize,
        out: Vec<TrackedWindow>,
        pid_exe_cache: HashMap<u32, String>,
        pid_aumid_cache: HashMap<u32, Option<String>>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if !is_taskbar_eligible_window(hwnd, ctx.own_pid) {
            return BOOL(1);
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));

        let mut exe_path = ctx
            .pid_exe_cache
            .entry(pid)
            .or_insert_with(|| query_process_exe_path(pid).unwrap_or_default())
            .clone();

        // Unwrap UWP ApplicationFrameHost -> actual app process
        if exe_path.to_ascii_lowercase().ends_with("applicationframehost.exe") {
            if let Some(real_pid) = resolve_uwp_child_pid(hwnd, pid) {
                pid = real_pid;
                exe_path = ctx
                    .pid_exe_cache
                    .entry(real_pid)
                    .or_insert_with(|| query_process_exe_path(real_pid).unwrap_or_default())
                    .clone();
            } else {
                // Suspended/empty UWP frame shell — skip
                return BOOL(1);
            }
        }

        if exe_path.is_empty() {
            return BOOL(1);
        }

        let aumid = ctx
            .pid_aumid_cache
            .entry(pid)
            .or_insert_with(|| query_process_aumid(pid))
            .clone();

        let title = get_window_title(hwnd);
        let is_minimized = IsIconic(hwnd).as_bool();
        let rect = if is_minimized {
            RectI::default()
        } else {
            get_extended_window_rect(hwnd)
        };
        let app_key = normalize_app_key(&exe_path);
        let app_name = friendly_app_name(&exe_path, &title);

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
        out: Vec::new(),
        pid_exe_cache: HashMap::new(),
        pid_aumid_cache: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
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
    if !covers_monitor {
        return false;
    }
    const WS_CAPTION_MASK: u32 = 0x00C0_0000;
    const WS_THICKFRAME_MASK: u32 = 0x0004_0000;
    let has_standard_chrome =
        (style & WS_CAPTION_MASK) == WS_CAPTION_MASK && (style & WS_THICKFRAME_MASK) != 0;
    !has_standard_chrome || (quns_busy && !is_zoomed)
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

/// Exact Muelle `group_is_foreground`: checks the LIVE native Win32 foreground state,
/// NOT a stale tracker snapshot — because Windows can keep reporting a just-minimized
/// window as foreground until another window activates!
pub fn is_group_foreground_live(hwnds: &[isize]) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let fg_val = fg.0 as isize;
        if !hwnds.contains(&fg_val) {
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
    unsafe { IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() }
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

/// Brings a single window reliably to the foreground (restoring it cleanly if minimized).
/// Uses Muelle's non-blocking `ShowWindowAsync` + `SwitchToThisWindow` fallback so
/// elevated apps (Task Manager, Admin Terminal) and background apps ALWAYS open cleanly
/// without fighting maximized state or blocking the Dock UI thread!
pub fn focus_window(hwnd_val: isize) {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if IsIconic(hwnd).as_bool() {
            if !ShowWindowAsync(hwnd, SW_RESTORE).as_bool() {
                SwitchToThisWindow(hwnd, true);
            }
        }
        if !SetForegroundWindow(hwnd).as_bool() {
            SwitchToThisWindow(hwnd, true);
        }
    }
}

/// macOS / Muelle Dock click activation: picks the best front window (preferring visible
/// non-minimized, or the first valid minimized window if all are minimized) and focuses it cleanly.
pub fn focus_app_windows(hwnds: &[isize]) {
    let live: Vec<isize> = hwnds
        .iter()
        .copied()
        .filter(|&h| is_window_valid_live(h))
        .collect();
    if live.is_empty() {
        return;
    }
    let best = live
        .iter()
        .copied()
        .find(|&h| !is_window_minimized_live(h))
        .unwrap_or(live[0]);
    focus_window(best);
}

pub fn minimize_window(hwnd_val: isize) {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if IsWindow(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
        }
    }
}

pub fn hide_app_windows(hwnds: &[isize]) {
    for &h in hwnds {
        let hwnd = HWND(h as *mut _);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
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

pub struct WinEventWatcher {
    hooks: Vec<HWINEVENTHOOK>,
}

impl WinEventWatcher {
    pub fn start(notify_hwnd: HWND) -> Self {
        TARGET_NOTIFY_HWND.store(notify_hwnd.0 as isize, Ordering::SeqCst);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE),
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
    if target != 0 {
        let _ = PostMessageW(
            HWND(target as *mut _),
            WM_MACDOCK_WINEVENT,
            WPARAM(event as usize),
            LPARAM(hwnd.0 as isize),
        );
    }
}
