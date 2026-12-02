use crate::config::{AutoHideMode, DockConfig, ThemeMode};
use crate::platform::system_info::{
    get_master_volume, lock_screen, set_master_volume, toggle_mute, SystemStatus,
};
use crate::platform::tray_bridge::{list_tray_icons, TrayAppItem};
use crate::platform::{send_key_chord, to_wide, RectI};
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
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_A, VK_ESCAPE, VK_LWIN, VK_N, VK_S, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_USERDATA, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Clone, PartialEq, Eq)]
enum CcControl {
    ClockCard,
    WifiTile,
    ThemeTile,
    TaskbarTile,
    SearchTile,
    InputLangTile,
    PinNeverBtn,
    PinSmartBtn,
    PinAlwaysBtn,
    DockSizeSlider,
    MagScaleSlider,
    GenieSpeedSlider,
    VolumeSlider,
    MuteButton,
    TrayApp(String),
    SettingsButton,
    LockButton,
    QuitButton,
}

/// Unified macOS Control Center & System Menu anchored directly on the Dock (replaces the Top Menu Bar!).
/// Gives instant 1-click access to Clock/Date, Active App, Dock Size, Pin/Auto-Hide, Volume, Wi-Fi,
/// Language/IME, System Tray apps (UniKey/Discord/Zalo...), Settings, and Restore Windows Taskbar.
pub struct ControlCenterPopup {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    clock_fmt: IDWriteTextFormat,
    title_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    center_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    status: SystemStatus,
    active_app: String,
    tray_items: Vec<TrayAppItem>,
    dark: bool,
    auto_hide: AutoHideMode,
    icon_size: f32,
    mag_scale: f32,
    genie_speed: f32,
    taskbar_hidden: bool,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
    dragging: Option<CcControl>,
    hits: Vec<(CcControl, D2D_RECT_F)>,
    vol_track: D2D_RECT_F,
    size_track: D2D_RECT_F,
    mag_track: D2D_RECT_F,
    genie_track: D2D_RECT_F,
}

