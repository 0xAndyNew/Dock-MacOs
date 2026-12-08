use macdock::platform::recycle_bin::is_protected_system_path;

#[test]
fn protected_system_paths_are_blocked_from_trash() {
    assert!(is_protected_system_path(r"C:\"));
    assert!(is_protected_system_path(r"D:\"));
    assert!(is_protected_system_path(r"C:\Windows"));
    assert!(is_protected_system_path(r"C:\Windows\System32"));
    assert!(is_protected_system_path(r"C:\Program Files"));
    assert!(is_protected_system_path(r"C:\Program Files (x86)"));
    assert!(is_protected_system_path(r"C:\ProgramData"));
    assert!(is_protected_system_path(r"C:\Users"));
    assert!(is_protected_system_path(r"\\server\share"));
    assert!(is_protected_system_path(""));

    // Regular user files and subfolders remain allowed
    assert!(!is_protected_system_path(
        r"C:\Users\Demo\Desktop\example.txt"
    ));
    assert!(!is_protected_system_path(r"D:\Projects\temp_file.zip"));
}

#[test]
fn tray_uia_filter_excludes_taskbar_pinned_buttons_and_keeps_real_tray_icons() {
    use macdock::platform::tray_bridge::is_non_tray_uia_button;

    // Taskbar pinned/running app buttons from Shell_TrayWnd MUST be filtered out!
    assert!(is_non_tray_uia_button(
        "KeePass 2 pinned",
        "Appid: KeePass",
        "Taskbar.TaskListButtonAutomationPeer",
        false
    ));
    assert!(is_non_tray_uia_button(
        "Google Chrome - 1 running window",
        "Appid: Chrome",
        "Taskbar.TaskListButtonAutomationPeer",
        false
    ));
    assert!(is_non_tray_uia_button("Widgets", "WidgetsButton", "Button", false));
    assert!(is_non_tray_uia_button(
        "System Tray Chevron",
        "SystemTrayIcon",
        "SystemTray.NormalButton",
        false
    ));

    // Genuine Windows 11 System Tray notification icons MUST be accepted!
    assert!(!is_non_tray_uia_button(
        "EVKey 5.0.1",
        "NotifyItemIcon",
        "SystemTray.NormalButton",
        false
    ));
    assert!(!is_non_tray_uia_button(
        "KeePass 2",
        "NotifyItemIcon",
        "SystemTray.NormalButton",
        true
    ));
}

#[test]
fn tray_display_name_and_single_instance_relaunch_guard() {
    use macdock::platform::tray_bridge::{can_safely_wake_by_relaunch, clean_tray_display_name};

    // Instructional tooltips like UniKey's "Click to toggle Vietnamese mode" must become "UniKey"
    assert_eq!(
        clean_tray_display_name(
            Some("Click to toggle Vietnamese mode"),
            r"C:\Tools\UniKeyNT.exe",
            "unikeynt.exe"
        ),
        "UniKey"
    );
    assert_eq!(
        clean_tray_display_name(Some("KeePass 2"), r"C:\Apps\KeePass.exe", "keepass.exe"),
        "KeePass 2"
    );

    // Single-instance tray utilities must NEVER be re-launched while already running
    assert!(!can_safely_wake_by_relaunch(r"C:\Tools\UniKeyNT.exe"));
    assert!(!can_safely_wake_by_relaunch(r"C:\Apps\EVKey64.exe"));
    assert!(!can_safely_wake_by_relaunch(r"C:\Program Files (x86)\Skillbrains\lightshot\Lightshot.exe"));
    assert!(!can_safely_wake_by_relaunch(r"C:\Apps\KeePass.exe"));

    // Multi-window / wake-on-launch apps remain allowed
    assert!(can_safely_wake_by_relaunch(r"C:\Users\Demo\AppData\Local\Programs\Zalo\Zalo.exe"));
    assert!(can_safely_wake_by_relaunch(r"C:\Users\Demo\AppData\Roaming\Telegram Desktop\Telegram.exe"));
}

#[test]
fn tray_restore_window_scorer_picks_real_hidden_main_windows_not_ime_helpers() {
    use macdock::platform::tray_bridge::score_tray_restore_window;
    use macdock::platform::RectI;

    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_MINIMIZEBOX: u32 = 0x0002_0000;

    // Hidden IME / GDI+ / 0x0 helper windows MUST be rejected!
    assert!(score_tray_restore_window(
        "Default IME",
        "IME",
        0,
        0,
        false,
        false,
        RectI::new(0, 0, 0, 0)
    )
    .is_none());
    assert!(score_tray_restore_window(
        "GDI+ Window (KeePass.exe)",
        "GDI+ Hook Window Class",
        WS_CAPTION,
        0,
        false,
        false,
        RectI::new(0, 0, 800, 600)
    )
    .is_none());

    // Hidden tray-minimized main window (e.g. KeePass 2 / EVKey / IDM / Zalo) MUST score high!
    let hidden_main = score_tray_restore_window(
        "Database.kdbx - KeePass",
        "WindowsForms10.Window.8.app.0.141b42a_r8_ad1",
        WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
        0,
        false,
        false,
        RectI::new(120, 80, 960, 720),
    );
    assert!(hidden_main.is_some());

    // Visible main window should outscore a hidden window of the same app
    let visible_main = score_tray_restore_window(
        "Database.kdbx - KeePass",
        "WindowsForms10.Window.8.app.0.141b42a_r8_ad1",
        WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
        0,
        false,
        true,
        RectI::new(120, 80, 960, 720),
    );
    assert!(visible_main > hidden_main);

    // Owned hidden Win32 dialog (e.g. UniKey's `#32770` Control Panel) MUST remain restorable
    // while still ranking below an unowned main window!
    let unikey_dialog = score_tray_restore_window(
        "UniKey 4.6 RC2",
        "#32770",
        WS_CAPTION | WS_SYSMENU,
        0,
        true,
        false,
        RectI::new(200, 200, 620, 480),
    );
    assert!(unikey_dialog.is_some());
    assert!(hidden_main > unikey_dialog);
}

#[test]
fn control_panel_detection_and_windowsapps_aumid_inference() {
    use macdock::platform::infer_windowsapps_aumid_from_path;
    use macdock::platform::window_tracker::{friendly_app_name, is_control_panel_window};

    // Control Panel hosted inside explorer.exe must be separated from regular File Explorer
    assert!(is_control_panel_window(
        r"C:\Windows\explorer.exe",
        "CabinetWClass",
        Some("Microsoft.Windows.ControlPanel"),
        "All Control Panel Items",
    ));
    assert!(is_control_panel_window(
        r"C:\Windows\explorer.exe",
        "CabinetWClass",
        None,
        "Bảng điều khiển",
    ));
    assert!(!is_control_panel_window(
        r"C:\Windows\explorer.exe",
        "CabinetWClass",
        Some("Microsoft.Windows.Explorer"),
        "Downloads",
    ));

    // Friendly names for Control Panel / MMC / rundll32 applets
    assert_eq!(friendly_app_name(r"C:\Windows\System32\control.exe", ""), "Control Panel");
    assert_eq!(
        friendly_app_name(r"C:\Windows\System32\mmc.exe", "Device Manager"),
        "Device Manager"
    );
    assert_eq!(
        friendly_app_name(r"C:\Windows\System32\rundll32.exe", "Sound"),
        "Sound"
    );

    // WindowsApps AUMID inference for wt.exe and versioned Store packages
    assert_eq!(
        infer_windowsapps_aumid_from_path(r"C:\Users\Demo\AppData\Local\Microsoft\WindowsApps\wt.exe")
            .as_deref(),
        Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App")
    );
    assert_eq!(
        infer_windowsapps_aumid_from_path(
            r"C:\Program Files\WindowsApps\Microsoft.WindowsCalculator_11.2405.2.0_x64__8wekyb3d8bbwe\CalculatorApp.exe"
        )
        .as_deref(),
        Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
    );
}

#[test]
fn instant_startup_xml_and_reboot_taskbar_preservation_policy() {
    use macdock::platform::system_info::build_startup_task_xml;
    use macdock::platform::taskbar::should_preserve_taskbar_during_session_end;
    use std::path::Path;

    // Taskbar stays auto-hidden across Windows reboot ONLY when BOTH hide_windows_taskbar AND launch_at_startup are on
    assert!(should_preserve_taskbar_during_session_end(true, true));
    assert!(!should_preserve_taskbar_during_session_end(true, false));
    assert!(!should_preserve_taskbar_during_session_end(false, true));
    assert!(!should_preserve_taskbar_during_session_end(false, false));

    // Task Scheduler XML uses zero-delay LogonTrigger, battery-safe flags, AboveNormal priority & XML escaping
    let xml = build_startup_task_xml(
        Path::new(r"C:\Users\Xuân & Hiếu\AppData\Local\Programs\MacDock\MacDock.exe"),
        r"DESKTOP\Xuân & Hiếu",
    );
    assert!(xml.contains("<LogonTrigger>"));
    assert!(!xml.contains("<Delay>"));
    assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
    assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
    assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    assert!(xml.contains("<Priority>4</Priority>"));
    assert!(xml.contains("Xuân &amp; Hiếu"));
    assert!(xml.contains("MacDock.exe&quot;</Command>"));
}

#[test]
fn launch_working_dir_and_tray_utility_classification_prevent_app_hangs() {
    use macdock::platform::infer_launch_working_dir;
    use macdock::platform::tray_bridge::{
        can_safely_wake_by_relaunch, is_tray_only_single_instance_utility,
    };

    // URIs and `.lnk` shortcuts must return None so Windows Shell honors shortcut `Start in`
    assert_eq!(infer_launch_working_dir("ms-settings:"), None);
    assert_eq!(infer_launch_working_dir(r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"), None);
    assert_eq!(
        infer_launch_working_dir(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Riot Games\LMHT.lnk"),
        None
    );
    // Existing `.exe` files must resolve to their parent directory (never System32/Downloads!)
    let notepad_dir = infer_launch_working_dir(r"C:\Windows\System32\notepad.exe");
    assert_eq!(notepad_dir.as_deref(), Some(r"C:\Windows\System32"));

    // Classic tray-only utilities stay protected against duplicate-instance warning dialogs
    assert!(is_tray_only_single_instance_utility(r"C:\Tools\UniKeyNT.exe"));
    assert!(is_tray_only_single_instance_utility(r"C:\Apps\EVKey64.exe"));
    assert!(is_tray_only_single_instance_utility(r"C:\Program Files (x86)\Skillbrains\lightshot\Lightshot.exe"));
    assert!(is_tray_only_single_instance_utility(r"C:\Apps\KeePass.exe"));
    assert!(is_tray_only_single_instance_utility(r"C:\Program Files (x86)\Internet Download Manager\IDMan.exe"));

    // Regular desktop apps (Telegram Qt6, Zalo, Chrome, CA PAM Client, Riot, Antigravity)
    // must NEVER be intercepted as tray-only utilities or poked via raw SW_SHOW on SW_HIDE HWNDs
    assert!(!is_tray_only_single_instance_utility(r"C:\Users\Demo\AppData\Roaming\Telegram Desktop\Telegram.exe"));
    assert!(!is_tray_only_single_instance_utility(r"C:\Users\Demo\AppData\Local\Programs\Zalo\Zalo.exe"));
    assert!(!is_tray_only_single_instance_utility(r"C:\Users\Demo\CA PAM Client\CAPAMClient.exe"));
    assert!(!is_tray_only_single_instance_utility(r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
    assert!(!is_tray_only_single_instance_utility(r"C:\LMHT\Riot Games\Riot Client\RiotClientElectron\Riot Client.exe"));
    assert!(can_safely_wake_by_relaunch(r"C:\Users\Demo\CA PAM Client\CAPAMClient.exe"));
    assert!(can_safely_wake_by_relaunch(r"C:\Program Files (x86)\Garena\Garena\Garena.exe"));

    // Shortcut direct-launch helper stays safe for bare executables and missing shortcuts
    use macdock::platform::shortcut_needs_direct_launch;
    assert!(!shortcut_needs_direct_launch(
        r"C:\Windows\System32\notepad.exe",
        r"C:\Windows\System32\notepad.exe"
    ));
    assert!(!shortcut_needs_direct_launch(
        r"C:\NonExistent\FakeApp.lnk",
        r"C:\Windows\System32\notepad.exe"
    ));
    assert_eq!(infer_launch_working_dir(r"https://github.com/0xAndyNew/Dock-MacOs"), None);
    assert_eq!(infer_launch_working_dir(r"C:\Windows"), None);
}

#[test]
fn user_profile_relocation_and_run_as_admin_eligibility() {
    use macdock::platform::{can_launch_as_admin, relocate_user_profile_path_with_home};

    // Stale username paths after Windows reset/account switch must relocate cleanly
    assert_eq!(
        relocate_user_profile_path_with_home(
            r"C:\Users\Wi-Fi\CA PAM Client\CAPAMClient.exe",
            r"C:\Users\Hieudx2",
        )
        .as_deref(),
        Some(r"C:\Users\Hieudx2\CA PAM Client\CAPAMClient.exe")
    );
    assert_eq!(
        relocate_user_profile_path_with_home(r"C:\Users\Wi-Fi\Downloads", r"C:\Users\Hieudx2")
            .as_deref(),
        Some(r"C:\Users\Hieudx2\Downloads")
    );
    assert_eq!(
        relocate_user_profile_path_with_home(r"C:\Users\Hieudx2\Downloads", r"C:\Users\Hieudx2"),
        None
    );
    assert_eq!(
        relocate_user_profile_path_with_home(
            r"C:\Program Files\KeePass Password Safe 2\KeePass.exe",
            r"C:\Users\Hieudx2",
        ),
        None
    );

    // Run as Administrator availability
    assert!(can_launch_as_admin(r"C:\Windows\System32\cmd.exe"));
    assert!(can_launch_as_admin(r"C:\Users\Hieudx2\Desktop\Tool.lnk"));
    assert!(can_launch_as_admin(r"C:\Scripts\deploy.bat"));
    assert!(!can_launch_as_admin("ms-settings:"));
    assert!(!can_launch_as_admin(r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"));
    assert!(!can_launch_as_admin("https://github.com/0xAndyNew/Dock-MacOs"));
    assert!(!can_launch_as_admin(""));

    // Elevation & transparency probes must never panic on any Windows session
    let _elevated = macdock::platform::is_process_elevated();
    let _transparent = macdock::platform::is_windows_transparency_enabled();
}

#[test]
fn taskbar_window_eligibility_keeps_minimized_current_desktop_uwp_and_custom_chrome_apps() {
    use macdock::platform::window_tracker::is_window_eligible_policy;

    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_MINIMIZEBOX: u32 = 0x0002_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;

    // 1. Non-minimized cloaked UWP prelaunch / other-virtual-desktop window MUST stay hidden
    assert!(!is_window_eligible_policy(
        false,
        true,
        Some(true),
        false,
        WS_CAPTION | WS_SYSMENU,
        0,
        false,
        false,
        false,
    ));

    // 2. Minimized UWP/Win11 window temporarily cloaked on the CURRENT virtual desktop MUST stay on Dock
    assert!(is_window_eligible_policy(
        true,
        true,
        Some(true),
        false,
        WS_CAPTION | WS_SYSMENU,
        0,
        false,
        false,
        false,
    ));

    // 3. Minimized window cloaked on a DIFFERENT virtual desktop MUST remain excluded
    assert!(!is_window_eligible_policy(
        true,
        true,
        Some(false),
        false,
        WS_CAPTION | WS_SYSMENU,
        0,
        false,
        false,
        false,
    ));

    // 4. Borderless/custom-chrome app (no WS_CAPTION, has WS_MINIMIZEBOX/WS_SYSMENU) with invisible owner MUST show
    assert!(is_window_eligible_policy(
        false,
        false,
        None,
        false,
        WS_SYSMENU | WS_MINIMIZEBOX,
        0,
        true,
        false,
        false,
    ));

    // 5. Modal dialog owned by a visible parent window (without WS_EX_APPWINDOW) MUST remain excluded
    assert!(!is_window_eligible_policy(
        false,
        false,
        None,
        false,
        WS_CAPTION | WS_SYSMENU,
        0,
        true,
        true,
        true,
    ));

    // 6. Tool windows MUST always be excluded; WS_EX_APPWINDOW overrides visible owner
    assert!(!is_window_eligible_policy(
        false,
        false,
        None,
        false,
        WS_CAPTION,
        WS_EX_TOOLWINDOW,
        false,
        false,
        false,
    ));
    assert!(is_window_eligible_policy(
        false,
        false,
        None,
        false,
        WS_CAPTION,
        WS_EX_APPWINDOW,
        true,
        true,
        true,
    ));
}

#[test]
fn tray_restore_scorer_rejects_blank_hidden_owner_windows_for_evkey_and_unikey() {
    use macdock::platform::tray_bridge::score_tray_restore_window_with_children;
    use macdock::platform::RectI;

    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;

    // Blank hidden CW_USEDEFAULT owner/message window (0 child controls, large rect) MUST be rejected!
    assert!(score_tray_restore_window_with_children(
        "EVKey",
        "EVKeyClass",
        WS_CAPTION | WS_SYSMENU,
        0,
        false,
        false,
        RectI::new(0, 0, 1440, 810),
        0,
    )
    .is_none());
    assert!(score_tray_restore_window_with_children(
        "UniKey 4.6 RC2",
        "UniKeyHost",
        WS_CAPTION | WS_SYSMENU,
        0,
        false,
        false,
        RectI::new(0, 0, 1366, 768),
        0,
    )
    .is_none());

    // Genuine `#32770` Control Panel dialog with real child controls MUST be accepted!
    let evkey_dialog = score_tray_restore_window_with_children(
        "EVKey 5.0.1",
        "#32770",
        WS_CAPTION | WS_SYSMENU,
        0,
        true,
        false,
        RectI::new(300, 200, 740, 520),
        8,
    );
    assert!(evkey_dialog.is_some());
}

#[test]
fn native_tray_overflow_anchors_directly_above_dock_chevron_and_clamps_to_monitor() {
    use macdock::config::DockPosition;
    use macdock::platform::tray_bridge::{compute_tray_overflow_pos, TrayOverflowAnchor};
    use macdock::platform::RectI;

    let mon = RectI::new(0, 0, 1920, 1080);

    // Bottom Dock: flyout centers horizontally over the `^` button and sits 10px above pill top
    let (x, y) = compute_tray_overflow_pos(
        TrayOverflowAnchor {
            anchor_x: 1120,
            anchor_y: 1004,
            monitor_bounds: mon,
            dpi: 96,
            position: DockPosition::Bottom,
        },
        240,
        112,
    );
    assert_eq!(x, 1000);
    assert_eq!(y, 882);

    // Near right screen edge: clamps cleanly inside monitor bounds with 8px margin
    let (x_edge, _) = compute_tray_overflow_pos(
        TrayOverflowAnchor {
            anchor_x: 1890,
            anchor_y: 1004,
            monitor_bounds: mon,
            dpi: 96,
            position: DockPosition::Bottom,
        },
        240,
        112,
    );
    assert_eq!(x_edge, 1920 - 240 - 8);
}

#[test]
fn pinned_dock_reserve_height_and_work_area_computation_cover_all_edges_and_monitors() {
    use macdock::platform::taskbar::{
        compute_pinned_dock_reserve_dips, compute_pinned_dock_reserve_px, compute_target_work_area,
        work_area_satisfies_reservation, AppBarEdge,
    };
    use macdock::platform::RectI;

    // 1. Reservation height sits flush against pill_thickness + edge_margin (10 DIPs) with 0px gap
    for icon_size in [24.0_f32, 32.0, 35.0, 36.0, 40.0, 48.0, 72.0, 96.0] {
        let padding = (icon_size * (9.0 / 48.0)).max(6.0);
        let pill_thickness = icon_size + 2.0 * padding;
        let reserved = compute_pinned_dock_reserve_dips(icon_size);
        assert!(
            (reserved - (pill_thickness + 10.0)).abs() < 1e-4,
            "reserved={} must equal pill_thickness+10={} for icon_size={}",
            reserved,
            pill_thickness + 10.0,
            icon_size
        );
    }

    // 1b. Exact pixel-for-pixel flush alignment with MuelleScene::apply_frame across all DPIs & edges
    let mon = RectI::new(0, 0, 1920, 1080);
    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        let cross_px = (280.0 * scale).round() as i32;
        let win_cross_dips = cross_px as f32 / scale;
        for icon_size in [24.0_f32, 32.0, 35.0, 36.0, 40.0, 48.0, 64.0, 72.0, 96.0] {
            let padding = (icon_size * (9.0 / 48.0)).max(6.0);
            let pill_thickness = icon_size + 2.0 * padding;

            // Bottom edge: rendered pill top == work_area.bottom (0px gap, 0px overlap)
            let bot_px = compute_pinned_dock_reserve_px(icon_size, AppBarEdge::Bottom, scale);
            let win_top = mon.bottom - cross_px;
            let pill_top_dips = win_cross_dips - 10.0 - pill_thickness;
            let rendered_pill_top = win_top + (pill_top_dips * scale).round() as i32;
            assert_eq!(
                mon.bottom - bot_px,
                rendered_pill_top,
                "Bottom mismatch for icon_size={} scale={}",
                icon_size,
                scale
            );

            // Left edge: rendered pill right == work_area.left
            let left_px = compute_pinned_dock_reserve_px(icon_size, AppBarEdge::Left, scale);
            let rendered_pill_right = mon.left
                + (10.0 * scale).round() as i32
                + (pill_thickness * scale).round() as i32;
            assert_eq!(
                mon.left + left_px,
                rendered_pill_right,
                "Left mismatch for icon_size={} scale={}",
                icon_size,
                scale
            );

            // Right edge: rendered pill left == work_area.right
            let right_px = compute_pinned_dock_reserve_px(icon_size, AppBarEdge::Right, scale);
            let win_left = mon.right - cross_px;
            let pill_left_dips = win_cross_dips - 10.0 - pill_thickness;
            let rendered_pill_left = win_left + (pill_left_dips * scale).round() as i32;
            assert_eq!(
                mon.right - right_px,
                rendered_pill_left,
                "Right mismatch for icon_size={} scale={}",
                icon_size,
                scale
            );
        }
    }

    // 2. Work area calculation & satisfaction on primary and negative-Y secondary monitors
    let mon1 = RectI::new(0, 0, 1920, 1080);
    let mon2 = RectI::new(1920, -43, 3840, 1037);

    let bot1 = compute_target_work_area(mon1, mon1, AppBarEdge::Bottom, 65);
    assert_eq!(bot1, RectI::new(0, 0, 1920, 1015));
    assert!(work_area_satisfies_reservation(bot1, mon1, AppBarEdge::Bottom, 65));
    assert!(!work_area_satisfies_reservation(mon1, mon1, AppBarEdge::Bottom, 65));

    let left1 = compute_target_work_area(mon1, mon1, AppBarEdge::Left, 82);
    assert_eq!(left1, RectI::new(82, 0, 1920, 1080));
    assert!(work_area_satisfies_reservation(left1, mon1, AppBarEdge::Left, 82));
    assert!(!work_area_satisfies_reservation(mon1, mon1, AppBarEdge::Left, 82));

    let right1 = compute_target_work_area(mon1, mon1, AppBarEdge::Right, 82);
    assert_eq!(right1, RectI::new(0, 0, 1838, 1080));
    assert!(work_area_satisfies_reservation(right1, mon1, AppBarEdge::Right, 82));
    assert!(!work_area_satisfies_reservation(mon1, mon1, AppBarEdge::Right, 82));

    let bot2 = compute_target_work_area(mon2, mon2, AppBarEdge::Bottom, 65);
    assert_eq!(bot2, RectI::new(1920, -43, 3840, 972));
    assert!(work_area_satisfies_reservation(bot2, mon2, AppBarEdge::Bottom, 65));

    let left2 = compute_target_work_area(mon2, mon2, AppBarEdge::Left, 82);
    assert_eq!(left2, RectI::new(2002, -43, 3840, 1037));
    assert!(work_area_satisfies_reservation(left2, mon2, AppBarEdge::Left, 82));

    let right2 = compute_target_work_area(mon2, mon2, AppBarEdge::Right, 82);
    assert_eq!(right2, RectI::new(1920, -43, 3758, 1037));
    assert!(work_area_satisfies_reservation(right2, mon2, AppBarEdge::Right, 82));
}

#[test]
fn pinned_dock_window_clamping_handles_dwm_borders_frameless_snapped_and_secondary_monitors() {
    use macdock::config::DockPosition;
    use macdock::platform::window_tracker::{
        compute_clamped_window_rect, should_clamp_window_for_pinned_dock,
    };
    use macdock::platform::RectI;

    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;

    let mon1 = RectI::new(0, 0, 1920, 1080);
    let work1 = RectI::new(0, 0, 1920, 1015);

    // 1. Maximized window with +-8px invisible DWM borders -> preserves borders cleanly
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(-8, -8, 1928, 1088),
            RectI::new(0, 0, 1920, 1080),
            mon1,
            work1,
            DockPosition::Bottom,
            true,
            true,
        ),
        Some(RectI::new(-8, -8, 1928, 1023))
    );

    // 2. Frameless maximized window (0px borders)
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(0, 0, 1920, 1080),
            RectI::new(0, 0, 1920, 1080),
            mon1,
            work1,
            DockPosition::Bottom,
            true,
            true,
        ),
        Some(RectI::new(0, 0, 1920, 1015))
    );

    // 3. Already-clean window -> None
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(0, 0, 1920, 1015),
            RectI::new(0, 0, 1920, 1015),
            mon1,
            work1,
            DockPosition::Bottom,
            true,
            true,
        ),
        None
    );

    // 4. Restored small window near bottom -> shifted upward without shrinking height
    let small_whole = RectI::new(200, 700, 800, 1060);
    assert_eq!(
        compute_clamped_window_rect(
            small_whole,
            small_whole,
            mon1,
            work1,
            DockPosition::Bottom,
            false,
            true,
        ),
        Some(RectI::new(200, 655, 800, 1015))
    );

    // 5. Tall snapped resizable window -> shrunk cleanly to work_area.bottom
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(0, 0, 960, 1080),
            RectI::new(0, 0, 960, 1080),
            mon1,
            work1,
            DockPosition::Bottom,
            false,
            true,
        ),
        Some(RectI::new(0, 0, 960, 1015))
    );

    // 6. Secondary monitor with negative Y coordinates does not affect monitor 1 windows
    let mon2 = RectI::new(1920, -43, 3840, 1037);
    let work2 = RectI::new(1920, -43, 3840, 972);
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(1920, -43, 3840, 1037),
            RectI::new(1920, -43, 3840, 1037),
            mon2,
            work2,
            DockPosition::Bottom,
            true,
            true,
        ),
        Some(RectI::new(1920, -43, 3840, 972))
    );
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(0, 0, 1920, 1080),
            RectI::new(0, 0, 1920, 1080),
            mon2,
            work2,
            DockPosition::Bottom,
            true,
            true,
        ),
        None
    );

    // 7. Left and Right Dock edges
    let work_left = RectI::new(82, 0, 1920, 1080);
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(0, 0, 1920, 1080),
            RectI::new(0, 0, 1920, 1080),
            mon1,
            work_left,
            DockPosition::Left,
            true,
            true,
        ),
        Some(RectI::new(82, 0, 1920, 1080))
    );
    let work_right = RectI::new(0, 0, 1838, 1080);
    assert_eq!(
        compute_clamped_window_rect(
            RectI::new(0, 0, 1920, 1080),
            RectI::new(0, 0, 1920, 1080),
            mon1,
            work_right,
            DockPosition::Right,
            true,
            true,
        ),
        Some(RectI::new(0, 0, 1838, 1080))
    );

    // 8. Policy checks: Electron frameless maximized vs game vs topmost overlay vs snapped vs restored
    assert!(should_clamp_window_for_pinned_dock(
        mon1,
        mon1,
        work1,
        DockPosition::Bottom,
        WS_POPUP | WS_THICKFRAME,
        0,
        true,
        false,
        false,
        false,
    ));
    assert!(!should_clamp_window_for_pinned_dock(
        mon1,
        mon1,
        work1,
        DockPosition::Bottom,
        WS_POPUP,
        0,
        false,
        false,
        true,
        true,
    ));
    assert!(!should_clamp_window_for_pinned_dock(
        RectI::new(1400, 780, 1900, 1060),
        mon1,
        work1,
        DockPosition::Bottom,
        WS_CAPTION | WS_THICKFRAME,
        WS_EX_TOPMOST,
        false,
        false,
        true,
        true,
    ));
    assert!(should_clamp_window_for_pinned_dock(
        RectI::new(0, 0, 960, 1080),
        mon1,
        work1,
        DockPosition::Bottom,
        WS_CAPTION | WS_THICKFRAME,
        0,
        false,
        false,
        false,
        false,
    ));
    assert!(should_clamp_window_for_pinned_dock(
        small_whole,
        mon1,
        work1,
        DockPosition::Bottom,
        WS_CAPTION | WS_THICKFRAME,
        0,
        false,
        false,
        true,
        false,
    ));
    assert!(!should_clamp_window_for_pinned_dock(
        small_whole,
        mon1,
        work1,
        DockPosition::Bottom,
        WS_CAPTION | WS_THICKFRAME,
        0,
        false,
        false,
        false,
        false,
    ));
    assert!(should_clamp_window_for_pinned_dock(
        small_whole,
        mon1,
        work1,
        DockPosition::Bottom,
        WS_CAPTION | WS_THICKFRAME,
        0,
        false,
        false,
        false,
        true,
    ));
}

