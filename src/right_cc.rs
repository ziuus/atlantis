//! Standalone Top-Right macOS 26 Control Center (`Anchor::TOP | Anchor::RIGHT`).
//! Keeps quick settings, sleek glass rail sliders, appearance mode, and the Power menu trigger
//! cleanly separated from both the Center Dynamic Island and the Left-Edge Tasks/Agenda hub.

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
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const CC_CARD_W: f32 = 360.0;
pub const CC_CARD_H: f32 = 406.0;
pub const CC_PAD: f32 = 24.0;
pub const CC_COMPACT_W: f32 = 82.0;
pub const CC_COMPACT_H: f32 = 34.0;

/// Action returned to `ShellApp` when a shell-level toggle or Power trigger fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    None,
    CycleStyle,
    CycleTheme,
    TogglePowerSave,
    ToggleDnd,
    OpenPowerMenu,
    OpenClipboard,
    OpenSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CcView {
    Main,
    Wifi,
    Bluetooth,
}

#[derive(Debug, Clone)]
pub struct WifiNet {
    pub ssid: String,
    pub signal: u32,
    pub active: bool,
    pub secured: bool,
}

#[derive(Debug, Clone)]
pub struct BtDevice {
    pub mac: String,
    pub name: String,
    pub connected: bool,
}

type CcPollResult = (bool, bool, u32, bool, u32, bool);

#[derive(Debug, Clone, Copy)]
pub struct CcRows {
    pub wifi_cy: Option<f32>,
    pub toggles_cy: Option<f32>,
    pub vol_cy: Option<f32>,
    pub bri_cy: Option<f32>,
    pub theme_cy: Option<f32>,
    pub util_cy: Option<f32>,
    pub card_h: f32,
}

pub struct RightControlState {
    pub wifi_on: bool,
    pub bt_on: bool,
    pub vol_pct: u32,
    pub vol_muted: bool,
    pub bright_pct: u32,
    pub dragging: Option<u8>, // Some(0) = sound, Some(1) = display
    pub last_poll: Instant,
    pub dnd_on: bool,
    pub recording: bool,
    pub view: CcView,
    pub layout: crate::appearance::CcLayout,
    pub row_order: Option<Vec<crate::appearance::CcSection>>,
    pub wifi_nets: Vec<WifiNet>,
    pub bt_devices: Vec<BtDevice>,
    pub hover_ramp: crate::appearance::HoverRamp,
    poll_rx: Option<std::sync::mpsc::Receiver<CcPollResult>>,
    poll_in_flight: bool,
}

impl Default for RightControlState {
    fn default() -> Self {
        Self::new()
    }
}

impl RightControlState {
    pub fn new() -> Self {
        Self {
            wifi_on: true,
            bt_on: false,
            vol_pct: 30,
            vol_muted: false,
            bright_pct: 50,
            dragging: None,
            last_poll: Instant::now() - Duration::from_secs(60),
            dnd_on: false,
            recording: false,
            view: CcView::Main,
            layout: crate::appearance::CcLayout::Classic,
            row_order: None,
            wifi_nets: Vec::new(),
            bt_devices: Vec::new(),
            hover_ramp: crate::appearance::HoverRamp::new(),
            poll_rx: None,
            poll_in_flight: false,
        }
    }

    pub fn rows(&self) -> CcRows {
        use crate::appearance::{CcLayout, CcSection};
        let default_order: &[CcSection] = match self.layout {
            CcLayout::Compact => &[
                CcSection::Connectivity,
                CcSection::Toggles,
                CcSection::Sliders,
            ],
            CcLayout::MediaFirst => &[
                CcSection::Sliders,
                CcSection::Connectivity,
                CcSection::Toggles,
                CcSection::Footer,
            ],
            CcLayout::Classic => &[
                CcSection::Connectivity,
                CcSection::Toggles,
                CcSection::Sliders,
                CcSection::Footer,
            ],
        };
        let order = self.row_order.as_deref().unwrap_or(default_order);
        let mut r = CcRows {
            wifi_cy: None,
            toggles_cy: None,
            vol_cy: None,
            bri_cy: None,
            theme_cy: None,
            util_cy: None,
            card_h: 58.0,
        };
        let mut y = 44.0f32;
        for sec in order {
            match sec {
                CcSection::Connectivity => {
                    r.wifi_cy = Some(y + 31.0);
                    y += 62.0 + 11.0;
                }
                CcSection::Toggles => {
                    r.toggles_cy = Some(y + 25.0);
                    y += 50.0 + 11.0;
                }
                CcSection::Sliders => {
                    r.vol_cy = Some(y + 20.0);
                    r.bri_cy = Some(y + 72.0);
                    y += 92.0 + 11.0;
                }
                CcSection::Footer => {
                    r.theme_cy = Some(y + 19.0);
                    r.util_cy = Some(y + 71.0);
                    y += 89.0 + 11.0;
                }
            }
        }
        r.card_h = (y + 8.0).clamp(110.0, CC_CARD_H + 16.0);
        r
    }

