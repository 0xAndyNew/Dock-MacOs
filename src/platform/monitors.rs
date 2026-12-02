use super::{from_wide_slice, RectI};
use crate::config::DockPosition;
use windows::Win32::Foundation::{BOOL, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFOEXW,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub handle: isize,
    pub device_name: String,
    pub is_primary: bool,
    pub bounds: RectI,
    pub work_area: RectI,
    pub dpi: u32,
}

impl MonitorInfo {
    pub fn scale_factor(&self) -> f32 {
        (self.dpi as f32 / 96.0).max(1.0)
    }

    /// Checks whether a cursor screen coordinate is pressing against the Dock's trigger edge.
    pub fn is_cursor_at_edge(&self, x: i32, y: i32, pos: DockPosition, edge_px: i32) -> bool {
        let edge = edge_px.max(2);
        match pos {
            DockPosition::Bottom => {
                x >= self.bounds.left
                    && x < self.bounds.right
                    && y >= self.bounds.bottom - edge
                    && y <= self.bounds.bottom + 2
            }
            DockPosition::Left => {
                y >= self.bounds.top
                    && y < self.bounds.bottom
                    && x >= self.bounds.left - 2
                    && x <= self.bounds.left + edge
            }
            DockPosition::Right => {
                y >= self.bounds.top
                    && y < self.bounds.bottom
                    && x >= self.bounds.right - edge
                    && x <= self.bounds.right + 2
            }
        }
    }
}

/// Enumerates all active monitors, preserving exact virtual-desktop coordinates (including negative offsets).
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let ptr = &mut monitors as *mut Vec<MonitorInfo>;
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(monitor_enum_proc), LPARAM(ptr as isize));
    }
    // Sort deterministically: primary first, then left-to-right
    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.bounds.left.cmp(&b.bounds.left))
            .then_with(|| a.bounds.top.cmp(&b.bounds.top))
    });
    monitors
}

pub fn monitor_at_point(monitors: &[MonitorInfo], x: i32, y: i32) -> Option<&MonitorInfo> {
    if let Some(m) = monitors.iter().find(|m| m.bounds.contains(x, y)) {
        return Some(m);
    }
    unsafe {
        let hm = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let h_val = hm.0 as isize;
        monitors.iter().find(|m| m.handle == h_val).or_else(|| monitors.first())
    }
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    if GetMonitorInfoW(hmonitor, &mut mi.monitorInfo as *mut _ as *mut _).as_bool() {
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        list.push(MonitorInfo {
            handle: hmonitor.0 as isize,
            device_name: from_wide_slice(&mi.szDevice),
            is_primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            bounds: RectI::from(mi.monitorInfo.rcMonitor),
            work_area: RectI::from(mi.monitorInfo.rcWork),
            dpi: dpi_x.max(96),
        });
    }
    BOOL(1)
}
