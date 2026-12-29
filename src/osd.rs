//! Floating Liquid Glass On-Screen Display (OSD) HUD for Volume, Mute, and Brightness.
//! Triggered via hardware-key IPC (`atlantis osd vol 65`, `atlantis osd mute 1`, `atlantis osd bright 40`)
//! or Control Center sliders. Zero CPU/GPU wakeups when hidden.

use glass_core::font::{FontWeight, QuicksandFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu, Spring, SpringParams};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorState, SurfaceData};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
    LayerSurfaceData,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const OSD_W: u32 = 304;
pub const OSD_H: u32 = 60;
const PILL_W: f32 = 272.0;
const PILL_H: f32 = 44.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Mute,
    Brightness,
}

struct OsdWindow {
    surface: wl_surface::WlSurface,
    display: *mut std::ffi::c_void,
}

unsafe impl Send for OsdWindow {}
unsafe impl Sync for OsdWindow {}

impl HasWindowHandle for OsdWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for OsdWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

pub struct OsdWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    window_wrapper: Arc<OsdWindow>,

    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,

    pub kind: OsdKind,
    pub value: u32, // 0..=100
    pub visible: bool,
    pub hide_at: Instant,
    pub alpha_spring: Spring,
    pub value_spring: Spring,

    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,
    overlay_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    last_key: u64,
    pub needs_redraw: bool,

    pub style_mode: f32,
    pub theme_mode: u32,
    pub blur_radius: f32,
    pub power_save: bool,
    pub accent_color: [u8; 3],
    pub pure_bw: bool,
    font: QuicksandFont,
}

