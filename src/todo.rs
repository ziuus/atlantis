use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu, Spring, SpringParams, Tokens};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use serde::{Deserialize, Serialize};
use smithay_client_toolkit::compositor::{CompositorState, SurfaceData};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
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

#[allow(non_snake_case)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    pub text: String,
    pub done: bool,
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub lastCompletedDate: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoState {
    #[serde(default)]
    pub lastResetDate: String,
    pub tasks: Vec<TodoItem>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub title: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub dateDisplay: String,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub isToday: bool,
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

pub const CARD_W: f32 = 360.0;
pub const CARD_H: f32 = 455.0;
pub const CARD_PAD: f32 = 24.0;
pub const COMPACT_W: f32 = 118.0;
pub const COMPACT_H: f32 = 38.0;

pub struct TodoWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    pub window_wrapper: Arc<WaylandWindow>,

    pub cursor_pos: [f32; 2],
    pub is_hovered: bool,
    hover_ramp: crate::appearance::HoverRamp,

    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,

    pub wallpaper_crop: Option<Vec<u8>>,
    pub overlay_buffer: Vec<u8>,
    pub content_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    pub last_overlay_key: u64,
    last_content_key: u64,
    pub is_wallpaper_light: bool,

    pub todos: TodoState,
    pub last_todo_check: Instant,
    pub last_todo_mtime: Option<std::time::SystemTime>,
    pub events: Vec<CalendarEvent>,
    pub last_calendar_check: Instant,
    pub last_calendar_mtime: Option<std::time::SystemTime>,
    pub last_calendar_sync: Instant,
    pub active_tab: u32,
    pub active_filter: u32,

    pub is_editing: bool,
    pub input_buffer: String,
    pub edit_start_time: Instant,

    pub is_cal_editing: bool,
    pub cal_input_buffer: String,
    pub cal_edit_start_time: Instant,

    pub slide_offsets: [f32; 6],
    pub task_page: usize,
    pub task_pressed_row: Option<usize>,
    pub press_start_pos: [f32; 2],
    pub is_sliding: bool,

    pub font: QuicksandFont,
    pub tab_spring: Spring,
    pub filter_spring: Spring,
    pub style_mode: f32,
    pub theme_mode: u32,
    /// Customizable accent color (RGB). Default: Apple-blue [18, 108, 224].
    pub accent_color: [u8; 3],
    /// When true, primary text uses exact #000 / #FFF.
    pub pure_bw: bool,
    pub blur_radius: f32,
    pub anim_speed: f32,
    pub panel_layout: crate::appearance::PanelLayout,
    pub sub_glass: crate::appearance::SubGlassMode,

    // Liquid Edge Emergence
    pub is_docked: bool,
    pub is_compact: bool,
    pub hover_to_expand: bool,
    pub current_w: f32,
    pub target_w: f32,
    pub current_h: f32,
    pub target_h: f32,
    pub size_spring: Spring,
    pub fillet_radius: f32,
    pub last_hover_time: Instant,
    pub needs_input_region_update: bool,

    #[allow(dead_code)]
    pub is_window_overlapping: bool,
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub hover_effects: bool,
    #[allow(dead_code)]
    pub last_window_check: Instant,
    pub is_hidden_by_window: bool,
    pub needs_redraw: bool,
    pub dock_mode: crate::island::IslandDockMode,
    pub edge_position: crate::clock::EdgePosition,
}