    pub fn refresh_wifi(&mut self) {
        let mut nets: Vec<WifiNet> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Ok(out) = Command::new("nmcli")
            .args([
                "-t",
                "-f",
                "IN-USE,SSID,SIGNAL,SECURITY",
                "dev",
                "wifi",
                "list",
            ])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let mut parts = line.split(':');
                let in_use = parts.next().unwrap_or("").trim() == "*";
                let ssid = parts.next().unwrap_or("").trim().to_string();
                let signal = parts
                    .next()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                let sec = parts.next().unwrap_or("").trim();
                if ssid.is_empty() || !seen.insert(ssid.clone()) {
                    continue;
                }
                nets.push(WifiNet {
                    ssid,
                    signal,
                    active: in_use,
                    secured: !sec.is_empty() && sec != "--",
                });
            }
        }
        nets.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.signal.cmp(&a.signal))
        });
        nets.truncate(5);
        self.wifi_nets = nets;
    }

    pub fn refresh_bt(&mut self) {
        let mut devs: Vec<BtDevice> = Vec::new();
        if let Ok(out) = Command::new("bluetoothctl").arg("devices").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let rest = match line.strip_prefix("Device ") {
                    Some(r) => r,
                    None => continue,
                };
                let mut it = rest.splitn(2, ' ');
                let mac = it.next().unwrap_or("").trim().to_string();
                let name = it.next().unwrap_or(&mac).trim().to_string();
                if mac.is_empty() {
                    continue;
                }
                let connected = Command::new("bluetoothctl")
                    .args(["info", &mac])
                    .output()
                    .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("Connected: yes"));
                devs.push(BtDevice {
                    mac,
                    name,
                    connected,
                });
                if devs.len() >= 10 {
                    break;
                }
            }
        }
        devs.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| a.name.cmp(&b.name))
        });
        devs.truncate(5);
        self.bt_devices = devs;
    }

    pub fn toggle_recording(&mut self) {
        let is_running = Command::new("pgrep")
            .args(["-x", "wf-recorder"])
            .output()
            .is_ok_and(|o| o.status.success());
        if is_running || self.recording {
            let _ = Command::new("pkill")
                .args(["-INT", "-x", "wf-recorder"])
                .spawn();
            self.recording = false;
        } else {
            let home = std::env::var("HOME").unwrap_or_default();
            let dir = format!("{home}/Videos/Recordings");
            let _ = std::fs::create_dir_all(&dir);
            let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
            let out = format!("{dir}/rec_{ts}.mp4");
            if Command::new("wf-recorder")
                .args(["-f", &out])
                .spawn()
                .is_ok()
            {
                self.recording = true;
            }
        }
    }

    /// Non-blocking async system poll invoked while Control Center is open (max every 2s).
    /// Returns `true` only when fresh background values changed state.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.poll_rx {
            if let Ok((wifi, bt, vol, muted, bright, rec)) = rx.try_recv() {
                self.poll_in_flight = false;
                let prev = (
                    self.wifi_on,
                    self.bt_on,
                    self.vol_pct,
                    self.vol_muted,
                    self.bright_pct,
                    self.recording,
                );
                if self.dragging.is_none() {
                    self.vol_pct = vol;
                    self.vol_muted = muted;
                    self.bright_pct = bright;
                }
                self.wifi_on = wifi;
                self.bt_on = bt;
                self.recording = rec;
                changed = prev
                    != (
                        self.wifi_on,
                        self.bt_on,
                        self.vol_pct,
                        self.vol_muted,
                        self.bright_pct,
                        self.recording,
                    );
                self.poll_rx = None;
            }
        }
        if !self.poll_in_flight
            && self.dragging.is_none()
            && self.last_poll.elapsed() >= Duration::from_secs(2)
        {
            self.spawn_poll();
        }
        changed
    }

    pub fn spawn_poll(&mut self) {
        if self.poll_in_flight {
            return;
        }
        self.last_poll = Instant::now();
        self.poll_in_flight = true;
        let (tx, rx) = std::sync::mpsc::channel();
        self.poll_rx = Some(rx);
        std::thread::spawn(move || {
            let (vol, muted) = crate::island::query_wpctl_volume();
            let bright = crate::island::query_brightness();
            let wifi = Command::new("nmcli")
                .args(["radio", "wifi"])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .trim()
                        .eq_ignore_ascii_case("enabled")
                })
                .unwrap_or(true);
            let bt = Command::new("bluetoothctl")
                .args(["show"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).contains("Powered: yes"))
                .unwrap_or(false);
            let rec = Command::new("pgrep")
                .args(["-x", "wf-recorder"])
                .output()
                .is_ok_and(|o| o.status.success());
            let _ = tx.send((wifi, bt, vol, muted, bright, rec));
        });
    }

    pub fn hash_into<H: std::hash::Hasher>(&self, h: &mut H) {
        use std::hash::Hash;
        self.wifi_on.hash(h);
        self.bt_on.hash(h);
        self.vol_pct.hash(h);
        self.vol_muted.hash(h);
        self.bright_pct.hash(h);
        self.dnd_on.hash(h);
        self.recording.hash(h);
        (self.view as u8).hash(h);
        for n in &self.wifi_nets {
            n.ssid.hash(h);
            n.signal.hash(h);
            n.active.hash(h);
        }
        for d in &self.bt_devices {
            d.mac.hash(h);
            d.connected.hash(h);
        }
        self.hover_ramp.hash_into(h);
    }

    pub fn update_hover_at(&mut self, lx: f32, y_rel: f32) {
        if self.view != CcView::Main {
            self.hover_ramp.set_active(None);
            return;
        }
        let x0 = 18.0f32;
        let full_w = 324.0f32;
        let rows = self.rows();
        let key = if (y_rel - 24.0).abs() <= 14.0
            && (x0 + full_w - 28.0..=x0 + full_w + 2.0).contains(&lx)
        {
            Some(1)
        } else if rows.wifi_cy.is_some_and(|cy| (y_rel - cy).abs() <= 31.0) {
            if (x0..=x0 + 156.0).contains(&lx) {
                Some(10)
            } else if (x0 + 168.0..=x0 + full_w).contains(&lx) {
                Some(11)
            } else {
                None
            }
        } else if rows.toggles_cy.is_some_and(|cy| (y_rel - cy).abs() <= 25.0)
            && (x0..=x0 + full_w).contains(&lx)
        {
            let slot_w = (full_w - 30.0) / 4.0;
            let idx = ((lx - x0) / (slot_w + 10.0)).floor().clamp(0.0, 3.0) as u64;
            Some(20 + idx)
        } else if rows.vol_cy.is_some_and(|cy| (y_rel - cy).abs() <= 22.0)
            && (x0..=x0 + full_w).contains(&lx)
        {
            Some(50)
        } else if rows.bri_cy.is_some_and(|cy| (y_rel - cy).abs() <= 22.0)
            && (x0..=x0 + full_w).contains(&lx)
        {
            Some(51)
        } else if rows.theme_cy.is_some_and(|cy| (y_rel - cy).abs() <= 21.0) {
            if (x0 + full_w - 48.0..=x0 + full_w).contains(&lx) {
                Some(31)
            } else if (x0..=x0 + full_w - 58.0).contains(&lx) {
                Some(30)
            } else {
                None
            }
        } else if rows.util_cy.is_some_and(|cy| (y_rel - cy).abs() <= 20.0)
            && (x0..=x0 + full_w).contains(&lx)
        {
            let seg_w = (full_w - 16.0) / 3.0;
            let idx = ((lx - x0) / (seg_w + 8.0)).floor().clamp(0.0, 2.0) as u64;
            Some(40 + idx)
        } else {
            None
        };
        self.hover_ramp.set_active(key);
    }

    pub fn handle_press_button(
        &mut self,
        lx: f32,
        ly: f32,
        card_top: f32,
        button: u32,
    ) -> (bool, ControlAction) {
        let x0 = 18.0f32;
        let full_w = 324.0f32;
        let y_rel = ly - card_top;

        if self.view != CcView::Main {
            // Header row: Back (left) and Scan (right)
            if (8.0..=44.0).contains(&y_rel) {
                if (x0..=x0 + 110.0).contains(&lx) {
                    self.view = CcView::Main;
                    return (true, ControlAction::None);
                }
                if (x0 + full_w - 76.0..=x0 + full_w).contains(&lx) {
                    match self.view {
                        CcView::Wifi => {
                            let _ = Command::new("nmcli")
                                .args(["dev", "wifi", "rescan"])
                                .spawn();
                            self.refresh_wifi();
                        }
                        CcView::Bluetooth => {
                            let _ = Command::new("bluetoothctl")
                                .args(["--timeout", "4", "scan", "on"])
                                .spawn();
                            self.refresh_bt();
                        }
                        CcView::Main => {}
                    }
                    return (true, ControlAction::None);
                }
            }
            // Picker rows (5 rows starting at y_rel = 58.0, h = 52.0, gap = 8.0)
            if (x0..=x0 + full_w).contains(&lx) && y_rel >= 58.0 {
                let row_f = (y_rel - 58.0) / 60.0;
                let idx = row_f.floor() as usize;
                let within = (y_rel - 58.0) - idx as f32 * 60.0;
                if within <= 52.0 {
                    match self.view {
                        CcView::Wifi => {
                            if let Some(net) = self.wifi_nets.get(idx).cloned() {
                                if net.active {
                                    let _ = Command::new("nmcli")
                                        .args(["connection", "down", &net.ssid])
                                        .spawn();
                                } else {
                                    let _ = Command::new("nmcli")
                                        .args(["dev", "wifi", "connect", &net.ssid])
                                        .spawn();
                                }
                                for n in &mut self.wifi_nets {
                                    n.active = !net.active && n.ssid == net.ssid;
                                }
                                return (true, ControlAction::None);
                            }
                        }
                        CcView::Bluetooth => {
                            if let Some(dev) = self.bt_devices.get(idx).cloned() {
                                let verb = if dev.connected {
                                    "disconnect"
                                } else {
                                    "connect"
                                };
                                let _ = Command::new("bluetoothctl").args([verb, &dev.mac]).spawn();
                                if let Some(d) = self.bt_devices.get_mut(idx) {
                                    d.connected = !d.connected;
                                }
                                return (true, ControlAction::None);
                            }
                        }
                        CcView::Main => {}
                    }
                }
            }
            return (true, ControlAction::None);
        }

        // Top-right header Settings gear button (cx = x0 + full_w - 14, cy = 24)
        if (y_rel - 24.0).abs() <= 16.0 && lx >= x0 + full_w - 32.0 && lx <= x0 + full_w {
            return (true, ControlAction::OpenSettings);
        }

        let rows = self.rows();
        // Wi-Fi & Bluetooth capsules
        if rows.wifi_cy.is_some_and(|cy| (y_rel - cy).abs() <= 31.0) {
            if (x0..=x0 + 156.0).contains(&lx) {
                if button == 273 || lx >= x0 + 122.0 {
                    self.view = CcView::Wifi;
                    self.refresh_wifi();
                    return (true, ControlAction::None);
                }
                let target = if self.wifi_on { "off" } else { "on" };
                let _ = Command::new("nmcli")
                    .args(["radio", "wifi", target])
                    .spawn();
                self.wifi_on = !self.wifi_on;
                return (true, ControlAction::None);
            }
            if (x0 + 168.0..=x0 + full_w).contains(&lx) {
                if button == 273 || lx >= x0 + full_w - 34.0 {
                    self.view = CcView::Bluetooth;
                    self.refresh_bt();
                    return (true, ControlAction::None);
                }
                let target = if self.bt_on { "off" } else { "on" };
                let _ = Command::new("bluetoothctl").args(["power", target]).spawn();
                self.bt_on = !self.bt_on;
                return (true, ControlAction::None);
            }
        }

        // Mute, DND, Eco, Style quick toggles
        if rows.toggles_cy.is_some_and(|cy| (y_rel - cy).abs() <= 25.0)
            && (x0..=x0 + full_w).contains(&lx)
        {
            let slot_w = (full_w - 30.0) / 4.0;
            let idx = ((lx - x0) / (slot_w + 10.0)).floor() as i32;
            match idx.clamp(0, 3) {
                0 => {
                    let _ = Command::new("wpctl")
                        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                        .spawn();
                    self.vol_muted = !self.vol_muted;
                    return (true, ControlAction::None);
                }
                1 => {
                    self.dnd_on = !self.dnd_on;
                    return (true, ControlAction::ToggleDnd);
                }
                2 => return (true, ControlAction::TogglePowerSave),
                _ => return (true, ControlAction::CycleStyle),
            }
        }

        // Sound capsule slider
        if (x0..=x0 + full_w).contains(&lx)
            && rows.vol_cy.is_some_and(|cy| (y_rel - cy).abs() <= 22.0)
        {
            self.dragging = Some(0);
            self.apply_slider(0, lx);
            return (true, ControlAction::None);
        }

        // Display capsule slider
        if (x0..=x0 + full_w).contains(&lx)
            && rows.bri_cy.is_some_and(|cy| (y_rel - cy).abs() <= 22.0)
        {
            self.dragging = Some(1);
            self.apply_slider(1, lx);
            return (true, ControlAction::None);
        }

        // Theme pill + circular Power menu trigger
        if rows.theme_cy.is_some_and(|cy| (y_rel - cy).abs() <= 21.0) {
            if (x0 + full_w - 48.0..=x0 + full_w).contains(&lx) {
                return (true, ControlAction::OpenPowerMenu);
            }
            if (x0..=x0 + full_w - 58.0).contains(&lx) {
                return (true, ControlAction::CycleTheme);
            }
        }

        // Utilities bar (Record, Shot, Clipboard)
        if rows.util_cy.is_some_and(|cy| (y_rel - cy).abs() <= 20.0)
            && (x0..=x0 + full_w).contains(&lx)
        {
            let seg_w = (full_w - 16.0) / 3.0;
            let idx = ((lx - x0) / (seg_w + 8.0)).floor() as i32;
            match idx.clamp(0, 2) {
                0 => {
                    self.toggle_recording();
                    return (true, ControlAction::None);
                }
                1 => {
                    crate::compositor::take_screenshot();
                    return (true, ControlAction::None);
                }
                _ => return (true, ControlAction::OpenClipboard),
            }
        }

        (false, ControlAction::None)
    }

    pub fn handle_drag(&mut self, lx: f32) -> bool {
        if let Some(which) = self.dragging {
            self.apply_slider(which, lx);
            true
        } else {
            false
        }
    }

    pub fn release_drag(&mut self) {
        self.dragging = None;
    }

    fn apply_slider(&mut self, which: u8, lx: f32) {
        // Full-capsule slider spans x0 = 18.0..342.0 (width 324.0)
        let ratio = ((lx - 18.0) / 324.0).clamp(0.0, 1.0);
        if which == 0 {
            let pct = (ratio * 100.0).round() as u32;
            if pct != self.vol_pct {
                let arg = format!("{pct}%");
                let _ = Command::new("wpctl")
                    .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg])
                    .spawn();
                self.vol_pct = pct;
            }
        } else {
            let pct = (ratio * 100.0).round().max(5.0) as u32;
            if pct != self.bright_pct {
                let arg = format!("{pct}%");
                let _ = Command::new("brightnessctl").args(["set", &arg]).spawn();
                self.bright_pct = pct;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        buf: &mut [u8],
        font: &QuicksandFont,
        content_w: u32,
        content_h: u32,
        offset_x: f32,
        is_light: bool,
        accent: [u8; 3],
        style_mode: f32,
        theme_mode: u32,
        power_save: bool,
        use_glass_tiles: bool,
        _fragmented: bool,
    ) {
        let x0 = 18.0 + offset_x;
        let full_w = 324.0f32;
        let col_ink = crate::theme::sloped_ink(is_light, accent == [0, 0, 0], accent);
        let col_sub = [
            col_ink[0],
            col_ink[1],
            col_ink[2],
            if is_light { 240 } else { 238 },
        ];
        let col_shadow = if is_light {
            [0, 0, 0, 0]
        } else {
            crate::theme::sloped_shadow(accent == [0, 0, 0], accent, 108)
        };
        // Calm translucent glass capsule fill so inactive tiles separate cleanly over busy foliage
        let tile_bg = if use_glass_tiles {
            if is_light {
                [255, 255, 255, 48]
            } else {
                [0, 0, 0, 48]
            }
        } else if is_light {
            [0, 0, 0, 8]
        } else {
            [255, 255, 255, 8]
        };
        if self.view == CcView::Main && use_glass_tiles {
            let panel_scrim = if is_light {
                [255, 255, 255, 48]
            } else {
                [0, 0, 0, 58]
            };
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                content_w as f32 * 0.5,
                content_h as f32 * 0.5,
                content_w as f32 * 0.5,
                content_h as f32 * 0.5,
                Tokens::RADIUS_OUTER,
                panel_scrim,
            );
        }
        // Luminous Apple macOS 26 porcelain white active pills on BOTH light & dark glass
        // (avoids heavy black charcoal slabs on airy light skies).
        let active_rgb = if accent == [0, 0, 0] {
            [255, 255, 255]
        } else {
            accent
        };
        let accent_rgba = [active_rgb[0], active_rgb[1], active_rgb[2], 238];
        let accent_ink = crate::theme::contrast_ink(active_rgb);

        if self.view != CcView::Main {
            let title = match self.view {
                CcView::Wifi => "<  Wi-Fi Networks",
                CcView::Bluetooth => "<  Bluetooth",
                CcView::Main => "",
            };
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                title,
                x0 + 6.0,
                26.0,
                13.5,
                col_ink,
                col_shadow,
                FontWeight::SemiBold,
            );
            // Scan button pill
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                x0 + full_w - 36.0,
                26.0,
                34.0,
                13.0,
                9.0,
                tile_bg,
            );
            font.draw_text_centered(
                buf,
                content_w,
                content_h,
                "Scan",
                x0 + full_w - 36.0,
                26.0,
                12.0,
                col_ink,
                col_shadow,
                FontWeight::SemiBold,
            );

            match self.view {
                CcView::Wifi => {
                    if self.wifi_nets.is_empty() {
                        font.draw_text_centered(
                            buf,
                            content_w,
                            content_h,
                            "No networks found — click Scan",
                            x0 + full_w * 0.5,
                            180.0,
                            12.5,
                            col_sub,
                            col_shadow,
                            FontWeight::Medium,
                        );
                    } else {
                        for (i, net) in self.wifi_nets.iter().take(5).enumerate() {
                            let ry = 58.0 + i as f32 * 60.0;
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                content_w,
                                content_h,
                                x0 + full_w * 0.5,
                                ry + 26.0,
                                full_w * 0.5,
                                26.0,
                                14.0,
                                if net.active { accent_rgba } else { tile_bg },
                            );
                            let r_ink = if net.active { accent_ink } else { col_ink };
                            let r_sub = if net.active {
                                [accent_ink[0], accent_ink[1], accent_ink[2], 210]
                            } else {
                                col_sub
                            };
                            let mut label = net.ssid.clone();
                            if label.chars().count() > 24 {
                                label = label.chars().take(23).collect::<String>() + "...";
                            }
                            font.draw_text_centered_y(
                                buf,
                                content_w,
                                content_h,
                                &label,
                                x0 + 16.0,
                                ry + 19.0,
                                13.0,
                                r_ink,
                                col_shadow,
                                FontWeight::SemiBold,
                            );
                            let sub = if net.active {
                                format!("Connected · {}%", net.signal)
                            } else if net.secured {
                                format!("Secured · {}%", net.signal)
                            } else {
                                format!("Open · {}%", net.signal)
                            };
                            font.draw_text_centered_y(
                                buf,
                                content_w,
                                content_h,
                                &sub,
                                x0 + 16.0,
                                ry + 36.0,
                                12.4,
                                r_sub,
                                col_shadow,
                                FontWeight::Medium,
                            );
                        }
                    }
                }
                CcView::Bluetooth => {
                    if self.bt_devices.is_empty() {
                        font.draw_text_centered(
                            buf,
                            content_w,
                            content_h,
                            "No paired devices — click Scan",
                            x0 + full_w * 0.5,
                            180.0,
                            13.4,
                            col_sub,
                            col_shadow,
                            FontWeight::Medium,
                        );
                    } else {
                        for (i, dev) in self.bt_devices.iter().take(5).enumerate() {
                            let ry = 58.0 + i as f32 * 60.0;
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                content_w,
                                content_h,
                                x0 + full_w * 0.5,
                                ry + 26.0,
                                full_w * 0.5,
                                26.0,
                                14.0,
                                if dev.connected { accent_rgba } else { tile_bg },
                            );
                            let r_ink = if dev.connected { accent_ink } else { col_ink };
                            let r_sub = if dev.connected {
                                [accent_ink[0], accent_ink[1], accent_ink[2], 210]
                            } else {
                                col_sub
                            };
                            let mut label = dev.name.clone();
                            if label.chars().count() > 24 {
                                label = label.chars().take(23).collect::<String>() + "...";
                            }
                            font.draw_text_centered_y(
                                buf,
                                content_w,
                                content_h,
                                &label,
                                x0 + 16.0,
                                ry + 19.0,
                                13.0,
                                r_ink,
                                col_shadow,
                                FontWeight::SemiBold,
                            );
                            let sub = if dev.connected { "Connected" } else { "Paired" };
                            font.draw_text_centered_y(
                                buf,
                                content_w,
                                content_h,
                                sub,
                                x0 + 16.0,
                                ry + 36.0,
                                12.4,
                                r_sub,
                                col_shadow,
                                FontWeight::Medium,
                            );
                        }
                    }
                }
                CcView::Main => {}
            }
            font.draw_text_centered(
                buf,
                content_w,
                content_h,
                "Click row to toggle · < to return",
                x0 + full_w * 0.5,
                384.0,
                12.2,
                col_sub,
                col_shadow,
                FontWeight::Medium,
            );
            return;
        }

        // Header
        font.draw_text_centered_y(
            buf,
            content_w,
            content_h,
            "Control Center",
            x0 + 6.0,
            24.0,
            13.6,
            col_ink,
            col_shadow,
            FontWeight::SemiBold,
        );
        // 1-click Manage Atlantis customize button (top-right header: clean SF-style sliders glyph)
        let gear_cx = x0 + full_w - 14.0;
        let ht_gear = self.hover_ramp.get(1);
        if !use_glass_tiles || ht_gear > 0.01 {
            let g_bg = crate::appearance::HoverRamp::lerp_rgba(
                if use_glass_tiles {
                    [0, 0, 0, 0]
                } else {
                    tile_bg
                },
                if is_light {
                    [0, 0, 0, 34]
                } else {
                    [255, 255, 255, 44]
                },
                ht_gear,
            );
            UIFont::draw_rounded_rect_fill(
                buf, content_w, content_h, gear_cx, 24.0, 12.5, 12.5, 8.0, g_bg,
            );
        }
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            gear_cx,
            21.0,
            6.0,
            0.9,
            0.9,
            [col_ink[0], col_ink[1], col_ink[2], 190],
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            gear_cx - 2.6,
            21.0,
            2.1,
            2.1,
            2.1,
            col_ink,
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            gear_cx,
            27.0,
            6.0,
            0.9,
            0.9,
            [col_ink[0], col_ink[1], col_ink[2], 190],
        );
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            gear_cx + 2.6,
            27.0,
            2.1,
            2.1,
            2.1,
            col_ink,
        );

        let rows = self.rows();
        if let Some(wifi_cy) = rows.wifi_cy {
            // Wi-Fi & Bluetooth Capsules
            let row1_tiles = [
                (
                    x0,
                    156.0f32,
                    "Wi-Fi",
                    if self.wifi_on { "On" } else { "Off" },
                    self.wifi_on,
                    glass_core::font::icons::ICON_WIFI,
                ),
                (
                    x0 + 168.0,
                    156.0f32,
                    "Bluetooth",
                    if self.bt_on { "On" } else { "Off" },
                    self.bt_on,
                    glass_core::font::icons::ICON_BLUETOOTH,
                ),
            ];
            for (idx, (tx, tw, title, sub, is_on, icon)) in row1_tiles.iter().enumerate() {
                let tx = *tx;
                let tw = *tw;
                let is_on = *is_on;
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    tx + tw * 0.5,
                    wifi_cy,
                    tw * 0.5,
                    31.0,
                    22.0,
                    tile_bg,
                );
                let ht = self.hover_ramp.get(10 + idx as u64);
                if ht > 0.01 {
                    let ra = ((if is_light { 72.0 } else { 100.0 }) * ht).round() as u8;
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        tx + tw * 0.5,
                        wifi_cy,
                        tw * 0.5,
                        31.0,
                        22.0,
                        1.1,
                        if is_light {
                            [0, 0, 0, ra]
                        } else {
                            [255, 255, 255, ra]
                        },
                    );
                }
                let badge_cx = tx + 28.0;
                let badge_bg = if is_on {
                    accent_rgba
                } else if is_light {
                    [0, 0, 0, 10]
                } else {
                    [255, 255, 255, 10]
                };
                UIFont::draw_rounded_rect_fill(
                    buf, content_w, content_h, badge_cx, wifi_cy, 18.0, 18.0, 18.0, badge_bg,
                );
                if !is_on {
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        badge_cx,
                        wifi_cy,
                        18.0,
                        18.0,
                        18.0,
                        1.0,
                        if is_light {
                            [0, 0, 0, 48]
                        } else {
                            [255, 255, 255, 64]
                        },
                    );
                }
                glass_core::font::icons::draw_vector_icon(
                    buf,
                    content_w,
                    content_h,
                    badge_cx,
                    wifi_cy,
                    15.5,
                    1.7,
                    if is_on { accent_ink } else { col_ink },
                    icon,
                );
                font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    title,
                    tx + 54.0,
                    wifi_cy - 8.0,
                    13.5,
                    col_ink,
                    col_shadow,
                    FontWeight::SemiBold,
                );
                font.draw_text_centered_y(
                    buf,
                    content_w,
                    content_h,
                    sub,
                    tx + 54.0,
                    wifi_cy + 9.0,
                    11.8,
                    col_sub,
                    col_shadow,
                    FontWeight::Medium,
                );
                font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    ">",
                    tx + tw - 16.0,
                    wifi_cy,
                    13.5,
                    col_sub,
                    col_shadow,
                    FontWeight::SemiBold,
                );
            }
        }

        if let Some(toggles_cy) = rows.toggles_cy {
            // Mute, DND, Eco, Style
            let style_lbl = if style_mode >= 1.5 {
                "Liquid"
            } else if style_mode >= 0.5 {
                "Frost"
            } else {
                "Solid"
            };
            let slot_w = (full_w - 30.0) / 4.0;
            let quick = [
                (
                    if self.vol_muted { "Muted" } else { "Mute" },
                    self.vol_muted,
                    self.vol_muted,
                    if self.vol_muted {
                        glass_core::font::icons::ICON_VOLUME_OFF
                    } else {
                        glass_core::font::icons::ICON_VOLUME
                    },
                ),
                (
                    "DND",
                    self.dnd_on,
                    false,
                    glass_core::font::icons::ICON_MOON,
                ),
                (
                    if power_save { "Eco" } else { "Perf" },
                    power_save,
                    false,
                    glass_core::font::icons::ICON_CPU,
                ),
                (
                    style_lbl,
                    style_mode >= 1.5,
                    false,
                    glass_core::font::icons::ICON_SUN,
                ),
            ];
            for (i, (lbl, active, alert, icon)) in quick.iter().enumerate() {
                let cx = x0 + slot_w * 0.5 + i as f32 * (slot_w + 10.0);
                let bg = if *alert {
                    [255, 69, 58, 235]
                } else if *active {
                    if is_light {
                        [0, 0, 0, 224]
                    } else {
                        [255, 255, 255, 234]
                    }
                } else {
                    tile_bg
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    content_w,
                    content_h,
                    cx,
                    toggles_cy,
                    slot_w * 0.5,
                    25.0,
                    18.0,
                    bg,
                );
                let ht = self.hover_ramp.get(20 + i as u64);
                if ht > 0.01 && !*active && !*alert {
                    let ra = ((if is_light { 72.0 } else { 100.0 }) * ht).round() as u8;
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        cx,
                        toggles_cy,
                        slot_w * 0.5,
                        25.0,
                        18.0,
                        1.1,
                        if is_light {
                            [0, 0, 0, ra]
                        } else {
                            [255, 255, 255, ra]
                        },
                    );
                }
                let fg = if *alert {
                    [255, 255, 255, 255]
                } else if *active {
                    if is_light {
                        [255, 255, 255, 255]
                    } else {
                        [0, 0, 0, 240]
                    }
                } else {
                    col_ink
                };
                let t_sh = if *active || *alert {
                    [0, 0, 0, 0]
                } else {
                    col_shadow
                };
                glass_core::font::icons::draw_vector_icon(
                    buf,
                    content_w,
                    content_h,
                    cx,
                    toggles_cy - 9.0,
                    14.5,
                    1.6,
                    fg,
                    icon,
                );
                font.draw_text_centered(
                    buf,
                    content_w,
                    content_h,
                    lbl,
                    cx,
                    toggles_cy + 11.0,
                    12.2,
                    fg,
                    t_sh,
                    FontWeight::SemiBold,
                );
            }
        }

        // Full-size Inline OSD-style Capsule Sliders (h=40, r=20)
        let mut sliders = Vec::with_capacity(2);
        if let Some(vol_cy) = rows.vol_cy {
            sliders.push((
                vol_cy,
                "Sound",
                if self.vol_muted {
                    0.0
                } else {
                    self.vol_pct as f32 / 100.0
                },
                if self.vol_muted {
                    "Muted".to_string()
                } else {
                    format!("{}%", self.vol_pct)
                },
                true,
            ));
        }
        if let Some(bri_cy) = rows.bri_cy {
            sliders.push((
                bri_cy,
                "Display",
                self.bright_pct as f32 / 100.0,
                format!("{}%", self.bright_pct),
                false,
            ));
        }
        for (sy, label, ratio, pct_s, is_vol) in sliders {
            let cap_h = 40.0f32;
            let cap_r = cap_h * 0.5;
            let clamped = ratio.clamp(0.0, 1.0);
            let fill_w = (full_w * clamped).max(if clamped > 0.01 { 36.0 } else { 0.0 });
            let cap_fill = if is_light {
                [0, 0, 0, 224]
            } else {
                [255, 255, 255, 236]
            };
            let inv_ink = if is_light {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 240]
            };

            // Recessed capsule trough
            let trough_bg = if use_glass_tiles {
                if is_light {
                    [255, 255, 255, 34]
                } else {
                    [0, 0, 0, 44]
                }
            } else {
                tile_bg
            };
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                x0 + full_w * 0.5,
                sy,
                full_w * 0.5,
                cap_r,
                cap_r,
                trough_bg,
            );

            // SDF-clipped full-height ceramic active fill (identical curve to OSD popup)
            if fill_w > 1.0 {
                let cx_s = x0 + full_w * 0.5;
                let x_min = x0.max(0.0) as i32;
                let x_max = (x0 + fill_w).min(content_w as f32) as i32;
                let y_min = (sy - cap_r - 1.0).max(0.0) as i32;
                let y_max = (sy + cap_r + 1.0).min(content_h as f32) as i32;
                let hw = full_w * 0.5 - cap_r;
                let fill_edge = x0 + fill_w;
                for py in y_min..y_max {
                    for px in x_min..x_max {
                        let fx = px as f32 + 0.5;
                        let fy = py as f32 + 0.5;
                        let qx = (fx - cx_s).abs() - hw;
                        let qy = (fy - sy).abs();
                        let ox = qx.max(0.0);
                        let oy = qy.max(0.0);
                        let sdf = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - cap_r;
                        let cov =
                            (0.5 - sdf).clamp(0.0, 1.0) * (fill_edge - fx + 0.5).clamp(0.0, 1.0);
                        if cov > 0.004 {
                            let idx = (py as usize * content_w as usize + px as usize) * 4;
                            let a = (cap_fill[3] as f32 / 255.0) * cov;
                            let inv = 1.0 - a;
                            let dst_a = buf[idx + 3] as f32 / 255.0;
                            let out_a = a + dst_a * inv;
                            if out_a > 0.001 {
                                for c in 0..3 {
                                    let sp = cap_fill[c] as f32 / 255.0 * a;
                                    let dp = buf[idx + c] as f32 / 255.0 * inv;
                                    buf[idx + c] =
                                        ((sp + dp) / out_a * 255.0).clamp(0.0, 255.0) as u8;
                                }
                                buf[idx + 3] = (out_a * 255.0).clamp(0.0, 255.0) as u8;
                            }
                        }
                    }
                }
            }

            // Auto-contrasting icon & inline labels
            let over_icon = fill_w >= 30.0;
            let over_lbl = fill_w >= 62.0;
            let pct_w = font.measure_text(&pct_s, 12.6, FontWeight::SemiBold);
            let over_pct = fill_w >= full_w - pct_w - 12.0;
            let icon_ink = if is_vol && self.vol_muted {
                [255, 82, 72, 255]
            } else if over_icon {
                inv_ink
            } else {
                col_ink
            };
            let lbl_ink = if over_lbl { inv_ink } else { col_ink };
            let pct_ink = if over_pct { inv_ink } else { col_sub };

            if is_vol {
                crate::island::IslandWidget::draw_speaker_icon(
                    buf,
                    content_w,
                    content_h,
                    x0 + 22.0,
                    sy,
                    icon_ink,
                    !self.vol_muted && self.vol_pct > 0,
                );
            } else {
                crate::island::IslandWidget::draw_brightness_icon(
                    buf,
                    content_w,
                    content_h,
                    x0 + 22.0,
                    sy,
                    icon_ink,
                );
            }
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                label,
                x0 + 40.0,
                sy,
                13.0,
                lbl_ink,
                if over_lbl { [0, 0, 0, 0] } else { col_shadow },
                FontWeight::SemiBold,
            );
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                &pct_s,
                x0 + full_w - pct_w - 16.0,
                sy,
                12.6,
                pct_ink,
                if over_pct { [0, 0, 0, 0] } else { col_shadow },
                FontWeight::SemiBold,
            );
            let ht_sl = self.hover_ramp.get(if is_vol { 50 } else { 51 });
            if ht_sl > 0.01 {
                let ra = ((if is_light { 72.0 } else { 110.0 }) * ht_sl).round() as u8;
                UIFont::draw_rounded_rect_stroke(
                    buf,
                    content_w,
                    content_h,
                    x0 + full_w * 0.5,
                    sy,
                    full_w * 0.5,
                    cap_r,
                    cap_r,
                    1.15,
                    if is_light {
                        [0, 0, 0, ra]
                    } else {
                        [255, 255, 255, ra]
                    },
                );
            }
        }

        let (Some(theme_cy), Some(util_cy)) = (rows.theme_cy, rows.util_cy) else {
            return;
        };
        // Theme Pill with icon (left) + True Circle Power Trigger (right)
        let (mode_lbl, mode_icon) = match theme_mode {
            1 => ("Dark", glass_core::font::icons::ICON_MOON),
            2 => ("Light", glass_core::font::icons::ICON_SUN),
            _ => ("Auto", glass_core::font::icons::ICON_SUN),
        };
        let pwr_d = 38.0f32;
        let app_w = full_w - pwr_d - 10.0;
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            x0 + app_w * 0.5,
            theme_cy,
            app_w * 0.5,
            19.0,
            19.0,
            tile_bg,
        );
        let ht_app = self.hover_ramp.get(30);
        if ht_app > 0.01 {
            let ra = ((if is_light { 72.0 } else { 100.0 }) * ht_app).round() as u8;
            UIFont::draw_rounded_rect_stroke(
                buf,
                content_w,
                content_h,
                x0 + app_w * 0.5,
                theme_cy,
                app_w * 0.5,
                19.0,
                19.0,
                1.1,
                if is_light {
                    [0, 0, 0, ra]
                } else {
                    [255, 255, 255, ra]
                },
            );
        }
        let ml_w = font.measure_text(mode_lbl, 13.0, FontWeight::SemiBold);
        let m_group_w = 14.0 + 6.0 + ml_w;
        let m_start = x0 + (app_w - m_group_w) * 0.5;
        glass_core::font::icons::draw_vector_icon(
            buf,
            content_w,
            content_h,
            m_start + 7.0,
            theme_cy,
            13.5,
            1.6,
            col_ink,
            mode_icon,
        );
        font.draw_text_centered_y(
            buf,
            content_w,
            content_h,
            mode_lbl,
            m_start + 20.0,
            theme_cy,
            13.0,
            col_ink,
            col_shadow,
            FontWeight::SemiBold,
        );
        let pwr_cx = x0 + full_w - pwr_d * 0.5;
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            pwr_cx,
            theme_cy,
            pwr_d * 0.5,
            pwr_d * 0.5,
            pwr_d * 0.5,
            tile_bg,
        );
        let ht_pwr = self.hover_ramp.get(31);
        if ht_pwr > 0.01 {
            let ra = ((if is_light { 72.0 } else { 100.0 }) * ht_pwr).round() as u8;
            UIFont::draw_rounded_rect_stroke(
                buf,
                content_w,
                content_h,
                pwr_cx,
                theme_cy,
                pwr_d * 0.5,
                pwr_d * 0.5,
                pwr_d * 0.5,
                1.1,
                if is_light {
                    [0, 0, 0, ra]
                } else {
                    [255, 255, 255, ra]
                },
            );
        }
        UIFont::draw_power_icon(buf, content_w, content_h, pwr_cx, theme_cy, col_ink);

        // Utilities (Record, Shot, Clipboard)
        let seg_w = (full_w - 16.0) / 3.0;
        let util_items = [
            (
                if self.recording { "Stop" } else { "Record" },
                self.recording,
                0u8,
            ),
            ("Shot", false, 1u8),
            ("Clip", false, 2u8),
        ];
        for (i, (lbl, active_rec, kind)) in util_items.iter().enumerate() {
            let cx = x0 + seg_w * 0.5 + i as f32 * (seg_w + 8.0);
            let bg = if *active_rec {
                [235, 58, 52, 225]
            } else {
                tile_bg
            };
            let fg = if *active_rec {
                [255, 255, 255, 255]
            } else {
                col_ink
            };
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                cx,
                util_cy,
                seg_w * 0.5,
                18.0,
                14.0,
                bg,
            );
            let ht = self.hover_ramp.get(40 + i as u64);
            if ht > 0.01 && !*active_rec {
                let ra = ((if is_light { 72.0 } else { 100.0 }) * ht).round() as u8;
                UIFont::draw_rounded_rect_stroke(
                    buf,
                    content_w,
                    content_h,
                    cx,
                    util_cy,
                    seg_w * 0.5,
                    18.0,
                    14.0,
                    1.1,
                    if is_light {
                        [0, 0, 0, ra]
                    } else {
                        [255, 255, 255, ra]
                    },
                );
            }
            let lbl_w = font.measure_text(lbl, 12.6, FontWeight::SemiBold);
            let group_w = 14.0 + 5.0 + lbl_w;
            let icon_x = cx - group_w * 0.5 + 7.0;
            let text_x = icon_x + 7.0 + 5.0;
            match kind {
                0 => {
                    let dot_col = if *active_rec {
                        [255, 255, 255, 255]
                    } else {
                        [255, 69, 58, 240]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf, content_w, content_h, icon_x, util_cy, 4.5, 4.5, 4.5, dot_col,
                    );
                }
                1 => {
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        icon_x,
                        util_cy + 0.8,
                        6.2,
                        4.4,
                        2.0,
                        1.35,
                        fg,
                    );
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        content_w,
                        content_h,
                        icon_x,
                        util_cy - 4.4,
                        2.4,
                        1.2,
                        0.8,
                        fg,
                    );
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        icon_x,
                        util_cy + 1.0,
                        2.2,
                        2.2,
                        2.2,
                        1.2,
                        fg,
                    );
                }
                _ => {
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        content_w,
                        content_h,
                        icon_x,
                        util_cy + 0.8,
                        4.8,
                        5.8,
                        1.8,
                        1.35,
                        fg,
                    );
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        content_w,
                        content_h,
                        icon_x,
                        util_cy - 5.0,
                        2.6,
                        1.4,
                        0.9,
                        fg,
                    );
                }
            }
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                lbl,
                text_x,
                util_cy,
                12.6,
                fg,
                col_shadow,
                FontWeight::SemiBold,
            );
        }
    }
}

