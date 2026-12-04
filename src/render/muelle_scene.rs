//! Pure GPU `Windows.UI.Composition` Dock scene — architecture identical to `D:\Muelle\apps\dock\src\scene.rs`.
//!
//! ZERO Direct2D / SwapChain redraws happen during 120Hz hover magnification!
//! Icons, separators, running indicator dots, and Muelle triangle-caret tooltips are built ONCE
//! as GPU `SpriteVisual`/`ShapeVisual` nodes when the slot list or theme changes; per-frame
//! magnification ONLY calls `SetOffset` / `SetSize` (~0.04ms per frame) for liquid 120–240Hz smoothness!

use crate::config::{DockPosition, GlassMaterial};
use crate::physics::magnification::{ComputedSlot, DockLayoutResult, SlotKind};
use crate::platform::icon_extractor::IconImage;
use crate::platform::{is_windows_transparency_enabled, to_wide};
use crate::render::muelle_surface::MuellePalette;
use crate::render::GpuContext;
use std::collections::HashMap;
use std::fmt::Write as _;
use windows::core::{Interface, Result};
use windows::Foundation::Numerics::{Vector2, Vector3};
use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBrush, CompositionColorSpace, CompositionGraphicsDevice,
    CompositionRoundedRectangleGeometry, CompositionStretch, CompositionSurfaceBrush, Compositor,
    ContainerVisual, DropShadow, ShapeVisual, SpriteVisual,
};
use windows::Win32::Foundation::{BOOL, HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
};

const fn color_rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color { A: a, R: r, G: g, B: b }
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

const LENS_COATING: [(f32, Color); 5] = [
    (0.0, color_rgba(255, 255, 255, 76)),
    (0.22, color_rgba(255, 255, 255, 12)),
    (0.48, color_rgba(255, 255, 255, 0)),
    (0.76, color_rgba(0, 0, 0, 24)),
    (1.0, color_rgba(255, 255, 255, 48)),
];

pub struct SlotVisualSpec {
    pub key: String,
    pub kind: SlotKind,
    pub running: bool,
    pub badge_count: u32,
    pub tooltip: Option<String>,
    pub icon: Option<IconImage>,
}

struct CachedLabel {
    brush: CompositionSurfaceBrush,
    width_dips: f32,
    height_dips: f32,
}

struct SlotNode {
    visual: SpriteVisual,
    badge: Option<(SpriteVisual, f32, f32)>,
    indicator: Option<ShapeVisual>,
    label: Option<(SpriteVisual, f32, f32)>,
}

#[derive(Debug, Clone, Copy)]
pub struct ScenePillDips {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub padding: f32,
    pub corner_radius: f32,
}

/// Pure `Windows.UI.Composition` Muelle Dock Scene.
pub struct MuelleScene {
    visual_hwnd: HWND,
    compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    target: Option<DesktopWindowTarget>,
    root: ContainerVisual,

    // Glass plate layers
    shadow_host: SpriteVisual,
    shadow: DropShadow,
    glass: ContainerVisual,
    outline: CompositionRoundedRectangleGeometry,
    rim: ShapeVisual,
    rim_geometry: CompositionRoundedRectangleGeometry,

    // Foreground content container (icons, separators, dots, tooltips, drag ghost, drop highlight)
    content: ContainerVisual,
    drop_halo: ShapeVisual,
    drop_halo_geom: CompositionRoundedRectangleGeometry,
    slot_nodes: Vec<SlotNode>,
    remove_label: Option<(SpriteVisual, f32, f32)>,
    drag_ghost: SpriteVisual,
    size_label: Option<(SpriteVisual, f32, f32)>,
    last_size_text: String,

    // GPU texture caches (persist across scene rebuilds so resizing/reordering is instant!)
    icon_brushes: HashMap<String, CompositionSurfaceBrush>,
    label_brushes: HashMap<String, CachedLabel>,
    badge_brushes: HashMap<u32, CachedLabel>,

    // State keys
    scene_signature: String,
    cur_material: GlassMaterial,
    cur_dark: bool,
    cur_pos: DockPosition,
    cur_glass_enabled: bool,
    cur_dpi: f32,
    cur_radius_px: f32,
}