impl TodoWidget {
    pub fn effective_style_mode(&self) -> f32 {
        if self.app_backdrop_solid && self.is_window_overlapping {
            0.0
        } else {
            self.style_mode
        }
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false, // Forced Dark
            2 => true,  // Forced Light
            _ => {
                if self.is_compact || self.size_spring.value < 0.35 {
                    self.is_wallpaper_light
                } else {
                    self.wallpaper_crop
                        .as_deref()
                        .map(WallpaperManager::is_buffer_light)
                        .unwrap_or(self.is_wallpaper_light)
                }
            }
        }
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
        let width = (CARD_W + CARD_PAD * 2.0) as u32; // 408
        let height = (CARD_H + CARD_PAD * 2.0) as u32; // 503
        let (mw, mh) = crate::compositor::monitor_size();
        let pos_x = mw - width as i32; // Anchored to right edge middle
        let pos_y = (mh - height as i32) / 2;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-todo"),
            None,
        );

        layer_surface.set_anchor(Anchor::RIGHT);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(0, 0, 0, 0);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        let home = std::env::var("HOME").unwrap_or_default();
        let todo_path = format!("{}/.local/state/todos.json", home);
        let todos = if let Ok(s) = std::fs::read_to_string(&todo_path) {
            serde_json::from_str::<TodoState>(&s).unwrap_or(TodoState {
                lastResetDate: String::new(),
                tasks: Vec::new(),
            })
        } else {
            TodoState {
                lastResetDate: String::new(),
                tasks: Vec::new(),
            }
        };

        let events = {
            let path = format!("{}/.local/state/calendar_events.json", home);
            if let Ok(content) = std::fs::read_to_string(&path) {
                serde_json::from_str::<Vec<CalendarEvent>>(&content).unwrap_or_default()
            } else {
                Vec::new()
            }
        };

        let font = QuicksandFont::new();
        let spring_params = SpringParams::bouncy();

        let mut widget = Self {
            layer_surface: Some(layer_surface),
            surface,
            renderer: None,
            window_wrapper,

            cursor_pos: [-10.0, -10.0],
            is_hovered: false,
            hover_ramp: crate::appearance::HoverRamp::new(),

            pos_x,
            pos_y,
            width,
            height,

            wallpaper_crop: None,
            overlay_buffer: Vec::new(),
            content_buffer: Vec::new(),
            overlay_dirty: true,
            last_overlay_key: 0,
            last_content_key: 0,
            is_wallpaper_light: false,

            todos,
            last_todo_check: Instant::now(),
            last_todo_mtime: None,
            events,
            last_calendar_check: Instant::now(),
            last_calendar_mtime: None,
            last_calendar_sync: Instant::now() - std::time::Duration::from_secs(900),
            active_tab: 0,
            active_filter: 0,

            is_editing: false,
            input_buffer: String::new(),
            edit_start_time: Instant::now(),

            is_cal_editing: false,
            cal_input_buffer: String::new(),
            cal_edit_start_time: Instant::now(),

            slide_offsets: [0.0; 6],
            task_page: 0,
            task_pressed_row: None,
            press_start_pos: [0.0, 0.0],
            is_sliding: false,

            font,
            tab_spring: Spring::with_params(0.0, spring_params),
            filter_spring: Spring::with_params(0.0, spring_params),
            style_mode: 2.0,
            theme_mode: 0,
            panel_layout: crate::appearance::PanelLayout::Unified,
            sub_glass: crate::appearance::SubGlassMode::Flat,
            accent_color: [18, 108, 224],
            pure_bw: true,
            blur_radius: 6.0,
            anim_speed: 1.0,

            is_docked: true,
            is_compact: true,
            hover_to_expand: true,
            current_w: COMPACT_W,
            target_w: COMPACT_W,
            current_h: COMPACT_H,
            target_h: COMPACT_H,
            size_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 185.0,
                    damping: 20.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.001,
                },
            ),
            fillet_radius: 18.0,
            last_hover_time: Instant::now() - std::time::Duration::from_secs(60),
            needs_input_region_update: true,

            is_window_overlapping: false,
            app_backdrop_solid: false,
            power_save: false,
            hover_effects: true,
            last_window_check: Instant::now() - std::time::Duration::from_secs(60),
            is_hidden_by_window: false,
            needs_redraw: true,
            dock_mode: crate::island::IslandDockMode::AttachedCurved,
            edge_position: crate::clock::EdgePosition::Middle,
        };
        widget.load_config();
        widget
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
                if let Some(c) = val.get("todo") {
                    if let Some(edge) = c
                        .get("edge_style")
                        .or_else(|| c.get("mode"))
                        .and_then(|v| v.as_str())
                    {
                        self.dock_mode = crate::island::IslandDockMode::from_str(edge);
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
        let mut todo_obj = root_val
            .get("todo")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        todo_obj["edge_style"] = serde_json::json!(self.dock_mode.as_str());
        root_val["todo"] = todo_obj;
        if let Ok(formatted) = serde_json::to_string_pretty(&root_val) {
            let _ = std::fs::write(&conf_path, formatted);
        }
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(60);
    }

    pub fn set_edge_position(&mut self, pos: crate::clock::EdgePosition) {
        if self.edge_position == pos {
            return;
        }
        self.edge_position = pos;
        let (_, mh) = crate::compositor::monitor_size();
        self.pos_y = match pos {
            crate::clock::EdgePosition::Middle => (mh - self.height as i32) / 2,
            crate::clock::EdgePosition::Bottom => (mh - self.height as i32 - 8).max(0),
        };
        if let Some(ls) = &self.layer_surface {
            match pos {
                crate::clock::EdgePosition::Middle => {
                    ls.set_anchor(Anchor::RIGHT);
                    ls.set_margin(0, 0, 0, 0);
                }
                crate::clock::EdgePosition::Bottom => {
                    ls.set_anchor(Anchor::RIGHT | Anchor::BOTTOM);
                    ls.set_margin(0, 0, 8, 0);
                }
            }
            ls.commit();
        }
        self.needs_input_region_update = true;
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn set_screen_geometry(&mut self, w: u32, h: u32) {
        self.pos_x = w as i32 - self.width as i32;
        self.pos_y = match self.edge_position {
            crate::clock::EdgePosition::Middle => (h as i32 - self.height as i32) / 2,
            crate::clock::EdgePosition::Bottom => (h as i32 - self.height as i32 - 8).max(0),
        };
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn check_window_overlap(&mut self) {
        if self.last_window_check.elapsed() < Duration::from_millis(150) {
            return;
        }
        self.last_window_check = Instant::now();

        let (mw, _) = crate::compositor::monitor_size();
        let check_w = (self.current_w as i32).max(COMPACT_W as i32);
        let check_h = (self.current_h as i32).max(COMPACT_H as i32);
        let check_x = (mw - 10 - check_w).max(0);
        let pill_top = self.card_top_current() as i32;
        let check_y = self.pos_y + pill_top;

        let compact_overlapping =
            crate::island::IslandWidget::query_hyprland_overlap(check_x, check_y, check_w, check_h);
        let expanded_overlapping = if !self.is_compact || self.size_spring.value > 0.1 {
            let exp_h = (self.current_h as i32).max(check_h);
            let exp_y = self.pos_y + self.card_top_expanded() as i32;
            crate::island::IslandWidget::query_hyprland_overlap(check_x, exp_y, check_w, exp_h)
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
            // Empty desktop: always show tasks pill on wallpaper
            self.is_hidden_by_window = false;
        } else {
            // Window overlapping: wake when cursor touches right edge middle
            if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
                let wake_cy = check_y + check_h / 2;
                let is_at_right_edge = cx >= (mw - 12) && (cy - wake_cy).abs() <= 48;
                let inside_widget = !self.is_compact
                    && cx >= check_x - 12
                    && cx <= mw
                    && cy >= self.pos_y + self.card_top_expanded() as i32 - 8
                    && cy <= self.pos_y + (self.card_top_expanded() + self.target_h) as i32 + 12;
                if self.is_hovered && !self.is_compact && !inside_widget {
                    self.is_hovered = false;
                }
                if is_at_right_edge || self.is_hovered {
                    self.is_hidden_by_window = false;
                    self.last_hover_time = Instant::now();
                } else if !self.is_compact {
                    self.is_hidden_by_window = false;
                } else if self.last_hover_time.elapsed() >= Duration::from_millis(1000) {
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

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for todo");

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
        let pill_cx = self.card_right() - COMPACT_W * 0.5;
        let pill_cy = self.card_top_current() + COMPACT_H * 0.5;
        self.is_wallpaper_light = crate::dock::DockWidget::region_is_light(
            Some(&crop),
            (self.width as usize, self.height as usize),
            (pill_cx, pill_cy),
            ((COMPACT_W * 0.45) as i32, (COMPACT_H * 0.45) as i32),
            fallback,
        );
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
    }

    fn sync_keyboard_interactivity(&self) {
        if let Some(ls) = &self.layer_surface {
            // Hyprland does not immediately transfer focus when transitioning
            // None -> OnDemand inside a pointer press handler; Exclusive takes
            // focus on the first click and reverts to None on commit/cancel.
            ls.set_keyboard_interactivity(if self.is_editing || self.is_cal_editing {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::None
            });
            self.surface.commit();
        }
    }

    fn commit_task_input(&mut self) {
        let text = self.input_buffer.trim().to_string();
        if !text.is_empty() {
            self.todos.tasks.push(TodoItem {
                text,
                done: false,
                r#type: "general".to_string(),
                lastCompletedDate: String::new(),
            });
            // Ensure a newly added incomplete task is visible if viewing Done.
            if self.active_filter == 2 {
                self.active_filter = 0;
                self.filter_spring.set_target(0.0);
            }
            self.save_todos();
        }
        self.is_editing = false;
        self.input_buffer.clear();
        self.sync_keyboard_interactivity();
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn expand(&mut self) {
        if self.is_compact {
            self.is_compact = false;
            self.size_spring.set_target(1.0);
            self.last_hover_time = Instant::now();
            self.needs_input_region_update = true;
        }
    }

    pub fn collapse(&mut self) {
        if !self.is_compact {
            self.is_compact = true;
            self.size_spring.set_target(0.0);
            self.needs_input_region_update = true;
        }
    }

    #[allow(dead_code)]
    pub fn toggle_expand(&mut self) {
        if self.is_compact {
            self.expand();
        } else {
            self.collapse();
        }
    }

    pub fn card_right(&self) -> f32 {
        let inset = match self.dock_mode {
            crate::island::IslandDockMode::Floating => 14.0,
            crate::island::IslandDockMode::AttachedStraight
            | crate::island::IslandDockMode::AttachedCurved => 10.0,
        };
        self.width as f32 - inset
    }

    pub fn card_left(&self) -> f32 {
        self.card_right() - CARD_W
    }

    pub fn card_top_expanded(&self) -> f32 {
        match self.edge_position {
            crate::clock::EdgePosition::Middle => {
                ((self.height as f32 - self.target_h) * 0.5).max(8.0)
            }
            crate::clock::EdgePosition::Bottom => {
                (self.height as f32 - 12.0 - self.target_h).max(8.0)
            }
        }
    }

    pub fn card_top_current(&self) -> f32 {
        match self.edge_position {
            crate::clock::EdgePosition::Middle => {
                ((self.height as f32 - self.current_h) * 0.5).max(0.0)
            }
            crate::clock::EdgePosition::Bottom => {
                (self.height as f32 - 12.0 - self.current_h).max(0.0)
            }
        }
    }

    pub fn is_inside(&self, px: f32, py: f32) -> bool {
        let right = self.card_right();
        if self.is_compact {
            let pill_top = self.card_top_current() - 6.0;
            let pill_bot = pill_top + COMPACT_H + 12.0;
            px >= (right - COMPACT_W - 6.0)
                && px <= self.width as f32
                && (pill_top..=pill_bot).contains(&py)
        } else {
            let top = self.card_top_expanded() - 8.0;
            let bot = top + self.target_h + 24.0;
            px >= (right - CARD_W - 16.0) && px <= self.width as f32 && (top..=bot).contains(&py)
        }
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        let right = self.card_right() as i32;
        if self.is_hidden_by_window && self.is_compact {
            let pill_h = COMPACT_H as i32 + 12;
            let pill_y = match self.edge_position {
                crate::clock::EdgePosition::Middle => ((self.height as i32) - pill_h) / 2,
                crate::clock::EdgePosition::Bottom => (self.height as i32 - 12 - pill_h).max(0),
            };
            // 3px right-edge wake strip for immediate hover reveal
            region.add((self.width as i32 - 3).max(0), pill_y, 3, pill_h);
            self.surface.set_input_region(Some(&region));
            region.destroy();
            self.surface.commit();
            return;
        }
        if self.is_compact {
            let pill_x = (right - COMPACT_W as i32 - 6).max(0);
            let pill_h = COMPACT_H as i32 + 12;
            let pill_y = match self.edge_position {
                crate::clock::EdgePosition::Middle => ((self.height as i32) - pill_h) / 2,
                crate::clock::EdgePosition::Bottom => (self.height as i32 - 12 - pill_h).max(0),
            };
            region.add(pill_x, pill_y, self.width as i32 - pill_x, pill_h);
        } else {
            let card_x = (right - CARD_W as i32 - 16).max(0);
            let card_y = (self.card_top_expanded() as i32 - 8).max(0);
            let card_h = (self.target_h as i32 + 24).min(self.height as i32 - card_y);
            region.add(card_x, card_y, self.width as i32 - card_x, card_h);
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
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                self.is_hidden_by_window = false;
                self.needs_redraw = true;
                self.needs_input_region_update = true;
                let inside = self.is_inside(px, py);
                self.is_hovered = inside;
                let mut next_hover: Option<u64> = None;
                if inside && !self.is_compact {
                    let local_x = px - (self.card_left() + 180.0);
                    let local_y = py - self.card_top_expanded();
                    if local_x.abs() <= 156.0 {
                        if (local_y - self.get_tasks_add_bar_cy()).abs() <= 16.0 {
                            next_hover = Some(100);
                        } else {
                            for r in 0..6u64 {
                                let cy = 122.5 + (r as f32) * 44.0;
                                if (local_y - cy).abs() <= 18.0 {
                                    next_hover = Some(r);
                                    break;
                                }
                            }
                        }
                    }
                }
                self.hover_ramp.set_active(next_hover);
                self.sync_keyboard_interactivity();
                if inside {
                    self.last_hover_time = Instant::now();
                    if self.is_compact && self.hover_to_expand {
                        self.expand();
                    }
                }
                true
            }
            PointerEventKind::Leave { .. } => {
                self.is_hovered = false;
                self.hover_ramp.set_active(None);
                self.task_pressed_row = None;
                self.is_sliding = false;
                self.cursor_pos = [-10.0, -10.0];
                self.last_hover_time = Instant::now();
                self.needs_redraw = true;
                self.needs_input_region_update = true;
                self.sync_keyboard_interactivity();
                if !self.is_compact && !self.is_editing && !self.is_cal_editing {
                    self.collapse();
                }
                true
            }
            PointerEventKind::Motion { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                let new_x = px / self.width as f32;
                let new_y = py / self.height as f32;
                self.cursor_pos = [new_x, new_y];
                self.last_hover_time = Instant::now();

                let inside = self.is_inside(px, py);
                self.is_hovered = inside;
                let mut next_hover: Option<u64> = None;
                if inside && !self.is_compact {
                    let local_x = px - (self.card_left() + 180.0);
                    let local_y = py - self.card_top_expanded();
                    if local_x.abs() <= 156.0 {
                        if (local_y - self.get_tasks_add_bar_cy()).abs() <= 16.0 {
                            next_hover = Some(100);
                        } else {
                            for r in 0..6u64 {
                                let cy = 122.5 + (r as f32) * 44.0;
                                if (local_y - cy).abs() <= 18.0 {
                                    next_hover = Some(r);
                                    break;
                                }
                            }
                        }
                    }
                }
                self.hover_ramp.set_active(next_hover);
                if self.is_hidden_by_window {
                    self.is_hidden_by_window = false;
                    self.needs_redraw = true;
                    self.needs_input_region_update = true;
                }
                if inside && self.is_compact && self.hover_to_expand {
                    self.expand();
                }

                if let Some(row) = self.task_pressed_row {
                    let lx = px - self.card_left();
                    let dx = lx - self.press_start_pos[0];
                    if dx < -25.0 || self.is_sliding {
                        self.is_sliding = true;
                        self.slide_offsets[row] = dx.clamp(-140.0, 0.0);
                    }
                }
                true
            }
            PointerEventKind::Press { button, .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                if !self.is_inside(px, py) {
                    return false;
                }

                // Right click on compact pill cycles attachment mode;
                // right click inside expanded card passes through to delete/config actions.
                if button == 273 && self.is_compact {
                    self.dock_mode = self.dock_mode.next();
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

                let lx = px - self.card_left();
                let ly = py - self.card_top_expanded();
                let is_right = button == 0x111;

                if lx < 0.0 || lx > CARD_W || ly < 0.0 || ly > self.get_card_height() {
                    return false;
                }

                let half_w = CARD_W * 0.5;
                let half_h = CARD_H * 0.5;
                let local_x = lx - half_w;
                let local_y = ly - half_h;

                let mut touched_row = None;
                if self.active_tab == 0 && !is_right {
                    let (_, visible_indices) = self.paged_indices();
                    for (display_row, _) in visible_indices.iter().enumerate() {
                        let row_y = -105.0 + (display_row as f32) * 44.0;
                        if (-156.0..=156.0).contains(&local_x) && (local_y - row_y).abs() <= 18.0 {
                            touched_row = Some(display_row);
                            break;
                        }
                    }
                }

                if let Some(r) = touched_row {
                    self.task_pressed_row = Some(r);
                    self.press_start_pos = [lx, ly];
                    self.is_sliding = false;
                } else {
                    self.handle_click(lx, ly, is_right);
                }
                true
            }
            PointerEventKind::Release { .. } => {
                if self.is_sliding {
                    if let Some(row) = self.task_pressed_row.take() {
                        let off = self.slide_offsets[row];
                        let (_, visible) = self.paged_indices();
                        if off < -75.0 && row < visible.len() {
                            let actual_idx = visible[row];
                            if actual_idx < self.todos.tasks.len() {
                                self.todos.tasks.remove(actual_idx);
                                self.save_todos();
                            }
                            self.slide_offsets.fill(0.0);
                        }
                    }
                    self.is_sliding = false;
                } else if let Some(row) = self.task_pressed_row.take() {
                    let (_, visible) = self.paged_indices();
                    if row < visible.len() {
                        let actual_idx = visible[row];
                        if actual_idx < self.todos.tasks.len() {
                            self.todos.tasks[actual_idx].done = !self.todos.tasks[actual_idx].done;
                            self.save_todos();
                        }
                    }
                }
                self.is_sliding = false;
                self.overlay_dirty = true;
                true
            }
            PointerEventKind::Axis {
                horizontal,
                vertical,
                ..
            } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                let lx = px - self.card_left();
                let ly = py - self.card_top_expanded();
                if lx < 0.0 || lx > CARD_W || ly < 0.0 || ly > self.get_card_height() {
                    return false;
                }

                let delta = if vertical.discrete != 0 {
                    vertical.discrete as f64
                } else if horizontal.discrete != 0 {
                    horizontal.discrete as f64
                } else if vertical.absolute.abs() > 0.5 {
                    vertical.absolute
                } else if horizontal.absolute.abs() > 0.5 {
                    horizontal.absolute
                } else {
                    0.0
                };

                if delta.abs() > 0.1 {
                    if self.is_compact {
                        if delta > 0.0 {
                            self.expand();
                            return true;
                        }
                        return false;
                    }
                    if ly < 55.0 {
                        if delta < 0.0 && !self.is_editing && !self.is_cal_editing {
                            self.collapse();
                            return true;
                        }
                        // Top tabs: scroll cycles Tasks <-> Agenda
                        if delta > 0.0 && self.active_tab == 0 {
                            self.active_tab = 1;
                            self.tab_spring.set_target(1.0);
                            return true;
                        } else if delta < 0.0 && self.active_tab == 1 {
                            self.active_tab = 0;
                            self.tab_spring.set_target(0.0);
                            return true;
                        }
                    } else if self.active_tab == 0 && ly >= 100.0 {
                        let (page, _) = self.paged_indices();
                        if page.show_controls() {
                            let next = page.step(delta > 0.0);
                            if next != self.task_page {
                                self.task_page = next;
                                self.target_h = self.get_card_height();
                                self.overlay_dirty = true;
                                self.needs_redraw = true;
                            }
                            return true;
                        }
                    } else if self.active_tab == 0 {
                        // Filter pills: scroll cycles All -> Active -> Done
                        if delta > 0.0 {
                            self.active_filter = (self.active_filter + 1) % 3;
                        } else {
                            self.active_filter = if self.active_filter == 0 {
                                2
                            } else {
                                self.active_filter - 1
                            };
                        }
                        self.task_page = 0;
                        self.filter_spring.set_target(self.active_filter as f32);
                        return true;
                    }
                }
                false
            }
        }
    }

    pub fn on_keyboard_event(&mut self, event: &KeyEvent, mods: Modifiers) -> bool {
        if self.is_cal_editing {
            match event.keysym {
                Keysym::Return | Keysym::ISO_Enter | Keysym::KP_Enter => {
                    let url = self.cal_input_buffer.trim().to_string();
                    if !url.is_empty() {
                        let home = std::env::var("HOME").unwrap_or_default();
                        let cfg_path = format!("{}/.local/state/calendar_config.json", home);
                        let json = serde_json::json!({ "ics_url": url });
                        let _ = std::fs::write(&cfg_path, json.to_string());
                        let sync_script =
                            format!("{}/.config/quickshell-todo-widget/calendar_sync.py", home);
                        if std::path::Path::new(&sync_script).exists() {
                            let _ = std::process::Command::new("python3")
                                .arg(&sync_script)
                                .spawn();
                        }
                        self.last_calendar_check =
                            Instant::now() - std::time::Duration::from_secs(10);
                    }
                    self.is_cal_editing = false;
                    self.cal_input_buffer.clear();
                    self.sync_keyboard_interactivity();
                    self.overlay_dirty = true;
                    true
                }
                Keysym::Escape => {
                    self.is_cal_editing = false;
                    self.cal_input_buffer.clear();
                    self.sync_keyboard_interactivity();
                    self.overlay_dirty = true;
                    true
                }
                Keysym::BackSpace => {
                    if mods.ctrl {
                        Self::pop_word(&mut self.cal_input_buffer);
                    } else {
                        self.cal_input_buffer.pop();
                    }
                    true
                }
                Keysym::Delete => {
                    self.cal_input_buffer.pop();
                    true
                }
                Keysym::u | Keysym::U if mods.ctrl => {
                    self.cal_input_buffer.clear();
                    true
                }
                _ => {
                    if mods.ctrl || mods.alt || mods.logo {
                        return false;
                    }
                    if let Some(txt) = &event.utf8 {
                        let mut pushed = false;
                        for ch in txt.chars() {
                            if !ch.is_control() {
                                self.cal_input_buffer.push(ch);
                                pushed = true;
                            }
                        }
                        pushed
                    } else {
                        false
                    }
                }
            }
        } else if self.is_editing {
            match event.keysym {
                Keysym::Return | Keysym::ISO_Enter | Keysym::KP_Enter => {
                    self.commit_task_input();
                    true
                }
                Keysym::Escape => {
                    self.is_editing = false;
                    self.input_buffer.clear();
                    self.sync_keyboard_interactivity();
                    self.overlay_dirty = true;
                    true
                }
                Keysym::BackSpace => {
                    if mods.ctrl {
                        Self::pop_word(&mut self.input_buffer);
                    } else {
                        self.input_buffer.pop();
                    }
                    self.overlay_dirty = true;
                    true
                }
                Keysym::Delete => {
                    self.input_buffer.pop();
                    self.overlay_dirty = true;
                    true
                }
                Keysym::u | Keysym::U if mods.ctrl => {
                    self.input_buffer.clear();
                    self.overlay_dirty = true;
                    true
                }
                _ => {
                    if mods.ctrl || mods.alt || mods.logo {
                        return false;
                    }
                    if let Some(txt) = &event.utf8 {
                        let mut pushed = false;
                        for ch in txt.chars() {
                            if !ch.is_control() {
                                self.input_buffer.push(ch);
                                pushed = true;
                            }
                        }
                        if pushed {
                            self.overlay_dirty = true;
                        }
                        pushed
                    } else {
                        false
                    }
                }
            }
        } else if event.keysym == Keysym::Escape && (self.is_hovered || !self.is_compact) {
            self.is_hovered = false;
            self.collapse();
            if self.is_window_overlapping {
                self.is_hidden_by_window = true;
            }
            if let Some(ls) = &self.layer_surface {
                ls.set_keyboard_interactivity(KeyboardInteractivity::None);
            }
            self.needs_input_region_update = true;
            self.needs_redraw = true;
            true
        } else {
            false
        }
    }

    pub fn pop_word(s: &mut String) {
        while s.ends_with(char::is_whitespace) {
            s.pop();
        }
        while s.ends_with(|c: char| !c.is_whitespace()) {
            s.pop();
        }
    }
    fn filtered_indices(&self) -> Vec<usize> {
        self.todos
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| match self.active_filter {
                1 => !t.done,
                2 => t.done,
                _ => true,
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn paged_indices(&self) -> (crate::todo_paging::TaskPage, Vec<usize>) {
        let all = self.filtered_indices();
        let page = crate::todo_paging::TaskPage::new(all.len(), self.task_page);
        let slice = all[page.range()].to_vec();
        (page, slice)
    }

    fn get_tasks_height(&self) -> f32 {
        let (page, _) = self.paged_indices();
        let count = page.rows_in_card();
        if count == 0 {
            230.0
        } else {
            (122.5 + (count as f32) * 44.0 + 34.0).clamp(220.0, 455.0)
        }
    }

    fn get_agenda_height(&self) -> f32 {
        let count = self.events.len().min(6);
        if count == 0 {
            250.0
        } else {
            (122.5 + (count as f32) * 44.0 + 34.0).clamp(220.0, 455.0)
        }
    }

    fn get_card_height(&self) -> f32 {
        let h_tasks = self.get_tasks_height();
        let h_agenda = self.get_agenda_height();
        let t = self.tab_spring.value.clamp(0.0, 1.0);
        h_tasks * (1.0 - t) + h_agenda * t
    }

    fn get_tasks_add_bar_cy(&self) -> f32 {
        let (page, _) = self.paged_indices();
        let count = page.rows_in_card();
        if count == 0 {
            175.0
        } else {
            122.5 + (count as f32) * 44.0
        }
    }

    fn get_agenda_add_bar_cy(&self) -> f32 {
        let count = self.events.len().min(6);
        if count == 0 {
            210.0
        } else {
            122.5 + (count as f32) * 44.0
        }
    }

    fn get_add_bar_cy(&self) -> f32 {
        if self.active_tab == 0 {
            self.get_tasks_add_bar_cy()
        } else {
            self.get_agenda_add_bar_cy()
        }
    }

    fn handle_click(&mut self, lx: f32, ly: f32, is_right: bool) -> bool {
        let half_w = CARD_W * 0.5;
        let half_h = CARD_H * 0.5;
        let local_x = lx - half_w;
        let local_y = ly - half_h;

        // Check Top Tabs & Header Settings Button (tab_y = -195.0, cy = 32.5)
        if (local_y - (-195.0)).abs() <= 22.0 {
            self.task_pressed_row = None;
            self.is_sliding = false;
            // Header Settings button on top-right (px > 310.0, local_x > 130.0)
            if local_x > 125.0 {
                self.active_tab = 1;
                self.tab_spring.set_target(1.0);
                self.is_cal_editing = !self.is_cal_editing;
                if self.is_cal_editing {
                    self.cal_input_buffer.clear();
                    self.cal_edit_start_time = Instant::now();
                    if let Ok(out) = std::process::Command::new("wl-paste")
                        .arg("--no-newline")
                        .output()
                    {
                        if let Ok(clip) = String::from_utf8(out.stdout) {
                            let clean = clip.trim();
                            if clean.starts_with("http") && clean.contains(".ics") {
                                self.cal_input_buffer.push_str(clean);
                            }
                        }
                    }
                }
                self.sync_keyboard_interactivity();
                self.overlay_dirty = true;
                self.draw();
                return true;
            }

            if self.is_editing {
                self.is_editing = false;
                self.input_buffer.clear();
                self.sync_keyboard_interactivity();
            }
            if local_x <= -22.0 {
                self.active_tab = 0;
                self.tab_spring.set_target(0.0);
            } else {
                self.active_tab = 1;
                self.tab_spring.set_target(1.0);
            }
            self.target_h = self.get_card_height();
            self.overlay_dirty = true;
            self.draw();
            return true;
        }

        // Check Filters (filt_y = -148.0, cy = 79.5, full centered width x = 24..336 -> local_x -156..156)
        if self.active_tab == 0 && (local_y - (-148.0)).abs() <= 18.0 {
            self.task_pressed_row = None;
            self.is_sliding = false;
            if local_x < -52.0 {
                self.active_filter = 0; // All
                self.filter_spring.set_target(0.0);
            } else if local_x < 52.0 {
                self.active_filter = 1; // Active
                self.filter_spring.set_target(1.0);
            } else {
                self.active_filter = 2; // Done
                self.filter_spring.set_target(2.0);
            }
            self.draw();
            return true;
        }

        // Check task row right-click to delete (row_y = -105.0 + i * 44.0)
        if self.active_tab == 0 && is_right {
            let (_, visible_indices) = self.paged_indices();
            for (display_row, &actual_idx) in visible_indices.iter().enumerate() {
                let row_y = -105.0 + (display_row as f32) * 44.0;
                if (-156.0..=156.0).contains(&local_x)
                    && (local_y - row_y).abs() <= 18.0
                    && actual_idx < self.todos.tasks.len()
                {
                    self.todos.tasks.remove(actual_idx);
                    self.save_todos();
                    self.draw();
                    return true;
                }
            }
        }

        // Check Add task button in Tasks view (dynamic cy hug-content)
        let add_bar_cy = self.get_add_bar_cy();
        let add_local_y = add_bar_cy - half_h;
        if self.active_tab == 0 && (local_y - add_local_y).abs() <= 24.0 {
            if self.is_editing && !self.input_buffer.trim().is_empty() {
                self.commit_task_input();
            } else {
                self.is_editing = true;
                self.input_buffer.clear();
                self.edit_start_time = Instant::now();
                self.sync_keyboard_interactivity();
                self.overlay_dirty = true;
            }
            self.draw();
            return true;
        }

        // Check Agenda bottom controls (dynamic cy hug-content)
        if self.active_tab == 1 && (local_y - add_local_y).abs() <= 24.0 {
            if self.is_cal_editing {
                // If clicked Save on right (local_x > 90.0)
                if local_x > 90.0 {
                    let url = self.cal_input_buffer.trim().to_string();
                    if !url.is_empty() {
                        let home = std::env::var("HOME").unwrap_or_default();
                        let cfg_path = format!("{}/.local/state/calendar_config.json", home);
                        let json = serde_json::json!({
                            "ics_url": url,
                            "_comment": "Google Calendar iCal private link"
                        });
                        if let Ok(s) = serde_json::to_string_pretty(&json) {
                            let _ = std::fs::write(&cfg_path, s);
                        }
                        let sync_script =
                            format!("{}/.config/quickshell-todo-widget/calendar_sync.py", home);
                        if std::path::Path::new(&sync_script).exists() {
                            let _ = std::process::Command::new("python3")
                                .arg(&sync_script)
                                .spawn();
                        }
                        self.last_calendar_check =
                            Instant::now() - std::time::Duration::from_secs(10);
                        self.check_calendar();
                    }
                }
                self.is_cal_editing = false;
                self.cal_input_buffer.clear();
                self.sync_keyboard_interactivity();
                self.overlay_dirty = true;
                self.draw();
                return true;
            }

            if local_x > 80.0 {
                // Clicked ⚙ Settings button (cx = 308.0)
                if is_right {
                    let home = std::env::var("HOME").unwrap_or_default();
                    let cfg_path = format!("{}/.local/state/calendar_config.json", home);
                    let _ = std::process::Command::new("xdg-open")
                        .arg(&cfg_path)
                        .spawn();
                } else {
                    self.is_cal_editing = true;
                    self.cal_edit_start_time = Instant::now();
                    self.cal_input_buffer.clear();

                    // Pre-fill from clipboard if it contains a calendar URL
                    if let Ok(out) = std::process::Command::new("wl-paste")
                        .arg("--no-newline")
                        .output()
                    {
                        if let Ok(clip) = String::from_utf8(out.stdout) {
                            let clean = clip.trim();
                            if clean.starts_with("http") && clean.contains(".ics") {
                                self.cal_input_buffer.push_str(clean);
                            }
                        }
                    }
                    self.sync_keyboard_interactivity();
                }
                self.overlay_dirty = true;
                self.draw();
                return true;
            } else if local_x < -40.0 {
                // Clicked ↻ Sync button (cx = 64.0)
                let home = std::env::var("HOME").unwrap_or_default();
                let sync_script =
                    format!("{}/.config/quickshell-todo-widget/calendar_sync.py", home);
                if std::path::Path::new(&sync_script).exists() {
                    let _ = std::process::Command::new("python3")
                        .arg(&sync_script)
                        .spawn();
                }
                self.last_calendar_check = Instant::now() - std::time::Duration::from_secs(10);
                self.check_calendar();
                self.draw();
                return true;
            }
        }

        // If clicking outside while editing, commit or close
        if self.is_cal_editing {
            self.is_cal_editing = false;
            self.cal_input_buffer.clear();
            self.sync_keyboard_interactivity();
            self.overlay_dirty = true;
            self.draw();
            return true;
        }

        if self.is_editing {
            self.commit_task_input();
            self.draw();
            return true;
        }

        false
    }

    fn save_todos(&mut self) {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = format!("{}/.local/state", home);
        let _ = std::fs::create_dir_all(&dir);
        let path = format!("{}/todos.json", dir);
        if let Ok(serde_json::Value::Object(map)) = serde_json::to_value(&self.todos) {
            if let Err(err) = crate::config_store::update(std::path::Path::new(&path), |root| {
                *root = map;
                Ok(())
            }) {
                log::warn!("atlantis todos save skipped: {err}");
            } else {
                self.last_todo_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            }
        }
        self.target_h = self.get_card_height();
        self.needs_input_region_update = true;
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn check_todos(&mut self) {
        let interval_ms = if self.is_editing { 200 } else { 10_000 };
        if self.last_todo_check.elapsed().as_millis() < interval_ms {
            return;
        }
        self.last_todo_check = Instant::now();
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{}/.local/state/todos.json", home);
        if let Ok(meta) = std::fs::metadata(&path) {
            if let Ok(mtime) = meta.modified() {
                if Some(mtime) != self.last_todo_mtime {
                    self.last_todo_mtime = Some(mtime);
                    if let Ok(Some(map)) =
                        crate::config_store::read_object_at(std::path::Path::new(&path))
                    {
                        if let Ok(st) =
                            serde_json::from_value::<TodoState>(serde_json::Value::Object(map))
                        {
                            self.todos = st;
                            self.target_h = self.get_card_height();
                            self.overlay_dirty = true;
                            self.draw();
                        }
                    }
                }
            }
        }
        // Auto-reset daily tasks whenever the local calendar date rolls over.
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if self.todos.lastResetDate != today {
            let mut changed = false;
            for task in &mut self.todos.tasks {
                if task.r#type == "daily" && task.done {
                    task.done = false;
                    changed = true;
                }
            }
            self.todos.lastResetDate = today;
            if changed || !self.todos.tasks.is_empty() {
                self.save_todos();
            }
        }
    }

    pub fn check_calendar(&mut self) {
        let interval_ms = if self.is_cal_editing { 200 } else { 10_000 };
        if self.last_calendar_check.elapsed().as_millis() < interval_ms {
            return;
        }
        self.last_calendar_check = Instant::now();

        // Auto-sync Google Calendar via calendar_sync.py every 1 hour
        if self.last_calendar_sync.elapsed().as_secs() >= 3600 {
            self.last_calendar_sync = Instant::now();
            let home = std::env::var("HOME").unwrap_or_default();
            let sync_script = format!("{}/.config/quickshell-todo-widget/calendar_sync.py", home);
            if std::path::Path::new(&sync_script).exists() {
                let _ = std::process::Command::new("python3")
                    .arg(&sync_script)
                    .spawn();
            }
        }

        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{}/.local/state/calendar_events.json", home);
        if let Ok(meta) = std::fs::metadata(&path) {
            if let Ok(mtime) = meta.modified() {
                if Some(mtime) != self.last_calendar_mtime {
                    self.last_calendar_mtime = Some(mtime);
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        if let Ok(evs) = serde_json::from_str::<Vec<CalendarEvent>>(&content) {
                            self.events = evs;
                            self.draw();
                        }
                    }
                }
            }
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.tab_spring.is_at_rest()
                || !self.filter_spring.is_at_rest()
                || !self.size_spring.is_at_rest();
            self.tab_spring.snap_to_target();
            self.filter_spring.snap_to_target();
            self.size_spring.snap_to_target();
            if !self.is_compact
                && !self.is_hovered
                && !self.is_editing
                && !self.is_cal_editing
                && self.last_hover_time.elapsed().as_secs_f32() > 2.5
            {
                self.collapse();
                self.size_spring.snap_to_target();
            }
            let t = self.size_spring.value.clamp(0.0, 1.0);
            let card_h = self.get_card_height();
            self.target_h = card_h;
            self.target_w = CARD_W;
            self.current_w = COMPACT_W + (self.target_w - COMPACT_W) * t;
            self.current_h = COMPACT_H + (self.target_h - COMPACT_H) * t;
            if changed || !self.size_spring.is_at_rest() {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let eff_dt = (dt * self.anim_speed).clamp(0.001, 0.033);
        let steps = (eff_dt * 240.0).ceil().clamp(1.0, 12.0) as usize;
        let sub_dt = eff_dt / steps as f32;
        for _ in 0..steps {
            self.tab_spring.update(sub_dt);
            self.filter_spring.update(sub_dt);
            self.size_spring.update(sub_dt);
        }
        if (self.tab_spring.value - self.tab_spring.target).abs() < 0.002
            && self.tab_spring.velocity.abs() < 0.01
        {
            self.tab_spring.snap_to_target();
        }
        if (self.filter_spring.value - self.filter_spring.target).abs() < 0.002
            && self.filter_spring.velocity.abs() < 0.01
        {
            self.filter_spring.snap_to_target();
        }
        if (self.size_spring.value - self.size_spring.target).abs() < 0.002
            && self.size_spring.velocity.abs() < 0.01
        {
            self.size_spring.snap_to_target();
        }

        let t = self.size_spring.value.clamp(0.0, 1.0);
        let card_h = self.get_card_height();
        self.target_h = card_h;
        self.target_w = CARD_W;
        self.current_w = COMPACT_W + (self.target_w - COMPACT_W) * t;
        self.current_h = COMPACT_H + (self.target_h - COMPACT_H) * t;

        // Auto-collapse when unhovered after inactivity (2.5 seconds)
        if !self.is_compact
            && !self.is_hovered
            && !self.is_editing
            && !self.is_cal_editing
            && self.last_hover_time.elapsed().as_secs_f32() > 2.5
        {
            self.collapse();
        }

        let mut slide_animating = false;
        if !self.is_sliding {
            for off in &mut self.slide_offsets {
                if *off != 0.0 {
                    *off += (0.0 - *off) * (20.0 * eff_dt).min(1.0);
                    if off.abs() < 0.5 {
                        *off = 0.0;
                    } else {
                        slide_animating = true;
                    }
                }
            }
        }

        let hover_anim = self.hover_ramp.update(eff_dt);
        if hover_anim {
            self.needs_redraw = true;
        }
        !self.tab_spring.is_at_rest()
            || !self.filter_spring.is_at_rest()
            || !self.size_spring.is_at_rest()
            || self.is_editing
            || self.is_cal_editing
            || slide_animating
            || self.is_sliding
            || self.hover_ramp.is_animating()
    }

    fn render_ui_overlay(&self, buf: &mut [u8]) {
        let content_w = CARD_W as u32;
        let content_h = CARD_H as u32;
        let tasks_add_bar_cy = self.get_tasks_add_bar_cy();
        let agenda_add_bar_cy = self.get_agenda_add_bar_cy();
        let tasks_offset_x = -self.tab_spring.value * CARD_W;
        let agenda_offset_x = (1.0 - self.tab_spring.value) * CARD_W;

        let is_light = self.effective_is_light();
        let col_shadow = if is_light {
            [0, 0, 0, 0]
        } else {
            [0, 0, 0, 105]
        };

        // Single solid pure black / pure white typography with delicate dark micro-shadow on white ink.
        let col_ink = if is_light {
            [0, 0, 0, 255]
        } else {
            [255, 255, 255, 255]
        };
        let (col_primary, col_secondary, col_dimmed, _col_accent, col_shadow) =
            (col_ink, col_ink, col_ink, col_ink, col_shadow);

        // ── Top Segmented Tabs: "Tasks {count}" & "Agenda" (cy = 32.5, x = 24..298) ──
        // Luminous Apple porcelain white active pills on BOTH light & dark glass
        let selected_ink = [0, 0, 0, 255];
        let tab_t = self.tab_spring.value.clamp(0.0, 1.0);

        let use_glass_tiles = self.panel_layout == crate::appearance::PanelLayout::Fragmented
            || self.sub_glass == crate::appearance::SubGlassMode::Glass;
        // Segmented Track (x = 24..298, cx = 161.0, half_w = 137.0)
        if !use_glass_tiles {
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                161.0,
                32.5,
                137.0,
                16.0,
                11.0,
                if is_light {
                    [0, 0, 0, 8]
                } else {
                    [255, 255, 255, 5]
                },
            );
        }

        // Sliding Active Tab Pill (crisp Apple porcelain white pill)
        let tab_pill_cx = 92.5 + tab_t * 137.0;
        let pill_fill = [255, 255, 255, 238];
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            tab_pill_cx,
            32.5,
            65.0,
            13.0,
            9.0,
            pill_fill,
        );

        // Top Right: Clean SF-style sliders icon button (matches Control Center)
        let is_settings_active = self.is_cal_editing;
        let settings_bg = if is_settings_active {
            if is_light {
                [0, 0, 0, 24]
            } else {
                [255, 255, 255, 22]
            }
        } else {
            [0, 0, 0, 0]
        };
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            330.0,
            32.5,
            13.0,
            13.0,
            8.0,
            settings_bg,
        );
        let settings_col = col_ink;
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            330.0,
            29.5,
            6.0,
            0.9,
            0.9,
            [settings_col[0], settings_col[1], settings_col[2], 190],
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            327.4,
            29.5,
            2.1,
            2.1,
            2.1,
            settings_col,
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            330.0,
            35.5,
            6.0,
            0.9,
            0.9,
            [settings_col[0], settings_col[1], settings_col[2], 190],
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            332.6,
            35.5,
            2.1,
            2.1,
            2.1,
            settings_col,
        );

        let tasks_count = self.todos.tasks.len();
        let tasks_label = format!("Tasks {}", tasks_count);
        let tab_col = |active: bool| {
            if active {
                selected_ink
            } else {
                col_primary
            }
        };
        let tab_sh = |active: bool| if active { [0, 0, 0, 0] } else { col_shadow };
        self.font.draw_text_centered(
            buf,
            content_w,
            content_h,
            &tasks_label,
            92.5,
            32.5,
            13.2,
            tab_col(tab_t < 0.5),
            tab_sh(tab_t < 0.5),
            FontWeight::SemiBold,
        );
        self.font.draw_text_centered(
            buf,
            content_w,
            content_h,
            "Agenda",
            229.5,
            32.5,
            13.2,
            tab_col(tab_t >= 0.5),
            tab_sh(tab_t >= 0.5),
            FontWeight::SemiBold,
        );

        if tasks_offset_x > -(content_w as f32) + 2.0 {
            let add_bar_cy = tasks_add_bar_cy;

            // 2. Centered Full-Width Filter Bar (cy = 79.5, x = 24..336, w = 312)
            let filter_t = self.filter_spring.value.clamp(0.0, 2.0);
            let filt_cx = 76.0 + filter_t * 104.0;

            // Subtle filter track
            if !use_glass_tiles {
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    180.0 + tasks_offset_x,
                    79.5,
                    156.0,
                    14.0,
                    10.0,
                    if is_light {
                        [0, 0, 0, 8]
                    } else {
                        [255, 255, 255, 5]
                    },
                );
            }

            // Sliding active filter pill (crisp Apple porcelain white pill)
            let filter_pill_fill = [255, 255, 255, 238];
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                filt_cx + tasks_offset_x,
                79.5,
                48.0,
                11.0,
                8.0,
                filter_pill_fill,
            );

            // Filter Bar Labels: "All" (cx = 76.0), "Active" (cx = 180.0), "Done" (cx = 284.0), cy = 79.5
            let filter_unselected = if self.pure_bw {
                col_dimmed
            } else if is_light {
                [35, 45, 60, 245]
            } else {
                [205, 215, 230, 230]
            };

            let f0_col = if self.active_filter == 0 {
                selected_ink
            } else {
                filter_unselected
            };
            let f1_col = if self.active_filter == 1 {
                selected_ink
            } else {
                filter_unselected
            };
            let f2_col = if self.active_filter == 2 {
                selected_ink
            } else {
                filter_unselected
            };

            self.font.draw_text_centered(
                buf,
                content_w,
                content_h,
                "All",
                76.0 + tasks_offset_x,
                79.5,
                13.0,
                f0_col,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );
            self.font.draw_text_centered(
                buf,
                content_w,
                content_h,
                "Active",
                180.0 + tasks_offset_x,
                79.5,
                13.0,
                f1_col,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );
            self.font.draw_text_centered(
                buf,
                content_w,
                content_h,
                "Done",
                284.0 + tasks_offset_x,
                79.5,
                13.0,
                f2_col,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );

            // 3. Task Rows (cy = 122.5 + row_idx * 44.0)
            let (task_page_info, visible_indices) = self.paged_indices();
            if visible_indices.is_empty() {
                let msg = match self.active_filter {
                    1 => "All tasks completed",
                    2 => "No completed tasks yet",
                    _ => "No tasks found",
                };
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    msg,
                    180.0 + tasks_offset_x,
                    200.0,
                    14.5,
                    col_dimmed,
                    col_shadow,
                    FontWeight::Medium,
                );
            }
            for (row_idx, &actual_idx) in visible_indices.iter().enumerate() {
                let cy = 122.5 + (row_idx as f32) * 44.0;
                let task = &self.todos.tasks[actual_idx];
                let slide_x = self.slide_offsets[row_idx];

                // Regional luminance adaptation: sample the actual text's bounding box width
                let text_w = (self
                    .font
                    .measure_text(&task.text, 15.5, FontWeight::Regular)
                    as u32)
                    .clamp(40, 240);
                let (_mean_lum, _spread, _) = if let Some(crop) = &self.wallpaper_crop {
                    sample_subcrop_stats(
                        crop,
                        self.width,
                        self.height,
                        68,
                        (cy - 13.0).max(0.0) as u32,
                        text_w,
                        26,
                    )
                } else {
                    (0.5, 0.0, self.is_wallpaper_light)
                };

                // Unified coherent typography across the entire card
                let row_is_light = is_light;

                // Pure single-ink typography without drop shadows.
                let text_shadow_col = [0, 0, 0, 0];

                let (row_primary, row_dimmed) = if self.pure_bw {
                    (col_primary, col_dimmed)
                } else if row_is_light {
                    ([12, 16, 24, 255], [12, 16, 24, 255])
                } else {
                    ([250, 252, 255, 255], [250, 252, 255, 255])
                };

                let (text_col, weight) = if task.done {
                    (row_dimmed, FontWeight::Medium)
                } else {
                    (row_primary, FontWeight::Medium)
                };

                // Slide-to-Delete: Pure optical translucent liquid glass
                if slide_x < -1.0 {
                    let reveal_t = (-slide_x / 80.0).clamp(0.0, 1.0);
                    let glass_red_fill = [235, 45, 65, (reveal_t * 52.0) as u8];
                    let glass_red_rim = [255, 90, 115, (reveal_t * 95.0) as u8];

                    UIFont::draw_rounded_rect_fill(
                        buf,
                        content_w,
                        content_h,
                        180.0 + tasks_offset_x,
                        cy,
                        156.0,
                        18.0,
                        9.0,
                        glass_red_fill,
                    );
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        180.0 + tasks_offset_x,
                        cy,
                        156.0,
                        18.0,
                        9.0,
                        1.2,
                        glass_red_rim,
                    );

                    let label = if slide_x < -75.0 {
                        "Release to delete"
                    } else {
                        "Slide to delete"
                    };
                    self.font.draw_text_centered(
                        buf,
                        content_w,
                        content_h,
                        label,
                        270.0 + tasks_offset_x,
                        cy,
                        13.0,
                        [255, 235, 240, 220],
                        [0, 0, 0, 0],
                        FontWeight::Medium,
                    );

                    // Top: Translucent sliding liquid glass row
                    let slide_rim = if row_is_light {
                        [160, 175, 200, 70]
                    } else {
                        [255, 255, 255, 75]
                    };
                    let slide_fill = if row_is_light {
                        [255, 255, 255, 20]
                    } else {
                        [255, 255, 255, 14]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        content_w,
                        content_h,
                        180.0 + slide_x + tasks_offset_x,
                        cy,
                        156.0,
                        18.0,
                        9.0,
                        slide_fill,
                    );
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        180.0 + slide_x + tasks_offset_x,
                        cy,
                        156.0,
                        18.0,
                        9.0,
                        1.0,
                        slide_rim,
                    );
                } else {
                    let row_ht = self.hover_ramp.get(row_idx as u64);

                    if row_ht > 0.01 {
                        let hover_fill = if use_glass_tiles {
                            [0, 0, 0, 0]
                        } else if row_is_light {
                            [0, 0, 0, (6.0 * row_ht).round() as u8]
                        } else {
                            [255, 255, 255, (6.0 * row_ht).round() as u8]
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            content_w,
                            content_h,
                            180.0 + slide_x + tasks_offset_x,
                            cy,
                            156.0,
                            18.0,
                            Tokens::RADIUS_INNER_TILE,
                            hover_fill,
                        );
                        if use_glass_tiles {
                            let hover_rim = if row_is_light {
                                [0, 0, 0, (48.0 * row_ht).round() as u8]
                            } else {
                                [255, 255, 255, (58.0 * row_ht).round() as u8]
                            };
                            UIFont::draw_rounded_rect_stroke(
                                buf,
                                content_w,
                                content_h,
                                180.0 + slide_x + tasks_offset_x,
                                cy,
                                156.0,
                                18.0,
                                Tokens::RADIUS_INNER_TILE,
                                1.0,
                                hover_rim,
                            );
                        }
                    }

                    // Delicate hairline divider inside unified grouped list container
                    if row_idx + 1 < visible_indices.len() {
                        let div_col = if row_is_light {
                            [0, 0, 0, 22]
                        } else {
                            [255, 255, 255, 24]
                        };
                        UIFont::draw_segment(
                            buf,
                            content_w,
                            content_h,
                            (68.0 + slide_x + tasks_offset_x, cy + 22.0),
                            (322.0 + slide_x + tasks_offset_x, cy + 22.0),
                            0.8,
                            div_col,
                        );
                    }
                }

                // Apple Reminders circular checkbox
                let chk_cx = 44.0 + slide_x + tasks_offset_x;
                if task.done {
                    let bg_box = [255, 255, 255, 238];
                    let fg_chk = [0, 0, 0, 255];
                    UIFont::draw_rounded_rect_fill(
                        buf, content_w, content_h, chk_cx, cy, 8.5, 8.5, 8.5, bg_box,
                    );
                    UIFont::draw_checkmark(
                        buf, content_w, content_h, chk_cx, cy, 1.05, 1.6, fg_chk,
                    );
                } else {
                    let stroke_box = if row_is_light {
                        [0, 0, 0, 175]
                    } else {
                        [255, 255, 255, 220]
                    };
                    UIFont::draw_rounded_rect_stroke(
                        buf, content_w, content_h, chk_cx, cy, 8.5, 8.5, 8.5, 1.35, stroke_box,
                    );
                }

                // Truncate task text dynamically based on measured width
                let max_text_w = 245.0f32;
                let mut display_text = task.text.clone();
                let text_x = 68.0 + slide_x + tasks_offset_x;
                if self.font.measure_text(&display_text, 14.5, weight) > max_text_w {
                    while !display_text.is_empty()
                        && self
                            .font
                            .measure_text(&format!("{display_text}…"), 14.5, weight)
                            > max_text_w
                    {
                        display_text.pop();
                    }
                    display_text.push('…');
                }

                let end_x = self.font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    &display_text,
                    text_x,
                    cy,
                    14.5,
                    text_col,
                    text_shadow_col,
                    weight,
                );

                if task.done {
                    // Strikethrough
                    QuicksandFont::draw_strikethrough(
                        buf,
                        content_w,
                        content_h,
                        57.0 + slide_x + tasks_offset_x,
                        end_x + 2.0,
                        cy,
                        1.5,
                        col_dimmed,
                    );
                }
            }

            // 4. Bottom Add Task Bar (hug-content dynamic cy)
            let (add_primary, add_dimmed, add_secondary) = if self.pure_bw {
                (col_primary, col_dimmed, col_secondary)
            } else if is_light {
                (
                    [12, 16, 24, 255],
                    [35, 45, 60, 245], // Ink at ~75% equivalent (> 5.5:1 contrast against light background)
                    [12, 16, 24, 255],
                )
            } else {
                (
                    [255, 255, 255, 255],
                    [215, 225, 245, 230],
                    [245, 248, 255, 255],
                )
            };

            let add_ht = self.hover_ramp.get(100);
            if self.is_editing {
                let edit_bg = if use_glass_tiles {
                    [0, 0, 0, 0]
                } else if is_light {
                    [0, 0, 0, 6]
                } else {
                    [255, 255, 255, 6]
                };
                let edit_stroke = if is_light {
                    [0, 0, 0, 56]
                } else {
                    [255, 255, 255, 86]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    180.0 + tasks_offset_x,
                    add_bar_cy,
                    156.0,
                    15.0,
                    Tokens::RADIUS_INNER_TILE,
                    edit_bg,
                );
                UIFont::draw_rounded_rect_stroke(
                    buf,
                    content_w,
                    content_h,
                    180.0 + tasks_offset_x,
                    add_bar_cy,
                    156.0,
                    15.0,
                    Tokens::RADIUS_INNER_TILE,
                    1.1,
                    edit_stroke,
                );
            } else if add_ht > 0.01 {
                let hover_bg = if use_glass_tiles {
                    [0, 0, 0, 0]
                } else if is_light {
                    [0, 0, 0, (6.0 * add_ht).round() as u8]
                } else {
                    [255, 255, 255, (6.0 * add_ht).round() as u8]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    180.0 + tasks_offset_x,
                    add_bar_cy,
                    156.0,
                    15.0,
                    Tokens::RADIUS_INNER_TILE,
                    hover_bg,
                );
                if use_glass_tiles {
                    let hover_rim = if is_light {
                        [0, 0, 0, (48.0 * add_ht).round() as u8]
                    } else {
                        [255, 255, 255, (58.0 * add_ht).round() as u8]
                    };
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        180.0 + tasks_offset_x,
                        add_bar_cy,
                        156.0,
                        15.0,
                        Tokens::RADIUS_INNER_TILE,
                        1.0,
                        hover_rim,
                    );
                }
            }

            if self.is_editing {
                let input_str = if self.input_buffer.is_empty() {
                    "Type new task..."
                } else {
                    &self.input_buffer
                };
                let input_col = if self.input_buffer.is_empty() {
                    add_dimmed
                } else {
                    add_primary
                };

                let end_x = self.font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    input_str,
                    42.0 + tasks_offset_x,
                    add_bar_cy,
                    14.5,
                    input_col,
                    col_shadow,
                    FontWeight::Medium,
                );

                // Blinking cursor
                let elapsed_ms = self.edit_start_time.elapsed().as_millis();
                if (elapsed_ms / 500).is_multiple_of(2) {
                    let cursor_x = if self.input_buffer.is_empty() {
                        42.0 + tasks_offset_x
                    } else {
                        end_x + 2.0
                    };
                    QuicksandFont::draw_cursor(
                        buf,
                        content_w,
                        content_h,
                        cursor_x,
                        add_bar_cy - 9.0,
                        18.0,
                        2.0,
                        add_primary,
                    );
                }

                // Key hint: "Enter"
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    "Enter",
                    295.0 + tasks_offset_x,
                    add_bar_cy,
                    13.0,
                    add_dimmed,
                    col_shadow,
                    FontWeight::SemiBold,
                );
            } else {
                self.font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    "Add task",
                    42.0 + tasks_offset_x,
                    add_bar_cy,
                    15.5,
                    add_secondary,
                    col_shadow,
                    FontWeight::Medium,
                );

                // Dedicated '+' action button pill (porcelain white ceramic matching active tabs)
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    316.0 + tasks_offset_x,
                    add_bar_cy,
                    11.0,
                    11.0,
                    11.0,
                    [255, 255, 255, 238],
                );
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    "+",
                    316.0 + tasks_offset_x,
                    add_bar_cy,
                    16.0,
                    [0, 0, 0, 255],
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
            }
            if task_page_info.show_controls() {
                let lbl = task_page_info.label();
                let lw = self.font.measure_text(&lbl, 11.0, FontWeight::Medium);
                self.font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    &lbl,
                    332.0 + tasks_offset_x - lw,
                    add_bar_cy - 25.0,
                    11.0,
                    col_dimmed,
                    col_shadow,
                    FontWeight::Medium,
                );
            }
        }

        if agenda_offset_x.abs() < (content_w as f32) - 2.0 {
            let add_bar_cy = agenda_add_bar_cy;

            // Agenda View (Events from ~/.local/state/calendar_events.json, cy = 122.5 + idx * 44.0)
            if self.events.is_empty() {
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    "No upcoming events",
                    180.0 + agenda_offset_x,
                    190.0,
                    14.5,
                    col_dimmed,
                    col_shadow,
                    FontWeight::Medium,
                );
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    "Click Secret below to connect Google Calendar",
                    180.0 + agenda_offset_x,
                    216.0,
                    11.5,
                    col_secondary,
                    col_shadow,
                    FontWeight::Medium,
                );
            } else {
                for (idx, item) in self.events.iter().enumerate().take(6) {
                    let cy = 122.5 + (idx as f32) * 44.0;

                    UIFont::draw_rounded_rect_fill(
                        buf,
                        content_w,
                        content_h,
                        180.0 + agenda_offset_x,
                        cy,
                        156.0,
                        18.0,
                        Tokens::RADIUS_INNER_TILE,
                        if use_glass_tiles {
                            [0, 0, 0, 0]
                        } else if is_light {
                            [0, 0, 0, 5]
                        } else {
                            [255, 255, 255, 5]
                        },
                    );

                    // Time (cx = 64.0)
                    let time_str = if !item.time.is_empty() {
                        item.time.as_str()
                    } else {
                        "ALL DAY"
                    };
                    self.font.draw_text_centered(
                        buf,
                        content_w,
                        content_h,
                        time_str,
                        64.0 + agenda_offset_x,
                        cy,
                        13.8,
                        col_secondary,
                        col_shadow,
                        FontWeight::SemiBold,
                    );

                    // Title (starts at x = 108.0)
                    let title = if item.title.chars().count() > 22 {
                        let truncated: String = item.title.chars().take(20).collect();
                        format!("{}...", truncated)
                    } else {
                        item.title.clone()
                    };
                    self.font.draw_text_centered_y(
                        buf,
                        content_w,
                        content_h,
                        &title,
                        108.0 + agenda_offset_x,
                        cy,
                        14.5,
                        col_primary,
                        col_shadow,
                        FontWeight::Medium,
                    );

                    // Tag (cx = 304.0)
                    let tag_str = if item.isToday { "TODAY" } else { "EVENT" };
                    self.font.draw_text_centered(
                        buf,
                        content_w,
                        content_h,
                        tag_str,
                        304.0 + agenda_offset_x,
                        cy,
                        13.0,
                        col_dimmed,
                        col_shadow,
                        FontWeight::SemiBold,
                    );
                }
            }

            // Bottom Agenda Bar (dynamic cy hug-content)
            if self.is_cal_editing {
                let input_str = if self.cal_input_buffer.is_empty() {
                    "Paste Google iCal secret link..."
                } else {
                    &self.cal_input_buffer
                };
                let input_col = if self.cal_input_buffer.is_empty() {
                    col_dimmed
                } else {
                    col_primary
                };

                let end_x = self.font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    input_str,
                    38.0 + agenda_offset_x,
                    add_bar_cy,
                    13.2,
                    input_col,
                    col_shadow,
                    FontWeight::Medium,
                );

                let elapsed_ms = self.cal_edit_start_time.elapsed().as_millis();
                if (elapsed_ms / 500).is_multiple_of(2) {
                    let cursor_x = if self.cal_input_buffer.is_empty() {
                        38.0 + agenda_offset_x
                    } else {
                        end_x + 2.0
                    };
                    QuicksandFont::draw_cursor(
                        buf,
                        content_w,
                        content_h,
                        cursor_x,
                        add_bar_cy - 9.0,
                        18.0,
                        2.0,
                        col_primary,
                    );
                }

                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    "Save · Enter",
                    315.0 + agenda_offset_x,
                    add_bar_cy,
                    13.0,
                    col_primary,
                    col_shadow,
                    FontWeight::Medium,
                );
            } else {
                let btn_bg = if use_glass_tiles {
                    [0, 0, 0, 0]
                } else if is_light {
                    [0, 0, 0, 5]
                } else {
                    [255, 255, 255, 5]
                };

                // 1. Sync button pill (cx = 64.0) with Lucide Sync icon
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    64.0 + agenda_offset_x,
                    add_bar_cy,
                    32.0,
                    12.0,
                    8.0,
                    btn_bg,
                );
                UIFont::draw_sync_icon(
                    buf,
                    content_w,
                    content_h,
                    46.0 + agenda_offset_x,
                    add_bar_cy,
                    col_primary,
                );
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    "Sync",
                    72.0 + agenda_offset_x,
                    add_bar_cy,
                    13.8,
                    col_primary,
                    col_shadow,
                    FontWeight::SemiBold,
                );

                // 2. Events status count (cx = 175.0)
                let cal_status = format!("{} Events", self.events.len());
                self.font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    &cal_status,
                    175.0 + agenda_offset_x,
                    add_bar_cy,
                    13.0,
                    col_secondary,
                    col_shadow,
                    FontWeight::SemiBold,
                );

                // 3. Settings button pill with Lucide Settings gear icon (cx = 308.0)
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    308.0 + agenda_offset_x,
                    add_bar_cy,
                    15.0,
                    12.0,
                    8.0,
                    btn_bg,
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    308.0 + agenda_offset_x,
                    add_bar_cy - 3.0,
                    6.0,
                    0.9,
                    0.9,
                    [col_primary[0], col_primary[1], col_primary[2], 190],
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    305.4 + agenda_offset_x,
                    add_bar_cy - 3.0,
                    2.1,
                    2.1,
                    2.1,
                    col_primary,
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    308.0 + agenda_offset_x,
                    add_bar_cy + 3.0,
                    6.0,
                    0.9,
                    0.9,
                    [col_primary[0], col_primary[1], col_primary[2], 190],
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    310.6 + agenda_offset_x,
                    add_bar_cy + 3.0,
                    2.1,
                    2.1,
                    2.1,
                    col_primary,
                );
            }
        }
    }

    fn content_state_key(&self, progress_packed: f32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.width.hash(&mut h);
        self.height.hash(&mut h);
        ((self.tab_spring.value * 120.0) as i32).hash(&mut h);
        ((self.filter_spring.value * 120.0) as i32).hash(&mut h);
        self.active_tab.hash(&mut h);
        self.active_filter.hash(&mut h);
        self.task_page.hash(&mut h);
        progress_packed.to_bits().hash(&mut h);
        self.todos.tasks.len().hash(&mut h);
        self.events.len().hash(&mut h);
        self.is_editing.hash(&mut h);
        self.is_cal_editing.hash(&mut h);
        self.input_buffer.hash(&mut h);
        self.cal_input_buffer.hash(&mut h);
        if self.is_editing || self.is_cal_editing {
            (self.edit_start_time.elapsed().as_millis() / 450).hash(&mut h);
        }
        for s in self.slide_offsets {
            (s.to_bits() / 4).hash(&mut h);
        }
        self.effective_is_light().hash(&mut h);
        (self.effective_style_mode() >= 1.5).hash(&mut h);
        self.pure_bw.hash(&mut h);
        self.accent_color.hash(&mut h);
        (self.dock_mode as u32).hash(&mut h);
        self.panel_layout.hash(&mut h);
        self.sub_glass.hash(&mut h);
        self.hover_ramp.hash_into(&mut h);
        h.finish()
    }

    fn overlay_state_key(&self, t: f32, progress_packed: f32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        ((t * 60.0) as i32).hash(&mut h);
        self.content_state_key(progress_packed).hash(&mut h);
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        if self.is_hidden_by_window && self.is_compact {
            if let Some(renderer) = &mut self.renderer {
                self.overlay_buffer.fill(0);
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = true;
                self.last_overlay_key = 0;
                let _ = renderer.render(&[]);
            }
            return false;
        }

        let (item_count, bitmask) = if self.active_tab == 0 {
            let (_, visible_indices) = self.paged_indices();
            let mut bm = 0u32;
            for (display_row, &actual_idx) in visible_indices.iter().enumerate() {
                if actual_idx < self.todos.tasks.len() && self.todos.tasks[actual_idx].done {
                    bm |= 1 << display_row;
                }
            }
            (visible_indices.len() as u32, bm)
        } else {
            (self.events.len().min(6) as u32, 0u32)
        };

        // Pack item_count in upper 16 bits, bitmask in lower 16 bits
        let progress_packed = (((item_count & 0xFFFF) << 16) | (bitmask & 0xFFFF)) as f32;

        let _card_h = self.get_card_height();
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let overlay_key = self.overlay_state_key(t, progress_packed);
        let needs_overlay_upload = self.overlay_dirty || overlay_key != self.last_overlay_key;

        // Generate dynamic Quicksand font overlay (reusing overlay_buffer without frame reallocations)
        if needs_overlay_upload {
            let required_len = (self.width * self.height * 4) as usize;
            if self.overlay_buffer.len() != required_len {
                self.overlay_buffer.resize(required_len, 0);
            } else {
                self.overlay_buffer.fill(0);
            }
        }
        let mut overlay_buf = if needs_overlay_upload {
            std::mem::take(&mut self.overlay_buffer)
        } else {
            Vec::new()
        };

        let card_right = self.card_right();
        let card_left_exp = self.card_left();
        let card_left_cur = card_right - self.current_w;
        let card_top_cur = self.card_top_current();
        let card_top_exp = self.card_top_expanded();

        // 1. Render expanded content into cached content_buffer only when content changes
        // (zero CPU text/icon/checkbox rasterization during spring open/close animations).
        if needs_overlay_upload && t > 0.05 {
            let content_w = CARD_W as usize;
            let content_h = CARD_H as usize;
            let req_content = content_w * content_h * 4;
            let ckey = self.content_state_key(progress_packed);
            if self.content_buffer.len() != req_content || ckey != self.last_content_key {
                if self.content_buffer.len() != req_content {
                    self.content_buffer.resize(req_content, 0);
                } else {
                    self.content_buffer.fill(0);
                }
                let mut content_buf = std::mem::take(&mut self.content_buffer);
                self.render_ui_overlay(&mut content_buf);
                self.content_buffer = content_buf;
                self.last_content_key = ckey;
            }
            let content_buf = &self.content_buffer;

            let alpha_factor = ((t - 0.1) / 0.9).clamp(0.0, 1.0);
            let slide_x = ((1.0 - t) * 20.0) as i32;
            let dst_x = (card_left_exp as i32 + slide_x).max(0) as usize;
            let stride_src = content_w * 4;
            let stride_dst = self.width as usize * 4;

            for row in 0..content_h {
                let target_y =
                    (row as i32 + card_top_exp as i32).clamp(0, (self.height as i32) - 1) as usize;
                let src_start = row * stride_src;
                let dst_start = target_y * stride_dst + dst_x * 4;
                if dst_start + stride_src <= overlay_buf.len()
                    && src_start + stride_src <= content_buf.len()
                {
                    for px_i in 0..content_w {
                        let si = src_start + px_i * 4;
                        let di = dst_start + px_i * 4;
                        let f = alpha_factor.clamp(0.0, 1.0);
                        let a = (content_buf[si + 3] as f32 * f).round() as u8;
                        if a > 0 {
                            overlay_buf[di] = (content_buf[si] as f32 * f).round() as u8;
                            overlay_buf[di + 1] = (content_buf[si + 1] as f32 * f).round() as u8;
                            overlay_buf[di + 2] = (content_buf[si + 2] as f32 * f).round() as u8;
                            overlay_buf[di + 3] = a;
                        }
                    }
                }
            }
        }

        // 2. Render compact left-edge pill overview if t < 0.35
        if needs_overlay_upload && t < 0.35 {
            let comp_alpha = ((0.35 - t) / 0.35).clamp(0.0, 1.0);
            let is_light = self.effective_is_light();
            let is_liquid = self.effective_style_mode() >= 1.5;
            let ink_col = if is_light {
                if self.pure_bw {
                    [0, 0, 0, (255.0 * comp_alpha) as u8]
                } else {
                    [10, 14, 22, (255.0 * comp_alpha) as u8]
                }
            } else {
                [255, 255, 255, (255.0 * comp_alpha) as u8]
            };
            let shadow_col =
                crate::dock::DockWidget::optical_shadow(is_light, is_liquid, comp_alpha);

            let pill_cx = card_right - COMPACT_W * 0.5;
            let pill_cy = self.card_top_current() + COMPACT_H * 0.5;
            UIFont::draw_check_icon(
                &mut overlay_buf,
                self.width,
                self.height,
                pill_cx - 38.0,
                pill_cy,
                ink_col,
            );
            self.font.draw_text_centered_y(
                &mut overlay_buf,
                self.width,
                self.height,
                "Tasks",
                pill_cx - 24.0,
                pill_cy,
                13.5,
                ink_col,
                shadow_col,
                FontWeight::SemiBold,
            );

            // Count pending tasks
            let pending = self.todos.tasks.iter().filter(|tk| !tk.done).count();
            let badge_str = format!("{}", pending);
            let badge_w = self
                .font
                .measure_text(&badge_str, 12.0, FontWeight::SemiBold);
            let badge_cx = pill_cx + 35.0;
            let badge_bg = if is_light {
                [0, 0, 0, (10.0 * comp_alpha) as u8]
            } else {
                [255, 255, 255, (10.0 * comp_alpha) as u8]
            };
            UIFont::draw_rounded_rect_fill(
                &mut overlay_buf,
                self.width,
                self.height,
                badge_cx,
                pill_cy,
                (badge_w + 10.0) * 0.5,
                9.5,
                6.0,
                badge_bg,
            );
            self.font.draw_text_centered(
                &mut overlay_buf,
                self.width,
                self.height,
                &badge_str,
                badge_cx,
                pill_cy,
                12.0,
                ink_col,
                shadow_col,
                FontWeight::SemiBold,
            );
        }
        if needs_overlay_upload {
            self.overlay_buffer = overlay_buf;
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };

        let eff_style = self.effective_style_mode();
        let visible_tasks = self.filtered_indices().len().min(6);
        let tasks_add_y = self.get_tasks_add_bar_cy();
        let agenda_add_y = self.get_agenda_add_bar_cy();
        if let Some(renderer) = &mut self.renderer {
            if needs_overlay_upload {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = overlay_key;
            }

            let (px, py) = if self.hover_effects && self.is_hovered {
                (self.cursor_pos[0], self.cursor_pos[1])
            } else {
                (-10.0, -10.0)
            };

            let x_norm = card_left_cur / (self.width as f32);
            let y_norm = card_top_cur / (self.height as f32);
            let w_norm = self.current_w / (self.width as f32);
            let h_norm = self.current_h / (self.height as f32);

            let cap = self.current_h * 0.5;
            let smooth_t = t * t * (3.0 - 2.0 * t);
            let todo_shape = Shape::RoundedRectangle {
                radius: cap + (Tokens::RADIUS_OUTER.min(cap) - cap) * smooth_t,
            };
            let motion_speed = (self.size_spring.velocity.abs() / 4.5).clamp(0.0, 1.0);

            let todo_card = GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(todo_shape)
                .bounds(x_norm, y_norm, w_norm, h_norm)
                .curvature(self.fillet_radius)
                .bevel(20.0 + motion_speed * 6.0)
                .refraction(22.0 + motion_speed * 10.0)
                .dispersion(0.15 + motion_speed * 0.08)
                .blur(self.blur_radius)
                .tint(
                    0.0,
                    progress_packed,
                    if self.panel_layout == crate::appearance::PanelLayout::Fragmented && t > 0.14 {
                        0.0
                    } else {
                        1.0
                    },
                    is_light_f32,
                )
                .roughness(-1.0)
                .specular(1.50 + motion_speed * 0.65)
                .fresnel(0.80 + motion_speed * 0.15)
                .rim_boost(1.35 + motion_speed * 0.40)
                .style_mode(eff_style)
                .element_type(27.0)
                .deformation(0.0)
                .pointer_pos(px, py);

            let is_frag = self.panel_layout == crate::appearance::PanelLayout::Fragmented;
            let is_sub_glass = self.sub_glass == crate::appearance::SubGlassMode::Glass;
            let mut surfaces: Vec<GlassSurface> = Vec::with_capacity(12);
            if !is_frag || t <= 0.14 {
                surfaces.push(todo_card);
            }
            if (is_frag || is_sub_glass) && t > 0.14 {
                let ta = ((t - 0.14) / 0.86).clamp(0.0, 1.0);
                let slide_x = ((1.0 - t) * 20.0) as i32 as f32;
                let left = card_left_exp + slide_x;
                let top = card_top_exp;
                let gp = crate::appearance::GlassParams {
                    surf_w: self.width as f32,
                    surf_h: self.height as f32,
                    blur_radius: self.blur_radius,
                    style_mode: eff_style,
                    is_light: is_light_f32,
                    alpha: ta,
                    pointer: (px, py),
                    element_type: 27.0,
                };
                let cx_px = if self.is_hovered {
                    self.cursor_pos[0] * self.width as f32
                } else {
                    -999.0
                };
                let cy_px = if self.is_hovered {
                    self.cursor_pos[1] * self.height as f32
                } else {
                    -999.0
                };
                let push_t = |v: &mut Vec<GlassSurface>,
                              x: f32,
                              y: f32,
                              w: f32,
                              h: f32,
                              r: f32,
                              hi: bool| {
                    let tx = left + x;
                    let ty = top + y;
                    let hov =
                        hi || (cx_px >= tx && cx_px <= tx + w && cy_px >= ty && cy_px <= ty + h);
                    if is_frag {
                        v.push(crate::appearance::floating_tile(tx, ty, w, h, r, gp, hov));
                    } else {
                        v.push(crate::appearance::nested_tile(tx, ty, w, h, r, gp, hov));
                    }
                };
                // Header: segmented tab track + settings icon button
                push_t(&mut surfaces, 24.0, 16.5, 274.0, 32.0, 11.0, false);
                push_t(
                    &mut surfaces,
                    317.0,
                    19.5,
                    26.0,
                    26.0,
                    8.0,
                    self.is_cal_editing,
                );
                if self.active_tab == 0 {
                    // Centered full-width Filter bar capsule
                    push_t(&mut surfaces, 24.0, 65.5, 312.0, 28.0, 10.0, false);
                    let visible = visible_tasks;
                    if visible > 0 {
                        let list_h = visible as f32 * 44.0;
                        push_t(&mut surfaces, 24.0, 100.5, 312.0, list_h, 14.0, false);
                    }
                    // Add task bar
                    let add_y = tasks_add_y;
                    push_t(
                        &mut surfaces,
                        24.0,
                        add_y - 16.0,
                        312.0,
                        32.0,
                        12.0,
                        self.is_editing,
                    );
                } else {
                    let ev_count = self.events.len().min(6);
                    if ev_count > 0 {
                        push_t(
                            &mut surfaces,
                            24.0,
                            100.5,
                            312.0,
                            ev_count as f32 * 44.0,
                            14.0,
                            false,
                        );
                    } else if is_frag {
                        push_t(&mut surfaces, 24.0, 145.0, 312.0, 90.0, 14.0, false);
                    }
                    let add_y = agenda_add_y;
                    push_t(
                        &mut surfaces,
                        24.0,
                        add_y - 16.0,
                        312.0,
                        32.0,
                        11.0,
                        self.is_cal_editing,
                    );
                }
            }
            let _ = renderer.render(&surfaces);
            true
        } else {
            false
        }
    }
}

