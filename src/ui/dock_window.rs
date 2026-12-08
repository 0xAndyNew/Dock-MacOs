use crate::config::persistence::save_config;
use crate::config::{
    AutoHideMode, DockConfig, DockPosition, GlassMaterial, MultiMonitorMode, PinnedApp,
    PinnedFolder, StackViewStyle,
};
use crate::physics::magnification::SlotKind;
use crate::platform::drag_drop::{
    pick_app_to_pin, DragEventQueue, ExternalDragEvent, OleDropRegistration, WM_MACDOCK_OLE_DRAG,
};
use crate::platform::monitors::monitor_at_point;
use crate::platform::recycle_bin::{empty_recycle_bin, move_paths_to_trash, open_recycle_bin};
use crate::platform::search_index::SearchIndex;
use crate::platform::system_info::{
    is_launch_at_startup_fast, optimize_existing_startup_async, set_launch_at_startup,
};
use crate::platform::taskbar::{
    compute_pinned_dock_reserve_px, ensure_taskbar_hidden, hide_windows_taskbar,
    restore_windows_taskbar, set_preserve_taskbar_on_exit, set_taskbar_autohide_mode,
    should_preserve_taskbar_during_session_end, should_preserve_taskbar_on_exit,
    toggle_windows_taskbar, AppBarEdge, DockWorkAreaReservation,
};
use crate::platform::tray_bridge::{
    activate_running_tray_app_by_path, activate_tray_item, force_quit_tray_item, invoke_tray_icon,
    is_native_tray_overflow_visible, open_native_tray_overflow_reliable, quit_tray_item,
    TrayOverflowAnchor,
};
use crate::platform::window_tracker::{
    any_visible_window_on_monitor, any_window_overlaps_or_fullscreen,
    clear_pending_winevent_coalesce, fit_windows_above_pinned_dock, focus_app_windows,
    focus_window, force_quit_pids, friendly_app_name, get_window_flight_rects, hide_app_windows,
    is_any_fullscreen_game_foreground, is_fullscreen_game_on_monitor, is_group_foreground_live,
    is_real_visible_window_live, is_window_minimized_live, is_window_valid_live,
    live_foreground_on_monitor, live_foreground_overlaps_rect, minimize_window, normalize_app_key,
    order_minimized_windows_newest_first, order_visible_windows_newest_first, query_process_aumid,
    quit_app_windows, restore_window_background, set_dwm_transitions_disabled, show_app_windows,
    PinnedWindowClampState, TrackedWindow, WinEventWatcher, WM_MACDOCK_WINEVENT,
};
use crate::platform::{
    allow_uipi_messages_for_window, can_launch_as_admin, copy_text_to_clipboard,
    is_process_elevated, launch_app, launch_app_as_admin, open_file_with_app,
    open_start_menu_reliable, reveal_in_explorer, shell_open, to_wide,
    RectI,
};
use crate::render::muelle_scene::{compute_slot_rect, MuelleScene, ScenePillDips, SlotVisualSpec};
use crate::render::GpuContext;
use crate::state::dock_state::{
    build_pinned_app_from_running, DockSlotItem, DockState, ExternalDragState, InternalDragState,
    ResizeDividerDrag,
};
use crate::ui::context_menu::{ContextMenuEntry, ContextMenuItem, ContextMenuPopup};
use crate::ui::control_center::ControlCenterPopup;
use crate::ui::settings_window::SettingsWindow;
use crate::ui::spotlight_window::SpotlightWindow;
use crate::ui::stacks_popup::StacksPopup;
use crate::ui::tray_popup::TrayPopup;
use crate::ui::window_preview_popup::{WindowPreviewItem, WindowPreviewPopup};
use crate::ui::zoom_animator::WindowZoomAnimator;
use crate::ui::{UiCommand, WM_MACDOCK_COMMAND};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent,
    UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    TME_LEAVE, TRACKMOUSEEVENT, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::ABN_POSCHANGED;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WindowFromPoint, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW,
    IDC_SIZENS, IDC_SIZEWE, SM_CXDRAG, SM_SWAPBUTTON, SPI_SETWORKAREA, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, WINDOW_EX_STYLE, WM_CANCELMODE, WM_CLOSE, WM_DISPLAYCHANGE,
    WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE,
    WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_APPBAR_DOCK: u32 = 0x8000 + 205;

const TIMER_FRAME: usize = 1;
const TIMER_POLL: usize = 2;
const TIMER_STARTUP_GUARD: usize = 3;
const HOTKEY_TOGGLE_TASKBAR: i32 = 9001;
const HOTKEY_SPOTLIGHT: i32 = 9002;
const WM_DWMCOMPOSITIONCHANGED: u32 = 0x031E;
const WM_POWERBROADCAST: u32 = 0x0218;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_CONSOLE_CONNECT: usize = 0x1;
const WTS_REMOTE_CONNECT: usize = 0x3;
const WTS_SESSION_UNLOCK: usize = 0x8;

unsafe fn register_session_notifications(hwnd: HWND, register: bool) {
    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let dll = to_wide("wtsapi32.dll");
    let Ok(hmod) = LoadLibraryW(PCWSTR(dll.as_ptr())) else {
        return;
    };
    if register {
        if let Some(proc) = GetProcAddress(hmod, s!("WTSRegisterSessionNotification")) {
            let func: unsafe extern "system" fn(HWND, u32) -> i32 = std::mem::transmute(proc);
            let _ = func(hwnd, 0); // NOTIFY_FOR_THIS_SESSION = 0
        }
    } else if let Some(proc) = GetProcAddress(hmod, s!("WTSUnRegisterSessionNotification")) {
        let func: unsafe extern "system" fn(HWND) -> i32 = std::mem::transmute(proc);
        let _ = func(hwnd);
    }
}
static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn primary_button_down() -> bool {
    unsafe {
        let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetAsyncKeyState(i32::from(key.0)) < 0
    }
}

pub struct DockApp {
    /// Click-through GPU visual canvas (hosts `MuelleScene` + `DWMWA_USE_HOSTBACKDROPBRUSH`)
    pub visual_hwnd: HWND,
    /// Invisible solid input & OLE Drag-Drop window tightly aligned to the Dock pill + rise zone
    pub input_hwnd: HWND,
    gpu: Rc<GpuContext>,
    scene: MuelleScene,
    state: DockState,
    context_menu: Box<ContextMenuPopup>,
    stacks_popup: Box<StacksPopup>,
    tray_popup: Box<TrayPopup>,
    window_preview: Box<WindowPreviewPopup>,
    spotlight: Box<SpotlightWindow>,
    search_index: Arc<SearchIndex>,
    spotlight_hotkey_ok: bool,
    control_center: Box<ControlCenterPopup>,
    settings_win: Box<SettingsWindow>,
    zoom_animator: WindowZoomAnimator,
    appbar_dock: Option<DockWorkAreaReservation>,
    in_appbar_sync: bool,
    pending_appbar_verify_at: Option<Instant>,
    pinned_clamp_state: PinnedWindowClampState,
    _win_events: WinEventWatcher,
    _ole_drop: OleDropRegistration,
    drag_queue: DragEventQueue,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    win_bounds: RectI,
    input_bounds: RectI,
    win_w_dips: f32,
    win_h_dips: f32,
    dpi_scale: f32,
    last_pill_dips: Option<ScenePillDips>,
    last_frame: Instant,
    high_fps_active: bool,
    pending_window_refresh: bool,
    last_window_poll: Instant,
    delayed_refresh_at: Option<Instant>,
    fullscreen_suppressed: bool,
    input_hwnd_hidden: bool,
    tray_overflow_open_on_press: bool,
    preview_open_app_on_press: Option<String>,
    /// `(hwnd, slot_idx, whole_rect, visible_rect, when)` recorded when a Dock click requests minimize.
    /// Genie ONLY launches once Windows confirms minimize via `EVENT_SYSTEM_MINIMIZESTART` (exact Muelle!),
    /// so an app that refuses/blocks minimizing NEVER plays a fake Genie animation!
    pending_dock_minimizes: Vec<(isize, usize, RectI, RectI, Instant)>,
    recent_batch_minimizes: Vec<(isize, Instant)>,
    calmed_windows: Vec<isize>,
    startup_guard_until: Instant,
}

impl DockApp {
    pub fn create(mut config: DockConfig) -> windows::core::Result<Box<Self>> {
        if !config.launch_at_startup && is_launch_at_startup_fast() {
            config.launch_at_startup = true;
            let _ = save_config(&config);
        }
        optimize_existing_startup_async(config.launch_at_startup);

        let gpu = Rc::new(GpuContext::new()?);
        let state = DockState::new(config);
        let drag_queue: DragEventQueue = Arc::new(Mutex::new(Vec::new()));
        let cmd_queue: Arc<Mutex<Vec<UiCommand>>> = Arc::new(Mutex::new(Vec::new()));

        let cls = to_wide("MacDockMainWindowClass");
        unsafe {
            let tc_msg = RegisterWindowMessageW(PCWSTR(to_wide("TaskbarCreated").as_ptr()));
            if tc_msg != 0 {
                WM_TASKBAR_CREATED.store(tc_msg, Ordering::SeqCst);
            }
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(dock_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let mon = state.active_monitor();
            let scale = mon.scale_factor();
            let win_bounds = compute_dock_window_bounds(&mon.bounds, state.config.position, scale);

            // Exact Muelle dual-window flags:
            // - visual_hwnd: WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT (pure click-through GPU glass)
            // - input_hwnd:  WS_EX_NOREDIRECTIONBITMAP (reliable mouse events + OLE RegisterDragDrop!)
            let base =
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;

            let visual_hwnd = CreateWindowExW(
                base | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("MacDock").as_ptr()),
                WS_POPUP,
                win_bounds.left,
                win_bounds.top,
                win_bounds.width(),
                win_bounds.height(),
                None,
                None,
                hinst,
                None,
            )?;

            let input_hwnd = CreateWindowExW(
                base | WINDOW_EX_STYLE::default(),
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("MacDockInput").as_ptr()),
                WS_POPUP,
                win_bounds.left,
                win_bounds.bottom - (76.0 * scale) as i32,
                win_bounds.width(),
                (76.0 * scale) as i32,
                None,
                None,
                hinst,
                None,
            )?;

            let scene = MuelleScene::new(
                &gpu,
                visual_hwnd,
                mon.dpi as f32,
                state.config.glass_material,
                state.dark_mode,
                state.config.position,
            )?;

            let context_menu = ContextMenuPopup::new(gpu.clone(), input_hwnd, cmd_queue.clone())?;
            let stacks_popup = StacksPopup::new(gpu.clone())?;
            let tray_popup = TrayPopup::new(gpu.clone(), input_hwnd, cmd_queue.clone())?;
            let window_preview =
                WindowPreviewPopup::new(gpu.clone(), input_hwnd, cmd_queue.clone())?;
            let search_index = SearchIndex::new();
            search_index.ensure_indexed(
                state.config.pinned_apps.clone(),
                state.config.spotlight_extra_folders.clone(),
                state.config.spotlight_search_files,
                true,
            );
            let spotlight = SpotlightWindow::new(
                gpu.clone(),
                input_hwnd,
                cmd_queue.clone(),
                search_index.clone(),
            )?;
            let control_center =
                ControlCenterPopup::new(gpu.clone(), input_hwnd, cmd_queue.clone())?;
            let settings_win = SettingsWindow::new(gpu.clone(), input_hwnd, cmd_queue.clone())?;
            let zoom_animator = WindowZoomAnimator::new(gpu.clone())?;

            let win_events = WinEventWatcher::start(input_hwnd);
            // Allow UIPI-safe WM_DROPFILES / WM_CLOSE so MacDock works seamlessly in BOTH
            // Standard User and Administrator (elevated) modes!
            allow_uipi_messages_for_window(visual_hwnd);
            allow_uipi_messages_for_window(input_hwnd);
            // When running elevated (Admin), Windows blocks cross-integrity OLE IDropTarget from
            // Medium-integrity Explorer, so enable classic WM_DROPFILES alongside OLE registration!
            let ole_drop = if is_process_elevated() {
                windows::Win32::UI::Shell::DragAcceptFiles(input_hwnd, true);
                OleDropRegistration::register(input_hwnd, input_hwnd, drag_queue.clone())
            } else {
                OleDropRegistration::register(input_hwnd, input_hwnd, drag_queue.clone())
            };

            let _ = RegisterHotKey(
                input_hwnd,
                HOTKEY_TOGGLE_TASKBAR,
                HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_ALT.0),
                'T' as u32,
            );

