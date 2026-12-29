//! Left-Edge Liquid Glass Hub (`Anchor::LEFT`, vertically centered).
//!
//! Symmetrical partner to the right-edge Tasks & Agenda hub (`todo.rs`).
//! Inspired by Caelestia / end-4 / HyprPanel sidebars:
//! - Clean open top-left desktop corner (zero orphaned floating blobs).
//! - Sleek compact left-edge pill (`⊞ Hub  24%`) mirroring `✓ Tasks  3`.
//! - Single-surface, zero-lag expanding 2-tab drawer (`Overview` | `Tools`):
//!   - Overview: greeting & uptime, 3-column floating CPU/RAM/BAT telemetry,
//!     real month calendar grid with today highlight, and 4 quick-launch pills.
//!   - Tools: 2x2 utilities (`Screenshot`, `Record`, `Clipboard`, `Wallpaper`),
//!     segmented `Theme` & `Glass` selectors, `Eco Mode` / `Hover FX` toggles,
//!     and `Ripple` / `Session` actions.

use crate::island::SysStats;
use chrono::{Datelike, Local, NaiveDate, Timelike};
use glass_core::font::icons::{
    draw_vector_icon, ICON_BROWSER, ICON_CAMERA, ICON_EDITOR, ICON_FOLDER, ICON_GRID, ICON_POWER,
    ICON_SUN, ICON_TERMINAL,
};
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
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const CARD_PAD: f32 = 24.0;
pub const CARD_W: f32 = 360.0;
pub const CARD_H: f32 = 455.0;
pub const COMPACT_W: f32 = 116.0;
pub const COMPACT_H: f32 = 38.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgePosition {
    Middle,
    Bottom,
}

