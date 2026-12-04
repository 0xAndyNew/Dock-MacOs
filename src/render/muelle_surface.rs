//! Muelle-identical single-window `Windows.UI.Composition` Dock visual tree:
//! 1. Hardware Gaussian `DropShadow` (blur 22px, offset 8px, nine-grid rounded mask)
//! 2. `GlassSurface`: `HostBackdropBrush` + Material Tint + 5-stop `LENS_COATING` + Specular Sheen,
//!    strictly clipped to a dynamic anti-aliased `CompositionRoundedRectangleGeometry`
//! 3. 4-stop diagonal specular `ShapeVisual` rim (`(0,0) -> (1,1)`)
//! 4. Transparent Direct2D `IDXGISwapChain1` layer on top for crisp icons, dots, dividers & tooltips.

use crate::config::{DockPosition, GlassMaterial};
use crate::platform::icon_extractor::IconImage;
use crate::render::GpuContext;
use std::collections::HashMap;
use windows::core::{Interface, Result};
use windows::Foundation::Numerics::{Vector2, Vector3};
use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBrush, CompositionColorSpace, CompositionGraphicsDevice,
    CompositionRoundedRectangleGeometry, CompositionSurfaceBrush, Compositor, ContainerVisual,
    DropShadow, ShapeVisual, SpriteVisual,
};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};

const fn color_rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

/// Muelle's exact 5-stop optical lens refraction coating for Liquid Glass.
const LENS_COATING: [(f32, Color); 5] = [
    (0.0, color_rgba(255, 255, 255, 76)),
    (0.22, color_rgba(255, 255, 255, 12)),
    (0.48, color_rgba(255, 255, 255, 0)),
    (0.76, color_rgba(0, 0, 0, 24)),
    (1.0, color_rgba(255, 255, 255, 48)),
];

#[derive(Clone, Copy, PartialEq)]
pub struct MuellePalette {
    pub tint: Color,
    pub lens: bool,
    pub sheen: u8,
    pub rim: [u8; 4],
    pub shadow: Color,
    pub separator: Color,
    pub indicator: Color,
}

impl MuellePalette {
    pub fn resolve(material: GlassMaterial, dark_mode: bool) -> Self {
        Self::resolve_with_glass(material, dark_mode, true)
    }

    pub fn resolve_with_glass(material: GlassMaterial, dark_mode: bool, glass: bool) -> Self {
        let light = !dark_mode;
        let pick = |clear: Color, solid: Color| if glass { clear } else { solid };
        let tint = match (material, light) {
            (GlassMaterial::Standard, true) => {
                pick(color_rgba(255, 255, 255, 46), color_rgba(226, 226, 228, 245))
            }
            (GlassMaterial::Standard, false) => {
                pick(color_rgba(28, 28, 30, 82), color_rgba(44, 44, 46, 245))
            }
            (GlassMaterial::Frosted, true) => {
                pick(color_rgba(250, 251, 253, 104), color_rgba(236, 238, 242, 248))
            }
            (GlassMaterial::Frosted, false) => {
                pick(color_rgba(34, 38, 46, 144), color_rgba(40, 44, 52, 248))
            }
            (GlassMaterial::Clear, true) => {
                pick(color_rgba(255, 255, 255, 14), color_rgba(230, 234, 240, 235))
            }
            (GlassMaterial::Clear, false) => {
                pick(color_rgba(255, 255, 255, 14), color_rgba(38, 40, 46, 235))
            }
            (GlassMaterial::LiquidGlass, true) => {
                pick(color_rgba(245, 249, 255, 36), color_rgba(232, 236, 242, 245))
            }
            (GlassMaterial::LiquidGlass, false) => {
                pick(color_rgba(22, 28, 38, 68), color_rgba(34, 40, 50, 245))
            }
        };
        let (sheen, rim) = match (material, light) {
            (GlassMaterial::Standard, _) => (38, [150, 40, 30, 105]),
            (GlassMaterial::Frosted, true) => (46, [190, 60, 50, 135]),
            (GlassMaterial::Frosted, false) => (30, [115, 35, 28, 90]),
            (GlassMaterial::Clear, _) => (56, [235, 80, 60, 190]),
            (GlassMaterial::LiquidGlass, _) if !glass => (24, [160, 50, 35, 110]),
            (GlassMaterial::LiquidGlass, true) => (76, [245, 95, 25, 220]),
            (GlassMaterial::LiquidGlass, false) => (60, [220, 70, 20, 185]),
        };
        Self {
            tint,
            lens: material == GlassMaterial::LiquidGlass && glass,
            sheen,
            rim,
            shadow: if light {
                color_rgba(0, 0, 0, 56)
            } else {
                color_rgba(0, 0, 0, 96)
            },
            separator: if light {
                color_rgba(0, 0, 0, 56)
            } else {
                color_rgba(255, 255, 255, 64)
            },
            indicator: if light {
                color_rgba(36, 205, 65, 255)
            } else {
                color_rgba(48, 219, 91, 255)
            },
        }
    }
}

