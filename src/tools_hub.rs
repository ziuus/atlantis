//! Companion Top-Left Utilities & Studio panel (`Anchor::TOP | Anchor::LEFT`).
//! Split cleanly out of `clock.rs` so both panels stay tiny (~300px tall, 4 borderless glass tiles)
//! with zero expansion lag and zero duplication with `right_cc.rs` or `power_menu.rs`.

use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu, Spring, SpringParams};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorState, SurfaceData};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
    LayerSurfaceData,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const TH_W: u32 = 368;
pub const TH_H: u32 = 286;
const COMPACT_W: f32 = 42.0;
const COMPACT_H: f32 = 32.0;
const TILE_W: f32 = 152.0;
const TILE_H: f32 = 112.0;
const TILE_GAP: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolsAction {
    None,
    OpenClipboard,
    OpenWallpaper,
    ToggleRecord,
    CycleTheme,
    CycleStyle,
    TogglePowerSave,
    ToggleHoverEffects,
    TriggerRipple,
    OpenLauncher,
}

struct ToolsWindow {
    surface: wl_surface::WlSurface,
    display: *mut std::ffi::c_void,
}

unsafe impl Send for ToolsWindow {}
unsafe impl Sync for ToolsWindow {}

impl HasWindowHandle for ToolsWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for ToolsWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

pub struct ToolsHubWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    window_wrapper: Arc<ToolsWindow>,

    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,

    pub is_compact: bool,
    pub is_hovered: bool,
    pub is_hidden_by_window: bool,
    pub is_window_overlapping: bool,
    pub cursor_pos: [f32; 2],
    pub size_spring: Spring,
    pub last_hover_time: Instant,
    pub last_window_check: Instant,
    pub hovered_btn: Option<u8>,
    pub pending_action: ToolsAction,
    pub recording: bool,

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
    pub app_backdrop_solid: bool,
    pub pure_bw: bool,
    font: QuicksandFont,
}

impl ToolsHubWidget {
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
        let width = TH_W;
        let height = TH_H;
        // Sits immediately to the right of clock.rs compact telemetry pill (48..244).
        let pos_x = 254i32;
        let pos_y = 0i32;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-tools-hub"),
            None,
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(pos_y, 0, 0, pos_x);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(ToolsWindow {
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
            is_compact: true,
            is_hovered: false,
            is_hidden_by_window: false,
            is_window_overlapping: false,
            cursor_pos: [-10.0, -10.0],
            size_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 235.0,
                    damping: 23.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.001,
                },
            ),
            last_hover_time: Instant::now() - Duration::from_secs(60),
            last_window_check: Instant::now() - Duration::from_secs(60),
            hovered_btn: None,
            pending_action: ToolsAction::None,
            recording: false,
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
            app_backdrop_solid: true,
            pure_bw: true,
            font: QuicksandFont::new(),
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn take_action(&mut self) -> ToolsAction {
        std::mem::replace(&mut self.pending_action, ToolsAction::None)
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for tools hub");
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
        let fallback = WallpaperManager::is_buffer_light(&crop);
        self.is_wallpaper_light = crate::dock::DockWidget::region_is_light(
            Some(&crop),
            (self.width as usize, self.height as usize),
            (COMPACT_W * 0.5 + 4.0, 24.0),
            (24, 16),
            fallback,
        );
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    pub fn effective_style_mode(&self) -> f32 {
        if self.app_backdrop_solid && self.is_window_overlapping {
            0.0
        } else {
            self.style_mode
        }
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false,
            2 => true,
            _ => self.is_wallpaper_light,
        }
    }

