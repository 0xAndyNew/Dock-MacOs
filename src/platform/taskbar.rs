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
use std::sync::{Mutex, Once, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABM_WINDOWPOSCHANGED, ABS_AUTOHIDE,
    APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, FindWindowW,
    GetLayeredWindowAttributes, GetWindowLongPtrW, IsWindow, PostMessageW, RegisterClassW,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWLP_USERDATA, GWL_EXSTYLE, HWND_TOPMOST, LWA_ALPHA, SPIF_SENDCHANGE,
    SPI_SETWORKAREA, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOW, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

static TASKBAR_HIDDEN: AtomicBool = AtomicBool::new(false);
static TASKBAR_USE_AUTOHIDE: AtomicBool = AtomicBool::new(true);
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

/// Hides the native Windows 10/11 Taskbar cleanly on all monitors.
/// When `use_autohide` is `true` (Auto-Hide Dock or Left/Right edge), enables `ABS_AUTOHIDE`
/// so the bottom strip is freed. When `false` (Pinned Bottom Dock), keeps `ABS_AUTOHIDE` off
/// while ghosting the taskbar (`alpha=0 + click-through`) so Windows 11 Electron/Chromium apps
/// never draw their 2px white auto-hide bottom seam!
pub fn hide_windows_taskbar_with_mode(use_autohide: bool) {
    TASKBAR_USE_AUTOHIDE.store(use_autohide, Ordering::SeqCst);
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

    // Ghost BEFORE toggling autohide so Shell_TrayWnd never flashes visibly during state transitions
    for &hwnd in &bars {
        if !is_ghosted(hwnd) {
            set_ghost(hwnd, true);
        }
    }
    if query_windows_autohide() != Some(use_autohide) {
        set_windows_autohide(use_autohide);
    }
    for hwnd in bars {
        if !is_ghosted(hwnd) {
            set_ghost(hwnd, true);
        }
    }
    TASKBAR_HIDDEN.store(true, Ordering::SeqCst);
}

/// Switches whether a hidden native Windows Taskbar uses `ABS_AUTOHIDE` without unghosting it.
pub fn set_taskbar_autohide_mode(use_autohide: bool) {
    TASKBAR_USE_AUTOHIDE.store(use_autohide, Ordering::SeqCst);
    if !TASKBAR_HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    hide_windows_taskbar_with_mode(use_autohide);
}

pub fn is_taskbar_using_autohide() -> bool {
    TASKBAR_USE_AUTOHIDE.load(Ordering::SeqCst)
}

/// Hides the native Windows 10/11 Taskbar cleanly on all monitors using Muelle's auto-hide + ghost method.
pub fn hide_windows_taskbar() {
    hide_windows_taskbar_with_mode(TASKBAR_USE_AUTOHIDE.load(Ordering::SeqCst));
}

/// Repairs taskbar ghosting and auto-hide if Explorer launched late, restarted, or reset window attributes.
pub fn ensure_taskbar_hidden() {
    let use_autohide = TASKBAR_USE_AUTOHIDE.load(Ordering::SeqCst);
    let bars = find_all_taskbars();
    if bars.is_empty() {
        return;
    }
    if !TASKBAR_HIDDEN.load(Ordering::SeqCst) {
        hide_windows_taskbar_with_mode(use_autohide);
        return;
    }
    if query_windows_autohide() != Some(use_autohide) {
        for &hwnd in &bars {
            if !is_ghosted(hwnd) {
                set_ghost(hwnd, true);
            }
        }
        set_windows_autohide(use_autohide);
    }
    for hwnd in bars {
        if !is_ghosted(hwnd) {
            set_ghost(hwnd, true);
        }
    }
}

/// Unconditionally restores the native Windows Taskbar visibility AND original auto-hide setting.
pub fn restore_windows_taskbar() {
    restore_all_spi_work_areas();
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
            restore_all_spi_work_areas();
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
    restore_all_spi_work_areas();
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

/// Computes the exact screen-edge space (in DIPs) occupied by a pinned Dock
/// (glass pill thickness + screen-edge margin) so maximized and snapped windows
/// sit flush against the Dock edge with zero gap, just like the Windows Taskbar.
pub fn compute_pinned_dock_reserve_dips(icon_size: f32) -> f32 {
    let base = icon_size.clamp(20.0, 96.0);
    let padding = (base * (9.0 / 48.0)).max(6.0);
    let pill_thickness = base + 2.0 * padding;
    let edge_margin = 10.0_f32;
    pill_thickness + edge_margin
}

/// Computes the exact screen-pixel work-area reservation that aligns pixel-for-pixel
/// with the rendered Dock glass pill edge (`MuelleScene::apply_frame`) across all DPI scales.
pub fn compute_pinned_dock_reserve_px(icon_size: f32, edge: AppBarEdge, scale: f32) -> i32 {
    let scale = scale.max(1.0);
    let base = icon_size.clamp(20.0, 96.0);
    let padding = (base * (9.0 / 48.0)).max(6.0);
    let pill_thickness = base + 2.0 * padding;
    let edge_margin = 10.0_f32;
    match edge {
        AppBarEdge::Bottom | AppBarEdge::Right => {
            let cross_px = (280.0 * scale).round();
            let inner_dips = (cross_px / scale) - edge_margin - pill_thickness;
            let inner_px = (inner_dips * scale).round();
            (cross_px - inner_px).round().max(1.0) as i32
        }
        AppBarEdge::Left | AppBarEdge::Top => {
            let margin_px = (edge_margin * scale).round();
            let pill_px = (pill_thickness * scale).round();
            (margin_px + pill_px).round().max(1.0) as i32
        }
    }
}

/// Carves `thickness_px` from `edge` of `base_work_area`, clamped inside `monitor_bounds`
/// while preserving at least 200px of usable space along the carved axis.
pub fn compute_target_work_area(
    monitor_bounds: RectI,
    base_work_area: RectI,
    edge: AppBarEdge,
    thickness_px: i32,
) -> RectI {
    let t = thickness_px.max(0);
    let mut w = RectI::new(
        base_work_area.left.max(monitor_bounds.left),
        base_work_area.top.max(monitor_bounds.top),
        base_work_area.right.min(monitor_bounds.right),
        base_work_area.bottom.min(monitor_bounds.bottom),
    );
    match edge {
        AppBarEdge::Bottom => {
            let min_bottom = (w.top + 200).min(monitor_bounds.bottom);
            let target_bottom = (monitor_bounds.bottom - t).max(min_bottom);
            w.bottom = w.bottom.min(target_bottom);
        }
        AppBarEdge::Top => {
            let max_top = (w.bottom - 200).max(monitor_bounds.top);
            let target_top = (monitor_bounds.top + t).min(max_top);
            w.top = w.top.max(target_top);
        }
        AppBarEdge::Left => {
            let max_left = (w.right - 200).max(monitor_bounds.left);
            let target_left = (monitor_bounds.left + t).min(max_left);
            w.left = w.left.max(target_left);
        }
        AppBarEdge::Right => {
            let min_right = (w.left + 200).min(monitor_bounds.right);
            let target_right = (monitor_bounds.right - t).max(min_right);
            w.right = w.right.min(target_right);
        }
    }
    w
}

/// Verifies whether `live_work` actually reserves at least `thickness_px` (with 2px tolerance)
/// along `edge` of `monitor_bounds`.
pub fn work_area_satisfies_reservation(
    live_work: RectI,
    monitor_bounds: RectI,
    edge: AppBarEdge,
    thickness_px: i32,
) -> bool {
    if live_work.width() <= 0 || live_work.height() <= 0 {
        return false;
    }
    let t = thickness_px.max(0);
    match edge {
        AppBarEdge::Bottom => live_work.bottom <= monitor_bounds.bottom - t + 2,
        AppBarEdge::Left => live_work.left >= monitor_bounds.left + t - 2,
        AppBarEdge::Right => live_work.right <= monitor_bounds.right - t + 2,
        AppBarEdge::Top => live_work.top >= monitor_bounds.top + t - 2,
    }
}

/// Verifies whether `live_work` matches the exact target reservation edge (within ±2px)
/// so a hidden native taskbar cannot accidentally over-reserve space beneath a pinned Dock.
pub fn work_area_matches_exact_reservation(
    live_work: RectI,
    monitor_bounds: RectI,
    edge: AppBarEdge,
    thickness_px: i32,
) -> bool {
    if live_work.width() <= 0 || live_work.height() <= 0 {
        return false;
    }
    let t = thickness_px.max(0);
    match edge {
        AppBarEdge::Bottom => (live_work.bottom - (monitor_bounds.bottom - t)).abs() <= 2,
        AppBarEdge::Left => (live_work.left - (monitor_bounds.left + t)).abs() <= 2,
        AppBarEdge::Right => (live_work.right - (monitor_bounds.right - t)).abs() <= 2,
        AppBarEdge::Top => (live_work.top - (monitor_bounds.top + t)).abs() <= 2,
    }
}

/// Computes how many additional pixels our AppBar needs to reserve on top of an already-reserved
/// ghosted native taskbar (`ABS_AUTOHIDE = false`). Returns:
/// - `Some(extra)` (`extra >= 0`) when the native taskbar already occupies `<= thickness_px`
///   and stacking `extra` pixels reaches the exact flush edge.
/// - `None` when the native taskbar occupies MORE than `thickness_px` (caller must enable `ABS_AUTOHIDE`).
pub fn compute_additional_appbar_strip_px(
    monitor_bounds: RectI,
    base_work_area: RectI,
    edge: AppBarEdge,
    thickness_px: i32,
) -> Option<i32> {
    let t = thickness_px.max(1);
    match edge {
        AppBarEdge::Bottom => {
            let desired_bottom = monitor_bounds.bottom - t;
            if base_work_area.bottom < desired_bottom - 1 {
                None
            } else {
                Some((base_work_area.bottom - desired_bottom).max(0))
            }
        }
        AppBarEdge::Top => {
            let desired_top = monitor_bounds.top + t;
            if base_work_area.top > desired_top + 1 {
                None
            } else {
                Some((desired_top - base_work_area.top).max(0))
            }
        }
        AppBarEdge::Left => {
            let desired_left = monitor_bounds.left + t;
            if base_work_area.left > desired_left + 1 {
                None
            } else {
                Some((desired_left - base_work_area.left).max(0))
            }
        }
        AppBarEdge::Right => {
            let desired_right = monitor_bounds.right - t;
            if base_work_area.right < desired_right - 1 {
                None
            } else {
                Some((base_work_area.right - desired_right).max(0))
            }
        }
    }
}

static SPI_WORKAREA_BACKUPS: OnceLock<Mutex<Vec<(RectI, RectI)>>> = OnceLock::new();
static ANCHOR_CLASS_ONCE: Once = Once::new();

fn spi_workarea_backups() -> &'static Mutex<Vec<(RectI, RectI)>> {
    SPI_WORKAREA_BACKUPS.get_or_init(|| Mutex::new(Vec::new()))
}

fn record_spi_workarea_backup(monitor_bounds: RectI, restore_work_area: RectI) {
    if let Ok(mut list) = spi_workarea_backups().lock() {
        if !list.iter().any(|(m, _)| *m == monitor_bounds) {
            list.push((monitor_bounds, restore_work_area));
        }
    }
}

fn remove_spi_workarea_backup(monitor_bounds: RectI) {
    if let Ok(mut list) = spi_workarea_backups().lock() {
        list.retain(|(m, _)| *m != monitor_bounds);
    }
}

fn apply_spi_work_area(work_area: RectI) {
    let mut rc = RECT::from(work_area);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut _),
            SPIF_SENDCHANGE,
        );
    }
}

