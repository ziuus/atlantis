use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::renderer::GlassRenderer;
use glass_core::{GlassSurface, Material, SharedGpu, Spring, SpringParams, Tokens};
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
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const DOCK_WIN_W: u32 = 640;
pub const DOCK_WIN_H: u32 = 120;
pub const DOCK_EXPANDED_W: f32 = 520.0;
pub const DOCK_EXPANDED_H: f32 = 68.0;
pub const DOCK_COMPACT_W: f32 = 96.0;
pub const DOCK_COMPACT_H: f32 = 4.0;
pub const DOCK_EXPANDED_Y: f32 = 42.0;
pub const DOCK_COMPACT_Y: f32 = 113.0;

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

fn default_class() -> String {
    String::new()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DockItem {
    pub name: String,
    pub icon: String,
    pub command: String,
    #[serde(default = "default_class")]
    pub class: String,
    #[serde(skip)]
    pub is_running: bool,
    #[serde(skip)]
    pub is_focused: bool,
}

impl DockItem {
    pub fn defaults() -> Vec<Self> {
        vec![
            DockItem {
                name: "Terminal".to_string(),
                icon: "terminal".to_string(),
                command: "foot".to_string(),
                class: "foot".to_string(),
                is_running: false,
                is_focused: false,
            },
            DockItem {
                name: "Browser".to_string(),
                icon: "browser".to_string(),
                command: "brave".to_string(),
                class: "brave".to_string(),
                is_running: false,
                is_focused: false,
            },
            DockItem {
                name: "Editor".to_string(),
                icon: "editor".to_string(),
                command: "code".to_string(),
                class: "code".to_string(),
                is_running: false,
                is_focused: false,
            },
            DockItem {
                name: "Files".to_string(),
                icon: "folder".to_string(),
                command: "thunar".to_string(),
                class: "thunar".to_string(),
                is_running: false,
                is_focused: false,
            },
            DockItem {
                name: "Music".to_string(),
                icon: "music".to_string(),
                command: "spotify".to_string(),
                class: "spotify".to_string(),
                is_running: false,
                is_focused: false,
            },
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomDockMode {
    Floating,
    AttachedStraight,
    AttachedCurved,
}

impl BottomDockMode {
    pub fn deformation(&self) -> f32 {
        match self {
            BottomDockMode::Floating => 0.0,
            BottomDockMode::AttachedStraight => 1.0,
            BottomDockMode::AttachedCurved => 2.0,
        }
    }

    pub fn expanded_y(&self) -> f32 {
        match self {
            BottomDockMode::Floating => DOCK_EXPANDED_Y,
            BottomDockMode::AttachedStraight | BottomDockMode::AttachedCurved => {
                (DOCK_WIN_H as f32) - DOCK_EXPANDED_H
            }
        }
    }

    pub fn next(&self) -> Self {
        match self {
            BottomDockMode::AttachedCurved => BottomDockMode::AttachedStraight,
            BottomDockMode::AttachedStraight => BottomDockMode::Floating,
            BottomDockMode::Floating => BottomDockMode::AttachedCurved,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            BottomDockMode::Floating => "floating",
            BottomDockMode::AttachedStraight => "straight",
            BottomDockMode::AttachedCurved => "curved",
        }
    }

    pub fn from_str(s: &str) -> Self {
        let trimmed = s.trim().to_ascii_lowercase();
        if trimmed == "straight" || trimmed == "flush" || trimmed == "attached_straight" {
            BottomDockMode::AttachedStraight
        } else if trimmed == "curved"
            || trimmed == "notch"
            || trimmed == "fillet"
            || trimmed == "attached"
            || trimmed == "attached_curved"
        {
            BottomDockMode::AttachedCurved
        } else {
            BottomDockMode::Floating
        }
    }
}

pub struct DockWidget {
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
    pub overlay_dirty: bool,
    pub last_overlay_key: u64,
    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,

    pub style_mode: f32,
    pub theme_mode: u32,
    /// Customizable accent color (RGB). Default: Apple-blue [18, 108, 224].
    pub accent_color: [u8; 3],
    /// When true, primary text uses exact #000 / #FFF.
    pub pure_bw: bool,
    pub blur_radius: f32,
    pub anim_speed: f32,
    pub enabled: bool,

    pub is_compact: bool,
    pub hover_to_expand: bool,
    pub dock_mode: BottomDockMode,
    pub current_w: f32,
    pub current_h: f32,
    pub current_y: f32,
    pub compact_w: f32,
    pub compact_h: f32,
    pub size_spring: Spring,
    pub last_hover_time: Instant,
    pub needs_input_region_update: bool,

    pub items: Vec<DockItem>,
    pub item_scales: Vec<f32>,
    pub icon_style: crate::glass_icons::DockIconStyle,
    pub icon_cache: std::collections::HashMap<String, Option<Vec<u8>>>,
    pub glass_icon_cache: std::collections::HashMap<
        (String, crate::glass_icons::DockIconStyle, bool),
        crate::glass_icons::IconMip,
    >,
    pub last_client_poll: Instant,
    client_poll_rx: Option<std::sync::mpsc::Receiver<(Vec<String>, Option<String>)>>,
    gesture: crate::dock_input::Gesture,

    pub is_window_overlapping: bool,
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub hover_effects: bool,
    pub last_window_check: Instant,
    pub hot_edge_dwell_start: Option<Instant>,
    pub needs_redraw: bool,
}

impl DockWidget {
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
        if !self.is_compact {
            self.collapse();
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
            1 => false,                   // Forced Dark
            2 => true,                    // Forced Light
            _ => self.is_wallpaper_light, // Auto based on wallpaper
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
        let width = DOCK_WIN_W;
        let height = DOCK_WIN_H;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-dock"),
            None,
        );

        // Center horizontally at screen bottom
        layer_surface.set_anchor(Anchor::BOTTOM);
        layer_surface.set_size(width, height);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        let spring_params = SpringParams {
            stiffness: 360.0,
            damping: 30.0,
            mass: 1.0,
            initial_velocity: 0.0,
            epsilon: 0.001,
        };

        let mut widget = Self {
            layer_surface: Some(layer_surface),
            surface,
            window_wrapper,
            renderer: None,

            width,
            height,
            pos_x: (crate::compositor::monitor_size().0 - DOCK_WIN_W as i32) / 2,
            pos_y: crate::compositor::monitor_size().1 - DOCK_WIN_H as i32,

            cursor_pos: [-10.0, -10.0],
            is_hovered: false,

            font: QuicksandFont::new(),
            overlay_buffer: Vec::new(),
            overlay_dirty: true,
            last_overlay_key: 0,
            wallpaper_crop: None,
            is_wallpaper_light: false,

            style_mode: 2.0,
            theme_mode: 0,
            accent_color: [18, 108, 224],
            pure_bw: true,
            blur_radius: 0.0,
            anim_speed: 1.0,

            is_compact: false,
            hover_to_expand: true,
            dock_mode: BottomDockMode::Floating,
            current_w: DOCK_EXPANDED_W,
            current_h: DOCK_EXPANDED_H,
            current_y: DOCK_EXPANDED_Y,
            compact_w: DOCK_COMPACT_W,
            compact_h: DOCK_COMPACT_H,
            size_spring: Spring::with_params(1.0, spring_params),
            last_hover_time: Instant::now() - Duration::from_secs(60),
            needs_input_region_update: true,

            items: DockItem::defaults(),
            item_scales: vec![1.0; DockItem::defaults().len()],
            icon_style: crate::glass_icons::DockIconStyle::Color,
            icon_cache: std::collections::HashMap::new(),
            glass_icon_cache: std::collections::HashMap::new(),
            last_client_poll: Instant::now(),
            client_poll_rx: None,
            gesture: crate::dock_input::Gesture::default(),

            is_window_overlapping: false,
            app_backdrop_solid: true,
            power_save: false,
            hover_effects: true,
            last_window_check: Instant::now() - Duration::from_secs(60),
            hot_edge_dwell_start: None,
            needs_redraw: true,
            enabled: true,
        };

        widget.load_config();
        widget.check_window_overlap();
        widget.warm_icons();
        if widget.is_compact {
            widget.size_spring.snap_to_target();
            let t = widget.size_spring.value.clamp(0.0, 1.0);
            let target_y = widget.dock_mode.expanded_y();
            let exp_w = widget.active_expanded_w();
            widget.current_w = widget.compact_w + (exp_w - widget.compact_w) * t;
            widget.current_h = widget.compact_h + (DOCK_EXPANDED_H - widget.compact_h) * t;
            widget.current_y = DOCK_COMPACT_Y + (target_y - DOCK_COMPACT_Y) * t;
        } else {
            widget.current_w = widget.active_expanded_w();
        }
        widget
    }

    /// Snug capsule width scaled to the pinned icon count so 5 icons don't float in an empty bar.
    pub fn active_expanded_w(&self) -> f32 {
        (self.items.len() as f32 * 64.0 + 36.0).clamp(180.0, DOCK_EXPANDED_W)
    }

    pub fn set_icon_style(&mut self, style: crate::glass_icons::DockIconStyle) {
        if self.icon_style != style {
            self.icon_style = style;
            self.warm_icons();
            self.overlay_dirty = true;
            self.needs_redraw = true;
            self.save_config();
        }
    }

    fn warm_icons(&mut self) {
        if self.icon_style == crate::glass_icons::DockIconStyle::App {
            const DOCK_ICON_SZ: u32 = 128;
            for item in &self.items {
                if self.icon_cache.contains_key(&item.icon) {
                    continue;
                }
                let decoded = crate::icons::decode_first_icon_rgba(
                    &[&item.icon, &item.class, &item.command],
                    DOCK_ICON_SZ,
                );
                self.icon_cache.insert(item.icon.clone(), decoded);
            }
        } else {
            let style = self.icon_style;
            for item in &self.items {
                for is_light in [false, true] {
                    let key = (Self::glass_icon_key(item), style, is_light);
                    self.glass_icon_cache.entry(key).or_insert_with(|| {
                        crate::glass_icons::render_dock_icon_mip(
                            &item.icon,
                            &item.name,
                            &item.command,
                            style,
                            is_light,
                        )
                    });
                }
            }
        }
    }

    #[inline]
    fn glass_icon_key(item: &DockItem) -> String {
        format!("{}|{}|{}", item.icon, item.name, item.command)
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(60);
    }

    pub fn set_screen_geometry(&mut self, w: u32, h: u32) {
        self.pos_x = (w as i32 - self.width as i32) / 2;
        self.pos_y = (h as i32 - self.height as i32).max(0);
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn check_window_overlap(&mut self) {
        if self.last_window_check.elapsed() < Duration::from_millis(150) {
            return;
        }
        self.last_window_check = Instant::now();

        let (mon_w, mon_h) = crate::compositor::monitor_size();
        let check_w = self.active_expanded_w() as i32;
        let check_x = mon_w / 2 - check_w / 2;
        let dock_top_mon = self.pos_y + (self.dock_mode.expanded_y() as i32);
        let check_y = (dock_top_mon - 12).min(mon_h - 92);
        let check_h = mon_h - check_y;

        let overlapping =
            crate::island::IslandWidget::query_hyprland_overlap(check_x, check_y, check_w, check_h);
        if overlapping != self.is_window_overlapping {
            self.is_window_overlapping = overlapping;
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }

        if !overlapping {
            // Empty desktop: dock should always show in all its glory!
            self.hot_edge_dwell_start = None;
            if self.is_compact {
                self.expand();
                self.needs_redraw = true;
            }
        } else {
            // Windows are overlapping underneath the dock
            if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
                let (mon_w, mon_h) = crate::compositor::monitor_size();
                let dock_w = if self.is_compact {
                    self.compact_w as i32
                } else {
                    DOCK_EXPANDED_W as i32
                };
                let dock_left = (mon_w - dock_w) / 2;
                let dock_right = dock_left + dock_w;

                // Precision hot edge trigger: within 3px of screen bottom AND centered in dock zone
                let is_at_bottom_edge =
                    (dock_left - 10..=dock_right + 10).contains(&cx) && cy >= (mon_h - 3);
                let dock_active_top = self.pos_y + (self.dock_mode.expanded_y() as i32) - 8;
                let is_inside_dock_area =
                    (dock_left..=dock_right).contains(&cx) && cy >= dock_active_top;

                if self.is_hovered || (is_inside_dock_area && !self.is_compact) {
                    self.last_hover_time = Instant::now();
                    self.hot_edge_dwell_start = None;
                    return;
                }

                if is_at_bottom_edge {
                    let elapsed = self
                        .hot_edge_dwell_start
                        .get_or_insert_with(Instant::now)
                        .elapsed();
                    if elapsed >= Duration::from_millis(380) {
                        self.last_hover_time = Instant::now();
                        if self.is_compact && self.hover_to_expand {
                            self.expand();
                            self.needs_redraw = true;
                        }
                    }
                    return;
                } else {
                    self.hot_edge_dwell_start = None;
                }
            } else {
                self.hot_edge_dwell_start = None;
            }

            // Outside dock while an app window overlaps: auto-hide after 800ms grace period
            if !self.is_hovered
                && !self.is_compact
                && self.last_hover_time.elapsed() >= Duration::from_millis(800)
            {
                self.collapse();
                self.needs_redraw = true;
            }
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
                if let Some(d) = val.get("dock") {
                    if let Some(apps) = d
                        .get("apps")
                        .and_then(|a| serde_json::from_value::<Vec<DockItem>>(a.clone()).ok())
                    {
                        if !apps.is_empty() {
                            self.items = apps;
                        }
                    }
                    if let Some(h) = d.get("hover_to_expand").and_then(|v| v.as_bool()) {
                        self.hover_to_expand = h;
                    }
                    if let Some(st) = d.get("icon_style").and_then(|v| v.as_str()) {
                        self.icon_style = crate::glass_icons::DockIconStyle::from_str(st);
                    } else if d
                        .get("use_app_icons")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        self.icon_style = crate::glass_icons::DockIconStyle::App;
                    }
                    if let Some(s) = d.get("style_mode").and_then(|v| v.as_f64()) {
                        self.style_mode = s as f32;
                    }
                    if let Some(b) = d.get("blur_radius").and_then(|v| v.as_f64()) {
                        self.blur_radius = b as f32;
                    }
                    if let Some(spd) = d.get("animation_speed").and_then(|v| v.as_f64()) {
                        self.anim_speed = spd as f32;
                    }
                    if let Some(iw) = d.get("indicator_width").and_then(|v| v.as_f64()) {
                        self.compact_w = iw as f32;
                        if self.is_compact {
                            self.current_w = self.compact_w;
                        }
                    }
                    if let Some(ih) = d.get("indicator_height").and_then(|v| v.as_f64()) {
                        self.compact_h = ih as f32;
                        if self.is_compact {
                            self.current_h = self.compact_h;
                        }
                    }
                    if let Some(m) = d
                        .get("mode")
                        .or_else(|| d.get("dock_mode"))
                        .and_then(|v| v.as_str())
                    {
                        self.dock_mode = BottomDockMode::from_str(m);
                    }
                }
            }
        }
    }

    pub fn save_config(&self) {
        let home = std::env::var("HOME").unwrap_or_default();
        let conf_path =
            if std::path::Path::new(&format!("{}/.config/atlantis/config.json", home)).exists() {
                format!("{}/.config/atlantis/config.json", home)
            } else {
                format!("{}/.config/liquid-glass/config.json", home)
            };
        if let Ok(content) = std::fs::read_to_string(&conf_path) {
            if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(dock_obj) = val.get_mut("dock").and_then(|d| d.as_object_mut()) {
                    dock_obj.insert(
                        "mode".to_string(),
                        serde_json::Value::String(self.dock_mode.as_str().to_string()),
                    );
                    dock_obj.insert(
                        "icon_style".to_string(),
                        serde_json::Value::String(self.icon_style.as_str().to_string()),
                    );
                    if let Ok(formatted) = serde_json::to_string_pretty(&val) {
                        let _ = std::fs::write(&conf_path, formatted);
                    }
                }
            }
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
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

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for dock");

        if let Some(crop) = &self.wallpaper_crop {
            renderer.update_background(self.width, self.height, crop);
        }
        self.renderer = Some(renderer);
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        let fallback = WallpaperManager::is_buffer_light(&crop);
        let target_y = self.dock_mode.expanded_y();
        self.is_wallpaper_light = Self::region_is_light(
            Some(&crop),
            (self.width as usize, self.height as usize),
            (self.width as f32 * 0.5, target_y + DOCK_EXPANDED_H * 0.5),
            (
                (DOCK_EXPANDED_W * 0.45) as i32,
                (DOCK_EXPANDED_H * 0.42) as i32,
            ),
            fallback,
        );
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
    }

    /// Precomputed 256-entry sRGB -> linear luminance LUT (eliminates `powf(2.4)` in hot loops).
    fn srgb_lin_lut() -> &'static [f32; 256] {
        static LUT: OnceLock<[f32; 256]> = OnceLock::new();
        LUT.get_or_init(|| {
            let mut arr = [0.0f32; 256];
            for (i, slot) in arr.iter_mut().enumerate() {
                let c = i as f32 / 255.0;
                *slot = if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                };
            }
            arr
        })
    }

    /// Sample linear luminance statistics `(avg, p25, dark_frac)` over a rectangular region.
    /// `dark_frac` is the share of pixels with `L < 0.12` (where black ink becomes illegible).
    pub fn region_luminance_stats(
        crop_opt: Option<&[u8]>,
        dims: (usize, usize),
        center: (f32, f32),
        half: (i32, i32),
    ) -> Option<(f32, f32, f32)> {
        let (w, h) = dims;
        let (cx, cy) = center;
        let (half_w, half_h) = half;
        let crop = crop_opt?;
        if crop.len() != w * h * 4 || w == 0 || h == 0 {
            return None;
        }
        let lut = Self::srgb_lin_lut();
        let icx = cx as i32;
        let icy = cy as i32;
        let step = if half_w.max(half_h) > 22 {
            5usize
        } else {
            2usize
        };
        let mut samples = Vec::new();
        let mut total_lum = 0.0f64;
        let mut dark_count = 0usize;
        for dy in (-half_h..=half_h).step_by(step) {
            let y = icy + dy;
            if y < 0 || y >= h as i32 {
                continue;
            }
            for dx in (-half_w..=half_w).step_by(step) {
                let x = icx + dx;
                if x < 0 || x >= w as i32 {
                    continue;
                }
                let idx = (y as usize * w + x as usize) * 4;
                if idx + 2 < crop.len() {
                    let y_lin = 0.2126 * lut[crop[idx] as usize]
                        + 0.7152 * lut[crop[idx + 1] as usize]
                        + 0.0722 * lut[crop[idx + 2] as usize];
                    samples.push(y_lin);
                    total_lum += y_lin as f64;
                    if y_lin < 0.12 {
                        dark_count += 1;
                    }
                }
            }
        }
        if samples.is_empty() {
            return None;
        }
        let n = samples.len();
        let p25_idx = n / 4;
        samples.select_nth_unstable_by(p25_idx, |a, b| a.total_cmp(b));
        let p25 = samples[p25_idx];
        let avg = (total_lum / n as f64) as f32;
        let dark_frac = dark_count as f32 / n as f32;
        Some((avg, p25, dark_frac))
    }

    /// Percentile-aware ink intelligence: pick dark `#000000` ink ONLY when the region
    /// is consistently bright (`avg > 0.45`, `p25 > 0.28`, and `< 10%` dark trap pixels).
    /// On mixed-tone vibrant photos (e.g. bright snow + dark maple branches) it selects
    /// white `#FFFFFF` ink so smart-glass highlight roll-off protects the whole panel.
    pub fn text_is_light(
        crop_opt: Option<&[u8]>,
        dims: (usize, usize),
        center: (f32, f32),
        half: (i32, i32),
        fallback_is_light: bool,
    ) -> bool {
        Self::region_luminance_stats(crop_opt, dims, center, half)
            .map(|(avg, p25, dark_frac)| avg > 0.45 && p25 > 0.28 && dark_frac < 0.10)
            .unwrap_or(fallback_is_light)
    }

    /// Sample wallpaper luminance over a configurable rectangular region around `center`.
    pub fn region_is_light(
        crop_opt: Option<&[u8]>,
        dims: (usize, usize),
        center: (f32, f32),
        half: (i32, i32),
        fallback_is_light: bool,
    ) -> bool {
        Self::text_is_light(crop_opt, dims, center, half, fallback_is_light)
    }

    /// Sample wallpaper luminance locally around a given surface coordinate (e.g. icon center).
    /// Prevents icons over bright orange stripes from failing WCAG contrast when the average
    /// wallpaper brightness across the wide dock is dark.
    #[allow(dead_code)]
    pub fn local_is_light(
        crop_opt: Option<&[u8]>,
        w: usize,
        h: usize,
        cx: f32,
        cy: f32,
        fallback_is_light: bool,
    ) -> bool {
        Self::region_is_light(crop_opt, (w, h), (cx, cy), (18, 18), fallback_is_light)
    }

    /// Pure single-ink typography without colliding light/dark duplicate shadows.
    pub fn optical_shadow(is_light: bool, is_liquid: bool, alpha: f32) -> [u8; 4] {
        // Pure Liquid Glass legibility: never draw ugly white halos behind dark ink.
        // Behind white ink on clear glass, add a delicate dark optical shadow only.
        if is_light || !is_liquid {
            [0, 0, 0, 0]
        } else {
            [0, 0, 0, (112.0 * alpha.clamp(0.0, 1.0)).round() as u8]
        }
    }

    pub fn expand(&mut self) {
        if self.is_compact {
            self.is_compact = false;
            self.size_spring.set_target(1.0);
            self.last_hover_time = Instant::now();
            self.needs_input_region_update = true;
            self.poll_hyprland_clients();
        }
    }

    pub fn collapse(&mut self) {
        if !self.is_compact {
            self.is_compact = true;
            self.size_spring.set_target(0.0);
            self.needs_input_region_update = true;
            self.gesture.cancel();
        }
    }

    pub fn toggle_expand(&mut self) {
        if self.is_compact {
            self.expand();
        } else {
            self.collapse();
        }
    }

    pub fn is_inside(&self, px: f32, py: f32) -> bool {
        let cx = (self.width as f32) * 0.5;
        if self.is_compact {
            let half_w = self.compact_w * 0.5;
            px >= (cx - half_w)
                && px <= (cx + half_w)
                && py >= DOCK_COMPACT_Y
                && py <= (self.height as f32)
        } else {
            let half_w = self.active_expanded_w() * 0.5;
            let top = self.dock_mode.expanded_y().max(0.0);
            let bottom = self.height as f32;
            px >= (cx - half_w) && px <= (cx + half_w) && py >= top && py <= bottom
        }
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
        let cx = self.width as i32 / 2;
        if self.is_window_overlapping && self.is_compact && !self.is_hovered {
            // Invisible 2px hair strip at bottom edge so apps are 100% clickable
            let pill_y = self.height as i32 - 2;
            region.add(cx - 200, pill_y, 400, 2);
            self.surface.set_input_region(Some(&region));
            region.destroy();
            self.surface.commit();
            return;
        }
        if self.is_compact {
            let pill_w = self.compact_w as i32;
            let pill_h = (self.height as i32 - DOCK_COMPACT_Y as i32).max(10);
            let pill_x = cx - pill_w / 2;
            let pill_y = DOCK_COMPACT_Y as i32;
            region.add(pill_x, pill_y, pill_w, pill_h);
        } else {
            let card_w = self.active_expanded_w() as i32;
            let exp_y = self.dock_mode.expanded_y() as i32;
            let card_h = (self.height as i32 - exp_y).max(10);
            let card_x = cx - card_w / 2;
            let card_y = exp_y;
            region.add(card_x, card_y, card_w, card_h);
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn poll_hyprland_clients(&mut self) {
        if let Some(rx) = &self.client_poll_rx {
            if let Ok((active_classes, focused_class)) = rx.try_recv() {
                self.client_poll_rx = None;
                if !active_classes.is_empty() || focused_class.is_some() {
                    let mut changed = false;
                    for item in &mut self.items {
                        let pat = item.class.to_lowercase();
                        let next_running =
                            !pat.is_empty() && active_classes.iter().any(|c| c.contains(&pat));
                        let next_focused = !pat.is_empty()
                            && focused_class
                                .as_ref()
                                .map(|f| f.contains(&pat))
                                .unwrap_or(false);
                        if item.is_running != next_running || item.is_focused != next_focused {
                            item.is_running = next_running;
                            item.is_focused = next_focused;
                            changed = true;
                        }
                    }
                    if changed {
                        self.overlay_dirty = true;
                        self.needs_redraw = true;
                    }
                }
            }
        }

        let interval = if self.is_hovered {
            Duration::from_millis(4000)
        } else {
            Duration::from_secs(30)
        };
        if self.client_poll_rx.is_some() || self.last_client_poll.elapsed() < interval {
            return;
        }
        self.last_client_poll = Instant::now();

        let (tx, rx) = std::sync::mpsc::channel();
        self.client_poll_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::compositor::running_app_classes());
        });
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        match event.kind {
            PointerEventKind::Enter { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                self.cursor_pos = [px / (self.width as f32), py / (self.height as f32)];
                self.needs_redraw = true;
                self.needs_input_region_update = true;
                let inside = self.is_inside(px, py);
                self.is_hovered = inside;
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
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
                self.cursor_pos = [-10.0, -10.0];
                self.last_hover_time = Instant::now();
                self.gesture.cancel();
                self.needs_redraw = true;
                self.needs_input_region_update = true;
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
                true
            }
            PointerEventKind::Motion { .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                let nx = px / (self.width as f32);
                let ny = py / (self.height as f32);
                self.cursor_pos = [nx, ny];
                self.last_hover_time = Instant::now();

                let prev_hovered = self.is_hovered;
                let inside = self.is_inside(px, py);
                self.is_hovered = inside;
                let mut changed = prev_hovered != inside;
                if inside && self.is_compact && self.hover_to_expand {
                    self.expand();
                    changed = true;
                }
                changed || self.hover_effects
            }
            PointerEventKind::Press { button, .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                let inside = self.is_inside(px, py);
                if !inside {
                    return false;
                }
                if self.is_compact && button == crate::dock_input::PRIMARY {
                    self.expand();
                    return true;
                }
                self.last_hover_time = Instant::now();
                let item = if self.is_compact {
                    None
                } else {
                    crate::dock_input::Slots::new(
                        (self.width as f32) * 0.5,
                        self.active_expanded_w(),
                        self.dock_mode.expanded_y(),
                        DOCK_EXPANDED_H + 16.0,
                        self.items.len(),
                    )
                    .and_then(|s| s.hit(px, py))
                };
                self.gesture.press(button, inside, item);
                true
            }
            PointerEventKind::Release { button, .. } => {
                let px = event.position.0 as f32;
                let py = event.position.1 as f32;
                let inside = self.is_inside(px, py);
                let item = if self.is_compact {
                    None
                } else {
                    crate::dock_input::Slots::new(
                        (self.width as f32) * 0.5,
                        self.active_expanded_w(),
                        self.dock_mode.expanded_y(),
                        DOCK_EXPANDED_H + 20.0,
                        self.items.len(),
                    )
                    .and_then(|s| s.hit(px, py))
                };
                match self.gesture.release(button, inside, item) {
                    Some(crate::dock_input::Action::CycleMode) => {
                        self.dock_mode = self.dock_mode.next();
                        self.needs_input_region_update = true;
                        self.overlay_dirty = true;
                        self.needs_redraw = true;
                        self.save_config();
                    }
                    Some(crate::dock_input::Action::Launch(idx)) if idx < self.items.len() => {
                        let cmd = self.items[idx].command.clone();
                        let _ = Command::new("sh").args(["-c", &cmd]).spawn();
                        self.collapse();
                    }
                    _ => {}
                }
                true
            }
            PointerEventKind::Axis { vertical, .. } => {
                let d = if vertical.discrete != 0 {
                    vertical.discrete as f64
                } else {
                    vertical.absolute
                };
                if d < -0.1 && self.is_compact {
                    self.expand();
                    return true;
                } else if d > 0.1 && !self.is_compact {
                    self.collapse();
                    return true;
                }
                false
            }
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.size_spring.is_at_rest();
            self.size_spring.snap_to_target();
            if self.is_window_overlapping
                && !self.is_compact
                && !self.is_hovered
                && self.last_hover_time.elapsed().as_secs_f32() > 2.5
            {
                self.collapse();
                self.size_spring.snap_to_target();
            }
            let t = self.size_spring.value.clamp(0.0, 1.0);
            let target_y = self.dock_mode.expanded_y();
            let exp_w = self.active_expanded_w();
            self.current_w = self.compact_w + (exp_w - self.compact_w) * t;
            self.current_h = self.compact_h + (DOCK_EXPANDED_H - self.compact_h) * t;
            self.current_y = DOCK_COMPACT_Y + (target_y - DOCK_COMPACT_Y) * t;
            if changed || !self.size_spring.is_at_rest() {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let eff_dt = (dt * self.anim_speed).clamp(0.001, 0.05);
        let steps = (eff_dt * 240.0).ceil().clamp(1.0, 12.0) as usize;
        let sub_dt = eff_dt / steps as f32;
        for _ in 0..steps {
            self.size_spring.update(sub_dt);
        }
        if (self.size_spring.value - self.size_spring.target).abs() < 0.002
            && self.size_spring.velocity.abs() < 0.01
        {
            self.size_spring.snap_to_target();
        }

        let t = self.size_spring.value.clamp(0.0, 1.0);
        let target_y = self.dock_mode.expanded_y();
        let exp_w = self.active_expanded_w();
        self.current_w = self.compact_w + (exp_w - self.compact_w) * t;
        self.current_h = self.compact_h + (DOCK_EXPANDED_H - self.compact_h) * t;
        self.current_y = DOCK_COMPACT_Y + (target_y - DOCK_COMPACT_Y) * t;

        // Smooth per-icon zoom animation toward parabolic hover targets
        if self.item_scales.len() != self.items.len() {
            self.item_scales.resize(self.items.len(), 1.0);
        }
        let mut icons_animating = false;
        let item_count = self.items.len();
        if item_count > 0 {
            let cx = (self.width as f32) * 0.5;
            let dock_left = cx - self.current_w * 0.5;
            let total_avail = self.current_w - 32.0;
            let slot_w = total_avail / (item_count as f32);
            let start_x = dock_left + 16.0 + slot_w * 0.5;
            let cur_lx = self.cursor_pos[0] * (self.width as f32);
            let cur_ly = self.cursor_pos[1] * (self.height as f32);
            let hover_band = !self.is_compact
                && self.is_hovered
                && (cur_ly >= self.current_y - 4.0 && cur_ly <= self.current_y + self.current_h);
            let alpha = 1.0 - (-eff_dt * 18.0).exp();
            let sigma = 42.0f32;
            for (idx, cur) in self.item_scales.iter_mut().enumerate().take(item_count) {
                let target_scale = if hover_band {
                    let base_cx = start_x + (idx as f32) * slot_w;
                    let dist = (base_cx - cur_lx).abs();
                    let bell = (-(dist * dist) / (2.0 * sigma * sigma)).exp();
                    1.0 + 0.28 * bell
                } else {
                    1.0
                };
                *cur += (target_scale - *cur) * alpha;
                if (target_scale - *cur).abs() <= 0.002 {
                    *cur = target_scale;
                } else {
                    icons_animating = true;
                }
            }
        }

        // Auto-collapse after inactivity (2.5s unhovered) ONLY when an app window is overlapping!
        // On an empty desktop, the dock stays permanently open and showing!
        if self.is_window_overlapping
            && !self.is_compact
            && !self.is_hovered
            && self.last_hover_time.elapsed().as_secs_f32() > 2.5
        {
            self.collapse();
        }

        !self.size_spring.is_at_rest() || icons_animating
    }

    fn render_ui_overlay(&mut self) {
        let buf_len = (self.width * self.height * 4) as usize;
        if self.overlay_buffer.len() != buf_len {
            self.overlay_buffer.resize(buf_len, 0);
        }
        self.overlay_buffer.fill(0);

        let t = self.size_spring.value.clamp(0.0, 1.0);

        // When compact (t < 0.15), the GPU glass surface itself is the single sleek glowing bar.
        // No inner rectangle is rendered to avoid double-box / scrollbar artifacts!
        if t < 0.15 {
            return;
        }

        let is_light = self.effective_is_light();
        let col_ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);

        let cx = (self.width as f32) * 0.5;
        let eff_style = self.effective_style_mode();
        let buf = &mut self.overlay_buffer;

        let dock_left = cx - self.current_w * 0.5;
        let dock_top = self.current_y;
        let dock_w = self.current_w;
        let dock_h = self.current_h;
        let dock_cy = dock_top + dock_h * 0.5;

        let item_count = self.items.len();
        if item_count == 0 {
            return;
        }

        let total_avail = dock_w - 32.0;
        let slot_w = total_avail / (item_count as f32);
        let start_x = dock_left + 16.0 + slot_w * 0.5;

        let cur_lx = self.cursor_pos[0] * (self.width as f32);
        let cur_ly = self.cursor_pos[1] * (self.height as f32);

        let mut hovered_item_idx: Option<usize> = None;
        let mut hovered_item_scale = 1.0f32;
        let mut hovered_item_pos = [0.0f32, 0.0f32];

        for (idx, item) in self.items.iter().enumerate() {
            let base_cx = start_x + (idx as f32) * slot_w;
            let base_cy = dock_cy - 2.0;

            // Animated parabolic magnification + neighbor push
            let scale = self.item_scales.get(idx).copied().unwrap_or(1.0);
            let zoom_t = ((scale - 1.0) / 0.28).clamp(0.0, 1.0);
            let lift = -7.0 * zoom_t;
            let mut push_x = 0.0f32;

            if self.is_hovered && (cur_ly >= dock_top - 4.0 && cur_ly <= dock_top + dock_h) {
                let delta = base_cx - cur_lx;
                let dist = delta.abs();
                if dist > 4.0 {
                    push_x = delta.signum() * zoom_t * (1.0 - zoom_t) * 14.0;
                }
                if dist < slot_w * 0.48 && scale > 1.06 {
                    hovered_item_idx = Some(idx);
                    hovered_item_scale = scale;
                    hovered_item_pos = [base_cx + push_x, base_cy + lift];
                }
            }

            let item_cx = if (scale - 1.0).abs() < 0.01 {
                (base_cx + push_x).round()
            } else {
                base_cx + push_x
            };
            let item_cy = if (scale - 1.0).abs() < 0.01 {
                (base_cy + lift).round()
            } else {
                base_cy + lift
            };

            // Use unified dock contrast so all dock icons switch cleanly together
            let _ = eff_style;
            let item_is_light = is_light;

            // Default: sculpted Liquid Glass squircle icons (no third-party app icons unless opted in).
            let hover = ((scale - 1.0) / 0.25).clamp(0.0, 1.0);
            let emphasis = hover.max(if item.is_focused { 0.35 } else { 0.0 });
            let press_alpha = if self.gesture.pressed_item() == Some(idx) {
                0.78
            } else {
                1.0
            };

            if self.icon_style == crate::glass_icons::DockIconStyle::App {
                if let Some(Some(rgba)) = self.icon_cache.get(&item.icon) {
                    let draw_sz = 40.0 * scale;
                    if emphasis > 0.0 {
                        let fill = if item_is_light {
                            [0, 0, 0, (18.0 * emphasis) as u8]
                        } else {
                            [255, 255, 255, (28.0 * emphasis) as u8]
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            item_cx,
                            item_cy,
                            23.0 * scale,
                            23.0 * scale,
                            12.0 * scale,
                            fill,
                        );
                    }
                    crate::icons::blit_rgba_rounded_scaled(
                        buf,
                        (self.width, self.height),
                        rgba,
                        (128, 128),
                        (item_cx, item_cy),
                        draw_sz,
                        draw_sz * 0.22,
                        press_alpha,
                    );
                } else {
                    let icon_col = if item_is_light {
                        [14, 18, 26, 255]
                    } else {
                        [255, 255, 255, 255]
                    };
                    UIFont::draw_dock_icon_scaled(
                        buf,
                        self.width,
                        self.height,
                        item_cx,
                        item_cy,
                        scale * 1.15,
                        icon_col,
                        item.icon.as_str(),
                    );
                }
            } else {
                let style = self.icon_style;
                let gkey = (Self::glass_icon_key(item), style, item_is_light);
                let icon_mip = self.glass_icon_cache.entry(gkey).or_insert_with(|| {
                    crate::glass_icons::render_dock_icon_mip(
                        &item.icon,
                        &item.name,
                        &item.command,
                        style,
                        item_is_light,
                    )
                });
                let draw_sz = 46.0 * scale;
                // Subtle soft hover backing on monochrome glass icons only when hovered/focused
                if emphasis > 0.04 && style == crate::glass_icons::DockIconStyle::Glass {
                    let aura = if item_is_light {
                        [0, 0, 0, (12.0 * emphasis) as u8]
                    } else {
                        [255, 255, 255, (18.0 * emphasis) as u8]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        item_cx,
                        item_cy,
                        23.5 * scale,
                        23.5 * scale,
                        11.5 * scale,
                        aura,
                    );
                }
                crate::glass_icons::blit_icon_mip(
                    buf,
                    (self.width, self.height),
                    icon_mip,
                    (item_cx, item_cy),
                    draw_sz,
                    press_alpha,
                );
            }

            // Running status dot / pill
            let dot_y = dock_top + dock_h - 7.0;
            if item.is_focused {
                // Focused app: luminous pill matching ink polarity in pure B/W mode (never black on dark).
                let focus_col = if self.pure_bw || self.accent_color == [0, 0, 0] {
                    if item_is_light {
                        [0, 0, 0, 255]
                    } else {
                        [255, 255, 255, 255]
                    }
                } else {
                    [
                        self.accent_color[0],
                        self.accent_color[1],
                        self.accent_color[2],
                        255,
                    ]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    item_cx,
                    dot_y,
                    5.5,
                    2.0,
                    1.5,
                    focus_col,
                );
            } else if item.is_running {
                // Running app: high-contrast sleek dot
                let run_col = if item_is_light {
                    if self.pure_bw {
                        [0, 0, 0, 255]
                    } else {
                        [16, 22, 32, 255]
                    }
                } else if self.pure_bw {
                    [255, 255, 255, 255]
                } else {
                    [255, 255, 255, 240]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    item_cx,
                    dot_y,
                    1.8,
                    1.8,
                    1.8,
                    run_col,
                );
            }
        }

        // Draw Floating Tooltip Badge for the primary hovered item
        if let Some(idx) = hovered_item_idx {
            if idx < self.items.len() && hovered_item_scale > 1.08 {
                let name = &self.items[idx].name;
                let tip_cx = hovered_item_pos[0];
                let tip_cy = dock_top - 18.0;
                let text_w = self.font.measure_text(name, 11.0, FontWeight::SemiBold) + 20.0;

                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    tip_cx,
                    tip_cy,
                    text_w * 0.5,
                    10.5,
                    8.0,
                    if is_light {
                        [248, 250, 255, 232]
                    } else {
                        [14, 18, 26, 224]
                    },
                );

                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    name,
                    tip_cx,
                    tip_cy,
                    11.0,
                    col_ink,
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
            }
        }
    }

    fn overlay_state_key(&self, t: f32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.width.hash(&mut h);
        self.height.hash(&mut h);
        ((t * 45.0) as i32).hash(&mut h);
        self.effective_is_light().hash(&mut h);
        (self.icon_style as u8).hash(&mut h);
        (self.dock_mode as u32).hash(&mut h);
        self.items.len().hash(&mut h);
        let cur_lx = self.cursor_pos[0] * (self.width as f32);
        let cur_ly = self.cursor_pos[1] * (self.height as f32);
        let mut hover_idx: Option<usize> = None;
        if t >= 0.15 && self.is_hovered && !self.items.is_empty() {
            let cx = (self.width as f32) * 0.5;
            let dock_left = cx - self.current_w * 0.5;
            let total_avail = self.current_w - 32.0;
            let slot_w = total_avail / (self.items.len() as f32);
            let start_x = dock_left + 16.0 + slot_w * 0.5;
            let cy = self.current_y + self.current_h * 0.5;
            if (cur_ly - cy).abs() <= self.current_h * 0.5 + 10.0 {
                for idx in 0..self.items.len() {
                    let icx = start_x + (idx as f32) * slot_w;
                    if (cur_lx - icx).abs() <= slot_w * 0.48 {
                        hover_idx = Some(idx);
                        break;
                    }
                }
            }
        }
        hover_idx.hash(&mut h);
        for s in &self.item_scales {
            ((s * 45.0) as i32).hash(&mut h);
        }
        for item in &self.items {
            item.name.hash(&mut h);
            item.is_focused.hash(&mut h);
            item.is_running.hash(&mut h);
        }
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        if !self.enabled {
            if self.last_overlay_key != u64::MAX {
                if let Some(renderer) = &mut self.renderer {
                    self.overlay_buffer.fill(0);
                    renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                    self.overlay_dirty = true;
                    self.last_overlay_key = u64::MAX;
                    let _ = renderer.render(&[]);
                }
            }
            return false;
        }
        if self.is_window_overlapping
            && self.is_compact
            && !self.is_hovered
            && self.size_spring.is_at_rest()
        {
            if self.last_overlay_key != u64::MAX {
                if let Some(renderer) = &mut self.renderer {
                    self.overlay_buffer.fill(0);
                    renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                    self.overlay_dirty = true;
                    self.last_overlay_key = u64::MAX;
                    let _ = renderer.render(&[]);
                }
            }
            return false;
        }

        self.poll_hyprland_clients();
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let overlay_key = self.overlay_state_key(t);
        let needs_overlay_upload = self.overlay_dirty || overlay_key != self.last_overlay_key;
        if needs_overlay_upload {
            self.render_ui_overlay();
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };

        let eff_style = self.effective_style_mode();
        if let Some(renderer) = &mut self.renderer {
            if needs_overlay_upload {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = overlay_key;
            }

            let cx = (self.width as f32) * 0.5;
            let card_left = cx - self.current_w * 0.5;
            let x_norm = card_left / (self.width as f32);
            let y_norm = self.current_y / (self.height as f32);
            let w_norm = self.current_w / (self.width as f32);
            let h_norm = self.current_h / (self.height as f32);

            // Continuous quintic ease-out for Apple-style fluid capsule-to-panel morph.
            let expansion = t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
            let cap = self.current_h * 0.5;
            let shape = Shape::RoundedRectangle {
                radius: cap + (Tokens::RADIUS_OUTER.min(cap) - cap) * expansion,
            };

            let motion_speed = (self.size_spring.velocity.abs() / 4.5).clamp(0.0, 1.0);
            let dock_card = GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(shape)
                .bounds(x_norm, y_norm, w_norm, h_norm)
                .curvature(2.0 + 22.0 * expansion)
                .bevel(1.5 + 12.5 * expansion + motion_speed * 6.0)
                .refraction(3.0 + 11.0 * expansion + motion_speed * 14.0)
                .dispersion(0.12 + motion_speed * 0.08)
                .blur(self.blur_radius)
                .specular(1.10 + motion_speed * 0.85)
                .fresnel(0.60 + motion_speed * 0.25)
                .rim_boost(1.0 + motion_speed * 0.55)
                .style_mode(eff_style)
                .tint(0.0, 0.0, 1.0, is_light_f32)
                .element_type(28.0)
                .deformation(if t < 0.85 {
                    0.0
                } else {
                    self.dock_mode.deformation()
                })
                .pointer_pos(
                    if self.hover_effects && self.is_hovered {
                        self.cursor_pos[0]
                    } else {
                        -10.0
                    },
                    if self.hover_effects && self.is_hovered {
                        self.cursor_pos[1]
                    } else {
                        -10.0
                    },
                );

            let _ = renderer.render(&[dock_card]);
            !self.size_spring.is_at_rest()
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DockWidget;

    #[test]
    fn text_is_light_prefers_white_on_mixed_bright_and_dark() {
        let (w, h) = (100usize, 100usize);
        let mut buf = vec![240u8; w * h * 4];
        // Fill 25% of pixels with dark crimson branches (L < 0.12)
        for y in 0..h {
            for x in 0..25 {
                let i = (y * w + x) * 4;
                buf[i] = 40;
                buf[i + 1] = 10;
                buf[i + 2] = 20;
                buf[i + 3] = 255;
            }
        }
        assert!(
            !DockWidget::text_is_light(Some(&buf), (w, h), (50.0, 50.0), (48, 48), false),
            "mixed bright+dark region must keep white ink"
        );
        let bright = vec![235u8; w * h * 4];
        assert!(
            DockWidget::text_is_light(Some(&bright), (w, h), (50.0, 50.0), (48, 48), false),
            "uniformly bright region must pick dark ink"
        );
        let dark = vec![24u8; w * h * 4];
        assert!(
            !DockWidget::text_is_light(Some(&dark), (w, h), (50.0, 50.0), (48, 48), true),
            "dark region must pick white ink"
        );
    }
}
