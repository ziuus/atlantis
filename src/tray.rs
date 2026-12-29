//! Optional inline Liquid Glass System Tray strip (top-right, left of Control Center).
//! Reads `~/.local/state/atlantis_tray.json` (mtime-gated every 2s) written by
//! `atlantis-tray.py`, renders up to 6 live StatusNotifierItem icons, left-clicks
//! activate, right-clicks open the app's D-Bus context menu, and auto-hides when empty.

use crate::appearance::{floating_tile, GlassParams, PanelLayout};
use crate::icons::decode_first_icon_rgba;
use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use serde::Deserialize;
use smithay_client_toolkit::compositor::{CompositorState, SurfaceData};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceConfigure,
    LayerSurfaceData,
};
use smithay_client_toolkit::shell::WaylandSurface;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const TRAY_W: u32 = 228;
pub const TRAY_H: u32 = 54;
const PILL_H: f32 = 34.0;
const PILL_PAD_R: f32 = 14.0;
const SLOT_W: f32 = 30.0;

/// Resolve `atlantis-tray.py` across user-local source installs, sibling binary
/// installs (`PREFIX`), and Arch/system package installs (`/usr/bin`).
pub fn tray_script_path() -> Option<String> {
    if let Ok(home) = std::env::var("HOME") {
        let local = format!("{home}/.local/bin/atlantis-tray.py");
        if std::path::Path::new(&local).exists() {
            return Some(local);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("atlantis-tray.py");
            if sibling.exists() {
                return Some(sibling.to_string_lossy().into_owned());
            }
        }
    }
    for sys_path in [
        "/usr/bin/atlantis-tray.py",
        "/usr/local/bin/atlantis-tray.py",
    ] {
        if std::path::Path::new(sys_path).exists() {
            return Some(sys_path.to_string());
        }
    }
    None
}
const ICON_SZ: u32 = 20;
const MAX_ITEMS: usize = 6;
const RIGHT_MARGIN: i32 = 102;
const TOP_MARGIN: i32 = 8;

#[derive(Debug, Clone, Deserialize)]
struct TrayRecord {
    #[serde(default)]
    title: String,
    #[serde(default)]
    service: String,
    #[serde(default = "default_path")]
    path: String,
    #[serde(default)]
    icon_name: String,
}

fn default_path() -> String {
    "/StatusNotifierItem".to_string()
}

struct TrayItem {
    title: String,
    service: String,
    path: String,
    icon_rgba: Option<Vec<u8>>,
}

struct TrayWindow {
    surface: wl_surface::WlSurface,
    display: *mut std::ffi::c_void,
}

unsafe impl Send for TrayWindow {}
unsafe impl Sync for TrayWindow {}

impl HasWindowHandle for TrayWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for TrayWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

pub struct TrayWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    window_wrapper: Arc<TrayWindow>,

    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,

    pub enabled: bool,
    pub suppressed: bool,
    pub style_mode: f32,
    pub theme_mode: u32,
    pub panel_layout: PanelLayout,
    pub blur_radius: f32,
    pub hover_effects: bool,
    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,

    items: Vec<TrayItem>,
    last_poll: Instant,
    last_mtime: Option<SystemTime>,
    hovered_idx: Option<usize>,
    cursor_pos: [f32; 2],

    overlay_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    last_key: u64,
    pub needs_redraw: bool,
    pub needs_input_region_update: bool,
    pub accent_color: [u8; 3],
    pub pure_bw: bool,
    font: QuicksandFont,
}

