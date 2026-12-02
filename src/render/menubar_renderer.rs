use super::{rgba, CompositionSurface, GpuContext};
use crate::platform::system_info::SystemStatus;
use crate::platform::to_wide;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuBarAction {
    AppleSystemMenu,
    ActiveAppMenu,
    FileMenu,
    WindowMenu,
    TrayOverflow,
    InputLanguage,
    WifiStatus,
    VolumeControl,
    SearchSpotlight,
    ControlCenter,
    ClockNotification,
}

#[derive(Debug, Clone)]
pub struct MenuBarHitItem {
    pub action: MenuBarAction,
    pub rect: D2D_RECT_F,
}

pub struct MenuBarRenderer {
    bold_fmt: IDWriteTextFormat,
    regular_fmt: IDWriteTextFormat,
    center_fmt: IDWriteTextFormat,
}

impl MenuBarRenderer {
    pub fn new(gpu: &GpuContext) -> windows::core::Result<Self> {
        let bold_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 13.0)?;
        let regular_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 12.5)?;
        let center_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_NORMAL, 12.5)?;
        unsafe {
            let _ = bold_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = bold_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = regular_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = regular_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = center_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = center_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        Ok(Self {
            bold_fmt,
            regular_fmt,
            center_fmt,
        })
    }

    pub fn render(
        &self,
        surface: &mut CompositionSurface,
        w_dips: f32,
        h_dips: f32,
        dark: bool,
        is_active_monitor: bool,
        active_app_name: &str,
        status: &SystemStatus,
        clock_24h: bool,
        clock_seconds: bool,
        hovered_action: Option<MenuBarAction>,
    ) -> Vec<MenuBarHitItem> {
        let mut hits = Vec::new();
        let dc = surface.d2d_context.clone();
        let alpha_mult = if is_active_monitor { 1.0 } else { 0.65 };

        let bg = if dark {
            rgba(0.09, 0.09, 0.12, 0.56)
        } else {
            rgba(0.96, 0.96, 0.98, 0.62)
        };
        let fg = if dark {
            rgba(0.97, 0.97, 0.99, 0.96 * alpha_mult)
        } else {
            rgba(0.08, 0.08, 0.11, 0.94 * alpha_mult)
        };
        let hover_bg = if dark {
            rgba(1.0, 1.0, 1.0, 0.15)
        } else {
            rgba(0.0, 0.0, 0.0, 0.10)
        };
        let bottom_border = if dark {
            rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            rgba(0.0, 0.0, 0.0, 0.10)
        };

        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            if let Ok(bg_b) = dc.CreateSolidColorBrush(&bg, None) {
                dc.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: w_dips,
                        bottom: h_dips,
                    },
                    &bg_b,
                );
            }
            if let Ok(line_b) = dc.CreateSolidColorBrush(&bottom_border, None) {
                dc.DrawLine(
                    D2D_POINT_2F { x: 0.0, y: h_dips - 0.5 },
                    D2D_POINT_2F { x: w_dips, y: h_dips - 0.5 },
                    &line_b,
                    1.0,
                    None,
                );
            }

            let Ok(fg_b) = dc.CreateSolidColorBrush(&fg, None) else {
                let _ = dc.EndDraw(None, None);
                return hits;
            };
            let hover_b = dc.CreateSolidColorBrush(&hover_bg, None).ok();

            // === LEFT SIDE: System Logo + Bold Active App Name + Standard macOS Menus ===
            let mut x = 10.0_f32;

            // 1. OS / macOS System Logo Pill
            let logo_rect = D2D_RECT_F {
                left: x,
                top: 2.0,
                right: x + 32.0,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::AppleSystemMenu) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: logo_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            // Crisp geometric stylized emblem (4-quadrant rounded diamond/macOS mark)
            let cx = x + 16.0;
            let cy = h_dips * 0.5;
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy + 0.5 },
                    radiusX: 5.8,
                    radiusY: 6.2,
                },
                &fg_b,
            );
            // Tiny leaf accent on top
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx + 1.5, y: cy - 7.0 },
                    radiusX: 2.2,
                    radiusY: 1.5,
                },
                &fg_b,
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::AppleSystemMenu,
                rect: logo_rect,
            });
            x += 36.0;

            // 2. Bold Active App Name
            let app_label = if active_app_name.is_empty() {
                "Finder"
            } else {
                active_app_name
            };
            let app_w = (app_label.chars().count() as f32 * 7.6 + 18.0).clamp(58.0, 220.0);
            let app_rect = D2D_RECT_F {
                left: x,
                top: 2.0,
                right: x + app_w,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::ActiveAppMenu) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: app_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let text_r = D2D_RECT_F {
                left: app_rect.left + 8.0,
                top: 0.0,
                right: app_rect.right - 4.0,
                bottom: h_dips,
            };
            let wide = to_wide(app_label);
            dc.DrawText(
                &wide[..wide.len().saturating_sub(1)],
                &self.bold_fmt,
                &text_r,
                &fg_b,
                Default::default(),
                Default::default(),
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::ActiveAppMenu,
                rect: app_rect,
            });
            x += app_w + 2.0;

            // 3. Quick standard macOS menu items ("File", "Window")
            for (label, action) in [("File", MenuBarAction::FileMenu), ("Window", MenuBarAction::WindowMenu)] {
                let mw = label.len() as f32 * 7.5 + 16.0;
                let mr = D2D_RECT_F {
                    left: x,
                    top: 2.0,
                    right: x + mw,
                    bottom: h_dips - 2.0,
                };
                if hovered_action == Some(action) {
                    if let Some(hb) = &hover_b {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: mr, radiusX: 5.0, radiusY: 5.0 },
                            hb,
                        );
                    }
                }
                let w = to_wide(label);
                dc.DrawText(
                    &w[..w.len().saturating_sub(1)],
                    &self.regular_fmt,
                    &mr,
                    &fg_b,
                    Default::default(),
                    Default::default(),
                );
                hits.push(MenuBarHitItem { action, rect: mr });
                x += mw + 2.0;
            }

            // === RIGHT SIDE: Clock, Control Center, Search, Battery, Wi-Fi, Volume, IME, Tray Overflow ===
            let mut rx = w_dips - 10.0;

            // 1. Clock & Date (macOS format: "Wed Dec 2  14:35")
            let clock_str = format_macos_local_clock(clock_24h, clock_seconds);
            let clock_w = (clock_str.len() as f32 * 7.1 + 14.0).max(115.0);
            let clock_rect = D2D_RECT_F {
                left: rx - clock_w,
                top: 2.0,
                right: rx,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::ClockNotification) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: clock_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let cw = to_wide(&clock_str);
            dc.DrawText(
                &cw[..cw.len().saturating_sub(1)],
                &self.regular_fmt,
                &clock_rect,
                &fg_b,
                Default::default(),
                Default::default(),
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::ClockNotification,
                rect: clock_rect,
            });
            rx -= clock_w + 4.0;

            // 2. macOS Control Center (two mini toggle switches icon!)
            let cc_w = 30.0_f32;
            let cc_rect = D2D_RECT_F {
                left: rx - cc_w,
                top: 2.0,
                right: rx,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::ControlCenter) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: cc_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let ccx = (cc_rect.left + cc_rect.right) * 0.5;
            // Top mini switch
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ccx - 7.0, top: 8.0, right: ccx + 7.0, bottom: 13.0 },
                    radiusX: 2.5,
                    radiusY: 2.5,
                },
                &fg_b,
                1.2,
                None,
            );
            dc.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: ccx - 4.0, y: 10.5 }, radiusX: 1.8, radiusY: 1.8 },
                &fg_b,
            );
            // Bottom mini switch
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ccx - 7.0, top: 15.0, right: ccx + 7.0, bottom: 20.0 },
                    radiusX: 2.5,
                    radiusY: 2.5,
                },
                &fg_b,
                1.2,
                None,
            );
            dc.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: ccx + 4.0, y: 17.5 }, radiusX: 1.8, radiusY: 1.8 },
                &fg_b,
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::ControlCenter,
                rect: cc_rect,
            });
            rx -= cc_w + 3.0;

            // 3. Spotlight / Search (magnifying glass)
            let search_w = 28.0_f32;
            let search_rect = D2D_RECT_F {
                left: rx - search_w,
                top: 2.0,
                right: rx,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::SearchSpotlight) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: search_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let scx = (search_rect.left + search_rect.right) * 0.5 - 1.5;
            let scy = h_dips * 0.5 - 1.5;
            dc.DrawEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: scx, y: scy }, radiusX: 4.8, radiusY: 4.8 },
                &fg_b,
                1.5,
                None,
            );
            dc.DrawLine(
                D2D_POINT_2F { x: scx + 3.5, y: scy + 3.5 },
                D2D_POINT_2F { x: scx + 7.0, y: scy + 7.0 },
                &fg_b,
                1.6,
                None,
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::SearchSpotlight,
                rect: search_rect,
            });
            rx -= search_w + 3.0;

            // 4. Volume indicator
            let vol_label = if status.muted || status.volume_percent < 0.01 {
                "🔇".to_string()
            } else {
                format!("🔊 {}%", (status.volume_percent * 100.0).round() as u32)
            };
            let vol_w = 54.0_f32;
            let vol_rect = D2D_RECT_F {
                left: rx - vol_w,
                top: 2.0,
                right: rx,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::VolumeControl) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: vol_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let vw = to_wide(&vol_label);
            dc.DrawText(
                &vw[..vw.len().saturating_sub(1)],
                &self.center_fmt,
                &vol_rect,
                &fg_b,
                Default::default(),
                Default::default(),
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::VolumeControl,
                rect: vol_rect,
            });
            rx -= vol_w + 3.0;

            // 5. Wi-Fi / Network indicator
            let wifi_text = if status.wifi_connected {
                "Wi-Fi"
            } else {
                "Net"
            };
            let wifi_w = 44.0_f32;
            let wifi_rect = D2D_RECT_F {
                left: rx - wifi_w,
                top: 2.0,
                right: rx,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::WifiStatus) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: wifi_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let ww = to_wide(wifi_text);
            dc.DrawText(
                &ww[..ww.len().saturating_sub(1)],
                &self.center_fmt,
                &wifi_rect,
                &fg_b,
                Default::default(),
                Default::default(),
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::WifiStatus,
                rect: wifi_rect,
            });
            rx -= wifi_w + 3.0;

            // 6. Battery indicator (only on laptops with battery)
            if status.has_battery {
                let bat_str = if status.battery_charging {
                    format!("⚡{}%", status.battery_percent)
                } else {
                    format!("🔋{}%", status.battery_percent)
                };
                let bat_w = 50.0_f32;
                let bat_rect = D2D_RECT_F {
                    left: rx - bat_w,
                    top: 2.0,
                    right: rx,
                    bottom: h_dips - 2.0,
                };
                let bw = to_wide(&bat_str);
                dc.DrawText(
                    &bw[..bw.len().saturating_sub(1)],
                    &self.center_fmt,
                    &bat_rect,
                    &fg_b,
                    Default::default(),
                    Default::default(),
                );
                rx -= bat_w + 3.0;
            }

            // 7. Input language badge (ENG / VIE)
            let lang_w = 38.0_f32;
            let lang_rect = D2D_RECT_F {
                left: rx - lang_w,
                top: 3.0,
                right: rx,
                bottom: h_dips - 3.0,
            };
            if hovered_action == Some(MenuBarAction::InputLanguage) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: lang_rect, radiusX: 4.0, radiusY: 4.0 },
                        hb,
                    );
                }
            }
            let lw = to_wide(&status.input_lang);
            dc.DrawText(
                &lw[..lw.len().saturating_sub(1)],
                &self.center_fmt,
                &lang_rect,
                &fg_b,
                Default::default(),
                Default::default(),
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::InputLanguage,
                rect: lang_rect,
            });
            rx -= lang_w + 4.0;

            // 8. System Tray Overflow chevron (`‹` to access UniKey, Discord, Zalo, VPN, etc.)
            let tray_w = 26.0_f32;
            let tray_rect = D2D_RECT_F {
                left: rx - tray_w,
                top: 2.0,
                right: rx,
                bottom: h_dips - 2.0,
            };
            if hovered_action == Some(MenuBarAction::TrayOverflow) {
                if let Some(hb) = &hover_b {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: tray_rect, radiusX: 5.0, radiusY: 5.0 },
                        hb,
                    );
                }
            }
            let tw = to_wide("▴");
            dc.DrawText(
                &tw[..tw.len().saturating_sub(1)],
                &self.center_fmt,
                &tray_rect,
                &fg_b,
                Default::default(),
                Default::default(),
            );
            hits.push(MenuBarHitItem {
                action: MenuBarAction::TrayOverflow,
                rect: tray_rect,
            });

            let _ = dc.EndDraw(None, None);
        }

        hits
    }
}