            let _ = SetWindowPos(
                visual_hwnd,
                HWND_TOPMOST,
                win_bounds.left,
                win_bounds.top,
                win_bounds.width(),
                win_bounds.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetWindowPos(
                input_hwnd,
                HWND_TOPMOST,
                win_bounds.left,
                win_bounds.bottom - (76.0 * scale) as i32,
                win_bounds.width(),
                (76.0 * scale) as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );

            let mut app = Box::new(Self {
                visual_hwnd,
                input_hwnd,
                gpu,
                scene,
                state,
                context_menu,
                stacks_popup,
                tray_popup,
                window_preview,
                spotlight,
                search_index,
                spotlight_hotkey_ok: false,
                control_center,
                settings_win,
                zoom_animator,
                appbar_dock: None,
                in_appbar_sync: false,
                pending_appbar_verify_at: None,
                pinned_clamp_state: PinnedWindowClampState::default(),
                _win_events: win_events,
                _ole_drop: ole_drop,
                drag_queue,
                cmd_queue,
                win_bounds,
                input_bounds: RectI::default(),
                win_w_dips: win_bounds.width() as f32 / scale,
                win_h_dips: win_bounds.height() as f32 / scale,
                dpi_scale: scale,
                last_pill_dips: None,
                last_frame: Instant::now(),
                high_fps_active: true,
                pending_window_refresh: false,
                last_window_poll: Instant::now(),
                delayed_refresh_at: None,
                fullscreen_suppressed: false,
                input_hwnd_hidden: false,
                tray_overflow_open_on_press: false,
                preview_open_app_on_press: None,
                pending_dock_minimizes: Vec::new(),
                recent_batch_minimizes: Vec::new(),
                calmed_windows: Vec::new(),
                startup_guard_until: Instant::now() + Duration::from_secs(12),
            });

            let ptr = &mut *app as *mut DockApp as isize;
            SetWindowLongPtrW(visual_hwnd, GWLP_USERDATA, ptr);
            SetWindowLongPtrW(input_hwnd, GWLP_USERDATA, ptr);
            register_session_notifications(input_hwnd, true);
            // Hide native Windows Taskbar FIRST (sets ABS_AUTOHIDE & frees work area),
            // THEN register our AppBar reservation if user chose Always Visible (Never auto-hide)!
            if app.state.config.hide_windows_taskbar {
                hide_windows_taskbar();
            }
            app.sync_dock_appbar(true);
            app.sync_calmed_windows();
            app.reregister_spotlight_hotkey();

            let _ = SetTimer(input_hwnd, TIMER_FRAME, 8, None);
            let _ = SetTimer(input_hwnd, TIMER_POLL, 200, None);
            let _ = SetTimer(input_hwnd, TIMER_STARTUP_GUARD, 50, None);

            app.tick_frame();
            Ok(app)
        }
    }

    fn sync_dock_appbar(&mut self, force_refit_all: bool) {
        if self.in_appbar_sync {
            return;
        }
        self.in_appbar_sync = true;
        self.state.refresh_monitors();

        let pinned_reserve = self.state.config.auto_hide == AutoHideMode::Never
            && self.state.config.reserve_dock_work_area;
        let use_taskbar_autohide = !(pinned_reserve
            && self.state.config.position == DockPosition::Bottom);
        if self.state.config.hide_windows_taskbar {
            set_taskbar_autohide_mode(use_taskbar_autohide);
            self.state.refresh_monitors();
        }

        if pinned_reserve {
            let mon = self.state.active_monitor().clone();
            let scale = mon.scale_factor();
            let (edge, max_len_dips) = match self.state.config.position {
                DockPosition::Bottom => (AppBarEdge::Bottom, mon.bounds.width() as f32 / scale),
                DockPosition::Left => (AppBarEdge::Left, mon.bounds.height() as f32 / scale),
                DockPosition::Right => (AppBarEdge::Right, mon.bounds.height() as f32 / scale),
            };
            let effective_icon_size = self.state.effective_icon_size(max_len_dips);
            let thick = compute_pinned_dock_reserve_px(effective_icon_size, edge, scale);
            let reuse = self.appbar_dock.as_ref().map_or(false, |bar| {
                bar.matches(mon.bounds, edge, thick) && bar.is_live_work_area_valid()
            });
            if !reuse {
                self.appbar_dock = None;
                let bar = DockWorkAreaReservation::reserve(
                    self.input_hwnd,
                    WM_APPBAR_DOCK,
                    mon.bounds,
                    mon.work_area,
                    edge,
                    thick,
                    self.state.config.hide_windows_taskbar,
                );
                self.appbar_dock = Some(bar);
                self.pending_appbar_verify_at = Some(Instant::now() + Duration::from_millis(350));
                self.state.refresh_monitors();
            }
            self.fit_windows_to_pinned_dock(force_refit_all);
        } else {
            self.appbar_dock = None;
            self.pending_appbar_verify_at = None;
            self.pinned_clamp_state.clear();
        }
        self.in_appbar_sync = false;
    }

    fn fit_windows_to_pinned_dock(&mut self, force_all_overlapping: bool) {
        let Some(bar) = self.appbar_dock.as_ref() else {
            return;
        };
        let mon_bounds = bar.monitor_bounds();
        let work_area = bar.work_area();
        fit_windows_above_pinned_dock(
            &self.state.windows,
            mon_bounds,
            work_area,
            self.state.config.position,
            force_all_overlapping,
            &mut self.pinned_clamp_state,
        );
    }

    fn relocate_dock_window(&mut self) {
        let mon = self.state.active_monitor();
        let scale = mon.scale_factor();
        let bounds = compute_dock_window_bounds(&mon.bounds, self.state.config.position, scale);
        self.win_bounds = bounds;
        self.dpi_scale = scale;
        self.win_w_dips = bounds.width() as f32 / scale;
        self.win_h_dips = bounds.height() as f32 / scale;
        self.scene.set_dpi(mon.dpi as f32);

        unsafe {
            let _ = SetWindowPos(
                self.visual_hwnd,
                HWND_TOPMOST,
                bounds.left,
                bounds.top,
                bounds.width(),
                bounds.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        // Re-bind DWM HostBackdropBrush cleanly when moving monitors (crucial on dual-GPU PCs!)
        self.scene.refresh_backdrop();
        self.input_bounds = RectI::default(); // force input window reposition
        self.sync_dock_appbar(true);
        self.set_high_fps(true);
    }

    /// Sizes `input_hwnd` strictly around the active Dock pill + current magnification rise
    /// (or a 2px reveal strip at the screen edge when hidden). Hides `input_hwnd` completely
    /// when a fullscreen/borderless game is active so zero bottom-edge clicks or mouse-pans are stolen!
    fn sync_input_window_bounds(&mut self, pill: ScenePillDips) {
        if self.fullscreen_suppressed {
            if !self.input_hwnd_hidden {
                unsafe {
                    let _ = ShowWindow(self.input_hwnd, SW_HIDE);
                }
                self.input_hwnd_hidden = true;
            }
            return;
        }

        let mon = self.state.active_monitor();
        let scale = self.dpi_scale;
        let vis = self.state.visibility_slide.value;
        let pos = self.state.config.position;

        let desired = if vis < 0.15 {
            // Ultra-thin 2px reveal strip along screen edge when auto-hidden (never blocks app controls!)
            let strip = (2.0 * scale).ceil() as i32;
            match pos {
                DockPosition::Bottom => {
                    RectI::new(mon.bounds.left, mon.bounds.bottom - strip, mon.bounds.right, mon.bounds.bottom)
                }
                DockPosition::Left => {
                    RectI::new(mon.bounds.left, mon.bounds.top, mon.bounds.left + strip, mon.bounds.bottom)
                }
                DockPosition::Right => {
                    RectI::new(mon.bounds.right - strip, mon.bounds.top, mon.bounds.right, mon.bounds.bottom)
                }
            }
        } else {
            let max_rise = if self.state.config.magnification && self.state.mouse_over_dock {
                (self.state.config.icon_size * (self.state.config.magnification_scale - 1.0)
                    * self.state.hover_blend.value)
                    + 4.0
            } else {
                0.0
            };
            let halo = 5.0_f32;
            match pos {
                DockPosition::Bottom => RectI::new(
                    (self.win_bounds.left + ((pill.left - halo) * scale).floor() as i32)
                        .max(mon.bounds.left),
                    if max_rise > 0.0 {
                        (self.win_bounds.top + ((pill.top - max_rise) * scale).floor() as i32)
                            .max(mon.bounds.top)
                    } else {
                        (self.win_bounds.top + (pill.top * scale).round() as i32)
                            .max(mon.bounds.top)
                    },
                    (self.win_bounds.left + ((pill.right + halo) * scale).ceil() as i32)
                        .min(mon.bounds.right),
                    mon.bounds.bottom,
                ),
                DockPosition::Left => RectI::new(
                    mon.bounds.left,
                    (self.win_bounds.top + ((pill.top - halo) * scale).floor() as i32)
                        .max(mon.bounds.top),
                    if max_rise > 0.0 {
                        (self.win_bounds.left + ((pill.right + max_rise) * scale).ceil() as i32)
                            .min(mon.bounds.right)
                    } else {
                        (self.win_bounds.left
                            + (pill.left * scale).round() as i32
                            + ((pill.right - pill.left) * scale).round() as i32)
                            .min(mon.bounds.right)
                    },
                    (self.win_bounds.top + ((pill.bottom + halo) * scale).ceil() as i32)
                        .min(mon.bounds.bottom),
                ),
                DockPosition::Right => RectI::new(
                    if max_rise > 0.0 {
                        (self.win_bounds.left + ((pill.left - max_rise) * scale).floor() as i32)
                            .max(mon.bounds.left)
                    } else {
                        (self.win_bounds.left + (pill.left * scale).round() as i32)
                            .max(mon.bounds.left)
                    },
                    (self.win_bounds.top + ((pill.top - halo) * scale).floor() as i32)
                        .max(mon.bounds.top),
                    mon.bounds.right,
                    (self.win_bounds.top + ((pill.bottom + halo) * scale).ceil() as i32)
                        .min(mon.bounds.bottom),
                ),
            }
        };

        let tol = if self.state.mouse_over_dock { 2 } else { 1 };
        let changed = self.input_hwnd_hidden
            || (desired.left - self.input_bounds.left).abs() >= tol
            || (desired.top - self.input_bounds.top).abs() >= tol
            || (desired.right - self.input_bounds.right).abs() >= tol
            || (desired.bottom - self.input_bounds.bottom).abs() >= tol;

        if changed {
            self.input_bounds = desired;
            self.input_hwnd_hidden = false;
            unsafe {
                let _ = SetWindowPos(
                    self.input_hwnd,
                    HWND_TOPMOST,
                    desired.left,
                    desired.top,
                    desired.width().max(1),
                    desired.height().max(1),
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    fn set_high_fps(&mut self, enable: bool) {
        if enable == self.high_fps_active {
            return;
        }
        self.high_fps_active = enable;
        unsafe {
            let _ = KillTimer(self.input_hwnd, TIMER_FRAME);
            if enable {
                let _ = SetTimer(self.input_hwnd, TIMER_FRAME, 8, None);
            }
        }
    }

    fn any_popup_open(&self) -> bool {
        self.context_menu.is_visible()
            || self.stacks_popup.is_visible()
            || self.tray_popup.is_visible()
            || self.window_preview.is_visible()
            || self.spotlight.is_visible()
            || self.control_center.is_visible()
    }

    fn hide_all_popups(&mut self) {
        self.context_menu.hide();
        self.stacks_popup.hide();
        self.tray_popup.hide();
        self.window_preview.hide();
        self.spotlight.hide();
        self.control_center.hide();
    }

    fn reregister_spotlight_hotkey(&mut self) -> bool {
        unsafe {
            let _ = UnregisterHotKey(self.input_hwnd, HOTKEY_SPOTLIGHT);
        }
        if !self.state.config.spotlight_enabled {
            self.spotlight_hotkey_ok = false;
            self.settings_win.update_spotlight_status(
                false,
                self.search_index.indexed_count(),
                self.search_index.is_indexing(),
            );
            return false;
        }
        let hk = self.state.config.spotlight_hotkey;
        let mut mods = MOD_NOREPEAT.0;
        if hk.ctrl {
            mods |= MOD_CONTROL.0;
        }
        if hk.alt {
            mods |= MOD_ALT.0;
        }
        if hk.shift {
            mods |= MOD_SHIFT.0;
        }
        if hk.win {
            mods |= MOD_WIN.0;
        }
        let ok = unsafe {
            RegisterHotKey(
                self.input_hwnd,
                HOTKEY_SPOTLIGHT,
                HOT_KEY_MODIFIERS(mods),
                hk.vk_code,
            )
            .is_ok()
        };
        self.spotlight_hotkey_ok = ok;
        self.settings_win.update_spotlight_status(
            ok,
            self.search_index.indexed_count(),
            self.search_index.is_indexing(),
        );
        ok
    }

    fn toggle_spotlight(&mut self) {
        if self.spotlight.is_visible() {
            self.spotlight.hide();
            return;
        }
        self.control_center.hide();
        self.tray_popup.hide();
        self.window_preview.hide();
        self.context_menu.hide();
        self.stacks_popup.hide();

        self.state.refresh_windows();
        self.search_index.ensure_indexed(
            self.state.config.pinned_apps.clone(),
            self.state.config.spotlight_extra_folders.clone(),
            self.state.config.spotlight_search_files,
            false,
        );

        let mut pt = POINT::default();
        let mon = if unsafe { GetCursorPos(&mut pt).is_ok() } {
            monitor_at_point(&self.state.monitors, pt.x, pt.y)
                .cloned()
                .unwrap_or_else(|| self.state.active_monitor())
        } else {
            self.state.active_monitor()
        };

        self.spotlight.show(
            self.state.windows.clone(),
            self.state.config.spotlight_search_files,
            mon.bounds,
            mon.dpi,
            self.state.dark_mode,
        );
    }

    fn screen_to_visual_dips(&self, pt: POINT) -> (f32, f32) {
        (
            (pt.x - self.win_bounds.left) as f32 / self.dpi_scale,
            (pt.y - self.win_bounds.top) as f32 / self.dpi_scale,
        )
    }

    fn build_slot_visual_specs(&mut self) -> Vec<SlotVisualSpec> {
        let dark = self.state.dark_mode;
        let squircle = self.state.config.macos_squircle_icons;
        let show_minimized = self.state.config.show_minimized_windows;
        let show_badge = self.state.config.show_window_count_badge;
        let mut specs = Vec::with_capacity(self.state.slots.len());

        for item in &self.state.slots {
            match item {
                DockSlotItem::StartMenu => {
                    let icon = self.state.icon_cache.get_start_icon();
                    specs.push(SlotVisualSpec {
                        key: "win11:start".into(),
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: Some("Start".into()),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::PinnedApp { app, windows, .. } => {
                    let fb = windows.first().map(|w| w.hwnd);
                    let eff_aumid = app
                        .aumid
                        .as_deref()
                        .or_else(|| windows.iter().find_map(|w| w.aumid.as_deref()));
                    let (icon, is_real) = self.state.icon_cache.get_or_load_app_with_status(
                        &app.path,
                        eff_aumid,
                        fb,
                        squircle,
                        dark,
                    );
                    let key = format!(
                        "app:{}|a:{}|fb:{}|ok:{}|sq:{}|dk:{}",
                        app.path.to_ascii_lowercase(),
                        eff_aumid.unwrap_or("").to_ascii_lowercase(),
                        fb.is_some() as u8,
                        is_real as u8,
                        squircle as u8,
                        dark as u8
                    );
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: self.state.config.show_running_indicators && !windows.is_empty(),
                        badge_count: compute_window_badge_count(windows, show_minimized, show_badge),
                        tooltip: Some(format_app_tooltip(&app.name, windows, show_minimized)),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::RunningApp { app_key, name, exe_path, aumid, windows, .. } => {
                    let fb = windows.first().map(|w| w.hwnd);
                    let (icon, is_real) = self.state.icon_cache.get_or_load_app_with_status(
                        exe_path,
                        aumid.as_deref(),
                        fb,
                        squircle,
                        dark,
                    );
                    let key = format!(
                        "run:{}|a:{}|ok:{}|sq:{}|dk:{}",
                        app_key,
                        aumid.as_deref().unwrap_or("").to_ascii_lowercase(),
                        is_real as u8,
                        squircle as u8,
                        dark as u8
                    );
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: self.state.config.show_running_indicators && !windows.is_empty(),
                        badge_count: compute_window_badge_count(windows, show_minimized, show_badge),
                        tooltip: Some(format_app_tooltip(name, windows, show_minimized)),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::MinimizedWindow { window } => {
                    let key = format!("thumb:{}", window.hwnd);
                    let icon = self
                        .state
                        .thumbnail_cache
                        .get(&window.hwnd)
                        .cloned()
                        .unwrap_or_else(|| {
                            self.state.icon_cache.get_or_load_path(
                                &window.exe_path,
                                Some(window.hwnd),
                                squircle,
                                dark,
                            )
                        });
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: Some(window.title.clone()),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::FolderStack { folder, .. } => {
                    let (icon, is_real) = self.state.icon_cache.get_folder_icon_with_status(&folder.path);
                    let key = format!(
                        "win:folder:{}|ok:{}",
                        folder.path.to_ascii_lowercase(),
                        is_real as u8
                    );
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: Some(folder.name.clone()),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::Spotlight => {
                    let key = if dark {
                        "macos:spotlight:dark"
                    } else {
                        "macos:spotlight:light"
                    }
                    .to_string();
                    let icon = self.state.icon_cache.get_spotlight_icon(dark);
                    let tt = format!(
                        "Tìm kiếm Spotlight ({})",
                        self.state.config.spotlight_hotkey.display_label()
                    );
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: Some(tt),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::SystemTray => {
                    let key = if dark { "macos:tray:dark" } else { "macos:tray:light" }.to_string();
                    let icon = self.state.icon_cache.get_tray_icon(dark);
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: item.tooltip_label(),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::ControlMenu => {
                    let key = if dark { "macos:cc:dark" } else { "macos:cc:light" }.to_string();
                    let icon = self.state.icon_cache.get_control_center_icon(dark);
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: item.tooltip_label(),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::Trash { status } => {
                    let key = if status.is_empty() {
                        "trash:empty"
                    } else {
                        "trash:full"
                    }
                    .to_string();
                    let icon = self.state.icon_cache.get_trash_icon(status.is_empty());
                    specs.push(SlotVisualSpec {
                        key,
                        kind: SlotKind::Icon,
                        running: false,
                        badge_count: 0,
                        tooltip: item.tooltip_label(),
                        icon: Some(icon),
                    });
                }
                DockSlotItem::Separator { is_resize_divider } => {
                    specs.push(SlotVisualSpec {
                        key: if *is_resize_divider { "sep:main" } else { "sep:sub" }.into(),
                        kind: SlotKind::Separator,
                        running: false,
                        badge_count: 0,
                        tooltip: None,
                        icon: None,
                    });
                }
                DockSlotItem::ExternalDragGap => {
                    specs.push(SlotVisualSpec {
                        key: "drag:gap".into(),
                        kind: SlotKind::DragGap,
                        running: false,
                        badge_count: 0,
                        tooltip: None,
                        icon: None,
                    });
                }
            }
        }
        specs
    }

    /// Re-samples the live cursor position against the current Dock layout so a rapid flick-and-click
    /// ALWAYS hits the exact icon under the pointer (never a stale slot before WM_MOUSEMOVE coalesces).
    fn resolve_slot_at_cursor(&mut self, pt: POINT) -> Option<usize> {
        let (lx, ly) = self.screen_to_visual_dips(pt);
        let main = match self.state.config.position {
            DockPosition::Bottom => lx,
            DockPosition::Left | DockPosition::Right => ly,
        };
        self.state.mouse_local_main = Some(main);

        if let Some(layout) = &self.state.layout {
            let mut best: Option<(usize, f32)> = None;
            let half_gap = layout.gap * 0.5;
            for (i, slot) in layout.slots.iter().enumerate() {
                if slot.kind != SlotKind::Icon {
                    continue;
                }
                let dist = (main - slot.center_main).abs();
                let reach = slot.visual_size.max(layout.effective_base_size) * 0.5 + half_gap;
                if dist <= reach && best.map_or(true, |(_, d)| dist < d) {
                    best = Some((i, dist));
                }
            }
            if let Some((idx, _)) = best {
                self.state.hovered_slot = Some(idx);
                return Some(idx);
            }
        }
        self.state.hovered_slot
    }

    fn release_capture_if_owned(&self) {
        unsafe {
            if GetCapture() == self.input_hwnd {
                let _ = ReleaseCapture();
            }
        }
    }

    fn poll_active_drag_or_resize(&mut self) {
        if self.state.resize_drag.is_none()
            && self.state.internal_drag.is_none()
            && self.state.pressed_slot.is_none()
        {
            return;
        }
        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
        }
        let down = primary_button_down();
        if !down {
            // For normal clicks inside `input_bounds` (not an active drag/resize), let `WM_LBUTTONUP`
            // handle release so no trailing `WM_LBUTTONUP` can arrive AFTER a click opens Start Menu / popup!
            let is_active_drag = self.state.resize_drag.is_some()
                || self.state.internal_drag.as_ref().map_or(false, |d| d.active);
            if is_active_drag || !self.input_bounds.contains(pt.x, pt.y) {
                self.complete_pointer_release();
            }
            return;
        }

        // 1. Live Resize Divider drag (polled so WS_EX_NOACTIVATE never drops it!)
        if let Some(rd) = self.state.resize_drag.clone() {
            let delta = match self.state.config.position {
                DockPosition::Bottom => (rd.start_screen_y - pt.y) as f32 / self.dpi_scale,
                DockPosition::Left => (pt.x - rd.start_screen_y) as f32 / self.dpi_scale,
                DockPosition::Right => (rd.start_screen_y - pt.x) as f32 / self.dpi_scale,
            };
            self.state.config.icon_size = (rd.start_icon_size + delta * 0.75).clamp(32.0, 96.0);
            self.set_high_fps(true);
            return;
        }

        // 2. Live Internal App Drag (reorder pinned, pin running app, or drag off -> Remove!)
        if self.state.internal_drag.is_some() {
            self.update_internal_drag(pt);
        }
    }

    fn update_internal_drag(&mut self, pt: POINT) {
        let (lx, ly) = self.screen_to_visual_dips(pt);
        let threshold = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(5);
        let Some(mut drag) = self.state.internal_drag.clone() else { return };

        drag.current_x = lx;
        drag.current_y = ly;

        if !drag.active {
            if (pt.x - drag.start_screen_x).abs() > threshold
                || (pt.y - drag.start_screen_y).abs() > threshold
            {
                drag.active = true;
                self.state.pressed_slot = None;
            } else {
                self.state.internal_drag = Some(drag);
                return;
            }
        }

        // Check perpendicular distance off the Dock to trigger macOS "Remove" mode!
        let off_dist = match self.state.config.position {
            DockPosition::Bottom => self.last_pill_dips.map_or(0.0, |p| (p.top - ly).max(0.0)),
            DockPosition::Left => self.last_pill_dips.map_or(0.0, |p| (lx - p.right).max(0.0)),
            DockPosition::Right => self.last_pill_dips.map_or(0.0, |p| (p.left - lx).max(0.0)),
        };
        drag.will_remove = drag.pinned_app_index.is_some() && off_dist > 68.0;

        if !drag.will_remove {
            if let Some(layout) = &self.state.layout {
                let cursor_main = match self.state.config.position {
                    DockPosition::Bottom => lx,
                    DockPosition::Left | DockPosition::Right => ly,
                };

                // Find where cursor sits among PinnedApp slots
                let mut target_pinned: Option<usize> = None;
                let mut pinned_max_main = f32::MIN;
                for (item, slot) in self.state.slots.iter().zip(layout.slots.iter()) {
                    if let DockSlotItem::PinnedApp { pinned_index, .. } = item {
                        let right = slot.center_main + slot.visual_size * 0.5 + layout.gap;
                        pinned_max_main = pinned_max_main.max(right);
                        if target_pinned.is_none() && cursor_main < slot.center_main {
                            target_pinned = Some(*pinned_index);
                        }
                    }
                }

                match drag.pinned_app_index {
                    Some(cur_idx) => {
                        // Reorder pinned app live!
                        let new_idx = target_pinned
                            .unwrap_or_else(|| self.state.config.pinned_apps.len().saturating_sub(1))
                            .min(self.state.config.pinned_apps.len().saturating_sub(1));
                        if new_idx != cur_idx && cur_idx < self.state.config.pinned_apps.len() {
                            let moved = self.state.config.pinned_apps.remove(cur_idx);
                            self.state.config.pinned_apps.insert(new_idx, moved);
                            drag.pinned_app_index = Some(new_idx);
                            self.state.rebuild_slots();
                            if let Some(sidx) = self.state.slots.iter().position(|it| {
                                matches!(it, DockSlotItem::PinnedApp { pinned_index, .. } if *pinned_index == new_idx)
                            }) {
                                drag.slot_index = sidx;
                            }
                        }
                    }
                    None => {
                        // Dragging an unpinned running app into the pinned zone -> pin it right there!
                        if cursor_main <= pinned_max_main + 12.0 {
                            let insert_at = target_pinned
                                .unwrap_or(self.state.config.pinned_apps.len())
                                .min(self.state.config.pinned_apps.len());
                            let candidate = build_pinned_app_from_running(
                                &drag.label,
                                &drag.exe_path,
                                drag.aumid.clone(),
                            );
                            if let Some(new_idx) = self.state.pin_app(candidate, Some(insert_at)) {
                                drag.pinned_app_index = Some(new_idx);
                                if let Some(sidx) = self.state.slots.iter().position(|it| {
                                    matches!(it, DockSlotItem::PinnedApp { pinned_index, .. } if *pinned_index == new_idx)
                                }) {
                                    drag.slot_index = sidx;
                                }
                            }
                        }
                    }
                }
            }
        }

        self.state.internal_drag = Some(drag);
        self.set_high_fps(true);
    }

    /// Single unified button-release handler called by BOTH `WM_LBUTTONUP` and `poll_active_drag_or_resize`.
    /// Consumes `resize_drag` / `internal_drag` / `pressed_slot` atomically so a late `WM_LBUTTONUP`
    /// arriving after polling can NEVER fire a second click (eliminating "open then minimize" double-triggers!).
    fn complete_pointer_release(&mut self) {
        if self.state.resize_drag.take().is_some() {
            self.state.pressed_slot = None;
            self.state.internal_drag = None;
            self.release_capture_if_owned();
            let _ = save_config(&self.state.config);
            self.sync_dock_appbar(true);
            return;
        }

        let pressed = self.state.pressed_slot.take();
        let drag = self.state.internal_drag.take();
        self.release_capture_if_owned();

        if let Some(drag) = drag {
            if drag.active {
                if drag.will_remove {
                    if let Some(idx) = drag.pinned_app_index {
                        if idx < self.state.config.pinned_apps.len() {
                            self.state.config.pinned_apps.remove(idx);
                            let _ = save_config(&self.state.config);
                            self.state.rebuild_slots();
                            self.set_high_fps(true);
                        }
                    }
                } else {
                    let _ = save_config(&self.state.config);
                }
                return;
            }
            // Didn't cross drag threshold -> single click if stationary OR still over/near the pressed icon!
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt).is_ok() } {
                let threshold = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(5);
                let stationary_click = (pt.x - drag.start_screen_x).abs() <= threshold
                    && (pt.y - drag.start_screen_y).abs() <= threshold;
                let still_near_pressed = self
                    .state
                    .layout
                    .as_ref()
                    .and_then(|l| {
                        l.slots
                            .get(drag.slot_index)
                            .map(|s| (s.center_main, l.effective_base_size))
                    })
                    .map(|(cm, base)| {
                        let (lx, ly) = self.screen_to_visual_dips(pt);
                        let main = match self.state.config.position {
                            DockPosition::Bottom => lx,
                            DockPosition::Left | DockPosition::Right => ly,
                        };
                        (main - cm).abs() <= base * 0.72
                    })
                    .unwrap_or(false);
                if stationary_click || self.input_bounds.contains(pt.x, pt.y) {
                    let current_slot = self.resolve_slot_at_cursor(pt);
                    if stationary_click
                        || current_slot.is_none()
                        || current_slot == Some(drag.slot_index)
                        || still_near_pressed
                    {
                        self.activate_slot_click(drag.slot_index);
                    }
                }
            }
            return;
        }

        // Non-draggable icon press (Start Menu, Control Center, Folder Stack, Trash, MinimizedWindow, SystemTray)
        if let Some(pressed_idx) = pressed {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt).is_ok() } && self.input_bounds.contains(pt.x, pt.y) {
                let current_slot = self.resolve_slot_at_cursor(pt);
                let still_near_pressed = self
                    .state
                    .layout
                    .as_ref()
                    .and_then(|l| l.slots.get(pressed_idx).map(|s| (s.center_main, l.effective_base_size)))
                    .map(|(cm, base)| {
                        let (lx, ly) = self.screen_to_visual_dips(pt);
                        let main = match self.state.config.position {
                            DockPosition::Bottom => lx,
                            DockPosition::Left | DockPosition::Right => ly,
                        };
                        (main - cm).abs() <= base * 0.72
                    })
                    .unwrap_or(false);
                if current_slot.is_none() || current_slot == Some(pressed_idx) || still_near_pressed {
                    self.activate_slot_click(pressed_idx);
                }
            }
        }
    }

    fn cancel_pointer_interaction(&mut self) {
        self.state.pressed_slot = None;
        self.state.resize_drag = None;
        if let Some(drag) = self.state.internal_drag.take() {
            if drag.active {
                let _ = save_config(&self.state.config);
            }
        }
        self.release_capture_if_owned();
        self.set_high_fps(true);
    }

    fn evaluate_autohide_and_monitors(&mut self) {
        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
        }
        let pos = self.state.config.position;
        let active_mon = self.state.active_monitor();

        // Multi-monitor follow cursor to bottom edge (never jump onto a monitor running a fullscreen game!)
        if self.state.config.multi_monitor == MultiMonitorMode::FollowMouse
            && self.state.monitors.len() > 1
            && self.state.internal_drag.is_none()
            && self.state.resize_drag.is_none()
            && !self.any_popup_open()
        {
            if let Some(cidx) = self
                .state
                .monitors
                .iter()
                .position(|m| m.bounds.contains(pt.x, pt.y))
            {
                if cidx != self.state.active_monitor_idx {
                    if self.state.monitors[cidx].is_cursor_at_edge(pt.x, pt.y, pos, 3)
                        && !is_fullscreen_game_on_monitor(self.state.monitors[cidx].bounds)
                    {
                        let now = Instant::now();
                        match self.state.monitor_switch_candidate {
                            Some((idx, since)) if idx == cidx => {
                                if now.duration_since(since).as_millis()
                                    >= self.state.config.monitor_switch_delay_ms as u128
                                {
                                    self.state.active_monitor_idx = cidx;
                                    self.state.monitor_switch_candidate = None;
                                    self.state.visibility_slide.snap_to(0.0);
                                    self.state.is_dock_hidden_target = false;
                                    self.relocate_dock_window();
                                    return;
                                }
                            }
                            _ => self.state.monitor_switch_candidate = Some((cidx, now)),
                        }
                    } else {
                        self.state.monitor_switch_candidate = None;
                    }
                } else {
                    self.state.monitor_switch_candidate = None;
                }
            }
        }

        // 0. Fullscreen / Borderless Game suppression: never pop up the Dock, popups, or 2px input strip over games!
        let in_fullscreen_game = is_fullscreen_game_on_monitor(active_mon.bounds);
        if in_fullscreen_game != self.fullscreen_suppressed {
            self.fullscreen_suppressed = in_fullscreen_game;
            if in_fullscreen_game {
                self.hide_all_popups();
                self.state.mouse_over_dock = false;
                self.state.hovered_divider = false;
                self.state.reveal_edge_since = None;
                if !self.input_hwnd_hidden {
                    unsafe {
                        let _ = ShowWindow(self.input_hwnd, SW_HIDE);
                    }
                    self.input_hwnd_hidden = true;
                }
            }
            self.set_high_fps(true);
        }

        if self.fullscreen_suppressed {
            self.state.reveal_edge_since = None;
            self.state.mouse_over_dock = false;
            self.state.hovered_divider = false;
            if !self.state.is_dock_hidden_target {
                self.state.is_dock_hidden_target = true;
                self.set_high_fps(true);
            }
            return;
        }

        // 1. FIRST verify whether the pointer is genuinely still over our visible Dock input window.
        //    Running this BEFORE `should_hide` ensures the Dock NEVER gets stuck open or hovered
        //    when the user moves away, switches apps, or another window covers the Dock region!
        let pointer_over_dock_win = self.state.visibility_slide.value >= 0.20
            && self.input_bounds.contains(pt.x, pt.y)
            && unsafe { WindowFromPoint(pt) == self.input_hwnd };

        if self.state.mouse_over_dock
            && self.state.internal_drag.is_none()
            && self.state.external_drag.is_none()
            && self.state.resize_drag.is_none()
            && !pointer_over_dock_win
        {
            self.state.mouse_over_dock = false;
            self.state.hovered_divider = false;
            self.set_high_fps(true);
        }

        // 2. Edge dwell check to summon a hidden Dock (prevents accidental 1ms edge grazes!)
        let at_edge = active_mon.is_cursor_at_edge(pt.x, pt.y, pos, 3);
        if at_edge {
            if self.state.reveal_edge_since.is_none() {
                self.state.reveal_edge_since = Some(Instant::now());
            }
        } else {
            self.state.reveal_edge_since = None;
        }
        let edge_triggered = self.state.reveal_edge_since.map_or(false, |t| {
            t.elapsed().as_millis() >= self.state.config.auto_hide_delay_ms.max(80) as u128
        });

        let keep_visible = self.state.mouse_over_dock
            || edge_triggered
            || self.any_popup_open()
            || self.state.internal_drag.is_some()
            || self.state.external_drag.is_some()
            || self.state.resize_drag.is_some();

        let should_hide = match self.state.config.auto_hide {
            AutoHideMode::Never => false,
            AutoHideMode::Always => !keep_visible,
            AutoHideMode::DesktopOnly => {
                if keep_visible {
                    false
                } else {
                    // Pinned visible on the clean Windows Desktop; hides automatically whenever ANY app window is open on this monitor!
                    live_foreground_on_monitor(active_mon.bounds)
                        || any_visible_window_on_monitor(&self.state.windows, active_mon.bounds)
                }
            }
            AutoHideMode::Intelligent => {
                if keep_visible {
                    false
                } else {
                    let check_rect = self.expected_visible_dock_screen_rect();
                    live_foreground_overlaps_rect(check_rect, active_mon.bounds)
                        || any_window_overlaps_or_fullscreen(
                            &self.state.windows,
                            check_rect,
                            active_mon.bounds,
                        )
                }
            }
        };

        if should_hide != self.state.is_dock_hidden_target {
            self.state.is_dock_hidden_target = should_hide;
            if should_hide {
                self.state.mouse_over_dock = false;
                self.state.hovered_divider = false;
            }
            self.set_high_fps(true);
        }
    }

    fn expected_visible_dock_screen_rect(&self) -> RectI {
        let mon = self.state.active_monitor();
        let (edge, max_len_dips) = match self.state.config.position {
            DockPosition::Bottom => (AppBarEdge::Bottom, self.win_w_dips),
            DockPosition::Left => (AppBarEdge::Left, self.win_h_dips),
            DockPosition::Right => (AppBarEdge::Right, self.win_h_dips),
        };
        let effective_icon_size = self.state.effective_icon_size(max_len_dips);
        let thick = compute_pinned_dock_reserve_px(effective_icon_size, edge, self.dpi_scale)
            .max((40.0 * self.dpi_scale).round() as i32);
        if self.state.last_pill_screen_rect.width() > 20 {
            match self.state.config.position {
                DockPosition::Bottom => RectI::new(
                    self.state.last_pill_screen_rect.left,
                    mon.bounds.bottom - thick,
                    self.state.last_pill_screen_rect.right,
                    mon.bounds.bottom,
                ),
                DockPosition::Left => RectI::new(
                    mon.bounds.left,
                    self.state.last_pill_screen_rect.top,
                    mon.bounds.left + thick,
                    self.state.last_pill_screen_rect.bottom,
                ),
                DockPosition::Right => RectI::new(
                    mon.bounds.right - thick,
                    self.state.last_pill_screen_rect.top,
                    mon.bounds.right,
                    self.state.last_pill_screen_rect.bottom,
                ),
            }
        } else {
            RectI::new(
                mon.bounds.left + 200,
                mon.bounds.bottom - thick,
                mon.bounds.right - 200,
                mon.bounds.bottom,
            )
        }
    }

    fn update_hovered_divider(&mut self, local_x: f32, local_y: f32) {
        let mut hit_div = false;
        if let (Some(pill), Some(layout)) = (self.last_pill_dips, &self.state.layout) {
            for (item, slot) in self.state.slots.iter().zip(layout.slots.iter()) {
                if matches!(item, DockSlotItem::Separator { is_resize_divider: true }) {
                    match self.state.config.position {
                        DockPosition::Bottom => {
                            if (local_x - slot.center_main).abs() <= 8.0
                                && local_y >= pill.top
                                && local_y <= pill.bottom
                            {
                                hit_div = true;
                            }
                        }
                        DockPosition::Left | DockPosition::Right => {
                            if (local_y - slot.center_main).abs() <= 8.0
                                && local_x >= pill.left
                                && local_x <= pill.right
                            {
                                hit_div = true;
                            }
                        }
                    }
                }
            }
        }
        self.state.hovered_divider = hit_div;
    }

    /// Ultra-fast 120Hz frame tick: ONLY updates GPU Visual transforms via `MuelleScene` (< 0.05ms!).
    fn tick_frame(&mut self) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last_frame = now;

        if self.pending_window_refresh {
            self.pending_window_refresh = false;
            clear_pending_winevent_coalesce();
            self.state.refresh_windows();
            self.last_window_poll = Instant::now();
            let valid_hwnds: Vec<isize> = self.state.windows.iter().map(|w| w.hwnd).collect();
            self.zoom_animator.retain_snapshots(&valid_hwnds);
            self.sync_calmed_windows();
            if self.appbar_dock.is_some() {
                self.fit_windows_to_pinned_dock(false);
            }
        }

        self.poll_active_drag_or_resize();
        self.evaluate_autohide_and_monitors();

        // Sync GPU visual tree ONLY if slots/theme/material changed (< 1us when unchanged!)
        let specs = self.build_slot_visual_specs();
        self.scene.sync_slots(
            &self.gpu,
            &specs,
            self.state.config.glass_material,
            self.state.dark_mode,
            self.state.config.position,
        );

        let (center_main, max_len) = match self.state.config.position {
            DockPosition::Bottom => (self.win_w_dips * 0.5, self.win_w_dips),
            DockPosition::Left | DockPosition::Right => (self.win_h_dips * 0.5, self.win_h_dips),
        };

        let active = self.state.step_physics(dt, center_main, max_len);

        if let Some(layout) = self.state.layout.clone() {
            let drag_info = self.state.internal_drag.as_ref().filter(|d| d.active).map(|d| {
                (
                    d.slot_index,
                    d.current_x,
                    d.current_y,
                    d.will_remove,
                    d.icon_key.as_str(),
                )
            });
            let resize_info = if self.state.resize_drag.is_some() {
                self.state
                    .slots
                    .iter()
                    .position(|s| matches!(s, DockSlotItem::Separator { is_resize_divider: true }))
                    .map(|idx| (idx, self.state.config.icon_size))
            } else {
                None
            };
            let drop_target = self
                .state
                .external_drag
                .as_ref()
                .and_then(|d| d.drop_on_slot);

            let snap = !active
                && self.state.hover_blend.is_settled()
                && self.state.visibility_slide.is_settled();

            let pill = self.scene.apply_frame(
                &self.gpu,
                &layout,
                self.state.config.position,
                self.win_w_dips,
                self.win_h_dips,
                self.state.visibility_slide.value,
                if self.state.mouse_over_dock {
                    layout.hovered_index
                } else {
                    None
                },
                drop_target,
                drag_info,
                resize_info,
                snap,
            );

            self.last_pill_dips = Some(pill);
            if self.state.visibility_slide.value > 0.85 {
                self.state.last_pill_screen_rect = RectI::new(
                    self.win_bounds.left + (pill.left * self.dpi_scale).round() as i32,
                    self.win_bounds.top + (pill.top * self.dpi_scale).round() as i32,
                    self.win_bounds.left + (pill.right * self.dpi_scale).round() as i32,
                    self.win_bounds.top + (pill.bottom * self.dpi_scale).round() as i32,
                );
            }
            self.sync_input_window_bounds(pill);
        }

        let zoom_active = self.zoom_animator.step_and_render();
        if self.zoom_animator.take_just_restored() {
            self.pending_window_refresh = true;
            self.schedule_delayed_window_refresh(220);
        }

        if !active
            && !zoom_active
            && !self.pending_window_refresh
            && !self.state.mouse_over_dock
            && self.state.internal_drag.is_none()
            && self.state.resize_drag.is_none()
            && self.state.hover_blend.is_settled()
            && self.state.visibility_slide.is_settled()
        {
            self.set_high_fps(false);
        }
    }

    fn schedule_delayed_window_refresh(&mut self, delay_ms: u64) {
        let target = Instant::now() + Duration::from_millis(delay_ms);
        self.delayed_refresh_at = Some(match self.delayed_refresh_at {
            Some(existing) if existing > target => existing,
            _ => target,
        });
    }

    fn tick_poll(&mut self) {
        self.state.poll_background_status();
        if self.state.config.hide_windows_taskbar {
            ensure_taskbar_hidden();
        }
        // Check auto-hide & multi-monitor even while idle
        self.evaluate_autohide_and_monitors();

        let now = Instant::now();
        if let Some(verify_due) = self.pending_appbar_verify_at {
            if now >= verify_due {
                self.pending_appbar_verify_at = None;
                self.sync_dock_appbar(false);
            }
        }
        if let Some(due) = self.delayed_refresh_at {
            if now >= due {
                self.delayed_refresh_at = None;
                self.pending_window_refresh = true;
            }
        }

        if self.pending_window_refresh {
            self.tick_frame();
            return;
        }

        // Lightweight periodic safety sync (~850ms): catches late uncloaks, async minimize/restore
        // transitions, or UWP window state changes even if Windows didn't emit a follow-up WinEvent.
        if now.duration_since(self.last_window_poll) >= Duration::from_millis(850) {
            self.last_window_poll = now;
            if self.state.refresh_windows_if_changed() {
                let valid_hwnds: Vec<isize> = self.state.windows.iter().map(|w| w.hwnd).collect();
                self.zoom_animator.retain_snapshots(&valid_hwnds);
                self.sync_calmed_windows();
                self.tick_frame();
            }
            if let Some(bar) = self.appbar_dock.as_ref() {
                let mon = self.state.active_monitor();
                let scale = mon.scale_factor();
                let (edge, max_len_dips) = match self.state.config.position {
                    DockPosition::Bottom => (AppBarEdge::Bottom, mon.bounds.width() as f32 / scale),
                    DockPosition::Left => (AppBarEdge::Left, mon.bounds.height() as f32 / scale),
                    DockPosition::Right => (AppBarEdge::Right, mon.bounds.height() as f32 / scale),
                };
                let desired_thick = compute_pinned_dock_reserve_px(
                    self.state.effective_icon_size(max_len_dips),
                    edge,
                    scale,
                );
                let size_changed = self.state.resize_drag.is_none()
                    && self.state.external_drag.is_none()
                    && !bar.matches(mon.bounds, edge, desired_thick);
                if !bar.is_live_work_area_valid() || size_changed {
                    self.sync_dock_appbar(size_changed);
                } else {
                    self.fit_windows_to_pinned_dock(false);
                }
            }
        }
    }

    // === Reliable Input Window Mouse Handlers ===

    fn on_mouse_move(&mut self) {
        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.input_hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
        }

        if self.state.internal_drag.is_some() || self.state.resize_drag.is_some() {
            self.poll_active_drag_or_resize();
            self.tick_frame();
            return;
        }

        // While Dock is auto-hidden, grazing the 2px reveal strip must NOT immediately lock
        // `mouse_over_dock = true`! Let `evaluate_autohide_and_monitors` enforce the dwell timer.
        if self.state.visibility_slide.value < 0.20 {
            self.evaluate_autohide_and_monitors();
            self.set_high_fps(true);
            return;
        }

        let (lx, ly) = self.screen_to_visual_dips(pt);
        let main = match self.state.config.position {
            DockPosition::Bottom => lx,
            DockPosition::Left | DockPosition::Right => ly,
        };
        self.state.mouse_over_dock = true;
        self.state.mouse_local_main = Some(main);
        self.update_hovered_divider(lx, ly);
        self.set_high_fps(true);
        // Immediate 0-latency GPU transform update right on WM_MOUSEMOVE (exact Muelle smoothness!)
        self.tick_frame();
    }

    fn on_mouse_leave(&mut self) {
        if self.state.internal_drag.is_some()
            || self.state.resize_drag.is_some()
            || self.state.external_drag.is_some()
        {
            return;
        }
        // Guard against false WM_MOUSELEAVE when input_hwnd resizes under a stationary pointer
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt).is_ok() }
            && self.state.visibility_slide.value >= 0.20
            && self.input_bounds.contains(pt.x, pt.y)
            && unsafe { WindowFromPoint(pt) == self.input_hwnd }
        {
            return;
        }
        self.state.mouse_over_dock = false;
        self.state.hovered_divider = false;
        self.set_high_fps(true);
        self.tick_frame();
    }

    fn on_lbutton_down(&mut self) {
        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
        }
        let (lx, ly) = self.screen_to_visual_dips(pt);

        // 1. Check resize divider drag
        self.update_hovered_divider(lx, ly);
        if self.state.hovered_divider {
            unsafe {
                SetCapture(self.input_hwnd);
            }
            self.state.resize_drag = Some(ResizeDividerDrag {
                start_screen_y: match self.state.config.position {
                    DockPosition::Bottom => pt.y,
                    DockPosition::Left | DockPosition::Right => pt.x,
                },
                start_icon_size: self.state.config.icon_size,
            });
            self.set_high_fps(true);
            return;
        }

        // 2. Always resolve live cursor slot right on click (never rely on stale WM_MOUSEMOVE!)
        let Some(hidx) = self.resolve_slot_at_cursor(pt) else { return };
        self.tray_overflow_open_on_press =
            matches!(self.state.slots.get(hidx), Some(DockSlotItem::SystemTray))
                && is_native_tray_overflow_visible();
        self.preview_open_app_on_press = self.window_preview.visible_app_key().map(|s| s.to_string());
        self.state.pressed_slot = Some(hidx);
        self.set_high_fps(true);
        unsafe {
            SetCapture(self.input_hwnd);
        }

        let dark = self.state.dark_mode;
        let squircle = self.state.config.macos_squircle_icons;
        match self.state.slots.get(hidx).cloned() {
            Some(DockSlotItem::PinnedApp { pinned_index, app, windows, .. }) => {
                let eff_aumid = app
                    .aumid
                    .as_deref()
                    .or_else(|| windows.iter().find_map(|w| w.aumid.as_deref()));
                let icon_key = format!(
                    "app:{}|a:{}|fb:{}|sq:{}|dk:{}",
                    app.path.to_ascii_lowercase(),
                    eff_aumid.unwrap_or("").to_ascii_lowercase(),
                    !windows.is_empty() as u8,
                    squircle as u8,
                    dark as u8
                );
                self.state.internal_drag = Some(InternalDragState {
                    pinned_app_index: Some(pinned_index),
                    slot_index: hidx,
                    label: app.name,
                    exe_path: app.path,
                    aumid: app.aumid,
                    icon_key,
                    start_screen_x: pt.x,
                    start_screen_y: pt.y,
                    current_x: lx,
                    current_y: ly,
                    active: false,
                    will_remove: false,
                });
            }
            Some(DockSlotItem::RunningApp { app_key, name, exe_path, aumid, .. }) => {
                let icon_key = format!(
                    "run:{}|a:{}|sq:{}|dk:{}",
                    app_key,
                    aumid.as_deref().unwrap_or("").to_ascii_lowercase(),
                    squircle as u8,
                    dark as u8
                );
                self.state.internal_drag = Some(InternalDragState {
                    pinned_app_index: None,
                    slot_index: hidx,
                    label: name,
                    exe_path,
                    aumid,
                    icon_key,
                    start_screen_x: pt.x,
                    start_screen_y: pt.y,
                    current_x: lx,
                    current_y: ly,
                    active: false,
                    will_remove: false,
                });
            }
            _ => {}
        }
        self.tick_frame();
    }

    fn on_lbutton_up(&mut self) {
        self.complete_pointer_release();
        self.tick_frame();
    }

    fn activate_slot_click(&mut self, hidx: usize) {
        let open_preview_app = self.preview_open_app_on_press.take();
        let Some(item) = self.state.slots.get(hidx).cloned() else { return };
        match item {
            DockSlotItem::StartMenu => {
                open_start_menu_reliable(self.input_hwnd);
            }
            DockSlotItem::PinnedApp { app, app_key, windows, .. } => {
                if open_preview_app.as_deref() == Some(app_key.as_str()) {
                    self.window_preview.hide();
                    return;
                }
                let handled_live = !windows.is_empty()
                    && self.activate_or_toggle_app_windows(hidx, &app_key, &windows);
                if !handled_live {
                    // Refresh live windows once before launching in case a window was just created or replaced
                    self.state.refresh_windows();
                    self.last_window_poll = Instant::now();
                    let refreshed_slot = self.state.slots.iter().enumerate().find_map(|(i, s)| {
                        if let DockSlotItem::PinnedApp {
                            app_key: k,
                            windows: ws,
                            ..
                        } = s
                        {
                            if *k == app_key && !ws.is_empty() {
                                return Some((i, ws.clone()));
                            }
                        }
                        None
                    });
                    if let Some((new_idx, fresh_windows)) = refreshed_slot {
                        let _ = self.activate_or_toggle_app_windows(
                            new_idx,
                            &app_key,
                            &fresh_windows,
                        );
                    } else {
                        let app_path = app.path.clone();
                        if crate::platform::tray_bridge::is_tray_only_single_instance_utility(&app_path) {
                            // Wake single-instance tray utilities (UniKey, EVKey, Lightshot, KeePass, IDM)
                            // on a background STA thread; if not running, launch natively via Explorer!
                            let app_args = app.args.clone();
                            let app_aumid = app.aumid.clone();
                            self.state.start_launch_bounce(&app_key);
                            self.pending_window_refresh = true;
                            self.schedule_delayed_window_refresh(300);
                            self.set_high_fps(true);
                            std::thread::spawn(move || {
                                let com_ok = unsafe {
                                    windows::Win32::System::Com::CoInitializeEx(
                                        None,
                                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                                    )
                                    .is_ok()
                                };
                                if !activate_running_tray_app_by_path(&app_path) {
                                    launch_app(&app_path, app_args.as_deref(), app_aumid.as_deref());
                                }
                                if com_ok {
                                    unsafe {
                                        windows::Win32::System::Com::CoUninitialize();
                                    }
                                }
                            });
                        } else {
                            self.state.start_launch_bounce(&app_key);
                            self.set_high_fps(true);
                            if let Some((riot_target, riot_args)) =
                                crate::platform::resolve_riot_client_launch_with_name(
                                    &app.name,
                                    &app.path,
                                    app.args.as_deref(),
                                )
                            {
                                launch_app(&riot_target, riot_args.as_deref(), None);
                            } else {
                                launch_app(&app.path, app.args.as_deref(), app.aumid.as_deref());
                            }
                            self.schedule_delayed_window_refresh(300);
                        }
                    }
                }
            }
            DockSlotItem::RunningApp { app_key, exe_path, aumid, windows, .. } => {
                if open_preview_app.as_deref() == Some(app_key.as_str()) {
                    self.window_preview.hide();
                    return;
                }
                let handled = !windows.is_empty()
                    && self.activate_or_toggle_app_windows(hidx, &app_key, &windows);
                if !handled {
                    self.state.refresh_windows();
                    self.last_window_poll = Instant::now();
                    let refreshed = self.state.slots.iter().enumerate().find_map(|(i, s)| {
                        if let DockSlotItem::RunningApp {
                            app_key: k,
                            windows: ws,
                            ..
                        } = s
                        {
                            if *k == app_key && !ws.is_empty() {
                                return Some((i, ws.clone()));
                            }
                        }
                        None
                    });
                    if let Some((new_idx, fresh_windows)) = refreshed {
                        let _ = self.activate_or_toggle_app_windows(
                            new_idx,
                            &app_key,
                            &fresh_windows,
                        );
                    } else if !exe_path.is_empty() {
                        let app_path = exe_path.clone();
                        let app_aumid = aumid.clone();
                        self.pending_window_refresh = true;
                        self.schedule_delayed_window_refresh(300);
                        std::thread::spawn(move || {
                            let com_ok = unsafe {
                                windows::Win32::System::Com::CoInitializeEx(
                                    None,
                                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                                )
                                .is_ok()
                            };
                            if !activate_running_tray_app_by_path(&app_path) {
                                launch_app(&app_path, None, app_aumid.as_deref());
                            }
                            if com_ok {
                                unsafe {
                                    windows::Win32::System::Com::CoUninitialize();
                                }
                            }
                        });
                    }
                }
            }
            DockSlotItem::MinimizedWindow { window } => {
                // Restore & focus immediately on mouse click (native Windows foreground permission,
                // zero 300ms timer delay!) while re-enabling smooth native Windows DWM transitions.
                self.zoom_animator.flush_pending();
                set_dwm_transitions_disabled(window.hwnd, false);
                focus_window(window.hwnd);
                self.state.touch_window_mru(window.hwnd);
                self.pending_window_refresh = true;
                self.schedule_delayed_window_refresh(220);
            }
            DockSlotItem::Spotlight => {
                self.toggle_spotlight();
            }
            DockSlotItem::SystemTray => {
                self.control_center.hide();
                self.tray_popup.hide();
                self.window_preview.hide();
                self.context_menu.hide();
                self.stacks_popup.hide();
                let was_open = std::mem::replace(&mut self.tray_overflow_open_on_press, false);
                // If Explorer already dismissed the native overflow flyout on WM_LBUTTONDOWN,
                // keep it closed (exact Windows Taskbar chevron toggle feel); otherwise toggle it!
                if !was_open {
                    let (ax, ay) = self.slot_screen_anchor_for_flyout(hidx);
                    let mon = self.state.active_monitor();
                    open_native_tray_overflow_reliable(
                        self.input_hwnd,
                        Some(TrayOverflowAnchor {
                            anchor_x: ax,
                            anchor_y: ay,
                            monitor_bounds: mon.bounds,
                            dpi: mon.dpi,
                            position: self.state.config.position,
                        }),
                    );
                } else if is_native_tray_overflow_visible() {
                    open_native_tray_overflow_reliable(self.input_hwnd, None);
                }
            }
            DockSlotItem::ControlMenu => {
                if self.control_center.is_visible() {
                    self.control_center.hide();
                } else {
                    self.tray_popup.hide();
                    self.window_preview.hide();
                    let (ax, ay) = self.slot_screen_top_center(hidx);
                    let mon = self.state.active_monitor();
                    self.control_center.show(
                        self.state.system_status.clone(),
                        &self.state.foreground_app_name,
                        &self.state.config,
                        self.state.dark_mode,
                        ax,
                        ay,
                        mon.bounds,
                        mon.dpi,
                        true,
                    );
                }
            }
            DockSlotItem::FolderStack { folder, .. } => {
                self.window_preview.hide();
                let (ax, ay) = self.slot_screen_top_center(hidx);
                let mon = self.state.active_monitor();
                self.stacks_popup.show(
                    &folder.name,
                    &folder.path,
                    folder.view_style,
                    ax,
                    ay,
                    mon.bounds,
                    mon.dpi,
                    self.state.dark_mode,
                );
            }
            DockSlotItem::Trash { .. } => open_recycle_bin(),
            DockSlotItem::Separator { .. } | DockSlotItem::ExternalDragGap => {}
        }
    }

    fn on_mbutton_up(&mut self) {
        let mut pt = POINT::default();
        let hidx = if unsafe { GetCursorPos(&mut pt).is_ok() } {
            self.resolve_slot_at_cursor(pt)
        } else {
            self.state.hovered_slot
        };
        let Some(hidx) = hidx else { return };
        match self.state.slots.get(hidx).cloned() {
            Some(DockSlotItem::PinnedApp { app, app_key, .. }) => {
                self.state.start_launch_bounce(&app_key);
                launch_app(&app.path, app.args.as_deref(), app.aumid.as_deref());
            }
            Some(DockSlotItem::RunningApp { exe_path, aumid, app_key, .. }) => {
                self.state.start_launch_bounce(&app_key);
                launch_app(&exe_path, None, aumid.as_deref());
            }
            _ => {}
        }
    }

    fn on_rbutton_up(&mut self) {
        self.window_preview.hide();
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let resolved_slot = self.resolve_slot_at_cursor(pt);
        let mon = self.state.active_monitor();
        let anchor_x = pt.x;
        let anchor_y = self
            .last_pill_dips
            .map_or(pt.y, |p| self.win_bounds.top + (p.top * self.dpi_scale) as i32);

        let entries = if let Some(hidx) = resolved_slot {
            match self.state.slots.get(hidx).cloned() {
                Some(DockSlotItem::StartMenu) => vec![
                    ContextMenuEntry::Header("Windows".into()),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Settings".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "ms-settings:".into(),
                            args: None,
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Task Manager".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "taskmgr.exe".into(),
                            args: None,
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Terminal".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "wt.exe".into(),
                            args: None,
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "File Explorer".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "explorer.exe".into(),
                            args: None,
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Lock Screen".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "rundll32.exe".into(),
                            args: Some("user32.dll,LockWorkStation".into()),
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Sleep".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "rundll32.exe".into(),
                            args: Some("powrprof.dll,SetSuspendState 0,1,0".into()),
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Restart...".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "shutdown.exe".into(),
                            args: Some("/r /t 2".into()),
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Shut Down...".into(),
                        alt_label: None,
                        command: UiCommand::LaunchNewInstance {
                            path: "shutdown.exe".into(),
                            args: Some("/s /t 2".into()),
                        },
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Dock Settings...".into(),
                        alt_label: None,
                        command: UiCommand::OpenSettings,
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Restore Windows Taskbar & Quit".into(),
                        alt_label: None,
                        command: UiCommand::RestoreTaskbarAndQuit,
                        alt_command: None,
                        checked: false,
                        destructive: true,
                        alt_destructive: true,
                    }),
                ],
                Some(DockSlotItem::PinnedApp { pinned_index, app, windows, .. }) => {
                    let sorted_windows = self.sort_windows_mru(&windows);
                    build_app_context_menu(
                        &app.name,
                        &app.path,
                        app.args.clone(),
                        app.aumid.clone(),
                        Some(pinned_index),
                        &sorted_windows,
                    )
                }
                Some(DockSlotItem::RunningApp { name, exe_path, aumid, windows, .. }) => {
                    let sorted_windows = self.sort_windows_mru(&windows);
                    build_app_context_menu(&name, &exe_path, None, aumid, None, &sorted_windows)
                }
                Some(DockSlotItem::MinimizedWindow { window }) => {
                    let pin_candidate = build_pinned_app_from_running(
                        &window.app_name,
                        &window.exe_path,
                        window.aumid.clone(),
                    );
                    let already_pinned = self.state.find_matching_pinned_index(&pin_candidate).is_some();
                    let mut rows = vec![
                        ContextMenuEntry::Header(window.app_name.clone()),
                        ContextMenuEntry::Item(ContextMenuItem {
                            label: "Khôi phục cửa sổ".into(),
                            alt_label: None,
                            command: UiCommand::RestoreMinimized(window.hwnd),
                            alt_command: None,
                            checked: false,
                            destructive: false,
                            alt_destructive: false,
                        }),
                    ];
                    if !already_pinned {
                        rows.push(ContextMenuEntry::Item(ContextMenuItem {
                            label: "Ghim vào Dock".into(),
                            alt_label: None,
                            command: UiCommand::KeepInDock {
                                name: window.app_name,
                                path: window.exe_path,
                                aumid: window.aumid,
                            },
                            alt_command: None,
                            checked: false,
                            destructive: false,
                            alt_destructive: false,
                        }));
                    }
                    rows.push(ContextMenuEntry::Item(ContextMenuItem {
                        label: "Đóng cửa sổ".into(),
                        alt_label: None,
                        command: UiCommand::CloseWindow(window.hwnd),
                        alt_command: None,
                        checked: false,
                        destructive: true,
                        alt_destructive: true,
                    }));
                    rows
                }
                Some(DockSlotItem::FolderStack { folder_index, folder }) => vec![
                    ContextMenuEntry::Header(folder.name),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Open in Explorer".into(),
                        alt_label: None,
                        command: UiCommand::OpenFolder(folder.path),
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Header("View Content As".into()),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Automatic".into(),
                        alt_label: None,
                        command: UiCommand::SetFolderViewStyle(folder_index, StackViewStyle::Automatic),
                        alt_command: None,
                        checked: folder.view_style == StackViewStyle::Automatic,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Fan".into(),
                        alt_label: None,
                        command: UiCommand::SetFolderViewStyle(folder_index, StackViewStyle::Fan),
                        alt_command: None,
                        checked: folder.view_style == StackViewStyle::Fan,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Grid".into(),
                        alt_label: None,
                        command: UiCommand::SetFolderViewStyle(folder_index, StackViewStyle::Grid),
                        alt_command: None,
                        checked: folder.view_style == StackViewStyle::Grid,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Remove from Dock".into(),
                        alt_label: None,
                        command: UiCommand::RemovePinnedFolder(folder_index),
                        alt_command: None,
                        checked: false,
                        destructive: true,
                        alt_destructive: true,
                    }),
                ],
                Some(DockSlotItem::Trash { status }) => vec![
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: "Open Trash".into(),
                        alt_label: None,
                        command: UiCommand::OpenTrash,
                        alt_command: None,
                        checked: false,
                        destructive: false,
                        alt_destructive: false,
                    }),
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item(ContextMenuItem {
                        label: if status.is_empty() {
                            "Trash is Empty".into()
                        } else {
                            format!("Empty Trash ({} items)...", status.item_count)
                        },
                        alt_label: None,
                        command: UiCommand::EmptyTrash,
                        alt_command: None,
                        checked: false,
                        destructive: !status.is_empty(),
                        alt_destructive: true,
                    }),
                ],
                _ => self.build_dock_settings_context_menu(),
            }
        } else {
            self.build_dock_settings_context_menu()
        };

        self.context_menu
            .show(entries, anchor_x, anchor_y, mon.bounds, mon.dpi, self.state.dark_mode, false);
    }

    fn build_dock_settings_context_menu(&self) -> Vec<ContextMenuEntry> {
        vec![
            ContextMenuEntry::Item(ContextMenuItem {
                label: "+ Add App to Dock...".into(),
                alt_label: None,
                command: UiCommand::AddAppFromDialog,
                alt_command: None,
                checked: false,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Item(ContextMenuItem {
                label: if self.state.config.magnification {
                    "Turn Magnification Off".into()
                } else {
                    "Turn Magnification On".into()
                },
                alt_label: None,
                command: UiCommand::ToggleMagnification,
                alt_command: None,
                checked: self.state.config.magnification,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Ghim cố định Dock (Luôn hiện)".into(),
                alt_label: None,
                command: UiCommand::SetAutoHide(AutoHideMode::Never),
                alt_command: None,
                checked: self.state.config.auto_hide == AutoHideMode::Never,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Ghim chỉ ở màn hình chính (Desktop)".into(),
                alt_label: None,
                command: UiCommand::SetAutoHide(AutoHideMode::DesktopOnly),
                alt_command: None,
                checked: self.state.config.auto_hide == AutoHideMode::DesktopOnly,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Tự ẩn thông minh (Smart Auto-Hide)".into(),
                alt_label: None,
                command: UiCommand::SetAutoHide(AutoHideMode::Intelligent),
                alt_command: None,
                checked: self.state.config.auto_hide == AutoHideMode::Intelligent,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Luôn tự ẩn như macOS (Auto-Hide)".into(),
                alt_label: None,
                command: UiCommand::SetAutoHide(AutoHideMode::Always),
                alt_command: None,
                checked: self.state.config.auto_hide == AutoHideMode::Always,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Header("Màn hình hiển thị".into()),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Chỉ ghim ở màn hình chính Windows".into(),
                alt_label: None,
                command: UiCommand::SetMultiMonitor(MultiMonitorMode::PrimaryOnly),
                alt_command: None,
                checked: self.state.config.multi_monitor == MultiMonitorMode::PrimaryOnly,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Theo chuột đa màn hình".into(),
                alt_label: None,
                command: UiCommand::SetMultiMonitor(MultiMonitorMode::FollowMouse),
                alt_command: None,
                checked: self.state.config.multi_monitor == MultiMonitorMode::FollowMouse,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Header("Glass Material".into()),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Liquid Glass".into(),
                alt_label: None,
                command: UiCommand::SetGlassMaterial(GlassMaterial::LiquidGlass),
                alt_command: None,
                checked: self.state.config.glass_material == GlassMaterial::LiquidGlass,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Standard Glass".into(),
                alt_label: None,
                command: UiCommand::SetGlassMaterial(GlassMaterial::Standard),
                alt_command: None,
                checked: self.state.config.glass_material == GlassMaterial::Standard,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Frosted Glass".into(),
                alt_label: None,
                command: UiCommand::SetGlassMaterial(GlassMaterial::Frosted),
                alt_command: None,
                checked: self.state.config.glass_material == GlassMaterial::Frosted,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Clear Glass".into(),
                alt_label: None,
                command: UiCommand::SetGlassMaterial(GlassMaterial::Clear),
                alt_command: None,
                checked: self.state.config.glass_material == GlassMaterial::Clear,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Header("Tốc độ thu/mở app (Genie)".into()),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Nhanh (0.22s)".into(),
                alt_label: None,
                command: UiCommand::SetGenieSpeed(0.22),
                alt_command: None,
                checked: (self.state.config.genie_speed_secs - 0.22).abs() < 0.04,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Chuẩn macOS (0.38s)".into(),
                alt_label: None,
                command: UiCommand::SetGenieSpeed(0.38),
                alt_command: None,
                checked: (self.state.config.genie_speed_secs - 0.38).abs() < 0.06,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Chậm mượt (0.60s)".into(),
                alt_label: None,
                command: UiCommand::SetGenieSpeed(0.60),
                alt_command: None,
                checked: (self.state.config.genie_speed_secs - 0.60).abs() < 0.08,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Thu nhỏ cửa sổ vào icon ứng dụng".into(),
                alt_label: None,
                command: UiCommand::ToggleMinimizedWindows,
                alt_command: None,
                checked: !self.state.config.show_minimized_windows,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Báo số cửa sổ trên icon".into(),
                alt_label: None,
                command: UiCommand::ToggleWindowCountBadge,
                alt_command: None,
                checked: self.state.config.show_window_count_badge,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Hiện khay ứng dụng chạy nền (^ Tray)".into(),
                alt_label: None,
                command: UiCommand::ToggleSystemTray,
                alt_command: None,
                checked: self.state.config.show_system_tray,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Hiện icon kính lúp Spotlight trên Dock".into(),
                alt_label: None,
                command: UiCommand::ToggleSpotlightDockIcon,
                alt_command: None,
                checked: self.state.config.show_spotlight_dock_icon,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Dock Settings...".into(),
                alt_label: None,
                command: UiCommand::OpenSettings,
                alt_command: None,
                checked: false,
                destructive: false,
                alt_destructive: false,
            }),
            ContextMenuEntry::Item(ContextMenuItem {
                label: "Restore Windows Taskbar & Quit".into(),
                alt_label: None,
                command: UiCommand::RestoreTaskbarAndQuit,
                alt_command: None,
                checked: false,
                destructive: true,
                alt_destructive: true,
            }),
        ]
    }

    // === Reliable External OLE Drag & Drop (from Desktop / Explorer onto `input_hwnd`) ===

    fn process_external_drag_events(&mut self) {
        let events: Vec<ExternalDragEvent> = {
            let Ok(mut q) = self.drag_queue.lock() else { return };
            std::mem::take(&mut *q)
        };
        for ev in events {
            match ev {
                ExternalDragEvent::Enter { paths, screen_x, screen_y } => {
                    self.state.is_dock_hidden_target = false;
                    self.state.mouse_over_dock = true;
                    self.update_external_drag_hover(paths, screen_x, screen_y);
                    self.set_high_fps(true);
                    self.tick_frame();
                }
                ExternalDragEvent::Over { screen_x, screen_y } => {
                    if let Some(d) = &self.state.external_drag {
                        let paths = d.paths.clone();
                        self.update_external_drag_hover(paths, screen_x, screen_y);
                    }
                    self.set_high_fps(true);
                    self.tick_frame();
                }
                ExternalDragEvent::Leave => {
                    self.state.external_drag = None;
                    self.state.mouse_over_dock = false;
                    self.state.rebuild_slots();
                    self.tick_frame();
                }
                ExternalDragEvent::Drop { paths, screen_x, screen_y } => {
                    self.handle_external_drop(paths, screen_x, screen_y);
                    self.state.external_drag = None;
                    self.state.rebuild_slots();
                    self.set_high_fps(true);
                    self.tick_frame();
                }
            }
        }
    }

    fn update_external_drag_hover(&mut self, paths: Vec<String>, screen_x: i32, screen_y: i32) {
        let (lx, ly) = self.screen_to_visual_dips(POINT { x: screen_x, y: screen_y });
        let main = match self.state.config.position {
            DockPosition::Bottom => lx,
            DockPosition::Left | DockPosition::Right => ly,
        };
        // Drive live magnification during OLE drag (OLE swallows WM_MOUSEMOVE!)
        self.state.mouse_over_dock = true;
        self.state.mouse_local_main = Some(main);

        let first_is_app = paths.first().map_or(false, |p| is_pin_candidate_app(p));
        let first_is_dir = paths.first().map_or(false, |p| Path::new(p).is_dir());
        let mut drop_on_slot = None;
        let mut insert_gap_pinned_idx = None;

        // Hit-test directly against live slot bounding rectangles at the exact (lx, ly) drop point
        // instead of reading a stale previous-frame `layout.hovered_index`!
        let exact_hit_slot = if let (Some(pill), Some(layout)) = (self.last_pill_dips, &self.state.layout) {
            let pos = self.state.config.position;
            layout
                .slots
                .iter()
                .enumerate()
                .find(|(_, slot)| {
                    if slot.kind != SlotKind::Icon {
                        return false;
                    }
                    let r = compute_slot_rect(pill, **slot, pos);
                    lx >= r.left && lx <= r.right && ly >= r.top && ly <= r.bottom
                })
                .map(|(idx, _)| idx)
        } else {
            None
        };

        if let Some(layout) = &self.state.layout {
            if let Some(idx) = exact_hit_slot {
                match self.state.slots.get(idx) {
                    Some(DockSlotItem::Trash { .. }) => drop_on_slot = Some(idx),
                    Some(DockSlotItem::PinnedApp { .. }) | Some(DockSlotItem::RunningApp { .. })
                        if !first_is_app && !first_is_dir =>
                    {
                        drop_on_slot = Some(idx);
                    }
                    _ => {}
                }
            }
            if drop_on_slot.is_none() && first_is_app {
                let mut idx_pos = self.state.config.pinned_apps.len();
                for (item, slot) in self.state.slots.iter().zip(layout.slots.iter()) {
                    if let DockSlotItem::PinnedApp { pinned_index, .. } = item {
                        if main < slot.center_main {
                            idx_pos = *pinned_index;
                            break;
                        }
                    }
                }
                insert_gap_pinned_idx = Some(idx_pos);
            }
        }

        let prev_gap = self
            .state
            .external_drag
            .as_ref()
            .and_then(|d| d.insert_gap_pinned_idx);
        self.state.external_drag = Some(ExternalDragState {
            paths,
            screen_x,
            screen_y,
            drop_on_slot,
            insert_gap_pinned_idx,
        });
        if prev_gap != insert_gap_pinned_idx {
            self.state.rebuild_slots();
        }
    }

    fn handle_external_drop(&mut self, paths: Vec<String>, screen_x: i32, screen_y: i32) {
        self.update_external_drag_hover(paths.clone(), screen_x, screen_y);
        let Some(drag) = self.state.external_drag.clone() else { return };

        if let Some(slot_idx) = drag.drop_on_slot {
            match self.state.slots.get(slot_idx).cloned() {
                Some(DockSlotItem::Trash { .. }) => {
                    if move_paths_to_trash(self.input_hwnd, &paths) {
                        self.state.poll_background_status();
                    }
                    return;
                }
                Some(DockSlotItem::PinnedApp { app, .. }) => {
                    for p in &paths {
                        open_file_with_app(&app.path, p);
                    }
                    return;
                }
                Some(DockSlotItem::RunningApp { exe_path, .. }) => {
                    for p in &paths {
                        open_file_with_app(&exe_path, p);
                    }
                    return;
                }
                _ => {}
            }
        }

        let mut changed = false;
        let mut insert_at = drag
            .insert_gap_pinned_idx
            .unwrap_or(self.state.config.pinned_apps.len())
            .min(self.state.config.pinned_apps.len());

        for p in paths {
            let path_obj = Path::new(&p);
            if path_obj.is_dir() {
                let name = path_obj
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Folder")
                    .to_string();
                if !self
                    .state
                    .config
                    .pinned_folders
                    .iter()
                    .any(|f| f.path.eq_ignore_ascii_case(&p))
                {
                    self.state.config.pinned_folders.push(PinnedFolder {
                        name,
                        path: p,
                        view_style: StackViewStyle::Automatic,
                    });
                    changed = true;
                }
            } else {
                // Any dropped .exe / .lnk / file onto Dock body pins it cleanly!
                // Resolve plain `.lnk` shortcuts directly to their target `.exe` so they match
                // running windows reliably (keeping `.lnk` for Squirrel `Update.exe` or custom args).
                let (pin_name, pin_path) = resolve_pin_candidate(p);
                let candidate = PinnedApp {
                    name: pin_name,
                    path: pin_path,
                    args: None,
                    aumid: None,
                };
                if self.state.pin_app(candidate, Some(insert_at)).is_some() {
                    insert_at += 1;
                    changed = true;
                }
            }
        }

        if changed {
            let _ = save_config(&self.state.config);
        }
    }

    // === UI Command Processing ===

    fn process_commands(&mut self) {
        let cmds: Vec<UiCommand> = {
            let Ok(mut q) = self.cmd_queue.lock() else { return };
            std::mem::take(&mut *q)
        };
        let mut save_needed = false;

        for cmd in cmds {
            match cmd {
                UiCommand::FocusWindow(h) => {
                    self.zoom_animator.flush_pending();
                    set_dwm_transitions_disabled(h, false);
                    focus_window(h);
                    self.state.touch_window_mru(h);
                    self.pending_window_refresh = true;
                    self.schedule_delayed_window_refresh(220);
                }
                UiCommand::LaunchNewInstance { path, args } => {
                    let key = normalize_app_key(&path);
                    self.state.start_launch_bounce(&key);
                    launch_app(&path, args.as_deref(), None);
                    self.schedule_delayed_window_refresh(300);
                }
                UiCommand::LaunchApp { path, args, aumid } => {
                    let key = normalize_app_key(&path);
                    self.state.start_launch_bounce(&key);
                    launch_app(&path, args.as_deref(), aumid.as_deref());
                    self.schedule_delayed_window_refresh(300);
                }
                UiCommand::LaunchAppAsAdmin { path, args } => {
                    let key = normalize_app_key(&path);
                    self.state.start_launch_bounce(&key);
                    launch_app_as_admin(&path, args.as_deref());
                    self.schedule_delayed_window_refresh(300);
                }
                UiCommand::KeepInDock { name, path, aumid } => {
                    let candidate = build_pinned_app_from_running(&name, &path, aumid);
                    let bounce_key = normalize_app_key(&candidate.path);
                    if self.state.pin_app(candidate, None).is_some() {
                        self.state.start_pin_bounce(&bounce_key);
                        save_needed = true;
                    }
                }
                UiCommand::RemovePinnedApp(idx) => {
                    if idx < self.state.config.pinned_apps.len() {
                        self.state.config.pinned_apps.remove(idx);
                        self.state.rebuild_slots();
                        save_needed = true;
                    }
                }
                UiCommand::AddAppFromDialog => {
                    if let Some(p) = pick_app_to_pin(self.input_hwnd) {
                        let (pin_name, pin_path) = resolve_pin_candidate(p);
                        let bounce_key = normalize_app_key(&pin_path);
                        let candidate = PinnedApp {
                            name: pin_name,
                            path: pin_path,
                            args: None,
                            aumid: None,
                        };
                        if self.state.pin_app(candidate, None).is_some() {
                            self.state.start_pin_bounce(&bounce_key);
                            save_needed = true;
                        }
                    }
                }
                UiCommand::RevealInExplorer(p) => reveal_in_explorer(&p),
                UiCommand::HideAppWindows(hs) => {
                    hide_app_windows(&hs);
                    self.pending_window_refresh = true;
                }
                UiCommand::ShowAppWindows(hs) => {
                    let minimized_only: Vec<isize> = hs
                        .iter()
                        .copied()
                        .filter(|&h| is_window_valid_live(h) && is_window_minimized_live(h))
                        .collect();
                    if !minimized_only.is_empty() {
                        let ordered = order_minimized_windows_newest_first(
                            &minimized_only,
                            &self.state.window_mru,
                        );
                        self.zoom_animator.flush_pending();
                        for &h in ordered.iter().skip(1).rev() {
                            set_dwm_transitions_disabled(h, false);
                            restore_window_background(h);
                        }
                        let newest = ordered[0];
                        set_dwm_transitions_disabled(newest, false);
                        focus_window(newest);
                        self.state.touch_window_mru(newest);
                    } else {
                        show_app_windows(&hs);
                    }
                    self.pending_window_refresh = true;
                    self.schedule_delayed_window_refresh(220);
                }
                UiCommand::QuitAppWindows(hs) => {
                    quit_app_windows(&hs);
                    self.pending_window_refresh = true;
                }
                UiCommand::ForceQuitPids(pids) => {
                    force_quit_pids(&pids);
                    self.pending_window_refresh = true;
                }
                UiCommand::RestoreMinimized(h) => {
                    self.zoom_animator.flush_pending();
                    set_dwm_transitions_disabled(h, false);
                    focus_window(h);
                    self.state.touch_window_mru(h);
                    self.pending_window_refresh = true;
                    self.schedule_delayed_window_refresh(220);
                }
                UiCommand::CloseWindow(h) => {
                    quit_app_windows(&[h]);
                    self.pending_window_refresh = true;
                }
                UiCommand::OpenFolder(p) => shell_open(&p, None),
                UiCommand::SetFolderViewStyle(idx, style) => {
                    if let Some(f) = self.state.config.pinned_folders.get_mut(idx) {
                        f.view_style = style;
                        save_needed = true;
                    }
                }
                UiCommand::RemovePinnedFolder(idx) => {
                    if idx < self.state.config.pinned_folders.len() {
                        self.state.config.pinned_folders.remove(idx);
                        self.state.rebuild_slots();
                        save_needed = true;
                    }
                }
                UiCommand::OpenTrash => open_recycle_bin(),
                UiCommand::EmptyTrash => {
                    empty_recycle_bin(self.input_hwnd);
                    self.state.poll_background_status();
                }
                UiCommand::ToggleMagnification => {
                    self.state.config.magnification = !self.state.config.magnification;
                    save_needed = true;
                }
                UiCommand::SetAutoHide(mode) => {
                    self.state.config.auto_hide = mode;
                    if mode == AutoHideMode::Never {
                        self.state.config.reserve_dock_work_area = true;
                    }
                    self.sync_dock_appbar(true);
                    save_needed = true;
                }
                UiCommand::SetPosition(pos) => {
                    self.state.config.position = pos;
                    self.relocate_dock_window();
                    save_needed = true;
                }
                UiCommand::SetTheme(theme) => {
                    self.state.config.theme = theme;
                    self.state.refresh_theme();
                    save_needed = true;
                }
                UiCommand::SetGlassMaterial(mat) => {
                    self.state.config.glass_material = mat;
                    save_needed = true;
                }
                UiCommand::SetMultiMonitor(mm) => {
                    self.state.config.multi_monitor = mm;
                    if mm == MultiMonitorMode::PrimaryOnly {
                        self.state.active_monitor_idx = self.state.primary_monitor_idx();
                        self.state.monitor_switch_candidate = None;
                        self.relocate_dock_window();
                    }
                    save_needed = true;
                }
                UiCommand::SetIconSize(sz) => {
                    self.state.config.icon_size = sz.clamp(32.0, 96.0);
                    self.sync_dock_appbar(true);
                    save_needed = true;
                }
                UiCommand::SetMagnificationScale(sc) => {
                    self.state.config.magnification_scale = sc.clamp(1.0, 2.5);
                    save_needed = true;
                }
                UiCommand::SetGenieSpeed(secs) => {
                    self.state.config.genie_speed_secs = secs.clamp(0.15, 0.80);
                    save_needed = true;
                }
                UiCommand::ToggleHideTaskbar => {
                    let hidden = toggle_windows_taskbar();
                    self.state.config.hide_windows_taskbar = hidden;
                    self.sync_dock_appbar(true);
                    save_needed = true;
                }
                UiCommand::ToggleReserveWorkArea => {
                    self.state.config.reserve_dock_work_area =
                        !self.state.config.reserve_dock_work_area;
                    self.sync_dock_appbar(true);
                    save_needed = true;
                }
                UiCommand::ToggleSquircleIcons => {
                    self.state.config.macos_squircle_icons = !self.state.config.macos_squircle_icons;
                    save_needed = true;
                }
                UiCommand::ToggleWindowZoom => {
                    self.state.config.window_zoom_animation = !self.state.config.window_zoom_animation;
                    self.sync_calmed_windows();
                    save_needed = true;
                }
                UiCommand::ToggleMenuBar => {
                    self.state.config.show_menu_bar = false;
                }
                UiCommand::ToggleMinimizedWindows => {
                    self.state.config.show_minimized_windows = !self.state.config.show_minimized_windows;
                    self.state.rebuild_slots();
                    save_needed = true;
                }
                UiCommand::ToggleWindowCountBadge => {
                    self.state.config.show_window_count_badge =
                        !self.state.config.show_window_count_badge;
                    save_needed = true;
                }
                UiCommand::ToggleSystemTray => {
                    self.state.config.show_system_tray = !self.state.config.show_system_tray;
                    self.state.rebuild_slots();
                    save_needed = true;
                }
                UiCommand::ToggleSpotlight => {
                    self.toggle_spotlight();
                }
                UiCommand::SetSpotlightEnabled(enabled) => {
                    self.state.config.spotlight_enabled = enabled;
                    self.reregister_spotlight_hotkey();
                    save_needed = true;
                }
                UiCommand::SetSpotlightHotkey(hk) => {
                    self.state.config.spotlight_hotkey = hk;
                    self.reregister_spotlight_hotkey();
                    save_needed = true;
                }
                UiCommand::ToggleSpotlightSearchFiles => {
                    self.state.config.spotlight_search_files =
                        !self.state.config.spotlight_search_files;
                    self.search_index.ensure_indexed(
                        self.state.config.pinned_apps.clone(),
                        self.state.config.spotlight_extra_folders.clone(),
                        self.state.config.spotlight_search_files,
                        true,
                    );
                    save_needed = true;
                }
                UiCommand::ToggleSpotlightDockIcon => {
                    self.state.config.show_spotlight_dock_icon =
                        !self.state.config.show_spotlight_dock_icon;
                    self.state.rebuild_slots();
                    save_needed = true;
                }
                UiCommand::RebuildSearchIndex => {
                    self.search_index.ensure_indexed(
                        self.state.config.pinned_apps.clone(),
                        self.state.config.spotlight_extra_folders.clone(),
                        self.state.config.spotlight_search_files,
                        true,
                    );
                }
                UiCommand::CopyToClipboard(text) => {
                    let _ = copy_text_to_clipboard(&text);
                }
                UiCommand::ToggleBounceAnimation => {
                    self.state.config.animate_opening_apps = !self.state.config.animate_opening_apps;
                    save_needed = true;
                }
                UiCommand::ToggleLaunchAtStartup => {
                    let next = !self.state.config.launch_at_startup;
                    if set_launch_at_startup(next) {
                        self.state.config.launch_at_startup = next;
                        save_needed = true;
                    }
                }
                UiCommand::InvokeTrayIcon(name) => {
                    std::thread::spawn(move || {
                        let com_ok = unsafe {
                            windows::Win32::System::Com::CoInitializeEx(
                                None,
                                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                            )
                            .is_ok()
                        };
                        let _ = invoke_tray_icon(&name);
                        if com_ok {
                            unsafe {
                                windows::Win32::System::Com::CoUninitialize();
                            }
                        }
                    });
                }
                UiCommand::ActivateTrayApp(item) => {
                    std::thread::spawn(move || {
                        let com_ok = unsafe {
                            windows::Win32::System::Com::CoInitializeEx(
                                None,
                                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                            )
                            .is_ok()
                        };
                        let _ = activate_tray_item(&item);
                        if com_ok {
                            unsafe {
                                windows::Win32::System::Com::CoUninitialize();
                            }
                        }
                    });
                    self.pending_window_refresh = true;
                }
                UiCommand::QuitTrayApp(item) => {
                    std::thread::spawn(move || {
                        let _ = quit_tray_item(&item);
                    });
                    self.pending_window_refresh = true;
                }
                UiCommand::ForceQuitTrayApp(item) => {
                    let _ = force_quit_tray_item(&item);
                    self.pending_window_refresh = true;
                }
                UiCommand::OpenTrayItemMenu {
                    item,
                    screen_x,
                    screen_y,
                } => {
                    let mon = monitor_at_point(&self.state.monitors, screen_x, screen_y)
                        .cloned()
                        .unwrap_or_else(|| self.state.active_monitor());
                    let mut entries = vec![
                        ContextMenuEntry::Header(item.name.clone()),
                        ContextMenuEntry::Item(ContextMenuItem {
                            label: "Mở ứng dụng".into(),
                            alt_label: None,
                            command: UiCommand::ActivateTrayApp(item.clone()),
                            alt_command: None,
                            checked: false,
                            destructive: false,
                            alt_destructive: false,
                        }),
                    ];
                    if can_launch_as_admin(&item.exe_path) {
                        entries.push(ContextMenuEntry::Item(ContextMenuItem {
                            label: "Chạy với quyền Administrator".into(),
                            alt_label: None,
                            command: UiCommand::LaunchAppAsAdmin {
                                path: item.exe_path.clone(),
                                args: None,
                            },
                            alt_command: None,
                            checked: false,
                            destructive: false,
                            alt_destructive: false,
                        }));
                    }
                    if !item.exe_path.is_empty() {
                        let aumid = query_process_aumid(item.pid);
                        let pin_candidate = build_pinned_app_from_running(
                            &item.name,
                            &item.exe_path,
                            aumid.clone(),
                        );
                        if let Some(pinned_idx) = self.state.find_matching_pinned_index(&pin_candidate) {
                            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                                label: "Bỏ ghim khỏi Dock".into(),
                                alt_label: None,
                                command: UiCommand::RemovePinnedApp(pinned_idx),
                                alt_command: None,
                                checked: false,
                                destructive: false,
                                alt_destructive: false,
                            }));
                        } else {
                            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                                label: "Ghim vào Dock".into(),
                                alt_label: None,
                                command: UiCommand::KeepInDock {
                                    name: item.name.clone(),
                                    path: item.exe_path.clone(),
                                    aumid,
                                },
                                alt_command: None,
                                checked: false,
                                destructive: false,
                                alt_destructive: false,
                            }));
                        }
                        if Path::new(&item.exe_path).exists() {
                            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                                label: "Mở vị trí tệp".into(),
                                alt_label: None,
                                command: UiCommand::RevealInExplorer(item.exe_path.clone()),
                                alt_command: None,
                                checked: false,
                                destructive: false,
                                alt_destructive: false,
                            }));
                        }
                    }
                    entries.push(ContextMenuEntry::Separator);
                    entries.push(ContextMenuEntry::Item(ContextMenuItem {
                        label: "Đóng ứng dụng".into(),
                        alt_label: Some("Buộc thoát (Force Quit)".into()),
                        command: UiCommand::QuitTrayApp(item.clone()),
                        alt_command: Some(UiCommand::ForceQuitTrayApp(item.clone())),
                        checked: false,
                        destructive: false,
                        alt_destructive: true,
                    }));
                    entries.push(ContextMenuEntry::Item(ContextMenuItem {
                        label: "Buộc thoát".into(),
                        alt_label: None,
                        command: UiCommand::ForceQuitTrayApp(item),
                        alt_command: None,
                        checked: false,
                        destructive: true,
                        alt_destructive: true,
                    }));
                    self.context_menu.show(
                        entries,
                        screen_x,
                        screen_y,
                        mon.bounds,
                        mon.dpi,
                        self.state.dark_mode,
                        false,
                    );
                }
                UiCommand::OpenSettings => {
                    let mon = self.state.active_monitor();
                    self.settings_win.show(
                        self.state.config.clone(),
                        self.state.dark_mode,
                        self.spotlight_hotkey_ok,
                        self.search_index.indexed_count(),
                        self.search_index.is_indexing(),
                        mon.bounds,
                        mon.dpi,
                    );
                }
                UiCommand::OpenTrayPopup { screen_x, screen_y } => {
                    self.control_center.hide();
                    self.tray_popup.hide();
                    let mon = monitor_at_point(&self.state.monitors, screen_x, screen_y)
                        .cloned()
                        .unwrap_or_else(|| self.state.active_monitor());
                    open_native_tray_overflow_reliable(
                        self.input_hwnd,
                        Some(TrayOverflowAnchor {
                            anchor_x: screen_x,
                            anchor_y: screen_y,
                            monitor_bounds: mon.bounds,
                            dpi: mon.dpi,
                            position: self.state.config.position,
                        }),
                    );
                }
                UiCommand::OpenControlCenter { screen_x, screen_y } => {
                    let mon = monitor_at_point(&self.state.monitors, screen_x, screen_y)
                        .cloned()
                        .unwrap_or_else(|| self.state.active_monitor());
                    self.control_center.show(
                        self.state.system_status.clone(),
                        &self.state.foreground_app_name,
                        &self.state.config,
                        self.state.dark_mode,
                        screen_x,
                        screen_y,
                        mon.bounds,
                        mon.dpi,
                        true,
                    );
                }
                UiCommand::OpenMenuBarDropdown { .. } => {}
                UiCommand::RestoreTaskbarAndQuit => {
                    set_preserve_taskbar_on_exit(false);
                    restore_windows_taskbar();
                    unsafe {
                        PostQuitMessage(0);
                    }
                    return;
                }
            }
        }

        if save_needed {
            let _ = save_config(&self.state.config);
            self.set_high_fps(true);
            self.tick_frame();
        }
    }

    fn slot_screen_center(&self, idx: usize) -> (i32, i32) {
        if let (Some(pill), Some(layout)) = (self.last_pill_dips, &self.state.layout) {
            if let Some(slot) = layout.slots.get(idx) {
                let r = compute_slot_rect(pill, *slot, self.state.config.position);
                let cx =
                    self.win_bounds.left + (((r.left + r.right) * 0.5) * self.dpi_scale) as i32;
                let cy =
                    self.win_bounds.top + (((r.top + r.bottom) * 0.5) * self.dpi_scale) as i32;
                return (cx, cy);
            }
        }
        let mon = self.state.active_monitor();
        (mon.bounds.left + mon.bounds.width() / 2, mon.bounds.bottom - 36)
    }

    fn slot_screen_top_center(&self, idx: usize) -> (i32, i32) {
        if let (Some(pill), Some(layout)) = (self.last_pill_dips, &self.state.layout) {
            if let Some(slot) = layout.slots.get(idx) {
                let r = compute_slot_rect(pill, *slot, self.state.config.position);
                let cx =
                    self.win_bounds.left + (((r.left + r.right) * 0.5) * self.dpi_scale) as i32;
                let ty = self.win_bounds.top + (pill.top * self.dpi_scale) as i32;
                return (cx, ty);
            }
        }
        self.slot_screen_center(idx)
    }

    fn slot_screen_anchor_for_flyout(&self, idx: usize) -> (i32, i32) {
        if let (Some(pill), Some(layout)) = (self.last_pill_dips, &self.state.layout) {
            if let Some(slot) = layout.slots.get(idx) {
                let r = compute_slot_rect(pill, *slot, self.state.config.position);
                let cx =
                    self.win_bounds.left + (((r.left + r.right) * 0.5) * self.dpi_scale) as i32;
                let cy =
                    self.win_bounds.top + (((r.top + r.bottom) * 0.5) * self.dpi_scale) as i32;
                return match self.state.config.position {
                    DockPosition::Bottom => {
                        (cx, self.win_bounds.top + (pill.top * self.dpi_scale) as i32)
                    }
                    DockPosition::Left => {
                        (self.win_bounds.left + (pill.right * self.dpi_scale) as i32, cy)
                    }
                    DockPosition::Right => {
                        (self.win_bounds.left + (pill.left * self.dpi_scale) as i32, cy)
                    }
                };
            }
        }
        self.slot_screen_top_center(idx)
    }

    fn monitor_bounds_for_rect(&self, r: RectI) -> RectI {
        let cx = (r.left + r.right) / 2;
        let cy = (r.top + r.bottom) / 2;
        monitor_at_point(&self.state.monitors, cx, cy)
            .map(|m| m.bounds)
            .unwrap_or_else(|| self.state.active_monitor().bounds)
    }

    fn activate_or_toggle_app_windows(
        &mut self,
        slot_idx: usize,
        app_key: &str,
        windows: &[crate::platform::window_tracker::TrackedWindow],
    ) -> bool {
        // Always check LIVE native Win32 state (never stale cached snapshots!)
        let selectable: Vec<TrackedWindow> = windows
            .iter()
            .filter(|w| is_real_visible_window_live(w.hwnd) || is_window_minimized_live(w.hwnd))
            .cloned()
            .collect();
        if selectable.len() >= 2 {
            let sorted = self.sort_windows_mru(&selectable);
            self.hide_all_popups();

            let (icon_path, icon_aumid, fb_hwnd) = match self.state.slots.get(slot_idx) {
                Some(DockSlotItem::PinnedApp { app, .. }) => (
                    app.path.clone(),
                    app.aumid
                        .clone()
                        .or_else(|| sorted.iter().find_map(|w| w.aumid.clone())),
                    sorted.first().map(|w| w.hwnd),
                ),
                _ => (
                    sorted
                        .first()
                        .map(|w| w.exe_path.clone())
                        .unwrap_or_default(),
                    sorted.iter().find_map(|w| w.aumid.clone()),
                    sorted.first().map(|w| w.hwnd),
                ),
            };
            let (app_icon, _) = self.state.icon_cache.get_or_load_app_with_status(
                &icon_path,
                icon_aumid.as_deref(),
                fb_hwnd,
                self.state.config.macos_squircle_icons,
                self.state.dark_mode,
            );

            let preview_items: Vec<WindowPreviewItem> = sorted
                .iter()
                .map(|w| WindowPreviewItem {
                    hwnd: w.hwnd,
                    title: if w.title.trim().is_empty() {
                        w.app_name.clone()
                    } else {
                        w.title.clone()
                    },
                    is_minimized: is_window_minimized_live(w.hwnd),
                    is_foreground: w.is_foreground,
                    app_icon: Some(app_icon.clone()),
                    fallback_snapshot: self.state.thumbnail_cache.get(&w.hwnd).cloned(),
                })
                .collect();

            let (ax, ay) = self.slot_screen_anchor_for_flyout(slot_idx);
            let mon = self.state.active_monitor();
            self.window_preview.show(
                app_key.to_string(),
                preview_items,
                ax,
                ay,
                mon.bounds,
                mon.dpi,
                self.state.dark_mode,
                self.state.config.position,
            );
            return true;
        }

        let live_hwnds: Vec<isize> = windows
            .iter()
            .map(|w| w.hwnd)
            .filter(|&h| is_window_valid_live(h))
            .collect();
        if live_hwnds.is_empty() {
            self.pending_window_refresh = true;
            return false;
        }

        let minimized_hwnds: Vec<isize> = live_hwnds
            .iter()
            .copied()
            .filter(|&h| is_window_minimized_live(h))
            .collect();
        let has_real_visible = live_hwnds.iter().any(|&h| is_real_visible_window_live(h));
        let all_minimized = !has_real_visible && !minimized_hwnds.is_empty();
        let is_foreground = is_group_foreground_live(&live_hwnds);

        if all_minimized {
            // Restore older windows underneath first, then restore & focus the newest
            // (most recently used/minimized) window last so it always lands on top!
            let ordered = order_minimized_windows_newest_first(
                &minimized_hwnds,
                &self.state.window_mru,
            );
            self.zoom_animator.flush_pending();
            for &h in ordered.iter().skip(1).rev() {
                set_dwm_transitions_disabled(h, false);
                restore_window_background(h);
            }
            let newest_hwnd = ordered[0];
            set_dwm_transitions_disabled(newest_hwnd, false);
            focus_window(newest_hwnd);
            self.state.touch_window_mru(newest_hwnd);
            self.pending_window_refresh = true;
            self.schedule_delayed_window_refresh(220);
        } else if is_foreground {
            // Clicking the currently focused frontmost app minimizes ALL of its visible windows!
            // Record pre-minimize rects & Dock slot FIRST, then request real minimize; Genie ONLY
            // launches when Windows confirms `EVENT_SYSTEM_MINIMIZESTART` (exact Muelle design:
            // never plays a fake Genie if a window on any monitor refuses/blocks minimizing!).
            let fg_val = unsafe { GetForegroundWindow().0 as isize };
            if fg_val != 0 && live_hwnds.contains(&fg_val) {
                self.state.touch_window_mru(fg_val);
            }
            let to_minimize: Vec<&TrackedWindow> = windows
                .iter()
                .filter(|w| is_window_valid_live(w.hwnd) && !is_window_minimized_live(w.hwnd))
                .collect();
            if to_minimize.len() >= 2 {
                self.recent_batch_minimizes
                    .retain(|(_, at)| at.elapsed().as_millis() < 1500);
                let now = Instant::now();
                for w in &to_minimize {
                    self.recent_batch_minimizes.retain(|(h, _)| *h != w.hwnd);
                    self.recent_batch_minimizes.push((w.hwnd, now));
                }
            }
            self.pending_dock_minimizes
                .retain(|(_, _, _, _, at)| at.elapsed().as_millis() < 1000);
            for w in to_minimize {
                let rects = get_window_flight_rects(w.hwnd).or_else(|| {
                    self.state
                        .last_window_rects
                        .get(&w.hwnd)
                        .copied()
                        .map(|r| (r, r))
                });
                if let Some((whole, vis)) = rects {
                    if vis.width() > 40 && vis.height() > 40 {
                        self.state.last_window_rects.insert(w.hwnd, vis);
                    }
                    self.pending_dock_minimizes.retain(|(h, _, _, _, _)| *h != w.hwnd);
                    self.pending_dock_minimizes
                        .push((w.hwnd, slot_idx, whole, vis, Instant::now()));
                }
                set_dwm_transitions_disabled(w.hwnd, true);
                if !minimize_window(w.hwnd) {
                    // Clean up if Windows UIPI declined minimizing an elevated window from a standard-user Dock
                    set_dwm_transitions_disabled(w.hwnd, false);
                    self.pending_dock_minimizes.retain(|(h, _, _, _, _)| *h != w.hwnd);
                }
            }
            self.pending_window_refresh = true;
            self.schedule_delayed_window_refresh(220);
            self.set_high_fps(true);
        } else {
            // App is visible in the background -> bring newest window cleanly to front immediately!
            self.zoom_animator.flush_pending();
            let ordered_live =
                order_visible_windows_newest_first(&live_hwnds, &self.state.window_mru);
            focus_app_windows(&ordered_live);
            self.pending_window_refresh = true;
            self.schedule_delayed_window_refresh(220);
        }
        true
    }

    fn sort_windows_mru(&self, windows: &[TrackedWindow]) -> Vec<TrackedWindow> {
        let mut indexed: Vec<(usize, TrackedWindow)> = windows.iter().cloned().enumerate().collect();
        indexed.sort_by(|(ia, wa), (ib, wb)| {
            let sa = self.state.window_mru.get(&wa.hwnd).copied().unwrap_or(0);
            let sb = self.state.window_mru.get(&wb.hwnd).copied().unwrap_or(0);
            sb.cmp(&sa)
                .then_with(|| wa.is_minimized.cmp(&wb.is_minimized))
                .then_with(|| {
                    if wa.is_minimized {
                        ib.cmp(ia)
                    } else {
                        ia.cmp(ib)
                    }
                })
        });
        indexed.into_iter().map(|(_, w)| w).collect()
    }

    fn on_win_event(&mut self, event: u32, hwnd_val: isize) {
        clear_pending_winevent_coalesce();
        if hwnd_val != 0 {
            if event == EVENT_SYSTEM_FOREGROUND || event == EVENT_SYSTEM_MINIMIZEEND {
                self.state.touch_window_mru(hwnd_val);
            } else if event == EVENT_SYSTEM_MINIMIZESTART {
                self.recent_batch_minimizes
                    .retain(|(_, at)| at.elapsed().as_millis() < 1500);
                if !self.recent_batch_minimizes.iter().any(|(h, _)| *h == hwnd_val) {
                    self.state.touch_window_mru(hwnd_val);
                }
            }
        }
        if event == EVENT_SYSTEM_MINIMIZESTART && hwnd_val != 0 {
            if self.state.config.window_zoom_animation {
                // Exact Muelle event-driven Genie: ONLY runs once Windows confirms real minimize!
                self.pending_dock_minimizes
                    .retain(|(_, _, _, _, at)| at.elapsed().as_millis() < 1000);
                let pending = self
                    .pending_dock_minimizes
                    .iter()
                    .position(|(h, _, _, _, _)| *h == hwnd_val)
                    .map(|idx| self.pending_dock_minimizes.remove(idx));

                let (target_slot, whole_rect, vis_rect) = if let Some((_, sidx, whole, vis, _)) =
                    pending
                {
                    let slot = if !self.state.config.show_minimized_windows {
                        Some(sidx)
                    } else {
                        None
                    };
                    (slot, Some(whole), Some(vis))
                } else {
                    let cached = self.state.last_window_rects.get(&hwnd_val).copied();
                    let app_slot = if !self.state.config.show_minimized_windows {
                        self.state.slots.iter().position(|s| match s {
                            DockSlotItem::PinnedApp { windows, .. }
                            | DockSlotItem::RunningApp { windows, .. } => {
                                windows.iter().any(|w| w.hwnd == hwnd_val)
                            }
                            _ => false,
                        })
                    } else {
                        None
                    };
                    (app_slot, cached, cached)
                };

                if let (Some(whole), Some(vis)) = (whole_rect, vis_rect) {
                    let slot = target_slot.unwrap_or_else(|| {
                        self.state
                            .slots
                            .iter()
                            .position(|s| {
                                matches!(s, DockSlotItem::Separator { is_resize_divider: true })
                            })
                            .unwrap_or(self.state.slots.len().saturating_sub(2))
                    });
                    let (dx, dy) = self.slot_screen_center(slot);
                    let dock_mon = self.state.active_monitor();
                    let win_mon_bounds = self.monitor_bounds_for_rect(vis);
                    let icon_px = (self.state.config.icon_size * self.dpi_scale).round() as i32;
                    set_dwm_transitions_disabled(hwnd_val, true);
                    let _ = self.zoom_animator.start_minimize(
                        hwnd_val,
                        whole,
                        vis,
                        dx,
                        dy,
                        icon_px,
                        win_mon_bounds,
                        dock_mon.bounds,
                        self.state.config.position,
                        Some(self.visual_hwnd),
                        self.state.config.genie_speed_secs,
                    );
                }
            }
        }
        self.pending_window_refresh = true;
        if event != EVENT_OBJECT_LOCATIONCHANGE {
            self.schedule_delayed_window_refresh(220);
        }
        self.set_high_fps(true);
    }

    /// Exact Muelle `calm_windows`: disables Windows' built-in DWM minimize/restore transition
    /// on open app windows while Genie is enabled, so even clicking a window's `-` button
    /// hands off seamlessly to our GPU Composition Genie without Windows' native animation colliding!
    fn sync_calmed_windows(&mut self) {
        if !self.state.config.window_zoom_animation {
            for h in self.calmed_windows.drain(..) {
                set_dwm_transitions_disabled(h, false);
            }
            return;
        }
        let live: Vec<isize> = self.state.windows.iter().map(|w| w.hwnd).collect();
        self.calmed_windows.retain(|h| live.contains(h));
        for &h in &live {
            if !self.calmed_windows.contains(&h) {
                set_dwm_transitions_disabled(h, true);
                self.calmed_windows.push(h);
            }
        }
    }
}

