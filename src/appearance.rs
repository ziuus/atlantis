//! Global appearance modes for panel structure and nested control materials.
//!
//! - `PanelLayout::Unified` renders a single outer Liquid Glass card per widget.
//! - `PanelLayout::Fragmented` removes the outer slab so each tile, slider,
//!   toggle, and action button floats as its own Liquid Glass surface.
//! - `SubGlassMode::Flat` draws inner buttons/tiles as translucent RGBA fills.
//! - `SubGlassMode::Glass` replaces those flat fills with real GPU-rendered
//!   Liquid Glass lenses in the same single-pass `GlassRenderer::render` call.

use glass_core::geometry::Shape;
use glass_core::{GlassSurface, Material};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PanelLayout {
    #[default]
    Unified,
    Fragmented,
}

impl PanelLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::Fragmented => "fragmented",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "fragmented" | "split" | "floating" | "tiles" => Self::Fragmented,
            _ => Self::Unified,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Unified => Self::Fragmented,
            Self::Fragmented => Self::Unified,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SubGlassMode {
    #[default]
    Flat,
    Glass,
}

impl SubGlassMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Glass => "glass",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "glass" | "liquid" | "nested" | "layered" => Self::Glass,
            _ => Self::Flat,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Flat => Self::Glass,
            Self::Glass => Self::Flat,
        }
    }
}

/// Parameters shared by helper builders for sub-surfaces and floating tiles.
#[derive(Clone, Copy)]
pub struct GlassParams {
    pub surf_w: f32,
    pub surf_h: f32,
    pub blur_radius: f32,
    pub style_mode: f32,
    pub is_light: f32,
    pub alpha: f32,
    pub pointer: (f32, f32),
    pub element_type: f32,
}

/// Samples the exact wallpaper region behind a text label or control so pure
/// Liquid Glass keeps full transparency while every letter stays razor-sharp.
/// Returns `(primary_ink, secondary_ink, shadow_rgba, region_is_light)`.
pub fn adaptive_ink(
    crop: Option<&[u8]>,
    dims: (usize, usize),
    center: (f32, f32),
    half: (i32, i32),
    theme_mode: u32,
    fallback_is_light: bool,
) -> ([u8; 4], [u8; 4], [u8; 4], bool) {
    let is_light = match theme_mode {
        1 => false,
        2 => true,
        _ => crate::dock::DockWidget::region_is_light(crop, dims, center, half, fallback_is_light),
    };
    if is_light {
        // Bright local region (snow, clouds, pale sky): crisp obsidian ink, no white halo.
        (
            [10, 14, 22, 255],
            [24, 32, 46, 235],
            [255, 255, 255, 0],
            true,
        )
    } else {
        // Dark or busy mid-tone region: pure white ink + subtle dark optical shadow.
        let shadow_a = if theme_mode == 1 { 150 } else { 115 };
        (
            [252, 253, 255, 255],
            [236, 240, 250, 238],
            [0, 0, 0, shadow_a],
            false,
        )
    }
}

/// Builds a floating top-level Liquid Glass tile (used in `PanelLayout::Fragmented`).
pub fn floating_tile(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    p: GlassParams,
    highlighted: bool,
) -> GlassSurface {
    let r = radius.min(w * 0.5).min(h * 0.5).max(1.0);
    let boost = if highlighted { 0.25 } else { 0.0 };
    GlassSurface::new()
        .material(Material::LiquidGlass)
        .shape(Shape::RoundedRectangle { radius: r })
        .bounds(x / p.surf_w, y / p.surf_h, w / p.surf_w, h / p.surf_h)
        .curvature((r * 0.72).clamp(6.0, 18.0))
        .bevel((8.0 + h.min(w) * 0.06).clamp(7.0, 13.0))
        .refraction(11.0 + boost * 8.0)
        .dispersion(0.09 + boost * 0.05)
        .blur(p.blur_radius)
        .tint(0.0, 0.0, p.alpha, p.is_light)
        .roughness(-1.0)
        .specular(1.18 + boost)
        .fresnel(0.62 + boost * 0.4)
        .rim_boost(1.08 + boost)
        .style_mode(p.style_mode)
        .element_type(p.element_type)
        .deformation(0.0)
        .pointer_pos(p.pointer.0, p.pointer.1)
}

/// Builds a nested Liquid Glass button/tile rendered inside a parent glass panel.
pub fn nested_tile(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    p: GlassParams,
    highlighted: bool,
) -> GlassSurface {
    let r = radius.min(w * 0.5).min(h * 0.5).max(1.0);
    let boost = if highlighted { 0.30 } else { 0.0 };
    GlassSurface::new()
        .material(Material::LiquidGlass)
        .shape(Shape::RoundedRectangle { radius: r })
        .bounds(x / p.surf_w, y / p.surf_h, w / p.surf_w, h / p.surf_h)
        .curvature((r * 0.60).clamp(5.0, 12.0))
        .bevel((5.0 + h.min(w) * 0.045).clamp(5.0, 9.0))
        .refraction(7.5 + boost * 6.0)
        .dispersion(0.06 + boost * 0.04)
        .blur(p.blur_radius)
        .tint(0.0, 0.0, p.alpha, p.is_light)
        .roughness(-1.0)
        .specular(1.30 + boost)
        .fresnel(0.68 + boost * 0.3)
        .rim_boost(1.18 + boost)
        .style_mode(p.style_mode)
        .element_type(p.element_type)
        .deformation(0.0)
        .pointer_pos(p.pointer.0, p.pointer.1)
}
