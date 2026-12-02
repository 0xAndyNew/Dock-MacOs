use crate::config::{DockConfig, ThemeMode};
use crate::platform::icon_extractor::{
    extract_icon_for_path, generate_fallback_squircle_icon, IconImage,
};
use crate::platform::system_info::{
    get_bluetooth_status, get_master_volume, lock_screen, open_airplane_settings,
    open_bluetooth_settings, open_display_settings, open_energy_saver_settings,
    open_focus_settings, open_hotspot_settings, open_nearby_sharing_settings,
    open_night_light_settings, set_master_volume, toggle_mute, SystemStatus,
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
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_A, VK_ESCAPE, VK_K, VK_L, VK_LCONTROL, VK_LSHIFT, VK_LWIN, VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_N, VK_P, VK_S, VK_SPACE, VK_V,
};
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
    InputLangTile,
    // Left Hero Connectivity Stack
    WifiTile,
    BluetoothTile,
    NearbyShareTile,
    // Right Hero Media & Appearance
    MediaPrevBtn,
    MediaPlayPauseBtn,
    MediaNextBtn,
    ThemeTile,
    // 3x3 Windows Quick Features Grid
    ScreenshotTile,
    FocusTile,
    NightLightTile,
    ProjectTile,
    CastTile,
    HotspotTile,
    AirplaneTile,
    EnergySaverTile,
    LiveCaptionsTile,
    // Sound & Display
    DisplaySettingsBtn,
    MuteButton,
    VolumeSlider,
    SoundOutputBtn,
    // Background System Tray strip
    TrayApp(usize),
    OpenTrayPopupBtn,
    // Footer
    SettingsButton,
    LockButton,
    QuitButton,
}

/// Unified macOS Tahoe + Windows 11 Control Center anchored directly on the Dock.
/// Includes Clock/Date, Wi-Fi, Bluetooth, Nearby Sharing, Media Controls, Dark Mode,
/// Screenshot, Focus, Night Light, Project, Cast/Display, Mobile Hotspot, Airplane Mode,
/// Energy Saver, Live Captions, Master Volume + Audio Mixer, Background System Tray icons & Settings.
pub struct ControlCenterPopup {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    clock_fmt: IDWriteTextFormat,
    title_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    center_fmt: IDWriteTextFormat,
    small_center_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    status: SystemStatus,
    active_app: String,
    tray_items: Vec<(TrayAppItem, IconImage)>,
    total_tray_count: usize,
    dark: bool,
    anchor_x: i32,
    anchor_y: i32,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
    dragging: Option<CcControl>,
    hits: Vec<(CcControl, D2D_RECT_F)>,
    vol_track: D2D_RECT_F,
}

