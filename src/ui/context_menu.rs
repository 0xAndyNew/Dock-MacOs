use crate::platform::{to_wide, RectI};
use crate::render::glass::{apply_acrylic_blur, macos_glass_tint};
use crate::render::popover_renderer::{PopoverRenderer, PopoverRow};
use crate::render::{CompositionSurface, GpuContext};
use crate::ui::UiCommand;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_MENU};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, KillTimer, PostMessageW,
    RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_USERDATA, HWND_TOPMOST, SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

#[derive(Debug, Clone)]
pub struct ContextMenuItem {
    pub label: String,
    pub alt_label: Option<String>,
    pub command: UiCommand,
    pub alt_command: Option<UiCommand>,
    pub checked: bool,
    pub destructive: bool,
    pub alt_destructive: bool,
}

#[derive(Debug, Clone)]
pub enum ContextMenuEntry {
    Item(ContextMenuItem),
    Header(String),
    Separator,
}

pub struct ContextMenuPopup {
    hwnd: HWND,
    owner_hwnd: HWND,
    gpu: Rc<GpuContext>,
    renderer: PopoverRenderer,
    surface: Option<CompositionSurface>,
    entries: Vec<ContextMenuEntry>,
    hits: Vec<(usize, D2D_RECT_F)>,
    hovered_id: Option<usize>,
    alt_held: bool,
    dark: bool,
    dpi_scale: f32,
    w_dips: f32,
    h_dips: f32,
    visible: bool,
    cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
}

impl ContextMenuPopup {
    pub fn new(
        gpu: Rc<GpuContext>,
        owner_hwnd: HWND,
        cmd_queue: Arc<Mutex<Vec<UiCommand>>>,
    ) -> windows::core::Result<Box<Self>> {
        let renderer = PopoverRenderer::new(&gpu)?;
        let cls_name = to_wide("MacDockContextMenuClass");
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(menu_wnd_proc),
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
                owner_hwnd,
                gpu,
                renderer,
                surface: None,
                entries: Vec::new(),
                hits: Vec::new(),
                hovered_id: None,
                alt_held: false,
                dark: true,
                dpi_scale: 1.0,
                w_dips: 200.0,
                h_dips: 100.0,
                visible: false,
                cmd_queue,
            });

            let ptr = &mut *popup as *mut ContextMenuPopup as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            Ok(popup)
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Shows the macOS frosted menu anchored above `(anchor_x, anchor_y)` (or below if `open_downward`).
    pub fn show(
        &mut self,
        entries: Vec<ContextMenuEntry>,
        anchor_x: i32,
        anchor_y: i32,
        monitor_bounds: RectI,
        dpi: u32,
        dark: bool,
        open_downward: bool,
    ) {
        self.entries = entries;
        self.dark = dark;
        self.dpi_scale = (dpi as f32 / 96.0).max(1.0);
        self.hovered_id = None;
        self.alt_held = is_alt_pressed();

        let rows = self.build_rows();
        let (w_dips, h_dips) = PopoverRenderer::measure_menu(&rows);
        self.w_dips = w_dips;
        self.h_dips = h_dips;

        let w_px = (w_dips * self.dpi_scale).ceil() as i32;
        let h_px = (h_dips * self.dpi_scale).ceil() as i32;

        let mut x = anchor_x - w_px / 2;
        if open_downward {
            x = anchor_x;
        }
        x = x.clamp(monitor_bounds.left + 6, (monitor_bounds.right - w_px - 6).max(monitor_bounds.left + 6));

        let mut y = if open_downward {
            anchor_y + 2
        } else {
            anchor_y - h_px - 8
        };
        y = y.clamp(monitor_bounds.top + 6, (monitor_bounds.bottom - h_px - 6).max(monitor_bounds.top + 6));

        unsafe {
            apply_acrylic_blur(self.hwnd, macos_glass_tint(dark, 0.72), true);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w_px,
                h_px,
                SWP_SHOWWINDOW,
            );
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
            // Poll Alt key at 30Hz while open so holding Alt flips "Quit" -> "Force Quit" live!
            let _ = SetTimer(self.hwnd, 1, 33, None);
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = KillTimer(self.hwnd, 1);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.hovered_id = None;
        }
    }

    fn build_rows(&self) -> Vec<PopoverRow> {
        let mut rows = Vec::with_capacity(self.entries.len());
        for (idx, entry) in self.entries.iter().enumerate() {
            match entry {
                ContextMenuEntry::Header(h) => rows.push(PopoverRow::Header(h.clone())),
                ContextMenuEntry::Separator => rows.push(PopoverRow::Separator),
                ContextMenuEntry::Item(it) => {
                    let label = if self.alt_held {
                        it.alt_label.clone().unwrap_or_else(|| it.label.clone())
                    } else {
                        it.label.clone()
                    };
                    let destructive = if self.alt_held && it.alt_label.is_some() {
                        it.alt_destructive
                    } else {
                        it.destructive
                    };
                    rows.push(PopoverRow::Action {
                        id: idx,
                        label,
                        checked: it.checked,
                        destructive,
                        disabled: false,
                    });
                }
            }
        }
        rows
    }

    fn render(&mut self) {
        let rows = self.build_rows();
        if let Some(surf) = &mut self.surface {
            self.hits = self.renderer.render_menu(
                surf,
                self.w_dips,
                self.h_dips,
                &rows,
                self.hovered_id,
                self.dark,
            );
            surf.present(false);
        }
    }

    fn on_mouse_move(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.dpi_scale;
        let y = y_px as f32 / self.dpi_scale;
        let new_hover = self
            .hits
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(id, _)| *id);
        if new_hover != self.hovered_id {
            self.hovered_id = new_hover;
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
            .map(|(id, _)| *id);
        let alt = is_alt_pressed();
        if let Some(idx) = hit {
            if let Some(ContextMenuEntry::Item(it)) = self.entries.get(idx) {
                let cmd = if alt {
                    it.alt_command.clone().unwrap_or_else(|| it.command.clone())
                } else {
                    it.command.clone()
                };
                if let Ok(mut q) = self.cmd_queue.lock() {
                    q.push(cmd);
                }
                unsafe {
                    let _ = PostMessageW(self.owner_hwnd, crate::ui::WM_MACDOCK_COMMAND, WPARAM(0), LPARAM(0));
                }
            }
        }
        self.hide();
    }

    fn on_timer(&mut self) {
        let alt = is_alt_pressed();
        if alt != self.alt_held {
            self.alt_held = alt;
            self.render();
        }
    }
}

impl Drop for ContextMenuPopup {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn is_alt_pressed() -> bool {
    unsafe { (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ContextMenuPopup;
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
            WM_TIMER => {
                popup.on_timer();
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
