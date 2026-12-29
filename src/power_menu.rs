//! Standalone floating Liquid Glass Power / Session menu (`Layer::Overlay`, centered).
//! Zero CPU/GPU wakeups when closed; triggered from Control Center or `atlantis session`.

use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu, Spring, SpringParams};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorState, SurfaceData};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
    LayerSurfaceData,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::process::Command;
use std::sync::Arc;
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const PM_W: u32 = 640;
pub const PM_H: u32 = 216;
const CARD_W: f32 = 592.0;
const CARD_H: f32 = 168.0;
const BTN_COUNT: usize = 5;

struct PowerWindow {
    surface: wl_surface::WlSurface,
    display: *mut std::ffi::c_void,
}

unsafe impl Send for PowerWindow {}
unsafe impl Sync for PowerWindow {}

impl HasWindowHandle for PowerWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for PowerWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

pub struct PowerMenuWidget {
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    window_wrapper: Arc<PowerWindow>,

    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,

    pub is_open: bool,
    pub selected: usize,
    pub armed: Option<usize>, // Second-click safety confirmation for Reboot / Power Off
    pub hovered: Option<usize>,
    hover_ramp: crate::appearance::HoverRamp,
    pub cursor_pos: [f32; 2],
    pub open_spring: Spring,

    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,
    overlay_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    last_overlay_key: u64,
    pub needs_redraw: bool,
    pub needs_input_region_update: bool,

    pub style_mode: f32,
    pub theme_mode: u32,
    pub accent_color: [u8; 3],
    pub blur_radius: f32,
    pub power_save: bool,
    pub hover_effects: bool,
    pub pure_bw: bool,
    pub panel_layout: crate::appearance::PanelLayout,
    pub sub_glass: crate::appearance::SubGlassMode,
    font: QuicksandFont,
}

