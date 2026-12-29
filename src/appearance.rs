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

/// Global corner radius silhouette driven by Living Desktop Packs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RadiusPreset {
    Sharp,
    Soft,
    #[default]
    Pill,
}

impl RadiusPreset {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sharp => "sharp",
            Self::Soft => "soft",
            Self::Pill => "pill",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "sharp" | "square" | "crisp" | "brutalist" => Self::Sharp,
            "soft" | "rounded" | "medium" => Self::Soft,
            _ => Self::Pill,
        }
    }

    pub fn outer_radius(self) -> f32 {
        match self {
            Self::Sharp => 10.0,
            Self::Soft => 20.0,
            Self::Pill => 28.0,
        }
    }

    pub fn scale(self, default_r: f32) -> f32 {
        match self {
            Self::Sharp => (default_r * 0.36).max(4.0),
            Self::Soft => (default_r * 0.72).max(6.0),
            Self::Pill => default_r,
        }
    }
}

/// Resolves outer corner radius from an optional explicit numeric `radius_px` override
/// or the active `RadiusPreset`.
#[inline]
pub fn resolve_outer_radius(preset: RadiusPreset, override_px: Option<f32>) -> f32 {
    override_px
        .map(|px| px.clamp(0.0, 36.0))
        .unwrap_or_else(|| preset.outer_radius())
}

/// Scales a control's corner radius proportionally to `radius_px` or `RadiusPreset`.
#[inline]
pub fn resolve_scaled_radius(preset: RadiusPreset, override_px: Option<f32>, base: f32) -> f32 {
    match override_px {
        Some(px) => {
            let ratio = (px.clamp(0.0, 36.0) / 28.0).clamp(0.0, 1.35);
            if px <= 0.5 {
                0.0
            } else {
                (base * ratio).max(2.0)
            }
        }
        None => preset.scale(base),
    }
}

/// Data-driven Control Center section token parsed from `control_center.rows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CcSection {
    Connectivity,
    Toggles,
    Sliders,
    Footer,
}

impl CcSection {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "connectivity" | "wifi" | "network" | "radios" => Some(Self::Connectivity),
            "toggles" | "quick" | "quick_toggles" => Some(Self::Toggles),
            "sliders" | "media" | "volume" | "display" => Some(Self::Sliders),
            "footer" | "utilities" | "actions" | "theme" => Some(Self::Footer),
            _ => None,
        }
    }

    pub fn parse_list(items: &[serde_json::Value]) -> Option<Vec<Self>> {
        let mut out = Vec::new();
        for item in items {
            if let Some(s) = item.as_str().and_then(Self::from_str) {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }
}

/// Data-driven Hub Overview section token parsed from `clock.boxes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HubBox {
    Greeting,
    Telemetry,
    Calendar,
    QuickApps,
}

impl HubBox {
    pub fn default_all() -> Vec<Self> {
        vec![
            Self::Greeting,
            Self::Telemetry,
            Self::Calendar,
            Self::QuickApps,
        ]
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "greeting" | "weather" | "header" => Some(Self::Greeting),
            "telemetry" | "stats" | "system" | "cpu" => Some(Self::Telemetry),
            "calendar" | "cal" | "date" => Some(Self::Calendar),
            "quick_apps" | "apps" | "quick" | "launch" => Some(Self::QuickApps),
            _ => None,
        }
    }

    pub fn parse_list(items: &[serde_json::Value]) -> Option<Vec<Self>> {
        let mut out = Vec::new();
        for item in items {
            if let Some(s) = item.as_str().and_then(Self::from_str) {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }
}

/// Center hero clock typographic layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClockLayout {
    #[default]
    Classic,
    Stacked,
    Editorial,
}

impl ClockLayout {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Stacked => "stacked",
            Self::Editorial => "editorial",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "stacked" | "vertical" | "tower" => Self::Stacked,
            "editorial" | "left" | "poster" | "split" => Self::Editorial,
            _ => Self::Classic,
        }
    }
}

/// Top shell bar silhouette: floating Dynamic Island pill vs full-width minimal top bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BarStyle {
    #[default]
    Pill,
    Topbar,
}

impl BarStyle {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pill => "pill",
            Self::Topbar => "topbar",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "topbar" | "bar" | "strip" | "full" | "panel" => Self::Topbar,
            _ => Self::Pill,
        }
    }
}

/// Control Center internal arrangement preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CcLayout {
    #[default]
    Classic,
    Compact,
    MediaFirst,
}

