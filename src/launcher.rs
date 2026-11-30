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
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
    LayerSurfaceData,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const LAUNCHER_W: u32 = 640;
pub const LAUNCHER_H: u32 = 424;
const SEARCH_CARD_X: f32 = 40.0;
const SEARCH_CARD_W: f32 = 560.0;
const SEARCH_CARD_Y: f32 = 2.0;
const SEARCH_CARD_H: f32 = 52.0;

const HERO_Y: f32 = 68.0;
const HERO_H: f32 = 108.0;
const HERO_MARGIN: f32 = 16.0;
const HERO_GAP: f32 = 16.0;
const HERO_W: f32 = 140.0;

const BENTO_Y: f32 = 192.0;
const BENTO_COL_W: f32 = 296.0;
const BENTO_ROW_H: f32 = 56.0;
const BENTO_ROW_GAP: f32 = 10.0;
const FOOTER_CY: f32 = 398.0;

const MAX_VISIBLE_ITEMS: usize = 10;
const SMALL_ICON_SZ: u32 = 28;
const LARGE_ICON_SZ: u32 = 52;

type LensColors = ([u8; 4], [u8; 4], [u8; 4], [u8; 4], [u8; 4]);

#[derive(Clone, Copy)]
struct SlotLayout {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    is_hero: bool,
    is_calc_wide: bool,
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
    small: Vec<u8>, // 28x28 RGBA
    large: Vec<u8>, // 52x52 RGBA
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
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub open_spring: Spring,
    pub panel_spring: Spring,
    pub style_mode: f32,
    pub theme_mode: u32,
    /// Customizable accent color (RGB). Default: Apple-blue [18, 108, 224].
    pub accent_color: [u8; 3],
    /// When true, primary text uses exact #000 / #FFF.
    pub pure_bw: bool,
    pub blur_radius: f32,
    pub anim_speed: f32,
    pub is_wallpaper_light: bool,
    pub wallpaper_crop: Option<Vec<u8>>,

    pub font: UIFont,
    pub overlay_buffer: Vec<u8>,
    pub cursor_pos: [f32; 2],
    pub needs_redraw: bool,
    pub needs_input_region_update: bool,

