use glass_core::geometry::Shape;
use glass_core::material::Material;
use glass_core::{GlassRenderer, GlassSurface, SharedGpu};
use glass_platform::wallpaper::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};

const RIPPLE_DURATION_SECS: f32 = 1.55;

pub struct WaylandWindow {
    pub surface: wl_surface::WlSurface,
    pub display: *mut std::ffi::c_void,
}

unsafe impl Send for WaylandWindow {}
unsafe impl Sync for WaylandWindow {}

impl HasWindowHandle for WaylandWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for WaylandWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

#[derive(Clone, Copy)]
pub struct RippleWave {
    pub started_at: Instant,
    pub origin: [f32; 2],
}

#[derive(Clone, Copy)]
struct Snowflake {
    x: f32,
    y: f32,
    r: f32,
    vy: f32,
    sway_amp: f32,
    sway_freq: f32,
    phase: f32,
    alpha: f32,
}

const SNOWFLAKE_COUNT: usize = 36;

/// Full-screen, click-through underwater optical ripple + optional lightweight snowfall surface (`Layer::Overlay`).
/// Stays completely transparent and zero-cost at idle (`render(&[])`).
pub struct RippleOverlay {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub window_wrapper: Arc<WaylandWindow>,
    pub renderer: Option<GlassRenderer>,
    pub width: u32,
    pub height: u32,
    pub active: bool,
    pub waves: Vec<RippleWave>,
    pub snowfall_enabled: bool,
    pub power_save: bool,
    flakes: Vec<Snowflake>,
    snow_clock: f32,
    pub needs_redraw: bool,
}

