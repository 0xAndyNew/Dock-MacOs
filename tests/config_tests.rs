use macdock::config::persistence::{load_config_from, save_config_to};
use macdock::config::{
    AutoHideMode, DockConfig, DockPosition, MultiMonitorMode, PinnedApp, SpotlightHotkey,
    ThemeMode,
};
use macdock::platform::window_tracker::TrackedWindow;
use macdock::platform::{heal_missing_pinned_path, normalize_match_token, RectI};
use macdock::state::dock_state::{
    aumid_from_pinned, build_pinned_app_from_running, pinned_app_candidate_stems, DockSlotItem,
    DockState,
};

#[test]
fn config_roundtrip_and_clamping() {
    let tmp_dir = std::env::temp_dir().join("macdock_unit_test_cfg");
    let cfg_path = tmp_dir.join("config.toml");
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let mut cfg = DockConfig::default();
    assert!(!cfg.show_minimized_windows);
    assert!(cfg.show_window_count_badge);
    assert!(cfg.show_system_tray);
    assert!(cfg.spotlight_enabled);
    assert_eq!(cfg.spotlight_hotkey, SpotlightHotkey::alt_space());
    assert!(cfg.spotlight_search_files);
    assert!(cfg.show_spotlight_dock_icon);

    cfg.icon_size = 68.0;
    cfg.magnification_scale = 2.05;
    cfg.position = DockPosition::Left;
    cfg.auto_hide = AutoHideMode::Always;
    cfg.multi_monitor = MultiMonitorMode::PrimaryOnly;
    cfg.theme = ThemeMode::Dark;
    cfg.show_menu_bar = true;
    cfg.show_minimized_windows = true;
    cfg.show_window_count_badge = false;
    cfg.show_system_tray = false;
    cfg.spotlight_hotkey = SpotlightHotkey::ctrl_space();
    cfg.spotlight_search_files = false;
    cfg.show_spotlight_dock_icon = false;

    save_config_to(&cfg_path, &cfg).expect("save_config_to failed");
    let loaded = load_config_from(&cfg_path);

    assert!((loaded.icon_size - 68.0).abs() < 1e-4);
    assert!((loaded.magnification_scale - 2.05).abs() < 1e-4);
    assert_eq!(loaded.position, DockPosition::Left);
    assert_eq!(loaded.auto_hide, AutoHideMode::Always);
    assert_eq!(loaded.multi_monitor, MultiMonitorMode::PrimaryOnly);
    assert_eq!(loaded.theme, ThemeMode::Dark);
    assert!(loaded.show_menu_bar);
    assert!(loaded.show_minimized_windows);
    assert!(!loaded.show_window_count_badge);
    assert!(!loaded.show_system_tray);
    assert_eq!(loaded.spotlight_hotkey, SpotlightHotkey::ctrl_space());
    assert_eq!(loaded.spotlight_hotkey.display_label(), "Ctrl + Space");
    assert!(!loaded.spotlight_search_files);
    assert!(!loaded.show_spotlight_dock_icon);

    // Verify out-of-range values clamp safely
    let mut wild = DockConfig::default();
    wild.icon_size = 999.0;
    wild.magnification_scale = 0.1;
    wild.clamp_values();
    assert!((wild.icon_size - 96.0).abs() < 1e-4);
    assert!((wild.magnification_scale - 1.0).abs() < 1e-4);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn pin_running_apps_dedup_and_windowsapps_aumid_matching() {
    // 1. Settings normalization
    let settings = build_pinned_app_from_running(
        "Settings",
        r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe",
        Some("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".into()),
    );
    assert_eq!(settings.path, "ms-settings:");
    assert_eq!(
        aumid_from_pinned(&settings).as_deref(),
        Some("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel")
    );

    // 2. Shell AppsFolder AUMID extraction
    let store_app = PinnedApp {
        name: "Calculator".into(),
        path: r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(),
        args: None,
        aumid: None,
    };
    assert_eq!(
        aumid_from_pinned(&store_app).as_deref(),
        Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
    );

    // 3. wt.exe <-> WindowsTerminal.exe stem equivalence
    let wt_pin = PinnedApp {
        name: "Windows Terminal".into(),
        path: r"C:\Users\Test\AppData\Local\Microsoft\WindowsApps\wt.exe".into(),
        args: None,
        aumid: None,
    };
    let stems = pinned_app_candidate_stems(&wt_pin, None);
    assert!(stems.iter().any(|s| s == "windowsterminal.exe"));
    assert!(stems.iter().any(|s| s == "wt.exe"));

    // 4. DockState::pin_app deduplicates wt.exe vs WindowsApps\WindowsTerminal.exe & backfills AUMID
    let mut cfg = DockConfig::default();
    cfg.pinned_apps = vec![wt_pin];
    let mut state = DockState::new(cfg);

    let running_wt = PinnedApp {
        name: "Terminal".into(),
        path: r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.21.0.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe".into(),
        args: None,
        aumid: Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()),
    };
    assert_eq!(state.pin_app(running_wt, None), None);
    assert_eq!(state.config.pinned_apps.len(), 1);
    assert_eq!(
        state.config.pinned_apps[0].aumid.as_deref(),
        Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App")
    );

    // 5. Pinning a new Store app succeeds once, deduplicates across version updates via AUMID,
    //    and rebuild_slots matches its live running window to the pinned slot without duplicating it!
    let calc_v1 = PinnedApp {
        name: "Calculator".into(),
        path: r"C:\Program Files\WindowsApps\Microsoft.WindowsCalculator_11.2401.0.0_x64__8wekyb3d8bbwe\CalculatorApp.exe".into(),
        args: None,
        aumid: Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into()),
    };
    assert_eq!(state.pin_app(calc_v1, None), Some(1));

    let calc_v2 = PinnedApp {
        name: "Calculator".into(),
        path: r"C:\Program Files\WindowsApps\Microsoft.WindowsCalculator_11.2502.0.0_x64__8wekyb3d8bbwe\CalculatorApp.exe".into(),
        args: None,
        aumid: Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into()),
    };
    assert_eq!(state.pin_app(calc_v2.clone(), None), None);
    assert_eq!(state.config.pinned_apps.len(), 2);

    state.windows = vec![TrackedWindow {
        hwnd: 0x1234,
        pid: 999,
        title: "Calculator".into(),
        exe_path: calc_v2.path.clone(),
        app_key: calc_v2.path.to_ascii_lowercase(),
        app_name: "Calculator".into(),
        aumid: calc_v2.aumid.clone(),
        is_minimized: false,
        is_foreground: true,
        rect: RectI::new(100, 100, 500, 600),
    }];
    state.rebuild_slots();

    let matched_pinned = state.slots.iter().any(|s| {
        matches!(
            s,
            DockSlotItem::PinnedApp { app, windows, .. }
            if app.name == "Calculator" && windows.len() == 1 && windows[0].hwnd == 0x1234
        )
    });
    let leaked_running = state.slots.iter().any(|s| {
        matches!(s, DockSlotItem::RunningApp { name, .. } if name == "Calculator")
    });
    assert!(matched_pinned, "Calculator should attach to its pinned slot via AUMID");
    assert!(!leaked_running, "Calculator must not appear duplicated in RunningApp zone");
}

