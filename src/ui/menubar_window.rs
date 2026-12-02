use crate::platform::monitors::MonitorInfo;
use crate::platform::system_info::SystemStatus;
use crate::platform::taskbar::{AppBarEdge, AppBarReservation};
use crate::platform::{send_key_chord, to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::menubar_renderer::{MenuBarAction, MenuBarHitItem, MenuBarRenderer};
use crate::render::{CompositionSurface, GpuContext};
use crate::ui::{UiCommand, WM_MACDOCK_COMMAND};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_A, VK_LWIN, VK_N, VK_S, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA, HWND_TOPMOST,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const MENUBAR_HEIGHT_DIPS: f32 = 28.0;
const WM_APPBAR_CALLBACK: u32 = 0x8000 + 200;

struct SingleMenuBar {
    hwnd: HWND,
    owner_hwnd: HWND,
    monitor: MonitorInfo,
    surface: Option<CompositionSurface>,
    appbar: Option<AppBarReservation>,
    hits: Vec<MenuBarHitItem>,
    hovered: Option<MenuBarAction>,
    tracking_leave: bool,
    w_dips: f32,
    h_dips: f32,
    dpi_scale: f32,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    needs_redraw: bool,
}

impl SingleMenuBar {
    fn new(
        gpu: &GpuContext,
        owner_hwnd: HWND,
        monitor: MonitorInfo,
        dark: bool,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let cls = to_wide("MacDockTopMenuBarClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(menubar_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let scale = monitor.scale_factor();
            let h_px = (MENUBAR_HEIGHT_DIPS * scale).round() as i32;
            let w_px = monitor.bounds.width().max(320);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                monitor.bounds.left,
                monitor.bounds.top,
                w_px,
                h_px,
                None,
                None,
                hinst,
                None,
            )?;

            apply_acrylic_blur(hwnd, macos_glass_tint(dark, 0.58), false);

            // Reserve top 28px of monitor work area so maximized windows sit cleanly underneath!
            let mut appbar = AppBarReservation::new(hwnd, WM_APPBAR_CALLBACK);
            let desired = RectI::new(
                monitor.bounds.left,
                monitor.bounds.top,
                monitor.bounds.right,
                monitor.bounds.top + h_px,
            );
            let assigned = appbar.set_position(AppBarEdge::Top, desired);

            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                assigned.left,
                assigned.top,
                assigned.width().max(1),
                assigned.height().max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );

            let surface = CompositionSurface::new(
                gpu,
                hwnd,
                assigned.width().max(1) as u32,
                assigned.height().max(1) as u32,
                monitor.dpi as f32,
            )
            .ok();

            let mut bar = Box::new(Self {
                hwnd,
                owner_hwnd,
                monitor,
                surface,
                appbar: Some(appbar),
                hits: Vec::new(),
                hovered: None,
                tracking_leave: false,
                w_dips: assigned.width() as f32 / scale,
                h_dips: assigned.height() as f32 / scale,
                dpi_scale: scale,
                cmd_queue,
                needs_redraw: true,
            });
            let ptr = &mut *bar as *mut SingleMenuBar as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(bar)
        }
    }

    fn emit(&self, cmd: UiCommand) {
        if let Ok(mut q) = self.cmd_queue.lock() {
            q.push(cmd);
        }
        unsafe {
            let _ = PostMessageW(self.owner_hwnd, WM_MACDOCK_COMMAND, WPARAM(0), LPARAM(0));
        }
    }

    fn on_mouse_move(&mut self, x_px: i32, y_px: i32) {
        if !self.tracking_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking_leave = true;
        }
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let new_hover = self
            .hits
            .iter()
            .find(|h| x >= h.rect.left && x <= h.rect.right && y >= h.rect.top && y <= h.rect.bottom)
            .map(|h| h.action);
        if new_hover != self.hovered {
            self.hovered = new_hover;
            self.needs_redraw = true;
        }
    }

    fn on_mouse_leave(&mut self) {
        self.tracking_leave = false;
        if self.hovered.is_some() {
            self.hovered = None;
            self.needs_redraw = true;
        }
    }

    fn on_click(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let hit = self
            .hits
            .iter()
            .find(|h| x >= h.rect.left && x <= h.rect.right && y >= h.rect.top && y <= h.rect.bottom)
            .cloned();
        let Some(item) = hit else { return };

        let anchor_x = self.monitor.bounds.left + (item.rect.left * self.dpi_scale) as i32;
        let anchor_y = self.monitor.bounds.top + (self.h_dips * self.dpi_scale) as i32;

        match item.action {
            MenuBarAction::SearchSpotlight => send_key_chord(&[VK_LWIN, VK_S]),
            MenuBarAction::ClockNotification => send_key_chord(&[VK_LWIN, VK_N]),
            MenuBarAction::WifiStatus => send_key_chord(&[VK_LWIN, VK_A]),
            MenuBarAction::InputLanguage => send_key_chord(&[VK_LWIN, VK_SPACE]),
            MenuBarAction::ControlCenter | MenuBarAction::VolumeControl => {
                let right_x = self.monitor.bounds.left + (item.rect.right * self.dpi_scale) as i32;
                self.emit(UiCommand::OpenControlCenter {
                    screen_x: right_x,
                    screen_y: anchor_y,
                });
            }
            other => {
                self.emit(UiCommand::OpenMenuBarDropdown {
                    action: other,
                    screen_x: anchor_x,
                    screen_y: anchor_y,
                });
            }
        }
    }
}

