use crate::shared::{
    apply_text_glow, game_clip_to_scissor_in, presentation_viewport, rasterize_text_with_cache,
    validate_rgba, viewport_to_virtual_point,
};
use crate::{FontFallback, PresentationScale, RenderCommand, TextGlow, TextStyleSpan, TextureHandle, TextureId};
use ab_glyph::FontArc;
use ethornell_core::{EthornellError, NativeBlendPath, Result, classify_native_blend};
use ethornell_image::DecodedImage;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBuffer, MTLClearColor, MTLColorWriteMask,
    MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLDrawable, MTLLibrary, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion,
    MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLResourceOptions, MTLSamplerAddressMode, MTLSamplerDescriptor,
    MTLSamplerMinMagFilter, MTLSamplerState, MTLScissorRect, MTLSize, MTLStorageMode,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage, MTLLoadAction,
};
use objc2_quartz_core::{CALayer, CAMetalDrawable, CAMetalLayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::ptr::NonNull;
#[cfg(feature = "desktop-window")]
use std::sync::Arc;
#[cfg(feature = "desktop-window")]
use winit::window::Window;

const METAL_SHADER_SOURCE: &str = include_str!("metal_shaders.metal");
const MAX_TEXTURE_DIMENSION_2D: u32 = 16_384;
const VERTEX_BUFFER_SLOTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenFilter {
    pub mode: i32,
    pub color: i32,
    pub level: i32,
    pub shift: i32,
    pub mask: Option<TextureId>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FilterUniform {
    viewport: [f32; 4],
    color: [i32; 4],
    settings: [i32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    texcoord: [f32; 2],
    opacity: f32,
    ignore_source_alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ClearColor {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

impl ClearColor {
    const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    fn to_mtl(self) -> MTLClearColor {
        MTLClearColor {
            red: self.r,
            green: self.g,
            blue: self.b,
            alpha: self.a,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativePipelineKind {
    Alpha,
    Replace,
    Additive,
    Subtractive,
    ConstantInterpolation,
}

fn native_pipeline_kind(blend_mode: i32, opacity: f32, texture_opaque: bool) -> NativePipelineKind {
    match classify_native_blend(blend_mode) {
        NativeBlendPath::DefaultCopy if opacity >= 0.999 && texture_opaque => {
            NativePipelineKind::Replace
        }
        NativeBlendPath::Additive => NativePipelineKind::Additive,
        NativeBlendPath::Subtractive => NativePipelineKind::Subtractive,
        NativeBlendPath::ConstantInterpolation => NativePipelineKind::ConstantInterpolation,
        NativeBlendPath::DefaultCopy | NativeBlendPath::Unrecovered(_) => NativePipelineKind::Alpha,
    }
}

fn backing_text_scale(x: f32, y: f32) -> f32 {
    (x.max(y).clamp(1.0, 2.0) * 8.0).ceil() / 8.0
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TextCacheKey {
    text: String,
    size_bits: u32,
    line_height_bits: Option<u32>,
    color_bits: [u32; 4],
    styles: Vec<TextStyleSpan>,
    glow: Option<TextGlow>,
}

impl TextCacheKey {
    fn new(
        text: &str,
        size: f32,
        line_height: Option<f32>,
        color: [f32; 4],
        styles: &[TextStyleSpan],
        glow: Option<TextGlow>,
    ) -> Self {
        Self {
            text: text.to_string(),
            size_bits: size.to_bits(),
            line_height_bits: line_height.map(f32::to_bits),
            color_bits: color.map(f32::to_bits),
            styles: styles.to_vec(),
            glow,
        }
    }
}

type DrawItem = (
    TextureId,
    std::ops::Range<u32>,
    Option<(u32, u32, u32, u32)>,
    NativePipelineKind,
    f32,
    bool,
);

struct TextureRecord {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    width: u32,
    height: u32,
    opaque: bool,
    render_target: bool,
    content_revision: u64,
}

struct MovieYuv {
    output: TextureHandle,
    planes: [Retained<ProtocolObject<dyn MTLTexture>>; 3],
}

struct ScreenFilterTargets {
    size: (u32, u32),
    textures: [Retained<ProtocolObject<dyn MTLTexture>>; 2],
}

/// Independent native macOS Apple Metal 2D renderer.
///
/// Renders directly via `MTLDevice`, `MTLCommandQueue`, MSL shaders, and a
/// viewport-sized `CAMetalLayer` sublayer without `wgpu` or `wgpu-hal`.
pub struct Renderer<'w> {
    adapter_name: String,
    presentation_scale: PresentationScale,
    present_pending: bool,
    logical_scene: Option<TextureHandle>,
    logical_stamp: Option<(ClearColor, Vec<(RenderCommand, Option<u64>)>)>,
    gpu_submissions: u64,
    presentations: u64,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    root_layer: Retained<CALayer>,
    metal_layer: Retained<CAMetalLayer>,
    surface_width: u32,
    surface_height: u32,
    layer_backing_rect: (u32, u32, u32, u32),
    last_root_bounds: Option<CGRect>,
    clear_color: ClearColor,
    alpha_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    replace_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    additive_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    subtractive_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    constant_interpolation_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    screen_filter_bgra_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    crossfade_rgba_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    movie_yuv_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    linear_sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    nearest_sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    textures: BTreeMap<TextureId, TextureRecord>,
    text_cache: BTreeMap<TextCacheKey, TextureHandle>,
    next_texture_id: TextureId,
    commands: Vec<RenderCommand>,
    font: FontArc,
    font_fallback: FontFallback,
    virtual_width: f32,
    virtual_height: f32,
    surface_suspended: bool,
    surface_config_pending: bool,
    vertex_buffers: [Option<(Retained<ProtocolObject<dyn MTLBuffer>>, usize)>; VERTEX_BUFFER_SLOTS],
    screen_filters: BTreeMap<TextureId, ScreenFilter>,
    screen_filter_targets: Option<ScreenFilterTargets>,
    movie_yuv: Option<MovieYuv>,
    #[cfg(feature = "desktop-window")]
    _window: Option<Arc<dyn Window>>,
    _marker: PhantomData<&'w ()>,
}

impl Drop for Renderer<'_> {
    fn drop(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.metal_layer.removeFromSuperlayer();
        CATransaction::commit();
    }
}

impl<'w> Renderer<'w> {
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    #[cfg(feature = "desktop-window")]
    pub async fn new(window: Arc<dyn Window>) -> Result<Self> {
        Self::new_with_font(window, crate::load_system_cjk_font()?).await
    }

    #[cfg(feature = "desktop-window")]
    pub async fn new_with_font(window: Arc<dyn Window>, font: FontArc) -> Result<Self> {
        let size = window.surface_size();
        let handle = window
            .window_handle()
            .map_err(|err| EthornellError::Other(format!("window handle failed: {err}")))?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return Err(EthornellError::Other(
                "native Metal renderer requires an AppKit NSView window handle".into(),
            ));
        };
        let ns_view_ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        // SAFETY: winit guarantees ns_view is a valid live NSView on the main thread.
        let ns_view: &NSView = unsafe {
            ns_view_ptr
                .as_ref()
                .ok_or_else(|| EthornellError::Other("null AppKit NSView".into()))?
        };
        let mut renderer = Self::from_ns_view(ns_view, size.width, size.height, font)?;
        renderer._window = Some(window);
        Ok(renderer)
    }

    fn from_ns_view(ns_view: &NSView, width: u32, height: u32, font: FontArc) -> Result<Self> {
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        let device = MTLCreateSystemDefaultDevice()
            .ok_or_else(|| EthornellError::Other("no Apple Metal device available".into()))?;
        let adapter_name = device.name().to_string();
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| EthornellError::Other("failed to create Metal command queue".into()))?;
        tracing::info!(
            backend = "NativeMetal",
            adapter = %adapter_name,
            "selected native Apple Metal graphics device (independent of wgpu)"
        );

        let library = compile_shader_library(&device)?;
        let pipelines = build_pipelines(&device, &library)?;
        let linear_sampler = create_sampler(&device, MTLSamplerMinMagFilter::Linear)?;
        let nearest_sampler = create_sampler(&device, MTLSamplerMinMagFilter::Nearest)?;

        ns_view.setWantsLayer(true);
        let root_layer = ns_view
            .layer()
            .ok_or_else(|| EthornellError::Other("NSView has no backing CALayer".into()))?;
        let metal_layer = CAMetalLayer::new();
        configure_layers(&device, &root_layer, &metal_layer)?;

        let mut renderer = Self {
            adapter_name,
            presentation_scale: PresentationScale::Fit,
            present_pending: true,
            logical_scene: None,
            logical_stamp: None,
            gpu_submissions: 0,
            presentations: 0,
            device,
            queue,
            root_layer,
            metal_layer,
            surface_width: width,
            surface_height: height,
            layer_backing_rect: (0, 0, width, height),
            last_root_bounds: None,
            clear_color: ClearColor::BLACK,
            alpha_pipeline: pipelines.alpha,
            replace_pipeline: pipelines.replace,
            additive_pipeline: pipelines.additive,
            subtractive_pipeline: pipelines.subtractive,
            constant_interpolation_pipeline: pipelines.constant_interpolation,
            screen_filter_bgra_pipeline: pipelines.screen_filter_bgra,
            crossfade_rgba_pipeline: pipelines.crossfade_rgba,
            movie_yuv_pipeline: pipelines.movie_yuv,
            linear_sampler,
            nearest_sampler,
            textures: BTreeMap::new(),
            text_cache: BTreeMap::new(),
            next_texture_id: 1,
            commands: Vec::new(),
            font,
            font_fallback: FontFallback::default(),
            virtual_width: 1280.0,
            virtual_height: 720.0,
            surface_suspended: false,
            surface_config_pending: true,
            vertex_buffers: [None, None, None],
            screen_filters: BTreeMap::new(),
            screen_filter_targets: None,
            movie_yuv: None,
            #[cfg(feature = "desktop-window")]
            _window: None,
            _marker: PhantomData,
        };
        renderer.sync_metal_layer_geometry();
        renderer.surface_config_pending = false;
        Ok(renderer)
    }

    pub fn set_presentation_scale(&mut self, scale: PresentationScale) {
        if self.presentation_scale != scale {
            self.presentation_scale = scale;
            self.surface_config_pending = true;
            self.present_pending = true;
        }
    }

    fn viewport(&self) -> (f32, f32, f32, f32) {
        presentation_viewport(
            self.presentation_scale,
            self.surface_width as f32,
            self.surface_height as f32,
            self.virtual_width,
            self.virtual_height,
        )
    }

    fn drawable_viewport(&self) -> (f32, f32, f32, f32) {
        let (sx, sy, ox, oy) = self.viewport();
        let (lx, ly, _, _) = self.layer_backing_rect;
        (sx, sy, ox - lx as f32, oy - ly as f32)
    }

    fn sync_metal_layer_geometry(&mut self) {
        let rect = compute_layer_backing_rect(
            self.presentation_scale,
            self.surface_width,
            self.surface_height,
            self.virtual_width,
            self.virtual_height,
        );
        self.layer_backing_rect = rect;
        let (lx, ly, lw, lh) = rect;

        let root_bounds = self.root_layer.bounds();
        self.last_root_bounds = Some(root_bounds);
        let (frame, contents_scale) = if root_bounds.size.width > 0.0 && root_bounds.size.height > 0.0
        {
            let scale_x_pt = root_bounds.size.width / self.surface_width.max(1) as f64;
            let scale_y_pt = root_bounds.size.height / self.surface_height.max(1) as f64;
            let fx = root_bounds.origin.x + lx as f64 * scale_x_pt;
            let fw = lw as f64 * scale_x_pt;
            let fh = lh as f64 * scale_y_pt;
            let fy = if self.root_layer.isGeometryFlipped() {
                root_bounds.origin.y + ly as f64 * scale_y_pt
            } else {
                root_bounds.origin.y
                    + self.surface_height.saturating_sub(ly + lh) as f64 * scale_y_pt
            };
            let backing_scale = (self.surface_width as f64 / root_bounds.size.width)
                .max(self.surface_height as f64 / root_bounds.size.height)
                .max(1.0);
            (
                CGRect::new(CGPoint::new(fx, fy), CGSize::new(fw, fh)),
                backing_scale,
            )
        } else {
            let backing_scale = self.root_layer.contentsScale().max(1.0);
            (
                CGRect::new(
                    CGPoint::new(lx as f64 / backing_scale, ly as f64 / backing_scale),
                    CGSize::new(lw as f64 / backing_scale, lh as f64 / backing_scale),
                ),
                backing_scale,
            )
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.metal_layer.setContentsScale(contents_scale);
        self.metal_layer.setFrame(frame);
        self.metal_layer
            .setDrawableSize(CGSize::new(lw as f64, lh as f64));
        CATransaction::commit();

        tracing::trace!(
            surface = ?(self.surface_width, self.surface_height),
            layer_px = ?rect,
            contents_scale,
            "configured native CAMetalLayer viewport"
        );
    }

    pub fn set_virtual_size(&mut self, width: f32, height: f32) {
        let (width, height) = (width.max(1.0), height.max(1.0));
        if (self.virtual_width, self.virtual_height) != (width, height) {
            self.virtual_width = width;
            self.virtual_height = height;
            self.surface_config_pending = true;
            self.present_pending = true;
        }
    }

    pub fn surface_size(&self) -> (u32, u32) {
        (self.surface_width, self.surface_height)
    }

    pub fn graphics_memory_metric(&self) -> i32 {
        let side = u64::from(MAX_TEXTURE_DIMENSION_2D);
        side.saturating_mul(side).min(i32::MAX as u64) as i32
    }

    pub fn game_to_surface_rect(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> (f32, f32, f32, f32) {
        let (scale_x, scale_y, offset_x, offset_y) = self.viewport();
        (
            offset_x + x * scale_x,
            offset_y + y * scale_y,
            width * scale_x,
            height * scale_y,
        )
    }

    pub fn surface_to_game_point(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (scale_x, scale_y, offset_x, offset_y) = self.viewport();
        viewport_to_virtual_point(
            x,
            y,
            (scale_x, scale_y, offset_x, offset_y),
            self.virtual_width,
            self.virtual_height,
        )
    }

    pub fn release_movie_yuv(&mut self) {
        if let Some(movie) = self.movie_yuv.take() {
            self.remove_texture(movie.output.id);
        }
    }

    pub fn upload_movie_yuv420(
        &mut self,
        width: u32,
        height: u32,
        planes: [&[u8]; 3],
        strides: [usize; 3],
    ) -> Result<TextureHandle> {
        self.check_gpu()?;
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        if width % 2 != 0 || height % 2 != 0 {
            return Err(EthornellError::Other("invalid YUV420 dimensions".into()));
        }
        let sizes = [(width, height), (width / 2, height / 2), (width / 2, height / 2)];
        for ((data, stride), (w, h)) in planes.into_iter().zip(strides).zip(sizes) {
            let needed = stride
                .checked_mul(h as usize - 1)
                .and_then(|n| n.checked_add(w as usize));
            if stride < w as usize
                || u32::try_from(stride).is_err()
                || needed.is_none_or(|bytes| bytes > data.len())
            {
                return Err(EthornellError::Other("invalid YUV420 plane layout".into()));
            }
        }

        if self
            .movie_yuv
            .as_ref()
            .is_none_or(|movie| movie.output.width != width || movie.output.height != height)
        {
            self.release_movie_yuv();
            let plane_textures = [
                create_texture(
                    &self.device,
                    sizes[0].0,
                    sizes[0].1,
                    MTLPixelFormat::R8Uint,
                    MTLStorageMode::Shared,
                    MTLTextureUsage::ShaderRead,
                )?,
                create_texture(
                    &self.device,
                    sizes[1].0,
                    sizes[1].1,
                    MTLPixelFormat::R8Uint,
                    MTLStorageMode::Shared,
                    MTLTextureUsage::ShaderRead,
                )?,
                create_texture(
                    &self.device,
                    sizes[2].0,
                    sizes[2].1,
                    MTLPixelFormat::R8Uint,
                    MTLStorageMode::Shared,
                    MTLTextureUsage::ShaderRead,
                )?,
            ];
            let id = self.allocate_texture_id()?;
            let output_tex = create_texture(
                &self.device,
                width,
                height,
                MTLPixelFormat::RGBA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            self.textures.insert(
                id,
                TextureRecord {
                    texture: output_tex,
                    width,
                    height,
                    opaque: true,
                    render_target: true,
                    content_revision: 0,
                },
            );
            self.movie_yuv = Some(MovieYuv {
                output: TextureHandle { id, width, height },
                planes: plane_textures,
            });
        }

        let movie = self.movie_yuv.as_ref().unwrap();
        for i in 0..3 {
            let (w, h) = sizes[i];
            upload_texture_bytes(&movie.planes[i], w, h, planes[i], strides[i]);
        }
        let output_id = movie.output.id;
        let output_handle = movie.output.clone();
        autoreleasepool(|_| -> Result<()> {
            let cmd = self.queue.commandBuffer().ok_or_else(|| {
                EthornellError::Other("failed to create Metal command buffer for movie YUV".into())
            })?;
            let pass_desc =
                make_render_pass_descriptor(&self.textures[&output_id].texture, MTLLoadAction::Clear, ClearColor::BLACK);
            let encoder = cmd.renderCommandEncoderWithDescriptor(&pass_desc).ok_or_else(|| {
                EthornellError::Other("failed to create Metal encoder for movie YUV".into())
            })?;
            encoder.setRenderPipelineState(&self.movie_yuv_pipeline);
            unsafe {
                encoder.setFragmentTexture_atIndex(Some(&*movie.planes[0]), 0);
                encoder.setFragmentTexture_atIndex(Some(&*movie.planes[1]), 1);
                encoder.setFragmentTexture_atIndex(Some(&*movie.planes[2]), 2);
                encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            encoder.endEncoding();
            cmd.commit();
            Ok(())
        })?;
        self.gpu_submissions += 1;
        if let Some(record) = self.textures.get_mut(&output_id) {
            record.content_revision = record.content_revision.wrapping_add(1);
        }
        self.present_pending = true;
        tracing::trace!(width, height, "converted MPEG YUV420 on native Metal");
        Ok(output_handle)
    }

    pub fn insert_rgba(&mut self, image: &DecodedImage) -> Result<TextureHandle> {
        self.insert_rgba_with_opaque(image, None)
    }

    pub fn insert_opaque_rgba(&mut self, image: &DecodedImage) -> Result<TextureHandle> {
        self.insert_rgba_with_opaque(image, Some(true))
    }

    fn insert_rgba_with_opaque(
        &mut self,
        image: &DecodedImage,
        known_opaque: Option<bool>,
    ) -> Result<TextureHandle> {
        self.check_gpu()?;
        validate_rgba(image)?;
        validate_surface_size(image.width, image.height, MAX_TEXTURE_DIMENSION_2D)?;
        let id = self.allocate_texture_id()?;
        let record = self.create_texture_record(image, known_opaque)?;
        self.textures.insert(id, record);
        Ok(TextureHandle {
            id,
            width: image.width,
            height: image.height,
        })
    }

    pub fn update_rgba(
        &mut self,
        handle: &TextureHandle,
        image: &DecodedImage,
    ) -> Result<TextureHandle> {
        self.update_rgba_with_opaque(handle, image, None)
    }

    pub fn update_opaque_rgba(
        &mut self,
        handle: &TextureHandle,
        image: &DecodedImage,
    ) -> Result<TextureHandle> {
        self.update_rgba_with_opaque(handle, image, Some(true))
    }

    fn update_rgba_with_opaque(
        &mut self,
        handle: &TextureHandle,
        image: &DecodedImage,
        known_opaque: Option<bool>,
    ) -> Result<TextureHandle> {
        self.check_gpu()?;
        validate_rgba(image)?;
        validate_surface_size(image.width, image.height, MAX_TEXTURE_DIMENSION_2D)?;
        let can_reuse = self.textures.get(&handle.id).is_some_and(|record| {
            record.width == image.width
                && record.height == image.height
                && !record.render_target
        });
        if can_reuse {
            let record = self
                .textures
                .get_mut(&handle.id)
                .ok_or_else(|| EthornellError::Parse("unknown texture handle".into()))?;
            upload_texture_bytes(
                &record.texture,
                image.width,
                image.height,
                &image.rgba,
                image.width as usize * 4,
            );
            record.content_revision = record.content_revision.wrapping_add(1);
            record.opaque = known_opaque.unwrap_or_else(|| is_rgba_opaque(&image.rgba));
        } else {
            let mut record = self.create_texture_record(image, known_opaque)?;
            record.content_revision = self
                .textures
                .get(&handle.id)
                .map_or(0, |old| old.content_revision.wrapping_add(1));
            self.textures.insert(handle.id, record);
        }
        self.present_pending = true;
        Ok(TextureHandle {
            id: handle.id,
            width: image.width,
            height: image.height,
        })
    }

    pub fn remove_texture(&mut self, texture: TextureId) {
        self.present_pending |= self.textures.remove(&texture).is_some();
        self.text_cache.retain(|_, handle| handle.id != texture);
    }

    pub fn check_gpu(&self) -> Result<()> {
        Ok(())
    }

    pub fn supports_screen_filters(&self) -> bool {
        true
    }

    pub fn set_screen_filters(&mut self, filters: BTreeMap<TextureId, ScreenFilter>) {
        if self.screen_filters == filters {
            return;
        }
        self.present_pending = true;
        if filters.is_empty() {
            self.screen_filter_targets = None;
        }
        self.screen_filters = filters;
    }

    pub fn compose_crossfade(
        &mut self,
        previous: Option<&TextureHandle>,
        primary: &TextureHandle,
        secondary: &TextureHandle,
        format: i32,
        level: i32,
    ) -> Result<TextureHandle> {
        let (width, height) = (primary.width, primary.height);
        if (width, height) != (secondary.width, secondary.height) {
            return Err(EthornellError::Other("GPU crossfade size mismatch".into()));
        }
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        if !self.textures.contains_key(&primary.id) || !self.textures.contains_key(&secondary.id) {
            return Err(EthornellError::Other(
                "missing crossfade source texture".into(),
            ));
        }
        let id = if let Some(handle) = previous {
            handle.id
        } else {
            self.allocate_texture_id()?
        };
        let revision = self
            .textures
            .get(&id)
            .map_or(0, |old| old.content_revision.wrapping_add(1));
        let suitable_target = self.textures.get(&id).is_some_and(|record| {
            (record.width, record.height) == (width, height) && record.render_target
        });
        if !suitable_target {
            let texture = create_texture(
                &self.device,
                width,
                height,
                MTLPixelFormat::RGBA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            self.textures.insert(
                id,
                TextureRecord {
                    texture,
                    width,
                    height,
                    opaque: false,
                    render_target: true,
                    content_revision: 0,
                },
            );
        }

        let uniform = FilterUniform {
            viewport: [0.0; 4],
            color: [(format >> 16) & 255, (format >> 8) & 255, format & 255, 0],
            settings: [-2, level, 0, 1],
        };
        autoreleasepool(|_| -> Result<()> {
            let cmd = self.queue.commandBuffer().ok_or_else(|| {
                EthornellError::Other("failed to create Metal command buffer for crossfade".into())
            })?;
            encode_screen_filter_pass(
                &cmd,
                &self.crossfade_rgba_pipeline,
                &self.textures[&primary.id].texture,
                &self.textures[&secondary.id].texture,
                &self.textures[&id].texture,
                &uniform,
            )?;
            cmd.commit();
            Ok(())
        })?;
        self.gpu_submissions += 1;
        if let Some(record) = self.textures.get_mut(&id) {
            record.content_revision = revision;
        }
        self.present_pending = true;
        tracing::trace!(width, height, "encoded sprite crossfade on native Metal");
        Ok(TextureHandle { id, width, height })
    }

    pub fn invalidate_presentation(&mut self) {
        self.surface_config_pending = true;
        self.present_pending = true;
    }

    pub fn needs_present(&self) -> bool {
        self.present_pending
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Err(err) = self.try_resize(width, height) {
            tracing::warn!(%err, "renderer resize rejected");
        }
    }

    pub fn try_resize(&mut self, width: u32, height: u32) -> Result<()> {
        if width == 0 || height == 0 {
            self.surface_suspended = true;
            return Ok(());
        }
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        if self.surface_suspended || (width, height) != self.surface_size() {
            self.surface_width = width;
            self.surface_height = height;
            self.surface_config_pending = true;
            self.present_pending = true;
        }
        self.surface_suspended = false;
        Ok(())
    }

    pub fn submit(&mut self, commands: &[RenderCommand]) {
        if self.commands == commands {
            return;
        }
        self.present_pending = true;
        self.commands.clear();
        for command in commands {
            if let RenderCommand::Clear { color } = command {
                self.clear_color = ClearColor {
                    r: color[0] as f64,
                    g: color[1] as f64,
                    b: color[2] as f64,
                    a: color[3] as f64,
                };
            }
            self.commands.push(command.clone());
        }
    }

    pub fn presentation_counts(&self) -> (u64, u64) {
        (self.gpu_submissions, self.presentations)
    }

    pub fn render(&mut self) -> Result<()> {
        self.present_pending = true;
        self.check_gpu()?;
        if self.surface_suspended {
            return Ok(());
        }
        let bounds_changed = self.last_root_bounds != Some(self.root_layer.bounds());
        if std::mem::take(&mut self.surface_config_pending) || bounds_changed {
            self.sync_metal_layer_geometry();
        }
        let (_, _, drawable_w, drawable_h) = self.layer_backing_rect;
        let drawable_viewport = self.drawable_viewport();

        let mut draw_items = Vec::new();
        let mut frame_vertices = Vec::<Vertex>::new();
        let mut active_text_keys = BTreeSet::new();
        let mut draw_commands: Vec<_> = self
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::DrawTexture { z, .. } => Some((*z, command.clone())),
                RenderCommand::DrawText { z, .. } => Some((*z, command.clone())),
                RenderCommand::Clear { .. } => None,
            })
            .collect();
        draw_commands.sort_by_key(|(z, _)| *z);
        let (scale_x, scale_y, _, _) = self.viewport();
        let text_raster_scale = backing_text_scale(scale_x, scale_y);
        let scene = self.prepare_logical_scene(&draw_commands, scale_x, scale_y)?;

        let scene_split = scene.as_ref().map_or(0, |(_, split)| *split);
        let scene_stamp = scene.as_ref().map(|_| {
            let layers = draw_commands[..scene_split]
                .iter()
                .map(|(_, command)| {
                    let revision = match command {
                        RenderCommand::DrawTexture { texture, .. } => {
                            self.textures.get(texture).map(|record| record.content_revision)
                        }
                        _ => None,
                    };
                    (command.clone(), revision)
                })
                .collect::<Vec<_>>();
            (self.clear_color, layers)
        });
        let refresh_scene = scene_stamp.is_some() && scene_stamp != self.logical_stamp;

        let mut logical_vertex_end = 0u32;
        for (index, (_, command)) in draw_commands.into_iter().enumerate() {
            let logical = index < scene_split;
            if logical && !refresh_scene {
                continue;
            }
            let (
                texture,
                x,
                y,
                width,
                height,
                src_x,
                src_y,
                src_width,
                src_height,
                opacity,
                ignore_source_alpha,
                blend_mode,
                rotation_degrees,
                destination_quad,
                linear_sampling,
                clip,
            ) = match command {
                RenderCommand::DrawTexture {
                    texture,
                    x,
                    y,
                    width,
                    height,
                    src_x,
                    src_y,
                    src_width,
                    src_height,
                    opacity,
                    ignore_source_alpha,
                    blend_mode,
                    rotation_degrees,
                    destination_quad,
                    linear_sampling,
                    clip,
                    ..
                } => {
                    if !self.textures.contains_key(&texture) {
                        continue;
                    }
                    (
                        texture,
                        x,
                        y,
                        width,
                        height,
                        src_x,
                        src_y,
                        src_width,
                        src_height,
                        opacity,
                        ignore_source_alpha,
                        blend_mode,
                        rotation_degrees,
                        destination_quad,
                        linear_sampling,
                        clip,
                    )
                }
                RenderCommand::DrawText {
                    text,
                    x,
                    y,
                    color,
                    size,
                    line_height,
                    styles,
                    glow,
                    clip,
                    ..
                } => {
                    let raster_size = size * text_raster_scale;
                    let raster_pitch = line_height.map(|pitch| pitch * text_raster_scale);
                    let raster_glow = glow.map(|mut glow| {
                        glow.radius_x = (glow.radius_x as f32 * text_raster_scale).round() as u32;
                        glow.radius_y = (glow.radius_y as f32 * text_raster_scale).round() as u32;
                        glow
                    });
                    let key = TextCacheKey::new(
                        &text,
                        raster_size,
                        raster_pitch,
                        color,
                        &styles,
                        raster_glow,
                    );
                    active_text_keys.insert(key.clone());
                    let handle = if let Some(handle) = self.text_cache.get(&key).cloned() {
                        handle
                    } else {
                        self.font_fallback.require_coverage(&self.font, &text)?;
                        let mut image = rasterize_text_with_cache(
                            &self.font,
                            &self.font_fallback,
                            &text,
                            raster_size,
                            raster_pitch,
                            color,
                            &styles,
                            None,
                        );
                        if let Some(glow) = raster_glow {
                            image = apply_text_glow(&image, glow);
                        }
                        let handle = self.insert_rgba(&image)?;
                        self.text_cache.insert(key, handle.clone());
                        tracing::trace!(
                            text_raster_scale,
                            width = handle.width,
                            height = handle.height,
                            "cached Retina text texture on native Metal"
                        );
                        handle
                    };
                    (
                        handle.id,
                        x,
                        y,
                        handle.width as f32 / text_raster_scale,
                        handle.height as f32 / text_raster_scale,
                        0.0,
                        0.0,
                        1.0,
                        1.0,
                        1.0,
                        false,
                        1,
                        0.0,
                        None,
                        true,
                        clip,
                    )
                }
                RenderCommand::Clear { .. } => continue,
            };

            let (target_width, target_height, viewport) = if logical {
                (self.virtual_width, self.virtual_height, (1.0, 1.0, 0.0, 0.0))
            } else {
                (drawable_w as f32, drawable_h as f32, drawable_viewport)
            };
            let (sx, sy, ox, oy) = viewport;
            let surface_destination_quad =
                destination_quad.map(|quad| quad.map(|[px, py]| [ox + px * sx, oy + py * sy]));
            let (x, y, width, height) = (ox + x * sx, oy + y * sy, width * sx, height * sy);
            let scissor = match game_clip_to_scissor_in(
                clip.unwrap_or([0.0, 0.0, self.virtual_width, self.virtual_height]),
                viewport,
                target_width,
                target_height,
                self.virtual_width,
                self.virtual_height,
            ) {
                Some(scissor) => Some(scissor),
                None => continue,
            };
            let texture_opaque = self
                .textures
                .get(&texture)
                .map(|record| record.opaque)
                .unwrap_or(false);
            let pipeline_kind =
                native_pipeline_kind(blend_mode, opacity, texture_opaque || ignore_source_alpha);
            let shader_opacity = if pipeline_kind == NativePipelineKind::ConstantInterpolation {
                1.0
            } else {
                opacity
            };
            let vertices = if let Some(points) = surface_destination_quad {
                quad_vertices_from_points(
                    points,
                    src_x,
                    src_y,
                    src_width,
                    src_height,
                    shader_opacity,
                    ignore_source_alpha,
                    target_width,
                    target_height,
                )
            } else {
                quad_vertices(
                    x,
                    y,
                    width,
                    height,
                    src_x,
                    src_y,
                    src_width,
                    src_height,
                    shader_opacity,
                    ignore_source_alpha,
                    rotation_degrees,
                    target_width,
                    target_height,
                )
            };
            let vertex_start = frame_vertices.len() as u32;
            frame_vertices.extend_from_slice(&vertices);
            let vertex_range = vertex_start..vertex_start + vertices.len() as u32;
            if logical {
                logical_vertex_end = vertex_range.end;
            }
            draw_items.push((
                texture,
                vertex_range,
                scissor,
                pipeline_kind,
                opacity,
                linear_sampling,
            ));
        }

        let logical_draws = if let Some((texture, _)) = scene.as_ref() {
            let split = draw_items
                .partition_point(|(_, range, _, _, _, _)| range.start < logical_vertex_end);
            let (sx, sy, ox, oy) = drawable_viewport;
            let x = ox;
            let y = oy;
            let w = self.virtual_width * sx;
            let h = self.virtual_height * sy;
            let start = frame_vertices.len() as u32;
            frame_vertices.extend_from_slice(&quad_vertices(
                x,
                y,
                w,
                h,
                0.0,
                0.0,
                1.0,
                1.0,
                1.0,
                true,
                0.0,
                drawable_w as f32,
                drawable_h as f32,
            ));
            let scissor = game_clip_to_scissor_in(
                [0.0, 0.0, self.virtual_width, self.virtual_height],
                drawable_viewport,
                drawable_w as f32,
                drawable_h as f32,
                self.virtual_width,
                self.virtual_height,
            );
            draw_items.insert(
                split,
                (
                    texture.id,
                    start..frame_vertices.len() as u32,
                    scissor,
                    NativePipelineKind::Replace,
                    1.0,
                    true,
                ),
            );
            split
        } else {
            0
        };

        let stale_text_keys = self
            .text_cache
            .keys()
            .filter(|key| !active_text_keys.contains(*key))
            .cloned()
            .collect::<Vec<_>>();
        for key in stale_text_keys {
            if let Some(handle) = self.text_cache.remove(&key) {
                self.textures.remove(&handle.id);
            }
        }

        let vertex_slot = (self.presentations as usize) % VERTEX_BUFFER_SLOTS;
        if !frame_vertices.is_empty() {
            let bytes: &[u8] = bytemuck::cast_slice(&frame_vertices);
            let grow = self.vertex_buffers[vertex_slot]
                .as_ref()
                .is_none_or(|(_, cap)| *cap < bytes.len());
            if grow {
                let cap = bytes.len().next_power_of_two().max(4096);
                let buffer = self
                    .device
                    .newBufferWithLength_options(cap, MTLResourceOptions::StorageModeShared)
                    .ok_or_else(|| {
                        EthornellError::Other("failed to allocate Metal vertex buffer".into())
                    })?;
                self.vertex_buffers[vertex_slot] = Some((buffer, cap));
                tracing::trace!(size = cap, slot = vertex_slot, "allocated native Metal vertex buffer");
            }
            if let Some((buffer, _)) = self.vertex_buffers[vertex_slot].as_ref() {
                // SAFETY: StorageModeShared buffer has capacity >= bytes.len() and is not
                // referenced by an in-flight command buffer (3-slot ring vs 2 max drawables).
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        buffer.contents().as_ptr().cast::<u8>(),
                        bytes.len(),
                    );
                }
            }
        }

        let presented = autoreleasepool(|_| -> Result<bool> {
            let Some(drawable) = self.metal_layer.nextDrawable() else {
                tracing::trace!("CAMetalLayer::nextDrawable returned nil; deferring present");
                return Ok(false);
            };
            let output_texture = drawable.texture();
            let cmd = self.queue.commandBuffer().ok_or_else(|| {
                EthornellError::Other("failed to create Metal command buffer".into())
            })?;

            let rendered_with_filters = self.encode_screen_filters(
                &cmd,
                &output_texture,
                &draw_items,
                vertex_slot,
                (drawable_w, drawable_h),
                drawable_viewport,
            )?;

            if !rendered_with_filters {
                if let Some((texture, _)) = scene.as_ref()
                    && refresh_scene
                {
                    let scene_tex = self.textures[&texture.id].texture.clone();
                    self.encode_draw_items(
                        &cmd,
                        &scene_tex,
                        MTLLoadAction::Clear,
                        &draw_items[..logical_draws],
                        vertex_slot,
                        (texture.width, texture.height),
                    )?;
                }
                self.encode_draw_items(
                    &cmd,
                    &output_texture,
                    MTLLoadAction::Clear,
                    &draw_items[logical_draws..],
                    vertex_slot,
                    (drawable_w, drawable_h),
                )?;
            }

            let drawable_ref: &ProtocolObject<dyn MTLDrawable> =
                ProtocolObject::from_ref(&*drawable);
            cmd.presentDrawable(drawable_ref);
            cmd.commit();
            Ok(true)
        })?;

        if !presented {
            return Ok(());
        }
        self.gpu_submissions += 1;
        self.presentations += 1;
        self.logical_stamp = scene_stamp;
        self.present_pending = false;
        tracing::trace!(
            submissions = self.gpu_submissions,
            presentations = self.presentations,
            "presented native Metal frame"
        );
        Ok(())
    }

    fn prepare_logical_scene(
        &mut self,
        commands: &[(i32, RenderCommand)],
        sx: f32,
        sy: f32,
    ) -> Result<Option<(TextureHandle, usize)>> {
        let split = commands
            .iter()
            .position(|(_, c)| matches!(c, RenderCommand::DrawText { .. }))
            .unwrap_or(commands.len());
        let enabled = split > 0
            && sx > 1.001
            && sy > 1.001
            && self.screen_filters.is_empty()
            && self.movie_yuv.is_none()
            && commands[split..]
                .iter()
                .all(|(_, c)| matches!(c, RenderCommand::DrawText { .. }));
        if !enabled {
            self.logical_stamp = None;
            if let Some(old) = self.logical_scene.take() {
                self.remove_texture(old.id);
            }
            return Ok(None);
        }
        let (width, height) = (self.virtual_width as u32, self.virtual_height as u32);
        if self
            .logical_scene
            .as_ref()
            .is_none_or(|t| (t.width, t.height) != (width, height))
        {
            validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
            let texture = create_texture(
                &self.device,
                width,
                height,
                MTLPixelFormat::BGRA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            if let Some(old) = self.logical_scene.take() {
                self.remove_texture(old.id);
            }
            let id = self.allocate_texture_id()?;
            self.textures.insert(
                id,
                TextureRecord {
                    texture,
                    width,
                    height,
                    opaque: true,
                    render_target: true,
                    content_revision: 0,
                },
            );
            self.logical_scene = Some(TextureHandle { id, width, height });
            self.logical_stamp = None;
            tracing::debug!(width, height, "allocated logical scene on native Metal");
        }
        Ok(self.logical_scene.clone().map(|texture| (texture, split)))
    }

    fn encode_draw_items(
        &self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        load_action: MTLLoadAction,
        draw_items: &[DrawItem],
        vertex_slot: usize,
        target_size: (u32, u32),
    ) -> Result<()> {
        let pass_desc = make_render_pass_descriptor(target, load_action, self.clear_color);
        let encoder = cmd
            .renderCommandEncoderWithDescriptor(&pass_desc)
            .ok_or_else(|| {
                EthornellError::Other("failed to create Metal render command encoder".into())
            })?;
        if let Some((buffer, _)) = self.vertex_buffers[vertex_slot].as_ref() {
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(&**buffer), 0, 0);
            }
        }
        let mut bound_pipeline = None;
        let mut bound_scissor = None;
        let mut bound_texture: Option<TextureId> = None;
        let mut bound_linear: Option<bool> = None;

        for (texture, vertex_range, scissor, pipeline_kind, opacity, linear_sampling) in draw_items {
            let Some(record) = self.textures.get(texture) else {
                continue;
            };
            if bound_pipeline != Some(*pipeline_kind) {
                let pipeline = match pipeline_kind {
                    NativePipelineKind::Replace => &self.replace_pipeline,
                    NativePipelineKind::Additive => &self.additive_pipeline,
                    NativePipelineKind::Subtractive => &self.subtractive_pipeline,
                    NativePipelineKind::Alpha => &self.alpha_pipeline,
                    NativePipelineKind::ConstantInterpolation => {
                        &self.constant_interpolation_pipeline
                    }
                };
                encoder.setRenderPipelineState(pipeline);
                bound_pipeline = Some(*pipeline_kind);
            }
            if *pipeline_kind == NativePipelineKind::ConstantInterpolation {
                let factor = opacity.clamp(0.0, 1.0);
                encoder.setBlendColorRed_green_blue_alpha(factor, factor, factor, factor);
            }
            let rect = clamp_scissor_rect(
                scissor.unwrap_or((0, 0, target_size.0, target_size.1)),
                target_size,
            );
            if rect.2 == 0 || rect.3 == 0 {
                continue;
            }
            if bound_scissor != Some(rect) {
                encoder.setScissorRect(MTLScissorRect {
                    x: rect.0 as usize,
                    y: rect.1 as usize,
                    width: rect.2 as usize,
                    height: rect.3 as usize,
                });
                bound_scissor = Some(rect);
            }
            if bound_texture != Some(*texture) {
                unsafe {
                    encoder.setFragmentTexture_atIndex(Some(&*record.texture), 0);
                }
                bound_texture = Some(*texture);
            }
            if bound_linear != Some(*linear_sampling) {
                let sampler = if *linear_sampling {
                    &self.linear_sampler
                } else {
                    &self.nearest_sampler
                };
                unsafe {
                    encoder.setFragmentSamplerState_atIndex(Some(&**sampler), 0);
                }
                bound_linear = Some(*linear_sampling);
            }
            let count = vertex_range.end.saturating_sub(vertex_range.start) as usize;
            if count > 0 {
                unsafe {
                    encoder.drawPrimitives_vertexStart_vertexCount(
                        MTLPrimitiveType::Triangle,
                        vertex_range.start as usize,
                        count,
                    );
                }
            }
        }
        encoder.endEncoding();
        Ok(())
    }

    fn encode_screen_filters(
        &mut self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        output: &ProtocolObject<dyn MTLTexture>,
        draw_items: &[DrawItem],
        vertex_slot: usize,
        drawable_size: (u32, u32),
        drawable_viewport: (f32, f32, f32, f32),
    ) -> Result<bool> {
        let Some(last_filter) = draw_items
            .iter()
            .rposition(|item| self.screen_filters.contains_key(&item.0))
        else {
            return Ok(false);
        };
        if self
            .screen_filter_targets
            .as_ref()
            .is_none_or(|targets| targets.size != drawable_size)
        {
            let t0 = create_texture(
                &self.device,
                drawable_size.0,
                drawable_size.1,
                MTLPixelFormat::BGRA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            let t1 = create_texture(
                &self.device,
                drawable_size.0,
                drawable_size.1,
                MTLPixelFormat::BGRA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            self.screen_filter_targets = Some(ScreenFilterTargets {
                size: drawable_size,
                textures: [t0, t1],
            });
        }

        let targets = [
            self.screen_filter_targets.as_ref().unwrap().textures[0].clone(),
            self.screen_filter_targets.as_ref().unwrap().textures[1].clone(),
        ];
        let (sx, sy, ox, oy) = drawable_viewport;
        let viewport = [ox, oy, self.virtual_width * sx, self.virtual_height * sy];

        let mut current = 0usize;
        let mut start = 0usize;
        let mut load_action = MTLLoadAction::Clear;

        for (index, item) in draw_items.iter().enumerate() {
            let Some(filter) = self.screen_filters.get(&item.0).copied() else {
                continue;
            };
            if index > start || start == 0 {
                self.encode_draw_items(
                    cmd,
                    &targets[current],
                    load_action,
                    &draw_items[start..index],
                    vertex_slot,
                    drawable_size,
                )?;
            }
            let mask_tex = filter
                .mask
                .and_then(|id| self.textures.get(&id))
                .map(|record| &*record.texture);
            let uniform = FilterUniform {
                viewport,
                color: [
                    (filter.color >> 16) & 255,
                    (filter.color >> 8) & 255,
                    filter.color & 255,
                    0,
                ],
                settings: [
                    filter.mode,
                    filter.level,
                    filter.shift,
                    i32::from(mask_tex.is_some()),
                ],
            };
            let mask_binding = mask_tex.unwrap_or(&*targets[current]);
            if index == last_filter && index + 1 == draw_items.len() {
                encode_screen_filter_pass(
                    cmd,
                    &self.screen_filter_bgra_pipeline,
                    &targets[current],
                    mask_binding,
                    output,
                    &uniform,
                )?;
                tracing::trace!("encoded scene filters on native Metal");
                return Ok(true);
            }
            encode_screen_filter_pass(
                cmd,
                &self.screen_filter_bgra_pipeline,
                &targets[current],
                mask_binding,
                &targets[1 - current],
                &uniform,
            )?;
            current = 1 - current;
            start = index + 1;
            load_action = MTLLoadAction::Load;
        }
        if start < draw_items.len() {
            self.encode_draw_items(
                cmd,
                &targets[current],
                load_action,
                &draw_items[start..],
                vertex_slot,
                drawable_size,
            )?;
        }
        let passthrough = FilterUniform {
            viewport,
            color: [0; 4],
            settings: [-1, 0, 0, 0],
        };
        encode_screen_filter_pass(
            cmd,
            &self.screen_filter_bgra_pipeline,
            &targets[current],
            &targets[current],
            output,
            &passthrough,
        )?;
        tracing::trace!("encoded scene filters on native Metal");
        Ok(true)
    }

    fn allocate_texture_id(&mut self) -> Result<TextureId> {
        let id = self.next_texture_id;
        self.next_texture_id = id
            .checked_add(1)
            .ok_or_else(|| EthornellError::Other("texture ID space exhausted".into()))?;
        Ok(id)
    }

    fn create_texture_record(
        &self,
        image: &DecodedImage,
        known_opaque: Option<bool>,
    ) -> Result<TextureRecord> {
        let texture = create_texture(
            &self.device,
            image.width,
            image.height,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )?;
        upload_texture_bytes(
            &texture,
            image.width,
            image.height,
            &image.rgba,
            image.width as usize * 4,
        );
        let opaque = known_opaque.unwrap_or_else(|| is_rgba_opaque(&image.rgba));
        Ok(TextureRecord {
            texture,
            width: image.width,
            height: image.height,
            opaque,
            render_target: false,
            content_revision: 0,
        })
    }
}

struct Pipelines {
    alpha: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    replace: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    additive: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    subtractive: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    constant_interpolation: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    screen_filter_bgra: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    crossfade_rgba: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    movie_yuv: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
}

fn compile_shader_library(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>> {
    let source = NSString::from_str(METAL_SHADER_SOURCE);
    device
        .newLibraryWithSource_options_error(&source, None)
        .map_err(|err| EthornellError::Other(format!("Metal shader compilation failed: {err}")))
}

fn build_pipelines(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
) -> Result<Pipelines> {
    let load_fn = |name: &str| {
        library
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or_else(|| EthornellError::Other(format!("missing Metal shader function: {name}")))
    };
    let quad_vs = load_fn("quad_vs")?;
    let quad_fs = load_fn("quad_fs")?;
    let fullscreen_vs = load_fn("fullscreen_vs")?;
    let screen_filter_fs = load_fn("screen_filter_fs")?;
    let movie_yuv_fs = load_fn("movie_yuv_fs")?;

    let build_quad = |kind: NativePipelineKind| -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&*quad_vs));
        desc.setFragmentFunction(Some(&*quad_fs));
        let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        att.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        att.setWriteMask(MTLColorWriteMask::All);
        match kind {
            NativePipelineKind::Replace => {
                att.setBlendingEnabled(false);
            }
            NativePipelineKind::Alpha => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setRgbBlendOperation(MTLBlendOperation::Add);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
            NativePipelineKind::Additive => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::One);
                att.setRgbBlendOperation(MTLBlendOperation::Add);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
            NativePipelineKind::Subtractive => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::One);
                att.setRgbBlendOperation(MTLBlendOperation::ReverseSubtract);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
            NativePipelineKind::ConstantInterpolation => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::BlendColor);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusBlendColor);
                att.setRgbBlendOperation(MTLBlendOperation::Add);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::BlendAlpha);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusBlendAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
        }
        device
            .newRenderPipelineStateWithDescriptor_error(&desc)
            .map_err(|err| EthornellError::Other(format!("Metal 2D pipeline failed: {err}")))
    };

    let build_fullscreen = |fs: &ProtocolObject<dyn objc2_metal::MTLFunction>,
                            format: MTLPixelFormat|
     -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&*fullscreen_vs));
        desc.setFragmentFunction(Some(fs));
        let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        att.setPixelFormat(format);
        att.setWriteMask(MTLColorWriteMask::All);
        att.setBlendingEnabled(false);
        device
            .newRenderPipelineStateWithDescriptor_error(&desc)
            .map_err(|err| EthornellError::Other(format!("Metal fullscreen pipeline failed: {err}")))
    };

    Ok(Pipelines {
        alpha: build_quad(NativePipelineKind::Alpha)?,
        replace: build_quad(NativePipelineKind::Replace)?,
        additive: build_quad(NativePipelineKind::Additive)?,
        subtractive: build_quad(NativePipelineKind::Subtractive)?,
        constant_interpolation: build_quad(NativePipelineKind::ConstantInterpolation)?,
        screen_filter_bgra: build_fullscreen(&*screen_filter_fs, MTLPixelFormat::BGRA8Unorm)?,
        crossfade_rgba: build_fullscreen(&*screen_filter_fs, MTLPixelFormat::RGBA8Unorm)?,
        movie_yuv: build_fullscreen(&*movie_yuv_fs, MTLPixelFormat::RGBA8Unorm)?,
    })
}