impl Drop for DockApp {
    fn drop(&mut self) {
        for h in self.calmed_windows.drain(..) {
            set_dwm_transitions_disabled(h, false);
        }
        self.appbar_dock.take();
        unsafe {
            let _ = UnregisterHotKey(self.input_hwnd, HOTKEY_TOGGLE_TASKBAR);
            let _ = UnregisterHotKey(self.input_hwnd, HOTKEY_SPOTLIGHT);
            let _ = KillTimer(self.input_hwnd, TIMER_FRAME);
            let _ = KillTimer(self.input_hwnd, TIMER_POLL);
            let _ = KillTimer(self.input_hwnd, TIMER_STARTUP_GUARD);
            if !self.input_hwnd.0.is_null() {
                register_session_notifications(self.input_hwnd, false);
                SetWindowLongPtrW(self.input_hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.input_hwnd);
            }
            if !self.visual_hwnd.0.is_null() {
                SetWindowLongPtrW(self.visual_hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.visual_hwnd);
            }
        }
        if !should_preserve_taskbar_on_exit() {
            restore_windows_taskbar();
        }
    }
}

fn compute_window_badge_count(
    windows: &[crate::platform::window_tracker::TrackedWindow],
    show_minimized_windows: bool,
    show_window_count_badge: bool,
) -> u32 {
    if !show_window_count_badge || windows.is_empty() {
        return 0;
    }
    let total = windows.len() as u32;
    let minimized = windows.iter().filter(|w| w.is_minimized).count() as u32;
    if total >= 2 || (!show_minimized_windows && minimized > 0) {
        total
    } else {
        0
    }
}