struct ControlWindow {
    surface: wl_surface::WlSurface,
    display: *mut std::ffi::c_void,
}

unsafe impl Send for ControlWindow {}
unsafe impl Sync for ControlWindow {}

impl HasWindowHandle for ControlWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for ControlWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

pub struct ControlCenterWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    window_wrapper: Arc<ControlWindow>,

    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,

    pub is_compact: bool,
    pub is_hovered: bool,
    pub is_hidden_by_window: bool,
    pub is_window_overlapping: bool,
    pub cursor_pos: [f32; 2],
    pub current_w: f32,
    pub current_h: f32,
    pub size_spring: Spring,
    pub last_hover_time: Instant,
    pub last_window_check: Instant,

    pub controls: RightControlState,
    pub pending_action: ControlAction,

    pub wallpaper_crop: Option<Vec<u8>>,
    pub is_wallpaper_light: bool,
    overlay_buffer: Vec<u8>,
    content_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    last_overlay_key: u64,
    last_content_key: u64,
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
    pub panel_layout: crate::appearance::PanelLayout,
    pub sub_glass: crate::appearance::SubGlassMode,
    pub radius_preset: crate::appearance::RadiusPreset,
    pub radius_px: Option<f32>,
    pub enabled: bool,
    font: QuicksandFont,
}