impl ControlCenterPopup {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let clock_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 24.0)?;
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.5)?;
        let sub_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 11.0)?;
        let center_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        unsafe {
            let _ = clock_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = clock_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = center_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = center_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        let cls = to_wide("MacDockControlCenterClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(cc_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                hinst,
                None,
            )?;

            let mut popup = Box::new(Self {
                hwnd,
                owner_hwnd,
                gpu,
                surface: None,
                clock_fmt,
                title_fmt,
                sub_fmt,
                center_fmt,
                cmd_queue,
                status: SystemStatus::default(),
                active_app: "Finder".into(),
                tray_items: Vec::new(),
                dark: true,
                auto_hide: AutoHideMode::Never,
                icon_size: 54.0,
                mag_scale: 1.72,
                genie_speed: 0.38,
                taskbar_hidden: true,
                dpi_scale: 1.0,
                w_dips: 344.0,
                h_dips: 544.0,
                visible: false,
                dragging: None,
                hits: Vec::new(),
                vol_track: D2D_RECT_F::default(),
                size_track: D2D_RECT_F::default(),
                mag_track: D2D_RECT_F::default(),
                genie_track: D2D_RECT_F::default(),
            });
            let ptr = &mut *popup as *mut ControlCenterPopup as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(popup)
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(
        &mut self,
        status: SystemStatus,
        active_app: &str,
        cfg: &DockConfig,
        dark: bool,
        anchor_x: i32,
        anchor_y: i32,
        monitor_bounds: RectI,
        dpi: u32,
        open_upward: bool,
    ) {
        self.status = status;
        if let Some((vol, muted)) = get_master_volume() {
            self.status.volume_percent = vol;
            self.status.muted = muted;
        }
        self.active_app = active_app.to_string();
        self.dark = dark;
        self.auto_hide = cfg.auto_hide;
        self.icon_size = cfg.icon_size;
        self.mag_scale = cfg.magnification_scale;
        self.genie_speed = cfg.genie_speed_secs;
        self.taskbar_hidden = cfg.hide_windows_taskbar;
        self.dpi_scale = (dpi as f32 / 96.0).max(1.0);
        self.dragging = None;
        self.tray_items = list_tray_icons().into_iter().take(6).collect();

        let tray_extra = if self.tray_items.is_empty() { 0.0 } else { 62.0 };
        self.w_dips = 344.0;
        self.h_dips = 510.0 + tray_extra;

        let w_px = (self.w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (self.h_dips * self.dpi_scale).ceil() as i32;

        let x = (anchor_x - w_px / 2).clamp(
            monitor_bounds.left + 10,
            (monitor_bounds.right - w_px - 10).max(monitor_bounds.left + 10),
        );
        let y = if open_upward {
            (anchor_y - h_px - 12).clamp(
                monitor_bounds.top + 10,
                (monitor_bounds.bottom - h_px - 10).max(monitor_bounds.top + 10),
            )
        } else {
            (anchor_y + 4).clamp(
                monitor_bounds.top + 32,
                (monitor_bounds.bottom - h_px - 10).max(monitor_bounds.top + 32),
            )
        };

        unsafe {
            apply_acrylic_blur(self.hwnd, macos_glass_tint(dark, 0.78), true);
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
            self.dragging = None;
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
            rgba(0.12, 0.12, 0.15, 0.88)
        } else {
            rgba(0.95, 0.95, 0.98, 0.92)
        };
        let card_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.08)
        } else {
            rgba(0.0, 0.0, 0.0, 0.05)
        };
        let border = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.20)
        } else {
            rgba(0.0, 0.0, 0.0, 0.13)
        };
        let fg = if self.dark {
            rgba(0.97, 0.97, 0.99, 0.96)
        } else {
            rgba(0.08, 0.08, 0.12, 0.96)
        };
        let sub_fg = if self.dark {
            rgba(0.68, 0.70, 0.76, 0.92)
        } else {
            rgba(0.38, 0.40, 0.46, 0.92)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.96);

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
                radiusX: 16.0,
                radiusY: 16.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
                dc.FillRoundedRectangle(&outer, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawRoundedRectangle(&outer, &b, 1.0, None);
            }

            let mut y = 12.0_f32;

            // === 1. Clock, Date, Active App & Input Language Header Card ===
            let clock_card = D2D_RECT_F {
                left: 12.0,
                top: y,
                right: self.w_dips - 12.0,
                bottom: y + 60.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: clock_card, radiusX: 12.0, radiusY: 12.0 },
                    &b,
                );
            }
            let st = GetLocalTime();
            const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            let time_str = format!("{:02}:{:02}", st.wHour, st.wMinute);
            let date_str = format!(
                "{}, {} {}  •  {}",
                DAYS.get(st.wDayOfWeek as usize).copied().unwrap_or("Mon"),
                MONTHS.get(st.wMonth.saturating_sub(1) as usize).copied().unwrap_or("Jan"),
                st.wDay,
                self.active_app
            );

            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let tw = to_wide(&time_str);
                dc.DrawText(
                    &tw[..tw.len().saturating_sub(1)],
                    &self.clock_fmt,
                    &D2D_RECT_F { left: clock_card.left + 14.0, top: y + 4.0, right: clock_card.left + 140.0, bottom: y + 36.0 },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }
            if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                let dw = to_wide(&date_str);
                dc.DrawText(
                    &dw[..dw.len().saturating_sub(1)],
                    &self.sub_fmt,
                    &D2D_RECT_F { left: clock_card.left + 14.0, top: y + 36.0, right: clock_card.right - 90.0, bottom: y + 54.0 },
                    &sb,
                    Default::default(),
                    Default::default(),
                );
            }
            self.hits.push((
                CcControl::ClockCard,
                D2D_RECT_F {
                    left: clock_card.left,
                    top: clock_card.top,
                    right: clock_card.right - 84.0,
                    bottom: clock_card.bottom,
                },
            ));

            // Input language & Battery badge on right side of clock card
            let lang_pill = D2D_RECT_F {
                left: clock_card.right - 74.0,
                top: y + 14.0,
                right: clock_card.right - 12.0,
                bottom: y + 44.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.5, 0.56, 0.25), None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: lang_pill, radiusX: 8.0, radiusY: 8.0 },
                    &b,
                );
            }
            let badge_txt = if self.status.has_battery {
                format!("{} {}%", self.status.input_lang, self.status.battery_percent)
            } else {
                self.status.input_lang.clone()
            };
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let lw = to_wide(&badge_txt);
                dc.DrawText(
                    &lw[..lw.len().saturating_sub(1)],
                    &self.center_fmt,
                    &lang_pill,
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }
            self.hits.push((CcControl::InputLangTile, lang_pill));
            y += 70.0;

            // === 2. Quick Toggles 2x2 Grid (Wi-Fi, Theme, Win Taskbar, Search) ===
            let wifi_sub = if self.status.wifi_connected && !self.status.wifi_ssid.is_empty() {
                self.status.wifi_ssid.clone()
            } else if self.status.wifi_connected {
                "Connected".into()
            } else {
                "Network".into()
            };
            let tiles = [
                (CcControl::WifiTile, 12.0, y, "Wi-Fi", wifi_sub.as_str(), self.status.wifi_connected),
                (CcControl::ThemeTile, 176.0, y, "Appearance", if self.dark { "Dark Mode" } else { "Light Mode" }, self.dark),
                (CcControl::TaskbarTile, 12.0, y + 58.0, "Win Taskbar", if self.taskbar_hidden { "Hidden" } else { "Visible" }, self.taskbar_hidden),
                (CcControl::SearchTile, 176.0, y + 58.0, "Spotlight", "Win + S Search", false),
            ];
            for (ctrl, tx, ty, title, sub, active) in tiles {
                let r = D2D_RECT_F { left: tx, top: ty, right: tx + 156.0, bottom: ty + 50.0 };
                if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 11.0, radiusY: 11.0 }, &b);
                }
                let dot_r = D2D_RECT_F { left: r.left + 10.0, top: r.top + 12.0, right: r.left + 36.0, bottom: r.top + 38.0 };
                let dot_col = if active { accent } else { rgba(0.5, 0.5, 0.55, 0.35) };
                if let Ok(b) = dc.CreateSolidColorBrush(&dot_col, None) {
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: dot_r, radiusX: 13.0, radiusY: 13.0 }, &b);
                }
                if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                    let tw = to_wide(title);
                    dc.DrawText(&tw[..tw.len().saturating_sub(1)], &self.title_fmt, &D2D_RECT_F { left: r.left + 44.0, top: r.top + 7.0, right: r.right - 6.0, bottom: r.top + 25.0 }, &fb, Default::default(), Default::default());
                }
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let sw = to_wide(sub);
                    dc.DrawText(&sw[..sw.len().saturating_sub(1)], &self.sub_fmt, &D2D_RECT_F { left: r.left + 44.0, top: r.top + 25.0, right: r.right - 6.0, bottom: r.top + 43.0 }, &sb, Default::default(), Default::default());
                }
                self.hits.push((ctrl, r));
            }
            y += 118.0;

            // === 3. Dock Pin / Auto-Hide Card (Ghim cố định / Tự ẩn thông minh / Tự ẩn macOS) ===
            let pin_card = D2D_RECT_F { left: 12.0, top: y, right: self.w_dips - 12.0, bottom: y + 66.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pin_card, radiusX: 12.0, radiusY: 12.0 }, &b);
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let lw = to_wide("Dock Display (Ghim / Tự ẩn như macOS)");
                dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.title_fmt, &D2D_RECT_F { left: pin_card.left + 12.0, top: pin_card.top + 6.0, right: pin_card.right - 12.0, bottom: pin_card.top + 26.0 }, &fb, Default::default(), Default::default());
            }
            let segs = [
                (CcControl::PinNeverBtn, "Ghim cố định", self.auto_hide == AutoHideMode::Never),
                (CcControl::PinSmartBtn, "Tự ẩn Smart", self.auto_hide == AutoHideMode::Intelligent),
                (CcControl::PinAlwaysBtn, "Ẩn macOS", self.auto_hide == AutoHideMode::Always),
            ];
            let seg_total = pin_card.right - pin_card.left - 20.0;
            let seg_w = seg_total / 3.0;
            for (i, (ctrl, lbl, selected)) in segs.into_iter().enumerate() {
                let sr = D2D_RECT_F {
                    left: pin_card.left + 10.0 + i as f32 * seg_w + 2.0,
                    top: pin_card.top + 30.0,
                    right: pin_card.left + 10.0 + (i + 1) as f32 * seg_w - 2.0,
                    bottom: pin_card.bottom - 8.0,
                };
                let bg_c = if selected { accent } else { rgba(0.5, 0.5, 0.56, 0.24) };
                if let Ok(b) = dc.CreateSolidColorBrush(&bg_c, None) {
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sr, radiusX: 7.0, radiusY: 7.0 }, &b);
                }
                let txt_c = if selected { rgba(1.0, 1.0, 1.0, 1.0) } else { fg };
                if let Ok(tb) = dc.CreateSolidColorBrush(&txt_c, None) {
                    let w = to_wide(lbl);
                    dc.DrawText(&w[..w.len().saturating_sub(1)], &self.center_fmt, &sr, &tb, Default::default(), Default::default());
                }
                self.hits.push((ctrl, sr));
            }
            y += 76.0;

            // === 4. Live Dock Size, Magnification & Genie Speed Sliders Card ===
            let dock_card = D2D_RECT_F { left: 12.0, top: y, right: self.w_dips - 12.0, bottom: y + 140.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: dock_card, radiusX: 12.0, radiusY: 12.0 }, &b);
            }
            // Dock Size Slider
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let lw = to_wide(&format!("Dock Size  ({:.0} px)", self.icon_size));
                dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.title_fmt, &D2D_RECT_F { left: dock_card.left + 12.0, top: dock_card.top + 6.0, right: dock_card.right - 12.0, bottom: dock_card.top + 24.0 }, &fb, Default::default(), Default::default());
            }
            self.size_track = D2D_RECT_F { left: dock_card.left + 12.0, top: dock_card.top + 26.0, right: dock_card.right - 12.0, bottom: dock_card.top + 44.0 };
            draw_cc_slider(&dc, self.size_track, (self.icon_size - 32.0) / 64.0, accent);
            self.hits.push((CcControl::DockSizeSlider, self.size_track));

            // Magnification Scale Slider
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let lw = to_wide(&format!("Magnification Zoom  ({:.2}x)", self.mag_scale));
                dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.title_fmt, &D2D_RECT_F { left: dock_card.left + 12.0, top: dock_card.top + 50.0, right: dock_card.right - 12.0, bottom: dock_card.top + 68.0 }, &fb, Default::default(), Default::default());
            }
            self.mag_track = D2D_RECT_F { left: dock_card.left + 12.0, top: dock_card.top + 70.0, right: dock_card.right - 12.0, bottom: dock_card.top + 88.0 };
            draw_cc_slider(&dc, self.mag_track, (self.mag_scale - 1.0) / 1.4, accent);
            self.hits.push((CcControl::MagScaleSlider, self.mag_track));

            // Genie Minimize/Restore Speed Slider (0.15s Fast .. 0.80s Slow)
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let speed_label = if self.genie_speed <= 0.25 {
                    "Nhanh"
                } else if self.genie_speed <= 0.46 {
                    "Chuẩn"
                } else {
                    "Chậm"
                };
                let lw = to_wide(&format!("Tốc độ thu/mở app  ({:.2}s · {})", self.genie_speed, speed_label));
                dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.title_fmt, &D2D_RECT_F { left: dock_card.left + 12.0, top: dock_card.top + 94.0, right: dock_card.right - 12.0, bottom: dock_card.top + 112.0 }, &fb, Default::default(), Default::default());
            }
            self.genie_track = D2D_RECT_F { left: dock_card.left + 12.0, top: dock_card.top + 114.0, right: dock_card.right - 12.0, bottom: dock_card.top + 132.0 };
            draw_cc_slider(&dc, self.genie_track, (self.genie_speed - 0.15) / 0.65, rgba(0.18, 0.80, 0.34, 0.96));
            self.hits.push((CcControl::GenieSpeedSlider, self.genie_track));
            y += 150.0;

            // === 5. Sound / Master Volume Card ===
            let vol_card = D2D_RECT_F { left: 12.0, top: y, right: self.w_dips - 12.0, bottom: y + 66.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: vol_card, radiusX: 12.0, radiusY: 12.0 }, &b);
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let lw = to_wide(&format!("Sound  ({}%)", (self.status.volume_percent * 100.0).round() as u32));
                dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.title_fmt, &D2D_RECT_F { left: vol_card.left + 12.0, top: vol_card.top + 6.0, right: vol_card.right - 12.0, bottom: vol_card.top + 24.0 }, &fb, Default::default(), Default::default());
            }
            let mute_r = D2D_RECT_F { left: vol_card.left + 10.0, top: vol_card.top + 30.0, right: vol_card.left + 38.0, bottom: vol_card.top + 56.0 };
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let it = to_wide(if self.status.muted { "🔇" } else { "🔊" });
                dc.DrawText(&it[..it.len().saturating_sub(1)], &self.center_fmt, &mute_r, &fb, Default::default(), Default::default());
            }
            self.hits.push((CcControl::MuteButton, mute_r));

            self.vol_track = D2D_RECT_F { left: vol_card.left + 44.0, top: vol_card.top + 33.0, right: vol_card.right - 14.0, bottom: vol_card.top + 53.0 };
            draw_cc_slider(
                &dc,
                self.vol_track,
                if self.status.muted { 0.0 } else { self.status.volume_percent },
                rgba(1.0, 1.0, 1.0, 0.92),
            );
            self.hits.push((CcControl::VolumeSlider, self.vol_track));
            y += 76.0;

            // === 6. System Tray Apps Row (UniKey, Discord, Zalo, VPN...) ===
            if !self.tray_items.is_empty() {
                let tray_card = D2D_RECT_F { left: 12.0, top: y, right: self.w_dips - 12.0, bottom: y + 54.0 };
                if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: tray_card, radiusX: 12.0, radiusY: 12.0 }, &b);
                }
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let lw = to_wide("System Tray Apps");
                    dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.sub_fmt, &D2D_RECT_F { left: tray_card.left + 12.0, top: tray_card.top + 4.0, right: tray_card.right - 12.0, bottom: tray_card.top + 20.0 }, &sb, Default::default(), Default::default());
                }
                let count = self.tray_items.len().min(3);
                let pill_w = (tray_card.right - tray_card.left - 20.0) / count.max(1) as f32;
                for (i, ti) in self.tray_items.iter().take(count).enumerate() {
                    let pr = D2D_RECT_F {
                        left: tray_card.left + 10.0 + i as f32 * pill_w + 2.0,
                        top: tray_card.top + 22.0,
                        right: tray_card.left + 10.0 + (i + 1) as f32 * pill_w - 2.0,
                        bottom: tray_card.bottom - 6.0,
                    };
                    if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.5, 0.56, 0.24), None) {
                        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pr, radiusX: 6.0, radiusY: 6.0 }, &b);
                    }
                    let short: String = ti.name.chars().take(12).collect();
                    if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                        let w = to_wide(&short);
                        dc.DrawText(&w[..w.len().saturating_sub(1)], &self.center_fmt, &pr, &fb, Default::default(), Default::default());
                    }
                    self.hits.push((CcControl::TrayApp(ti.name.clone()), pr));
                }
                y += 62.0;
            }

            // === 7. Footer: Settings | Lock | Restore Taskbar & Quit ===
            let set_r = D2D_RECT_F { left: 12.0, top: y, right: 124.0, bottom: y + 36.0 };
            let lock_r = D2D_RECT_F { left: 130.0, top: y, right: 204.0, bottom: y + 36.0 };
            let quit_r = D2D_RECT_F { left: 210.0, top: y, right: self.w_dips - 12.0, bottom: y + 36.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: set_r, radiusX: 9.0, radiusY: 9.0 }, &b);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: lock_r, radiusX: 9.0, radiusY: 9.0 }, &b);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: quit_r, radiusX: 9.0, radiusY: 9.0 }, &b);
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let sw = to_wide("⚙ Settings");
                dc.DrawText(&sw[..sw.len().saturating_sub(1)], &self.center_fmt, &set_r, &fb, Default::default(), Default::default());
                let lw = to_wide("🔒 Lock");
                dc.DrawText(&lw[..lw.len().saturating_sub(1)], &self.center_fmt, &lock_r, &fb, Default::default(), Default::default());
            }
            if let Ok(db) = dc.CreateSolidColorBrush(&rgba(1.0, 0.34, 0.32, 0.96), None) {
                let qw = to_wide("Restore & Quit");
                dc.DrawText(&qw[..qw.len().saturating_sub(1)], &self.center_fmt, &quit_r, &db, Default::default(), Default::default());
            }
            self.hits.push((CcControl::SettingsButton, set_r));
            self.hits.push((CcControl::LockButton, lock_r));
            self.hits.push((CcControl::QuitButton, quit_r));

            let _ = dc.EndDraw(None, None);
        }
        surf.present(false);
    }

    fn apply_slider(&mut self, ctrl: &CcControl, x_dips: f32) {
        match ctrl {
            CcControl::VolumeSlider => {
                let t = ((x_dips - self.vol_track.left) / (self.vol_track.right - self.vol_track.left).max(1.0)).clamp(0.0, 1.0);
                set_master_volume(t);
                self.status.volume_percent = t;
                self.status.muted = t < 0.01;
                self.render();
            }
            CcControl::DockSizeSlider => {
                let t = ((x_dips - self.size_track.left) / (self.size_track.right - self.size_track.left).max(1.0)).clamp(0.0, 1.0);
                let sz = (32.0 + t * 64.0).round();
                self.icon_size = sz;
                self.emit(UiCommand::SetIconSize(sz));
                self.render();
            }
            CcControl::MagScaleSlider => {
                let t = ((x_dips - self.mag_track.left) / (self.mag_track.right - self.mag_track.left).max(1.0)).clamp(0.0, 1.0);
                let sc = ((1.0 + t * 1.4) * 20.0).round() / 20.0;
                self.mag_scale = sc;
                self.emit(UiCommand::SetMagnificationScale(sc));
                self.render();
            }
            CcControl::GenieSpeedSlider => {
                let t = ((x_dips - self.genie_track.left) / (self.genie_track.right - self.genie_track.left).max(1.0)).clamp(0.0, 1.0);
                let secs = ((0.15 + t * 0.65) * 50.0).round() / 50.0;
                self.genie_speed = secs;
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
                    CcControl::VolumeSlider
                    | CcControl::DockSizeSlider
                    | CcControl::MagScaleSlider
                    | CcControl::GenieSpeedSlider => {
                        self.dragging = Some(ctrl.clone());
                        self.apply_slider(&ctrl, x);
                    }
                    CcControl::ClockCard => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_N]);
                    }
                    CcControl::InputLangTile => {
                        send_key_chord(&[VK_LWIN, VK_SPACE]);
                    }
                    CcControl::MuteButton => {
                        toggle_mute();
                        if let Some((v, m)) = get_master_volume() {
                            self.status.volume_percent = v;
                            self.status.muted = m;
                        }
                        self.render();
                    }
                    CcControl::WifiTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_A]);
                    }
                    CcControl::SearchTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_S]);
                    }
                    CcControl::ThemeTile => {
                        self.dark = !self.dark;
                        self.emit(UiCommand::SetTheme(if self.dark {
                            ThemeMode::Dark
                        } else {
                            ThemeMode::Light
                        }));
                        self.render();
                    }
                    CcControl::TaskbarTile => {
                        self.taskbar_hidden = !self.taskbar_hidden;
                        self.emit(UiCommand::ToggleHideTaskbar);
                        self.render();
                    }
                    CcControl::PinNeverBtn => {
                        self.auto_hide = AutoHideMode::Never;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::Never));
                        self.render();
                    }
                    CcControl::PinSmartBtn => {
                        self.auto_hide = AutoHideMode::Intelligent;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::Intelligent));
                        self.render();
                    }
                    CcControl::PinAlwaysBtn => {
                        self.auto_hide = AutoHideMode::Always;
                        self.emit(UiCommand::SetAutoHide(AutoHideMode::Always));
                        self.render();
                    }
                    CcControl::TrayApp(name) => {
                        self.hide();
                        self.emit(UiCommand::InvokeTrayIcon(name));
                    }
                    CcControl::SettingsButton => {
                        self.hide();
                        self.emit(UiCommand::OpenSettings);
                    }
                    CcControl::LockButton => {
                        self.hide();
                        lock_screen();
                    }
                    CcControl::QuitButton => {
                        self.hide();
                        self.emit(UiCommand::RestoreTaskbarAndQuit);
                    }
                }
                return;
            }
        }
    }

    fn on_mouse_move(&mut self, x_px: i32) {
        if let Some(ctrl) = self.dragging.clone() {
            self.apply_slider(&ctrl, x_px as f32 / self.dpi_scale);
        }
    }
}

