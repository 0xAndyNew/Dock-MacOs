use super::window_tracker::{
    focus_window, force_quit_pids, friendly_app_name, query_process_aumid, query_process_exe_path,
};
use super::{from_wide_slice, launch_app, send_key_chord, to_wide, RectI};
use crate::config::DockPosition;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{s, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_DWORD, REG_SZ,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, IUIAutomationTogglePattern,
    TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
    UIA_InvokePatternId, UIA_TogglePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_B, VK_CONTROL, VK_F5, VK_LWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumChildWindows, EnumWindows, FindWindowW, GetClassNameW,
    GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
    SetWindowPos, ShowWindow, ASFW_ANY, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWNORMAL,
    WINDOWPLACEMENT, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

const TRAY_HOST_CLASSES: [&str; 3] = [
    "Shell_TrayWnd",
    "TopLevelWindowForOverflowXamlIsland",
    "NotifyIconOverflowWindow",
];

#[derive(Debug, Clone)]
pub struct TrayAppItem {
    pub name: String,
    pub tooltip: String,
    pub exe_path: String,
    pub pid: u32,
    pub uia_name: Option<String>,
    pub is_hidden_overflow: bool,
    pub index: usize,
}

type K32EnumProcessesFn = unsafe extern "system" fn(*mut u32, u32, *mut u32) -> i32;

/// Maps lowercase executable filename (e.g. `idman.exe`) -> `(full_exe_path, all_pids)` for all running processes.
fn enumerate_running_process_map() -> HashMap<String, (String, Vec<u32>)> {
    let mut map: HashMap<String, (String, Vec<u32>)> = HashMap::new();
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
                                let entry = map
                                    .entry(key)
                                    .or_insert_with(|| (full_path.clone(), Vec::new()));
                                if !entry.1.contains(&pid) {
                                    entry.1.push(pid);
                                }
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

/// Returns `true` if a UIA button inside a Windows Taskbar / Tray host is a Taskbar app button
/// (like `"KeePass 2 pinned"` or `"Chrome - 1 running window"`) or built-in Windows shell chrome
/// rather than a genuine System Tray icon.
pub fn is_non_tray_uia_button(
    name: &str,
    automation_id: &str,
    class_name: &str,
    is_overflow: bool,
) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    let aid_lower = automation_id.trim().to_ascii_lowercase();
    let cls_lower = class_name.trim().to_ascii_lowercase();

    // 1. Reject Windows 11/10 Taskbar pinned & running app buttons (NEVER System Tray icons!)
    if aid_lower.starts_with("appid:")
        || cls_lower.contains("tasklistbutton")
        || cls_lower.contains("taskbarframe")
        || cls_lower.contains("startbutton")
        || cls_lower.contains("searchbutton")
        || cls_lower.contains("experiencetogglebutton")
        || lower.ends_with(" pinned")
        || lower.contains(" running window")
    {
        return true;
    }

    // 2. Reject built-in Windows Taskbar & System Tray chrome controls
    if lower == "start"
        || lower == "search"
        || lower.starts_with("search ")
        || lower.contains("task view")
        || lower.contains("widgets")
        || lower.contains("copilot")
        || lower.contains("show desktop")
        || lower.contains("system tray chevron")
        || lower.contains("show hidden icons")
        || lower.contains("notification chevron")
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
        || lower.contains("accessibility")
        || lower.contains("touch keyboard")
        || lower.contains("pen menu")
        || lower.contains("virtual touchpad")
        || lower.contains("meet now")
        || lower.contains("news and interests")
    {
        return true;
    }

    // 3. On the main `Shell_TrayWnd`, ONLY accept genuine System Tray notification icon elements
    //    (Win11 `NotifyItemIcon` / `SystemTray.NormalButton`, or Win10 `ToolbarWindow32` notification buttons).
    if !is_overflow {
        let is_real_tray_control = aid_lower == "notifyitemicon"
            || cls_lower.contains("notifyicon")
            || cls_lower.contains("systemtray.normalbutton")
            || cls_lower.contains("toolbarwindow32");
        if !is_real_tray_control {
            return true;
        }
    }

    false
}

/// Picks a clean app label for System Tray grid items.
/// Rejects instructional tooltip strings like `"Click to toggle Vietnamese mode"` (UniKey)
/// in favor of the executable's clean friendly name (`"UniKey"`).
pub fn clean_tray_display_name(raw_tooltip: Option<&str>, exe_path: &str, fname: &str) -> String {
    let first_line = raw_tooltip
        .and_then(|t| t.lines().next())
        .map(str::trim)
        .filter(|t| !t.is_empty());

    if let Some(line) = first_line {
        let lower = line.to_ascii_lowercase();
        let is_instruction = lower.starts_with("click ")
            || lower.starts_with("left click")
            || lower.starts_with("right click")
            || lower.starts_with("double click")
            || lower.starts_with("press ")
            || lower.starts_with("nhấn ")
            || lower.starts_with("bấm ");
        if !is_instruction {
            return line.to_string();
        }
    }
    friendly_app_name(exe_path, fname)
}

/// Returns `true` for classic single-instance tray utilities that pop up a warning dialog
/// (`"A previous instance is already running"`) or spawn unwanted duplicates if re-launched
/// directly while already running in the tray (UniKey, EVKey, Lightshot, KeePass, IDM, FxSound…).
/// Normal desktop apps (Telegram, Zalo, Chrome, Edge, Antigravity, CA PAM Client, Riot Client, etc.)
/// return `false` so clicking them on the Dock launches/wakes them natively just like Windows Taskbar!
pub fn is_tray_only_single_instance_utility(exe_path: &str) -> bool {
    let stem = Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    stem.starts_with("unikey")
        || stem.starts_with("evkey")
        || stem.starts_with("autohotkey")
        || matches!(
            stem.as_str(),
            "lightshot"
                | "greenshot"
                | "keepass"
                | "idman"
                | "dfx"
                | "fxsound"
                | "sharex"
                | "ditto"
                | "everything"
                | "vgtray"
                | "onedrive"
                | "nvcontainer"
                | "nvidia overlay"
        )
}

/// Returns `true` ONLY for running apps that safely bring their existing window to front when
/// their executable is re-invoked (single-instance wake). Returns `false` for tray-only utilities
/// like UniKey, EVKey, Lightshot, Greenshot, KeePass, IDM, AutoHotkey, etc. that would show an
/// annoying `"A previous instance is already running"` warning dialog if re-launched!
pub fn can_safely_wake_by_relaunch(exe_path: &str) -> bool {
    let stem = Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "discord"
            | "telegram"
            | "zalo"
            | "fptchat"
            | "slack"
            | "spotify"
            | "teams"
            | "ms-teams"
            | "outlook"
            | "olk"
            | "code"
            | "antigravity"
            | "chrome"
            | "msedge"
            | "firefox"
            | "brave"
            | "steam"
            | "epicgameslauncher"
            | "whatsapp"
            | "viber"
            | "notion"
            | "obsidian"
            | "capamclient"
            | "garena"
            | "riot client"
            | "riotclientservices"
    )
}

