use crate::config::{
    AutoHideMode, DockConfig, DockPosition, GlassMaterial, MultiMonitorMode, SpotlightHotkey,
    ThemeMode,
};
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
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_USERDATA, HTCAPTION, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WM_SYSKEYDOWN, WNDCLASSW,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Dock,
    SearchAndSystem,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingCtrl {
    CloseBtn,
    TabDock,
    TabSearch,
    // Tab 1: Dock & Appearance
    IconSizeSlider,
    MagToggle,
    MagScaleSlider,
    GenieSpeedSlider,
    PosBottom,
    PosLeft,
    PosRight,
    HideDesktopOnly,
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
    SquircleToggle,
    ZoomAnimToggle,
    MinimizeIntoAppToggle,
    WindowCountBadgeToggle,
    BounceToggle,
    // Tab 2: Spotlight & System
    SpotlightEnabledToggle,
    HotkeyAltSpace,
    HotkeyCtrlSpace,
    HotkeyCtrlAltSpace,
    RecordCustomHotkeyBtn,
    SpotlightFilesToggle,
    SpotlightDockIconToggle,
    RebuildIndexBtn,
    SystemTrayToggle,
    HideTaskbarToggle,
    ReserveWorkAreaToggle,
    StartupToggle,
    // Persistent Footer
    RestoreQuitBtn,
}

