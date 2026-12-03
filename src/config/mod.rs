pub mod persistence;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockPosition {
    Bottom,
    Left,
    Right,
}

impl Default for DockPosition {
    fn default() -> Self {
        Self::Bottom
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoHideMode {
    /// Always visible (optionally reserves screen work area)
    Never,
    /// Pinned visible ONLY on the Windows Desktop (no visible app on this monitor); auto-hides whenever an app is open
    DesktopOnly,
    /// Automatically hides whenever any non-minimized window overlaps the dock or enters fullscreen
    Intelligent,
    /// Always hidden until the cursor touches the screen edge
    Always,
}

impl Default for AutoHideMode {
    fn default() -> Self {
        Self::Intelligent
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Auto
    }
}

/// Muelle-identical macOS Dock glass materials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GlassMaterial {
    /// Classic macOS Sonoma light/dark translucent glass
    Standard,
    /// Denser frosted macOS acrylic glass
    Frosted,
    /// Ultra-transparent clear crystal lens glass
    Clear,
    /// macOS 26 Tahoe Liquid Glass with 5-stop optical coating and bright diagonal rim
    LiquidGlass,
}

impl Default for GlassMaterial {
    fn default() -> Self {
        Self::LiquidGlass
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MultiMonitorMode {
    /// macOS behavior: push cursor against the bottom edge of any monitor to summon the Dock there
    FollowMouse,
    /// Stay on primary monitor only
    PrimaryOnly,
}

impl Default for MultiMonitorMode {
    fn default() -> Self {
        Self::FollowMouse
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StackViewStyle {
    Automatic,
    Fan,
    Grid,
}

impl Default for StackViewStyle {
    fn default() -> Self {
        Self::Automatic
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedApp {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub args: Option<String>,
    #[serde(default)]
    pub aumid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedFolder {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub view_style: StackViewStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotlightHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Win32 Virtual-Key code (e.g. `0x20` for Space, `0x46` for 'F', `0x70` for F1)
    pub vk_code: u32,
}

impl Default for SpotlightHotkey {
    fn default() -> Self {
        Self::alt_space()
    }
}

impl SpotlightHotkey {
    pub const fn alt_space() -> Self {
        Self {
            ctrl: false,
            alt: true,
            shift: false,
            win: false,
            vk_code: 0x20, // VK_SPACE
        }
    }

    pub const fn ctrl_space() -> Self {
        Self {
            ctrl: true,
            alt: false,
            shift: false,
            win: false,
            vk_code: 0x20,
        }
    }

    pub const fn ctrl_alt_space() -> Self {
        Self {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk_code: 0x20,
        }
    }

    pub fn has_modifier(&self) -> bool {
        self.ctrl || self.alt || self.shift || self.win
    }

    pub fn display_label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.win {
            parts.push("Win".into());
        }
        parts.push(vk_code_display_name(self.vk_code));
        parts.join(" + ")
    }
}

pub fn vk_code_display_name(vk: u32) -> String {
    match vk {
        0x20 => "Space".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x08 => "Backspace".into(),
        0xC0 => "`".into(),
        0xBD => "-".into(),
        0xBB => "=".into(),
        0xDB => "[".into(),
        0xDD => "]".into(),
        0xDC => "\\".into(),
        0xBA => ";".into(),
        0xDE => "'".into(),
        0xBC => ",".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        other => format!("Key(0x{:02X})", other),
    }
}

fn default_zero() -> u32 {
    0
}

fn default_genie_speed() -> f32 {
    0.38
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    /// Internal config schema version for smooth migrations
    #[serde(default = "default_zero")]
    pub config_version: u32,
    /// Base icon size in DIPs (32.0 .. 96.0)
    pub icon_size: f32,
    /// Enable macOS parabolic magnification on hover
    pub magnification: bool,
    /// Maximum magnification multiplier (1.0 .. 2.4)
    pub magnification_scale: f32,
    /// Radius of magnification influence measured in icon slots
    pub magnification_radius: f32,
    /// Screen edge where the Dock resides
    pub position: DockPosition,
    /// Auto-hide strategy
    pub auto_hide: AutoHideMode,
    /// Hover dwell delay in milliseconds before showing a hidden Dock
    pub auto_hide_delay_ms: u32,
    /// Multi-monitor behavior
    pub multi_monitor: MultiMonitorMode,
    /// Dwell time (ms) at another monitor's bottom edge before Dock transfers over
    pub monitor_switch_delay_ms: u32,
    /// Visual theme (Auto follows Windows Dark/Light mode)
    pub theme: ThemeMode,
    /// Muelle glass material preset (LiquidGlass, Standard, Frosted, Clear)
    pub glass_material: GlassMaterial,
    /// Glass tint opacity (0.25 .. 0.95)
    pub glass_opacity: f32,
    /// Hide native Windows Taskbar on all monitors
    pub hide_windows_taskbar: bool,
    /// Reserve work area at screen bottom when AutoHideMode::Never (Pinned Dock)
    pub reserve_dock_work_area: bool,
    /// Show the optional macOS Top Menu Bar (disabled by default; integrated into Dock Control Menu)
    pub show_menu_bar: bool,
    /// Show minimized windows in the right zone with live DWM thumbnails (false = minimize into app icon)
    pub show_minimized_windows: bool,
    /// Show window count badge on app icons (especially when multiple windows or minimized into icon)
    #[serde(default = "default_true")]
    pub show_window_count_badge: bool,
    /// Show dedicated System Tray overflow button (`^`) on the Dock for background apps (NVIDIA, IDM, EVKey, Zalo...)
    #[serde(default = "default_true")]
    pub show_system_tray: bool,
    /// Enable Spotlight / PowerToys-style global search launcher
    #[serde(default = "default_true")]
    pub spotlight_enabled: bool,
    /// Configurable global shortcut to open Spotlight (default: Alt + Space)
    #[serde(default)]
    pub spotlight_hotkey: SpotlightHotkey,
    /// Include full-Windows file & folder index in Spotlight search results
    #[serde(default = "default_true")]
    pub spotlight_search_files: bool,
    /// Show optional Spotlight magnifying glass icon directly on the Dock
    #[serde(default = "default_true")]
    pub show_spotlight_dock_icon: bool,
    /// Optional extra folders or drive roots to prioritize in Spotlight file indexing
    #[serde(default)]
    pub spotlight_extra_folders: Vec<String>,
    /// Show running unpinned apps in a separate middle section
    pub show_recent_apps: bool,
    /// Show bounce animation when launching applications
    pub animate_opening_apps: bool,
    /// Show Genie/Scale zoom animation when minimizing & restoring windows
    pub window_zoom_animation: bool,
    /// Duration of the macOS Genie minimize/restore animation in seconds (0.15 .. 0.80)
    #[serde(default = "default_genie_speed")]
    pub genie_speed_secs: f32,
    /// Frame Windows app icons in consistent macOS Sequoia squircle style
    pub macos_squircle_icons: bool,
    /// Show indicator dots beneath open applications
    pub show_running_indicators: bool,
    /// Launch MacDock automatically when signing in to Windows
    pub launch_at_startup: bool,
    /// Use 24-hour clock format
    pub clock_24h: bool,
    /// Show seconds in clock
    pub clock_show_seconds: bool,
    /// Pinned applications on the left side of the Dock
    pub pinned_apps: Vec<PinnedApp>,
    /// Pinned folders (Stacks) on the right side of the Dock
    pub pinned_folders: Vec<PinnedFolder>,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            config_version: 7,
            icon_size: 48.0, // Muelle DEFAULT icon size (48px + 12px gap + 9px padding = 66px height)
            magnification: true,
            magnification_scale: 1.62,
            magnification_radius: 3.0,
            position: DockPosition::Bottom,
            auto_hide: AutoHideMode::Intelligent, // Auto-hides cleanly whenever an active app covers the bottom!
            auto_hide_delay_ms: 60,
            multi_monitor: MultiMonitorMode::FollowMouse,
            monitor_switch_delay_ms: 220,
            theme: ThemeMode::Auto,
            glass_material: GlassMaterial::LiquidGlass,
            glass_opacity: 0.48,
            hide_windows_taskbar: true,
            reserve_dock_work_area: true,
            show_menu_bar: false,
            show_minimized_windows: false, // Minimize into the app's own Dock icon (clean macOS style!)
            show_window_count_badge: true, // Show window count badge on app icons
            show_system_tray: true,        // Show `^` System Tray icon on Dock for background tray apps
            spotlight_enabled: true,
            spotlight_hotkey: SpotlightHotkey::alt_space(),
            spotlight_search_files: true,
            show_spotlight_dock_icon: true,
            spotlight_extra_folders: Vec::new(),
            show_recent_apps: true,
            animate_opening_apps: true,
            window_zoom_animation: true,
            genie_speed_secs: 0.38,
            macos_squircle_icons: false, // Keep authentic Windows icons, refined with auto-trim & soft shadow!
            show_running_indicators: true,
            launch_at_startup: false,
            clock_24h: true,
            clock_show_seconds: false,
            pinned_apps: default_pinned_apps(),
            pinned_folders: default_pinned_folders(),
        }
    }
}

impl DockConfig {
    pub fn clamp_values(&mut self) {
        self.icon_size = self.icon_size.clamp(32.0, 96.0);
        self.magnification_scale = self.magnification_scale.clamp(1.0, 2.5);
        self.magnification_radius = self.magnification_radius.clamp(1.5, 4.5);
        self.glass_opacity = self.glass_opacity.clamp(0.20, 0.95);
        self.auto_hide_delay_ms = self.auto_hide_delay_ms.min(1000);
        self.monitor_switch_delay_ms = self.monitor_switch_delay_ms.clamp(50, 1500);
        self.genie_speed_secs = self.genie_speed_secs.clamp(0.15, 0.80);
    }
}

/// Discovers common installed Windows apps so the Dock looks great out of the box.
pub fn default_pinned_apps() -> Vec<PinnedApp> {
    let mut apps = Vec::new();

    // File Explorer (macOS Finder equivalent — always first!)
    apps.push(PinnedApp {
        name: "Explorer".into(),
        path: r"C:\Windows\explorer.exe".into(),
        args: None,
        aumid: None,
    });

    let candidates: &[(&str, &[&str])] = &[
        (
            "Google Chrome",
            &[
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            ],
        ),
        (
            "Microsoft Edge",
            &[
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            ],
        ),
        (
            "Visual Studio Code",
            &[
                r"%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe",
                r"C:\Program Files\Microsoft VS Code\Code.exe",
            ],
        ),
        (
            "Windows Terminal",
            &[
                r"%LOCALAPPDATA%\Microsoft\WindowsApps\wt.exe",
                r"C:\Windows\System32\cmd.exe",
            ],
        ),
        (
            "Notepad",
            &[r"C:\Windows\System32\notepad.exe"],
        ),
        (
            "Task Manager",
            &[r"C:\Windows\System32\Taskmgr.exe"],
        ),
        (
            "Settings",
            &[r"ms-settings:"],
        ),
    ];

    for (name, paths) in candidates {
        for raw_path in *paths {
            if raw_path.starts_with("ms-settings:") {
                apps.push(PinnedApp {
                    name: (*name).into(),
                    path: (*raw_path).into(),
                    args: None,
                    aumid: None,
                });
                break;
            }
            let expanded = expand_env_path(raw_path);
            if expanded.exists() {
                apps.push(PinnedApp {
                    name: (*name).into(),
                    path: expanded.to_string_lossy().into_owned(),
                    args: None,
                    aumid: None,
                });
                break;
            }
        }
    }

    apps
}

pub fn default_pinned_folders() -> Vec<PinnedFolder> {
    let mut folders = Vec::new();
    if let Some(dl) = dirs::download_dir() {
        if dl.exists() {
            folders.push(PinnedFolder {
                name: "Downloads".into(),
                path: dl.to_string_lossy().into_owned(),
                view_style: StackViewStyle::Automatic,
            });
        }
    }
    if let Some(docs) = dirs::document_dir() {
        if docs.exists() {
            folders.push(PinnedFolder {
                name: "Documents".into(),
                path: docs.to_string_lossy().into_owned(),
                view_style: StackViewStyle::Automatic,
            });
        }
    }
    folders
}

fn expand_env_path(raw: &str) -> PathBuf {
    let mut s = raw.to_string();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        s = s.replace("%LOCALAPPDATA%", &local);
    }
    if let Ok(roaming) = std::env::var("APPDATA") {
        s = s.replace("%APPDATA%", &roaming);
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        s = s.replace("%USERPROFILE%", &profile);
    }
    PathBuf::from(s)
}