impl MuelleScene {
    pub fn new(
        gpu: &GpuContext,
        visual_hwnd: HWND,
        dpi: f32,
        material: GlassMaterial,
        dark_mode: bool,
        pos: DockPosition,
    ) -> Result<Self> {
        let glass_enabled = is_windows_transparency_enabled();
        // CRITICAL Muelle fix: enables Windows 11 HostBackdropBrush on this visual window so glass NEVER turns black!
        unsafe {
            let enable = BOOL::from(glass_enabled);
            let _ = DwmSetWindowAttribute(
                visual_hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
        }

        let compositor = Compositor::new()?;
        let interop: ICompositorInterop = compositor.cast()?;
        let desktop_interop: ICompositorDesktopInterop = compositor.cast()?;

        let target = unsafe { desktop_interop.CreateDesktopWindowTarget(visual_hwnd, true)? };
        let graphics = unsafe { interop.CreateGraphicsDevice(&gpu.d2d_device)? };

        let root = compositor.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        target.SetRoot(&root)?;
        let layers = root.Children()?;

        let scale = (dpi / 96.0).max(1.0);

        // 1. Hardware Gaussian DropShadow
        let shadow = compositor.CreateDropShadow()?;
        shadow.SetBlurRadius(22.0 * scale)?;
        shadow.SetOffset(v3(0.0, 8.0 * scale))?;
        let shadow_host = compositor.CreateSpriteVisual()?;
        shadow_host.SetShadow(&shadow)?;
        layers.InsertAtTop(&shadow_host)?;

        // 2. Clipped Glass Container (HostBackdropBrush + Tint + Lens Coating + Specular Sheen)
        let glass = compositor.CreateContainerVisual()?;
        let outline = compositor.CreateRoundedRectangleGeometry()?;
        glass.SetClip(&compositor.CreateGeometricClipWithGeometry(&outline)?)?;
        layers.InsertAtTop(&glass)?;

        // 3. 4-stop diagonal specular rim
        let rim = compositor.CreateShapeVisual()?;
        let rim_geometry = compositor.CreateRoundedRectangleGeometry()?;
        layers.InsertAtTop(&rim)?;

        // 4. Content Container (all per-slot GPU SpriteVisuals!)
        let content = compositor.CreateContainerVisual()?;
        content.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        layers.InsertAtTop(&content)?;

        // Drop target highlight halo
        let drop_halo_geom = compositor.CreateRoundedRectangleGeometry()?;
        let drop_halo_shape = compositor.CreateSpriteShapeWithGeometry(&drop_halo_geom)?;
        drop_halo_shape.SetFillBrush(
            &compositor.CreateColorBrushWithColor(color_rgba(80, 150, 255, 65))?,
        )?;
        drop_halo_shape.SetStrokeBrush(
            &compositor.CreateColorBrushWithColor(color_rgba(80, 150, 255, 230))?,
        )?;
        drop_halo_shape.SetStrokeThickness((2.0 * scale).max(1.0))?;
        let drop_halo = compositor.CreateShapeVisual()?;
        drop_halo.Shapes()?.Append(&drop_halo_shape)?;
        drop_halo.SetIsVisible(false)?;
        content.Children()?.InsertAtTop(&drop_halo)?;

        // Dragged icon floating ghost visual
        let drag_ghost = compositor.CreateSpriteVisual()?;
        drag_ghost.SetIsVisible(false)?;
        content.Children()?.InsertAtTop(&drag_ghost)?;

        let mut scene = Self {
            visual_hwnd,
            compositor,
            graphics,
            target: Some(target),
            root,
            shadow_host,
            shadow,
            glass,
            outline,
            rim,
            rim_geometry,
            content,
            drop_halo,
            drop_halo_geom,
            slot_nodes: Vec::new(),
            remove_label: None,
            drag_ghost,
            size_label: None,
            last_size_text: String::new(),
            icon_brushes: HashMap::new(),
            label_brushes: HashMap::new(),
            badge_brushes: HashMap::new(),
            scene_signature: String::new(),
            cur_material: material,
            cur_dark: dark_mode,
            cur_pos: pos,
            cur_glass_enabled: glass_enabled,
            cur_dpi: dpi.max(96.0),
            cur_radius_px: 0.0,
        };
        scene.rebuild_material(material, dark_mode, pos)?;
        Ok(scene)
    }

    /// Forces Windows 11 DWM to re-bind `DWMWA_USE_HOSTBACKDROPBRUSH`, the `DesktopWindowTarget`,
    /// and a fresh `HostBackdropBrush` on `visual_hwnd`.
    ///
    /// Prevents the notorious Windows 11 "solid black glass pill" that occurs when:
    /// - MacDock auto-starts simultaneously with `explorer.exe` during the Winlogon -> Desktop transition
    /// - DWM resets after Sleep/Resume, Lock/Unlock, RDP reconnect, or Explorer restart
    /// - The Dock moves across monitors driven by different GPUs (e.g. Intel UHD + NVIDIA)
    /// - Windows Transparency effects or Energy Saver toggles on/off
    pub fn refresh_backdrop(&mut self) {
        let glass_enabled = is_windows_transparency_enabled();
        self.cur_glass_enabled = glass_enabled;

        unsafe {
            // Toggle OFF -> ON so DWM invalidates any stale/black Winlogon-era backdrop binding!
            let disable = BOOL::from(false);
            let _ = DwmSetWindowAttribute(
                self.visual_hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const disable).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
            let enable = BOOL::from(glass_enabled);
            let _ = DwmSetWindowAttribute(
                self.visual_hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
            let _ = SetWindowPos(
                self.visual_hwnd,
                HWND::default(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            let _ = DwmFlush();
        }

        // Re-bind DesktopWindowTarget cleanly (keeps the entire visual tree & cached icon brushes intact)
        if let Ok(desktop_interop) = self.compositor.cast::<ICompositorDesktopInterop>() {
            if let Some(old_target) = self.target.take() {
                let _ = old_target.Close();
                drop(old_target);
            }
            if let Ok(new_target) =
                unsafe { desktop_interop.CreateDesktopWindowTarget(self.visual_hwnd, true) }
            {
                let _ = new_target.SetRoot(&self.root);
                self.target = Some(new_target);
            }
        }

        let _ = self.rebuild_material(self.cur_material, self.cur_dark, self.cur_pos);
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        let dpi = dpi.max(96.0);
        if (dpi - self.cur_dpi).abs() > 0.5 {
            self.cur_dpi = dpi;
            let scale = (dpi / 96.0).max(1.0);
            let _ = self.shadow.SetBlurRadius(22.0 * scale);
            let _ = self.shadow.SetOffset(v3(0.0, 8.0 * scale));
            self.cur_radius_px = 0.0;
            self.label_brushes.clear();
            self.badge_brushes.clear();
            self.scene_signature.clear();
        }
    }

    pub fn invalidate_icon(&mut self, key: &str) {
        self.icon_brushes.remove(key);
        self.scene_signature.clear();
    }

    /// Rebuilds the visual tree ONLY when slot list, running states, theme, material, or edge changes!
    /// During 120fps hover magnification, `signature` matches and this returns in < 1 microsecond!
    pub fn sync_slots(
        &mut self,
        gpu: &GpuContext,
        specs: &[SlotVisualSpec],
        material: GlassMaterial,
        dark_mode: bool,
        pos: DockPosition,
    ) {
        let glass_now = is_windows_transparency_enabled();
        let mat_changed = material != self.cur_material
            || dark_mode != self.cur_dark
            || pos != self.cur_pos
            || glass_now != self.cur_glass_enabled;
        if mat_changed {
            self.cur_glass_enabled = glass_now;
            let _ = self.rebuild_material(material, dark_mode, pos);
            self.label_brushes.clear();
            self.scene_signature.clear();
        }

        let mut sig = String::with_capacity(specs.len() * 32);
        for s in specs {
            sig.push_str(&s.key);
            sig.push(if s.running { '1' } else { '0' });
            if s.badge_count > 0 {
                let _ = write!(sig, "#{}", s.badge_count);
            }
            if let Some(tt) = &s.tooltip {
                sig.push(':');
                sig.push_str(tt);
            }
            sig.push('|');
        }
        if sig == self.scene_signature && self.slot_nodes.len() == specs.len() {
            return;
        }
        self.scene_signature = sig;

        let pal = MuellePalette::resolve(material, dark_mode);
        let scale = (self.cur_dpi / 96.0).max(1.0);
        let c = self.compositor.clone();

        // Rebuild content children cleanly (preserving GPU icon_brushes cache!)
        let Ok(children) = self.content.Children() else { return };
        let _ = children.RemoveAll();
        self.slot_nodes.clear();

        let _ = children.InsertAtTop(&self.drop_halo);

        let ind_size = (5.0 * scale).round();
        let dot_geom = c.CreateEllipseGeometry().ok();
        if let Some(dg) = &dot_geom {
            let _ = dg.SetCenter(v2(ind_size * 0.5, ind_size * 0.5));
            let _ = dg.SetRadius(v2(ind_size * 0.5, ind_size * 0.5));
        }
        let dot_brush = c.CreateColorBrushWithColor(pal.indicator).ok();
        let sep_brush = c.CreateColorBrushWithColor(pal.separator).ok();

        for spec in specs {
            let Ok(visual) = c.CreateSpriteVisual() else { continue };
            match spec.kind {
                SlotKind::Separator => {
                    if let Some(sb) = &sep_brush {
                        let _ = visual.SetBrush(sb);
                    }
                }
                SlotKind::Icon => {
                    if let Some(img) = &spec.icon {
                        if let Some(brush) = self.get_or_upload_icon(&spec.key, img) {
                            let _ = visual.SetBrush(&brush);
                        }
                    }
                }
                SlotKind::DragGap => {
                    let _ = visual.SetIsVisible(false);
                }
            }
            let _ = children.InsertAtTop(&visual);

            let indicator = if spec.running {
                if let (Some(dg), Some(db)) = (&dot_geom, &dot_brush) {
                    if let (Ok(shape), Ok(sv)) =
                        (c.CreateSpriteShapeWithGeometry(dg), c.CreateShapeVisual())
                    {
                        let _ = shape.SetFillBrush(db);
                        let _ = sv.SetSize(v2(ind_size, ind_size));
                        if let Ok(shs) = sv.Shapes() {
                            let _ = shs.Append(&shape);
                        }
                        let _ = children.InsertAtTop(&sv);
                        Some(sv)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let badge = if spec.kind == SlotKind::Icon && spec.badge_count > 0 {
                self.get_or_create_badge(gpu, spec.badge_count).and_then(|cl| {
                    let sv = self.compositor.CreateSpriteVisual().ok()?;
                    let _ = sv.SetBrush(&cl.brush);
                    let _ = sv.SetSize(v2(cl.width_dips * scale, cl.height_dips * scale));
                    Some((sv, cl.width_dips, cl.height_dips))
                })
            } else {
                None
            };

            let label = spec.tooltip.as_deref().and_then(|txt| {
                let cl = self.get_or_create_label(gpu, txt, dark_mode, pos)?;
                let sv = self.compositor.CreateSpriteVisual().ok()?;
                let _ = sv.SetBrush(&cl.brush);
                let _ = sv.SetSize(v2(cl.width_dips * scale, cl.height_dips * scale));
                let _ = sv.SetIsVisible(false);
                Some((sv, cl.width_dips, cl.height_dips))
            });

            self.slot_nodes.push(SlotNode {
                visual,
                badge,
                indicator,
                label,
            });
        }

        // Insert window-count badges above all icons so neighboring magnified icons never clip them
        for node in &self.slot_nodes {
            if let Some((bv, _, _)) = &node.badge {
                let _ = children.InsertAtTop(bv);
            }
        }

        // Insert labels on top of all icons & badges so tooltips never go behind neighbors
        for node in &self.slot_nodes {
            if let Some((lv, _, _)) = &node.label {
                let _ = children.InsertAtTop(lv);
            }
        }

        // Dragged ghost & "Remove" label sit at the very top
        let _ = children.InsertAtTop(&self.drag_ghost);
        self.remove_label = self
            .get_or_create_label(gpu, "Remove", dark_mode, DockPosition::Bottom)
            .and_then(|cl| {
                let sv = self.compositor.CreateSpriteVisual().ok()?;
                let _ = sv.SetBrush(&cl.brush);
                let _ = sv.SetSize(v2(cl.width_dips * scale, cl.height_dips * scale));
                let _ = sv.SetIsVisible(false);
                let _ = children.InsertAtTop(&sv);
                Some((sv, cl.width_dips, cl.height_dips))
            });
        self.size_label = None;
        self.last_size_text.clear();
    }

    /// ULTRA-FAST 120Hz frame application (< 0.05ms!): ONLY updates GPU Visual transforms!
    pub fn apply_frame(
        &mut self,
        gpu: &GpuContext,
        layout: &DockLayoutResult,
        pos: DockPosition,
        win_w_dips: f32,
        win_h_dips: f32,
        visibility_slide: f32,
        hovered_slot: Option<usize>,
        drop_target_slot: Option<usize>,
        drag_info: Option<(usize, f32, f32, bool, &str)>, // (slot_idx, cur_x_dips, cur_y_dips, removing, icon_key)
        resizing_icon_size: Option<(usize, f32)>,
        snap_pixels: bool,
    ) -> ScenePillDips {
        let scale = (self.cur_dpi / 96.0).max(1.0);
        let stroke = scale.max(1.0);
        let vis = visibility_slide.clamp(0.0, 1.0);

        let edge_margin = 10.0_f32;
        let slide_distance = layout.pill_thickness + edge_margin + 30.0;
        let hidden_offset = (1.0 - vis) * slide_distance;
        let radius = layout.pill_thickness * 0.36;

        let pill = match pos {
            DockPosition::Bottom => {
                let bottom = win_h_dips - edge_margin + hidden_offset;
                let top = bottom - layout.pill_thickness;
                ScenePillDips {
                    left: layout.pill_start,
                    top,
                    right: layout.pill_start + layout.pill_length,
                    bottom,
                    padding: layout.padding,
                    corner_radius: radius,
                }
            }
            DockPosition::Left => {
                let left = edge_margin - hidden_offset;
                let right = left + layout.pill_thickness;
                ScenePillDips {
                    left,
                    top: layout.pill_start,
                    right,
                    bottom: layout.pill_start + layout.pill_length,
                    padding: layout.padding,
                    corner_radius: radius,
                }
            }
            DockPosition::Right => {
                let right = win_w_dips - edge_margin + hidden_offset;
                let left = right - layout.pill_thickness;
                ScenePillDips {
                    left,
                    top: layout.pill_start,
                    right,
                    bottom: layout.pill_start + layout.pill_length,
                    padding: layout.padding,
                    corner_radius: radius,
                }
            }
        };

        let fit = |v: f32| if snap_pixels { v.round() } else { v };
        let show = vis > 0.02;

        // 1. Update Glass Plate + Gaussian DropShadow + 4-Stop Rim
        let pl = fit(pill.left * scale);
        let pt = fit(pill.top * scale);
        let pw = fit((pill.right - pill.left) * scale).max(2.0);
        let ph = fit((pill.bottom - pill.top) * scale).max(2.0);
        let rad_px = pill.corner_radius * scale;

        let _ = self.shadow_host.SetIsVisible(show);
        let _ = self.glass.SetIsVisible(show);
        let _ = self.rim.SetIsVisible(show);
        let _ = self.content.SetIsVisible(show);

        if show {
            if (rad_px - self.cur_radius_px).abs() > 0.75 {
                if let Ok(mask) = self.build_rounded_shadow_mask(rad_px) {
                    if let Ok(nine) = self.compositor.CreateNineGridBrush() {
                        let _ = nine.SetSource(&mask);
                        let _ = nine.SetInsets(rad_px.ceil() + 1.0);
                        let _ = self.shadow.SetMask(&nine);
                        self.cur_radius_px = rad_px;
                    }
                }
            }
            let sz = v2(pw, ph);
            let off = v3(pl, pt);
            let _ = self.shadow_host.SetOffset(off);
            let _ = self.shadow_host.SetSize(sz);
            let _ = self.glass.SetOffset(off);
            let _ = self.glass.SetSize(sz);
            let _ = self.outline.SetSize(sz);
            let _ = self.outline.SetCornerRadius(v2(rad_px, rad_px));
            let _ = self.rim.SetOffset(off);
            let _ = self.rim.SetSize(sz);
            let _ = self
                .rim_geometry
                .SetSize(v2((pw - stroke).max(1.0), (ph - stroke).max(1.0)));
            let _ = self.rim_geometry.SetCornerRadius(v2(
                (rad_px - stroke * 0.5).max(1.0),
                (rad_px - stroke * 0.5).max(1.0),
            ));
        }

        // 2. Position every icon SpriteVisual, separator, running dot, and tooltip!
        let ind_size = (5.0 * scale).round();
        let dragged_idx = drag_info.map(|d| d.0);
        let mut drop_halo_shown = false;

        for (i, (node, slot)) in self.slot_nodes.iter().zip(layout.slots.iter()).enumerate() {
            match slot.kind {
                SlotKind::Separator => {
                    let inset = pill.padding + (layout.effective_base_size * 0.1);
                    let (sx, sy, sw, sh) = match pos {
                        DockPosition::Bottom => (
                            slot.center_main - 0.5,
                            pill.top + inset,
                            1.0,
                            (pill.bottom - pill.top - inset * 2.0).max(8.0),
                        ),
                        DockPosition::Left | DockPosition::Right => (
                            pill.left + inset,
                            slot.center_main - 0.5,
                            (pill.right - pill.left - inset * 2.0).max(8.0),
                            1.0,
                        ),
                    };
                    let _ = node.visual.SetOffset(v3(fit(sx * scale), fit(sy * scale)));
                    let _ = node
                        .visual
                        .SetSize(v2((sw * scale).max(1.0), (sh * scale).max(1.0)));
                    let _ = node.visual.SetIsVisible(true);
                }
                SlotKind::DragGap => {
                    let _ = node.visual.SetIsVisible(false);
                }
                SlotKind::Icon => {
                    let r = compute_slot_rect(pill, *slot, pos);
                    let is_dragged = dragged_idx == Some(i);
                    let _ = node.visual.SetIsVisible(!is_dragged);
                    if !is_dragged {
                        let _ = node.visual.SetOffset(v3(fit(r.left * scale), fit(r.top * scale)));
                        let _ = node.visual.SetSize(v2(
                            fit((r.right - r.left) * scale),
                            fit((r.bottom - r.top) * scale),
                        ));
                    }

                    if let Some((bv, bw, bh)) = &node.badge {
                        let _ = bv.SetIsVisible(!is_dragged);
                        if !is_dragged {
                            let icon_w = (r.right - r.left).max(16.0);
                            let b_scale = (icon_w / 48.0).clamp(0.82, 1.25);
                            let dw = bw * b_scale;
                            let dh = bh * b_scale;
                            let bx = r.right - dw * 0.72;
                            let by = r.top - dh * 0.16;
                            let _ = bv.SetOffset(v3(fit(bx * scale), fit(by * scale)));
                            let _ = bv.SetSize(v2(fit(dw * scale), fit(dh * scale)));
                        }
                    }

                    if drop_target_slot == Some(i) {
                        let pad = 4.0;
                        let hw = (r.right - r.left + pad * 2.0) * scale;
                        let hh = (r.bottom - r.top + pad * 2.0) * scale;
                        let _ = self
                            .drop_halo
                            .SetOffset(v3((r.left - pad) * scale, (r.top - pad) * scale));
                        let _ = self.drop_halo.SetSize(v2(hw, hh));
                        let _ = self.drop_halo_geom.SetSize(v2(hw, hh));
                        let _ = self
                            .drop_halo_geom
                            .SetCornerRadius(v2(12.0 * scale, 12.0 * scale));
                        let _ = self.drop_halo.SetIsVisible(true);
                        drop_halo_shown = true;
                    }

                    if let Some(ind) = &node.indicator {
                        let (ix, iy) = match pos {
                            DockPosition::Bottom => (
                                slot.center_main * scale - ind_size * 0.5,
                                pill.bottom * scale - ind_size - (2.0 * scale).round(),
                            ),
                            DockPosition::Left => (
                                pill.left * scale + (2.0 * scale).round(),
                                slot.center_main * scale - ind_size * 0.5,
                            ),
                            DockPosition::Right => (
                                pill.right * scale - ind_size - (2.0 * scale).round(),
                                slot.center_main * scale - ind_size * 0.5,
                            ),
                        };
                        let _ = ind.SetOffset(v3(fit(ix), fit(iy)));
                        let _ = ind.SetIsVisible(!is_dragged);
                    }

                    if let Some((lv, lw, lh)) = &node.label {
                        let show_lbl = show
                            && hovered_slot == Some(i)
                            && drag_info.is_none()
                            && resizing_icon_size.is_none()
                            && vis > 0.85;
                        let _ = lv.SetIsVisible(show_lbl);
                        if show_lbl {
                            let (lx, ly) = position_tooltip_dips(r, *lw, *lh, pos, win_w_dips);
                            let _ = lv.SetOffset(v3((lx * scale).round(), (ly * scale).round()));
                        }
                    }
                }
            }
        }

        if !drop_halo_shown {
            let _ = self.drop_halo.SetIsVisible(false);
        }

        // 3. Dragged icon ghost + "Remove" tooltip
        if let Some((_, gx, gy, removing, icon_key)) = drag_info {
            let s = layout.effective_base_size * 1.08;
            if let Some(brush) = self.icon_brushes.get(icon_key) {
                let _ = self.drag_ghost.SetBrush(brush);
            }
            let _ = self
                .drag_ghost
                .SetOffset(v3((gx - s * 0.5) * scale, (gy - s * 0.5) * scale));
            let _ = self.drag_ghost.SetSize(v2(s * scale, s * scale));
            let _ = self.drag_ghost.SetOpacity(if removing { 0.55 } else { 0.96 });
            let _ = self.drag_ghost.SetIsVisible(true);

            if let Some((rv, rw, rh)) = &self.remove_label {
                let _ = rv.SetIsVisible(removing);
                if removing {
                    let ghost_r = D2D_RECT_F {
                        left: gx - s * 0.5,
                        top: gy - s * 0.5,
                        right: gx + s * 0.5,
                        bottom: gy + s * 0.5,
                    };
                    let (lx, ly) = position_tooltip_dips(
                        ghost_r,
                        *rw,
                        *rh,
                        DockPosition::Bottom,
                        win_w_dips,
                    );
                    let _ = rv.SetOffset(v3((lx * scale).round(), (ly * scale).round()));
                }
            }
        } else {
            let _ = self.drag_ghost.SetIsVisible(false);
            if let Some((rv, _, _)) = &self.remove_label {
                let _ = rv.SetIsVisible(false);
            }
        }

        // 4. Live "Dock Size: XX px" tooltip while dragging the resize divider
        if let Some((div_idx, sz_px)) = resizing_icon_size {
            let txt = format!("Size: {:.0} px", sz_px);
            if txt != self.last_size_text {
                if let Some((old, _, _)) = self.size_label.take() {
                    if let Ok(ch) = self.content.Children() {
                        let _ = ch.Remove(&old);
                    }
                }
                if let Some(cl) = self.create_label_uncached(gpu, &txt, self.cur_dark, pos) {
                    if let Ok(sv) = self.compositor.CreateSpriteVisual() {
                        let _ = sv.SetBrush(&cl.brush);
                        let _ = sv.SetSize(v2(cl.width_dips * scale, cl.height_dips * scale));
                        if let Ok(ch) = self.content.Children() {
                            let _ = ch.InsertAtTop(&sv);
                        }
                        self.size_label = Some((sv, cl.width_dips, cl.height_dips));
                    }
                }
                self.last_size_text = txt;
            }
            if let (Some((sv, sw, sh)), Some(slot)) = (&self.size_label, layout.slots.get(div_idx)) {
                let anchor = D2D_RECT_F {
                    left: slot.center_main - 10.0,
                    top: pill.top,
                    right: slot.center_main + 10.0,
                    bottom: pill.bottom,
                };
                let (lx, ly) = position_tooltip_dips(anchor, *sw, *sh, pos, win_w_dips);
                let _ = sv.SetOffset(v3((lx * scale).round(), (ly * scale).round()));
                let _ = sv.SetIsVisible(true);
            }
        } else if let Some((sv, _, _)) = &self.size_label {
            let _ = sv.SetIsVisible(false);
        }

        let _ = &self.root;
        pill
    }

    fn rebuild_material(
        &mut self,
        material: GlassMaterial,
        dark_mode: bool,
        pos: DockPosition,
    ) -> Result<()> {
        self.cur_material = material;
        self.cur_dark = dark_mode;
        self.cur_pos = pos;

        let pal = MuellePalette::resolve_with_glass(material, dark_mode, self.cur_glass_enabled);
        let c = &self.compositor;
        let scale = (self.cur_dpi / 96.0).max(1.0);
        let stroke = scale.max(1.0);

        self.shadow.SetColor(pal.shadow)?;

        let children = self.glass.Children()?;
        children.RemoveAll()?;

        let mut fills: Vec<CompositionBrush> = Vec::with_capacity(4);
        if self.cur_glass_enabled {
            if let Ok(backdrop) = c.CreateHostBackdropBrush() {
                fills.push(backdrop.cast()?);
            }
        }
        fills.push(c.CreateColorBrushWithColor(pal.tint)?.cast()?);

        let axis = match pos {
            DockPosition::Bottom => (v2(0.0, 0.0), v2(0.0, 1.0)),
            DockPosition::Left => (v2(1.0, 0.0), v2(0.0, 0.0)),
            DockPosition::Right => (v2(0.0, 0.0), v2(1.0, 0.0)),
        };

        if pal.lens {
            let coating = c.CreateLinearGradientBrush()?;
            coating.SetStartPoint(axis.0)?;
            coating.SetEndPoint(axis.1)?;
            let stops = coating.ColorStops()?;
            for (at, col) in LENS_COATING {
                stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(at, col)?)?;
            }
            fills.push(coating.cast()?);
        }

        if pal.sheen > 0 {
            let sheen = c.CreateLinearGradientBrush()?;
            let s_axis = if pal.lens {
                axis
            } else {
                (v2(0.0, 0.0), v2(0.0, 1.0))
            };
            sheen.SetStartPoint(s_axis.0)?;
            sheen.SetEndPoint(s_axis.1)?;
            let stops = sheen.ColorStops()?;
            stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(
                0.0,
                color_rgba(255, 255, 255, pal.sheen),
            )?)?;
            let falloff = if pal.lens { 0.22 } else { 0.55 };
            stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(
                falloff,
                color_rgba(255, 255, 255, 0),
            )?)?;
            fills.push(sheen.cast()?);
        }

        for brush in &fills {
            let layer = c.CreateSpriteVisual()?;
            layer.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            layer.SetBrush(brush)?;
            children.InsertAtTop(&layer)?;
        }

        let rim_brush = c.CreateLinearGradientBrush()?;
        rim_brush.SetStartPoint(v2(0.0, 0.0))?;
        rim_brush.SetEndPoint(v2(1.0, 1.0))?;
        rim_brush.SetInterpolationSpace(CompositionColorSpace::RgbLinear)?;
        let stops = rim_brush.ColorStops()?;
        for (at, alpha) in [0.0, 0.35, 0.65, 1.0].into_iter().zip(pal.rim) {
            stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(
                at,
                color_rgba(255, 255, 255, alpha),
            )?)?;
        }
        self.rim_geometry.SetOffset(v2(stroke * 0.5, stroke * 0.5))?;
        let rim_shape = c.CreateSpriteShapeWithGeometry(&self.rim_geometry)?;
        rim_shape.SetStrokeBrush(&rim_brush)?;
        rim_shape.SetStrokeThickness(stroke)?;
        let shapes = self.rim.Shapes()?;
        shapes.Clear()?;
        shapes.Append(&rim_shape)?;

        Ok(())
    }

    fn get_or_upload_icon(&mut self, key: &str, img: &IconImage) -> Option<CompositionSurfaceBrush> {
        if let Some(b) = self.icon_brushes.get(key) {
            return Some(b.clone());
        }
        let brush = self.upload_icon_surface(img).ok()?;
        self.icon_brushes.insert(key.to_string(), brush.clone());
        Some(brush)
    }

    fn upload_icon_surface(&self, img: &IconImage) -> Result<CompositionSurfaceBrush> {
        let side = 160u32;
        let surface = self.graphics.CreateDrawingSurface(
            Size {
                Width: side as f32,
                Height: side as f32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        unsafe {
            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            dc.SetDpi(96.0, 96.0);
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

            if img.width > 0 && img.height > 0 && img.premul_bgra.len() >= (img.width * img.height * 4) as usize {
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
                if let Ok(bmp) = dc.CreateBitmap(
                    D2D_SIZE_U { width: img.width, height: img.height },
                    Some(img.premul_bgra.as_ptr() as *const _),
                    img.width * 4,
                    &props,
                ) {
                    let dst = D2D_RECT_F {
                        left: offset.x as f32,
                        top: offset.y as f32,
                        right: offset.x as f32 + side as f32,
                        bottom: offset.y as f32 + side as f32,
                    };
                    dc.DrawBitmap(
                        &bmp,
                        Some(&dst),
                        1.0,
                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        None,
                        None,
                    );
                }
            }
            interop.EndDraw()?;
        }
        let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(CompositionStretch::Fill)?;
        Ok(brush)
    }

    fn get_or_create_badge(&mut self, gpu: &GpuContext, count: u32) -> Option<CachedLabel> {
        let key = count.min(100);
        if let Some(cl) = self.badge_brushes.get(&key) {
            return Some(CachedLabel {
                brush: cl.brush.clone(),
                width_dips: cl.width_dips,
                height_dips: cl.height_dips,
            });
        }
        let created = self.create_badge_uncached(gpu, count)?;
        let out = CachedLabel {
            brush: created.brush.clone(),
            width_dips: created.width_dips,
            height_dips: created.height_dips,
        };
        self.badge_brushes.insert(key, created);
        Some(out)
    }

    fn create_badge_uncached(&self, gpu: &GpuContext, count: u32) -> Option<CachedLabel> {
        let text = if count > 99 {
            "99+".to_string()
        } else {
            count.to_string()
        };
        let scale = (self.cur_dpi / 96.0).max(1.0);
        let pill_h = 17.0_f32;
        let pill_w = match text.len() {
            1 => 17.0_f32,
            2 => 22.0_f32,
            _ => 27.0_f32,
        };
        let pad = 2.0_f32;
        let w_dips = pill_w + pad * 2.0;
        let h_dips = pill_h + pad * 2.0;
        let w_px = (w_dips * scale).ceil().max(4.0);
        let h_px = (h_dips * scale).ceil().max(4.0);

        let surface = self
            .graphics
            .CreateDrawingSurface(
                Size { Width: w_px, Height: h_px },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )
            .ok()?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast().ok()?;
        let fmt = gpu
            .create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 10.5)
            .ok()?;

        unsafe {
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset).ok()?;
            dc.SetDpi(self.cur_dpi, self.cur_dpi);
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

            let ox = offset.x as f32 / scale;
            let oy = offset.y as f32 / scale;
            let pill_r = D2D_RECT_F {
                left: ox + pad,
                top: oy + pad,
                right: ox + pad + pill_w,
                bottom: oy + pad + pill_h,
            };
            let shadow_r = D2D_RECT_F {
                left: pill_r.left,
                top: pill_r.top + 1.0,
                right: pill_r.right,
                bottom: pill_r.bottom + 1.0,
            };
            let rad = pill_h * 0.5;

            if let Ok(sb) = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.36 },
                None,
            ) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: shadow_r, radiusX: rad, radiusY: rad },
                    &sb,
                );
            }
            if let Ok(fb) = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: 1.0, g: 0.23, b: 0.19, a: 0.98 },
                None,
            ) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: pill_r, radiusX: rad, radiusY: rad },
                    &fb,
                );
            }
            if let Ok(rb) = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.92 },
                None,
            ) {
                dc.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: pill_r, radiusX: rad, radiusY: rad },
                    &rb,
                    1.2,
                    None,
                );
            }
            if let Ok(tb) = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                None,
            ) {
                let w = to_wide(&text);
                dc.DrawText(
                    &w[..w.len().saturating_sub(1)],
                    &fmt,
                    &pill_r,
                    &tb,
                    Default::default(),
                    Default::default(),
                );
            }
            let _ = interop.EndDraw();
        }

        let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface).ok()?;
        let _ = brush.SetStretch(CompositionStretch::Fill);
        Some(CachedLabel {
            brush,
            width_dips: w_dips,
            height_dips: h_dips,
        })
    }

    fn get_or_create_label(
        &mut self,
        gpu: &GpuContext,
        text: &str,
        dark: bool,
        pos: DockPosition,
    ) -> Option<CachedLabel> {
        let key = format!("{}|{}|{:?}", text, dark as u8, pos);
        if let Some(cl) = self.label_brushes.get(&key) {
            return Some(CachedLabel {
                brush: cl.brush.clone(),
                width_dips: cl.width_dips,
                height_dips: cl.height_dips,
            });
        }
        let created = self.create_label_uncached(gpu, text, dark, pos)?;
        let out = CachedLabel {
            brush: created.brush.clone(),
            width_dips: created.width_dips,
            height_dips: created.height_dips,
        };
        self.label_brushes.insert(key, created);
        Some(out)
    }

    fn create_label_uncached(
        &self,
        gpu: &GpuContext,
        text: &str,
        dark: bool,
        pos: DockPosition,
    ) -> Option<CachedLabel> {
        let display = if text.chars().count() > 34 {
            let cut: String = text.chars().take(33).collect();
            format!("{}…", cut)
        } else {
            text.to_string()
        };
        let scale = (self.cur_dpi / 96.0).max(1.0);
        let arrow = 6.0_f32;
        let body_w = (display.chars().count() as f32 * 7.2 + 22.0).clamp(52.0, 260.0);
        let body_h = 27.0_f32;
        let (w_dips, h_dips) = match pos {
            DockPosition::Bottom => (body_w, body_h + arrow),
            DockPosition::Left | DockPosition::Right => (body_w + arrow, body_h),
        };
        let w_px = (w_dips * scale).ceil().max(4.0);
        let h_px = (h_dips * scale).ceil().max(4.0);

        let surface = self
            .graphics
            .CreateDrawingSurface(
                Size { Width: w_px, Height: h_px },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )
            .ok()?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast().ok()?;
        let fmt = gpu
            .create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 13.0)
            .ok()?;

        unsafe {
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset).ok()?;
            dc.SetDpi(self.cur_dpi, self.cur_dpi);
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

            let ox = offset.x as f32 / scale;
            let oy = offset.y as f32 / scale;

            let (fill, ink) = if !dark {
                (
                    D2D1_COLOR_F { r: 0.96, g: 0.96, b: 0.97, a: 0.92 },
                    D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.88 },
                )
            } else {
                (
                    D2D1_COLOR_F { r: 0.13, g: 0.13, b: 0.14, a: 0.86 },
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.95 },
                )
            };

            let body_left = if pos == DockPosition::Left { arrow } else { 0.0 };
            let box_r = D2D_RECT_F {
                left: ox + body_left,
                top: oy,
                right: ox + body_left + body_w,
                bottom: oy + body_h,
            };

            let (base_a, base_b, tip) = match pos {
                DockPosition::Bottom => (
                    D2D_POINT_2F { x: ox + w_dips * 0.5 - arrow, y: oy + body_h - 1.0 },
                    D2D_POINT_2F { x: ox + w_dips * 0.5 + arrow, y: oy + body_h - 1.0 },
                    D2D_POINT_2F { x: ox + w_dips * 0.5, y: oy + h_dips },
                ),
                DockPosition::Left => (
                    D2D_POINT_2F { x: ox + arrow + 1.0, y: oy + h_dips * 0.5 - arrow },
                    D2D_POINT_2F { x: ox + arrow + 1.0, y: oy + h_dips * 0.5 + arrow },
                    D2D_POINT_2F { x: ox, y: oy + h_dips * 0.5 },
                ),
                DockPosition::Right => (
                    D2D_POINT_2F { x: ox + body_w - 1.0, y: oy + h_dips * 0.5 - arrow },
                    D2D_POINT_2F { x: ox + body_w - 1.0, y: oy + h_dips * 0.5 + arrow },
                    D2D_POINT_2F { x: ox + w_dips, y: oy + h_dips * 0.5 },
                ),
            };

            if let Ok(fb) = dc.CreateSolidColorBrush(&fill, None) {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: box_r, radiusX: 7.0, radiusY: 7.0 },
                    &fb,
                );
                if let Ok(factory) = dc.GetFactory() {
                    if let Ok(path) = factory.CreatePathGeometry() {
                        if let Ok(sink) = path.Open() {
                            sink.BeginFigure(base_a, D2D1_FIGURE_BEGIN_FILLED);
                            sink.AddLine(base_b);
                            sink.AddLine(tip);
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            let _ = sink.Close();
                            dc.FillGeometry(&path, &fb, None);
                        }
                    }
                }
            }
            if let Ok(tb) = dc.CreateSolidColorBrush(&ink, None) {
                let w = to_wide(&display);
                dc.DrawText(
                    &w[..w.len().saturating_sub(1)],
                    &fmt,
                    &box_r,
                    &tb,
                    Default::default(),
                    Default::default(),
                );
            }
            let _ = interop.EndDraw();
        }

        let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface).ok()?;
        Some(CachedLabel {
            brush,
            width_dips: w_dips,
            height_dips: h_dips,
        })
    }

    fn build_rounded_shadow_mask(&self, radius: f32) -> Result<CompositionSurfaceBrush> {
        let side = ((2.0 * radius).ceil() + 2.0).max(8.0);
        let surface = self.graphics.CreateDrawingSurface(
            Size { Width: side, Height: side },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        unsafe {
            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            dc.SetDpi(96.0, 96.0);
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            let white = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                None,
            )?;
            dc.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: offset.x as f32,
                        top: offset.y as f32,
                        right: offset.x as f32 + side,
                        bottom: offset.y as f32 + side,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                &white,
            );
            interop.EndDraw()?;
        }
        self.compositor.CreateSurfaceBrushWithSurface(&surface)
    }
}

