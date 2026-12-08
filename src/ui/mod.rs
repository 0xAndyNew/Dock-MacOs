pub mod context_menu;
pub mod control_center;
pub mod dock_window;
pub mod menubar_window;
pub mod settings_window;
pub mod spotlight_window;
pub mod stacks_popup;
pub mod tray_popup;
pub mod window_preview_popup;
pub mod zoom_animator;

/// Shared command enum dispatched from Context Menu, Top Menu Bar, Control Center, and Settings back to DockController.
#[derive(Debug, Clone)]
pub enum UiCommand {
    FocusWindow(isize),
    LaunchNewInstance { path: String, args: Option<String> },
    LaunchApp { path: String, args: Option<String>, aumid: Option<String> },
    LaunchAppAsAdmin { path: String, args: Option<String> },
    KeepInDock { name: String, path: String, aumid: Option<String> },
    RemovePinnedApp(usize),
    RevealInExplorer(String),
    HideAppWindows(Vec<isize>),
    ShowAppWindows(Vec<isize>),
    QuitAppWindows(Vec<isize>),
    ForceQuitPids(Vec<u32>),
    RestoreMinimized(isize),
    CloseWindow(isize),
    OpenFolder(String),
    SetFolderViewStyle(usize, crate::config::StackViewStyle),
    RemovePinnedFolder(usize),
    OpenTrash,
    EmptyTrash,
    ToggleMagnification,
    SetAutoHide(crate::config::AutoHideMode),
    SetPosition(crate::config::DockPosition),
    SetTheme(crate::config::ThemeMode),
    SetGlassMaterial(crate::config::GlassMaterial),
    SetMultiMonitor(crate::config::MultiMonitorMode),
    SetIconSize(f32),
    SetMagnificationScale(f32),
    SetGenieSpeed(f32),
    ToggleHideTaskbar,
    ToggleReserveWorkArea,
    ToggleMenuBar,
    ToggleMinimizedWindows,
    ToggleWindowCountBadge,
    ToggleSystemTray,
    ToggleSpotlight,
    SetSpotlightEnabled(bool),
    SetSpotlightHotkey(crate::config::SpotlightHotkey),
    ToggleSpotlightSearchFiles,
    ToggleSpotlightDockIcon,
    RebuildSearchIndex,
    CopyToClipboard(String),
    ToggleBounceAnimation,
    ToggleWindowZoom,
    ToggleSquircleIcons,
    ToggleLaunchAtStartup,
    InvokeTrayIcon(String),
    ActivateTrayApp(crate::platform::tray_bridge::TrayAppItem),
    QuitTrayApp(crate::platform::tray_bridge::TrayAppItem),
    ForceQuitTrayApp(crate::platform::tray_bridge::TrayAppItem),
    OpenTrayItemMenu {
        item: crate::platform::tray_bridge::TrayAppItem,
        screen_x: i32,
        screen_y: i32,
    },
    AddAppFromDialog,
    OpenSettings,
    OpenTrayPopup { screen_x: i32, screen_y: i32 },
    OpenControlCenter { screen_x: i32, screen_y: i32 },
    OpenMenuBarDropdown { action: crate::render::menubar_renderer::MenuBarAction, screen_x: i32, screen_y: i32 },
    RestoreTaskbarAndQuit,
}

pub const WM_MACDOCK_COMMAND: u32 = 0x8000 + 105;
