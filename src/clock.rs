use crate::island::SysStats;
use chrono::{Local, Timelike};
use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::renderer::GlassRenderer;
use glass_core::{GlassSurface, Material, SharedGpu, Spring, SpringParams};
use glass_platform::wallpaper::WallpaperManager;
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

pub const CARD_PAD: f32 = 24.0;
pub const CARD_W: f32 = 340.0;
pub const CARD_H: f32 = 286.0;
pub const SURFACE_MAX_H: u32 = 660;
pub const COMPACT_W: f32 = 196.0;
pub const COMPACT_H: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockBoxKind {
    Calendar,
    Telemetry,
    Battery,
    QuickActions,
    AudioMedia,
    DisplayBright,
    Connectivity,
    SystemTools,
}

impl ClockBoxKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Calendar => "calendar",
            Self::Telemetry => "telemetry",
            Self::Battery => "battery",
            Self::QuickActions => "quick_actions",
            Self::AudioMedia => "audio",
            Self::DisplayBright => "brightness",
            Self::Connectivity => "connectivity",
            Self::SystemTools => "system_tools",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "calendar" => Some(Self::Calendar),
            "telemetry" => Some(Self::Telemetry),
            "battery" => Some(Self::Battery),
            "quick_actions" => Some(Self::QuickActions),
            "audio" => Some(Self::AudioMedia),
            "brightness" => Some(Self::DisplayBright),
            "connectivity" => Some(Self::Connectivity),
            "system_tools" => Some(Self::SystemTools),
            _ => None,
        }
    }

    pub fn all() -> [Self; 8] {
        [
            Self::Calendar,
            Self::Telemetry,
            Self::Battery,
            Self::QuickActions,
            Self::AudioMedia,
            Self::DisplayBright,
            Self::Connectivity,
            Self::SystemTools,
        ]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClockBoxConfig {
    pub kind: ClockBoxKind,
    pub enabled: bool,
}

impl ClockBoxConfig {
    pub fn defaults() -> Vec<Self> {
        ClockBoxKind::all()
            .into_iter()
            .map(|kind| Self {
                kind,
                enabled: true,
            })
            .collect()
    }
}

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

pub struct ClockWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub window_wrapper: Arc<WaylandWindow>,
    pub renderer: Option<GlassRenderer>,

    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,

    pub cursor_pos: [f32; 2],
    pub is_hovered: bool,

    pub font: QuicksandFont,
    pub overlay_buffer: Vec<u8>,
    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,
    pub cached_expanded_light: bool,
    pub cached_tile_lights: Vec<bool>,
    pub cached_footer_light: bool,
    #[allow(dead_code)]
    pub date_is_light: bool,
    #[allow(dead_code)]
    pub time_is_light: bool,
    #[allow(dead_code)]
    pub bat_is_light: bool,

    pub sys_stats: SysStats,
    pub style_mode: f32,
    pub theme_mode: u32,
    /// Customizable accent color (RGB). Default: Apple-blue [18, 108, 224].
    pub accent_color: [u8; 3],
    /// When true, primary text uses exact #000 / #FFF instead of near-black/near-white.
    pub pure_bw: bool,
    pub blur_radius: f32,
    pub anim_speed: f32,
    pub enabled: bool,

    // Liquid Edge Emergence
    pub is_docked: bool,
    pub is_compact: bool,
    pub hover_to_expand: bool,
    pub current_w: f32,
    pub target_w: f32,
    pub current_h: f32,
    pub target_h: f32,
    pub size_spring: Spring,
    #[allow(dead_code)]
    pub fillet_radius: f32,
    pub last_hover_time: Instant,
    pub needs_input_region_update: bool,

    // Multi-page sliding carousel
    #[allow(dead_code)]
    pub current_page: usize,
    #[allow(dead_code)]
    pub page_spring: Spring,
    #[allow(dead_code)]
    pub hovered_tab: Option<usize>,
    #[allow(dead_code)]
    pub hovered_row: Option<usize>,
    pub hovered_tile: Option<usize>,
    pub hovered_btn: Option<usize>,
    pub power_held: Option<Instant>,
    pub power_hold_progress: f32,
    pub power_held_is_reboot: bool,
    pub pending_ripple: Option<Option<[f32; 2]>>,

    pub is_window_overlapping: bool,
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub sys_power_save: bool,
    pub link_system_power_save: bool,
    pub hover_effects: bool,
    pub overlay_dirty: bool,
    last_rendered_poll: Instant,
    last_rendered_minute: u32,
    pub opened_via_shortcut: bool,
    pub last_window_check: Instant,
    pub is_hidden_by_window: bool,
    pub needs_redraw: bool,

    // Modular box grid (4 pinned + expandable More + customizable order/visibility)
    pub box_configs: Vec<ClockBoxConfig>,
    pub show_more: bool,
    pub more_spring: Spring,
    pub customizing: bool,

    // Attachment mode (right-click cycle)
    pub dock_mode: crate::island::IslandDockMode,
}

impl ClockWidget {
    pub fn effective_style_mode(&self) -> f32 {
        if self.app_backdrop_solid && self.is_window_overlapping {
            0.0
        } else {
            self.style_mode
        }
    }