impl OsdWidget {
    pub fn new<D>(
        qh: &QueueHandle<D>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        display_ptr: *mut std::ffi::c_void,
    ) -> Self
    where
        D: Dispatch<wl_surface::WlSurface, SurfaceData>
            + Dispatch<ZwlrLayerSurfaceV1, LayerSurfaceData>
            + 'static,
    {
        let width = OSD_W;
        let height = OSD_H;
        let pos_x = (1920i32 - width as i32) / 2;
        let pos_y = 1080i32 - height as i32 - 92;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-osd"),
            None,
        );
        layer_surface.set_anchor(Anchor::BOTTOM);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(0, 0, 92, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(OsdWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        Self {
            layer_surface: Some(layer_surface),
            surface,
            renderer: None,
            window_wrapper,
            pos_x,
            pos_y,
            width,
            height,
            kind: OsdKind::Volume,
            value: 50,
            visible: false,
            hide_at: Instant::now() - Duration::from_secs(10),
            alpha_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 320.0,
                    damping: 26.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            ),
            value_spring: Spring::with_params(
                50.0,
                SpringParams {
                    stiffness: 360.0,
                    damping: 28.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.05,
                },
            ),
            wallpaper_crop: None,
            is_wallpaper_light: false,
            overlay_buffer: Vec::new(),
            overlay_dirty: true,
            last_key: 0,
            needs_redraw: false,
            style_mode: 2.0,
            theme_mode: 0,
            blur_radius: 6.0,
            power_save: false,
            accent_color: [18, 108, 224],
            pure_bw: true,
            font: QuicksandFont::new(),
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for OSD");
        if let Some(crop) = &self.wallpaper_crop {
            renderer.update_background(self.width, self.height, crop);
        }
        self.renderer = Some(renderer);
    }

    pub fn configure(&mut self, configure: LayerSurfaceConfigure) {
        if configure.new_size.0 != 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 != 0 {
            self.height = configure.new_size.1;
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(self.width, self.height);
            if let Some(crop) = &self.wallpaper_crop {
                renderer.update_background(self.width, self.height, crop);
            }
        }
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        // OSD is always click-through so it never blocks apps beneath it.
        let region = compositor.wl_compositor().create_region(qh, ());
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        self.is_wallpaper_light = WallpaperManager::is_buffer_light(&crop);
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    pub fn show(&mut self, kind: OsdKind, value: u32) {
        let clamped = value.min(100);
        self.kind = kind;
        self.value = clamped;
        self.visible = true;
        self.hide_at = Instant::now() + Duration::from_millis(1450);
        self.alpha_spring.set_target(1.0);
        self.value_spring.set_target(clamped as f32);
        if self.power_save {
            self.alpha_spring.snap_to_target();
            self.value_spring.snap_to_target();
        }
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false,
            2 => true,
            _ => self.is_wallpaper_light,
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.visible && Instant::now() >= self.hide_at {
            self.visible = false;
            self.alpha_spring.set_target(0.0);
            self.needs_redraw = true;
        }
        if self.power_save {
            let changed = !self.alpha_spring.is_at_rest() || !self.value_spring.is_at_rest();
            self.alpha_spring.snap_to_target();
            self.value_spring.snap_to_target();
            if changed {
                self.overlay_dirty = true;
                self.needs_redraw = true;
            }
            return self.visible;
        }
        let eff_dt = dt.clamp(0.001, 0.033);
        let prev_v = self.value_spring.value;
        self.alpha_spring.update(eff_dt);
        self.value_spring.update(eff_dt);
        if (self.alpha_spring.value - self.alpha_spring.target).abs() < 0.004
            && self.alpha_spring.velocity.abs() < 0.01
        {
            self.alpha_spring.snap_to_target();
        }
        if (self.value_spring.value - self.value_spring.target).abs() < 0.2 {
            self.value_spring.snap_to_target();
        }
        if (prev_v - self.value_spring.value).abs() > 0.2 {
            self.overlay_dirty = true;
        }
        let active =
            self.visible || !self.alpha_spring.is_at_rest() || !self.value_spring.is_at_rest();
        if active {
            self.needs_redraw = true;
        }
        active
    }

    fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.kind as u8).hash(&mut h);
        self.value.hash(&mut h);
        (self.value_spring.value.round() as i32).hash(&mut h);
        self.effective_is_light().hash(&mut h);
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        let a = self.alpha_spring.value.clamp(0.0, 1.0);
        if a <= 0.005 && !self.visible {
            if !self.overlay_buffer.is_empty() {
                self.overlay_buffer = Vec::new();
                self.overlay_dirty = true;
            }
            if let Some(renderer) = &mut self.renderer {
                let _ = renderer.render(&[]);
            }
            return false;
        }
        let k = self.key();
        let dirty = self.overlay_dirty || k != self.last_key;
        if dirty {
            let req = (self.width * self.height * 4) as usize;
            if self.overlay_buffer.len() != req {
                self.overlay_buffer.resize(req, 0);
            } else {
                self.overlay_buffer.fill(0);
            }
            let is_light = self.effective_is_light();
            let ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
            let inv_ink = crate::theme::sloped_ink(!is_light, self.pure_bw, self.accent_color);
            let shadow = if is_light {
                [0, 0, 0, 0]
            } else {
                crate::theme::sloped_shadow(self.pure_bw, self.accent_color, 100)
            };
            let cx = self.width as f32 * 0.5;
            let cy = self.height as f32 * 0.5;
            let left = cx - PILL_W * 0.5;
            let cap_r = PILL_H * 0.5;
            let ratio = if self.kind == OsdKind::Mute {
                0.0
            } else {
                (self.value_spring.value / 100.0).clamp(0.0, 1.0)
            };
            let fill_w = (PILL_W * ratio).max(if ratio > 0.01 { 28.0 } else { 0.0 });
            let cap_fill = if is_light {
                [0, 0, 0, 224]
            } else {
                [255, 255, 255, 236]
            };

            // Full-sized rounded-SDF-clipped ceramic fill matching Control Center sliders
            if self.kind != OsdKind::Mute && fill_w > 1.0 {
                let x_min = left.max(0.0) as i32;
                let x_max = (left + fill_w).min(self.width as f32) as i32;
                let y_min = (cy - cap_r - 1.0).max(0.0) as i32;
                let y_max = (cy + cap_r + 1.0).min(self.height as f32) as i32;
                let hw = PILL_W * 0.5 - cap_r;
                let hh = 0.0f32;
                let fill_edge = left + fill_w;
                for py in y_min..y_max {
                    for px in x_min..x_max {
                        let fx = px as f32 + 0.5;
                        let fy = py as f32 + 0.5;
                        let qx = (fx - cx).abs() - hw;
                        let qy = (fy - cy).abs() - hh;
                        let ox = qx.max(0.0);
                        let oy = qy.max(0.0);
                        let sdf = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - cap_r;
                        let cov =
                            (0.5 - sdf).clamp(0.0, 1.0) * (fill_edge - fx + 0.5).clamp(0.0, 1.0);
                        if cov > 0.004 {
                            let idx = (py as usize * self.width as usize + px as usize) * 4;
                            let a = (cap_fill[3] as f32 / 255.0) * cov;
                            let inv = 1.0 - a;
                            let dst_a = self.overlay_buffer[idx + 3] as f32 / 255.0;
                            let out_a = a + dst_a * inv;
                            if out_a > 0.001 {
                                for c in 0..3 {
                                    let sp = cap_fill[c] as f32 / 255.0 * a;
                                    let dp = self.overlay_buffer[idx + c] as f32 / 255.0 * inv;
                                    self.overlay_buffer[idx + c] =
                                        ((sp + dp) / out_a * 255.0).clamp(0.0, 255.0) as u8;
                                }
                                self.overlay_buffer[idx + 3] =
                                    (out_a * 255.0).clamp(0.0, 255.0) as u8;
                            }
                        }
                    }
                }
            }

            let over_icon = self.kind != OsdKind::Mute && fill_w >= 30.0;
            let icon_ink = if over_icon { inv_ink } else { ink };
            match self.kind {
                OsdKind::Volume => crate::island::IslandWidget::draw_speaker_icon(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    left + 24.0,
                    cy,
                    icon_ink,
                    self.value > 0,
                ),
                OsdKind::Mute => crate::island::IslandWidget::draw_speaker_icon(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    left + 24.0,
                    cy,
                    [255, 82, 72, 255],
                    false,
                ),
                OsdKind::Brightness => crate::island::IslandWidget::draw_brightness_icon(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    left + 24.0,
                    cy,
                    icon_ink,
                ),
            }

            let label = match self.kind {
                OsdKind::Volume => "Sound",
                OsdKind::Mute => "Muted",
                OsdKind::Brightness => "Display",
            };
            let over_lbl = self.kind != OsdKind::Mute && fill_w >= 72.0;
            self.font.draw_text_centered_y(
                &mut self.overlay_buffer,
                self.width,
                self.height,
                label,
                left + 44.0,
                cy,
                13.0,
                if over_lbl { inv_ink } else { ink },
                if over_lbl { [0, 0, 0, 0] } else { shadow },
                FontWeight::SemiBold,
            );

            let txt = if self.kind == OsdKind::Mute {
                "Off".to_string()
            } else {
                format!("{}%", self.value)
            };
            let over_pct = self.kind != OsdKind::Mute && fill_w >= PILL_W - 28.0;
            self.font.draw_text_centered(
                &mut self.overlay_buffer,
                self.width,
                self.height,
                &txt,
                left + PILL_W - 28.0,
                cy,
                12.8,
                if over_pct { inv_ink } else { ink },
                if over_pct { [0, 0, 0, 0] } else { shadow },
                FontWeight::SemiBold,
            );
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };
        if let Some(renderer) = &mut self.renderer {
            if dirty {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_key = k;
            }
            let sw = self.width as f32;
            let sh = self.height as f32;
            let slide = (1.0 - a) * 10.0;
            let card = GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(Shape::Capsule)
                .bounds(
                    ((sw - PILL_W) * 0.5) / sw,
                    ((sh - PILL_H) * 0.5 + slide) / sh,
                    PILL_W / sw,
                    PILL_H / sh,
                )
                .curvature(16.0)
                .bevel(12.0)
                .refraction(14.0)
                .dispersion(0.10)
                .blur(self.blur_radius)
                .specular(1.15)
                .fresnel(0.60)
                .style_mode(self.style_mode)
                .tint(0.0, 0.0, a, is_light_f32)
                .element_type(27.0)
                .pointer_pos(-10.0, -10.0);
            let _ = renderer.render(&[card]);
            true
        } else {
            false
        }
    }
}