impl ControlCenterWidget {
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
        let width = (CC_CARD_W + CC_PAD * 2.0) as u32; // 408
        let height = (CC_CARD_H + CC_PAD * 2.0) as u32; // 404
        let pos_x = 1920i32 - width as i32 - 14;
        let pos_y = 0i32;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("liquid-glass-controls"),
            None,
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::RIGHT);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(pos_y, 14, 0, 0);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(ControlWindow {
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
            current_w: CC_COMPACT_W,
            current_h: CC_COMPACT_H,
            size_spring: Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 380.0,
                    damping: 31.0,
                    mass: 1.0,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            ),
            last_hover_time: Instant::now() - Duration::from_secs(60),
            last_window_check: Instant::now() - Duration::from_secs(60),
            controls: RightControlState::new(),
            pending_action: ControlAction::None,
            wallpaper_crop: None,
            is_wallpaper_light: false,
            overlay_buffer: Vec::new(),
            content_buffer: Vec::new(),
            overlay_dirty: true,
            last_overlay_key: 0,
            last_content_key: 0,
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
            panel_layout: crate::appearance::PanelLayout::Unified,
            sub_glass: crate::appearance::SubGlassMode::Flat,
            radius_preset: crate::appearance::RadiusPreset::Pill,
            radius_px: None,
            enabled: true,
            font: QuicksandFont::new(),
        }
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn take_action(&mut self) -> ControlAction {
        std::mem::replace(&mut self.pending_action, ControlAction::None)
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for control center");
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

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        // Use the same `is_buffer_light` check as TrayWidget & expanded Control Center
        // so adjacent top-right pills never disagree or flip ink mid-animation.
        self.is_wallpaper_light = WallpaperManager::is_buffer_light(&crop);
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.overlay_dirty = true;
    }

    fn card_top(&self) -> f32 {
        8.0
    }

    fn card_right(&self) -> f32 {
        self.width as f32 - 10.0
    }

    fn card_left_expanded(&self) -> f32 {
        self.card_right() - CC_CARD_W
    }

    pub fn expand(&mut self) {
        if self.is_compact {
            self.is_compact = false;
            self.controls.last_poll = Instant::now() - Duration::from_secs(60);
            self.controls.spawn_poll();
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
            self.controls.release_drag();
            self.controls.view = CcView::Main;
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
        if self.controls.view != CcView::Main {
            self.controls.view = CcView::Main;
            self.overlay_dirty = true;
            self.needs_redraw = true;
            return true;
        }
        self.is_hovered = false;
        self.collapse();
        if self.is_window_overlapping {
            self.is_hidden_by_window = true;
        }
        true
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(60);
    }

    pub fn set_screen_geometry(&mut self, w: u32, _h: u32) {
        self.pos_x = (w as i32 - self.width as i32 - 14).max(0);
        self.needs_input_region_update = true;
        self.needs_redraw = true;
    }

    pub fn check_window_overlap(&mut self) {
        if self.last_window_check.elapsed() < Duration::from_millis(180) {
            return;
        }
        self.last_window_check = Instant::now();
        let (mw, _) = crate::compositor::monitor_size();
        let check_w = self.current_w as i32;
        let check_x = mw - 24 - check_w;
        let check_h = (self.current_h as i32).max(50);
        let compact_overlapping =
            crate::island::IslandWidget::query_hyprland_overlap(check_x, 0, check_w, 50);
        let expanded_overlapping = if !self.is_compact || self.size_spring.value > 0.1 {
            crate::island::IslandWidget::query_hyprland_overlap(check_x, 0, check_w, check_h)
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
            self.is_hidden_by_window = false;
        } else if let Some((cx, cy)) = crate::island::IslandWidget::query_hyprland_cursor() {
            let at_top_right = cx >= (mw - 180) && cy <= 12;
            let inside = !self.is_compact
                && cx >= self.pos_x
                && cx <= mw
                && cy >= 0
                && cy <= self.current_h as i32 + 20;
            if self.is_hovered && !self.is_compact && !inside {
                self.is_hovered = false;
            }
            if at_top_right || self.is_hovered || !self.is_compact {
                self.is_hidden_by_window = false;
                if at_top_right || self.is_hovered {
                    self.last_hover_time = Instant::now();
                }
            } else if self.last_hover_time.elapsed() >= Duration::from_millis(250) {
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

    pub fn is_inside(&self, px: f32, py: f32) -> bool {
        let right = self.card_right();
        let top = self.card_top();
        if self.is_compact {
            px >= (right - CC_COMPACT_W - 8.0)
                && px <= self.width as f32
                && (0.0..=(top + CC_COMPACT_H + 6.0)).contains(&py)
        } else {
            px >= (self.card_left_expanded() - 12.0)
                && px <= self.width as f32
                && (0.0..=(top + CC_CARD_H + 16.0)).contains(&py)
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
        let top = self.card_top() as i32;
        if self.is_hidden_by_window && self.is_compact {
            let x = (self.card_right() - CC_COMPACT_W) as i32;
            region.add(x, 0, CC_COMPACT_W as i32 + 10, 3);
        } else if self.is_compact {
            let x = (self.card_right() - CC_COMPACT_W - 6.0).max(0.0) as i32;
            region.add(x, 0, self.width as i32 - x, top + CC_COMPACT_H as i32 + 6);
        } else {
            let x = (self.card_left_expanded() - 10.0).max(0.0) as i32;
            region.add(
                x,
                0,
                self.width as i32 - x,
                (top + CC_CARD_H as i32 + 16).min(self.height as i32),
            );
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
                self.controls.hover_ramp.set_active(None);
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
                } else if self.is_hovered && !self.is_compact {
                    let lx = px - self.card_left_expanded();
                    let y_rel = py - self.card_top();
                    self.controls.update_hover_at(lx, y_rel);
                } else {
                    self.controls.hover_ramp.set_active(None);
                }
                if self.controls.dragging.is_some() {
                    let lx = px - self.card_left_expanded();
                    if self.controls.handle_drag(lx) {
                        self.overlay_dirty = true;
                        self.needs_redraw = true;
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
                if self.is_compact {
                    self.expand();
                    return true;
                }
                self.last_hover_time = Instant::now();
                let lx = px - self.card_left_expanded();
                let (handled, action) =
                    self.controls
                        .handle_press_button(lx, py, self.card_top(), button);
                if action != ControlAction::None {
                    self.pending_action = action;
                    if action == ControlAction::OpenPowerMenu {
                        self.collapse();
                    }
                }
                if handled {
                    self.overlay_dirty = true;
                    self.needs_redraw = true;
                }
                true
            }
            PointerEventKind::Release { .. } => {
                self.controls.release_drag();
                true
            }
            _ => false,
        }
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = !self.size_spring.is_at_rest();
            self.size_spring.snap_to_target();
            let t = self.size_spring.value.clamp(0.0, 1.0);
            self.current_w = CC_COMPACT_W + (CC_CARD_W - CC_COMPACT_W) * t;
            self.current_h = CC_COMPACT_H + (self.controls.rows().card_h - CC_COMPACT_H) * t;
            if changed {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            return false;
        }
        let eff_dt = dt.clamp(0.001, 0.05);
        let hover_anim = self.controls.hover_ramp.update(eff_dt);
        if hover_anim {
            self.needs_redraw = true;
        }
        let was_active = !self.size_spring.is_at_rest();
        self.size_spring.update(eff_dt);
        if (self.size_spring.value - self.size_spring.target).abs() < 0.003
            && self.size_spring.velocity.abs() < 0.02
        {
            self.size_spring.snap_to_target();
        }
        let t = self.size_spring.value.clamp(0.0, 1.0);
        self.current_w = CC_COMPACT_W + (CC_CARD_W - CC_COMPACT_W) * t;
        self.current_h = CC_COMPACT_H + (self.controls.rows().card_h - CC_COMPACT_H) * t;
        if !self.is_compact
            && !self.is_hovered
            && self.last_hover_time.elapsed().as_secs_f32() > 2.4
        {
            self.collapse();
        }
        if was_active && self.size_spring.is_at_rest() {
            self.needs_input_region_update = true;
            self.needs_redraw = true;
        }
        !self.size_spring.is_at_rest() || self.controls.hover_ramp.is_animating()
    }

    fn content_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.controls.hash_into(&mut h);
        self.effective_is_light().hash(&mut h);
        self.style_mode.to_bits().hash(&mut h);
        self.theme_mode.hash(&mut h);
        self.power_save.hash(&mut h);
        self.accent_color.hash(&mut h);
        self.pure_bw.hash(&mut h);
        self.panel_layout.hash(&mut h);
        self.sub_glass.hash(&mut h);
        self.controls.layout.hash(&mut h);
        self.controls.row_order.hash(&mut h);
        self.radius_preset.hash(&mut h);
        self.radius_px.map(f32::to_bits).hash(&mut h);
        h.finish()
    }

    fn overlay_key(&self, t: f32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let expanded = t > 0.35;
        expanded.hash(&mut h);
        if !expanded {
            ((t * 24.0) as i32).hash(&mut h);
        }
        self.content_key().hash(&mut h);
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        if !self.enabled {
            if let Some(renderer) = &mut self.renderer {
                if !self.overlay_buffer.is_empty() && self.overlay_buffer.iter().any(|&b| b != 0) {
                    self.overlay_buffer.fill(0);
                    renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                }
                let _ = renderer.render(&[]);
            }
            self.last_overlay_key = 0;
            return false;
        }
        if !self.is_compact && self.controls.poll() {
            self.overlay_dirty = true;
        }
        if self.is_hidden_by_window && self.is_compact {
            if let Some(renderer) = &mut self.renderer {
                if !self.overlay_buffer.is_empty() && self.overlay_buffer.iter().any(|&b| b != 0) {
                    self.overlay_buffer.fill(0);
                    renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                }
                let _ = renderer.render(&[]);
            }
            self.last_overlay_key = 0;
            return false;
        }

        let t = self.size_spring.value.clamp(0.0, 1.0);
        let key = self.overlay_key(t);
        let needs_upload = self.overlay_dirty || key != self.last_overlay_key;
        let card_top = self.card_top();
        let card_right = self.card_right();

        if t <= 0.01 && !self.content_buffer.is_empty() {
            self.content_buffer = Vec::new();
            self.last_content_key = 0;
        }

        if needs_upload {
            let req = (self.width * self.height * 4) as usize;
            if self.overlay_buffer.len() != req {
                self.overlay_buffer.resize(req, 0);
            } else {
                self.overlay_buffer.fill(0);
            }
            let is_light = self.effective_is_light();

            if t > 0.05 {
                let cw = CC_CARD_W as usize;
                let ch = CC_CARD_H as usize;
                let req_c = cw * ch * 4;
                let ckey = self.content_key();
                if self.content_buffer.len() != req_c || ckey != self.last_content_key {
                    if self.content_buffer.len() != req_c {
                        self.content_buffer.resize(req_c, 0);
                    } else {
                        self.content_buffer.fill(0);
                    }
                    let use_glass_tiles = self.panel_layout
                        == crate::appearance::PanelLayout::Fragmented
                        || self.sub_glass == crate::appearance::SubGlassMode::Glass;
                    self.controls.render(
                        &mut self.content_buffer,
                        &self.font,
                        CC_CARD_W as u32,
                        CC_CARD_H as u32,
                        0.0,
                        is_light,
                        self.accent_color,
                        self.style_mode,
                        self.theme_mode,
                        self.power_save,
                        use_glass_tiles,
                        self.panel_layout == crate::appearance::PanelLayout::Fragmented,
                    );
                    self.last_content_key = ckey;
                }
                let dst_x = self.card_left_expanded() as usize;
                let stride_src = cw * 4;
                let stride_dst = self.width as usize * 4;
                for row in 0..ch {
                    let ty =
                        (row as i32 + card_top as i32).clamp(0, self.height as i32 - 1) as usize;
                    let ss = row * stride_src;
                    let ds = ty * stride_dst + dst_x * 4;
                    if ds + stride_src <= self.overlay_buffer.len() {
                        self.overlay_buffer[ds..ds + stride_src]
                            .copy_from_slice(&self.content_buffer[ss..ss + stride_src]);
                    }
                }
            }

            if t < 0.35 {
                let comp_a = ((0.35 - t) / 0.35).clamp(0.0, 1.0);
                let base_ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
                let ink = [
                    base_ink[0],
                    base_ink[1],
                    base_ink[2],
                    (255.0 * comp_a) as u8,
                ];
                let dim_ink = [ink[0], ink[1], ink[2], (ink[3] as f32 * 0.40) as u8];
                let pill_cx = card_right - CC_COMPACT_W * 0.5;
                let pill_cy = card_top + CC_COMPACT_H * 0.5;

                // Iconic macOS Control Center double-toggle glyph (no clunky "Controls" label)
                let gx = pill_cx - 17.0;
                // Top toggle capsule (outlined + right filled dot)
                UIFont::draw_rounded_rect_stroke(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    gx,
                    pill_cy - 4.4,
                    7.8,
                    3.2,
                    3.2,
                    1.2,
                    ink,
                );
                UIFont::draw_rounded_rect_fill(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    gx + 4.3,
                    pill_cy - 4.4,
                    2.2,
                    2.2,
                    2.2,
                    ink,
                );
                // Bottom toggle capsule (filled pill + left contrast knob)
                UIFont::draw_rounded_rect_fill(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    gx,
                    pill_cy + 4.4,
                    7.8,
                    3.2,
                    3.2,
                    ink,
                );
                let knob_col = if is_light {
                    [245, 247, 252, (255.0 * comp_a) as u8]
                } else {
                    [18, 22, 30, (255.0 * comp_a) as u8]
                };
                UIFont::draw_rounded_rect_fill(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    gx - 4.1,
                    pill_cy + 4.4,
                    2.0,
                    2.0,
                    2.0,
                    knob_col,
                );

                // Crisp Wi-Fi icon showing connectivity state at a glance
                glass_core::font::icons::draw_vector_icon(
                    &mut self.overlay_buffer,
                    self.width,
                    self.height,
                    pill_cx + 12.0,
                    pill_cy,
                    14.5,
                    1.6,
                    if self.controls.wifi_on { ink } else { dim_ink },
                    glass_core::font::icons::ICON_WIFI,
                );
                // Tiny recording or muted indicator dot
                if self.controls.recording || self.controls.vol_muted {
                    UIFont::draw_rounded_rect_fill(
                        &mut self.overlay_buffer,
                        self.width,
                        self.height,
                        pill_cx + 27.0,
                        pill_cy,
                        2.8,
                        2.8,
                        2.8,
                        [255, 69, 58, (255.0 * comp_a) as u8],
                    );
                }
            }
        }

        let is_light_f32 = if self.effective_is_light() { 1.0 } else { 0.0 };
        let eff_style = self.effective_style_mode();
        let card_left_exp = self.card_left_expanded();
        if let Some(renderer) = &mut self.renderer {
            if needs_upload {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = key;
            }
            let (px, py) = if self.hover_effects && self.is_hovered {
                (self.cursor_pos[0], self.cursor_pos[1])
            } else {
                (-10.0, -10.0)
            };
            let card_left = card_right - self.current_w;
            let cap = self.current_h * 0.5;
            let smooth_t = t * t * (3.0 - 2.0 * t);
            let outer_r =
                crate::appearance::resolve_outer_radius(self.radius_preset, self.radius_px);
            let shape = Shape::RoundedRectangle {
                radius: cap + (outer_r.min(cap) - cap) * smooth_t,
            };
            let motion_speed = (self.size_spring.velocity.abs() / 4.5).clamp(0.0, 1.0);
            let is_frag = self.panel_layout == crate::appearance::PanelLayout::Fragmented;
            let is_sub_glass = self.sub_glass == crate::appearance::SubGlassMode::Glass;
            let mut surfaces: Vec<GlassSurface> = Vec::with_capacity(16);

            let ov_fade = if t > 0.35 {
                -((t - 0.35) / 0.65).clamp(0.001, 1.0)
            } else {
                0.0
            };
            if !is_frag || t <= 0.35 {
                let outer_alpha = if is_frag {
                    ((0.35 - t) / 0.35).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                surfaces.push(
                    GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(shape)
                        .bounds(
                            card_left / self.width as f32,
                            card_top / self.height as f32,
                            self.current_w / self.width as f32,
                            self.current_h / self.height as f32,
                        )
                        .curvature(22.0)
                        .bevel(24.0 + motion_speed * 6.0)
                        .refraction(28.0 + motion_speed * 10.0)
                        .dispersion(0.16 + motion_speed * 0.06)
                        .blur(self.blur_radius)
                        .tint(ov_fade, 0.0, outer_alpha, is_light_f32)
                        .roughness(-1.0)
                        .specular(1.65 + motion_speed * 0.55)
                        .fresnel(0.88 + motion_speed * 0.12)
                        .rim_boost(1.45 + motion_speed * 0.35)
                        .style_mode(eff_style)
                        .element_type(27.0)
                        .deformation(0.0)
                        .pointer_pos(px, py),
                );
            }

            // During fast open/close spring on unified Glass, animate only the outer tray (1 quad)
            // and bring in the 12 nested glass wells once settled (>0.88) to avoid 13-quad GPU stalls.
            if (is_frag && t > 0.35) || (is_sub_glass && t > 0.88) {
                let tile_a = if is_frag {
                    ((t - 0.35) / 0.65).clamp(0.0, 1.0)
                } else {
                    ((t - 0.88) / 0.12).clamp(0.0, 1.0)
                };
                let slide_y = ((1.0 - t) * -16.0) as i32 as f32;
                let left = card_left_exp;
                let top = card_top + slide_y;
                let gp = crate::appearance::GlassParams {
                    surf_w: self.width as f32,
                    surf_h: self.height as f32,
                    blur_radius: self.blur_radius,
                    style_mode: eff_style,
                    is_light: is_light_f32,
                    alpha: tile_a,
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
                let push_tile = |v: &mut Vec<GlassSurface>,
                                 x: f32,
                                 y: f32,
                                 w: f32,
                                 h: f32,
                                 r: f32,
                                 hi: bool| {
                    let tx = left + x;
                    let ty = top + y;
                    let hovered =
                        hi || (cx_px >= tx && cx_px <= tx + w && cy_px >= ty && cy_px <= ty + h);
                    if is_frag {
                        v.push(crate::appearance::floating_tile(
                            tx, ty, w, h, r, gp, hovered,
                        ));
                    } else {
                        v.push(crate::appearance::nested_tile(tx, ty, w, h, r, gp, hovered));
                    }
                };
                let x0 = 18.0f32;
                let full_w = 324.0f32;
                if self.controls.view != CcView::Main {
                    // Header back bar & Scan pill
                    push_tile(&mut surfaces, x0, 10.0, 238.0, 32.0, 14.0, false);
                    push_tile(
                        &mut surfaces,
                        x0 + full_w - 70.0,
                        13.0,
                        68.0,
                        26.0,
                        10.0,
                        false,
                    );
                    let count = match self.controls.view {
                        CcView::Wifi => self.controls.wifi_nets.len().min(5),
                        CcView::Bluetooth => self.controls.bt_devices.len().min(5),
                        CcView::Main => 0,
                    };
                    if count == 0 {
                        push_tile(&mut surfaces, x0, 140.0, full_w, 80.0, 18.0, false);
                    } else {
                        for i in 0..count {
                            let ry = 58.0 + i as f32 * 60.0;
                            push_tile(&mut surfaces, x0, ry, full_w, 52.0, 14.0, false);
                        }
                    }
                } else {
                    let rows = self.controls.rows();
                    let sr = |base: f32| {
                        crate::appearance::resolve_scaled_radius(
                            self.radius_preset,
                            self.radius_px,
                            base,
                        )
                    };
                    // Header Settings gear button
                    push_tile(
                        &mut surfaces,
                        x0 + full_w - 26.5,
                        11.5,
                        25.0,
                        25.0,
                        sr(8.0),
                        false,
                    );
                    if let Some(wifi_cy) = rows.wifi_cy {
                        let r_wifi = sr(22.0);
                        push_tile(
                            &mut surfaces,
                            x0,
                            wifi_cy - 31.0,
                            156.0,
                            62.0,
                            r_wifi,
                            false,
                        );
                        push_tile(
                            &mut surfaces,
                            x0 + 168.0,
                            wifi_cy - 31.0,
                            156.0,
                            62.0,
                            r_wifi,
                            false,
                        );
                    }
                    if let Some(toggles_cy) = rows.toggles_cy {
                        let slot_w = (full_w - 30.0) / 4.0;
                        let r_tog = sr(18.0);
                        for i in 0..4 {
                            let tx = x0 + i as f32 * (slot_w + 10.0);
                            push_tile(
                                &mut surfaces,
                                tx,
                                toggles_cy - 25.0,
                                slot_w,
                                50.0,
                                r_tog,
                                false,
                            );
                        }
                    }
                    let r_sl = sr(20.0);
                    if let Some(vol_cy) = rows.vol_cy {
                        push_tile(&mut surfaces, x0, vol_cy - 20.0, full_w, 40.0, r_sl, false);
                    }
                    if let Some(bri_cy) = rows.bri_cy {
                        push_tile(&mut surfaces, x0, bri_cy - 20.0, full_w, 40.0, r_sl, false);
                    }
                    if let Some(theme_cy) = rows.theme_cy {
                        let pwr_d = 38.0f32;
                        let app_w = full_w - pwr_d - 10.0;
                        push_tile(
                            &mut surfaces,
                            x0,
                            theme_cy - 19.0,
                            app_w,
                            38.0,
                            sr(19.0),
                            false,
                        );
                        push_tile(
                            &mut surfaces,
                            x0 + full_w - pwr_d,
                            theme_cy - pwr_d * 0.5,
                            pwr_d,
                            pwr_d,
                            pwr_d * 0.5,
                            false,
                        );
                    }
                    if let Some(util_cy) = rows.util_cy {
                        let seg_w = (full_w - 16.0) / 3.0;
                        let r_seg = sr(14.0);
                        for i in 0..3 {
                            let tx = x0 + i as f32 * (seg_w + 8.0);
                            push_tile(&mut surfaces, tx, util_cy - 18.0, seg_w, 36.0, r_seg, false);
                        }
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