#[test]
fn non_autohide_taskbar_delta_appbar_and_exact_work_area_matching() {
    use macdock::platform::taskbar::{
        compute_additional_appbar_strip_px, work_area_matches_exact_reservation, AppBarEdge,
    };
    use macdock::platform::RectI;

    let mon = RectI::new(0, 0, 1920, 1080);
    let win11_taskbar_work = RectI::new(0, 0, 1920, 1032); // 48px ghosted Shell_TrayWnd (ABS_AUTOHIDE=false)

    // 1. Pinned Dock needs 59px -> stacks exact 11px AppBar on top of 48px ghosted taskbar (no ABS_AUTOHIDE!)
    assert_eq!(
        compute_additional_appbar_strip_px(mon, win11_taskbar_work, AppBarEdge::Bottom, 59),
        Some(11)
    );
    // 2. Secondary monitor without native taskbar -> full 59px AppBar strip
    assert_eq!(
        compute_additional_appbar_strip_px(mon, mon, AppBarEdge::Bottom, 59),
        Some(59)
    );
    // 3. Dock exactly matches 48px native taskbar -> 0px extra AppBar needed
    assert_eq!(
        compute_additional_appbar_strip_px(mon, win11_taskbar_work, AppBarEdge::Bottom, 48),
        Some(0)
    );
    // 4. Crowded auto-shrunk Dock smaller than 48px taskbar -> None (signals ABS_AUTOHIDE fallback)
    assert_eq!(
        compute_additional_appbar_strip_px(mon, win11_taskbar_work, AppBarEdge::Bottom, 42),
        None
    );

    // 5. Exact reservation matching accepts 1021 (59px) and rejects double-stacked 973 (107px)
    assert!(work_area_matches_exact_reservation(
        RectI::new(0, 0, 1920, 1021),
        mon,
        AppBarEdge::Bottom,
        59
    ));
    assert!(!work_area_matches_exact_reservation(
        RectI::new(0, 0, 1920, 973),
        mon,
        AppBarEdge::Bottom,
        59
    ));
}