impl RippleOverlay {
    pub fn new<D>(
        qh: &QueueHandle<D>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        display_ptr: *mut std::ffi::c_void,
    ) -> Self
    where
        D: Dispatch<wl_surface::WlSurface, smithay_client_toolkit::compositor::SurfaceData>
            + Dispatch<
                smithay_client_toolkit::reexports::protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
                smithay_client_toolkit::shell::wlr_layer::LayerSurfaceData,
            > + 'static,
{
        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-ripple"),
            None,
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer_surface.set_size(0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        Self {
            layer_surface: Some(layer_surface),
            surface,
            window_wrapper,
            renderer: None,
            width: 1920,
            height: 1080,
            active: false,
            waves: Vec::new(),
            snowfall_enabled: false,
            power_save: false,
            flakes: Vec::new(),
            snow_clock: 0.0,
            needs_redraw: false,
        }
    }

    fn ensure_flakes(&mut self) {
        if !self.flakes.is_empty() {
            return;
        }
        let w = self.width.max(640) as f32;
        let h = self.height.max(480) as f32;
        self.flakes = (0..SNOWFLAKE_COUNT)
            .map(|i| {
                let fi = i as f32;
                let u = ((fi * 0.618_034) % 1.0).abs();
                let v = (((fi * 0.381_966) + 0.17) % 1.0).abs();
                let depth = (i % 4) as f32 / 3.0;
                Snowflake {
                    x: u * w,
                    y: v * h,
                    r: 1.6 + depth * 2.0,
                    vy: 24.0 + depth * 30.0,
                    sway_amp: 8.0 + depth * 12.0,
                    sway_freq: 0.7 + (i % 5) as f32 * 0.18,
                    phase: fi * 1.37,
                    alpha: 0.28 + depth * 0.40,
                }
            })
            .collect();
    }

    pub fn set_snowfall(&mut self, enabled: bool) {
        if self.snowfall_enabled == enabled {
            return;
        }
        self.snowfall_enabled = enabled;
        if enabled {
            self.ensure_flakes();
        } else {
            self.flakes.clear();
        }
        self.needs_redraw = true;
    }

    pub fn is_snow_only(&self) -> bool {
        self.snowfall_enabled && !self.power_save && !self.active && self.waves.is_empty()
    }

    pub fn surface_id(&self) -> wayland_client::backend::ObjectId {
        self.surface.id()
    }

    pub fn apply_input_region<D>(&self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        // Always empty input region so the entire overlay is 100% click-through.
        let empty = compositor.wl_compositor().create_region(qh, ());
        self.surface.set_input_region(Some(&empty));
        empty.destroy();
        self.surface.commit();
    }

    pub fn configure(&mut self, configure: LayerSurfaceConfigure) {
        self.set_screen_geometry(configure.new_size.0, configure.new_size.1);
    }

    pub fn set_screen_geometry(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w == self.width && h == self.height) {
            return;
        }
        // Resizing discards the GPU snapshot. Clear any in-flight wave.
        self.needs_redraw |= self.active;
        self.active = false;
        self.waves.clear();
        self.width = w;
        self.height = h;
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(w, h);
        }
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for ripple overlay");
        renderer.set_power_save(false);
        self.renderer = Some(renderer);
    }

    pub fn trigger(
        &mut self,
        origin_norm: Option<[f32; 2]>,
        wallpaper_cache: Option<&[u8]>,
        fallback_bg: Option<&[u8]>,
        fb_size: (u32, u32),
    ) {
        let origin = origin_norm.unwrap_or_else(|| {
            if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
                [
                    (cx as f32 / self.width.max(1) as f32).clamp(0.05, 0.95),
                    (cy as f32 / self.height.max(1) as f32).clamp(0.05, 0.95),
                ]
            } else {
                [0.5, 0.5]
            }
        });

        let Some(renderer) = &mut self.renderer else {
            return;
        };
        // Retriggers reuse the snapshot on the GPU, avoiding self-capture.
        if !self.active {
            let bg = Self::capture_screen(
                self.width,
                self.height,
                wallpaper_cache,
                fallback_bg,
                fb_size,
            );
            renderer.update_background(self.width, self.height, &bg);
        }

        self.waves
            .retain(|w| w.started_at.elapsed().as_secs_f32() < RIPPLE_DURATION_SECS);
        if self.waves.len() >= 6 {
            self.waves.remove(0);
        }
        self.waves.push(RippleWave {
            started_at: Instant::now(),
            origin,
        });
        self.active = true;
        self.needs_redraw = true;
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        let mut animating = false;
        if self.active {
            self.waves
                .retain(|w| w.started_at.elapsed().as_secs_f32() < RIPPLE_DURATION_SECS);
            if self.waves.is_empty() {
                self.active = false;
                self.needs_redraw = true;
            }
            animating = true;
        }

        if self.snowfall_enabled && !self.power_save {
            self.ensure_flakes();
            let eff_dt = dt.clamp(0.001, 0.05);
            self.snow_clock = (self.snow_clock + eff_dt) % 3600.0;
            let w = self.width.max(640) as f32;
            let h = self.height.max(480) as f32;
            for f in &mut self.flakes {
                f.y += f.vy * eff_dt;
                if f.y > h + f.r * 2.0 {
                    f.y = -f.r * 2.0;
                }
                let vx = (self.snow_clock * f.sway_freq + f.phase).cos() * f.sway_amp;
                f.x = (f.x + vx * eff_dt).rem_euclid(w);
            }
            animating = true;
        }
        animating
    }

    pub fn draw(&mut self) -> bool {
        let Some(renderer) = &mut self.renderer else {
            return false;
        };

        self.waves
            .retain(|w| w.started_at.elapsed().as_secs_f32() < RIPPLE_DURATION_SECS);
        let snow_active = self.snowfall_enabled && !self.power_save;
        if (!self.active || self.waves.is_empty()) && !snow_active {
            self.active = false;
            let _ = renderer.render(&[]);
            self.needs_redraw = false;
            return false;
        }

        let mut surfaces: Vec<GlassSurface> =
            Vec::with_capacity(self.waves.len() + if snow_active { self.flakes.len() } else { 0 });

        if self.active && !self.waves.is_empty() {
            for w in &self.waves {
                let age = w.started_at.elapsed().as_secs_f32();
                let fade = 1.0 - ((age - 1.05).max(0.0) / 0.50).clamp(0.0, 1.0);
                surfaces.push(
                    GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::RoundedRectangle { radius: 0.0 })
                        .bounds(0.0, 0.0, 1.0, 1.0)
                        .curvature(0.0)
                        .bevel(12.0)
                        .refraction(30.5)
                        .dispersion(0.135)
                        .blur(0.0)
                        .specular(1.30)
                        .fresnel(0.65)
                        .style_mode(2.0)
                        .tint(age, fade, 1.0, 0.0)
                        .element_type(29.0)
                        .pointer_pos(w.origin[0], w.origin[1]),
                );
            }
        } else {
            self.active = false;
        }

        if snow_active {
            let sw = self.width.max(1) as f32;
            let sh = self.height.max(1) as f32;
            for f in &self.flakes {
                let d = f.r * 2.0;
                surfaces.push(
                    GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::RoundedRectangle { radius: f.r })
                        .bounds((f.x - f.r) / sw, (f.y - f.r) / sh, d / sw, d / sh)
                        .curvature(0.0)
                        .bevel(1.0)
                        .refraction(0.0)
                        .dispersion(0.0)
                        .blur(0.0)
                        .specular(0.0)
                        .fresnel(0.0)
                        .style_mode(0.0)
                        .tint(0.0, 0.0, f.alpha, 1.0)
                        .element_type(27.0)
                        .pointer_pos(-10.0, -10.0),
                );
            }
        }

        let _ = renderer.render(&surfaces);
        self.needs_redraw = false;
        true
    }

    fn capture_screen(
        dw: u32,
        dh: u32,
        wallpaper_cache: Option<&[u8]>,
        fallback_bg: Option<&[u8]>,
        fb_size: (u32, u32),
    ) -> Vec<u8> {
        if let Ok(out) = Command::new("grim").args(["-t", "ppm", "-"]).output() {
            if out.status.success() {
                if let Some((sw, sh, rgba)) = Self::parse_ppm_p6(&out.stdout) {
                    return if sw == dw && sh == dh {
                        rgba
                    } else {
                        Self::scale_rgba_nearest(&rgba, sw, sh, dw, dh)
                    };
                }
            }
        }
        // Build the original wallpaper crop only if screen capture fails.
        if let Some(cache) = wallpaper_cache {
            if dw <= 1920 {
                return WallpaperManager::get_wallpaper_crop(cache, 0, 0, dw, dh);
            }
            return Self::scale_rgba_nearest(cache, 1920, 1080, dw, dh);
        }
        if let Some(bg) = fallback_bg {
            if fb_size.0 > 0 && fb_size.1 > 0 && bg.len() >= (fb_size.0 * fb_size.1 * 4) as usize {
                return Self::scale_rgba_nearest(bg, fb_size.0, fb_size.1, dw, dh);
            }
        }
        let mut solid = vec![0u8; (dw * dh * 4) as usize];
        for px in solid.as_chunks_mut::<4>().0 {
            px[0] = 22;
            px[1] = 30;
            px[2] = 44;
            px[3] = 255;
        }
        solid
    }

    fn parse_ppm_p6(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
        if bytes.len() < 8 || &bytes[..2] != b"P6" {
            return None;
        }
        let mut idx = 2usize;
        let mut tokens = Vec::with_capacity(3);
        while tokens.len() < 3 && idx < bytes.len() {
            while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx < bytes.len() && bytes[idx] == b'#' {
                while idx < bytes.len() && bytes[idx] != b'\n' {
                    idx += 1;
                }
                continue;
            }
            let start = idx;
            while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx > start {
                let s = std::str::from_utf8(&bytes[start..idx]).ok()?;
                tokens.push(s.parse::<u32>().ok()?);
            }
        }
        if tokens.len() < 3 || idx >= bytes.len() || tokens[0] == 0 || tokens[1] == 0 {
            return None;
        }
        idx += 1; // Single whitespace byte after maxval per PPM spec
        let (w, h) = (tokens[0], tokens[1]);
        let needed = (w as usize) * (h as usize) * 3;
        if idx + needed > bytes.len() {
            return None;
        }
        let rgb = &bytes[idx..idx + needed];
        let mut rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        for (src, dst) in rgb
            .as_chunks::<3>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
        }
        Some((w, h, rgba))
    }

    fn scale_rgba_nearest(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
        if sw == dw && sh == dh {
            return src.to_vec();
        }
        let mut dst = vec![0u8; (dw * dh * 4) as usize];
        for dy in 0..dh {
            let sy = ((dy as u64 * sh as u64) / dh.max(1) as u64).min(sh.saturating_sub(1) as u64)
                as usize;
            let srow = sy * sw as usize;
            let drow = (dy * dw) as usize;
            for dx in 0..dw {
                let sx = ((dx as u64 * sw as u64) / dw.max(1) as u64)
                    .min(sw.saturating_sub(1) as u64) as usize;
                let si = (srow + sx) * 4;
                let di = (drow + dx as usize) * 4;
                if si + 3 < src.len() && di + 3 < dst.len() {
                    dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
                }
            }
        }
        dst
    }
}