fn create_sampler(
    device: &ProtocolObject<dyn MTLDevice>,
    filter: MTLSamplerMinMagFilter,
) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>> {
    let desc = MTLSamplerDescriptor::new();
    desc.setMinFilter(filter);
    desc.setMagFilter(filter);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    device
        .newSamplerStateWithDescriptor(&desc)
        .ok_or_else(|| EthornellError::Other("failed to create Metal sampler state".into()))
}

fn configure_layers(
    device: &ProtocolObject<dyn MTLDevice>,
    root_layer: &CALayer,
    metal_layer: &CAMetalLayer,
) -> Result<()> {
    let srgb = unsafe { CGColorSpace::with_name(Some(kCGColorSpaceSRGB)) };
    let black = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);

    CATransaction::begin();
    CATransaction::setDisableActions(true);
    root_layer.setOpaque(true);
    root_layer.setBackgroundColor(Some(&black));

    metal_layer.setDevice(Some(device));
    metal_layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    metal_layer.setFramebufferOnly(true);
    metal_layer.setOpaque(true);
    metal_layer.setMaximumDrawableCount(2);
    metal_layer.setDisplaySyncEnabled(true);
    if let Some(cs) = srgb.as_deref() {
        metal_layer.setColorspace(Some(cs));
        tracing::debug!("tagged native CAMetalLayer with sRGB ColorSync colorspace");
    }
    root_layer.addSublayer(metal_layer);
    CATransaction::commit();
    Ok(())
}

