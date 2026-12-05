//! Exact Muelle GPU-accelerated macOS Genie minimize & restore engine
//! (ported verbatim from `D:\Muelle\apps\dock\src\flight.rs` & `muelle-core/src/genie.rs`):
//!
//! - Runs 100% on Windows DWM's native GPU Composition thread at display VSync (60/120/144/240Hz):
//!   ZERO per-frame Direct2D redraws on the UI thread!
//! - Captures the window at FULL native resolution on a background worker thread while a live
//!   `DwmRegisterThumbnail` stand-in keeps the window seamlessly in place (zero flash, zero UI stall!).
//! - Cuts the full-res GPU `CompositionDrawingSurface` into ultra-fine **3-pixel** `SpriteVisual`
//!   strips (up to 400 strips — ZERO jaggedness / răng cưa!).
//! - Drives every strip with GPU `ExpressionAnimation`s (`Offset` & `Scale`) reading two shared
//!   `CompositionPropertySet` scalars (`bend` & `shift`) animated via 30-keyframe `ScalarKeyFrameAnimation`s.
//! - Placed strictly BEHIND `visual_hwnd` so windows pour seamlessly into & out of the glass Dock!
//! - On restore, plays backwards from the 2×2-averaged snapshot, restores the real window right as
//!   the strips reach full size, and holds for 120ms (`SETTLE`) so DWM composites underneath with 0 flash.