    pub fn expand(&mut self) {
        if self.is_compact {
            self.is_compact = false;
            self.size_spring.set_target(1.0);
            self.last_hover_time = Instant::now();
            self.needs_input_region_update = true;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn collapse(&mut self) {
        if !self.is_compact {
            self.is_compact = true;
            self.hovered_btn = None;
            self.size_spring.set_target(0.0);
            self.needs_input_region_update = true;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn toggle_expand(&mut self) {
        if self.is_compact {
            self.expand();
        } else {
            self.collapse();
        }
    }

    pub fn dismiss_with_escape(&mut self) -> bool {
        if !self.is_hovered && self.is_compact {
            return false;
        }
        self.is_hovered = false;
        self.collapse();
        true
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(60);
    }

    pub fn check_window_overlap(&mut self) {
        if self.last_window_check.elapsed() < Duration::from_millis(200) {
            return;
        }
        self.last_window_check = Instant::now();
        let check_w = if self.is_compact {
            COMPACT_W as i32 + 12
        } else {
            self.width as i32
        };
        let check_h = if self.is_compact {
            44
        } else {
            self.height as i32
        };
        let overlapping =
            crate::island::IslandWidget::query_hyprland_overlap(self.pos_x, 0, check_w, check_h);
        if overlapping != self.is_window_overlapping {
            self.is_window_overlapping = overlapping;
            self.needs_redraw = true;
            self.needs_input_region_update = true;
        }
        let was_hidden = self.is_hidden_by_window;
        if !overlapping {
            self.is_hidden_by_window = false;
        } else if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
            let at_pill = cx >= self.pos_x && cx <= self.pos_x + COMPACT_W as i32 + 12 && cy <= 12;
            if at_pill || self.is_hovered || !self.is_compact {
                self.is_hidden_by_window = false;
                if at_pill || self.is_hovered {
                    self.last_hover_time = Instant::now();
                }
            } else if self.last_hover_time.elapsed() >= Duration::from_millis(1000) {
                self.is_hidden_by_window = true;
            }
        } else if self.is_compact && !self.is_hovered {
            self.is_hidden_by_window = true;
        }
        if was_hidden != self.is_hidden_by_window {
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }
    }

    pub fn is_inside(&self, px: f32, py: f32) -> bool {
        if self.is_compact {
            (0.0..=(COMPACT_W + 14.0)).contains(&px) && (0.0..=(COMPACT_H + 14.0)).contains(&py)
        } else {
            (0.0..=(TILE_W * 2.0 + TILE_GAP + 28.0)).contains(&px)
                && (0.0..=(TILE_H * 2.0 + TILE_GAP + 40.0)).contains(&py)
        }
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_hidden_by_window && self.is_compact {
            region.add(0, 0, COMPACT_W as i32 + 8, 3);
        } else if self.is_compact {
            region.add(0, 0, COMPACT_W as i32 + 14, COMPACT_H as i32 + 14);
        } else {
            region.add(
                0,
                0,
                (TILE_W * 2.0 + TILE_GAP + 28.0) as i32,
                (TILE_H * 2.0 + TILE_GAP + 40.0) as i32,
            );
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    fn tile_rect(&self, idx: usize) -> (f32, f32) {
        let col = (idx % 2) as f32;
        let row = (idx / 2) as f32;
        let cx = 14.0 + TILE_W * 0.5 + col * (TILE_W + TILE_GAP);
        let cy = 12.0 + TILE_H * 0.5 + row * (TILE_H + TILE_GAP);
        (cx, cy)
    }

    fn hit_button(&self, px: f32, py: f32) -> Option<u8> {
        for tile in 0..4 {
            let (tcx, tcy) = self.tile_rect(tile);
            if (px - tcx).abs() <= TILE_W * 0.5 && (py - tcy).abs() <= TILE_H * 0.5 {
                let is_right = px >= tcx;
                if tile == 3 {
                    let is_bot = py >= tcy + 8.0;
                    return Some(match (is_bot, is_right) {
                        (false, false) => 6, // Eco
                        (false, true) => 7,  // Splash
                        (true, false) => 8,  // Hover FX
                        (true, true) => 9,   // Apps
                    });
                }
                return Some((tile as u8) * 2 + if is_right { 1 } else { 0 });
            }
        }
        None
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        match event.kind {
            PointerEventKind::Enter { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                self.is_hidden_by_window = false;
                self.is_hovered = self.is_inside(px, py);
                self.last_hover_time = Instant::now();
                if self.is_hovered && self.is_compact {
                    self.expand();
                }
                self.needs_redraw = true;
                self.needs_input_region_update = true;
                true
            }
            PointerEventKind::Leave { .. } => {
                self.is_hovered = false;
                self.hovered_btn = None;
                self.cursor_pos = [-10.0, -10.0];
                self.last_hover_time = Instant::now();
                if !self.is_compact {
                    self.collapse();
                }
                self.needs_redraw = true;
                self.needs_input_region_update = true;
                true
            }
            PointerEventKind::Motion { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                self.last_hover_time = Instant::now();
                self.is_hovered = self.is_inside(px, py);
                if self.is_hovered && self.is_compact {
                    self.expand();
                }
                if !self.is_compact {
                    let prev = self.hovered_btn;
                    self.hovered_btn = self.hit_button(px, py);
                    if prev != self.hovered_btn {
                        self.overlay_dirty = true;
                    }
                }
                true
            }
            PointerEventKind::Press { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                if !self.is_inside(px, py) {
                    return false;
                }
                if self.is_compact {
                    self.expand();
                    return true;
                }
                self.last_hover_time = Instant::now();
                if let Some(btn) = self.hit_button(px, py) {
                    match btn {
                        0 => {
                            crate::compositor::take_screenshot();
                            self.collapse();
                        }
                        1 => {
                            self.pending_action = ToolsAction::ToggleRecord;
                            self.collapse();
                        }
                        2 => {
                            self.pending_action = ToolsAction::OpenClipboard;
                            self.collapse();
                        }
                        3 => {
                            self.pending_action = ToolsAction::OpenWallpaper;
                            self.collapse();
                        }
                        4 => self.pending_action = ToolsAction::CycleTheme,
                        5 => self.pending_action = ToolsAction::CycleStyle,
                        6 => self.pending_action = ToolsAction::TogglePowerSave,
                        7 => {
                            self.pending_action = ToolsAction::TriggerRipple;
                            self.collapse();
                        }
                        8 => self.pending_action = ToolsAction::ToggleHoverEffects,
                        _ => {
                            self.pending_action = ToolsAction::OpenLauncher;
                            self.collapse();
                        }
                    }
                    self.overlay_dirty = true;
                    self.needs_redraw = true;
                }
                true
            }
            _ => false,
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.size_spring.is_at_rest();
            self.size_spring.snap_to_target();
            if changed {
                self.overlay_dirty = true;
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let prev_t = self.size_spring.value.clamp(0.0, 1.0);
        let eff_dt = dt.clamp(0.001, 0.033);
        let was_active = !self.size_spring.is_at_rest();
        self.size_spring.update(eff_dt);
        if (self.size_spring.value - self.size_spring.target).abs() < 0.002
            && self.size_spring.velocity.abs() < 0.01
        {
            self.size_spring.snap_to_target();
        }
        let t = self.size_spring.value.clamp(0.0, 1.0);
        if !self.is_compact
            && !self.is_hovered
            && self.last_hover_time.elapsed().as_secs_f32() > 3.0
        {
            self.collapse();
        }
        if (prev_t < 0.06) != (t < 0.06)
            || (prev_t < 0.35) != (t < 0.35)
            || (was_active && self.size_spring.is_at_rest())
        {
            self.overlay_dirty = true;
            self.needs_input_region_update = true;
        }
        !self.size_spring.is_at_rest()
    }

    fn overlay_key(&self, t: f32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (t < 0.35).hash(&mut h);
        (t > 0.06).hash(&mut h);
        self.hovered_btn.hash(&mut h);
        self.recording.hash(&mut h);
        self.theme_mode.hash(&mut h);
        self.style_mode.to_bits().hash(&mut h);
        self.power_save.hash(&mut h);
        self.hover_effects.hash(&mut h);
        self.effective_is_light().hash(&mut h);
        self.accent_color.hash(&mut h);
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        if self.is_hidden_by_window && self.is_compact {
            if let Some(renderer) = &mut self.renderer {
                let _ = renderer.render(&[]);
            }
            return false;
        }
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let key = self.overlay_key(t);
        let dirty = self.overlay_dirty || key != self.last_overlay_key;
        if dirty {
            let req = (self.width * self.height * 4) as usize;
            if self.overlay_buffer.len() != req {
                self.overlay_buffer.resize(req, 0);
            } else {
                self.overlay_buffer.fill(0);
            }
            let is_light = self.effective_is_light();
            let ink = if is_light {
                if self.pure_bw {
                    [0, 0, 0, 255]
                } else {
                    [12, 16, 24, 255]
                }
            } else if self.pure_bw {
                [255, 255, 255, 255]
            } else {
                [248, 250, 255, 255]
            };
            let sub = if is_light {
                [42, 52, 68, 200]
            } else {
                [214, 224, 238, 195]
            };
            let tile_bg = if is_light {
                [0, 0, 0, 14]
            } else {
                [255, 255, 255, 20]
            };
            let hover_bg = if is_light {
                [0, 0, 0, 26]
            } else {
                [255, 255, 255, 36]
            };
            let shadow = [0, 0, 0, 0];

            if t < 0.35 {
                let cx = 6.0 + COMPACT_W * 0.5;
                let cy = 8.0 + COMPACT_H * 0.5;
                glass_core::font::icons::draw_vector_icon(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    cx,
                    cy,
                    14.5,
                    1.6,
                    ink,
                    glass_core::font::icons::ICON_GRID,
                );
                if self.recording {
                    UIFont::draw_rounded_rect_fill(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        cx + 12.0,
                        cy - 7.0,
                        3.0,
                        3.0,
                        3.0,
                        [255, 69, 58, 255],
                    );
                }
            }

            if t > 0.06 {
                let draw_pair = |buf: &mut [u8],
                                 font: &QuicksandFont,
                                 w: u32,
                                 h: u32,
                                 tcx: f32,
                                 tcy: f32,
                                 hdr: &str,
                                 left_lbl: &str,
                                 right_lbl: &str,
                                 left_id: u8,
                                 right_id: u8,
                                 left_active: bool,
                                 hovered: Option<u8>| {
                    font.draw_text_centered_y(
                        buf,
                        w,
                        h,
                        hdr,
                        tcx - TILE_W * 0.5 + 16.0,
                        tcy - 30.0,
                        12.0,
                        sub,
                        shadow,
                        FontWeight::SemiBold,
                    );
                    for (side, lbl, id, act) in [
                        (-1.0f32, left_lbl, left_id, left_active),
                        (1.0f32, right_lbl, right_id, false),
                    ] {
                        let bcx = tcx + side * 34.0;
                        let bcy = tcy + 14.0;
                        let bg = if act {
                            [235, 58, 52, 225]
                        } else if hovered == Some(id) {
                            hover_bg
                        } else {
                            tile_bg
                        };
                        let fg = if act { [255, 255, 255, 255] } else { ink };
                        UIFont::draw_rounded_rect_fill(buf, w, h, bcx, bcy, 30.0, 22.0, 14.0, bg);
                        font.draw_text_centered(
                            buf,
                            w,
                            h,
                            lbl,
                            bcx,
                            bcy,
                            11.5,
                            fg,
                            shadow,
                            FontWeight::SemiBold,
                        );
                    }
                };

                let (c0x, c0y) = self.tile_rect(0);
                draw_pair(
                    &mut self.overlay_buffer,
                    &self.font,
                    self.width,
                    self.height,
                    c0x,
                    c0y,
                    "Capture",
                    if self.recording { "Stop" } else { "Rec" },
                    "Shot",
                    1,
                    0,
                    self.recording,
                    self.hovered_btn,
                );
                let (c1x, c1y) = self.tile_rect(1);
                draw_pair(
                    &mut self.overlay_buffer,
                    &self.font,
                    self.width,
                    self.height,
                    c1x,
                    c1y,
                    "Pickers",
                    "Clip",
                    "Wall",
                    2,
                    3,
                    false,
                    self.hovered_btn,
                );
                let (c2x, c2y) = self.tile_rect(2);
                let th_lbl = match self.theme_mode {
                    1 => "Dark",
                    2 => "Light",
                    _ => "Auto",
                };
                let st_lbl = if self.style_mode >= 1.5 {
                    "Liquid"
                } else if self.style_mode >= 0.5 {
                    "Frost"
                } else {
                    "Solid"
                };
                draw_pair(
                    &mut self.overlay_buffer,
                    &self.font,
                    self.width,
                    self.height,
                    c2x,
                    c2y,
                    "Appearance",
                    th_lbl,
                    st_lbl,
                    4,
                    5,
                    false,
                    self.hovered_btn,
                );

                // Tile 3: 2x2 Effects & Launcher mini buttons
                let (c3x, c3y) = self.tile_rect(3);
                self.font.draw_text_centered_y(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    "Studio",
                    c3x - TILE_W * 0.5 + 16.0,
                    c3y - 34.0,
                    12.0,
                    sub,
                    shadow,
                    FontWeight::SemiBold,
                );
                let mini = [
                    (
                        -34.0,
                        -4.0,
                        if self.power_save { "Eco" } else { "Full" },
                        6u8,
                        self.power_save,
                    ),
                    (34.0, -4.0, "Splash", 7u8, false),
                    (
                        -34.0,
                        30.0,
                        if self.hover_effects {
                            "FX On"
                        } else {
                            "FX Off"
                        },
                        8u8,
                        self.hover_effects,
                    ),
                    (34.0, 30.0, "Apps", 9u8, false),
                ];
                for (dx, dy, lbl, id, act) in mini {
                    let bcx = c3x + dx;
                    let bcy = c3y + dy;
                    let bg = if act {
                        [
                            self.accent_color[0],
                            self.accent_color[1],
                            self.accent_color[2],
                            215,
                        ]
                    } else if self.hovered_btn == Some(id) {
                        hover_bg
                    } else {
                        tile_bg
                    };
                    let fg = if act {
                        crate::theme::contrast_ink(self.accent_color)
                    } else {
                        ink
                    };
                    UIFont::draw_rounded_rect_fill(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        bcx,
                        bcy,
                        30.0,
                        13.5,
                        10.0,
                        bg,
                    );
                    self.font.draw_text_centered(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        lbl,
                        bcx,
                        bcy,
                        11.0,
                        fg,
                        shadow,
                        FontWeight::SemiBold,
                    );
                }
            }
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };
        let eff_style = self.effective_style_mode();
        let tile_rects: [(f32, f32); 4] = [
            self.tile_rect(0),
            self.tile_rect(1),
            self.tile_rect(2),
            self.tile_rect(3),
        ];
        if let Some(renderer) = &mut self.renderer {
            if dirty {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = key;
            }
            let sw = self.width as f32;
            let sh = self.height as f32;
            let (px, py) = if self.hover_effects && self.is_hovered {
                (self.cursor_pos[0], self.cursor_pos[1])
            } else {
                (-10.0, -10.0)
            };
            let surfaces = if t <= 0.06 {
                vec![GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::Capsule)
                    .bounds(6.0 / sw, 8.0 / sh, COMPACT_W / sw, COMPACT_H / sh)
                    .curvature(14.0)
                    .bevel(12.0)
                    .refraction(14.0)
                    .dispersion(0.10)
                    .blur(self.blur_radius)
                    .specular(1.15)
                    .fresnel(0.60)
                    .style_mode(eff_style)
                    .tint(0.0, 0.0, 1.0, is_light_f32)
                    .element_type(27.0)
                    .pointer_pos(px, py)]
            } else {
                let init_cx = 6.0 + COMPACT_W * 0.5;
                let init_cy = 8.0 + COMPACT_H * 0.5;
                tile_rects
                    .iter()
                    .map(|&(tcx, tcy)| {
                        let cx = init_cx + (tcx - init_cx) * t;
                        let cy = init_cy + (tcy - init_cy) * t;
                        let cw = 24.0 + (TILE_W - 24.0) * t;
                        let ch = 20.0 + (TILE_H - 20.0) * t;
                        let r = (10.0 + 8.0 * t).min(ch * 0.48);
                        GlassSurface::new()
                            .material(Material::LiquidGlass)
                            .shape(Shape::RoundedRectangle { radius: r })
                            .bounds((cx - cw * 0.5) / sw, (cy - ch * 0.5) / sh, cw / sw, ch / sh)
                            .curvature(16.0)
                            .bevel(14.0)
                            .refraction(16.0)
                            .dispersion(0.10)
                            .blur(self.blur_radius)
                            .specular(1.20)
                            .fresnel(0.65)
                            .style_mode(eff_style)
                            .tint(0.0, 0.0, t, is_light_f32)
                            .element_type(27.0)
                            .pointer_pos(px, py)
                    })
                    .collect()
            };
            let _ = renderer.render(&surfaces);
            true
        } else {
            false
        }
    }
}

/// Sync external `wf-recorder` state (tiny check invoked only when opening Tools).
pub fn is_recording_active() -> bool {
    Command::new("pgrep")
        .args(["-x", "wf-recorder"])
        .output()
        .is_ok_and(|o| o.status.success())
}
