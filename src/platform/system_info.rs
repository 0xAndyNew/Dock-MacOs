use super::{from_wide_slice, to_wide};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows::core::{s, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::NetworkManagement::WiFi::{
    wlan_interface_state_connected, wlan_intf_opcode_current_connection, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Shutdown::{
    ExitWindowsEx, LockWorkStation, EWX_REBOOT, EWX_SHUTDOWN, SHTDN_REASON_MAJOR_OTHER,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

#[derive(Debug, Clone, Default)]
pub struct SystemStatus {
    pub volume_percent: f32, // 0.0..1.0
    pub muted: bool,
    pub wifi_connected: bool,
    pub wifi_ssid: String,
    pub wifi_signal: u32, // 0..100
    pub bluetooth_enabled: bool,
    pub bluetooth_device: String,
    pub bluetooth_connected_count: u32,
    pub has_battery: bool,
    pub battery_percent: u8,
    pub battery_charging: bool,
    pub input_lang: String, // e.g., "ENG", "VIE"
}

pub fn query_system_status() -> SystemStatus {
    let (volume_percent, muted) = get_master_volume().unwrap_or((0.5, false));
    let (wifi_connected, wifi_ssid, wifi_signal) = get_wifi_status();
    let (bluetooth_enabled, bluetooth_device, bluetooth_connected_count) = get_bluetooth_status();
    let (has_battery, battery_percent, battery_charging) = get_battery_status();
    let input_lang = get_input_language();

    SystemStatus {
        volume_percent,
        muted,
        wifi_connected,
        wifi_ssid,
        wifi_signal,
        bluetooth_enabled,
        bluetooth_device,
        bluetooth_connected_count,
        has_battery,
        battery_percent,
        battery_charging,
        input_lang,
    }
}

pub fn get_master_volume() -> Option<(f32, bool)> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let ep_vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        let vol = ep_vol.GetMasterVolumeLevelScalar().ok()?;
        let muted = ep_vol.GetMute().ok()?.as_bool();
        Some((vol.clamp(0.0, 1.0), muted))
    }
}

pub fn set_master_volume(scalar: f32) {
    unsafe {
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(ep_vol) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    let _ = ep_vol.SetMasterVolumeLevelScalar(
                        scalar.clamp(0.0, 1.0),
                        std::ptr::null(),
                    );
                    if scalar > 0.01 {
                        let _ = ep_vol.SetMute(false, std::ptr::null());
                    }
                }
            }
        }
    }
}

pub fn toggle_mute() {
    unsafe {
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(ep_vol) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    if let Ok(muted) = ep_vol.GetMute() {
                        let _ = ep_vol.SetMute(!muted.as_bool(), std::ptr::null());
                    }
                }
            }
        }
    }
}

fn get_battery_status() -> (bool, u8, bool) {
    let mut st = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut st).is_ok() {
            // 128 = No system battery (desktop PC)
            let has_battery = (st.BatteryFlag & 128) == 0 && st.BatteryLifePercent <= 100;
            let charging = st.ACLineStatus == 1;
            return (has_battery, st.BatteryLifePercent.min(100), charging);
        }
    }
    (false, 100, true)
}

fn get_wifi_status() -> (bool, String, u32) {
    unsafe {
        let mut negotiated_ver = 0u32;
        let mut client_handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut negotiated_ver, &mut client_handle) != 0 {
            return (false, String::new(), 0);
        }

        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let mut result = (false, String::new(), 0u32);

        if WlanEnumInterfaces(client_handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list_ptr).InterfaceInfo.as_ptr(), count);
            for iface in infos {
                if iface.isState == wlan_interface_state_connected {
                    let mut data_size = 0u32;
                    let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                    let err = WlanQueryInterface(
                        client_handle,
                        &iface.InterfaceGuid,
                        wlan_intf_opcode_current_connection,
                        None,
                        &mut data_size,
                        &mut data_ptr,
                        None,
                    );
                    if err == 0 && !data_ptr.is_null() {
                        let conn = &*(data_ptr as *const WLAN_CONNECTION_ATTRIBUTES);
                        let ssid_len = (conn.wlanAssociationAttributes.dot11Ssid.uSSIDLength as usize)
                            .min(32);
                        let ssid_bytes =
                            &conn.wlanAssociationAttributes.dot11Ssid.ucSSID[..ssid_len];
                        let ssid = String::from_utf8_lossy(ssid_bytes).into_owned();
                        let signal = conn.wlanAssociationAttributes.wlanSignalQuality;
                        result = (true, ssid, signal);
                        WlanFreeMemory(data_ptr);
                        break;
                    }
                }
            }
            WlanFreeMemory(list_ptr as *mut std::ffi::c_void);
        }

        let _ = WlanCloseHandle(client_handle, None);
        let _ = HLOCAL::default();
        result
    }
}

