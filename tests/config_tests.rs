use macdock::config::persistence::{load_config_from, save_config_to};
use macdock::config::{
    AutoHideMode, DockConfig, DockPosition, MultiMonitorMode, SpotlightHotkey, ThemeMode,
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
