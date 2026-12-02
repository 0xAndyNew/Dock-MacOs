use super::{shell_open, to_wide};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHFileOperationW, SHQueryRecycleBinW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW, SHQUERYRBINFO,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecycleBinStatus {
    pub item_count: i64,
    pub size_bytes: i64,
}

impl RecycleBinStatus {
    pub fn is_empty(&self) -> bool {
        self.item_count <= 0
    }
}

pub fn query_recycle_bin() -> RecycleBinStatus {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    unsafe {
        if SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() {
            return RecycleBinStatus {
                item_count: info.i64NumItems,
                size_bytes: info.i64Size,
            };
        }
    }
    RecycleBinStatus::default()
}

pub fn open_recycle_bin() {
    shell_open("shell:RecycleBinFolder", None);
}

/// Empties the Windows Recycle Bin with the standard confirmation dialog (just like macOS Empty Trash).
pub fn empty_recycle_bin(owner: HWND) {
    unsafe {
        let _ = SHEmptyRecycleBinW(owner, PCWSTR::null(), 0);
    }
}

/// Moves one or more files/folders to the Recycle Bin when dragged onto the Trash icon.
pub fn move_paths_to_trash(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    // SHFileOperationW requires a double-NUL terminated list of UTF-16 strings
    let mut buf: Vec<u16> = Vec::new();
    for p in paths {
        buf.extend(to_wide(p));
    }
    buf.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(buf.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
        fAnyOperationsAborted: Default::default(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    unsafe { SHFileOperationW(&mut op) == 0 }
}