use crate::config::DockPosition;
use crate::platform::dwm_thumbnail::capture_screen_rect_full;
use crate::platform::icon_extractor::IconImage;
use crate::platform::window_tracker::focus_window;
use crate::platform::{to_wide, RectI};
use crate::render::GpuContext;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{h, Interface, HSTRING, PCWSTR};
use windows::Foundation::Numerics::{Matrix3x2, Matrix4x4, Vector2};
use windows::Foundation::{Size, TimeSpan};
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, CompositionPropertySet,
    CompositionStretch, Compositor, ContainerVisual, SpriteVisual,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Dwm::{
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, HWND_TOPMOST,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

/// Exact Muelle `flight.rs` constants: 3px physical rows per strip (up to 400 strips = zero jaggedness!).
const STRIP_ROWS: u32 = 3;
const MAX_STRIPS: u32 = 400;
const KEYFRAMES: u32 = 30;
const OVERLAP_ROWS: f32 = 1.0;
const HANDOVER_FRAMES: u32 = 2;
const SETTLE: Duration = Duration::from_millis(120);
const CAPTURE_TIMEOUT: Duration = Duration::from_millis(750);
const FLIGHT_TIMEOUT: Duration = Duration::from_secs(2);

static CAPTURE_BUSY: AtomicBool = AtomicBool::new(false);

struct CapturePermit;
impl CapturePermit {
    fn acquire() -> Option<Self> {
        CAPTURE_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}
impl Drop for CapturePermit {
    fn drop(&mut self) {
        CAPTURE_BUSY.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Edges {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Genie {
    window: Edges,
    slot: Edges,
}

impl Genie {
    const BEND_END: f32 = 0.5;
    const SLIDE_START: f32 = 0.15;

    #[inline]
    fn bend(t: f32) -> f32 {
        smoothstep(t / Self::BEND_END)
    }

    #[inline]
    fn slide(t: f32) -> f32 {
        let x = ((t - Self::SLIDE_START) / (1.0 - Self::SLIDE_START)).clamp(0.0, 1.0);
        x * x
    }
}

#[inline]
fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Saved half-resolution snapshot of a minimized window (for instant silky restore out of the Dock!).
pub struct GenieSnapshot {
    image: IconImage,
    window: RECT,
    window_monitor: RECT,
    edge: DockPosition,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    edge: DockPosition,
    width: f32,
    height: f32,
}

impl Turn {
    fn new(edge: DockPosition, screen: RECT) -> Self {
        Self {
            edge,
            width: (screen.right - screen.left) as f32,
            height: (screen.bottom - screen.top) as f32,
        }
    }

    fn size(self) -> (f32, f32) {
        match self.edge {
            DockPosition::Bottom => (self.width, self.height),
            DockPosition::Left | DockPosition::Right => (self.height, self.width),
        }
    }

    fn edges(self, local: Edges) -> Edges {
        match self.edge {
            DockPosition::Bottom => local,
            DockPosition::Left => Edges {
                left: local.top,
                right: local.bottom,
                top: self.width - local.right,
                bottom: self.width - local.left,
            },
            DockPosition::Right => Edges {
                left: self.height - local.bottom,
                right: self.height - local.top,
                top: local.left,
                bottom: local.right,
            },
        }
    }

    fn matrix(self) -> Option<Matrix4x4> {
        let (m11, m12, m21, m22, m41, m42) = match self.edge {
            DockPosition::Bottom => return None,
            DockPosition::Left => (0.0, 1.0, -1.0, 0.0, self.width, 0.0),
            DockPosition::Right => (0.0, -1.0, 1.0, 0.0, 0.0, self.height),
        };
        Some(Matrix4x4 {
            M11: m11,
            M12: m12,
            M21: m21,
            M22: m22,
            M33: 1.0,
            M41: m41,
            M42: m42,
            M44: 1.0,
            ..Default::default()
        })
    }

    fn apply(self, root: &ContainerVisual) -> windows::core::Result<()> {
        if let Some(matrix) = self.matrix() {
            let (width, height) = self.size();
            root.SetRelativeSizeAdjustment(Vector2 { X: 0.0, Y: 0.0 })?;
            root.SetSize(Vector2 {
                X: width,
                Y: height,
            })?;
            root.SetTransformMatrix(matrix)?;
        }
        Ok(())
    }

    fn image(self, image: IconImage) -> IconImage {
        if self.edge == DockPosition::Bottom {
            return image;
        }
        let (w, h) = (image.width as usize, image.height as usize);
        let mut bgra = vec![0u8; w * h * 4];
        for fy in 0..w {
            for fx in 0..h {
                let (x, y) = match self.edge {
                    DockPosition::Left => (w - 1 - fy, fx),
                    _ => (fy, h - 1 - fx),
                };
                let from = (y * w + x) * 4;
                let to = (fy * h + fx) * 4;
                bgra[to..to + 4].copy_from_slice(&image.premul_bgra[from..from + 4]);
            }
        }
        IconImage {
            width: image.height,
            height: image.width,
            premul_bgra: bgra,
        }
    }
}

struct Piece {
    visual: SpriteVisual,
    top: f32,
    rows: f32,
}

struct Captured {
    image: IconImage,
    restore: IconImage,
}

enum Phase {
    Standing {
        thumbnail: isize,
        shot: Receiver<Option<Captured>>,
        started: Instant,
    },
    Flying {
        start: Instant,
        _drive: CompositionPropertySet,
        stand_in: Option<(isize, u32)>,
    },
    Settling {
        until: Instant,
    },
}

struct ActiveFlight {
    hwnd: isize,
    created_at: Instant,
    seconds: f32,
    overlay: HWND,
    stand: Option<HWND>,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    turn: Turn,
    source: RECT,
    window_monitor: RECT,
    genie: Genie,
    phase: Phase,
    restoring: bool,
    restore_pending: bool,
    captured: Option<(IconImage, RECT)>,
}

impl Drop for ActiveFlight {
    fn drop(&mut self) {
        unsafe {
            if let Phase::Standing { thumbnail, .. }
            | Phase::Flying {
                stand_in: Some((thumbnail, _)),
                ..
            } = &self.phase
            {
                let _ = DwmUnregisterThumbnail(*thumbnail);
            }
            if let Some(stand) = self.stand {
                let _ = DestroyWindow(stand);
            }
            let _ = DestroyWindow(self.overlay);
        }
    }
}

/// GPU Composition Genie engine (identical to `D:\Muelle\apps\dock\src\flight.rs`).
pub struct WindowZoomAnimator {
    compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    active: Option<ActiveFlight>,
    /// Saved half-resolution snapshots per minimized HWND for silky restore flights!
    snapshots: HashMap<isize, GenieSnapshot>,
    /// Set whenever a restore flight hands off to `focus_window` so the Dock immediately syncs state.
    just_restored: bool,
}

impl WindowZoomAnimator {
    pub fn new(gpu: Rc<GpuContext>) -> windows::core::Result<Self> {
        let compositor = Compositor::new()?;
        let graphics = unsafe {
            compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(&gpu.d2d_device)?
        };
        Ok(Self {
            compositor,
            graphics,
            active: None,
            snapshots: HashMap::new(),
            just_restored: false,
        })
    }

    pub fn take_just_restored(&mut self) -> bool {
        std::mem::replace(&mut self.just_restored, false)
    }

    pub fn is_animating(&self) -> bool {
        self.active.is_some()
    }

    pub fn has_snapshot(&self, hwnd: isize) -> bool {
        self.snapshots.contains_key(&hwnd)
    }

    pub fn retain_snapshots(&mut self, valid_hwnds: &[isize]) {
        self.snapshots.retain(|h, _| valid_hwnds.contains(h));
    }

    /// Starts Muelle's exact minimize Genie flight (works seamlessly across single AND multi-monitor!):
    /// 1. Shows a live `DwmRegisterThumbnail` stand-in right where the window is (0 flash!).
    /// 2. Spawns a worker thread to capture the FULL-RES window pixels cleanly without blocking UI.
    /// 3. Cuts into 3px GPU strips (up to 400) driven by DWM compositor `ExpressionAnimation`s.
    #[allow(clippy::too_many_arguments)]
    pub fn start_minimize(
        &mut self,
        hwnd: isize,
        whole_rect: RectI,
        visible_rect: RectI,
        dock_screen_x: i32,
        dock_screen_y: i32,
        dock_icon_size_px: i32,
        window_monitor_bounds: RectI,
        dock_monitor_bounds: RectI,
        edge: DockPosition,
        behind_hwnd: Option<HWND>,
        seconds: f32,
    ) -> bool {
        self.flush_pending();

        let seconds = seconds.clamp(0.15, 0.80);
        let win_mon = rect_from_i(window_monitor_bounds);
        let dock_mon = rect_from_i(dock_monitor_bounds);
        let from = rect_from_i(whole_rect);
        let frame = rect_from_i(visible_rect);
        // Clip strictly to the window's OWN monitor (fixes Monitor 2 / negative Y offsets!)
        let visible = intersect(frame, win_mon);
        if is_empty(visible) {
            return false;
        }
        let Some(capture_permit) = CapturePermit::acquire() else {
            return false;
        };

        let half = (dock_icon_size_px / 2).max(16);
        let dock_slot = RECT {
            left: dock_screen_x - half,
            top: dock_screen_y - half,
            right: dock_screen_x + half,
            bottom: dock_screen_y + half,
        };
        let (screen, turn, genie) =
            resolve_multi_monitor_flight(win_mon, dock_mon, visible, dock_slot, edge, half);

        let Some(stand) = create_flight_window(screen) else {
            return false;
        };
        let Some((overlay, target, root)) = self.create_overlay(screen) else {
            unsafe {
                let _ = DestroyWindow(stand);
            }
            return false;
        };
        if turn.apply(&root).is_err() {
            unsafe {
                let _ = DestroyWindow(stand);
                let _ = DestroyWindow(overlay);
            }
            return false;
        }
        let _ = self.clip_at_slot(&root, &genie, turn);

        // Live DWM stand-in underneath the strip overlay, stacked strictly BEHIND the Dock!
        let thumbnail = unsafe {
            let Ok(thumbnail) = DwmRegisterThumbnail(stand, HWND(hwnd as *mut _)) else {
                let _ = DestroyWindow(stand);
                let _ = DestroyWindow(overlay);
                return false;
            };
            let properties = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: from.left - screen.left,
                    top: from.top - screen.top,
                    right: from.right - screen.left,
                    bottom: from.bottom - screen.top,
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            let _ = DwmUpdateThumbnailProperties(thumbnail, &properties);

            let z_after = behind_hwnd.unwrap_or(HWND_TOPMOST);
            let _ = SetWindowPos(
                overlay,
                z_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetWindowPos(
                stand,
                overlay,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            thumbnail
        };

        // Background capture thread: wait 1 frame for DWM to composite the live stand-in thumbnail
        // on the target monitor (primary OR secondary!), then copy FULL native resolution off UI thread!
        let visible_i = RectI::from(visible);
        let (sender, shot) = channel();
        let spawn = thread::Builder::new()
            .name("macdock-genie-capture".into())
            .spawn(move || {
                let _permit = capture_permit;
                thread::sleep(Duration::from_millis(16));
                let captured = capture_screen_rect_full(visible_i).map(|img| {
                    let turned = turn.image(img);
                    Captured {
                        restore: halved(&turned),
                        image: turned,
                    }
                });
                let _ = sender.send(captured);
            });
        if spawn.is_err() {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumbnail);
                let _ = DestroyWindow(stand);
                let _ = DestroyWindow(overlay);
            }
            return false;
        }

        self.active = Some(ActiveFlight {
            hwnd,
            created_at: Instant::now(),
            seconds,
            overlay,
            stand: Some(stand),
            _target: target,
            root,
            turn,
            source: visible,
            window_monitor: win_mon,
            genie,
            phase: Phase::Standing {
                thumbnail,
                shot,
                started: Instant::now(),
            },
            restoring: false,
            restore_pending: false,
            captured: None,
        });
        true
    }

    /// Starts Muelle's exact restore Genie flight (reverse 3px GPU strips out of the Dock slot,
    /// seamlessly flying across monitors back to the window's original monitor & position!).
    #[allow(clippy::too_many_arguments)]
    pub fn start_restore(
        &mut self,
        hwnd: isize,
        dock_screen_x: i32,
        dock_screen_y: i32,
        dock_icon_size_px: i32,
        dock_monitor_bounds: RectI,
        edge: DockPosition,
        behind_hwnd: Option<HWND>,
        seconds: f32,
    ) -> bool {
        self.flush_pending();

        let seconds = seconds.clamp(0.15, 0.80);
        let Some(snapshot) = self.snapshots.get(&hwnd) else {
            return false;
        };
        let win_mon = snapshot.window_monitor;
        let dock_mon = rect_from_i(dock_monitor_bounds);
        let source = intersect(snapshot.window, win_mon);
        if is_empty(source) || snapshot.edge != edge {
            return false;
        }

        let half = (dock_icon_size_px / 2).max(16);
        let dock_slot = RECT {
            left: dock_screen_x - half,
            top: dock_screen_y - half,
            right: dock_screen_x + half,
            bottom: dock_screen_y + half,
        };
        let (screen, turn, genie) =
            resolve_multi_monitor_flight(win_mon, dock_mon, source, dock_slot, edge, half);

        let Some((overlay, target, root)) = self.create_overlay(screen) else {
            return false;
        };

        let height = (genie.window.bottom - genie.window.top).max(1.0) as u32;
        let image = &snapshot.image;
        let size = (image.width as f32, image.height as f32);

        let drive = turn
            .apply(&root)
            .and_then(|()| self.clip_at_slot(&root, &genie, turn))
            .and_then(|()| self.cut(&root, image, height))
            .and_then(|pieces| self.bind(&genie, &pieces, size, true))
            .and_then(|drive| self.launch(&genie, &drive, true, seconds).map(|()| drive));

        let Ok(drive) = drive else {
            unsafe {
                let _ = DestroyWindow(overlay);
            }
            return false;
        };

        let z_after = behind_hwnd.unwrap_or(HWND_TOPMOST);
        unsafe {
            let _ = SetWindowPos(
                overlay,
                z_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }

        self.active = Some(ActiveFlight {
            hwnd,
            created_at: Instant::now(),
            seconds,
            overlay,
            stand: None,
            _target: target,
            root,
            turn,
            source,
            window_monitor: win_mon,
            genie,
            phase: Phase::Flying {
                start: Instant::now(),
                _drive: drive,
                stand_in: None,
            },
            restoring: true,
            restore_pending: true,
            captured: None,
        });
        true
    }

    /// Advances the active flight state machine (the GPU compositor itself animates every strip
    /// at display VSync — this only handles background capture completion, stand-in handover,
    /// and restore settle!). Returns `true` while a flight is active.
    pub fn step_and_render(&mut self) -> bool {
        let now = Instant::now();
        let Some(mut flight) = self.active.take() else {
            return false;
        };

        let elapsed = now.saturating_duration_since(flight.created_at);
        if elapsed >= FLIGHT_TIMEOUT
            || (matches!(flight.phase, Phase::Standing { .. }) && elapsed >= CAPTURE_TIMEOUT)
        {
            if flight.restore_pending {
                flight.restore_pending = false;
                focus_window(flight.hwnd);
                self.just_restored = true;
            }
            return false;
        }

        let keep_alive = match &mut flight.phase {
            Phase::Standing {
                thumbnail,
                shot,
                started,
            } => {
                if now.saturating_duration_since(*started) >= CAPTURE_TIMEOUT {
                    false
                } else {
                    match shot.try_recv() {
                        Ok(Some(captured)) => {
                            let thumb = *thumbnail;
                            let Captured { image, restore } = captured;
                            let window_rect = flight.source;
                            let size = (image.width as f32, image.height as f32);
                            let res = self
                                .cut(&flight.root, &image, image.height)
                                .and_then(|pieces| self.bind(&flight.genie, &pieces, size, false))
                                .and_then(|drive| {
                                    self.launch(&flight.genie, &drive, false, flight.seconds)
                                        .map(|()| drive)
                                });
                            match res {
                                Ok(drive) => {
                                    flight.captured = Some((restore, window_rect));
                                    flight.phase = Phase::Flying {
                                        start: Instant::now(),
                                        _drive: drive,
                                        stand_in: Some((thumb, 0)),
                                    };
                                    true
                                }
                                Err(_) => false,
                            }
                        }
                        Err(TryRecvError::Empty) => true,
                        Ok(None) | Err(TryRecvError::Disconnected) => false,
                    }
                }
            }
            Phase::Flying {
                start, stand_in, ..
            } => {
                if let Some((thumb, frames)) = stand_in {
                    *frames += 1;
                    if *frames > HANDOVER_FRAMES {
                        unsafe {
                            let _ = DwmUnregisterThumbnail(*thumb);
                        }
                        *stand_in = None;
                    }
                }
                let t = now.saturating_duration_since(*start).as_secs_f32() / flight.seconds;
                if t < 1.0 {
                    true
                } else if !flight.restoring {
                    false
                } else {
                    // Genie reached full size! Reveal real window cleanly underneath now.
                    if flight.restore_pending {
                        flight.restore_pending = false;
                        focus_window(flight.hwnd);
                        self.just_restored = true;
                    }
                    flight.phase = Phase::Settling {
                        until: now + SETTLE,
                    };
                    true
                }
            }
            Phase::Settling { until } => now < *until,
        };

        if keep_alive {
            self.active = Some(flight);
            true
        } else {
            // Save crisp snapshot for future restore Genie flights!
            if let Some((image, window)) = flight.captured.take() {
                self.snapshots.insert(
                    flight.hwnd,
                    GenieSnapshot {
                        image,
                        window,
                        window_monitor: flight.window_monitor,
                        edge: flight.turn.edge,
                    },
                );
            }
            if flight.restore_pending {
                flight.restore_pending = false;
                focus_window(flight.hwnd);
                self.just_restored = true;
            }
            false
        }
    }

    pub fn flush_pending(&mut self) {
        if let Some(mut flight) = self.active.take() {
            if let Some((image, window)) = flight.captured.take() {
                self.snapshots.insert(
                    flight.hwnd,
                    GenieSnapshot {
                        image,
                        window,
                        window_monitor: flight.window_monitor,
                        edge: flight.turn.edge,
                    },
                );
            }
            if flight.restore_pending {
                flight.restore_pending = false;
                focus_window(flight.hwnd);
                self.just_restored = true;
            }
        }
    }

    // === Exact Muelle Windows.UI.Composition GPU Strip Builder & Expression Engine ===

    fn create_overlay(&self, screen: RECT) -> Option<(HWND, DesktopWindowTarget, ContainerVisual)> {
        let overlay = create_flight_window(screen)?;
        unsafe {
            let tree = || -> windows::core::Result<(DesktopWindowTarget, ContainerVisual)> {
                let target = self
                    .compositor
                    .cast::<ICompositorDesktopInterop>()?
                    .CreateDesktopWindowTarget(overlay, true)?;
                let root = self.compositor.CreateContainerVisual()?;
                root.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
                target.SetRoot(&root)?;
                Ok((target, root))
            };
            match tree() {
                Ok((target, root)) => Some((overlay, target, root)),
                Err(_) => {
                    let _ = DestroyWindow(overlay);
                    None
                }
            }
        }
    }

    fn upload_image_surface(
        &self,
        image: &IconImage,
    ) -> windows::core::Result<CompositionDrawingSurface> {
        let surface = self.graphics.CreateDrawingSurface(
            Size {
                Width: image.width as f32,
                Height: image.height as f32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        unsafe {
            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                ..Default::default()
            };
            let bmp = dc.CreateBitmap(
                D2D_SIZE_U {
                    width: image.width,
                    height: image.height,
                },
                Some(image.premul_bgra.as_ptr() as *const _),
                image.width * 4,
                &props,
            )?;
            dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            let dst = D2D_RECT_F {
                left: offset.x as f32,
                top: offset.y as f32,
                right: offset.x as f32 + image.width as f32,
                bottom: offset.y as f32 + image.height as f32,
            };
            dc.DrawBitmap(
                &bmp,
                Some(&dst),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            interop.EndDraw()?;
        }
        Ok(surface)
    }

    /// Cuts `image` into 3-pixel strips (up to 400 `SpriteVisual`s sharing 1 GPU surface).
    fn cut(
        &self,
        root: &ContainerVisual,
        image: &IconImage,
        window_height: u32,
    ) -> windows::core::Result<Vec<Piece>> {
        let surface = self.upload_image_surface(image)?;
        let count = (window_height / STRIP_ROWS).clamp(1, MAX_STRIPS);
        let exact = image.height == window_height;
        let row = |index: u32| {
            let r = index as f32 * image.height as f32 / count as f32;
            if exact {
                r.floor()
            } else {
                r
            }
        };
        let children = root.Children()?;
        (0..count)
            .map(|index| {
                let (top, rows) = (row(index), row(index + 1) - row(index));
                let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface)?;
                brush.SetStretch(CompositionStretch::None)?;
                brush.SetHorizontalAlignmentRatio(0.0)?;
                brush.SetVerticalAlignmentRatio(0.0)?;
                brush.SetTransformMatrix(Matrix3x2 {
                    M11: 1.0,
                    M12: 0.0,
                    M21: 0.0,
                    M22: 1.0,
                    M31: 0.0,
                    M32: -top,
                })?;

                let visual = self.compositor.CreateSpriteVisual()?;
                visual.SetSize(Vector2 {
                    X: image.width as f32,
                    Y: rows + OVERLAP_ROWS,
                })?;
                visual.SetBrush(&brush)?;
                children.InsertAtTop(&visual)?;
                Ok(Piece { visual, top, rows })
            })
            .collect()
    }

    /// Exact Muelle GPU `ExpressionAnimation` binding: DWM compositor drives every strip!
    fn bind(
        &self,
        genie: &Genie,
        pieces: &[Piece],
        image: (f32, f32),
        reverse: bool,
    ) -> windows::core::Result<CompositionPropertySet> {
        let (window, slot) = (genie.window, genie.slot);
        let travel = (slot.bottom - window.top).max(0.0);
        let at = |progress: f32| if reverse { 1.0 - progress } else { progress };

        let drive = self.compositor.CreatePropertySet()?;
        drive.InsertScalar(h!("bend"), Genie::bend(at(0.0)))?;
        drive.InsertScalar(h!("shift"), Genie::slide(at(0.0)) * travel)?;

        let curve = format!(
            "((1 - Cos({pi:.8} * Clamp(((y0 + Min(y1, {bottom:.3} - d.shift)) * 0.5 + d.shift - ({top:.3})) / {span:.3}, 0, 1))) * 0.5 * d.bend)",
            pi = PI,
            bottom = slot.bottom,
            top = window.top,
            span = (slot.top - window.top).max(1.0),
        );
        let offset_expr = format!(
            "Vector3(({left:.3}) + ({shrink:.3}) * {curve}, y0 + d.shift, 0)",
            left = window.left,
            shrink = slot.left - window.left,
        );
        let scale_expr = format!(
            "Vector3((({width:.3}) + ({narrow:.3}) * {curve}) / {source:.3}, Max(Min(y1, {bottom:.3} - d.shift) - y0, 0) / rows, 1)",
            width = window.right - window.left,
            narrow = (slot.right - slot.left) - (window.right - window.left),
            source = image.0.max(1.0),
            bottom = slot.bottom,
        );
        let offset = self
            .compositor
            .CreateExpressionAnimationWithExpression(&HSTRING::from(offset_expr))?;
        let scale = self
            .compositor
            .CreateExpressionAnimationWithExpression(&HSTRING::from(scale_expr))?;
        offset.SetReferenceParameter(h!("d"), &drive)?;
        scale.SetReferenceParameter(h!("d"), &drive)?;

        let stretch = (window.bottom - window.top) / image.1.max(1.0);
        for piece in pieces {
            let y0 = window.top + piece.top * stretch;
            let y1 = y0 + piece.rows * stretch;
            offset.SetScalarParameter(h!("y0"), y0)?;
            offset.SetScalarParameter(h!("y1"), y1)?;
            scale.SetScalarParameter(h!("y0"), y0)?;
            scale.SetScalarParameter(h!("y1"), y1)?;
            scale.SetScalarParameter(h!("rows"), piece.rows.max(0.001))?;
            piece.visual.StartAnimation(h!("Offset"), &offset)?;
            piece.visual.StartAnimation(h!("Scale"), &scale)?;
        }
        Ok(drive)
    }

    /// Exact Muelle 30-keyframe `ScalarKeyFrameAnimation` launcher on DWM compositor thread!
    fn launch(
        &self,
        genie: &Genie,
        drive: &CompositionPropertySet,
        reverse: bool,
        seconds: f32,
    ) -> windows::core::Result<()> {
        let travel = (genie.slot.bottom - genie.window.top).max(0.0);
        let at = |progress: f32| if reverse { 1.0 - progress } else { progress };
        let linear = self.compositor.CreateLinearEasingFunction()?;
        let duration = TimeSpan {
            Duration: (seconds * 1e7) as i64,
        };
        let animate = |name: &HSTRING, curve: fn(f32) -> f32, amount: f32| -> windows::core::Result<()> {
            let anim = self.compositor.CreateScalarKeyFrameAnimation()?;
            anim.SetDuration(duration)?;
            for step in 0..=KEYFRAMES {
                let progress = step as f32 / KEYFRAMES as f32;
                anim.InsertKeyFrameWithEasingFunction(progress, curve(at(progress)) * amount, &linear)?;
            }
            drive.StartAnimation(name, &anim)?;
            Ok(())
        };
        animate(h!("bend"), Genie::bend, 1.0)?;
        animate(h!("shift"), Genie::slide, travel)?;
        Ok(())
    }

    fn clip_at_slot(
        &self,
        root: &ContainerVisual,
        genie: &Genie,
        turn: Turn,
    ) -> windows::core::Result<()> {
        let below = turn.size().1 - genie.slot.bottom;
        let clip = self
            .compositor
            .CreateInsetClipWithInsets(0.0, 0.0, 0.0, below.max(0.0))?;
        root.SetClip(&clip)?;
        Ok(())
    }
}

impl Drop for WindowZoomAnimator {
    fn drop(&mut self) {
        self.flush_pending();
    }
}

fn create_flight_window(screen: RECT) -> Option<HWND> {
    static CLASS: OnceLock<bool> = OnceLock::new();
    let cls = to_wide("MacDockMuelleFlightClass");
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(zoom_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            }) != 0
        });
        CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            None,
            None,
            hinst,
            None,
        )
        .ok()
    }
}

fn rect_from_i(r: RectI) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn union_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Computes the overlay bounding box & Genie geometry across single or multiple monitors:
/// - If the window is on another monitor (e.g. Monitor 2 while Dock is on Monitor 1),
///   spans the union of both monitors so the window flies gracefully diagonally INTO/OUT OF the exact Dock icon!
/// - If monitors are stacked vertically in reverse so the Dock lies above the window,
///   falls back cleanly to the window's own monitor edge so the Genie always flows naturally.
fn resolve_multi_monitor_flight(
    win_mon: RECT,
    dock_mon: RECT,
    visible: RECT,
    dock_slot: RECT,
    edge: DockPosition,
    half: i32,
) -> (RECT, Turn, Genie) {
    let screen = union_rect(win_mon, dock_mon);
    let turn = Turn::new(edge, screen);
    let genie = Genie {
        window: turn.edges(local_edges(visible, screen)),
        slot: turn.edges(local_edges(dock_slot, screen)),
    };
    if genie.slot.top > genie.window.top + 16.0 {
        return (screen, turn, genie);
    }

    // Fallback when monitors are arranged in reverse along the Genie flow axis:
    // animate smoothly into the matching edge of the window's own monitor.
    let local_turn = Turn::new(edge, win_mon);
    let fallback_slot = match edge {
        DockPosition::Bottom => {
            let cx = (win_mon.left + win_mon.right) / 2;
            let cy = win_mon.bottom - half - 12;
            RECT {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            }
        }
        DockPosition::Left => {
            let cx = win_mon.left + half + 12;
            let cy = (win_mon.top + win_mon.bottom) / 2;
            RECT {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            }
        }
        DockPosition::Right => {
            let cx = win_mon.right - half - 12;
            let cy = (win_mon.top + win_mon.bottom) / 2;
            RECT {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            }
        }
    };
    let local_genie = Genie {
        window: local_turn.edges(local_edges(visible, win_mon)),
        slot: local_turn.edges(local_edges(fallback_slot, win_mon)),
    };
    (win_mon, local_turn, local_genie)
}

fn intersect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn is_empty(rect: RECT) -> bool {
    rect.right <= rect.left || rect.bottom <= rect.top
}

fn local_edges(rect: RECT, screen: RECT) -> Edges {
    Edges {
        left: (rect.left - screen.left) as f32,
        top: (rect.top - screen.top) as f32,
        right: (rect.right - screen.left) as f32,
        bottom: (rect.bottom - screen.top) as f32,
    }
}

/// Exact Muelle `halved`: averages each 2×2 pixel block into one (crisp, zero aliasing!).
fn halved(image: &IconImage) -> IconImage {
    let (width, height) = ((image.width / 2).max(1), (image.height / 2).max(1));
    let stride = image.width as usize * 4;
    let mut bgra = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        let upper = (y * 2).min(image.height as usize - 1) * stride;
        let lower = (y * 2 + 1).min(image.height as usize - 1) * stride;
        for x in 0..width as usize {
            let left = (x * 2).min(image.width as usize - 1) * 4;
            let right = (x * 2 + 1).min(image.width as usize - 1) * 4;
            for ch in 0..4 {
                let sum = u16::from(image.premul_bgra[upper + left + ch])
                    + u16::from(image.premul_bgra[upper + right + ch])
                    + u16::from(image.premul_bgra[lower + left + ch])
                    + u16::from(image.premul_bgra[lower + right + ch]);
                bgra.push((sum / 4) as u8);
            }
        }
    }
    IconImage {
        width,
        height,
        premul_bgra: bgra,
    }
}

unsafe extern "system" fn zoom_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