fn format_app_tooltip(
    app_name: &str,
    windows: &[crate::platform::window_tracker::TrackedWindow],
    show_minimized_windows: bool,
) -> String {
    let total = windows.len();
    let minimized = windows.iter().filter(|w| w.is_minimized).count();
    if total >= 2 {
        if !show_minimized_windows && minimized > 0 {
            format!("{} ({} cửa sổ · {} thu nhỏ)", app_name, total, minimized)
        } else {
            format!("{} ({} cửa sổ)", app_name, total)
        }
    } else if total == 1 && !show_minimized_windows && minimized == 1 {
        format!("{} (1 thu nhỏ)", app_name)
    } else {
        app_name.to_string()
    }
}

fn build_app_context_menu(
    app_name: &str,
    exe_path: &str,
    args: Option<String>,
    aumid: Option<String>,
    pinned_index: Option<usize>,
    windows: &[crate::platform::window_tracker::TrackedWindow],
) -> Vec<ContextMenuEntry> {
    let mut rows = Vec::new();

    if !windows.is_empty() {
        for w in windows.iter().take(12) {
            let base_title = if w.title.is_empty() {
                app_name.to_string()
            } else {
                w.title.clone()
            };
            let (label, command) = if w.is_minimized {
                (
                    format!("▾ {} (Thu nhỏ)", base_title),
                    UiCommand::RestoreMinimized(w.hwnd),
                )
            } else {
                (base_title, UiCommand::FocusWindow(w.hwnd))
            };
            rows.push(ContextMenuEntry::Item(ContextMenuItem {
                label,
                alt_label: None,
                command,
                alt_command: None,
                checked: w.is_foreground,
                destructive: false,
                alt_destructive: false,
            }));
        }
        let minimized_hwnds: Vec<isize> = windows
            .iter()
            .filter(|w| w.is_minimized)
            .map(|w| w.hwnd)
            .collect();
        if minimized_hwnds.len() >= 2 {
            rows.push(ContextMenuEntry::Item(ContextMenuItem {
                label: format!("Mở lại tất cả ({} cửa sổ thu nhỏ)", minimized_hwnds.len()),
                alt_label: None,
                command: UiCommand::ShowAppWindows(minimized_hwnds),
                alt_command: None,
                checked: false,
                destructive: false,
                alt_destructive: false,
            }));
        }
        rows.push(ContextMenuEntry::Separator);
    }

    rows.push(ContextMenuEntry::Item(ContextMenuItem {
        label: if windows.is_empty() {
            "Mở ứng dụng".into()
        } else {
            "Mở cửa sổ mới".into()
        },
        alt_label: None,
        command: UiCommand::LaunchApp {
            path: exe_path.to_string(),
            args: args.clone(),
            aumid: aumid.clone(),
        },
        alt_command: None,
        checked: false,
        destructive: false,
        alt_destructive: false,
    }));

    if can_launch_as_admin(exe_path) {
        rows.push(ContextMenuEntry::Item(ContextMenuItem {
            label: "Chạy với quyền Administrator".into(),
            alt_label: None,
            command: UiCommand::LaunchAppAsAdmin {
                path: exe_path.to_string(),
                args,
            },
            alt_command: None,
            checked: false,
            destructive: false,
            alt_destructive: false,
        }));
    }

    if let Some(idx) = pinned_index {
        rows.push(ContextMenuEntry::Item(ContextMenuItem {
            label: "Bỏ ghim khỏi Dock".into(),
            alt_label: None,
            command: UiCommand::RemovePinnedApp(idx),
            alt_command: None,
            checked: false,
            destructive: false,
            alt_destructive: false,
        }));
    } else {
        rows.push(ContextMenuEntry::Item(ContextMenuItem {
            label: "Ghim vào Dock".into(),
            alt_label: None,
            command: UiCommand::KeepInDock {
                name: app_name.to_string(),
                path: exe_path.to_string(),
                aumid,
            },
            alt_command: None,
            checked: false,
            destructive: false,
            alt_destructive: false,
        }));
    }

    let lower_path = exe_path.to_ascii_lowercase();
    if !lower_path.starts_with("ms-settings:")
        && !lower_path.starts_with("shell:")
        && Path::new(exe_path).exists()
    {
        rows.push(ContextMenuEntry::Item(ContextMenuItem {
            label: "Mở vị trí tệp".into(),
            alt_label: None,
            command: UiCommand::RevealInExplorer(exe_path.to_string()),
            alt_command: None,
            checked: false,
            destructive: false,
            alt_destructive: false,
        }));
    }

    if !windows.is_empty() {
        let hwnds: Vec<isize> = windows.iter().map(|w| w.hwnd).collect();
        let pids: Vec<u32> = windows.iter().map(|w| w.pid).collect();
        rows.push(ContextMenuEntry::Separator);
        rows.push(ContextMenuEntry::Item(ContextMenuItem {
            label: "Ẩn cửa sổ".into(),
            alt_label: Some("Hiện tất cả cửa sổ".into()),
            command: UiCommand::HideAppWindows(hwnds.clone()),
            alt_command: Some(UiCommand::ShowAppWindows(hwnds.clone())),
            checked: false,
            destructive: false,
            alt_destructive: false,
        }));
        rows.push(ContextMenuEntry::Item(ContextMenuItem {
            label: "Đóng ứng dụng".into(),
            alt_label: Some("Buộc thoát (Force Quit)".into()),
            command: UiCommand::QuitAppWindows(hwnds),
            alt_command: Some(UiCommand::ForceQuitPids(pids)),
            checked: false,
            destructive: false,
            alt_destructive: true,
        }));
    }

    rows
}