#[test]
fn focus_window_selector_prioritizes_real_visible_then_minimized_over_tiny_helpers() {
    use macdock::platform::window_tracker::select_best_window_to_focus;

    // Tiny 1x1 non-minimized helper window must NEVER shadow a real minimized Chrome/Electron window
    let candidates = [(0x100, false, 1, 1), (0x200, true, 0, 0)];
    assert_eq!(select_best_window_to_focus(&candidates), Some(0x200));

    // Real visible window wins over minimized window
    let candidates2 = [(0x200, true, 0, 0), (0x300, false, 1280, 720)];
    assert_eq!(select_best_window_to_focus(&candidates2), Some(0x300));

    // Fallback to first candidate if only tiny windows exist
    let candidates3 = [(0x400, false, 16, 16)];
    assert_eq!(select_best_window_to_focus(&candidates3), Some(0x400));
    assert_eq!(select_best_window_to_focus(&[]), None);
}

#[test]
fn riot_league_of_legends_launch_detection_and_window_matching() {
    use macdock::config::PinnedApp;
    use macdock::platform::infer_riot_launch_product_with_name;
    use macdock::state::dock_state::pinned_app_candidate_stems;

    assert_eq!(
        infer_riot_launch_product_with_name("", r"C:\Riot Games\League of Legends\LeagueClientUx.exe"),
        Some(("league_of_legends", "League of Legends"))
    );
    assert_eq!(
        infer_riot_launch_product_with_name("", r"D:\Riot Games\League of Legends\LeagueClient.exe"),
        Some(("league_of_legends", "League of Legends"))
    );
    assert_eq!(
        infer_riot_launch_product_with_name(
            "League of Legends",
            r"C:\Riot Games\Riot Client\RiotClientServices.exe"
        ),
        Some(("league_of_legends", "League of Legends"))
    );
    assert_eq!(
        infer_riot_launch_product_with_name(
            "Liên Minh Huyền Thoại",
            r"C:\Riot Games\Riot Client\RiotClientServices.exe"
        ),
        Some(("league_of_legends", "League of Legends"))
    );
    assert_eq!(
        infer_riot_launch_product_with_name("Riot Client", r"C:\Riot Games\Riot Client\RiotClientServices.exe"),
        None
    );

    let pinned_lnk = PinnedApp {
        name: "League of Legends".into(),
        path: r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Riot Games\League of Legends.lnk".into(),
        args: None,
        aumid: None,
    };
    let resolved = (
        r"C:\Riot Games\Riot Client\RiotClientServices.exe".to_string(),
        Some("--launch-product=league_of_legends --launch-patchline=live".to_string()),
    );
    let stems = pinned_app_candidate_stems(&pinned_lnk, Some(&resolved));
    assert!(stems.contains(&"leagueclientux.exe".to_string()));
    assert!(stems.contains(&"leagueclient.exe".to_string()));
}

