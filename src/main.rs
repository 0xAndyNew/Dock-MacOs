#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use macdock::config::persistence::load_config;
use macdock::config::{AutoHideMode, DockPosition};
use macdock::platform::taskbar::{set_taskbar_autohide_mode, TaskbarSafetyGuard};
use macdock::platform::to_wide;
use macdock::ui::dock_window::DockApp;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

struct HighResTimerGuard;
impl HighResTimerGuard {
    fn enable() -> Self {
        unsafe {
            timeBeginPeriod(1);
        }
        Self
    }
}
impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
        }
    }
}

fn main() {
    let _hi_res_timer = HighResTimerGuard::enable();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // 1. Enable crisp Per-Monitor V2 DPI scaling & boost process priority so MacDock beats heavy
    //    startup apps (OneDrive/Chrome/Edge) to the desktop right after Windows logon!
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
    }

    // 2. Prevent running duplicate instances (even across Standard User <-> Administrator elevation!)
    let mutex_name = to_wide("Local\\MacDockRustSingleInstance");
    let _single_instance = unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())).ok();
        let err = GetLastError();
        if err == ERROR_ALREADY_EXISTS || err == ERROR_ACCESS_DENIED {
            tracing::warn!("MacDock is already running (err={:?}).", err);
            return;
        }
        handle
    };

    // 3. Initialize OLE STA (required for BOTH RegisterDragDrop and COM/WinRT!) & DispatcherQueue
    let _dispatcher_queue = unsafe {
        let _ = OleInitialize(None);
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })
        .ok()
    };

    // 3b. During cold Windows logon (0-delay Task Scheduler), wait briefly until Explorer's
    //     desktop shell (`Shell_TrayWnd`) exists so DWM `HostBackdropBrush` binds cleanly to the
    //     live user desktop (0ms overhead on normal launches when Explorer is already running!).
    wait_for_desktop_shell_ready();

    let config = load_config();
    tracing::info!(
        "Starting MacDock (icon_size={}, auto_hide={:?}, multi_monitor={:?}, menu_bar={})",
        config.icon_size,
        config.auto_hide,
        config.multi_monitor,
        config.show_menu_bar
    );

    // 4. Install 4-layer Taskbar Safety Guard (RAII Drop + Panic Hook + Ctrl-C + Hotkey Ctrl+Shift+Alt+T).
    //    When pinned at Bottom with work-area reservation, keep ABS_AUTOHIDE off while ghosting
    //    Shell_TrayWnd so Electron/Chromium apps never render Windows 11's 2px white auto-hide seam.
    let use_taskbar_autohide = !(config.auto_hide == AutoHideMode::Never
        && config.reserve_dock_work_area
        && config.position == DockPosition::Bottom);
    set_taskbar_autohide_mode(use_taskbar_autohide);
    let _taskbar_guard = TaskbarSafetyGuard::install(config.hide_windows_taskbar);

    let _app = match DockApp::create(config) {
        Ok(app) => app,
        Err(err) => {
            tracing::error!("Failed to create MacDock application: {:?}", err);
            unsafe {
                OleUninitialize();
            }
            return;
        }
    };

    // 5. Standard Win32 event loop
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        OleUninitialize();
    }
}

fn wait_for_desktop_shell_ready() {
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

    let tray_cls = to_wide("Shell_TrayWnd");
    let already_ready = unsafe {
        FindWindowW(PCWSTR(tray_cls.as_ptr()), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false)
    };
    if already_ready {
        return;
    }

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(60));
        let ready = unsafe {
            FindWindowW(PCWSTR(tray_cls.as_ptr()), PCWSTR::null())
                .map(|h| !h.0.is_null())
                .unwrap_or(false)
        };
        if ready {
            // Brief settle for DWM desktop transition after Shell_TrayWnd appears
            std::thread::sleep(Duration::from_millis(350));
            return;
        }
    }
}