impl Drop for ControlCenterPopup {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe fn draw_cc_slider(
    dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    r: D2D_RECT_F,
    t: f32,
    fill_col: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let h = (r.bottom - r.top).max(6.0);
    let cy = (r.top + r.bottom) * 0.5;
    let track = D2D_RECT_F { left: r.left, top: cy - 3.5, right: r.right, bottom: cy + 3.5 };
    if let Ok(tb) = dc.CreateSolidColorBrush(&rgba(0.5, 0.5, 0.56, 0.34), None) {
        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: track, radiusX: 3.5, radiusY: 3.5 }, &tb);
    }
    let kx = r.left + (r.right - r.left) * t.clamp(0.0, 1.0);
    let fill = D2D_RECT_F { left: r.left, top: cy - 3.5, right: kx.max(r.left + 4.0), bottom: cy + 3.5 };
    if let Ok(fb) = dc.CreateSolidColorBrush(&fill_col, None) {
        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: fill, radiusX: 3.5, radiusY: 3.5 }, &fb);
    }
    let kr = (h * 0.42).clamp(6.5, 8.5);
    if let Ok(kb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.98), None) {
        dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: kx, y: cy }, radiusX: kr, radiusY: kr }, &kb);
    }
}

unsafe extern "system" fn cc_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ControlCenterPopup;
    if !ptr.is_null() {
        let popup = &mut *ptr;
        match msg {
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                popup.on_mouse_down(x, y);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                popup.on_mouse_move(x);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                popup.dragging = None;
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if wparam.0 as u16 == VK_ESCAPE.0 {
                    popup.hide();
                    return LRESULT(0);
                }
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0 {
                    popup.hide();
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