    pub query: String,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub apps: Vec<DesktopApp>,
    pub freq: HashMap<String, u32>,
    filtered: Vec<SearchResult>,
    icon_cache: HashMap<String, Option<CachedIcon>>,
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
        let pos_x = (1920 - width as i32) / 2;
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
            app_backdrop_solid: true,
            power_save: false,
            open_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 380.0,
                    damping: 33.0,
                    mass: 0.75,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            ),
            panel_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 240.0,
                    damping: 30.0,
                    mass: 1.05,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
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
            font: UIFont::new(),
            overlay_buffer: Vec::new(),
            cursor_pos: [-1.0, -1.0],
            needs_redraw: false,
            needs_input_region_update: true,
            query: String::new(),
            selected_idx: 0,
            scroll_offset: 0,
            apps,
            freq,
            filtered: Vec::new(),
            icon_cache: HashMap::new(),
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
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        self.is_wallpaper_light =
            WallpaperManager::is_buffer_light_hysteresis(&crop, self.is_wallpaper_light);
        if let Some(r) = &mut self.renderer {
            r.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        if self.is_open {
            self.needs_redraw = true;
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

    pub fn open(&mut self) {
        self.is_open = true;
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
        if self.apps.is_empty() {
            self.apps = Self::scan_desktop_apps();
        }
        self.refilter();
        if self.open_spring.value < 0.02 && !self.power_save {
            self.open_spring.value = 0.02;
        }
        self.open_spring.set_target(1.0);
        self.panel_spring.set_target(1.0);
        if let Some(ls) = &self.layer_surface {
            ls.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        }
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    fn is_calc_at_scroll(&self) -> bool {
        matches!(
            self.filtered.get(self.scroll_offset),
            Some(SearchResult::Calc { .. })
        )
    }

    fn max_visible_count(&self) -> usize {
        if self.is_calc_at_scroll() {
            7
        } else {
            MAX_VISIBLE_ITEMS
        }
    }

    fn ensure_selection_visible(&mut self) {
        let max_vis = self.max_visible_count();
        if self.filtered.is_empty() {
            self.selected_idx = 0;
            self.scroll_offset = 0;
            return;
        }
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + max_vis {
            self.scroll_offset = self.selected_idx + 1 - max_vis;
        }
    }

    fn slot_layout(&self, slot: usize, slide_y: f32) -> Option<SlotLayout> {
        let is_calc = self.is_calc_at_scroll();
        let max_vis = if is_calc { 7 } else { MAX_VISIBLE_ITEMS };
        let visible_count = self
            .filtered
            .len()
            .saturating_sub(self.scroll_offset)
            .min(max_vis);
        if slot >= visible_count {
            return None;
        }
        let hero_cap = if is_calc { 1 } else { 4.min(visible_count) };
        if slot < hero_cap {
            if is_calc {
                return Some(SlotLayout {
                    x: SEARCH_CARD_X,
                    y: HERO_Y + slide_y,
                    w: SEARCH_CARD_W,
                    h: HERO_H - 12.0,
                    radius: 24.0,
                    is_hero: true,
                    is_calc_wide: true,
                });
            }
            let row_w = (hero_cap as f32) * HERO_W + (hero_cap.saturating_sub(1) as f32) * HERO_GAP;
            let start_x = ((self.width as f32) - row_w) * 0.5;
            return Some(SlotLayout {
                x: start_x + (slot as f32) * (HERO_W + HERO_GAP),
                y: HERO_Y + slide_y,
                w: HERO_W,
                h: HERO_H,
                radius: 22.0,
                is_hero: true,
                is_calc_wide: false,
            });
        }
        let bento_idx = slot - hero_cap;
        let col = bento_idx % 2;
        let row = bento_idx / 2;
        Some(SlotLayout {
            x: HERO_MARGIN + (col as f32) * (BENTO_COL_W + HERO_GAP),
            y: BENTO_Y + slide_y + (row as f32) * (BENTO_ROW_H + BENTO_ROW_GAP),
            w: BENTO_COL_W,
            h: BENTO_ROW_H,
            radius: 18.0,
            is_hero: false,
            is_calc_wide: false,
        })
    }

    fn lens_light(&self, cx: f32, cy: f32, hw: i32, hh: i32) -> bool {
        let base = self.effective_is_light();
        if self.theme_mode == 0 {
            crate::dock::DockWidget::region_is_light(
                self.wallpaper_crop.as_deref(),
                (self.width as usize, self.height as usize),
                (cx, cy),
                (hw, hh),
                base,
            )
        } else {
            base
        }
    }

    fn lens_palette(&self, lens_light: bool, alpha: f32) -> LensColors {
        let a = (255.0 * alpha) as u8;
        let ac = self.accent_color;
        let ink = if lens_light {
            if self.pure_bw {
                [0, 0, 0, a]
            } else {
                [10, 14, 24, a]
            }
        } else if self.pure_bw {
            [255, 255, 255, a]
        } else {
            [245, 247, 252, a]
        };
        let dim = if lens_light {
            if self.pure_bw {
                [0, 0, 0, (190.0 * alpha) as u8]
            } else {
                [42, 56, 76, (190.0 * alpha) as u8]
            }
        } else if self.pure_bw {
            [255, 255, 255, (195.0 * alpha) as u8]
        } else {
            [205, 218, 238, (195.0 * alpha) as u8]
        };
        let accent = if self.pure_bw {
            if lens_light {
                [0, 0, 0, (235.0 * alpha) as u8]
            } else if ac == [0, 0, 0] {
                [255, 255, 255, (235.0 * alpha) as u8]
            } else {
                [ac[0], ac[1], ac[2], (235.0 * alpha) as u8]
            }
        } else if lens_light {
            [ac[0], ac[1], ac[2], (235.0 * alpha) as u8]
        } else {
            let lr = (ac[0] as u16 + 97).min(255) as u8;
            let lg = (ac[1] as u16 + 82).min(255) as u8;
            let lb = (ac[2] as u16 + 31).min(255) as u8;
            [lr, lg, lb, (235.0 * alpha) as u8]
        };
        let is_liquid = self.effective_style_mode() >= 1.5;
        let shadow = crate::dock::DockWidget::optical_shadow(lens_light, is_liquid, alpha);
        let rim = if lens_light {
            [0, 0, 0, (36.0 * alpha) as u8]
        } else {
            [255, 255, 255, (52.0 * alpha) as u8]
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

    pub fn close(&mut self) {
        self.is_open = false;
        self.open_spring.set_target(0.0);
        self.panel_spring.set_target(0.0);
        if let Some(ls) = &self.layer_surface {
            ls.set_keyboard_interactivity(KeyboardInteractivity::None);
        }
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_open {
            region.add(0, 0, self.width as i32, self.height as i32);
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.open_spring.is_at_rest() || !self.panel_spring.is_at_rest();
            self.open_spring.snap_to_target();
            self.panel_spring.snap_to_target();
            if changed {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let eff_dt = (dt * self.anim_speed).clamp(0.0, 0.05);
        self.open_spring.update(eff_dt);
        self.panel_spring.update(eff_dt);
        if (self.open_spring.value - self.open_spring.target).abs() < 0.002
            && self.open_spring.velocity.abs() < 0.01
        {
            if !self.open_spring.is_at_rest() {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            self.open_spring.snap_to_target();
        }
        if (self.panel_spring.value - self.panel_spring.target).abs() < 0.002
            && self.panel_spring.velocity.abs() < 0.01
        {
            if !self.panel_spring.is_at_rest() {
                self.needs_redraw = true;
            }
            self.panel_spring.snap_to_target();
        }
        !self.open_spring.is_at_rest() || !self.panel_spring.is_at_rest()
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

    fn scan_desktop_apps() -> Vec<DesktopApp> {
        let mut seen = HashMap::new();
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

    fn find_icon_png(icon_name: &str) -> Option<PathBuf> {
        if icon_name.is_empty() {
            return None;
        }
        let p = Path::new(icon_name);
        if p.is_absolute() && p.exists() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "png" || ext == "jpg" || ext == "jpeg" {
                return Some(p.to_path_buf());
            }
            return None;
        }

        let home = std::env::var("HOME").unwrap_or_default();
        let bases = [
            format!("{}/.local/share/icons", home),
            format!("{}/.local/share/flatpak/exports/share/icons", home),
            "/var/lib/flatpak/exports/share/icons".to_string(),
            "/usr/share/icons".to_string(),
        ];
        let themes = ["hicolor", "Papirus", "Papirus-Dark", "Adwaita", "breeze"];
        let sizes = ["64x64", "48x48", "128x128", "256x256", "32x32"];

        for base in &bases {
            for theme in &themes {
                for sz in &sizes {
                    let cand =
                        PathBuf::from(format!("{}/{}/{}/apps/{}.png", base, theme, sz, icon_name));
                    if cand.exists() {
                        return Some(cand);
                    }
                }
            }
        }
        let pixmap = PathBuf::from(format!("/usr/share/pixmaps/{}.png", icon_name));
        if pixmap.exists() {
            return Some(pixmap);
        }

        let pix = PathBuf::from(format!("/usr/share/pixmaps/{}.png", icon_name));
        if pix.exists() {
            return Some(pix);
        }
        let pix_exact = PathBuf::from(format!("/usr/share/pixmaps/{}", icon_name));
        if pix_exact.exists()
            && pix_exact
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("png"))
                .unwrap_or(false)
        {
            return Some(pix_exact);
        }
        None
    }

    fn ensure_icon_cached(&mut self, icon_name: &str) {
        if icon_name.is_empty() || self.icon_cache.contains_key(icon_name) {
            return;
        }
        let loaded = Self::find_icon_png(icon_name).and_then(|path| {
            let img = image::open(path).ok()?;
            let small = img
                .resize_exact(
                    SMALL_ICON_SZ,
                    SMALL_ICON_SZ,
                    image::imageops::FilterType::Triangle,
                )
                .to_rgba8()
                .into_raw();
            let large = img
                .resize_exact(
                    LARGE_ICON_SZ,
                    LARGE_ICON_SZ,
                    image::imageops::FilterType::Triangle,
                )
                .to_rgba8()
                .into_raw();
            Some(CachedIcon { small, large })
        });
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
                FontWeight::Bold,
            );
        }
    }

    fn system_actions() -> Vec<DesktopApp> {
        vec![
            DesktopApp {
                name: "Control Center".into(),
                exec: "echo control > /tmp/liquid_island.fifo".into(),
                comment: "Open Atlantis Control Center".into(),
                icon: "preferences-system".into(),
                is_action: true,
            },
            DesktopApp {
                name: "Notifications".into(),
                exec: "echo notif > /tmp/liquid_island.fifo".into(),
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

    fn refilter(&mut self) {
        self.filtered.clear();
        let q = self.query.trim().to_lowercase();

        if let Some(ans) = Self::eval_math(&self.query) {
            self.filtered.push(SearchResult::Calc {
                expr: self.query.trim().to_string(),
                value: ans,
            });
        }

        if let Some(cmd_q) = q.strip_prefix('>') {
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
            for (_, app) in scored.into_iter().take(32) {
                self.filtered.push(SearchResult::App(app.clone()));
            }
        }

        if self.selected_idx >= self.filtered.len() {
            self.selected_idx = 0;
        }
        self.scroll_offset = 0;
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
                *self.freq.entry(app.name.clone()).or_insert(0) += 1;
                self.save_freq();
                let _ = Command::new("sh").args(["-c", &app.exec]).spawn();
                self.close();
            }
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
            Keysym::Return => {
                self.activate_selected();
                true
            }
            Keysym::Right | Keysym::Tab => {
                if !self.filtered.is_empty() {
                    self.selected_idx = (self.selected_idx + 1) % self.filtered.len();
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::Left | Keysym::ISO_Left_Tab => {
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
            Keysym::Down => {
                if !self.filtered.is_empty() {
                    let is_calc = self.is_calc_at_scroll();
                    let hero_cap = if is_calc { 1 } else { 4 };
                    let rel = self.selected_idx.saturating_sub(self.scroll_offset);
                    if rel < hero_cap {
                        let col = if is_calc { 0 } else { (rel / 2).min(1) };
                        let target =
                            (self.scroll_offset + hero_cap + col).min(self.filtered.len() - 1);
                        self.selected_idx = if target > self.selected_idx {
                            target
                        } else {
                            (self.selected_idx + 1) % self.filtered.len()
                        };
                    } else if self.selected_idx + 2 < self.filtered.len() {
                        self.selected_idx += 2;
                    } else if self.selected_idx + 1 < self.filtered.len() {
                        self.selected_idx += 1;
                    } else {
                        self.selected_idx = 0;
                    }
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::Up => {
                if !self.filtered.is_empty() {
                    let is_calc = self.is_calc_at_scroll();
                    let hero_cap = if is_calc { 1 } else { 4 };
                    let rel = self.selected_idx.saturating_sub(self.scroll_offset);
                    if rel >= hero_cap + 2 {
                        self.selected_idx -= 2;
                    } else if rel >= hero_cap {
                        let bento_col = rel - hero_cap;
                        self.selected_idx = if is_calc {
                            self.scroll_offset
                        } else {
                            (self.scroll_offset + bento_col * 2).min(self.filtered.len() - 1)
                        };
                    } else if self.selected_idx > 0 {
                        self.selected_idx = self.selected_idx.saturating_sub(1);
                    } else {
                        self.selected_idx = self.filtered.len() - 1;
                    }
                    self.ensure_selection_visible();
                }
                true
            }
            Keysym::BackSpace => {
                self.query.pop();
                self.refilter();
                true
            }
            _ => {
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

    fn hit_test_slot(&self, lx: f32, ly: f32) -> Option<usize> {
        let max_vis = self.max_visible_count();
        for slot in 0..max_vis {
            let Some(rect) = self.slot_layout(slot, 0.0) else {
                break;
            };
            if lx >= rect.x && lx <= rect.x + rect.w && ly >= rect.y && ly <= rect.y + rect.h {
                return Some(self.scroll_offset + slot);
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
            PointerEventKind::Motion { .. } => {
                if let Some(idx) = self.hit_test_slot(lx, ly) {
                    if self.selected_idx != idx {
                        self.selected_idx = idx;
                        return true;
                    }
                }
                false
            }
            PointerEventKind::Press { button: 272, .. } => {
                if let Some(idx) = self.hit_test_slot(lx, ly) {
                    self.selected_idx = idx;
                    self.activate_selected();
                    return true;
                }
                false
            }
            PointerEventKind::Axis { vertical, .. } => {
                let d = if vertical.discrete != 0 {
                    vertical.discrete
                } else if vertical.absolute > 0.5 {
                    1
                } else if vertical.absolute < -0.5 {
                    -1
                } else {
                    0
                };
                if d > 0 && self.selected_idx + 1 < self.filtered.len() {
                    self.selected_idx += 1;
                    self.ensure_selection_visible();
                    return true;
                } else if d < 0 && self.selected_idx > 0 {
                    self.selected_idx -= 1;
                    self.ensure_selection_visible();
                    return true;
                }
                false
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
        let raw = self.open_spring.value;
        let t = raw.clamp(0.0, 1.0);
        let fade = (t * t * (3.0 - 2.0 * t)).clamp(0.0, 1.0);
        let slide_y = ((1.0 - raw.clamp(0.0, 1.04)) * 14.0).clamp(-2.0, 14.0);
        (fade, slide_y)
    }

    fn render_ui_overlay(&mut self) {
        let req_len = (self.width * self.height * 4) as usize;
        if self.overlay_buffer.len() != req_len {
            self.overlay_buffer.resize(req_len, 0);
        }
        self.overlay_buffer.fill(0);
        let (fade, slide_y) = self.open_motion();
        if fade <= 0.005 {
            return;
        }

        let max_vis = self.max_visible_count();
        let mut icons_to_cache = Vec::new();
        for slot in 0..max_vis {
            if let Some(SearchResult::App(app)) = self.filtered.get(self.scroll_offset + slot) {
                icons_to_cache.push(app.icon.clone());
            }
        }
        if let Some(SearchResult::App(app)) = self.filtered.get(self.selected_idx) {
            icons_to_cache.push(app.icon.clone());
        }
        for name in icons_to_cache {
            self.ensure_icon_cached(&name);
        }

        let is_liquid = self.effective_style_mode() >= 1.5;

        // ── 1. COMMAND CAPSULE (floating top spotlight bar) ─────────────────
        let cap_cx = SEARCH_CARD_X + SEARCH_CARD_W * 0.5;
        let cap_y = SEARCH_CARD_Y + slide_y;
        let cap_cy = cap_y + SEARCH_CARD_H * 0.5;
        let cap_light = self.lens_light(cap_cx, SEARCH_CARD_Y + SEARCH_CARD_H * 0.5, 250, 24);
        let (cap_ink, cap_dim, cap_acc, cap_shadow, cap_rim) = self.lens_palette(cap_light, fade);
        let cap_scrim = crate::dock::DockWidget::optical_scrim(cap_light, is_liquid, fade);

        {
            let mut buf_vec = std::mem::take(&mut self.overlay_buffer);
            let buf = &mut buf_vec[..];

            if cap_scrim[3] > 0 {
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cap_cx,
                    cap_cy,
                    SEARCH_CARD_W * 0.5 - 1.0,
                    SEARCH_CARD_H * 0.5 - 1.0,
                    SEARCH_CARD_H * 0.5 - 1.0,
                    cap_scrim,
                );
            }

            Self::draw_search_icon(
                buf,
                self.width,
                self.height,
                SEARCH_CARD_X + 26.0,
                cap_cy,
                cap_acc,
            );

            let mode_label = if self.query.trim().starts_with('>') {
                "Actions"
            } else if Self::eval_math(&self.query).is_some() {
                "Math"
            } else {
                "Apps"
            };
            let badge_s = format!("{} · {}", mode_label, self.filtered.len());
            let bw = self.font.measure_text(&badge_s, 11.0, FontWeight::SemiBold);
            let pill_hw = (bw * 0.5 + 11.0).max(34.0);
            let pill_cx = SEARCH_CARD_X + SEARCH_CARD_W - 14.0 - pill_hw;
            let pill_bg = if cap_light {
                [0, 0, 0, (18.0 * fade) as u8]
            } else {
                [255, 255, 255, (26.0 * fade) as u8]
            };

            let q_start = SEARCH_CARD_X + 48.0;
            let max_q_w = (pill_cx - pill_hw - 12.0 - q_start).max(120.0);
            let display_q = if self.query.is_empty() {
                "Search apps, > commands, or math...".to_string()
            } else {
                self.truncate_text(&self.query, max_q_w, 16.0, FontWeight::Medium)
            };
            let q_col = if self.query.is_empty() {
                cap_dim
            } else {
                cap_ink
            };
            let q_end = self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &display_q,
                q_start,
                cap_cy,
                16.0,
                q_col,
                cap_shadow,
                FontWeight::Medium,
            );
            if !self.query.is_empty() {
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    q_end + 3.0,
                    cap_cy,
                    1.0,
                    9.5,
                    0.5,
                    cap_acc,
                );
            }

            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                pill_cx,
                cap_cy,
                pill_hw,
                12.5,
                12.5,
                pill_bg,
            );
            UIFont::draw_rounded_rect_stroke(
                buf,
                self.width,
                self.height,
                pill_cx,
                cap_cy,
                pill_hw,
                12.5,
                12.5,
                0.8,
                cap_rim,
            );
            self.font.draw_text_centered(
                buf,
                self.width,
                self.height,
                &badge_s,
                pill_cx,
                cap_cy,
                11.0,
                cap_ink,
                cap_shadow,
                FontWeight::SemiBold,
            );

            self.overlay_buffer = buf_vec;
        }

        // ── 2. HERO CONSTELLATION + BENTO RESULT MATRIX ─────────────────────
        for slot in 0..max_vis {
            let Some(rect) = self.slot_layout(slot, slide_y) else {
                break;
            };
            let idx = self.scroll_offset + slot;
            let Some(item) = self.filtered.get(idx).cloned() else {
                break;
            };
            let is_sel = idx == self.selected_idx;

            let card_cx = rect.x + rect.w * 0.5;
            let card_cy = rect.y + rect.h * 0.5;
            let lens_light = self.lens_light(
                card_cx,
                card_cy - slide_y,
                (rect.w * 0.42) as i32,
                (rect.h * 0.42) as i32,
            );
            let (col_ink, col_dim, col_acc, col_shadow, col_rim) =
                self.lens_palette(lens_light, fade);
            let base_scrim = crate::dock::DockWidget::optical_scrim(lens_light, is_liquid, fade);
            let card_fill = if is_sel {
                if lens_light {
                    [255, 255, 255, (72.0 * fade) as u8]
                } else {
                    [255, 255, 255, (32.0 * fade) as u8]
                }
            } else {
                base_scrim
            };

            let (title_hero, sub_calc, count_badge, trunc_name, trunc_sub) = match &item {
                SearchResult::Calc { expr, value } => (
                    format!("= {}", value),
                    format!("{} · Enter to copy", expr),
                    None,
                    self.truncate_text(
                        &format!("= {}", value),
                        rect.w - 86.0,
                        13.0,
                        FontWeight::SemiBold,
                    ),
                    self.truncate_text(
                        &format!("{} · Copy", expr),
                        rect.w - 86.0,
                        10.2,
                        FontWeight::Medium,
                    ),
                ),
                SearchResult::App(app) => {
                    let launches = self.freq.get(&app.name).copied().unwrap_or(0);
                    let badge = (launches > 0).then(|| format!("{}×", launches));
                    let sub_src = if app.comment.is_empty() {
                        &app.exec
                    } else {
                        &app.comment
                    };
                    (
                        self.truncate_text(&app.name, rect.w - 18.0, 12.5, FontWeight::SemiBold),
                        String::new(),
                        badge,
                        self.truncate_text(&app.name, rect.w - 86.0, 13.0, FontWeight::SemiBold),
                        self.truncate_text(sub_src, rect.w - 86.0, 10.2, FontWeight::Medium),
                    )
                }
            };

            let mut buf_vec = std::mem::take(&mut self.overlay_buffer);
            let buf = &mut buf_vec[..];

            if card_fill[3] > 0 {
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    card_cx,
                    card_cy,
                    rect.w * 0.5 - 1.0,
                    rect.h * 0.5 - 1.0,
                    rect.radius - 1.0,
                    card_fill,
                );
            }
            if is_sel {
                UIFont::draw_rounded_rect_stroke(
                    buf,
                    self.width,
                    self.height,
                    card_cx,
                    card_cy,
                    rect.w * 0.5 - 1.5,
                    rect.h * 0.5 - 1.5,
                    rect.radius - 1.5,
                    1.2,
                    col_acc,
                );
            } else {
                UIFont::draw_rounded_rect_stroke(
                    buf,
                    self.width,
                    self.height,
                    card_cx,
                    card_cy,
                    rect.w * 0.5 - 1.0,
                    rect.h * 0.5 - 1.0,
                    rect.radius - 1.0,
                    0.7,
                    col_rim,
                );
            }

            if rect.is_calc_wide {
                if let SearchResult::Calc { expr, value } = &item {
                    let orb_cx = rect.x + 44.0;
                    let orb_bg = if lens_light {
                        [0, 0, 0, (18.0 * fade) as u8]
                    } else {
                        [255, 255, 255, (28.0 * fade) as u8]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        orb_cx,
                        card_cy,
                        22.0,
                        22.0,
                        14.0,
                        orb_bg,
                    );
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        "=",
                        orb_cx,
                        card_cy,
                        22.0,
                        col_acc,
                        col_shadow,
                        FontWeight::Bold,
                    );
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        expr,
                        rect.x + 82.0,
                        card_cy - 12.0,
                        12.5,
                        col_dim,
                        col_shadow,
                        FontWeight::Medium,
                    );
                    let _ = sub_calc;
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        "Press Enter to copy value",
                        rect.x + 82.0,
                        card_cy + 11.0,
                        11.0,
                        col_dim,
                        col_shadow,
                        FontWeight::Medium,
                    );
                    let val_s = format!("= {}", value);
                    let vw = self.font.measure_text(&val_s, 28.0, FontWeight::Bold);
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        &val_s,
                        rect.x + rect.w - 24.0 - vw,
                        card_cy,
                        28.0,
                        col_ink,
                        col_shadow,
                        FontWeight::Bold,
                    );
                }
            } else if rect.is_hero {
                if let SearchResult::App(app) = &item {
                    // Key index hint (top-left) & usage badge (top-right)
                    let idx_s = format!("{}", slot + 1);
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        &idx_s,
                        rect.x + 12.0,
                        rect.y + 13.0,
                        9.5,
                        if is_sel { col_acc } else { col_dim },
                        col_shadow,
                        FontWeight::Bold,
                    );
                    if let Some(badge) = count_badge {
                        let bw = self.font.measure_text(&badge, 9.0, FontWeight::SemiBold);
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &badge,
                            rect.x + rect.w - 12.0 - bw,
                            rect.y + 13.0,
                            9.0,
                            col_dim,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                    }

                    let icon_cy = rect.y + 44.0;
                    if let Some(Some(cached)) = self.icon_cache.get(&app.icon) {
                        Self::blit_rgba_rounded(
                            buf,
                            (self.width, self.height),
                            &cached.large,
                            (LARGE_ICON_SZ, LARGE_ICON_SZ),
                            (card_cx, icon_cy),
                            13.0,
                            fade,
                        );
                    } else {
                        let orb_bg = if lens_light {
                            [0, 0, 0, (16.0 * fade) as u8]
                        } else {
                            [255, 255, 255, (24.0 * fade) as u8]
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            card_cx,
                            icon_cy,
                            24.0,
                            24.0,
                            14.0,
                            orb_bg,
                        );
                        Self::draw_fallback_icon(
                            &self.font,
                            buf,
                            (self.width, self.height),
                            app,
                            (card_cx, icon_cy),
                            col_ink,
                            true,
                        );
                    }

                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &title_hero,
                        card_cx,
                        rect.y + 84.0,
                        12.5,
                        col_ink,
                        col_shadow,
                        FontWeight::SemiBold,
                    );

                    if is_sel {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            card_cx,
                            rect.y + rect.h - 8.5,
                            14.0,
                            1.4,
                            1.4,
                            col_acc,
                        );
                    }
                }
            } else {
                // 2x3 Bento Glass Pill
                if is_sel {
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        rect.x + 5.0,
                        card_cy,
                        1.5,
                        13.0,
                        1.5,
                        col_acc,
                    );
                }

                let icon_cx = rect.x + 30.0;
                let well_bg = if lens_light {
                    [0, 0, 0, (16.0 * fade) as u8]
                } else {
                    [255, 255, 255, (24.0 * fade) as u8]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    icon_cx,
                    card_cy,
                    17.5,
                    17.5,
                    10.0,
                    well_bg,
                );

                match &item {
                    SearchResult::Calc { .. } => {
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            "=",
                            icon_cx,
                            card_cy,
                            15.0,
                            col_acc,
                            col_shadow,
                            FontWeight::Bold,
                        );
                    }
                    SearchResult::App(app) => {
                        if let Some(Some(cached)) = self.icon_cache.get(&app.icon) {
                            Self::blit_rgba_rounded(
                                buf,
                                (self.width, self.height),
                                &cached.small,
                                (SMALL_ICON_SZ, SMALL_ICON_SZ),
                                (icon_cx, card_cy),
                                7.0,
                                fade,
                            );
                        } else {
                            Self::draw_fallback_icon(
                                &self.font,
                                buf,
                                (self.width, self.height),
                                app,
                                (icon_cx, card_cy),
                                col_ink,
                                false,
                            );
                        }
                    }
                }

                self.font.draw_text_centered_y(
                    buf,
                    self.width,
                    self.height,
                    &trunc_name,
                    rect.x + 58.0,
                    card_cy - 8.0,
                    13.0,
                    col_ink,
                    col_shadow,
                    FontWeight::SemiBold,
                );
                self.font.draw_text_centered_y(
                    buf,
                    self.width,
                    self.height,
                    &trunc_sub,
                    rect.x + 58.0,
                    card_cy + 9.0,
                    10.2,
                    col_dim,
                    col_shadow,
                    FontWeight::Medium,
                );

                if is_sel {
                    let rw = self.font.measure_text("↵", 12.0, FontWeight::Bold);
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        "↵",
                        rect.x + rect.w - 14.0 - rw,
                        card_cy,
                        12.0,
                        col_acc,
                        col_shadow,
                        FontWeight::Bold,
                    );
                }
            }

            self.overlay_buffer = buf_vec;
        }

        // ── 3. AMBIENT NAVIGATION FOOTER ─────────────────────────────────────
        let foot_light = self.lens_light(320.0, FOOTER_CY, 220, 12);
        let (_, foot_dim, _, foot_shadow, _) = self.lens_palette(foot_light, fade);
        let hint = if self.filtered.len() > max_vis {
            let start = self.scroll_offset + 1;
            let end = (self.scroll_offset + max_vis).min(self.filtered.len());
            format!(
                "←↑↓→ Navigate  ·  Showing {}-{} of {}  ·  ↵ Launch  ·  Esc Close",
                start,
                end,
                self.filtered.len()
            )
        } else {
            "←↑↓→ Navigate  ·  ↵ Launch  ·  > Actions  ·  2+2 Math  ·  Esc Close".to_string()
        };
        let mut buf_vec = std::mem::take(&mut self.overlay_buffer);
        self.font.draw_text_centered(
            &mut buf_vec,
            self.width,
            self.height,
            &hint,
            (self.width as f32) * 0.5,
            FOOTER_CY + slide_y,
            10.5,
            foot_dim,
            foot_shadow,
            FontWeight::Medium,
        );
        self.overlay_buffer = buf_vec;
    }

    pub fn draw(&mut self) -> bool {
        let (fade, slide_y) = self.open_motion();
        if !self.is_open && fade <= 0.005 {
            if let Some(r) = &mut self.renderer {
                self.overlay_buffer.fill(0);
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
                let _ = r.render(&[]);
            }
            return false;
        }

        self.render_ui_overlay();

        let eff_style = self.effective_style_mode();
        let w_total = self.width as f32;
        let h_total = self.height as f32;
        let max_vis = self.max_visible_count();

        let cap_light = if self.lens_light(
            SEARCH_CARD_X + SEARCH_CARD_W * 0.5,
            SEARCH_CARD_Y + SEARCH_CARD_H * 0.5,
            250,
            24,
        ) {
            1.0
        } else {
            0.0
        };

        let mut surfaces = Vec::with_capacity(1 + max_vis);
        surfaces.push(
            GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(Shape::Capsule)
                .bounds(
                    SEARCH_CARD_X / w_total,
                    (SEARCH_CARD_Y + slide_y) / h_total,
                    SEARCH_CARD_W / w_total,
                    SEARCH_CARD_H / h_total,
                )
                .curvature(24.0)
                .bevel(14.0)
                .refraction(18.0)
                .dispersion(0.14)
                .blur(self.blur_radius)
                .specular(1.25)
                .fresnel(0.62)
                .style_mode(eff_style)
                .tint(0.0, 0.0, fade, cap_light)
                .element_type(27.0)
                .pointer_pos(self.cursor_pos[0], self.cursor_pos[1]),
        );

        for slot in 0..max_vis {
            let Some(rect) = self.slot_layout(slot, slide_y) else {
                break;
            };
            let idx = self.scroll_offset + slot;
            let is_sel = idx == self.selected_idx;
            let (gx, gy, gw, gh) = if is_sel && rect.is_hero && !rect.is_calc_wide {
                (rect.x - 2.0, rect.y - 2.0, rect.w + 4.0, rect.h + 4.0)
            } else {
                (rect.x, rect.y, rect.w, rect.h)
            };
            let card_light = if self.lens_light(
                rect.x + rect.w * 0.5,
                rect.y - slide_y + rect.h * 0.5,
                (rect.w * 0.42) as i32,
                (rect.h * 0.42) as i32,
            ) {
                1.0
            } else {
                0.0
            };
            let (curv, bev, refr, spec) = if is_sel {
                (22.0, 15.0, 22.0, 1.45)
            } else if rect.is_hero {
                (18.0, 12.0, 16.0, 1.15)
            } else {
                (16.0, 11.0, 14.0, 1.05)
            };
            surfaces.push(
                GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::RoundedRectangle {
                        radius: rect.radius,
                    })
                    .bounds(gx / w_total, gy / h_total, gw / w_total, gh / h_total)
                    .curvature(curv)
                    .bevel(bev)
                    .refraction(refr)
                    .dispersion(if is_sel { 0.16 } else { 0.11 })
                    .blur(self.blur_radius)
                    .specular(spec)
                    .fresnel(0.60)
                    .style_mode(eff_style)
                    .tint(0.0, 0.0, fade, card_light)
                    .element_type(27.0)
                    .pointer_pos(self.cursor_pos[0], self.cursor_pos[1]),
            );
        }

        if let Some(r) = &mut self.renderer {
            r.update_overlay(self.width, self.height, &self.overlay_buffer);
            let _ = r.render(&surfaces);
        }
        !self.open_spring.is_at_rest() || !self.panel_spring.is_at_rest()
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
