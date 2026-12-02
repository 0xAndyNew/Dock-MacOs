//! Replaces the Windows 10/11 taskbar reliably using Muelle's proven technique:
//! On Windows 11, `ShowWindow(SW_HIDE)` fails because Explorer immediately shows the taskbar again.
//! Instead we:
//! 1. Back up the user's original taskbar auto-hide setting to `%LOCALAPPDATA%\MacDock\taskbar-original`.
//! 2. Enable native auto-hide via `ABM_SETSTATE(ABS_AUTOHIDE)` (frees screen work area cleanly!).
//! 3. Ghost every taskbar HWND (`Shell_TrayWnd` + `Shell_SecondaryTrayWnd`) with
//!    `WS_EX_LAYERED | WS_EX_TRANSPARENT` + `SetLayeredWindowAttributes(..., 0, LWA_ALPHA)`.
//! 4. On exit / crash / `Ctrl+Shift+Alt+T`, remove ghosting and restore the exact saved auto-hide state!

use super::{to_wide, RectI};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, RECT};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetLayeredWindowAttributes, GetWindowLongPtrW, IsWindow,
    SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, GWL_EXSTYLE, LWA_ALPHA, SW_SHOW,
    WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

static TASKBAR_HIDDEN: AtomicBool = AtomicBool::new(false);
static PRESERVE_TASKBAR_ON_EXIT: AtomicBool = AtomicBool::new(false);
const GHOST_STYLES: isize = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;

pub fn is_taskbar_hidden() -> bool {
    TASKBAR_HIDDEN.load(Ordering::SeqCst)
}

/// Marks whether `TaskbarSafetyGuard::drop` should keep Windows Taskbar's `ABS_AUTOHIDE`
/// intact during a Windows reboot/shutdown so the native taskbar does not flash on next logon.
pub fn set_preserve_taskbar_on_exit(preserve: bool) {
    PRESERVE_TASKBAR_ON_EXIT.store(preserve, Ordering::SeqCst);
}

pub fn should_preserve_taskbar_on_exit() -> bool {
    PRESERVE_TASKBAR_ON_EXIT.load(Ordering::SeqCst)
}

/// Policy helper: keep native taskbar auto-hidden across reboot/shutdown ONLY when MacDock is
/// hiding the taskbar AND configured to launch automatically on next Windows logon.
pub fn should_preserve_taskbar_during_session_end(
    hide_windows_taskbar: bool,
    launch_at_startup: bool,
) -> bool {
    hide_windows_taskbar && launch_at_startup
}

fn backup_file_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("MacDock").join("taskbar-original")
}

fn find_all_taskbars() -> Vec<HWND> {
    let mut bars = Vec::new();
    unsafe {
        let primary_cls = to_wide("Shell_TrayWnd");
        if let Ok(hwnd) = FindWindowW(PCWSTR(primary_cls.as_ptr()), PCWSTR::null()) {
            if !hwnd.0.is_null() {
                bars.push(hwnd);
            }
        }
        let secondary_cls = to_wide("Shell_SecondaryTrayWnd");
        let mut prev = HWND::default();
        loop {
            match FindWindowExW(
                HWND::default(),
                prev,
                PCWSTR(secondary_cls.as_ptr()),
                PCWSTR::null(),
            ) {
                Ok(hwnd) if !hwnd.0.is_null() => {
                    bars.push(hwnd);
                    prev = hwnd;
                }
                _ => break,
            }
        }
    }
    bars
}

fn query_windows_autohide() -> Option<bool> {
    let primary_cls = to_wide("Shell_TrayWnd");
    let primary = unsafe { FindWindowW(PCWSTR(primary_cls.as_ptr()), PCWSTR::null()).ok()? };
    if primary.0.is_null() || !unsafe { IsWindow(primary).as_bool() } {
        return None;
    }
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: primary,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } as u32;
    Some((state & ABS_AUTOHIDE) != 0)
}

fn set_windows_autohide(enable: bool) {
    let primary_cls = to_wide("Shell_TrayWnd");
    let Ok(primary) = (unsafe { FindWindowW(PCWSTR(primary_cls.as_ptr()), PCWSTR::null()) }) else {
        return;
    };
    if primary.0.is_null() {
        return;
    }
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: primary,
        ..Default::default()
    };
    unsafe {
        let current = SHAppBarMessage(ABM_GETSTATE, &mut data) as u32;
        let next = (current & !ABS_AUTOHIDE) | if enable { ABS_AUTOHIDE } else { 0 };
        data.lParam = LPARAM(next as isize);
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
}

fn is_ghosted(hwnd: HWND) -> bool {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (style & GHOST_STYLES) != GHOST_STYLES {
            return false;
        }
        let mut alpha: u8 = 255;
        let mut flags = Default::default();
        if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok() {
            return alpha == 0;
        }
        false
    }
}

fn set_ghost(hwnd: HWND, ghost: bool) {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ghost {
            if (style & GHOST_STYLES) != GHOST_STYLES {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | GHOST_STYLES);
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if (style & GHOST_STYLES) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !GHOST_STYLES);
            }
        }
    }
}

