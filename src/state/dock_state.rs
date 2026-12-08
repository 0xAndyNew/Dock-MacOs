use crate::config::{AutoHideMode, DockConfig, PinnedApp, PinnedFolder, ThemeMode};
use crate::physics::animations::{BounceAnimation, PoofEffect};
use crate::physics::magnification::{
    compute_dock_layout, compute_effective_base_size, DockLayoutResult, SlotSpec,
};
use crate::physics::spring::Spring;
use crate::platform::icon_extractor::{IconCache, IconImage};
use crate::platform::monitors::{enumerate_monitors, MonitorInfo};
use crate::platform::recycle_bin::{query_recycle_bin, RecycleBinStatus};
use crate::platform::system_info::{query_system_status, SystemStatus};
use crate::platform::window_tracker::{
    enumerate_app_windows, friendly_app_name, get_foreground_app_info, normalize_app_key,
    TrackedWindow,
};
use crate::platform::{
    extract_process_start_exe, find_canonical_shortcut_for_running_app,
    infer_riot_launch_product_with_name, is_windows_dark_mode, parse_url_shortcut_info,
    resolve_riot_client_launch_with_name, resolve_shortcut_target, RectI,
};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;
use windows::Win32::System::SystemInformation::GetLocalTime;

#[derive(Debug, Clone)]
pub enum DockSlotItem {
    /// Windows 11 Start Menu button anchored at the far left of the Dock
    StartMenu,
    PinnedApp {
        pinned_index: usize,
        app: PinnedApp,
        app_key: String,
        windows: Vec<TrackedWindow>,
    },
    RunningApp {
        app_key: String,
        name: String,
        exe_path: String,
        aumid: Option<String>,
        windows: Vec<TrackedWindow>,
    },
    Separator {
        /// True for the right-side main separator that can be dragged up/down to resize the Dock
        is_resize_divider: bool,
    },
    MinimizedWindow {
        window: TrackedWindow,
    },
    FolderStack {
        folder_index: usize,
        folder: PinnedFolder,
    },
    /// Optional Spotlight / PowerToys-style quick search icon on the Dock
    Spotlight,
    /// Hidden & visible Windows background System Tray apps (`^` overflow icon right on the Dock!)
    SystemTray,
    /// Unified macOS Control Center & System Menu (replaces the Top Menu Bar right inside the Dock!)
    ControlMenu,
    Trash {
        status: RecycleBinStatus,
    },
    ExternalDragGap,
}

impl DockSlotItem {
    pub fn tooltip_label(&self) -> Option<String> {
        match self {
            DockSlotItem::StartMenu => Some("Start".into()),
            DockSlotItem::PinnedApp { app, .. } => Some(app.name.clone()),
            DockSlotItem::RunningApp { name, .. } => Some(name.clone()),
            DockSlotItem::MinimizedWindow { window } => Some(window.title.clone()),
            DockSlotItem::FolderStack { folder, .. } => Some(folder.name.clone()),
            DockSlotItem::Spotlight => Some("Tìm kiếm nhanh (Spotlight)".into()),
            DockSlotItem::SystemTray => Some("Khay ứng dụng chạy nền (^)".into()),
            DockSlotItem::ControlMenu => {
                let st = unsafe { GetLocalTime() };
                Some(format!("Control Center  {:02}:{:02}", st.wHour, st.wMinute))
            }
            DockSlotItem::Trash { status } => {
                if status.is_empty() {
                    Some("Trash".into())
                } else {
                    Some(format!("Trash ({} items)", status.item_count))
                }
            }
            DockSlotItem::Separator { .. } | DockSlotItem::ExternalDragGap => None,
        }
    }

    pub fn is_running(&self) -> bool {
        match self {
            DockSlotItem::PinnedApp { windows, .. } => !windows.is_empty(),
            DockSlotItem::RunningApp { windows, .. } => !windows.is_empty(),
            _ => false,
        }
    }