fn buffer_lum_stats(buf: &[u8]) -> (f32, f32, bool) {
    let mut total_lum = 0.0f64;
    let mut total_sq = 0.0f64;
    let mut count = 0usize;
    let step = 16 * 4;
    for i in (0..buf.len()).step_by(step) {
        if i + 2 < buf.len() {
            let r = buf[i] as f64 / 255.0;
            let g = buf[i + 1] as f64 / 255.0;
            let b = buf[i + 2] as f64 / 255.0;
            let to_lin = |c: f64| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            let l = 0.2126 * to_lin(r) + 0.7152 * to_lin(g) + 0.0722 * to_lin(b);
            total_lum += l;
            total_sq += l * l;
            count += 1;
        }
    }
    if count > 0 {
        let mean = total_lum / count as f64;
        let var = (total_sq / count as f64 - mean * mean).max(0.0);
        let spread = var.sqrt();
        (mean as f32, spread as f32, mean > 0.32)
    } else {
        (0.0, 0.0, false)
    }
}

#[allow(clippy::too_many_arguments)]
fn sample_subcrop_stats(
    crop: &[u8],
    crop_w: u32,
    crop_h: u32,
    lx: u32,
    ly: u32,
    lw: u32,
    lh: u32,
) -> (f32, f32, bool) {
    let lx = lx + CARD_PAD as u32;
    let ly = ly + CARD_PAD as u32;
    let mut sub = Vec::with_capacity((lw * lh * 4) as usize);
    for row in 0..lh {
        let sy = (ly + row).min(crop_h.saturating_sub(1));
        let sx = lx.min(crop_w.saturating_sub(1));
        let actual_w = lw.min(crop_w.saturating_sub(sx));
        let src_idx = ((sy * crop_w + sx) * 4) as usize;
        let end_idx = src_idx + (actual_w * 4) as usize;
        if end_idx <= crop.len() {
            sub.extend_from_slice(&crop[src_idx..end_idx]);
        }
    }
    buffer_lum_stats(&sub)
}