fn create_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: u32,
    height: u32,
    format: MTLPixelFormat,
    storage_mode: MTLStorageMode,
    usage: MTLTextureUsage,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            width as usize,
            height as usize,
            false,
        )
    };
    desc.setStorageMode(storage_mode);
    desc.setUsage(usage);
    device
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| EthornellError::Other("failed to allocate Metal texture".into()))
}

fn upload_texture_bytes(
    texture: &ProtocolObject<dyn MTLTexture>,
    width: u32,
    height: u32,
    bytes: &[u8],
    bytes_per_row: usize,
) {
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: width as usize,
            height: height as usize,
            depth: 1,
        },
    };
    // SAFETY: bytes has been validated to hold at least (height - 1) * bytes_per_row + row_bytes.
    unsafe {
        let ptr = NonNull::new_unchecked(bytes.as_ptr() as *mut std::ffi::c_void);
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, ptr, bytes_per_row);
    }
}

fn make_render_pass_descriptor(
    target: &ProtocolObject<dyn MTLTexture>,
    load_action: MTLLoadAction,
    clear_color: ClearColor,
) -> Retained<MTLRenderPassDescriptor> {
    let desc = MTLRenderPassDescriptor::new();
    let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    att.setTexture(Some(target));
    att.setLoadAction(load_action);
    att.setStoreAction(MTLStoreAction::Store);
    if load_action == MTLLoadAction::Clear {
        att.setClearColor(clear_color.to_mtl());
    }
    desc
}

