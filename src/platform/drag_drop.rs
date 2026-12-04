use std::sync::{Arc, Mutex};
use windows::core::{implement, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINTL, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IDataObject, CLSCTX_INPROC_SERVER, DVASPECT_CONTENT,
    FORMATETC, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP,
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragQueryFileW, FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_NODEREFERENCELINKS, HDROP, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::to_wide;

pub const WM_MACDOCK_OLE_DRAG: u32 = 0x8000 + 102; // WM_APP + 102

#[derive(Debug, Clone)]
pub enum ExternalDragEvent {
    Enter { paths: Vec<String>, screen_x: i32, screen_y: i32 },
    Over { screen_x: i32, screen_y: i32 },
    Leave,
    Drop { paths: Vec<String>, screen_x: i32, screen_y: i32 },
}

pub type DragEventQueue = Arc<Mutex<Vec<ExternalDragEvent>>>;

/// Chooses a single non-destructive OLE drop effect masked against the source's allowed effects.
/// NEVER returns `DROPEFFECT_MOVE`, so Windows Explorer or any drag source will never delete
/// the original file/executable after dropping onto the Dock.
fn write_safe_effect(pdweffect: *mut DROPEFFECT, accept: bool) {
    if pdweffect.is_null() {
        return;
    }
    unsafe {
        if !accept {
            *pdweffect = DROPEFFECT_NONE;
            return;
        }
        let allowed = (*pdweffect).0;
        *pdweffect = if (allowed & DROPEFFECT_LINK.0) != 0 {
            DROPEFFECT_LINK
        } else if (allowed & DROPEFFECT_COPY.0) != 0 {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
    }
}

#[implement(IDropTarget)]
struct DockDropTarget {
    notify_hwnd: HWND,
    queue: DragEventQueue,
    current_paths: Mutex<Vec<String>>,
}

impl DockDropTarget {
    fn push_event(&self, ev: ExternalDragEvent) {
        if let Ok(mut q) = self.queue.lock() {
            q.push(ev);
        }
        unsafe {
            let _ = PostMessageW(self.notify_hwnd, WM_MACDOCK_OLE_DRAG, WPARAM(0), LPARAM(0));
        }
    }
}

impl IDropTarget_Impl for DockDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let paths = pdataobj.map(extract_hdrop_paths).unwrap_or_default();
        let has_files = !paths.is_empty();
        if let Ok(mut cur) = self.current_paths.lock() {
            *cur = paths.clone();
        }
        if has_files {
            self.push_event(ExternalDragEvent::Enter {
                paths,
                screen_x: pt.x,
                screen_y: pt.y,
            });
            write_safe_effect(pdweffect, true);
        } else {
            write_safe_effect(pdweffect, false);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let has_files = self
            .current_paths
            .lock()
            .map(|c| !c.is_empty())
            .unwrap_or(false);
        if has_files {
            self.push_event(ExternalDragEvent::Over {
                screen_x: pt.x,
                screen_y: pt.y,
            });
            write_safe_effect(pdweffect, true);
        } else {
            write_safe_effect(pdweffect, false);
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if let Ok(mut cur) = self.current_paths.lock() {
            cur.clear();
        }
        self.push_event(ExternalDragEvent::Leave);
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let paths = pdataobj
            .map(extract_hdrop_paths)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                self.current_paths
                    .lock()
                    .map(|c| c.clone())
                    .unwrap_or_default()
            });
        if let Ok(mut cur) = self.current_paths.lock() {
            cur.clear();
        }
        if !paths.is_empty() {
            self.push_event(ExternalDragEvent::Drop {
                paths,
                screen_x: pt.x,
                screen_y: pt.y,
            });
            write_safe_effect(pdweffect, true);
        } else {
            write_safe_effect(pdweffect, false);
        }
        Ok(())
    }
}

fn extract_hdrop_paths(data_obj: &IDataObject) -> Vec<String> {
    let mut paths = Vec::new();
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };

    unsafe {
        if let Ok(mut medium) = data_obj.GetData(&fmt) {
            let hdrop = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let written = DragQueryFileW(hdrop, i, Some(&mut buf));
                    if written > 0 {
                        paths.push(String::from_utf16_lossy(&buf[..written as usize]));
                    }
                }
            }
            ReleaseStgMedium(&mut medium);
        }
    }
    paths
}

pub struct OleDropRegistration {
    hwnd: HWND,
    registered: bool,
}

impl OleDropRegistration {
    pub fn register(drop_hwnd: HWND, notify_hwnd: HWND, queue: DragEventQueue) -> Self {
        unsafe {
            let target: IDropTarget = DockDropTarget {
                notify_hwnd,
                queue,
                current_paths: Mutex::new(Vec::new()),
            }
            .into();
            let ok = RegisterDragDrop(drop_hwnd, &target).is_ok();
            if !ok {
                tracing::warn!("RegisterDragDrop failed on hwnd {:?}", drop_hwnd);
            }
            Self {
                hwnd: drop_hwnd,
                registered: ok,
            }
        }
    }
}

impl Drop for OleDropRegistration {
    fn drop(&mut self) {
        if self.registered {
            unsafe {
                let _ = RevokeDragDrop(self.hwnd);
            }
        }
    }
}

/// Opens a native Windows 11 File Open dialog so the user can pick any `.exe`, `.lnk` shortcut,
/// `.url`, `.bat`, `.cmd`, `.msc`, or file to pin to the Dock without dereferencing shortcuts!
pub fn pick_app_to_pin(owner: HWND) -> Option<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NODEREFERENCELINKS);
        let title = to_wide("Thêm ứng dụng / Shortcut vào Dock");
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

        let f_app_name = to_wide("Ứng dụng & Shortcut (*.exe; *.lnk; *.url; *.bat; *.cmd; *.msc)");
        let f_app_spec = to_wide("*.exe;*.lnk;*.url;*.bat;*.cmd;*.msc");
        let f_all_name = to_wide("Tất cả tệp (*.*)");
        let f_all_spec = to_wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(f_app_name.as_ptr()),
                pszSpec: PCWSTR(f_app_spec.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(f_all_name.as_ptr()),
                pszSpec: PCWSTR(f_all_spec.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);

        if dialog.Show(owner).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}