pub fn compute_slot_rect(pill: ScenePillDips, slot: ComputedSlot, pos: DockPosition) -> D2D_RECT_F {
    let half = slot.visual_size * 0.5;
    match pos {
        DockPosition::Bottom => {
            let bottom = (pill.bottom - pill.padding) - slot.lift_cross;
            D2D_RECT_F {
                left: slot.center_main - half,
                top: bottom - slot.visual_size,
                right: slot.center_main + half,
                bottom,
            }
        }
        DockPosition::Left => {
            let left = (pill.left + pill.padding) + slot.lift_cross;
            D2D_RECT_F {
                left,
                top: slot.center_main - half,
                right: left + slot.visual_size,
                bottom: slot.center_main + half,
            }
        }
        DockPosition::Right => {
            let right = (pill.right - pill.padding) - slot.lift_cross;
            D2D_RECT_F {
                left: right - slot.visual_size,
                top: slot.center_main - half,
                right,
                bottom: slot.center_main + half,
            }
        }
    }
}

fn position_tooltip_dips(
    icon_rect: D2D_RECT_F,
    tw: f32,
    th: f32,
    pos: DockPosition,
    win_w_dips: f32,
) -> (f32, f32) {
    let gap = 8.0_f32;
    match pos {
        DockPosition::Bottom => {
            let cx = (icon_rect.left + icon_rect.right) * 0.5;
            let x = (cx - tw * 0.5).clamp(6.0, (win_w_dips - tw - 6.0).max(6.0));
            let y = (icon_rect.top - th - gap).max(4.0);
            (x, y)
        }
        DockPosition::Left => (icon_rect.right + gap, (icon_rect.top + icon_rect.bottom - th) * 0.5),
        DockPosition::Right => (icon_rect.left - tw - gap, (icon_rect.top + icon_rect.bottom - th) * 0.5),
    }
}