impl PowerMenuWidget {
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
        let width = PM_W;
        let height = PM_H;
        let pos_x = (1920i32 - width as i32) / 2;
        let pos_y = (1080i32 - height as i32) / 2;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-power"),
            None,
        );
        // Empty anchor centers the layer surface on both axes.
        layer_surface.set_anchor(Anchor::empty());
        layer_surface.set_size(width, height);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(PowerWindow {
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
            is_open: false,
            selected: 0,
            armed: None,
            hovered: None,
            hover_ramp: crate::appearance::HoverRamp::new(),
            cursor_pos: [-10.0, -10.0],
            open_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 360.0,
                    damping: 30.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.001,
                },
            ),
            wallpaper_crop: None,
            is_wallpaper_light: false,
            overlay_buffer: Vec::new(),
            overlay_dirty: true,
            last_overlay_key: 0,
            needs_redraw: true,
            needs_input_region_update: true,
            style_mode: 2.0,
            theme_mode: 0,
            accent_color: [18, 108, 224],
            blur_radius: 6.0,
            power_save: false,
            hover_effects: true,
            pure_bw: true,
            panel_layout: crate::appearance::PanelLayout::Unified,
            sub_glass: crate::appearance::SubGlassMode::Flat,
            font: QuicksandFont::new(),
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn set_screen_geometry(&mut self, w: u32, h: u32) {
        self.pos_x = (w as i32 - self.width as i32) / 2;
        self.pos_y = (h as i32 - self.height as i32) / 2;
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for power menu");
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

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        self.is_wallpaper_light = WallpaperManager::is_buffer_light(&crop);
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false,
            2 => true,
            _ => self.is_wallpaper_light,
        }
    }

    pub fn open(&mut self) {
        if !self.is_open {
            self.is_open = true;
            self.armed = None;
            self.selected = 0;
            self.hovered = None;
            self.open_spring.set_target(1.0);
            if let Some(ls) = &self.layer_surface {
                ls.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
            }
            self.needs_input_region_update = true;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn close(&mut self) {
        if self.is_open {
            self.is_open = false;
            self.armed = None;
            self.hovered = None;
            self.hover_ramp.clear();
            self.open_spring.set_target(0.0);
            if let Some(ls) = &self.layer_surface {
                ls.set_keyboard_interactivity(KeyboardInteractivity::None);
            }
            self.needs_input_region_update = true;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn toggle(&mut self) {
        if self.is_open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_open || self.open_spring.value > 0.05 {
            region.add(0, 0, self.width as i32, self.height as i32);
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    fn slot_geometry(&self, idx: usize) -> (f32, f32, f32, f32) {
        let card_left = ((self.width as f32) - CARD_W) * 0.5;
        let card_top = ((self.height as f32) - CARD_H) * 0.5;
        let gap = 14.0f32;
        let pad_x = 22.0f32;
        let slot_w = (CARD_W - pad_x * 2.0 - gap * (BTN_COUNT as f32 - 1.0)) / BTN_COUNT as f32;
        let cx = card_left + pad_x + idx as f32 * (slot_w + gap) + slot_w * 0.5;
        let cy = card_top + 96.0;
        (cx, cy, slot_w * 0.5, 48.0)
    }

    fn hit_slot(&self, px: f32, py: f32) -> Option<usize> {
        for i in 0..BTN_COUNT {
            let (cx, cy, hw, hh) = self.slot_geometry(i);
            if (px - cx).abs() <= hw && (py - cy).abs() <= hh {
                return Some(i);
            }
        }
        None
    }

    fn hit_close(&self, px: f32, py: f32) -> bool {
        let card_right = ((self.width as f32) + CARD_W) * 0.5;
        let card_top = ((self.height as f32) - CARD_H) * 0.5;
        (px - (card_right - 26.0)).abs() <= 16.0 && (py - (card_top + 24.0)).abs() <= 16.0
    }

    fn execute_action(&mut self, idx: usize) {
        let needs_confirm = matches!(idx, 3 | 4);
        if needs_confirm && self.armed != Some(idx) {
            self.armed = Some(idx);
            self.overlay_dirty = true;
            self.needs_redraw = true;
            return;
        }
        match idx {
            0 => crate::compositor::lock_screen(),
            1 => {
                let _ = Command::new("systemctl").arg("suspend").spawn();
            }
            2 => {
                if Command::new("hyprctl")
                    .args(["dispatch", "exit"])
                    .spawn()
                    .is_err()
                {
                    let user = std::env::var("USER").unwrap_or_default();
                    let _ = Command::new("loginctl")
                        .args(["terminate-user", &user])
                        .spawn();
                }
            }
            3 => {
                let _ = Command::new("systemctl").arg("reboot").spawn();
            }
            4 => {
                let _ = Command::new("systemctl").arg("poweroff").spawn();
            }
            _ => {}
        }
        self.close();
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        if !self.is_open {
            return false;
        }
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                let prev = self.hovered;
                self.hovered = self.hit_slot(px, py);
                if let Some(i) = self.hovered {
                    self.selected = i;
                }
                if prev != self.hovered {
                    self.hover_ramp.set_active(self.hovered.map(|i| i as u64));
                    self.needs_redraw = true;
                }
                self.needs_redraw = true;
                true
            }
            PointerEventKind::Leave { .. } => {
                self.cursor_pos = [-10.0, -10.0];
                if self.hovered.is_some() {
                    self.hovered = None;
                    self.hover_ramp.set_active(None);
                    self.needs_redraw = true;
                }
                true
            }
            PointerEventKind::Press { button, .. } => {
                if button == 273 {
                    self.close();
                    return true;
                }
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                if self.hit_close(px, py) {
                    self.close();
                    return true;
                }
                if let Some(idx) = self.hit_slot(px, py) {
                    self.selected = idx;
                    self.execute_action(idx);
                    return true;
                }
                // Clicking empty space outside an action disarms or closes.
                if self.armed.is_some() {
                    self.armed = None;
                    self.overlay_dirty = true;
                    self.needs_redraw = true;
                } else {
                    self.close();
                }
                true
            }
            _ => false,
        }
    }

    pub fn on_keyboard_event(&mut self, event: &KeyEvent) -> bool {
        if !self.is_open {
            return false;
        }
        match event.keysym {
            Keysym::Escape => {
                self.close();
                true
            }
            Keysym::Left | Keysym::h => {
                self.selected = if self.selected == 0 {
                    BTN_COUNT - 1
                } else {
                    self.selected - 1
                };
                self.armed = None;
                self.overlay_dirty = true;
                self.needs_redraw = true;
                true
            }
            Keysym::Right | Keysym::l | Keysym::Tab => {
                self.selected = (self.selected + 1) % BTN_COUNT;
                self.armed = None;
                self.overlay_dirty = true;
                self.needs_redraw = true;
                true
            }
            Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                self.execute_action(self.selected);
                true
            }
            _ => false,
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.open_spring.is_at_rest() || self.hover_ramp.is_animating();
            self.open_spring.snap_to_target();
            self.hover_ramp.set_active(self.hovered.map(|i| i as u64));
            self.hover_ramp.update(1.0);
            if changed {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let eff_dt = dt.clamp(0.001, 0.033);
        let hover_anim = self.hover_ramp.update(eff_dt);
        if hover_anim {
            self.needs_redraw = true;
        }
        let was_active = !self.open_spring.is_at_rest();
        self.open_spring.update(eff_dt);
        if (self.open_spring.value - self.open_spring.target).abs() < 0.003
            && self.open_spring.velocity.abs() < 0.01
        {
            self.open_spring.snap_to_target();
        }
        if was_active && self.open_spring.is_at_rest() && !self.is_open {
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }
        !self.open_spring.is_at_rest() || self.hover_ramp.is_animating()
    }

    fn overlay_key(&self, t: f32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        ((t * 100.0) as i32).hash(&mut h);
        self.selected.hash(&mut h);
        self.armed.hash(&mut h);
        self.hover_ramp.hash_into(&mut h);
        self.effective_is_light().hash(&mut h);
        self.accent_color.hash(&mut h);
        self.pure_bw.hash(&mut h);
        self.panel_layout.hash(&mut h);
        self.sub_glass.hash(&mut h);
        h.finish()
    }

    fn draw_segment(
        buf: &mut [u8],
        w: u32,
        h: u32,
        p0: (f32, f32),
        p1: (f32, f32),
        half_thick: f32,
        col: [u8; 4],
    ) {
        let (x0, y0) = p0;
        let (x1, y1) = p1;
        let min_x = (x0.min(x1) - half_thick - 1.5).floor().max(0.0) as i32;
        let max_x = (x0.max(x1) + half_thick + 1.5).ceil().min(w as f32 - 1.0) as i32;
        let min_y = (y0.min(y1) - half_thick - 1.5).floor().max(0.0) as i32;
        let max_y = (y0.max(y1) + half_thick + 1.5).ceil().min(h as f32 - 1.0) as i32;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = (dx * dx + dy * dy).max(1e-6);
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let t = (((fx - x0) * dx + (fy - y0) * dy) / len_sq).clamp(0.0, 1.0);
                let cx = x0 + t * dx;
                let cy = y0 + t * dy;
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - half_thick;
                let cov = (0.75 - d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = ((py as u32 * w + px as u32) * 4) as usize;
                let sa = (col[3] as f32 / 255.0) * cov;
                let da = buf[idx + 3] as f32 / 255.0;
                let oa = sa + da * (1.0 - sa);
                if oa > 0.0 {
                    for c in 0..3 {
                        let sc = col[c] as f32 / 255.0;
                        let dc = buf[idx + c] as f32 / 255.0;
                        buf[idx + c] =
                            (((sc * sa + dc * da * (1.0 - sa)) / oa) * 255.0).round() as u8;
                    }
                    buf[idx + 3] = (oa * 255.0).round() as u8;
                }
            }
        }
    }

    fn draw_logout_icon(buf: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, col: [u8; 4]) {
        UIFont::draw_rounded_rect_stroke(buf, w, h, cx - 3.5, cy, 5.0, 6.5, 2.0, 1.6, col);
        Self::draw_segment(buf, w, h, (cx - 2.0, cy), (cx + 7.5, cy), 0.85, col);
        Self::draw_segment(buf, w, h, (cx + 4.2, cy - 3.4), (cx + 7.8, cy), 0.85, col);
        Self::draw_segment(buf, w, h, (cx + 4.2, cy + 3.4), (cx + 7.8, cy), 0.85, col);
    }

    pub fn draw(&mut self) -> bool {
        let t = self.open_spring.value.clamp(0.0, 1.0);
        if t <= 0.005 && !self.is_open {
            if let Some(renderer) = &mut self.renderer {
                if !self.overlay_buffer.is_empty() {
                    if self.overlay_buffer.iter().any(|&b| b != 0) {
                        self.overlay_buffer.fill(0);
                        renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                    }
                    self.overlay_buffer = Vec::new();
                }
                let _ = renderer.render(&[]);
            }
            self.last_overlay_key = 0;
            return false;
        }

        let key = self.overlay_key(t);
        let needs_upload = self.overlay_dirty || key != self.last_overlay_key;
        if needs_upload {
            let req = (self.width * self.height * 4) as usize;
            if self.overlay_buffer.len() != req {
                self.overlay_buffer.resize(req, 0);
            } else {
                self.overlay_buffer.fill(0);
            }

            let is_light = self.effective_is_light();
            let a_u8 = |v: f32| (v * t).round().clamp(0.0, 255.0) as u8;
            let base_ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
            let ink = [base_ink[0], base_ink[1], base_ink[2], a_u8(255.0)];
            let sub = [base_ink[0], base_ink[1], base_ink[2], a_u8(215.0)];
            let shadow = if is_light {
                [0, 0, 0, 0]
            } else {
                crate::theme::sloped_shadow(self.pure_bw, self.accent_color, a_u8(135.0))
            };

            let card_left = ((self.width as f32) - CARD_W) * 0.5;
            let card_right = card_left + CARD_W;
            let card_top = ((self.height as f32) - CARD_H) * 0.5;

            self.font.draw_text_centered_y(
                &mut self.overlay_buffer,
                self.width,
                self.height,
                if let Some(i) = self.armed {
                    if i == 3 {
                        "Click Reboot again to confirm"
                    } else {
                        "Click Power Off again to confirm"
                    }
                } else {
                    "Session"
                },
                card_left + 24.0,
                card_top + 24.0,
                13.5,
                if self.armed.is_some() {
                    [255, 110, 96, a_u8(255.0)]
                } else {
                    sub
                },
                shadow,
                FontWeight::SemiBold,
            );
            UIFont::draw_close_icon(
                &mut self.overlay_buffer,
                self.width,
                self.height,
                card_right - 26.0,
                card_top + 24.0,
                6.0,
                sub,
            );

            let labels = ["Lock", "Sleep", "Logout", "Reboot", "Power Off"];
            let use_glass_tiles = self.panel_layout == crate::appearance::PanelLayout::Fragmented
                || self.sub_glass == crate::appearance::SubGlassMode::Glass;
            for (i, label) in labels.iter().enumerate() {
                let (cx, cy, hw, hh) = self.slot_geometry(i);
                let is_sel = self.selected == i || self.hovered == Some(i);
                let hov_t =
                    self.hover_ramp
                        .get(i as u64)
                        .max(if self.selected == i { 0.85 } else { 0.0 });
                let is_armed = self.armed == Some(i);
                let bg = if is_armed {
                    [232, 64, 58, a_u8(215.0)]
                } else if use_glass_tiles {
                    [0, 0, 0, 0]
                } else if is_light {
                    crate::appearance::HoverRamp::lerp_rgba(
                        [0, 0, 0, a_u8(5.0)],
                        [0, 0, 0, a_u8(10.0)],
                        hov_t,
                    )
                } else {
                    crate::appearance::HoverRamp::lerp_rgba(
                        [255, 255, 255, a_u8(5.0)],
                        [255, 255, 255, a_u8(12.0)],
                        hov_t,
                    )
                };
                let tile_ink = if is_armed {
                    [255, 255, 255, a_u8(255.0)]
                } else {
                    ink
                };
                let tile_shadow = if is_armed { [0, 0, 0, 0] } else { shadow };
                UIFont::draw_rounded_rect_fill(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    cx,
                    cy,
                    hw,
                    hh,
                    18.0,
                    bg,
                );
                if (is_sel || hov_t > 0.02) && !is_armed {
                    let rim_a = a_u8((if is_light { 85.0 } else { 110.0 }) * hov_t);
                    UIFont::draw_rounded_rect_stroke(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx,
                        cy,
                        hw,
                        hh,
                        18.0,
                        1.1,
                        if is_light {
                            [0, 0, 0, rim_a]
                        } else {
                            [255, 255, 255, rim_a]
                        },
                    );
                }
                let icon_y = cy - 11.0;
                match i {
                    0 => UIFont::draw_lock_icon(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx,
                        icon_y,
                        tile_ink,
                    ),
                    1 => UIFont::draw_moon_icon(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx,
                        icon_y,
                        tile_ink,
                    ),
                    2 => Self::draw_logout_icon(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx,
                        icon_y,
                        tile_ink,
                    ),
                    3 => UIFont::draw_restart_icon(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx,
                        icon_y,
                        tile_ink,
                    ),
                    _ => UIFont::draw_power_icon(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx,
                        icon_y,
                        tile_ink,
                    ),
                }
                self.font.draw_text_centered(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    label,
                    cx,
                    cy + 20.0,
                    12.5,
                    tile_ink,
                    tile_shadow,
                    FontWeight::SemiBold,
                );
            }
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };
        let slots: [(f32, f32, f32, f32); BTN_COUNT] =
            std::array::from_fn(|i| self.slot_geometry(i));
        if let Some(renderer) = &mut self.renderer {
            if needs_upload {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = key;
            }
            let scale = 0.92 + 0.08 * t;
            let cw = CARD_W * scale;
            let ch = CARD_H * scale;
            let x_norm = ((self.width as f32 - cw) * 0.5) / self.width as f32;
            let y_norm = ((self.height as f32 - ch) * 0.5) / self.height as f32;
            let (px, py) = if self.hover_effects && self.hovered.is_some() {
                (self.cursor_pos[0], self.cursor_pos[1])
            } else {
                (-10.0, -10.0)
            };
            let is_frag = self.panel_layout == crate::appearance::PanelLayout::Fragmented;
            let is_sub_glass = self.sub_glass == crate::appearance::SubGlassMode::Glass;
            let mut surfaces: Vec<GlassSurface> = Vec::with_capacity(6);
            if !is_frag {
                surfaces.push(
                    GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::RoundedRectangle { radius: 28.0 })
                        .bounds(
                            x_norm,
                            y_norm,
                            cw / self.width as f32,
                            ch / self.height as f32,
                        )
                        .curvature(20.0)
                        .bevel(14.0)
                        .refraction(16.0)
                        .dispersion(0.10)
                        .blur(self.blur_radius)
                        .tint(0.0, 0.0, t, is_light_f32)
                        .roughness(-1.0)
                        .specular(1.25)
                        .fresnel(0.65)
                        .rim_boost(1.15)
                        .style_mode(self.style_mode)
                        .element_type(27.0)
                        .deformation(0.0)
                        .pointer_pos(px, py),
                );
            }
            if is_frag || is_sub_glass {
                let gp = crate::appearance::GlassParams {
                    surf_w: self.width as f32,
                    surf_h: self.height as f32,
                    blur_radius: self.blur_radius,
                    style_mode: self.style_mode,
                    is_light: is_light_f32,
                    alpha: t,
                    pointer: (px, py),
                    element_type: 27.0,
                };
                for (i, &(cx, cy, hw, hh)) in slots.iter().enumerate() {
                    let hi = self.selected == i || self.hovered == Some(i);
                    let tx = cx - hw;
                    let ty = cy - hh;
                    let tw = hw * 2.0;
                    let th = hh * 2.0;
                    if is_frag {
                        surfaces.push(crate::appearance::floating_tile(
                            tx, ty, tw, th, 20.0, gp, hi,
                        ));
                    } else {
                        surfaces.push(crate::appearance::nested_tile(tx, ty, tw, th, 18.0, gp, hi));
                    }
                }
            }
            let _ = renderer.render(&surfaces);
            true
        } else {
            false
        }
    }
}