    pub fn app_key(&self) -> Option<&str> {
        match self {
            DockSlotItem::PinnedApp { app_key, .. } => Some(app_key),
            DockSlotItem::RunningApp { app_key, .. } => Some(app_key),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct InternalDragState {
    /// Some(idx) if dragging a pinned app; None if dragging an unpinned running app (can be dragged into pinned zone to pin!)
    pub pinned_app_index: Option<usize>,
    pub slot_index: usize,
    pub label: String,
    pub exe_path: String,
    pub aumid: Option<String>,
    pub icon_key: String,
    pub start_screen_x: i32,
    pub start_screen_y: i32,
    pub current_x: f32,
    pub current_y: f32,
    pub active: bool,
    pub will_remove: bool,
}

#[derive(Debug, Clone)]
pub struct ExternalDragState {
    pub paths: Vec<String>,
    pub screen_x: i32,
    pub screen_y: i32,
    pub drop_on_slot: Option<usize>,
    pub insert_gap_pinned_idx: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct ResizeDividerDrag {
    pub start_screen_y: i32,
    pub start_icon_size: f32,
}

pub struct DockState {
    pub config: DockConfig,
    pub monitors: Vec<MonitorInfo>,
    pub active_monitor_idx: usize,
    pub windows: Vec<TrackedWindow>,
    pub foreground_app_name: String,
    pub foreground_hwnd: isize,
    pub foreground_pid: u32,
    pub recycle_bin: RecycleBinStatus,
    pub system_status: SystemStatus,
    pub dark_mode: bool,

    // Icon, thumbnail & pre-minimize window rect caches (for Genie zoom!)
    pub icon_cache: IconCache,
    pub thumbnail_cache: HashMap<isize, IconImage>,
    pub last_window_rects: HashMap<isize, RectI>,
    pub window_mru_seq: u64,
    pub window_mru: HashMap<isize, u64>,
    /// Cache for resolved `.lnk` shortcut paths -> `Some((target_exe, optional_args))`
    pub resolved_links: HashMap<String, Option<(String, Option<String>)>>,

    // Physics & animations
    pub hover_blend: Spring,
    /// 1.0 = fully visible, 0.0 = slid completely off-screen
    pub visibility_slide: Spring,
    pub is_dock_hidden_target: bool,
    pub mouse_local_main: Option<f32>,
    pub smoothed_mouse_main: Option<f32>,
    pub mouse_over_dock: bool,
    pub pressed_slot: Option<usize>,
    pub bounces: HashMap<String, BounceAnimation>,
    pub poofs: Vec<PoofEffect>,

    // Interaction state
    pub internal_drag: Option<InternalDragState>,
    pub external_drag: Option<ExternalDragState>,
    pub resize_drag: Option<ResizeDividerDrag>,
    pub hovered_slot: Option<usize>,
    pub hovered_divider: bool,

    // Auto-hide & multi-monitor dwell timers
    pub reveal_edge_since: Option<Instant>,
    pub monitor_switch_candidate: Option<(usize, Instant)>,

    // Cached current frame slots & layout
    pub slots: Vec<DockSlotItem>,
    pub layout: Option<DockLayoutResult>,
    pub last_pill_screen_rect: RectI,

    // Throttling timestamps
    pub last_sys_poll: Instant,
    initial_sys_poll_done: bool,
}

impl DockState {
    pub fn new(config: DockConfig) -> Self {
        let monitors = enumerate_monitors();
        let primary_idx = monitors.iter().position(|m| m.is_primary).unwrap_or(0);
        let dark_mode = resolve_dark_mode(config.theme);
        // Defer synchronous WLAN / Bluetooth / Audio / Recycle Bin queries until after the first
        // GPU frame renders so cold Windows logon displays the Dock immediately without blocking!
        let recycle_bin = RecycleBinStatus::default();
        let system_status = SystemStatus::default();

        let mut state = Self {
            config,
            monitors,
            active_monitor_idx: primary_idx,
            windows: Vec::new(),
            foreground_app_name: "Finder".into(),
            foreground_hwnd: 0,
            foreground_pid: 0,
            recycle_bin,
            system_status,
            dark_mode,
            icon_cache: IconCache::new(),
            thumbnail_cache: HashMap::new(),
            last_window_rects: HashMap::new(),
            window_mru_seq: 0,
            window_mru: HashMap::new(),
            resolved_links: HashMap::new(),
            hover_blend: Spring::macos_hover(0.0),
            visibility_slide: Spring::macos_slide(1.0),
            is_dock_hidden_target: false,
            mouse_local_main: None,
            smoothed_mouse_main: None,
            mouse_over_dock: false,
            pressed_slot: None,
            bounces: HashMap::new(),
            poofs: Vec::new(),
            internal_drag: None,
            external_drag: None,
            resize_drag: None,
            hovered_slot: None,
            hovered_divider: false,
            reveal_edge_since: None,
            monitor_switch_candidate: None,
            slots: Vec::new(),
            layout: None,
            last_pill_screen_rect: RectI::default(),
            last_sys_poll: Instant::now(),
            initial_sys_poll_done: false,
        };
        state.refresh_windows();
        state
    }

    pub fn active_monitor(&self) -> MonitorInfo {
        self.monitors
            .get(self.active_monitor_idx)
            .or_else(|| self.monitors.first())
            .cloned()
            .unwrap_or(MonitorInfo {
                handle: 0,
                device_name: "Primary".into(),
                is_primary: true,
                bounds: RectI::new(0, 0, 1920, 1080),
                work_area: RectI::new(0, 0, 1920, 1080),
                dpi: 96,
            })
    }

    pub fn primary_monitor_idx(&self) -> usize {
        self.monitors
            .iter()
            .position(|m| m.is_primary)
            .unwrap_or(0)
    }

    pub fn refresh_monitors(&mut self) {
        self.monitors = enumerate_monitors();
        if self.config.multi_monitor == crate::config::MultiMonitorMode::PrimaryOnly
            || self.active_monitor_idx >= self.monitors.len()
        {
            self.active_monitor_idx = self.primary_monitor_idx();
        }
    }

    pub fn refresh_theme(&mut self) {
        self.dark_mode = resolve_dark_mode(self.config.theme);
    }

    pub fn refresh_windows(&mut self) {
        let _ = self.apply_window_snapshot(enumerate_app_windows(), true);
    }

    /// Lightweight periodic sync: enumerates live windows and only rebuilds Dock slots
    /// when the tracked window list, minimized state, foreground state, or titles changed.
    pub fn refresh_windows_if_changed(&mut self) -> bool {
        self.apply_window_snapshot(enumerate_app_windows(), false)
    }

    fn apply_window_snapshot(&mut self, new_windows: Vec<TrackedWindow>, force_rebuild: bool) -> bool {
        let fg_info = get_foreground_app_info();
        let fg_changed = match &fg_info {
            Some((name, fg_hwnd, fg_pid)) => {
                *fg_hwnd != self.foreground_hwnd
                    || *fg_pid != self.foreground_pid
                    || *name != self.foreground_app_name
            }
            None => false,
        };

        let windows_changed = self.windows.len() != new_windows.len()
            || self
                .windows
                .iter()
                .zip(new_windows.iter())
                .any(|(old, cur)| {
                    old.hwnd != cur.hwnd
                        || old.app_key != cur.app_key
                        || old.is_minimized != cur.is_minimized
                        || old.is_foreground != cur.is_foreground
                        || old.title != cur.title
                });

        for w in &new_windows {
            if let Some(b) = self.bounces.get_mut(&w.app_key) {
                b.request_stop();
            }
            // Remember every visible non-minimized window's screen rect so Genie zoom has exact start/end bounds!
            if !w.is_minimized && w.rect.width() > 40 && w.rect.height() > 40 {
                self.last_window_rects.insert(w.hwnd, w.rect);
            }
        }

        if let Some((name, fg_hwnd, fg_pid)) = fg_info {
            if fg_hwnd != 0 && fg_hwnd != self.foreground_hwnd {
                self.touch_window_mru(fg_hwnd);
            }
            self.foreground_app_name = name;
            self.foreground_hwnd = fg_hwnd;
            self.foreground_pid = fg_pid;
        }

        self.thumbnail_cache
            .retain(|hwnd, _| new_windows.iter().any(|w| w.hwnd == *hwnd));
        self.last_window_rects
            .retain(|hwnd, _| new_windows.iter().any(|w| w.hwnd == *hwnd));
        self.window_mru
            .retain(|hwnd, _| new_windows.iter().any(|w| w.hwnd == *hwnd));

        self.windows = new_windows;

        if force_rebuild || windows_changed {
            self.rebuild_slots();
        }
        windows_changed || fg_changed
    }

    pub fn touch_window_mru(&mut self, hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        self.window_mru_seq = self.window_mru_seq.wrapping_add(1);
        self.window_mru.insert(hwnd, self.window_mru_seq);
    }

    pub fn poll_background_status(&mut self) {
        let now = Instant::now();
        if !self.initial_sys_poll_done || now.duration_since(self.last_sys_poll).as_millis() >= 1500 {
            self.initial_sys_poll_done = true;
            self.last_sys_poll = now;
            let new_rb = query_recycle_bin();
            if new_rb.is_empty() != self.recycle_bin.is_empty() {
                self.icon_cache.invalidate("__trash_empty__");
                self.icon_cache.invalidate("__trash_full__");
            }
            self.recycle_bin = new_rb;
            self.system_status = query_system_status();
            self.refresh_theme();
        }
    }

    pub fn start_launch_bounce(&mut self, app_key: &str) {
        if self.config.animate_opening_apps {
            self.bounces.insert(
                app_key.to_string(),
                BounceAnimation::launching(self.config.icon_size),
            );
        }
    }

    pub fn start_pin_bounce(&mut self, app_key: &str) {
        if self.config.animate_opening_apps {
            self.bounces.insert(
                app_key.to_string(),
                BounceAnimation::pin_confirm(self.config.icon_size),
            );
        }
    }

    fn resolve_lnk_cached(&mut self, path: &str) -> Option<(String, Option<String>)> {
        let key = normalize_app_key(path);
        if key.ends_with(".lnk") {
            self.resolved_links
                .entry(key)
                .or_insert_with(|| resolve_shortcut_target(path))
                .clone()
        } else {
            None
        }
    }

    /// Finds an already-pinned app matching `candidate` by exact path, AUMID, resolved `.lnk` target,
    /// `--processStart` target, or known Windows launcher alias (`wt.exe` <-> `windowsterminal.exe`,
    /// `ms-settings:` <-> `systemsettings.exe`).
    pub fn find_matching_pinned_index(&mut self, candidate: &PinnedApp) -> Option<usize> {
        let cand_key = normalize_app_key(&candidate.path);
        let cand_aumid = aumid_from_pinned(candidate);
        let cand_lnk = self.resolve_lnk_cached(&candidate.path);
        let cand_stems = pinned_app_candidate_stems(candidate, cand_lnk.as_ref());

        let pinned_snapshot = self.config.pinned_apps.clone();
        for (idx, existing) in pinned_snapshot.iter().enumerate() {
            let ex_key = normalize_app_key(&existing.path);
            if ex_key == cand_key {
                return Some(idx);
            }
            if let (Some(ref ca), Some(ref ea)) = (&cand_aumid, &aumid_from_pinned(existing)) {
                if ca.eq_ignore_ascii_case(ea) {
                    return Some(idx);
                }
            }
            let ex_lnk = self.resolve_lnk_cached(&existing.path);
            if let Some((ref target, _)) = ex_lnk {
                if normalize_app_key(target) == cand_key {
                    return Some(idx);
                }
            }
            if let Some((ref target, _)) = cand_lnk {
                if normalize_app_key(target) == ex_key {
                    return Some(idx);
                }
            }
            let ex_stems = pinned_app_candidate_stems(existing, ex_lnk.as_ref());
            if cand_stems
                .iter()
                .any(|cs| ex_stems.iter().any(|es| cs.eq_ignore_ascii_case(es)))
            {
                return Some(idx);
            }
        }
        None
    }

    /// Pins `candidate` into `config.pinned_apps` (optionally at `insert_at`) with full deduplication.
    /// Returns `Some(pinned_index)` if a new entry was inserted, or `None` if it was already pinned
    /// (backfilling `aumid` on the existing entry when newly discovered).
    pub fn pin_app(&mut self, candidate: PinnedApp, insert_at: Option<usize>) -> Option<usize> {
        if let Some(existing_idx) = self.find_matching_pinned_index(&candidate) {
            if let Some(existing) = self.config.pinned_apps.get_mut(existing_idx) {
                if existing.aumid.is_none() && candidate.aumid.is_some() {
                    existing.aumid = candidate.aumid;
                }
            }
            return None;
        }
        let idx = insert_at
            .unwrap_or(self.config.pinned_apps.len())
            .min(self.config.pinned_apps.len());
        self.config.pinned_apps.insert(idx, candidate);
        self.rebuild_slots();
        Some(idx)
    }

    pub fn rebuild_slots(&mut self) {
        let mut slots = Vec::new();

        let mut by_app: HashMap<String, Vec<TrackedWindow>> = HashMap::new();
        for w in &self.windows {
            by_app.entry(w.app_key.clone()).or_default().push(w.clone());
        }

        let insert_gap = self
            .external_drag
            .as_ref()
            .and_then(|d| d.insert_gap_pinned_idx);

        // 0. Windows Start Menu button (far left, just like Windows 11 Taskbar & Muelle!)
        slots.push(DockSlotItem::StartMenu);

        // 1. Left Zone: Pinned Applications
        let pinned_snapshot = self.config.pinned_apps.clone();
        for (idx, pinned) in pinned_snapshot.iter().enumerate() {
            if insert_gap == Some(idx) {
                slots.push(DockSlotItem::ExternalDragGap);
            }
            let key = normalize_app_key(&pinned.path);
            let pinned_aumid = aumid_from_pinned(pinned);

            // Resolve `.lnk` shortcut target once and cache it so pinned Desktop/Start Menu shortcuts
            // always match their real running `.exe` (no duplicate icon in the middle RunningApps zone!).
            let resolved_lnk = self.resolve_lnk_cached(&pinned.path);

            let mut matched = by_app.remove(&key).unwrap_or_default();

            // Try exact AUMID match first (handles all Store / MSIX / WindowsApps seamlessly across updates!)
            if matched.is_empty() {
                if let Some(ref pa) = pinned_aumid {
                    let found_keys: Vec<String> = by_app
                        .iter()
                        .filter(|(_, wins)| {
                            wins.iter().any(|w| {
                                w.aumid
                                    .as_deref()
                                    .map(|wa| wa.eq_ignore_ascii_case(pa))
                                    .unwrap_or(false)
                            })
                        })
                        .map(|(k, _)| k.clone())
                        .collect();
                    for fk in found_keys {
                        if let Some(mut wins) = by_app.remove(&fk) {
                            matched.append(&mut wins);
                        }
                    }
                }
            }

            // Try exact full-path match against resolved `.lnk` target
            if matched.is_empty() {
                if let Some((ref target_exe, _)) = resolved_lnk {
                    let target_key = normalize_app_key(target_exe);
                    matched = by_app.remove(&target_key).unwrap_or_default();
                }
            }

            if matched.is_empty() {
                let candidate_stems = pinned_app_candidate_stems(pinned, resolved_lnk.as_ref());
                for cand in &candidate_stems {
                    let found_keys: Vec<String> = by_app
                        .keys()
                        .filter(|k| {
                            Path::new(k)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .map(|s| s.eq_ignore_ascii_case(cand))
                                .unwrap_or(false)
                        })
                        .cloned()
                        .collect();
                    if !found_keys.is_empty() {
                        for fk in found_keys {
                            if let Some(mut wins) = by_app.remove(&fk) {
                                matched.append(&mut wins);
                            }
                        }
                        break;
                    }
                }
            }

            // Final safe fallback for UWP / launcher-aliased apps whose display name matches exactly
            // (e.g. pinned `Google Chrome.lnk` or UWP app shortcut matching running `Google Chrome`).
            if matched.is_empty() {
                let pinned_name_norm = pinned.name.trim().to_ascii_lowercase();
                if pinned_name_norm.len() >= 3 {
                    let found_key = by_app
                        .iter()
                        .find(|(_, wins)| {
                            wins.first()
                                .map(|w| w.app_name.trim().to_ascii_lowercase() == pinned_name_norm)
                                .unwrap_or(false)
                        })
                        .map(|(k, _)| k.clone());
                    if let Some(fk) = found_key {
                        matched = by_app.remove(&fk).unwrap_or_default();
                    }
                }
            }

            if !matched.is_empty() {
                if let Some(b) = self.bounces.get_mut(&key) {
                    b.request_stop();
                }
            }

            slots.push(DockSlotItem::PinnedApp {
                pinned_index: idx,
                app: pinned.clone(),
                app_key: key,
                windows: matched,
            });
        }
        if insert_gap == Some(self.config.pinned_apps.len()) {
            slots.push(DockSlotItem::ExternalDragGap);
        }

        // 2. Middle Zone: Unpinned Running Applications
        if self.config.show_recent_apps && !by_app.is_empty() {
            let mut running_keys: Vec<String> = by_app.keys().cloned().collect();
            running_keys.sort();
            if !running_keys.is_empty() {
                slots.push(DockSlotItem::Separator {
                    is_resize_divider: false,
                });
                for key in running_keys {
                    if let Some(wins) = by_app.remove(&key) {
                        if let Some(first) = wins.first() {
                            let aumid = wins.iter().find_map(|w| w.aumid.clone());
                            slots.push(DockSlotItem::RunningApp {
                                app_key: key,
                                name: first.app_name.clone(),
                                exe_path: first.exe_path.clone(),
                                aumid,
                                windows: wins,
                            });
                        }
                    }
                }
            }
        }

        // 3. Main Resize Divider separating Apps from Right Zone
        slots.push(DockSlotItem::Separator {
            is_resize_divider: true,
        });

        // 3a. Minimized Windows (live DWM thumbnails + app badge)
        if self.config.show_minimized_windows {
            for w in &self.windows {
                if w.is_minimized {
                    slots.push(DockSlotItem::MinimizedWindow { window: w.clone() });
                }
            }
        }

        // 3b. Pinned Folder Stacks
        for (idx, folder) in self.config.pinned_folders.iter().enumerate() {
            slots.push(DockSlotItem::FolderStack {
                folder_index: idx,
                folder: folder.clone(),
            });
        }

        // 3b+. Optional Spotlight magnifying glass icon right on the Dock
        if self.config.show_spotlight_dock_icon {
            slots.push(DockSlotItem::Spotlight);
        }

        // 3c. Background System Tray Overflow button (`^` for NVIDIA, Garena, EVKey, IDM, FxSound, UniKey...)
        if self.config.show_system_tray {
            slots.push(DockSlotItem::SystemTray);
        }

        // 3d. Unified macOS Control Center / System Menu (moved from Top Bar right onto the Dock!)
        slots.push(DockSlotItem::ControlMenu);

        // 3d. Recycle Bin (Trash — always anchored at far right like macOS)
        slots.push(DockSlotItem::Trash {
            status: self.recycle_bin,
        });

        self.slots = slots;
    }

    /// Advances springs, bounce hops, poof clouds, and computes Muelle's exact zero-lag magnification layout.
    pub fn step_physics(&mut self, dt: f32, dock_center_main: f32, max_length_dips: f32) -> bool {
        let mut animating = false;

        // Pass direct cursor position with ZERO double-smoothing lag (exact Muelle feel!).
        // Hover entry/exit smoothness comes purely from the critically-damped `hover_blend` spring!
        let want_hover = if self.mouse_over_dock
            && self.internal_drag.as_ref().map_or(true, |d| !d.active)
            && self.resize_drag.is_none()
        {
            1.0
        } else {
            0.0
        };
        self.hover_blend.set_target(want_hover);
        let prev_hb = self.hover_blend.value;
        let hb = self.hover_blend.step(dt);
        if !self.hover_blend.is_settled() || (hb - prev_hb).abs() > 0.0001 {
            animating = true;
        }

        // Visibility slide spring (auto-hide)
        let target_vis = if self.is_dock_hidden_target { 0.0 } else { 1.0 };
        self.visibility_slide.set_target(target_vis);
        let prev_vis = self.visibility_slide.value;
        let vis = self.visibility_slide.step(dt);
        if !self.visibility_slide.is_settled() || (vis - prev_vis).abs() > 0.0001 {
            animating = true;
        }

        // Step active launch / attention bounces
        let mut bounce_offsets: HashMap<String, f32> = HashMap::new();
        let mut finished_keys = Vec::new();
        for (k, anim) in self.bounces.iter_mut() {
            let (off, done) = anim.step(dt);
            if done {
                finished_keys.push(k.clone());
            } else {
                bounce_offsets.insert(k.clone(), off);
                animating = true;
            }
        }
        for k in finished_keys {
            self.bounces.remove(&k);
        }

        // Step poof clouds
        self.poofs.retain_mut(|p| {
            let done = p.step(dt);
            if !done {
                animating = true;
            }
            !done
        });

        let specs: Vec<SlotSpec> = self
            .slots
            .iter()
            .map(|item| match item {
                DockSlotItem::Separator { .. } => SlotSpec::separator(),
                DockSlotItem::ExternalDragGap => SlotSpec::drag_gap(1.0),
                other => {
                    let bounce = other
                        .app_key()
                        .and_then(|k| bounce_offsets.get(k).copied())
                        .unwrap_or(0.0);
                    SlotSpec::icon(1.0, bounce)
                }
            })
            .collect();

        let mut layout = compute_dock_layout(
            &specs,
            self.mouse_local_main,
            self.hover_blend.value,
            self.config.icon_size,
            self.config.magnification,
            self.config.magnification_scale,
            self.config.magnification_radius,
            dock_center_main,
            max_length_dips,
        );

        // Apply subtle tactile press-down squash (0.91x) on clicked icon while preserving Muelle's
        // exact closed-form elastic-band positioning (zero jitter, zero overlap!).
        if let Some(pressed_idx) = self.pressed_slot {
            if let Some(slot) = layout.slots.get_mut(pressed_idx) {
                if slot.kind == crate::physics::magnification::SlotKind::Icon {
                    slot.visual_size *= 0.91;
                }
            }
        }

        self.hovered_slot = layout.hovered_index;
        self.layout = Some(layout);

        animating || self.mouse_over_dock || self.internal_drag.is_some() || self.external_drag.is_some()
    }

    pub fn effective_icon_size(&self, max_length_dips: f32) -> f32 {
        let specs: Vec<SlotSpec> = self
            .slots
            .iter()
            .filter_map(|item| match item {
                DockSlotItem::Separator { .. } => Some(SlotSpec::separator()),
                DockSlotItem::ExternalDragGap => None,
                _ => Some(SlotSpec::icon(1.0, 0.0)),
            })
            .collect();
        compute_effective_base_size(&specs, self.config.icon_size, max_length_dips)
    }

    pub fn should_auto_hide_check(&self) -> bool {
        self.config.auto_hide != AutoHideMode::Never
    }
}

pub fn resolve_dark_mode(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Auto => is_windows_dark_mode(),
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
    }
}

/// Extracts a normalized non-empty AUMID either from `pinned.aumid` or a `shell:AppsFolder\<AUMID>` path.
pub fn aumid_from_pinned(pinned: &PinnedApp) -> Option<String> {
    if let Some(ref id) = pinned.aumid {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let trimmed = pinned.path.trim().trim_matches('"');
    const PREFIX: &str = "shell:appsfolder\\";
    if trimmed.len() > PREFIX.len()
        && trimmed.is_char_boundary(PREFIX.len())
        && trimmed[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
    {
        let rest = trimmed[PREFIX.len()..].trim();
        if !rest.is_empty() {
            return Some(rest.to_string());
        }
    }
    None
}

/// Builds prioritized lowercase executable filenames associated with a `PinnedApp`
/// (handles Squirrel `--processStart`, `.lnk` targets, `ms-settings:`, and `wt.exe` <-> `windowsterminal.exe`).
pub fn pinned_app_candidate_stems(
    pinned: &PinnedApp,
    resolved_lnk: Option<&(String, Option<String>)>,
) -> Vec<String> {
    let mut stems: Vec<String> = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !stems.iter().any(|c| c.eq_ignore_ascii_case(&s)) {
            stems.push(s.to_ascii_lowercase());
        }
    };

    if let Some((_, Some(ref lnk_args))) = resolved_lnk {
        if let Some(ps_exe) = extract_process_start_exe(lnk_args) {
            push_unique(ps_exe);
        }
        let la = lnk_args.to_ascii_lowercase();
        if la.contains("launch-product=league_of_legends") {
            push_unique("leagueclientux.exe".into());
            push_unique("leagueclient.exe".into());
            push_unique("league of legends.exe".into());
        } else if la.contains("launch-product=valorant") {
            push_unique("valorant-win64-shipping.exe".into());
            push_unique("valorant.exe".into());
        }
    }
    if let Some(ref cfg_args) = pinned.args {
        if let Some(ps_exe) = extract_process_start_exe(cfg_args) {
            push_unique(ps_exe);
        }
        let ca = cfg_args.to_ascii_lowercase();
        if ca.contains("launch-product=league_of_legends") {
            push_unique("leagueclientux.exe".into());
            push_unique("leagueclient.exe".into());
            push_unique("league of legends.exe".into());
        } else if ca.contains("launch-product=valorant") {
            push_unique("valorant-win64-shipping.exe".into());
            push_unique("valorant.exe".into());
        }
    }
    if let Some((product, _)) = infer_riot_launch_product_with_name(&pinned.name, &pinned.path) {
        if product == "league_of_legends" {
            push_unique("leagueclientux.exe".into());
            push_unique("leagueclient.exe".into());
            push_unique("league of legends.exe".into());
        } else if product == "valorant" {
            push_unique("valorant-win64-shipping.exe".into());
            push_unique("valorant.exe".into());
        }
    }
    if let Some((ref target_exe, _)) = resolved_lnk {
        if let Some(target_fname) = Path::new(target_exe)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
        {
            if target_fname != "update.exe" {
                push_unique(target_fname);
            }
        }
    }

    let key = normalize_app_key(&pinned.path);
    if key.starts_with("ms-settings:") {
        push_unique("systemsettings.exe".into());
    }
    if let Some(fname) = Path::new(&pinned.path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        if fname == "wt.exe" {
            push_unique("windowsterminal.exe".into());
        } else if fname == "windowsterminal.exe" {
            push_unique("wt.exe".into());
        }
        if let Some(lnk_stem) = fname.strip_suffix(".lnk") {
            push_unique(format!("{}.exe", lnk_stem));
        } else if let Some(url_stem) = fname.strip_suffix(".url") {
            push_unique(format!("{}.exe", url_stem));
            if let Some((_, Some((icon_file, _)))) = parse_url_shortcut_info(&pinned.path) {
                if let Some(ic_fname) = Path::new(&icon_file)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                {
                    if ic_fname.ends_with(".exe") {
                        push_unique(ic_fname);
                    }
                }
            }
        } else if fname != "update.exe" && !key.starts_with("shell:appsfolder\\") {
            push_unique(fname);
        }
    }

    stems
}

/// Constructs a clean, durable `PinnedApp` from a live running application.
/// Resolves Windows Settings -> `ms-settings:`, Windows Terminal -> stable `%LOCALAPPDATA%\Microsoft\WindowsApps\wt.exe`
/// (when available), and preserves `aumid` so packaged WindowsApps/Store apps always relaunch cleanly even after updates.
pub fn build_pinned_app_from_running(
    name: &str,
    exe_path: &str,
    aumid: Option<String>,
) -> PinnedApp {
    let clean_aumid = aumid
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let trimmed_path = exe_path.trim().trim_matches('"');
    let fname = Path::new(trimmed_path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if let Some((_, riot_name)) = infer_riot_launch_product_with_name(name, trimmed_path) {
        if let Some((riot_target, riot_args)) =
            resolve_riot_client_launch_with_name(name, trimmed_path, None)
        {
            return PinnedApp {
                name: riot_name.into(),
                path: riot_target,
                args: riot_args,
                aumid: None,
            };
        }
    }

    if fname == "systemsettings.exe" || trimmed_path.eq_ignore_ascii_case("ms-settings:") {
        return PinnedApp {
            name: "Settings".into(),
            path: "ms-settings:".into(),
            args: None,
            aumid: clean_aumid,
        };
    }

    if fname == "windowsterminal.exe" || fname == "wt.exe" {
        let stable_path = std::env::var("LOCALAPPDATA")
            .ok()
            .map(|local| Path::new(&local).join(r"Microsoft\WindowsApps\wt.exe"))
            .filter(|p| p.exists())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| trimmed_path.to_string());
        let clean_name = if name.trim().is_empty() {
            "Windows Terminal".into()
        } else {
            name.trim().to_string()
        };
        return PinnedApp {
            name: clean_name,
            path: stable_path,
            args: None,
            aumid: clean_aumid,
        };
    }

    let final_path = if trimmed_path.is_empty() {
        if let Some(ref id) = clean_aumid {
            format!("shell:AppsFolder\\{}", id)
        } else {
            String::new()
        }
    } else if let Some(canonical_shortcut) =
        find_canonical_shortcut_for_running_app(name, trimmed_path)
    {
        // Universal Windows-native shortcut pinning: preserves launcher arguments, Start-in,
        // UAC flags, and Steam/Epic/Battle.net/EA/Ubisoft/Riot `.lnk`/`.url` protocols!
        canonical_shortcut
    } else {
        trimmed_path.to_string()
    };

    let clean_name = if name.trim().is_empty() {
        friendly_app_name(&final_path, "App")
    } else {
        name.trim().to_string()
    };

    PinnedApp {
        name: clean_name,
        path: final_path,
        args: None,
        aumid: clean_aumid,
    }
}
