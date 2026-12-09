//! Shared draw/text API with desktop wgpu and native console GPU presenters.
mod font;
mod font_fallback;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_font;
mod shared;
pub use font::FontProvider;
pub use font_fallback::{FontFallback, ResolvedGlyph, ScriptLang};
pub(crate) use shared::SYSTEM_CJK_FONT_CANDIDATES;
pub use shared::{
    PresentationScale, RenderCommand, TextGlow, TextStyleSpan, TextureHandle, load_system_cjk_font,
    load_text_font,
};
pub type TextureId = u64;
#[cfg(all(target_os = "macos", not(feature = "native-gpu")))]
mod metal_renderer;
#[cfg(all(target_os = "macos", not(feature = "native-gpu")))]
pub use metal_renderer::{Renderer, ScreenFilter};
#[cfg(not(any(feature = "native-gpu", target_os = "macos", target_os = "vita", target_os = "horizon")))]
mod wgpu_renderer;
#[cfg(not(any(feature = "native-gpu", target_os = "macos", target_os = "vita", target_os = "horizon")))]
pub use wgpu_renderer::Renderer;
#[cfg(any(feature = "native-gpu", target_os = "vita", target_os = "horizon"))]
mod native_gpu;
#[cfg(any(feature = "native-gpu", target_os = "vita", target_os = "horizon"))]
pub use native_gpu::{NativeDraw, NativeGpu, NativeVertex, Renderer};
