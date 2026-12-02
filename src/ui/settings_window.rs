use crate::config::{AutoHideMode, DockConfig, DockPosition, GlassMaterial, MultiMonitorMode, ThemeMode};
use crate::platform::{to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::{rgba, CompositionSurface, GpuContext};
use crate::ui::{UiCommand, WM_MACDOCK_COMMAND};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWLP_USERDATA, HTCAPTION, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WNDCLASSW,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingCtrl {
    CloseBtn,
    IconSizeSlider,
    MagToggle,
    MagScaleSlider,
    GenieSpeedSlider,
    PosBottom,
    PosLeft,
    PosRight,
    HideIntelligent,
    HideAlways,
    HideNever,
    MultiFollow,
    MultiPrimary,
    ThemeAuto,
    ThemeDark,
    ThemeLight,
    MatLiquid,
    MatStandard,
    MatFrosted,
    MatClear,
    HideTaskbarToggle,
    ReserveWorkAreaToggle,
    SquircleToggle,
    ZoomAnimToggle,
    MinimizeIntoAppToggle,
    WindowCountBadgeToggle,
    SystemTrayToggle,
    BounceToggle,
    StartupToggle,
}

/// Authentic macOS System Settings window ("Desktop & Dock") with real-time live sliders and switches.
pub struct SettingsWindow {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    title_fmt: IDWriteTextFormat,
    label_fmt: IDWriteTextFormat,
    pill_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    cfg: DockConfig,
    dark: bool,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
    dragging_slider: Option<SettingCtrl>,
    hits: Vec<(SettingCtrl, D2D_RECT_F)>,
    icon_slider_rect: D2D_RECT_F,
    mag_slider_rect: D2D_RECT_F,
    genie_slider_rect: D2D_RECT_F,
}

impl SettingsWindow {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 16.0)?;
        let label_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 13.0)?;
        let pill_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        unsafe {
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = pill_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = pill_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        let cls = to_wide("MacDockSettingsWindowClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("Desktop & Dock Settings").as_ptr()),
                WS_POPUP,
                100,
                100,
                10,
                10,
                None,
                None,
                hinst,
                None,
            )?;

            let mut win = Box::new(Self {
                hwnd,
                owner_hwnd,
                gpu,
                surface: None,
                title_fmt,
                label_fmt,
                pill_fmt,
                cmd_queue,
                cfg: DockConfig::default(),
                dark: true,
                dpi_scale: 1.0,
                w_dips: 520.0,
                h_dips: 710.0,
                visible: false,
                dragging_slider: None,
                hits: Vec::new(),
                icon_slider_rect: D2D_RECT_F::default(),
                mag_slider_rect: D2D_RECT_F::default(),
                genie_slider_rect: D2D_RECT_F::default(),
            });
            let ptr = &mut *win as *mut SettingsWindow as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(win)
        }
    }

    pub fn show(&mut self, cfg: DockConfig, dark: bool, monitor_bounds: RectI, dpi: u32) {
        self.cfg = cfg;
        self.dark = dark;
        self.dpi_scale = (dpi as f32 / 96.0).max(1.0);
        let w_px = (self.w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (self.h_dips * self.dpi_scale).ceil() as i32;
        let x = monitor_bounds.left + (monitor_bounds.width() - w_px) / 2;
        let y = monitor_bounds.top + (monitor_bounds.height() - h_px) / 2;

        unsafe {
            apply_acrylic_blur(self.hwnd, macos_glass_tint(dark, 0.80), true);
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w_px, h_px, SWP_SHOWWINDOW);
            if let Some(surf) = &mut self.surface {
                let _ = surf.resize(w_px as u32, h_px as u32, dpi as f32);
            } else {
                self.surface =
                    CompositionSurface::new(&self.gpu, self.hwnd, w_px as u32, h_px as u32, dpi as f32)
                        .ok();
            }
            self.visible = true;
            self.render();
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.dragging_slider = None;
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

    fn render(&mut self) {
        let Some(surf) = &mut self.surface else { return };
        self.hits.clear();

        let dc = surf.d2d_context.clone();
        let bg = if self.dark {
            rgba(0.12, 0.12, 0.15, 0.90)
        } else {
            rgba(0.95, 0.95, 0.98, 0.94)
        };
        let card_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.06)
        } else {
            rgba(0.0, 0.0, 0.0, 0.04)
        };
        let border = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.16)
        } else {
            rgba(0.0, 0.0, 0.0, 0.12)
        };
        let fg = if self.dark {
            rgba(0.96, 0.96, 0.98, 0.96)
        } else {
            rgba(0.09, 0.09, 0.12, 0.96)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.95);
        let green = rgba(0.20, 0.78, 0.35, 0.96);

        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            let outer = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 0.5, top: 0.5, right: self.w_dips - 0.5, bottom: self.h_dips - 0.5 },
                radiusX: 14.0,
                radiusY: 14.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
                dc.FillRoundedRectangle(&outer, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawRoundedRectangle(&outer, &b, 1.0, None);
            }

            // macOS traffic-light Close button (top-left red circle)
            let close_r = D2D_RECT_F { left: 14.0, top: 14.0, right: 30.0, bottom: 30.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(1.0, 0.37, 0.34, 0.96), None) {
                dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: 22.0, y: 22.0 }, radiusX: 6.5, radiusY: 6.5 }, &b);
            }
            self.hits.push((SettingCtrl::CloseBtn, close_r));

            // Title bar
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let tw = to_wide("Desktop & Dock Settings");
                dc.DrawText(
                    &tw[..tw.len().saturating_sub(1)],
                    &self.title_fmt,
                    &D2D_RECT_F { left: 40.0, top: 6.0, right: self.w_dips - 40.0, bottom: 40.0 },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }

            let mut y = 48.0_f32;
            let row_h = 36.0_f32;
            let x_l = 20.0_f32;
            let x_r = self.w_dips - 20.0;

            let draw_row_bg = |y: f32| {
                let r = D2D_RECT_F { left: x_l, top: y, right: x_r, bottom: y + row_h - 4.0 };
                if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 8.0, radiusY: 8.0 }, &b);
                }
                r
            };

            let draw_label_right = |r: D2D_RECT_F, txt: &str, right_limit: f32| {
                if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                    let w = to_wide(txt);
                    dc.DrawText(
                        &w[..w.len().saturating_sub(1)],
                        &self.label_fmt,
                        &D2D_RECT_F { left: r.left + 12.0, top: r.top, right: right_limit, bottom: r.bottom },
                        &fb,
                        Default::default(),
                        Default::default(),
                    );
                }
            };
            let draw_label = |r: D2D_RECT_F, txt: &str| {
                draw_label_right(r, txt, r.right - 258.0);
            };
            let draw_toggle_label = |r: D2D_RECT_F, txt: &str| {
                draw_label_right(r, txt, r.right - 68.0);
            };

            // 1. Icon Size Slider
            let r = draw_row_bg(y);
            draw_label(r, &format!("Dock Icon Size ({:.0} px)", self.cfg.icon_size));
            let s_rect = D2D_RECT_F { left: r.right - 200.0, top: r.top + 10.0, right: r.right - 14.0, bottom: r.bottom - 10.0 };
            self.icon_slider_rect = s_rect;
            draw_slider(&dc, s_rect, (self.cfg.icon_size - 32.0) / (96.0 - 32.0), accent);
            self.hits.push((SettingCtrl::IconSizeSlider, s_rect));
            y += row_h;

            // 2. Magnification Toggle
            let r = draw_row_bg(y);
            draw_toggle_label(r, "Magnification (Parabolic)");
            let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
            draw_switch(&dc, sw, self.cfg.magnification, green);
            self.hits.push((SettingCtrl::MagToggle, sw));
            y += row_h;

            // 3. Magnification Scale Slider
            let r = draw_row_bg(y);
            draw_label(r, &format!("Magnification Scale ({:.2}x)", self.cfg.magnification_scale));
            let m_rect = D2D_RECT_F { left: r.right - 200.0, top: r.top + 10.0, right: r.right - 14.0, bottom: r.bottom - 10.0 };
            self.mag_slider_rect = m_rect;
            draw_slider(&dc, m_rect, (self.cfg.magnification_scale - 1.0) / 1.4, accent);
            self.hits.push((SettingCtrl::MagScaleSlider, m_rect));
            y += row_h;

            // 4. Position on Screen
            let r = draw_row_bg(y);
            draw_label(r, "Position on Screen");
            draw_segmented(
                &dc,
                &self.pill_fmt,
                &mut self.hits,
                r,
                &[
                    (SettingCtrl::PosBottom, "Bottom", self.cfg.position == DockPosition::Bottom),
                    (SettingCtrl::PosLeft, "Left", self.cfg.position == DockPosition::Left),
                    (SettingCtrl::PosRight, "Right", self.cfg.position == DockPosition::Right),
                ],
                accent,
                fg,
            );
            y += row_h;

            // 5. Dock Display (Pin / Auto-Hide — moved from Control Center into Settings)
            let r = draw_row_bg(y);
            draw_label(r, "Dock Display (Ghim / Tự ẩn)");
            draw_segmented(
                &dc,
                &self.pill_fmt,
                &mut self.hits,
                r,
                &[
                    (SettingCtrl::HideNever, "Ghim cố định", self.cfg.auto_hide == AutoHideMode::Never),
                    (SettingCtrl::HideIntelligent, "Tự ẩn Smart", self.cfg.auto_hide == AutoHideMode::Intelligent),
                    (SettingCtrl::HideAlways, "Ẩn macOS", self.cfg.auto_hide == AutoHideMode::Always),
                ],
                accent,
                fg,
            );
            y += row_h;

            // 6. Multi-Monitor
            let r = draw_row_bg(y);
            draw_label(r, "Multi-Monitor");
            draw_segmented(
                &dc,
                &self.pill_fmt,
                &mut self.hits,
                r,
                &[
                    (SettingCtrl::MultiFollow, "Follow Mouse", self.cfg.multi_monitor == MultiMonitorMode::FollowMouse),
                    (SettingCtrl::MultiPrimary, "Primary", self.cfg.multi_monitor == MultiMonitorMode::PrimaryOnly),
                ],
                accent,
                fg,
            );
            y += row_h;

            // 7. Theme
            let r = draw_row_bg(y);
            draw_label(r, "Appearance Theme");
            draw_segmented(
                &dc,
                &self.pill_fmt,
                &mut self.hits,
                r,
                &[
                    (SettingCtrl::ThemeAuto, "Auto", self.cfg.theme == ThemeMode::Auto),
                    (SettingCtrl::ThemeDark, "Dark", self.cfg.theme == ThemeMode::Dark),
                    (SettingCtrl::ThemeLight, "Light", self.cfg.theme == ThemeMode::Light),
                ],
                accent,
                fg,
            );
            y += row_h;

            // 7b. Muelle Glass Material
            let r = draw_row_bg(y);
            draw_label(r, "Glass Material");
            draw_segmented(
                &dc,
                &self.pill_fmt,
                &mut self.hits,
                r,
                &[
                    (SettingCtrl::MatLiquid, "Liquid", self.cfg.glass_material == GlassMaterial::LiquidGlass),
                    (SettingCtrl::MatStandard, "Classic", self.cfg.glass_material == GlassMaterial::Standard),
                    (SettingCtrl::MatFrosted, "Frosted", self.cfg.glass_material == GlassMaterial::Frosted),
                    (SettingCtrl::MatClear, "Clear", self.cfg.glass_material == GlassMaterial::Clear),
                ],
                accent,
                fg,
            );
            y += row_h;

            // 7c. Genie Minimize/Restore Speed Slider
            let r = draw_row_bg(y);
            draw_label(r, &format!("Genie Speed ({:.2}s)", self.cfg.genie_speed_secs));
            self.genie_slider_rect = D2D_RECT_F {
                left: r.right - 220.0,
                top: r.top + 8.0,
                right: r.right - 16.0,
                bottom: r.bottom - 8.0,
            };
            draw_slider(
                &dc,
                self.genie_slider_rect,
                (self.cfg.genie_speed_secs - 0.15) / 0.65,
                green,
            );
            self.hits
                .push((SettingCtrl::GenieSpeedSlider, self.genie_slider_rect));
            y += row_h;

            // 8..16 Boolean Toggles
            let toggles = [
                (SettingCtrl::MinimizeIntoAppToggle, "Thu nhỏ cửa sổ vào icon ứng dụng", !self.cfg.show_minimized_windows),
                (SettingCtrl::WindowCountBadgeToggle, "Báo số cửa sổ trên icon Dock", self.cfg.show_window_count_badge),
                (SettingCtrl::SystemTrayToggle, "Hiện khay ứng dụng chạy nền (^ Tray)", self.cfg.show_system_tray),
                (SettingCtrl::HideTaskbarToggle, "Ẩn Windows Taskbar (Win Taskbar)", self.cfg.hide_windows_taskbar),
                (SettingCtrl::ZoomAnimToggle, "Genie Minimize/Restore Animation", self.cfg.window_zoom_animation),
                (SettingCtrl::SquircleToggle, "Wrap Icons in Squircle Frame", self.cfg.macos_squircle_icons),
                (SettingCtrl::ReserveWorkAreaToggle, "Reserve Screen Space When Pinned", self.cfg.reserve_dock_work_area),
                (SettingCtrl::BounceToggle, "Animate Opening Apps (Bounce)", self.cfg.animate_opening_apps),
                (SettingCtrl::StartupToggle, "Launch MacDock at Startup", self.cfg.launch_at_startup),
            ];
            for (ctrl, label, val) in toggles {
                let r = draw_row_bg(y);
                draw_toggle_label(r, label);
                let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
                draw_switch(&dc, sw, val, green);
                self.hits.push((ctrl, sw));
                y += row_h;
            }

            let _ = dc.EndDraw(None, None);
        }
        surf.present(false);
    }

    fn apply_slider(&mut self, ctrl: SettingCtrl, x_dips: f32) {
        match ctrl {
            SettingCtrl::IconSizeSlider => {
                let t = ((x_dips - self.icon_slider_rect.left)
                    / (self.icon_slider_rect.right - self.icon_slider_rect.left).max(1.0))
                .clamp(0.0, 1.0);
                let sz = (32.0 + t * 64.0).round();
                self.cfg.icon_size = sz;
                self.emit(UiCommand::SetIconSize(sz));
                self.render();
            }
            SettingCtrl::MagScaleSlider => {
                let t = ((x_dips - self.mag_slider_rect.left)
                    / (self.mag_slider_rect.right - self.mag_slider_rect.left).max(1.0))
                .clamp(0.0, 1.0);
                let sc = ((1.0 + t * 1.4) * 20.0).round() / 20.0;
                self.cfg.magnification_scale = sc;
                self.emit(UiCommand::SetMagnificationScale(sc));
                self.render();
            }
            SettingCtrl::GenieSpeedSlider => {
                let t = ((x_dips - self.genie_slider_rect.left)
                    / (self.genie_slider_rect.right - self.genie_slider_rect.left).max(1.0))
                .clamp(0.0, 1.0);
                let secs = ((0.15 + t * 0.65) * 50.0).round() / 50.0;
                self.cfg.genie_speed_secs = secs;
                self.emit(UiCommand::SetGenieSpeed(secs));
                self.render();
            }
            _ => {}
        }
    }

    fn on_mouse_down(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;

        for (ctrl, r) in self.hits.clone() {
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                match ctrl {
                    SettingCtrl::CloseBtn => {
                        self.hide();
                        return;
                    }
                    SettingCtrl::IconSizeSlider
                    | SettingCtrl::MagScaleSlider
                    | SettingCtrl::GenieSpeedSlider => {
                        self.dragging_slider = Some(ctrl);
                        self.apply_slider(ctrl, x);
                        return;
                    }
                    SettingCtrl::MagToggle => {
                        self.cfg.magnification = !self.cfg.magnification;
                        self.emit(UiCommand::ToggleMagnification);
                    }
                    SettingCtrl::PosBottom => {
                        self.cfg.position = DockPosition::Bottom;
                        self.emit(UiCommand::SetPosition(DockPosition::Bottom));
                    }
                    SettingCtrl::PosLeft => {
                        self.cfg.position = DockPosition::Left;
                        self.emit(UiCommand::SetPosition(DockPosition::Left));
                    }
                    SettingCtrl::PosRight => {
                        self.cfg.position = DockPosition::Right;
                        self.emit(UiCommand::SetPosition(DockPosition::Right));
                    }
                    SettingCtrl::HideIntelligent => {
                        self.cfg.auto_hide = AutoHideMode::Intelligent;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::Intelligent));
                    }
                    SettingCtrl::HideAlways => {
                        self.cfg.auto_hide = AutoHideMode::Always;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::Always));
                    }
                    SettingCtrl::HideNever => {
                        self.cfg.auto_hide = AutoHideMode::Never;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::Never));
                    }
                    SettingCtrl::MultiFollow => {
                        self.cfg.multi_monitor = MultiMonitorMode::FollowMouse;
                        self.emit(UiCommand::SetMultiMonitor(MultiMonitorMode::FollowMouse));
                    }
                    SettingCtrl::MultiPrimary => {
                        self.cfg.multi_monitor = MultiMonitorMode::PrimaryOnly;
                        self.emit(UiCommand::SetMultiMonitor(MultiMonitorMode::PrimaryOnly));
                    }
                    SettingCtrl::ThemeAuto => {
                        self.cfg.theme = ThemeMode::Auto;
                        self.emit(UiCommand::SetTheme(ThemeMode::Auto));
                    }
                    SettingCtrl::ThemeDark => {
                        self.cfg.theme = ThemeMode::Dark;
                        self.dark = true;
                        self.emit(UiCommand::SetTheme(ThemeMode::Dark));
                    }
                    SettingCtrl::ThemeLight => {
                        self.cfg.theme = ThemeMode::Light;
                        self.dark = false;
                        self.emit(UiCommand::SetTheme(ThemeMode::Light));
                    }
                    SettingCtrl::MatLiquid => {
                        self.cfg.glass_material = GlassMaterial::LiquidGlass;
                        self.emit(UiCommand::SetGlassMaterial(GlassMaterial::LiquidGlass));
                    }
                    SettingCtrl::MatStandard => {
                        self.cfg.glass_material = GlassMaterial::Standard;
                        self.emit(UiCommand::SetGlassMaterial(GlassMaterial::Standard));
                    }
                    SettingCtrl::MatFrosted => {
                        self.cfg.glass_material = GlassMaterial::Frosted;
                        self.emit(UiCommand::SetGlassMaterial(GlassMaterial::Frosted));
                    }
                    SettingCtrl::MatClear => {
                        self.cfg.glass_material = GlassMaterial::Clear;
                        self.emit(UiCommand::SetGlassMaterial(GlassMaterial::Clear));
                    }
                    SettingCtrl::HideTaskbarToggle => {
                        self.cfg.hide_windows_taskbar = !self.cfg.hide_windows_taskbar;
                        self.emit(UiCommand::ToggleHideTaskbar);
                    }
                    SettingCtrl::ReserveWorkAreaToggle => {
                        self.cfg.reserve_dock_work_area = !self.cfg.reserve_dock_work_area;
                        self.emit(UiCommand::ToggleReserveWorkArea);
                    }
                    SettingCtrl::SquircleToggle => {
                        self.cfg.macos_squircle_icons = !self.cfg.macos_squircle_icons;
                        self.emit(UiCommand::ToggleSquircleIcons);
                    }
                    SettingCtrl::ZoomAnimToggle => {
                        self.cfg.window_zoom_animation = !self.cfg.window_zoom_animation;
                        self.emit(UiCommand::ToggleWindowZoom);
                    }
                    SettingCtrl::MinimizeIntoAppToggle => {
                        self.cfg.show_minimized_windows = !self.cfg.show_minimized_windows;
                        self.emit(UiCommand::ToggleMinimizedWindows);
                    }
                    SettingCtrl::WindowCountBadgeToggle => {
                        self.cfg.show_window_count_badge = !self.cfg.show_window_count_badge;
                        self.emit(UiCommand::ToggleWindowCountBadge);
                    }
                    SettingCtrl::SystemTrayToggle => {
                        self.cfg.show_system_tray = !self.cfg.show_system_tray;
                        self.emit(UiCommand::ToggleSystemTray);
                    }
                    SettingCtrl::BounceToggle => {
                        self.cfg.animate_opening_apps = !self.cfg.animate_opening_apps;
                        self.emit(UiCommand::ToggleBounceAnimation);
                    }
                    SettingCtrl::StartupToggle => {
                        self.cfg.launch_at_startup = !self.cfg.launch_at_startup;
                        self.emit(UiCommand::ToggleLaunchAtStartup);
                    }
                }
                self.render();
                return;
            }
        }

        // Allow dragging the settings window by its top 42px title bar
        if y <= 42.0 {
            unsafe {
                let _ = ReleaseCapture();
                let _ = SendMessageW(self.hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
            }
        }
    }

    fn on_mouse_move(&mut self, x_px: i32) {
        if let Some(ctrl) = self.dragging_slider {
            self.apply_slider(ctrl, x_px as f32 / self.dpi_scale);
        }
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe fn draw_segmented(
    dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    pill_fmt: &IDWriteTextFormat,
    hits: &mut Vec<(SettingCtrl, D2D_RECT_F)>,
    row: D2D_RECT_F,
    items: &[(SettingCtrl, &str, bool)],
    accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    fg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let total_w = 244.0_f32;
    let seg_w = total_w / items.len() as f32;
    let x0 = row.right - total_w - 10.0;
    for (i, &(ctrl, lbl, selected)) in items.iter().enumerate() {
        let sr = D2D_RECT_F {
            left: x0 + i as f32 * seg_w + 2.0,
            top: row.top + 5.0,
            right: x0 + (i + 1) as f32 * seg_w - 2.0,
            bottom: row.bottom - 5.0,
        };
        let bg = if selected { accent } else { rgba(0.5, 0.5, 0.55, 0.22) };
        if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
            dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sr, radiusX: 6.0, radiusY: 6.0 }, &b);
        }
        let txt_col = if selected { rgba(1.0, 1.0, 1.0, 1.0) } else { fg };
        if let Ok(tb) = dc.CreateSolidColorBrush(&txt_col, None) {
            let w = to_wide(lbl);
            dc.DrawText(&w[..w.len().saturating_sub(1)], pill_fmt, &sr, &tb, Default::default(), Default::default());
        }
        hits.push((ctrl, sr));
    }
}