fn encode_screen_filter_pass(
    cmd: &ProtocolObject<dyn MTLCommandBuffer>,
    pipeline: &ProtocolObject<dyn MTLRenderPipelineState>,
    source: &ProtocolObject<dyn MTLTexture>,
    mask: &ProtocolObject<dyn MTLTexture>,
    target: &ProtocolObject<dyn MTLTexture>,
    uniform: &FilterUniform,
) -> Result<()> {
    let pass_desc = make_render_pass_descriptor(target, MTLLoadAction::Clear, ClearColor::BLACK);
    let encoder = cmd
        .renderCommandEncoderWithDescriptor(&pass_desc)
        .ok_or_else(|| {
            EthornellError::Other("failed to create Metal encoder for screen filter".into())
        })?;
    encoder.setRenderPipelineState(pipeline);
    unsafe {
        encoder.setFragmentTexture_atIndex(Some(source), 0);
        encoder.setFragmentTexture_atIndex(Some(mask), 1);
        let uniform_bytes = bytemuck::bytes_of(uniform);
        let ptr = NonNull::new_unchecked(uniform_bytes.as_ptr() as *mut std::ffi::c_void);
        encoder.setFragmentBytes_length_atIndex(ptr, uniform_bytes.len(), 0);
        encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
    }
    encoder.endEncoding();
    Ok(())
}