/// Authentic macOS System Settings window with 2 clean tabs ("Dock & Giao diện" and "Tìm kiếm & Hệ thống"),
/// real-time sliders, switches, and live global hotkey recorder for Spotlight!
pub struct SettingsWindow {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    title_fmt: IDWriteTextFormat,
    label_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    pill_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    tab: SettingsTab,
    cfg: DockConfig,
    dark: bool,
    spotlight_hotkey_ok: bool,
    indexed_count: usize,
    is_indexing: bool,
    recording_hotkey: bool,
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
        let sub_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 11.5)?;
        let pill_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        unsafe {
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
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
                PCWSTR(to_wide("MacDock Settings").as_ptr()),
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
                sub_fmt,
                pill_fmt,
                cmd_queue,
                tab: SettingsTab::Dock,
                cfg: DockConfig::default(),
                dark: true,
                spotlight_hotkey_ok: true,
                indexed_count: 0,
                is_indexing: false,
                recording_hotkey: false,
                dpi_scale: 1.0,
                w_dips: 530.0,
                h_dips: 658.0,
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

    pub fn show(
        &mut self,
        cfg: DockConfig,
        dark: bool,
        spotlight_hotkey_ok: bool,
        indexed_count: usize,
        is_indexing: bool,
        monitor_bounds: RectI,
        dpi: u32,
    ) {
        self.cfg = cfg;
        self.dark = dark;
        self.spotlight_hotkey_ok = spotlight_hotkey_ok;
        self.indexed_count = indexed_count;
        self.is_indexing = is_indexing;
        self.recording_hotkey = false;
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
                self.surface = CompositionSurface::new(
                    &self.gpu,
                    self.hwnd,
                    w_px as u32,
                    h_px as u32,
                    dpi as f32,
                )
                .ok();
            }
            self.visible = true;
            self.render();
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn update_spotlight_status(&mut self, hotkey_ok: bool, indexed_count: usize, is_indexing: bool) {
        self.spotlight_hotkey_ok = hotkey_ok;
        self.indexed_count = indexed_count;
        self.is_indexing = is_indexing;
        if self.visible {
            self.render();
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.recording_hotkey = false;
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
        let sub_fg = if self.dark {
            rgba(0.68, 0.71, 0.78, 0.92)
        } else {
            rgba(0.38, 0.41, 0.48, 0.92)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.95);
        let green = rgba(0.20, 0.78, 0.35, 0.96);
        let warn = rgba(1.0, 0.45, 0.25, 0.96);

        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            let outer = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: self.w_dips - 0.5,
                    bottom: self.h_dips - 0.5,
                },
                radiusX: 14.0,
                radiusY: 14.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
                dc.FillRoundedRectangle(&outer, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawRoundedRectangle(&outer, &b, 1.0, None);
            }

            // macOS traffic-light Close button
            let close_r = D2D_RECT_F { left: 14.0, top: 14.0, right: 30.0, bottom: 30.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(1.0, 0.37, 0.34, 0.96), None) {
                dc.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: 22.0, y: 22.0 },
                        radiusX: 6.5,
                        radiusY: 6.5,
                    },
                    &b,
                );
            }
            self.hits.push((SettingCtrl::CloseBtn, close_r));

            // Title bar
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let tw = to_wide("MacDock Settings");
                dc.DrawText(
                    &tw[..tw.len().saturating_sub(1)],
                    &self.title_fmt,
                    &D2D_RECT_F { left: 40.0, top: 6.0, right: self.w_dips - 40.0, bottom: 38.0 },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }

            // Segmented 2-Tab Navigation Bar
            let x_l = 20.0_f32;
            let x_r = self.w_dips - 20.0;
            let tab_bar = D2D_RECT_F { left: x_l, top: 44.0, right: x_r, bottom: 74.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: tab_bar, radiusX: 9.0, radiusY: 9.0 },
                    &b,
                );
            }
            let tab_w = (x_r - x_l - 8.0) * 0.5;
            let tab_specs = [
                (SettingCtrl::TabDock, "Dock & Giao diện", self.tab == SettingsTab::Dock),
                (SettingCtrl::TabSearch, "Tìm kiếm & Hệ thống", self.tab == SettingsTab::SearchAndSystem),
            ];
            for (i, (ctrl, lbl, selected)) in tab_specs.into_iter().enumerate() {
                let tr = D2D_RECT_F {
                    left: x_l + 4.0 + i as f32 * tab_w,
                    top: tab_bar.top + 3.0,
                    right: x_l + 4.0 + (i + 1) as f32 * tab_w,
                    bottom: tab_bar.bottom - 3.0,
                };
                if selected {
                    if let Ok(b) = dc.CreateSolidColorBrush(&accent, None) {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: tr, radiusX: 7.0, radiusY: 7.0 },
                            &b,
                        );
                    }
                }
                let tc = if selected { rgba(1.0, 1.0, 1.0, 1.0) } else { fg };
                if let Ok(tb) = dc.CreateSolidColorBrush(&tc, None) {
                    let w = to_wide(lbl);
                    dc.DrawText(&w[..w.len().saturating_sub(1)], &self.pill_fmt, &tr, &tb, Default::default(), Default::default());
                }
                self.hits.push((ctrl, tr));
            }

            let mut y = 84.0_f32;
            let row_h = 36.5_f32;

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
                draw_label_right(r, txt, r.right - 262.0);
            };
            let draw_toggle_label = |r: D2D_RECT_F, txt: &str| {
                draw_label_right(r, txt, r.right - 68.0);
            };

            match self.tab {
                SettingsTab::Dock => {
                    // 1. Icon Size Slider
                    let r = draw_row_bg(y);
                    draw_label(r, &format!("Dock Icon Size ({:.0} px)", self.cfg.icon_size));
                    let s_rect = D2D_RECT_F { left: r.right - 210.0, top: r.top + 9.0, right: r.right - 14.0, bottom: r.bottom - 9.0 };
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
                    let m_rect = D2D_RECT_F { left: r.right - 210.0, top: r.top + 9.0, right: r.right - 14.0, bottom: r.bottom - 9.0 };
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

                    // 5. Dock Display (Pin / Desktop Only / Smart / Auto-Hide)
                    let r = draw_row_bg(y);
                    draw_label(r, "Dock Display (Ghim / Tự ẩn)");
                    draw_segmented(
                        &dc,
                        &self.pill_fmt,
                        &mut self.hits,
                        r,
                        &[
                            (SettingCtrl::HideNever, "Luôn ghim", self.cfg.auto_hide == AutoHideMode::Never),
                            (SettingCtrl::HideDesktopOnly, "Desktop", self.cfg.auto_hide == AutoHideMode::DesktopOnly),
                            (SettingCtrl::HideIntelligent, "Smart", self.cfg.auto_hide == AutoHideMode::Intelligent),
                            (SettingCtrl::HideAlways, "Ẩn", self.cfg.auto_hide == AutoHideMode::Always),
                        ],
                        accent,
                        fg,
                    );
                    y += row_h;

                    // 6. Multi-Monitor
                    let r = draw_row_bg(y);
                    draw_label(r, "Màn hình hiển thị (Monitor)");
                    draw_segmented(
                        &dc,
                        &self.pill_fmt,
                        &mut self.hits,
                        r,
                        &[
                            (SettingCtrl::MultiFollow, "Theo chuột", self.cfg.multi_monitor == MultiMonitorMode::FollowMouse),
                            (SettingCtrl::MultiPrimary, "Chỉ màn chính", self.cfg.multi_monitor == MultiMonitorMode::PrimaryOnly),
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

                    // 8. Glass Material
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

                    // 9. Genie Speed Slider
                    let r = draw_row_bg(y);
                    draw_label(r, &format!("Genie Speed ({:.2}s)", self.cfg.genie_speed_secs));
                    self.genie_slider_rect = D2D_RECT_F {
                        left: r.right - 210.0,
                        top: r.top + 9.0,
                        right: r.right - 14.0,
                        bottom: r.bottom - 9.0,
                    };
                    draw_slider(
                        &dc,
                        self.genie_slider_rect,
                        (self.cfg.genie_speed_secs - 0.15) / 0.65,
                        green,
                    );
                    self.hits.push((SettingCtrl::GenieSpeedSlider, self.genie_slider_rect));
                    y += row_h;

                    // 10..14 Dock Toggles
                    let dock_toggles = [
                        (SettingCtrl::MinimizeIntoAppToggle, "Thu nhỏ cửa sổ vào icon ứng dụng", !self.cfg.show_minimized_windows),
                        (SettingCtrl::WindowCountBadgeToggle, "Báo số cửa sổ trên icon Dock", self.cfg.show_window_count_badge),
                        (SettingCtrl::ZoomAnimToggle, "Genie Minimize/Restore Animation", self.cfg.window_zoom_animation),
                        (SettingCtrl::SquircleToggle, "Wrap Icons in Squircle Frame", self.cfg.macos_squircle_icons),
                        (SettingCtrl::BounceToggle, "Animate Opening Apps (Bounce)", self.cfg.animate_opening_apps),
                    ];
                    for (ctrl, label, val) in dock_toggles {
                        let r = draw_row_bg(y);
                        draw_toggle_label(r, label);
                        let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
                        draw_switch(&dc, sw, val, green);
                        self.hits.push((ctrl, sw));
                        y += row_h;
                    }
                }
                SettingsTab::SearchAndSystem => {
                    // 1. Enable Spotlight Toggle
                    let r = draw_row_bg(y);
                    draw_toggle_label(r, "Bật thanh tìm kiếm nhanh (Spotlight)");
                    let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
                    draw_switch(&dc, sw, self.cfg.spotlight_enabled, green);
                    self.hits.push((SettingCtrl::SpotlightEnabledToggle, sw));
                    y += row_h;

                    // 2. Hotkey Presets (Alt+Space | Ctrl+Space | Ctrl+Alt+Space)
                    let r = draw_row_bg(y);
                    draw_label(r, "Phím tắt nhanh");
                    let cur_hk = self.cfg.spotlight_hotkey;
                    draw_segmented(
                        &dc,
                        &self.pill_fmt,
                        &mut self.hits,
                        r,
                        &[
                            (SettingCtrl::HotkeyAltSpace, "Alt + Space", cur_hk == SpotlightHotkey::alt_space()),
                            (SettingCtrl::HotkeyCtrlSpace, "Ctrl + Space", cur_hk == SpotlightHotkey::ctrl_space()),
                            (SettingCtrl::HotkeyCtrlAltSpace, "Ctrl+Alt+Spc", cur_hk == SpotlightHotkey::ctrl_alt_space()),
                        ],
                        accent,
                        fg,
                    );
                    y += row_h;

                    // 3. Custom Hotkey Recorder Row
                    let r = draw_row_bg(y);
                    draw_label(r, "Phím tắt tùy chọn");
                    let rec_btn = D2D_RECT_F {
                        left: r.right - 254.0,
                        top: r.top + 4.0,
                        right: r.right - 10.0,
                        bottom: r.bottom - 4.0,
                    };
                    let rec_bg = if self.recording_hotkey {
                        accent
                    } else {
                        rgba(0.5, 0.52, 0.58, 0.24)
                    };
                    if let Ok(b) = dc.CreateSolidColorBrush(&rec_bg, None) {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: rec_btn, radiusX: 7.0, radiusY: 7.0 },
                            &b,
                        );
                    }
                    let rec_txt = if self.recording_hotkey {
                        "Nhấn tổ hợp phím mới... (Esc hủy)".to_string()
                    } else {
                        format!("{}  (Bấm để đổi)", self.cfg.spotlight_hotkey.display_label())
                    };
                    let rec_fg = if self.recording_hotkey {
                        rgba(1.0, 1.0, 1.0, 1.0)
                    } else {
                        fg
                    };
                    if let Ok(tb) = dc.CreateSolidColorBrush(&rec_fg, None) {
                        let w = to_wide(&rec_txt);
                        dc.DrawText(&w[..w.len().saturating_sub(1)], &self.pill_fmt, &rec_btn, &tb, Default::default(), Default::default());
                    }
                    self.hits.push((SettingCtrl::RecordCustomHotkeyBtn, rec_btn));
                    y += row_h;

                    // 4. Hotkey live status banner
                    let status_r = D2D_RECT_F { left: x_l + 6.0, top: y - 2.0, right: x_r - 6.0, bottom: y + 22.0 };
                    let (st_col, st_txt) = if !self.cfg.spotlight_enabled {
                        (sub_fg, "Spotlight đang tắt — bật công tắc ở trên để kích hoạt phím tắt.".to_string())
                    } else if self.spotlight_hotkey_ok {
                        (
                            green,
                            format!(
                                "✓ Phím tắt [{}] đã sẵn sàng trên toàn hệ thống",
                                self.cfg.spotlight_hotkey.display_label()
                            ),
                        )
                    } else {
                        (
                            warn,
                            format!(
                                "⚠ Phím [{}] đang bị app khác chiếm — hãy chọn phím tắt khác",
                                self.cfg.spotlight_hotkey.display_label()
                            ),
                        )
                    };
                    if let Ok(sb) = dc.CreateSolidColorBrush(&st_col, None) {
                        let w = to_wide(&st_txt);
                        dc.DrawText(&w[..w.len().saturating_sub(1)], &self.sub_fmt, &status_r, &sb, Default::default(), Default::default());
                    }
                    y += 26.0;

                    // 5. Search whole Windows files toggle
                    let r = draw_row_bg(y);
                    draw_toggle_label(r, "Quét & tìm tệp/thư mục toàn bộ Windows");
                    let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
                    draw_switch(&dc, sw, self.cfg.spotlight_search_files, green);
                    self.hits.push((SettingCtrl::SpotlightFilesToggle, sw));
                    y += row_h;

                    // 6. Optional Spotlight icon on Dock
                    let r = draw_row_bg(y);
                    draw_toggle_label(r, "Hiện icon kính lúp Spotlight trên Dock");
                    let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
                    draw_switch(&dc, sw, self.cfg.show_spotlight_dock_icon, green);
                    self.hits.push((SettingCtrl::SpotlightDockIconToggle, sw));
                    y += row_h;

                    // 7. Search index status + Refresh button
                    let r = draw_row_bg(y);
                    let idx_lbl = if self.is_indexing {
                        format!("Chỉ mục tìm kiếm: Đang quét ({} mục)...", self.indexed_count)
                    } else {
                        format!("Chỉ mục tìm kiếm: {} mục (toàn Windows)", self.indexed_count)
                    };
                    draw_label_right(r, &idx_lbl, r.right - 126.0);
                    let ref_btn = D2D_RECT_F {
                        left: r.right - 118.0,
                        top: r.top + 4.0,
                        right: r.right - 10.0,
                        bottom: r.bottom - 4.0,
                    };
                    if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.52, 0.58, 0.24), None) {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: ref_btn, radiusX: 7.0, radiusY: 7.0 },
                            &b,
                        );
                    }
                    if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                        let rw = to_wide("Quét lại ngay");
                        dc.DrawText(&rw[..rw.len().saturating_sub(1)], &self.pill_fmt, &ref_btn, &fb, Default::default(), Default::default());
                    }
                    self.hits.push((SettingCtrl::RebuildIndexBtn, ref_btn));
                    y += row_h + 8.0;

                    // 8..11 System toggles
                    let sys_toggles = [
                        (SettingCtrl::SystemTrayToggle, "Hiện khay ứng dụng chạy nền (^ Tray)", self.cfg.show_system_tray),
                        (SettingCtrl::HideTaskbarToggle, "Ẩn Windows Taskbar (Win Taskbar)", self.cfg.hide_windows_taskbar),
                        (SettingCtrl::ReserveWorkAreaToggle, "Chừa khoảng trống khi ghim Dock (không che app)", self.cfg.reserve_dock_work_area),
                        (SettingCtrl::StartupToggle, "Launch MacDock at Startup", self.cfg.launch_at_startup),
                    ];
                    for (ctrl, label, val) in sys_toggles {
                        let r = draw_row_bg(y);
                        draw_toggle_label(r, label);
                        let sw = D2D_RECT_F { left: r.right - 56.0, top: r.top + 6.0, right: r.right - 14.0, bottom: r.bottom - 6.0 };
                        draw_switch(&dc, sw, val, green);
                        self.hits.push((ctrl, sw));
                        y += row_h;
                    }
                }
            }

            // Persistent Footer: Restore Windows Taskbar & Quit (relocated from Control Center)
            let sep_y = self.h_dips - 54.0;
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawLine(
                    D2D_POINT_2F { x: x_l, y: sep_y },
                    D2D_POINT_2F { x: x_r, y: sep_y },
                    &b,
                    1.0,
                    None,
                );
            }
            let quit_r = D2D_RECT_F {
                left: x_l,
                top: self.h_dips - 46.0,
                right: x_r,
                bottom: self.h_dips - 12.0,
            };
            let quit_rr = D2D1_ROUNDED_RECT {
                rect: quit_r,
                radiusX: 9.0,
                radiusY: 9.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(1.0, 0.30, 0.28, 0.14), None) {
                dc.FillRoundedRectangle(&quit_rr, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(1.0, 0.34, 0.32, 0.38), None) {
                dc.DrawRoundedRectangle(&quit_rr, &b, 1.0, None);
            }
            if let Ok(db) = dc.CreateSolidColorBrush(&rgba(1.0, 0.34, 0.32, 0.96), None) {
                let qw = to_wide("Khôi phục Windows Taskbar & Thoát (Restore & Quit)");
                dc.DrawText(
                    &qw[..qw.len().saturating_sub(1)],
                    &self.pill_fmt,
                    &quit_r,
                    &db,
                    Default::default(),
                    Default::default(),
                );
            }
            self.hits.push((SettingCtrl::RestoreQuitBtn, quit_r));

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
                if ctrl != SettingCtrl::RecordCustomHotkeyBtn {
                    self.recording_hotkey = false;
                }
                match ctrl {
                    SettingCtrl::CloseBtn => {
                        self.hide();
                        return;
                    }
                    SettingCtrl::TabDock => {
                        self.tab = SettingsTab::Dock;
                    }
                    SettingCtrl::TabSearch => {
                        self.tab = SettingsTab::SearchAndSystem;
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
                    SettingCtrl::HideDesktopOnly => {
                        self.cfg.auto_hide = AutoHideMode::DesktopOnly;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::DesktopOnly));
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
                        self.cfg.reserve_dock_work_area = true;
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
                    SettingCtrl::SpotlightEnabledToggle => {
                        self.cfg.spotlight_enabled = !self.cfg.spotlight_enabled;
                        self.emit(UiCommand::SetSpotlightEnabled(self.cfg.spotlight_enabled));
                    }
                    SettingCtrl::HotkeyAltSpace => {
                        let hk = SpotlightHotkey::alt_space();
                        self.cfg.spotlight_hotkey = hk;
                        self.emit(UiCommand::SetSpotlightHotkey(hk));
                    }
                    SettingCtrl::HotkeyCtrlSpace => {
                        let hk = SpotlightHotkey::ctrl_space();
                        self.cfg.spotlight_hotkey = hk;
                        self.emit(UiCommand::SetSpotlightHotkey(hk));
                    }
                    SettingCtrl::HotkeyCtrlAltSpace => {
                        let hk = SpotlightHotkey::ctrl_alt_space();
                        self.cfg.spotlight_hotkey = hk;
                        self.emit(UiCommand::SetSpotlightHotkey(hk));
                    }
                    SettingCtrl::RecordCustomHotkeyBtn => {
                        self.recording_hotkey = !self.recording_hotkey;
                    }
                    SettingCtrl::SpotlightFilesToggle => {
                        self.cfg.spotlight_search_files = !self.cfg.spotlight_search_files;
                        self.emit(UiCommand::ToggleSpotlightSearchFiles);
                    }
                    SettingCtrl::SpotlightDockIconToggle => {
                        self.cfg.show_spotlight_dock_icon = !self.cfg.show_spotlight_dock_icon;
                        self.emit(UiCommand::ToggleSpotlightDockIcon);
                    }
                    SettingCtrl::RebuildIndexBtn => {
                        self.is_indexing = true;
                        self.emit(UiCommand::RebuildSearchIndex);
                    }
                    SettingCtrl::RestoreQuitBtn => {
                        self.hide();
                        self.emit(UiCommand::RestoreTaskbarAndQuit);
                        return;
                    }
                }
                self.render();
                return;
            }
        }

        // Allow dragging settings window by top title bar
        if y <= 40.0 {
            unsafe {
                let _ = ReleaseCapture();
                let _ = SendMessageW(
                    self.hwnd,
                    WM_NCLBUTTONDOWN,
                    WPARAM(HTCAPTION as usize),
                    LPARAM(0),
                );
            }
        }
    }

    fn on_mouse_move(&mut self, x_px: i32) {
        if let Some(ctrl) = self.dragging_slider {
            self.apply_slider(ctrl, x_px as f32 / self.dpi_scale);
        }
    }

    fn on_key_event(&mut self, vk: u16) -> bool {
        if self.recording_hotkey {
            if vk == VK_ESCAPE.0 {
                self.recording_hotkey = false;
                self.render();
                return true;
            }
            // Wait until a non-modifier key is pressed
            if is_modifier_vk(vk) {
                return true;
            }
            let ctrl = is_vk_down(VK_CONTROL.0) || is_vk_down(VK_LCONTROL.0) || is_vk_down(VK_RCONTROL.0);
            let alt = is_vk_down(VK_MENU.0) || is_vk_down(VK_LMENU.0) || is_vk_down(VK_RMENU.0);
            let shift = is_vk_down(VK_SHIFT.0) || is_vk_down(VK_LSHIFT.0) || is_vk_down(VK_RSHIFT.0);
            let win = is_vk_down(VK_LWIN.0) || is_vk_down(VK_RWIN.0);

            if ctrl || alt || shift || win {
                let hk = SpotlightHotkey {
                    ctrl,
                    alt,
                    shift,
                    win,
                    vk_code: vk as u32,
                };
                self.cfg.spotlight_hotkey = hk;
                self.recording_hotkey = false;
                self.emit(UiCommand::SetSpotlightHotkey(hk));
                self.render();
            }
            return true;
        }

        if vk == VK_ESCAPE.0 {
            self.hide();
            return true;
        }
        false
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

fn is_vk_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn is_modifier_vk(vk: u16) -> bool {
    vk == VK_CONTROL.0
        || vk == VK_LCONTROL.0
        || vk == VK_RCONTROL.0
        || vk == VK_MENU.0
        || vk == VK_LMENU.0
        || vk == VK_RMENU.0
        || vk == VK_SHIFT.0
        || vk == VK_LSHIFT.0
        || vk == VK_RSHIFT.0
        || vk == VK_LWIN.0
        || vk == VK_RWIN.0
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
    let total_w = 248.0_f32;
    let seg_w = total_w / items.len() as f32;
    let x0 = row.right - total_w - 10.0;
    for (i, &(ctrl, lbl, selected)) in items.iter().enumerate() {
        let sr = D2D_RECT_F {
            left: x0 + i as f32 * seg_w + 2.0,
            top: row.top + 4.0,
            right: x0 + (i + 1) as f32 * seg_w - 2.0,
            bottom: row.bottom - 4.0,
        };
        let bg = if selected { accent } else { rgba(0.5, 0.5, 0.55, 0.22) };
        if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
            dc.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: sr, radiusX: 6.0, radiusY: 6.0 },
                &b,
            );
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
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if win.on_key_event(wparam.0 as u16) {
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