#[test]
fn universal_url_shortcut_parsing_auxiliary_filter_and_running_game_tokens() {
    use macdock::config::PinnedApp;
    use macdock::platform::{
        collect_running_app_match_tokens, is_auxiliary_shortcut_stem, parse_url_shortcut_info,
    };
    use macdock::state::dock_state::pinned_app_candidate_stems;

    // 1. Auxiliary shortcut blocklist rejects uninstallers/docs and keeps real games/apps
    assert!(is_auxiliary_shortcut_stem("Uninstall Counter-Strike 2"));
    assert!(is_auxiliary_shortcut_stem("Gỡ cài đặt Zalo"));
    assert!(is_auxiliary_shortcut_stem("Game README"));
    assert!(!is_auxiliary_shortcut_stem("Counter-Strike 2"));
    assert!(!is_auxiliary_shortcut_stem("League of Legends"));
    assert!(!is_auxiliary_shortcut_stem("Genshin Impact"));

    // 2. Running game path token extraction skips generic dirs (steamapps/common/bin/win64)
    let tokens = collect_running_app_match_tokens(
        "cs2",
        r"D:\SteamLibrary\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe",
    );
    assert!(tokens.contains(&"cs2".to_string()));
    assert!(!tokens.contains(&"win64".to_string()));
    assert!(!tokens.contains(&"bin".to_string()));
    assert!(!tokens.contains(&"common".to_string()));
    assert!(!tokens.contains(&"steamapps".to_string()));

    let gi_tokens = collect_running_app_match_tokens(
        "GenshinImpact",
        r"C:\Program Files\Genshin Impact\Genshin Impact game\GenshinImpact.exe",
    );
    assert!(gi_tokens.contains(&"genshinimpact".to_string()));

    // 3. Parse a Steam/Epic `.url` Internet Shortcut & match its IconFile `.exe` stem
    let tmp_dir = std::env::temp_dir().join("macdock_url_shortcut_test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp url dir");
    let url_file = tmp_dir.join("Counter-Strike 2.url");
    std::fs::write(
        &url_file,
        "[InternetShortcut]\r\nURL=steam://rungameid/730\r\nIconIndex=0\r\nIconFile=D:\\Steam\\steamapps\\common\\CS2\\cs2.exe\r\n",
    )
    .expect("write .url shortcut");

    let parsed = parse_url_shortcut_info(&url_file.to_string_lossy()).expect("parse .url");
    assert_eq!(parsed.0.as_deref(), Some("steam://rungameid/730"));
    assert_eq!(
        parsed.1,
        Some((r"D:\Steam\steamapps\common\CS2\cs2.exe".to_string(), 0))
    );

    let pinned_url = PinnedApp {
        name: "Counter-Strike 2".into(),
        path: url_file.to_string_lossy().into_owned(),
        args: None,
        aumid: None,
    };
    let stems = pinned_app_candidate_stems(&pinned_url, None);
    assert!(stems.contains(&"cs2.exe".to_string()));
    assert!(stems.contains(&"counter-strike 2.exe".to_string()));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn minimized_and_visible_windows_order_newest_first_by_mru_and_zorder_fallback() {
    use macdock::platform::window_tracker::{
        order_minimized_windows_newest_first, order_visible_windows_newest_first,
    };
    use std::collections::HashMap;

    // 1. Tracked MRU order: newest minimized/focused wins regardless of EnumWindows Z-order
    let mut mru = HashMap::new();
    mru.insert(101_isize, 5_u64);
    mru.insert(202_isize, 12_u64);
    mru.insert(303_isize, 9_u64);
    assert_eq!(
        order_minimized_windows_newest_first(&[101, 303, 202], &mru),
        vec![202, 303, 101]
    );

    // 2. Reverse Z-order fallback when MRU is empty (pre-existing minimized windows):
    // EnumWindows yields [oldest, newer] -> newest comes first!
    let empty_mru = HashMap::new();
    assert_eq!(
        order_minimized_windows_newest_first(&[10, 20], &empty_mru),
        vec![20, 10]
    );

    // 3. Partial MRU: tracked window wins over untracked window
    let mut partial_mru = HashMap::new();
    partial_mru.insert(10_isize, 1_u64);
    assert_eq!(
        order_minimized_windows_newest_first(&[10, 20], &partial_mru),
        vec![10, 20]
    );

    // 4. Visible window ordering: higher MRU wins; Z-order top (index 0) wins when MRU is empty
    assert_eq!(
        order_visible_windows_newest_first(&[101, 303, 202], &mru),
        vec![202, 303, 101]
    );
    assert_eq!(
        order_visible_windows_newest_first(&[10, 20], &empty_mru),
        vec![10, 20]
    );
}

#[test]
fn window_preview_popup_layout_positioning_and_thumbnail_fit() {
    use macdock::config::DockPosition;
    use macdock::platform::RectI;
    use macdock::ui::window_preview_popup::{
        compute_preview_popup_layout, compute_preview_popup_pos, fit_thumbnail_dest_rect,
    };

    // 1. Grid layout sizing on 1920px vs 1024px monitors + cap at 15 cards
    let l2 = compute_preview_popup_layout(2, 1920.0);
    assert_eq!((l2.cols, l2.rows), (2, 1));
    assert_eq!(l2.w_dips, 12.0 * 2.0 + 2.0 * 228.0 + 10.0);
    assert_eq!(l2.h_dips, 12.0 * 2.0 + 166.0);

    let l3 = compute_preview_popup_layout(3, 1920.0);
    assert_eq!((l3.cols, l3.rows), (3, 1));

    let l5 = compute_preview_popup_layout(5, 1920.0);
    assert_eq!((l5.cols, l5.rows), (5, 1));

    let l8 = compute_preview_popup_layout(8, 1920.0);
    assert_eq!((l8.cols, l8.rows), (5, 2));

    let l_narrow = compute_preview_popup_layout(8, 1024.0);
    assert_eq!((l_narrow.cols, l_narrow.rows), (4, 2));

    let l_capped = compute_preview_popup_layout(40, 1920.0);
    assert_eq!((l_capped.cols, l_capped.rows), (5, 3));

    // 2. Positioning & edge clamping across Bottom, Left, Right and negative-Y secondary monitor
    let mon1 = RectI::new(0, 0, 1920, 1080);
    assert_eq!(
        compute_preview_popup_pos(960, 1004, 490, 190, mon1, DockPosition::Bottom),
        (960 - 245, 1004 - 190 - 12)
    );
    // Clamped near right monitor edge
    assert_eq!(
        compute_preview_popup_pos(1890, 1004, 490, 190, mon1, DockPosition::Bottom),
        (1920 - 490 - 10, 1004 - 190 - 12)
    );
    // Left and Right Dock positions
    assert_eq!(
        compute_preview_popup_pos(76, 540, 490, 190, mon1, DockPosition::Left),
        (88, 540 - 95)
    );
    assert_eq!(
        compute_preview_popup_pos(1844, 540, 490, 190, mon1, DockPosition::Right),
        (1844 - 490 - 12, 540 - 95)
    );
    // Secondary monitor with negative-Y bounds
    let mon2 = RectI::new(1920, -43, 3840, 1037);
    assert_eq!(
        compute_preview_popup_pos(1930, 50, 490, 190, mon2, DockPosition::Bottom),
        (1930, -33)
    );

    // 3. Aspect-ratio thumbnail fit inside a 206x120 box
    let box_rect = RectI::new(10, 40, 216, 160);
    // 16:9 widescreen (1920x1080) -> fits width 206, height ~116, centered vertically
    let wide = fit_thumbnail_dest_rect(box_rect, 1920, 1080);
    assert_eq!(wide.width(), 206);
    assert_eq!(wide.height(), 116);
    assert_eq!(wide.left, 10);
    assert_eq!(wide.top, 42);

    // Portrait window (900x1600) -> fits height 120, width 68, centered horizontally
    let tall = fit_thumbnail_dest_rect(box_rect, 900, 1600);
    assert_eq!(tall.height(), 120);
    assert_eq!(tall.width(), 68);
    assert_eq!(tall.top, 40);
    assert_eq!(tall.left, 10 + (206 - 68) / 2);

    // Square window (500x500) -> 120x120 centered horizontally
    let sq = fit_thumbnail_dest_rect(box_rect, 500, 500);
    assert_eq!(sq.width(), 120);
    assert_eq!(sq.height(), 120);

    // Zero-size fallback returns box_rect unchanged
    assert_eq!(fit_thumbnail_dest_rect(box_rect, 0, 0), box_rect);
}
