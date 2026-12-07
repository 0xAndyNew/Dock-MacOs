use macdock::config::DockPosition;
use macdock::physics::animations::{BounceAnimation, PoofEffect};
use macdock::physics::magnification::{compute_dock_layout, SlotSpec};
use macdock::physics::spring::Spring;
use macdock::platform::monitors::MonitorInfo;
use macdock::platform::window_tracker::{any_window_overlaps_or_fullscreen, TrackedWindow};
use macdock::platform::RectI;

#[test]
fn magnification_is_symmetric_and_peaks_under_cursor() {
    let specs: Vec<SlotSpec> = (0..9).map(|_| SlotSpec::icon(1.0, 0.0)).collect();
    let center = 960.0;
    let layout = compute_dock_layout(&specs, Some(center), 1.0, 52.0, true, 1.75, 2.6, center, 1920.0);

    assert_eq!(layout.slots.len(), 9);
    assert_eq!(layout.hovered_index, Some(4));

    // Middle icon (index 4) reaches maximum scale
    let peak = layout.slots[4].scale;
    assert!((peak - 1.75).abs() < 0.02, "peak scale was {}", peak);

    // Symmetry around center icon
    for offset in 1..=4 {
        let left = layout.slots[4 - offset].scale;
        let right = layout.slots[4 + offset].scale;
        assert!(
            (left - right).abs() < 1e-4,
            "asymmetry at offset {}: left={} right={}",
            offset,
            left,
            right
        );
        // Strictly decreasing away from mouse
        assert!(left <= layout.slots[4 - offset + 1].scale + 1e-4);
    }

    // Magnified icon grows taller strictly upward from the shared baseline with zero neighbor overlap
    assert!(layout.slots[4].visual_size > layout.slots[0].visual_size);
    for pair in layout.slots.windows(2) {
        let right_edge = pair[0].center_main + pair[0].visual_size * 0.5;
        let left_edge = pair[1].center_main - pair[1].visual_size * 0.5;
        assert!(right_edge <= left_edge + 1e-3, "icons overlapped: {} > {}", right_edge, left_edge);
    }
}

#[test]
fn magnification_blends_smoothly_and_respects_screen_width() {
    // Crowded Dock with 30 icons must auto-shrink so it never overflows 1280px screen
    let specs: Vec<SlotSpec> = (0..30).map(|_| SlotSpec::icon(1.0, 0.0)).collect();
    let layout = compute_dock_layout(&specs, Some(640.0), 1.0, 64.0, true, 1.8, 2.6, 640.0, 1280.0);

    assert!(
        layout.pill_length <= 1280.0,
        "Dock overflowed screen: pill_length={}",
        layout.pill_length
    );
    assert!(layout.effective_base_size < 64.0);

    // Zero hover_blend must produce uniform 1.0 scales
    let rest = compute_dock_layout(&specs, Some(640.0), 0.0, 52.0, true, 1.8, 2.6, 640.0, 1920.0);
    for slot in &rest.slots {
        assert!((slot.scale - 1.0).abs() < 1e-5);
    }
}

#[test]
fn spring_converges_cleanly_at_60hz_120hz_and_240hz() {
    for fps in [60.0_f32, 120.0, 240.0] {
        let mut s = Spring::macos_hover(0.0);
        s.set_target(1.0);
        let dt = 1.0 / fps;
        for _ in 0..(fps as usize * 2) {
            let v = s.step(dt);
            assert!(v.is_finite());
        }
        assert!(
            (s.value - 1.0).abs() < 0.002,
            "spring failed to settle at {}Hz: value={}",
            fps,
            s.value
        );
    }
}

#[test]
fn bounce_and_poof_animations_finish_cleanly() {
    let mut bounce = BounceAnimation::launching(52.0);
    let mut max_lift = 0.0_f32;
    let mut finished = false;
    for i in 0..400 {
        if i == 90 {
            bounce.request_stop();
        }
        let (lift, done) = bounce.step(1.0 / 120.0);
        max_lift = max_lift.max(lift);
        if done {
            finished = true;
            break;
        }
    }
    assert!(max_lift > 15.0, "bounce lift too small: {}", max_lift);
    assert!(finished, "bounce should stop cleanly after request_stop");

    let mut poof = PoofEffect::new(500.0, 900.0);
    assert_eq!(poof.puffs().len(), 8);
    let mut poof_done = false;
    for _ in 0..100 {
        if poof.step(1.0 / 120.0) {
            poof_done = true;
            break;
        }
    }
    assert!(poof_done);
}

