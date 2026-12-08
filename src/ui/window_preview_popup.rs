use crate::config::DockPosition;
use crate::platform::icon_extractor::IconImage;
use crate::platform::{to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::{rgba, CompositionSurface, GpuContext};
use crate::ui::{UiCommand, WM_MACDOCK_COMMAND};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_USERDATA, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Debug, Clone, PartialEq)]
pub struct PreviewPopupLayout {
    pub cols: usize,
    pub rows: usize,
    pub card_w: f32,
    pub card_h: f32,
    pub gap: f32,
    pub pad: f32,
    pub w_dips: f32,
    pub h_dips: f32,
}

/// Computes grid dimensions (up to 5 columns, 15 cards max) for the live window preview strip.
pub fn compute_preview_popup_layout(
    window_count: usize,
    monitor_w_dips: f32,
) -> PreviewPopupLayout {
    let count = window_count.clamp(1, 15);
    let card_w = 228.0_f32;
    let card_h = 166.0_f32;
    let gap = 10.0_f32;
    let pad = 12.0_f32;

    let max_usable_w = (monitor_w_dips - 40.0)
        .min(1216.0)
        .max(card_w + pad * 2.0);
    let max_cols = (((max_usable_w - pad * 2.0 + gap) / (card_w + gap)).floor() as usize)
        .clamp(1, 5);
    let cols = count.min(max_cols).max(1);
    let rows = (count + cols - 1) / cols;

    let w_dips = pad * 2.0 + cols as f32 * card_w + (cols.saturating_sub(1)) as f32 * gap;
    let h_dips = pad * 2.0 + rows as f32 * card_h + (rows.saturating_sub(1)) as f32 * gap;

    PreviewPopupLayout {
        cols,
        rows,
        card_w,
        card_h,
        gap,
        pad,
        w_dips,
        h_dips,
    }
}