fn is_rgba_opaque(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255)
}

fn validate_surface_size(width: u32, height: u32, max_dimension: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(EthornellError::Other("zero-sized render surface".into()));
    }
    if width > max_dimension || height > max_dimension {
        return Err(EthornellError::Other(format!(
            "render surface {width}x{height} exceeds Metal limit {max_dimension}"
        )));
    }
    Ok(())
}

/// Computes the clamped backing-pixel rectangle `(x, y, width, height)` for the
/// child `CAMetalLayer` so letterbox/pillarbox regions stay in the black host
/// `NSView` layer and Metal allocates drawables only for the game viewport.
fn compute_layer_backing_rect(
    scale: PresentationScale,
    surface_width: u32,
    surface_height: u32,
    virtual_width: f32,
    virtual_height: f32,
) -> (u32, u32, u32, u32) {
    let (sx, sy, ox, oy) = presentation_viewport(
        scale,
        surface_width as f32,
        surface_height as f32,
        virtual_width,
        virtual_height,
    );
    let sw = surface_width.max(1);
    let sh = surface_height.max(1);
    let x0 = ox.floor().clamp(0.0, sw as f32) as u32;
    let y0 = oy.floor().clamp(0.0, sh as f32) as u32;
    let x1 = (ox + virtual_width * sx).ceil().clamp(0.0, sw as f32) as u32;
    let y1 = (oy + virtual_height * sy).ceil().clamp(0.0, sh as f32) as u32;
    let w = x1.saturating_sub(x0).max(1).min(sw.saturating_sub(x0).max(1));
    let h = y1.saturating_sub(y0).max(1).min(sh.saturating_sub(y0).max(1));
    (x0.min(sw - 1), y0.min(sh - 1), w, h)
}

