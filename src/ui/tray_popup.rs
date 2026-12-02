use crate::platform::icon_extractor::{
    extract_icon_for_app, generate_fallback_squircle_icon, IconImage,
};
use crate::platform::tray_bridge::{
    find_best_app_window_for_item, list_tray_icons, open_native_tray_overflow, TrayAppItem,
};
use crate::platform::window_tracker::query_process_aumid;
use crate::platform::{to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::{rgba, CompositionSurface, GpuContext};
use crate::ui::{UiCommand, WM_MACDOCK_COMMAND};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_USERDATA, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

struct TrayPopupEntry {
    item: TrayAppItem,
    icon: IconImage,
    is_fallback: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrayHit {
    App(usize),
    NativeOverflow,
}

/// Floating macOS-style System Tray overflow grid popup (shows all hidden & visible background tray apps
/// like NVIDIA, Antigravity, Garena, EVKey, IDM, FxSound, OneDrive, UniKey, KeePass, Telegram right above the Dock!).
pub struct TrayPopup {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    title_fmt: IDWriteTextFormat,
    pill_fmt: IDWriteTextFormat,
    label_fmt: IDWriteTextFormat,
    mono_fmt: IDWriteTextFormat,
    empty_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    entries: Vec<TrayPopupEntry>,
    hits: Vec<(TrayHit, D2D_RECT_F)>,
    hovered: Option<TrayHit>,
    dark: bool,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
}

impl TrayPopup {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0)?;
        let pill_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 10.5)?;
        let label_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 10.0)?;
        let mono_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 13.0)?;
        let empty_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 12.0)?;
        unsafe {
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = pill_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = pill_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = mono_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = mono_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = empty_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = empty_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        let cls = to_wide("MacDockTrayOverflowPopupClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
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
                title_fmt,
                pill_fmt,
                label_fmt,
                mono_fmt,
                empty_fmt,
                cmd_queue,
                entries: Vec::new(),
                hits: Vec::new(),
                hovered: None,
                dark: true,
                dpi_scale: 1.0,
                w_dips: 332.0,
                h_dips: 170.0,
                visible: false,
            });
            let ptr = &mut *popup as *mut TrayPopup as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(popup)
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(
        &mut self,
        anchor_x: i32,
        anchor_y: i32,
        monitor_bounds: RectI,
        dpi: u32,
        dark: bool,
    ) {
        self.dark = dark;
        self.dpi_scale = (dpi as f32 / 96.0).max(1.0);
        self.hovered = None;

        let raw_items = list_tray_icons();
        self.entries = raw_items
            .into_iter()
            .take(24)
            .map(|item| {
                let aumid = query_process_aumid(item.pid);
                let fb_hwnd = find_best_app_window_for_item(&item);
                let extracted = if !item.exe_path.is_empty() || aumid.is_some() || fb_hwnd.is_some()
                {
                    extract_icon_for_app(&item.exe_path, aumid.as_deref(), fb_hwnd)
                } else {
                    None
                };
                match extracted {
                    Some(icon) => TrayPopupEntry {
                        item,
                        icon,
                        is_fallback: false,
                    },
                    None => {
                        let icon = generate_fallback_squircle_icon(&item.name);
                        TrayPopupEntry {
                            item,
                            icon,
                            is_fallback: true,
                        }
                    }
                }
            })
            .collect();

        let cols = 4usize;
        let cell_w = 74.0_f32;
        let cell_h = 64.0_f32;
        let gap = 6.0_f32;
        let pad = 12.0_f32;
        let header_h = 34.0_f32;
        let footer_h = 22.0_f32;
        let rows = if self.entries.is_empty() {
            1usize
        } else {
            (self.entries.len() + cols - 1) / cols
        };

        self.w_dips = pad * 2.0 + cols as f32 * cell_w + (cols - 1) as f32 * gap;
        self.h_dips = header_h
            + pad
            + rows as f32 * cell_h
            + (rows.saturating_sub(1)) as f32 * gap
            + 8.0
            + footer_h;

        let w_px = (self.w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (self.h_dips * self.dpi_scale).ceil() as i32;

        let x = (anchor_x - w_px / 2).clamp(
            monitor_bounds.left + 10,
            (monitor_bounds.right - w_px - 10).max(monitor_bounds.left + 10),
        );
        let y = (anchor_y - h_px - 12).clamp(
            monitor_bounds.top + 10,
            (monitor_bounds.bottom - h_px - 10).max(monitor_bounds.top + 10),
        );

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
            self.hovered = None;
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

        let bitmaps: Vec<_> = self
            .entries
            .iter()
            .map(|e| surf.create_bitmap(&e.icon))
            .collect();

        let dc = surf.d2d_context.clone();
        let bg = if self.dark {
            rgba(0.12, 0.12, 0.15, 0.88)
        } else {
            rgba(0.96, 0.96, 0.98, 0.94)
        };
        let border = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.20)
        } else {
            rgba(0.0, 0.0, 0.0, 0.13)
        };
        let fg = if self.dark {
            rgba(0.96, 0.97, 0.99, 0.96)
        } else {
            rgba(0.08, 0.09, 0.13, 0.96)
        };
        let sub_fg = if self.dark {
            rgba(0.68, 0.70, 0.76, 0.92)
        } else {
            rgba(0.40, 0.42, 0.48, 0.92)
        };
        let hover_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            rgba(0.0, 0.0, 0.0, 0.08)
        };
        let pill_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            rgba(0.0, 0.0, 0.0, 0.06)
        };

        let header_title = match self.hovered {
            Some(TrayHit::App(idx)) => self
                .entries
                .get(idx)
                .map(|e| {
                    if !e.item.tooltip.is_empty() {
                        e.item.tooltip.clone()
                    } else {
                        e.item.name.clone()
                    }
                })
                .unwrap_or_else(|| format!("Khay hệ thống ({})", self.entries.len())),
            Some(TrayHit::NativeOverflow) => "Mở khay Windows gốc (Win+B)".to_string(),
            None => format!("Khay hệ thống ({})", self.entries.len()),
        };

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

            // Header bar: hovered app name / count + native Windows Tray button
            let native_btn = D2D_RECT_F {
                left: self.w_dips - 74.0,
                top: 8.0,
                right: self.w_dips - 10.0,
                bottom: 28.0,
            };
            let btn_col = if self.hovered == Some(TrayHit::NativeOverflow) {
                hover_bg
            } else {
                pill_bg
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&btn_col, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: native_btn,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &b,
                );
            }
            if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                let nw = to_wide("Win Tray");
                dc.DrawText(
                    &nw[..nw.len().saturating_sub(1)],
                    &self.pill_fmt,
                    &native_btn,
                    &sb,
                    Default::default(),
                    Default::default(),
                );
            }
            self.hits.push((TrayHit::NativeOverflow, native_btn));

            if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                let title_disp = if header_title.chars().count() > 30 {
                    let cut: String = header_title.chars().take(29).collect();
                    format!("{}…", cut)
                } else {
                    header_title
                };
                let tw = to_wide(&title_disp);
                dc.DrawText(
                    &tw[..tw.len().saturating_sub(1)],
                    &self.title_fmt,
                    &D2D_RECT_F {
                        left: 12.0,
                        top: 6.0,
                        right: native_btn.left - 8.0,
                        bottom: 30.0,
                    },
                    &fb,
                    Default::default(),
                    Default::default(),
                );
            }

            // Subtle divider line below header
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawLine(
                    D2D_POINT_2F { x: 10.0, y: 34.0 },
                    D2D_POINT_2F {
                        x: self.w_dips - 10.0,
                        y: 34.0,
                    },
                    &b,
                    0.8,
                    None,
                );
            }

            if self.entries.is_empty() {
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let ew = to_wide("Không có ứng dụng chạy nền trong khay");
                    dc.DrawText(
                        &ew[..ew.len().saturating_sub(1)],
                        &self.empty_fmt,
                        &D2D_RECT_F {
                            left: 12.0,
                            top: 42.0,
                            right: self.w_dips - 12.0,
                            bottom: self.h_dips - 24.0,
                        },
                        &sb,
                        Default::default(),
                        Default::default(),
                    );
                }
            } else {
                let cols = 4usize;
                let cell_w = 74.0_f32;
                let cell_h = 64.0_f32;
                let gap = 6.0_f32;
                let start_x = 12.0_f32;
                let start_y = 44.0_f32;
                let icon_sz = 30.0_f32;

                for (idx, bmp_opt) in bitmaps.iter().enumerate() {
                    let col = idx % cols;
                    let row = idx / cols;
                    let x0 = start_x + col as f32 * (cell_w + gap);
                    let y0 = start_y + row as f32 * (cell_h + gap);
                    let cell_r = D2D_RECT_F {
                        left: x0,
                        top: y0,
                        right: x0 + cell_w,
                        bottom: y0 + cell_h,
                    };

                    let is_cell_hovered = self.hovered == Some(TrayHit::App(idx));

                    if is_cell_hovered {
                        if let Ok(hb) = dc.CreateSolidColorBrush(&hover_bg, None) {
                            dc.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect: cell_r,
                                    radiusX: 10.0,
                                    radiusY: 10.0,
                                },
                                &hb,
                            );
                        }
                    }

                    let ix = x0 + (cell_w - icon_sz) * 0.5;
                    let iy = y0 + 7.0;
                    let ir = D2D_RECT_F {
                        left: ix,
                        top: iy,
                        right: ix + icon_sz,
                        bottom: iy + icon_sz,
                    };
                    if let Some(bmp) = bmp_opt {
                        dc.DrawBitmap(
                            bmp,
                            Some(&ir),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    }

                    // If fallback squircle was used, overlay a crisp bold monogram letter so it is NEVER blank!
                    if let Some(entry) = self.entries.get(idx) {
                        if entry.is_fallback {
                            let mono: String = entry
                                .item
                                .name
                                .chars()
                                .find(|c| c.is_alphanumeric())
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_else(|| "?".into());
                            if let Ok(wb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.96), None) {
                                let mw = to_wide(&mono);
                                dc.DrawText(
                                    &mw[..mw.len().saturating_sub(1)],
                                    &self.mono_fmt,
                                    &ir,
                                    &wb,
                                    Default::default(),
                                    Default::default(),
                                );
                            }
                        }

                        // Always display crisp app name directly beneath each icon so all info is visible at a glance
                        let short_lbl = truncate_tile_label(&entry.item.name, 11);
                        let lbl_col = if is_cell_hovered { fg } else { sub_fg };
                        if let Ok(lb) = dc.CreateSolidColorBrush(&lbl_col, None) {
                            let lw = to_wide(&short_lbl);
                            dc.DrawText(
                                &lw[..lw.len().saturating_sub(1)],
                                &self.label_fmt,
                                &D2D_RECT_F {
                                    left: x0 + 2.0,
                                    top: y0 + 40.0,
                                    right: x0 + cell_w - 2.0,
                                    bottom: y0 + cell_h - 3.0,
                                },
                                &lb,
                                Default::default(),
                                Default::default(),
                            );
                        }
                    }

                    self.hits.push((TrayHit::App(idx), cell_r));
                }
            }

            // Subtle bottom hint bar
            let foot_y = self.h_dips - 22.0;
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawLine(
                    D2D_POINT_2F { x: 10.0, y: foot_y },
                    D2D_POINT_2F {
                        x: self.w_dips - 10.0,
                        y: foot_y,
                    },
                    &b,
                    0.6,
                    None,
                );
            }
            if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                let hw = to_wide("Click trái: Mở ứng dụng  ·  Chuột phải: Đóng / Tùy chọn");
                dc.DrawText(
                    &hw[..hw.len().saturating_sub(1)],
                    &self.label_fmt,
                    &D2D_RECT_F {
                        left: 8.0,
                        top: foot_y + 1.0,
                        right: self.w_dips - 8.0,
                        bottom: self.h_dips - 2.0,
                    },
                    &sb,
                    Default::default(),
                    Default::default(),
                );
            }

            let _ = dc.EndDraw(None, None);
        }
        surf.present(false);
    }

    fn on_mouse_move(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let next = self
            .hits
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(h, _)| *h);
        if next != self.hovered {
            self.hovered = next;
            self.render();
        }
    }

    fn on_click(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let hit = self
            .hits
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(h, _)| *h);

        match hit {
            Some(TrayHit::App(idx)) => {
                if let Some(entry) = self.entries.get(idx) {
                    let item = entry.item.clone();
                    self.hide();
                    self.emit(UiCommand::ActivateTrayApp(item));
                }
            }
            Some(TrayHit::NativeOverflow) => {
                self.hide();
                open_native_tray_overflow();
            }
            None => {}
        }
    }

    fn on_right_click(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let hit = self
            .hits
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(h, _)| *h);

        if let Some(TrayHit::App(idx)) = hit {
            if let Some(entry) = self.entries.get(idx) {
                let item = entry.item.clone();
                let mut pt = POINT { x: x_px, y: y_px };
                unsafe {
                    let _ = ClientToScreen(self.hwnd, &mut pt);
                }
                self.hide();
                self.emit(UiCommand::OpenTrayItemMenu {
                    item,
                    screen_x: pt.x,
                    screen_y: pt.y,
                });
            }
        }
    }
}

fn truncate_tile_label(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() > max_chars {
        let cut: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut)
    } else {
        trimmed.to_string()
    }
}

impl Drop for TrayPopup {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayPopup;
    if !ptr.is_null() {
        let popup = &mut *ptr;
        match msg {
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                popup.on_mouse_move(x, y);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                popup.on_click(x, y);
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                popup.on_right_click(x, y);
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
