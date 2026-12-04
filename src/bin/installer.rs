#![windows_subsystem = "windows"]

use macdock::config::persistence::{load_config, save_config};
use macdock::platform::system_info::{set_launch_at_startup, set_launch_at_startup_for_path};
use macdock::platform::taskbar::restore_windows_taskbar;
use macdock::platform::{shell_open_sync, to_wide};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, MessageBoxW, PostMessageW, IDYES, MB_ICONERROR, MB_ICONINFORMATION,
    MB_ICONQUESTION, MB_OK, MB_YESNO, WM_CLOSE,
};

const APP_VERSION: &str = "0.10.20";
const EMBEDDED_MACDOCK_EXE: &[u8] = include_bytes!("../../target/release/macdock.exe");

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a.eq_ignore_ascii_case("--uninstall")) {
        run_uninstall();
    } else {
        run_install();
    }

    unsafe {
        CoUninitialize();
    }
}

fn install_dir() -> PathBuf {
    let local = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"C:\ProgramData"));
    local.join("Programs").join("MacDock")
}

fn start_menu_dir() -> PathBuf {
    let appdata = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("MacDock")
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join("MacDock.lnk"))
}

fn stop_running_macdock(app_exe: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    unsafe {
        let cls = to_wide("MacDockMainWindowClass");
        let mut prev = HWND::default();
        loop {
            match FindWindowExW(HWND::default(), prev, PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                Ok(hwnd) if !hwnd.0.is_null() => {
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    prev = hwnd;
                }
                _ => break,
            }
        }
    }

    // Wait up to 2.5s for MacDock to finish restoring the taskbar and release MacDock.exe cleanly
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(100));
        if !app_exe.exists() || fs::OpenOptions::new().write(true).open(app_exe).is_ok() {
            break;
        }
    }

    // Final safety fallback if an older/stuck instance is still locking MacDock.exe
    if app_exe.exists() && fs::OpenOptions::new().write(true).open(app_exe).is_err() {
        let _ = std::process::Command::new("taskkill.exe")
            .args(["/IM", "MacDock.exe", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        thread::sleep(Duration::from_millis(350));
    }

    restore_windows_taskbar();
}

fn run_install() {
    let dir = install_dir();
    let confirm = msg_box(
        "Cài đặt MacDock (macOS Dock & Menu Bar)",
        &format!(
            "Bạn có muốn cài đặt MacDock v{} vào máy không?\n\n\
             Thư mục cài đặt:\n{}\n\n\
             Bao gồm:\n\
             • macOS Liquid Glass Dock 120–240Hz (phóng đại mượt, kéo thả an toàn, Poof, Stacks, Trash)\n\
             • Tìm kiếm nhanh Spotlight (Alt + Space) quét ứng dụng, tệp tin toàn Windows & máy tính nhanh\n\
             • Khay ứng dụng chạy nền (^ System Tray), huy hiệu đếm cửa sổ & ghim ứng dụng UWP/Store\n\
             • Hiệu ứng Genie GPU 3px đa màn hình & Control Center tích hợp ngay trên Dock\n\
             • Phím tắt khẩn cấp Ctrl + Shift + Alt + T bật/tắt lại Taskbar Windows",
            APP_VERSION,
            dir.display()
        ),
        MB_YESNO | MB_ICONQUESTION,
    );
    if confirm != IDYES.0 {
        return;
    }

    let app_exe = dir.join("MacDock.exe");
    stop_running_macdock(&app_exe);

    if let Err(e) = fs::create_dir_all(&dir) {
        msg_box(
            "Lỗi cài đặt MacDock",
            &format!("Không thể tạo thư mục cài đặt:\n{}", e),
            MB_OK | MB_ICONERROR,
        );
        return;
    }

    if let Err(e) = fs::write(&app_exe, EMBEDDED_MACDOCK_EXE) {
        msg_box(
            "Lỗi cài đặt MacDock",
            &format!(
                "Không thể ghi file MacDock.exe (hãy đóng MacDock nếu đang chạy):\n{}",
                e
            ),
            MB_OK | MB_ICONERROR,
        );
        return;
    }

    // Copy self as Uninstaller in install directory
    let uninstaller_exe = dir.join("MacDock-Uninstall.exe");
    if let Ok(current_exe) = std::env::current_exe() {
        let _ = fs::copy(current_exe, &uninstaller_exe);
    }

    // Create Start Menu shortcuts
    let sm_dir = start_menu_dir();
    let _ = fs::create_dir_all(&sm_dir);
    let _ = create_shortcut(
        &sm_dir.join("MacDock.lnk"),
        &app_exe,
        None,
        &dir,
        "MacDock - macOS Dock & Top Menu Bar cho Windows 11",
    );
    let _ = create_shortcut(
        &sm_dir.join("Uninstall MacDock.lnk"),
        &uninstaller_exe,
        Some("--uninstall"),
        &dir,
        "Gỡ cài đặt MacDock và khôi phục Windows Taskbar",
    );

    // Create Desktop shortcut
    if let Some(desk_lnk) = desktop_shortcut_path() {
        let _ = create_shortcut(
            &desk_lnk,
            &app_exe,
            None,
            &dir,
            "MacDock - macOS Dock & Top Menu Bar",
        );
    }

    // Register in Windows Installed Apps (Add/Remove Programs)
    register_uninstall_entry(&dir, &app_exe, &uninstaller_exe);

    // Ask whether to auto-launch with Windows (uses zero-delay Task Scheduler / Serialize startup)
    let startup_ans = msg_box(
        "Khởi động cùng Windows",
        "Bạn có muốn MacDock tự động chạy tức thì ngay khi mở máy Windows (bỏ độ trễ khởi động) không?",
        MB_YESNO | MB_ICONQUESTION,
    );
    let enable_startup = startup_ans == IDYES.0;
    let _ = set_launch_at_startup_for_path(&app_exe, enable_startup);
    let mut cfg = load_config();
    cfg.launch_at_startup = enable_startup;
    let _ = save_config(&cfg);

    // Ask whether to launch MacDock immediately
    let launch_ans = msg_box(
        "Cài đặt hoàn tất!",
        &format!(
            "MacDock v{} đã được cài đặt thành công!\n\n\
             • Shortcut đã được tạo trên Desktop và Start Menu.\n\
             • Nhấn Ctrl + Shift + Alt + T bất cứ lúc nào để ẩn/hiện lại Taskbar gốc Windows.\n\n\
             Bạn có muốn khởi chạy MacDock ngay bây giờ không?",
            APP_VERSION
        ),
        MB_YESNO | MB_ICONINFORMATION,
    );
    if launch_ans == IDYES.0 {
        shell_open_sync(&app_exe.to_string_lossy(), None);
    }
}

fn run_uninstall() {
    let confirm = msg_box(
        "Gỡ cài đặt MacDock",
        "Bạn có chắc chắn muốn gỡ cài đặt MacDock và khôi phục hoàn toàn thanh Taskbar gốc của Windows không?",
        MB_YESNO | MB_ICONQUESTION,
    );
    if confirm != IDYES.0 {
        return;
    }

    stop_running_macdock(&install_dir().join("MacDock.exe"));
    let _ = set_launch_at_startup(false);

    // Remove shortcuts
    if let Some(desk) = desktop_shortcut_path() {
        let _ = fs::remove_file(desk);
    }
    let _ = fs::remove_dir_all(start_menu_dir());

    // Remove Add/Remove Programs registry entry
    unsafe {
        let key = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MacDock");
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()));
    }

    // Remove MacDock.exe from install dir (uninstaller binary itself will be cleaned up on reboot/cmd)
    let dir = install_dir();
    let _ = fs::remove_file(dir.join("MacDock.exe"));
    restore_windows_taskbar();

    msg_box(
        "Đã gỡ cài đặt MacDock",
        "MacDock đã được gỡ cài đặt và thanh Taskbar gốc Windows đã được khôi phục hoàn toàn.",
        MB_OK | MB_ICONINFORMATION,
    );
}