impl Drop for SingleMenuBar {
    fn drop(&mut self) {
        self.appbar.take();
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Manages one macOS Top Menu Bar across every attached display.
pub struct MenuBarManager {
    gpu: Rc<GpuContext>,
    renderer: MenuBarRenderer,
    owner_hwnd: HWND,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    bars: Vec<Box<SingleMenuBar>>,
    visible: bool,
    last_dark: bool,
}

impl MenuBarManager {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Self> {
        let renderer = MenuBarRenderer::new(&gpu)?;
        Ok(Self {
            gpu,
            renderer,
            owner_hwnd,
            cmd_queue,
            bars: Vec::new(),
            visible: false,
            last_dark: true,
        })
    }

    pub fn sync_monitors(&mut self, monitors: &[MonitorInfo], show: bool, dark: bool) {
        self.bars.clear();
        self.visible = show;
        self.last_dark = dark;
        if !show {
            return;
        }
        for mon in monitors {
            if let Ok(bar) = SingleMenuBar::new(
                &self.gpu,
                self.owner_hwnd,
                mon.clone(),
                dark,
                self.cmd_queue.clone(),
            ) {
                self.bars.push(bar);
            }
        }
    }

    pub fn set_visible(&mut self, monitors: &[MonitorInfo], show: bool, dark: bool) {
        if show != self.visible || (show && self.bars.len() != monitors.len()) {
            self.sync_monitors(monitors, show, dark);
        } else if !show {
            for bar in &self.bars {
                unsafe {
                    let _ = ShowWindow(bar.hwnd, SW_HIDE);
                }
            }
        }
    }

    pub fn render_all(
        &mut self,
        active_monitor_handle: isize,
        active_app_name: &str,
        status: &SystemStatus,
        dark: bool,
        clock_24h: bool,
        clock_seconds: bool,
        force: bool,
    ) {
        if !self.visible {
            return;
        }
        let theme_changed = dark != self.last_dark;
        self.last_dark = dark;

        let bar_count = self.bars.len();
        for bar in &mut self.bars {
            if theme_changed {
                apply_acrylic_blur(bar.hwnd, macos_glass_tint(dark, 0.58), false);
            }
            if !force && !theme_changed && !bar.needs_redraw {
                continue;
            }
            bar.needs_redraw = false;
            let is_active = bar.monitor.handle == active_monitor_handle || bar_count == 1;
            if let Some(surf) = &mut bar.surface {
                bar.hits = self.renderer.render(
                    surf,
                    bar.w_dips,
                    bar.h_dips,
                    dark,
                    is_active,
                    active_app_name,
                    status,
                    clock_24h,
                    clock_seconds,
                    bar.hovered,
                );
                surf.present(false);
            }
        }
    }
}

unsafe extern "system" fn menubar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SingleMenuBar;
    if !ptr.is_null() {
        let bar = &mut *ptr;
        match msg {
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                bar.on_mouse_move(x, y);
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                bar.on_mouse_leave();
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                bar.on_click(x, y);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