#[allow(dead_code)]
fn sample_subcrop_is_light(
    crop: &[u8],
    crop_w: u32,
    crop_h: u32,
    lx: u32,
    ly: u32,
    lw: u32,
    lh: u32,
) -> bool {
    sample_subcrop_stats(crop, crop_w, crop_h, lx, ly, lw, lh).2
}

#[allow(dead_code)]
fn is_buffer_light(buf: &[u8]) -> bool {
    buffer_lum_stats(buf).2
}

#[allow(dead_code)]
fn get_theme_accent() -> [f32; 4] {
    let home = std::env::var("HOME").unwrap_or_default();
    let theme_path = format!("{}/.config/quickshell-todo-widget/theme.json", home);
    if let Ok(content) = std::fs::read_to_string(&theme_path) {
        for line in content.lines() {
            if line.contains("colPrimary") {
                if let Some(pos) = line.find('#') {
                    if line.len() >= pos + 7 {
                        let hex = &line[pos + 1..pos + 7];
                        if let (Ok(r), Ok(g), Ok(b)) = (
                            u8::from_str_radix(&hex[0..2], 16),
                            u8::from_str_radix(&hex[2..4], 16),
                            u8::from_str_radix(&hex[4..6], 16),
                        ) {
                            return [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0];
                        }
                    }
                }
            }
        }
    }
    [0.0, 0.0, 0.0, 0.0]
}
