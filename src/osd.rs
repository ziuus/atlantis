//! Floating Liquid Glass On-Screen Display (OSD) HUD for Volume, Mute, and Brightness.
//! Triggered via hardware-key IPC (`atlantis osd vol 65`, `atlantis osd mute 1`, `atlantis osd bright 40`)
//! or Control Center sliders. Zero CPU/GPU wakeups when hidden.

use glass_core::font::{FontWeight, QuicksandFont, UIFont};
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
            let ink = if is_light {
                [14, 18, 26, 255]
            } else {
                [248, 250, 255, 255]
            };
            let track = if is_light {
                [0, 0, 0, 32]
            } else {
                [255, 255, 255, 42]
            };
            let cx = self.width as f32 * 0.5;
            let cy = self.height as f32 * 0.5;
            let left = cx - PILL_W * 0.5;

            match self.kind {
                OsdKind::Volume => crate::island::IslandWidget::draw_speaker_icon(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    left + 24.0,
                    cy,
                    ink,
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
                    ink,
                ),
            }

            let rail_left = left + 46.0;
            let rail_w = PILL_W - 102.0;
            let ratio = if self.kind == OsdKind::Mute {
                0.0
            } else {
                (self.value_spring.value / 100.0).clamp(0.0, 1.0)
            };
            UIFont::draw_rounded_rect_fill(
                &mut self.overlay_buffer,
                self.width,
                self.height,
                rail_left + rail_w * 0.5,
                cy,
                rail_w * 0.5,
                2.5,
                2.5,
                track,
            );
            let fw = (rail_w * ratio).max(4.0);
            if self.kind != OsdKind::Mute {
                UIFont::draw_rounded_rect_fill(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    rail_left + fw * 0.5,
                    cy,
                    fw * 0.5,
                    2.5,
                    2.5,
                    ink,
                );
            }
            let txt = if self.kind == OsdKind::Mute {
                "Mute".to_string()
            } else {
                format!("{}%", self.value)
            };
            self.font.draw_text_centered(
                &mut self.overlay_buffer,
                self.width,
                self.height,
                &txt,
                left + PILL_W - 28.0,
                cy,
                12.2,
                ink,
                [0, 0, 0, 0],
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