/// Computes top-left screen coordinates for the preview popup anchored to a Dock icon,
/// clamped cleanly inside `monitor_bounds` with a 10px edge margin.
pub fn compute_preview_popup_pos(
    anchor_x: i32,
    anchor_y: i32,
    w_px: i32,
    h_px: i32,
    monitor_bounds: RectI,
    position: DockPosition,
) -> (i32, i32) {
    let (raw_x, raw_y) = match position {
        DockPosition::Bottom => (anchor_x - w_px / 2, anchor_y - h_px - 12),
        DockPosition::Left => (anchor_x + 12, anchor_y - h_px / 2),
        DockPosition::Right => (anchor_x - w_px - 12, anchor_y - h_px / 2),
    };
    let min_x = monitor_bounds.left + 10;
    let max_x = (monitor_bounds.right - w_px - 10).max(min_x);
    let min_y = monitor_bounds.top + 10;
    let max_y = (monitor_bounds.bottom - h_px - 10).max(min_y);
    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

/// Fits a `(src_w, src_h)` thumbnail centered inside `box_rect` preserving its aspect ratio.
pub fn fit_thumbnail_dest_rect(box_rect: RectI, src_w: i32, src_h: i32) -> RectI {
    let bw = box_rect.width();
    let bh = box_rect.height();
    if src_w <= 0 || src_h <= 0 || bw <= 0 || bh <= 0 {
        return box_rect;
    }
    let scale = (bw as f64 / src_w as f64).min(bh as f64 / src_h as f64);
    let dst_w = ((src_w as f64 * scale).round() as i32).clamp(1, bw);
    let dst_h = ((src_h as f64 * scale).round() as i32).clamp(1, bh);
    let left = box_rect.left + (bw - dst_w) / 2;
    let top = box_rect.top + (bh - dst_h) / 2;
    RectI::new(left, top, left + dst_w, top + dst_h)
}

#[derive(Clone)]
pub struct WindowPreviewItem {
    pub hwnd: isize,
    pub title: String,
    pub is_minimized: bool,
    pub is_foreground: bool,
    pub app_icon: Option<IconImage>,
    pub fallback_snapshot: Option<IconImage>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewHit {
    Close(usize),
    Card(usize),
}

struct RegisteredThumbnail {
    handle: isize,
    src_w: i32,
    src_h: i32,
}

/// Windows 11-style live DWM window preview strip with macOS frosted glass styling,
/// shown when clicking a Dock app icon with 2 or more open/minimized windows.
pub struct WindowPreviewPopup {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    title_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    close_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,

    app_key: Option<String>,
    items: Vec<WindowPreviewItem>,
    thumbnails: Vec<Option<RegisteredThumbnail>>,
    hits: Vec<(PreviewHit, D2D_RECT_F)>,
    preview_boxes: Vec<D2D_RECT_F>,
    hovered: Option<PreviewHit>,
    selected_idx: Option<usize>,
    tracking_leave: bool,

    anchor_x: i32,
    anchor_y: i32,
    monitor_bounds: RectI,
    dpi: u32,
    dpi_scale: f32,
    position: DockPosition,
    dark: bool,
    layout: PreviewPopupLayout,
    visible: bool,
}

impl WindowPreviewPopup {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        let sub_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 10.5)?;
        let close_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0)?;
        unsafe {
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = title_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = close_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = close_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        let cls = to_wide("MacDockWindowPreviewPopupClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(preview_wnd_proc),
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
                sub_fmt,
                close_fmt,
                cmd_queue,
                app_key: None,
                items: Vec::new(),
                thumbnails: Vec::new(),
                hits: Vec::new(),
                preview_boxes: Vec::new(),
                hovered: None,
                selected_idx: None,
                tracking_leave: false,
                anchor_x: 0,
                anchor_y: 0,
                monitor_bounds: RectI::new(0, 0, 1920, 1080),
                dpi: 96,
                dpi_scale: 1.0,
                position: DockPosition::Bottom,
                dark: true,
                layout: compute_preview_popup_layout(2, 1920.0),
                visible: false,
            });
            let ptr = &mut *popup as *mut WindowPreviewPopup as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(popup)
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn visible_app_key(&self) -> Option<&str> {
        if self.visible {
            self.app_key.as_deref()
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        app_key: String,
        items: Vec<WindowPreviewItem>,
        anchor_x: i32,
        anchor_y: i32,
        monitor_bounds: RectI,
        dpi: u32,
        dark: bool,
        position: DockPosition,
    ) {
        self.unregister_all_thumbnails();
        if items.is_empty() {
            self.hide();
            return;
        }

        self.app_key = Some(app_key);
        self.items = items.into_iter().take(15).collect();
        self.anchor_x = anchor_x;
        self.anchor_y = anchor_y;
        self.monitor_bounds = monitor_bounds;
        self.dpi = dpi.max(96);
        self.dpi_scale = (self.dpi as f32 / 96.0).max(1.0);
        self.dark = dark;
        self.position = position;
        self.hovered = None;
        self.selected_idx = Some(0);
        self.tracking_leave = false;

        self.layout_and_present(true);
    }

    pub fn hide(&mut self) {
        self.unregister_all_thumbnails();
        self.items.clear();
        self.hits.clear();
        self.preview_boxes.clear();
        self.app_key = None;
        self.hovered = None;
        self.selected_idx = None;
        self.tracking_leave = false;
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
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

    fn unregister_all_thumbnails(&mut self) {
        for slot in self.thumbnails.drain(..) {
            if let Some(t) = slot {
                unsafe {
                    let _ = DwmUnregisterThumbnail(t.handle);
                }
            }
        }
    }

    fn register_thumbnails(&mut self) {
        self.unregister_all_thumbnails();
        self.thumbnails.reserve(self.items.len());
        for item in &self.items {
            if item.hwnd == 0 {
                self.thumbnails.push(None);
                continue;
            }
            let src_hwnd = HWND(item.hwnd as *mut _);
            let reg = unsafe { DwmRegisterThumbnail(self.hwnd, src_hwnd) };
            match reg {
                Ok(handle) => {
                    if let Ok(sz) = unsafe { DwmQueryThumbnailSourceSize(handle) } {
                        if sz.cx > 0 && sz.cy > 0 {
                            self.thumbnails.push(Some(RegisteredThumbnail {
                                handle,
                                src_w: sz.cx,
                                src_h: sz.cy,
                            }));
                        } else {
                            unsafe {
                                let _ = DwmUnregisterThumbnail(handle);
                            }
                            self.thumbnails.push(None);
                        }
                    } else {
                        unsafe {
                            let _ = DwmUnregisterThumbnail(handle);
                        }
                        self.thumbnails.push(None);
                    }
                }
                Err(_) => self.thumbnails.push(None),
            }
        }
    }

    fn update_thumbnail_rects(&self) {
        let inset_px = (3.0 * self.dpi_scale).round() as i32;
        for (idx, slot) in self.thumbnails.iter().enumerate() {
            let Some(t) = slot else { continue };
            let Some(box_dips) = self.preview_boxes.get(idx) else {
                continue;
            };
            let outer_px = RectI::new(
                (box_dips.left * self.dpi_scale).round() as i32 + inset_px,
                (box_dips.top * self.dpi_scale).round() as i32 + inset_px,
                (box_dips.right * self.dpi_scale).round() as i32 - inset_px,
                (box_dips.bottom * self.dpi_scale).round() as i32 - inset_px,
            );
            let dst = fit_thumbnail_dest_rect(outer_px, t.src_w, t.src_h);
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT::from(dst),
                opacity: 255,
                fVisible: BOOL(1),
                fSourceClientAreaOnly: BOOL(0),
                ..Default::default()
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(t.handle, &props);
            }
        }
    }

    fn layout_and_present(&mut self, reregister_thumbnails: bool) {
        let mon_w_dips = self.monitor_bounds.width() as f32 / self.dpi_scale;
        self.layout = compute_preview_popup_layout(self.items.len(), mon_w_dips);

        let w_px = (self.layout.w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (self.layout.h_dips * self.dpi_scale).ceil() as i32;
        let (x, y) = compute_preview_popup_pos(
            self.anchor_x,
            self.anchor_y,
            w_px,
            h_px,
            self.monitor_bounds,
            self.position,
        );

        unsafe {
            apply_acrylic_blur(self.hwnd, macos_glass_tint(self.dark, 0.78), true);
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w_px, h_px, SWP_SHOWWINDOW);
            if let Some(surf) = &mut self.surface {
                let _ = surf.resize(w_px as u32, h_px as u32, self.dpi as f32);
            } else {
                self.surface = CompositionSurface::new(
                    &self.gpu,
                    self.hwnd,
                    w_px as u32,
                    h_px as u32,
                    self.dpi as f32,
                )
                .ok();
            }
            self.visible = true;
            if reregister_thumbnails {
                self.register_thumbnails();
            }
            self.render();
            self.update_thumbnail_rects();
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    fn render(&mut self) {
        let has_thumbnails: Vec<bool> = self.thumbnails.iter().map(|t| t.is_some()).collect();
        let Some(surf) = &mut self.surface else { return };
        self.hits.clear();
        self.preview_boxes.clear();

        let icon_bmps: Vec<_> = self
            .items
            .iter()
            .map(|it| it.app_icon.as_ref().and_then(|img| surf.create_bitmap(img)))
            .collect();
        let snap_bmps: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                if has_thumbnails.get(i).copied().unwrap_or(false) {
                    None
                } else {
                    it.fallback_snapshot
                        .as_ref()
                        .and_then(|img| surf.create_bitmap(img))
                }
            })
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
        let card_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.05)
        } else {
            rgba(0.0, 0.0, 0.0, 0.035)
        };
        let card_hover_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.12)
        } else {
            rgba(0.0, 0.0, 0.0, 0.07)
        };
        let preview_box_bg = if self.dark {
            rgba(0.06, 0.06, 0.08, 0.55)
        } else {
            rgba(0.92, 0.93, 0.96, 0.72)
        };
        let preview_box_border = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            rgba(0.0, 0.0, 0.0, 0.08)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.95);
        let close_hover_bg = rgba(0.90, 0.24, 0.22, 0.92);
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

        let layout = &self.layout;
        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            let outer = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: layout.w_dips - 0.5,
                    bottom: layout.h_dips - 0.5,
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

            for (idx, item) in self.items.iter().enumerate() {
                let col = idx % layout.cols;
                let row = idx / layout.cols;
                let x0 = layout.pad + col as f32 * (layout.card_w + layout.gap);
                let y0 = layout.pad + row as f32 * (layout.card_h + layout.gap);
                let card_r = D2D_RECT_F {
                    left: x0,
                    top: y0,
                    right: x0 + layout.card_w,
                    bottom: y0 + layout.card_h,
                };
                let card_rr = D2D1_ROUNDED_RECT {
                    rect: card_r,
                    radiusX: 10.0,
                    radiusY: 10.0,
                };

                let is_active = self.hovered == Some(PreviewHit::Card(idx))
                    || self.hovered == Some(PreviewHit::Close(idx))
                    || self.selected_idx == Some(idx);

                let c_col = if is_active { card_hover_bg } else { card_bg };
                if let Ok(b) = dc.CreateSolidColorBrush(&c_col, None) {
                    dc.FillRoundedRectangle(&card_rr, &b);
                }
                if is_active {
                    if let Ok(ab) = dc.CreateSolidColorBrush(&accent, None) {
                        dc.DrawRoundedRectangle(&card_rr, &ab, 1.5, None);
                    }
                } else if let Ok(bb) = dc.CreateSolidColorBrush(&preview_box_border, None) {
                    dc.DrawRoundedRectangle(&card_rr, &bb, 0.75, None);
                }

                // Header bar (top 30 DIPs, completely outside DWM thumbnail rect)
                let icon_r = D2D_RECT_F {
                    left: x0 + 8.0,
                    top: y0 + 7.0,
                    right: x0 + 24.0,
                    bottom: y0 + 23.0,
                };
                if let Some(bmp) = icon_bmps.get(idx).and_then(|o| o.as_ref()) {
                    dc.DrawBitmap(
                        bmp,
                        Some(&icon_r),
                        1.0,
                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        None,
                        None,
                    );
                }

                let close_r = D2D_RECT_F {
                    left: x0 + layout.card_w - 28.0,
                    top: y0 + 4.0,
                    right: x0 + layout.card_w - 6.0,
                    bottom: y0 + 26.0,
                };
                let is_close_hovered = self.hovered == Some(PreviewHit::Close(idx));
                if is_close_hovered {
                    if let Ok(cb) = dc.CreateSolidColorBrush(&close_hover_bg, None) {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: close_r,
                                radiusX: 6.0,
                                radiusY: 6.0,
                            },
                            &cb,
                        );
                    }
                }
                let close_fg = if is_close_hovered {
                    rgba(1.0, 1.0, 1.0, 0.98)
                } else {
                    sub_fg
                };
                if let Ok(cfb) = dc.CreateSolidColorBrush(&close_fg, None) {
                    let cw = to_wide("×");
                    dc.DrawText(
                        &cw[..cw.len().saturating_sub(1)],
                        &self.close_fmt,
                        &close_r,
                        &cfb,
                        Default::default(),
                        Default::default(),
                    );
                }

                let mut title_left = x0 + 29.0;
                if item.is_foreground {
                    if let Ok(ab) = dc.CreateSolidColorBrush(&accent, None) {
                        let dot = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                            point: windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F {
                                x: title_left + 3.0,
                                y: y0 + 15.0,
                            },
                            radiusX: 3.0,
                            radiusY: 3.0,
                        };
                        dc.FillEllipse(&dot, &ab);
                    }
                    title_left += 10.0;
                }

                let raw_title = if item.title.trim().is_empty() {
                    "Cửa sổ".to_string()
                } else if item.is_minimized {
                    format!("{} · Thu nhỏ", item.title.trim())
                } else {
                    item.title.trim().to_string()
                };
                let max_chars = if item.is_foreground { 21 } else { 23 };
                let title_str = truncate_label(&raw_title, max_chars);
                let title_col = if is_active { fg } else { sub_fg };
                if let Ok(tb) = dc.CreateSolidColorBrush(&title_col, None) {
                    let tw = to_wide(&title_str);
                    dc.DrawText(
                        &tw[..tw.len().saturating_sub(1)],
                        &self.title_fmt,
                        &D2D_RECT_F {
                            left: title_left,
                            top: y0 + 3.0,
                            right: x0 + layout.card_w - 31.0,
                            bottom: y0 + 27.0,
                        },
                        &tb,
                        Default::default(),
                        Default::default(),
                    );
                }

                // Preview box (212 x 126 DIPs)
                let box_r = D2D_RECT_F {
                    left: x0 + 8.0,
                    top: y0 + 32.0,
                    right: x0 + layout.card_w - 8.0,
                    bottom: y0 + layout.card_h - 8.0,
                };
                let box_rr = D2D1_ROUNDED_RECT {
                    rect: box_r,
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                if let Ok(pb) = dc.CreateSolidColorBrush(&preview_box_bg, None) {
                    dc.FillRoundedRectangle(&box_rr, &pb);
                }
                if let Ok(pbb) = dc.CreateSolidColorBrush(&preview_box_border, None) {
                    dc.DrawRoundedRectangle(&box_rr, &pbb, 0.75, None);
                }

                // Fallback rendering when DWM live thumbnail is unavailable (e.g. minimized window)
                if !has_thumbnails.get(idx).copied().unwrap_or(false) {
                    if let Some(sbmp) = snap_bmps.get(idx).and_then(|o| o.as_ref()) {
                        let snap_sz = sbmp.GetSize();
                        let inner_box = RectI::new(
                            (box_r.left + 3.0).round() as i32,
                            (box_r.top + 3.0).round() as i32,
                            (box_r.right - 3.0).round() as i32,
                            (box_r.bottom - 3.0).round() as i32,
                        );
                        let fitted = fit_thumbnail_dest_rect(
                            inner_box,
                            snap_sz.width.round() as i32,
                            snap_sz.height.round() as i32,
                        );
                        let dst_r = D2D_RECT_F {
                            left: fitted.left as f32,
                            top: fitted.top as f32,
                            right: fitted.right as f32,
                            bottom: fitted.bottom as f32,
                        };
                        dc.DrawBitmap(
                            sbmp,
                            Some(&dst_r),
                            0.94,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    } else {
                        let cx = (box_r.left + box_r.right) * 0.5;
                        let cy = (box_r.top + box_r.bottom) * 0.5;
                        if let Some(bmp) = icon_bmps.get(idx).and_then(|o| o.as_ref()) {
                            let big_icon = D2D_RECT_F {
                                left: cx - 20.0,
                                top: cy - 28.0,
                                right: cx + 20.0,
                                bottom: cy + 12.0,
                            };
                            dc.DrawBitmap(
                                bmp,
                                Some(&big_icon),
                                0.92,
                                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                                None,
                                None,
                            );
                        }
                        if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                            let lbl = if item.is_minimized {
                                "Thu nhỏ"
                            } else {
                                "Đang mở"
                            };
                            let lw = to_wide(lbl);
                            dc.DrawText(
                                &lw[..lw.len().saturating_sub(1)],
                                &self.sub_fmt,
                                &D2D_RECT_F {
                                    left: box_r.left + 8.0,
                                    top: cy + 16.0,
                                    right: box_r.right - 8.0,
                                    bottom: cy + 36.0,
                                },
                                &sb,
                                Default::default(),
                                Default::default(),
                            );
                        }
                    }
                }

                self.preview_boxes.push(box_r);
                // Close button must be pushed BEFORE Card hit so `[×]` takes priority!
                self.hits.push((PreviewHit::Close(idx), close_r));
                self.hits.push((PreviewHit::Card(idx), card_r));
            }

            let _ = dc.EndDraw(None, None);
        }
        surf.present(false);
    }

    fn hit_at(&self, x_px: i32, y_px: i32) -> Option<PreviewHit> {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        self.hits
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(h, _)| *h)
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
        let next = self.hit_at(x_px, y_px);
        let next_sel = match next {
            Some(PreviewHit::Card(i)) | Some(PreviewHit::Close(i)) => Some(i),
            None => self.selected_idx,
        };
        if next != self.hovered || next_sel != self.selected_idx {
            self.hovered = next;
            self.selected_idx = next_sel;
            self.render();
        }
    }

    fn on_mouse_leave(&mut self) {
        self.tracking_leave = false;
        if self.hovered.is_some() {
            self.hovered = None;
            self.render();
        }
    }

    fn on_click(&mut self, x_px: i32, y_px: i32) {
        match self.hit_at(x_px, y_px) {
            Some(PreviewHit::Close(idx)) => {
                if idx < self.items.len() {
                    let hwnd = self.items[idx].hwnd;
                    self.items.remove(idx);
                    if idx < self.thumbnails.len() {
                        if let Some(t) = self.thumbnails.remove(idx) {
                            unsafe {
                                let _ = DwmUnregisterThumbnail(t.handle);
                            }
                        }
                    }
                    self.emit(UiCommand::CloseWindow(hwnd));
                    if self.items.is_empty() {
                        self.hide();
                    } else {
                        self.hovered = None;
                        self.selected_idx = self
                            .selected_idx
                            .map(|s| s.min(self.items.len().saturating_sub(1)));
                        self.layout_and_present(false);
                    }
                }
            }
            Some(PreviewHit::Card(idx)) => {
                if let Some(item) = self.items.get(idx) {
                    let hwnd = item.hwnd;
                    self.hide();
                    self.emit(UiCommand::FocusWindow(hwnd));
                }
            }
            None => {}
        }
    }

    fn on_key_down(&mut self, vk: u16) -> bool {
        if vk == VK_ESCAPE.0 {
            self.hide();
            return true;
        }
        if self.items.is_empty() {
            return false;
        }
        if vk == VK_LEFT.0 {
            let cur = self.selected_idx.unwrap_or(0);
            let next = if cur == 0 {
                self.items.len() - 1
            } else {
                cur - 1
            };
            self.selected_idx = Some(next);
            self.render();
            return true;
        }
        if vk == VK_RIGHT.0 {
            let cur = self.selected_idx.unwrap_or(0);
            let next = (cur + 1) % self.items.len();
            self.selected_idx = Some(next);
            self.render();
            return true;
        }
        if vk == VK_RETURN.0 {
            let idx = self.selected_idx.unwrap_or(0);
            if let Some(item) = self.items.get(idx) {
                let hwnd = item.hwnd;
                self.hide();
                self.emit(UiCommand::FocusWindow(hwnd));
            }
            return true;
        }
        false
    }
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() > max_chars {
        let cut: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut)
    } else {
        trimmed.to_string()
    }
}

impl Drop for WindowPreviewPopup {
    fn drop(&mut self) {
        self.unregister_all_thumbnails();
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowPreviewPopup;
    if !ptr.is_null() {
        let popup = &mut *ptr;
        match msg {
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                popup.on_mouse_move(x, y);
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                popup.on_mouse_leave();
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                popup.on_click(x, y);
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if popup.on_key_down(wparam.0 as u16) {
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