    pub fn dismiss_with_escape(&mut self) -> bool {
        if !self.is_hovered && self.is_compact {
            return false;
        }
        self.is_hovered = false;
        self.cursor_pos = [-10.0, -10.0];
        self.collapse();
        self.overlay_dirty = true;
        if self.is_window_overlapping {
            self.is_hidden_by_window = true;
        }
        if let Some(ls) = &self.layer_surface {
            ls.set_keyboard_interactivity(KeyboardInteractivity::None);
        }
        self.needs_input_region_update = true;
        self.needs_redraw = true;
        true
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false, // Forced Dark
            2 => true,  // Forced Light
            _ => {
                if self.is_compact || self.size_spring.value < 0.35 {
                    self.is_wallpaper_light
                } else {
                    self.cached_expanded_light
                }
            }
        }
    }

    pub fn refresh_light_cache(&mut self) {
        if let Some(crop) = &self.wallpaper_crop {
            let full_light = WallpaperManager::is_buffer_light(crop);
            let pill_cy = self.dock_mode.dock_y() + COMPACT_H * 0.5;
            let pill_cx = 24.0 + COMPACT_W * 0.5;
            self.is_wallpaper_light = crate::dock::DockWidget::region_is_light(
                Some(crop.as_slice()),
                (self.width as usize, self.height as usize),
                (pill_cx, pill_cy),
                ((COMPACT_W * 0.45) as i32, (COMPACT_H * 0.45) as i32),
                full_light,
            );
            self.cached_expanded_light = full_light;
        }
        let fallback = self.cached_expanded_light;
        let vis = self.visible_boxes();
        self.cached_tile_lights = vis
            .iter()
            .enumerate()
            .map(|(slot, _)| {
                let (tcx, tcy) = self.box_center(slot, 0.0);
                crate::dock::DockWidget::region_is_light(
                    self.wallpaper_crop.as_deref(),
                    (self.width as usize, self.height as usize),
                    (tcx, tcy),
                    (68, 54),
                    fallback,
                )
            })
            .collect();
        let cx = self.current_cx();
        let bar_y = self.footer_bar_y(0.0);
        self.cached_footer_light = crate::dock::DockWidget::region_is_light(
            self.wallpaper_crop.as_deref(),
            (self.width as usize, self.height as usize),
            (cx, bar_y),
            (110, 14),
            fallback,
        );
        self.overlay_dirty = true;
    }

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
        let width = (CARD_W + CARD_PAD * 2.0) as u32; // 388
        let height = SURFACE_MAX_H;
        let pos_x = 24i32;
        let pos_y = 0i32; // Flush to top bezel for attached notch fillets

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-control-hub"),
            None,
        );

        layer_surface.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(pos_y, 0, 0, pos_x);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        let spring_params = SpringParams {
            stiffness: 230.0,
            damping: 21.5,
            mass: 0.85,
            initial_velocity: 0.0,
            epsilon: 0.0015,
        };

        let page_params = SpringParams {
            stiffness: 260.0,
            damping: 23.0,
            mass: 0.85,
            initial_velocity: 0.0,
            epsilon: 0.0015,
        };

        let mut widget = Self {
            layer_surface: Some(layer_surface),
            surface,
            window_wrapper,
            renderer: None,

            width,
            height,
            pos_x,
            pos_y,

            cursor_pos: [-10.0, -10.0],
            is_hovered: false,

            font: QuicksandFont::new(),
            overlay_buffer: Vec::new(),
            wallpaper_crop: None,
            is_wallpaper_light: false,
            cached_expanded_light: false,
            cached_tile_lights: Vec::new(),
            cached_footer_light: false,
            date_is_light: false,
            time_is_light: false,
            bat_is_light: false,

            sys_stats: SysStats::new(),
            style_mode: 2.0,
            theme_mode: 0,
            accent_color: [18, 108, 224],
            pure_bw: true,
            blur_radius: 6.0,
            anim_speed: 1.0,
            enabled: true,

            is_docked: true,
            is_compact: true,
            hover_to_expand: true,
            current_w: COMPACT_W,
            target_w: COMPACT_W,
            current_h: COMPACT_H,
            target_h: COMPACT_H,
            size_spring: Spring::with_params(0.0, spring_params),
            fillet_radius: 18.0,
            last_hover_time: Instant::now() - Duration::from_secs(60),
            needs_input_region_update: true,

            current_page: 0,
            page_spring: Spring::with_params(0.0, page_params),
            hovered_tab: None,
            hovered_row: None,
            hovered_tile: None,
            hovered_btn: None,
            power_held: None,
            power_hold_progress: 0.0,
            power_held_is_reboot: false,
            pending_ripple: None,

            is_window_overlapping: false,
            app_backdrop_solid: true,
            power_save: false,
            sys_power_save: Command::new("powerprofilesctl")
                .arg("get")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "power-saver")
                .unwrap_or(false),
            link_system_power_save: true,
            hover_effects: true,
            overlay_dirty: true,
            last_rendered_poll: Instant::now() - Duration::from_secs(60),
            last_rendered_minute: 99,
            opened_via_shortcut: false,
            last_window_check: Instant::now() - Duration::from_secs(60),
            is_hidden_by_window: false,
            needs_redraw: true,

            box_configs: ClockBoxConfig::defaults(),
            show_more: false,
            more_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 300.0,
                    damping: 32.0,
                    mass: 0.92,
                    initial_velocity: 0.0,
                    epsilon: 0.0015,
                },
            ),
            customizing: false,

            dock_mode: crate::island::IslandDockMode::AttachedCurved,
        };

        widget.load_config();
        widget.check_window_overlap();
        widget
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(60);
    }

    pub fn check_window_overlap(&mut self) {
        if self.last_window_check.elapsed() < Duration::from_millis(200) {
            return;
        }
        self.last_window_check = Instant::now();

        // Calculate monitor coordinates of the compact pill
        // Surface left: pos_x = 24. Inside surface, pill is centered at width/2 = 194.
        // Pill center on monitor: 24 + 194 = 218.
        let check_w = self.current_w as i32;
        let check_x = self.pos_x + (self.width as i32 / 2) - check_w / 2;
        let check_y = 0i32;
        let check_h = 50i32;

        let compact_overlapping =
            crate::island::IslandWidget::query_hyprland_overlap(check_x, check_y, check_w, check_h);
        let expanded_overlapping = if !self.is_compact || self.size_spring.value > 0.1 {
            let exp_w = (self.current_w as i32).max(check_w);
            let exp_x = self.pos_x + (self.current_cx() as i32) - exp_w / 2;
            let exp_y = self.pos_y + (self.dock_mode.dock_y() as i32).max(0);
            let exp_h = (self.current_h as i32).max(check_h);
            crate::island::IslandWidget::query_hyprland_overlap(exp_x, exp_y, exp_w, exp_h)
        } else {
            false
        };
        let overlapping = compact_overlapping || expanded_overlapping;
        if overlapping != self.is_window_overlapping {
            self.is_window_overlapping = overlapping;
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }

        let was_hidden = self.is_hidden_by_window;
        if !compact_overlapping {
            // Empty desktop: always show compact pill
            self.is_hidden_by_window = false;
        } else {
            // Window overlapping: hide unless cursor is near top-left hot edge or we're hovered/expanded
            if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
                let is_at_top_edge = cx <= 340 && cy <= 12;
                let inside_widget = !self.is_compact
                    && cx >= self.pos_x
                    && cx <= self.pos_x + self.width as i32
                    && cy >= self.pos_y
                    && cy <= self.pos_y + self.current_h as i32 + 12;
                if self.is_hovered && !self.is_compact && !inside_widget {
                    self.is_hovered = false;
                }
                if is_at_top_edge || self.is_hovered {
                    self.is_hidden_by_window = false;
                    self.last_hover_time = Instant::now();
                } else if !self.is_compact {
                    self.is_hidden_by_window = false;
                } else if self.last_hover_time.elapsed() >= Duration::from_millis(400) {
                    self.is_hidden_by_window = true;
                }
            } else if !self.is_hovered && self.is_compact {
                self.is_hidden_by_window = true;
            }
        }

        if was_hidden != self.is_hidden_by_window {
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }
    }

    pub fn load_config(&mut self) {
        let home = std::env::var("HOME").unwrap_or_default();
        let conf_path =
            if std::path::Path::new(&format!("{}/.config/atlantis/config.json", home)).exists() {
                format!("{}/.config/atlantis/config.json", home)
            } else {
                format!("{}/.config/liquid-glass/config.json", home)
            };
        if let Ok(content) = std::fs::read_to_string(&conf_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(link) = val.get("link_system_power_save").and_then(|v| v.as_bool()) {
                    self.link_system_power_save = link;
                }
                let obj = val.get("control_hub").or_else(|| val.get("clock"));
                if let Some(c) = obj {
                    if let Some(edge) = c
                        .get("edge_style")
                        .or_else(|| c.get("mode"))
                        .and_then(|v| v.as_str())
                    {
                        self.dock_mode = crate::island::IslandDockMode::from_str(edge);
                    }
                    if let Some(e) = c.get("enabled").and_then(|v| v.as_bool()) {
                        self.enabled = e;
                    }
                    if let Some(s) = c.get("style_mode").and_then(|v| v.as_f64()) {
                        self.style_mode = s as f32;
                    }
                    if let Some(b) = c.get("blur_radius").and_then(|v| v.as_f64()) {
                        self.blur_radius = b as f32;
                    }
                    if let Some(spd) = c.get("animation_speed").and_then(|v| v.as_f64()) {
                        self.anim_speed = spd as f32;
                    }
                    if let Some(hov) = c.get("hover_to_expand").and_then(|v| v.as_bool()) {
                        self.hover_to_expand = hov;
                    }
                    if let Some(arr) = c.get("boxes").and_then(|v| v.as_array()) {
                        let mut loaded = Vec::new();
                        for item in arr {
                            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                if let Some(kind) = ClockBoxKind::from_str(id) {
                                    if !loaded.iter().any(|b: &ClockBoxConfig| b.kind == kind) {
                                        let enabled = item
                                            .get("enabled")
                                            .and_then(|v| v.as_bool())
                                            .unwrap_or(true);
                                        loaded.push(ClockBoxConfig { kind, enabled });
                                    }
                                }
                            }
                        }
                        for kind in ClockBoxKind::all() {
                            if !loaded.iter().any(|b| b.kind == kind) {
                                loaded.push(ClockBoxConfig {
                                    kind,
                                    enabled: true,
                                });
                            }
                        }
                        if !loaded.is_empty() {
                            self.box_configs = loaded;
                        }
                    }
                }
            }
        }
    }

    pub fn save_config(&self) {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = format!("{}/.config/liquid-glass", home);
        let conf_path = format!("{}/config.json", dir);
        let mut root_val = if let Ok(content) = std::fs::read_to_string(&conf_path) {
            serde_json::from_str::<serde_json::Value>(&content)
                .unwrap_or_else(|_| serde_json::json!({}))
        } else {
            serde_json::json!({})
        };
        let mut clock_obj = root_val
            .get("clock")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        clock_obj["edge_style"] = serde_json::json!(self.dock_mode.as_str());
        let boxes_json: Vec<serde_json::Value> = self
            .box_configs
            .iter()
            .map(|b| serde_json::json!({ "id": b.kind.as_str(), "enabled": b.enabled }))
            .collect();
        clock_obj["boxes"] = serde_json::json!(boxes_json);
        root_val["clock"] = clock_obj;
        if let Ok(formatted) = serde_json::to_string_pretty(&root_val) {
            let _ = std::fs::write(&conf_path, formatted);
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for control hub");

        if let Some(crop) = &self.wallpaper_crop {
            renderer.update_background(self.width, self.height, crop);
        }
        self.renderer = Some(renderer);
        self.overlay_dirty = true;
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
        self.overlay_dirty = true;
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.refresh_light_cache();
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn expand(&mut self) {
        self.is_hidden_by_window = false;
        self.last_window_check = Instant::now() - Duration::from_secs(10);
        self.check_window_overlap();
        if self.is_compact {
            self.is_compact = false;
            self.refresh_light_cache();
            self.size_spring.set_target(1.0);
            self.last_hover_time = Instant::now();
            self.overlay_dirty = true;
            self.needs_input_region_update = true;
        }
    }

    pub fn visible_boxes(&self) -> Vec<(usize, ClockBoxConfig)> {
        if self.customizing {
            return self.box_configs.iter().copied().enumerate().collect();
        }
        let enabled: Vec<(usize, ClockBoxConfig)> = self
            .box_configs
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, b)| b.enabled)
            .collect();
        if self.show_more || self.more_spring.value > 0.02 {
            enabled
        } else {
            enabled.into_iter().take(4).collect()
        }
    }

    pub fn enabled_box_count(&self) -> usize {
        self.box_configs.iter().filter(|b| b.enabled).count()
    }

    fn box_center(&self, slot: usize, slide_y: f32) -> (f32, f32) {
        let cx = self.current_cx();
        let card_top = self.dock_mode.dock_y();
        let col = slot % 2;
        let row = slot / 2;
        let tcx = if col == 0 { cx - 86.0 } else { cx + 86.0 };
        let base_y = card_top + 74.0 + (row as f32) * 144.0;
        let tcy = if row >= 2 {
            // Unfold each extra row strictly below the previous row so GlassSurfaces
            // never overlap during expansion and stay in a single GPU render pass.
            let m = if self.customizing {
                1.0
            } else {
                self.more_spring.value.clamp(0.0, 1.0)
            };
            let prev_bottom = card_top + 286.0;
            let row_offset = (row - 2) as f32;
            let top = prev_bottom + 10.0 + row_offset * 144.0 * m;
            top + (132.0 * m) * 0.5 + slide_y
        } else {
            base_y + slide_y
        };
        (tcx, tcy)
    }

    fn footer_bar_y(&self, slide_y: f32) -> f32 {
        let card_top = self.dock_mode.dock_y();
        let count = self.visible_boxes().len().max(1);
        let full_rows = count.div_ceil(2) as f32;
        let pinned_rows = full_rows.min(2.0);
        let m = if self.customizing {
            1.0
        } else {
            self.more_spring.value.clamp(0.0, 1.0)
        };
        let eff_rows = pinned_rows + (full_rows - pinned_rows) * m;
        card_top + eff_rows * 144.0 + 22.0 + slide_y
    }

    fn active_panel_h(&self) -> f32 {
        let count = self.visible_boxes().len().max(1);
        let rows = count.div_ceil(2);
        (rows as f32) * 144.0 + 38.0
    }

    pub fn collapse(&mut self) {
        if !self.is_compact {
            self.is_compact = true;
            self.opened_via_shortcut = false;
            self.customizing = false;
            self.show_more = false;
            self.more_spring.set_target(0.0);
            self.hovered_tab = None;
            self.hovered_row = None;
            self.size_spring.set_target(0.0);
            if self.is_window_overlapping {
                self.is_hidden_by_window = true;
            }
            if let Some(ls) = &self.layer_surface {
                ls.set_keyboard_interactivity(KeyboardInteractivity::None);
            }
            self.overlay_dirty = true;
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }
    }

    pub fn toggle_expand(&mut self) {
        self.enabled = true;
        if self.is_compact {
            self.opened_via_shortcut = true;
            self.expand();
            if let Some(ls) = &self.layer_surface {
                ls.set_keyboard_interactivity(KeyboardInteractivity::None);
            }
            self.needs_redraw = true;
        } else {
            self.collapse();
        }
    }

    pub fn current_cx(&self) -> f32 {
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let compact_cx = 24.0 + COMPACT_W * 0.5; // 108.0 (anchored near top-left bezel)
        let expanded_cx = (self.width as f32) * 0.5; // 194.0
        compact_cx * (1.0 - t) + expanded_cx * t
    }

    pub fn is_inside(&self, px: f32, py: f32) -> bool {
        let card_top = self.dock_mode.dock_y();
        if self.is_compact {
            let cx = self.current_cx();
            let flare = if self.dock_mode.is_curved() && py <= (card_top + self.fillet_radius) {
                self.fillet_radius
            } else {
                0.0
            };
            let half_w = COMPACT_W * 0.5 + flare;
            px >= (cx - half_w)
                && px <= (cx + half_w)
                && (0.0..=(card_top + COMPACT_H + 4.0)).contains(&py)
        } else {
            let cx = (self.width as f32) * 0.5;
            let half_w = CARD_W * 0.5 + 16.0;
            let panel_h = self.active_panel_h();
            px >= (cx - half_w)
                && px <= (cx + half_w)
                && (0.0..=(card_top + panel_h + 24.0)).contains(&py)
        }
    }

    fn hit_test_tile(&self, px: f32, py: f32) -> Option<usize> {
        let tile_w = 160.0;
        let tile_h = 132.0;
        let vis = self.visible_boxes();
        for (slot, _) in vis.iter().enumerate() {
            let (tcx, tcy) = self.box_center(slot, 0.0);
            if (px - tcx).abs() <= tile_w * 0.5 && (py - tcy).abs() <= tile_h * 0.5 {
                return Some(slot);
            }
        }
        None
    }

    fn hit_test_action_btn(&self, px: f32, py: f32) -> Option<usize> {
        let vis = self.visible_boxes();
        let slot = vis
            .iter()
            .position(|(_, b)| b.kind == ClockBoxKind::QuickActions)?;
        let (tx, ty) = self.box_center(slot, 0.0);
        let btns = [
            (tx - 38.0, ty - 18.0),
            (tx + 38.0, ty - 18.0),
            (tx - 38.0, ty + 32.0),
            (tx + 38.0, ty + 32.0),
        ];
        for (i, (bx, by)) in btns.iter().enumerate() {
            let dx = px - bx;
            let dy = py - by;
            if (dx * dx + dy * dy) <= 24.0 * 24.0 {
                return Some(i);
            }
        }
        None
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if !self.enabled {
            self.surface.set_input_region(Some(&region));
            region.destroy();
            self.surface.commit();
            return;
        }
        let card_top = self.dock_mode.dock_y() as i32;
        if self.is_hidden_by_window && self.is_compact {
            // Invisible 2px hair strip at top edge for instant touch wake-up
            let cx = self.current_cx() as i32;
            let pill_w = COMPACT_W as i32;
            let pill_x = cx - pill_w / 2;
            region.add(pill_x, 0, pill_w, 2);
            self.surface.set_input_region(Some(&region));
            region.destroy();
            self.surface.commit();
            return;
        }
        if self.is_compact {
            let cx = self.current_cx() as i32;
            let flare = if self.dock_mode.is_curved() {
                self.fillet_radius as i32
            } else {
                0
            };
            let pill_w = COMPACT_W as i32 + flare * 2;
            let pill_h = card_top + COMPACT_H as i32 + 4;
            let pill_x = cx - COMPACT_W as i32 / 2 - flare;
            region.add(pill_x, 0, pill_w, pill_h);
        } else {
            let card_w = CARD_W as i32 + 32;
            let card_h = (card_top + self.active_panel_h() as i32 + 24).min(self.height as i32);
            let card_x = ((self.width as i32 - (CARD_W as i32)) / 2) - 16;
            region.add(card_x, 0, card_w, card_h);
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        match event.kind {
            PointerEventKind::Enter { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                self.cursor_pos = [px / (self.width as f32), py / (self.height as f32)];
                let was_hidden = self.is_hidden_by_window;
                self.is_hidden_by_window = false;
                self.needs_input_region_update = true;
                let inside = self.is_inside(px, py);
                self.is_hovered = inside;
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
                let mut ui_changed = was_hidden;
                if inside {
                    self.last_hover_time = Instant::now();
                    if self.is_compact && self.hover_to_expand {
                        self.expand();
                        ui_changed = true;
                    }
                }
                if ui_changed {
                    self.overlay_dirty = true;
                }
                let need_draw = ui_changed || (self.hover_effects && self.is_hovered);
                if need_draw {
                    self.needs_redraw = true;
                }
                need_draw
            }
            PointerEventKind::Leave { .. } => {
                let had_hover_state = self.hovered_tab.is_some()
                    || self.hovered_row.is_some()
                    || self.hovered_tile.is_some()
                    || self.hovered_btn.is_some()
                    || self.power_held.is_some();
                self.is_hovered = false;
                self.cursor_pos = [-10.0, -10.0];
                self.hovered_tab = None;
                self.hovered_row = None;
                self.hovered_tile = None;
                self.hovered_btn = None;
                self.power_held = None;
                self.last_hover_time = Instant::now();
                self.needs_input_region_update = true;
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
                if !self.is_compact {
                    self.collapse();
                }
                if had_hover_state {
                    self.overlay_dirty = true;
                }
                if had_hover_state || !self.is_compact || self.hover_effects {
                    self.needs_redraw = true;
                    true
                } else {
                    false
                }
            }
            PointerEventKind::Motion { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                let nx = px / (self.width as f32);
                let ny = py / (self.height as f32);
                self.cursor_pos = [nx, ny];
                self.last_hover_time = Instant::now();

                let inside = self.is_inside(px, py);
                self.is_hovered = inside;
                let mut changed = false;
                if self.is_hidden_by_window {
                    self.is_hidden_by_window = false;
                    self.needs_input_region_update = true;
                    changed = true;
                }
                if inside && self.is_compact && self.hover_to_expand {
                    self.expand();
                    changed = true;
                }

                let prev_tile = self.hovered_tile;
                let prev_btn = self.hovered_btn;
                if !self.is_compact {
                    self.hovered_tile = self.hit_test_tile(px, py);
                    self.hovered_btn = self.hit_test_action_btn(px, py);
                } else {
                    self.hovered_tile = None;
                    self.hovered_btn = None;
                }
                let ui_changed =
                    changed || prev_tile != self.hovered_tile || prev_btn != self.hovered_btn;
                if ui_changed {
                    self.overlay_dirty = true;
                }
                ui_changed || (self.hover_effects && self.is_hovered)
            }
            PointerEventKind::Press { button, .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                if !self.is_inside(px, py) {
                    return false;
                }
                self.overlay_dirty = true;
                // Right-click: cycle attachment mode (AttachedCurved→AttachedStraight→Floating)
                if button == 273 {
                    self.dock_mode = self.dock_mode.next();
                    self.refresh_light_cache();
                    self.save_config();
                    self.needs_input_region_update = true;
                    self.needs_redraw = true;
                    return true;
                }
                if self.is_compact {
                    self.expand();
                    return true;
                }

                self.last_hover_time = Instant::now();

                // Footer bar: More/Less pill (left) + Customize/Done pill (right)
                let cx_mid = self.width as f32 * 0.5;
                let bar_y = self.footer_bar_y(0.0);
                if (py - bar_y).abs() <= 13.0 {
                    if !self.customizing
                        && self.enabled_box_count() > 4
                        && (px - (cx_mid - 58.0)).abs() <= 48.0
                    {
                        self.show_more = !self.show_more;
                        self.refresh_light_cache();
                        self.more_spring
                            .set_target(if self.show_more { 1.0 } else { 0.0 });
                        self.needs_input_region_update = true;
                        self.needs_redraw = true;
                        return true;
                    }
                    if (px - (cx_mid + 58.0)).abs() <= 48.0 {
                        self.customizing = !self.customizing;
                        if self.customizing {
                            self.show_more = true;
                            self.more_spring.set_target(1.0);
                        } else {
                            self.save_config();
                        }
                        self.refresh_light_cache();
                        self.needs_input_region_update = true;
                        self.needs_redraw = true;
                        return true;
                    }
                }

                // Customize mode controls on each box: <, >, Show/Hide
                if self.customizing {
                    if let Some(slot) = self.hit_test_tile(px, py) {
                        let (tcx, tcy) = self.box_center(slot, 0.0);
                        if (py - (tcy - 44.0)).abs() <= 13.0 {
                            if (px - (tcx - 58.0)).abs() <= 13.0 && slot > 0 {
                                self.box_configs.swap(slot, slot - 1);
                                self.refresh_light_cache();
                                self.save_config();
                                self.needs_redraw = true;
                                return true;
                            }
                            if (px - (tcx - 32.0)).abs() <= 13.0
                                && slot + 1 < self.box_configs.len()
                            {
                                self.box_configs.swap(slot, slot + 1);
                                self.refresh_light_cache();
                                self.save_config();
                                self.needs_redraw = true;
                                return true;
                            }
                            if (px - (tcx + 48.0)).abs() <= 24.0 {
                                self.box_configs[slot].enabled = !self.box_configs[slot].enabled;
                                self.refresh_light_cache();
                                self.save_config();
                                self.needs_redraw = true;
                                return true;
                            }
                        }
                    }
                    return true;
                }

                // Interactive box controls
                if let Some(slot) = self.hit_test_tile(px, py) {
                    let vis = self.visible_boxes();
                    if let Some((_, cfg)) = vis.get(slot) {
                        let (tcx, tcy) = self.box_center(slot, 0.0);
                        match cfg.kind {
                            ClockBoxKind::Calendar => {
                                if (py - (tcy + 30.0)).abs() <= 14.0 {
                                    let ws_start_x = tcx - 46.0;
                                    let ws = (((px - ws_start_x) / 23.0).round() as i32 + 1)
                                        .clamp(1, 5)
                                        as usize;
                                    crate::island::IslandWidget::switch_workspace(ws);
                                    self.needs_redraw = true;
                                    return true;
                                }
                                let _ = Command::new("sh")
                                    .args(["-c", "echo todo > \"$XDG_RUNTIME_DIR/atlantis.fifo\""])
                                    .spawn();
                                self.collapse();
                                return true;
                            }
                            ClockBoxKind::Telemetry => {
                                let _ = Command::new("foot").args(["-e", "btop"]).spawn();
                                self.collapse();
                                return true;
                            }
                            ClockBoxKind::Battery => {
                                self.sys_power_save = !self.sys_power_save;
                                let profile = if self.sys_power_save {
                                    "power-saver"
                                } else {
                                    "balanced"
                                };
                                let _ = Command::new("sh")
                                    .args([
                                        "-c",
                                        &format!(
                                            "command -v powerprofilesctl >/dev/null && powerprofilesctl set {}",
                                            profile
                                        ),
                                    ])
                                    .spawn();
                                if self.link_system_power_save {
                                    self.power_save = self.sys_power_save;
                                    let ps_val = self.power_save;
                                    let home = std::env::var("HOME").unwrap_or_default();
                                    let cp = format!("{}/.config/liquid-glass/config.json", home);
                                    let mut root = std::fs::read_to_string(&cp)
                                        .ok()
                                        .and_then(|c| {
                                            serde_json::from_str::<serde_json::Value>(&c).ok()
                                        })
                                        .unwrap_or_else(|| serde_json::json!({}));
                                    root["power_save"] = serde_json::json!(ps_val);
                                    root["link_system_power_save"] =
                                        serde_json::json!(self.link_system_power_save);
                                    if let Ok(s) = serde_json::to_string_pretty(&root) {
                                        let _ = std::fs::write(&cp, s);
                                    }
                                    let _ = std::fs::write(crate::ipc::fifo_path(), b"reload\n");
                                }
                                self.needs_redraw = true;
                                return true;
                            }
                            ClockBoxKind::AudioMedia => {
                                if (py - (tcy + 28.0)).abs() <= 14.0 {
                                    if (px - (tcx - 42.0)).abs() <= 18.0 {
                                        let _ = Command::new("wpctl")
                                            .args(["set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"])
                                            .spawn();
                                        self.sys_stats.vol_pct =
                                            self.sys_stats.vol_pct.saturating_sub(5);
                                    } else if (px - tcx).abs() <= 20.0 {
                                        let _ = Command::new("wpctl")
                                            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                                            .spawn();
                                        self.sys_stats.vol_muted = !self.sys_stats.vol_muted;
                                    } else if (px - (tcx + 42.0)).abs() <= 18.0 {
                                        let _ = Command::new("wpctl")
                                            .args([
                                                "set-volume",
                                                "-l",
                                                "1.0",
                                                "@DEFAULT_AUDIO_SINK@",
                                                "5%+",
                                            ])
                                            .spawn();
                                        self.sys_stats.vol_pct =
                                            (self.sys_stats.vol_pct + 5).min(100);
                                    }
                                    self.needs_redraw = true;
                                    return true;
                                }
                            }
                            ClockBoxKind::DisplayBright => {
                                if (py - (tcy + 28.0)).abs() <= 14.0 {
                                    if (px - (tcx - 36.0)).abs() <= 26.0 {
                                        let _ = Command::new("brightnessctl")
                                            .args(["set", "10%-"])
                                            .spawn();
                                        self.sys_stats.brightness_pct =
                                            self.sys_stats.brightness_pct.saturating_sub(10).max(5);
                                    } else if (px - (tcx + 36.0)).abs() <= 26.0 {
                                        let _ = Command::new("brightnessctl")
                                            .args(["set", "10%+"])
                                            .spawn();
                                        self.sys_stats.brightness_pct =
                                            (self.sys_stats.brightness_pct + 10).min(100);
                                    }
                                    self.needs_redraw = true;
                                    return true;
                                } else if py <= tcy + 12.0 && px >= tcx - 2.0 {
                                    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
                                    let _ = Command::new("xdg-open").arg(&home).spawn();
                                    self.collapse();
                                    return true;
                                }
                            }
                            ClockBoxKind::Connectivity => {
                                if (py - (tcy - 4.0)).abs() <= 16.0 {
                                    if px >= tcx + 22.0 {
                                        let _ = Command::new("sh")
                                            .args([
                                                "-c",
                                                "command -v nm-connection-editor >/dev/null && nm-connection-editor || foot -e nmtui",
                                            ])
                                            .spawn();
                                        self.collapse();
                                    } else {
                                        let target = if self.sys_stats.wifi_enabled {
                                            "off"
                                        } else {
                                            "on"
                                        };
                                        let _ = Command::new("nmcli")
                                            .args(["radio", "wifi", target])
                                            .spawn();
                                        self.sys_stats.wifi_enabled = !self.sys_stats.wifi_enabled;
                                        self.needs_redraw = true;
                                    }
                                    return true;
                                } else if (py - (tcy + 32.0)).abs() <= 16.0 {
                                    if px >= tcx + 22.0 {
                                        let _ = Command::new("sh")
                                            .args([
                                                "-c",
                                                "command -v blueman-manager >/dev/null && blueman-manager || foot -e bluetoothctl",
                                            ])
                                            .spawn();
                                        self.collapse();
                                    } else {
                                        let target = if self.sys_stats.bt_enabled {
                                            "off"
                                        } else {
                                            "on"
                                        };
                                        let _ = Command::new("bluetoothctl")
                                            .args(["power", target])
                                            .spawn();
                                        self.sys_stats.bt_enabled = !self.sys_stats.bt_enabled;
                                        self.needs_redraw = true;
                                    }
                                    return true;
                                }
                            }
                            ClockBoxKind::SystemTools => {
                                if (py - (tcy - 44.0)).abs() <= 13.0
                                    && (px - (tcx + 40.0)).abs() <= 26.0
                                {
                                    self.pending_ripple = Some(None);
                                    self.collapse();
                                    return true;
                                } else if (py - (tcy - 4.0)).abs() <= 16.0 {
                                    if px < tcx {
                                        crate::compositor::take_screenshot();
                                    } else {
                                        let _ = Command::new("sh")
                                            .args(["-c", "echo launcher > \"$XDG_RUNTIME_DIR/atlantis.fifo\""])
                                            .spawn();
                                    }
                                    self.collapse();
                                    return true;
                                } else if (py - (tcy + 32.0)).abs() <= 16.0 {
                                    if px < tcx {
                                        let _ = Command::new("systemctl").arg("suspend").spawn();
                                        self.collapse();
                                    } else {
                                        // Hold to Reboot (prevents accidental reboot on single tap)
                                        self.power_held = Some(Instant::now());
                                        self.power_held_is_reboot = true;
                                    }
                                    return true;
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // Check 2x2 action buttons in QuickActions box
                if let Some(btn_idx) = self.hit_test_action_btn(px, py) {
                    match btn_idx {
                        0 => {
                            let _ = Command::new("foot").spawn();
                            self.collapse();
                            return true;
                        }
                        1 => {
                            let _ = Command::new("brave").spawn();
                            self.collapse();
                            return true;
                        }
                        2 => {
                            crate::compositor::lock_screen();
                            self.collapse();
                            return true;
                        }
                        3 => {
                            let _ = Command::new("sh")
                                .args(["-c", "echo session > \"$XDG_RUNTIME_DIR/atlantis.fifo\""])
                                .spawn();
                            self.collapse();
                            return true;
                        }
                        _ => {}
                    }
                }
                true
            }
            PointerEventKind::Release { .. } => {
                if self.power_held.is_some() {
                    self.overlay_dirty = true;
                }
                self.power_held = None;
                true
            }
            PointerEventKind::Axis {
                vertical,
                horizontal,
                ..
            } => {
                let v = vertical.absolute;
                let h = horizontal.absolute;
                let scroll_down = v > 0.5 || h > 0.5 || vertical.discrete > 0;
                let scroll_up = v < -0.5 || h < -0.5 || vertical.discrete < 0;
                if self.is_compact {
                    if scroll_down {
                        self.expand();
                        return true;
                    }
                    return false;
                }
                if scroll_down {
                    if !self.show_more && self.enabled_box_count() > 4 {
                        self.show_more = true;
                        self.more_spring.set_target(1.0);
                        self.overlay_dirty = true;
                        self.needs_input_region_update = true;
                        self.needs_redraw = true;
                    }
                } else if scroll_up {
                    if self.show_more && !self.customizing {
                        self.show_more = false;
                        self.more_spring.set_target(0.0);
                        self.overlay_dirty = true;
                        self.needs_input_region_update = true;
                        self.needs_redraw = true;
                    } else if !self.customizing {
                        self.collapse();
                    }
                }
                true
            }
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let was_holding = self.power_held.is_some() || self.power_hold_progress > 0.001;
            if let Some(start) = self.power_held {
                let elapsed = start.elapsed().as_secs_f32();
                self.power_hold_progress = (elapsed / 1.1).clamp(0.0, 1.0);
                if self.power_hold_progress >= 1.0 {
                    let cmd_arg = if self.power_held_is_reboot {
                        "reboot"
                    } else {
                        "poweroff"
                    };
                    let _ = Command::new("systemctl").arg(cmd_arg).spawn();
                    self.power_held = None;
                    self.power_hold_progress = 0.0;
                    self.power_held_is_reboot = false;
                    self.collapse();
                }
            } else {
                self.power_hold_progress = 0.0;
                self.power_held_is_reboot = false;
            }
            let idle_limit = if self.opened_via_shortcut { 10.0 } else { 4.0 };
            if !self.is_compact
                && !self.is_hovered
                && self.power_held.is_none()
                && self.last_hover_time.elapsed().as_secs_f32() > idle_limit
            {
                self.collapse();
            }
            let changed = !self.size_spring.is_at_rest()
                || !self.page_spring.is_at_rest()
                || !self.more_spring.is_at_rest();
            self.size_spring.snap_to_target();
            self.page_spring.snap_to_target();
            self.more_spring.snap_to_target();
            let t = self.size_spring.value.clamp(0.0, 1.0);
            self.target_w = CARD_W;
            self.target_h = CARD_H;
            self.current_w = COMPACT_W + (self.target_w - COMPACT_W) * t;
            self.current_h = COMPACT_H + (self.target_h - COMPACT_H) * t;
            if changed || was_holding || self.power_held.is_some() {
                self.overlay_dirty = true;
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return self.power_held.is_some();
        }
        let was_moving = !self.size_spring.is_at_rest()
            || !self.page_spring.is_at_rest()
            || !self.more_spring.is_at_rest()
            || self.power_held.is_some()
            || self.power_hold_progress > 0.001;
        let eff_dt = (dt * self.anim_speed).clamp(0.001, 0.033);
        let steps = (eff_dt * 240.0).ceil().clamp(1.0, 12.0) as usize;
        let sub_dt = eff_dt / steps as f32;
        for _ in 0..steps {
            self.size_spring.update(sub_dt);
            self.page_spring.update(sub_dt);
            self.more_spring.update(sub_dt);
        }
        if (self.size_spring.value - self.size_spring.target).abs() < 0.002
            && self.size_spring.velocity.abs() < 0.01
        {
            self.size_spring.snap_to_target();
        }
        if (self.page_spring.value - self.page_spring.target).abs() < 0.002
            && self.page_spring.velocity.abs() < 0.01
        {
            self.page_spring.snap_to_target();
        }
        if (self.more_spring.value - self.more_spring.target).abs() < 0.002
            && self.more_spring.velocity.abs() < 0.01
        {
            self.more_spring.snap_to_target();
        }

        let t = self.size_spring.value.clamp(0.0, 1.0);
        self.target_w = CARD_W;
        self.target_h = CARD_H;
        self.current_w = COMPACT_W + (self.target_w - COMPACT_W) * t;
        self.current_h = COMPACT_H + (self.target_h - COMPACT_H) * t;

        // Hold to Power Off / Reboot progress update
        if let Some(start) = self.power_held {
            let elapsed = start.elapsed().as_secs_f32();
            self.power_hold_progress = (elapsed / 1.1).clamp(0.0, 1.0);
            if self.power_hold_progress >= 1.0 {
                let cmd_arg = if self.power_held_is_reboot {
                    "reboot"
                } else {
                    "poweroff"
                };
                let _ = Command::new("systemctl").arg(cmd_arg).spawn();
                self.power_held = None;
                self.power_hold_progress = 0.0;
                self.power_held_is_reboot = false;
                self.collapse();
            }
        } else {
            self.power_hold_progress = (self.power_hold_progress - eff_dt * 4.0).max(0.0);
            if self.power_hold_progress <= 0.001 {
                self.power_held_is_reboot = false;
            }
        }

        // Auto-collapse after inactivity (shortcut opens get a longer 10s grace window).
        let idle_limit = if self.opened_via_shortcut { 10.0 } else { 4.0 };
        if !self.is_compact
            && !self.is_hovered
            && self.power_held.is_none()
            && self.last_hover_time.elapsed().as_secs_f32() > idle_limit
        {
            self.collapse();
        }

        let still_active = !self.size_spring.is_at_rest()
            || !self.page_spring.is_at_rest()
            || !self.more_spring.is_at_rest()
            || self.power_held.is_some()
            || self.power_hold_progress > 0.001;
        if was_moving || still_active {
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
        still_active
    }

    pub fn render_ui_overlay(&mut self, buf: &mut [u8]) {
        let is_liquid = self.effective_style_mode() >= 1.5;
        let cx = self.current_cx();
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let is_light = self.effective_is_light();

        let _ram_pct = if self.sys_stats.ram_total_gb > 0.0 {
            ((self.sys_stats.ram_used_gb / self.sys_stats.ram_total_gb) * 100.0).clamp(0.0, 100.0)
                as u32
        } else {
            0
        };

        // ══════════════════════════════════════════════════════════════
        // 1. COMPACT TELEMETRY PILL (t < 0.35) — 100% Symmetrical 3-Zone
        // ══════════════════════════════════════════════════════════════
        if t < 0.35 {
            let comp_alpha = ((0.35 - t) / 0.35).clamp(0.0, 1.0);
            let alpha_u8 = (255.0 * comp_alpha) as u8;
            let col_shadow =
                crate::dock::DockWidget::optical_shadow(is_light, is_liquid, comp_alpha);
            let ink_col = if is_light {
                if self.pure_bw {
                    [0, 0, 0, alpha_u8]
                } else {
                    [10, 14, 24, alpha_u8]
                }
            } else {
                if self.pure_bw {
                    [255, 255, 255, alpha_u8]
                } else {
                    [250, 252, 255, alpha_u8]
                }
            };
            let div_ink = if is_light {
                [25, 40, 60, (22.0 * comp_alpha) as u8]
            } else {
                [255, 255, 255, (14.0 * comp_alpha) as u8]
            };

            let card_top = self.dock_mode.dock_y();
            let pill_cy = card_top + COMPACT_H * 0.5;

            // ── Symmetrical 3-column layout across 168px capsule ──
            // Center of surface is cx. Capsule spans cx - 84.0 to cx + 84.0.
            // Col 0 center: cx - 62.0
            // Divider 1: cx - 31.0
            // Col 1 center: cx
            // Divider 2: cx + 31.0
            // Col 2 center: cx + 62.0

            // Divider 1: subtle micro separator dot
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                cx - 31.0,
                pill_cy,
                1.0,
                1.0,
                1.0,
                div_ink,
            );

            // Divider 2: subtle micro separator dot
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                cx + 31.0,
                pill_cy,
                1.0,
                1.0,
                1.0,
                div_ink,
            );

            // ── Col 0: RAM (Micro Icon + GB) ──
            let ram_str = format!("{:.1}G", self.sys_stats.ram_used_gb);
            let ram_size = 12.5f32;
            let ram_w = self
                .font
                .measure_text(&ram_str, ram_size, FontWeight::Medium);
            let r_icon_w = 11.0f32;
            let r_gap = 4.0f32;
            let col0_w = r_icon_w + r_gap + ram_w;
            let col0_start = (cx - 62.0) - col0_w * 0.5;
            UIFont::draw_ram_icon(
                buf,
                self.width,
                self.height,
                col0_start + r_icon_w * 0.5,
                pill_cy,
                ink_col,
            );
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &ram_str,
                col0_start + r_icon_w + r_gap,
                pill_cy,
                ram_size,
                ink_col,
                col_shadow,
                FontWeight::Medium,
            );

            // ── Col 1: CPU % (Micro Icon + Value on same baseline) ──
            let cpu_str = format!("{}%", self.sys_stats.cpu_pct);
            let cpu_size = 12.5f32;
            let cpu_w = self
                .font
                .measure_text(&cpu_str, cpu_size, FontWeight::Medium);
            let icon_w = 11.0f32;
            let gap = 4.0f32;
            let col1_w = icon_w + gap + cpu_w;
            let col1_start_x = cx - col1_w * 0.5;
            let cpu_icon_cx = col1_start_x + icon_w * 0.5;
            let cpu_text_x = col1_start_x + icon_w + gap;

            UIFont::draw_cpu_icon(buf, self.width, self.height, cpu_icon_cx, pill_cy, ink_col);
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &cpu_str,
                cpu_text_x,
                pill_cy,
                cpu_size,
                ink_col,
                col_shadow,
                FontWeight::Medium,
            );

            // ── Col 2: Battery (Micro Icon + Value on same baseline) ──
            let bat_pct = self.sys_stats.bat_pct;
            let bat_str = format!("{}%", bat_pct);
            let bat_size = 12.5f32;
            let bat_w = self
                .font
                .measure_text(&bat_str, bat_size, FontWeight::Medium);
            let bat_icon_w = 13.0f32;
            let col2_w = bat_icon_w + gap + bat_w;
            let col2_start_x = (cx + 62.0) - col2_w * 0.5;
            let bat_icon_cx = col2_start_x + bat_icon_w * 0.5;
            let bat_text_x = col2_start_x + bat_icon_w + gap;

            UIFont::draw_battery_icon(
                buf,
                self.width,
                self.height,
                bat_icon_cx,
                pill_cy,
                bat_pct,
                self.sys_stats.bat_charging,
                ink_col,
            );
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &bat_str,
                bat_text_x,
                pill_cy,
                bat_size,
                ink_col,
                col_shadow,
                FontWeight::Medium,
            );
        }

        // ══════════════════════════════════════════════════════════════
        // 2. 2x2 MODULAR SQUIRCLE GLASS CONTROL CENTER (t > 0.05)
        // ══════════════════════════════════════════════════════════════
        if t > 0.05 {
            let exp_alpha = ((t - 0.1) / 0.9).clamp(0.0, 1.0);
            let alpha_u8 = (255.0 * exp_alpha) as u8;
            let slide_y = (1.0 - t) * -20.0;

            let col_p = if is_light {
                if self.pure_bw {
                    [0, 0, 0, alpha_u8]
                } else {
                    [10, 14, 22, alpha_u8]
                }
            } else {
                [255, 255, 255, alpha_u8]
            };
            let col_sub = col_p;
            let tile_base = if is_light { [0, 0, 0] } else { [255, 255, 255] };

            let now = Local::now();

            let tile_w = 160.0f32;
            let tile_h = 132.0f32;
            let tile_r = 18.0f32;
            let vis_boxes = self.visible_boxes();

            let more_m = if self.customizing {
                1.0
            } else {
                self.more_spring.value.clamp(0.0, 1.0)
            };
            for (slot, (_, cfg)) in vis_boxes.iter().enumerate() {
                let (tcx, tcy) = self.box_center(slot, slide_y);
                let extra_fade = if slot >= 4 { more_m } else { 1.0 };
                let box_alpha = (if !cfg.enabled { 0.45 } else { 1.0 }) * extra_fade;
                let eff_exp = exp_alpha * box_alpha;
                let eff_u8 = (255.0 * eff_exp) as u8;

                let tile_light = is_light;
                let col_bp = if tile_light {
                    if self.pure_bw {
                        [0, 0, 0, eff_u8]
                    } else {
                        [10, 14, 22, eff_u8]
                    }
                } else {
                    [255, 255, 255, eff_u8]
                };
                let col_bsub = if tile_light {
                    if self.pure_bw {
                        [0, 0, 0, eff_u8]
                    } else {
                        [50, 65, 85, (230.0 * eff_exp) as u8]
                    }
                } else if self.pure_bw {
                    [255, 255, 255, eff_u8]
                } else {
                    [215, 228, 245, (230.0 * eff_exp) as u8]
                };
                let tile_base = if tile_light {
                    [0, 0, 0]
                } else {
                    [255, 255, 255]
                };
                let col_shadow =
                    crate::dock::DockWidget::optical_shadow(tile_light, is_liquid, eff_exp);

                let is_tile_hover = self.hovered_tile == Some(slot);
                let stroke_col = if is_tile_hover {
                    if tile_light {
                        [0, 0, 0, (40.0 * exp_alpha) as u8]
                    } else {
                        [255, 255, 255, (28.0 * exp_alpha) as u8]
                    }
                } else if tile_light {
                    [0, 0, 0, (20.0 * eff_exp) as u8]
                } else {
                    [255, 255, 255, (14.0 * eff_exp) as u8]
                };
                UIFont::draw_rounded_rect_stroke(
                    buf,
                    self.width,
                    self.height,
                    tcx,
                    tcy,
                    tile_w * 0.5,
                    tile_h * 0.5,
                    tile_r,
                    1.0,
                    stroke_col,
                );

                match cfg.kind {
                    ClockBoxKind::Calendar => {
                        let day_name = now.format("%A").to_string().to_uppercase();
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &day_name,
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let up_s = format!(
                            "{}h{}m",
                            self.sys_stats.uptime_hrs, self.sys_stats.uptime_mins
                        );
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &up_s,
                            tcx + 26.0,
                            tcy - 44.0,
                            12.2,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let day_num = now.format("%d").to_string();
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &day_num,
                            tcx - 64.0,
                            tcy - 10.0,
                            32.0,
                            col_bp,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        let chip_alpha = if tile_light { 20.0 } else { 9.0 };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx + 28.0,
                            tcy - 10.0,
                            34.0,
                            11.5,
                            7.5,
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                (chip_alpha * eff_exp) as u8,
                            ],
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            "Tasks",
                            tcx + 28.0,
                            tcy - 10.0,
                            12.5,
                            col_bp,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        // Interactive Workspace Switcher (1..=5)
                        let active_ws = crate::island::IslandWidget::query_active_workspace()
                            .clamp(1, 5) as usize;
                        for ws in 1..=5 {
                            let wx = tcx - 46.0 + ((ws - 1) as f32) * 23.0;
                            let is_act = ws == active_ws;
                            let ws_bg = if is_act {
                                [
                                    self.accent_color[0],
                                    self.accent_color[1],
                                    self.accent_color[2],
                                    eff_u8,
                                ]
                            } else {
                                [
                                    tile_base[0],
                                    tile_base[1],
                                    tile_base[2],
                                    ((if tile_light { 18.0 } else { 8.0 }) * eff_exp) as u8,
                                ]
                            };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                wx,
                                tcy + 30.0,
                                9.5,
                                10.5,
                                6.0,
                                ws_bg,
                            );
                            let ws_fg = if is_act {
                                let ink = crate::theme::contrast_ink(self.accent_color);
                                [ink[0], ink[1], ink[2], eff_u8]
                            } else {
                                col_bsub
                            };
                            let ws_sh = if is_act { [0, 0, 0, 0] } else { col_shadow };
                            self.font.draw_text_centered(
                                buf,
                                self.width,
                                self.height,
                                &ws.to_string(),
                                wx,
                                tcy + 30.0,
                                13.0,
                                ws_fg,
                                ws_sh,
                                FontWeight::SemiBold,
                            );
                        }
                    }
                    ClockBoxKind::Telemetry => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "CPU USAGE",
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx + 42.0,
                            tcy - 44.0,
                            20.0,
                            9.0,
                            6.0,
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                ((if tile_light { 20.0 } else { 9.0 }) * eff_exp) as u8,
                            ],
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            "btop",
                            tcx + 42.0,
                            tcy - 44.0,
                            12.0,
                            col_bp,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let cpu_val = format!("{}%", self.sys_stats.cpu_pct);
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &cpu_val,
                            tcx - 64.0,
                            tcy - 10.0,
                            30.0,
                            col_bp,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx + 46.0,
                            tcy - 14.0,
                            12.0,
                            12.0,
                            8.0,
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                (28.0 * eff_exp) as u8,
                            ],
                        );
                        UIFont::draw_cpu_icon(
                            buf,
                            self.width,
                            self.height,
                            tcx + 46.0,
                            tcy - 14.0,
                            col_bp,
                        );
                        let ram_str = format!(
                            "{:.1} / {:.1} GB RAM",
                            self.sys_stats.ram_used_gb, self.sys_stats.ram_total_gb
                        );
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &ram_str,
                            tcx - 64.0,
                            tcy + 20.0,
                            12.5,
                            col_bp,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let rail_y = tcy + 38.0;
                        let rail_w = 128.0;
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx,
                            rail_y,
                            rail_w * 0.5,
                            2.5,
                            2.0,
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                (75.0 * eff_exp) as u8,
                            ],
                        );
                        let cpu_fw =
                            rail_w * (self.sys_stats.cpu_pct as f32 / 100.0).clamp(0.04, 1.0);
                        let cpu_fcx = (tcx - rail_w * 0.5) + cpu_fw * 0.5;
                        let cpu_col = if self.sys_stats.cpu_pct > 80 {
                            [255, 69, 58, eff_u8]
                        } else {
                            col_bp
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            cpu_fcx,
                            rail_y,
                            cpu_fw * 0.5,
                            2.5,
                            2.0,
                            cpu_col,
                        );
                    }
                    ClockBoxKind::Battery => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "POWER STATUS",
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let bat_val = format!("{}%", self.sys_stats.bat_pct);
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &bat_val,
                            tcx - 64.0,
                            tcy - 10.0,
                            30.0,
                            col_bp,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx + 46.0,
                            tcy - 14.0,
                            12.0,
                            12.0,
                            8.0,
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                (28.0 * eff_exp) as u8,
                            ],
                        );
                        UIFont::draw_battery_icon(
                            buf,
                            self.width,
                            self.height,
                            tcx + 46.0,
                            tcy - 14.0,
                            self.sys_stats.bat_pct,
                            self.sys_stats.bat_charging,
                            col_bp,
                        );
                        let bat_sub = if self.sys_power_save {
                            "Saver ON"
                        } else if self.sys_stats.bat_charging {
                            "AC · Balanced"
                        } else {
                            "Balanced"
                        };
                        let eco_bg = if self.sys_power_save {
                            [52, 199, 89, (72.0 * eff_exp) as u8]
                        } else {
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                (24.0 * eff_exp) as u8,
                            ]
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx,
                            tcy + 14.0,
                            56.0,
                            9.5,
                            6.5,
                            eco_bg,
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            bat_sub,
                            tcx,
                            tcy + 14.0,
                            12.0,
                            if self.power_save { col_bp } else { col_bsub },
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let streak_y_lbl = tcy + 30.0;
                        let streak_y_dot = tcy + 44.0;
                        let day_labels = ["S", "M", "T", "W", "T", "F", "S"];
                        let today_idx = now.format("%w").to_string().parse::<usize>().unwrap_or(4);
                        let dot_start_x = tcx - 54.0;
                        for (di, lbl) in day_labels.iter().enumerate() {
                            let dx = dot_start_x + (di as f32) * 18.0;
                            let lw = self.font.measure_text(lbl, 10.5, FontWeight::SemiBold);
                            self.font.draw_text_centered_y(
                                buf,
                                self.width,
                                self.height,
                                lbl,
                                dx - lw * 0.5,
                                streak_y_lbl,
                                12.0,
                                if di == today_idx { col_bp } else { col_bsub },
                                col_shadow,
                                FontWeight::SemiBold,
                            );
                            if di < today_idx {
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    dx,
                                    streak_y_dot,
                                    6.5,
                                    6.5,
                                    6.5,
                                    [52, 199, 89, (220.0 * eff_exp) as u8],
                                );
                                UIFont::draw_check_icon(
                                    buf,
                                    self.width,
                                    self.height,
                                    dx,
                                    streak_y_dot,
                                    [255, 255, 255, eff_u8],
                                );
                            } else if di == today_idx {
                                UIFont::draw_rounded_rect_stroke(
                                    buf,
                                    self.width,
                                    self.height,
                                    dx,
                                    streak_y_dot,
                                    6.5,
                                    6.5,
                                    6.5,
                                    1.5,
                                    col_bp,
                                );
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    dx,
                                    streak_y_dot,
                                    2.5,
                                    2.5,
                                    2.5,
                                    col_bp,
                                );
                            } else {
                                UIFont::draw_rounded_rect_stroke(
                                    buf,
                                    self.width,
                                    self.height,
                                    dx,
                                    streak_y_dot,
                                    6.5,
                                    6.5,
                                    6.5,
                                    1.0,
                                    [
                                        tile_base[0],
                                        tile_base[1],
                                        tile_base[2],
                                        (65.0 * eff_exp) as u8,
                                    ],
                                );
                            }
                        }
                    }
                    ClockBoxKind::QuickActions => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "QUICK CONTROLS",
                            tcx - 64.0,
                            tcy - 48.0,
                            11.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        let action_btns = [
                            (tcx - 38.0, tcy - 18.0, 0),
                            (tcx + 38.0, tcy - 18.0, 1),
                            (tcx - 38.0, tcy + 32.0, 2),
                            (tcx + 38.0, tcy + 32.0, 3),
                        ];
                        for (bx, by, b_idx) in action_btns {
                            let is_hover = self.hovered_btn == Some(b_idx);
                            let btn_r = 21.0f32;
                            if b_idx == 3
                                && !self.power_held_is_reboot
                                && self.power_hold_progress > 0.01
                            {
                                let hp = self.power_hold_progress;
                                let wave_ease = hp.powf(0.8);
                                let squish =
                                    1.0 - 0.10 * wave_ease + 0.025 * (hp * 18.0).sin() * hp;
                                let cur_r = btn_r * squish;
                                // Outer liquid shockwave ring + secondary harmonic ring
                                let ring1 = btn_r * (1.0 + 0.35 * ((hp * 2.2).fract()));
                                let ring1_a = (1.0 - (hp * 2.2).fract()) * 170.0 * hp;
                                UIFont::draw_rounded_rect_stroke(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    ring1,
                                    ring1,
                                    ring1,
                                    1.8,
                                    [255, 90, 80, ring1_a as u8],
                                );
                                // Blooming liquid core from center
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    cur_r,
                                    cur_r,
                                    cur_r,
                                    [255, 69, 58, (90.0 + hp * 160.0) as u8],
                                );
                                UIFont::draw_rounded_rect_stroke(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    cur_r,
                                    cur_r,
                                    cur_r,
                                    2.0,
                                    [255, 210, 200, (140.0 + 110.0 * hp) as u8],
                                );
                                UIFont::draw_power_icon(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    [255, 255, 255, eff_u8],
                                );
                            } else {
                                let btn_fill_a = if is_hover { 38.0 } else { 16.0 };
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    btn_r,
                                    btn_r,
                                    btn_r,
                                    [
                                        tile_base[0],
                                        tile_base[1],
                                        tile_base[2],
                                        (btn_fill_a * eff_exp) as u8,
                                    ],
                                );
                                UIFont::draw_rounded_rect_stroke(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    btn_r,
                                    btn_r,
                                    btn_r,
                                    1.0,
                                    [
                                        tile_base[0],
                                        tile_base[1],
                                        tile_base[2],
                                        (35.0 * eff_exp) as u8,
                                    ],
                                );
                                let icon_col = if is_hover && b_idx == 3 {
                                    [255, 100, 100, eff_u8]
                                } else {
                                    col_bp
                                };
                                match b_idx {
                                    0 => UIFont::draw_terminal_icon(
                                        buf,
                                        self.width,
                                        self.height,
                                        bx,
                                        by,
                                        icon_col,
                                    ),
                                    1 => UIFont::draw_browser_icon(
                                        buf,
                                        self.width,
                                        self.height,
                                        bx,
                                        by,
                                        icon_col,
                                    ),
                                    2 => UIFont::draw_lock_icon(
                                        buf,
                                        self.width,
                                        self.height,
                                        bx,
                                        by,
                                        icon_col,
                                    ),
                                    _ => UIFont::draw_power_icon(
                                        buf,
                                        self.width,
                                        self.height,
                                        bx,
                                        by,
                                        icon_col,
                                    ),
                                }
                            }
                        }
                        if !self.power_held_is_reboot && self.power_hold_progress > 0.01 {
                            let hp = self.power_hold_progress;
                            let max_bar_w = 58.0f32;
                            let bar_y = tcy + 53.5;
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                tcx,
                                bar_y,
                                max_bar_w,
                                2.0,
                                1.5,
                                [255, 69, 58, (48.0 * eff_exp) as u8],
                            );
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                tcx,
                                bar_y,
                                (max_bar_w * hp).max(3.0),
                                2.5,
                                2.0,
                                [255, 69, 58, eff_u8],
                            );
                            let hold_lbl = if hp > 0.85 { "Power Off!" } else { "Hold..." };
                            self.font.draw_text_centered(
                                buf,
                                self.width,
                                self.height,
                                hold_lbl,
                                tcx,
                                tcy + 1.0,
                                10.8,
                                [255, 110, 100, eff_u8],
                                col_shadow,
                                FontWeight::Medium,
                            );
                        }
                    }
                    ClockBoxKind::AudioMedia => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "AUDIO & VOLUME",
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let vol_s = if self.sys_stats.vol_muted {
                            "Muted".to_string()
                        } else {
                            format!("{}%", self.sys_stats.vol_pct)
                        };
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &vol_s,
                            tcx - 64.0,
                            tcy - 10.0,
                            28.0,
                            col_bp,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        glass_core::font::icons::draw_vector_icon(
                            buf,
                            self.width,
                            self.height,
                            tcx + 48.0,
                            tcy - 10.0,
                            18.0,
                            1.6,
                            col_bsub,
                            if self.sys_stats.vol_muted || self.sys_stats.vol_pct == 0 {
                                glass_core::font::icons::ICON_VOLUME_OFF
                            } else {
                                glass_core::font::icons::ICON_VOLUME
                            },
                        );
                        let pills = [
                            (tcx - 42.0, Some("-5%"), None),
                            (
                                tcx,
                                None,
                                Some(if self.sys_stats.vol_muted {
                                    glass_core::font::icons::ICON_VOLUME
                                } else {
                                    glass_core::font::icons::ICON_VOLUME_OFF
                                }),
                            ),
                            (tcx + 42.0, Some("+5%"), None),
                        ];
                        for (px_c, lbl_opt, icon_opt) in pills {
                            let hw = if icon_opt.is_some() { 19.0 } else { 17.0 };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                px_c,
                                tcy + 28.0,
                                hw,
                                12.0,
                                10.0,
                                [
                                    tile_base[0],
                                    tile_base[1],
                                    tile_base[2],
                                    (24.0 * eff_exp) as u8,
                                ],
                            );
                            if let Some(icon) = icon_opt {
                                glass_core::font::icons::draw_vector_icon(
                                    buf,
                                    self.width,
                                    self.height,
                                    px_c,
                                    tcy + 28.0,
                                    14.0,
                                    1.5,
                                    col_bp,
                                    icon,
                                );
                            } else if let Some(lbl) = lbl_opt {
                                self.font.draw_text_centered(
                                    buf,
                                    self.width,
                                    self.height,
                                    lbl,
                                    px_c,
                                    tcy + 28.0,
                                    12.2,
                                    col_bp,
                                    col_shadow,
                                    FontWeight::SemiBold,
                                );
                            }
                        }
                    }
                    ClockBoxKind::DisplayBright => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "DISPLAY & DISK",
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        let br_s = format!("{}%", self.sys_stats.brightness_pct);
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &br_s,
                            tcx - 64.0,
                            tcy - 10.0,
                            28.0,
                            col_bp,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        let disk_s = format!("Disk {}%", self.sys_stats.disk_pct);
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx + 34.0,
                            tcy - 10.0,
                            30.0,
                            11.0,
                            7.0,
                            [
                                tile_base[0],
                                tile_base[1],
                                tile_base[2],
                                (24.0 * eff_exp) as u8,
                            ],
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            &disk_s,
                            tcx + 34.0,
                            tcy - 10.0,
                            12.2,
                            col_bp,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        for (px_c, lbl) in [(tcx - 36.0, "-10%"), (tcx + 36.0, "+10%")] {
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                px_c,
                                tcy + 28.0,
                                30.0,
                                12.0,
                                10.0,
                                [
                                    tile_base[0],
                                    tile_base[1],
                                    tile_base[2],
                                    (24.0 * eff_exp) as u8,
                                ],
                            );
                            glass_core::font::icons::draw_vector_icon(
                                buf,
                                self.width,
                                self.height,
                                px_c - 15.0,
                                tcy + 28.0,
                                12.5,
                                1.5,
                                col_bp,
                                glass_core::font::icons::ICON_SUN,
                            );
                            self.font.draw_text_centered_y(
                                buf,
                                self.width,
                                self.height,
                                lbl,
                                px_c - 5.0,
                                tcy + 28.0,
                                12.0,
                                col_bp,
                                col_shadow,
                                FontWeight::SemiBold,
                            );
                        }
                    }
                    ClockBoxKind::Connectivity => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "CONNECTIVITY",
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        for (py_c, lbl, act_lbl, on, icon) in [
                            (
                                tcy - 4.0,
                                if self.sys_stats.wifi_enabled {
                                    "On"
                                } else {
                                    "Off"
                                },
                                "Net",
                                self.sys_stats.wifi_enabled,
                                glass_core::font::icons::ICON_WIFI,
                            ),
                            (
                                tcy + 32.0,
                                if self.sys_stats.bt_enabled {
                                    "On"
                                } else {
                                    "Off"
                                },
                                "Pair",
                                self.sys_stats.bt_enabled,
                                glass_core::font::icons::ICON_BLUETOOTH,
                            ),
                        ] {
                            let fa = if on { 34.0 } else { 14.0 };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                tcx - 21.0,
                                py_c,
                                41.0,
                                14.0,
                                10.0,
                                [
                                    tile_base[0],
                                    tile_base[1],
                                    tile_base[2],
                                    (fa * eff_exp) as u8,
                                ],
                            );
                            let st_col = if on { col_bp } else { col_bsub };
                            glass_core::font::icons::draw_vector_icon(
                                buf,
                                self.width,
                                self.height,
                                tcx - 42.0,
                                py_c,
                                14.0,
                                1.5,
                                st_col,
                                icon,
                            );
                            self.font.draw_text_centered_y(
                                buf,
                                self.width,
                                self.height,
                                lbl,
                                tcx - 28.0,
                                py_c,
                                12.5,
                                st_col,
                                col_shadow,
                                FontWeight::SemiBold,
                            );
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                tcx + 43.0,
                                py_c,
                                20.0,
                                14.0,
                                10.0,
                                [
                                    self.accent_color[0],
                                    self.accent_color[1],
                                    self.accent_color[2],
                                    (68.0 * eff_exp) as u8,
                                ],
                            );
                            self.font.draw_text_centered(
                                buf,
                                self.width,
                                self.height,
                                act_lbl,
                                tcx + 43.0,
                                py_c,
                                12.2,
                                col_bp,
                                col_shadow,
                                FontWeight::SemiBold,
                            );
                        }
                    }
                    ClockBoxKind::SystemTools => {
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            "SYSTEM TOOLS",
                            tcx - 64.0,
                            tcy - 44.0,
                            12.5,
                            col_bsub,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            tcx + 45.0,
                            tcy - 44.0,
                            24.0,
                            9.0,
                            6.5,
                            [
                                self.accent_color[0],
                                self.accent_color[1],
                                self.accent_color[2],
                                (72.0 * eff_exp) as u8,
                            ],
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            "Splash",
                            tcx + 45.0,
                            tcy - 44.0,
                            12.0,
                            col_bp,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                        for (idx, (bx, by, lbl, icon)) in [
                            (
                                tcx - 34.0,
                                tcy - 4.0,
                                "Shot",
                                glass_core::font::icons::ICON_CAMERA,
                            ),
                            (
                                tcx + 34.0,
                                tcy - 4.0,
                                "Apps",
                                glass_core::font::icons::ICON_GRID,
                            ),
                            (
                                tcx - 34.0,
                                tcy + 32.0,
                                "Sleep",
                                glass_core::font::icons::ICON_MOON,
                            ),
                            (
                                tcx + 34.0,
                                tcy + 32.0,
                                "Reboot",
                                glass_core::font::icons::ICON_REFRESH,
                            ),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let is_reboot_hold = idx == 3
                                && self.power_held_is_reboot
                                && self.power_hold_progress > 0.01;
                            if is_reboot_hold {
                                let hp = self.power_hold_progress;
                                let wave_ease = hp.powf(0.8);
                                let squish = 1.0 - 0.06 * wave_ease + 0.02 * (hp * 16.0).sin() * hp;
                                let ring_pad = 5.0 * ((hp * 2.0).fract());
                                let ring_a = (1.0 - (hp * 2.0).fract()) * 160.0 * hp;
                                UIFont::draw_rounded_rect_stroke(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    28.0 + ring_pad,
                                    14.0 + ring_pad * 0.6,
                                    10.0 + ring_pad * 0.4,
                                    1.6,
                                    [255, 179, 64, ring_a as u8],
                                );
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    28.0 * squish,
                                    14.0 * squish,
                                    10.0 * squish,
                                    [255, 149, 0, (65.0 + 135.0 * wave_ease) as u8],
                                );
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by + 11.5 * squish,
                                    (22.0 * hp).max(2.0),
                                    2.2,
                                    1.5,
                                    [255, 220, 140, eff_u8],
                                );
                                let hold_txt = if hp > 0.85 { "Release!" } else { "Hold..." };
                                self.font.draw_text_centered(
                                    buf,
                                    self.width,
                                    self.height,
                                    hold_txt,
                                    bx,
                                    by - 1.0,
                                    12.2,
                                    [255, 255, 255, eff_u8],
                                    col_shadow,
                                    FontWeight::SemiBold,
                                );
                            } else {
                                UIFont::draw_rounded_rect_fill(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx,
                                    by,
                                    28.0,
                                    14.0,
                                    10.0,
                                    [
                                        tile_base[0],
                                        tile_base[1],
                                        tile_base[2],
                                        (20.0 * eff_exp) as u8,
                                    ],
                                );
                                glass_core::font::icons::draw_vector_icon(
                                    buf,
                                    self.width,
                                    self.height,
                                    bx - 16.0,
                                    by,
                                    11.5,
                                    1.4,
                                    col_bp,
                                    icon,
                                );
                                self.font.draw_text_centered_y(
                                    buf,
                                    self.width,
                                    self.height,
                                    lbl,
                                    bx - 8.0,
                                    by,
                                    11.5,
                                    col_bp,
                                    col_shadow,
                                    FontWeight::Medium,
                                );
                            }
                        }
                    }
                }

                if self.customizing {
                    let pill_bg = [
                        tile_base[0],
                        tile_base[1],
                        tile_base[2],
                        (42.0 * exp_alpha) as u8,
                    ];
                    for (bx, lbl, hw) in [
                        (tcx - 58.0, "<", 11.0),
                        (tcx - 32.0, ">", 11.0),
                        (tcx + 48.0, if cfg.enabled { "Show" } else { "Hide" }, 22.0),
                    ] {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            bx,
                            tcy - 44.0,
                            hw,
                            10.0,
                            7.0,
                            pill_bg,
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            lbl,
                            bx,
                            tcy - 44.0,
                            10.8,
                            col_bp,
                            col_shadow,
                            FontWeight::Medium,
                        );
                    }
                }
            }

            let bar_y = self.footer_bar_y(slide_y);
            let footer_light = if self.theme_mode == 0 {
                self.cached_footer_light
            } else {
                is_light
            };
            let _ = (&col_p, &col_sub, tile_base);
            let footer_ink = if footer_light {
                if self.pure_bw {
                    [0, 0, 0, alpha_u8]
                } else {
                    [10, 14, 22, alpha_u8]
                }
            } else {
                [255, 255, 255, alpha_u8]
            };
            let footer_shadow =
                crate::dock::DockWidget::optical_shadow(footer_light, is_liquid, exp_alpha);
            if !self.customizing && self.enabled_box_count() > 4 {
                let extra = self.enabled_box_count().saturating_sub(4);
                let more_lbl = if self.show_more {
                    "Less".to_string()
                } else {
                    format!("More ({})", extra)
                };
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    &more_lbl,
                    cx - 58.0,
                    bar_y,
                    12.0,
                    footer_ink,
                    footer_shadow,
                    FontWeight::Medium,
                );
            }
            let cust_lbl = if self.customizing {
                "Done"
            } else {
                "Customize"
            };
            self.font.draw_text_centered(
                buf,
                self.width,
                self.height,
                cust_lbl,
                cx + 58.0,
                bar_y,
                12.0,
                footer_ink,
                footer_shadow,
                FontWeight::Medium,
            );
        }
    }

    pub fn draw(&mut self) -> bool {
        if !self.enabled || (self.is_hidden_by_window && self.is_compact) {
            self.overlay_dirty = true;
            if let Some(renderer) = &mut self.renderer {
                // An empty pass clears the surface without sampling the overlay.
                let _ = renderer.render(&[]);
            }
            return false;
        }

        self.sys_stats.poll();
        let cur_min = Local::now().minute();
        let dirty = self.overlay_dirty
            || self.sys_stats.last_poll != self.last_rendered_poll
            || cur_min != self.last_rendered_minute;

        let req_len = (self.width * self.height * 4) as usize;
        if self.overlay_buffer.len() != req_len {
            self.overlay_buffer.resize(req_len, 0);
        }
        let mut overlay_vec = std::mem::take(&mut self.overlay_buffer);
        if dirty {
            overlay_vec.fill(0);
            self.render_ui_overlay(&mut overlay_vec);
            if self.renderer.is_some() {
                self.last_rendered_poll = self.sys_stats.last_poll;
                self.last_rendered_minute = cur_min;
                self.overlay_dirty = false;
            }
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };
        let cx = self.current_cx();

        let eff_style = self.effective_style_mode();
        let t_draw = self.size_spring.value.clamp(0.0, 1.0);
        let slide_y_draw = (1.0 - t_draw) * -20.0;
        let box_slots: Vec<(usize, f32, f32, bool)> = self
            .visible_boxes()
            .into_iter()
            .enumerate()
            .map(|(slot, (_, cfg))| {
                let (tcx, tcy) = self.box_center(slot, slide_y_draw);
                (slot, tcx, tcy, cfg.kind == ClockBoxKind::Battery)
            })
            .collect();
        let more_m_draw = if self.customizing {
            1.0
        } else {
            self.more_spring.value.clamp(0.0, 1.0)
        };
        let bat_pct = self.sys_stats.bat_pct as f32;
        let bar_y_draw = self.footer_bar_y(slide_y_draw);
        let show_more_pill = !self.customizing && self.enabled_box_count() > 4;
        let theme_override = self.theme_mode;
        let cached_tile_lights = &self.cached_tile_lights;
        let footer_light_f32 = if theme_override == 0 && eff_style >= 0.5 {
            if self.cached_footer_light {
                1.0
            } else {
                0.0
            }
        } else {
            is_light_f32
        };
        let res = if let Some(renderer) = &mut self.renderer {
            if dirty {
                renderer.update_overlay(self.width, self.height, &overlay_vec);
            }

            let (px, py) = if self.hover_effects && self.is_hovered {
                (self.cursor_pos[0], self.cursor_pos[1])
            } else {
                (-10.0, -10.0)
            };

            let sw = self.width as f32;
            let sh = self.height as f32;
            let card_top = self.dock_mode.dock_y();
            let t = self.size_spring.value.clamp(0.0, 1.0);

            let surfaces: Vec<GlassSurface> = if t <= 0.05 {
                let card_left = cx - self.current_w * 0.5;
                let x_norm = card_left / sw;
                let y_norm = card_top / sh;
                let w_norm = self.current_w / sw;
                let h_norm = self.current_h / sh;

                vec![GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::Capsule)
                    .bounds(x_norm, y_norm, w_norm, h_norm)
                    .curvature(14.0)
                    .bevel(16.0)
                    .refraction(16.0)
                    .dispersion(0.12)
                    .blur(self.blur_radius)
                    .specular(1.15)
                    .fresnel(0.60)
                    .style_mode(eff_style)
                    .tint(0.0, 0.0, 1.0, is_light_f32)
                    .element_type(27.0)
                    .deformation(self.dock_mode.deformation())
                    .pointer_pos(px, py)]
            } else {
                let slide_y = (1.0 - t) * -20.0;
                let _ = slide_y;
                let tile_w = 160.0f32;
                let tile_h = 132.0f32;
                let tile_r = 18.0f32;

                let mut v: Vec<GlassSurface> = box_slots
                    .iter()
                    .filter_map(|&(slot, tcx, tcy, is_bat)| {
                        let extra_m = if slot >= 4 { more_m_draw } else { 1.0 };
                        if extra_m <= 0.02 {
                            return None;
                        }
                        let cur_cx = cx + (tcx - cx) * t;
                        let init_cy = card_top + COMPACT_H * 0.5;
                        let cur_cy = init_cy + (tcy - init_cy) * t;
                        let scale_w = if slot >= 4 {
                            0.85 + 0.15 * extra_m
                        } else {
                            1.0
                        };
                        let cur_w = ((COMPACT_W * 0.45) * (1.0 - t) + tile_w * t) * scale_w;
                        let cur_h = (28.0 * (1.0 - t) + tile_h * t) * extra_m;
                        let cur_r = (14.0 * (1.0 - t) + tile_r * t).min(cur_h * 0.48);

                        let tx_norm = (cur_cx - cur_w * 0.5) / sw;
                        let ty_norm = (cur_cy - cur_h * 0.5) / sh;
                        let tw_norm = cur_w / sw;
                        let th_norm = cur_h / sh;

                        let _ = (cached_tile_lights, theme_override);
                        let tile_light_f32 = is_light_f32;

                        let motion_speed = (self
                            .size_spring
                            .velocity
                            .abs()
                            .max(self.more_spring.velocity.abs())
                            / 4.5)
                            .clamp(0.0, 1.0);
                        Some(
                            GlassSurface::new()
                                .material(Material::LiquidGlass)
                                .shape(Shape::RoundedRectangle { radius: cur_r })
                                .bounds(tx_norm, ty_norm, tw_norm, th_norm)
                                .curvature(16.0)
                                .bevel(14.0 + motion_speed * 6.0)
                                .refraction(16.0 + motion_speed * 14.0)
                                .dispersion(0.12 + motion_speed * 0.08)
                                .blur(self.blur_radius)
                                .specular(1.20 + motion_speed * 0.80)
                                .fresnel(0.65 + motion_speed * 0.25)
                                .rim_boost(1.0 + motion_speed * 0.55)
                                .style_mode(eff_style)
                                .tint(0.0, 0.0, extra_m, tile_light_f32)
                                .roughness(if is_bat { bat_pct } else { 0.0 })
                                .element_type(27.0)
                                .deformation(0.0)
                                .pointer_pos(px, py),
                        )
                    })
                    .collect();

                if t > 0.25 {
                    let pill_w = 92.0f32 * t;
                    let pill_h = 24.0f32 * t;
                    let pill_a = ((t - 0.25) / 0.75).clamp(0.0, 1.0);
                    let mut pill_centers = Vec::new();
                    if show_more_pill {
                        pill_centers.push(cx - 58.0);
                    }
                    pill_centers.push(cx + 58.0);
                    for pcx in pill_centers {
                        v.push(
                            GlassSurface::new()
                                .material(Material::LiquidGlass)
                                .shape(Shape::Capsule)
                                .bounds(
                                    (pcx - pill_w * 0.5) / sw,
                                    (bar_y_draw - pill_h * 0.5) / sh,
                                    pill_w / sw,
                                    pill_h / sh,
                                )
                                .curvature(12.0)
                                .bevel(10.0)
                                .refraction(12.0)
                                .dispersion(0.10)
                                .blur(self.blur_radius)
                                .specular(1.10)
                                .fresnel(0.55)
                                .style_mode(eff_style)
                                .tint(0.0, 0.0, pill_a, footer_light_f32)
                                .element_type(27.0)
                                .deformation(0.0)
                                .pointer_pos(px, py),
                        );
                    }
                }
                v
            };

            let _ = renderer.render(&surfaces);
            true
        } else {
            false
        };
        self.overlay_buffer = overlay_vec;
        res
    }
}
