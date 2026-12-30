//! In-shell Liquid Glass Settings Panel (centered `Layer::Overlay`).
//! Gives instant visual control over Theme, Glass Style, Dock Icons, Dock Mode,
//! Edge Hub Position (`middle`/`bottom`), Font Scale, Eco Mode, Hover FX, and
//! solid app backdrop — applying live to every widget and persisting to `config.json`.

use crate::clock::EdgePosition;
use crate::dock::BottomDockMode;
use crate::glass_icons::DockIconStyle;
use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu, Spring, SpringParams, Tokens};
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
use std::sync::Arc;
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const SET_W: u32 = 588;
pub const SET_H: u32 = 592;
const CARD_W: f32 = 540.0;
const CARD_H: f32 = 544.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingsAction {
    None,
    SetTheme(u32),
    SetStyle(u8),
    SetBlur(f32),
    SetPanelLayout(crate::appearance::PanelLayout),
    SetSubGlass(crate::appearance::SubGlassMode),
    SetColorTheme(u8),
    SetDockIcons(DockIconStyle),
    SetDockMode(BottomDockMode),
    SetEdgePosition(EdgePosition),
    ToggleEco,
    ToggleHover,
    ToggleAppBackdrop,
    ToggleTrayStrip,
    ToggleLauncherDetails,
    ToggleLauncherDesc,
    ToggleSnowfall,
    ToggleIslandAutoHide,
    ToggleIslandHover,
    ToggleIslandTopbar,
    ToggleIslandClock,
    SetClockMode(u8),
    SetFontScale(f32),
    OpenWallpaper,
    OpenWindows,
    OpenKeys,
    ReloadConfig,
    OpenSession,
    ApplyPack(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Look,
    Layout,
    Packs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Close,
    Tab(SettingsTab),
    Theme(u32),
    Style(u8),
    Blur(u8),
    PanelLayout(u8),
    SubGlass(u8),
    ColorTheme(u8),
    DockIcon(u8),
    DockMode(u8),
    EdgePos(u8),
    Eco,
    Hover,
    AppBg,
    Tray,
    LauncherDet,
    LauncherDesc,
    Snowfall,
    IslandAutoHide,
    IslandHover,
    IslandTopbar,
    IslandClock,
    ClockMode(u8),
    FontMinus,
    FontPlus,
    Pack(usize),
    Wallpaper,
    Windows,
    Keys,
    Reload,
    Session,
}

struct SettingsWindow {
    surface: wl_surface::WlSurface,
    display: *mut std::ffi::c_void,
}

unsafe impl Send for SettingsWindow {}
unsafe impl Sync for SettingsWindow {}

impl HasWindowHandle for SettingsWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for SettingsWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

pub struct SettingsWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    window_wrapper: Arc<SettingsWindow>,

    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,

    pub is_open: bool,
    pub open_spring: Spring,
    pub cursor_pos: [f32; 2],
    pub is_hovered: bool,
    hovered: Option<Hit>,
    hover_ramp: crate::appearance::HoverRamp,
    tab: SettingsTab,

    pub style_mode: f32,
    pub theme_mode: u32,
    pub accent_color: [u8; 3],
    pub blur_radius: f32,
    pub power_save: bool,
    pub hover_effects: bool,
    pub app_backdrop_solid: bool,
    pub tray_strip: bool,
    pub pure_bw: bool,
    /// 0=B&W, 1=Ocean, 2=Purple, 3=Emerald, 4=Crimson, 5=Amber
    pub color_theme_idx: u8,
    pub launcher_details: bool,
    pub launcher_descriptions: bool,
    pub snowfall: bool,
    pub island_auto_hide: bool,
    pub island_hover_expand: bool,
    pub island_topbar: bool,
    pub island_show_clock: bool,
    pub hero_clock_enabled: bool,
    /// 0=Auto, 1=White, 2=Black, 3=LiquidGlass
    pub hero_clock_theme: u8,
    pub dock_icon_style: DockIconStyle,
    pub dock_mode: BottomDockMode,
    pub edge_position: EdgePosition,
    pub font_scale: f32,
    pub panel_layout: crate::appearance::PanelLayout,
    pub sub_glass: crate::appearance::SubGlassMode,
    pub cached_packs: Vec<(crate::packs::LivingPack, std::path::PathBuf)>,

    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,
    pub overlay_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    pub last_overlay_key: u64,
    pub needs_redraw: bool,
    pub needs_input_region_update: bool,
    pub pending_action: SettingsAction,
    font: QuicksandFont,
}

