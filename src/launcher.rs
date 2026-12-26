//! Atlantis Liquid Glass Launcher — Spotlight / Raycast-grade Wayland app launcher.
//! Features a 2-card floating Liquid Glass spatial layout, real `.desktop` PNG app icons
//! with Lucide vector fallbacks, live inspector pane, math evaluator, and `>` system actions.

use glass_core::animation::{Spring, SpringParams};
use glass_core::font::{FontWeight, UIFont};
use glass_core::geometry::Shape;
use glass_core::renderer::GlassRenderer;
use glass_core::{GlassSurface, Material, SharedGpu};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorState, SurfaceData};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
    LayerSurfaceData,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::Instant;
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const LAUNCHER_W: u32 = 860;
pub const LAUNCHER_H: u32 = 468;

// Crystal-clear non-overlapping Liquid Glass surfaces: search capsule, list deck, and optional side inspector.
const SEARCH_Y: f32 = 14.0;
const SEARCH_H: f32 = 60.0;

const PANEL_Y: f32 = 86.0;
const PANEL_H: f32 = 372.0;
const PANEL_RADIUS: f32 = 28.0;
/// Concentric with the panel: outer radius minus the 10px inset.
const ROW_RADIUS: f32 = PANEL_RADIUS - 10.0;

const LIST_Y: f32 = 106.0;
const ROW_H: f32 = 62.0;
const FOOTER_TEXT_Y: f32 = 438.0;

const MAX_VISIBLE_ROWS: usize = 5;
const ICON_SZ: u32 = 34;

struct SearchPills {
    mode_cx: f32,
    mode_hw: f32,
    badge_s: String,
    det_cx: f32,
    det_hw: f32,
    det_lbl: &'static str,
    desc_cx: f32,
    desc_hw: f32,
    desc_lbl: &'static str,
}

struct LauncherLayout {
    search_x: f32,
    search_y: f32,
    search_w: f32,
    search_h: f32,
    panel_x: f32,
    panel_y: f32,
    panel_w: f32,
    panel_h: f32,
    list_x: f32,
    list_w: f32,
    detail_x: f32,
    detail_y: f32,
    detail_w: f32,
    detail_h: f32,
}

type LensColors = ([u8; 4], [u8; 4], [u8; 4], [u8; 4], [u8; 4]);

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

#[derive(Debug, Clone)]
pub struct DesktopApp {
    pub name: String,
    pub exec: String,
    pub comment: String,
    pub icon: String,
    #[allow(dead_code)]
    pub is_action: bool,
}

#[derive(Debug, Clone)]
enum SearchResult {
    Calc { expr: String, value: String },
    App(DesktopApp),
}

struct CachedIcon {
    icon: Vec<u8>, // 40x40 RGBA
}

pub struct LauncherWidget {
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub window_wrapper: Arc<WaylandWindow>,
    pub renderer: Option<GlassRenderer>,

    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,

    pub is_open: bool,
    pub is_window_overlapping: bool,
    pub last_window_check: std::time::Instant,
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub hover_effects: bool,
    pub show_details: bool,
    pub show_descriptions: bool,
    pub is_hovered: bool,
    pub overlay_dirty: bool,
    pub static_dirty: bool,
    pub last_static_key: u64,
    pub open_spring: Spring,
    pub panel_spring: Spring,
    pub sel_y_spring: Spring,
    pub style_mode: f32,
    pub theme_mode: u32,
    /// Customizable accent color (RGB). Default: Apple-blue [18, 108, 224].
    pub accent_color: [u8; 3],
    /// When true, primary text uses exact #000 / #FFF.
    pub pure_bw: bool,
    pub blur_radius: f32,
    #[allow(dead_code)]
    pub anim_speed: f32,
    pub is_wallpaper_light: bool,
    pub wallpaper_crop: Option<Vec<u8>>,
    cached_search_light: bool,
    cached_panel_light: bool,
    cached_detail_light: bool,

    pub font: UIFont,
    pub overlay_buffer: Vec<u8>,
    pub static_overlay: Vec<u8>,
    pub cursor_pos: [f32; 2],
    scroll_accum: f32,
    pub needs_redraw: bool,
    pub needs_input_region_update: bool,

    pub query: String,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub apps: Vec<DesktopApp>,
    apps_stamp: Option<std::time::SystemTime>,
    pub freq: HashMap<String, u32>,
    filtered: Vec<SearchResult>,
    icon_cache: HashMap<String, Option<CachedIcon>>,
    icon_rx: Option<mpsc::Receiver<(String, Option<CachedIcon>)>>,
    pub opened_at: Instant,
}