impl ControlCenterPopup {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let clock_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 24.0)?;
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0)?;
        let sub_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 10.5)?;
        let center_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        let small_center_fmt =
            gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 10.5)?;
        unsafe {
            let _ = clock_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = clock_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = center_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = center_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = small_center_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = small_center_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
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
                small_center_fmt,
                cmd_queue,
                status: SystemStatus::default(),
                active_app: "Finder".into(),
                tray_items: Vec::new(),
                total_tray_count: 0,
                dark: true,
                anchor_x: 0,
                anchor_y: 0,
                dpi_scale: 1.0,
                w_dips: 356.0,
                h_dips: 596.0,
                visible: false,
                dragging: None,
                hits: Vec::new(),
                vol_track: D2D_RECT_F::default(),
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
        _cfg: &DockConfig,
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
        let (bt_on, bt_dev, bt_cnt) = get_bluetooth_status();
        self.status.bluetooth_enabled = bt_on;
        self.status.bluetooth_device = bt_dev;
        self.status.bluetooth_connected_count = bt_cnt;

        self.active_app = active_app.to_string();
        self.dark = dark;
        self.anchor_x = anchor_x;
        self.anchor_y = anchor_y;
        self.dpi_scale = (dpi as f32 / 96.0).max(1.0);
        self.dragging = None;

        let all_tray = list_tray_icons();
        self.total_tray_count = all_tray.len();
        self.tray_items = all_tray
            .into_iter()
            .take(6)
            .map(|item| {
                let icon = if !item.exe_path.is_empty() {
                    extract_icon_for_path(&item.exe_path, None)
                        .unwrap_or_else(|| generate_fallback_squircle_icon(&item.name))
                } else {
                    generate_fallback_squircle_icon(&item.name)
                };
                (item, icon)
            })
            .collect();

        self.w_dips = 356.0;
        self.h_dips = 596.0;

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

        let tray_bitmaps: Vec<_> = self
            .tray_items
            .iter()
            .map(|(_, icon)| surf.create_bitmap(icon))
            .collect();

        let dc = surf.d2d_context.clone();
        let bg = if self.dark {
            rgba(0.11, 0.12, 0.16, 0.88)
        } else {
            rgba(0.95, 0.96, 0.98, 0.93)
        };
        let card_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.085)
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
            rgba(0.08, 0.09, 0.13, 0.96)
        };
        let sub_fg = if self.dark {
            rgba(0.68, 0.71, 0.78, 0.92)
        } else {
            rgba(0.38, 0.41, 0.48, 0.92)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.96);
        let neutral_dot = rgba(0.5, 0.52, 0.58, 0.34);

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

            // === 1. Clock, Date, Active App & Input Language / Battery Card ===
            let clock_card = D2D_RECT_F {
                left: 12.0,
                top: y,
                right: self.w_dips - 12.0,
                bottom: y + 58.0,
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
                truncate_label(&self.active_app, 18)
            );
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let tw = to_wide(&time_str);
                dc.DrawText(
                    &tw[..tw.len().saturating_sub(1)],
                    &self.clock_fmt,
                    &D2D_RECT_F {
                        left: clock_card.left + 14.0,
                        top: y + 3.0,
                        right: clock_card.left + 140.0,
                        bottom: y + 34.0,
                    },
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
                    &D2D_RECT_F {
                        left: clock_card.left + 14.0,
                        top: y + 35.0,
                        right: clock_card.right - 90.0,
                        bottom: y + 53.0,
                    },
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

            let lang_pill = D2D_RECT_F {
                left: clock_card.right - 76.0,
                top: y + 13.0,
                right: clock_card.right - 12.0,
                bottom: y + 43.0,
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
            y += 66.0;

            // === 2. macOS Tahoe 2-Column Hero Block (Connectivity + Media & Dark Mode) ===
            let wifi_sub = if self.status.wifi_connected && !self.status.wifi_ssid.is_empty() {
                truncate_label(&self.status.wifi_ssid, 14)
            } else if self.status.wifi_connected {
                "Đã kết nối".into()
            } else {
                "Tắt".into()
            };
            let bt_sub = if !self.status.bluetooth_enabled {
                "Tắt".into()
            } else if self.status.bluetooth_connected_count > 1 {
                format!("{} thiết bị", self.status.bluetooth_connected_count)
            } else if !self.status.bluetooth_device.is_empty() {
                truncate_label(&self.status.bluetooth_device, 14)
            } else {
                "Bật".into()
            };

            // Left stack: Wi-Fi, Bluetooth, Nearby Share (AirDrop)
            let left_pills = [
                (
                    CcControl::WifiTile,
                    y,
                    "Wi-Fi",
                    wifi_sub.as_str(),
                    if self.status.wifi_connected { accent } else { neutral_dot },
                    self.status.wifi_connected,
                ),
                (
                    CcControl::BluetoothTile,
                    y + 52.0,
                    "Bluetooth",
                    bt_sub.as_str(),
                    if self.status.bluetooth_enabled { accent } else { neutral_dot },
                    self.status.bluetooth_enabled,
                ),
                (
                    CcControl::NearbyShareTile,
                    y + 104.0,
                    "Nearby Share",
                    "Chia sẻ lân cận",
                    accent,
                    true,
                ),
            ];
            for (ctrl, py, title, sub, dot_col, white_icon) in left_pills {
                let r = D2D_RECT_F {
                    left: 12.0,
                    top: py,
                    right: 174.0,
                    bottom: py + 46.0,
                };
                if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: r, radiusX: 13.0, radiusY: 13.0 },
                        &b,
                    );
                }
                let dot_r = D2D_RECT_F {
                    left: r.left + 9.0,
                    top: r.top + 10.0,
                    right: r.left + 35.0,
                    bottom: r.top + 36.0,
                };
                if let Ok(b) = dc.CreateSolidColorBrush(&dot_col, None) {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: dot_r, radiusX: 13.0, radiusY: 13.0 },
                        &b,
                    );
                }
                let ic = if white_icon { rgba(1.0, 1.0, 1.0, 0.98) } else { fg };
                draw_cc_icon(&dc, &ctrl, dot_r, ic);
                if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                    let tw = to_wide(title);
                    dc.DrawText(
                        &tw[..tw.len().saturating_sub(1)],
                        &self.title_fmt,
                        &D2D_RECT_F { left: r.left + 42.0, top: r.top + 5.0, right: r.right - 6.0, bottom: r.top + 23.0 },
                        &fb,
                        Default::default(),
                        Default::default(),
                    );
                }
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let sw = to_wide(sub);
                    dc.DrawText(
                        &sw[..sw.len().saturating_sub(1)],
                        &self.sub_fmt,
                        &D2D_RECT_F { left: r.left + 42.0, top: r.top + 22.0, right: r.right - 6.0, bottom: r.top + 40.0 },
                        &sb,
                        Default::default(),
                        Default::default(),
                    );
                }
                self.hits.push((ctrl, r));
            }

            // Right top: Media Player Card (Prev / Play-Pause / Next)
            let media_r = D2D_RECT_F {
                left: 182.0,
                top: y,
                right: self.w_dips - 12.0,
                bottom: y + 98.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: media_r, radiusX: 13.0, radiusY: 13.0 },
                    &b,
                );
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let mt = to_wide("Phát nhạc");
                dc.DrawText(
                    &mt[..mt.len().saturating_sub(1)],
                    &self.title_fmt,
                    &D2D_RECT_F { left: media_r.left + 12.0, top: media_r.top + 10.0, right: media_r.right - 10.0, bottom: media_r.top + 28.0 },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }
            if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                let ms = to_wide("Media hệ thống");
                dc.DrawText(
                    &ms[..ms.len().saturating_sub(1)],
                    &self.sub_fmt,
                    &D2D_RECT_F { left: media_r.left + 12.0, top: media_r.top + 27.0, right: media_r.right - 10.0, bottom: media_r.top + 44.0 },
                    &sb,
                    Default::default(),
                    Default::default(),
                );
            }
            let btn_y0 = media_r.bottom - 42.0;
            let btn_y1 = media_r.bottom - 10.0;
            let m_prev = D2D_RECT_F { left: media_r.left + 10.0, top: btn_y0, right: media_r.left + 52.0, bottom: btn_y1 };
            let m_play = D2D_RECT_F { left: media_r.left + 58.0, top: btn_y0, right: media_r.left + 104.0, bottom: btn_y1 };
            let m_next = D2D_RECT_F { left: media_r.left + 110.0, top: btn_y0, right: media_r.right - 10.0, bottom: btn_y1 };
            let m_pill = rgba(0.5, 0.52, 0.58, 0.24);
            if let Ok(b) = dc.CreateSolidColorBrush(&m_pill, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: m_prev, radiusX: 8.0, radiusY: 8.0 }, &b);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: m_next, radiusX: 8.0, radiusY: 8.0 }, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&accent, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: m_play, radiusX: 8.0, radiusY: 8.0 }, &b);
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let prev_t = to_wide("⏮");
                dc.DrawText(&prev_t[..prev_t.len().saturating_sub(1)], &self.center_fmt, &m_prev, &fb, Default::default(), Default::default());
                let next_t = to_wide("⏭");
                dc.DrawText(&next_t[..next_t.len().saturating_sub(1)], &self.center_fmt, &m_next, &fb, Default::default(), Default::default());
            }
            if let Ok(wb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.98), None) {
                let play_t = to_wide("⏯");
                dc.DrawText(&play_t[..play_t.len().saturating_sub(1)], &self.center_fmt, &m_play, &wb, Default::default(), Default::default());
            }
            self.hits.push((CcControl::MediaPrevBtn, m_prev));
            self.hits.push((CcControl::MediaPlayPauseBtn, m_play));
            self.hits.push((CcControl::MediaNextBtn, m_next));

            // Right bottom: Chế độ tối (Dark Mode) pill — bright contrast when Dark is active like macOS!
            let theme_r = D2D_RECT_F {
                left: 182.0,
                top: y + 104.0,
                right: self.w_dips - 12.0,
                bottom: y + 150.0,
            };
            let theme_bg = if self.dark {
                rgba(0.96, 0.97, 0.99, 0.94)
            } else {
                card_bg
            };
            let theme_fg = if self.dark {
                rgba(0.08, 0.09, 0.13, 0.96)
            } else {
                fg
            };
            let theme_sub_fg = if self.dark {
                rgba(0.32, 0.35, 0.42, 0.94)
            } else {
                sub_fg
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&theme_bg, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: theme_r, radiusX: 13.0, radiusY: 13.0 },
                    &b,
                );
            }
            let t_dot = D2D_RECT_F {
                left: theme_r.left + 9.0,
                top: theme_r.top + 10.0,
                right: theme_r.left + 35.0,
                bottom: theme_r.top + 36.0,
            };
            let t_dot_col = if self.dark {
                rgba(0.14, 0.15, 0.20, 0.94)
            } else {
                rgba(0.98, 0.62, 0.14, 0.96)
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&t_dot_col, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: t_dot, radiusX: 13.0, radiusY: 13.0 },
                    &b,
                );
            }
            draw_cc_icon(&dc, &CcControl::ThemeTile, t_dot, rgba(1.0, 1.0, 1.0, 0.98));
            if let Ok(fb) = dc.CreateSolidColorBrush(&theme_fg, None) {
                let tw = to_wide("Chế độ tối");
                dc.DrawText(
                    &tw[..tw.len().saturating_sub(1)],
                    &self.title_fmt,
                    &D2D_RECT_F { left: theme_r.left + 42.0, top: theme_r.top + 5.0, right: theme_r.right - 6.0, bottom: theme_r.top + 23.0 },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }
            if let Ok(sb) = dc.CreateSolidColorBrush(&theme_sub_fg, None) {
                let sw = to_wide(if self.dark { "Bật" } else { "Tắt" });
                dc.DrawText(
                    &sw[..sw.len().saturating_sub(1)],
                    &self.sub_fmt,
                    &D2D_RECT_F { left: theme_r.left + 42.0, top: theme_r.top + 22.0, right: theme_r.right - 6.0, bottom: theme_r.top + 40.0 },
                    &sb,
                    Default::default(),
                    Default::default(),
                );
            }
            self.hits.push((CcControl::ThemeTile, theme_r));
            y += 158.0;

            // === 3. Windows 11 Quick Features 3x3 Grid ===
            let quick_tiles = [
                (CcControl::ScreenshotTile, "Chụp màn hình"),
                (CcControl::FocusTile, "Tập trung"),
                (CcControl::NightLightTile, "Night Light"),
                (CcControl::ProjectTile, "Project"),
                (CcControl::CastTile, "Phản chiếu"),
                (CcControl::HotspotTile, "Hotspot"),
                (CcControl::AirplaneTile, "Máy bay"),
                (CcControl::EnergySaverTile, "Tiết kiệm pin"),
                (CcControl::LiveCaptionsTile, "Phụ đề trực tiếp"),
            ];
            let tile_w = 106.0_f32;
            let tile_h = 54.0_f32;
            let col_gap = 7.0_f32;
            let row_gap = 6.0_f32;

            for (idx, (ctrl, label)) in quick_tiles.into_iter().enumerate() {
                let col = idx % 3;
                let row = idx / 3;
                let tx = 12.0 + col as f32 * (tile_w + col_gap);
                let ty = y + row as f32 * (tile_h + row_gap);
                let tr = D2D_RECT_F {
                    left: tx,
                    top: ty,
                    right: tx + tile_w,
                    bottom: ty + tile_h,
                };
                if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: tr, radiusX: 11.0, radiusY: 11.0 },
                        &b,
                    );
                }
                let icon_box = D2D_RECT_F {
                    left: tx + (tile_w - 26.0) * 0.5,
                    top: ty + 6.0,
                    right: tx + (tile_w + 26.0) * 0.5,
                    bottom: ty + 32.0,
                };
                draw_cc_icon(&dc, &ctrl, icon_box, fg);
                if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                    let lw = to_wide(label);
                    dc.DrawText(
                        &lw[..lw.len().saturating_sub(1)],
                        &self.small_center_fmt,
                        &D2D_RECT_F { left: tx + 3.0, top: ty + 32.0, right: tx + tile_w - 3.0, bottom: ty + tile_h - 3.0 },
                        &fb,
                        Default::default(),
                        Default::default(),
                    );
                }
                self.hits.push((ctrl, tr));
            }
            y += 182.0;

            // === 4. Âm thanh (Sound Slider) + Display Settings & Audio Output Mixer ===
            let vol_card = D2D_RECT_F {
                left: 12.0,
                top: y,
                right: self.w_dips - 12.0,
                bottom: y + 64.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: vol_card, radiusX: 12.0, radiusY: 12.0 },
                    &b,
                );
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let lw = to_wide(&format!(
                    "Âm thanh  ({}%)",
                    (self.status.volume_percent * 100.0).round() as u32
                ));
                dc.DrawText(
                    &lw[..lw.len().saturating_sub(1)],
                    &self.title_fmt,
                    &D2D_RECT_F { left: vol_card.left + 12.0, top: vol_card.top + 6.0, right: vol_card.right - 96.0, bottom: vol_card.top + 24.0 },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }
            let disp_btn = D2D_RECT_F {
                left: vol_card.right - 88.0,
                top: vol_card.top + 5.0,
                right: vol_card.right - 10.0,
                bottom: vol_card.top + 24.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.52, 0.58, 0.22), None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: disp_btn, radiusX: 6.0, radiusY: 6.0 },
                    &b,
                );
            }
            if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                let dw = to_wide("Màn hình");
                dc.DrawText(&dw[..dw.len().saturating_sub(1)], &self.small_center_fmt, &disp_btn, &sb, Default::default(), Default::default());
            }
            self.hits.push((CcControl::DisplaySettingsBtn, disp_btn));

            let mute_r = D2D_RECT_F {
                left: vol_card.left + 8.0,
                top: vol_card.top + 30.0,
                right: vol_card.left + 36.0,
                bottom: vol_card.top + 56.0,
            };
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let it = to_wide(if self.status.muted { "🔇" } else { "🔊" });
                dc.DrawText(&it[..it.len().saturating_sub(1)], &self.center_fmt, &mute_r, &fb, Default::default(), Default::default());
            }
            self.hits.push((CcControl::MuteButton, mute_r));

            let out_btn = D2D_RECT_F {
                left: vol_card.right - 40.0,
                top: vol_card.top + 30.0,
                right: vol_card.right - 10.0,
                bottom: vol_card.top + 56.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.52, 0.58, 0.22), None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: out_btn, radiusX: 7.0, radiusY: 7.0 },
                    &b,
                );
            }
            draw_cc_icon(&dc, &CcControl::SoundOutputBtn, out_btn, fg);
            self.hits.push((CcControl::SoundOutputBtn, out_btn));

            self.vol_track = D2D_RECT_F {
                left: vol_card.left + 40.0,
                top: vol_card.top + 33.0,
                right: out_btn.left - 8.0,
                bottom: vol_card.top + 53.0,
            };
            draw_cc_slider(
                &dc,
                self.vol_track,
                if self.status.muted { 0.0 } else { self.status.volume_percent },
                if self.dark { rgba(1.0, 1.0, 1.0, 0.92) } else { accent },
            );
            self.hits.push((CcControl::VolumeSlider, self.vol_track));
            y += 72.0;

            // === 5. Background System Tray Strip (Real Icons + Expand Button `^`) ===
            let tray_card = D2D_RECT_F {
                left: 12.0,
                top: y,
                right: self.w_dips - 12.0,
                bottom: y + 50.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: tray_card, radiusX: 12.0, radiusY: 12.0 },
                    &b,
                );
            }
            let expand_r = D2D_RECT_F {
                left: tray_card.right - 38.0,
                top: tray_card.top + 10.0,
                right: tray_card.right - 8.0,
                bottom: tray_card.bottom - 10.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&rgba(0.5, 0.52, 0.58, 0.24), None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: expand_r, radiusX: 8.0, radiusY: 8.0 },
                    &b,
                );
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let cw = to_wide("▲");
                dc.DrawText(&cw[..cw.len().saturating_sub(1)], &self.small_center_fmt, &expand_r, &fb, Default::default(), Default::default());
            }
            self.hits.push((CcControl::OpenTrayPopupBtn, expand_r));

            if self.tray_items.is_empty() {
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let lw = to_wide("Khay ứng dụng chạy nền (trống)");
                    dc.DrawText(
                        &lw[..lw.len().saturating_sub(1)],
                        &self.sub_fmt,
                        &D2D_RECT_F { left: tray_card.left + 12.0, top: tray_card.top, right: expand_r.left - 8.0, bottom: tray_card.bottom },
                        &sb,
                        Default::default(),
                        Default::default(),
                    );
                }
            } else {
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let lw = to_wide(&format!("Khay ({})", self.total_tray_count));
                    dc.DrawText(
                        &lw[..lw.len().saturating_sub(1)],
                        &self.sub_fmt,
                        &D2D_RECT_F { left: tray_card.left + 10.0, top: tray_card.top, right: tray_card.left + 72.0, bottom: tray_card.bottom },
                        &sb,
                        Default::default(),
                        Default::default(),
                    );
                }
                let mut ix = tray_card.left + 72.0;
                for (idx, bmp_opt) in tray_bitmaps.iter().enumerate() {
                    if ix + 30.0 > expand_r.left - 4.0 {
                        break;
                    }
                    let slot_r = D2D_RECT_F {
                        left: ix,
                        top: tray_card.top + 9.0,
                        right: ix + 32.0,
                        bottom: tray_card.bottom - 9.0,
                    };
                    if let Some(bmp) = bmp_opt {
                        let ir = D2D_RECT_F {
                            left: slot_r.left + 4.0,
                            top: slot_r.top + 4.0,
                            right: slot_r.right - 4.0,
                            bottom: slot_r.bottom - 4.0,
                        };
                        dc.DrawBitmap(
                            bmp,
                            Some(&ir),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    }
                    self.hits.push((CcControl::TrayApp(idx), slot_r));
                    ix += 36.0;
                }
            }
            y += 58.0;

            // === 6. Footer: Cài đặt | Khóa | Khôi phục & Thoát ===
            let set_r = D2D_RECT_F { left: 12.0, top: y, right: 124.0, bottom: y + 36.0 };
            let lock_r = D2D_RECT_F { left: 130.0, top: y, right: 208.0, bottom: y + 36.0 };
            let quit_r = D2D_RECT_F { left: 214.0, top: y, right: self.w_dips - 12.0, bottom: y + 36.0 };
            if let Ok(b) = dc.CreateSolidColorBrush(&card_bg, None) {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: set_r, radiusX: 9.0, radiusY: 9.0 }, &b);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: lock_r, radiusX: 9.0, radiusY: 9.0 }, &b);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: quit_r, radiusX: 9.0, radiusY: 9.0 }, &b);
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let sw = to_wide("⚙ Cài đặt");
                dc.DrawText(&sw[..sw.len().saturating_sub(1)], &self.center_fmt, &set_r, &fb, Default::default(), Default::default());
                let lw = to_wide("🔒 Khóa");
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
        if *ctrl == CcControl::VolumeSlider {
            let t = ((x_dips - self.vol_track.left)
                / (self.vol_track.right - self.vol_track.left).max(1.0))
            .clamp(0.0, 1.0);
            set_master_volume(t);
            self.status.volume_percent = t;
            self.status.muted = t < 0.01;
            self.render();
        }
    }

    fn on_mouse_down(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        for (ctrl, r) in self.hits.clone() {
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                match ctrl {
                    CcControl::VolumeSlider => {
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
                    CcControl::WifiTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_A]);
                    }
                    CcControl::BluetoothTile => {
                        self.hide();
                        open_bluetooth_settings();
                    }
                    CcControl::NearbyShareTile => {
                        self.hide();
                        open_nearby_sharing_settings();
                    }
                    CcControl::MediaPrevBtn => {
                        send_key_chord(&[VK_MEDIA_PREV_TRACK]);
                    }
                    CcControl::MediaPlayPauseBtn => {
                        send_key_chord(&[VK_MEDIA_PLAY_PAUSE]);
                    }
                    CcControl::MediaNextBtn => {
                        send_key_chord(&[VK_MEDIA_NEXT_TRACK]);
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
                    CcControl::ScreenshotTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_LSHIFT, VK_S]);
                    }
                    CcControl::FocusTile => {
                        self.hide();
                        open_focus_settings();
                    }
                    CcControl::NightLightTile => {
                        self.hide();
                        open_night_light_settings();
                    }
                    CcControl::ProjectTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_P]);
                    }
                    CcControl::CastTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_K]);
                    }
                    CcControl::HotspotTile => {
                        self.hide();
                        open_hotspot_settings();
                    }
                    CcControl::AirplaneTile => {
                        self.hide();
                        open_airplane_settings();
                    }
                    CcControl::EnergySaverTile => {
                        self.hide();
                        open_energy_saver_settings();
                    }
                    CcControl::LiveCaptionsTile => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_LCONTROL, VK_L]);
                    }
                    CcControl::DisplaySettingsBtn => {
                        self.hide();
                        open_display_settings();
                    }
                    CcControl::MuteButton => {
                        toggle_mute();
                        if let Some((v, m)) = get_master_volume() {
                            self.status.volume_percent = v;
                            self.status.muted = m;
                        }
                        self.render();
                    }
                    CcControl::SoundOutputBtn => {
                        self.hide();
                        send_key_chord(&[VK_LWIN, VK_LCONTROL, VK_V]);
                    }
                    CcControl::TrayApp(idx) => {
                        if let Some((item, _)) = self.tray_items.get(idx).cloned() {
                            self.hide();
                            self.emit(UiCommand::ActivateTrayApp(item));
                        }
                    }
                    CcControl::OpenTrayPopupBtn => {
                        let ax = self.anchor_x;
                        let ay = self.anchor_y;
                        self.hide();
                        self.emit(UiCommand::OpenTrayPopup {
                            screen_x: ax,
                            screen_y: ay,
                        });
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

fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut)
    } else {
        s.to_string()
    }
}

