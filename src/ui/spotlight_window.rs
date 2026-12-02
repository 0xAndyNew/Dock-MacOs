use crate::platform::icon_extractor::{
    extract_icon_for_path, extract_shell_parsing_icon, generate_fallback_squircle_icon,
    trim_and_normalize_icon, IconImage,
};
use crate::platform::search_index::{
    SearchEntryKind, SearchIndex, SearchResult, SystemActionKind,
};
use crate::platform::window_tracker::TrackedWindow;
use crate::platform::{read_text_from_clipboard, to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::{rgba, CompositionSurface, GpuContext};
use crate::ui::{UiCommand, WM_MACDOCK_COMMAND};
use std::collections::HashMap;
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
    DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VK_A, VK_BACK, VK_C, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW,
    KillTimer, PostMessageW, RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, ASFW_ANY, GWLP_USERDATA, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE,
    WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_TIMER,
    WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TIMER_CARET: usize = 1;
const MAX_VISIBLE_ROWS: usize = 8;
const MAX_SEARCH_RESULTS: usize = 24;
const HEADER_H: f32 = 60.0;
const ROW_H: f32 = 50.0;
const FOOTER_H: f32 = 30.0;
const WIN_W_DIPS: f32 = 640.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpotHit {
    ClearBtn,
    Row(usize),
}

/// Authentic macOS Spotlight / Windows PowerToys Run floating search launcher.
/// Searches installed apps, open windows, whole-Windows files/folders, quick math, and web!
pub struct SpotlightWindow {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    surface: Option<CompositionSurface>,
    input_fmt: IDWriteTextFormat,
    title_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    badge_fmt: IDWriteTextFormat,
    footer_fmt: IDWriteTextFormat,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    search_index: Arc<SearchIndex>,

    query: String,
    caret_char: usize,
    select_all: bool,
    caret_visible: bool,
    open_windows: Vec<TrackedWindow>,
    include_files: bool,
    results: Vec<SearchResult>,
    selected_idx: usize,
    scroll_offset: usize,
    icon_cache: HashMap<String, IconImage>,
    hits: Vec<(SpotHit, D2D_RECT_F)>,

    dark: bool,
    monitor_bounds: RectI,
    dpi: u32,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
}

impl SpotlightWindow {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
        search_index: Arc<SearchIndex>,
    ) -> windows::core::Result<Box<Self>> {
        let input_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_REGULAR, 20.0)?;
        let title_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5)?;
        let sub_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_REGULAR, 11.0)?;
        let badge_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 10.0)?;
        let footer_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 10.5)?;
        unsafe {
            let _ = input_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = input_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = badge_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = badge_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = footer_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = footer_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        let cls = to_wide("MacDockSpotlightWindowClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(spotlight_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("MacDock Spotlight").as_ptr()),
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

            let mut win = Box::new(Self {
                hwnd,
                owner_hwnd,
                gpu,
                surface: None,
                input_fmt,
                title_fmt,
                sub_fmt,
                badge_fmt,
                footer_fmt,
                cmd_queue,
                search_index,
                query: String::new(),
                caret_char: 0,
                select_all: false,
                caret_visible: true,
                open_windows: Vec::new(),
                include_files: true,
                results: Vec::new(),
                selected_idx: 0,
                scroll_offset: 0,
                icon_cache: HashMap::new(),
                hits: Vec::new(),
                dark: true,
                monitor_bounds: RectI::new(0, 0, 1920, 1080),
                dpi: 96,
                dpi_scale: 1.0,
                w_dips: WIN_W_DIPS,
                h_dips: HEADER_H + FOOTER_H,
                visible: false,
            });
            let ptr = &mut *win as *mut SpotlightWindow as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(win)
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(
        &mut self,
        open_windows: Vec<TrackedWindow>,
        include_files: bool,
        monitor_bounds: RectI,
        dpi: u32,
        dark: bool,
    ) {
        self.open_windows = open_windows;
        self.include_files = include_files;
        self.monitor_bounds = monitor_bounds;
        self.dpi = dpi.max(96);
        self.dpi_scale = (self.dpi as f32 / 96.0).max(1.0);
        self.dark = dark;
        self.query.clear();
        self.caret_char = 0;
        self.select_all = false;
        self.caret_visible = true;
        self.selected_idx = 0;
        self.scroll_offset = 0;

        self.refresh_results();
        self.resize_and_position(true);

        unsafe {
            apply_acrylic_blur(self.hwnd, macos_glass_tint(dark, 0.84), true);
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.hwnd);
            let _ = SetTimer(self.hwnd, TIMER_CARET, 530, None);
        }
        self.visible = true;
        self.render();
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_CARET);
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

    fn refresh_results(&mut self) {
        self.results = self.search_index.search(
            &self.query,
            &self.open_windows,
            self.include_files,
            MAX_SEARCH_RESULTS,
        );
        if self.selected_idx >= self.results.len() {
            self.selected_idx = 0;
        }
        self.scroll_offset = 0;
    }

    fn desired_height_dips(&self) -> f32 {
        let vis_rows = self.results.len().min(MAX_VISIBLE_ROWS);
        if vis_rows == 0 {
            HEADER_H + 46.0 + FOOTER_H
        } else {
            HEADER_H + vis_rows as f32 * ROW_H + 8.0 + FOOTER_H
        }
    }

    fn resize_and_position(&mut self, force_show: bool) {
        self.w_dips = WIN_W_DIPS;
        self.h_dips = self.desired_height_dips();
        let w_px = (self.w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (self.h_dips * self.dpi_scale).ceil() as i32;

        let x = self.monitor_bounds.left + (self.monitor_bounds.width() - w_px) / 2;
        let y = (self.monitor_bounds.top + self.monitor_bounds.height() * 20 / 100)
            .min((self.monitor_bounds.bottom - h_px - 24).max(self.monitor_bounds.top + 20));

        unsafe {
            let flags = if force_show {
                SWP_SHOWWINDOW
            } else {
                windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0)
            };
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w_px, h_px, flags);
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
        }
    }

    fn get_cached_result_icon(&mut self, res: &SearchResult) -> Option<IconImage> {
        match res.kind {
            SearchEntryKind::Calculator(_)
            | SearchEntryKind::WebSearch(_)
            | SearchEntryKind::SystemAction(_) => None,
            SearchEntryKind::Folder => {
                if res.path.is_empty() {
                    return None;
                }
                let key = format!("folder:{}", res.path.to_ascii_lowercase());
                if let Some(img) = self.icon_cache.get(&key) {
                    return Some(img.clone());
                }
                if self.icon_cache.len() > 140 {
                    self.icon_cache.clear();
                }
                let img = extract_shell_parsing_icon(&res.path, 64)
                    .map(|raw| trim_and_normalize_icon(&raw, 96))
                    .unwrap_or_else(|| generate_fallback_squircle_icon(&res.title));
                self.icon_cache.insert(key, img.clone());
                Some(img)
            }
            SearchEntryKind::OpenWindow(hwnd) => {
                let key = format!("win:{}:{}", hwnd, res.path.to_ascii_lowercase());
                if let Some(img) = self.icon_cache.get(&key) {
                    return Some(img.clone());
                }
                if self.icon_cache.len() > 140 {
                    self.icon_cache.clear();
                }
                let img = extract_icon_for_path(&res.path, Some(hwnd))
                    .unwrap_or_else(|| generate_fallback_squircle_icon(&res.title));
                self.icon_cache.insert(key, img.clone());
                Some(img)
            }
            SearchEntryKind::Application | SearchEntryKind::File => {
                if res.path.is_empty() {
                    return None;
                }
                let key = format!("path:{}", res.path.to_ascii_lowercase());
                if let Some(img) = self.icon_cache.get(&key) {
                    return Some(img.clone());
                }
                if self.icon_cache.len() > 140 {
                    self.icon_cache.clear();
                }
                let img = extract_icon_for_path(&res.path, None)
                    .unwrap_or_else(|| generate_fallback_squircle_icon(&res.title));
                self.icon_cache.insert(key, img.clone());
                Some(img)
            }
        }
    }

    fn measure_prefix_width(&self, char_count: usize) -> f32 {
        if char_count == 0 || self.query.is_empty() {
            return 0.0;
        }
        let prefix: String = self.query.chars().take(char_count).collect();
        let wide: Vec<u16> = prefix.encode_utf16().collect();
        if wide.is_empty() {
            return 0.0;
        }
        unsafe {
            if let Ok(layout) = self
                .gpu
                .dwrite_factory
                .CreateTextLayout(&wide, &self.input_fmt, 520.0, 44.0)
            {
                let mut metrics = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut metrics).is_ok() {
                    return metrics.widthIncludingTrailingWhitespace;
                }
            }
        }
        prefix.chars().count() as f32 * 10.0
    }

    fn render(&mut self) {
        let vis_end = (self.scroll_offset + MAX_VISIBLE_ROWS).min(self.results.len());
        let visible_slice: Vec<SearchResult> = self.results[self.scroll_offset..vis_end].to_vec();
        let mut icon_imgs: Vec<Option<IconImage>> = Vec::with_capacity(visible_slice.len());
        for r in &visible_slice {
            icon_imgs.push(self.get_cached_result_icon(r));
        }

        let caret_offset_x = self.measure_prefix_width(self.caret_char);
        let full_text_w = if self.select_all && !self.query.is_empty() {
            self.measure_prefix_width(self.query.chars().count())
        } else {
            0.0
        };

        let Some(surf) = &mut self.surface else { return };
        self.hits.clear();

        let bitmaps: Vec<_> = icon_imgs
            .iter()
            .map(|opt| opt.as_ref().and_then(|img| surf.create_bitmap(img)))
            .collect();

        let dc = surf.d2d_context.clone();
        let bg = if self.dark {
            rgba(0.11, 0.12, 0.15, 0.90)
        } else {
            rgba(0.96, 0.97, 0.99, 0.95)
        };
        let border = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.22)
        } else {
            rgba(0.0, 0.0, 0.0, 0.14)
        };
        let divider = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            rgba(0.0, 0.0, 0.0, 0.08)
        };
        let fg = if self.dark {
            rgba(0.97, 0.97, 0.99, 0.97)
        } else {
            rgba(0.08, 0.09, 0.12, 0.97)
        };
        let sub_fg = if self.dark {
            rgba(0.66, 0.69, 0.76, 0.92)
        } else {
            rgba(0.42, 0.44, 0.50, 0.92)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.96);
        let sel_bg = if self.dark {
            rgba(0.04, 0.52, 1.0, 0.28)
        } else {
            rgba(0.04, 0.52, 1.0, 0.16)
        };
        let sel_border = rgba(0.04, 0.52, 1.0, 0.62);
        let badge_bg = if self.dark {
            rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            rgba(0.0, 0.0, 0.0, 0.06)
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
                radiusX: 16.0,
                radiusY: 16.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
                dc.FillRoundedRectangle(&outer, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawRoundedRectangle(&outer, &b, 1.0, None);
            }

            // === 1. Search Input Header ===
            // Magnifying glass vector icon on the left
            if let Ok(mb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                dc.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: 29.0, y: 28.0 },
                        radiusX: 8.5,
                        radiusY: 8.5,
                    },
                    &mb,
                    2.0,
                    None,
                );
                dc.DrawLine(
                    D2D_POINT_2F { x: 35.5, y: 34.5 },
                    D2D_POINT_2F { x: 42.0, y: 41.0 },
                    &mb,
                    2.2,
                    None,
                );
            }

            let input_left = 54.0_f32;
            let input_right = self.w_dips - 46.0;
            let input_rect = D2D_RECT_F {
                left: input_left,
                top: 8.0,
                right: input_right,
                bottom: HEADER_H - 8.0,
            };

            if self.query.is_empty() {
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let ph = to_wide("Tìm ứng dụng, tệp tin toàn Windows hoặc phép tính...");
                    dc.DrawText(
                        &ph[..ph.len().saturating_sub(1)],
                        &self.input_fmt,
                        &input_rect,
                        &sb,
                        Default::default(),
                        Default::default(),
                    );
                }
            } else {
                if self.select_all && full_text_w > 1.0 {
                    let hi = D2D_RECT_F {
                        left: input_left,
                        top: 15.0,
                        right: (input_left + full_text_w).min(input_right),
                        bottom: HEADER_H - 15.0,
                    };
                    if let Ok(hb) = dc.CreateSolidColorBrush(&sel_bg, None) {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: hi, radiusX: 4.0, radiusY: 4.0 },
                            &hb,
                        );
                    }
                }
                if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                    let qw = to_wide(&self.query);
                    dc.DrawText(
                        &qw[..qw.len().saturating_sub(1)],
                        &self.input_fmt,
                        &input_rect,
                        &fb,
                        Default::default(),
                        Default::default(),
                    );
                }

                // Clear `×` button on right of search bar
                let clear_r = D2D_RECT_F {
                    left: self.w_dips - 38.0,
                    top: 18.0,
                    right: self.w_dips - 14.0,
                    bottom: 42.0,
                };
                if let Ok(cb) = dc.CreateSolidColorBrush(&badge_bg, None) {
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: clear_r, radiusX: 12.0, radiusY: 12.0 },
                        &cb,
                    );
                }
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let cx = (clear_r.left + clear_r.right) * 0.5;
                    let cy = (clear_r.top + clear_r.bottom) * 0.5;
                    dc.DrawLine(D2D_POINT_2F { x: cx - 4.0, y: cy - 4.0 }, D2D_POINT_2F { x: cx + 4.0, y: cy + 4.0 }, &sb, 1.6, None);
                    dc.DrawLine(D2D_POINT_2F { x: cx + 4.0, y: cy - 4.0 }, D2D_POINT_2F { x: cx - 4.0, y: cy + 4.0 }, &sb, 1.6, None);
                }
                self.hits.push((SpotHit::ClearBtn, clear_r));
            }

            // Blinking cursor caret
            if self.caret_visible {
                let cx = (input_left + caret_offset_x).clamp(input_left, input_right - 2.0);
                if let Ok(cb) = dc.CreateSolidColorBrush(&accent, None) {
                    dc.DrawLine(
                        D2D_POINT_2F { x: cx, y: 16.0 },
                        D2D_POINT_2F { x: cx, y: HEADER_H - 16.0 },
                        &cb,
                        2.0,
                        None,
                    );
                }
            }

            // Divider line under search bar
            if let Ok(db) = dc.CreateSolidColorBrush(&divider, None) {
                dc.DrawLine(
                    D2D_POINT_2F { x: 14.0, y: HEADER_H },
                    D2D_POINT_2F { x: self.w_dips - 14.0, y: HEADER_H },
                    &db,
                    1.0,
                    None,
                );
            }

            // === 2. Results List ===
            if visible_slice.is_empty() {
                if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                    let msg = to_wide("Không tìm thấy kết quả phù hợp");
                    dc.DrawText(
                        &msg[..msg.len().saturating_sub(1)],
                        &self.sub_fmt,
                        &D2D_RECT_F {
                            left: 20.0,
                            top: HEADER_H + 8.0,
                            right: self.w_dips - 20.0,
                            bottom: HEADER_H + 40.0,
                        },
                        &sb,
                        Default::default(),
                        Default::default(),
                    );
                }
            } else {
                let mut ry = HEADER_H + 4.0;
                for (vis_i, res) in visible_slice.iter().enumerate() {
                    let abs_idx = self.scroll_offset + vis_i;
                    let row_r = D2D_RECT_F {
                        left: 10.0,
                        top: ry,
                        right: self.w_dips - 10.0,
                        bottom: ry + ROW_H - 2.0,
                    };
                    let is_sel = abs_idx == self.selected_idx;
                    if is_sel {
                        if let Ok(sb) = dc.CreateSolidColorBrush(&sel_bg, None) {
                            dc.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT { rect: row_r, radiusX: 10.0, radiusY: 10.0 },
                                &sb,
                            );
                        }
                        if let Ok(bb) = dc.CreateSolidColorBrush(&sel_border, None) {
                            dc.DrawRoundedRectangle(
                                &D2D1_ROUNDED_RECT { rect: row_r, radiusX: 10.0, radiusY: 10.0 },
                                &bb,
                                1.0,
                                None,
                            );
                        }
                    }

                    let icon_r = D2D_RECT_F {
                        left: row_r.left + 12.0,
                        top: row_r.top + 8.0,
                        right: row_r.left + 44.0,
                        bottom: row_r.top + 40.0,
                    };
                    if let Some(bmp) = &bitmaps[vis_i] {
                        dc.DrawBitmap(
                            bmp,
                            Some(&icon_r),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    } else {
                        draw_special_badge_icon(&dc, &res.kind, icon_r, accent);
                    }

                    // Category badge on the right
                    let badge_r = D2D_RECT_F {
                        left: row_r.right - 84.0,
                        top: row_r.top + 13.0,
                        right: row_r.right - 12.0,
                        bottom: row_r.bottom - 13.0,
                    };
                    if let Ok(bb) = dc.CreateSolidColorBrush(&badge_bg, None) {
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: badge_r, radiusX: 6.0, radiusY: 6.0 },
                            &bb,
                        );
                    }
                    if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                        let bw = to_wide(res.kind.badge_label());
                        dc.DrawText(
                            &bw[..bw.len().saturating_sub(1)],
                            &self.badge_fmt,
                            &badge_r,
                            &sb,
                            Default::default(),
                            Default::default(),
                        );
                    }

                    let text_left = row_r.left + 56.0;
                    let text_right = badge_r.left - 10.0;
                    if let Ok(fb) = dc.CreateSolidColorBrush(&fg, None) {
                        let tdisp = truncate_ellipsis(&res.title, 56);
                        let tw = to_wide(&tdisp);
                        dc.DrawText(
                            &tw[..tw.len().saturating_sub(1)],
                            &self.title_fmt,
                            &D2D_RECT_F {
                                left: text_left,
                                top: row_r.top + 5.0,
                                right: text_right,
                                bottom: row_r.top + 25.0,
                            },
                            &fb,
                            Default::default(),
                            Default::default(),
                        );
                    }
                    if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                        let sdisp = truncate_middle_path(&res.subtitle, 72);
                        let sw = to_wide(&sdisp);
                        dc.DrawText(
                            &sw[..sw.len().saturating_sub(1)],
                            &self.sub_fmt,
                            &D2D_RECT_F {
                                left: text_left,
                                top: row_r.top + 25.0,
                                right: text_right,
                                bottom: row_r.bottom - 4.0,
                            },
                            &sb,
                            Default::default(),
                            Default::default(),
                        );
                    }

                    self.hits.push((SpotHit::Row(abs_idx), row_r));
                    ry += ROW_H;
                }
            }

            // === 3. Bottom Status & Shortcut Hint Bar ===
            let foot_top = self.h_dips - FOOTER_H;
            if let Ok(db) = dc.CreateSolidColorBrush(&divider, None) {
                dc.DrawLine(
                    D2D_POINT_2F { x: 14.0, y: foot_top },
                    D2D_POINT_2F { x: self.w_dips - 14.0, y: foot_top },
                    &db,
                    1.0,
                    None,
                );
            }
            let cnt = self.search_index.indexed_count();
            let status_txt = if self.search_index.is_indexing() {
                format!(
                    "Đang quét toàn bộ Windows ({} mục)...  ·  Enter: Mở  ·  Ctrl+Enter: Mở thư mục  ·  Esc: Đóng",
                    cnt
                )
            } else {
                format!(
                    "{} mục đã lập chỉ mục  ·  Enter: Mở  ·  Ctrl+Enter: Mở thư mục  ·  Esc: Đóng",
                    cnt
                )
            };
            if let Ok(sb) = dc.CreateSolidColorBrush(&sub_fg, None) {
                let sw = to_wide(&status_txt);
                dc.DrawText(
                    &sw[..sw.len().saturating_sub(1)],
                    &self.footer_fmt,
                    &D2D_RECT_F {
                        left: 16.0,
                        top: foot_top + 2.0,
                        right: self.w_dips - 16.0,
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

    fn insert_text(&mut self, txt: &str) {
        if self.select_all {
            self.query.clear();
            self.caret_char = 0;
            self.select_all = false;
        }
        let byte_pos = char_to_byte_idx(&self.query, self.caret_char);
        self.query.insert_str(byte_pos, txt);
        self.caret_char += txt.chars().count();
        self.caret_visible = true;
        self.on_query_changed();
    }

    fn on_query_changed(&mut self) {
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.refresh_results();
        self.resize_and_position(false);
        self.render();
    }

    fn ensure_selected_visible(&mut self) {
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + MAX_VISIBLE_ROWS {
            self.scroll_offset = self.selected_idx + 1 - MAX_VISIBLE_ROWS;
        }
    }

    fn activate_selected(&mut self, reveal_folder: bool) {
        let Some(res) = self.results.get(self.selected_idx).cloned() else {
            return;
        };
        self.hide();

        if reveal_folder && !res.path.is_empty() {
            self.emit(UiCommand::RevealInExplorer(res.path));
            return;
        }

        match res.kind {
            SearchEntryKind::OpenWindow(hwnd) => {
                self.emit(UiCommand::FocusWindow(hwnd));
            }
            SearchEntryKind::Application | SearchEntryKind::File => {
                self.emit(UiCommand::LaunchNewInstance {
                    path: res.path,
                    args: None,
                });
            }
            SearchEntryKind::Folder => {
                self.emit(UiCommand::OpenFolder(res.path));
            }
            SearchEntryKind::Calculator(val) => {
                self.emit(UiCommand::CopyToClipboard(val));
            }
            SearchEntryKind::WebSearch(url) => {
                self.emit(UiCommand::LaunchNewInstance {
                    path: url,
                    args: None,
                });
            }
            SearchEntryKind::SystemAction(act) => match act {
                SystemActionKind::DockSettings => self.emit(UiCommand::OpenSettings),
                SystemActionKind::WinSettings(uri) => self.emit(UiCommand::LaunchNewInstance {
                    path: uri.to_string(),
                    args: None,
                }),
                SystemActionKind::LockScreen => self.emit(UiCommand::LaunchNewInstance {
                    path: "rundll32.exe".into(),
                    args: Some("user32.dll,LockWorkStation".into()),
                }),
                SystemActionKind::Sleep => self.emit(UiCommand::LaunchNewInstance {
                    path: "rundll32.exe".into(),
                    args: Some("powrprof.dll,SetSuspendState 0,1,0".into()),
                }),
                SystemActionKind::Restart => self.emit(UiCommand::LaunchNewInstance {
                    path: "shutdown.exe".into(),
                    args: Some("/r /t 2".into()),
                }),
                SystemActionKind::ShutDown => self.emit(UiCommand::LaunchNewInstance {
                    path: "shutdown.exe".into(),
                    args: Some("/s /t 2".into()),
                }),
                SystemActionKind::EmptyTrash => self.emit(UiCommand::EmptyTrash),
            },
        }
    }

    fn on_char(&mut self, ch_u32: u32) {
        if ch_u32 < 0x20 || ch_u32 == 0x7F {
            return;
        }
        if let Some(ch) = char::from_u32(ch_u32) {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            self.insert_text(s);
        }
    }

    fn on_keydown(&mut self, vk: u16) {
        let ctrl = is_vk_down(VK_CONTROL.0);
        let shift = is_vk_down(VK_SHIFT.0);

        if vk == VK_ESCAPE.0 {
            self.hide();
            return;
        }
        if vk == VK_RETURN.0 {
            self.activate_selected(ctrl);
            return;
        }
        if vk == VK_UP.0 || (vk == VK_TAB.0 && shift) {
            if !self.results.is_empty() {
                self.selected_idx = if self.selected_idx == 0 {
                    self.results.len() - 1
                } else {
                    self.selected_idx - 1
                };
                self.ensure_selected_visible();
                self.render();
            }
            return;
        }
        if vk == VK_DOWN.0 || (vk == VK_TAB.0 && !shift) {
            if !self.results.is_empty() {
                self.selected_idx = (self.selected_idx + 1) % self.results.len();
                self.ensure_selected_visible();
                self.render();
            }
            return;
        }
        if ctrl && vk == VK_A.0 {
            self.select_all = !self.query.is_empty();
            self.caret_char = self.query.chars().count();
            self.caret_visible = true;
            self.render();
            return;
        }
        if ctrl && vk == VK_V.0 {
            if let Some(txt) = read_text_from_clipboard() {
                let single_line = txt.replace(['\r', '\n'], " ");
                if !single_line.is_empty() {
                    self.insert_text(&single_line);
                }
            }
            return;
        }
        if ctrl && vk == VK_C.0 {
            if let Some(res) = self.results.get(self.selected_idx) {
                let copy_str = match &res.kind {
                    SearchEntryKind::Calculator(v) => v.clone(),
                    _ if !res.path.is_empty() => res.path.clone(),
                    _ => res.title.clone(),
                };
                self.emit(UiCommand::CopyToClipboard(copy_str));
            }
            return;
        }
        if vk == VK_BACK.0 {
            if self.select_all {
                self.query.clear();
                self.caret_char = 0;
                self.select_all = false;
                self.on_query_changed();
                return;
            }
            if self.caret_char > 0 {
                let delete_from = if ctrl {
                    let chars: Vec<char> = self.query.chars().collect();
                    let mut i = self.caret_char.saturating_sub(1);
                    while i > 0 && chars[i].is_whitespace() {
                        i -= 1;
                    }
                    while i > 0 && !chars[i - 1].is_whitespace() {
                        i -= 1;
                    }
                    i
                } else {
                    self.caret_char - 1
                };
                let b0 = char_to_byte_idx(&self.query, delete_from);
                let b1 = char_to_byte_idx(&self.query, self.caret_char);
                self.query.replace_range(b0..b1, "");
                self.caret_char = delete_from;
                self.caret_visible = true;
                self.on_query_changed();
            }
            return;
        }
        if vk == VK_DELETE.0 {
            if self.select_all {
                self.query.clear();
                self.caret_char = 0;
                self.select_all = false;
                self.on_query_changed();
                return;
            }
            let len = self.query.chars().count();
            if self.caret_char < len {
                let b0 = char_to_byte_idx(&self.query, self.caret_char);
                let b1 = char_to_byte_idx(&self.query, self.caret_char + 1);
                self.query.replace_range(b0..b1, "");
                self.caret_visible = true;
                self.on_query_changed();
            }
            return;
        }
        if vk == VK_LEFT.0 {
            self.select_all = false;
            self.caret_char = self.caret_char.saturating_sub(1);
            self.caret_visible = true;
            self.render();
            return;
        }
        if vk == VK_RIGHT.0 {
            self.select_all = false;
            self.caret_char = (self.caret_char + 1).min(self.query.chars().count());
            self.caret_visible = true;
            self.render();
            return;
        }
        if vk == VK_HOME.0 {
            self.select_all = false;
            self.caret_char = 0;
            self.caret_visible = true;
            self.render();
            return;
        }
        if vk == VK_END.0 {
            self.select_all = false;
            self.caret_char = self.query.chars().count();
            self.caret_visible = true;
            self.render();
        }
    }

    fn on_mouse_move(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        for (hit, r) in &self.hits {
            if let SpotHit::Row(idx) = *hit {
                if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                    if self.selected_idx != idx {
                        self.selected_idx = idx;
                        self.render();
                    }
                    return;
                }
            }
        }
    }

    fn on_click(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let ctrl = is_vk_down(VK_CONTROL.0);
        for (hit, r) in self.hits.clone() {
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                match hit {
                    SpotHit::ClearBtn => {
                        self.query.clear();
                        self.caret_char = 0;
                        self.select_all = false;
                        self.on_query_changed();
                    }
                    SpotHit::Row(idx) => {
                        self.selected_idx = idx;
                        self.activate_selected(ctrl);
                    }
                }
                return;
            }
        }
    }

    fn on_wheel(&mut self, delta: i16) {
        if self.results.len() <= MAX_VISIBLE_ROWS {
            return;
        }
        let max_off = self.results.len() - MAX_VISIBLE_ROWS;
        if delta > 0 {
            self.scroll_offset = self.scroll_offset.saturating_sub(1);
        } else {
            self.scroll_offset = (self.scroll_offset + 1).min(max_off);
        }
        self.render();
    }
}