fn format_macos_local_clock(clock_24h: bool, show_seconds: bool) -> String {
    let st = unsafe { GetLocalTime() };
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let day_name = DAYS.get(st.wDayOfWeek as usize).copied().unwrap_or("Mon");
    let month_name = MONTHS
        .get(st.wMonth.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("Jan");

    if clock_24h {
        if show_seconds {
            format!(
                "{} {} {}  {:02}:{:02}:{:02}",
                day_name, month_name, st.wDay, st.wHour, st.wMinute, st.wSecond
            )
        } else {
            format!(
                "{} {} {}  {:02}:{:02}",
                day_name, month_name, st.wDay, st.wHour, st.wMinute
            )
        }
    } else {
        let (h12, ampm) = match st.wHour {
            0 => (12, "AM"),
            1..=11 => (st.wHour, "AM"),
            12 => (12, "PM"),
            h => (h - 12, "PM"),
        };
        if show_seconds {
            format!(
                "{} {} {}  {}:{:02}:{:02} {}",
                day_name, month_name, st.wDay, h12, st.wMinute, st.wSecond, ampm
            )
        } else {
            format!(
                "{} {} {}  {}:{:02} {}",
                day_name, month_name, st.wDay, h12, st.wMinute, ampm
            )
        }
    }
}