unsafe fn draw_switch(
    dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    r: D2D_RECT_F,
    on: bool,
    on_color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let h = r.bottom - r.top;
    let rad = h * 0.5;
    let track_col = if on { on_color } else { rgba(0.5, 0.5, 0.55, 0.40) };
    if let Ok(b) = dc.CreateSolidColorBrush(&track_col, None) {
        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, &b);
    }
    let knob_x = if on { r.right - rad } else { r.left + rad };
    if let Ok(kb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.98), None) {
        dc.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: knob_x, y: (r.top + r.bottom) * 0.5 },
                radiusX: rad - 2.0,
                radiusY: rad - 2.0,
            },
            &kb,
        );
    }
}

unsafe fn draw_slider(
    dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    r: D2D_RECT_F,
    t: f32,
    accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let cy = (r.top + r.bottom) * 0.5;
    let track = D2D_RECT_F { left: r.left, top: cy - 2.5, right: r.right, bottom: cy + 2.5 };
    if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.5, 0.56, 0.35), None) {
        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: track, radiusX: 2.5, radiusY: 2.5 }, &b);
    }
    let kx = r.left + (r.right - r.left) * t.clamp(0.0, 1.0);
    let fill = D2D_RECT_F { left: r.left, top: cy - 2.5, right: kx, bottom: cy + 2.5 };
    if let Ok(b) = dc.CreateSolidColorBrush(&accent, None) {
        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: fill, radiusX: 2.5, radiusY: 2.5 }, &b);
    }
    if let Ok(kb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.98), None) {
        dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: kx, y: cy }, radiusX: 7.5, radiusY: 7.5 }, &kb);
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsWindow;
    if !ptr.is_null() {
        let win = &mut *ptr;
        match msg {
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                win.on_mouse_down(x, y);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                win.on_mouse_move(x);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                win.dragging_slider = None;
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if wparam.0 as u16 == VK_ESCAPE.0 {
                    win.hide();
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