impl EdgePosition {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bottom" | "bottom-left" | "bottom-right" | "corner" | "corners" | "bot" => {
                Self::Bottom
            }
            _ => Self::Middle,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Middle => "middle",
            Self::Bottom => "bottom",
        }
    }

    pub fn toggle(&self) -> Self {
        match self {
            Self::Middle => Self::Bottom,
            Self::Bottom => Self::Middle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HubAction {
    None,
    OpenClipboard,
    OpenWallpaper,
    ToggleRecord,
    SetTheme(u32),
    SetStyle(u8), // 0 = obsidian/solid, 1 = frost, 2 = liquid
    TogglePowerSave,
    ToggleHoverEffects,
    OpenPowerMenu,
    OpenSettings,
    OpenLauncher,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    CompactPill,
    TabOverview,
    TabTools,
    PowerBtn,
    // Overview quick launch
    LaunchTerm,
    LaunchBrowser,
    LaunchFiles,
    LaunchApps,
    // Tools 2x2 utilities
    UtilScreenshot,
    UtilRecord,
    UtilClipboard,
    UtilWallpaper,
    // Tools appearance
    ThemeAuto,
    ThemeDark,
    ThemeLight,
    StyleLiquid,
    StyleFrost,
    StyleSolid,
    ToggleEco,
    ToggleHover,
    FooterRipple,
    FooterSession,
    PluginSlot(usize),
}

impl HitTarget {
    fn hover_id(self) -> u64 {
        match self {
            Self::CompactPill => 1,
            Self::TabOverview => 2,
            Self::TabTools => 3,
            Self::PowerBtn => 4,
            Self::LaunchTerm => 5,
            Self::LaunchBrowser => 6,
            Self::LaunchFiles => 7,
            Self::LaunchApps => 8,
            Self::UtilScreenshot => 9,
            Self::UtilRecord => 10,
            Self::UtilClipboard => 11,
            Self::UtilWallpaper => 12,
            Self::ThemeAuto => 13,
            Self::ThemeDark => 14,
            Self::ThemeLight => 15,
            Self::StyleLiquid => 16,
            Self::StyleFrost => 17,
            Self::StyleSolid => 18,
            Self::ToggleEco => 19,
            Self::ToggleHover => 20,
            Self::FooterRipple => 21,
            Self::FooterSession => 22,
            Self::PluginSlot(i) => 90 + i as u64,
        }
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
    pub overlay_dirty: bool,
    pub last_overlay_key: u64,
    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,

    pub sys_stats: SysStats,
    pub style_mode: f32,
    pub theme_mode: u32,
    pub accent_color: [u8; 3],
    pub pure_bw: bool,
    pub blur_radius: f32,
    pub anim_speed: f32,
    pub enabled: bool,

    pub is_docked: bool,
    pub is_compact: bool,
    pub hover_to_expand: bool,
    pub current_w: f32,
    pub target_w: f32,
    pub current_h: f32,
    pub target_h: f32,
    pub size_spring: Spring,
    pub dock_mode: crate::island::IslandDockMode,
    pub edge_position: EdgePosition,
    pub hub_boxes: Vec<crate::appearance::HubBox>,
    pub plugins: crate::plugins::PluginHost,
    pub last_hover_time: Instant,
    pub needs_input_region_update: bool,

    /// 0 = Overview, 1 = Tools
    pub current_tab: u8,
    pub tab_spring: Spring,
    pub recording: bool,
    hovered_target: Option<HitTarget>,
    hover_ramp: crate::appearance::HoverRamp,
    pub pending_action: HubAction,
    pub pending_ripple: Option<[f32; 2]>,
    pub weather_temp: String,
    pub weather_cond: String,
    pub last_weather_poll: Instant,

    pub is_window_overlapping: bool,
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub link_system_power_save: bool,
    pub hover_effects: bool,
    pub is_hidden_by_window: bool,
    pub last_window_check: Instant,
    pub needs_redraw: bool,
    pub panel_layout: crate::appearance::PanelLayout,
    pub sub_glass: crate::appearance::SubGlassMode,
}

impl ClockWidget {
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
        let pos_x = 0i32;
        let (_, mh) = crate::compositor::monitor_size();
        let pos_y = (mh - height as i32) / 2;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-left-hub"),
            None,
        );

        layer_surface.set_anchor(Anchor::LEFT);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(0, 0, 0, 0);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        let spring_params = SpringParams {
            stiffness: 350.0,
            damping: 30.0,
            mass: 0.9,
            initial_velocity: 0.0,
            epsilon: 0.0012,
        };
        let tab_params = SpringParams {
            stiffness: 420.0,
            damping: 33.0,
            mass: 0.85,
            initial_velocity: 0.0,
            epsilon: 0.0015,
        };

        let mut sys_stats = SysStats::new();
        sys_stats.poll();

        Self {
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
            overlay_dirty: true,
            last_overlay_key: 0,
            wallpaper_crop: None,
            is_wallpaper_light: false,

            sys_stats,
            style_mode: 2.0,
            theme_mode: 0,
            accent_color: [18, 108, 224],
            pure_bw: true,
            blur_radius: 0.0,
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
            dock_mode: crate::island::IslandDockMode::Floating,
            edge_position: EdgePosition::Middle,
            hub_boxes: crate::appearance::HubBox::default_all(),
            plugins: crate::plugins::PluginHost::new(),
            last_hover_time: Instant::now() - Duration::from_secs(60),
            needs_input_region_update: true,

            current_tab: 0,
            tab_spring: Spring::with_params(0.0, tab_params),
            recording: is_recording_active(),
            hovered_target: None,
            hover_ramp: crate::appearance::HoverRamp::new(),
            pending_action: HubAction::None,
            pending_ripple: None,
            weather_temp: String::new(),
            weather_cond: String::new(),
            last_weather_poll: Instant::now() - Duration::from_secs(3600),

            is_window_overlapping: false,
            app_backdrop_solid: false,
            power_save: false,
            link_system_power_save: false,
            hover_effects: true,
            is_hidden_by_window: false,
            last_window_check: Instant::now() - Duration::from_secs(60),
            needs_redraw: true,
            panel_layout: crate::appearance::PanelLayout::Unified,
            sub_glass: crate::appearance::SubGlassMode::Flat,
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn take_action(&mut self) -> HubAction {
        std::mem::replace(&mut self.pending_action, HubAction::None)
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for left hub");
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
        self.overlay_dirty = true;
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        let fallback = WallpaperManager::is_buffer_light(&crop);
        let pill_cy = self.height as f32 * 0.5;
        self.is_wallpaper_light = crate::dock::DockWidget::region_is_light(
            Some(&crop),
            (self.width as usize, self.height as usize),
            (CARD_PAD + COMPACT_W * 0.5, pill_cy),
            (60, 22),
            fallback,
        );
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    pub fn set_edge_position(&mut self, pos: EdgePosition) {
        if self.edge_position == pos {
            return;
        }
        self.edge_position = pos;
        let (_, mh) = crate::compositor::monitor_size();
        self.pos_y = match pos {
            EdgePosition::Middle => (mh - self.height as i32) / 2,
            EdgePosition::Bottom => (mh - self.height as i32 - 8).max(0),
        };
        if let Some(ls) = &self.layer_surface {
            match pos {
                EdgePosition::Middle => {
                    ls.set_anchor(Anchor::LEFT);
                    ls.set_margin(0, 0, 0, 0);
                }
                EdgePosition::Bottom => {
                    ls.set_anchor(Anchor::LEFT | Anchor::BOTTOM);
                    ls.set_margin(0, 0, 8, 0);
                }
            }
            ls.commit();
        }
        self.needs_input_region_update = true;
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn set_screen_geometry(&mut self, _w: u32, h: u32) {
        self.pos_y = match self.edge_position {
            EdgePosition::Middle => (h as i32 - self.height as i32) / 2,
            EdgePosition::Bottom => (h as i32 - self.height as i32 - 8).max(0),
        };
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(60);
    }

    pub fn check_window_overlap(&mut self) {
        if self.last_window_check.elapsed() < Duration::from_millis(200) {
            return;
        }
        self.last_window_check = Instant::now();
        let (_, pill_top_f, _, _) = self.card_rect();
        let compact_overlapping = crate::island::IslandWidget::query_hyprland_overlap(
            0,
            self.pos_y + pill_top_f as i32 - 8,
            (CARD_PAD + COMPACT_W + 12.0) as i32,
            (COMPACT_H + 16.0) as i32,
        );
        if compact_overlapping != self.is_window_overlapping {
            self.is_window_overlapping = compact_overlapping;
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }

        let was_hidden = self.is_hidden_by_window;
        if !compact_overlapping {
            self.is_hidden_by_window = false;
        } else if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
            let wake_cy = self.pos_y + (pill_top_f + COMPACT_H * 0.5) as i32;
            let at_left_edge = cx <= 12 && (cy - wake_cy).abs() <= 48;
            let (left, top, w, h) = self.card_rect();
            let inside = !self.is_compact
                && cx >= (self.pos_x as f32 + left - 10.0) as i32
                && cx <= (self.pos_x as f32 + left + w + 12.0) as i32
                && cy >= (self.pos_y as f32 + top - 10.0) as i32
                && cy <= (self.pos_y as f32 + top + h + 12.0) as i32;
            if self.is_hovered && !self.is_compact && !inside {
                self.is_hovered = false;
            }
            if at_left_edge || self.is_hovered {
                self.is_hidden_by_window = false;
                self.last_hover_time = Instant::now();
            } else if !self.is_compact {
                self.is_hidden_by_window = false;
            } else if self.last_hover_time.elapsed() >= Duration::from_millis(900) {
                self.is_hidden_by_window = true;
            }
        } else if !self.is_hovered && self.is_compact {
            self.is_hidden_by_window = true;
        }

        if was_hidden != self.is_hidden_by_window {
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }
    }

    fn card_rect(&self) -> (f32, f32, f32, f32) {
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let ease = t * t * (3.0 - 2.0 * t);
        let w = COMPACT_W + (CARD_W - COMPACT_W) * ease;
        let h = COMPACT_H + (CARD_H - COMPACT_H) * ease;
        let left = 12.0 + (CARD_PAD - 12.0) * ease;
        let top = match self.edge_position {
            EdgePosition::Middle => (self.height as f32 - h) * 0.5,
            EdgePosition::Bottom => (self.height as f32 - 12.0 - h).max(0.0),
        };
        (left, top, w, h)
    }

    pub fn expand(&mut self) {
        if self.is_compact {
            self.is_compact = false;
            self.sys_stats.poll();
            self.target_w = CARD_W;
            self.target_h = CARD_H;
            self.size_spring.set_target(1.0);
            self.last_hover_time = Instant::now();
            self.needs_input_region_update = true;
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn open_tools_tab(&mut self) {
        self.current_tab = 1;
        self.tab_spring.set_target(1.0);
        if self.is_compact {
            self.expand();
        } else {
            self.collapse();
        }
        self.overlay_dirty = true;
        self.needs_redraw = true;
    }

    pub fn collapse(&mut self) {
        if !self.is_compact {
            self.is_compact = true;
            self.hovered_target = None;
            self.target_w = COMPACT_W;
            self.target_h = COMPACT_H;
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
        if self.is_compact {
            return false;
        }
        self.collapse();
        self.is_hovered = false;
        true
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        if !self.enabled {
            let region = compositor.wl_compositor().create_region(qh, ());
            self.surface.set_input_region(Some(&region));
            self.surface.commit();
            region.destroy();
            return;
        }
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_hidden_by_window && self.is_compact {
            let pill_h = COMPACT_H as i32 + 12;
            let pill_y = match self.edge_position {
                EdgePosition::Middle => ((self.height as i32) - pill_h) / 2,
                EdgePosition::Bottom => (self.height as i32 - 12 - pill_h).max(0),
            };
            // 3px left-edge wake strip mirrors todo.rs right-edge wake strip
            region.add(0, pill_y, 3, pill_h);
            self.surface.set_input_region(Some(&region));
            self.surface.commit();
            region.destroy();
            return;
        }
        let (x, y, w, h) = self.card_rect();
        let pad = 6.0;
        region.add(
            (x - pad).max(0.0) as i32,
            (y - pad).max(0.0) as i32,
            (w + pad * 2.0) as i32,
            (h + pad * 2.0) as i32,
        );
        self.surface.set_input_region(Some(&region));
        self.surface.commit();
        region.destroy();
    }

    fn hit_test(&self, px: f32, py: f32) -> Option<HitTarget> {
        let (left, top, w, h) = self.card_rect();
        if px < left || px > left + w || py < top || py > top + h {
            return None;
        }
        if self.is_compact || self.size_spring.value < 0.35 {
            return Some(HitTarget::CompactPill);
        }
        let lx = px - left;
        let ly = py - top;

        // Header tabs & power button
        if (14.0..=52.0).contains(&ly) {
            if (18.0..=124.0).contains(&lx) {
                return Some(HitTarget::TabOverview);
            }
            if (126.0..=232.0).contains(&lx) {
                return Some(HitTarget::TabTools);
            }
            if (306.0..=348.0).contains(&lx) {
                return Some(HitTarget::PowerBtn);
            }
        }

        if self.current_tab == 0 {
            if !self.plugins.plugins.is_empty() && (360.0..=388.0).contains(&ly) {
                let count = self.plugins.plugins.len().min(3);
                let gap = 8.0f32;
                let pw = (CARD_W - 40.0 - gap * (count as f32 - 1.0)) / count as f32;
                if (20.0..=(CARD_W - 20.0)).contains(&lx) {
                    let idx = ((lx - 20.0) / (pw + gap)).floor() as usize;
                    if idx < count {
                        return Some(HitTarget::PluginSlot(idx));
                    }
                }
            }
            // Overview quick launch row (y = 392..442)
            if self
                .hub_boxes
                .contains(&crate::appearance::HubBox::QuickApps)
                && (388.0..=444.0).contains(&ly)
            {
                let slot_w = (CARD_W - 40.0) / 4.0;
                if (20.0..=(CARD_W - 20.0)).contains(&lx) {
                    let idx = ((lx - 20.0) / slot_w).floor() as i32;
                    return match idx {
                        0 => Some(HitTarget::LaunchTerm),
                        1 => Some(HitTarget::LaunchBrowser),
                        2 => Some(HitTarget::LaunchFiles),
                        _ => Some(HitTarget::LaunchApps),
                    };
                }
            }
        } else {
            // Tools 2x2 utility grid
            let gx = 20.0;
            let gy = 92.0;
            let tw = 154.0;
            let th = 64.0;
            let gap = 12.0;
            if (gx..=gx + tw).contains(&lx) && (gy..=gy + th).contains(&ly) {
                return Some(HitTarget::UtilScreenshot);
            }
            if (gx + tw + gap..=gx + tw * 2.0 + gap).contains(&lx) && (gy..=gy + th).contains(&ly) {
                return Some(HitTarget::UtilRecord);
            }
            if (gx..=gx + tw).contains(&lx) && (gy + th + gap..=gy + th * 2.0 + gap).contains(&ly) {
                return Some(HitTarget::UtilClipboard);
            }
            if (gx + tw + gap..=gx + tw * 2.0 + gap).contains(&lx)
                && (gy + th + gap..=gy + th * 2.0 + gap).contains(&ly)
            {
                return Some(HitTarget::UtilWallpaper);
            }

            // Theme segmented row (y = 266..298, x = 88..340)
            if (264.0..=300.0).contains(&ly) && (88.0..=340.0).contains(&lx) {
                let seg = ((lx - 88.0) / 84.0).floor() as i32;
                return match seg {
                    0 => Some(HitTarget::ThemeAuto),
                    1 => Some(HitTarget::ThemeDark),
                    _ => Some(HitTarget::ThemeLight),
                };
            }
            // Glass style segmented row (y = 308..340, x = 88..340)
            if (306.0..=342.0).contains(&ly) && (88.0..=340.0).contains(&lx) {
                let seg = ((lx - 88.0) / 84.0).floor() as i32;
                return match seg {
                    0 => Some(HitTarget::StyleLiquid),
                    1 => Some(HitTarget::StyleFrost),
                    _ => Some(HitTarget::StyleSolid),
                };
            }
            // Eco / Hover toggle pills (y = 352..386)
            if (350.0..=388.0).contains(&ly) {
                if (20.0..=174.0).contains(&lx) {
                    return Some(HitTarget::ToggleEco);
                }
                if (186.0..=340.0).contains(&lx) {
                    return Some(HitTarget::ToggleHover);
                }
            }
            // Footer Ripple / Session row (y = 398..436)
            if (396.0..=440.0).contains(&ly) {
                if (20.0..=174.0).contains(&lx) {
                    return Some(HitTarget::FooterRipple);
                }
                if (186.0..=340.0).contains(&lx) {
                    return Some(HitTarget::FooterSession);
                }
            }
        }
        None
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        let (px, py) = (event.position.0 as f32, event.position.1 as f32);
        match event.kind {
            PointerEventKind::Enter { .. } => {
                self.is_hovered = true;
                self.is_hidden_by_window = false;
                self.last_hover_time = Instant::now();
                self.needs_input_region_update = true;
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                if self.hover_to_expand && self.is_compact {
                    self.expand();
                }
                self.hovered_target = self.hit_test(px, py);
                self.hover_ramp
                    .set_active(self.hovered_target.map(HitTarget::hover_id));
                self.overlay_dirty = true;
                true
            }
            PointerEventKind::Motion { .. } => {
                self.is_hovered = true;
                self.last_hover_time = Instant::now();
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                let hit = self.hit_test(px, py);
                let changed = hit != self.hovered_target;
                self.hovered_target = hit;
                if changed {
                    self.hover_ramp.set_active(hit.map(HitTarget::hover_id));
                    self.needs_redraw = true;
                }
                changed || self.hover_effects || self.hover_ramp.is_animating()
            }
            PointerEventKind::Leave { .. } => {
                self.is_hovered = false;
                self.hovered_target = None;
                self.hover_ramp.set_active(None);
                self.cursor_pos = [-10.0, -10.0];
                self.last_hover_time = Instant::now();
                self.needs_redraw = true;
                true
            }
            PointerEventKind::Press { button: 272, .. } => {
                self.last_hover_time = Instant::now();
                let hit = self.hit_test(px, py);
                match hit {
                    Some(HitTarget::CompactPill) => self.toggle_expand(),
                    Some(HitTarget::TabOverview) => {
                        self.current_tab = 0;
                        self.tab_spring.set_target(0.0);
                        self.overlay_dirty = true;
                    }
                    Some(HitTarget::TabTools) => {
                        self.current_tab = 1;
                        self.tab_spring.set_target(1.0);
                        self.recording = is_recording_active();
                        self.overlay_dirty = true;
                    }
                    Some(HitTarget::PowerBtn) | Some(HitTarget::FooterSession) => {
                        self.pending_action = HubAction::OpenPowerMenu;
                        self.collapse();
                    }
                    Some(HitTarget::LaunchTerm) => {
                        let _ = Command::new("foot").spawn();
                        self.collapse();
                    }
                    Some(HitTarget::LaunchBrowser) => {
                        let _ = Command::new("sh").args(["-c", "brave || firefox"]).spawn();
                        self.collapse();
                    }
                    Some(HitTarget::LaunchFiles) => {
                        let _ = Command::new("sh")
                            .args(["-c", "thunar || nautilus"])
                            .spawn();
                        self.collapse();
                    }
                    Some(HitTarget::LaunchApps) => {
                        self.pending_action = HubAction::OpenLauncher;
                        self.collapse();
                    }
                    Some(HitTarget::PluginSlot(idx)) => {
                        self.plugins.trigger_click(idx);
                    }
                    Some(HitTarget::UtilScreenshot) => {
                        self.collapse();
                        let _ = Command::new("sh")
                            .args(["-c", "sleep 0.15 && grim -g \"$(slurp)\" - | wl-copy"])
                            .spawn();
                    }
                    Some(HitTarget::UtilRecord) => {
                        self.pending_action = HubAction::ToggleRecord;
                    }
                    Some(HitTarget::UtilClipboard) => {
                        self.pending_action = HubAction::OpenClipboard;
                        self.collapse();
                    }
                    Some(HitTarget::UtilWallpaper) => {
                        self.pending_action = HubAction::OpenWallpaper;
                        self.collapse();
                    }
                    Some(HitTarget::ThemeAuto) => self.pending_action = HubAction::SetTheme(0),
                    Some(HitTarget::ThemeDark) => self.pending_action = HubAction::SetTheme(1),
                    Some(HitTarget::ThemeLight) => self.pending_action = HubAction::SetTheme(2),
                    Some(HitTarget::StyleLiquid) => self.pending_action = HubAction::SetStyle(2),
                    Some(HitTarget::StyleFrost) => self.pending_action = HubAction::SetStyle(1),
                    Some(HitTarget::StyleSolid) => self.pending_action = HubAction::SetStyle(0),
                    Some(HitTarget::ToggleEco) => self.pending_action = HubAction::TogglePowerSave,
                    Some(HitTarget::ToggleHover) => {
                        self.pending_action = HubAction::ToggleHoverEffects
                    }
                    Some(HitTarget::FooterRipple) => {
                        self.pending_action = HubAction::OpenSettings;
                        self.collapse();
                    }
                    None => {}
                }
                self.overlay_dirty = true;
                true
            }
            PointerEventKind::Axis { vertical, .. } => {
                if self.is_compact {
                    return false;
                }
                let d = if vertical.discrete != 0 {
                    vertical.discrete as f64
                } else {
                    vertical.absolute
                };
                if d > 0.1 && self.current_tab == 0 {
                    self.current_tab = 1;
                    self.tab_spring.set_target(1.0);
                    self.recording = is_recording_active();
                    self.overlay_dirty = true;
                    return true;
                } else if d < -0.1 && self.current_tab == 1 {
                    self.current_tab = 0;
                    self.tab_spring.set_target(0.0);
                    self.overlay_dirty = true;
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.sys_stats.last_poll.elapsed() >= Duration::from_secs(2) {
            self.sys_stats.poll();
            if let Ok(raw) = std::fs::read_to_string(Self::weather_cache_path()) {
                let trimmed = raw.trim();
                if let Some((temp, cond)) = trimmed.split_once(' ') {
                    let t = temp.trim_start_matches('+').to_string();
                    let c = cond.trim().chars().take(16).collect::<String>();
                    if t != self.weather_temp || c != self.weather_cond {
                        self.weather_temp = t;
                        self.weather_cond = c;
                    }
                }
            }
            self.overlay_dirty = true;
        }
        // Async weather refresh every 15 min via background thread (zero UI stall)
        if self.last_weather_poll.elapsed() >= Duration::from_secs(900) {
            self.last_weather_poll = Instant::now();
            Self::spawn_weather_fetch();
        }
        if !self.is_compact
            && !self.is_hovered
            && self.last_hover_time.elapsed() > Duration::from_millis(550)
        {
            self.collapse();
        }

        if self.power_save {
            let changed = !self.size_spring.is_at_rest()
                || !self.tab_spring.is_at_rest()
                || self.hover_ramp.is_animating();
            self.size_spring.snap_to_target();
            self.tab_spring.snap_to_target();
            self.hover_ramp
                .set_active(self.hovered_target.map(HitTarget::hover_id));
            self.hover_ramp.update(1.0);
            let (_, _, w, h) = self.card_rect();
            self.current_w = w;
            self.current_h = h;
            if changed {
                self.overlay_dirty = true;
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        if self.hover_ramp.update(dt) {
            self.needs_redraw = true;
        }

        let eff_dt = (dt * self.anim_speed).clamp(0.001, 0.05);
        let steps = (eff_dt * 240.0).ceil().clamp(1.0, 12.0) as usize;
        let sub_dt = eff_dt / steps as f32;
        for _ in 0..steps {
            self.size_spring.update(sub_dt);
            self.tab_spring.update(sub_dt);
        }
        if (self.size_spring.value - self.size_spring.target).abs() < 0.002
            && self.size_spring.velocity.abs() < 0.01
        {
            self.size_spring.snap_to_target();
        }
        if (self.tab_spring.value - self.tab_spring.target).abs() < 0.002
            && self.tab_spring.velocity.abs() < 0.01
        {
            self.tab_spring.snap_to_target();
        }
        let (_, _, w, h) = self.card_rect();
        self.current_w = w;
        self.current_h = h;
        !self.size_spring.is_at_rest() || !self.tab_spring.is_at_rest()
    }

    fn overlay_state_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        ((self.size_spring.value * 24.0) as i32).hash(&mut h);
        ((self.tab_spring.value * 30.0) as i32).hash(&mut h);
        self.current_tab.hash(&mut h);
        self.hub_boxes.hash(&mut h);
        self.plugins.plugins.len().hash(&mut h);
        for p in &self.plugins.plugins {
            p.id.hash(&mut h);
            self.plugins.value_for(&p.id).hash(&mut h);
        }
        self.effective_is_light().hash(&mut h);
        self.theme_mode.hash(&mut h);
        (self.style_mode as i32).hash(&mut h);
        self.power_save.hash(&mut h);
        self.hover_effects.hash(&mut h);
        self.recording.hash(&mut h);
        self.sys_stats.cpu_pct.hash(&mut h);
        ((self.sys_stats.ram_used_gb * 10.0) as i32).hash(&mut h);
        self.sys_stats.bat_pct.hash(&mut h);
        self.sys_stats.bat_charging.hash(&mut h);
        self.weather_temp.hash(&mut h);
        self.weather_cond.hash(&mut h);
        self.accent_color.hash(&mut h);
        self.panel_layout.hash(&mut h);
        self.sub_glass.hash(&mut h);
        self.hover_ramp.hash_into(&mut h);
        let now = Local::now();
        now.minute().hash(&mut h);
        now.day().hash(&mut h);
        h.finish()
    }

    fn render_overlay(&mut self) {
        let len = (self.width * self.height * 4) as usize;
        if self.overlay_buffer.len() != len {
            self.overlay_buffer.resize(len, 0);
        }
        self.overlay_buffer.fill(0);

        let t = self.size_spring.value.clamp(0.0, 1.0);
        let is_light = self.effective_is_light();
        let ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
        let sub_ink = if is_light {
            [0, 0, 0, 215]
        } else {
            [255, 255, 255, 215]
        };
        let muted = if is_light {
            [0, 0, 0, 185]
        } else {
            [255, 255, 255, 205]
        };
        let use_glass_tiles = self.panel_layout == crate::appearance::PanelLayout::Fragmented
            || self.sub_glass == crate::appearance::SubGlassMode::Glass;
        let tile_bg = if use_glass_tiles {
            [0, 0, 0, 0]
        } else if is_light {
            [0, 0, 0, 6]
        } else {
            [255, 255, 255, 4]
        };
        let tile_hover = if is_light {
            [0, 0, 0, 14]
        } else {
            [255, 255, 255, 12]
        };
        let div_col = if is_light {
            [0, 0, 0, 18]
        } else {
            [255, 255, 255, 18]
        };
        // Porcelain white active pills on BOTH light & dark glass (matches Control Center & Tasks)
        let active_rgb = if self.accent_color == [0, 0, 0] {
            [255, 255, 255]
        } else {
            self.accent_color
        };
        let accent = [active_rgb[0], active_rgb[1], active_rgb[2], 238];
        let accent_ink = crate::theme::contrast_ink(active_rgb);

        let (left, top, w, h) = self.card_rect();
        let buf = &mut self.overlay_buffer;

        // Compact floating pill (`⊞  Hub  24%`) mirroring right-edge `✓ Tasks  3`
        if t < 0.30 {
            let ca = ((0.30 - t) / 0.30).clamp(0.0, 1.0);
            let p_ink = [ink[0], ink[1], ink[2], (255.0 * ca) as u8];
            let p_sub = [ink[0], ink[1], ink[2], (190.0 * ca) as u8];
            let cy = top + h * 0.5;
            draw_vector_icon(
                buf,
                self.width,
                self.height,
                left + 22.0,
                cy,
                14.0,
                1.5,
                p_ink,
                ICON_GRID,
            );
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                "Hub",
                left + 35.0,
                cy,
                13.0,
                p_ink,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );
            let cpu_s = format!("{}%", self.sys_stats.cpu_pct);
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &cpu_s,
                left + w - 34.0,
                cy,
                12.0,
                p_sub,
                [0, 0, 0, 0],
                FontWeight::Medium,
            );
            return;
        }

        if t < 0.55 {
            return;
        }
        let alpha_f = ((t - 0.55) / 0.45).clamp(0.0, 1.0);
        let apply_a = |c: [u8; 4]| [c[0], c[1], c[2], (c[3] as f32 * alpha_f) as u8];
        let ink = apply_a(ink);
        let sub_ink = apply_a(sub_ink);
        let muted = apply_a(muted);
        let tile_bg = apply_a(tile_bg);
        let tile_hover = apply_a(tile_hover);
        let div_col = apply_a(div_col);
        let accent = apply_a(accent);
        let accent_ink = apply_a(accent_ink);

        // Header: 2-tab pill switcher (`Overview` | `Tools`) + Power icon button
        let tab_t = self.tab_spring.value.clamp(0.0, 1.0);
        let tab_cy = top + 33.0;
        let track_cx = left + 125.0;
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            track_cx,
            tab_cy,
            106.0,
            15.5,
            10.0,
            apply_a(if is_light {
                [0, 0, 0, 14]
            } else {
                [255, 255, 255, 10]
            }),
        );
        let pill_cx = left + 72.5 + tab_t * 105.0;
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            pill_cx,
            tab_cy,
            51.0,
            13.0,
            8.0,
            apply_a(if is_light {
                [255, 255, 255, 170]
            } else {
                [255, 255, 255, 34]
            }),
        );
        self.font.draw_text_centered(
            buf,
            self.width,
            self.height,
            "Overview",
            left + 72.5,
            tab_cy,
            13.0,
            if tab_t < 0.5 { ink } else { sub_ink },
            [0, 0, 0, 0],
            FontWeight::SemiBold,
        );
        self.font.draw_text_centered(
            buf,
            self.width,
            self.height,
            "Tools",
            left + 177.5,
            tab_cy,
            13.0,
            if tab_t >= 0.5 { ink } else { sub_ink },
            [0, 0, 0, 0],
            FontWeight::SemiBold,
        );

        let pwr_cx = left + 327.0;
        let pwr_bg = crate::appearance::HoverRamp::lerp_rgba(
            tile_bg,
            tile_hover,
            self.hover_ramp.get(HitTarget::PowerBtn.hover_id()),
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            pwr_cx,
            tab_cy,
            14.5,
            14.5,
            9.0,
            pwr_bg,
        );
        draw_vector_icon(
            buf,
            self.width,
            self.height,
            pwr_cx,
            tab_cy,
            14.5,
            1.5,
            ink,
            ICON_POWER,
        );

        if self.current_tab == 0 {
            self.render_overview(
                left, top, ink, sub_ink, muted, tile_bg, tile_hover, div_col, accent, accent_ink,
                apply_a,
            );
        } else {
            self.render_tools(
                left, top, is_light, ink, sub_ink, muted, tile_bg, tile_hover, accent, accent_ink,
                apply_a,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_overview<F>(
        &mut self,
        left: f32,
        top: f32,
        ink: [u8; 4],
        sub_ink: [u8; 4],
        muted: [u8; 4],
        tile_bg: [u8; 4],
        tile_hover: [u8; 4],
        div_col: [u8; 4],
        accent: [u8; 4],
        accent_ink: [u8; 4],
        apply_a: F,
    ) where
        F: Fn([u8; 4]) -> [u8; 4],
    {
        let buf = &mut self.overlay_buffer;
        let now = Local::now();
        let show_greeting = self
            .hub_boxes
            .contains(&crate::appearance::HubBox::Greeting);
        let show_telemetry = self
            .hub_boxes
            .contains(&crate::appearance::HubBox::Telemetry);
        let show_calendar = self
            .hub_boxes
            .contains(&crate::appearance::HubBox::Calendar);
        let show_quick_apps = self
            .hub_boxes
            .contains(&crate::appearance::HubBox::QuickApps);
        if show_greeting {
            let greeting = match now.hour() {
                5..=11 => "Good morning",
                12..=17 => "Good afternoon",
                _ => "Good evening",
            };
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                greeting,
                left + 22.0,
                top + 76.0,
                19.0,
                ink,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );
            if !self.weather_temp.is_empty() {
                let wt = self.weather_temp.as_str();
                let ww = self.font.measure_text(wt, 13.0, FontWeight::SemiBold) + 18.0;
                let wcx = left + CARD_W - 22.0 - ww * 0.5;
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    wcx,
                    top + 76.0,
                    ww * 0.5,
                    13.0,
                    9.0,
                    tile_bg,
                );
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    wt,
                    wcx,
                    top + 76.0,
                    12.5,
                    ink,
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
            }
            let subtitle = if !self.weather_cond.is_empty() {
                format!(
                    "{} · {} · Up {}h {}m",
                    now.format("%a, %b %-d"),
                    self.weather_cond,
                    self.sys_stats.uptime_hrs,
                    self.sys_stats.uptime_mins
                )
            } else if self.sys_stats.cpu_temp_c > 0 {
                format!(
                    "{} · Up {}h {}m · {}°C",
                    now.format("%a, %b %-d"),
                    self.sys_stats.uptime_hrs,
                    self.sys_stats.uptime_mins,
                    self.sys_stats.cpu_temp_c
                )
            } else {
                format!(
                    "{} · Up {}h {}m",
                    now.format("%a, %b %-d"),
                    self.sys_stats.uptime_hrs,
                    self.sys_stats.uptime_mins
                )
            };
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &subtitle,
                left + 22.0,
                top + 98.0,
                12.2,
                muted,
                [0, 0, 0, 0],
                FontWeight::Medium,
            );
        }

        if show_telemetry {
            let bar_track = apply_a(if ink[0] == 0 {
                [0, 0, 0, 30]
            } else {
                [255, 255, 255, 36]
            });
            // 3 floating telemetry columns (zero heavy boxes — hairline dividers only)
            let col_w = (CARD_W - 44.0) / 3.0;
            let ram_pct = if self.sys_stats.ram_total_gb > 0.1 {
                ((self.sys_stats.ram_used_gb / self.sys_stats.ram_total_gb) * 100.0)
                    .clamp(0.0, 100.0)
            } else {
                0.0
            };
            let metrics = [
                (
                    "CPU",
                    format!("{}%", self.sys_stats.cpu_pct),
                    self.sys_stats.cpu_pct as f32 / 100.0,
                ),
                (
                    "RAM",
                    format!("{:.1}G", self.sys_stats.ram_used_gb),
                    ram_pct / 100.0,
                ),
                (
                    if self.sys_stats.bat_charging {
                        "CHG"
                    } else {
                        "BAT"
                    },
                    format!("{}%", self.sys_stats.bat_pct),
                    self.sys_stats.bat_pct as f32 / 100.0,
                ),
            ];
            for (i, (label, val, frac)) in metrics.iter().enumerate() {
                let cx = left + 22.0 + col_w * (i as f32 + 0.5);
                if i > 0 {
                    let dx = left + 22.0 + col_w * i as f32;
                    UIFont::draw_segment(
                        buf,
                        self.width,
                        self.height,
                        (dx, top + 124.0),
                        (dx, top + 170.0),
                        1.0,
                        div_col,
                    );
                }
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    label,
                    cx,
                    top + 129.0,
                    11.2,
                    muted,
                    [0, 0, 0, 0],
                    FontWeight::Medium,
                );
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    val,
                    cx,
                    top + 149.0,
                    16.5,
                    ink,
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
                // Sleek macOS-grade telemetry rail bar (always visible even in glass-tile mode)
                let bw = col_w - 28.0;
                let bar_y = top + 168.0;
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx,
                    bar_y,
                    bw * 0.5,
                    2.5,
                    2.5,
                    bar_track,
                );
                let fw = (bw * frac.clamp(0.06, 1.0)).max(5.0);
                let bar_col = if i == 2 && self.sys_stats.bat_charging {
                    apply_a([52, 211, 128, 255])
                } else {
                    ink
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx - bw * 0.5 + fw * 0.5,
                    bar_y,
                    fw * 0.5,
                    2.5,
                    2.5,
                    bar_col,
                );
            }

            // Hairline section rule
            UIFont::draw_segment(
                buf,
                self.width,
                self.height,
                (left + 22.0, top + 188.0),
                (left + CARD_W - 22.0, top + 188.0),
                1.0,
                div_col,
            );
        }
        if show_calendar {
            // Mini Month Calendar
            let month_title = now.format("%B %Y").to_string();
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                &month_title,
                left + 24.0,
                top + 208.0,
                13.5,
                ink,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );

            let cal_left = left + 22.0;
            let cal_cell_w = (CARD_W - 44.0) / 7.0;
            let wk_days = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
            for (i, d) in wk_days.iter().enumerate() {
                let dx = cal_left + cal_cell_w * (i as f32 + 0.5);
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    d,
                    dx,
                    top + 232.0,
                    11.0,
                    muted,
                    [0, 0, 0, 0],
                    FontWeight::Medium,
                );
            }
            let first_of_month = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
                .unwrap_or_else(|| now.date_naive());
            let start_col = first_of_month.weekday().num_days_from_monday() as i32;
            let days_in_month = {
                let (ny, nm) = if now.month() == 12 {
                    (now.year() + 1, 1)
                } else {
                    (now.year(), now.month() + 1)
                };
                NaiveDate::from_ymd_opt(ny, nm, 1)
                    .and_then(|d| d.pred_opt())
                    .map(|d| d.day())
                    .unwrap_or(30)
            };
            let today = now.day();
            for d in 1..=days_in_month {
                let slot = start_col + (d as i32 - 1);
                let row = slot / 7;
                let col = slot % 7;
                if row > 5 {
                    break;
                }
                let cx = cal_left + cal_cell_w * (col as f32 + 0.5);
                let cy = top + 256.0 + row as f32 * 22.0;
                let is_today = d == today;
                if is_today {
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        cx,
                        cy,
                        13.5,
                        9.5,
                        6.5,
                        accent,
                    );
                }
                let ds = format!("{d}");
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    &ds,
                    cx,
                    cy,
                    11.8,
                    if is_today { accent_ink } else { sub_ink },
                    [0, 0, 0, 0],
                    if is_today {
                        FontWeight::SemiBold
                    } else {
                        FontWeight::Medium
                    },
                );
            }
        }
        if !self.plugins.plugins.is_empty() {
            let count = self.plugins.plugins.len().min(3);
            let gap = 8.0f32;
            let pw = (CARD_W - 40.0 - gap * (count as f32 - 1.0)) / count as f32;
            let py = top + 374.0;
            for idx in 0..count {
                let p = &self.plugins.plugins[idx];
                let cx = left + 20.0 + idx as f32 * (pw + gap) + pw * 0.5;
                let bg = crate::appearance::HoverRamp::lerp_rgba(
                    tile_bg,
                    tile_hover,
                    self.hover_ramp.get(90 + idx as u64),
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx,
                    py,
                    pw * 0.5,
                    12.5,
                    8.0,
                    bg,
                );
                let txt = format!("{}: {}", p.title, self.plugins.value_for(&p.id));
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    &txt,
                    cx,
                    py,
                    10.8,
                    sub_ink,
                    [0, 0, 0, 0],
                    FontWeight::Medium,
                );
            }
        }
        if show_quick_apps {
            // Quick Launch Row (4 borderless squircle pills)
            let quick = [
                (HitTarget::LaunchTerm, ICON_TERMINAL, "Term"),
                (HitTarget::LaunchBrowser, ICON_BROWSER, "Web"),
                (HitTarget::LaunchFiles, ICON_FOLDER, "Files"),
                (HitTarget::LaunchApps, ICON_GRID, "Apps"),
            ];
            let slot_w = (CARD_W - 40.0) / 4.0;
            let btn_cy = top + 416.0;
            for (i, (target, icon, label)) in quick.iter().enumerate() {
                let cx = left + 20.0 + slot_w * (i as f32 + 0.5);
                let bg = crate::appearance::HoverRamp::lerp_rgba(
                    tile_bg,
                    tile_hover,
                    self.hover_ramp.get(target.hover_id()),
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx,
                    btn_cy,
                    slot_w * 0.44,
                    21.0,
                    11.0,
                    bg,
                );
                draw_vector_icon(
                    buf,
                    self.width,
                    self.height,
                    cx - 18.0,
                    btn_cy,
                    14.0,
                    1.5,
                    ink,
                    icon,
                );
                self.font.draw_text_centered_y(
                    buf,
                    self.width,
                    self.height,
                    label,
                    cx - 6.0,
                    btn_cy,
                    11.6,
                    ink,
                    [0, 0, 0, 0],
                    FontWeight::Medium,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tools<F>(
        &mut self,
        left: f32,
        top: f32,
        is_light: bool,
        ink: [u8; 4],
        sub_ink: [u8; 4],
        muted: [u8; 4],
        tile_bg: [u8; 4],
        tile_hover: [u8; 4],
        accent: [u8; 4],
        accent_ink: [u8; 4],
        apply_a: F,
    ) where
        F: Fn([u8; 4]) -> [u8; 4],
    {
        let buf = &mut self.overlay_buffer;
        self.font.draw_text_centered_y(
            buf,
            self.width,
            self.height,
            "Utilities",
            left + 22.0,
            top + 74.0,
            12.2,
            muted,
            [0, 0, 0, 0],
            FontWeight::SemiBold,
        );

        let tiles = [
            (
                0,
                0,
                HitTarget::UtilScreenshot,
                "Screenshot",
                "Region capture",
                Some(ICON_CAMERA),
            ),
            (
                1,
                0,
                HitTarget::UtilRecord,
                if self.recording {
                    "Recording"
                } else {
                    "Record"
                },
                "wf-recorder",
                None,
            ),
            (
                0,
                1,
                HitTarget::UtilClipboard,
                "Clipboard",
                "cliphist >clip",
                Some(ICON_EDITOR),
            ),
            (
                1,
                1,
                HitTarget::UtilWallpaper,
                "Wallpaper",
                "Picker >wall",
                Some(ICON_SUN),
            ),
        ];
        let tw = 154.0;
        let th = 64.0;
        let gap = 12.0;
        for (col, row, target, title, sub, icon_opt) in tiles {
            let tx = left + 20.0 + col as f32 * (tw + gap);
            let ty = top + 92.0 + row as f32 * (th + gap);
            let is_rec_active = target == HitTarget::UtilRecord && self.recording;
            let bg = if is_rec_active {
                apply_a([239, 68, 68, 190])
            } else {
                crate::appearance::HoverRamp::lerp_rgba(
                    tile_bg,
                    tile_hover,
                    self.hover_ramp.get(target.hover_id()),
                )
            };
            let t_ink = if is_rec_active {
                apply_a([255, 255, 255, 255])
            } else {
                ink
            };
            let t_sub = if is_rec_active {
                apply_a([255, 230, 230, 220])
            } else {
                muted
            };
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                tx + tw * 0.5,
                ty + th * 0.5,
                tw * 0.5,
                th * 0.5,
                14.0,
                bg,
            );
            if let Some(icon) = icon_opt {
                draw_vector_icon(
                    buf,
                    self.width,
                    self.height,
                    tx + 24.0,
                    ty + th * 0.5,
                    17.0,
                    1.5,
                    t_ink,
                    icon,
                );
            } else {
                let dot_c = if self.recording {
                    apply_a([255, 255, 255, 255])
                } else {
                    apply_a([239, 68, 68, 255])
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    tx + 24.0,
                    ty + th * 0.5,
                    6.5,
                    6.5,
                    6.5,
                    dot_c,
                );
            }
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                title,
                tx + 42.0,
                ty + 24.0,
                13.5,
                t_ink,
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                sub,
                tx + 42.0,
                ty + 43.0,
                11.2,
                t_sub,
                [0, 0, 0, 0],
                FontWeight::Medium,
            );
        }

        // Appearance header
        self.font.draw_text_centered_y(
            buf,
            self.width,
            self.height,
            "Appearance",
            left + 22.0,
            top + 248.0,
            12.2,
            muted,
            [0, 0, 0, 0],
            FontWeight::SemiBold,
        );

        let draw_seg = |buf: &mut [u8], y: f32, label: &str, opts: &[(&str, bool, HitTarget)]| {
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                label,
                left + 22.0,
                y,
                12.8,
                sub_ink,
                [0, 0, 0, 0],
                FontWeight::Medium,
            );
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                left + 214.0,
                y,
                126.0,
                16.0,
                10.0,
                tile_bg,
            );
            for (i, &(name, active, target)) in opts.iter().enumerate() {
                let scx = left + 88.0 + i as f32 * 84.0 + 42.0;
                if active {
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        scx,
                        y,
                        40.0,
                        13.5,
                        8.0,
                        apply_a(if is_light {
                            [0, 0, 0, 232]
                        } else {
                            [255, 255, 255, 238]
                        }),
                    );
                } else {
                    let ht = self.hover_ramp.get(target.hover_id());
                    if ht > 0.01 {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            scx,
                            y,
                            40.0,
                            13.5,
                            8.0,
                            crate::appearance::HoverRamp::lerp_rgba([0, 0, 0, 0], tile_hover, ht),
                        );
                    }
                }
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    name,
                    scx,
                    y,
                    12.0,
                    if active {
                        apply_a(if is_light {
                            [255, 255, 255, 255]
                        } else {
                            [0, 0, 0, 255]
                        })
                    } else {
                        sub_ink
                    },
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
            }
        };

        draw_seg(
            buf,
            top + 282.0,
            "Theme",
            &[
                ("Auto", self.theme_mode == 0, HitTarget::ThemeAuto),
                ("Dark", self.theme_mode == 1, HitTarget::ThemeDark),
                ("Light", self.theme_mode == 2, HitTarget::ThemeLight),
            ],
        );
        draw_seg(
            buf,
            top + 324.0,
            "Glass",
            &[
                ("Liquid", self.style_mode >= 1.5, HitTarget::StyleLiquid),
                (
                    "Frost",
                    self.style_mode >= 0.5 && self.style_mode < 1.5,
                    HitTarget::StyleFrost,
                ),
                ("Solid", self.style_mode < 0.5, HitTarget::StyleSolid),
            ],
        );

        // Eco Mode & Hover FX toggle pills
        let toggles = [
            (
                left + 97.0,
                HitTarget::ToggleEco,
                "Eco Mode",
                self.power_save,
            ),
            (
                left + 263.0,
                HitTarget::ToggleHover,
                "Hover FX",
                self.hover_effects,
            ),
        ];
        for (cx, target, label, active) in toggles {
            let bg = if active {
                accent
            } else {
                crate::appearance::HoverRamp::lerp_rgba(
                    tile_bg,
                    tile_hover,
                    self.hover_ramp.get(target.hover_id()),
                )
            };
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                cx,
                top + 369.0,
                77.0,
                17.5,
                10.0,
                bg,
            );
            self.font.draw_text_centered(
                buf,
                self.width,
                self.height,
                label,
                cx,
                top + 369.0,
                12.5,
                if active { accent_ink } else { ink },
                [0, 0, 0, 0],
                FontWeight::SemiBold,
            );
        }

        // Footer: Manage Atlantis & Session
        let foot = [
            (left + 97.0, HitTarget::FooterRipple, "Manage"),
            (left + 263.0, HitTarget::FooterSession, "Session Menu"),
        ];
        for (cx, target, label) in foot {
            let bg = crate::appearance::HoverRamp::lerp_rgba(
                tile_bg,
                tile_hover,
                self.hover_ramp.get(target.hover_id()),
            );
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                cx,
                top + 418.0,
                77.0,
                18.0,
                11.0,
                bg,
            );
            self.font.draw_text_centered(
                buf,
                self.width,
                self.height,
                label,
                cx,
                top + 418.0,
                12.8,
                ink,
                if is_light {
                    [0, 0, 0, 0]
                } else {
                    [0, 0, 0, 96]
                },
                FontWeight::SemiBold,
            );
        }
    }

    pub fn draw(&mut self) -> bool {
        if !self.enabled {
            if let Some(r) = &mut self.renderer {
                let _ = r.render(&[]);
            }
            return false;
        }
        if self.is_hidden_by_window && self.is_compact {
            if let Some(r) = &mut self.renderer {
                self.overlay_buffer.fill(0);
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = true;
                self.last_overlay_key = 0;
                let _ = r.render(&[]);
            }
            return false;
        }
        if !self.is_compact && self.current_tab == 0 && self.plugins.poll() {
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }
        let key = self.overlay_state_key();
        let upload = self.overlay_dirty || key != self.last_overlay_key;
        if upload {
            self.render_overlay();
        }
        let (left, top, w, h) = self.card_rect();
        let t = self.size_spring.value.clamp(0.0, 1.0);
        let ease = t * t * (3.0 - 2.0 * t);
        let radius = 19.0 + (Tokens::RADIUS_OUTER - 19.0) * ease;
        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };
        let eff_style = self.effective_style_mode();
        let speed = (self.size_spring.velocity.abs() / 4.5).clamp(0.0, 1.0);
        let ptr = (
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

        if let Some(renderer) = &mut self.renderer {
            if upload {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = key;
            }
            let is_frag = self.panel_layout == crate::appearance::PanelLayout::Fragmented;
            let is_sub_glass = self.sub_glass == crate::appearance::SubGlassMode::Glass;
            let mut surfaces: Vec<GlassSurface> = Vec::with_capacity(14);
            if !is_frag || t <= 0.14 {
                let outer_a = if is_frag {
                    ((0.14 - t) / 0.14).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                surfaces.push(
                    GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::RoundedRectangle { radius })
                        .bounds(
                            left / self.width as f32,
                            top / self.height as f32,
                            w / self.width as f32,
                            h / self.height as f32,
                        )
                        .curvature(10.0 + 14.0 * ease)
                        .bevel(10.0 + 10.0 * ease + speed * 4.0)
                        .refraction(12.0 + 10.0 * ease + speed * 8.0)
                        .dispersion(0.15 + speed * 0.06)
                        .blur(self.blur_radius)
                        .specular(1.50 + speed * 0.45)
                        .fresnel(0.80 + speed * 0.15)
                        .rim_boost(1.35 + speed * 0.35)
                        .style_mode(eff_style)
                        .tint(0.0, 0.0, outer_a, is_light_f32)
                        .element_type(27.0)
                        .pointer_pos(ptr.0, ptr.1),
                );
            }
            if (is_frag || is_sub_glass) && t > 0.14 {
                let ta = ((t - 0.14) / 0.86).clamp(0.0, 1.0);
                let gp = crate::appearance::GlassParams {
                    surf_w: self.width as f32,
                    surf_h: self.height as f32,
                    blur_radius: self.blur_radius,
                    style_mode: eff_style,
                    is_light: is_light_f32,
                    alpha: ta,
                    pointer: ptr,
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
                              tw: f32,
                              th: f32,
                              r: f32,
                              hi: bool| {
                    let tx = left + x;
                    let ty = top + y;
                    let hov =
                        hi || (cx_px >= tx && cx_px <= tx + tw && cy_px >= ty && cy_px <= ty + th);
                    if is_frag {
                        v.push(crate::appearance::floating_tile(tx, ty, tw, th, r, gp, hov));
                    } else {
                        v.push(crate::appearance::nested_tile(tx, ty, tw, th, r, gp, hov));
                    }
                };
                // Header: tab track + power button
                push_t(&mut surfaces, 19.0, 17.5, 212.0, 31.0, 10.0, false);
                push_t(
                    &mut surfaces,
                    312.5,
                    18.5,
                    29.0,
                    29.0,
                    9.0,
                    self.hovered_target == Some(HitTarget::PowerBtn),
                );
                if self.current_tab == 0 {
                    if is_frag {
                        // Top clock + telemetry card & calendar card float cleanly
                        push_t(&mut surfaces, 10.0, 56.0, CARD_W - 20.0, 126.0, 18.0, false);
                        push_t(
                            &mut surfaces,
                            10.0,
                            194.0,
                            CARD_W - 20.0,
                            190.0,
                            18.0,
                            false,
                        );
                    } else if !self.weather_temp.is_empty() {
                        let ww =
                            self.font
                                .measure_text(&self.weather_temp, 13.0, FontWeight::SemiBold)
                                + 18.0;
                        push_t(
                            &mut surfaces,
                            CARD_W - 22.0 - ww,
                            63.0,
                            ww,
                            26.0,
                            9.0,
                            false,
                        );
                    }
                    // 4 Quick launch pills
                    let slot_w = (CARD_W - 40.0) / 4.0;
                    for i in 0..4 {
                        let cx = 20.0 + slot_w * (i as f32 + 0.5);
                        let hw = slot_w * 0.44;
                        push_t(&mut surfaces, cx - hw, 395.0, hw * 2.0, 42.0, 11.0, false);
                    }
                } else {
                    // 4 tool tiles (2x2 grid)
                    for row in 0..2 {
                        for col in 0..2 {
                            let tx = 20.0 + col as f32 * (154.0 + 12.0);
                            let ty = 92.0 + row as f32 * (64.0 + 12.0);
                            push_t(&mut surfaces, tx, ty, 154.0, 64.0, 14.0, false);
                        }
                    }
                    if is_frag {
                        // Appearance cluster card
                        push_t(
                            &mut surfaces,
                            10.0,
                            238.0,
                            CARD_W - 20.0,
                            108.0,
                            16.0,
                            false,
                        );
                    }
                    // Eco & Hover toggle pills
                    push_t(
                        &mut surfaces,
                        20.0,
                        351.5,
                        154.0,
                        35.0,
                        10.0,
                        self.power_save,
                    );
                    push_t(
                        &mut surfaces,
                        186.0,
                        351.5,
                        154.0,
                        35.0,
                        10.0,
                        self.hover_effects,
                    );
                    // Footer: Settings & Session Menu
                    push_t(&mut surfaces, 20.0, 400.0, 154.0, 36.0, 11.0, false);
                    push_t(&mut surfaces, 186.0, 400.0, 154.0, 36.0, 11.0, false);
                }
            }
            let _ = renderer.render(&surfaces);
        }
        !self.size_spring.is_at_rest() || !self.tab_spring.is_at_rest()
    }
}

/// Sync external `wf-recorder` state (tiny check invoked only when opening Tools).
pub fn is_recording_active() -> bool {
    Command::new("pgrep")
        .args(["-x", "wf-recorder"])
        .output()
        .is_ok_and(|o| o.status.success())
}

impl ClockWidget {
    fn weather_cache_path() -> String {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/.local/state/atlantis_weather.txt")
    }

    fn spawn_weather_fetch() {
        let path = Self::weather_cache_path();
        std::thread::spawn(move || {
            if let Ok(out) = Command::new("curl")
                .args(["-sS", "--max-time", "5", "https://wttr.in/?format=%t+%C"])
                .output()
            {
                if out.status.success() {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    // Guard against HTML error pages / empty output
                    if !text.is_empty() && !text.contains('<') && text.len() < 48 {
                        if let Some(parent) = std::path::Path::new(&path).parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&path, text);
                    }
                }
            }
        });
    }
}