/// Restores any monitor work areas modified via `SPI_SETWORKAREA` fallback.
pub fn restore_all_spi_work_areas() {
    let entries: Vec<(RectI, RectI)> = if let Ok(mut list) = spi_workarea_backups().lock() {
        list.drain(..).collect()
    } else {
        Vec::new()
    };
    for (_, restore_rect) in entries {
        apply_spi_work_area(restore_rect);
    }
}

/// Queries the live Windows work area (`rcWork`) for the monitor matching `monitor_bounds`.
pub fn query_monitor_work_area(monitor_bounds: RectI) -> Option<RectI> {
    let mon_rc = RECT::from(monitor_bounds);
    unsafe {
        let hmon = MonitorFromRect(&mon_rc, MONITOR_DEFAULTTONEAREST);
        if hmon.0.is_null() {
            return None;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            Some(RectI::from(mi.rcWork))
        } else {
            None
        }
    }
}

unsafe extern "system" fn anchor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if (0x8000..=0xBFFF).contains(&msg) {
        let notify_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if notify_ptr != 0 {
            let _ = PostMessageW(HWND(notify_ptr as *mut _), msg, wparam, lparam);
            return LRESULT(0);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_appbar_anchor_window(notify_hwnd: HWND, rect: RectI) -> Option<HWND> {
    let cls = to_wide("MacDockAppBarAnchorClass");
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        ANCHOR_CLASS_ONCE.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(anchor_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.width().max(1),
            rect.height().max(1),
            None,
            None,
            hinst,
            None,
        )
        .ok()?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, notify_hwnd.0 as isize);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            rect.left,
            rect.top,
            rect.width().max(1),
            rect.height().max(1),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        Some(hwnd)
    }
}