fn reflection_axis(pos: DockPosition) -> (Vector2, Vector2) {
    match pos {
        DockPosition::Bottom => (v2(0.0, 0.0), v2(0.0, 1.0)),
        DockPosition::Left => (v2(1.0, 0.0), v2(0.0, 0.0)),
        DockPosition::Right => (v2(0.0, 0.0), v2(1.0, 0.0)),
    }
}

/// Single-window Muelle-grade GPU glass + Direct2D Dock surface.
pub struct MuelleDockSurface {
    compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    _target: DesktopWindowTarget,
    root: ContainerVisual,

    // Glass pill layers (exact Muelle visual hierarchy)
    shadow_host: SpriteVisual,
    shadow: DropShadow,
    glass: ContainerVisual,
    outline: CompositionRoundedRectangleGeometry,
    rim: ShapeVisual,
    rim_geometry: CompositionRoundedRectangleGeometry,
    content_visual: SpriteVisual,

    // Direct2D SwapChain for crisp foreground icons, dots, dividers, tooltips & poof
    pub d2d_context: ID2D1DeviceContext,
    pub swap_chain: IDXGISwapChain1,
    target_bitmap: Option<ID2D1Bitmap1>,
    pub width: u32,
    pub height: u32,
    pub dpi: f32,
    bitmap_cache: HashMap<String, ID2D1Bitmap1>,

    // Material state cache
    cur_material: GlassMaterial,
    cur_dark: bool,
    cur_pos: DockPosition,
    cur_radius_px: f32,
}

impl MuelleDockSurface {
    pub fn new(
        gpu: &GpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
        dpi: f32,
        material: GlassMaterial,
        dark_mode: bool,
        pos: DockPosition,
    ) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        let scale = (dpi / 96.0).max(1.0);

        let compositor = Compositor::new()?;
        let interop: ICompositorInterop = compositor.cast()?;
        let desktop_interop: ICompositorDesktopInterop = compositor.cast()?;

        let target = unsafe { desktop_interop.CreateDesktopWindowTarget(hwnd, true)? };
        let graphics = unsafe { interop.CreateGraphicsDevice(&gpu.d2d_device)? };

        let d2d_context = unsafe {
            gpu.d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?
        };

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = unsafe {
            gpu.dxgi_factory
                .CreateSwapChainForComposition(&gpu.dxgi_device, &desc, None)?
        };

        let root = compositor.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        target.SetRoot(&root)?;

        let layers = root.Children()?;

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

        // 3. 4-stop diagonal specular rim ShapeVisual
        let rim = compositor.CreateShapeVisual()?;
        let rim_geometry = compositor.CreateRoundedRectangleGeometry()?;
        layers.InsertAtTop(&rim)?;

        // 4. Transparent SwapChain content visual strictly on top
        let comp_surface = unsafe { interop.CreateCompositionSurfaceForSwapChain(&swap_chain)? };
        let content_brush = compositor.CreateSurfaceBrushWithSurface(&comp_surface)?;
        let content_visual = compositor.CreateSpriteVisual()?;
        content_visual.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        content_visual.SetBrush(&content_brush)?;
        layers.InsertAtTop(&content_visual)?;