fn format_tooltip_full(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines.join(" — ")
}

/// Discovers ALL running background System Tray apps (both visible taskbar tray icons AND Windows 11
/// hidden overflow chevron apps like NVIDIA, Garena, EVKey, IDM, FxSound, OneDrive, UniKey, KeePass, Telegram...).
/// Strictly filters out Windows 11 Taskbar pinned/running app buttons so zero blank phantom icons appear!
pub fn list_tray_icons() -> Vec<TrayAppItem> {
    let running = enumerate_running_process_map();
    let mut items: Vec<TrayAppItem> = Vec::new();
    let mut seen_exes: HashSet<String> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    // 1. Scan Windows 11 `HKCU\Control Panel\NotifyIconSettings` matched against currently running processes!
    //    This reliably finds EVERY hidden-overflow & visible tray app with its real `.exe` path, PID & icon.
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
                            if let Some((real_exe, pids)) = running.get(&fname) {
                                let exe_key = real_exe.to_ascii_lowercase();
                                if seen_exes.insert(exe_key) {
                                    let raw_tooltip = query_reg_string(sub_key, "InitialTooltip");
                                    let display_name = clean_tray_display_name(
                                        raw_tooltip.as_deref(),
                                        real_exe,
                                        &fname,
                                    );
                                    let full_tooltip = raw_tooltip
                                        .as_deref()
                                        .map(format_tooltip_full)
                                        .filter(|t| !t.is_empty())
                                        .unwrap_or_else(|| display_name.clone());
                                    let is_promoted =
                                        query_reg_dword(sub_key, "IsPromoted").unwrap_or(0) != 0;
                                    // Prefer the PID that actually owns a real app window when an app has multiple processes
                                    let primary_pid = find_best_app_window_for_pids(pids)
                                        .and_then(|h| {
                                            let mut wp = 0u32;
                                            GetWindowThreadProcessId(HWND(h as *mut _), Some(&mut wp));
                                            (wp != 0).then_some(wp)
                                        })
                                        .or_else(|| pids.first().copied())
                                        .unwrap_or(0);
                                    seen_names.insert(display_name.to_ascii_lowercase());
                                    items.push(TrayAppItem {
                                        name: display_name,
                                        tooltip: full_tooltip,
                                        exe_path: real_exe.clone(),
                                        pid: primary_pid,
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

    // 2. Also scan live UI Automation tray buttons (strictly filtered to real `NotifyItemIcon` / overflow icons!)
    //    Attaches live `uia_name` & fresh tooltip to matched apps and catches any UWP/custom tray items.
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
                        let aid = el
                            .CurrentAutomationId()
                            .map(|b| b.to_string())
                            .unwrap_or_default();
                        let el_cls = el
                            .CurrentClassName()
                            .map(|b| b.to_string())
                            .unwrap_or_default();
                        if is_non_tray_uia_button(&raw_name, &aid, &el_cls, is_overflow) {
                            continue;
                        }
                        let clean_name = raw_name
                            .lines()
                            .next()
                            .unwrap_or(&raw_name)
                            .trim()
                            .to_string();
                        let full_tip = format_tooltip_full(&raw_name);
                        let lower_clean = clean_name.to_ascii_lowercase();

                        // Try matching an already discovered registry tray item so it gets the live UIA handle & tooltip!
                        let mut matched_existing = false;
                        for it in &mut items {
                            let il = it.name.to_ascii_lowercase();
                            let exe_stem = Path::new(&it.exe_path)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            if il == lower_clean
                                || lower_clean.contains(&il)
                                || il.contains(&lower_clean)
                                || (exe_stem.len() >= 3 && lower_clean.contains(&exe_stem))
                            {
                                if it.uia_name.is_none() {
                                    it.uia_name = Some(raw_name.clone());
                                }
                                if !full_tip.is_empty() {
                                    it.tooltip = full_tip.clone();
                                }
                                matched_existing = true;
                                break;
                            }
                        }

                        if !matched_existing && seen_names.insert(lower_clean.clone()) {
                            // Try matching a running process by name token for its real icon & PID
                            let mut matched_exe = String::new();
                            let mut matched_pid = 0u32;
                            for (fname, (fpath, pids)) in &running {
                                let stem = fname.strip_suffix(".exe").unwrap_or(fname);
                                if stem.len() >= 3
                                    && !is_ignored_system_tray_exe(fname)
                                    && lower_clean.contains(stem)
                                {
                                    matched_exe = fpath.clone();
                                    matched_pid = pids.first().copied().unwrap_or(0);
                                    break;
                                }
                            }
                            items.push(TrayAppItem {
                                name: clean_name.clone(),
                                tooltip: if full_tip.is_empty() {
                                    clean_name
                                } else {
                                    full_tip
                                },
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

    items.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    for (idx, it) in items.iter_mut().enumerate() {
        it.index = idx;
    }
    items
}

/// Invokes (clicks) a UIA tray button matching `item` across all Windows tray host windows
/// (both the main taskbar tray AND Windows 11's hidden overflow flyout!).
fn invoke_tray_icon_matching(item: &TrayAppItem, host_classes: &[&str]) -> bool {
    let exe_stem = Path::new(&item.exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name_l = item.name.trim().to_ascii_lowercase();
    let tip_first_l = item
        .tooltip
        .split(" — ")
        .next()
        .unwrap_or(&item.tooltip)
        .trim()
        .to_ascii_lowercase();
    let uia_exact = item.uia_name.as_deref().unwrap_or("");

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

        for &cls_name in host_classes {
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
            let is_overflow = cls_name != "Shell_TrayWnd";
            let count = found.Length().unwrap_or(0);
            for i in 0..count {
                let Ok(el) = found.GetElement(i) else { continue };
                let raw_name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                let aid = el
                    .CurrentAutomationId()
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                let el_cls = el
                    .CurrentClassName()
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if is_non_tray_uia_button(&raw_name, &aid, &el_cls, is_overflow) {
                    continue;
                }
                let raw_l = raw_name.trim().to_ascii_lowercase();
                let matched = (!uia_exact.is_empty() && raw_name == uia_exact)
                    || (!name_l.is_empty() && (raw_l == name_l || raw_l.contains(&name_l)))
                    || (tip_first_l.len() >= 4 && raw_l.contains(&tip_first_l))
                    || (exe_stem.len() >= 3 && raw_l.contains(&exe_stem));
                if matched {
                    if let Ok(pattern) =
                        el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    {
                        if pattern.Invoke().is_ok() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Case-insensitively invokes Windows 11/10's System Tray overflow chevron button
/// (`"Show Hidden Icons"`, `"System Tray Chevron"`, `"Hiển thị biểu tượng ẩn"`, etc.)
/// even when the native taskbar (`Shell_TrayWnd`) is ghosted by MacDock.
pub fn invoke_tray_chevron() -> bool {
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
        let cls = to_wide("Shell_TrayWnd");
        let Ok(tray_hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return false;
        };
        if tray_hwnd.0.is_null() {
            return false;
        }
        let Ok(root) = uia.ElementFromHandle(tray_hwnd) else {
            return false;
        };
        let Ok(found) = root.FindAll(TreeScope_Descendants, &cond) else {
            return false;
        };
        let count = found.Length().unwrap_or(0);
        for i in 0..count {
            let Ok(el) = found.GetElement(i) else { continue };
            let name_l = el
                .CurrentName()
                .map(|b| b.to_string().trim().to_ascii_lowercase())
                .unwrap_or_default();
            let aid_l = el
                .CurrentAutomationId()
                .map(|b| b.to_string().trim().to_ascii_lowercase())
                .unwrap_or_default();
            let cls_l = el
                .CurrentClassName()
                .map(|b| b.to_string().trim().to_ascii_lowercase())
                .unwrap_or_default();
            let is_chevron = name_l.contains("chevron")
                || name_l.contains("hidden icons")
                || name_l.contains("biểu tượng ẩn")
                || name_l.contains("notification chevron")
                || aid_l == "systemtraychevron"
                || aid_l.contains("chevron")
                || cls_l.contains("chevron");
            if is_chevron {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                if let Ok(pattern) =
                    el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                {
                    if pattern.Invoke().is_ok() {
                        return true;
                    }
                }
                if let Ok(toggle) =
                    el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    if toggle.Toggle().is_ok() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Invokes (clicks) a UIA tray button by exact (case-insensitive) name across all Windows tray host windows.
pub fn invoke_tray_icon(target_name: &str) -> bool {
    let target_l = target_name.trim().to_ascii_lowercase();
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
                    if name.trim().to_ascii_lowercase() == target_l {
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

/// Counts child controls inside `hwnd` up to `cap` so blank hidden Win32 owner/message-sink
/// windows (0 child controls, such as EVKey/UniKey's CW_USEDEFAULT hidden host window) can
/// never be mistaken for a real Control Panel dialog or application window.
fn count_child_windows_capped(hwnd: HWND, cap: usize) -> usize {
    struct Ctx {
        count: usize,
        cap: usize,
    }
    unsafe extern "system" fn child_proc(_child: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        ctx.count += 1;
        BOOL(if ctx.count >= ctx.cap { 0 } else { 1 })
    }
    let mut ctx = Ctx { count: 0, cap };
    unsafe {
        let _ = EnumChildWindows(hwnd, Some(child_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.count
}

/// Pure scorer determining whether a top-level Win32 window is a genuine restorable main app window
/// (including windows hidden to the System Tray via `SW_HIDE` + `SW_MINIMIZE`), while rejecting
/// invisible IME, GDI+, COM, NotifyIcon sink, 0x0 helper windows, and blank hidden owner windows.
pub fn score_tray_restore_window(
    title: &str,
    class_name: &str,
    style: u32,
    ex_style: u32,
    has_owner: bool,
    is_visible: bool,
    normal_rect: RectI,
) -> Option<i32> {
    score_tray_restore_window_with_children(
        title,
        class_name,
        style,
        ex_style,
        has_owner,
        is_visible,
        normal_rect,
        4,
    )
}

/// Full scorer including `child_count`: strictly rejects any invisible (`!is_visible`) Win32 window
/// with zero child controls (prevents EVKey/UniKey hidden CW_USEDEFAULT owner windows from ever
/// being unhidden as a giant blank white screen!).
#[allow(clippy::too_many_arguments)]
pub fn score_tray_restore_window_with_children(
    title: &str,
    class_name: &str,
    style: u32,
    ex_style: u32,
    has_owner: bool,
    is_visible: bool,
    normal_rect: RectI,
    child_count: usize,
) -> Option<i32> {
    const WS_CHILD_MASK: u32 = 0x4000_0000;
    const WS_CAPTION_MASK: u32 = 0x00C0_0000;
    const WS_SYSMENU_MASK: u32 = 0x0008_0000;
    const WS_MINIMIZEBOX_MASK: u32 = 0x0002_0000;

    if (style & WS_CHILD_MASK) != 0 {
        return None;
    }

    let cls_l = class_name.trim().to_ascii_lowercase();
    let title_t = title.trim();
    let title_l = title_t.to_ascii_lowercase();

    // Reject internal Win32/COM/IME/GDI+/Tray helper windows
    if cls_l.is_empty()
        || matches!(
            cls_l.as_str(),
            "ime"
                | "msctfime ui"
                | "gdi+ hook window class"
                | "olemainthreadwndclass"
                | "cicmarshalwndclass"
                | "tooltips_class32"
                | "dummydwmlistenerwindow"
                | "ms_webcheckmonitor"
                | "mediacontextnotificationwindow"
                | "systemresourcenotifywindow"
                | "workerw"
                | "progman"
        )
        || cls_l.contains("notifyicon")
        || cls_l.contains("trayicon")
        || cls_l.contains("messagewindow")
    {
        return None;
    }

    if title_t.is_empty()
        || matches!(
            title_l.as_str(),
            "default ime"
                | "msctfime ui"
                | "gdi+ window"
                | "olemainthreadwndname"
                | "cicmarshalwnd"
                | "m"
                | "hidden window"
        )
        || title_l.starts_with("gdi+ window (")
    {
        return None;
    }

    if normal_rect.width() < 160 || normal_rect.height() < 90 {
        return None;
    }

    // NEVER unhide an invisible Win32 top-level window that has zero child controls:
    // classic tray apps (UniKey, EVKey, MFC/Delphi/WinForms utilities) keep a hidden
    // blank owner/message window with CW_USEDEFAULT dimensions (often screen-sized & blank white).
    if !is_visible && child_count == 0 {
        return None;
    }

    // Reject huge hidden shell/host windows that have almost no UI controls (< 3 children)
    if !is_visible && child_count < 3 && normal_rect.width() >= 1100 && normal_rect.height() >= 650 {
        return None;
    }

    let mut score = 0i32;
    if is_visible {
        score += 120;
    }
    score += 60; // verified meaningful non-empty title
    if (style & WS_CAPTION_MASK) == WS_CAPTION_MASK {
        score += 50;
    }
    if (style & (WS_SYSMENU_MASK | WS_MINIMIZEBOX_MASK)) != 0 {
        score += 30;
    }
    if normal_rect.width() >= 240 && normal_rect.height() >= 160 {
        score += 30;
    }
    if child_count >= 3 {
        score += 20;
    }
    // Owned dialog windows (e.g. UniKey/EVKey's `#32770` Control Panel owned by a hidden tray owner window!)
    // remain restorable if no unowned main window exists, while unowned main windows still outscore them!
    if has_owner && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        score -= 40;
    }
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        score -= 80;
    }

    if score >= 90 {
        Some(score)
    } else {
        None
    }
}

/// Finds a genuine Win32 Control Panel dialog (`#32770` with at least 3 child controls)
/// belonging to `pids` — used by UniKey and EVKey so their blank hidden owner/message
/// window is NEVER shown instead of their real settings dialog!
fn find_control_panel_dialog_for_pids(pids: &[u32]) -> Option<isize> {
    if pids.is_empty() {
        return None;
    }
    struct Ctx {
        pid_set: HashSet<u32>,
        best_hwnd: isize,
        best_score: i32,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if !ctx.pid_set.contains(&pid) || !IsWindow(hwnd).as_bool() {
            return BOOL(1);
        }

        let mut cbuf = [0u16; 256];
        let cwritten = GetClassNameW(hwnd, &mut cbuf);
        let class_name = from_wide_slice(&cbuf[..cwritten as usize]);
        if class_name != "#32770" {
            return BOOL(1);
        }

        let child_count = count_child_windows_capped(hwnd, 8);
        if child_count < 3 {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return BOOL(1);
        }
        let mut tbuf = vec![0u16; (title_len + 1) as usize];
        let twritten = GetWindowTextW(hwnd, &mut tbuf);
        let title = String::from_utf16_lossy(&tbuf[..twritten as usize]);

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let has_owner = !GetWindow(hwnd, GW_OWNER).unwrap_or_default().0.is_null();
        let is_visible = IsWindowVisible(hwnd).as_bool();

        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let normal_rect = if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            RectI::from(wp.rcNormalPosition)
        } else {
            RectI::default()
        };

        if let Some(score) = score_tray_restore_window_with_children(
            &title,
            &class_name,
            style,
            ex_style,
            has_owner,
            is_visible,
            normal_rect,
            child_count,
        ) {
            if score > ctx.best_score {
                ctx.best_score = score;
                ctx.best_hwnd = hwnd.0 as isize;
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        pid_set: pids.iter().copied().collect(),
        best_hwnd: 0,
        best_score: i32::MIN,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    (ctx.best_hwnd != 0).then_some(ctx.best_hwnd)
}

/// Finds the highest-scoring real application top-level window across all PIDs of a tray app
/// (works for both visible windows AND windows hidden to System Tray via `SW_HIDE`!).
pub fn find_best_app_window_for_pids(pids: &[u32]) -> Option<isize> {
    if pids.is_empty() {
        return None;
    }
    struct Ctx {
        pid_set: HashSet<u32>,
        best_hwnd: isize,
        best_score: i32,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if !ctx.pid_set.contains(&pid) || !IsWindow(hwnd).as_bool() {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return BOOL(1);
        }
        let mut tbuf = vec![0u16; (title_len + 1) as usize];
        let twritten = GetWindowTextW(hwnd, &mut tbuf);
        let title = String::from_utf16_lossy(&tbuf[..twritten as usize]);

        let mut cbuf = [0u16; 256];
        let cwritten = GetClassNameW(hwnd, &mut cbuf);
        let class_name = from_wide_slice(&cbuf[..cwritten as usize]);

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let has_owner = !GetWindow(hwnd, GW_OWNER).unwrap_or_default().0.is_null();
        let is_visible = IsWindowVisible(hwnd).as_bool();

        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let normal_rect = if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            RectI::from(wp.rcNormalPosition)
        } else {
            RectI::default()
        };

        let child_count = count_child_windows_capped(hwnd, 8);
        if let Some(score) = score_tray_restore_window_with_children(
            &title,
            &class_name,
            style,
            ex_style,
            has_owner,
            is_visible,
            normal_rect,
            child_count,
        ) {
            if score > ctx.best_score {
                ctx.best_score = score;
                ctx.best_hwnd = hwnd.0 as isize;
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        pid_set: pids.iter().copied().collect(),
        best_hwnd: 0,
        best_score: i32::MIN,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    (ctx.best_hwnd != 0).then_some(ctx.best_hwnd)
}

/// Finds the best top-level HWND belonging to a `TrayAppItem` (useful for live icon extraction & restore).
pub fn find_best_app_window_for_item(item: &TrayAppItem) -> Option<isize> {
    let pids = find_all_pids_for_tray_item(item);
    find_best_app_window_for_pids(&pids)
}

/// Reliably restores and focuses a real application window (even if it was both `SW_HIDE` and `SW_MINIMIZE` in the tray).
fn restore_app_hwnd_reliably(hwnd_val: isize) -> bool {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        const WS_MAXIMIZEBOX_MASK: u32 = 0x0001_0000;
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let can_maximize = (style & WS_MAXIMIZEBOX_MASK) != 0;

        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let was_maximized = can_maximize
            && GetWindowPlacement(hwnd, &mut wp).is_ok()
            && wp.showCmd == SW_SHOWMAXIMIZED.0 as u32;

        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if was_maximized {
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        } else if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME,
        );
        focus_window(hwnd_val);
        IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
    }
}

/// Finds the highest-scoring ALREADY-VISIBLE (or minimized, NOT `SW_HIDE`) top-level window
/// across all PIDs of an app. Safe for every framework (Qt 6, Electron, Chromium, Java, Win32).
fn find_visible_app_window_for_pids(pids: &[u32]) -> Option<isize> {
    if pids.is_empty() {
        return None;
    }
    struct Ctx {
        pid_set: HashSet<u32>,
        best_hwnd: isize,
        best_score: i32,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if !ctx.pid_set.contains(&pid)
            || !IsWindow(hwnd).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
        {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return BOOL(1);
        }
        let mut tbuf = vec![0u16; (title_len + 1) as usize];
        let twritten = GetWindowTextW(hwnd, &mut tbuf);
        let title = String::from_utf16_lossy(&tbuf[..twritten as usize]);

        let mut cbuf = [0u16; 256];
        let cwritten = GetClassNameW(hwnd, &mut cbuf);
        let class_name = from_wide_slice(&cbuf[..cwritten as usize]);

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let has_owner = !GetWindow(hwnd, GW_OWNER).unwrap_or_default().0.is_null();

        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let normal_rect = if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            RectI::from(wp.rcNormalPosition)
        } else {
            RectI::default()
        };

        let child_count = count_child_windows_capped(hwnd, 8);
        if let Some(score) = score_tray_restore_window_with_children(
            &title,
            &class_name,
            style,
            ex_style,
            has_owner,
            true,
            normal_rect,
            child_count,
        ) {
            if score > ctx.best_score {
                ctx.best_score = score;
                ctx.best_hwnd = hwnd.0 as isize;
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        pid_set: pids.iter().copied().collect(),
        best_hwnd: 0,
        best_score: i32::MIN,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    (ctx.best_hwnd != 0).then_some(ctx.best_hwnd)
}

/// Activates/restores a System Tray application safely, matching native Windows behavior:
/// 1) If the app already has a visible/minimized window (NOT `SW_HIDE`), focuses/restores it directly.
/// 2) For modern single-instance apps (Telegram/Qt6, Zalo, Discord, Chrome, Edge, Antigravity, etc.),
///    wakes them via their official launcher (`launch_app`) BEFORE ever poking hidden HWNDs —
///    preventing Qt 6 / Electron / Chromium visibility state desyncs!
/// 3) Invokes the app's genuine Windows System Tray button via UIA (main tray + Win11 overflow).
/// 4) UniKey official Control Panel hotkey (`Ctrl + Shift + F5`).
/// 5) Direct `SW_HIDE` window unhide ONLY for classic Win32 tray utilities (UniKey, EVKey, KeePass, IDM)
///    where re-launching would pop up `"A previous instance is already running"`.
/// 6) Native `launch_app` fallback for normal desktop apps, or Windows tray overflow for pure tray utilities.
pub fn activate_tray_item(item: &TrayAppItem) -> bool {
    let pids = find_all_pids_for_tray_item(item);
    let exe_stem = Path::new(&item.exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_tray_utility = is_tray_only_single_instance_utility(&item.exe_path);
    let aumid = pids.iter().find_map(|&p| query_process_aumid(p));

    // 1. Safe focus/restore when an already-visible (or minimized, non-SW_HIDE) window exists
    if let Some(hwnd_val) = find_visible_app_window_for_pids(&pids) {
        focus_window(hwnd_val);
        return true;
    }

    // 2. For apps with official single-instance IPC wake (Telegram Qt 6, Zalo, Discord, Chrome,
    //    Edge, Antigravity, Slack, Spotify, Steam, etc.), wake natively via `launch_app` instead
    //    of forcibly calling `ShowWindow(SW_SHOW)` on their tray-hidden internal HWND!
    if can_safely_wake_by_relaunch(&item.exe_path)
        && !item.exe_path.is_empty()
        && (Path::new(&item.exe_path).exists() || aumid.is_some())
    {
        launch_app(&item.exe_path, None, aumid.as_deref());
        return true;
    }

    // 3. UniKey & EVKey special handling:
    //    - Both keep a hidden blank CW_USEDEFAULT owner/message window (0 child controls) that
    //      turns into a giant blank white screen if unhidden via ShowWindow!
    //    - A single left-click on their tray icon only toggles E/V mode instead of opening settings.
    //    - Therefore ONLY restore a verified `#32770` Control Panel dialog with real child controls,
    //      falling back to UniKey's official `Ctrl + Shift + F5` hotkey or native tray overflow for EVKey!
    if exe_stem.starts_with("unikey") && !pids.is_empty() {
        if let Some(hwnd_val) = find_control_panel_dialog_for_pids(&pids) {
            if restore_app_hwnd_reliably(hwnd_val) {
                return true;
            }
        }
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(45));
            send_key_chord(&[VK_CONTROL, VK_SHIFT, VK_F5]);
        });
        return true;
    }

    if exe_stem.starts_with("evkey") && !pids.is_empty() {
        if let Some(hwnd_val) = find_control_panel_dialog_for_pids(&pids) {
            if restore_app_hwnd_reliably(hwnd_val) {
                return true;
            }
        }
        open_native_tray_overflow();
        return true;
    }

    // 4. Native UIA tray button click (main tray + currently open overflow)
    if invoke_tray_icon_matching(item, &TRAY_HOST_CLASSES) {
        return true;
    }

    // 4b. On Windows 11, hidden overflow icons live inside `TopLevelWindowForOverflowXamlIsland`
    //     which only populates UIA buttons once the chevron is opened. Briefly open it and click
    //     the real icon natively (fixes Lightshot, OneDrive, FTMS with zero error popups!).
    if invoke_tray_chevron() {
        std::thread::sleep(std::time::Duration::from_millis(140));
        if invoke_tray_icon_matching(
            item,
            &[
                "TopLevelWindowForOverflowXamlIsland",
                "NotifyIconOverflowWindow",
                "Shell_TrayWnd",
            ],
        ) {
            return true;
        }
    }

    // 5. Direct hidden-window restore ONLY for classic Win32 single-instance tray utilities
    //    (EVKey, KeePass, IDM, FxSound) — NEVER poke Qt 6 / Electron / Java `SW_HIDE` HWNDs!
    if is_tray_utility {
        if let Some(hwnd_val) = find_best_app_window_for_pids(&pids) {
            if restore_app_hwnd_reliably(hwnd_val) {
                return true;
            }
        }
    }

    // 6. Native `launch_app` fallback for any non-tray-utility desktop app (or if not running at all)
    if (pids.is_empty() || !is_tray_utility)
        && !item.exe_path.is_empty()
        && (Path::new(&item.exe_path).exists() || aumid.is_some())
    {
        launch_app(&item.exe_path, None, aumid.as_deref());
        return true;
    }

    // Safe fallback for single-instance tray-only utilities: show native Windows tray overflow
    open_native_tray_overflow();
    false
}

/// Checks if a pinned Dock executable is a classic single-instance tray utility (UniKey, EVKey,
/// Lightshot, KeePass, IDM, FxSound…) that is ALREADY running in the System Tray; if so, wakes it
/// via its tray mechanism instead of triggering `"A previous instance is already running"`.
///
/// For all regular desktop apps (Telegram, Zalo, Chrome, Edge, Antigravity, CA PAM Client, Riot,
/// Discord, etc.), returns `false` so the Dock calls `launch_app` identically to Windows Taskbar!
pub fn activate_running_tray_app_by_path(exe_path: &str) -> bool {
    let fname = Path::new(exe_path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if fname.is_empty()
        || !fname.ends_with(".exe")
        || is_ignored_system_tray_exe(&fname)
        || !is_tray_only_single_instance_utility(exe_path)
    {
        return false;
    }
    let running = enumerate_running_process_map();
    let Some((real_exe, pids)) = running.get(&fname) else {
        return false;
    };
    let Some(&primary_pid) = pids.first() else {
        return false;
    };
    let item = TrayAppItem {
        name: friendly_app_name(real_exe, &fname),
        tooltip: friendly_app_name(real_exe, &fname),
        exe_path: real_exe.clone(),
        pid: primary_pid,
        uia_name: None,
        is_hidden_overflow: true,
        index: 0,
    };
    activate_tray_item(&item)
}

#[derive(Debug, Clone, Copy)]
pub struct TrayOverflowAnchor {
    pub anchor_x: i32,
    pub anchor_y: i32,
    pub monitor_bounds: RectI,
    pub dpi: u32,
    pub position: DockPosition,
}

/// Computes the clamped screen `(left, top)` position to dock Windows' native System Tray
/// overflow flyout right beside the Dock's `^` icon (centered directly above it for Bottom Dock).
pub fn compute_tray_overflow_pos(
    anchor: TrayOverflowAnchor,
    flyout_w: i32,
    flyout_h: i32,
) -> (i32, i32) {
    let scale = (anchor.dpi as f32 / 96.0).max(1.0);
    let gap = (10.0 * scale).round() as i32;
    let margin = (8.0 * scale).round() as i32;
    let mon = anchor.monitor_bounds;
    let max_x = (mon.right - flyout_w - margin).max(mon.left + margin);
    let max_y = (mon.bottom - flyout_h - margin).max(mon.top + margin);

    let (raw_x, raw_y) = match anchor.position {
        DockPosition::Bottom => (anchor.anchor_x - flyout_w / 2, anchor.anchor_y - flyout_h - gap),
        DockPosition::Left => (anchor.anchor_x + gap, anchor.anchor_y - flyout_h / 2),
        DockPosition::Right => (anchor.anchor_x - flyout_w - gap, anchor.anchor_y - flyout_h / 2),
    };

    (
        raw_x.clamp(mon.left + margin, max_x),
        raw_y.clamp(mon.top + margin, max_y),
    )
}

fn find_native_tray_overflow_hwnd() -> Option<HWND> {
    unsafe {
        for &cls_name in &["TopLevelWindowForOverflowXamlIsland", "NotifyIconOverflowWindow"] {
            let cls = to_wide(cls_name);
            if let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                if !hwnd.0.is_null() && IsWindow(hwnd).as_bool() {
                    return Some(hwnd);
                }
            }
        }
    }
    None
}

fn is_hwnd_cloaked(hwnd: HWND) -> bool {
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

fn is_overflow_hwnd_actually_shown(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || is_hwnd_cloaked(hwnd)
        {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        (r.right - r.left) >= 40 && (r.bottom - r.top) >= 30
    }
}

/// Returns `true` ONLY when Windows' native System Tray overflow flyout
/// (`TopLevelWindowForOverflowXamlIsland` on Win11 / `NotifyIconOverflowWindow` on Win10)
/// is genuinely visible (uncloaked and non-zero size — Win11 leaves WS_VISIBLE set while cloaked!).
pub fn is_native_tray_overflow_visible() -> bool {
    find_native_tray_overflow_hwnd()
        .map(is_overflow_hwnd_actually_shown)
        .unwrap_or(false)
}

fn snap_native_tray_overflow_to_anchor(hwnd: HWND, anchor: TrayOverflowAnchor) -> bool {
    if !is_overflow_hwnd_actually_shown(hwnd) {
        return false;
    }
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w < 40 || h < 30 {
            return false;
        }
        let (dx, dy) = compute_tray_overflow_pos(anchor, w, h);
        if (r.left - dx).abs() > 2 || (r.top - dy).abs() > 2 {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                dx,
                dy,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
        true
    }
}

/// Triggers Windows' native System Tray overflow chevron (`Show Hidden Icons` UIA chevron / `Win + B`).
pub fn open_native_tray_overflow() {
    if invoke_tray_chevron() {
        return;
    }
    send_key_chord(&[VK_LWIN, VK_B]);
}

static OVERFLOW_ACTION_BUSY: AtomicBool = AtomicBool::new(false);

struct OverflowActionPermit;
impl OverflowActionPermit {
    fn acquire() -> Option<Self> {
        OVERFLOW_ACTION_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}
impl Drop for OverflowActionPermit {
    fn drop(&mut self) {
        OVERFLOW_ACTION_BUSY.store(false, Ordering::Release);
    }
}

fn wait_for_overflow_and_snap(anchor: TrayOverflowAnchor, max_checks: usize) -> Option<HWND> {
    for _ in 0..max_checks {
        if let Some(hwnd) = find_native_tray_overflow_hwnd() {
            if snap_native_tray_overflow_to_anchor(hwnd, anchor) {
                return Some(hwnd);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    None
}

/// Opens (or toggles closed) Windows' native System Tray overflow flyout reliably from a Dock click
/// and repositions it directly beside the Dock's `^` icon when `anchor` is provided.
/// Verifies that Explorer actually uncloaked and showed the flyout — automatically retrying once
/// with foreground handoff + `Win+B -> Space` fallback so clicking `^` works 100% of the time!
pub fn open_native_tray_overflow_reliable(dock_hwnd: HWND, anchor: Option<TrayOverflowAnchor>) {
    let Some(permit) = OverflowActionPermit::acquire() else {
        return;
    };
    let hwnd_raw = dock_hwnd.0 as isize;
    std::thread::spawn(move || {
        let _permit = permit;
        // Wait for WM_LBUTTONUP to drain cleanly before asking Explorer to toggle the flyout
        std::thread::sleep(std::time::Duration::from_millis(45));
        let com_ok = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
            .is_ok()
        };

        let Some(anc) = anchor else {
            // Closing an already-open flyout
            if is_native_tray_overflow_visible() {
                let _ = invoke_tray_chevron();
            }
            if com_ok {
                unsafe {
                    windows::Win32::System::Com::CoUninitialize();
                }
            }
            return;
        };

        // Attempt 1: Native UIA chevron invoke
        let _ = invoke_tray_chevron();
        let mut snapped = wait_for_overflow_and_snap(anc, 18);

        // Attempt 2: If Explorer silently dropped the first UIA invoke (common right after a click
        // or when another app holds foreground lock), gently release foreground via dock_hwnd and retry!
        if snapped.is_none() {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(HWND(
                    hwnd_raw as *mut _,
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            let _ = invoke_tray_chevron();
            snapped = wait_for_overflow_and_snap(anc, 18);
        }

        // Attempt 3: Guaranteed Windows shell shortcut fallback (`Win+B` focuses chevron, `Space` opens it)
        if snapped.is_none() {
            send_key_chord(&[VK_LWIN, VK_B]);
            std::thread::sleep(std::time::Duration::from_millis(60));
            send_key_chord(&[VK_SPACE]);
            snapped = wait_for_overflow_and_snap(anc, 22);
        }

        // Keep anchored right above the Dock `^` icon through Explorer's short open-animation settle
        if let Some(hwnd) = snapped {
            for &delay_ms in &[25u64, 55, 100] {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                if !snap_native_tray_overflow_to_anchor(hwnd, anc) {
                    break;
                }
            }
        }

        if com_ok {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    });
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
            std::thread::sleep(std::time::Duration::from_millis(800));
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