fn create_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    args: Option<&str>,
    work_dir: &Path,
    description: &str,
) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let target_w = to_wide(&target_exe.to_string_lossy());
        link.SetPath(PCWSTR(target_w.as_ptr()))?;
        if let Some(a) = args {
            let args_w = to_wide(a);
            link.SetArguments(PCWSTR(args_w.as_ptr()))?;
        }
        let dir_w = to_wide(&work_dir.to_string_lossy());
        link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))?;
        let desc_w = to_wide(description);
        link.SetDescription(PCWSTR(desc_w.as_ptr()))?;

        let persist: IPersistFile = link.cast()?;
        let lnk_w = to_wide(&lnk_path.to_string_lossy());
        persist.Save(PCWSTR(lnk_w.as_ptr()), true)?;
        Ok(())
    }
}

fn register_uninstall_entry(dir: &Path, app_exe: &Path, uninstaller_exe: &Path) {
    unsafe {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MacDock");
        let mut hkey = Default::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return;
        }

        let uninstall_cmd = format!("\"{}\" --uninstall", uninstaller_exe.to_string_lossy());
        set_reg_sz(hkey, "DisplayName", "MacDock (macOS Dock & Menu Bar)");
        set_reg_sz(hkey, "DisplayVersion", APP_VERSION);
        set_reg_sz(hkey, "Publisher", "MacDock Rust");
        set_reg_sz(hkey, "InstallLocation", &dir.to_string_lossy());
        set_reg_sz(hkey, "DisplayIcon", &app_exe.to_string_lossy());
        set_reg_sz(hkey, "UninstallString", &uninstall_cmd);
        set_reg_dword(hkey, "NoModify", 1);
        set_reg_dword(hkey, "NoRepair", 1);

        let _ = RegCloseKey(hkey);
    }
}

unsafe fn set_reg_sz(
    hkey: windows::Win32::System::Registry::HKEY,
    name: &str,
    val: &str,
) {
    let n = to_wide(name);
    let v = to_wide(val);
    let bytes = std::slice::from_raw_parts(
        v.as_ptr() as *const u8,
        v.len() * std::mem::size_of::<u16>(),
    );
    let _ = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), 0, REG_SZ, Some(bytes));
}

unsafe fn set_reg_dword(
    hkey: windows::Win32::System::Registry::HKEY,
    name: &str,
    val: u32,
) {
    let n = to_wide(name);
    let bytes = val.to_le_bytes();
    let _ = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), 0, REG_DWORD, Some(&bytes));
}

fn msg_box(title: &str, body: &str, flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> i32 {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe { MessageBoxW(HWND::default(), PCWSTR(b.as_ptr()), PCWSTR(t.as_ptr()), flags).0 }
}