        let mut s = Self {
            compositor,
            graphics,
            _target: target,
            root,
            shadow_host,
            shadow,
            glass,
            outline,
            rim,
            rim_geometry,
            content_visual,
            d2d_context,
            swap_chain,
            target_bitmap: None,
            width: w,
            height: h,
            dpi: dpi.max(96.0),
            bitmap_cache: HashMap::new(),
            cur_material: material,
            cur_dark: dark_mode,
            cur_pos: pos,
            cur_radius_px: 0.0,
        };
        s.bind_backbuffer()?;
        s.rebuild_material(material, dark_mode, pos)?;
        Ok(s)
    }

    fn bind_backbuffer(&mut self) -> Result<()> {
        unsafe {
            let dxgi_surface: IDXGISurface = self.swap_chain.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self
                .d2d_context
                .CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props))?;
            self.d2d_context.SetTarget(&bmp);
            self.d2d_context.SetDpi(self.dpi, self.dpi);
            self.target_bitmap = Some(bmp);
            Ok(())
        }
    }

    pub fn resize(&mut self, width: u32, height: u32, dpi: f32) -> Result<()> {
        let w = width.max(1);
        let h = height.max(1);
        let dpi = dpi.max(96.0);
        if w == self.width && h == self.height && (dpi - self.dpi).abs() < 0.5 {
            return Ok(());
        }
        unsafe {
            self.d2d_context.SetTarget(None);
            self.target_bitmap = None;
            self.swap_chain
                .ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, Default::default())?;
            self.width = w;
            self.height = h;
            self.dpi = dpi;
            self.bind_backbuffer()?;
        }
        let scale = (dpi / 96.0).max(1.0);
        self.shadow.SetBlurRadius(22.0 * scale)?;
        self.shadow.SetOffset(v3(0.0, 8.0 * scale))?;
        self.cur_radius_px = 0.0; // force shadow mask rebuild at new DPI
        Ok(())
    }

    /// Rebuilds the Muelle glass layers whenever Material, Light/Dark theme, or Dock edge changes.
    pub fn ensure_material(
        &mut self,
        material: GlassMaterial,
        dark_mode: bool,
        pos: DockPosition,
    ) {
        if material != self.cur_material || dark_mode != self.cur_dark || pos != self.cur_pos {
            let _ = self.rebuild_material(material, dark_mode, pos);
        }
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

        let pal = MuellePalette::resolve(material, dark_mode);
        let c = &self.compositor;
        let scale = (self.dpi / 96.0).max(1.0);
        let stroke = scale.max(1.0);

        // Update DropShadow color
        self.shadow.SetColor(pal.shadow)?;

        // Rebuild glass fill layers (HostBackdropBrush -> Tint -> Lens Coating -> Sheen)
        let children = self.glass.Children()?;
        children.RemoveAll()?;

        let mut fills: Vec<CompositionBrush> = Vec::with_capacity(4);
        if let Ok(backdrop) = c.CreateHostBackdropBrush() {
            fills.push(backdrop.cast()?);
        }
        fills.push(c.CreateColorBrushWithColor(pal.tint)?.cast()?);

        if pal.lens {
            let coating = c.CreateLinearGradientBrush()?;
            let (start, end) = reflection_axis(pos);
            coating.SetStartPoint(start)?;
            coating.SetEndPoint(end)?;
            let stops = coating.ColorStops()?;
            for (at, col) in LENS_COATING {
                stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(at, col)?)?;
            }
            fills.push(coating.cast()?);
        }

        if pal.sheen > 0 {
            let sheen = c.CreateLinearGradientBrush()?;
            let (start, end) = reflection_axis(if pal.lens { pos } else { DockPosition::Bottom });
            sheen.SetStartPoint(start)?;
            sheen.SetEndPoint(end)?;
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

        // Rebuild 4-stop diagonal specular rim ShapeVisual (exact Muelle rim!)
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

    /// Updates the glass plate, shadow, and diagonal rim bounds in **physical pixels** on the GPU compositor!
    pub fn update_glass_plate(
        &mut self,
        left_px: f32,
        top_px: f32,
        width_px: f32,
        height_px: f32,
        radius_px: f32,
        visible: bool,
    ) {
        let _ = self.shadow_host.SetIsVisible(visible);
        let _ = self.glass.SetIsVisible(visible);
        let _ = self.rim.SetIsVisible(visible);
        if !visible || width_px <= 2.0 || height_px <= 2.0 {
            return;
        }

        let scale = (self.dpi / 96.0).max(1.0);
        let stroke = scale.max(1.0);
        let size = v2(width_px, height_px);
        let offset = v3(left_px, top_px);

        // Rebuild nine-grid rounded shadow mask only when corner radius changes meaningfully
        if (radius_px - self.cur_radius_px).abs() > 0.75 {
            if let Ok(mask_brush) = self.build_rounded_shadow_mask(radius_px) {
                if let Ok(nine) = self.compositor.CreateNineGridBrush() {
                    let _ = nine.SetSource(&mask_brush);
                    let _ = nine.SetInsets(radius_px.ceil() + 1.0);
                    let _ = self.shadow.SetMask(&nine);
                    self.cur_radius_px = radius_px;
                }
            }
        }

        let _ = self.shadow_host.SetOffset(offset);
        let _ = self.shadow_host.SetSize(size);

        let _ = self.glass.SetOffset(offset);
        let _ = self.glass.SetSize(size);
        let _ = self.outline.SetSize(size);
        let _ = self.outline.SetCornerRadius(v2(radius_px, radius_px));

        let _ = self.rim.SetOffset(offset);
        let _ = self.rim.SetSize(size);
        let _ = self
            .rim_geometry
            .SetSize(v2((width_px - stroke).max(1.0), (height_px - stroke).max(1.0)));
        let _ = self
            .rim_geometry
            .SetCornerRadius(v2((radius_px - stroke * 0.5).max(1.0), (radius_px - stroke * 0.5).max(1.0)));

        let _ = (&self.root, &self.content_visual);
    }

    /// Muelle's minimal nine-grid rounded mask (`2*radius + 2` square) so DropShadow stretches cleanly.
    fn build_rounded_shadow_mask(&self, radius: f32) -> Result<CompositionSurfaceBrush> {
        let side = ((2.0 * radius).ceil() + 2.0).max(8.0);
        let surface = self.graphics.CreateDrawingSurface(
            Size {
                Width: side,
                Height: side,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        unsafe {
            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            dc.SetDpi(96.0, 96.0);
            let clear = D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            };
            dc.Clear(Some(&clear));
            let white = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                None,
            )?;
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: offset.x as f32,
                    top: offset.y as f32,
                    right: offset.x as f32 + side,
                    bottom: offset.y as f32 + side,
                },
                radiusX: radius,
                radiusY: radius,
            };
            dc.FillRoundedRectangle(&rr, &white);
            interop.EndDraw()?;
        }
        self.compositor.CreateSurfaceBrushWithSurface(&surface)
    }

    pub fn present(&self, vsync: bool) {
        unsafe {
            let _ = self
                .swap_chain
                .Present(if vsync { 1 } else { 0 }, Default::default());
        }
    }

    pub fn upload_bitmap_cached(&mut self, key: &str, img: &IconImage) -> Option<ID2D1Bitmap1> {
        if let Some(existing) = self.bitmap_cache.get(key) {
            return Some(existing.clone());
        }
        let bmp = self.create_bitmap(img)?;
        self.bitmap_cache.insert(key.to_string(), bmp.clone());
        Some(bmp)
    }

    pub fn invalidate_bitmap(&mut self, key: &str) {
        self.bitmap_cache.remove(key);
    }

    pub fn create_bitmap(&self, img: &IconImage) -> Option<ID2D1Bitmap1> {
        if img.width == 0
            || img.height == 0
            || img.premul_bgra.len() < (img.width * img.height * 4) as usize
        {
            return None;
        }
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
        let size = D2D_SIZE_U {
            width: img.width,
            height: img.height,
        };
        unsafe {
            self.d2d_context
                .CreateBitmap(
                    size,
                    Some(img.premul_bgra.as_ptr() as *const _),
                    img.width * 4,
                    &props,
                )
                .ok()
        }
    }
}
