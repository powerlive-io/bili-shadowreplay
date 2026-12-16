mod ass;
pub mod cover;
mod renderer;
mod state;
#[cfg(feature = "vulkan")]
mod vulkan;

use std::path::PathBuf;

/// The provenance of an ASS document, used for default layout policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceKind {
    Subtitle,
    Danmaku,
}

/// An application-generated ASS document and its rendering class.
#[derive(Clone, Debug)]
pub struct AssSource {
    pub text: String,
    pub kind: SourceKind,
}

/// Check a generated document before queueing, without allocating a renderer.
pub fn validate_subtitle_ass(text: &str) -> Result<(), String> {
    ass::parse(text, SourceKind::Subtitle).map(drop)
}

/// An independently moving image event. Coordinates and dimensions use
/// normalized 1920 × 1080 canvas pixels.
#[derive(Clone, Debug)]
pub struct ImageEvent {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub width: f32,
    pub height: f32,
    pub opacity: f32,
}

/// The scene documents and animated image events to composite.
#[derive(Clone, Debug, Default)]
pub struct RenderInput {
    pub documents: Vec<AssSource>,
    pub images: Vec<ImageEvent>,
}

/// Include in persistent frame/segment cache keys. Bump when layout, rendering
/// rules, Skia or bundled assets change.
pub const RENDERER_VERSION: &str = "skia082-noto-e20cbc2-unicode16-v2";

pub use renderer::{RenderStats, Renderer};
#[cfg(feature = "vulkan")]
pub use vulkan::{
    ExternalVulkanImage, NativeVulkanDevice, VulkanImageState, VulkanProcAddress,
    VulkanRenderStats, VulkanRenderer,
};