#[test]
fn pinned_path_healing_and_token_matching() {
    // Space/punctuation-insensitive matching (handles "CA PAM Client" <-> "CAPAMClient" and Vietnamese)
    assert_eq!(
        normalize_match_token("CA PAM Client"),
        normalize_match_token("CAPAMClient")
    );
    assert_eq!(
        normalize_match_token("Liên Minh Huyền Thoại"),
        normalize_match_token("liên minh huyền thoại")
    );
    assert_eq!(
        normalize_match_token("Riot-Client_2"),
        normalize_match_token("Riot Client 2")
    );

    // Special URIs must never be rewritten
    assert_eq!(
        heal_missing_pinned_path("Settings", "ms-settings:"),
        None
    );
    assert_eq!(
        heal_missing_pinned_path(
            "Calculator",
            r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
        ),
        None
    );

    // Squirrel/Electron app-* version bump healing
    let tmp_root = std::env::temp_dir().join("macdock_heal_squirrel_test");
    let _ = std::fs::remove_dir_all(&tmp_root);
    let new_dir = tmp_root.join("app-2.0.5");
    std::fs::create_dir_all(&new_dir).expect("create temp squirrel dir");
    let new_exe = new_dir.join("SampleApp.exe");
    std::fs::write(&new_exe, b"stub").expect("write stub exe");

    let old_exe = tmp_root.join("app-1.9.0").join("SampleApp.exe");
    let healed = heal_missing_pinned_path("SampleApp", &old_exe.to_string_lossy());
    assert_eq!(
        healed.as_deref(),
        Some(new_exe.to_string_lossy().as_ref())
    );
    // Existing path returns None (already healthy)
    assert_eq!(
        heal_missing_pinned_path("SampleApp", &new_exe.to_string_lossy()),
        None
    );

    let _ = std::fs::remove_dir_all(&tmp_root);
}

#[test]
fn v7_config_migrates_to_v8_with_reserve_dock_work_area_enabled() {
    let tmp_dir = std::env::temp_dir().join("macdock_v7_to_v8_migration_test");
    let cfg_path = tmp_dir.join("config.toml");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp config dir");

    let v7_toml = r#"
config_version = 7
auto_hide = "never"
reserve_dock_work_area = false
"#;
    std::fs::write(&cfg_path, v7_toml).expect("write v7 config");

    let loaded = load_config_from(&cfg_path);
    assert_eq!(loaded.config_version, 8);
    assert!(loaded.reserve_dock_work_area);

    let persisted = std::fs::read_to_string(&cfg_path).expect("read migrated config");
    assert!(persisted.contains("config_version = 8"));
    assert!(persisted.contains("reserve_dock_work_area = true"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