impl SettingsWidget {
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
        let (mw, mh) = crate::compositor::monitor_size();
        let pos_x = (mw - SET_W as i32) / 2;
        let pos_y = (mh - SET_H as i32) / 2;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-settings"),
            None,
        );
        layer_surface.set_anchor(Anchor::empty());
        layer_surface.set_size(SET_W, SET_H);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(SettingsWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        Self {
            layer_surface: Some(layer_surface),
            surface,
            renderer: None,
            window_wrapper,
            width: SET_W,
            height: SET_H,
            pos_x,
            pos_y,
            is_open: false,
            open_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 360.0,
                    damping: 31.0,
                    mass: 0.9,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            ),
            cursor_pos: [-10.0, -10.0],
            is_hovered: false,
            hovered: None,
            hover_ramp: crate::appearance::HoverRamp::new(),
            tab: SettingsTab::Look,
            style_mode: 2.0,
            theme_mode: 0,
            accent_color: [18, 108, 224],
            blur_radius: 0.0,
            power_save: false,
            hover_effects: true,
            app_backdrop_solid: false,
            tray_strip: false,
            pure_bw: true,
            color_theme_idx: 0,
            launcher_details: false,
            launcher_descriptions: true,
            snowfall: false,
            island_auto_hide: false,
            island_hover_expand: true,
            island_topbar: false,
            island_show_clock: false,
            hero_clock_enabled: true,
            hero_clock_theme: 0,
            dock_icon_style: DockIconStyle::Color,
            dock_mode: BottomDockMode::Floating,
            edge_position: EdgePosition::Middle,
            font_scale: 1.08,
            panel_layout: crate::appearance::PanelLayout::Unified,
            sub_glass: crate::appearance::SubGlassMode::Flat,
            cached_packs: Vec::new(),
            wallpaper_crop: None,
            is_wallpaper_light: false,
            overlay_buffer: Vec::new(),
            overlay_dirty: true,
            last_overlay_key: 0,
            needs_redraw: false,
            needs_input_region_update: true,
            pending_action: SettingsAction::None,
            font: QuicksandFont::new(),
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn take_action(&mut self) -> SettingsAction {
        std::mem::replace(&mut self.pending_action, SettingsAction::None)
    }

    pub fn set_screen_geometry(&mut self, w: u32, h: u32) {
        self.pos_x = (w as i32 - self.width as i32) / 2;
        self.pos_y = (h as i32 - self.height as i32) / 2;
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false,
            2 => true,
            _ => self.is_wallpaper_light,
        }
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut r = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for settings");
        if let Some(crop) = &self.wallpaper_crop {
            r.update_background(self.width, self.height, crop);
        }
        self.renderer = Some(r);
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
        // Use the exact WCAG pitch-black/pitch-white crossover (L > 0.179) so bright
        // backdrops (sky/snow/lake) stay pure clear glass with zero dark overlay.
        self.is_wallpaper_light = crate::dock::DockWidget::text_is_light(
            Some(&crop),
            (self.width as usize, self.height as usize),
            (self.width as f32 * 0.5, self.height as f32 * 0.5),
            ((CARD_W * 0.42) as i32, (CARD_H * 0.42) as i32),
            WallpaperManager::is_buffer_light(&crop),
        );
        if let Some(r) = &mut self.renderer {
            r.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    pub fn open(&mut self) {
        self.is_open = true;
        self.open_spring.set_target(1.0);
        if self.power_save {
            self.open_spring.snap_to_target();
        }
        self.overlay_dirty = true;
        self.cached_packs = crate::packs::list_available_packs();
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn close(&mut self) {
        if !self.is_open {
            return;
        }
        self.is_open = false;
        self.hovered = None;
        self.hover_ramp.clear();
        self.open_spring.set_target(0.0);
        if self.power_save {
            self.open_spring.snap_to_target();
        }
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn toggle(&mut self) {
        if self.is_open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn dismiss_with_escape(&mut self) -> bool {
        if !self.is_open {
            return false;
        }
        self.close();
        true
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_open || self.open_spring.value > 0.05 {
            let x = ((self.width as f32 - CARD_W) * 0.5) as i32;
            let y = ((self.height as f32 - CARD_H) * 0.5) as i32;
            region.add(x, y, CARD_W as i32, CARD_H as i32);
        }
        self.surface.set_input_region(Some(&region));
        self.surface.commit();
        region.destroy();
    }

    fn hit_test(&self, px: f32, py: f32) -> Option<Hit> {
        let left = (self.width as f32 - CARD_W) * 0.5;
        let top = (self.height as f32 - CARD_H) * 0.5;
        let lx = px - left;
        let ly = py - top;
        if !(0.0..=CARD_W).contains(&lx) || !(0.0..=CARD_H).contains(&ly) {
            return None;
        }
        // Close button top-right
        if lx >= CARD_W - 56.0 && ly <= 58.0 {
            return Some(Hit::Close);
        }
        // Header segmented tabs: Look | Layout | Packs (x = 266..482, y = 16..52)
        if (16.0..=52.0).contains(&ly) && (266.0..=482.0).contains(&lx) {
            let idx = ((lx - 266.0) / 72.0).floor().clamp(0.0, 2.0) as u8;
            return Some(Hit::Tab(match idx {
                0 => SettingsTab::Look,
                1 => SettingsTab::Layout,
                _ => SettingsTab::Packs,
            }));
        }
        if self.tab == SettingsTab::Packs && (26.0..=514.0).contains(&lx) {
            let count = self.cached_packs.len().min(6);
            for i in 0..count {
                let col = i % 2;
                let row = i / 2;
                let x0 = 26.0 + col as f32 * 250.0;
                let y0 = 86.0 + row as f32 * 126.0;
                if (x0..=x0 + 238.0).contains(&lx) && (y0..=y0 + 114.0).contains(&ly) {
                    return Some(Hit::Pack(i));
                }
            }
        }
        // Segmented helper rows (7 roomy rows per tab: cy = 112, 168, 224, 280, 336, 392, 448)
        if (166.0..=514.0).contains(&lx) {
            let seg3 = || ((lx - 166.0) / (348.0 / 3.0)).floor().clamp(0.0, 2.0) as u8;
            let seg2 = || ((lx - 166.0) / (348.0 / 2.0)).floor().clamp(0.0, 1.0) as u8;
            let seg4 = || ((lx - 166.0) / (348.0 / 4.0)).floor().clamp(0.0, 3.0) as u8;
            match self.tab {
                SettingsTab::Look => {
                    if (92.0..=132.0).contains(&ly) {
                        return Some(Hit::Theme(seg3() as u32));
                    }
                    if (148.0..=188.0).contains(&ly) {
                        let s = match seg3() {
                            0 => 2,
                            1 => 1,
                            _ => 0,
                        };
                        return Some(Hit::Style(s));
                    }
                    if (204.0..=244.0).contains(&ly) {
                        return Some(Hit::Blur(seg4()));
                    }
                    if (260.0..=300.0).contains(&ly) {
                        return Some(Hit::PanelLayout(seg2()));
                    }
                    if (316.0..=356.0).contains(&ly) {
                        return Some(Hit::SubGlass(seg2()));
                    }
                    if (372.0..=412.0).contains(&ly) {
                        let seg7 = ((lx - 166.0) / (348.0 / 7.0)).floor().clamp(0.0, 6.0) as u8;
                        return Some(Hit::ColorTheme(seg7));
                    }
                    if (428.0..=468.0).contains(&ly) {
                        if lx < 276.0 {
                            return Some(Hit::FontMinus);
                        }
                        if lx > 404.0 {
                            return Some(Hit::FontPlus);
                        }
                    }
                }
                SettingsTab::Layout => {
                    if (92.0..=132.0).contains(&ly) {
                        return Some(Hit::DockIcon(seg3()));
                    }
                    if (148.0..=188.0).contains(&ly) {
                        return Some(Hit::DockMode(seg3()));
                    }
                    if (204.0..=244.0).contains(&ly) {
                        return Some(Hit::EdgePos(seg2()));
                    }
                    if (260.0..=300.0).contains(&ly) {
                        return Some(match seg4() {
                            0 => Hit::Eco,
                            1 => Hit::Hover,
                            2 => Hit::AppBg,
                            _ => Hit::Tray,
                        });
                    }
                    if (316.0..=356.0).contains(&ly) {
                        return Some(match seg3() {
                            0 => Hit::LauncherDet,
                            1 => Hit::LauncherDesc,
                            _ => Hit::Snowfall,
                        });
                    }
                    if (372.0..=412.0).contains(&ly) {
                        return Some(match seg4() {
                            0 => Hit::IslandAutoHide,
                            1 => Hit::IslandHover,
                            2 => Hit::IslandTopbar,
                            _ => Hit::IslandClock,
                        });
                    }
                    if (428.0..=468.0).contains(&ly) {
                        let seg5 = ((lx - 166.0) / (348.0 / 5.0)).floor().clamp(0.0, 4.0) as u8;
                        return Some(Hit::ClockMode(seg5));
                    }
                }
                SettingsTab::Packs => {}
            }
        }
        // Footer buttons (5 pills)
        if (498.0..=536.0).contains(&ly) && (26.0..=514.0).contains(&lx) {
            let idx = ((lx - 26.0) / (488.0 / 5.0)).floor().clamp(0.0, 4.0) as u8;
            return Some(match idx {
                0 => Hit::Wallpaper,
                1 => Hit::Windows,
                2 => Hit::Keys,
                3 => Hit::Reload,
                _ => Hit::Session,
            });
        }
        None
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        if !self.is_open {
            return false;
        }
        let (px, py) = (event.position.0 as f32, event.position.1 as f32);
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                self.is_hovered = true;
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                let hit = self.hit_test(px, py);
                let changed = hit != self.hovered;
                self.hovered = hit;
                if changed {
                    self.hover_ramp.set_active(hit.map(Self::hit_key));
                    self.needs_redraw = true;
                }
                changed || self.hover_effects || self.hover_ramp.is_animating()
            }
            PointerEventKind::Leave { .. } => {
                self.is_hovered = false;
                self.hovered = None;
                self.hover_ramp.set_active(None);
                self.cursor_pos = [-10.0, -10.0];
                self.needs_redraw = true;
                true
            }
            PointerEventKind::Press { button: 272, .. } => {
                let Some(hit) = self.hit_test(px, py) else {
                    self.close();
                    return true;
                };
                match hit {
                    Hit::Close => self.close(),
                    Hit::Tab(tab) => {
                        self.tab = tab;
                        if tab == SettingsTab::Packs {
                            self.cached_packs = crate::packs::list_available_packs();
                        }
                    }
                    Hit::Pack(idx) => self.pending_action = SettingsAction::ApplyPack(idx),
                    Hit::Theme(t) => self.pending_action = SettingsAction::SetTheme(t),
                    Hit::Style(s) => self.pending_action = SettingsAction::SetStyle(s),
                    Hit::Blur(idx) => {
                        let r = match idx {
                            0 => 0.0,
                            1 => 8.0,
                            2 => 16.0,
                            _ => 28.0,
                        };
                        self.pending_action = SettingsAction::SetBlur(r);
                    }
                    Hit::ColorTheme(idx) => {
                        self.pending_action = SettingsAction::SetColorTheme(idx)
                    }
                    Hit::LauncherDet => self.pending_action = SettingsAction::ToggleLauncherDetails,
                    Hit::LauncherDesc => self.pending_action = SettingsAction::ToggleLauncherDesc,
                    Hit::Snowfall => self.pending_action = SettingsAction::ToggleSnowfall,
                    Hit::IslandAutoHide => {
                        self.pending_action = SettingsAction::ToggleIslandAutoHide
                    }
                    Hit::IslandHover => self.pending_action = SettingsAction::ToggleIslandHover,
                    Hit::IslandTopbar => self.pending_action = SettingsAction::ToggleIslandTopbar,
                    Hit::IslandClock => self.pending_action = SettingsAction::ToggleIslandClock,
                    Hit::ClockMode(m) => self.pending_action = SettingsAction::SetClockMode(m),
                    Hit::PanelLayout(i) => {
                        let pl = if i == 0 {
                            crate::appearance::PanelLayout::Unified
                        } else {
                            crate::appearance::PanelLayout::Fragmented
                        };
                        self.pending_action = SettingsAction::SetPanelLayout(pl);
                    }
                    Hit::SubGlass(i) => {
                        let sg = if i == 0 {
                            crate::appearance::SubGlassMode::Flat
                        } else {
                            crate::appearance::SubGlassMode::Glass
                        };
                        self.pending_action = SettingsAction::SetSubGlass(sg);
                    }
                    Hit::DockIcon(i) => {
                        let st = match i {
                            0 => DockIconStyle::Color,
                            1 => DockIconStyle::Glass,
                            _ => DockIconStyle::App,
                        };
                        self.pending_action = SettingsAction::SetDockIcons(st);
                    }
                    Hit::DockMode(i) => {
                        let m = match i {
                            0 => BottomDockMode::Floating,
                            1 => BottomDockMode::AttachedStraight,
                            _ => BottomDockMode::AttachedCurved,
                        };
                        self.pending_action = SettingsAction::SetDockMode(m);
                    }
                    Hit::EdgePos(i) => {
                        let p = if i == 0 {
                            EdgePosition::Middle
                        } else {
                            EdgePosition::Bottom
                        };
                        self.pending_action = SettingsAction::SetEdgePosition(p);
                    }
                    Hit::Eco => self.pending_action = SettingsAction::ToggleEco,
                    Hit::Hover => self.pending_action = SettingsAction::ToggleHover,
                    Hit::AppBg => self.pending_action = SettingsAction::ToggleAppBackdrop,
                    Hit::Tray => self.pending_action = SettingsAction::ToggleTrayStrip,
                    Hit::FontMinus => {
                        let s = (self.font_scale - 0.05).clamp(0.85, 1.35);
                        self.pending_action = SettingsAction::SetFontScale(s);
                    }
                    Hit::FontPlus => {
                        let s = (self.font_scale + 0.05).clamp(0.85, 1.35);
                        self.pending_action = SettingsAction::SetFontScale(s);
                    }
                    Hit::Wallpaper => {
                        self.pending_action = SettingsAction::OpenWallpaper;
                        self.close();
                    }
                    Hit::Windows => {
                        self.pending_action = SettingsAction::OpenWindows;
                        self.close();
                    }
                    Hit::Keys => {
                        self.pending_action = SettingsAction::OpenKeys;
                        self.close();
                    }
                    Hit::Reload => self.pending_action = SettingsAction::ReloadConfig,
                    Hit::Session => {
                        self.pending_action = SettingsAction::OpenSession;
                        self.close();
                    }
                }
                self.overlay_dirty = true;
                true
            }
            _ => false,
        }
    }

    fn hit_key(hit: Hit) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&hit).hash(&mut h);
        match hit {
            Hit::Tab(t) => (t as u8).hash(&mut h),
            Hit::Theme(v) => v.hash(&mut h),
            Hit::Style(v)
            | Hit::Blur(v)
            | Hit::DockIcon(v)
            | Hit::DockMode(v)
            | Hit::EdgePos(v)
            | Hit::PanelLayout(v)
            | Hit::SubGlass(v)
            | Hit::ClockMode(v)
            | Hit::ColorTheme(v) => v.hash(&mut h),
            Hit::Pack(i) => i.hash(&mut h),
            _ => {}
        }
        h.finish()
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.open_spring.is_at_rest() || self.hover_ramp.is_animating();
            self.open_spring.snap_to_target();
            self.hover_ramp.set_active(self.hovered.map(Self::hit_key));
            self.hover_ramp.update(1.0);
            if changed {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let hover_anim = self.hover_ramp.update(dt);
        if hover_anim {
            self.needs_redraw = true;
        }
        if self.open_spring.is_at_rest() {
            return self.hover_ramp.is_animating();
        }
        let eff_dt = dt.clamp(0.001, 0.05);
        let steps = (eff_dt * 240.0).ceil().clamp(1.0, 12.0) as usize;
        for _ in 0..steps {
            self.open_spring.update(eff_dt / steps as f32);
        }
        if (self.open_spring.value - self.open_spring.target).abs() < 0.003
            && self.open_spring.velocity.abs() < 0.02
        {
            self.open_spring.snap_to_target();
        }
        true
    }

    fn overlay_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.effective_is_light().hash(&mut h);
        (self.tab as u8).hash(&mut h);
        self.theme_mode.hash(&mut h);
        (self.style_mode as i32).hash(&mut h);
        (self.blur_radius as i32).hash(&mut h);
        self.pure_bw.hash(&mut h);
        self.color_theme_idx.hash(&mut h);
        self.launcher_details.hash(&mut h);
        self.launcher_descriptions.hash(&mut h);
        self.snowfall.hash(&mut h);
        self.island_auto_hide.hash(&mut h);
        self.island_hover_expand.hash(&mut h);
        self.island_topbar.hash(&mut h);
        self.island_show_clock.hash(&mut h);
        self.hero_clock_enabled.hash(&mut h);
        self.hero_clock_theme.hash(&mut h);
        (self.dock_icon_style as u8).hash(&mut h);
        (self.dock_mode as u8).hash(&mut h);
        (self.edge_position as u8).hash(&mut h);
        self.panel_layout.hash(&mut h);
        self.sub_glass.hash(&mut h);
        self.power_save.hash(&mut h);
        self.hover_effects.hash(&mut h);
        self.app_backdrop_solid.hash(&mut h);
        self.tray_strip.hash(&mut h);
        ((self.font_scale * 100.0) as i32).hash(&mut h);
        self.accent_color.hash(&mut h);
        self.hover_ramp.hash_into(&mut h);
        h.finish()
    }

    fn render_overlay(&mut self) {
        let len = (self.width * self.height * 4) as usize;
        if self.overlay_buffer.len() != len {
            self.overlay_buffer.resize(len, 0);
        }
        self.overlay_buffer.fill(0);

        let left = (self.width as f32 - CARD_W) * 0.5;
        let top = (self.height as f32 - CARD_H) * 0.5;
        let is_light = self.effective_is_light();
        let crop_ref = self.wallpaper_crop.as_deref();
        let dims = (self.width as usize, self.height as usize);
        let auto_theme = self.theme_mode == 0;
        // Pure pitch black or pitch white directly sampled behind each label (zero overlay, zero halo).
        let text_ink = |cx: f32, cy: f32, hw: i32, hh: i32| -> ([u8; 4], [u8; 4]) {
            let dark_text = if auto_theme {
                crate::dock::DockWidget::text_is_light(crop_ref, dims, (cx, cy), (hw, hh), is_light)
            } else {
                is_light
            };
            (
                crate::theme::sloped_ink(dark_text, self.pure_bw, self.accent_color),
                [0, 0, 0, 0],
            )
        };
        let use_glass_tiles = self.panel_layout == crate::appearance::PanelLayout::Fragmented
            || self.sub_glass == crate::appearance::SubGlassMode::Glass;
        let tile = if use_glass_tiles {
            [0, 0, 0, 0]
        } else if is_light {
            [0, 0, 0, 5]
        } else {
            [255, 255, 255, 6]
        };
        let tile_hi = if use_glass_tiles {
            if is_light {
                [0, 0, 0, 5]
            } else {
                [255, 255, 255, 6]
            }
        } else if is_light {
            [0, 0, 0, 10]
        } else {
            [255, 255, 255, 12]
        };
        // ONE calm unified active pill style across the whole panel (no checkerboard).
        // High alpha prevents linear-space snow bleed from turning black pills mid-grey.
        let (active_bg, active_fg) = if is_light {
            ([0, 0, 0, 245], [255, 255, 255, 255])
        } else {
            ([255, 255, 255, 245], [0, 0, 0, 255])
        };
        let div = if is_light {
            [0, 0, 0, 24]
        } else {
            [255, 255, 255, 26]
        };
        let buf = &mut self.overlay_buffer;

        // Header
        let (hdr_ink, hdr_sh) = text_ink(left + 98.0, top + 32.0, 72, 12);
        self.font.draw_text_centered_y(
            buf,
            self.width,
            self.height,
            "Manage Atlantis",
            left + 28.0,
            top + 32.0,
            19.5,
            hdr_ink,
            hdr_sh,
            FontWeight::SemiBold,
        );
        let (sub_ink, sub_sh) = text_ink(left + 120.0, top + 54.0, 92, 8);
        self.font.draw_text_centered_y(
            buf,
            self.width,
            self.height,
            "Changes apply live & save automatically",
            left + 28.0,
            top + 54.0,
            12.2,
            sub_ink,
            sub_sh,
            FontWeight::Medium,
        );
        // Header 3-tab switcher: Look | Layout | Packs (x = 266..482, cy = 34)
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            left + 374.0,
            top + 34.0,
            108.0,
            16.5,
            10.0,
            tile,
        );
        for (i, (label, t)) in [
            ("Look", SettingsTab::Look),
            ("Layout", SettingsTab::Layout),
            ("Packs", SettingsTab::Packs),
        ]
        .iter()
        .enumerate()
        {
            let cx = left + 302.0 + i as f32 * 72.0;
            let active = self.tab == *t;
            if active {
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx,
                    top + 34.0,
                    34.0,
                    13.5,
                    8.0,
                    active_bg,
                );
            } else {
                let ht = self.hover_ramp.get(Self::hit_key(Hit::Tab(*t)));
                if ht > 0.01 {
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        cx,
                        top + 34.0,
                        34.0,
                        13.5,
                        8.0,
                        crate::appearance::HoverRamp::lerp_rgba([0, 0, 0, 0], tile_hi, ht),
                    );
                }
            }
            let (ti, ts) = if active {
                (active_fg, [0, 0, 0, 0])
            } else {
                text_ink(cx, top + 34.0, 30, 10)
            };
            self.font.draw_text_centered(
                buf,
                self.width,
                self.height,
                label,
                cx,
                top + 34.0,
                13.0,
                ti,
                ts,
                FontWeight::SemiBold,
            );
        }
        let close_bg = crate::appearance::HoverRamp::lerp_rgba(
            tile,
            tile_hi,
            self.hover_ramp.get(Self::hit_key(Hit::Close)),
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            left + CARD_W - 36.0,
            top + 36.0,
            14.0,
            14.0,
            9.0,
            close_bg,
        );
        let (x_ink, _x_sh) = text_ink(left + CARD_W - 36.0, top + 35.5, 12, 12);
        UIFont::draw_close_icon(
            buf,
            self.width,
            self.height,
            left + CARD_W - 36.0,
            top + 36.0,
            5.5,
            x_ink,
        );
        UIFont::draw_segment(
            buf,
            self.width,
            self.height,
            (left + 26.0, top + 72.0),
            (left + CARD_W - 26.0, top + 72.0),
            1.0,
            div,
        );

        let seg_row = |buf: &mut [u8], y: f32, label: &str, opts: &[(&str, bool, Hit)]| {
            let (lbl_ink, lbl_sh) = text_ink(left + 68.0, top + y, 42, 9);
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                label,
                left + 28.0,
                top + y,
                13.8,
                lbl_ink,
                lbl_sh,
                FontWeight::SemiBold,
            );
            let n = opts.len() as f32;
            let track_x = left + 166.0;
            let track_w = 348.0;
            let sw = track_w / n;
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                track_x + track_w * 0.5,
                top + y,
                track_w * 0.5,
                16.5,
                10.0,
                tile,
            );
            for (i, &(text, active, hit)) in opts.iter().enumerate() {
                let scx = track_x + sw * (i as f32 + 0.5);
                if active {
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        scx,
                        top + y,
                        sw * 0.5 - 3.0,
                        13.5,
                        8.0,
                        active_bg,
                    );
                } else {
                    let ht = self.hover_ramp.get(Self::hit_key(hit));
                    if ht > 0.01 {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            scx,
                            top + y,
                            sw * 0.5 - 3.0,
                            13.5,
                            8.0,
                            crate::appearance::HoverRamp::lerp_rgba([0, 0, 0, 0], tile_hi, ht),
                        );
                    }
                }
                let (opt_ink, opt_sh) = if active {
                    (active_fg, [0, 0, 0, 0])
                } else {
                    text_ink(scx, top + y, (sw * 0.34) as i32, 9)
                };
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    text,
                    scx,
                    top + y,
                    13.0,
                    opt_ink,
                    opt_sh,
                    FontWeight::SemiBold,
                );
            }
        };

        let toggle_row = |buf: &mut [u8], y: f32, label: &str, opts: &[(&str, bool, Hit)]| {
            let (lbl_ink, lbl_sh) = text_ink(left + 68.0, top + y, 42, 9);
            self.font.draw_text_centered_y(
                buf,
                self.width,
                self.height,
                label,
                left + 28.0,
                top + y,
                13.8,
                lbl_ink,
                lbl_sh,
                FontWeight::SemiBold,
            );
            let tw = 348.0 / opts.len() as f32;
            for (i, &(text, on, hit)) in opts.iter().enumerate() {
                let cx = left + 166.0 + tw * (i as f32 + 0.5);
                let bg = if on {
                    active_bg
                } else {
                    crate::appearance::HoverRamp::lerp_rgba(
                        tile,
                        tile_hi,
                        self.hover_ramp.get(Self::hit_key(hit)),
                    )
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx,
                    top + y,
                    tw * 0.5 - 3.0,
                    16.5,
                    10.0,
                    bg,
                );
                let (t_ink, t_sh) = if on {
                    (active_fg, [0, 0, 0, 0])
                } else {
                    text_ink(cx, top + y, (tw * 0.34) as i32, 9)
                };
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    text,
                    cx,
                    top + y,
                    12.6,
                    t_ink,
                    t_sh,
                    FontWeight::SemiBold,
                );
            }
        };

        match self.tab {
            SettingsTab::Look => {
                seg_row(
                    buf,
                    112.0,
                    "Theme",
                    &[
                        ("Auto", self.theme_mode == 0, Hit::Theme(0)),
                        ("Dark", self.theme_mode == 1, Hit::Theme(1)),
                        ("Light", self.theme_mode == 2, Hit::Theme(2)),
                    ],
                );
                seg_row(
                    buf,
                    168.0,
                    "Glass Style",
                    &[
                        ("Liquid", self.style_mode >= 1.5, Hit::Style(2)),
                        (
                            "Frost",
                            self.style_mode >= 0.5 && self.style_mode < 1.5,
                            Hit::Style(1),
                        ),
                        ("Solid", self.style_mode < 0.5, Hit::Style(0)),
                    ],
                );
                seg_row(
                    buf,
                    224.0,
                    "Blur",
                    &[
                        ("Off", self.blur_radius < 1.0, Hit::Blur(0)),
                        (
                            "Soft",
                            self.blur_radius >= 1.0 && self.blur_radius < 12.0,
                            Hit::Blur(1),
                        ),
                        (
                            "Mid",
                            self.blur_radius >= 12.0 && self.blur_radius < 22.0,
                            Hit::Blur(2),
                        ),
                        ("Deep", self.blur_radius >= 22.0, Hit::Blur(3)),
                    ],
                );
                seg_row(
                    buf,
                    280.0,
                    "Panel Layout",
                    &[
                        (
                            "Unified",
                            self.panel_layout == crate::appearance::PanelLayout::Unified,
                            Hit::PanelLayout(0),
                        ),
                        (
                            "Fragmented",
                            self.panel_layout == crate::appearance::PanelLayout::Fragmented,
                            Hit::PanelLayout(1),
                        ),
                    ],
                );
                seg_row(
                    buf,
                    336.0,
                    "Sub-Controls",
                    &[
                        (
                            "Flat",
                            self.sub_glass == crate::appearance::SubGlassMode::Flat,
                            Hit::SubGlass(0),
                        ),
                        (
                            "Glass",
                            self.sub_glass == crate::appearance::SubGlassMode::Glass,
                            Hit::SubGlass(1),
                        ),
                    ],
                );
                seg_row(
                    buf,
                    392.0,
                    "Color",
                    &[
                        ("B&W", self.color_theme_idx == 0, Hit::ColorTheme(0)),
                        ("Ocean", self.color_theme_idx == 1, Hit::ColorTheme(1)),
                        ("Purple", self.color_theme_idx == 2, Hit::ColorTheme(2)),
                        ("Green", self.color_theme_idx == 3, Hit::ColorTheme(3)),
                        ("Red", self.color_theme_idx == 4, Hit::ColorTheme(4)),
                        ("Amber", self.color_theme_idx == 5, Hit::ColorTheme(5)),
                        ("Auto", self.color_theme_idx == 6, Hit::ColorTheme(6)),
                    ],
                );

                // Font Scale stepper
                let (fs_lbl_ink, fs_lbl_sh) = text_ink(left + 62.0, top + 448.0, 34, 9);
                self.font.draw_text_centered_y(
                    buf,
                    self.width,
                    self.height,
                    "Font Scale",
                    left + 28.0,
                    top + 448.0,
                    13.8,
                    fs_lbl_ink,
                    fs_lbl_sh,
                    FontWeight::SemiBold,
                );
                let pct_str = format!("{}%", (self.font_scale * 100.0).round() as u32);
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    left + 220.0,
                    top + 448.0,
                    46.0,
                    15.5,
                    9.0,
                    crate::appearance::HoverRamp::lerp_rgba(
                        tile,
                        tile_hi,
                        self.hover_ramp.get(Self::hit_key(Hit::FontMinus)),
                    ),
                );
                let (fm_ink, fm_sh) = text_ink(left + 220.0, top + 448.0, 22, 9);
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    "-",
                    left + 220.0,
                    top + 448.0,
                    16.0,
                    fm_ink,
                    fm_sh,
                    FontWeight::SemiBold,
                );
                let (fpct_ink, fpct_sh) = text_ink(left + 340.0, top + 448.0, 26, 9);
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    &pct_str,
                    left + 340.0,
                    top + 448.0,
                    14.0,
                    fpct_ink,
                    fpct_sh,
                    FontWeight::SemiBold,
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    left + 460.0,
                    top + 448.0,
                    46.0,
                    15.5,
                    9.0,
                    crate::appearance::HoverRamp::lerp_rgba(
                        tile,
                        tile_hi,
                        self.hover_ramp.get(Self::hit_key(Hit::FontPlus)),
                    ),
                );
                let (fp_ink, fp_sh) = text_ink(left + 460.0, top + 448.0, 22, 9);
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    "+",
                    left + 460.0,
                    top + 448.0,
                    16.0,
                    fp_ink,
                    fp_sh,
                    FontWeight::SemiBold,
                );
            }
            SettingsTab::Layout => {
                seg_row(
                    buf,
                    112.0,
                    "Dock Icons",
                    &[
                        (
                            "Color",
                            self.dock_icon_style == DockIconStyle::Color,
                            Hit::DockIcon(0),
                        ),
                        (
                            "Glass",
                            self.dock_icon_style == DockIconStyle::Glass,
                            Hit::DockIcon(1),
                        ),
                        (
                            "App",
                            self.dock_icon_style == DockIconStyle::App,
                            Hit::DockIcon(2),
                        ),
                    ],
                );
                seg_row(
                    buf,
                    168.0,
                    "Dock Mode",
                    &[
                        (
                            "Floating",
                            self.dock_mode == BottomDockMode::Floating,
                            Hit::DockMode(0),
                        ),
                        (
                            "Straight",
                            self.dock_mode == BottomDockMode::AttachedStraight,
                            Hit::DockMode(1),
                        ),
                        (
                            "Curved",
                            self.dock_mode == BottomDockMode::AttachedCurved,
                            Hit::DockMode(2),
                        ),
                    ],
                );
                seg_row(
                    buf,
                    224.0,
                    "Edge Hubs",
                    &[
                        (
                            "Middle",
                            self.edge_position == EdgePosition::Middle,
                            Hit::EdgePos(0),
                        ),
                        (
                            "Bottom",
                            self.edge_position == EdgePosition::Bottom,
                            Hit::EdgePos(1),
                        ),
                    ],
                );
                toggle_row(
                    buf,
                    280.0,
                    "Behavior",
                    &[
                        ("Eco", self.power_save, Hit::Eco),
                        ("Hover", self.hover_effects, Hit::Hover),
                        ("Solid BG", self.app_backdrop_solid, Hit::AppBg),
                        ("Tray", self.tray_strip, Hit::Tray),
                    ],
                );
                toggle_row(
                    buf,
                    336.0,
                    "Launcher",
                    &[
                        ("Details", self.launcher_details, Hit::LauncherDet),
                        (
                            "Descriptions",
                            self.launcher_descriptions,
                            Hit::LauncherDesc,
                        ),
                        ("Snowfall", self.snowfall, Hit::Snowfall),
                    ],
                );
                toggle_row(
                    buf,
                    392.0,
                    "Island",
                    &[
                        ("Auto-hide", self.island_auto_hide, Hit::IslandAutoHide),
                        ("Hover", self.island_hover_expand, Hit::IslandHover),
                        ("Topbar", self.island_topbar, Hit::IslandTopbar),
                        ("Clock", self.island_show_clock, Hit::IslandClock),
                    ],
                );
                seg_row(
                    buf,
                    448.0,
                    "Clock",
                    &[
                        (
                            "Auto",
                            self.hero_clock_enabled && self.hero_clock_theme == 0,
                            Hit::ClockMode(0),
                        ),
                        (
                            "White",
                            self.hero_clock_enabled && self.hero_clock_theme == 1,
                            Hit::ClockMode(1),
                        ),
                        (
                            "Black",
                            self.hero_clock_enabled && self.hero_clock_theme == 2,
                            Hit::ClockMode(2),
                        ),
                        (
                            "Glass",
                            self.hero_clock_enabled && self.hero_clock_theme == 3,
                            Hit::ClockMode(3),
                        ),
                        ("Off", !self.hero_clock_enabled, Hit::ClockMode(4)),
                    ],
                );
            }
            SettingsTab::Packs => {
                if self.cached_packs.is_empty() {
                    let (ei, es) = text_ink(left + CARD_W * 0.5, top + 240.0, 120, 14);
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        "No packs found in ~/.local/share/atlantis/packs",
                        left + CARD_W * 0.5,
                        top + 240.0,
                        13.0,
                        ei,
                        es,
                        FontWeight::Medium,
                    );
                } else {
                    for (i, (pack, _dir)) in self.cached_packs.iter().take(6).enumerate() {
                        let col = i % 2;
                        let row = i / 2;
                        let card_x0 = left + 26.0 + col as f32 * 250.0;
                        let card_cx = card_x0 + 119.0;
                        let card_cy = top + 143.0 + row as f32 * 126.0;
                        let ht = self.hover_ramp.get(Self::hit_key(Hit::Pack(i)));
                        let card_bg = crate::appearance::HoverRamp::lerp_rgba(tile, tile_hi, ht);
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            card_cx,
                            card_cy,
                            119.0,
                            57.0,
                            14.0,
                            card_bg,
                        );
                        let (ni, ns) = text_ink(card_x0 + 70.0, card_cy - 30.0, 90, 10);
                        let name_s: String = pack.name.chars().take(16).collect();
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &name_s,
                            card_x0 + 14.0,
                            card_cy - 30.0,
                            14.0,
                            ni,
                            ns,
                            FontWeight::SemiBold,
                        );
                        let badge = match pack.price_tier.as_str() {
                            "free" => "FREE",
                            "paid" => "PRO",
                            _ => "CUSTOM",
                        };
                        let badge_bg = if pack.price_tier == "free" {
                            active_bg
                        } else {
                            tile_hi
                        };
                        let badge_fg = if pack.price_tier == "free" {
                            active_fg
                        } else {
                            ni
                        };
                        let badge_cx = card_x0 + 198.0;
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            badge_cx,
                            card_cy - 30.0,
                            24.0,
                            10.0,
                            5.5,
                            badge_bg,
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            badge,
                            badge_cx,
                            card_cy - 30.0,
                            9.6,
                            badge_fg,
                            [0, 0, 0, 0],
                            FontWeight::SemiBold,
                        );

                        let (ti, ts) = text_ink(card_cx, card_cy + 14.0, 160, 8);
                        let arch = format!(
                            "{} · {}",
                            pack.settings
                                .get("panel_layout")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unified"),
                            pack.settings
                                .get("radius_preset")
                                .and_then(|v| v.as_str())
                                .unwrap_or("pill")
                        );
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &arch,
                            card_x0 + 14.0,
                            card_cy - 2.0,
                            11.0,
                            [ti[0], ti[1], ti[2], 195],
                            ts,
                            FontWeight::Medium,
                        );

                        let tag: String = if pack.tagline.chars().count() > 29 {
                            let mut s: String = pack.tagline.chars().take(28).collect();
                            s.push('…');
                            s
                        } else {
                            pack.tagline.clone()
                        };
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &tag,
                            card_x0 + 14.0,
                            card_cy + 24.0,
                            11.2,
                            [ti[0], ti[1], ti[2], 220],
                            ts,
                            FontWeight::Medium,
                        );
                    }
                }
            }
        }
        UIFont::draw_segment(
            buf,
            self.width,
            self.height,
            (left + 26.0, top + 488.0),
            (left + CARD_W - 26.0, top + 488.0),
            1.0,
            div,
        );

        // Footer quick actions (5 crisp 1-click pills — no CLI needed)
        let fw = 488.0 / 5.0;
        for (i, (label, hit)) in [
            ("Wallpaper", Hit::Wallpaper),
            ("Windows", Hit::Windows),
            ("Keybinds", Hit::Keys),
            ("Reload", Hit::Reload),
            ("Session", Hit::Session),
        ]
        .iter()
        .enumerate()
        {
            let cx = left + 26.0 + fw * (i as f32 + 0.5);
            UIFont::draw_rounded_rect_fill(
                buf,
                self.width,
                self.height,
                cx,
                top + 518.0,
                fw * 0.5 - 4.0,
                15.0,
                9.0,
                crate::appearance::HoverRamp::lerp_rgba(
                    tile,
                    tile_hi,
                    self.hover_ramp.get(Self::hit_key(*hit)),
                ),
            );
            let (btn_ink, btn_sh) = text_ink(cx, top + 518.0, 32, 9);
            self.font.draw_text_centered(
                buf,
                self.width,
                self.height,
                label,
                cx,
                top + 518.0,
                12.4,
                btn_ink,
                btn_sh,
                FontWeight::SemiBold,
            );
        }
    }

    pub fn draw(&mut self) -> bool {
        let t = self.open_spring.value.clamp(0.0, 1.0);
        if !self.is_open && t <= 0.005 {
            if let Some(r) = &mut self.renderer {
                if !self.overlay_buffer.is_empty() {
                    self.overlay_buffer.fill(0);
                    r.update_overlay(self.width, self.height, &self.overlay_buffer);
                    self.overlay_buffer = Vec::new();
                }
                self.overlay_dirty = true;
                self.last_overlay_key = 0;
                let _ = r.render(&[]);
            }
            return false;
        }
        let fade = t * t * (3.0 - 2.0 * t);
        let key = self.overlay_key();
        let upload = self.overlay_dirty || key != self.last_overlay_key;
        if upload {
            self.render_overlay();
        }
        let left = (self.width as f32 - CARD_W) * 0.5;
        let top = (self.height as f32 - CARD_H) * 0.5 + (1.0 - fade) * 14.0;
        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };

        if let Some(r) = &mut self.renderer {
            if upload {
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = key;
            }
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
            let is_frag = self.panel_layout == crate::appearance::PanelLayout::Fragmented;
            let is_sub_glass = self.sub_glass == crate::appearance::SubGlassMode::Glass;
            // Balanced interior bokeh for dense Settings menu cards (respects user blur > 8px).
            let menu_blur = self.blur_radius.max(8.0);
            let mut surfaces: Vec<GlassSurface> = Vec::with_capacity(20);
            if !is_frag {
                surfaces.push(
                    GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::RoundedRectangle {
                            radius: Tokens::RADIUS_OUTER,
                        })
                        .bounds(
                            left / self.width as f32,
                            top / self.height as f32,
                            CARD_W / self.width as f32,
                            CARD_H / self.height as f32,
                        )
                        .curvature(20.0)
                        .bevel(20.0)
                        .refraction(22.0)
                        .dispersion(0.15)
                        .blur(menu_blur)
                        .specular(1.50)
                        .fresnel(0.80)
                        .rim_boost(1.35)
                        .style_mode(self.style_mode)
                        .tint(0.0, 0.0, fade, is_light_f32)
                        .element_type(27.0)
                        .pointer_pos(ptr.0, ptr.1),
                );
            }
            if is_frag || is_sub_glass {
                let gp = crate::appearance::GlassParams {
                    surf_w: self.width as f32,
                    surf_h: self.height as f32,
                    blur_radius: menu_blur,
                    style_mode: self.style_mode,
                    is_light: is_light_f32,
                    alpha: fade,
                    pointer: ptr,
                    element_type: 27.0,
                };
                let push_t = |v: &mut Vec<GlassSurface>,
                              x: f32,
                              y: f32,
                              w: f32,
                              h: f32,
                              r: f32,
                              hi: bool| {
                    if is_frag {
                        v.push(crate::appearance::floating_tile(
                            left + x,
                            top + y,
                            w,
                            h,
                            r,
                            gp,
                            hi,
                        ));
                    } else {
                        v.push(crate::appearance::nested_tile(
                            left + x,
                            top + y,
                            w,
                            h,
                            r,
                            gp,
                            hi,
                        ));
                    }
                };
                if is_frag {
                    // Header bar + close pill
                    push_t(&mut surfaces, 16.0, 14.0, CARD_W - 76.0, 48.0, 16.0, false);
                    push_t(
                        &mut surfaces,
                        CARD_W - 50.0,
                        22.0,
                        28.0,
                        28.0,
                        9.0,
                        self.hovered == Some(Hit::Close),
                    );
                    // Group 1: Appearance & Controls
                    push_t(&mut surfaces, 14.0, 78.0, CARD_W - 28.0, 232.0, 20.0, false);
                    // Group 2: Dock & Layout
                    push_t(
                        &mut surfaces,
                        14.0,
                        322.0,
                        CARD_W - 28.0,
                        174.0,
                        20.0,
                        false,
                    );
                } else {
                    push_t(
                        &mut surfaces,
                        CARD_W - 50.0,
                        22.0,
                        28.0,
                        28.0,
                        9.0,
                        self.hovered == Some(Hit::Close),
                    );
                    for ry in [112.0f32, 168.0, 224.0, 280.0, 336.0, 392.0, 448.0] {
                        if self.tab == SettingsTab::Layout && ry == 280.0 {
                            let tw = 348.0 / 4.0;
                            for i in 0..4 {
                                let x = 166.0 + tw * i as f32 + 3.0;
                                push_t(&mut surfaces, x, ry - 16.5, tw - 6.0, 33.0, 10.0, false);
                            }
                        } else if self.tab == SettingsTab::Look && ry == 448.0 {
                            push_t(
                                &mut surfaces,
                                174.0,
                                ry - 15.5,
                                92.0,
                                31.0,
                                9.0,
                                self.hovered == Some(Hit::FontMinus),
                            );
                            push_t(
                                &mut surfaces,
                                414.0,
                                ry - 15.5,
                                92.0,
                                31.0,
                                9.0,
                                self.hovered == Some(Hit::FontPlus),
                            );
                        } else {
                            push_t(&mut surfaces, 166.0, ry - 16.5, 348.0, 33.0, 10.0, false);
                        }
                    }
                }
                // Footer 5 quick action pills (float in Fragmented, nested in SubGlass)
                let fw = 488.0 / 5.0;
                for i in 0..5 {
                    let x = 26.0 + fw * i as f32 + 4.0;
                    push_t(&mut surfaces, x, 503.0, fw - 8.0, 30.0, 10.0, false);
                }
            }
            let _ = r.render(&surfaces);
        }
        !self.open_spring.is_at_rest()
    }
}