impl TrayWidget {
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
        let (mw, _) = crate::compositor::monitor_size();
        let pos_x = (mw - TRAY_W as i32 - RIGHT_MARGIN).max(0);
        let pos_y = TOP_MARGIN;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-tray"),
            None,
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::RIGHT);
        layer_surface.set_size(TRAY_W, TRAY_H);
        layer_surface.set_margin(TOP_MARGIN, RIGHT_MARGIN, 0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(TrayWindow {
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
            width: TRAY_W,
            height: TRAY_H,
            enabled: false,
            suppressed: false,
            style_mode: 2.0,
            theme_mode: 0,
            panel_layout: PanelLayout::Unified,
            blur_radius: 0.0,
            hover_effects: true,
            wallpaper_crop: None,
            is_wallpaper_light: false,
            items: Vec::new(),
            last_poll: Instant::now() - Duration::from_secs(10),
            last_mtime: None,
            hovered_idx: None,
            cursor_pos: [-10.0, -10.0],
            overlay_buffer: Vec::new(),
            overlay_dirty: true,
            last_key: 0,
            needs_redraw: false,
            needs_input_region_update: true,
            accent_color: [18, 108, 224],
            pure_bw: true,
            font: QuicksandFont::new(),
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn set_screen_geometry(&mut self, w: u32, _h: u32) {
        self.pos_x = (w as i32 - self.width as i32 - RIGHT_MARGIN).max(0);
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
            .expect("Failed to create GlassRenderer for tray");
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
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        self.is_wallpaper_light = WallpaperManager::is_buffer_light(&crop);
        if let Some(r) = &mut self.renderer {
            r.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    fn pill_geom(&self) -> (f32, f32, f32, f32) {
        let count = self.items.len().min(MAX_ITEMS);
        let w = (count as f32 * SLOT_W + 12.0).max(0.0);
        let x = self.width as f32 - w - PILL_PAD_R;
        (x, 0.0, w, PILL_H)
    }

    pub fn is_visible(&self) -> bool {
        self.enabled && !self.suppressed && !self.items.is_empty()
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.is_visible() {
            let (x, y, w, h) = self.pill_geom();
            region.add(x.max(0.0) as i32, y as i32, w.ceil() as i32, h as i32);
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn poll_items(&mut self) {
        if !self.enabled || self.last_poll.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_poll = Instant::now();
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.local/state/atlantis_tray.json");
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime == self.last_mtime {
            return;
        }
        self.last_mtime = mtime;
        let prev_len = self.items.len();
        let mut loaded = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(list) = serde_json::from_str::<Vec<TrayRecord>>(&raw) {
                for rec in list
                    .into_iter()
                    .filter(|r| !r.service.is_empty())
                    .take(MAX_ITEMS)
                {
                    let icon_rgba = decode_first_icon_rgba(&[&rec.icon_name, &rec.title], ICON_SZ);
                    loaded.push(TrayItem {
                        title: if rec.title.is_empty() {
                            "?".to_string()
                        } else {
                            rec.title
                        },
                        service: rec.service,
                        path: rec.path,
                        icon_rgba,
                    });
                }
            }
        }
        let changed = loaded.len() != prev_len || !loaded.is_empty() || !self.items.is_empty();
        self.items = loaded;
        if changed {
            self.overlay_dirty = true;
            self.needs_redraw = true;
            self.needs_input_region_update = true;
        }
    }

    fn hit_index(&self, px: f32, py: f32) -> Option<usize> {
        if !self.is_visible() {
            return None;
        }
        let (gx, gy, gw, gh) = self.pill_geom();
        if px < gx || px > gx + gw || py < gy || py > gy + gh {
            return None;
        }
        let rel = px - (gx + 6.0);
        if rel < 0.0 {
            return None;
        }
        let idx = (rel / SLOT_W).floor() as usize;
        (idx < self.items.len()).then_some(idx)
    }

    fn run_helper(cmd: &str, item: &TrayItem, x: i32, y: i32) {
        let Some(script) = tray_script_path() else {
            return;
        };
        let _ = Command::new("python3")
            .args([
                &script,
                cmd,
                &item.service,
                &item.path,
                &x.to_string(),
                &y.to_string(),
            ])
            .spawn();
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        let px = event.position.0 as f32;
        let py = event.position.1 as f32;
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                self.cursor_pos = [px / self.width as f32, py / self.height as f32];
                let hit = self.hit_index(px, py);
                let changed = hit != self.hovered_idx;
                self.hovered_idx = hit;
                if changed {
                    self.overlay_dirty = true;
                }
                changed
            }
            PointerEventKind::Leave { .. } => {
                self.hovered_idx = None;
                self.cursor_pos = [-10.0, -10.0];
                self.overlay_dirty = true;
                true
            }
            PointerEventKind::Press { button, .. } => {
                if let Some(idx) = self.hit_index(px, py) {
                    let item = &self.items[idx];
                    let sx = self.pos_x + px as i32;
                    let sy = self.pos_y + py as i32;
                    if button == 273 {
                        Self::run_helper("menu", item, sx, sy);
                    } else if button == 272 {
                        Self::run_helper("activate", item, sx, sy);
                    }
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn blit_icon(&mut self, rgba: &[u8], cx: f32, cy: f32) {
        let s = ICON_SZ as i32;
        let x0 = (cx - ICON_SZ as f32 * 0.5).round() as i32;
        let y0 = (cy - ICON_SZ as f32 * 0.5).round() as i32;
        let w = self.width as i32;
        let h = self.height as i32;
        for row in 0..s {
            let dy = y0 + row;
            if dy < 0 || dy >= h {
                continue;
            }
            for col in 0..s {
                let dx = x0 + col;
                if dx < 0 || dx >= w {
                    continue;
                }
                let si = ((row * s + col) * 4) as usize;
                let a = rgba[si + 3] as f32 / 255.0;
                if a <= 0.01 {
                    continue;
                }
                let di = ((dy * w + dx) * 4) as usize;
                let da = self.overlay_buffer[di + 3] as f32 / 255.0;
                let out_a = a + da * (1.0 - a);
                if out_a <= 0.001 {
                    continue;
                }
                for c in 0..3 {
                    let src = rgba[si + c] as f32 / 255.0;
                    let dst = self.overlay_buffer[di + c] as f32 / 255.0;
                    let out = (src * a + dst * da * (1.0 - a)) / out_a;
                    self.overlay_buffer[di + c] = (out * 255.0).round() as u8;
                }
                self.overlay_buffer[di + 3] = (out_a * 255.0).round() as u8;
            }
        }
    }

    fn render_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.enabled.hash(&mut h);
        self.items.len().hash(&mut h);
        for it in &self.items {
            it.service.hash(&mut h);
            it.title.hash(&mut h);
        }
        self.hovered_idx.hash(&mut h);
        self.effective_is_light().hash(&mut h);
        (self.style_mode as i32).hash(&mut h);
        self.panel_layout.hash(&mut h);
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        if !self.is_visible() {
            if let Some(r) = &mut self.renderer {
                if !self.overlay_buffer.is_empty() && self.overlay_buffer.iter().any(|&b| b != 0) {
                    self.overlay_buffer.fill(0);
                    r.update_overlay(self.width, self.height, &self.overlay_buffer);
                }
                let _ = r.render(&[]);
            }
            self.last_key = 0;
            return false;
        }

        let key = self.render_key();
        let upload = self.overlay_dirty || key != self.last_key;
        let (gx, _, gw, gh) = self.pill_geom();
        let is_light = self.effective_is_light();

        if upload {
            let req = (self.width * self.height * 4) as usize;
            if self.overlay_buffer.len() != req {
                self.overlay_buffer.resize(req, 0);
            } else {
                self.overlay_buffer.fill(0);
            }
            let ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
            let hover_bg = if is_light {
                [0, 0, 0, 12]
            } else {
                [255, 255, 255, 14]
            };
            let badge_bg = if is_light {
                [0, 0, 0, 44]
            } else {
                [255, 255, 255, 58]
            };
            let cy = gh * 0.5;
            let count = self.items.len().min(MAX_ITEMS);
            let icons: Vec<(f32, Option<Vec<u8>>, String)> = (0..count)
                .map(|i| {
                    let cx = gx + 6.0 + SLOT_W * (i as f32 + 0.5);
                    (
                        cx,
                        self.items[i].icon_rgba.clone(),
                        self.items[i]
                            .title
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_ascii_uppercase()
                            .to_string(),
                    )
                })
                .collect();
            for (i, (cx, icon_opt, mono)) in icons.iter().enumerate() {
                if self.hovered_idx == Some(i) {
                    UIFont::draw_rounded_rect_fill(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        *cx,
                        cy,
                        12.5,
                        12.5,
                        12.5,
                        hover_bg,
                    );
                }
                if let Some(rgba) = icon_opt {
                    self.blit_icon(rgba, *cx, cy);
                } else {
                    UIFont::draw_rounded_rect_stroke(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        *cx,
                        cy,
                        10.0,
                        10.0,
                        10.0,
                        1.0,
                        badge_bg,
                    );
                    self.font.draw_text_centered(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        mono,
                        *cx,
                        cy,
                        12.5,
                        ink,
                        [0, 0, 0, 0],
                        FontWeight::SemiBold,
                    );
                }
            }
        }

        let is_light_f32 = if is_light { 1.0 } else { 0.0 };
        let ptr = if self.hover_effects && self.hovered_idx.is_some() {
            (self.cursor_pos[0], self.cursor_pos[1])
        } else {
            (-10.0, -10.0)
        };
        if let Some(r) = &mut self.renderer {
            if upload {
                r.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_key = key;
            }
            if self.panel_layout == PanelLayout::Fragmented {
                let gp = GlassParams {
                    surf_w: self.width as f32,
                    surf_h: self.height as f32,
                    blur_radius: self.blur_radius,
                    style_mode: self.style_mode,
                    is_light: is_light_f32,
                    alpha: 1.0,
                    pointer: ptr,
                    element_type: 27.0,
                };
                let count = self.items.len().min(MAX_ITEMS);
                let surfaces: Vec<GlassSurface> = (0..count)
                    .map(|i| {
                        let cx = gx + 6.0 + SLOT_W * (i as f32 + 0.5);
                        floating_tile(
                            cx - 14.0,
                            3.0,
                            28.0,
                            28.0,
                            14.0,
                            gp,
                            self.hovered_idx == Some(i),
                        )
                    })
                    .collect();
                let _ = r.render(&surfaces);
            } else {
                let pill = GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::Capsule)
                    .bounds(
                        gx / self.width as f32,
                        0.0,
                        gw / self.width as f32,
                        gh / self.height as f32,
                    )
                    .curvature(14.0)
                    .bevel(10.0)
                    .refraction(12.0)
                    .dispersion(0.08)
                    .blur(self.blur_radius)
                    .specular(1.15)
                    .fresnel(0.60)
                    .rim_boost(1.05)
                    .style_mode(self.style_mode)
                    .tint(0.0, 0.0, 1.0, is_light_f32)
                    .element_type(27.0)
                    .pointer_pos(ptr.0, ptr.1);
                let _ = r.render(&[pill]);
            }
            true
        } else {
            false
        }
    }
}
