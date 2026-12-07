use super::DockConfig;
use crate::platform::{
    heal_missing_pinned_folder, heal_missing_pinned_path, resolve_riot_client_launch_with_name,
};
use std::fs;
use std::path::{Path, PathBuf};

pub fn config_file_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("MacDock").join("config.toml")
}

pub fn load_config() -> DockConfig {
    load_config_from(&config_file_path())
}

pub fn load_config_from(path: &Path) -> DockConfig {
    match fs::read_to_string(path) {
        Ok(contents) => match toml::from_str::<DockConfig>(&contents) {
            Ok(mut cfg) => {
                // Migrate older v0/v1/v2 configs cleanly to v3:
                // - Top horizontal menu bar removed
                // - Minimize windows into their own app icon (no duplicate minimized icons cluttering Dock)
                // - Authentic refined Windows icons (no white box wrapper)
                if cfg.config_version < 6 {
                    cfg.config_version = 6;
                    cfg.hide_windows_taskbar = true;
                    cfg.auto_hide = crate::config::AutoHideMode::Intelligent;
                    cfg.auto_hide_delay_ms = 60;
                    cfg.icon_size = 48.0;
                    cfg.magnification_scale = 1.62;
                    cfg.magnification_radius = 3.0;
                    cfg.show_menu_bar = false;
                    cfg.show_minimized_windows = false;
                    cfg.macos_squircle_icons = false;
                    cfg.window_zoom_animation = true;
                    cfg.glass_material = crate::config::GlassMaterial::LiquidGlass;
                    let _ = save_config_to(path, &cfg);
                }
                if cfg.config_version < 7 {
                    cfg.config_version = 7;
                    cfg.macos_squircle_icons = false;
                    let _ = save_config_to(path, &cfg);
                }
                if cfg.config_version < 8 {
                    cfg.config_version = 8;
                    cfg.reserve_dock_work_area = true;
                    let _ = save_config_to(path, &cfg);
                }
                cfg.clamp_values();

                // Self-heal any pinned shortcuts whose Desktop `.lnk` was deleted/moved or whose
                // Squirrel `app-*` folder updated, so pinned icons never turn into blank squares!
                let mut healed = false;
                for app in &mut cfg.pinned_apps {
                    if let Some(repaired) = heal_missing_pinned_path(&app.name, &app.path) {
                        tracing::info!(
                            "Auto-healed missing pinned app '{}' from '{}' -> '{}'",
                            app.name,
                            app.path,
                            repaired
                        );
                        app.path = repaired;
                        healed = true;
                    }
                    if let Some((riot_target, riot_args)) = resolve_riot_client_launch_with_name(
                        &app.name,
                        &app.path,
                        app.args.as_deref(),
                    ) {
                        if !riot_target.eq_ignore_ascii_case(&app.path) || app.args != riot_args {
                            tracing::info!(
                                "Auto-healed Riot pinned app '{}' -> '{}' (args={:?})",
                                app.name,
                                riot_target,
                                riot_args
                            );
                            app.path = riot_target;
                            app.args = riot_args;
                            healed = true;
                        }
                    }
                }
                for folder in &mut cfg.pinned_folders {
                    if let Some(repaired) = heal_missing_pinned_folder(&folder.name, &folder.path) {
                        tracing::info!(
                            "Auto-healed missing pinned folder '{}' from '{}' -> '{}'",
                            folder.name,
                            folder.path,
                            repaired
                        );
                        folder.path = repaired;
                        healed = true;
                    }
                }
                if healed {
                    let _ = save_config_to(path, &cfg);
                }

                cfg
            }
            Err(err) => {
                tracing::warn!("Failed to parse config {:?}: {}, falling back to defaults", path, err);
                DockConfig::default()
            }
        },
        Err(_) => {
            let cfg = DockConfig::default();
            let _ = save_config_to(path, &cfg);
            cfg
        }
    }
}

pub fn save_config(cfg: &DockConfig) -> std::io::Result<()> {
    save_config_to(&config_file_path(), cfg)
}

pub fn save_config_to(path: &Path, cfg: &DockConfig) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = toml::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Atomic-ish write via temp file then rename so sudden shutdown never corrupts config
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, serialized)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