impl LauncherWidget {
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
        let width = LAUNCHER_W;
        let height = LAUNCHER_H;
        let pos_x = (crate::compositor::monitor_size().0 - width as i32) / 2;
        let pos_y = 200;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("atlantis-launcher"),
            None,
        );
        layer_surface.set_anchor(Anchor::TOP);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(pos_y, 0, 0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        let freq = Self::load_freq();
        let apps = Self::scan_desktop_apps();
        let apps_stamp = Self::app_dirs_stamp();
        let (icon_tx, icon_rx) = mpsc::channel();
        let preload_apps = apps.clone();
        let preload_freq = freq.clone();
        std::thread::spawn(move || {
            let mut sorted: Vec<DesktopApp> = preload_apps;
            sorted.sort_by(|a, b| {
                let fa = preload_freq.get(&a.name).copied().unwrap_or(0);
                let fb = preload_freq.get(&b.name).copied().unwrap_or(0);
                fb.cmp(&fa).then_with(|| a.name.cmp(&b.name))
            });
            for app in sorted {
                if app.icon.is_empty() {
                    continue;
                }
                let decoded = Self::decode_icon_pair(&app.icon);
                if icon_tx.send((app.icon, decoded)).is_err() {
                    break;
                }
            }
        });

        let mut w = Self {
            layer_surface: Some(layer_surface),
            surface,
            window_wrapper,
            renderer: None,
            width,
            height,
            pos_x,
            pos_y,
            is_open: false,
            is_window_overlapping: false,
            last_window_check: Instant::now() - std::time::Duration::from_secs(10),
            app_backdrop_solid: true,
            power_save: false,
            hover_effects: true,
            show_details: false,
            show_descriptions: false,
            is_hovered: false,
            overlay_dirty: true,
            static_dirty: true,
            last_static_key: 0,
            open_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 195.0,
                    damping: 22.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            ),
            panel_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 195.0,
                    damping: 22.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            ),
            sel_y_spring: Spring::with_params(
                LIST_Y + ROW_H * 0.5,
                SpringParams {
                    stiffness: 380.0,
                    damping: 24.0,
                    mass: 0.70,
                    initial_velocity: 0.0,
                    epsilon: 0.20,
                },
            ),
            style_mode: 2.0,
            theme_mode: 0,
            accent_color: [18, 108, 224],
            pure_bw: true,
            blur_radius: 0.0,
            anim_speed: 1.0,
            is_wallpaper_light: false,
            wallpaper_crop: None,
            cached_search_light: false,
            cached_panel_light: false,
            cached_detail_light: false,
            font: UIFont::new(),
            overlay_buffer: Vec::new(),
            static_overlay: Vec::new(),
            cursor_pos: [-10.0, -10.0],
            scroll_accum: 0.0,
            needs_redraw: false,
            needs_input_region_update: true,
            query: String::new(),
            selected_idx: 0,
            scroll_offset: 0,
            apps,
            apps_stamp,
            freq,
            filtered: Vec::new(),
            icon_cache: HashMap::new(),
            icon_rx: Some(icon_rx),
            opened_at: Instant::now(),
        };
        w.refilter();
        w
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn set_screen_geometry(&mut self, screen_w: u32, screen_h: u32) {
        self.pos_x = (screen_w as i32 - self.width as i32) / 2;
        self.pos_y = ((screen_h as i32 - self.height as i32) / 3).max(80);
        if let Some(ls) = &self.layer_surface {
            ls.set_margin(self.pos_y, 0, 0, 0);
            ls.commit();
        }
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for launcher");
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
        if let Some(r) = &mut self.renderer {
            r.resize(self.width, self.height);
            if let Some(crop) = &self.wallpaper_crop {
                r.update_background(self.width, self.height, crop);
            }
        }
        self.overlay_dirty = true;
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        self.is_wallpaper_light = WallpaperManager::is_buffer_light(&crop);
        if let Some(r) = &mut self.renderer {
            r.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.refresh_light_cache();
        self.last_static_key = 0;
        self.static_dirty = true;
        self.overlay_dirty = true;
        if self.is_open {
            self.needs_redraw = true;
        }
    }

    fn layout(&self) -> LauncherLayout {
        if self.show_details {
            LauncherLayout {
                search_x: 10.0,
                search_y: SEARCH_Y,
                search_w: 840.0,
                search_h: SEARCH_H,
                panel_x: 10.0,
                panel_y: PANEL_Y,
                panel_w: 480.0,
                panel_h: PANEL_H,
                list_x: 24.0,
                list_w: 452.0,
                detail_x: 502.0,
                detail_y: PANEL_Y,
                detail_w: 348.0,
                detail_h: PANEL_H,
            }
        } else {
            LauncherLayout {
                search_x: 130.0,
                search_y: SEARCH_Y,
                search_w: 600.0,
                search_h: SEARCH_H,
                panel_x: 130.0,
                panel_y: PANEL_Y,
                panel_w: 600.0,
                panel_h: PANEL_H,
                list_x: 144.0,
                list_w: 572.0,
                detail_x: 502.0,
                detail_y: PANEL_Y,
                detail_w: 348.0,
                detail_h: PANEL_H,
            }
        }
    }

    pub fn toggle_details(&mut self) {
        self.set_details(!self.show_details, true);
    }

    pub fn toggle_descriptions(&mut self) {
        self.set_descriptions(!self.show_descriptions, true);
    }

    pub fn set_details(&mut self, enabled: bool, persist: bool) {
        if self.show_details == enabled {
            return;
        }
        self.show_details = enabled;
        if persist {
            self.save_details_config();
        }
        self.refresh_light_cache();
        self.static_dirty = true;
        self.overlay_dirty = true;
        self.needs_input_region_update = true;
        if self.is_open && self.renderer.is_some() {
            self.draw();
            self.needs_redraw = false;
        } else {
            self.needs_redraw = self.is_open;
        }
    }

    pub fn set_descriptions(&mut self, enabled: bool, persist: bool) {
        if self.show_descriptions == enabled {
            return;
        }
        self.show_descriptions = enabled;
        if persist {
            self.save_details_config();
        }
        self.static_dirty = true;
        self.overlay_dirty = true;
        if self.is_open && self.renderer.is_some() {
            self.draw();
            self.needs_redraw = false;
        } else {
            self.needs_redraw = self.is_open;
        }
    }

    fn save_details_config(&self) {
        let home = std::env::var("HOME").unwrap_or_default();
        if home.is_empty() {
            return;
        }
        let dir = format!("{}/.config/atlantis", home);
        let _ = std::fs::create_dir_all(&dir);
        let conf_path = format!("{}/config.json", dir);
        let mut root_val = std::fs::read_to_string(&conf_path)
            .ok()
            .and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        root_val["launcher_details"] = serde_json::json!(self.show_details);
        root_val["launcher_descriptions"] = serde_json::json!(self.show_descriptions);
        if let Ok(formatted) = serde_json::to_string_pretty(&root_val) {
            let _ = std::fs::write(&conf_path, formatted);
        }
    }

    pub fn refresh_light_cache(&mut self) {
        let fallback = self.effective_is_light();
        let l = self.layout();
        if self.theme_mode == 0 {
            self.cached_search_light = crate::dock::DockWidget::text_is_light(
                self.wallpaper_crop.as_deref(),
                (self.width as usize, self.height as usize),
                (l.search_x + l.search_w * 0.5, l.search_y + l.search_h * 0.5),
                ((l.search_w * 0.42) as i32, 24),
                fallback,
            );
            self.cached_panel_light = crate::dock::DockWidget::text_is_light(
                self.wallpaper_crop.as_deref(),
                (self.width as usize, self.height as usize),
                (l.panel_x + l.panel_w * 0.5, l.panel_y + l.panel_h * 0.5),
                ((l.panel_w * 0.42) as i32, (l.panel_h * 0.42) as i32),
                fallback,
            );
            self.cached_detail_light = crate::dock::DockWidget::text_is_light(
                self.wallpaper_crop.as_deref(),
                (self.width as usize, self.height as usize),
                (l.detail_x + l.detail_w * 0.5, l.detail_y + l.detail_h * 0.5),
                ((l.detail_w * 0.42) as i32, (l.detail_h * 0.42) as i32),
                fallback,
            );
        } else {
            self.cached_search_light = fallback;
            self.cached_panel_light = fallback;
            self.cached_detail_light = fallback;
        }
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

    pub fn toggle(&mut self) {
        if self.is_open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn open_with_query(&mut self, query: &str) {
        self.open();
        self.query = query.to_string();
        self.refilter();
    }

    fn target_sel_y(&self) -> f32 {
        let slot = self
            .selected_idx
            .saturating_sub(self.scroll_offset)
            .min(MAX_VISIBLE_ROWS - 1);
        LIST_Y + ROW_H * 0.5 + (slot as f32) * ROW_H
    }

    pub fn check_window_overlap(&mut self) {
        if !self.is_open || self.last_window_check.elapsed() < std::time::Duration::from_millis(250)
        {
            return;
        }
        self.last_window_check = Instant::now();
        let overlapping = crate::island::IslandWidget::query_hyprland_overlap(
            self.pos_x,
            self.pos_y,
            self.width as i32,
            self.height as i32,
        );
        if overlapping != self.is_window_overlapping {
            self.is_window_overlapping = overlapping;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn open(&mut self) {
        self.is_open = true;
        self.last_window_check = Instant::now();
        self.is_window_overlapping = crate::island::IslandWidget::query_hyprland_overlap(
            self.pos_x,
            self.pos_y,
            self.width as i32,
            self.height as i32,
        );
        self.opened_at = Instant::now();
        self.query.clear();
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.drain_icon_channel();
        // Only rescan when an app dir mtime changed.
        let stamp = Self::app_dirs_stamp();
        if self.apps.is_empty() || stamp != self.apps_stamp {
            self.apps = Self::scan_desktop_apps();
            self.apps_stamp = stamp;
        }
        self.refilter();
        self.refresh_light_cache();
        self.open_spring.set_target(1.0);
        self.panel_spring.set_target(1.0);
        if self.power_save {
            self.open_spring.snap_to_target();
            self.panel_spring.snap_to_target();
        }
        let start_y = LIST_Y + ROW_H * 0.5;
        self.sel_y_spring.set_target(start_y);
        self.sel_y_spring.snap_to_target();
        if let Some(ls) = &self.layer_surface {
            ls.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        }
        self.static_dirty = true;
        self.overlay_dirty = true;
        self.needs_input_region_update = true;
        if self.renderer.is_some() {
            self.draw();
            self.needs_redraw = !self.open_spring.is_at_rest();
        } else {
            self.needs_redraw = true;
        }
    }

    fn drain_icon_channel(&mut self) -> bool {
        let mut inserted = false;
        let mut disconnect = false;
        if let Some(rx) = &self.icon_rx {
            loop {
                match rx.try_recv() {
                    Ok((name, icon)) => {
                        if let std::collections::hash_map::Entry::Vacant(e) =
                            self.icon_cache.entry(name)
                        {
                            e.insert(icon);
                            inserted = true;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnect = true;
                        break;
                    }
                }
            }
        }
        if disconnect {
            self.icon_rx = None;
        }
        inserted
    }

    fn ensure_selection_visible(&mut self) {
        self.overlay_dirty = true;
        if self.filtered.is_empty() {
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.static_dirty = true;
            let ty = LIST_Y + ROW_H * 0.5;
            self.sel_y_spring.set_target(ty);
            self.sel_y_spring.snap_to_target();
            return;
        }
        let old_scroll = self.scroll_offset;
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + MAX_VISIBLE_ROWS {
            self.scroll_offset = self.selected_idx + 1 - MAX_VISIBLE_ROWS;
        }
        if self.scroll_offset != old_scroll || self.show_details {
            self.static_dirty = true;
        }
        if self.scroll_offset != old_scroll {
            let shift =
                ((self.scroll_offset as f32 - old_scroll as f32) * ROW_H).clamp(-ROW_H, ROW_H);
            self.sel_y_spring.value += shift;
        }
        let ty = self.target_sel_y();
        self.sel_y_spring.set_target(ty);
        if self.power_save {
            self.sel_y_spring.snap_to_target();
        }
    }

    fn search_light_cached(&self) -> bool {
        if self.theme_mode != 0 {
            return self.effective_is_light();
        }
        let l = self.layout();
        crate::dock::DockWidget::text_is_light(
            self.wallpaper_crop.as_deref(),
            (self.width as usize, self.height as usize),
            (
                l.search_x + l.search_w * 0.35,
                l.search_y + l.search_h * 0.5,
            ),
            ((l.search_w * 0.30) as i32, (l.search_h * 0.45) as i32),
            self.effective_is_light(),
        )
    }

    fn panel_light_cached(&self) -> bool {
        if self.theme_mode != 0 {
            return self.effective_is_light();
        }
        let l = self.layout();
        crate::dock::DockWidget::text_is_light(
            self.wallpaper_crop.as_deref(),
            (self.width as usize, self.height as usize),
            (l.panel_x + l.panel_w * 0.5, l.panel_y + l.panel_h * 0.5),
            ((l.panel_w * 0.42) as i32, (l.panel_h * 0.42) as i32),
            self.effective_is_light(),
        )
    }

    fn detail_light_cached(&self) -> bool {
        if self.theme_mode != 0 {
            return self.effective_is_light();
        }
        let l = self.layout();
        crate::dock::DockWidget::text_is_light(
            self.wallpaper_crop.as_deref(),
            (self.width as usize, self.height as usize),
            (l.detail_x + l.detail_w * 0.5, l.detail_y + l.detail_h * 0.5),
            ((l.detail_w * 0.42) as i32, (l.detail_h * 0.42) as i32),
            self.effective_is_light(),
        )
    }

    fn lens_palette(&self, lens_light: bool, alpha: f32) -> LensColors {
        let a = (255.0 * alpha) as u8;
        let ac = self.accent_color;
        let ink = if lens_light {
            [0, 0, 0, a]
        } else {
            [255, 255, 255, a]
        };
        let dim = [ink[0], ink[1], ink[2], (ink[3] as f32 * 0.90).round() as u8];
        // Guarantee high-contrast accent ink for "Open" and selection indicator
        // regardless of dark/bright extracted wallpaper hues.
        let ac_luma =
            (0.2126 * ac[0] as f32 + 0.7152 * ac[1] as f32 + 0.0722 * ac[2] as f32) / 255.0;
        let accent = if self.pure_bw || ac == [0, 0, 0] {
            ink
        } else if lens_light {
            if ac_luma > 0.48 {
                let s = 0.42 / ac_luma.max(0.01);
                [
                    (ac[0] as f32 * s).min(255.0) as u8,
                    (ac[1] as f32 * s).min(255.0) as u8,
                    (ac[2] as f32 * s).min(255.0) as u8,
                    (240.0 * alpha) as u8,
                ]
            } else {
                [ac[0], ac[1], ac[2], (240.0 * alpha) as u8]
            }
        } else if ac_luma < 0.62 {
            let t = ((0.68 - ac_luma) / 0.68).clamp(0.0, 1.0);
            [
                (ac[0] as f32 + (255.0 - ac[0] as f32) * t).round() as u8,
                (ac[1] as f32 + (255.0 - ac[1] as f32) * t).round() as u8,
                (ac[2] as f32 + (255.0 - ac[2] as f32) * t).round() as u8,
                (245.0 * alpha) as u8,
            ]
        } else {
            [ac[0], ac[1], ac[2], (245.0 * alpha) as u8]
        };
        let shadow = [0, 0, 0, 0];
        let rim = if lens_light {
            [0, 0, 0, (28.0 * alpha) as u8]
        } else {
            [255, 255, 255, (20.0 * alpha) as u8]
        };
        (ink, dim, accent, shadow, rim)
    }

    fn truncate_text(&self, text: &str, max_w: f32, size: f32, weight: FontWeight) -> String {
        if self.font.measure_text(text, size, weight) <= max_w {
            return text.to_string();
        }
        let mut out = String::new();
        for ch in text.chars() {
            let mut next = out.clone();
            next.push(ch);
            next.push('…');
            if self.font.measure_text(&next, size, weight) > max_w {
                break;
            }
            out.push(ch);
        }
        out.push('…');
        out
    }

    fn wrap_text(
        &self,
        text: &str,
        max_w: f32,
        size: f32,
        weight: FontWeight,
        max_lines: usize,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        let mut cur = String::new();
        for word in text.split_whitespace() {
            let cand = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{} {}", cur, word)
            };
            if self.font.measure_text(&cand, size, weight) <= max_w {
                cur = cand;
            } else if !cur.is_empty() {
                lines.push(cur);
                if lines.len() >= max_lines {
                    let last = lines.last_mut().unwrap();
                    *last = self.truncate_text(last, max_w, size, weight);
                    return lines;
                }
                cur = self.truncate_text(word, max_w, size, weight);
            } else {
                lines.push(self.truncate_text(word, max_w, size, weight));
                if lines.len() >= max_lines {
                    return lines;
                }
            }
        }
        if !cur.is_empty() && lines.len() < max_lines {
            lines.push(self.truncate_text(&cur, max_w, size, weight));
        }
        lines
    }

    fn pop_word(s: &mut String) {
        while s.ends_with(char::is_whitespace) {
            s.pop();
        }
        while s.ends_with(|c: char| !c.is_whitespace()) {
            s.pop();
        }
    }

    pub fn close(&mut self) {
        self.is_open = false;
        self.is_hovered = false;
        self.cursor_pos = [-10.0, -10.0];
        self.scroll_accum = 0.0;
        self.open_spring.set_target(0.0);
        self.panel_spring.set_target(0.0);
        if let Some(ls) = &self.layer_surface {
            ls.set_keyboard_interactivity(KeyboardInteractivity::None);
        }
        self.needs_input_region_update = true;
        if self.power_save {
            self.open_spring.snap_to_target();
            self.panel_spring.snap_to_target();
            self.overlay_dirty = false;
            self.overlay_buffer.fill(0);
            if let Some(r) = &mut self.renderer {
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
                let _ = r.render(&[]);
                self.needs_redraw = false;
            } else {
                self.needs_redraw = true;
            }
        } else {
            self.needs_redraw = true;
        }
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_open {
            if self.show_details {
                region.add(0, 0, self.width as i32, self.height as i32);
            } else {
                region.add(120, 0, 620, self.height as i32);
            }
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.drain_icon_channel() && self.is_open {
            self.static_dirty = true;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
        if self.power_save {
            let changed = !self.open_spring.is_at_rest() || !self.sel_y_spring.is_at_rest();
            self.open_spring.snap_to_target();
            self.panel_spring.snap_to_target();
            self.sel_y_spring.snap_to_target();
            if changed {
                self.overlay_dirty = true;
                self.needs_redraw = true;
            }
            return false;
        }

        let eff_dt = (dt * self.anim_speed).clamp(0.001, 0.033);
        let was_fading = !self.open_spring.is_at_rest();
        if was_fading {
            let steps = (eff_dt * 240.0).ceil().clamp(1.0, 12.0) as usize;
            let sub_dt = eff_dt / steps as f32;
            for _ in 0..steps {
                self.open_spring.update(sub_dt);
                self.panel_spring.update(sub_dt);
            }
            if (self.open_spring.value - self.open_spring.target).abs() < 0.004
                && self.open_spring.velocity.abs() < 0.02
            {
                self.open_spring.snap_to_target();
                self.panel_spring.snap_to_target();
            }
        }
        let still_fading = !self.open_spring.is_at_rest();
        if !self.is_open && !still_fading && self.open_spring.value <= 0.005 {
            return false;
        }

        let mut still_sliding = false;
        if self.is_open {
            let was_sliding = !self.sel_y_spring.is_at_rest();
            // Integrate stiff selection springs in small steps even after a
            // missed frame. A single large Euler step can overshoot a whole row.
            let steps = (eff_dt * 180.0).ceil() as u32;
            for _ in 0..steps {
                self.sel_y_spring.update(eff_dt / steps as f32);
            }
            if (self.sel_y_spring.value - self.sel_y_spring.target).abs() < 0.35
                && self.sel_y_spring.velocity.abs() < 4.0
            {
                self.sel_y_spring.snap_to_target();
            }
            still_sliding = !self.sel_y_spring.is_at_rest();
            if was_sliding || still_sliding {
                self.overlay_dirty = true;
                self.needs_redraw = true;
            }
        }
        was_fading || still_fading || still_sliding
    }

    fn freq_path() -> String {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{}/.cache/atlantis/launcher_freq.json", home)
    }

    fn load_freq() -> HashMap<String, u32> {
        std::fs::read_to_string(Self::freq_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save_freq(&self) {
        let path = Self::freq_path();
        if let Some(parent) = Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&self.freq) {
            let _ = std::fs::write(path, json);
        }
    }

    fn collect_desktop_files(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
        if depth > 3 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                Self::collect_desktop_files(&path, depth + 1, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
                out.push(path);
            }
        }
    }

    fn app_dirs() -> Vec<PathBuf> {
        let home = std::env::var("HOME").unwrap_or_default();
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Ok(xdg_home) = std::env::var("XDG_DATA_HOME") {
            for p in xdg_home.split(':').filter(|s| !s.is_empty()) {
                dirs.push(PathBuf::from(p).join("applications"));
            }
        } else if !home.is_empty() {
            dirs.push(PathBuf::from(&home).join(".local/share/applications"));
        }
        if !home.is_empty() {
            dirs.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/applications"));
            dirs.push(PathBuf::from(&home).join(".nix-profile/share/applications"));
        }
        if let Ok(xdg_dirs) = std::env::var("XDG_DATA_DIRS") {
            for p in xdg_dirs.split(':').filter(|s| !s.is_empty()) {
                dirs.push(PathBuf::from(p).join("applications"));
            }
        }
        for fallback in [
            "/usr/local/share/applications",
            "/usr/share/applications",
            "/var/lib/flatpak/exports/share/applications",
            "/var/lib/snapd/desktop/applications",
            "/run/current-system/sw/share/applications",
        ] {
            dirs.push(PathBuf::from(fallback));
        }
        dirs
    }

    /// Cheap freshness probe: newest directory mtime across app dirs. Lets us
    /// skip the full `.desktop` rescan on every open (which caused open lag)
    /// while still picking up newly installed apps.
    fn app_dirs_stamp() -> Option<std::time::SystemTime> {
        let mut newest: Option<std::time::SystemTime> = None;
        for dir in Self::app_dirs() {
            if let Ok(meta) = std::fs::metadata(&dir) {
                if let Ok(t) = meta.modified() {
                    if newest.is_none_or(|n| t > n) {
                        newest = Some(t);
                    }
                }
            }
        }
        newest
    }

    fn scan_desktop_apps() -> Vec<DesktopApp> {
        let mut seen = HashMap::new();
        let dirs: Vec<PathBuf> = Self::app_dirs();

        let mut visited_dirs = std::collections::HashSet::new();
        let mut files = Vec::new();
        for dir in dirs {
            let canon = std::fs::canonicalize(&dir).unwrap_or(dir);
            if visited_dirs.insert(canon.clone()) {
                Self::collect_desktop_files(&canon, 0, &mut files);
            }
        }
        for path in files {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Some(app) = Self::parse_desktop_file(&raw) {
                    seen.entry(app.name.clone()).or_insert(app);
                }
            }
        }
        let mut list: Vec<DesktopApp> = seen.into_values().collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        list
    }

    fn parse_desktop_file(raw: &str) -> Option<DesktopApp> {
        let mut in_entry = false;
        let mut name = None;
        let mut exec = None;
        let mut comment = String::new();
        let mut icon = String::new();
        let mut no_display = false;
        let mut app_type = String::new();

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_entry = trimmed == "[Desktop Entry]";
                continue;
            }
            if !in_entry || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                match k.trim() {
                    "Type" => app_type = v.trim().to_string(),
                    "NoDisplay" | "Hidden" if v.trim().eq_ignore_ascii_case("true") => {
                        no_display = true;
                    }
                    "Name" if name.is_none() => name = Some(v.trim().to_string()),
                    "Exec" if exec.is_none() => {
                        let cleaned: Vec<&str> = v
                            .split_whitespace()
                            .filter(|tok| !tok.starts_with('%'))
                            .collect();
                        if !cleaned.is_empty() {
                            exec = Some(cleaned.join(" "));
                        }
                    }
                    "Icon" if icon.is_empty() => icon = v.trim().to_string(),
                    "Comment" if comment.is_empty() => comment = v.trim().to_string(),
                    _ => {}
                }
            }
        }

        if no_display || (!app_type.is_empty() && app_type != "Application") {
            return None;
        }
        Some(DesktopApp {
            name: name?,
            exec: exec?,
            comment,
            icon,
            is_action: false,
        })
    }

    fn decode_icon_pair(icon_name: &str) -> Option<CachedIcon> {
        crate::icons::decode_icon_rgba(icon_name, ICON_SZ).map(|icon| CachedIcon { icon })
    }

    fn ensure_icon_cached(&mut self, icon_name: &str) {
        if icon_name.is_empty() || self.icon_cache.contains_key(icon_name) {
            return;
        }
        // Background thread warms icons at boot; only decode on main thread if thread finished.
        if self.icon_rx.is_some() {
            return;
        }
        let loaded = Self::decode_icon_pair(icon_name);
        self.icon_cache.insert(icon_name.to_string(), loaded);
    }

    fn blit_rgba_rounded(
        buf: &mut [u8],
        buf_size: (u32, u32),
        rgba: &[u8],
        icon_size: (u32, u32),
        center: (f32, f32),
        radius: f32,
        alpha_mul: f32,
    ) {
        let (bw, bh) = buf_size;
        let (iw, ih) = icon_size;
        let (cx, cy) = center;
        let x0 = (cx - iw as f32 * 0.5).round() as i32;
        let y0 = (cy - ih as f32 * 0.5).round() as i32;
        let hw = iw as f32 * 0.5;
        let hh = ih as f32 * 0.5;

        for sy in 0..ih as i32 {
            let dy = y0 + sy;
            if dy < 0 || dy >= bh as i32 {
                continue;
            }
            for sx in 0..iw as i32 {
                let dx = x0 + sx;
                if dx < 0 || dx >= bw as i32 {
                    continue;
                }
                let lx = (sx as f32 + 0.5 - hw).abs() - (hw - radius);
                let ly = (sy as f32 + 0.5 - hh).abs() - (hh - radius);
                let sdf = lx.max(0.0).hypot(ly.max(0.0)) + lx.max(ly).min(0.0) - radius;
                let mask = (0.5 - sdf).clamp(0.0, 1.0);
                if mask <= 0.001 {
                    continue;
                }

                let si = ((sy as u32 * iw + sx as u32) * 4) as usize;
                let a = (rgba[si + 3] as f32 / 255.0) * mask * alpha_mul;
                if a <= 0.001 {
                    continue;
                }

                let di = ((dy as u32 * bw + dx as u32) * 4) as usize;
                let inv_a = 1.0 - a;
                buf[di] = (rgba[si] as f32 * a + buf[di] as f32 * inv_a).min(255.0) as u8;
                buf[di + 1] =
                    (rgba[si + 1] as f32 * a + buf[di + 1] as f32 * inv_a).min(255.0) as u8;
                buf[di + 2] =
                    (rgba[si + 2] as f32 * a + buf[di + 2] as f32 * inv_a).min(255.0) as u8;
                buf[di + 3] = ((a * 255.0) + buf[di + 3] as f32 * inv_a).min(255.0) as u8;
            }
        }
    }

    fn draw_fallback_icon(
        font: &UIFont,
        buf: &mut [u8],
        buf_size: (u32, u32),
        app: &DesktopApp,
        center: (f32, f32),
        col: [u8; 4],
        large: bool,
    ) {
        let (w, h) = buf_size;
        let (cx, cy) = center;
        let key = format!("{} {}", app.icon, app.name).to_lowercase();
        if key.contains("control center") || key.contains("setting") || key.contains("config") {
            UIFont::draw_settings_icon(buf, w, h, cx, cy, col);
        } else if key.contains("notification") || key.contains("bell") {
            UIFont::draw_bell_icon(buf, w, h, cx, cy, if large { 1.6 } else { 1.0 }, col);
        } else if key.contains("lock") {
            UIFont::draw_lock_icon(buf, w, h, cx, cy, col);
        } else if key.contains("suspend") || key.contains("sleep") || key.contains("moon") {
            UIFont::draw_moon_icon(buf, w, h, cx, cy, col);
        } else if key.contains("reboot") || key.contains("restart") {
            UIFont::draw_restart_icon(buf, w, h, cx, cy, col);
        } else if key.contains("power") || key.contains("shutdown") {
            UIFont::draw_power_icon(buf, w, h, cx, cy, col);
        } else if key.contains("term")
            || key.contains("kitty")
            || key.contains("alacritty")
            || key.contains("wezterm")
            || key.contains("foot")
            || key.contains("konsole")
        {
            UIFont::draw_terminal_icon(buf, w, h, cx, cy, col);
        } else if key.contains("browser")
            || key.contains("firefox")
            || key.contains("chrom")
            || key.contains("brave")
            || key.contains("zen")
        {
            UIFont::draw_browser_icon(buf, w, h, cx, cy, col);
        } else if key.contains("code")
            || key.contains("editor")
            || key.contains("nvim")
            || key.contains("vim")
            || key.contains("antigravity")
            || key.contains("zed")
        {
            UIFont::draw_editor_icon(buf, w, h, cx, cy, col);
        } else if key.contains("file")
            || key.contains("folder")
            || key.contains("thunar")
            || key.contains("dolphin")
            || key.contains("nautilus")
        {
            UIFont::draw_folder_icon(buf, w, h, cx, cy, col);
        } else if key.contains("music")
            || key.contains("spotify")
            || key.contains("vlc")
            || key.contains("audio")
        {
            UIFont::draw_music_icon(buf, w, h, cx, cy, col);
        } else if key.contains("htop") || key.contains("btop") || key.contains("monitor") {
            UIFont::draw_cpu_icon(buf, w, h, cx, cy, col);
        } else if key.contains("calendar") {
            UIFont::draw_calendar_icon(buf, w, h, cx, cy, col);
        } else if key.contains("clock") || key.contains("time") {
            UIFont::draw_clock_icon(buf, w, h, cx, cy, col);
        } else {
            let ch = app
                .name
                .chars()
                .find(|c| c.is_alphanumeric())
                .unwrap_or('•')
                .to_uppercase()
                .to_string();
            font.draw_text_centered(
                buf,
                w,
                h,
                &ch,
                cx,
                cy,
                if large { 22.0 } else { 13.0 },
                col,
                [0, 0, 0, 0],
                FontWeight::Medium,
            );
        }
    }

    fn system_actions() -> Vec<DesktopApp> {
        vec![
            DesktopApp {
                name: "Keybinds".into(),
                exec: "echo keys > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Browse live Hyprland shortcuts (>keys)".into(),
                icon: "input-keyboard".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Open Windows".into(),
                exec: "echo windows > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Switch open windows across workspaces (>win)".into(),
                icon: "preferences-system-windows".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Manage Atlantis".into(),
                exec: "echo settings > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Open in-shell Liquid Glass appearance & controls".into(),
                icon: "preferences-system".into(),
                is_action: true,
            },
            DesktopApp {
                name: "System Tray".into(),
                exec: "echo tray > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Browse and activate background SNI tray apps".into(),
                icon: "preferences-desktop-notification".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Control Center".into(),
                exec: "echo controls > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Open Atlantis Control Center".into(),
                icon: "preferences-system".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Clipboard History".into(),
                exec: "echo clipboard > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Browse and paste recent clipboard items".into(),
                icon: "edit-paste".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Wallpaper Picker".into(),
                exec: "echo wallpaper > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Browse and apply desktop wallpapers".into(),
                icon: "preferences-desktop-wallpaper".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Screen Record".into(),
                exec: "echo record > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Start or stop wf-recorder screen recording".into(),
                icon: "camera-video".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Session Menu".into(),
                exec: "echo session > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Open Lock, Sleep, Logout, Reboot, Power Off".into(),
                icon: "system-shutdown".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Notification History".into(),
                exec: "echo notifs > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Browse, copy, or clear recent notifications".into(),
                icon: "preferences-desktop-notification".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Notifications".into(),
                exec: "echo notif > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Show Island Notification History".into(),
                icon: "notifications".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Lock Screen".into(),
                exec: "command -v hyprlock >/dev/null && hyprlock || command -v swaylock >/dev/null && swaylock || loginctl lock-session".into(),
                comment: "Lock current Wayland session".into(),
                icon: "system-lock-screen".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Suspend".into(),
                exec: "systemctl suspend".into(),
                comment: "Put system to sleep".into(),
                icon: "system-suspend".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Reboot".into(),
                exec: "systemctl reboot".into(),
                comment: "Restart computer".into(),
                icon: "system-reboot".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Power Off".into(),
                exec: "systemctl poweroff".into(),
                comment: "Shut down computer".into(),
                icon: "system-shutdown".into(),
                is_action: true,
            },
        ]
    }

    fn eval_math(expr: &str) -> Option<String> {
        let clean: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
        if clean.is_empty()
            || !clean
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '.'))
            || !clean.chars().any(|c| matches!(c, '+' | '-' | '*' | '/'))
        {
            return None;
        }
        let val = eval_expr_add_sub(&clean)?;
        if val.is_finite() {
            if (val - val.round()).abs() < 1e-6 {
                Some(format!("{}", val.round() as i64))
            } else {
                Some(
                    format!("{:.4}", val)
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string(),
                )
            }
        } else {
            None
        }
    }

    fn clipboard_entries(filter: &str) -> Vec<DesktopApp> {
        let mut items = Vec::new();
        if let Ok(out) = Command::new("cliphist").arg("list").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines().take(60) {
                    if let Some((id, preview)) = line.split_once('\t') {
                        let clean = preview.trim();
                        if clean.is_empty() {
                            continue;
                        }
                        if !filter.is_empty() && !clean.to_lowercase().contains(filter) {
                            continue;
                        }
                        items.push(DesktopApp {
                            name: clean.to_string(),
                            exec: format!("cliphist decode {id} | wl-copy"),
                            comment: format!("Clipboard #{id} · Enter to copy"),
                            icon: "edit-paste".into(),
                            is_action: true,
                        });
                        if items.len() >= 25 {
                            break;
                        }
                    }
                }
            }
        }
        if items.is_empty() {
            if let Ok(out) = Command::new("wl-paste").arg("--no-newline").output() {
                let clean = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !clean.is_empty() && (filter.is_empty() || clean.to_lowercase().contains(filter))
                {
                    let escaped = clean.replace('\'', "'\\''");
                    items.push(DesktopApp {
                        name: clean,
                        exec: format!("printf '%s' '{escaped}' | wl-copy"),
                        comment: "Current clipboard · Enter to copy".into(),
                        icon: "edit-paste".into(),
                        is_action: true,
                    });
                }
            }
        }
        items
    }

    fn wallpaper_entries(filter: &str) -> Vec<DesktopApp> {
        let home = std::env::var("HOME").unwrap_or_default();
        let dirs = [
            PathBuf::from(format!("{home}/Pictures/wallpaper")),
            PathBuf::from(format!("{home}/Pictures/Wallpapers")),
            PathBuf::from(format!("{home}/.local/share/backgrounds")),
            PathBuf::from(format!("{home}/Pictures")),
        ];
        let mut files: Vec<PathBuf> = Vec::new();
        for dir in &dirs {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_file() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            let el = ext.to_ascii_lowercase();
                            if matches!(el.as_str(), "jpg" | "jpeg" | "png" | "webp")
                                && !files.contains(&p)
                            {
                                files.push(p);
                            }
                        }
                    }
                }
            }
        }
        files.sort();
        files
            .into_iter()
            .filter_map(|p| {
                let name = p.file_stem()?.to_string_lossy().to_string();
                if !filter.is_empty() && !name.to_lowercase().contains(filter) {
                    return None;
                }
                let full = p.to_string_lossy().to_string();
                let escaped = full.replace('\'', "'\\''");
                Some(DesktopApp {
                    name,
                    exec: format!(
                        "if command -v awww >/dev/null; then awww img '{escaped}' --transition-type grow --transition-fps 60; \
                         elif command -v swww >/dev/null; then swww img '{escaped}' --transition-type grow; \
                         else hyprctl hyprpaper wallpaper \",'{escaped}'\"; fi"
                    ),
                    comment: full,
                    icon: "preferences-desktop-wallpaper".into(),
                    is_action: true,
                })
            })
            .take(40)
            .collect()
    }

    fn window_entries(filter: &str) -> Vec<DesktopApp> {
        let mut rows: Vec<(i64, DesktopApp)> = Vec::new();
        let active_ws = Command::new("hyprctl")
            .args(["activeworkspace", "-j"])
            .output()
            .ok()
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
            .and_then(|v| v.get("id").and_then(|i| i.as_i64()))
            .unwrap_or(-1);

        if let Ok(out) = Command::new("hyprctl").args(["clients", "-j"]).output() {
            if out.status.success() {
                if let Ok(serde_json::Value::Array(list)) = serde_json::from_slice(&out.stdout) {
                    for w in list {
                        let mapped = w.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true);
                        if !mapped {
                            continue;
                        }
                        let addr = w.get("address").and_then(|v| v.as_str()).unwrap_or("");
                        let class = w.get("class").and_then(|v| v.as_str()).unwrap_or("app");
                        let title = w.get("title").and_then(|v| v.as_str()).unwrap_or(class);
                        let ws_id = w
                            .get("workspace")
                            .and_then(|ws| ws.get("id"))
                            .and_then(|id| id.as_i64())
                            .unwrap_or(0);
                        if addr.is_empty() || ws_id <= 0 {
                            continue;
                        }
                        let hay = format!("ws {ws_id} {class} {title}").to_lowercase();
                        if !filter.is_empty() && !hay.contains(filter) {
                            continue;
                        }
                        let score = if ws_id == active_ws { 0 } else { ws_id };
                        rows.push((
                            score,
                            DesktopApp {
                                name: if title.is_empty() {
                                    class.to_string()
                                } else {
                                    title.to_string()
                                },
                                exec: format!("hyprctl dispatch focuswindow address:{addr}"),
                                comment: format!("WS {ws_id} · {class} · Enter to focus"),
                                icon: class.to_lowercase(),
                                is_action: true,
                            },
                        ));
                    }
                }
            }
        }
        rows.sort_by_key(|(score, _)| *score);
        let mut items: Vec<DesktopApp> = rows.into_iter().map(|(_, app)| app).collect();
        if items.is_empty() {
            items.push(DesktopApp {
                name: "No matching windows".into(),
                exec: "true".into(),
                comment: "Open an app or clear the filter".into(),
                icon: "preferences-system-windows".into(),
                is_action: true,
            });
        }
        items
    }

    fn notif_entries(filter: &str) -> Vec<DesktopApp> {
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.local/state/atlantis_notifs.json");
        let mut items = Vec::new();
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(serde_json::Value::Array(list)) = serde_json::from_str(&content) {
                for v in list {
                    let app = v.get("app").and_then(|s| s.as_str()).unwrap_or("App");
                    let summary = v.get("summary").and_then(|s| s.as_str()).unwrap_or("");
                    let body = v.get("body").and_then(|s| s.as_str()).unwrap_or("");
                    let title = if summary.is_empty() {
                        app.to_string()
                    } else {
                        summary.to_string()
                    };
                    let hay = format!("{app} {summary} {body}").to_lowercase();
                    if !filter.is_empty() && !hay.contains(filter) {
                        continue;
                    }
                    let copy_text = if body.is_empty() { summary } else { body };
                    let esc = copy_text.replace('\'', "'\\''");
                    items.push(DesktopApp {
                        name: title,
                        exec: format!("printf '%s' '{esc}' | wl-copy"),
                        comment: format!(
                            "{app} · {}",
                            if body.is_empty() {
                                "Enter to copy"
                            } else {
                                body
                            }
                        ),
                        icon: "preferences-desktop-notification".into(),
                        is_action: true,
                    });
                }
            }
        }
        items.push(DesktopApp {
            name: if items.is_empty() {
                "No recent notifications".into()
            } else {
                "Clear all notifications".into()
            },
            exec: "echo 'notifs clear' > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
            comment: "Clear saved notification history".into(),
            icon: "edit-clear".into(),
            is_action: true,
        });
        items
    }

    fn tray_entries(filter: &str) -> Vec<DesktopApp> {
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.local/state/atlantis_tray.json");
        let tray_bin = crate::tray::tray_script_path()
            .unwrap_or_else(|| format!("{home}/.local/bin/atlantis-tray.py"));
        let mut items = Vec::new();
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(serde_json::Value::Array(list)) = serde_json::from_str(&content) {
                for v in list {
                    let title = v
                        .get("title")
                        .and_then(|s| s.as_str())
                        .or_else(|| v.get("id").and_then(|s| s.as_str()))
                        .unwrap_or("Tray App")
                        .to_string();
                    if !filter.is_empty() && !title.to_lowercase().contains(filter) {
                        continue;
                    }
                    let service = v
                        .get("service")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string();
                    let obj_path = v
                        .get("path")
                        .and_then(|s| s.as_str())
                        .unwrap_or("/StatusNotifierItem")
                        .to_string();
                    let icon = v
                        .get("icon_name")
                        .and_then(|s| s.as_str())
                        .unwrap_or("application-x-executable")
                        .to_string();
                    let status = v.get("status").and_then(|s| s.as_str()).unwrap_or("Active");
                    if service.is_empty() {
                        continue;
                    }
                    let svc_esc = service.replace('\'', "'\\''");
                    let path_esc = obj_path.replace('\'', "'\\''");
                    items.push(DesktopApp {
                        name: title,
                        exec: format!(
                            "\"{tray_bin}\" activate '{svc_esc}' '{path_esc}'"
                        ),
                        comment: format!("{status} · Enter to activate"),
                        icon,
                        is_action: true,
                    });
                }
            }
        }
        if items.is_empty() {
            items.push(DesktopApp {
                name: "No tray apps registered".into(),
                exec: format!("\"{tray_bin}\" daemon &"),
                comment: "Background SNI watcher active — start Discord/Steam/OBS".into(),
                icon: "preferences-desktop-notification".into(),
                is_action: true,
            });
        }
        items
    }

    fn keybind_entries(filter: &str) -> Vec<DesktopApp> {
        let mut items = Vec::new();
        if let Ok(out) = Command::new("hyprctl").args(["binds", "-j"]).output() {
            if out.status.success() {
                if let Ok(serde_json::Value::Array(list)) = serde_json::from_slice(&out.stdout) {
                    for b in list {
                        let key = b.get("key").and_then(|v| v.as_str()).unwrap_or("");
                        if key.is_empty() {
                            continue;
                        }
                        let mask = b.get("modmask").and_then(|v| v.as_u64()).unwrap_or(0);
                        let mut mods = Vec::new();
                        if mask & 64 != 0 {
                            mods.push("Super");
                        }
                        if mask & 4 != 0 {
                            mods.push("Ctrl");
                        }
                        if mask & 8 != 0 {
                            mods.push("Alt");
                        }
                        if mask & 1 != 0 {
                            mods.push("Shift");
                        }
                        let combo = if mods.is_empty() {
                            key.to_string()
                        } else {
                            format!("{}+{}", mods.join("+"), key)
                        };
                        let disp = b.get("dispatcher").and_then(|v| v.as_str()).unwrap_or("");
                        let arg = b.get("arg").and_then(|v| v.as_str()).unwrap_or("");
                        let desc = b.get("description").and_then(|v| v.as_str()).unwrap_or("");
                        let comment = if !desc.is_empty() {
                            desc.to_string()
                        } else if arg.is_empty() {
                            disp.to_string()
                        } else {
                            format!("{disp} {arg}")
                        };
                        if !filter.is_empty()
                            && !combo.to_lowercase().contains(filter)
                            && !comment.to_lowercase().contains(filter)
                        {
                            continue;
                        }
                        let combo_esc = combo.replace('\'', "'\\''");
                        items.push(DesktopApp {
                            name: combo,
                            exec: format!("wl-copy '{combo_esc}'"),
                            comment,
                            icon: "input-keyboard".into(),
                            is_action: true,
                        });
                    }
                }
            }
        }
        if items.is_empty() {
            items.push(DesktopApp {
                name: "No matching keybinds".into(),
                exec: "true".into(),
                comment: "Type >keys <term> to filter live Hyprland binds".into(),
                icon: "input-keyboard".into(),
                is_action: true,
            });
        }
        items
    }

    fn todo_entries(raw_arg: &str) -> Vec<DesktopApp> {
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.local/state/todos.json");
        let mut items = Vec::new();
        let trimmed = raw_arg.trim();
        if !trimmed.is_empty() {
            items.push(DesktopApp {
                name: format!("Add task: {trimmed}"),
                exec: format!("__atlantis_todo_add__:{trimmed}"),
                comment: "Enter saves directly to ~/.local/state/todos.json".into(),
                icon: "checkbox-checked".into(),
                is_action: true,
            });
        }
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(arr) = val.get("tasks").and_then(|v| v.as_array()) {
                    for t in arr.iter().take(10) {
                        let text = t.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let done = t.get("done").and_then(|v| v.as_bool()).unwrap_or(false);
                        if text.is_empty() {
                            continue;
                        }
                        items.push(DesktopApp {
                            name: if done {
                                format!("[done] {text}")
                            } else {
                                text.to_string()
                            },
                            exec: "echo todo > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                            comment: "Enter opens Tasks panel".into(),
                            icon: "emblem-ok-symbolic".into(),
                            is_action: true,
                        });
                    }
                }
            }
        }
        if items.is_empty() {
            items.push(DesktopApp {
                name: "Open Tasks Panel".into(),
                exec: "echo todo > \"$XDG_RUNTIME_DIR/atlantis.fifo\"".into(),
                comment: "Type >todo <task> to quick-add from keyboard".into(),
                icon: "checkbox-checked".into(),
                is_action: true,
            });
        }
        items
    }

    fn refilter(&mut self) {
        self.filtered.clear();
        let q = self.query.trim().to_lowercase();

        if let Some(ans) = Self::eval_math(&self.query) {
            self.filtered.push(SearchResult::Calc {
                expr: self.query.trim().to_string(),
                value: ans,
            });
        }

        if let Some(rest) = q
            .strip_prefix(">clip")
            .or_else(|| q.strip_prefix("clip "))
            .or_else(|| if q == "clip" { Some("") } else { None })
        {
            for item in Self::clipboard_entries(rest.trim()) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(rest) = q
            .strip_prefix(">wall")
            .or_else(|| q.strip_prefix("wall "))
            .or_else(|| if q == "wall" { Some("") } else { None })
        {
            for item in Self::wallpaper_entries(rest.trim()) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(rest) = q
            .strip_prefix(">tray")
            .or_else(|| q.strip_prefix("tray "))
            .or_else(|| if q == "tray" { Some("") } else { None })
        {
            for item in Self::tray_entries(rest.trim()) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(rest) = q
            .strip_prefix(">notif")
            .or_else(|| q.strip_prefix("notifs "))
            .or_else(|| if q == "notifs" { Some("") } else { None })
        {
            for item in Self::notif_entries(rest.trim()) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(rest) = q
            .strip_prefix(">win")
            .or_else(|| q.strip_prefix("win "))
            .or_else(|| {
                if q == "win" || q == "windows" {
                    Some("")
                } else {
                    None
                }
            })
        {
            for item in Self::window_entries(rest.trim()) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(rest) = q
            .strip_prefix(">keys")
            .or_else(|| q.strip_prefix(">binds"))
            .or_else(|| q.strip_prefix("keys "))
            .or_else(|| {
                if q == "keys" || q == "binds" {
                    Some("")
                } else {
                    None
                }
            })
        {
            for item in Self::keybind_entries(rest.trim()) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(raw_rest) = self
            .query
            .trim()
            .strip_prefix(">todo")
            .or_else(|| self.query.trim().strip_prefix(">task"))
            .or_else(|| self.query.trim().strip_prefix("todo "))
        {
            for item in Self::todo_entries(raw_rest) {
                self.filtered.push(SearchResult::App(item));
            }
        } else if let Some(cmd_q) = q.strip_prefix('>') {
            let cq = cmd_q.trim();
            for act in Self::system_actions() {
                if cq.is_empty() || act.name.to_lowercase().contains(cq) {
                    self.filtered.push(SearchResult::App(act));
                }
            }
        } else {
            let mut scored: Vec<(i32, &DesktopApp)> = self
                .apps
                .iter()
                .filter_map(|app| {
                    let nl = app.name.to_lowercase();
                    let freq_boost = (*self.freq.get(&app.name).unwrap_or(&0) as i32) * 10;
                    if q.is_empty() {
                        Some((freq_boost, app))
                    } else if nl.starts_with(&q) {
                        Some((1000 + freq_boost, app))
                    } else if nl.contains(&q) {
                        Some((500 + freq_boost, app))
                    } else if app.comment.to_lowercase().contains(&q) {
                        Some((200 + freq_boost, app))
                    } else {
                        None
                    }
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
            for (_, app) in scored.into_iter() {
                self.filtered.push(SearchResult::App(app.clone()));
            }
        }

        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.static_dirty = true;
        self.overlay_dirty = true;
        let ty = LIST_Y + ROW_H * 0.5;
        self.sel_y_spring.set_target(ty);
        self.sel_y_spring.snap_to_target();
    }

    fn activate_selected(&mut self) {
        let Some(item) = self.filtered.get(self.selected_idx).cloned() else {
            return;
        };
        match item {
            SearchResult::Calc { value, .. } => {
                let _ = Command::new("wl-copy").arg(&value).spawn();
                self.close();
            }
            SearchResult::App(app) => {
                if let Some(task_text) = app.exec.strip_prefix("__atlantis_todo_add__:") {
                    let task_text = task_text.trim();
                    if !task_text.is_empty() {
                        let home = std::env::var("HOME").unwrap_or_default();
                        let dir = format!("{home}/.local/state");
                        let _ = std::fs::create_dir_all(&dir);
                        let path = format!("{dir}/todos.json");
                        let mut val = std::fs::read_to_string(&path)
                            .ok()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                            .unwrap_or_else(
                                || serde_json::json!({ "lastResetDate": "", "tasks": [] }),
                            );
                        if let Some(arr) = val.get_mut("tasks").and_then(|v| v.as_array_mut()) {
                            arr.push(serde_json::json!({
                                "text": task_text,
                                "done": false,
                                "type": "general",
                                "lastCompletedDate": ""
                            }));
                        }
                        if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                            let _ = std::fs::write(&path, pretty);
                        }
                    }
                    self.close();
                    return;
                }
                *self.freq.entry(app.name.clone()).or_insert(0) += 1;
                self.save_freq();
                let _ = Command::new("sh").args(["-c", &app.exec]).spawn();
                self.close();
            }
        }
    }

    fn search_pills(&self, l: &LauncherLayout) -> SearchPills {
        let q = self.query.trim().to_lowercase();
        let is_clip = q.starts_with(">clip") || q == "clip" || q.starts_with("clip ");
        let is_wall = q.starts_with(">wall") || q == "wall" || q.starts_with("wall ");
        let is_tray = q.starts_with(">tray") || q == "tray" || q.starts_with("tray ");
        let is_notif = q.starts_with(">notif") || q == "notifs" || q.starts_with("notifs ");
        let is_win = q.starts_with(">win") || q == "win" || q == "windows" || q.starts_with("win ");
        let is_keys = q.starts_with(">keys")
            || q.starts_with(">binds")
            || q == "keys"
            || q == "binds"
            || q.starts_with("keys ");
        let is_todo = q.starts_with(">todo") || q.starts_with(">task") || q.starts_with("todo ");
        let is_actions_mode = q.starts_with('>');
        let is_calc_mode = Self::eval_math(&self.query).is_some();
        let mode_label = if is_clip {
            "Clip"
        } else if is_wall {
            "Wall"
        } else if is_tray {
            "Tray"
        } else if is_notif {
            "Notifs"
        } else if is_win {
            "Windows"
        } else if is_keys {
            "Keys"
        } else if is_todo {
            "Todo"
        } else if is_actions_mode {
            "Actions"
        } else if is_calc_mode {
            "Math"
        } else {
            "Apps"
        };
        let badge_s = format!("{} · {}", mode_label, self.filtered.len());
        let bw = self.font.measure_text(&badge_s, 13.0, FontWeight::SemiBold);
        let mode_hw = (bw * 0.5 + 12.0).max(38.0);
        let mode_cx = l.search_x + l.search_w - 16.0 - mode_hw;

        let det_lbl = "Details";
        let dw = self.font.measure_text(det_lbl, 13.0, FontWeight::SemiBold);
        let det_hw = (dw * 0.5 + 11.0).max(34.0);
        let det_cx = mode_cx - mode_hw - 6.0 - det_hw;

        let desc_lbl = "Desc";
        let dsw = self.font.measure_text(desc_lbl, 13.0, FontWeight::SemiBold);
        let desc_hw = (dsw * 0.5 + 10.0).max(27.0);
        let desc_cx = det_cx - det_hw - 6.0 - desc_hw;

        SearchPills {
            mode_cx,
            mode_hw,
            badge_s,
            det_cx,
            det_hw,
            det_lbl,
            desc_cx,
            desc_hw,
            desc_lbl,
        }
    }

    fn draw_item_icon(
        &self,
        buf: &mut [u8],
        app: &DesktopApp,
        center: (f32, f32),
        ink: [u8; 4],
        fade: f32,
    ) {
        if let Some(Some(cached)) = self.icon_cache.get(&app.icon) {
            Self::blit_rgba_rounded(
                buf,
                (self.width, self.height),
                &cached.icon,
                (ICON_SZ, ICON_SZ),
                center,
                10.0,
                fade,
            );
        } else {
            Self::draw_fallback_icon(
                &self.font,
                buf,
                (self.width, self.height),
                app,
                center,
                ink,
                true,
            );
        }
    }

    pub fn on_keyboard_event(&mut self, event: &KeyEvent, mods: Modifiers) -> bool {
        if !self.is_open {
            return false;
        }
        match event.keysym {
            Keysym::Escape => {
                self.close();
                true
            }
            Keysym::Return | Keysym::ISO_Enter | Keysym::KP_Enter => {
                self.activate_selected();
                true
            }
            Keysym::d | Keysym::D | Keysym::i | Keysym::I if mods.ctrl || mods.alt => {
                self.toggle_details();
                true
            }
            Keysym::e | Keysym::E if mods.ctrl || mods.alt => {
                self.toggle_descriptions();
                true
            }
            Keysym::u | Keysym::U if mods.ctrl => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.refilter();
                }
                true
            }
            Keysym::Down | Keysym::Tab => {
                if !self.filtered.is_empty() {
                    self.selected_idx = (self.selected_idx + 1) % self.filtered.len();
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::Up | Keysym::ISO_Left_Tab => {
                if !self.filtered.is_empty() {
                    self.selected_idx = if self.selected_idx == 0 {
                        self.filtered.len() - 1
                    } else {
                        self.selected_idx - 1
                    };
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::Page_Down => {
                if !self.filtered.is_empty() {
                    self.selected_idx =
                        (self.selected_idx + MAX_VISIBLE_ROWS).min(self.filtered.len() - 1);
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::Page_Up => {
                if !self.filtered.is_empty() {
                    self.selected_idx = self.selected_idx.saturating_sub(MAX_VISIBLE_ROWS);
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::BackSpace => {
                if !self.query.is_empty() {
                    if mods.ctrl {
                        Self::pop_word(&mut self.query);
                    } else {
                        self.query.pop();
                    }
                    self.refilter();
                }
                true
            }
            Keysym::Delete => {
                if !self.query.is_empty() {
                    self.query.pop();
                    self.refilter();
                }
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
                            self.query.push(ch);
                            pushed = true;
                        }
                    }
                    if pushed {
                        self.refilter();
                    }
                    pushed
                } else {
                    false
                }
            }
        }
    }

    fn hit_test_row(&self, lx: f32, ly: f32) -> Option<usize> {
        let l = self.layout();
        if lx < l.list_x || lx > l.list_x + l.list_w || ly < LIST_Y {
            return None;
        }
        let rel = ((ly - LIST_Y) / ROW_H).floor() as usize;
        if rel < MAX_VISIBLE_ROWS {
            let idx = self.scroll_offset + rel;
            if idx < self.filtered.len() {
                return Some(idx);
            }
        }
        None
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        if !self.is_open {
            return false;
        }
        let lx = event.position.0 as f32;
        let ly = event.position.1 as f32;
        self.cursor_pos = [lx / (self.width as f32), ly / (self.height as f32)];

        match event.kind {
            PointerEventKind::Enter { .. } => {
                self.is_hovered = true;
                self.hover_effects
            }
            PointerEventKind::Leave { .. } => {
                self.is_hovered = false;
                self.cursor_pos = [-10.0, -10.0];
                self.scroll_accum = 0.0;
                self.hover_effects
            }
            PointerEventKind::Motion { .. } => {
                self.is_hovered = true;
                let mut changed = false;
                if let Some(idx) = self.hit_test_row(lx, ly) {
                    if self.selected_idx != idx {
                        self.selected_idx = idx;
                        if self.show_details {
                            self.static_dirty = true;
                        }
                        let ty = self.target_sel_y();
                        self.sel_y_spring.set_target(ty);
                        if self.power_save {
                            self.sel_y_spring.snap_to_target();
                        }
                        self.overlay_dirty = true;
                        changed = true;
                    }
                }
                changed || !self.sel_y_spring.is_at_rest() || self.hover_effects
            }
            PointerEventKind::Press { button: 272, .. } => {
                if let Some(idx) = self.hit_test_row(lx, ly) {
                    self.selected_idx = idx;
                    self.activate_selected();
                    return true;
                }
                let l = self.layout();
                let p = self.search_pills(&l);
                let search_cy = l.search_y + l.search_h * 0.5;
                if (ly - search_cy).abs() <= 16.0 {
                    if (lx - p.desc_cx).abs() <= p.desc_hw {
                        self.toggle_descriptions();
                        return true;
                    }
                    if (lx - p.det_cx).abs() <= p.det_hw {
                        self.toggle_details();
                        return true;
                    }
                    if (lx - p.mode_cx).abs() <= p.mode_hw {
                        if self.query.trim().starts_with('>') {
                            self.query.clear();
                        } else {
                            self.query = ">".to_string();
                        }
                        self.refilter();
                        return true;
                    }
                }
                if self.show_details {
                    let d_cx = l.detail_x + l.detail_w * 0.5;
                    let btn_y = l.detail_y + 306.0;
                    if (lx - d_cx).abs() <= 82.0 && (ly - btn_y).abs() <= 20.0 {
                        self.activate_selected();
                        return true;
                    }
                }
                false
            }
            PointerEventKind::Axis { vertical, .. } => {
                let mut steps = 0i32;
                if vertical.discrete != 0 {
                    self.scroll_accum = 0.0;
                    steps = vertical.discrete.clamp(-3, 3);
                } else if vertical.absolute.abs() > 0.01 {
                    self.scroll_accum += vertical.absolute as f32;
                    while self.scroll_accum >= 12.0 {
                        self.scroll_accum -= 12.0;
                        steps += 1;
                    }
                    while self.scroll_accum <= -12.0 {
                        self.scroll_accum += 12.0;
                        steps -= 1;
                    }
                }
                let mut moved = false;
                while steps > 0 && self.selected_idx + 1 < self.filtered.len() {
                    self.selected_idx += 1;
                    steps -= 1;
                    moved = true;
                }
                while steps < 0 && self.selected_idx > 0 {
                    self.selected_idx -= 1;
                    steps += 1;
                    moved = true;
                }
                if moved {
                    self.ensure_selection_visible();
                }
                moved
            }
            _ => false,
        }
    }

    fn draw_search_icon(buf: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, col: [u8; 4]) {
        UIFont::draw_rounded_rect_stroke(buf, w, h, cx - 1.5, cy - 1.5, 5.5, 5.5, 5.5, 1.5, col);
        UIFont::draw_segment(
            buf,
            w,
            h,
            (cx + 2.8, cy + 2.8),
            (cx + 7.2, cy + 7.2),
            1.6,
            col,
        );
    }

    fn open_motion(&self) -> (f32, f32) {
        let t = self.open_spring.value.clamp(0.0, 1.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        (smooth, (1.0 - smooth) * 16.0)
    }

    fn static_state_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.width.hash(&mut h);
        self.height.hash(&mut h);
        self.query.hash(&mut h);
        self.scroll_offset.hash(&mut h);
        self.filtered.len().hash(&mut h);
        self.show_details.hash(&mut h);
        self.show_descriptions.hash(&mut h);
        if self.show_details {
            self.selected_idx.hash(&mut h);
            if let Some(SearchResult::App(app)) = self.filtered.get(self.selected_idx) {
                self.freq.get(&app.name).hash(&mut h);
                self.icon_cache
                    .get(&app.icon)
                    .is_some_and(|v| v.is_some())
                    .hash(&mut h);
            }
        }
        for slot in 0..MAX_VISIBLE_ROWS {
            if let Some(SearchResult::App(app)) = self.filtered.get(self.scroll_offset + slot) {
                app.name.hash(&mut h);
                self.icon_cache
                    .get(&app.icon)
                    .is_some_and(|v| v.is_some())
                    .hash(&mut h);
            }
        }
        self.effective_style_mode().to_bits().hash(&mut h);
        self.search_light_cached().hash(&mut h);
        self.panel_light_cached().hash(&mut h);
        self.detail_light_cached().hash(&mut h);
        self.pure_bw.hash(&mut h);
        self.accent_color.hash(&mut h);
        h.finish()
    }

    fn render_static_overlay(&mut self) {
        let req_len = (self.width * self.height * 4) as usize;
        if self.static_overlay.len() != req_len {
            self.static_overlay.resize(req_len, 0);
        }
        self.static_overlay.fill(0);

        let (fade_now, _) = self.open_motion();
        if !self.is_open && fade_now <= 0.005 {
            return;
        }
        // Render CPU overlay at full alpha and unshifted y=0; render_ui_overlay() blits with slide_y and GPU applies fade via tint.z
        let fade = 1.0f32;
        let slide_y = 0.0f32;

        self.drain_icon_channel();
        for slot in 0..MAX_VISIBLE_ROWS {
            if let Some(SearchResult::App(app)) = self.filtered.get(self.scroll_offset + slot) {
                let icon = app.icon.clone();
                self.ensure_icon_cached(&icon);
            }
        }
        if let Some(SearchResult::App(app)) = self.filtered.get(self.selected_idx) {
            let icon = app.icon.clone();
            self.ensure_icon_cached(&icon);
        }

        let search_light = self.search_light_cached();
        let panel_light = self.panel_light_cached();
        let detail_light = self.detail_light_cached();
        let l = self.layout();

        let (s_ink, s_dim, s_acc, s_shadow, _s_rim) = self.lens_palette(search_light, fade);
        let (ink, dim, acc, shadow, _rim) = self.lens_palette(panel_light, fade);
        let (d_ink, d_dim, d_acc, d_shadow, _d_rim) = self.lens_palette(detail_light, fade);

        let mut buf = std::mem::take(&mut self.static_overlay);

        // ── 1. SEARCH CAPSULE (ZERO BLUR + AIRY TRANSLUCENT GLASS WASH) ──────
        let search_wash = if search_light {
            [255, 255, 255, 96]
        } else {
            [8, 10, 16, 108]
        };
        let panel_wash = if panel_light {
            [255, 255, 255, 90]
        } else {
            [8, 10, 16, 102]
        };
        UIFont::draw_rounded_rect_fill(
            &mut buf,
            self.width,
            self.height,
            l.search_x + l.search_w * 0.5,
            l.search_y + l.search_h * 0.5 + slide_y,
            l.search_w * 0.5,
            l.search_h * 0.5,
            l.search_h * 0.5,
            search_wash,
        );
        UIFont::draw_rounded_rect_fill(
            &mut buf,
            self.width,
            self.height,
            l.panel_x + l.panel_w * 0.5,
            l.panel_y + l.panel_h * 0.5 + slide_y,
            l.panel_w * 0.5,
            l.panel_h * 0.5,
            PANEL_RADIUS,
            panel_wash,
        );
        if self.show_details {
            let detail_wash = if detail_light {
                [255, 255, 255, 90]
            } else {
                [8, 10, 16, 102]
            };
            UIFont::draw_rounded_rect_fill(
                &mut buf,
                self.width,
                self.height,
                l.detail_x + l.detail_w * 0.5,
                l.detail_y + l.detail_h * 0.5 + slide_y,
                l.detail_w * 0.5,
                l.detail_h * 0.5,
                PANEL_RADIUS,
                detail_wash,
            );
        }
        let search_cy = l.search_y + l.search_h * 0.5 + slide_y;
        Self::draw_search_icon(
            &mut buf,
            self.width,
            self.height,
            l.search_x + 30.0,
            search_cy,
            s_acc,
        );

        let p = self.search_pills(&l);

        let q_weight = FontWeight::SemiBold;
        let q_size = 16.0;
        let q_start = l.search_x + 52.0;
        let max_q_w = (p.desc_cx - p.desc_hw - 12.0 - q_start).max(120.0);
        let display_q = if self.query.is_empty() {
            self.truncate_text("Search apps, > commands, = math", max_q_w, q_size, q_weight)
        } else {
            self.truncate_text(&self.query, max_q_w, q_size, q_weight)
        };
        let q_col = if self.query.is_empty() { s_dim } else { s_ink };
        let q_end = self.font.draw_text_centered_y(
            &mut buf,
            self.width,
            self.height,
            &display_q,
            q_start,
            search_cy,
            q_size,
            q_col,
            s_shadow,
            q_weight,
        );
        if !self.query.is_empty() {
            UIFont::draw_rounded_rect_fill(
                &mut buf,
                self.width,
                self.height,
                q_end + 4.0,
                search_cy,
                1.2,
                10.0,
                0.6,
                s_acc,
            );
        }

        UIFont::draw_glass_pill(
            &mut buf,
            self.width,
            self.height,
            p.desc_cx,
            search_cy,
            p.desc_hw,
            13.0,
            13.0,
            if self.show_descriptions {
                [s_ink[0], s_ink[1], s_ink[2], (s_ink[3] as f32 * 0.14) as u8]
            } else {
                [s_ink[0], s_ink[1], s_ink[2], 12]
            },
            search_light,
            self.show_descriptions,
        );
        self.font.draw_text_centered(
            &mut buf,
            self.width,
            self.height,
            p.desc_lbl,
            p.desc_cx,
            search_cy,
            13.0,
            if self.show_descriptions { s_ink } else { s_dim },
            s_shadow,
            FontWeight::SemiBold,
        );

        UIFont::draw_glass_pill(
            &mut buf,
            self.width,
            self.height,
            p.det_cx,
            search_cy,
            p.det_hw,
            13.0,
            13.0,
            if self.show_details {
                [s_ink[0], s_ink[1], s_ink[2], (s_ink[3] as f32 * 0.14) as u8]
            } else {
                [s_ink[0], s_ink[1], s_ink[2], 12]
            },
            search_light,
            self.show_details,
        );
        self.font.draw_text_centered(
            &mut buf,
            self.width,
            self.height,
            p.det_lbl,
            p.det_cx,
            search_cy,
            13.0,
            if self.show_details { s_ink } else { s_dim },
            s_shadow,
            FontWeight::SemiBold,
        );

        UIFont::draw_glass_pill(
            &mut buf,
            self.width,
            self.height,
            p.mode_cx,
            search_cy,
            p.mode_hw,
            13.0,
            13.0,
            [s_ink[0], s_ink[1], s_ink[2], 12],
            search_light,
            false,
        );
        self.font.draw_text_centered(
            &mut buf,
            self.width,
            self.height,
            &p.badge_s,
            p.mode_cx,
            search_cy,
            13.0,
            s_ink,
            s_shadow,
            FontWeight::SemiBold,
        );

        // ── 2. CLEAN MINIMAL CRYSTAL APP ROWS (HIGHLIGHT COMPOSITED DYNAMICALLY) ──
        if self.filtered.is_empty() {
            self.font.draw_text_centered(
                &mut buf,
                self.width,
                self.height,
                "No matching apps",
                l.panel_x + l.panel_w * 0.5,
                l.panel_y + l.panel_h * 0.45 + slide_y,
                15.0,
                ink,
                shadow,
                FontWeight::Medium,
            );
        } else {
            for slot in 0..MAX_VISIBLE_ROWS {
                let idx = self.scroll_offset + slot;
                let Some(item) = self.filtered.get(idx) else {
                    break;
                };
                let ry = LIST_Y + ROW_H * 0.5 + (slot as f32) * ROW_H + slide_y;

                let icon_cx = l.list_x + 48.0;
                match item {
                    SearchResult::Calc { expr, value } => {
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            "=",
                            icon_cx,
                            ry,
                            20.0,
                            acc,
                            shadow,
                            FontWeight::Medium,
                        );
                        let res_s = format!("= {}", value);
                        let title = self.truncate_text(
                            &res_s,
                            (l.list_w - 200.0).max(160.0),
                            17.0,
                            FontWeight::Medium,
                        );
                        self.font.draw_text_centered_y(
                            &mut buf,
                            self.width,
                            self.height,
                            &title,
                            l.list_x + 78.0,
                            ry,
                            17.0,
                            ink,
                            shadow,
                            FontWeight::Medium,
                        );
                        if self.show_details {
                            let cw = self.font.measure_text(expr, 12.8, FontWeight::Medium);
                            self.font.draw_text_centered_y(
                                &mut buf,
                                self.width,
                                self.height,
                                expr,
                                l.list_x + l.list_w - 18.0 - cw,
                                ry,
                                12.8,
                                dim,
                                shadow,
                                FontWeight::Medium,
                            );
                        }
                    }
                    SearchResult::App(app) => {
                        self.draw_item_icon(&mut buf, app, (icon_cx, ry), ink, fade);

                        let right_reserve = if !self.show_details { 96.0 } else { 32.0 };
                        let avail_w = (l.list_w - 84.0 - right_reserve).max(120.0);
                        if self.show_descriptions && !app.comment.is_empty() {
                            let title =
                                self.truncate_text(&app.name, avail_w, 16.8, FontWeight::SemiBold);
                            self.font.draw_text_centered_y(
                                &mut buf,
                                self.width,
                                self.height,
                                &title,
                                l.list_x + 78.0,
                                ry - 9.5,
                                16.8,
                                ink,
                                shadow,
                                FontWeight::SemiBold,
                            );
                            let desc =
                                self.truncate_text(&app.comment, avail_w, 13.6, FontWeight::SemiBold);
                            self.font.draw_text_centered_y(
                                &mut buf,
                                self.width,
                                self.height,
                                &desc,
                                l.list_x + 78.0,
                                ry + 10.5,
                                13.6,
                                dim,
                                shadow,
                                FontWeight::SemiBold,
                            );
                        } else {
                            let title =
                                self.truncate_text(&app.name, avail_w, 16.0, FontWeight::SemiBold);
                            self.font.draw_text_centered_y(
                                &mut buf,
                                self.width,
                                self.height,
                                &title,
                                l.list_x + 78.0,
                                ry,
                                16.0,
                                ink,
                                shadow,
                                FontWeight::SemiBold,
                            );
                        }
                    }
                }
            }
        }

        // ── 3. QUIET FOOTER BAR ──────────────────────────────────────────────
        let foot = if self.filtered.len() > MAX_VISIBLE_ROWS {
            let start = self.scroll_offset + 1;
            let end = (self.scroll_offset + MAX_VISIBLE_ROWS).min(self.filtered.len());
            format!(
                "Enter Open  ·  Ctrl+D Details  ·  Ctrl+E Desc  ·  {}-{} / {}",
                start,
                end,
                self.filtered.len()
            )
        } else {
            "Enter Open  ·  Ctrl+D Details  ·  Ctrl+E Desc  ·  Esc Close".to_string()
        };
        self.font.draw_text_centered(
            &mut buf,
            self.width,
            self.height,
            &foot,
            l.panel_x + l.panel_w * 0.5,
            FOOTER_TEXT_Y + slide_y,
            13.2,
            [ink[0], ink[1], ink[2], (ink[3] as f32 * 0.90) as u8],
            shadow,
            FontWeight::SemiBold,
        );

        // ── 4. OPTIONAL TOGGLEABLE SIDE INSPECTOR CARD (DISABLED BY DEFAULT) ─
        if self.show_details {
            let d_cx = l.detail_x + l.detail_w * 0.5;
            if let Some(sel) = self.filtered.get(self.selected_idx) {
                match sel {
                    SearchResult::Calc { expr, value } => {
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            "=",
                            d_cx,
                            l.detail_y + 60.0 + slide_y,
                            36.0,
                            d_acc,
                            d_shadow,
                            FontWeight::Medium,
                        );
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            "Calculator",
                            d_cx,
                            l.detail_y + 104.0 + slide_y,
                            12.0,
                            d_acc,
                            d_shadow,
                            FontWeight::Medium,
                        );
                        let ans = self.truncate_text(
                            &format!("= {}", value),
                            l.detail_w - 40.0,
                            22.0,
                            FontWeight::Medium,
                        );
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            &ans,
                            d_cx,
                            l.detail_y + 140.0 + slide_y,
                            22.0,
                            d_ink,
                            d_shadow,
                            FontWeight::Medium,
                        );
                        let ex =
                            self.truncate_text(expr, l.detail_w - 44.0, 14.0, FontWeight::Medium);
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            &ex,
                            d_cx,
                            l.detail_y + 182.0 + slide_y,
                            14.0,
                            d_dim,
                            d_shadow,
                            FontWeight::Medium,
                        );
                        UIFont::draw_glass_pill(
                            &mut buf,
                            self.width,
                            self.height,
                            d_cx,
                            l.detail_y + 306.0 + slide_y,
                            78.0,
                            17.0,
                            17.0,
                            [d_ink[0], d_ink[1], d_ink[2], 32],
                            detail_light,
                            true,
                        );
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            "Copy",
                            d_cx,
                            l.detail_y + 306.0 + slide_y,
                            14.0,
                            d_ink,
                            d_shadow,
                            FontWeight::Medium,
                        );
                    }
                    SearchResult::App(app) => {
                        self.draw_item_icon(
                            &mut buf,
                            app,
                            (d_cx, l.detail_y + 58.0 + slide_y),
                            d_ink,
                            fade,
                        );
                        let kind = if app.is_action {
                            "System Action"
                        } else {
                            "Application"
                        };
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            kind,
                            d_cx,
                            l.detail_y + 102.0 + slide_y,
                            12.5,
                            d_ink,
                            d_shadow,
                            FontWeight::Medium,
                        );
                        let name = self.truncate_text(
                            &app.name,
                            l.detail_w - 38.0,
                            20.5,
                            FontWeight::SemiBold,
                        );
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            &name,
                            d_cx,
                            l.detail_y + 134.0 + slide_y,
                            20.5,
                            d_ink,
                            d_shadow,
                            FontWeight::SemiBold,
                        );
                        let desc_src = if app.comment.is_empty() {
                            if app.is_action {
                                "Execute system command"
                            } else {
                                "Launch installed desktop application"
                            }
                        } else {
                            app.comment.as_str()
                        };
                        let lines = self.wrap_text(
                            desc_src,
                            l.detail_w - 44.0,
                            13.5,
                            FontWeight::Medium,
                            3,
                        );
                        for (li, line) in lines.iter().enumerate() {
                            self.font.draw_text_centered(
                                &mut buf,
                                self.width,
                                self.height,
                                line,
                                d_cx,
                                l.detail_y + 172.0 + (li as f32) * 18.0 + slide_y,
                                13.5,
                                d_dim,
                                d_shadow,
                                FontWeight::Medium,
                            );
                        }
                        let count = *self.freq.get(&app.name).unwrap_or(&0);
                        let cmd_short = app
                            .exec
                            .split_whitespace()
                            .next()
                            .unwrap_or(&app.exec)
                            .rsplit('/')
                            .next()
                            .unwrap_or("");
                        let meta = if count > 0 {
                            format!("{}  ·  {}x launched", cmd_short, count)
                        } else {
                            cmd_short.to_string()
                        };
                        let meta_t =
                            self.truncate_text(&meta, l.detail_w - 44.0, 12.5, FontWeight::Medium);
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            &meta_t,
                            d_cx,
                            l.detail_y + 258.0 + slide_y,
                            12.5,
                            d_dim,
                            d_shadow,
                            FontWeight::Medium,
                        );

                        UIFont::draw_glass_pill(
                            &mut buf,
                            self.width,
                            self.height,
                            d_cx,
                            l.detail_y + 306.0 + slide_y,
                            78.0,
                            17.0,
                            17.0,
                            [d_ink[0], d_ink[1], d_ink[2], 32],
                            detail_light,
                            true,
                        );
                        let cta = if app.is_action { "Run" } else { "Open" };
                        self.font.draw_text_centered(
                            &mut buf,
                            self.width,
                            self.height,
                            cta,
                            d_cx,
                            l.detail_y + 306.0 + slide_y,
                            13.5,
                            d_ink,
                            d_shadow,
                            FontWeight::SemiBold,
                        );
                    }
                }
            }
        }

        self.static_overlay = buf;
    }

    fn render_ui_overlay(&mut self) {
        let req_len = (self.width * self.height * 4) as usize;
        let (open_fade, slide_y) = self.open_motion();
        if !self.is_open && open_fade <= 0.005 {
            if self.overlay_buffer.len() != req_len {
                self.overlay_buffer.resize(req_len, 0);
            }
            self.overlay_buffer.fill(0);
            return;
        }
        let fade = 1.0f32;

        let skey = self.static_state_key();
        if self.static_dirty || self.static_overlay.len() != req_len || skey != self.last_static_key
        {
            self.render_static_overlay();
            self.static_dirty = false;
            self.last_static_key = self.static_state_key();
        }

        if self.overlay_buffer.len() != req_len {
            self.overlay_buffer.resize(req_len, 0);
        }
        let dy = slide_y.round() as isize;
        let row_bytes = (self.width as usize) * 4;
        let h_rows = self.height as isize;
        if dy == 0 {
            self.overlay_buffer.copy_from_slice(&self.static_overlay);
        } else {
            self.overlay_buffer.fill(0);
            for y in 0..h_rows {
                let dst_y = y + dy;
                if dst_y >= 0 && dst_y < h_rows {
                    let src_off = (y as usize) * row_bytes;
                    let dst_off = (dst_y as usize) * row_bytes;
                    self.overlay_buffer[dst_off..dst_off + row_bytes]
                        .copy_from_slice(&self.static_overlay[src_off..src_off + row_bytes]);
                }
            }
        }

        if !self.filtered.is_empty()
            && self.selected_idx >= self.scroll_offset
            && self.selected_idx < self.scroll_offset + MAX_VISIBLE_ROWS
        {
            let l = self.layout();
            let panel_light = self.panel_light_cached();
            let (_, _, acc, shadow, _) = self.lens_palette(panel_light, fade);
            let sel_y = self.sel_y_spring.value.clamp(
                LIST_Y + ROW_H * 0.5,
                LIST_Y + ROW_H * (MAX_VISIBLE_ROWS as f32 - 0.5),
            ) + slide_y;
            let mut buf = std::mem::take(&mut self.overlay_buffer);
            if self.effective_style_mode() < 1.5 || self.power_save {
                let tone = if panel_light { 0 } else { 255 };
                UIFont::draw_rounded_rect_fill(
                    &mut buf,
                    self.width,
                    self.height,
                    l.list_x + l.list_w * 0.5,
                    sel_y,
                    l.list_w * 0.5 - 10.0,
                    ROW_H * 0.5 - 4.0,
                    ROW_RADIUS,
                    [tone, tone, tone, (30.0 * fade) as u8],
                );
            }
            let sel_speed = (self.sel_y_spring.velocity / 550.0).abs().min(1.0);
            UIFont::draw_rounded_rect_fill(
                &mut buf,
                self.width,
                self.height,
                l.list_x + 19.0,
                sel_y,
                (1.6 - 0.30 * sel_speed).max(1.1),
                11.0 + 6.5 * sel_speed,
                1.6,
                acc,
            );
            if !self.show_details {
                if let Some(item) = self.filtered.get(self.selected_idx) {
                    let cta = match item {
                        SearchResult::Calc { .. } => "Copy",
                        SearchResult::App(app) => {
                            if app.is_action {
                                "Run"
                            } else {
                                "Open"
                            }
                        }
                    };
                    let cw = self.font.measure_text(cta, 13.4, FontWeight::SemiBold);
                    self.font.draw_text_centered_y(
                        &mut buf,
                        self.width,
                        self.height,
                        cta,
                        l.list_x + l.list_w - 26.0 - cw,
                        sel_y,
                        13.4,
                        acc,
                        shadow,
                        FontWeight::SemiBold,
                    );
                }
            }
            self.overlay_buffer = buf;
        }
    }

    pub fn draw(&mut self) -> bool {
        let (fade, slide_y) = self.open_motion();
        if !self.is_open && fade <= 0.005 {
            self.overlay_dirty = false;
            if let Some(r) = &mut self.renderer {
                self.overlay_buffer.fill(0);
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
                let _ = r.render(&[]);
            }
            return false;
        }

        let motion_sliding = !self.open_spring.is_at_rest();
        let dirty = self.overlay_dirty
            || self.static_dirty
            || motion_sliding
            || self.static_state_key() != self.last_static_key;
        if dirty {
            self.render_ui_overlay();
            self.overlay_dirty = false;
        }

        let eff_style = self.effective_style_mode();
        let w_total = self.width as f32;
        let h_total = self.height as f32;
        let l = self.layout();
        let search_light = if self.search_light_cached() { 1.0 } else { 0.0 };
        let panel_light = if self.panel_light_cached() { 1.0 } else { 0.0 };
        let detail_light = if self.detail_light_cached() { 1.0 } else { 0.0 };
        let (px, py) = if self.hover_effects && self.is_hovered {
            (self.cursor_pos[0], self.cursor_pos[1])
        } else {
            (-10.0, -10.0)
        };

        // Pack the moving lens center relative to the panel so the open
        // animation moves both together. Empty lists have no lens.
        let selection_y = self.sel_y_spring.value.clamp(
            LIST_Y + ROW_H * 0.5,
            LIST_Y + ROW_H * (MAX_VISIBLE_ROWS as f32 - 0.5),
        ) - l.panel_y
            - l.panel_h * 0.5;
        // Lock the moving glass lens center to sel_y_spring so it stays
        // synced with the CPU accent bar while velocity drives gel stretch.
        let velocity = self.sel_y_spring.velocity;
        let vel_norm = (velocity / 500.0).clamp(-1.0, 1.0);
        let stretch = 4.5 * (velocity / 650.0).tanh().abs();
        let max_lens_y = (l.panel_h * 0.5 - 16.0 - (ROW_H * 0.5 - 4.0 + stretch)).max(0.0);
        let lens_center_y = selection_y.clamp(-max_lens_y, max_lens_y);
        let list_type = if self.filtered.is_empty() {
            27.0
        } else {
            27.25
        };

        let mut surfaces = vec![
            GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(Shape::Capsule)
                .bounds(
                    l.search_x / w_total,
                    (l.search_y + slide_y) / h_total,
                    l.search_w / w_total,
                    l.search_h / h_total,
                )
                .curvature(24.0)
                .bevel(13.0)
                .refraction(16.0)
                .dispersion(0.11)
                .blur(self.blur_radius)
                .specular(1.25)
                .fresnel(0.60)
                .style_mode(eff_style)
                .deformation(vel_norm)
                .tint(0.0, 0.0, fade, search_light)
                .element_type(27.0)
                .pointer_pos(px, py),
            GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(Shape::RoundedRectangle {
                    radius: PANEL_RADIUS,
                })
                .bounds(
                    l.panel_x / w_total,
                    (l.panel_y + slide_y) / h_total,
                    l.panel_w / w_total,
                    l.panel_h / h_total,
                )
                .curvature(ROW_H * 0.5 - 4.0 + stretch)
                .bevel(15.0)
                .refraction(18.0)
                .dispersion(0.12)
                .blur(self.blur_radius)
                .specular(1.20)
                .fresnel(0.60)
                .style_mode(eff_style)
                .deformation(vel_norm)
                .tint(
                    lens_center_y,
                    l.list_w * 0.5 - 10.0 - stretch * 0.6,
                    fade,
                    panel_light,
                )
                .element_type(list_type)
                .pointer_pos(px, py),
        ];

        if self.show_details {
            surfaces.push(
                GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::RoundedRectangle {
                        radius: PANEL_RADIUS,
                    })
                    .bounds(
                        l.detail_x / w_total,
                        (l.detail_y + slide_y) / h_total,
                        l.detail_w / w_total,
                        l.detail_h / h_total,
                    )
                    .curvature(24.0)
                    .bevel(15.0)
                    .refraction(18.0)
                    .dispersion(0.12)
                    .blur(self.blur_radius)
                    .specular(1.20)
                    .fresnel(0.60)
                    .style_mode(eff_style)
                    .tint(0.0, 0.0, fade, detail_light)
                    .element_type(27.0)
                    .pointer_pos(px, py),
            );
        }

        if let Some(r) = &mut self.renderer {
            if dirty {
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
            }
            let _ = r.render(&surfaces);
        }
        false
    }
}