fn get_input_language() -> String {
    unsafe {
        let fg = GetForegroundWindow();
        let tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let hkl = GetKeyboardLayout(tid);
        let lang_id = (hkl.0 as usize) & 0xFFFF;
        match lang_id & 0x03FF {
            0x09 => "ENG".into(),
            0x2A => "VIE".into(),
            0x11 => "JPN".into(),
            0x12 => "KOR".into(),
            0x04 => "CHN".into(),
            0x0C => "FRA".into(),
            0x07 => "DEU".into(),
            _ => "ENG".into(),
        }
    }
}

const STARTUP_TASK_NAME: &str = "MacDockAutoStart";
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
static STARTUP_TASK_KNOWN_ACTIVE: AtomicBool = AtomicBool::new(false);

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Builds a Task Scheduler 1.2 XML definition for zero-delay logon startup under the current user.
pub fn build_startup_task_xml(exe_path: &Path, user_id: &str) -> String {
    let exe_str = exe_path.to_string_lossy();
    let work_dir = exe_path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let escaped_user = xml_escape(user_id);
    let escaped_cmd = xml_escape(&format!("\"{}\"", exe_str));
    let escaped_dir = xml_escape(&work_dir);

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Description>Launch MacDock immediately at Windows logon without Explorer startup delay</Description>\r\n\
  </RegistrationInfo>\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <Enabled>true</Enabled>\r\n\
      <UserId>{user}</UserId>\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <UserId>{user}</UserId>\r\n\
      <LogonType>InteractiveToken</LogonType>\r\n\
      <RunLevel>LeastPrivilege</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>false</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>4</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{cmd}</Command>\r\n\
      <WorkingDirectory>{dir}</WorkingDirectory>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n",
        user = escaped_user,
        cmd = escaped_cmd,
        dir = escaped_dir,
    )
}

fn current_windows_user_id() -> Option<String> {
    let user = std::env::var("USERNAME").ok()?;
    if user.trim().is_empty() {
        return None;
    }
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.trim().is_empty() => Some(format!("{}\\{}", domain.trim(), user.trim())),
        _ => Some(user.trim().to_string()),
    }
}

fn try_register_startup_task(exe_path: &Path) -> bool {
    let Some(user_id) = current_windows_user_id() else {
        return false;
    };
    let xml = build_startup_task_xml(exe_path, &user_id);
    // Write UTF-16LE with BOM so schtasks preserves Vietnamese/Unicode usernames & paths cleanly
    let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
    utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in xml.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }

    let tmp_xml = std::env::temp_dir().join(format!(
        "macdock_startup_task_{}.xml",
        std::process::id()
    ));
    if std::fs::write(&tmp_xml, &utf16_bytes).is_err() {
        return false;
    }

    let ok = Command::new("schtasks.exe")
        .args(["/Create", "/F", "/TN", STARTUP_TASK_NAME, "/XML"])
        .arg(&tmp_xml)
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let _ = std::fs::remove_file(&tmp_xml);
    if ok {
        STARTUP_TASK_KNOWN_ACTIVE.store(true, Ordering::SeqCst);
    }
    ok
}

fn delete_startup_task() {
    let _ = Command::new("schtasks.exe")
        .args(["/Delete", "/F", "/TN", STARTUP_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .status();
    STARTUP_TASK_KNOWN_ACTIVE.store(false, Ordering::SeqCst);
}

fn query_startup_task_exists() -> bool {
    let exists = Command::new("schtasks.exe")
        .args(["/Query", "/TN", STARTUP_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    STARTUP_TASK_KNOWN_ACTIVE.store(exists, Ordering::SeqCst);
    exists
}

/// Disables Windows 10/11 Explorer's built-in ~10-second startup delay for user-mode startup apps
/// (`HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize`), requiring no admin rights.
pub fn set_explorer_zero_startup_delay() {
    unsafe {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize");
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
        .is_ok()
        {
            let zero = 0u32.to_le_bytes();
            for val_name in ["StartupDelayInMSec", "WaitForIdleState"] {
                let n = to_wide(val_name);
                let _ = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), 0, REG_DWORD, Some(&zero));
            }
            let _ = RegCloseKey(hkey);
        }
    }
}

fn has_run_registry_entry() -> bool {
    unsafe {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = to_wide("MacDock");
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut size: u32 = 0;
        let exists = RegQueryValueExW(hkey, PCWSTR(name.as_ptr()), None, None, None, Some(&mut size))
            .is_ok()
            && size > 0;
        let _ = RegCloseKey(hkey);
        exists
    }
}

fn set_run_registry_entry(exe_path: Option<&Path>) -> bool {
    unsafe {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = to_wide("MacDock");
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
            return false;
        }

        let ok = if let Some(exe) = exe_path {
            let cmd = format!("\"{}\"", exe.to_string_lossy());
            let wide = to_wide(&cmd);
            let bytes = std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * std::mem::size_of::<u16>(),
            );
            RegSetValueExW(hkey, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(bytes)).is_ok()
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            true
        };

        let _ = RegCloseKey(hkey);
        ok
    }
}