/// Hides the native Windows 10/11 Taskbar cleanly on all monitors using Muelle's auto-hide + ghost method.
pub fn hide_windows_taskbar() {
    let bars = find_all_taskbars();
    if bars.is_empty() {
        return;
    }

    // Back up original auto-hide preference ONCE before modifying it
    let backup_path = backup_file_path();
    if !backup_path.exists() {
        if let Some(orig_autohide) = query_windows_autohide() {
            if let Some(parent) = backup_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut f) = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&backup_path)
            {
                let _ = f.write_all(if orig_autohide { b"1" } else { b"0" });
            }
        }
    }

    // Enable Windows auto-hide so work area is freed, then ghost every taskbar window (alpha=0 + click-through)
    if query_windows_autohide() == Some(false) {
        set_windows_autohide(true);
    }
    for hwnd in bars {
        if !is_ghosted(hwnd) {
            set_ghost(hwnd, true);
        }
    }
    TASKBAR_HIDDEN.store(true, Ordering::SeqCst);
}

/// Repairs taskbar ghosting and auto-hide if Explorer launched late, restarted, or reset window attributes.
pub fn ensure_taskbar_hidden() {
    let bars = find_all_taskbars();
    if bars.is_empty() {
        return;
    }
    if !TASKBAR_HIDDEN.load(Ordering::SeqCst) {
        hide_windows_taskbar();
        return;
    }
    if query_windows_autohide() == Some(false) {
        set_windows_autohide(true);
    }
    for hwnd in bars {
        if !is_ghosted(hwnd) {
            set_ghost(hwnd, true);
        }
    }
}

/// Unconditionally restores the native Windows Taskbar visibility AND original auto-hide setting.
pub fn restore_windows_taskbar() {
    let bars = find_all_taskbars();
    for hwnd in bars {
        set_ghost(hwnd, false);
    }

    let backup_path = backup_file_path();
    if let Ok(contents) = fs::read_to_string(&backup_path) {
        let orig_autohide = contents.trim() == "1";
        set_windows_autohide(orig_autohide);
        let _ = fs::remove_file(&backup_path);
    } else {
        // Safe default if no backup exists: ensure taskbar is visible (autohide off)
        set_windows_autohide(false);
    }

    TASKBAR_HIDDEN.store(false, Ordering::SeqCst);
}

pub fn toggle_windows_taskbar() -> bool {
    if is_taskbar_hidden() {
        restore_windows_taskbar();
        false
    } else {
        hide_windows_taskbar();
        true
    }
}

/// RAII safety guard + panic hook + Ctrl-C handler so the user is NEVER stuck without a taskbar.
pub struct TaskbarSafetyGuard;

impl TaskbarSafetyGuard {
    pub fn install(hide_now: bool) -> Self {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_windows_taskbar();
            prev_hook(info);
        }));

        unsafe {
            let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), true);
        }

        if hide_now {
            hide_windows_taskbar();
        }
        Self
    }
}

impl Drop for TaskbarSafetyGuard {
    fn drop(&mut self) {
        if !should_preserve_taskbar_on_exit() {
            restore_windows_taskbar();
        }
    }
}

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> BOOL {
    restore_windows_taskbar();
    BOOL(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppBarEdge {
    Top,
    Bottom,
    Left,
    Right,
}

impl AppBarEdge {
    fn to_win32(self) -> u32 {
        match self {
            AppBarEdge::Top => ABE_TOP,
            AppBarEdge::Bottom => ABE_BOTTOM,
            AppBarEdge::Left => ABE_LEFT,
            AppBarEdge::Right => ABE_RIGHT,
        }
    }
}

/// Manages a Win32 Shell AppBar reservation so maximized windows snap cleanly above a pinned Dock.
pub struct AppBarReservation {
    hwnd: HWND,
    registered: bool,
}

impl AppBarReservation {
    pub fn new(hwnd: HWND, callback_msg: u32) -> Self {
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: callback_msg,
            ..Default::default()
        };
        let ok = unsafe { SHAppBarMessage(ABM_NEW, &mut abd) != 0 };
        Self {
            hwnd,
            registered: ok,
        }
    }

    pub fn set_position(&mut self, edge: AppBarEdge, desired: RectI) -> RectI {
        if !self.registered {
            return desired;
        }
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uEdge: edge.to_win32(),
            rc: RECT::from(desired),
            lParam: LPARAM(0),
            ..Default::default()
        };
        unsafe {
            SHAppBarMessage(ABM_QUERYPOS, &mut abd);
            match edge {
                AppBarEdge::Top => abd.rc.bottom = abd.rc.top + desired.height(),
                AppBarEdge::Bottom => abd.rc.top = abd.rc.bottom - desired.height(),
                AppBarEdge::Left => abd.rc.right = abd.rc.left + desired.width(),
                AppBarEdge::Right => abd.rc.left = abd.rc.right - desired.width(),
            }
            SHAppBarMessage(ABM_SETPOS, &mut abd);
        }
        RectI::from(abd.rc)
    }

    pub fn unregister(&mut self) {
        if self.registered {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                ..Default::default()
            };
            unsafe {
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
            self.registered = false;
        }
    }
}

impl Drop for AppBarReservation {
    fn drop(&mut self) {
        self.unregister();
    }
}
