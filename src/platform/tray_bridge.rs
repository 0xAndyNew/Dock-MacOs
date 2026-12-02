use super::to_wide;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, TreeScope_Descendants,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

#[derive(Debug, Clone)]
pub struct TrayAppItem {
    pub name: String,
    pub index: usize,
}

/// Safely enumerates background Windows System Tray icons via UI Automation (zero DLL injection).
/// Works even while `Shell_TrayWnd` is hidden so UniKey/Discord/Zalo/VPN stay reachable from Top Menu Bar!
pub fn list_tray_icons() -> Vec<TrayAppItem> {
    let mut items = Vec::new();
    unsafe {
        let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            return items;
        };
        let cls = to_wide("Shell_TrayWnd");
        let Ok(tray_hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return items;
        };
        if tray_hwnd.0.is_null() {
            return items;
        }
        let Ok(root) = uia.ElementFromHandle(tray_hwnd) else {
            return items;
        };
        let Ok(cond) = uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &windows::core::VARIANT::from(UIA_ButtonControlTypeId.0),
        ) else {
            return items;
        };
        let Ok(found) = root.FindAll(TreeScope_Descendants, &cond) else {
            return items;
        };
        let count = found.Length().unwrap_or(0);
        for i in 0..count {
            if let Ok(el) = found.GetElement(i) {
                let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                // Skip built-in taskbar chrome buttons (Start, Search, Task View, Widgets, Clock)
                let lower = name.to_ascii_lowercase();
                if name.is_empty()
                    || lower.contains("start")
                    || lower.contains("search")
                    || lower.contains("task view")
                    || lower.contains("widgets")
                    || lower.contains("show desktop")
                    || lower.contains("system tray chevron")
                    || lower.contains("system clock")
                {
                    continue;
                }
                items.push(TrayAppItem {
                    name,
                    index: i as usize,
                });
            }
        }
    }
    items
}

/// Invokes (clicks) a tray button discovered by `list_tray_icons()`.
pub fn invoke_tray_icon(target_name: &str) -> bool {
    unsafe {
        let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            return false;
        };
        let cls = to_wide("Shell_TrayWnd");
        let Ok(tray_hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return false;
        };
        let Ok(root) = uia.ElementFromHandle(tray_hwnd) else {
            return false;
        };
        let Ok(cond) = uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &windows::core::VARIANT::from(UIA_ButtonControlTypeId.0),
        ) else {
            return false;
        };
        let Ok(found) = root.FindAll(TreeScope_Descendants, &cond) else {
            return false;
        };
        let count = found.Length().unwrap_or(0);
        for i in 0..count {
            if let Ok(el) = found.GetElement(i) {
                let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                if name == target_name {
                    if let Ok(pattern) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                        return pattern.Invoke().is_ok();
                    }
                }
            }
        }
    }
    false
}