/// Fast non-blocking check suitable for `WM_QUERYENDSESSION` / `WM_ENDSESSION`.
pub fn is_launch_at_startup_fast() -> bool {
    STARTUP_TASK_KNOWN_ACTIVE.load(Ordering::SeqCst) || has_run_registry_entry()
}

/// Registers or removes instant Windows logon startup for a specific executable path.
/// Prefers Task Scheduler `LogonTrigger` (zero Explorer delay) and falls back cleanly to
/// `HKCU\...\Run` paired with `Explorer\Serialize\StartupDelayInMSec = 0`.
pub fn set_launch_at_startup_for_path(exe_path: &Path, enable: bool) -> bool {
    if enable {
        set_explorer_zero_startup_delay();
        if try_register_startup_task(exe_path) {
            // Remove legacy Run key so Windows does not double-launch MacDock
            let _ = set_run_registry_entry(None);
            return true;
        }
        set_run_registry_entry(Some(exe_path))
    } else {
        delete_startup_task();
        set_run_registry_entry(None)
    }
}

pub fn set_launch_at_startup(enable: bool) -> bool {
    if !enable {
        delete_startup_task();
        return set_run_registry_entry(None);
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    set_launch_at_startup_for_path(&exe, true)
}

/// Background startup self-upgrade: removes Windows 11's 10-second Explorer startup delay and
/// refreshes Task Scheduler status when the user already enabled launch-at-startup.
pub fn optimize_existing_startup_async(config_enabled: bool) {
    std::thread::spawn(move || {
        let has_run = has_run_registry_entry();
        let has_task = query_startup_task_exists();
        if config_enabled || has_run || has_task {
            set_explorer_zero_startup_delay();
            if !has_task {
                if let Ok(exe) = std::env::current_exe() {
                    if try_register_startup_task(&exe) {
                        let _ = set_run_registry_entry(None);
                    }
                }
            }
        }
    });
}

pub fn lock_screen() {
    unsafe {
        let _ = LockWorkStation();
    }
}

pub fn system_sleep() {
    super::shell_open("rundll32.exe", Some("powrprof.dll,SetSuspendState 0,1,0"));
}

pub fn system_restart() {
    unsafe {
        let _ = ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_MAJOR_OTHER);
    }
}

pub fn system_shutdown() {
    unsafe {
        let _ = ExitWindowsEx(EWX_SHUTDOWN, SHTDN_REASON_MAJOR_OTHER);
    }
}

pub fn open_bluetooth_settings() {
    super::shell_open("ms-settings:bluetooth", None);
}

pub fn open_night_light_settings() {
    super::shell_open("ms-settings:nightlight", None);
}

pub fn open_display_settings() {
    super::shell_open("ms-settings:display", None);
}

pub fn open_nearby_sharing_settings() {
    super::shell_open("ms-settings:nearbysharing", None);
}

pub fn open_focus_settings() {
    super::shell_open("ms-settings:quiethours", None);
}

pub fn open_hotspot_settings() {
    super::shell_open("ms-settings:network-mobilehotspot", None);
}

pub fn open_airplane_settings() {
    super::shell_open("ms-settings:network-airplanemode", None);
}

pub fn open_energy_saver_settings() {
    super::shell_open("ms-settings:powersleep", None);
}

pub fn open_accessibility_settings() {
    super::shell_open("ms-settings:easeofaccess", None);
}

pub fn open_sound_settings() {
    super::shell_open("ms-settings:sound", None);
}

#[repr(C)]
struct BtFindRadioParams {
    dw_size: u32,
}

#[repr(C)]
struct BtDeviceSearchParams {
    dw_size: u32,
    f_return_authenticated: i32,
    f_return_remembered: i32,
    f_return_unknown: i32,
    f_return_connected: i32,
    f_issue_inquiry: i32,
    c_timeout_multiplier: u8,
    h_radio: HANDLE,
}

#[repr(C)]
struct BtSystemTime {
    fields: [u16; 8],
}

#[repr(C)]
struct BtDeviceInfo {
    dw_size: u32,
    address: u64,
    ul_class_of_device: u32,
    f_connected: i32,
    f_remembered: i32,
    f_authenticated: i32,
    st_last_seen: BtSystemTime,
    st_last_used: BtSystemTime,
    sz_name: [u16; 248],
}