/// Manages a pinned Dock screen-edge work-area reservation using a dedicated click-through
/// AppBar anchor window plus an `SPI_SETWORKAREA` fallback when Windows ignores `SHAppBarMessage`.
pub struct DockWorkAreaReservation {
    anchor_hwnd: HWND,
    appbar: Option<AppBarReservation>,
    monitor_bounds: RectI,
    edge: AppBarEdge,
    thickness_px: i32,
    hide_windows_taskbar: bool,
    reserved_work_area: RectI,
    spi_fallback_active: bool,
    spi_restore_work_area: RectI,
}

impl DockWorkAreaReservation {
    pub fn reserve(
        notify_hwnd: HWND,
        callback_msg: u32,
        monitor_bounds: RectI,
        current_work_area: RectI,
        edge: AppBarEdge,
        thickness_px: i32,
        hide_windows_taskbar: bool,
    ) -> Self {
        let t = thickness_px.max(1);
        let pre_work = query_monitor_work_area(monitor_bounds).unwrap_or(current_work_area);

        // When hiding Windows Taskbar on a pinned Bottom Dock without ABS_AUTOHIDE (eliminating
        // Windows 11's 2px white Electron/Chromium auto-hide seam), Shell_TrayWnd already reserves
        // its native strip (48px) invisibly, so our AppBar only reserves the exact remaining delta!
        let appbar_strip_px = if hide_windows_taskbar
            && edge == AppBarEdge::Bottom
            && !is_taskbar_using_autohide()
        {
            match compute_additional_appbar_strip_px(monitor_bounds, pre_work, edge, t) {
                Some(extra) => extra,
                None => {
                    // Native taskbar is taller than the Dock (e.g. crowded auto-shrunk Dock < 48px)
                    // -> fall back cleanly to ABS_AUTOHIDE + full AppBar reservation.
                    set_taskbar_autohide_mode(true);
                    t
                }
            }
        } else {
            t
        };

        let (anchor_hwnd, mut appbar) = if appbar_strip_px > 0 {
            let desired_strip = match edge {
                AppBarEdge::Bottom => RectI::new(
                    monitor_bounds.left,
                    (monitor_bounds.bottom - appbar_strip_px).max(monitor_bounds.top),
                    monitor_bounds.right,
                    monitor_bounds.bottom,
                ),
                AppBarEdge::Top => RectI::new(
                    monitor_bounds.left,
                    monitor_bounds.top,
                    monitor_bounds.right,
                    (monitor_bounds.top + appbar_strip_px).min(monitor_bounds.bottom),
                ),
                AppBarEdge::Left => RectI::new(
                    monitor_bounds.left,
                    monitor_bounds.top,
                    (monitor_bounds.left + appbar_strip_px).min(monitor_bounds.right),
                    monitor_bounds.bottom,
                ),
                AppBarEdge::Right => RectI::new(
                    (monitor_bounds.right - appbar_strip_px).max(monitor_bounds.left),
                    monitor_bounds.top,
                    monitor_bounds.right,
                    monitor_bounds.bottom,
                ),
            };

            let anchor_hwnd =
                create_appbar_anchor_window(notify_hwnd, desired_strip).unwrap_or_default();
            let appbar = if !anchor_hwnd.0.is_null() {
                let mut bar = AppBarReservation::new(anchor_hwnd, callback_msg);
                let assigned = bar.set_position(edge, desired_strip);
                unsafe {
                    let _ = SetWindowPos(
                        anchor_hwnd,
                        HWND_TOPMOST,
                        assigned.left,
                        assigned.top,
                        assigned.width().max(1),
                        assigned.height().max(1),
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    let mut abd = APPBARDATA {
                        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                        hWnd: anchor_hwnd,
                        uEdge: edge.to_win32(),
                        rc: RECT::from(assigned),
                        ..Default::default()
                    };
                    SHAppBarMessage(ABM_WINDOWPOSCHANGED, &mut abd);
                }
                Some(bar)
            } else {
                None
            };
            (anchor_hwnd, appbar)
        } else {
            (HWND::default(), None)
        };

        let live_work = query_monitor_work_area(monitor_bounds).unwrap_or(pre_work);
        let is_valid = if hide_windows_taskbar {
            work_area_matches_exact_reservation(live_work, monitor_bounds, edge, t)
        } else {
            work_area_satisfies_reservation(live_work, monitor_bounds, edge, t)
        };
        let (reserved_work_area, spi_fallback_active, spi_restore_work_area) = if !is_valid {
            let base = if hide_windows_taskbar {
                monitor_bounds
            } else {
                live_work
            };
            let target_work = compute_target_work_area(monitor_bounds, base, edge, t);
            apply_spi_work_area(target_work);
            record_spi_workarea_backup(monitor_bounds, base);
            let after = query_monitor_work_area(monitor_bounds).unwrap_or(target_work);
            (after, true, base)
        } else {
            (live_work, false, live_work)
        };

        // Keep `appbar` alive until Drop; suppress unused_mut warning if needed
        let _ = &mut appbar;

        Self {
            anchor_hwnd,
            appbar,
            monitor_bounds,
            edge,
            thickness_px: t,
            hide_windows_taskbar,
            reserved_work_area,
            spi_fallback_active,
            spi_restore_work_area,
        }
    }

    pub fn matches(&self, monitor_bounds: RectI, edge: AppBarEdge, thickness_px: i32) -> bool {
        self.monitor_bounds == monitor_bounds
            && self.edge == edge
            && self.thickness_px == thickness_px.max(1)
    }

    pub fn is_live_work_area_valid(&self) -> bool {
        query_monitor_work_area(self.monitor_bounds).map_or(false, |live| {
            if self.hide_windows_taskbar {
                work_area_matches_exact_reservation(
                    live,
                    self.monitor_bounds,
                    self.edge,
                    self.thickness_px,
                )
            } else {
                work_area_satisfies_reservation(
                    live,
                    self.monitor_bounds,
                    self.edge,
                    self.thickness_px,
                )
            }
        })
    }

    pub fn work_area(&self) -> RectI {
        if let Some(live) = query_monitor_work_area(self.monitor_bounds) {
            let ok = if self.hide_windows_taskbar {
                work_area_matches_exact_reservation(
                    live,
                    self.monitor_bounds,
                    self.edge,
                    self.thickness_px,
                )
            } else {
                work_area_satisfies_reservation(
                    live,
                    self.monitor_bounds,
                    self.edge,
                    self.thickness_px,
                )
            };
            if ok {
                return live;
            }
        }
        self.reserved_work_area
    }

    pub fn monitor_bounds(&self) -> RectI {
        self.monitor_bounds
    }
}

impl Drop for DockWorkAreaReservation {
    fn drop(&mut self) {
        self.appbar.take();
        if !self.anchor_hwnd.0.is_null() {
            unsafe {
                SetWindowLongPtrW(self.anchor_hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.anchor_hwnd);
            }
            self.anchor_hwnd = HWND::default();
        }
        if self.spi_fallback_active {
            apply_spi_work_area(self.spi_restore_work_area);
            remove_spi_workarea_backup(self.monitor_bounds);
            self.spi_fallback_active = false;
        }
    }
}
