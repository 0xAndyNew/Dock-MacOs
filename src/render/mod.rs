pub mod glass;
pub mod menubar_renderer;
pub mod muelle_scene;
pub mod muelle_surface;
pub mod popover_renderer;

use crate::platform::icon_extractor::IconImage;
use crate::platform::to_wide;
use std::collections::HashMap;
use windows::core::{Interface, Result, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_FACTORY_TYPE_SINGLE_THREADED,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// Shared Direct3D11 / Direct2D / DirectWrite GPU device factories (lightweight, shared across all windows).
pub struct GpuContext {
    pub d3d_device: ID3D11Device,
    pub dxgi_device: IDXGIDevice,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_factory: ID2D1Factory1,
    pub d2d_device: ID2D1Device,
    pub dwrite_factory: IDWriteFactory,
}

impl GpuContext {
    pub fn new() -> Result<Self> {
        unsafe {
            let feature_levels = [D3D_FEATURE_LEVEL_11_0];
            let mut d3d_device = None;
            let hw_res = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                None,
            );
            if hw_res.is_err() || d3d_device.is_none() {
                d3d_device = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                )?;
            }
            let d3d_device = d3d_device.ok_or_else(|| {
                windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
            })?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let dxgi_adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter.GetParent()?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi_device)?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            Ok(Self {
                d3d_device,
                dxgi_device,
                dxgi_factory,
                d2d_factory,
                d2d_device,
                dwrite_factory,
            })
        }
    }

    pub fn create_text_format(
        &self,
        family: &str,
        weight: DWRITE_FONT_WEIGHT,
        size: f32,
    ) -> Result<IDWriteTextFormat> {
        let fam = to_wide(family);
        let locale = to_wide("en-us");
        unsafe {
            self.dwrite_factory.CreateTextFormat(
                PCWSTR(fam.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )
        }
    }
}

/// Hardware-accelerated per-pixel alpha DirectComposition + Direct2D rendering target for an HWND.
pub struct CompositionSurface {
    pub d2d_context: ID2D1DeviceContext,
    pub swap_chain: IDXGISwapChain1,
    pub dcomp_device: IDCompositionDevice,
    pub _dcomp_target: IDCompositionTarget,
    pub _dcomp_visual: IDCompositionVisual,
    pub target_bitmap: Option<ID2D1Bitmap1>,
    pub width: u32,
    pub height: u32,
    pub dpi: f32,
    bitmap_cache: HashMap<String, ID2D1Bitmap1>,
}

impl CompositionSurface {
    pub fn new(gpu: &GpuContext, hwnd: HWND, width: u32, height: u32, dpi: f32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);

        unsafe {
            let d2d_context = gpu
                .d2d_device
                .CreateDeviceContext(windows::Win32::Graphics::Direct2D::D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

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

            let swap_chain = gpu
                .dxgi_factory
                .CreateSwapChainForComposition(&gpu.dxgi_device, &desc, None)?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&gpu.dxgi_device)?;
            let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let dcomp_visual = dcomp_device.CreateVisual()?;
            dcomp_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;

            let mut surface = Self {
                d2d_context,
                swap_chain,
                dcomp_device,
                _dcomp_target: dcomp_target,
                _dcomp_visual: dcomp_visual,
                target_bitmap: None,
                width: w,
                height: h,
                dpi: dpi.max(96.0),
                bitmap_cache: HashMap::new(),
            };
            surface.bind_backbuffer()?;
            Ok(surface)
        }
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
            self.swap_chain.ResizeBuffers(
                2,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                Default::default(),
            )?;
            self.width = w;
            self.height = h;
            self.dpi = dpi;
            self.bind_backbuffer()?;
            self.dcomp_device.Commit()?;
            Ok(())
        }
    }

    pub fn present(&self, vsync: bool) {
        unsafe {
            let _ = self.swap_chain.Present(if vsync { 1 } else { 0 }, Default::default());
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
        if img.width == 0 || img.height == 0 || img.premul_bgra.len() < (img.width * img.height * 4) as usize {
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
        let size = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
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