unsafe fn draw_cc_icon(
    dc: &ID2D1DeviceContext,
    ctrl: &CcControl,
    box_r: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    let Ok(b) = dc.CreateSolidColorBrush(&color, None) else {
        return;
    };
    let cx = (box_r.left + box_r.right) * 0.5;
    let cy = (box_r.top + box_r.bottom) * 0.5;

    match ctrl {
        CcControl::WifiTile => {
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy + 4.5 }, radiusX: 1.5, radiusY: 1.5 }, &b);
            dc.DrawLine(D2D_POINT_2F { x: cx - 3.6, y: cy + 1.2 }, D2D_POINT_2F { x: cx, y: cy - 0.6 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx, y: cy - 0.6 }, D2D_POINT_2F { x: cx + 3.6, y: cy + 1.2 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 6.2, y: cy - 1.6 }, D2D_POINT_2F { x: cx - 2.2, y: cy - 4.0 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 2.2, y: cy - 4.0 }, D2D_POINT_2F { x: cx + 2.2, y: cy - 4.0 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx + 2.2, y: cy - 4.0 }, D2D_POINT_2F { x: cx + 6.2, y: cy - 1.6 }, &b, 1.5, None);
        }
        CcControl::BluetoothTile => {
            let top = D2D_POINT_2F { x: cx, y: cy - 6.0 };
            let bot = D2D_POINT_2F { x: cx, y: cy + 6.0 };
            let r_top = D2D_POINT_2F { x: cx + 4.0, y: cy - 3.0 };
            let r_bot = D2D_POINT_2F { x: cx + 4.0, y: cy + 3.0 };
            let l_top = D2D_POINT_2F { x: cx - 3.6, y: cy - 2.8 };
            let l_bot = D2D_POINT_2F { x: cx - 3.6, y: cy + 2.8 };
            dc.DrawLine(top, bot, &b, 1.5, None);
            dc.DrawLine(top, r_top, &b, 1.5, None);
            dc.DrawLine(r_top, l_bot, &b, 1.5, None);
            dc.DrawLine(l_top, r_bot, &b, 1.5, None);
            dc.DrawLine(r_bot, bot, &b, 1.5, None);
        }
        CcControl::NearbyShareTile => {
            // Concentric share broadcast rings + arrow tip
            dc.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 5.5, radiusY: 5.5 }, &b, 1.3, None);
            dc.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 2.6, radiusY: 2.6 }, &b, 1.3, None);
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy + 5.2 }, radiusX: 1.5, radiusY: 1.5 }, &b);
        }
        CcControl::ThemeTile => {
            dc.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 4.5, radiusY: 4.5 }, &b, 1.6, None);
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx - 1.4, y: cy }, radiusX: 2.0, radiusY: 3.4 }, &b);
        }
        CcControl::ScreenshotTile => {
            // Camera / Snipping frame with viewfinder corners
            let frame = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 6.8, top: cy - 5.0, right: cx + 6.8, bottom: cy + 5.0 },
                radiusX: 2.0,
                radiusY: 2.0,
            };
            dc.DrawRoundedRectangle(&frame, &b, 1.4, None);
            dc.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 2.3, radiusY: 2.3 }, &b, 1.3, None);
        }
        CcControl::FocusTile => {
            // Crescent moon focus icon
            dc.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 5.2, radiusY: 5.2 }, &b, 1.6, None);
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx - 1.5, y: cy + 0.5 }, radiusX: 2.2, radiusY: 3.4 }, &b);
        }
        CcControl::NightLightTile => {
            dc.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 3.3, radiusY: 3.3 }, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx, y: cy - 6.4 }, D2D_POINT_2F { x: cx, y: cy - 4.8 }, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx, y: cy + 4.8 }, D2D_POINT_2F { x: cx, y: cy + 6.4 }, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 6.4, y: cy }, D2D_POINT_2F { x: cx - 4.8, y: cy }, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx + 4.8, y: cy }, D2D_POINT_2F { x: cx + 6.4, y: cy }, &b, 1.4, None);
        }
        CcControl::ProjectTile => {
            // Dual overlapping display screens
            let s1 = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 7.0, top: cy - 5.0, right: cx + 1.5, bottom: cy + 2.0 },
                radiusX: 1.5,
                radiusY: 1.5,
            };
            let s2 = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 1.5, top: cy - 2.0, right: cx + 7.0, bottom: cy + 5.0 },
                radiusX: 1.5,
                radiusY: 1.5,
            };
            dc.DrawRoundedRectangle(&s1, &b, 1.4, None);
            dc.DrawRoundedRectangle(&s2, &b, 1.4, None);
        }
        CcControl::CastTile => {
            let screen = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 6.5, top: cy - 4.8, right: cx + 6.5, bottom: cy + 3.2 },
                radiusX: 1.8,
                radiusY: 1.8,
            };
            dc.DrawRoundedRectangle(&screen, &b, 1.4, None);
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx - 3.8, y: cy + 1.0 }, radiusX: 1.2, radiusY: 1.2 }, &b);
            dc.DrawLine(D2D_POINT_2F { x: cx - 2.4, y: cy + 5.4 }, D2D_POINT_2F { x: cx + 2.4, y: cy + 5.4 }, &b, 1.5, None);
        }
        CcControl::HotspotTile => {
            // Antenna / Hotspot tower with waves
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy - 1.0 }, radiusX: 1.6, radiusY: 1.6 }, &b);
            dc.DrawLine(D2D_POINT_2F { x: cx, y: cy + 0.5 }, D2D_POINT_2F { x: cx, y: cy + 6.0 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 4.8, y: cy - 3.5 }, D2D_POINT_2F { x: cx - 4.8, y: cy + 1.5 }, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx + 4.8, y: cy - 3.5 }, D2D_POINT_2F { x: cx + 4.8, y: cy + 1.5 }, &b, 1.4, None);
        }
        CcControl::AirplaneTile => {
            // Crisp airplane silhouette lines
            dc.DrawLine(D2D_POINT_2F { x: cx - 6.5, y: cy }, D2D_POINT_2F { x: cx + 6.5, y: cy }, &b, 1.6, None);
            dc.DrawLine(D2D_POINT_2F { x: cx + 0.5, y: cy }, D2D_POINT_2F { x: cx - 2.5, y: cy - 5.5 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx + 0.5, y: cy }, D2D_POINT_2F { x: cx - 2.5, y: cy + 5.5 }, &b, 1.5, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 5.0, y: cy }, D2D_POINT_2F { x: cx - 6.6, y: cy - 2.6 }, &b, 1.3, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 5.0, y: cy }, D2D_POINT_2F { x: cx - 6.6, y: cy + 2.6 }, &b, 1.3, None);
        }
        CcControl::EnergySaverTile => {
            // Battery + leaf/bolt mark
            let bat = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 6.8, top: cy - 4.0, right: cx + 5.0, bottom: cy + 4.0 },
                radiusX: 1.8,
                radiusY: 1.8,
            };
            dc.DrawRoundedRectangle(&bat, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx + 6.5, y: cy - 1.8 }, D2D_POINT_2F { x: cx + 6.5, y: cy + 1.8 }, &b, 1.6, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 2.5, y: cy + 1.5 }, D2D_POINT_2F { x: cx + 1.5, y: cy - 1.8 }, &b, 1.4, None);
        }
        CcControl::LiveCaptionsTile => {
            // Captions box with subtitle bars
            let cap = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 6.8, top: cy - 4.8, right: cx + 6.8, bottom: cy + 4.8 },
                radiusX: 1.8,
                radiusY: 1.8,
            };
            dc.DrawRoundedRectangle(&cap, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 4.2, y: cy - 1.2 }, D2D_POINT_2F { x: cx + 1.2, y: cy - 1.2 }, &b, 1.4, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 4.2, y: cy + 1.8 }, D2D_POINT_2F { x: cx + 4.2, y: cy + 1.8 }, &b, 1.4, None);
        }
        CcControl::SoundOutputBtn => {
            // Equalizer / Audio Output sliders icon
            dc.DrawLine(D2D_POINT_2F { x: cx - 5.5, y: cy - 3.0 }, D2D_POINT_2F { x: cx + 5.5, y: cy - 3.0 }, &b, 1.3, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 5.5, y: cy + 3.0 }, D2D_POINT_2F { x: cx + 5.5, y: cy + 3.0 }, &b, 1.3, None);
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + 1.5, y: cy - 3.0 }, radiusX: 1.8, radiusY: 1.8 }, &b);
            dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx - 1.8, y: cy + 3.0 }, radiusX: 1.8, radiusY: 1.8 }, &b);
        }
        _ => {}
    }
}