impl CcLayout {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Compact => "compact",
            Self::MediaFirst => "media_first",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "compact" | "minimal" | "lite" => Self::Compact,
            "media_first" | "media" | "sliders_first" | "sliders" => Self::MediaFirst,
            _ => Self::Classic,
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
/// Kept optically quieter than the parent frame so buttons never turn into bright wireframes.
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
    let boost = if highlighted { 0.28 } else { 0.0 };
    GlassSurface::new()
        .material(Material::LiquidGlass)
        .shape(Shape::RoundedRectangle { radius: r })
        .bounds(x / p.surf_w, y / p.surf_h, w / p.surf_w, h / p.surf_h)
        .curvature((r * 0.72).clamp(8.0, 16.0))
        .bevel((8.0 + h.min(w) * 0.065).clamp(7.5, 13.0))
        .refraction(13.0 + boost * 6.5)
        .dispersion(0.08 + boost * 0.05)
        .blur(p.blur_radius)
        .tint(0.0, 0.0, p.alpha, p.is_light)
        .roughness(-1.0)
        .specular(1.12 + boost)
        .fresnel(0.62 + boost * 0.25)
        .rim_boost(0.95 + boost)
        .style_mode(p.style_mode)
        .element_type(27.5)
        .deformation(0.0)
        .pointer_pos(p.pointer.0, p.pointer.1)
}

/// Smoothly interpolates per-control hover intensities (`0.0..1.0`) so highlights
/// ease in/out (~140ms rise / ~200ms release) instead of snapping instantaneously.
/// Removes settled zero entries so idle CPU drops back to zero.
#[derive(Debug, Default)]
pub struct HoverRamp {
    active_key: Option<u64>,
    values: Vec<(u64, f32)>,
}

impl HoverRamp {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_active(&mut self, key: Option<u64>) {
        self.active_key = key;
        if let Some(k) = key {
            if !self.values.iter().any(|(ek, _)| *ek == k) {
                self.values.push((k, 0.0));
            }
        }
    }

    pub fn clear(&mut self) {
        self.active_key = None;
        self.values.clear();
    }

    /// Current eased hover weight (`0.0..1.0`) for `key`.
    pub fn get(&self, key: u64) -> f32 {
        self.values
            .iter()
            .find(|(ek, _)| *ek == key)
            .map(|(_, v)| *v)
            .unwrap_or(0.0)
    }

    pub fn is_animating(&self) -> bool {
        self.values.iter().any(|(k, v)| {
            let target = if self.active_key == Some(*k) {
                1.0
            } else {
                0.0
            };
            (target - *v).abs() > 0.004
        })
    }

    /// Advances all hover weights by `dt` seconds. Returns `true` if any value changed.
    pub fn update(&mut self, dt: f32) -> bool {
        if self.values.is_empty() {
            return false;
        }
        let eff_dt = dt.clamp(0.001, 0.05);
        let rise = 1.0 - (-28.0 * eff_dt).exp(); // ~95ms crisp tactile rise
        let fall = 1.0 - (-18.0 * eff_dt).exp(); // ~150ms smooth release
        let mut changed = false;
        let active = self.active_key;
        self.values.retain_mut(|(k, v)| {
            let target = if active == Some(*k) { 1.0 } else { 0.0 };
            let diff = target - *v;
            if diff.abs() <= 0.004 {
                if *v != target {
                    *v = target;
                    changed = true;
                }
                return target > 0.0;
            }
            let alpha = if target > *v { rise } else { fall };
            *v = (*v + diff * alpha).clamp(0.0, 1.0);
            changed = true;
            true
        });
        changed
    }

    /// Hash quantized hover weights into an overlay cache key.
    pub fn hash_into(&self, h: &mut impl std::hash::Hasher) {
        let mut items: Vec<(u64, u8)> = self
            .values
            .iter()
            .filter(|(_, v)| *v > 0.008)
            .map(|(k, v)| (*k, (*v * 128.0).round() as u8))
            .collect();
        items.sort_unstable_by_key(|(k, _)| *k);
        items.len().hash(h);
        for (k, q) in items {
            k.hash(h);
            q.hash(h);
        }
    }

    /// Linearly blends `base` and `hover` RGBA colors by `t` (`0.0..1.0`).
    #[inline]
    pub fn lerp_rgba(base: [u8; 4], hover: [u8; 4], t: f32) -> [u8; 4] {
        let w = t.clamp(0.0, 1.0);
        if w <= 0.001 {
            return base;
        }
        if w >= 0.999 {
            return hover;
        }
        let inv = 1.0 - w;
        [
            (base[0] as f32 * inv + hover[0] as f32 * w).round() as u8,
            (base[1] as f32 * inv + hover[1] as f32 * w).round() as u8,
            (base[2] as f32 * inv + hover[2] as f32 * w).round() as u8,
            (base[3] as f32 * inv + hover[3] as f32 * w).round() as u8,
        ]
    }
}

use std::hash::Hash;
