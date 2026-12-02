use super::{from_wide_slice, to_wide};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HLOCAL};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::NetworkManagement::WiFi::{
    wlan_interface_state_connected, wlan_intf_opcode_current_connection, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
    REG_SZ,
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
    pub has_battery: bool,
    pub battery_percent: u8,
    pub battery_charging: bool,
    pub input_lang: String, // e.g., "ENG", "VIE"
}

pub fn query_system_status() -> SystemStatus {
    let (volume_percent, muted) = get_master_volume().unwrap_or((0.5, false));
    let (wifi_connected, wifi_ssid, wifi_signal) = get_wifi_status();
    let (has_battery, battery_percent, battery_charging) = get_battery_status();
    let input_lang = get_input_language();

    SystemStatus {
        volume_percent,
        muted,
        wifi_connected,
        wifi_ssid,
        wifi_signal,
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

pub fn set_launch_at_startup(enable: bool) -> bool {
    unsafe {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = to_wide("MacDock");
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }

        let ok = if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.to_string_lossy());
                let wide = to_wide(&cmd);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(hkey, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            RegDeleteValueW(hkey, PCWSTR(name.as_ptr())).is_ok()
        };

        let _ = RegCloseKey(hkey);
        ok
    }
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

#[allow(dead_code)]
fn _keep_from_wide_used(s: &[u16]) -> String {
    from_wide_slice(s)
}
