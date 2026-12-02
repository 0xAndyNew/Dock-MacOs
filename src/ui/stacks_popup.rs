use crate::config::StackViewStyle;
use crate::platform::icon_extractor::{extract_icon_for_path, generate_fallback_squircle_icon, IconImage};
use crate::platform::{shell_open, to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::{rgba, CompositionSurface, GpuContext};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::SystemTime;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, RegisterClassW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA, HWND_TOPMOST,
    SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

struct StackEntry {
    name: String,
    path: String,
    icon: IconImage,
}

/// macOS Folder Stacks popup supporting both **Grid** and **Fan** curved layouts!
pub struct StacksPopup {
    hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    title_fmt: IDWriteTextFormat,
    item_fmt: IDWriteTextFormat,
    fan_fmt: IDWriteTextFormat,
    folder_name: String,
    folder_path: String,
    entries: Vec<StackEntry>,
    use_fan: bool,
    hits: Vec<(Option<usize>, D2D_RECT_F)>, // Some(idx) = open file, None = open folder in Explorer
    hovered_idx: Option<usize>,
    hover_open_explorer: bool,
    scroll_y: f32,
    dark: bool,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
}

impl StacksPopup {
    pub fn new(gpu: Rc<GpuContext>) -> windows::core::Result<Box<Self>> {
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5)?;
        let item_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 11.5)?;
        let fan_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 12.5)?;
        unsafe {
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = item_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = item_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fan_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = fan_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        let cls_name = to_wide("MacDockStacksPopupClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(stacks_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(cls_name.as_ptr()),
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
                gpu,
                surface: None,
                title_fmt,
                item_fmt,
                fan_fmt,
                folder_name: String::new(),
                folder_path: String::new(),
                entries: Vec::new(),
                use_fan: false,
                hits: Vec::new(),
                hovered_idx: None,
                hover_open_explorer: false,
                scroll_y: 0.0,
                dark: true,
                dpi_scale: 1.0,
                w_dips: 420.0,
                h_dips: 360.0,
                visible: false,
            });
            let ptr = &mut *popup as *mut StacksPopup as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(popup)
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(
        &mut self,
        folder_name: &str,
        folder_path: &str,
        style: StackViewStyle,
        anchor_x: i32,
        anchor_y: i32,
        monitor_bounds: RectI,
        dpi: u32,
        dark: bool,
    ) {
        self.folder_name = folder_name.to_string();
        self.folder_path = folder_path.to_string();
        self.dark = dark;
        self.dpi_scale = (dpi as f32 / 96.0).max(1.0);
        self.hovered_idx = None;
        self.hover_open_explorer = false;
        self.scroll_y = 0.0;

        // Read top 24 most recently modified items in the folder
        let mut files: Vec<(String, String, SystemTime)> = Vec::new();
        if let Ok(rd) = fs::read_dir(Path::new(folder_path)) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
                    continue;
                }
                let modified = ent
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                files.push((name, ent.path().to_string_lossy().into_owned(), modified));
            }
        }
        files.sort_by(|a, b| b.2.cmp(&a.2));
        files.truncate(24);

        self.use_fan = match style {
            StackViewStyle::Fan => true,
            StackViewStyle::Grid => false,
            StackViewStyle::Automatic => files.len() <= 7,
        };
        if self.use_fan {
            files.truncate(7);
        }

        self.entries = files
            .into_iter()
            .map(|(name, path, _)| {
                let icon = extract_icon_for_path(&path, None)
                    .unwrap_or_else(|| generate_fallback_squircle_icon(&name));
                StackEntry { name, path, icon }
            })
            .collect();

        if self.use_fan {
            self.w_dips = 310.0;
            self.h_dips = (self.entries.len().max(1) as f32 * 52.0 + 54.0).clamp(110.0, 440.0);
        } else {
            let cols = 4usize;
            let rows = ((self.entries.len() + cols - 1) / cols).clamp(1, 4);
            self.w_dips = 450.0;
            self.h_dips = (rows as f32 * 102.0 + 82.0).clamp(190.0, 490.0);
        }

        let w_px = (self.w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (self.h_dips * self.dpi_scale).ceil() as i32;
        let x = (anchor_x - w_px / 2).clamp(
            monitor_bounds.left + 8,
            (monitor_bounds.right - w_px - 8).max(monitor_bounds.left + 8),
        );
        let y = (anchor_y - h_px - 12).clamp(
            monitor_bounds.top + 36,
            (monitor_bounds.bottom - h_px - 8).max(monitor_bounds.top + 36),
        );

        unsafe {
            apply_acrylic_blur(self.hwnd, macos_glass_tint(dark, 0.74), true);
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
        }
    }

    fn render(&mut self) {
        let Some(surf) = &mut self.surface else { return };
        self.hits.clear();

        let mut bitmaps = Vec::with_capacity(self.entries.len());
        for ent in &self.entries {
            bitmaps.push(surf.upload_bitmap_cached(&ent.path, &ent.icon));
        }

        let dc = surf.d2d_context.clone();
        let bg = if self.dark {
            rgba(0.13, 0.13, 0.16, 0.85)
        } else {
            rgba(0.96, 0.96, 0.99, 0.92)
        };
        let border = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.20)
        } else {
            rgba(0.0, 0.0, 0.0, 0.14)
        };
        let fg = if self.dark {
            rgba(0.96, 0.96, 0.98, 0.96)
        } else {
            rgba(0.10, 0.10, 0.14, 0.96)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.88);
        let hover_tile = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.12)
        } else {
            rgba(0.0, 0.0, 0.0, 0.08)
        };

        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            let card = D2D1_ROUNDED_RECT {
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
                dc.FillRoundedRectangle(&card, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawRoundedRectangle(&card, &b, 1.0, None);
            }

            let Ok(fg_b) = dc.CreateSolidColorBrush(&fg, None) else {
                let _ = dc.EndDraw(None, None);
                return;
            };

            // Header title + "Open in Explorer ↗" button
            let header_r = D2D_RECT_F {
                left: 16.0,
                top: 8.0,
                right: self.w_dips - 135.0,
                bottom: 36.0,
            };
            let title_w = to_wide(&self.folder_name);
            dc.DrawText(
                &title_w[..title_w.len().saturating_sub(1)],
                &self.title_fmt,
                &header_r,
                &fg_b,
                Default::default(),
                Default::default(),
            );

            let open_btn = D2D_RECT_F {
                left: self.w_dips - 132.0,
                top: 9.0,
                right: self.w_dips - 12.0,
                bottom: 35.0,
            };
            if self.hover_open_explorer {
                if let Ok(b) = dc.CreateSolidColorBrush(&accent, None) {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: open_btn, radiusX: 6.0, radiusY: 6.0 },
                        &b,
                    );
                }
            }
            let open_w = to_wide("Open in Explorer ↗");
            let open_col = if self.hover_open_explorer { rgba(1.0, 1.0, 1.0, 1.0) } else { fg };
            if let Ok(ob) = dc.CreateSolidColorBrush(&open_col, None) {
                dc.DrawText(
                    &open_w[..open_w.len().saturating_sub(1)],
                    &self.item_fmt,
                    &open_btn,
                    &ob,
                    Default::default(),
                    Default::default(),
                );
            }
            self.hits.push((None, open_btn));

            if self.use_fan {
                // Curved macOS Fan layout (newest at bottom near the Dock icon, curving gently outward!)
                let count = self.entries.len();
                for (i, ent) in self.entries.iter().enumerate() {
                    let rev = count.saturating_sub(1 + i);
                    let curve_x = ((rev as f32) * 0.42).sin() * 14.0;
                    let y = 44.0 + i as f32 * 50.0;
                    let row_r = D2D_RECT_F {
                        left: 14.0 + curve_x.max(0.0),
                        top: y,
                        right: self.w_dips - 14.0,
                        bottom: y + 44.0,
                    };
                    if self.hovered_idx == Some(i) {
                        if let Ok(hb) = dc.CreateSolidColorBrush(&hover_tile, None) {
                            dc.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT { rect: row_r, radiusX: 8.0, radiusY: 8.0 },
                                &hb,
                            );
                        }
                    }
                    let icon_r = D2D_RECT_F {
                        left: row_r.left + 6.0,
                        top: row_r.top + 4.0,
                        right: row_r.left + 42.0,
                        bottom: row_r.top + 40.0,
                    };
                    if let Some(bmp) = &bitmaps[i] {
                        dc.DrawBitmap(
                            bmp,
                            Some(&icon_r),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    }
                    let label = truncate_str(&ent.name, 30);
                    let lw = to_wide(&label);
                    let txt_r = D2D_RECT_F {
                        left: icon_r.right + 10.0,
                        top: row_r.top,
                        right: row_r.right - 8.0,
                        bottom: row_r.bottom,
                    };
                    dc.DrawText(
                        &lw[..lw.len().saturating_sub(1)],
                        &self.fan_fmt,
                        &txt_r,
                        &fg_b,
                        Default::default(),
                        Default::default(),
                    );
                    self.hits.push((Some(i), row_r));
                }
            } else {
                // Classic macOS 4-column Grid layout
                let cols = 4usize;
                let cell_w = (self.w_dips - 28.0) / cols as f32;
                let cell_h = 98.0_f32;
                let start_y = 44.0 - self.scroll_y;
                for (i, ent) in self.entries.iter().enumerate() {
                    let col = i % cols;
                    let row = i / cols;
                    let x0 = 14.0 + col as f32 * cell_w;
                    let y0 = start_y + row as f32 * cell_h;
                    if y0 + cell_h < 40.0 || y0 > self.h_dips {
                        continue;
                    }
                    let tile_r = D2D_RECT_F {
                        left: x0 + 3.0,
                        top: y0 + 3.0,
                        right: x0 + cell_w - 3.0,
                        bottom: y0 + cell_h - 3.0,
                    };
                    if self.hovered_idx == Some(i) {
                        if let Ok(hb) = dc.CreateSolidColorBrush(&hover_tile, None) {
                            dc.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT { rect: tile_r, radiusX: 10.0, radiusY: 10.0 },
                                &hb,
                            );
                        }
                    }
                    let icon_size = 54.0_f32;
                    let ix = (tile_r.left + tile_r.right - icon_size) * 0.5;
                    let iy = tile_r.top + 6.0;
                    let icon_r = D2D_RECT_F {
                        left: ix,
                        top: iy,
                        right: ix + icon_size,
                        bottom: iy + icon_size,
                    };
                    if let Some(bmp) = &bitmaps[i] {
                        dc.DrawBitmap(
                            bmp,
                            Some(&icon_r),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    }
                    let label = truncate_str(&ent.name, 14);
                    let lw = to_wide(&label);
                    let txt_r = D2D_RECT_F {
                        left: tile_r.left + 4.0,
                        top: icon_r.bottom + 3.0,
                        right: tile_r.right - 4.0,
                        bottom: tile_r.bottom - 2.0,
                    };
                    dc.DrawText(
                        &lw[..lw.len().saturating_sub(1)],
                        &self.item_fmt,
                        &txt_r,
                        &fg_b,
                        Default::default(),
                        Default::default(),
                    );
                    self.hits.push((Some(i), tile_r));
                }
            }

            let _ = dc.EndDraw(None, None);
        }
        surf.present(false);
    }

    fn on_mouse_move(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let mut new_item = None;
        let mut new_open = false;
        for (id, r) in &self.hits {
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                match id {
                    Some(idx) => new_item = Some(*idx),
                    None => new_open = true,
                }
                break;
            }
        }
        if new_item != self.hovered_idx || new_open != self.hover_open_explorer {
            self.hovered_idx = new_item;
            self.hover_open_explorer = new_open;
            self.render();
        }
    }

    fn on_click(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        for (id, r) in &self.hits {
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                match id {
                    Some(idx) => {
                        if let Some(ent) = self.entries.get(*idx) {
                            shell_open(&ent.path, None);
                        }
                    }
                    None => {
                        shell_open(&self.folder_path, None);
                    }
                }
                self.hide();
                return;
            }
        }
    }

    fn on_wheel(&mut self, delta: i16) {
        if self.use_fan {
            return;
        }
        let rows = ((self.entries.len() + 3) / 4) as f32;
        let max_scroll = (rows * 98.0 + 54.0 - self.h_dips).max(0.0);
        self.scroll_y = (self.scroll_y - (delta as f32 / 120.0) * 48.0).clamp(0.0, max_scroll);
        self.render();
    }
}

impl Drop for StacksPopup {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut)
    } else {
        s.to_string()
    }
}

unsafe extern "system" fn stacks_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StacksPopup;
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
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                popup.on_wheel(delta);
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
