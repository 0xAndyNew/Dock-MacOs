use super::window_tracker::{
    focus_window, force_quit_pids, friendly_app_name, query_process_exe_path,
};
use super::{from_wide_slice, send_key_chord, shell_open, to_wide};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use windows::core::{s, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_DWORD, REG_SZ,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, TreeScope_Descendants,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_B, VK_LWIN};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, PostMessageW, ShowWindow, SW_SHOW, WM_CLOSE,
};

const TRAY_HOST_CLASSES: [&str; 3] = [
    "Shell_TrayWnd",
    "TopLevelWindowForOverflowXamlIsland",
    "NotifyIconOverflowWindow",
];

#[derive(Debug, Clone)]
pub struct TrayAppItem {
    pub name: String,
    pub exe_path: String,
    pub pid: u32,
    pub uia_name: Option<String>,
    pub is_hidden_overflow: bool,
    pub index: usize,
}

type K32EnumProcessesFn = unsafe extern "system" fn(*mut u32, u32, *mut u32) -> i32;

/// Maps lowercase executable filename (e.g. `idman.exe`) -> `(full_exe_path, pid)` for all running processes.
fn enumerate_running_process_map() -> HashMap<String, (String, u32)> {
    let mut map = HashMap::new();
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;

    unsafe {
        let k32_name = to_wide("kernel32.dll");
        if let Ok(hmod) = GetModuleHandleW(PCWSTR(k32_name.as_ptr())) {
            if let Some(proc_addr) = GetProcAddress(hmod, s!("K32EnumProcesses")) {
                let enum_fn: K32EnumProcessesFn = std::mem::transmute(proc_addr);
                let ok = enum_fn(
                    pids.as_mut_ptr(),
                    (pids.len() * std::mem::size_of::<u32>()) as u32,
                    &mut bytes_returned,
                );
                if ok != 0 {
                    let count = (bytes_returned as usize / std::mem::size_of::<u32>()).min(pids.len());
                    for &pid in &pids[..count] {
                        if pid == 0 || pid == own_pid {
                            continue;
                        }
                        if let Some(full_path) = query_process_exe_path(pid) {
                            if let Some(fname) = Path::new(&full_path)
                                .file_name()
                                .and_then(|n| n.to_str())
                            {
                                let key = fname.to_ascii_lowercase();
                                map.entry(key).or_insert((full_path, pid));
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

fn is_ignored_system_tray_exe(fname_lower: &str) -> bool {
    matches!(
        fname_lower,
        "explorer.exe"
            | "macdock.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "textinputhost.exe"
            | "runtimebroker.exe"
            | "sihost.exe"
            | "applicationframehost.exe"
            | "systemsettings.exe"
            | "svchost.exe"
            | "cmd.exe"
            | "conhost.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "windowsterminal.exe"
            | "ctfmon.exe"
            | "taskhostw.exe"
            | "dllhost.exe"
            | "securityhealthsystray.exe"
    )
}

unsafe fn query_reg_string(hkey: HKEY, value_name: &str) -> Option<String> {
    let wname = to_wide(value_name);
    let mut reg_type = REG_SZ;
    let mut byte_len = 0u32;
    let err = RegQueryValueExW(
        hkey,
        PCWSTR(wname.as_ptr()),
        None,
        Some(&mut reg_type),
        None,
        Some(&mut byte_len),
    );
    if err.is_err() || byte_len == 0 || byte_len > 8192 {
        return None;
    }
    // REG_SZ (1) or REG_EXPAND_SZ (2)
    if reg_type.0 != 1 && reg_type.0 != 2 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize + 1) / 2 + 1];
    let mut actual_len = (buf.len() * 2) as u32;
    let err2 = RegQueryValueExW(
        hkey,
        PCWSTR(wname.as_ptr()),
        None,
        Some(&mut reg_type),
        Some(buf.as_mut_ptr() as *mut u8),
        Some(&mut actual_len),
    );
    if err2.is_err() {
        return None;
    }
    let s = from_wide_slice(&buf);
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

unsafe fn query_reg_dword(hkey: HKEY, value_name: &str) -> Option<u32> {
    let wname = to_wide(value_name);
    let mut reg_type = REG_DWORD;
    let mut data = 0u32;
    let mut data_len = std::mem::size_of::<u32>() as u32;
    let err = RegQueryValueExW(
        hkey,
        PCWSTR(wname.as_ptr()),
        None,
        Some(&mut reg_type),
        Some(&mut data as *mut u32 as *mut u8),
        Some(&mut data_len),
    );
    if err.is_ok() && reg_type == REG_DWORD {
        Some(data)
    } else {
        None
    }
}

fn is_chrome_uia_button(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.trim().is_empty()
        || lower.contains("start")
        || lower.contains("search")
        || lower.contains("task view")
        || lower.contains("widgets")
        || lower.contains("show desktop")
        || lower.contains("system tray chevron")
        || lower.contains("show hidden icons")
        || lower.contains("system clock")
        || lower.contains("notification")
        || lower.contains("quick settings")
        || lower.contains("control center")
        || lower.contains("input indicator")
        || lower.contains("speakers:")
        || lower.contains("volume")
        || lower.contains("battery")
        || lower.contains("network")
        || lower.contains("wi-fi")
        || lower.contains("internet access")
}

/// Discovers ALL running background System Tray apps (both visible taskbar tray icons AND Windows 11
/// hidden overflow chevron apps like NVIDIA, Garena, EVKey, IDM, FxSound, OneDrive, UniKey, Telegram...).
/// Works reliably even when the native Windows Taskbar is hidden!
pub fn list_tray_icons() -> Vec<TrayAppItem> {
    let running = enumerate_running_process_map();
    let mut items: Vec<TrayAppItem> = Vec::new();
    let mut seen_exes: HashSet<String> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    // 1. Scan Windows 11 `HKCU\Control Panel\NotifyIconSettings` matched against currently running processes!
    //    This reliably finds EVERY hidden-overflow & visible tray app with its real `.exe` path & icon.
    unsafe {
        let root_path = to_wide(r"Control Panel\NotifyIconSettings");
        let mut root_key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(root_path.as_ptr()),
            0,
            KEY_READ,
            &mut root_key,
        )
        .is_ok()
        {
            let mut subkey_idx = 0u32;
            loop {
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                let res = RegEnumKeyExW(
                    root_key,
                    subkey_idx,
                    PWSTR(name_buf.as_mut_ptr()),
                    &mut name_len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                );
                if res.is_err() {
                    break;
                }
                subkey_idx += 1;

                let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let sub_wide = to_wide(&sub_name);
                let mut sub_key = HKEY::default();
                if RegOpenKeyExW(
                    root_key,
                    PCWSTR(sub_wide.as_ptr()),
                    0,
                    KEY_READ,
                    &mut sub_key,
                )
                .is_ok()
                {
                    if let Some(raw_exe) = query_reg_string(sub_key, "ExecutablePath") {
                        let fname = raw_exe
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if !fname.is_empty() && !is_ignored_system_tray_exe(&fname) {
                            if let Some((real_exe, pid)) = running.get(&fname) {
                                let exe_key = real_exe.to_ascii_lowercase();
                                if seen_exes.insert(exe_key) {
                                    let tooltip = query_reg_string(sub_key, "InitialTooltip")
                                        .map(|t| t.lines().next().unwrap_or("").trim().to_string())
                                        .filter(|t| !t.is_empty());
                                    let display_name = tooltip
                                        .unwrap_or_else(|| friendly_app_name(real_exe, &fname));
                                    let is_promoted =
                                        query_reg_dword(sub_key, "IsPromoted").unwrap_or(0) != 0;
                                    seen_names.insert(display_name.to_ascii_lowercase());
                                    items.push(TrayAppItem {
                                        name: display_name,
                                        exe_path: real_exe.clone(),
                                        pid: *pid,
                                        uia_name: None,
                                        is_hidden_overflow: !is_promoted,
                                        index: items.len(),
                                    });
                                }
                            }
                        }
                    }
                    let _ = RegCloseKey(sub_key);
                }
            }
            let _ = RegCloseKey(root_key);
        }
    }

    // 2. Also scan live UI Automation buttons across Shell_TrayWnd + Win11 Overflow XAML Island + Win10 Overflow!
    //    Attaches live `uia_name` to matched apps (for native 1-click tray invocation) and catches any UWP/custom tray items.
    unsafe {
        if let Ok(uia) =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        {
            if let Ok(cond) = uia.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &windows::core::VARIANT::from(UIA_ButtonControlTypeId.0),
            ) {
                for &cls_name in &TRAY_HOST_CLASSES {
                    let cls = to_wide(cls_name);
                    let Ok(tray_hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
                        continue;
                    };
                    if tray_hwnd.0.is_null() {
                        continue;
                    }
                    let Ok(root) = uia.ElementFromHandle(tray_hwnd) else {
                        continue;
                    };
                    let Ok(found) = root.FindAll(TreeScope_Descendants, &cond) else {
                        continue;
                    };
                    let count = found.Length().unwrap_or(0);
                    let is_overflow = cls_name != "Shell_TrayWnd";

                    for i in 0..count {
                        let Ok(el) = found.GetElement(i) else { continue };
                        let raw_name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                        if is_chrome_uia_button(&raw_name) {
                            continue;
                        }
                        let clean_name = raw_name
                            .lines()
                            .next()
                            .unwrap_or(&raw_name)
                            .trim()
                            .to_string();
                        let lower_clean = clean_name.to_ascii_lowercase();

                        // Try matching an already discovered registry tray item so it gets the live UIA handle!
                        let mut matched_existing = false;
                        for it in &mut items {
                            let il = it.name.to_ascii_lowercase();
                            if il == lower_clean
                                || lower_clean.contains(&il)
                                || il.contains(&lower_clean)
                            {
                                if it.uia_name.is_none() {
                                    it.uia_name = Some(raw_name.clone());
                                }
                                matched_existing = true;
                                break;
                            }
                        }

                        if !matched_existing && seen_names.insert(lower_clean.clone()) {
                            // Try matching a running process by name token for its real icon
                            let mut matched_exe = String::new();
                            let mut matched_pid = 0u32;
                            for (fname, (fpath, pid)) in &running {
                                let stem = fname.strip_suffix(".exe").unwrap_or(fname);
                                if stem.len() >= 3
                                    && !is_ignored_system_tray_exe(fname)
                                    && lower_clean.contains(stem)
                                {
                                    matched_exe = fpath.clone();
                                    matched_pid = *pid;
                                    break;
                                }
                            }
                            items.push(TrayAppItem {
                                name: clean_name,
                                exe_path: matched_exe,
                                pid: matched_pid,
                                uia_name: Some(raw_name),
                                is_hidden_overflow: is_overflow,
                                index: items.len(),
                            });
                        }
                    }
                }
            }
        }
    }

    // Sort cleanly: hidden overflow apps first (like the chevron popup), then visible tray apps alphabetically
    items.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    for (idx, it) in items.iter_mut().enumerate() {
        it.index = idx;
    }
    items
}

/// Invokes (clicks) a UIA tray button by exact name across all Windows tray host windows.
pub fn invoke_tray_icon(target_name: &str) -> bool {
    unsafe {
        let Ok(uia) =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(cond) = uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &windows::core::VARIANT::from(UIA_ButtonControlTypeId.0),
        ) else {
            return false;
        };

        for &cls_name in &TRAY_HOST_CLASSES {
            let cls = to_wide(cls_name);
            let Ok(tray_hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
                continue;
            };
            if tray_hwnd.0.is_null() {
                continue;
            }
            let Ok(root) = uia.ElementFromHandle(tray_hwnd) else {
                continue;
            };
            let Ok(found) = root.FindAll(TreeScope_Descendants, &cond) else {
                continue;
            };
            let count = found.Length().unwrap_or(0);
            for i in 0..count {
                if let Ok(el) = found.GetElement(i) {
                    let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                    if name == target_name {
                        if let Ok(pattern) = el
                            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                        {
                            if pattern.Invoke().is_ok() {
                                return true;
                            }
                        }
                    }
                }
            }
        }
    }
    false
}

/// Finds a top-level window belonging to `target_pid` (preferring one with a title) and shows/focuses it.
fn try_restore_pid_window(target_pid: u32) -> bool {
    if target_pid == 0 {
        return false;
    }
    struct Ctx {
        target_pid: u32,
        best_hwnd: isize,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == ctx.target_pid && IsWindow(hwnd).as_bool() {
            let title_len = GetWindowTextLengthW(hwnd);
            if title_len > 0 {
                ctx.best_hwnd = hwnd.0 as isize;
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        target_pid,
        best_hwnd: 0,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
        if ctx.best_hwnd != 0 {
            let hwnd = HWND(ctx.best_hwnd as *mut _);
            let _ = ShowWindow(hwnd, SW_SHOW);
            focus_window(ctx.best_hwnd);
            return true;
        }
    }
    false
}

/// Activates a discovered background System Tray app cleanly:
/// 1) Native UIA tray button invoke if present
/// 2) Restore/focus an existing window of that process
/// 3) Launch/wake single-instance executable directly
pub fn activate_tray_item(item: &TrayAppItem) -> bool {
    if let Some(ref uname) = item.uia_name {
        if invoke_tray_icon(uname) {
            return true;
        }
    }
    if invoke_tray_icon(&item.name) {
        return true;
    }
    if try_restore_pid_window(item.pid) {
        return true;
    }
    if !item.exe_path.is_empty() && Path::new(&item.exe_path).exists() {
        shell_open(&item.exe_path, None);
        return true;
    }
    false
}

/// Triggers Windows' native System Tray overflow chevron (`Win + B` / UIA chevron invoke).
pub fn open_native_tray_overflow() {
    if invoke_tray_icon("System Tray Chevron") || invoke_tray_icon("Show hidden icons") {
        return;
    }
    send_key_chord(&[VK_LWIN, VK_B]);
}

/// Finds all running PIDs belonging to a discovered System Tray app (matches all processes
/// sharing the same `exe_path`, plus `item.pid`). Never includes MacDock's own PID.
pub fn find_all_pids_for_tray_item(item: &TrayAppItem) -> Vec<u32> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut pids_out: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();

    if item.pid != 0 && item.pid != own_pid && seen.insert(item.pid) {
        pids_out.push(item.pid);
    }

    if !item.exe_path.is_empty() {
        let target_exe = item.exe_path.to_ascii_lowercase();
        let mut all_pids = vec![0u32; 2048];
        let mut bytes_returned = 0u32;
        unsafe {
            let k32_name = to_wide("kernel32.dll");
            if let Ok(hmod) = GetModuleHandleW(PCWSTR(k32_name.as_ptr())) {
                if let Some(proc_addr) = GetProcAddress(hmod, s!("K32EnumProcesses")) {
                    let enum_fn: K32EnumProcessesFn = std::mem::transmute(proc_addr);
                    let ok = enum_fn(
                        all_pids.as_mut_ptr(),
                        (all_pids.len() * std::mem::size_of::<u32>()) as u32,
                        &mut bytes_returned,
                    );
                    if ok != 0 {
                        let count =
                            (bytes_returned as usize / std::mem::size_of::<u32>()).min(all_pids.len());
                        for &pid in &all_pids[..count] {
                            if pid == 0 || pid == own_pid {
                                continue;
                            }
                            if let Some(full_path) = query_process_exe_path(pid) {
                                if full_path.to_ascii_lowercase() == target_exe && seen.insert(pid) {
                                    pids_out.push(pid);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pids_out
}

/// Cleanly closes a System Tray application:
/// - Sends `WM_CLOSE` to all top-level windows belonging to its process(es).
/// - If the app has NO visible user windows (pure background tray app like EVKey, IDM, FxSound,
///   Garena, Riot Client that typically ignores `WM_CLOSE`), waits 300ms and terminates any
///   remaining processes so clicking "Đóng ứng dụng" reliably exits the app.
pub fn quit_tray_item(item: &TrayAppItem) -> bool {
    let pids = find_all_pids_for_tray_item(item);
    if pids.is_empty() {
        return false;
    }

    struct Ctx {
        pid_set: HashSet<u32>,
        hwnds: Vec<isize>,
        has_visible_window: bool,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if ctx.pid_set.contains(&pid) && IsWindow(hwnd).as_bool() {
            if IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 {
                ctx.has_visible_window = true;
            }
            ctx.hwnds.push(hwnd.0 as isize);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        pid_set: pids.iter().copied().collect(),
        hwnds: Vec::new(),
        has_visible_window: false,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
        for h in &ctx.hwnds {
            let _ = PostMessageW(HWND(*h as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    if !ctx.has_visible_window {
        let fallback_pids = pids.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            force_quit_pids(&fallback_pids);
        });
    }

    true
}

/// Immediately force-quits all processes belonging to a System Tray application (`TerminateProcess`).
pub fn force_quit_tray_item(item: &TrayAppItem) -> bool {
    let pids = find_all_pids_for_tray_item(item);
    if pids.is_empty() {
        return false;
    }
    force_quit_pids(&pids);
    true
}