fn clamp_scissor_rect(
    (x, y, w, h): (u32, u32, u32, u32),
    (target_w, target_h): (u32, u32),
) -> (u32, u32, u32, u32) {
    let x0 = x.min(target_w);
    let y0 = y.min(target_h);
    let max_w = target_w.saturating_sub(x0);
    let max_h = target_h.saturating_sub(y0);
    (x0, y0, w.min(max_w), h.min(max_h))
}

#[allow(clippy::too_many_arguments)]
fn quad_vertices(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    src_x: f32,
    src_y: f32,
    src_w: f32,
    src_h: f32,
    opacity: f32,
    ignore_source_alpha: bool,
    rotation_degrees: f32,
    sw: f32,
    sh: f32,
) -> [Vertex; 6] {
    let center_x = x + w * 0.5;
    let center_y = y + h * 0.5;
    let radians = rotation_degrees.to_radians();
    let sin = radians.sin();
    let cos = radians.cos();
    let rotate = |px: f32, py: f32| {
        let dx = px - center_x;
        let dy = py - center_y;
        [
            center_x + dx * cos - dy * sin,
            center_y + dx * sin + dy * cos,
        ]
    };
    quad_vertices_from_points(
        [
            rotate(x, y),
            rotate(x, y + h),
            rotate(x + w, y + h),
            rotate(x + w, y),
        ],
        src_x,
        src_y,
        src_w,
        src_h,
        opacity,
        ignore_source_alpha,
        sw,
        sh,
    )
}