type BtFindFirstRadioFn =
    unsafe extern "system" fn(*const BtFindRadioParams, *mut HANDLE) -> *mut c_void;
type BtFindRadioCloseFn = unsafe extern "system" fn(*mut c_void) -> i32;
type BtFindFirstDeviceFn =
    unsafe extern "system" fn(*const BtDeviceSearchParams, *mut BtDeviceInfo) -> *mut c_void;
type BtFindNextDeviceFn = unsafe extern "system" fn(*mut c_void, *mut BtDeviceInfo) -> i32;
type BtFindDeviceCloseFn = unsafe extern "system" fn(*mut c_void) -> i32;

struct BtApi {
    find_first_radio: BtFindFirstRadioFn,
    find_radio_close: BtFindRadioCloseFn,
    find_first_device: Option<BtFindFirstDeviceFn>,
    find_next_device: Option<BtFindNextDeviceFn>,
    find_device_close: Option<BtFindDeviceCloseFn>,
}

fn load_bluetooth_api() -> Option<&'static BtApi> {
    static BT_API: OnceLock<Option<BtApi>> = OnceLock::new();
    BT_API
        .get_or_init(|| unsafe {
            let primary = to_wide("BluetoothAPIs.dll");
            let fallback = to_wide("bthprops.cpl");
            let hmod = LoadLibraryW(PCWSTR(primary.as_ptr()))
                .or_else(|_| LoadLibraryW(PCWSTR(fallback.as_ptr())))
                .ok()?;
            let first_radio = GetProcAddress(hmod, s!("BluetoothFindFirstRadio"))?;
            let close_radio = GetProcAddress(hmod, s!("BluetoothFindRadioClose"))?;
            let first_dev = GetProcAddress(hmod, s!("BluetoothFindFirstDevice"))
                .map(|p| std::mem::transmute::<_, BtFindFirstDeviceFn>(p));
            let next_dev = GetProcAddress(hmod, s!("BluetoothFindNextDevice"))
                .map(|p| std::mem::transmute::<_, BtFindNextDeviceFn>(p));
            let close_dev = GetProcAddress(hmod, s!("BluetoothFindDeviceClose"))
                .map(|p| std::mem::transmute::<_, BtFindDeviceCloseFn>(p));
            Some(BtApi {
                find_first_radio: std::mem::transmute(first_radio),
                find_radio_close: std::mem::transmute(close_radio),
                find_first_device: first_dev,
                find_next_device: next_dev,
                find_device_close: close_dev,
            })
        })
        .as_ref()
}

pub fn get_bluetooth_status() -> (bool, String, u32) {
    let Some(api) = load_bluetooth_api() else {
        return (false, String::new(), 0);
    };
    unsafe {
        let params = BtFindRadioParams {
            dw_size: std::mem::size_of::<BtFindRadioParams>() as u32,
        };
        let mut radio = HANDLE::default();
        let find_handle = (api.find_first_radio)(&params, &mut radio);
        if find_handle.is_null() {
            return (false, String::new(), 0);
        }

        let mut first_device = String::new();
        let mut connected_count = 0u32;

        if let (Some(find_first_dev), Some(find_next_dev), Some(close_dev)) =
            (api.find_first_device, api.find_next_device, api.find_device_close)
        {
            let search = BtDeviceSearchParams {
                dw_size: std::mem::size_of::<BtDeviceSearchParams>() as u32,
                f_return_authenticated: 0,
                f_return_remembered: 0,
                f_return_unknown: 0,
                f_return_connected: 1,
                f_issue_inquiry: 0,
                c_timeout_multiplier: 0,
                h_radio: HANDLE::default(),
            };
            let mut info: BtDeviceInfo = std::mem::zeroed();
            info.dw_size = std::mem::size_of::<BtDeviceInfo>() as u32;
            let dev_find = find_first_dev(&search, &mut info);
            if !dev_find.is_null() {
                for _ in 0..32 {
                    if info.f_connected != 0 {
                        connected_count += 1;
                        if first_device.is_empty() {
                            first_device = from_wide_slice(&info.sz_name);
                        }
                    }
                    info.dw_size = std::mem::size_of::<BtDeviceInfo>() as u32;
                    if find_next_dev(dev_find, &mut info) == 0 {
                        break;
                    }
                }
                let _ = close_dev(dev_find);
            }
        }

        if !radio.0.is_null() && radio.0 != (-1isize as *mut c_void) {
            let _ = CloseHandle(radio);
        }
        let _ = (api.find_radio_close)(find_handle);
        (true, first_device, connected_count)
    }
}