fn eval_expr_add_sub(s: &str) -> Option<f64> {
    let mut terms = Vec::new();
    let mut ops = Vec::new();
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if (bytes[i] == b'+' || bytes[i] == b'-') && i > start {
            terms.push(eval_expr_mul_div(&s[start..i])?);
            ops.push(bytes[i]);
            start = i + 1;
        }
    }
    terms.push(eval_expr_mul_div(&s[start..])?);
    let mut acc = terms[0];
    for (idx, &op) in ops.iter().enumerate() {
        if op == b'+' {
            acc += terms[idx + 1];
        } else {
            acc -= terms[idx + 1];
        }
    }
    Some(acc)
}

fn eval_expr_mul_div(s: &str) -> Option<f64> {
    let mut factors = Vec::new();
    let mut ops = Vec::new();
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if (bytes[i] == b'*' || bytes[i] == b'/') && i > start {
            factors.push(s[start..i].parse::<f64>().ok()?);
            ops.push(bytes[i]);
            start = i + 1;
        }
    }
    factors.push(s[start..].parse::<f64>().ok()?);
    let mut acc = factors[0];
    for (idx, &op) in ops.iter().enumerate() {
        if op == b'*' {
            acc *= factors[idx + 1];
        } else {
            if factors[idx + 1].abs() < 1e-12 {
                return None;
            }
            acc /= factors[idx + 1];
        }
    }
    Some(acc)
}