fn quad_vertices_from_points(
    points: [[f32; 2]; 4],
    src_x: f32,
    src_y: f32,
    src_w: f32,
    src_h: f32,
    opacity: f32,
    ignore_source_alpha: bool,
    sw: f32,
    sh: f32,
) -> [Vertex; 6] {
    let to_ndc = |[px, py]: [f32; 2]| [px / sw * 2.0 - 1.0, 1.0 - py / sh * 2.0];
    let [top_left, bottom_left, bottom_right, top_right] = points.map(to_ndc);
    let u0 = src_x.clamp(0.0, 1.0);
    let v0 = src_y.clamp(0.0, 1.0);
    let u1 = (src_x + src_w).clamp(0.0, 1.0);
    let v1 = (src_y + src_h).clamp(0.0, 1.0);
    let ignore_source_alpha = if ignore_source_alpha { 1.0 } else { 0.0 };
    [
        Vertex {
            position: top_left,
            texcoord: [u0, v0],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: bottom_left,
            texcoord: [u0, v1],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: bottom_right,
            texcoord: [u1, v1],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: top_left,
            texcoord: [u0, v0],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: bottom_right,
            texcoord: [u1, v1],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: top_right,
            texcoord: [u1, v0],
            opacity,
            ignore_source_alpha,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_backing_rect_excludes_letterbox_bars() {
        // 16:10 MacBook Retina fullscreen (3024x1964) showing 4:3 (1280x960)
        let (x, y, w, h) =
            compute_layer_backing_rect(PresentationScale::Fit, 3024, 1964, 1280.0, 960.0);
        assert_eq!(y, 0);
        assert_eq!(h, 1964);
        assert!(x >= 200 && x <= 205, "unexpected pillarbox x={x}");
        assert!(w >= 2618 && w <= 2622, "unexpected viewport w={w}");
        assert!(w < 3024, "drawable should exclude black pillarboxes");
    }

    #[test]
    fn layer_backing_rect_stretch_fills_surface() {
        let rect = compute_layer_backing_rect(PresentationScale::Stretch, 3024, 1964, 1280.0, 960.0);
        assert_eq!(rect, (0, 0, 3024, 1964));
    }

    #[test]
    fn layer_backing_rect_center_clamps_to_surface() {
        let rect = compute_layer_backing_rect(PresentationScale::Center, 800, 600, 1280.0, 960.0);
        assert_eq!(rect, (0, 0, 800, 600));
    }

    #[test]
    fn native_blend_pipeline_selection_matches_bgi() {
        assert_eq!(native_pipeline_kind(128, 1.0, true), NativePipelineKind::Replace);
        assert_eq!(native_pipeline_kind(128, 1.0, false), NativePipelineKind::Alpha);
        assert_eq!(native_pipeline_kind(1, 0.5, true), NativePipelineKind::Alpha);
        assert_eq!(native_pipeline_kind(2, 1.0, true), NativePipelineKind::Additive);
        assert_eq!(native_pipeline_kind(3, 1.0, true), NativePipelineKind::Subtractive);
        assert_eq!(
            native_pipeline_kind(0xf0, 0.5, false),
            NativePipelineKind::ConstantInterpolation
        );
    }

    #[test]
    fn backing_text_scale_quantizes_and_caps() {
        assert_eq!(backing_text_scale(1.0, 1.0), 1.0);
        assert_eq!(backing_text_scale(2.0, 2.0), 2.0);
        assert_eq!(backing_text_scale(3.0, 3.0), 2.0);
        assert_eq!(backing_text_scale(1.5, 1.5), 1.5);
    }

    #[test]
    fn metal_gpu_pipelines_crossfade_yuv_and_filter_smoke() {
        let device = MTLCreateSystemDefaultDevice().expect("Metal device available on macOS");
        let queue = device.newCommandQueue().expect("Metal command queue");
        let library = compile_shader_library(&device).expect("compile MSL library");
        let pipelines = build_pipelines(&device, &library).expect("build Metal pipelines");

        // 1. Test sprite crossfade (mode = -2, format = 0, level = 128): avg(100, 200) = 150
        let tex_a = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let tex_b = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let tex_out = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
        )
        .unwrap();
        upload_texture_bytes(&tex_a, 4, 4, &[100, 50, 0, 255].repeat(16), 16);
        upload_texture_bytes(&tex_b, 4, 4, &[200, 150, 100, 255].repeat(16), 16);

        let uniform = FilterUniform {
            viewport: [0.0; 4],
            color: [0, 0, 0, 0],
            settings: [-2, 128, 0, 1],
        };
        let cmd = queue.commandBuffer().unwrap();
        encode_screen_filter_pass(
            &cmd,
            &pipelines.crossfade_rgba,
            &tex_a,
            &tex_b,
            &tex_out,
            &uniform,
        )
        .unwrap();
        cmd.commit();
        cmd.waitUntilCompleted();

        let mut out_bytes = [0u8; 4 * 4 * 4];
        unsafe {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            };
            tex_out.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                16,
                region,
                0,
            );
        }
        assert_eq!(&out_bytes[0..4], &[150, 100, 50, 255]);

        // 2. Test BT.601 YUV420 -> RGBA8Unorm conversion: Y=235, Cb=128, Cr=128 -> pure white
        let y_tex = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let cb_tex = create_texture(
            &device,
            2,
            2,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let cr_tex = create_texture(
            &device,
            2,
            2,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        upload_texture_bytes(&y_tex, 4, 4, &[235u8; 16], 4);
        upload_texture_bytes(&cb_tex, 2, 2, &[128u8; 4], 2);
        upload_texture_bytes(&cr_tex, 2, 2, &[128u8; 4], 2);

        let cmd2 = queue.commandBuffer().unwrap();
        let pass_desc =
            make_render_pass_descriptor(&tex_out, MTLLoadAction::Clear, ClearColor::BLACK);
        let encoder = cmd2.renderCommandEncoderWithDescriptor(&pass_desc).unwrap();
        encoder.setRenderPipelineState(&pipelines.movie_yuv);
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(&*y_tex), 0);
            encoder.setFragmentTexture_atIndex(Some(&*cb_tex), 1);
            encoder.setFragmentTexture_atIndex(Some(&*cr_tex), 2);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        cmd2.commit();
        cmd2.waitUntilCompleted();

        unsafe {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            };
            tex_out.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                16,
                region,
                0,
            );
        }
        assert_eq!(&out_bytes[0..4], &[255, 255, 255, 255]);

        // 3. Test screen_filter (mode = 0 tint/fade: level = 128 toward black on BGRA8Unorm)
        let bgra_src = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::BGRA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let bgra_dst = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::BGRA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
        )
        .unwrap();
        // BGRA byte order: B=200, G=100, R=50, A=255
        upload_texture_bytes(&bgra_src, 4, 4, &[200, 100, 50, 255].repeat(16), 16);
        let filter_uniform = FilterUniform {
            viewport: [0.0, 0.0, 4.0, 4.0],
            color: [0, 0, 0, 0],
            settings: [0, 128, 0, 0],
        };
        let cmd3 = queue.commandBuffer().unwrap();
        encode_screen_filter_pass(
            &cmd3,
            &pipelines.screen_filter_bgra,
            &bgra_src,
            &bgra_src,
            &bgra_dst,
            &filter_uniform,
        )
        .unwrap();
        cmd3.commit();
        cmd3.waitUntilCompleted();
        unsafe {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            };
            bgra_dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                16,
                region,
                0,
            );
        }
        // Halved toward black: B=100, G=50, R=25, A=255
        assert_eq!(&out_bytes[0..4], &[100, 50, 25, 255]);
    }
}