fn is_pin_candidate_app(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".exe")
        || lower.ends_with(".lnk")
        || lower.ends_with(".url")
        || lower.ends_with(".bat")
        || lower.ends_with(".cmd")
        || lower.ends_with(".msc")
}

pub fn compute_dock_window_bounds(mon_bounds: &RectI, pos: DockPosition, scale: f32) -> RectI {
    let cross_px = (280.0 * scale).round() as i32;
    match pos {
        DockPosition::Bottom => RectI::new(
            mon_bounds.left,
            (mon_bounds.bottom - cross_px).max(mon_bounds.top),
            mon_bounds.right,
            mon_bounds.bottom,
        ),
        DockPosition::Left => RectI::new(
            mon_bounds.left,
            mon_bounds.top,
            (mon_bounds.left + cross_px).min(mon_bounds.right),
            mon_bounds.bottom,
        ),
        DockPosition::Right => RectI::new(
            (mon_bounds.right - cross_px).max(mon_bounds.left),
            mon_bounds.top,
            mon_bounds.right,
            mon_bounds.bottom,
        ),
    }
}

unsafe extern "system" fn dock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DockApp;
    if !ptr.is_null() {
        let app = &mut *ptr;
        let tc_msg = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
        if tc_msg != 0 && msg == tc_msg {
            if app.state.config.hide_windows_taskbar {
                hide_windows_taskbar();
            }
            app.sync_dock_appbar(true);
            app.scene.refresh_backdrop();
            app.set_high_fps(true);
            return LRESULT(0);
        }
        if msg == WM_APPBAR_DOCK {
            if wparam.0 == ABN_POSCHANGED as usize {
                app.sync_dock_appbar(false);
            }
            return LRESULT(0);
        }
        match msg {
            WM_SETCURSOR => {
                let cursor_id = if app.state.hovered_divider || app.state.resize_drag.is_some() {
                    match app.state.config.position {
                        DockPosition::Bottom => IDC_SIZENS,
                        DockPosition::Left | DockPosition::Right => IDC_SIZEWE,
                    }
                } else {
                    IDC_ARROW
                };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
            WM_TIMER => {
                if wparam.0 == TIMER_FRAME {
                    app.tick_frame();
                } else if wparam.0 == TIMER_POLL {
                    app.tick_poll();
                } else if wparam.0 == TIMER_STARTUP_GUARD {
                    if app.state.config.hide_windows_taskbar {
                        ensure_taskbar_hidden();
                    }
                    if Instant::now() >= app.startup_guard_until {
                        let _ = KillTimer(app.input_hwnd, TIMER_STARTUP_GUARD);
                    }
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                app.on_mouse_move();
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                app.on_mouse_leave();
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                app.on_lbutton_down();
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                app.on_lbutton_up();
                return LRESULT(0);
            }
            WM_CANCELMODE => {
                app.cancel_pointer_interaction();
                return LRESULT(0);
            }
            WM_MBUTTONUP => {
                app.on_mbutton_up();
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                app.on_rbutton_up();
                return LRESULT(0);
            }
            WM_MACDOCK_WINEVENT => {
                app.on_win_event(wparam.0 as u32, lparam.0);
                return LRESULT(0);
            }
            WM_MACDOCK_OLE_DRAG => {
                app.process_external_drag_events();
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_DROPFILES => {
                // UIPI-compatible DragAcceptFiles drop handler when MacDock runs elevated (Admin)
                use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};
                let hdrop = HDROP(wparam.0 as *mut _);
                let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                let mut paths = Vec::new();
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, None);
                    if len > 0 {
                        let mut buf = vec![0u16; (len + 1) as usize];
                        let written = DragQueryFileW(hdrop, i, Some(&mut buf));
                        if written > 0 {
                            paths.push(String::from_utf16_lossy(&buf[..written as usize]));
                        }
                    }
                }
                DragFinish(hdrop);
                if !paths.is_empty() {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    app.handle_external_drop(paths, pt.x, pt.y);
                    app.state.external_drag = None;
                    app.set_high_fps(true);
                }
                return LRESULT(0);
            }
            WM_MACDOCK_COMMAND => {
                app.process_commands();
                return LRESULT(0);
            }
            WM_HOTKEY => {
                if wparam.0 as i32 == HOTKEY_TOGGLE_TASKBAR {
                    let hidden = toggle_windows_taskbar();
                    app.state.config.hide_windows_taskbar = hidden;
                    app.sync_dock_appbar(true);
                    return LRESULT(0);
                } else if wparam.0 as i32 == HOTKEY_SPOTLIGHT {
                    if !is_any_fullscreen_game_foreground(&app.state.monitors) {
                        app.toggle_spotlight();
                    }
                    return LRESULT(0);
                }
            }
            WM_DISPLAYCHANGE => {
                app.state.refresh_monitors();
                app.relocate_dock_window();
                return LRESULT(0);
            }
            WM_SETTINGCHANGE => {
                if wparam.0 == SPI_SETWORKAREA.0 as usize && !app.in_appbar_sync {
                    if let Some(bar) = app.appbar_dock.as_ref() {
                        if !bar.is_live_work_area_valid() {
                            app.pending_appbar_verify_at =
                                Some(Instant::now() + Duration::from_millis(120));
                        }
                    }
                }
                app.state.refresh_theme();
                app.scene.refresh_backdrop();
                app.set_high_fps(true);
                return LRESULT(0);
            }
            WM_DWMCOMPOSITIONCHANGED | WM_POWERBROADCAST => {
                app.scene.refresh_backdrop();
                app.set_high_fps(true);
                return LRESULT(0);
            }
            WM_WTSSESSION_CHANGE => {
                if matches!(
                    wparam.0,
                    WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT
                ) {
                    app.scene.refresh_backdrop();
                    app.set_high_fps(true);
                }
                return LRESULT(0);
            }
            WM_QUERYENDSESSION => {
                // Keep Windows Taskbar auto-hidden across reboot/shutdown when MacDock auto-starts
                // so the native taskbar does not flash on next logon. Do NOT quit here because
                // the user may still cancel Windows shutdown.
                let preserve = should_preserve_taskbar_during_session_end(
                    app.state.config.hide_windows_taskbar,
                    app.state.config.launch_at_startup || is_launch_at_startup_fast(),
                );
                set_preserve_taskbar_on_exit(preserve);
                return LRESULT(1);
            }
            WM_ENDSESSION => {
                if wparam.0 == 0 {
                    // Shutdown/restart was cancelled — resume normal safety behavior.
                    set_preserve_taskbar_on_exit(false);
                    return LRESULT(0);
                }
                let preserve = should_preserve_taskbar_during_session_end(
                    app.state.config.hide_windows_taskbar,
                    app.state.config.launch_at_startup || is_launch_at_startup_fast(),
                );
                set_preserve_taskbar_on_exit(preserve);
                if !preserve {
                    restore_windows_taskbar();
                }
                PostQuitMessage(0);
                return LRESULT(0);
            }
            WM_CLOSE => {
                set_preserve_taskbar_on_exit(false);
                restore_windows_taskbar();
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Preserves Windows `.lnk` and `.url` shortcuts intact (exact Windows Taskbar behavior: keeps
/// launcher arguments, `Start in`, UAC `Run as administrator` flags, and Steam/Epic/Riot protocols).
/// For Desktop shortcuts, prefers a permanent Start Menu / Taskbar-pinned copy or persists a copy in
/// `%APPDATA%\MacDock\Pinned\` so cleaning up the Desktop never breaks pinned Dock icons!
fn resolve_pin_candidate(raw_path: String) -> (String, String) {
    let fallback_name = friendly_app_name(&raw_path, "App");
    let lower = raw_path.to_ascii_lowercase();
    if lower.ends_with(".lnk") || lower.ends_with(".url") {
        let preserved = crate::platform::preserve_desktop_shortcut(&fallback_name, &raw_path);
        return (fallback_name, preserved);
    }
    (fallback_name, raw_path)
}
