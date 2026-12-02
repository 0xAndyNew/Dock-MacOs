use crate::platform::{to_wide, RectI};
use windows::core::{s, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, ShowWindow,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOREDRAW, SWP_SHOWWINDOW, SW_HIDE, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32, // AABBGGRR
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut AccentPolicy,
    cb_data: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

/// Enables Windows 11 real-time hardware Acrylic frosted-glass blur behind an HWND.
/// `abgr_tint`: color in `0xAABBGGRR` format (e.g., `0x66222228` dark / `0x77F4F4F8` light).
pub fn apply_acrylic_blur(hwnd: HWND, abgr_tint: u32, rounded_corners: bool) {
    unsafe {
        if rounded_corners {
            let pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const _,
                std::mem::size_of_val(&pref) as u32,
            );
        }

        let user32_name = to_wide("user32.dll");
        if let Ok(hmod) = LoadLibraryW(PCWSTR(user32_name.as_ptr())) {
            if let Some(proc_addr) = GetProcAddress(hmod, s!("SetWindowCompositionAttribute")) {
                let func: SetWindowCompositionAttributeFn = std::mem::transmute(proc_addr);
                let mut policy = AccentPolicy {
                    accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    accent_flags: 2, // draw all borders cleanly
                    gradient_color: abgr_tint,
                    animation_id: 0,
                };
                let mut data = WindowCompositionAttribData {
                    attrib: WCA_ACCENT_POLICY,
                    pv_data: &mut policy,
                    cb_data: std::mem::size_of::<AccentPolicy>(),
                };
                if func(hwnd, &mut data) == 0 {
                    // Fallback to standard blurbehind if acrylic fails
                    let mut fb_policy = AccentPolicy {
                        accent_state: ACCENT_ENABLE_BLURBEHIND,
                        accent_flags: 2,
                        gradient_color: abgr_tint,
                        animation_id: 0,
                    };
                    let mut fb_data = WindowCompositionAttribData {
                        attrib: WCA_ACCENT_POLICY,
                        pv_data: &mut fb_policy,
                        cb_data: std::mem::size_of::<AccentPolicy>(),
                    };
                    let _ = func(hwnd, &mut fb_data);
                }
            }
        }
    }
}

pub fn macos_glass_tint(dark_mode: bool, opacity: f32) -> u32 {
    let alpha = ((opacity.clamp(0.15, 0.90)) * 255.0) as u32;
    if dark_mode {
        // Deep macOS Sonoma dark smoke glass (RGB ~ 28, 28, 34)
        (alpha << 24) | (0x22 << 16) | (0x1C << 8) | 0x1C
    } else {
        // Frosted macOS Sonoma light glass (RGB ~ 244, 244, 248)
        (alpha << 24) | (0xF8 << 16) | (0xF4 << 8) | 0xF4
    }
}

/// Synchronized hardware-blurred rounded-pill backdrop HWND that sits strictly *behind* the Dock's
/// transparent DirectComposition foreground HWND so icons can rise above the glass pill with zero
/// rectangular blur artifacts!
pub struct DockBackdropPill {
    pub hwnd: HWND,
    last_rect: RectI,
    last_radius: i32,
    last_dark: bool,
    visible: bool,
}

impl DockBackdropPill {
    pub fn new(dark_mode: bool, opacity: f32) -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let cls_name = to_wide("MacDockBackdropPillClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(backdrop_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
                PCWSTR(cls_name.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            apply_acrylic_blur(hwnd, macos_glass_tint(dark_mode, opacity), true);

            Some(Self {
                hwnd,
                last_rect: RectI::default(),
                last_radius: 0,
                last_dark: dark_mode,
                visible: false,
            })
        }
    }

    /// Moves/resizes the blurred glass pill directly behind `foreground_hwnd`.
    pub fn sync(
        &mut self,
        foreground_hwnd: HWND,
        rect: RectI,
        corner_radius_px: i32,
        dark_mode: bool,
        opacity: f32,
        show: bool,
    ) {
        unsafe {
            if !show || rect.width() <= 4 || rect.height() <= 4 {
                if self.visible {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    self.visible = false;
                }
                return;
            }

            if dark_mode != self.last_dark {
                self.last_dark = dark_mode;
                apply_acrylic_blur(self.hwnd, macos_glass_tint(dark_mode, opacity), true);
            }

            // Use native Windows 11 GPU-accelerated DWMWCP_ROUND without legacy GDI SetWindowRgn
            // (eliminates DWM surface reallocation stalls during 120fps hover magnification!).
            let moved_enough = (rect.left - self.last_rect.left).abs() >= 1
                || (rect.top - self.last_rect.top).abs() >= 1
                || (rect.width() - self.last_rect.width()).abs() >= 1
                || (rect.height() - self.last_rect.height()).abs() >= 1;

            if moved_enough || !self.visible {
                let flags = if self.visible {
                    SWP_NOACTIVATE | SWP_NOREDRAW | SWP_ASYNCWINDOWPOS
                } else {
                    SWP_NOACTIVATE | SWP_SHOWWINDOW
                };
                let _ = SetWindowPos(
                    self.hwnd,
                    foreground_hwnd,
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height(),
                    flags,
                );
                self.last_rect = rect;
                self.last_radius = corner_radius_px;
                self.visible = true;
            }
        }
    }
}

impl Drop for DockBackdropPill {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn backdrop_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