impl Drop for SpotlightWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_CARET);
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

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut)
    } else {
        s.to_string()
    }
}

fn truncate_middle_path(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let keep_head = max_chars / 3;
    let keep_tail = max_chars.saturating_sub(keep_head + 1);
    let head: String = chars[..keep_head].iter().collect();
    let tail: String = chars[chars.len() - keep_tail..].iter().collect();
    format!("{}…{}", head, tail)
}

unsafe fn draw_special_badge_icon(
    dc: &ID2D1DeviceContext,
    kind: &SearchEntryKind,
    r: D2D_RECT_F,
    accent: D2D1_COLOR_F,
) {
    let bg_col = match kind {
        SearchEntryKind::Calculator(_) => rgba(0.98, 0.58, 0.12, 0.94),
        SearchEntryKind::WebSearch(_) => accent,
        SearchEntryKind::SystemAction(_) => rgba(0.45, 0.47, 0.55, 0.90),
        _ => rgba(0.35, 0.50, 0.95, 0.90),
    };
    if let Ok(b) = dc.CreateSolidColorBrush(&bg_col, None) {
        dc.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: r, radiusX: 8.0, radiusY: 8.0 },
            &b,
        );
    }
    let Ok(wb) = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.96), None) else {
        return;
    };
    let cx = (r.left + r.right) * 0.5;
    let cy = (r.top + r.bottom) * 0.5;

    match kind {
        SearchEntryKind::Calculator(_) => {
            dc.DrawLine(D2D_POINT_2F { x: cx - 6.0, y: cy - 3.0 }, D2D_POINT_2F { x: cx + 6.0, y: cy - 3.0 }, &wb, 2.0, None);
            dc.DrawLine(D2D_POINT_2F { x: cx - 6.0, y: cy + 3.0 }, D2D_POINT_2F { x: cx + 6.0, y: cy + 3.0 }, &wb, 2.0, None);
        }
        SearchEntryKind::WebSearch(_) => {
            dc.DrawEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 7.5, radiusY: 7.5 },
                &wb,
                1.6,
                None,
            );
            dc.DrawLine(D2D_POINT_2F { x: cx - 7.5, y: cy }, D2D_POINT_2F { x: cx + 7.5, y: cy }, &wb, 1.3, None);
            dc.DrawLine(D2D_POINT_2F { x: cx, y: cy - 7.5 }, D2D_POINT_2F { x: cx, y: cy + 7.5 }, &wb, 1.3, None);
        }
        _ => {
            dc.DrawEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 5.5, radiusY: 5.5 },
                &wb,
                2.0,
                None,
            );
        }
    }
}

unsafe extern "system" fn spotlight_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SpotlightWindow;
    if !ptr.is_null() {
        let win = &mut *ptr;
        match msg {
            WM_CHAR => {
                win.on_char(wparam.0 as u32);
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                win.on_keydown(wparam.0 as u16);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                win.on_mouse_move(x, y);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                win.on_click(x, y);
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                win.on_wheel(delta);
                return LRESULT(0);
            }
            WM_TIMER => {
                if wparam.0 == TIMER_CARET {
                    win.caret_visible = !win.caret_visible;
                    win.render();
                }
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0 {
                    win.hide();
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