unsafe fn draw_cc_slider(
    dc: &ID2D1DeviceContext,
    r: D2D_RECT_F,
    t: f32,
    fill_col: D2D1_COLOR_F,
) {
    let h = (r.bottom - r.top).max(6.0);
    let cy = (r.top + r.bottom) * 0.5;
    let track = D2D_RECT_F {
        left: r.left,
        top: cy - 3.5,
        right: r.right,
        bottom: cy + 3.5,
    };
    if let Ok(tb) = dc.CreateSolidColorBrush(&rgba(0.5, 0.5, 0.56, 0.34), None) {
        dc.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: track, radiusX: 3.5, radiusY: 3.5 },
            &tb,
        );
    }
    let kx = r.left + (r.right - r.left) * t.clamp(0.0, 1.0);
    let fill = D2D_RECT_F {
        left: r.left,
        top: cy - 3.5,
        right: kx.max(r.left + 4.0),
        bottom: cy + 3.5,
    };
    if let Ok(fb) = dc.CreateSolidColorBrush(&fill_col, None) {
        dc.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: fill, radiusX: 3.5, radiusY: 3.5 },
            &fb,
        );
    }
    let kr = (h * 0.42).clamp(6.5, 8.5);
    if let Ok(kb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.98), None) {
        dc.FillEllipse(
            &D2D1_ELLIPSE { point: D2D_POINT_2F { x: kx, y: cy }, radiusX: kr, radiusY: kr },
            &kb,
        );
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