#[test]
fn multi_monitor_negative_coordinates_and_intelligent_autohide() {
    // Mirrors exact dual-monitor layout with negative vertical offset (DISPLAY5 at 1920, -43)
    let mon2 = MonitorInfo {
        handle: 2,
        device_name: r"\\.\DISPLAY5".into(),
        is_primary: false,
        bounds: RectI::new(1920, -43, 3840, 1037),
        work_area: RectI::new(1920, -43, 3840, 989),
        dpi: 96,
    };

    assert!(mon2.is_cursor_at_edge(2500, 1036, DockPosition::Bottom, 3));
    assert!(!mon2.is_cursor_at_edge(2500, 500, DockPosition::Bottom, 3));
    assert!(!mon2.is_cursor_at_edge(500, 1036, DockPosition::Bottom, 3));

    let dock_rect = RectI::new(2400, 960, 3360, 1037);
    let non_overlapping = TrackedWindow {
        hwnd: 1,
        pid: 100,
        title: "Editor".into(),
        exe_path: "code.exe".into(),
        app_key: "code.exe".into(),
        app_name: "VS Code".into(),
        aumid: None,
        is_minimized: false,
        is_foreground: true,
        rect: RectI::new(2000, 0, 3200, 900),
    };
    assert!(!any_window_overlaps_or_fullscreen(&[non_overlapping], dock_rect, mon2.bounds));

    let overlapping = TrackedWindow {
        hwnd: 2,
        pid: 101,
        title: "Browser".into(),
        exe_path: "chrome.exe".into(),
        app_key: "chrome.exe".into(),
        app_name: "Chrome".into(),
        aumid: None,
        is_minimized: false,
        is_foreground: true,
        rect: RectI::new(1920, -15, 3840, 1037),
    };
    assert!(any_window_overlaps_or_fullscreen(&[overlapping], dock_rect, mon2.bounds));
}

#[test]
fn fullscreen_game_classifier_distinguishes_games_from_maximized_apps() {
    use macdock::platform::window_tracker::is_borderless_fullscreen_window;

    let mon = RectI::new(0, 0, 1920, 1080);
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_POPUP: u32 = 0x8000_0000;

    // 1. Normal maximized Chrome/VS Code covering full monitor (when Windows Taskbar is hidden) -> NOT a game!
    assert!(!is_borderless_fullscreen_window(
        mon,
        mon,
        WS_CAPTION | WS_THICKFRAME,
        true,
        false,
    ));

    // 1b. Maximized frameless Electron/Chromium window (WS_POPUP | WS_THICKFRAME, is_zoomed=true) -> NOT a game!
    assert!(!is_borderless_fullscreen_window(
        mon,
        mon,
        WS_POPUP | WS_THICKFRAME,
        true,
        false,
    ));

    // 2. Borderless fullscreen game (e.g. League of Legends / Valorant with WS_POPUP, no caption) -> TRUE!
    assert!(is_borderless_fullscreen_window(mon, mon, WS_POPUP, false, false));

    // 3. Fullscreen app reporting QUNS_BUSY without being standard maximized -> TRUE!
    assert!(is_borderless_fullscreen_window(
        mon,
        mon,
        WS_CAPTION | WS_THICKFRAME,
        false,
        true,
    ));

    // 4. Windowed game (smaller than monitor) -> FALSE!
    let windowed = RectI::new(160, 90, 1760, 990);
    assert!(!is_borderless_fullscreen_window(windowed, mon, WS_POPUP, false, true));
}

#[test]
fn desktop_only_pin_checks_windows_strictly_on_dock_monitor() {
    use macdock::platform::window_tracker::any_visible_window_on_monitor;

    let mon1 = RectI::new(0, 0, 1920, 1080);
    let mon2 = RectI::new(1920, -43, 3840, 1037);

    // App open on Monitor 2 should keep Dock pinned on Monitor 1's clean Desktop!
    let app_on_mon2 = TrackedWindow {
        hwnd: 10,
        pid: 200,
        title: "Chrome".into(),
        exe_path: "chrome.exe".into(),
        app_key: "chrome.exe".into(),
        app_name: "Chrome".into(),
        aumid: None,
        is_minimized: false,
        is_foreground: true,
        rect: RectI::new(2000, 40, 3600, 900),
    };
    assert!(!any_visible_window_on_monitor(&[app_on_mon2.clone()], mon1));
    assert!(any_visible_window_on_monitor(&[app_on_mon2], mon2));

    // Even a small non-overlapping app on Monitor 1 hides the Dock in DesktopOnly mode!
    let small_on_mon1 = TrackedWindow {
        hwnd: 11,
        pid: 201,
        title: "Notepad".into(),
        exe_path: "notepad.exe".into(),
        app_key: "notepad.exe".into(),
        app_name: "Notepad".into(),
        aumid: None,
        is_minimized: false,
        is_foreground: true,
        rect: RectI::new(300, 200, 900, 600),
    };
    assert!(any_visible_window_on_monitor(&[small_on_mon1], mon1));

    // Minimized window on Monitor 1 leaves Desktop clean -> Dock stays pinned!
    let min_on_mon1 = TrackedWindow {
        hwnd: 12,
        pid: 202,
        title: "KeePass".into(),
        exe_path: "keepass.exe".into(),
        app_key: "keepass.exe".into(),
        app_name: "KeePass".into(),
        aumid: None,
        is_minimized: true,
        is_foreground: false,
        rect: RectI::new(300, 200, 900, 600),
    };
    assert!(!any_visible_window_on_monitor(&[min_on_mon1], mon1));
}
