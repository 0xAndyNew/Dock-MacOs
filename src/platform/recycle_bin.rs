use super::{shell_open, to_wide};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHFileOperationW, SHQueryRecycleBinW, FOF_ALLOWUNDO, FO_DELETE,
    SHFILEOPSTRUCTW, SHQUERYRBINFO,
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

/// Returns `true` for critical drive roots or top-level Windows/Program directories that
/// should never be sent to the Recycle Bin by an accidental drag-and-drop onto the Dock Trash.
pub fn is_protected_system_path(raw_path: &str) -> bool {
    let trimmed = raw_path
        .trim()
        .trim_matches('"')
        .replace('/', "\\");
    let stripped = trimmed.trim_end_matches('\\');
    if stripped.is_empty() {
        return true;
    }
    let lower = stripped.to_ascii_lowercase();

    // Drive roots like `C:`, `D:` or UNC share roots `\\server\share`
    let b = lower.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return true;
    }
    if lower.starts_with("\\\\") {
        let parts: Vec<&str> = lower
            .trim_start_matches('\\')
            .split('\\')
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() <= 2 {
            return true;
        }
    }

    // Protected top-level Windows / Program installation roots on any drive letter
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        let rel = &lower[3..];
        if matches!(
            rel,
            "windows"
                | "windows\\system32"
                | "windows\\syswow64"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "users"
        ) {
            return true;
        }
    }

    // Current user's profile / Desktop / Programs root folders
    for var in ["USERPROFILE", "LOCALAPPDATA", "APPDATA"] {
        if let Ok(val) = std::env::var(var) {
            let norm = val.trim().trim_end_matches('\\').to_ascii_lowercase();
            if !norm.is_empty() && (lower == norm || lower == format!("{}\\programs", norm)) {
                return true;
            }
        }
    }

    false
}

/// Moves one or more files/folders to the Recycle Bin when explicitly dropped onto the Trash icon.
/// Always uses `FOF_ALLOWUNDO` WITH Windows' standard confirmation UI (never silent deletion)
/// and refuses critical system/program root folders.
pub fn move_paths_to_trash(owner: HWND, paths: &[String]) -> bool {
    if paths.is_empty() || paths.iter().any(|p| is_protected_system_path(p)) {
        return false;
    }
    // SHFileOperationW requires a double-NUL terminated list of UTF-16 strings
    let mut buf: Vec<u16> = Vec::new();
    for p in paths {
        buf.extend(to_wide(p));
    }
    buf.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(buf.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: FOF_ALLOWUNDO.0 as u16,
        fAnyOperationsAborted: Default::default(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}
