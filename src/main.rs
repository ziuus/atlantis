use chrono::Timelike;
use glass_core::SharedGpu;
use glass_platform::wallpaper::WallpaperManager;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RepeatInfo,
};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::wlr_layer::{
    LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm, registry_handlers,
};
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

mod app_launch;
mod appearance;
mod calculator;
mod center_clock;
mod clock;
mod compositor;
mod config_store;
mod dbus_notify;
mod dbus_tray;
mod desktop_index;
mod dock;
mod dock_activation;
mod dock_input;
mod dock_pins;
mod doctor;
mod glass_icons;
mod icons;
mod ipc;
mod island;
mod launcher;
mod launcher_input;
mod launcher_layout;
mod launcher_search;
mod live_backdrop;
mod lock;
mod osd;
mod pacing;
mod packs;
mod plugins;
mod power_menu;
mod right_cc;
mod ripple;
mod settings;
mod theme;
mod todo;
mod todo_paging;
mod todo_store;
mod tray;
mod workspace_control;
use center_clock::CenterHeroClock;
use clock::{ClockWidget, HubAction};
use dock::DockWidget;
use island::IslandWidget;
use launcher::LauncherWidget;
use osd::{OsdKind, OsdWidget};
use power_menu::PowerMenuWidget;
use right_cc::{ControlAction, ControlCenterWidget};
use ripple::RippleOverlay;
use settings::{SettingsAction, SettingsWidget};
use todo::TodoWidget;
use tray::TrayWidget;

struct ShellApp {
    registry_state: RegistryState,
    output_state: OutputState,
    #[allow(dead_code)]
    compositor_state: CompositorState,
    #[allow(dead_code)]
    layer_shell: LayerShell,
    shm: Shm,
    seat_state: SeatState,

    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    held_key: Option<KeyEvent>,
    held_key_started: Instant,
    last_key_repeat: Instant,
    key_repeat_enabled: bool,
    key_repeat_delay: Duration,
    key_repeat_interval: Duration,
    key_modifiers: Modifiers,
    gpu: SharedGpu,

    clock: ClockWidget,
    osd: OsdWidget,
    island: IslandWidget,
    todo: TodoWidget,
    control_center: ControlCenterWidget,
    power_menu: PowerMenuWidget,
    settings: SettingsWidget,
    tray: TrayWidget,
    dock: DockWidget,
    center_hero: CenterHeroClock,
    launcher: LauncherWidget,
    ripple: RippleOverlay,

    exit: bool,
    first_configure_count: u32,
    wallpaper_mgr: WallpaperManager,
    wallpaper_accent_mode: bool,
    last_wallpaper_accent: [u8; 3],
    live_backdrop: live_backdrop::LiveBackdrop,
    prev_menu_open: [bool; 8],
    prev_island_mode: island::IslandMode,
}

impl CompositorHandler for ShellApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_scale: i32,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        pacing::done(surface);
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wayland_client::protocol::wl_output::Transform,
    ) {
    }
}

impl OutputHandler for ShellApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if let Some(info) = self.output_state.info(&output) {
            let (w, h) = if let Some(logical) = info.logical_size {
                (logical.0.max(1) as u32, logical.1.max(1) as u32)
            } else if let Some(mode) = info.modes.iter().find(|m| m.current) {
                (
                    mode.dimensions.0.max(1) as u32,
                    mode.dimensions.1.max(1) as u32,
                )
            } else {
                (1920, 1080)
            };
            compositor::set_monitor_size(w, h);
            self.clock.set_screen_geometry(w, h);
            self.todo.set_screen_geometry(w, h);
            self.dock.set_screen_geometry(w, h);
            self.control_center.set_screen_geometry(w, h);
            self.power_menu.set_screen_geometry(w, h);
            self.settings.set_screen_geometry(w, h);
            self.tray.set_screen_geometry(w, h);
            self.center_hero.set_screen_geometry(w, h);
            self.launcher.set_screen_geometry(w, h);
            self.ripple.set_screen_geometry(w, h);
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if let Some(info) = self.output_state.info(&output) {
            let (w, h) = if let Some(logical) = info.logical_size {
                (logical.0.max(1) as u32, logical.1.max(1) as u32)
            } else if let Some(mode) = info.modes.iter().find(|m| m.current) {
                (
                    mode.dimensions.0.max(1) as u32,
                    mode.dimensions.1.max(1) as u32,
                )
            } else {
                (1920, 1080)
            };
            compositor::set_monitor_size(w, h);
            self.clock.set_screen_geometry(w, h);
            self.todo.set_screen_geometry(w, h);
            self.dock.set_screen_geometry(w, h);
            self.control_center.set_screen_geometry(w, h);
            self.power_menu.set_screen_geometry(w, h);
            self.settings.set_screen_geometry(w, h);
            self.tray.set_screen_geometry(w, h);
            self.center_hero.set_screen_geometry(w, h);
            self.launcher.set_screen_geometry(w, h);
            self.ripple.set_screen_geometry(w, h);
        }
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for ShellApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let sid = layer.wl_surface().id();
        if sid == self.clock.surface_id() {
            self.clock.configure(configure);
            if self.clock.renderer.is_none() {
                self.clock.init_gpu(&self.gpu);
                self.clock.apply_input_region(&self.compositor_state, _qh);
            }
            self.clock.draw();
            self.first_configure_count += 1;
        } else if sid == self.island.surface_id() {
            self.island.configure(configure);
            if self.island.renderer.is_none() {
                self.island.init_gpu(&self.gpu);
                self.island.apply_input_region(&self.compositor_state, _qh);
            }
            self.island.draw();
            self.first_configure_count += 1;
        } else if sid == self.todo.surface_id() {
            self.todo.configure(configure);
            if self.todo.renderer.is_none() {
                self.todo.init_gpu(&self.gpu);
                self.todo.apply_input_region(&self.compositor_state, _qh);
            }
            self.todo.draw();
            self.first_configure_count += 1;
        } else if sid == self.control_center.surface_id() {
            self.control_center.configure(configure);
            if self.control_center.renderer.is_none() {
                self.control_center.init_gpu(&self.gpu);
                self.control_center
                    .apply_input_region(&self.compositor_state, _qh);
            }
            self.control_center.draw();
            self.first_configure_count += 1;
        } else if sid == self.power_menu.surface_id() {
            self.power_menu.configure(configure);
            if self.power_menu.renderer.is_none() {
                self.power_menu.init_gpu(&self.gpu);
                self.power_menu
                    .apply_input_region(&self.compositor_state, _qh);
            }
            self.power_menu.draw();
        } else if sid == self.settings.surface_id() {
            self.settings.configure(configure);
            if self.settings.renderer.is_none() {
                self.settings.init_gpu(&self.gpu);
                self.settings
                    .apply_input_region(&self.compositor_state, _qh);
            }
            self.settings.draw();
        } else if sid == self.tray.surface_id() {
            self.tray.configure(configure);
            if self.tray.renderer.is_none() {
                self.tray.init_gpu(&self.gpu);
                self.tray.apply_input_region(&self.compositor_state, _qh);
            }
            self.tray.draw();
        } else if sid == self.osd.surface_id() {
            self.osd.configure(configure);
            if self.osd.renderer.is_none() {
                self.osd.init_gpu(&self.gpu);
                self.osd.apply_input_region(&self.compositor_state, _qh);
            }
            self.osd.draw();
        } else if sid == self.dock.surface_id() {
            self.dock.configure(configure);
            if self.dock.renderer.is_none() {
                self.dock.init_gpu(&self.gpu);
                self.dock.apply_input_region(&self.compositor_state, _qh);
            }
            self.dock.draw();
            self.first_configure_count += 1;
        } else if sid == self.launcher.surface_id() {
            self.launcher.configure(configure);
            if self.launcher.renderer.is_none() {
                self.launcher.init_gpu(&self.gpu);
                self.launcher
                    .apply_input_region(&self.compositor_state, _qh);
            }
            self.launcher.draw();
        } else if sid == self.center_hero.surface_id() {
            self.center_hero.configure(configure);
            if self.center_hero.renderer.is_none() {
                self.center_hero.init_gpu(&self.gpu);
                self.center_hero
                    .apply_input_region(&self.compositor_state, _qh);
            }
            self.center_hero.draw();
            self.first_configure_count += 1;
        } else if sid == self.ripple.surface_id() {
            self.ripple.configure(configure);
            if self.ripple.renderer.is_none() {
                self.ripple.init_gpu(&self.gpu);
                self.ripple.apply_input_region(&self.compositor_state, _qh);
            }
            self.ripple.draw();
        }
    }
}

impl SeatHandler for ShellApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(ptr);
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kbd) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(kbd);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
        if capability == Capability::Keyboard {
            if let Some(kbd) = self.keyboard.take() {
                kbd.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl KeyboardHandler for ShellApp {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[smithay_client_toolkit::seat::keyboard::Keysym],
    ) {
        self.held_key = None;
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        self.held_key = None;
        self.key_modifiers = Modifiers::default();
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.dispatch_key_input(&event);
        let active_input =
            self.launcher.is_open || self.todo.is_editing || self.todo.is_cal_editing;
        if self.key_repeat_enabled && active_input && self.should_repeat_key(&event) {
            let now = Instant::now();
            self.held_key = Some(event);
            self.held_key_started = now;
            self.last_key_repeat = now;
        } else if !Self::is_modifier_keysym(event.keysym) {
            self.held_key = None;
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        if self
            .held_key
            .as_ref()
            .is_some_and(|k| k.raw_code == event.raw_code)
        {
            self.held_key = None;
        }
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
    ) {
        self.key_modifiers = modifiers;
    }

    fn update_repeat_info(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        info: RepeatInfo,
    ) {
        match info {
            RepeatInfo::Repeat { rate, delay } => {
                self.key_repeat_enabled = true;
                self.key_repeat_delay = Duration::from_millis(delay as u64);
                self.key_repeat_interval = Duration::from_micros(1_000_000 / rate.get() as u64)
                    .max(Duration::from_millis(8));
            }
            RepeatInfo::Disable => {
                self.key_repeat_enabled = false;
                self.held_key = None;
            }
        }
    }
}

impl PointerHandler for ShellApp {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let sid = event.surface.id();
            if sid == self.clock.surface_id() {
                if self.clock.on_pointer_event(event) {
                    self.clock.needs_redraw = true;
                }
                match self.clock.take_action() {
                    HubAction::OpenClipboard => self.launcher.open_with_query(">clip "),
                    HubAction::OpenWallpaper => self.launcher.open_with_query(">wall "),
                    HubAction::ToggleRecord => {
                        self.control_center.controls.toggle_recording();
                        self.clock.recording = self.control_center.controls.recording;
                        self.control_center.overlay_dirty = true;
                        self.control_center.needs_redraw = true;
                        self.clock.overlay_dirty = true;
                        self.clock.needs_redraw = true;
                    }
                    HubAction::SetTheme(t) => {
                        self.clock.theme_mode = t;
                        self.osd.theme_mode = t;
                        self.island.theme_mode = t;
                        self.todo.theme_mode = t;
                        self.control_center.theme_mode = t;
                        self.power_menu.theme_mode = t;
                        self.dock.theme_mode = t;
                        self.launcher.theme_mode = t;
                        self.center_hero.theme_mode = t;
                        self.clock.overlay_dirty = true;
                        self.clock.needs_redraw = true;
                        self.island.needs_redraw = true;
                        self.todo.needs_redraw = true;
                        self.control_center.needs_redraw = true;
                        self.dock.needs_redraw = true;
                    }
                    HubAction::SetStyle(sm) => {
                        let s = sm as f32;
                        self.clock.style_mode = s;
                        self.osd.style_mode = s;
                        self.island.style_mode = s;
                        self.todo.style_mode = s;
                        self.control_center.style_mode = s;
                        self.power_menu.style_mode = s;
                        self.dock.style_mode = s;
                        self.launcher.style_mode = s;
                        self.center_hero.style_mode = s;
                        self.clock.overlay_dirty = true;
                        self.clock.needs_redraw = true;
                        self.island.needs_redraw = true;
                        self.todo.needs_redraw = true;
                        self.control_center.needs_redraw = true;
                        self.dock.needs_redraw = true;
                    }
                    HubAction::TogglePowerSave => {
                        self.island.power_save = !self.island.power_save;
                        self.clock.power_save = self.island.power_save;
                        self.osd.power_save = self.island.power_save;
                        self.island.overlay_dirty = true;
                        self.island.needs_redraw = true;
                        self.clock.overlay_dirty = true;
                        self.clock.needs_redraw = true;
                    }
                    HubAction::ToggleHoverEffects => {
                        let he = !self.island.hover_effects;
                        self.island.hover_effects = he;
                        self.clock.hover_effects = he;
                        self.todo.hover_effects = he;
                        self.control_center.hover_effects = he;
                        self.power_menu.hover_effects = he;
                        self.dock.hover_effects = he;
                        self.launcher.hover_effects = he;
                        self.clock.overlay_dirty = true;
                        self.clock.needs_redraw = true;
                    }
                    HubAction::OpenPowerMenu => self.power_menu.open(),
                    HubAction::OpenSettings => {
                        self.sync_settings_panel();
                        self.settings.open();
                    }
                    HubAction::OpenLauncher => self.launcher.open(),
                    HubAction::None => {}
                }
            } else if sid == self.island.surface_id() {
                if self.island.on_pointer_event(event) {
                    self.island.needs_redraw = true;
                }
            } else if sid == self.todo.surface_id() {
                if self.todo.on_pointer_event(event) {
                    self.todo.needs_redraw = true;
                }
            } else if sid == self.control_center.surface_id() {
                let prev_vol = self.control_center.controls.vol_pct;
                let prev_mute = self.control_center.controls.vol_muted;
                let prev_br = self.control_center.controls.bright_pct;
                let prev_rec = self.control_center.controls.recording;
                if self.control_center.on_pointer_event(event) {
                    self.control_center.needs_redraw = true;
                }
                if self.control_center.controls.recording != prev_rec {
                    self.clock.recording = self.control_center.controls.recording;
                    self.clock.overlay_dirty = true;
                    self.clock.needs_redraw = true;
                }
                if self.control_center.controls.vol_muted != prev_mute {
                    self.osd.show(
                        if self.control_center.controls.vol_muted {
                            OsdKind::Mute
                        } else {
                            OsdKind::Volume
                        },
                        self.control_center.controls.vol_pct,
                    );
                } else if self.control_center.controls.vol_pct != prev_vol {
                    self.osd
                        .show(OsdKind::Volume, self.control_center.controls.vol_pct);
                } else if self.control_center.controls.bright_pct != prev_br {
                    self.osd
                        .show(OsdKind::Brightness, self.control_center.controls.bright_pct);
                }
                match self.control_center.take_action() {
                    ControlAction::CycleStyle => {
                        let s = if self.island.style_mode >= 1.5 {
                            1.0
                        } else if self.island.style_mode >= 0.5 {
                            0.0
                        } else {
                            2.0
                        };
                        self.clock.style_mode = s;
                        self.osd.style_mode = s;
                        self.island.style_mode = s;
                        self.todo.style_mode = s;
                        self.control_center.style_mode = s;
                        self.power_menu.style_mode = s;
                        self.dock.style_mode = s;
                        self.launcher.style_mode = s;
                        self.center_hero.style_mode = s;
                        self.clock.needs_redraw = true;
                        self.island.needs_redraw = true;
                        self.todo.needs_redraw = true;
                        self.control_center.needs_redraw = true;
                        self.dock.needs_redraw = true;
                    }
                    ControlAction::CycleTheme => {
                        let t = (self.island.theme_mode + 1) % 3;
                        self.clock.theme_mode = t;
                        self.osd.theme_mode = t;
                        self.island.theme_mode = t;
                        self.todo.theme_mode = t;
                        self.control_center.theme_mode = t;
                        self.power_menu.theme_mode = t;
                        self.dock.theme_mode = t;
                        self.launcher.theme_mode = t;
                        self.center_hero.theme_mode = t;
                        self.clock.needs_redraw = true;
                        self.island.needs_redraw = true;
                        self.todo.needs_redraw = true;
                        self.control_center.needs_redraw = true;
                        self.dock.needs_redraw = true;
                    }
                    ControlAction::TogglePowerSave => {
                        self.island.power_save = !self.island.power_save;
                        self.clock.power_save = self.island.power_save;
                        self.osd.power_save = self.island.power_save;
                        self.island.overlay_dirty = true;
                        self.island.needs_redraw = true;
                    }
                    ControlAction::OpenPowerMenu => {
                        self.power_menu.open();
                    }
                    ControlAction::OpenClipboard => {
                        self.launcher.open_with_query(">clip ");
                    }
                    ControlAction::OpenSettings => {
                        self.control_center.collapse();
                        self.sync_settings_panel();
                        self.settings.open();
                    }
                    ControlAction::ToggleDnd => {
                        self.island.dnd_enabled = self.control_center.controls.dnd_on;
                        self.island.overlay_dirty = true;
                        self.island.needs_redraw = true;
                    }
                    ControlAction::None => {}
                }
            } else if sid == self.power_menu.surface_id() {
                if self.power_menu.on_pointer_event(event) {
                    self.power_menu.needs_redraw = true;
                }
            } else if sid == self.settings.surface_id() {
                if self.settings.on_pointer_event(event) {
                    self.settings.needs_redraw = true;
                }
                self.handle_settings_action();
            } else if sid == self.tray.surface_id() {
                if self.tray.on_pointer_event(event) {
                    self.tray.needs_redraw = true;
                }
            } else if sid == self.dock.surface_id() {
                if self.dock.on_pointer_event(event) {
                    self.dock.needs_redraw = true;
                }
            } else if sid == self.launcher.surface_id() {
                if self.launcher.on_pointer_event(event) {
                    self.launcher.needs_redraw = true;
                }
            } else if sid == self.center_hero.surface_id()
                && self.center_hero.on_pointer_event(event)
            {
                self.center_hero.needs_redraw = true;
            }
        }
    }
}

impl ShmHandler for ShellApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(ShellApp);
delegate_output!(ShellApp);
delegate_layer!(ShellApp);
delegate_registry!(ShellApp);
delegate_shm!(ShellApp);
delegate_seat!(ShellApp);
delegate_keyboard!(ShellApp);
delegate_pointer!(ShellApp);

impl wayland_client::Dispatch<wayland_client::protocol::wl_region::WlRegion, ()> for ShellApp {
    fn event(
        _state: &mut Self,
        _proxy: &wayland_client::protocol::wl_region::WlRegion,
        _event: wayland_client::protocol::wl_region::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl ProvidesRegistryState for ShellApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

fn parse_theme_mode(val: &serde_json::Value) -> Option<u32> {
    if let Some(s) = val.get("theme").and_then(|v| v.as_str()) {
        match s.to_lowercase().as_str() {
            "dark" => return Some(1),
            "light" => return Some(2),
            "auto" => return Some(0),
            _ => {}
        }
    }
    if let Some(t) = val.get("theme_mode").and_then(|v| v.as_u64()) {
        return Some(t as u32);
    }
    None
}

/// Parse a color from JSON: `[r, g, b]` array or `"#rrggbb"` hex string.
fn parse_color(val: &serde_json::Value) -> Option<[u8; 3]> {
    if let Some(arr) = val.as_array() {
        if arr.len() >= 3 {
            let r = arr[0].as_u64()? as u8;
            let g = arr[1].as_u64()? as u8;
            let b = arr[2].as_u64()? as u8;
            return Some([r, g, b]);
        }
    }
    if let Some(s) = val.as_str() {
        let s = s.trim_start_matches('#');
        if s.len() == 6 {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            return Some([r, g, b]);
        }
    }
    None
}

impl ShellApp {
    fn is_modifier_keysym(keysym: Keysym) -> bool {
        matches!(
            keysym,
            Keysym::Shift_L
                | Keysym::Shift_R
                | Keysym::Control_L
                | Keysym::Control_R
                | Keysym::Alt_L
                | Keysym::Alt_R
                | Keysym::Super_L
                | Keysym::Super_R
                | Keysym::Meta_L
                | Keysym::Meta_R
                | Keysym::Caps_Lock
                | Keysym::Num_Lock
                | Keysym::Scroll_Lock
                | Keysym::ISO_Level3_Shift
        )
    }

    fn should_repeat_key(&self, event: &KeyEvent) -> bool {
        if Self::is_modifier_keysym(event.keysym) {
            return false;
        }
        if matches!(
            event.keysym,
            Keysym::Escape | Keysym::Return | Keysym::ISO_Enter | Keysym::KP_Enter
        ) {
            return false;
        }
        if (self.key_modifiers.ctrl || self.key_modifiers.alt)
            && matches!(
                event.keysym,
                Keysym::d | Keysym::D | Keysym::i | Keysym::I | Keysym::u | Keysym::U
            )
        {
            return false;
        }
        true
    }

    fn trigger_ripple(&mut self, origin: Option<[f32; 2]>) {
        self.ripple.trigger(
            origin,
            self.wallpaper_mgr
                .cached_buffer()
                .map(|cache| cache.as_slice()),
            self.center_hero.wallpaper_crop.as_deref(),
            (self.center_hero.width, self.center_hero.height),
        );
    }

    fn dispatch_key_input(&mut self, event: &KeyEvent) {
        let mods = self.key_modifiers;
        if self.power_menu.on_keyboard_event(event) {
            self.power_menu.draw();
            self.power_menu.needs_redraw = false;
            return;
        }
        if (mods.ctrl && (mods.shift || mods.alt)) && matches!(event.keysym, Keysym::w | Keysym::W)
        {
            self.trigger_ripple(None);
            return;
        }
        if self.launcher.on_keyboard_event(event, mods) {
            if self.launcher.is_open {
                self.launcher.needs_redraw = true;
            }
            return;
        }
        if (self.todo.is_editing || self.todo.is_cal_editing)
            && self.todo.on_keyboard_event(event, mods)
        {
            self.todo.draw();
            self.todo.needs_redraw = false;
            return;
        }
        if event.keysym == Keysym::Escape {
            if self.island.dismiss_with_escape() {
                self.island.draw();
                self.island.needs_redraw = false;
                return;
            }
            if self.settings.dismiss_with_escape() {
                self.settings.draw();
                self.settings.needs_redraw = false;
                return;
            }
            if self.clock.dismiss_with_escape() {
                self.clock.draw();
                self.clock.needs_redraw = false;
                return;
            }
            if self.control_center.dismiss_with_escape() {
                self.control_center.draw();
                self.control_center.needs_redraw = false;
                return;
            }
            if self.dock.dismiss_with_escape() {
                self.dock.draw();
                self.dock.needs_redraw = false;
                return;
            }
        }
        if self.todo.on_keyboard_event(event, mods) {
            self.todo.draw();
            self.todo.needs_redraw = false;
        }
    }

    fn sync_settings_panel(&mut self) {
        self.settings.style_mode = self.island.style_mode;
        self.settings.theme_mode = self.island.theme_mode;
        self.settings.accent_color = self.island.accent_color;
        self.settings.blur_radius = self.island.blur_radius;
        self.settings.power_save = self.island.power_save;
        self.settings.hover_effects = self.island.hover_effects;
        self.settings.app_backdrop_solid = self.island.app_backdrop_solid;
        self.settings.tray_strip = self.tray.enabled;
        self.settings.pure_bw = self.island.pure_bw;
        self.settings.color_theme_idx = if self.wallpaper_accent_mode {
            6
        } else if self.island.pure_bw {
            0
        } else {
            match self.island.accent_color {
                [30, 144, 255] => 1,
                [140, 108, 255] => 2,
                [34, 197, 94] => 3,
                [239, 68, 68] => 4,
                [245, 158, 11] => 5,
                _ => 1,
            }
        };
        self.settings.launcher_details = self.launcher.show_details;
        self.settings.launcher_descriptions = self.launcher.show_descriptions;
        self.settings.snowfall = self.ripple.snowfall_enabled;
        self.settings.island_auto_hide = self.island.auto_hide;
        self.settings.island_hover_expand = self.island.hover_to_expand;
        self.settings.island_topbar = self.island.bar_style == crate::appearance::BarStyle::Topbar;
        self.settings.island_show_clock = self.island.show_clock;
        self.settings.hero_clock_enabled = self.center_hero.enabled;
        self.settings.hero_clock_theme = match self.center_hero.clock_theme {
            center_clock::ClockTheme::Auto => 0,
            center_clock::ClockTheme::White => 1,
            center_clock::ClockTheme::Black => 2,
            center_clock::ClockTheme::LiquidGlass => 3,
        };
        self.settings.dock_icon_style = self.dock.icon_style;
        self.settings.dock_mode = self.dock.dock_mode;
        self.settings.edge_position = self.clock.edge_position;
        self.settings.panel_layout = self.control_center.panel_layout;
        self.settings.sub_glass = self.control_center.sub_glass;
        self.settings.font_scale = glass_core::font::UIFont::global_scale();
        self.settings.overlay_dirty = true;
    }

    fn persist_config_patch<F: FnOnce(&mut serde_json::Value)>(&self, f: F) {
        if let Err(err) = config_store::update_current(|root| {
            let mut val = serde_json::Value::Object(std::mem::take(root));
            f(&mut val);
            match val {
                serde_json::Value::Object(map) => {
                    *root = map;
                    Ok(())
                }
                _ => Err("Settings must remain a JSON object.".into()),
            }
        }) {
            log::warn!("atlantis config save skipped: {err}");
        }
    }

    fn handle_settings_action(&mut self) {
        match self.settings.take_action() {
            SettingsAction::None => {}
            SettingsAction::SetTheme(t) => {
                self.clock.theme_mode = t;
                self.osd.theme_mode = t;
                self.island.theme_mode = t;
                self.todo.theme_mode = t;
                self.control_center.theme_mode = t;
                self.power_menu.theme_mode = t;
                self.settings.theme_mode = t;
                self.dock.theme_mode = t;
                self.launcher.theme_mode = t;
                self.center_hero.theme_mode = t;
                self.persist_config_patch(|v| {
                    v["theme_mode"] = serde_json::json!(t);
                });
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.dock.needs_redraw = true;
                self.island.needs_redraw = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetStyle(sm) => {
                let s = sm as f32;
                self.clock.style_mode = s;
                self.osd.style_mode = s;
                self.island.style_mode = s;
                self.todo.style_mode = s;
                self.control_center.style_mode = s;
                self.power_menu.style_mode = s;
                self.settings.style_mode = s;
                self.tray.style_mode = s;
                self.dock.style_mode = s;
                self.launcher.style_mode = s;
                self.center_hero.style_mode = s;
                self.persist_config_patch(|v| {
                    v["style_mode"] = serde_json::json!(s);
                });
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.dock.needs_redraw = true;
                self.island.needs_redraw = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetBlur(b) => {
                self.clock.blur_radius = b;
                self.island.blur_radius = b;
                self.todo.blur_radius = b;
                self.control_center.blur_radius = b;
                self.dock.blur_radius = b;
                self.center_hero.blur_radius = b;
                self.settings.blur_radius = b;
                self.persist_config_patch(|v| {
                    v["blur_radius"] = serde_json::json!(b);
                    for sec in ["clock", "island", "todo", "dock", "center_hero"] {
                        if let Some(o) = v.get_mut(sec).and_then(|s| s.as_object_mut()) {
                            o.insert("blur_radius".to_string(), serde_json::json!(b));
                        }
                    }
                });
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.dock.needs_redraw = true;
                self.island.needs_redraw = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetColorTheme(idx) => {
                let (name, bw, ac, wall_mode) = match idx {
                    1 => ("ocean", false, [30u8, 144, 255], false),
                    2 => ("purple", false, [140u8, 108, 255], false),
                    3 => ("emerald", false, [34u8, 197, 94], false),
                    4 => ("crimson", false, [239u8, 68, 68], false),
                    5 => ("amber", false, [245u8, 158, 11], false),
                    6 => ("wallpaper", false, self.last_wallpaper_accent, true),
                    _ => ("bw", true, [0u8, 0, 0], false),
                };
                self.wallpaper_accent_mode = wall_mode;
                self.island.pure_bw = bw;
                self.launcher.pure_bw = bw;
                self.clock.pure_bw = bw;
                self.todo.pure_bw = bw;
                self.control_center.pure_bw = bw;
                self.dock.pure_bw = bw;
                self.power_menu.pure_bw = bw;
                self.settings.pure_bw = bw;
                self.center_hero.pure_bw = bw;
                self.osd.pure_bw = bw;
                self.tray.pure_bw = bw;
                self.settings.color_theme_idx = idx;
                self.island.accent_color = ac;
                self.launcher.accent_color = ac;
                self.clock.accent_color = ac;
                self.todo.accent_color = ac;
                self.control_center.accent_color = ac;
                self.dock.accent_color = ac;
                self.power_menu.accent_color = ac;
                self.settings.accent_color = ac;
                self.center_hero.accent_color = ac;
                self.osd.accent_color = ac;
                self.tray.accent_color = ac;
                self.center_hero.needs_redraw = true;
                self.osd.overlay_dirty = true;
                self.tray.overlay_dirty = true;
                self.persist_config_patch(|v| {
                    v["color_theme"] = serde_json::json!(name);
                    v["pure_bw"] = serde_json::json!(bw);
                    v["accent_color"] = serde_json::json!(ac);
                });
                self.clock.overlay_dirty = true;
                self.todo.overlay_dirty = true;
                self.control_center.overlay_dirty = true;
                self.dock.overlay_dirty = true;
                self.island.overlay_dirty = true;
                self.launcher.overlay_dirty = true;
                self.settings.overlay_dirty = true;
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.dock.needs_redraw = true;
                self.island.needs_redraw = true;
                self.launcher.needs_redraw = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleLauncherDetails => {
                let d = !self.launcher.show_details;
                self.launcher.show_details = d;
                self.settings.launcher_details = d;
                self.persist_config_patch(|v| {
                    v["launcher_details"] = serde_json::json!(d);
                });
                self.launcher.static_dirty = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleLauncherDesc => {
                let d = !self.launcher.show_descriptions;
                self.launcher.show_descriptions = d;
                self.settings.launcher_descriptions = d;
                self.persist_config_patch(|v| {
                    v["launcher_descriptions"] = serde_json::json!(d);
                });
                self.launcher.static_dirty = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleSnowfall => {
                let sf = !self.ripple.snowfall_enabled;
                self.ripple.set_snowfall(sf);
                self.settings.snowfall = sf;
                self.persist_config_patch(|v| {
                    v["snowfall"] = serde_json::json!(sf);
                });
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleIslandAutoHide => {
                let ah = !self.island.auto_hide;
                self.island.auto_hide = ah;
                self.settings.island_auto_hide = ah;
                self.persist_config_patch(|v| {
                    if !v.get("island").is_some_and(|x| x.is_object()) {
                        v["island"] = serde_json::json!({});
                    }
                    v["island"]["auto_hide"] = serde_json::json!(ah);
                });
                self.island.needs_redraw = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleIslandHover => {
                let he = !self.island.hover_to_expand;
                self.island.hover_to_expand = he;
                self.settings.island_hover_expand = he;
                self.persist_config_patch(|v| {
                    if !v.get("island").is_some_and(|x| x.is_object()) {
                        v["island"] = serde_json::json!({});
                    }
                    v["island"]["hover_to_expand"] = serde_json::json!(he);
                });
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleIslandTopbar => {
                let next = if self.island.bar_style == crate::appearance::BarStyle::Topbar {
                    crate::appearance::BarStyle::Pill
                } else {
                    crate::appearance::BarStyle::Topbar
                };
                self.island.set_bar_style(next);
                self.settings.island_topbar = next == crate::appearance::BarStyle::Topbar;
                self.persist_config_patch(|v| {
                    if !v.get("island").is_some_and(|x| x.is_object()) {
                        v["island"] = serde_json::json!({});
                    }
                    v["island"]["bar_style"] = serde_json::json!(next.as_str());
                });
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::ToggleIslandClock => {
                let sc = !self.island.show_clock;
                self.island.show_clock = sc;
                self.settings.island_show_clock = sc;
                if self.island.mode == island::IslandMode::CompactPill
                    && self.island.bar_style != crate::appearance::BarStyle::Topbar
                {
                    self.island.target_w = if sc { 286.0 } else { island::COMPACT_PILL_W };
                    self.island.animating = true;
                }
                self.island.overlay_dirty = true;
                self.island.needs_input_region_update = true;
                self.island.needs_redraw = true;
                self.persist_config_patch(|v| {
                    if !v.get("island").is_some_and(|x| x.is_object()) {
                        v["island"] = serde_json::json!({});
                    }
                    v["island"]["show_clock"] = serde_json::json!(sc);
                });
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetClockMode(m) => {
                if m == 4 {
                    self.center_hero.enabled = false;
                    self.settings.hero_clock_enabled = false;
                    self.persist_config_patch(|v| {
                        if !v.get("center_hero").is_some_and(|x| x.is_object()) {
                            v["center_hero"] = serde_json::json!({});
                        }
                        v["center_hero"]["enabled"] = serde_json::json!(false);
                    });
                } else {
                    let (theme, name) = match m {
                        1 => (center_clock::ClockTheme::White, "white"),
                        2 => (center_clock::ClockTheme::Black, "black"),
                        3 => (center_clock::ClockTheme::LiquidGlass, "liquid_glass"),
                        _ => (center_clock::ClockTheme::Auto, "auto"),
                    };
                    self.center_hero.enabled = true;
                    self.center_hero.clock_theme = theme;
                    self.settings.hero_clock_enabled = true;
                    self.settings.hero_clock_theme = m;
                    self.persist_config_patch(|v| {
                        if !v.get("center_hero").is_some_and(|x| x.is_object()) {
                            v["center_hero"] = serde_json::json!({});
                        }
                        v["center_hero"]["enabled"] = serde_json::json!(true);
                        v["center_hero"]["clock_theme"] = serde_json::json!(name);
                    });
                }
                self.center_hero.needs_redraw = true;
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetPanelLayout(pl) => {
                self.clock.panel_layout = pl;
                self.todo.panel_layout = pl;
                self.control_center.panel_layout = pl;
                self.power_menu.panel_layout = pl;
                self.island.panel_layout = pl;
                self.tray.panel_layout = pl;
                self.settings.panel_layout = pl;
                self.persist_config_patch(|v| {
                    v["panel_layout"] = serde_json::json!(pl.as_str());
                });
                self.clock.overlay_dirty = true;
                self.todo.overlay_dirty = true;
                self.control_center.overlay_dirty = true;
                self.power_menu.overlay_dirty = true;
                self.island.overlay_dirty = true;
                self.settings.overlay_dirty = true;
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.power_menu.needs_redraw = true;
                self.island.needs_redraw = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetSubGlass(sg) => {
                self.clock.sub_glass = sg;
                self.todo.sub_glass = sg;
                self.control_center.sub_glass = sg;
                self.power_menu.sub_glass = sg;
                self.island.sub_glass = sg;
                self.settings.sub_glass = sg;
                self.persist_config_patch(|v| {
                    v["sub_glass"] = serde_json::json!(sg.as_str());
                });
                self.clock.overlay_dirty = true;
                self.todo.overlay_dirty = true;
                self.control_center.overlay_dirty = true;
                self.power_menu.overlay_dirty = true;
                self.island.overlay_dirty = true;
                self.settings.overlay_dirty = true;
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.power_menu.needs_redraw = true;
                self.island.needs_redraw = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetDockIcons(st) => {
                self.dock.set_icon_style(st);
                self.settings.dock_icon_style = st;
                self.dock.needs_redraw = true;
                self.settings.overlay_dirty = true;
            }
            SettingsAction::SetDockMode(m) => {
                self.dock.dock_mode = m;
                self.dock.save_config();
                self.dock.overlay_dirty = true;
                self.dock.needs_redraw = true;
                self.settings.dock_mode = m;
                self.settings.overlay_dirty = true;
            }
            SettingsAction::SetEdgePosition(pos) => {
                self.clock.set_edge_position(pos);
                self.todo.set_edge_position(pos);
                self.settings.edge_position = pos;
                self.persist_config_patch(|v| {
                    for sec in ["clock", "todo"] {
                        if let Some(o) = v.get_mut(sec).and_then(|s| s.as_object_mut()) {
                            o.insert("edge_position".to_string(), serde_json::json!(pos.as_str()));
                        }
                    }
                });
                self.settings.overlay_dirty = true;
            }
            SettingsAction::ToggleEco => {
                let ps = !self.island.power_save;
                self.island.power_save = ps;
                self.clock.power_save = ps;
                self.osd.power_save = ps;
                self.settings.power_save = ps;
                self.persist_config_patch(|v| {
                    v["power_save"] = serde_json::json!(ps);
                });
                self.island.overlay_dirty = true;
                self.island.needs_redraw = true;
                self.settings.overlay_dirty = true;
            }
            SettingsAction::ToggleHover => {
                let he = !self.island.hover_effects;
                self.island.hover_effects = he;
                self.clock.hover_effects = he;
                self.todo.hover_effects = he;
                self.control_center.hover_effects = he;
                self.power_menu.hover_effects = he;
                self.settings.hover_effects = he;
                self.dock.hover_effects = he;
                self.launcher.hover_effects = he;
                self.persist_config_patch(|v| {
                    v["hover_effects"] = serde_json::json!(he);
                });
                self.settings.overlay_dirty = true;
            }
            SettingsAction::ToggleAppBackdrop => {
                let ab = !self.island.app_backdrop_solid;
                self.island.app_backdrop_solid = ab;
                self.clock.app_backdrop_solid = ab;
                self.todo.app_backdrop_solid = ab;
                self.control_center.app_backdrop_solid = ab;
                self.dock.app_backdrop_solid = ab;
                self.launcher.app_backdrop_solid = ab;
                self.settings.app_backdrop_solid = ab;
                self.persist_config_patch(|v| {
                    v["app_backdrop_solid"] = serde_json::json!(ab);
                });
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.dock.needs_redraw = true;
                self.island.needs_redraw = true;
                self.settings.overlay_dirty = true;
            }
            SettingsAction::ToggleTrayStrip => {
                let next = !self.tray.enabled;
                self.tray.enabled = next;
                self.settings.tray_strip = next;
                self.persist_config_patch(|v| {
                    v["tray_strip"] = serde_json::json!(next);
                });
                self.tray.overlay_dirty = true;
                self.tray.needs_input_region_update = true;
                self.tray.needs_redraw = true;
                self.tray.poll_items();
                self.settings.overlay_dirty = true;
                self.settings.needs_redraw = true;
            }
            SettingsAction::SetFontScale(fs) => {
                glass_core::font::UIFont::set_global_scale(fs);
                self.settings.font_scale = fs;
                self.persist_config_patch(|v| {
                    v["font_scale"] = serde_json::json!(fs);
                });
                self.clock.overlay_dirty = true;
                self.todo.overlay_dirty = true;
                self.control_center.overlay_dirty = true;
                self.island.overlay_dirty = true;
                self.launcher.overlay_dirty = true;
                self.settings.overlay_dirty = true;
                self.clock.needs_redraw = true;
                self.todo.needs_redraw = true;
                self.control_center.needs_redraw = true;
                self.island.needs_redraw = true;
            }
            SettingsAction::OpenWallpaper => self.launcher.open_with_query(">wall "),
            SettingsAction::OpenWindows => self.launcher.open_with_query(">win "),
            SettingsAction::OpenKeys => self.launcher.open_with_query(">keys "),
            SettingsAction::ReloadConfig => {
                let home = std::env::var("HOME").unwrap_or_default();
                let conf_path = format!("{}/.config/atlantis/config.json", home);
                self.reload_config(&conf_path);
                self.sync_settings_panel();
            }
            SettingsAction::OpenSession => self.power_menu.open(),
            SettingsAction::ApplyPack(idx) => {
                if let Some((pack, dir)) = self.settings.cached_packs.get(idx).cloned() {
                    let wp_opt = pack
                        .wallpaper
                        .as_deref()
                        .and_then(|rel| packs::validate_relative_asset(rel).ok())
                        .map(|r| dir.join(r))
                        .filter(|p| p.exists());
                    let settings_map = pack.settings.clone();
                    self.persist_config_patch(|v| {
                        if let Some(obj) = v.as_object_mut() {
                            packs::merge_settings_into(obj, &settings_map);
                        }
                    });
                    if let Some(wp) = wp_opt {
                        let wp_str = wp.to_string_lossy().to_string();
                        let _ = std::process::Command::new("awww")
                            .args(["img", &wp_str, "--transition-type", "grow"])
                            .status()
                            .or_else(|_| {
                                std::process::Command::new("swww")
                                    .args(["img", &wp_str])
                                    .status()
                            });
                    }
                    let home = std::env::var("HOME").unwrap_or_default();
                    let conf_path = format!("{home}/.config/atlantis/config.json");
                    self.reload_config(&conf_path);
                    self.sync_settings_panel();
                    self.settings.overlay_dirty = true;
                    self.settings.needs_redraw = true;
                }
            }
        }
    }

    pub fn reload_config(&mut self, conf_path: &str) {
        if let Ok(content) = std::fs::read_to_string(conf_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                // "compositor": see-through panels for compositor blur (live 60fps windows);
                // "wallpaper" (default): cached wallpaper refraction (zero capture);
                // "live": opt-in 1-shot wlr-screencopy snapshot when menus open.
                let backdrop_mode = val
                    .get("backdrop")
                    .and_then(|v| v.as_str())
                    .unwrap_or("wallpaper");
                glass_core::renderer::set_compositor_backdrop(backdrop_mode == "compositor");
                self.live_backdrop.set_enabled(backdrop_mode == "live");
                if let Some(t) = parse_theme_mode(&val) {
                    self.clock.theme_mode = t;
                    self.osd.theme_mode = t;
                    self.island.theme_mode = t;
                    self.todo.theme_mode = t;
                    self.control_center.theme_mode = t;
                    self.power_menu.theme_mode = t;
                    self.dock.theme_mode = t;
                    self.center_hero.theme_mode = t;
                    self.launcher.theme_mode = t;
                }
                if let Some(s) = val
                    .get("style_mode")
                    .or_else(|| val.get("style"))
                    .and_then(|v| v.as_f64())
                {
                    self.clock.style_mode = s as f32;
                    self.osd.style_mode = s as f32;
                    self.island.style_mode = s as f32;
                    self.todo.style_mode = s as f32;
                    self.control_center.style_mode = s as f32;
                    self.power_menu.style_mode = s as f32;
                    self.dock.style_mode = s as f32;
                    self.center_hero.style_mode = s as f32;
                    self.launcher.style_mode = s as f32;
                }
                if let Some(fs) = val.get("font_scale").and_then(|v| v.as_f64()) {
                    glass_core::font::UIFont::set_global_scale(fs as f32);
                }
                if let Some(ps) = val.get("power_save").and_then(|v| v.as_bool()) {
                    self.island.power_save = ps;
                    self.ripple.power_save = ps;
                    if let Some(r) = &mut self.island.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.clock.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.todo.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.control_center.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.power_menu.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.osd.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.dock.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.launcher.renderer {
                        r.set_power_save(ps);
                    }
                    if let Some(r) = &mut self.center_hero.renderer {
                        r.set_power_save(ps);
                    }
                }
                if let Some(link) = val.get("link_system_power_save").and_then(|v| v.as_bool()) {
                    self.clock.link_system_power_save = link;
                }
                if let Some(ab) = val.get("app_backdrop_solid").and_then(|v| v.as_bool()) {
                    self.clock.app_backdrop_solid = ab;
                    self.island.app_backdrop_solid = ab;
                    self.todo.app_backdrop_solid = ab;
                    self.control_center.app_backdrop_solid = ab;
                    self.dock.app_backdrop_solid = ab;
                    self.launcher.app_backdrop_solid = ab;
                }
                let he = val
                    .get("hover_effects")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                self.island.hover_effects = he;
                self.clock.hover_effects = he;
                self.todo.hover_effects = he;
                self.control_center.hover_effects = he;
                self.power_menu.hover_effects = he;
                self.dock.hover_effects = he;
                self.launcher.hover_effects = he;
                let ld = val
                    .get("launcher_details")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                self.launcher.set_details(ld, false);
                let ldesc = val
                    .get("launcher_descriptions")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.launcher.set_descriptions(ldesc, false);
                self.clock.overlay_dirty = true;
                self.osd.overlay_dirty = true;
                self.todo.overlay_dirty = true;
                self.control_center.overlay_dirty = true;
                self.power_menu.overlay_dirty = true;
                self.launcher.overlay_dirty = true;
                // color_theme: "bw" (default pure #000/#fff), "wallpaper"/"auto", "slate"/"glass", or named accent ("ocean", "purple", "emerald", "crimson", "amber")
                let mut color_theme_applied = false;
                if let Some(ct) = val.get("color_theme").and_then(|v| v.as_str()) {
                    color_theme_applied = true;
                    let (bw, ac, wall_mode) = match ct.to_lowercase().as_str() {
                        "bw" | "black_white" | "monochrome" | "default" => (true, [0, 0, 0], false),
                        "slate" | "glass" => (false, [18, 108, 224], false),
                        "ocean" | "blue" => (false, [30, 144, 255], false),
                        "purple" | "violet" => (false, [140, 108, 255], false),
                        "emerald" | "green" => (false, [34, 197, 94], false),
                        "crimson" | "red" => (false, [239, 68, 68], false),
                        "amber" | "gold" => (false, [245, 158, 11], false),
                        "wallpaper" | "auto" | "dynamic" => {
                            (false, self.last_wallpaper_accent, true)
                        }
                        _ => (true, [0, 0, 0], false),
                    };
                    self.wallpaper_accent_mode = wall_mode;
                    self.clock.pure_bw = bw;
                    self.island.pure_bw = bw;
                    self.todo.pure_bw = bw;
                    self.control_center.pure_bw = bw;
                    self.power_menu.pure_bw = bw;
                    self.dock.pure_bw = bw;
                    self.launcher.pure_bw = bw;
                    self.center_hero.pure_bw = bw;
                    self.osd.pure_bw = bw;
                    self.tray.pure_bw = bw;
                    self.clock.accent_color = ac;
                    self.island.accent_color = ac;
                    self.todo.accent_color = ac;
                    self.control_center.accent_color = ac;
                    self.power_menu.accent_color = ac;
                    self.dock.accent_color = ac;
                    self.launcher.accent_color = ac;
                    self.center_hero.accent_color = ac;
                    self.osd.accent_color = ac;
                    self.tray.accent_color = ac;
                    self.center_hero.needs_redraw = true;
                    self.osd.overlay_dirty = true;
                    self.tray.overlay_dirty = true;
                }
                // accent_color: only overrides when no named color_theme is present
                if !color_theme_applied {
                    self.wallpaper_accent_mode = false;
                    if let Some(ac_val) = val.get("accent_color") {
                        let ac = parse_color(ac_val).unwrap_or([18, 108, 224]);
                        self.clock.accent_color = ac;
                        self.island.accent_color = ac;
                        self.todo.accent_color = ac;
                        self.control_center.accent_color = ac;
                        self.power_menu.accent_color = ac;
                        self.dock.accent_color = ac;
                        self.launcher.accent_color = ac;
                    }
                }
                // pure_bw: exact #000/#fff for primary text ink
                if let Some(bw) = val.get("pure_bw").and_then(|v| v.as_bool()) {
                    self.clock.pure_bw = bw;
                    self.island.pure_bw = bw;
                    self.todo.pure_bw = bw;
                    self.control_center.pure_bw = bw;
                    self.power_menu.pure_bw = bw;
                    self.dock.pure_bw = bw;
                    self.launcher.pure_bw = bw;
                }
                if let Some(pl_s) = val.get("panel_layout").and_then(|v| v.as_str()) {
                    let pl = crate::appearance::PanelLayout::from_str(pl_s);
                    self.clock.panel_layout = pl;
                    self.todo.panel_layout = pl;
                    self.control_center.panel_layout = pl;
                    self.power_menu.panel_layout = pl;
                    self.island.panel_layout = pl;
                    self.tray.panel_layout = pl;
                    self.settings.panel_layout = pl;
                }
                if let Some(ts) = val.get("tray_strip").and_then(|v| v.as_bool()) {
                    if self.tray.enabled != ts {
                        self.tray.enabled = ts;
                        self.tray.overlay_dirty = true;
                        self.tray.needs_input_region_update = true;
                        self.tray.needs_redraw = true;
                    }
                }
                if let Some(sf) = val.get("snowfall").and_then(|v| v.as_bool()) {
                    self.ripple.set_snowfall(sf);
                }
                if let Some(sg_s) = val.get("sub_glass").and_then(|v| v.as_str()) {
                    let sg = crate::appearance::SubGlassMode::from_str(sg_s);
                    self.clock.sub_glass = sg;
                    self.todo.sub_glass = sg;
                    self.control_center.sub_glass = sg;
                    self.power_menu.sub_glass = sg;
                    self.island.sub_glass = sg;
                    self.settings.sub_glass = sg;
                }
                if let Some(rp_s) = val.get("radius_preset").and_then(|v| v.as_str()) {
                    let rp = crate::appearance::RadiusPreset::from_str(rp_s);
                    self.control_center.radius_preset = rp;
                    self.island.radius_preset = rp;
                    self.center_hero.radius_preset = rp;
                    self.control_center.overlay_dirty = true;
                    self.island.overlay_dirty = true;
                    self.center_hero.needs_redraw = true;
                }
                let r_px = val
                    .get("radius_px")
                    .and_then(|v| v.as_f64())
                    .map(|v| (v as f32).clamp(0.0, 36.0));
                self.control_center.radius_px = r_px;
                self.island.radius_px = r_px;
                self.center_hero.radius_px = r_px;
                if let Some(wp) = val.get("wallpaper") {
                    if let Some(me) = wp.get("music_enabled").and_then(|v| v.as_bool()) {
                        self.island.wp_music_enabled = me;
                    }
                    if let Some(mp) = wp.get("music_path").and_then(|v| v.as_str()) {
                        self.island.wp_music_path = mp.to_string();
                    }
                    if let Some(v) = wp.get("volume").and_then(|v| v.as_u64()) {
                        self.island.wp_volume = (v as u32).min(100);
                    }
                }
                if let Some(b) = val
                    .get("blur_radius")
                    .or_else(|| val.get("blur"))
                    .and_then(|v| v.as_f64())
                {
                    self.clock.blur_radius = b as f32;
                    self.osd.blur_radius = b as f32;
                    self.island.blur_radius = b as f32;
                    self.todo.blur_radius = b as f32;
                    self.control_center.blur_radius = b as f32;
                    self.power_menu.blur_radius = b as f32;
                    self.dock.blur_radius = b as f32;
                    self.center_hero.blur_radius = b as f32;
                }

                if let Some(clk) = val.get("clock") {
                    if let Some(e) = clk.get("enabled").and_then(|v| v.as_bool()) {
                        self.clock.enabled = e;
                    }
                    if let Some(s) = clk.get("style_mode").and_then(|v| v.as_f64()) {
                        self.clock.style_mode = s as f32;
                    }
                    if let Some(t) = parse_theme_mode(clk) {
                        self.clock.theme_mode = t;
                    }
                    if let Some(b) = clk
                        .get("blur_radius")
                        .or_else(|| clk.get("blur"))
                        .and_then(|v| v.as_f64())
                    {
                        self.clock.blur_radius = b as f32;
                    }
                    if let Some(spd) = clk
                        .get("animation_speed")
                        .or_else(|| clk.get("speed"))
                        .and_then(|v| v.as_f64())
                    {
                        self.clock.anim_speed = spd as f32;
                    }
                    if let Some(dock) = clk
                        .get("edge_dock")
                        .or_else(|| clk.get("dock_to_edge"))
                        .and_then(|v| v.as_bool())
                    {
                        self.clock.is_docked = dock;
                    }
                    if let Some(edge) = clk
                        .get("edge_style")
                        .or_else(|| clk.get("mode"))
                        .and_then(|v| v.as_str())
                    {
                        self.clock.dock_mode = crate::island::IslandDockMode::from_str(edge);
                    }
                    if let Some(hov) = clk.get("hover_to_expand").and_then(|v| v.as_bool()) {
                        self.clock.hover_to_expand = hov;
                    }
                    if let Some(pos) = clk
                        .get("edge_position")
                        .or_else(|| clk.get("position"))
                        .and_then(|v| v.as_str())
                    {
                        self.clock
                            .set_edge_position(crate::clock::EdgePosition::from_str(pos));
                    }
                    self.clock.hub_boxes = clk
                        .get("boxes")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| crate::appearance::HubBox::parse_list(arr))
                        .unwrap_or_else(crate::appearance::HubBox::default_all);
                    self.clock.plugins.reload();
                    self.clock.overlay_dirty = true;
                }

                if let Some(c) = val.get("center_hero").or_else(|| val.get("center_clock")) {
                    if let Some(e) = c.get("enabled").and_then(|v| v.as_bool()) {
                        self.center_hero.enabled = e;
                    }
                    if let Some(g) = c
                        .get("show_glass_card")
                        .or_else(|| c.get("glass_card"))
                        .and_then(|v| v.as_bool())
                    {
                        self.center_hero.show_glass_card = g;
                    }
                    if let Some(s) = c.get("style_mode").and_then(|v| v.as_f64()) {
                        self.center_hero.style_mode = s as f32;
                    }
                    if let Some(b) = c.get("blur_radius").and_then(|v| v.as_f64()) {
                        self.center_hero.blur_radius = b as f32;
                    }
                    if let Some(ly) = c.get("layout").and_then(|v| v.as_str()) {
                        self.center_hero.clock_layout =
                            crate::appearance::ClockLayout::from_str(ly);
                        self.center_hero.needs_redraw = true;
                    }
                }

                if let Some(td) = val.get("todo") {
                    if let Some(e) = td.get("enabled").and_then(|v| v.as_bool()) {
                        self.todo.enabled = e;
                        self.todo.needs_input_region_update = true;
                    }
                    if let Some(s) = td.get("style_mode").and_then(|v| v.as_f64()) {
                        self.todo.style_mode = s as f32;
                    }
                    if let Some(t) = parse_theme_mode(td) {
                        self.todo.theme_mode = t;
                    }
                    if let Some(b) = td
                        .get("blur_radius")
                        .or_else(|| td.get("blur"))
                        .and_then(|v| v.as_f64())
                    {
                        self.todo.blur_radius = b as f32;
                    }
                    if let Some(spd) = td
                        .get("animation_speed")
                        .or_else(|| td.get("speed"))
                        .and_then(|v| v.as_f64())
                    {
                        self.todo.anim_speed = spd as f32;
                    }
                    if let Some(dock) = td
                        .get("edge_dock")
                        .or_else(|| td.get("dock_to_edge"))
                        .and_then(|v| v.as_bool())
                    {
                        self.todo.is_docked = dock;
                    }
                    if let Some(edge) = td
                        .get("edge_style")
                        .or_else(|| td.get("mode"))
                        .and_then(|v| v.as_str())
                    {
                        self.todo.dock_mode = crate::island::IslandDockMode::from_str(edge);
                    }
                    if let Some(hov) = td.get("hover_to_expand").and_then(|v| v.as_bool()) {
                        self.todo.hover_to_expand = hov;
                    }
                    if let Some(pos) = td
                        .get("edge_position")
                        .or_else(|| td.get("position"))
                        .and_then(|v| v.as_str())
                    {
                        self.todo
                            .set_edge_position(crate::clock::EdgePosition::from_str(pos));
                    }
                }

                if let Some(isl) = val.get("island") {
                    if let Some(s) = isl.get("style_mode").and_then(|v| v.as_f64()) {
                        self.island.style_mode = s as f32;
                    }
                    if let Some(t) = parse_theme_mode(isl) {
                        self.island.theme_mode = t;
                    }
                    if let Some(b) = isl
                        .get("blur_radius")
                        .or_else(|| isl.get("blur"))
                        .and_then(|v| v.as_f64())
                    {
                        self.island.blur_radius = b as f32;
                    }
                    if let Some(h) = isl.get("hover_to_expand").and_then(|v| v.as_bool()) {
                        self.island.hover_to_expand = h;
                    }
                    if let Some(bs) = isl.get("bar_style").and_then(|v| v.as_str()) {
                        self.island
                            .set_bar_style(crate::appearance::BarStyle::from_str(bs));
                    }
                    if let Some(sc) = isl.get("show_clock").and_then(|v| v.as_bool()) {
                        self.island.show_clock = sc;
                        if self.island.mode == island::IslandMode::CompactPill {
                            self.island.target_w = if sc { 286.0 } else { island::COMPACT_PILL_W };
                        }
                        self.island.overlay_dirty = true;
                        self.island.needs_input_region_update = true;
                        self.island.needs_redraw = true;
                    }
                }

                if let Some(dk) = val.get("dock") {
                    if let Some(e) = dk.get("enabled").and_then(|v| v.as_bool()) {
                        self.dock.enabled = e;
                        self.dock.needs_input_region_update = true;
                        self.dock.needs_redraw = true;
                    }
                }

                if let Some(cc) = val.get("control_center") {
                    if let Some(e) = cc.get("enabled").and_then(|v| v.as_bool()) {
                        self.control_center.enabled = e;
                        self.control_center.needs_input_region_update = true;
                        self.control_center.needs_redraw = true;
                    }
                    if let Some(ly) = cc.get("layout").and_then(|v| v.as_str()) {
                        self.control_center.controls.layout =
                            crate::appearance::CcLayout::from_str(ly);
                        self.control_center.overlay_dirty = true;
                        self.control_center.needs_redraw = true;
                    }
                    self.control_center.controls.row_order = cc
                        .get("rows")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| crate::appearance::CcSection::parse_list(arr));
                    self.control_center.overlay_dirty = true;
                    self.control_center.needs_redraw = true;
                }

                self.clock.draw();
                self.clock.needs_redraw = false;
                self.island.draw();
                self.island.needs_redraw = false;
                self.todo.draw();
                self.todo.needs_redraw = false;
                self.control_center.draw();
                self.control_center.needs_redraw = false;
                self.power_menu.draw();
                self.power_menu.needs_redraw = false;
                self.dock.draw();
                self.dock.needs_redraw = false;
                self.center_hero.draw();
                self.center_hero.needs_redraw = false;
            }
        }
    }
}

fn is_hyprland_layout_event(line: &str) -> bool {
    let event = line
        .split_once(">>")
        .map(|(ev, _)| ev)
        .unwrap_or(line)
        .trim();
    matches!(
        event,
        "openwindow"
            | "closewindow"
            | "workspace"
            | "workspacev2"
            | "focusedmon"
            | "focusedmonv2"
            | "activewindow"
            | "activewindowv2"
            | "movewindow"
            | "movewindowv2"
            | "fullscreen"
            | "changefloatingmode"
            | "pin"
    )
}

fn connect_hyprland_socket2() -> Option<std::os::unix::net::UnixStream> {
    let his = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if his.is_empty() {
        return None;
    }
    let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
        let uid = unsafe { libc::getuid() };
        format!("/run/user/{}", uid)
    });
    let candidates = [
        format!("{}/hypr/{}/.socket2.sock", xdg, his),
        format!("/tmp/hypr/{}/.socket2.sock", his),
    ];
    for sock_path in candidates {
        if let Ok(stream) = std::os::unix::net::UnixStream::connect(&sock_path) {
            if stream.set_nonblocking(true).is_ok() {
                log::info!("Connected to Hyprland socket2: {}", sock_path);
                return Some(stream);
            }
        }
    }
    None
}

fn drain_wakeup_pipe(fd: i32) {
    let mut buf = [0u8; 256];
    loop {
        let res = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if res <= 0 {
            if res < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
    }
}

fn drain_config_inotify(fd: i32) -> bool {
    let mut reload_relevant = false;
    let mut buf = [0u8; 4096];
    let header_size = std::mem::size_of::<libc::inotify_event>();
    loop {
        let res = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if res > 0 {
            let n = res as usize;
            let mut offset = 0usize;
            while offset + header_size <= n {
                let name_len =
                    u32::from_ne_bytes(buf[offset + 12..offset + 16].try_into().unwrap()) as usize;
                let event_end = (offset + header_size + name_len).min(n);
                let name_bytes = buf[offset + header_size..event_end]
                    .split(|&b| b == 0)
                    .next()
                    .unwrap_or(&[]);
                let name = std::str::from_utf8(name_bytes).unwrap_or("");
                if name.is_empty() || name == "config.json" {
                    reload_relevant = true;
                }
                offset += header_size + name_len;
            }
        } else {
            if res < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
    }
    reload_relevant
}

fn atlantis_config_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let primary = std::path::PathBuf::from(&home).join(".config/atlantis/config.json");
    if primary.exists() {
        return primary;
    }
    let legacy = std::path::PathBuf::from(&home).join(".config/liquid-glass/config.json");
    if legacy.exists() {
        return legacy;
    }
    primary
}

fn send_fifo_cmd(cmd: &str) -> bool {
    use std::io::Write;
    let path = crate::ipc::fifo_path();
    if !std::path::Path::new(&path).exists() {
        return false;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
        return writeln!(f, "{}", cmd).is_ok();
    }
    false
}

fn update_config_json(mutator: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) {
    let path = atlantis_config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut root = std::fs::read_to_string(&path)
        .ok()
        .and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = root.as_object_mut() {
        mutator(obj);
        if let Ok(formatted) = serde_json::to_string_pretty(&root) {
            let _ = std::fs::write(&path, formatted);
        }
    }
}

fn print_cli_help() {
    println!(
        "atlantis {} — Liquid Glass Desktop Shell\n\n\
         Most users never need the CLI:\n  \
           Open Settings visually via the gear icon in Control Center,\n  \
           the Settings button in the Left Hub, or: atlantis settings\n\n\
         QUICK OPEN (optional keybind/script shortcuts):\n  \
           settings | launcher | controls | clock | todo | dock | session\n  \
           keys | windows | notifs | tray | clipboard | lock | overview\n\n\
         APPEARANCE (all configurable visually in Settings Studio):\n  \
           theme <auto|dark|light>        style <liquid|frost|obsidian>\n  \
           layout <unified|fragmented>    sub-glass <flat|glass>\n  \
           dock-icons <color|glass|app>   edges <middle|bottom>\n  \
           tray-strip <on|off|toggle>     eco <on|off|toggle>\n\n\
         SYSTEM:\n  \
           status | reload | restart | update | wallpaper <path> | --version",
        env!("CARGO_PKG_VERSION")
    );
}

fn handle_cli_if_present() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return None;
    }
    let cmd = args[0].as_str();
    let arg = args.get(1).map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "-v" | "-V" | "--version" | "version" => {
            println!("atlantis {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        "-h" | "--help" | "help" => {
            print_cli_help();
            Some(0)
        }
        "status" => {
            let active = std::process::Command::new("systemctl")
                .args(["--user", "is-active", "atlantis.service"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_else(|_| "unknown".into());
            let cfg_path = atlantis_config_path();
            let cfg: serde_json::Value = std::fs::read_to_string(&cfg_path)
                .ok()
                .and_then(|c| serde_json::from_str(&c).ok())
                .unwrap_or_else(|| serde_json::json!({}));
            let eco = cfg
                .get("power_save")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let hover_fx = cfg
                .get("hover_effects")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let pure_bw = cfg.get("pure_bw").and_then(|v| v.as_bool()).unwrap_or(true);
            let theme = cfg.get("theme_mode").and_then(|v| v.as_u64()).unwrap_or(0);
            let style = cfg
                .get("style_mode")
                .and_then(|v| v.as_f64())
                .unwrap_or(2.0);
            println!(
                "atlantis {} | service: {} | power_save: {} | hover_effects: {} | pure_bw: {} | theme_mode: {} | style_mode: {}\nconfig: {}",
                env!("CARGO_PKG_VERSION"),
                active,
                eco,
                hover_fx,
                pure_bw,
                theme,
                style,
                cfg_path.display()
            );
            Some(0)
        }
        "hover" | "hover_effects" | "hover-effects" | "water" => {
            let next = match arg {
                "on" | "true" | "1" | "enable" => Some(true),
                "off" | "false" | "0" | "disable" => Some(false),
                "toggle" | "" => None,
                _ => {
                    eprintln!("Usage: atlantis hover <on|off|toggle>");
                    return Some(2);
                }
            };
            let mut resulting = true;
            update_config_json(|obj| {
                let cur = obj
                    .get("hover_effects")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                resulting = next.unwrap_or(!cur);
                obj.insert("hover_effects".into(), serde_json::json!(resulting));
            });
            let fifo_msg = if resulting { "hover on" } else { "hover off" };
            let live = send_fifo_cmd(fifo_msg);
            println!(
                "hover_effects: {} ({})",
                if resulting {
                    "ON (Water FX)"
                } else {
                    "OFF (Still)"
                },
                if live {
                    "applied live"
                } else {
                    "saved to config"
                }
            );
            Some(0)
        }
        "ripple" | "splash" | "wave" => {
            let fifo_cmd = if args.len() >= 3 {
                format!("ripple {} {}", args[1], args[2])
            } else {
                "ripple".to_string()
            };
            if send_fifo_cmd(&fifo_cmd) {
                println!("triggered underwater ripple");
                Some(0)
            } else {
                eprintln!("atlantis is not running");
                Some(1)
            }
        }
        "launcher-descriptions" | "launcher_descriptions" | "descriptions" | "desc" => {
            let next = match arg {
                "on" | "true" | "1" | "enable" => Some(true),
                "off" | "false" | "0" | "disable" => Some(false),
                "toggle" | "" => None,
                _ => {
                    eprintln!("Usage: atlantis launcher-descriptions <on|off|toggle>");
                    return Some(2);
                }
            };
            let mut resulting = false;
            update_config_json(|obj| {
                let cur = obj
                    .get("launcher_descriptions")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                resulting = next.unwrap_or(!cur);
                obj.insert("launcher_descriptions".into(), serde_json::json!(resulting));
            });
            let _ = send_fifo_cmd("reload");
            println!(
                "launcher_descriptions: {} (saved & reloaded)",
                if resulting { "ON" } else { "OFF" }
            );
            Some(0)
        }
        "launcher-details" | "launcher_details" | "details" => {
            let next = match arg {
                "on" | "true" | "1" | "enable" => Some(true),
                "off" | "false" | "0" | "disable" => Some(false),
                "toggle" | "" => None,
                _ => {
                    eprintln!("Usage: atlantis launcher-details <on|off|toggle>");
                    return Some(2);
                }
            };
            let mut resulting = false;
            update_config_json(|obj| {
                let cur = obj
                    .get("launcher_details")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                resulting = next.unwrap_or(!cur);
                obj.insert("launcher_details".into(), serde_json::json!(resulting));
            });
            let _ = send_fifo_cmd("reload");
            println!(
                "launcher_details: {} (saved & reloaded)",
                if resulting { "ON" } else { "OFF" }
            );
            Some(0)
        }
        "eco" | "power-mode" | "power_mode" | "power_save" => {
            let next = match arg {
                "on" | "true" | "1" | "enable" => Some(true),
                "off" | "false" | "0" | "disable" => Some(false),
                "toggle" | "" => None,
                _ => {
                    eprintln!("Usage: atlantis {} <on|off|toggle>", cmd);
                    return Some(2);
                }
            };
            let mut resulting = false;
            update_config_json(|obj| {
                let cur = obj
                    .get("power_save")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                resulting = next.unwrap_or(!cur);
                obj.insert("power_save".into(), serde_json::json!(resulting));
            });
            let fifo_msg = if resulting { "eco on" } else { "eco off" };
            let live = send_fifo_cmd(fifo_msg);
            println!(
                "power_save: {} ({})",
                if resulting { "ON (Eco)" } else { "OFF (Full)" },
                if live {
                    "applied live"
                } else {
                    "saved to config"
                }
            );
            Some(0)
        }
        "color" => {
            if arg.is_empty() {
                eprintln!(
                    "Usage: atlantis color <bw|slate|ocean|purple|emerald|crimson|amber|#rrggbb>"
                );
                return Some(2);
            }
            update_config_json(|obj| {
                if arg.starts_with('#') {
                    obj.insert("pure_bw".into(), serde_json::json!(false));
                    obj.insert("accent_color".into(), serde_json::json!(arg));
                } else {
                    obj.insert("color_theme".into(), serde_json::json!(arg));
                }
            });
            let _ = send_fifo_cmd("reload");
            println!("color updated to '{}'", arg);
            Some(0)
        }
        "overview" => {
            if send_fifo_cmd("system") {
                println!("opened overview");
                Some(0)
            } else {
                eprintln!("atlantis is not running");
                Some(1)
            }
        }
        "workspace" | "ws" => match arg.parse::<usize>() {
            Ok(ws @ 1..=5) => Some(workspace_control::run_cli(ws)),
            _ => {
                eprintln!("Usage: atlantis workspace <1..5>");
                Some(2)
            }
        },
        "wallpaper" | "wp" => {
            let sub = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let sub2 = args.get(2).map(|s| s.as_str()).unwrap_or("");
            if sub.is_empty() {
                eprintln!("Usage: atlantis wallpaper <path> | music <path|on|off|toggle> | volume <0..100>");
                return Some(2);
            }
            if sub == "volume" || sub == "vol" {
                let Ok(vol) = sub2.parse::<u32>() else {
                    eprintln!("Usage: atlantis wallpaper volume <0..100>");
                    return Some(2);
                };
                let vol = vol.min(100);
                update_config_json(|obj| {
                    let mut wp = obj
                        .get("wallpaper")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    wp["volume"] = serde_json::json!(vol);
                    obj.insert("wallpaper".into(), wp);
                });
                let _ = send_fifo_cmd("reload");
                let sock_cmd = format!(
                    "printf '{{\"command\":[\"set_property\",\"volume\",{}]}}\\n' | socat - /tmp/atlantis_wp_music.sock 2>/dev/null || true",
                    vol
                );
                let _ = std::process::Command::new("bash")
                    .args(["-c", &sock_cmd])
                    .status();
                println!("wallpaper volume: {}% (saved)", vol);
                return Some(0);
            }
            if sub == "music" {
                let mut enabled = false;
                let mut mpath = String::new();
                let mut vol = 35u32;
                update_config_json(|obj| {
                    let mut wp = obj
                        .get("wallpaper")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    vol = wp.get("volume").and_then(|v| v.as_u64()).unwrap_or(35) as u32;
                    mpath = wp
                        .get("music_path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    match sub2 {
                        "on" => {
                            enabled = true;
                            wp["music_enabled"] = serde_json::json!(true);
                        }
                        "off" => {
                            enabled = false;
                            wp["music_enabled"] = serde_json::json!(false);
                        }
                        "toggle" | "" => {
                            let cur = wp
                                .get("music_enabled")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            enabled = !cur;
                            wp["music_enabled"] = serde_json::json!(enabled);
                        }
                        path => {
                            let abs = std::fs::canonicalize(path)
                                .map(|p| p.to_string_lossy().to_string())
                                .unwrap_or_else(|_| path.to_string());
                            mpath = abs.clone();
                            enabled = true;
                            wp["music_path"] = serde_json::json!(abs);
                            wp["music_enabled"] = serde_json::json!(true);
                        }
                    }
                    obj.insert("wallpaper".into(), wp);
                });
                let _ = std::process::Command::new("pkill")
                    .args(["-f", "/tmp/atlantis_wp_music.sock"])
                    .status();
                if enabled {
                    if mpath.is_empty() {
                        eprintln!(
                            "No music_path set. Run: atlantis wallpaper music /path/to/audio.mp3"
                        );
                        return Some(1);
                    }
                    let vol_arg = format!("--volume={}", vol.min(100));
                    let _ = std::process::Command::new("mpv")
                        .args([
                            "--no-video",
                            "--loop-playlist=inf",
                            "--really-quiet",
                            "--input-ipc-server=/tmp/atlantis_wp_music.sock",
                            &vol_arg,
                            &mpath,
                        ])
                        .spawn();
                }
                let _ = send_fifo_cmd("reload");
                println!(
                    "wallpaper music: {} (vol {}%)",
                    if enabled { "ON" } else { "OFF" },
                    vol
                );
                return Some(0);
            }
            let abs = std::fs::canonicalize(sub)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| sub.to_string());
            let lower = abs.to_ascii_lowercase();
            let is_video = [".mp4", ".mkv", ".webm", ".mov", ".avi", ".m4v"]
                .iter()
                .any(|ext| lower.ends_with(ext));
            let mut vol = 35u32;
            let mut music_on = false;
            update_config_json(|obj| {
                let mut wp = obj
                    .get("wallpaper")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                vol = wp.get("volume").and_then(|v| v.as_u64()).unwrap_or(35) as u32;
                music_on = wp
                    .get("music_enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                wp["path"] = serde_json::json!(abs);
                if is_video
                    && wp
                        .get("music_path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .is_empty()
                {
                    wp["music_path"] = serde_json::json!(abs);
                }
                obj.insert("wallpaper".into(), wp);
            });
            if is_video {
                let has_mpvpaper = std::process::Command::new("which")
                    .arg("mpvpaper")
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false);
                if has_mpvpaper {
                    let _ = std::process::Command::new("pkill")
                        .args(["-x", "mpvpaper"])
                        .status();
                    let opts =
                        format!("--loop --no-audio --really-quiet --volume={}", vol.min(100));
                    let _ = std::process::Command::new("mpvpaper")
                        .args(["-o", &opts, "*", &abs])
                        .spawn();
                    println!("video wallpaper set via mpvpaper: {}", abs);
                } else {
                    let frame_path = "/tmp/atlantis_video_wp.png";
                    let _ = std::process::Command::new("ffmpeg")
                        .args(["-y", "-ss", "2", "-i", &abs, "-vframes", "1", frame_path])
                        .status();
                    let _ = std::process::Command::new("awww")
                        .args(["img", frame_path, "--transition-type", "grow"])
                        .status();
                    println!(
                        "video frame wallpaper applied via awww (install `mpvpaper` for live looping video): {}",
                        abs
                    );
                }
            } else {
                let _ = std::process::Command::new("pkill")
                    .args(["-x", "mpvpaper"])
                    .status();
                let st = std::process::Command::new("awww")
                    .args([
                        "img",
                        &abs,
                        "--transition-type",
                        "grow",
                        "--transition-fps",
                        "60",
                    ])
                    .status()
                    .or_else(|_| {
                        std::process::Command::new("swww")
                            .args(["img", &abs])
                            .status()
                    });
                match st {
                    Ok(s) if s.success() => println!("wallpaper set: {}", abs),
                    _ => {
                        eprintln!(
                            "Failed to set wallpaper (is awww-daemon / swww-daemon running?)"
                        );
                        return Some(1);
                    }
                }
            }
            Some(0)
        }
        "tray" => {
            let sub = args.get(1).map(|s| s.as_str()).unwrap_or("");
            if matches!(sub, "activate" | "menu") && args.len() >= 3 {
                let svc = &args[2];
                let path = args
                    .get(3)
                    .map(|s| s.as_str())
                    .unwrap_or("/StatusNotifierItem");
                let x = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
                let y = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(0);
                let method = if sub == "menu" {
                    "ContextMenu"
                } else {
                    "Activate"
                };
                dbus_tray::invoke_item(method, svc, path, x, y);
            }
            Some(0)
        }
        "snowfall" | "snow" => {
            let arg = args.get(1).map(|s| s.to_ascii_lowercase());
            let mut result = false;
            update_config_json(|obj| {
                let current = obj
                    .get("snowfall")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let next = match arg.as_deref() {
                    Some("on" | "1" | "true") => true,
                    Some("off" | "0" | "false") => false,
                    _ => !current,
                };
                obj.insert("snowfall".into(), serde_json::json!(next));
                result = next;
            });
            println!("snowfall: {}", if result { "on" } else { "off" });
            Some(0)
        }
        "widget" | "widgets" => Some(plugins::handle_widget_cli(&args[1..])),
        "pack" | "packs" => {
            let sub = args.get(1).map(|s| s.as_str()).unwrap_or("list");
            match sub {
                "list" | "ls" => {
                    let found = packs::list_available_packs();
                    if found.is_empty() {
                        println!("No packs found (checked ~/.local/share/atlantis/packs)");
                    } else {
                        for (p, dir) in found {
                            println!(
                                "{:<18} {:<18} [{}]  {}",
                                p.id,
                                p.name,
                                dir.display(),
                                p.tagline
                            );
                        }
                    }
                    Some(0)
                }
                "apply" => {
                    let Some(target) = args.get(2) else {
                        eprintln!("usage: atlantis pack apply <id-or-path>");
                        return Some(2);
                    };
                    match packs::resolve_pack(target) {
                        Ok((pack, wp_opt)) => {
                            let settings = pack.settings.clone();
                            update_config_json(|obj| {
                                packs::merge_settings_into(obj, &settings);
                            });
                            if let Some(wp) = wp_opt {
                                let wp_str = wp.to_string_lossy().to_string();
                                let _ = std::process::Command::new("awww")
                                    .args(["img", &wp_str, "--transition-type", "grow"])
                                    .status()
                                    .or_else(|_| {
                                        std::process::Command::new("swww")
                                            .args(["img", &wp_str])
                                            .status()
                                    });
                            }
                            let live = send_fifo_cmd("reload");
                            println!(
                                "applied pack '{}' ({}){}",
                                pack.name,
                                pack.id,
                                if live {
                                    " — live reloaded"
                                } else {
                                    " — saved"
                                }
                            );
                            Some(0)
                        }
                        Err(e) => {
                            eprintln!("pack apply failed: {e}");
                            Some(1)
                        }
                    }
                }
                "export" => {
                    let Some(id) = args.get(2) else {
                        eprintln!("usage: atlantis pack export <id> [name] [tagline]");
                        return Some(2);
                    };
                    let name = args.get(3).map(|s| s.as_str()).unwrap_or(id.as_str());
                    let tagline = args
                        .get(4)
                        .map(|s| s.as_str())
                        .unwrap_or("Custom Atlantis Living Desktop Pack");
                    match packs::export_current_pack(id, name, tagline) {
                        Ok(path) => {
                            println!("exported pack manifest: {}", path.display());
                            Some(0)
                        }
                        Err(e) => {
                            eprintln!("pack export failed: {e}");
                            Some(1)
                        }
                    }
                }
                _ => {
                    eprintln!("usage: atlantis pack <list | apply <id-or-path> | export <id> [name] [tagline]>");
                    Some(2)
                }
            }
        }
        "update" => {
            let home = std::env::var("HOME").unwrap_or_default();
            let src_dir = std::env::var("ATLANTIS_SRC")
                .map(std::path::PathBuf::from)
                .ok()
                .filter(|p| p.join("Cargo.toml").exists())
                .or_else(|| {
                    let dev = std::path::PathBuf::from(&home).join("Projects/atlantis");
                    if dev.join(".git").exists() {
                        Some(dev)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| {
                    std::path::PathBuf::from(&home).join(".local/share/atlantis-src")
                });
            let script = format!(
                "set -e; \
                 if [ ! -d '{d}/.git' ]; then \
                   mkdir -p '$(dirname '{d}')' && git clone --depth 1 https://github.com/ziuus/atlantis.git '{d}'; \
                 fi; \
                 cd '{d}' && git pull --ff-only && ./install.sh",
                d = src_dir.display()
            );
            let st = std::process::Command::new("bash")
                .args(["-c", &script])
                .status();
            match st {
                Ok(s) if s.success() => Some(0),
                _ => {
                    eprintln!("Update failed. Try: curl -sSL https://raw.githubusercontent.com/ziuus/atlantis/master/install.sh | bash");
                    Some(1)
                }
            }
        }
        "dock" => Some(dock_pins::run_cli(&args[1..])),
        "doctor" => {
            if arg == "--probe-wayland" {
                Some(doctor::run_probe_child())
            } else {
                Some(doctor::run())
            }
        }
        "lock" | "lock-screen" => {
            if arg == "--check-pam" || arg == "check" {
                Some(lock::check_pam_status())
            } else {
                Some(lock::run_lock_screen())
            }
        }
        "restart" => {
            let st = std::process::Command::new("systemctl")
                .args(["--user", "restart", "atlantis.service"])
                .status();
            match st {
                Ok(s) if s.success() => {
                    println!("atlantis.service restarted");
                    Some(0)
                }
                _ => {
                    eprintln!("Failed to restart atlantis.service");
                    Some(1)
                }
            }
        }
        _ => {
            let full = args.join(" ");
            if send_fifo_cmd(&full) {
                println!("sent: {}", full);
                Some(0)
            } else {
                eprintln!("Unknown command or atlantis is not running: '{}'\nRun 'atlantis --help' for usage.", full);
                Some(1)
            }
        }
    }
}

fn main() {
    if let Some(code) = handle_cli_if_present() {
        std::process::exit(code);
    }
    env_logger::init();
    log::info!("Starting unified liquid-shell (Phase 2 Shared GPU)...");

    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland display");
    let display = conn.display();
    let display_ptr = display.id().as_ptr() as *mut std::ffi::c_void;

    let (globals, mut event_queue) =
        wayland_client::globals::registry_queue_init::<ShellApp>(&conn).unwrap();
    let qh = event_queue.handle();

    let registry_state = RegistryState::new(&globals);
    let output_state = OutputState::new(&globals, &qh);
    let compositor_state = CompositorState::bind(&globals, &qh).expect("wl_compositor missing");
    let layer_shell = LayerShell::bind(&globals, &qh).expect("wlr layer shell missing");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm missing");
    let seat_state = SeatState::new(&globals, &qh);

    let mut pipe_fds = [0i32; 2];
    unsafe {
        libc::pipe(pipe_fds.as_mut_ptr());
        libc::fcntl(pipe_fds[0], libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(pipe_fds[1], libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(pipe_fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(pipe_fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let (wakeup_read_fd, wakeup_write_fd) = (pipe_fds[0], pipe_fds[1]);

    // Start native Rust SNI StatusNotifierWatcher daemon thread (zero Python children).
    dbus_tray::start();

    let mut wallpaper_mgr = WallpaperManager::new_async(Some(wakeup_write_fd));
    let mut hypr_socket2 = connect_hyprland_socket2();
    let mut hypr_event_buf = String::new();

    let gpu =
        pollster::block_on(SharedGpu::new()).expect("Failed to initialize shared GPU context");

    let mut clock = ClockWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut osd = OsdWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut island = IslandWidget::new(
        &qh,
        &compositor_state,
        &layer_shell,
        display_ptr,
        Some(wakeup_write_fd),
    );
    let mut todo = TodoWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut control_center =
        ControlCenterWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut power_menu = PowerMenuWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut settings = SettingsWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut tray = TrayWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut dock = DockWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut center_hero = CenterHeroClock::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let mut launcher = LauncherWidget::new(&qh, &compositor_state, &layer_shell, display_ptr);
    let ripple = RippleOverlay::new(&qh, &compositor_state, &layer_shell, display_ptr);
    clock.style_mode = island.style_mode;
    clock.theme_mode = island.theme_mode;
    clock.blur_radius = island.blur_radius;
    osd.style_mode = island.style_mode;
    osd.theme_mode = island.theme_mode;
    osd.blur_radius = island.blur_radius;
    todo.style_mode = island.style_mode;
    todo.theme_mode = island.theme_mode;
    todo.blur_radius = island.blur_radius;
    control_center.style_mode = island.style_mode;
    control_center.theme_mode = island.theme_mode;
    control_center.blur_radius = island.blur_radius;
    power_menu.style_mode = island.style_mode;
    power_menu.theme_mode = island.theme_mode;
    power_menu.blur_radius = island.blur_radius;
    tray.style_mode = island.style_mode;
    tray.theme_mode = island.theme_mode;
    tray.blur_radius = island.blur_radius;
    dock.style_mode = island.style_mode;
    dock.theme_mode = island.theme_mode;
    dock.blur_radius = island.blur_radius;
    center_hero.style_mode = island.style_mode;
    center_hero.theme_mode = island.theme_mode;
    center_hero.blur_radius = island.blur_radius;
    launcher.style_mode = island.style_mode;
    launcher.theme_mode = island.theme_mode;
    launcher.blur_radius = island.blur_radius;

    let home = std::env::var("HOME").unwrap_or_default();
    let conf_candidates = [
        format!("{}/.config/atlantis/config.json", home),
        format!("{}/.config/liquid-glass/config.json", home),
    ];
    let conf_path = conf_candidates
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .cloned()
        .unwrap_or_else(|| format!("{}/.config/atlantis/config.json", home));

    // Apply edge_position BEFORE the initial wallpaper crop so corner hubs
    // refract their actual bottom-corner wallpaper slice instead of screen middle.
    if let Ok(content) = std::fs::read_to_string(&conf_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(pos) = val
                .get("clock")
                .and_then(|c| c.get("edge_position").or_else(|| c.get("position")))
                .and_then(|v| v.as_str())
            {
                clock.set_edge_position(clock::EdgePosition::from_str(pos));
            }
            if let Some(pos) = val
                .get("todo")
                .and_then(|c| c.get("edge_position").or_else(|| c.get("position")))
                .and_then(|v| v.as_str())
            {
                todo.set_edge_position(clock::EdgePosition::from_str(pos));
            }
        }
    }

    let mut startup_accent = theme::DEFAULT_ACCENT;
    if let Some(cache) = wallpaper_mgr.cached_buffer() {
        let clock_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            clock.pos_x.max(0) as u32,
            clock.pos_y.max(0) as u32,
            clock.width,
            clock.height,
        );
        clock.update_wallpaper(clock_crop);

        let osd_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            osd.pos_x.max(0) as u32,
            osd.pos_y.max(0) as u32,
            osd.width,
            osd.height,
        );
        osd.update_wallpaper(osd_crop);

        let tray_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            tray.pos_x.max(0) as u32,
            tray.pos_y.max(0) as u32,
            tray.width,
            tray.height,
        );
        tray.update_wallpaper(tray_crop);

        let island_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            island.pos_x.max(0) as u32,
            island.pos_y.max(0) as u32,
            island.width,
            island.height,
        );
        island.update_wallpaper(island_crop);

        let todo_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            todo.pos_x.max(0) as u32,
            todo.pos_y.max(0) as u32,
            todo.width,
            todo.height,
        );
        todo.update_wallpaper(todo_crop);

        let cc_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            control_center.pos_x.max(0) as u32,
            control_center.pos_y.max(0) as u32,
            control_center.width,
            control_center.height,
        );
        control_center.update_wallpaper(cc_crop);

        let pm_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            power_menu.pos_x.max(0) as u32,
            power_menu.pos_y.max(0) as u32,
            power_menu.width,
            power_menu.height,
        );
        power_menu.update_wallpaper(pm_crop);

        let set_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            settings.pos_x.max(0) as u32,
            settings.pos_y.max(0) as u32,
            settings.width,
            settings.height,
        );
        settings.update_wallpaper(set_crop);

        let dock_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            dock.pos_x.max(0) as u32,
            dock.pos_y.max(0) as u32,
            dock.width,
            dock.height,
        );
        dock.update_wallpaper(dock_crop);

        let hero_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            center_hero.pos_x.max(0) as u32,
            center_hero.pos_y.max(0) as u32,
            center_hero.width,
            center_hero.height,
        );
        center_hero.update_wallpaper(hero_crop);

        let launcher_crop = WallpaperManager::get_wallpaper_crop(
            cache,
            launcher.pos_x.max(0) as u32,
            launcher.pos_y.max(0) as u32,
            launcher.width,
            launcher.height,
        );
        launcher.update_wallpaper(launcher_crop);
        let (mw, mh) = compositor::monitor_size();
        startup_accent = theme::extract_wallpaper_accent(cache, mw.max(1) as u32, mh.max(1) as u32);
    }
    wallpaper_mgr.release_full_buffer();

    let mut app = ShellApp {
        registry_state,
        output_state,
        compositor_state,
        layer_shell,
        shm,
        seat_state,

        pointer: None,
        keyboard: None,
        held_key: None,
        held_key_started: Instant::now(),
        last_key_repeat: Instant::now(),
        key_repeat_enabled: true,
        key_repeat_delay: Duration::from_millis(300),
        key_repeat_interval: Duration::from_millis(28),
        key_modifiers: Modifiers::default(),
        gpu,
        clock,
        osd,
        island,
        todo,
        control_center,
        power_menu,
        settings,
        tray,
        dock,
        center_hero,

        exit: false,
        first_configure_count: 0,
        wallpaper_mgr,
        wallpaper_accent_mode: false,
        last_wallpaper_accent: startup_accent,
        live_backdrop: live_backdrop::LiveBackdrop::new(true),
        prev_menu_open: [false; 8],
        prev_island_mode: island::IslandMode::CompactPill,
        launcher,
        ripple,
    };

    app.reload_config(&conf_path);

    while app.first_configure_count < 5 {
        event_queue.blocking_dispatch(&mut app).unwrap();
    }
    let _ = event_queue.dispatch_pending(&mut app);
    let _ = conn.flush();

    if app.pointer.is_none() {
        for seat in app.seat_state.seats() {
            if let Ok(ptr) = app.seat_state.get_pointer(&qh, &seat) {
                app.pointer = Some(ptr);
                break;
            }
        }
    }

    let mut last_minute = 999u32;
    let mut prev_power_save = app.island.power_save;
    let mut prev_hover_effects = app.island.hover_effects;
    let mut prev_font_scale = glass_core::font::UIFont::global_scale();
    let mut last_frame = Instant::now();
    let mut last_draw = Instant::now();
    let mut hero_pointer_dirty = false;
    let mut last_config_check = Instant::now();
    let mut last_config_modified = std::fs::metadata(&conf_path)
        .and_then(|m| m.modified())
        .ok();

    let (cursor_tx, cursor_rx) = std::sync::mpsc::channel();
    let cursor_wakeup_fd = wakeup_write_fd;
    let cursor_poll_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cursor_poll_flag = std::sync::Arc::clone(&cursor_poll_active);
    let cursor_thread = std::thread::spawn(move || {
        let mut last_cursor = None;
        loop {
            if !cursor_poll_flag.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            if let Some(position) = IslandWidget::query_hyprland_cursor() {
                if last_cursor != Some(position) {
                    if cursor_tx.send(position).is_err() {
                        break;
                    }
                    last_cursor = Some(position);
                    let byte = 1u8;
                    unsafe {
                        libc::write(
                            cursor_wakeup_fd,
                            &byte as *const u8 as *const libc::c_void,
                            1,
                        );
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    let config_inotify_fd = unsafe {
        let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
        if fd >= 0 {
            let conf_dir = std::path::Path::new(&conf_path)
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            let mut watch_ok = false;
            if let Ok(c_path) = std::ffi::CString::new(conf_dir.to_string_lossy().as_bytes()) {
                let wd = libc::inotify_add_watch(
                    fd,
                    c_path.as_ptr(),
                    libc::IN_MODIFY | libc::IN_CREATE | libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO,
                );
                if wd >= 0 {
                    watch_ok = true;
                }
            }
            if watch_ok {
                Some(fd)
            } else {
                libc::close(fd);
                None
            }
        } else {
            None
        }
    };

    while !app.exit {
        let _ = event_queue.dispatch_pending(&mut app);
        let _ = conn.flush();

        while let Ok((cursor_x, cursor_y)) = cursor_rx.try_recv() {
            if app.island.hover_effects && !app.island.power_save {
                hero_pointer_dirty |= app
                    .center_hero
                    .update_global_pointer(cursor_x as f32, cursor_y as f32);
            }
        }

        let now = Instant::now();
        let raw_dt = (now - last_frame).as_secs_f32();
        let dt = if raw_dt > 0.1 {
            0.016
        } else {
            raw_dt.clamp(0.001, 0.05)
        };
        last_frame = now;

        if config_inotify_fd.is_none() && now.duration_since(last_config_check).as_secs() >= 10 {
            last_config_check = now;
            if let Ok(meta) = std::fs::metadata(&conf_path) {
                if let Ok(mod_time) = meta.modified() {
                    if last_config_modified != Some(mod_time) {
                        last_config_modified = Some(mod_time);
                        app.reload_config(&conf_path);
                    }
                }
            }
        }

        let (
            new_style,
            new_theme,
            new_blur,
            toggle_todo,
            toggle_clock,
            toggle_dock,
            new_clock_theme,
            toggle_launcher,
        ) = app.island.check_ipc();
        if toggle_launcher {
            app.launcher.toggle();
        }
        if toggle_todo {
            app.todo.toggle_expand();
            app.todo.draw();
        }
        if app.island.pending_toggle_controls {
            app.island.pending_toggle_controls = false;
            app.control_center.toggle_expand();
            app.control_center.draw();
        }
        if app.island.pending_toggle_power {
            app.island.pending_toggle_power = false;
            app.power_menu.toggle();
            app.power_menu.draw();
        }
        if app.island.pending_toggle_clipboard {
            app.island.pending_toggle_clipboard = false;
            app.launcher.open_with_query(">clip ");
        }
        if app.island.pending_toggle_wallpaper {
            app.island.pending_toggle_wallpaper = false;
            app.launcher.open_with_query(">wall ");
        }
        if app.island.pending_toggle_record {
            app.island.pending_toggle_record = false;
            app.control_center.controls.toggle_recording();
            app.clock.recording = app.control_center.controls.recording;
            app.control_center.overlay_dirty = true;
            app.control_center.needs_redraw = true;
            app.clock.overlay_dirty = true;
            app.clock.needs_redraw = true;
        }
        if app.island.pending_toggle_tools {
            app.island.pending_toggle_tools = false;
            app.clock.open_tools_tab();
            app.clock.draw();
        }
        if app.island.pending_toggle_settings {
            app.island.pending_toggle_settings = false;
            app.sync_settings_panel();
            app.settings.toggle();
            app.settings.draw();
        }
        if app.island.pending_toggle_tray {
            app.island.pending_toggle_tray = false;
            app.launcher.open_with_query(">tray ");
        }
        if app.island.pending_open_notifs {
            app.island.pending_open_notifs = false;
            app.launcher.open_with_query(">notif ");
        }
        if app.island.pending_open_windows {
            app.island.pending_open_windows = false;
            app.launcher.open_with_query(">win ");
        }
        if app.island.pending_open_keys {
            app.island.pending_open_keys = false;
            app.launcher.open_with_query(">keys ");
        }
        if let Some((kind_id, val)) = app.island.pending_osd.take() {
            let kind = match kind_id {
                1 => OsdKind::Mute,
                2 => OsdKind::Brightness,
                _ => OsdKind::Volume,
            };
            app.osd.show(kind, val);
        }
        if let Some(mode) = app.island.pending_dock_icons.take() {
            let next = match mode {
                0 => glass_icons::DockIconStyle::Color,
                1 => glass_icons::DockIconStyle::Glass,
                2 => glass_icons::DockIconStyle::App,
                _ => app.dock.icon_style.next(),
            };
            app.dock.set_icon_style(next);
            app.dock.draw();
        }
        if let Some(mode) = app.island.pending_edge_position.take() {
            let next = match mode {
                0 => clock::EdgePosition::Middle,
                1 => clock::EdgePosition::Bottom,
                _ => app.clock.edge_position.toggle(),
            };
            app.clock.set_edge_position(next);
            app.todo.set_edge_position(next);
            // Persist in config.json for next launch
            let home = std::env::var("HOME").unwrap_or_default();
            let conf_path = format!("{}/.config/atlantis/config.json", home);
            if let Ok(content) = std::fs::read_to_string(&conf_path) {
                if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&content) {
                    for sec in ["clock", "todo"] {
                        if let Some(obj) = val.get_mut(sec).and_then(|s| s.as_object_mut()) {
                            obj.insert(
                                "edge_position".to_string(),
                                serde_json::Value::String(next.as_str().to_string()),
                            );
                        }
                    }
                    if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                        let _ = std::fs::write(&conf_path, pretty);
                    }
                }
            }
            if let Some(cache) = app.wallpaper_mgr.cached_buffer() {
                let c = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.clock.pos_x.max(0) as u32,
                    app.clock.pos_y.max(0) as u32,
                    app.clock.width,
                    app.clock.height,
                );
                app.clock.update_wallpaper(c);
                let t = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.todo.pos_x.max(0) as u32,
                    app.todo.pos_y.max(0) as u32,
                    app.todo.width,
                    app.todo.height,
                );
                app.todo.update_wallpaper(t);
            }
            app.clock.apply_input_region(&app.compositor_state, &qh);
            app.todo.apply_input_region(&app.compositor_state, &qh);
            app.clock.draw();
            app.todo.draw();
        }
        if let Some(mode) = app.island.pending_panel_layout.take() {
            let next = match mode {
                0 => crate::appearance::PanelLayout::Unified,
                1 => crate::appearance::PanelLayout::Fragmented,
                _ => app.control_center.panel_layout.next(),
            };
            app.clock.panel_layout = next;
            app.todo.panel_layout = next;
            app.control_center.panel_layout = next;
            app.power_menu.panel_layout = next;
            app.island.panel_layout = next;
            app.tray.panel_layout = next;
            app.settings.panel_layout = next;
            app.persist_config_patch(|v| {
                v["panel_layout"] = serde_json::json!(next.as_str());
            });
            app.clock.overlay_dirty = true;
            app.todo.overlay_dirty = true;
            app.control_center.overlay_dirty = true;
            app.power_menu.overlay_dirty = true;
            app.island.overlay_dirty = true;
            app.tray.overlay_dirty = true;
            app.settings.overlay_dirty = true;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.power_menu.draw();
            app.island.draw();
            app.tray.draw();
            app.settings.draw();
        }
        if let Some(mode) = app.island.pending_sub_glass.take() {
            let next = match mode {
                0 => crate::appearance::SubGlassMode::Flat,
                1 => crate::appearance::SubGlassMode::Glass,
                _ => app.control_center.sub_glass.next(),
            };
            app.clock.sub_glass = next;
            app.todo.sub_glass = next;
            app.control_center.sub_glass = next;
            app.power_menu.sub_glass = next;
            app.island.sub_glass = next;
            app.settings.sub_glass = next;
            app.persist_config_patch(|v| {
                v["sub_glass"] = serde_json::json!(next.as_str());
            });
            app.clock.overlay_dirty = true;
            app.todo.overlay_dirty = true;
            app.control_center.overlay_dirty = true;
            app.power_menu.overlay_dirty = true;
            app.island.overlay_dirty = true;
            app.tray.overlay_dirty = true;
            app.settings.overlay_dirty = true;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.power_menu.draw();
            app.island.draw();
            app.tray.draw();
            app.settings.draw();
        }
        if let Some(mode) = app.island.pending_tray_strip.take() {
            let next = match mode {
                0 => false,
                1 => true,
                _ => !app.tray.enabled,
            };
            app.tray.enabled = next;
            app.persist_config_patch(|v| {
                v["tray_strip"] = serde_json::json!(next);
            });
            app.tray.overlay_dirty = true;
            app.tray.needs_input_region_update = true;
            app.tray.needs_redraw = true;
            app.tray.poll_items();
            app.tray.apply_input_region(&app.compositor_state, &qh);
            app.tray.draw();
        }
        if toggle_clock {
            app.clock.toggle_expand();
        }
        if toggle_dock {
            app.dock.toggle_expand();
            app.dock.draw();
        }
        if let Some(s) = new_style {
            app.clock.style_mode = s;
            app.osd.style_mode = s;
            app.todo.style_mode = s;
            app.control_center.style_mode = s;
            app.power_menu.style_mode = s;
            app.dock.style_mode = s;
            app.launcher.style_mode = s;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.dock.draw();
            app.island.draw();
        }
        if let Some(t) = new_theme {
            app.clock.theme_mode = t;
            app.osd.theme_mode = t;
            app.todo.theme_mode = t;
            app.control_center.theme_mode = t;
            app.power_menu.theme_mode = t;
            app.dock.theme_mode = t;
            app.launcher.theme_mode = t;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.dock.draw();
            app.island.draw();
        }
        if let Some(b) = new_blur {
            app.clock.blur_radius = b;
            app.todo.blur_radius = b;
            app.control_center.blur_radius = b;
            app.power_menu.blur_radius = b;
            app.dock.blur_radius = b;
            app.launcher.blur_radius = b;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.dock.draw();
            app.island.draw();
        }
        if let Some(ct) = new_clock_theme {
            use center_clock::ClockTheme;
            app.center_hero.clock_theme = ClockTheme::parse_str(&ct);
            app.center_hero.needs_redraw = true;
            app.center_hero.draw();
        }
        if app.clock.style_mode != app.island.style_mode {
            let s = app.island.style_mode;
            app.clock.style_mode = s;
            app.todo.style_mode = s;
            app.dock.style_mode = s;
            app.launcher.style_mode = s;
            app.clock.draw();
            app.todo.draw();
            app.dock.draw();
        }
        if app.clock.theme_mode != app.island.theme_mode {
            let t = app.island.theme_mode;
            app.clock.theme_mode = t;
            app.todo.theme_mode = t;
            app.dock.theme_mode = t;
            app.launcher.theme_mode = t;
            app.clock.draw();
            app.todo.draw();
            app.dock.draw();
        }
        let cur_fs = glass_core::font::UIFont::global_scale();
        if (cur_fs - prev_font_scale).abs() > 0.001 {
            prev_font_scale = cur_fs;
            app.island.needs_redraw = true;
            app.clock.needs_redraw = true;
            app.todo.needs_redraw = true;
            app.dock.needs_redraw = true;
            app.launcher.needs_redraw = true;
            app.center_hero.needs_redraw = true;
        }
        if let Some(origin) = app.island.pending_ripple.take() {
            app.trigger_ripple(origin);
        }
        if let Some(origin) = app.clock.pending_ripple.take() {
            app.trigger_ripple(Some(origin));
        }
        if app.clock.power_save != prev_power_save {
            app.island.power_save = app.clock.power_save;
            app.island.overlay_dirty = true;
            app.island.needs_redraw = true;
        }
        if app.island.power_save != prev_power_save {
            prev_power_save = app.island.power_save;
            let ps = prev_power_save;
            if let Some(r) = &mut app.island.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.clock.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.todo.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.control_center.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.power_menu.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.dock.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.launcher.renderer {
                r.set_power_save(ps);
            }
            if let Some(r) = &mut app.center_hero.renderer {
                r.set_power_save(ps);
            }
            app.clock.power_save = ps;
            app.clock.overlay_dirty = true;
            app.todo.power_save = ps;
            app.control_center.power_save = ps;
            app.power_menu.power_save = ps;
            app.dock.power_save = ps;
            app.launcher.power_save = ps;
            app.ripple.power_save = ps;
            app.ripple.needs_redraw = true;
            app.island.needs_redraw = true;
            app.clock.needs_redraw = true;
            app.todo.needs_redraw = true;
            app.control_center.needs_redraw = true;
            app.power_menu.needs_redraw = true;
            app.dock.needs_redraw = true;
            app.center_hero.needs_redraw = true;
        }
        if app.island.hover_effects != prev_hover_effects {
            prev_hover_effects = app.island.hover_effects;
            let he = prev_hover_effects;
            if !he {
                app.center_hero.cursor_pos = [-10.0, -10.0];
                hero_pointer_dirty = true;
            }
            app.clock.hover_effects = he;
            app.todo.hover_effects = he;
            app.control_center.hover_effects = he;
            app.power_menu.hover_effects = he;
            app.dock.hover_effects = he;
            app.launcher.hover_effects = he;
            app.island.needs_redraw = true;
            app.clock.needs_redraw = true;
            app.todo.needs_redraw = true;
            app.control_center.needs_redraw = true;
            app.dock.needs_redraw = true;
            if app.launcher.is_open {
                app.launcher.needs_redraw = true;
            }
        }
        if app.clock.app_backdrop_solid != app.island.app_backdrop_solid {
            let ab = app.island.app_backdrop_solid;
            app.clock.app_backdrop_solid = ab;
            app.todo.app_backdrop_solid = ab;
            app.control_center.app_backdrop_solid = ab;
            app.dock.app_backdrop_solid = ab;
            app.launcher.app_backdrop_solid = ab;
            app.clock.overlay_dirty = true;
            app.launcher.overlay_dirty = true;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.dock.draw();
        }
        if app.clock.blur_radius != app.island.blur_radius {
            let b = app.island.blur_radius;
            app.clock.blur_radius = b;
            app.todo.blur_radius = b;
            app.control_center.blur_radius = b;
            app.power_menu.blur_radius = b;
            app.dock.blur_radius = b;
            app.launcher.blur_radius = b;
            app.clock.draw();
            app.todo.draw();
            app.control_center.draw();
            app.dock.draw();
        }
        IslandWidget::set_hypr_events_active(hypr_socket2.is_some());
        let telemetry_fast = matches!(
            app.island.mode,
            island::IslandMode::ControlCenter
                | island::IslandMode::QuickAccess
                | island::IslandMode::SystemOverview
        );
        IslandWidget::set_telemetry_fast_mode(telemetry_fast);
        let hero_visible = app.center_hero.enabled
            && app.center_hero.show_time
            && !app.center_hero.hidden_by_launcher;
        let hero_occluded = hero_visible
            && IslandWidget::query_hyprland_overlap(
                app.center_hero.pos_x,
                app.center_hero.pos_y,
                app.center_hero.width as i32,
                app.center_hero.height as i32,
            );
        cursor_poll_active.store(
            app.island.hover_effects && !app.island.power_save && hero_visible && !hero_occluded,
            std::sync::atomic::Ordering::Relaxed,
        );

        app.island.check_music();
        app.island.check_window_overlap();
        app.dock.check_window_overlap();
        app.clock.check_window_overlap();
        app.todo.check_window_overlap();
        app.control_center.check_window_overlap();
        app.launcher.check_window_overlap();
        app.todo.check_todos();
        app.todo.check_calendar();
        let cc_open = app.control_center.size_spring.value > 0.05;
        let tray_hidden = cc_open || app.control_center.is_hidden_by_window;
        if app.tray.suppressed != tray_hidden {
            app.tray.suppressed = tray_hidden;
            app.tray.overlay_dirty = true;
            app.tray.needs_input_region_update = true;
            app.tray.needs_redraw = true;
        }
        app.tray.poll_items();
        if app.tray.needs_input_region_update {
            app.tray.apply_input_region(&app.compositor_state, &qh);
        }

        if let Some(hk) = app.held_key.clone() {
            let active_input =
                app.launcher.is_open || app.todo.is_editing || app.todo.is_cal_editing;
            if !active_input || !app.key_repeat_enabled {
                app.held_key = None;
            } else {
                let now_r = Instant::now();
                let delay_end = app.held_key_started + app.key_repeat_delay;
                if now_r >= delay_end {
                    if app.last_key_repeat == app.held_key_started {
                        app.last_key_repeat = delay_end
                            .checked_sub(app.key_repeat_interval)
                            .unwrap_or(delay_end);
                    }
                    let mut steps = 0u8;
                    while now_r.saturating_duration_since(app.last_key_repeat)
                        >= app.key_repeat_interval
                        && steps < 4
                    {
                        app.last_key_repeat += app.key_repeat_interval;
                        app.dispatch_key_input(&hk);
                        if !(app.launcher.is_open || app.todo.is_editing || app.todo.is_cal_editing)
                        {
                            app.held_key = None;
                            break;
                        }
                        steps += 1;
                    }
                }
            }
        }

        // 1-shot cross-compositor live backdrop capture right when any floating panel/menu/island
        // opens or changes mode (zero plugins, zero idle GPU cost, real live windows behind glass).
        let island_expanded = !matches!(
            app.island.mode,
            island::IslandMode::Hidden | island::IslandMode::CompactPill
        );
        let now_menu_open = [
            app.control_center.size_spring.target > 0.5,
            app.todo.size_spring.target > 0.5,
            app.clock.size_spring.target > 0.5,
            app.launcher.is_open,
            app.settings.is_open,
            app.power_menu.is_open,
            island_expanded,
            app.osd.visible,
        ];
        if app.live_backdrop.is_enabled() {
            if now_menu_open[0] && !app.prev_menu_open[0] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.control_center.pos_x,
                    app.control_center.pos_y,
                    app.control_center.width,
                    app.control_center.height,
                ) {
                    app.control_center.update_wallpaper(rgba);
                    app.control_center.needs_redraw = true;
                }
            }
            if now_menu_open[1] && !app.prev_menu_open[1] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.todo.pos_x,
                    app.todo.pos_y,
                    app.todo.width,
                    app.todo.height,
                ) {
                    app.todo.update_wallpaper(rgba);
                    app.todo.needs_redraw = true;
                }
            }
            if now_menu_open[2] && !app.prev_menu_open[2] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.clock.pos_x,
                    app.clock.pos_y,
                    app.clock.width,
                    app.clock.height,
                ) {
                    app.clock.update_wallpaper(rgba);
                    app.clock.needs_redraw = true;
                }
            }
            if now_menu_open[3] && !app.prev_menu_open[3] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.launcher.pos_x,
                    app.launcher.pos_y,
                    app.launcher.width,
                    app.launcher.height,
                ) {
                    app.launcher.update_wallpaper(rgba);
                    app.launcher.needs_redraw = true;
                }
            }
            if now_menu_open[4] && !app.prev_menu_open[4] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.settings.pos_x,
                    app.settings.pos_y,
                    app.settings.width,
                    app.settings.height,
                ) {
                    app.settings.update_wallpaper(rgba);
                    app.settings.needs_redraw = true;
                }
            }
            if now_menu_open[5] && !app.prev_menu_open[5] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.power_menu.pos_x,
                    app.power_menu.pos_y,
                    app.power_menu.width,
                    app.power_menu.height,
                ) {
                    app.power_menu.update_wallpaper(rgba);
                    app.power_menu.needs_redraw = true;
                }
            }
            if island_expanded
                && (!app.prev_menu_open[6] || app.island.mode != app.prev_island_mode)
            {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.island.pos_x,
                    app.island.pos_y,
                    app.island.width,
                    app.island.height,
                ) {
                    app.island.update_wallpaper(rgba);
                    app.island.needs_redraw = true;
                }
            }
            if now_menu_open[7] && !app.prev_menu_open[7] {
                if let Some(rgba) = app.live_backdrop.capture_region(
                    app.osd.pos_x,
                    app.osd.pos_y,
                    app.osd.width,
                    app.osd.height,
                ) {
                    app.osd.update_wallpaper(rgba);
                    app.osd.needs_redraw = true;
                }
            }
        }
        app.prev_menu_open = now_menu_open;
        app.prev_island_mode = app.island.mode;

        if app.island.needs_wallpaper_recrop {
            app.island.needs_wallpaper_recrop = false;
            let loaded_buf = if app.wallpaper_mgr.cached_buffer().is_none() {
                WallpaperManager::load_wallpaper_1080p(None)
            } else {
                None
            };
            let buf_ref = app
                .wallpaper_mgr
                .cached_buffer()
                .map(|b| b.as_slice())
                .or_else(|| loaded_buf.as_deref().map(|b| b.as_slice()));
            if let Some(cache) = buf_ref {
                let i = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.island.pos_x.max(0) as u32,
                    app.island.pos_y.max(0) as u32,
                    app.island.width,
                    app.island.height,
                );
                app.island.update_wallpaper(i);
                app.island.needs_redraw = true;
            }
        }

        let island_active = app.island.update_physics(dt);
        let todo_active = app.todo.update_physics(dt);
        let cc_active = app.control_center.update_physics(dt);
        let pm_active = app.power_menu.update_physics(dt);
        let set_active = app.settings.update_physics(dt);
        let clock_active = app.clock.update_physics(dt);
        let osd_active = app.osd.update_physics(dt);
        let dock_active = app.dock.update_physics(dt);
        let launcher_active = app.launcher.update_physics(dt);
        let hide_hero = app.launcher.is_open || app.launcher.open_spring.value > 0.08;
        if app.center_hero.hidden_by_launcher != hide_hero {
            app.center_hero.hidden_by_launcher = hide_hero;
            app.center_hero.needs_redraw = true;
        }
        let ripple_active = app.ripple.update_physics(dt);

        // Check wallpaper updates across all widgets
        if app.wallpaper_mgr.check_update() {
            if let Some(cache) = app.wallpaper_mgr.cached_buffer() {
                let (mw, mh) = compositor::monitor_size();
                let auto_accent =
                    theme::extract_wallpaper_accent(cache, mw.max(1) as u32, mh.max(1) as u32);
                app.last_wallpaper_accent = auto_accent;
                if app.wallpaper_accent_mode {
                    app.clock.pure_bw = false;
                    app.island.pure_bw = false;
                    app.todo.pure_bw = false;
                    app.control_center.pure_bw = false;
                    app.power_menu.pure_bw = false;
                    app.dock.pure_bw = false;
                    app.launcher.pure_bw = false;
                    app.settings.pure_bw = false;
                    app.center_hero.pure_bw = false;
                    app.osd.pure_bw = false;
                    app.tray.pure_bw = false;
                    app.clock.accent_color = auto_accent;
                    app.island.accent_color = auto_accent;
                    app.todo.accent_color = auto_accent;
                    app.control_center.accent_color = auto_accent;
                    app.power_menu.accent_color = auto_accent;
                    app.dock.accent_color = auto_accent;
                    app.launcher.accent_color = auto_accent;
                    app.settings.accent_color = auto_accent;
                    app.center_hero.accent_color = auto_accent;
                    app.osd.accent_color = auto_accent;
                    app.tray.accent_color = auto_accent;
                    app.clock.overlay_dirty = true;
                    app.island.overlay_dirty = true;
                    app.todo.overlay_dirty = true;
                    app.control_center.overlay_dirty = true;
                    app.power_menu.overlay_dirty = true;
                    app.dock.overlay_dirty = true;
                    app.launcher.overlay_dirty = true;
                    app.settings.overlay_dirty = true;
                    app.osd.overlay_dirty = true;
                    app.tray.overlay_dirty = true;
                    app.center_hero.needs_redraw = true;
                }
                let c = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.clock.pos_x.max(0) as u32,
                    app.clock.pos_y.max(0) as u32,
                    app.clock.width,
                    app.clock.height,
                );
                app.clock.update_wallpaper(c);
                app.clock.draw();
                app.clock.needs_redraw = false;

                let osd_w = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.osd.pos_x.max(0) as u32,
                    app.osd.pos_y.max(0) as u32,
                    app.osd.width,
                    app.osd.height,
                );
                app.osd.update_wallpaper(osd_w);

                let i = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.island.pos_x.max(0) as u32,
                    app.island.pos_y.max(0) as u32,
                    app.island.width,
                    app.island.height,
                );
                app.island.update_wallpaper(i);
                app.island.draw();
                app.island.needs_redraw = false;

                let t = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.todo.pos_x.max(0) as u32,
                    app.todo.pos_y.max(0) as u32,
                    app.todo.width,
                    app.todo.height,
                );
                app.todo.update_wallpaper(t);
                app.todo.draw();
                app.todo.needs_redraw = false;

                let cc_w = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.control_center.pos_x.max(0) as u32,
                    app.control_center.pos_y.max(0) as u32,
                    app.control_center.width,
                    app.control_center.height,
                );
                app.control_center.update_wallpaper(cc_w);
                app.control_center.draw();
                app.control_center.needs_redraw = false;

                let pm_w = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.power_menu.pos_x.max(0) as u32,
                    app.power_menu.pos_y.max(0) as u32,
                    app.power_menu.width,
                    app.power_menu.height,
                );
                app.power_menu.update_wallpaper(pm_w);
                app.power_menu.draw();
                app.power_menu.needs_redraw = false;

                let set_w = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.settings.pos_x.max(0) as u32,
                    app.settings.pos_y.max(0) as u32,
                    app.settings.width,
                    app.settings.height,
                );
                app.settings.update_wallpaper(set_w);
                app.settings.draw();
                app.settings.needs_redraw = false;

                let d = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.dock.pos_x.max(0) as u32,
                    app.dock.pos_y.max(0) as u32,
                    app.dock.width,
                    app.dock.height,
                );
                app.dock.update_wallpaper(d);
                app.dock.draw();
                app.dock.needs_redraw = false;

                let hero_crop = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.center_hero.pos_x.max(0) as u32,
                    app.center_hero.pos_y.max(0) as u32,
                    app.center_hero.width,
                    app.center_hero.height,
                );
                app.center_hero.update_wallpaper(hero_crop);
                app.center_hero.draw();
                app.center_hero.needs_redraw = false;

                let lc = WallpaperManager::get_wallpaper_crop(
                    cache,
                    app.launcher.pos_x.max(0) as u32,
                    app.launcher.pos_y.max(0) as u32,
                    app.launcher.width,
                    app.launcher.height,
                );
                app.launcher.update_wallpaper(lc);
                app.launcher.draw();
                app.launcher.needs_redraw = false;
            }
            app.wallpaper_mgr.release_full_buffer();
        }

        let now_local = chrono::Local::now();
        let cur_min = now_local.minute();
        let minute_changed = cur_min != last_minute;
        let any_active = island_active
            || todo_active
            || cc_active
            || pm_active
            || set_active
            || clock_active
            || osd_active
            || dock_active
            || launcher_active
            || ripple_active;
        let any_dwelling = (!app.island.power_save && app.island.hover_dwell_start.is_some())
            || app.island.hot_edge_dwell_start.is_some()
            || app.dock.hot_edge_dwell_start.is_some();
        // Input can wake poll before its timeout. Pace from the previous draw
        // start so frequent pointer events cannot force extra animation frames.
        let other_motion = todo_active
            || cc_active
            || pm_active
            || set_active
            || clock_active
            || osd_active
            || dock_active
            || launcher_active;
        let frame_ms = if !other_motion
            && !ripple_active
            && app.island.music.is_playing
            && app.island.mode == island::IslandMode::CompactPill
        {
            50
        } else if !other_motion && !island_active && app.ripple.is_snow_only() {
            33
        } else if app.island.power_save {
            22
        } else {
            14
        };
        let frame_interval = Duration::from_millis(frame_ms);
        let draw_start = Instant::now();
        let can_draw = minute_changed || draw_start.duration_since(last_draw) >= frame_interval;
        if !can_draw {
            // Keep the final frame pending even if physics settles before it is drawn.
            app.island.needs_redraw |= island_active;
            app.clock.needs_redraw |= clock_active;
            app.osd.needs_redraw |= osd_active;
            app.todo.needs_redraw |= todo_active;
            app.control_center.needs_redraw |= cc_active;
            app.power_menu.needs_redraw |= pm_active;
            app.settings.needs_redraw |= set_active;
            app.dock.needs_redraw |= dock_active;
            app.launcher.needs_redraw |= launcher_active;
            app.ripple.needs_redraw |= ripple_active;
        }

        if can_draw {
            let mut drawn = false;
            if minute_changed {
                last_minute = cur_min;
                app.clock.needs_redraw = true;
                app.center_hero.needs_redraw = true;
            }

            // A surface still waiting for its frame callback keeps its redraw pending.
            macro_rules! paced {
                ($widget:expr, $active:expr) => {
                    if $active || $widget.needs_redraw {
                        if pacing::waiting(&$widget.surface) {
                            $widget.needs_redraw = true;
                        } else {
                            if $widget.renderer.is_some() {
                                pacing::request(&$widget.surface, &qh);
                            }
                            $widget.needs_redraw = false;
                            $widget.draw();
                            drawn = true;
                        }
                    }
                };
            }
            paced!(app.clock, clock_active);
            paced!(app.osd, osd_active);
            if app.center_hero.needs_redraw {
                paced!(app.center_hero, false);
            } else if hero_pointer_dirty
                && app.center_hero.enabled
                && app.center_hero.show_time
                && !app.center_hero.hidden_by_launcher
            {
                if pacing::waiting(&app.center_hero.surface) {
                    app.center_hero.needs_redraw = true;
                } else {
                    if app.center_hero.renderer.is_some() {
                        pacing::request(&app.center_hero.surface, &qh);
                    }
                    app.center_hero.draw_lenses();
                    drawn = true;
                }
            }
            hero_pointer_dirty = false;
            paced!(app.island, island_active);
            paced!(app.todo, todo_active);
            paced!(app.control_center, cc_active);
            paced!(app.power_menu, pm_active);
            paced!(app.settings, set_active);
            paced!(app.tray, false);
            paced!(app.dock, dock_active);
            paced!(app.launcher, launcher_active);
            paced!(app.ripple, ripple_active);

            if drawn {
                last_draw = draw_start;
                let _ = conn.flush();
            }
        }

        let mut region_committed = false;
        if app.island.needs_input_region_update && !app.island.needs_redraw {
            app.island.apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.todo.needs_input_region_update && !app.todo.needs_redraw {
            app.todo.apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.control_center.needs_input_region_update && !app.control_center.needs_redraw {
            app.control_center
                .apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.power_menu.needs_input_region_update && !app.power_menu.needs_redraw {
            app.power_menu
                .apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.settings.needs_input_region_update && !app.settings.needs_redraw {
            app.settings.apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.clock.needs_input_region_update && !app.clock.needs_redraw {
            app.clock.apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.dock.needs_input_region_update && !app.dock.needs_redraw {
            app.dock.apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if app.launcher.needs_input_region_update && !app.launcher.needs_redraw {
            app.launcher.apply_input_region(&app.compositor_state, &qh);
            region_committed = true;
        }
        if region_committed {
            let _ = conn.flush();
        }

        // Keep submitting frames only for lenses whose pointer wake is settling.
        let settling = |r: &Option<glass_core::GlassRenderer>| {
            r.as_ref()
                .is_some_and(glass_core::GlassRenderer::pointer_in_motion)
        };
        if app.island.hover_effects && !app.island.power_save {
            app.island.needs_redraw |= settling(&app.island.renderer);
            app.clock.needs_redraw |= settling(&app.clock.renderer);
            app.todo.needs_redraw |= settling(&app.todo.renderer);
            app.control_center.needs_redraw |= settling(&app.control_center.renderer);
            app.power_menu.needs_redraw |= settling(&app.power_menu.renderer);
            app.dock.needs_redraw |= settling(&app.dock.renderer);
            app.launcher.needs_redraw |= settling(&app.launcher.renderer);
            hero_pointer_dirty |= settling(&app.center_hero.renderer);
        }
        let pending_redraw = hero_pointer_dirty
            || app.island.needs_redraw
            || app.todo.needs_redraw
            || app.control_center.needs_redraw
            || app.power_menu.needs_redraw
            || app.settings.needs_redraw
            || app.osd.needs_redraw
            || app.clock.needs_redraw
            || app.dock.needs_redraw
            || app.launcher.needs_redraw
            || app.center_hero.needs_redraw
            || app.ripple.needs_redraw;
        let animating = any_active || any_dwelling || pending_redraw;

        // If everything pending is waiting on the compositor, sleep until it replies.
        macro_rules! ready {
            ($($widget:ident),*) => {
                false $(|| (app.$widget.needs_redraw && !pacing::waiting(&app.$widget.surface)))*
            };
        }
        let blocked = pending_redraw
            && !any_dwelling
            && !ready!(
                island,
                todo,
                control_center,
                power_menu,
                settings,
                osd,
                clock,
                dock,
                launcher,
                center_hero,
                ripple
            );

        let base_timeout_ms = if blocked {
            50
        } else if animating {
            let elapsed = if any_active || pending_redraw {
                last_draw.elapsed()
            } else {
                last_frame.elapsed()
            };
            frame_interval
                .saturating_sub(elapsed)
                .as_nanos()
                .div_ceil(1_000_000)
                .max(1) as i32
        } else if app.island.power_save {
            3000
        } else {
            1000
        };
        let base_timeout_ms = match app.island.next_timeout() {
            Some(delay) => base_timeout_ms.min(delay.as_millis().max(1) as i32),
            None => base_timeout_ms,
        };
        let timeout_ms = if app.key_repeat_enabled
            && app.held_key.is_some()
            && (app.launcher.is_open || app.todo.is_editing || app.todo.is_cal_editing)
        {
            let now_r = Instant::now();
            let delay_end = app.held_key_started + app.key_repeat_delay;
            let next_due = if now_r < delay_end || app.last_key_repeat == app.held_key_started {
                delay_end
            } else {
                app.last_key_repeat + app.key_repeat_interval
            };
            let wait_ms = next_due.saturating_duration_since(now_r).as_millis() as i32;
            base_timeout_ms.min(wait_ms.max(1))
        } else {
            base_timeout_ms
        };

        let guard = match conn.prepare_read() {
            Some(g) => g,
            None => {
                let _ = event_queue.dispatch_pending(&mut app);
                continue;
            }
        };

        let conn_fd = conn.as_fd().as_raw_fd();
        let mut pfds = [
            libc::pollfd {
                fd: conn_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wakeup_read_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: app.wallpaper_mgr.inotify_fd().unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: config_inotify_fd.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: hypr_socket2.as_ref().map(|s| s.as_raw_fd()).unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let poll_res =
            unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
        if poll_res > 0 {
            if (pfds[0].revents & libc::POLLIN) != 0 {
                let _ = guard.read();
            } else {
                drop(guard);
            }
            if (pfds[1].revents & libc::POLLIN) != 0 {
                drain_wakeup_pipe(wakeup_read_fd);
            }
            if (pfds[3].revents & libc::POLLIN) != 0 {
                if let Some(cfd) = config_inotify_fd {
                    if drain_config_inotify(cfd) {
                        app.reload_config(&conf_path);
                    }
                }
            }
            if (pfds[4].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                let mut layout_changed = false;
                let mut close_socket = (pfds[4].revents & (libc::POLLHUP | libc::POLLERR)) != 0;
                if let Some(ref mut sock) = hypr_socket2 {
                    use std::io::Read;
                    let mut tmp = [0u8; 4096];
                    loop {
                        match sock.read(&mut tmp) {
                            Ok(0) => {
                                close_socket = true;
                                break;
                            }
                            Ok(n) => {
                                if hypr_event_buf.len() < 65536 {
                                    hypr_event_buf.push_str(&String::from_utf8_lossy(&tmp[..n]));
                                }
                            }
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => {
                                close_socket = true;
                                break;
                            }
                        }
                    }
                    while let Some(pos) = hypr_event_buf.find('\n') {
                        let line = hypr_event_buf[..pos].trim_end_matches('\r').to_string();
                        hypr_event_buf.drain(..=pos);
                        if is_hyprland_layout_event(&line) {
                            layout_changed = true;
                        }
                    }
                }
                if close_socket {
                    hypr_socket2 = None;
                    hypr_event_buf.clear();
                }
                if layout_changed {
                    IslandWidget::invalidate_window_cache();
                    app.island.force_next_window_check();
                    app.dock.force_next_window_check();
                    app.clock.force_next_window_check();
                    app.todo.force_next_window_check();
                    app.control_center.force_next_window_check();
                    if !app.dock.is_compact {
                        app.dock.last_client_poll = Instant::now() - Duration::from_secs(60);
                        app.dock.poll_hyprland_clients();
                        app.dock.needs_redraw = true;
                    }
                }
            }
        } else {
            drop(guard);
        }

        let _ = event_queue.dispatch_pending(&mut app);
    }

    drop(cursor_rx);
    let _ = cursor_thread.join();

    unsafe {
        libc::close(wakeup_read_fd);
        libc::close(wakeup_write_fd);
        if let Some(cfd) = config_inotify_fd {
            libc::close(cfd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hyprland_layout_event_matching() {
        assert!(is_hyprland_layout_event("openwindow>>abc,1,kitty,Terminal"));
        assert!(is_hyprland_layout_event("closewindow>>abc"));
        assert!(is_hyprland_layout_event("workspace>>2"));
        assert!(is_hyprland_layout_event("workspacev2>>2,2"));
        assert!(is_hyprland_layout_event("activewindow>>kitty,Terminal"));
        assert!(is_hyprland_layout_event("movewindow>>abc,2"));
        assert!(is_hyprland_layout_event("fullscreen>>1"));
        assert!(!is_hyprland_layout_event("submap>>resize"));
        assert!(!is_hyprland_layout_event("configreloaded>>"));
    }

    #[test]
    fn test_hyprland_socket2_connects_nonblocking_with_mock_socket() {
        use std::io::Write;
        use std::os::unix::net::UnixListener;

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let dir = root
            .join("target")
            .join(format!("s2_{}", std::process::id()));
        let hypr_dir = dir.join("hypr").join("ms");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&hypr_dir).unwrap();

        let sock_path = hypr_dir.join(".socket2.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let orig_xdg = std::env::var("XDG_RUNTIME_DIR").ok();
        let orig_his = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        std::env::set_var("XDG_RUNTIME_DIR", &dir);
        std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", "ms");

        let stream = connect_hyprland_socket2();

        match orig_xdg {
            Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
        match orig_his {
            Some(v) => std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", v),
            None => std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE"),
        }

        let mut stream = stream.expect("Must connect to mock Hyprland socket2");
        let (mut server, _) = listener.accept().unwrap();
        server.write_all(b"workspace>>3\n").unwrap();

        let mut pfd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let res = unsafe { libc::poll(&mut pfd, 1, 1000) };
        assert!(res > 0 && (pfd.revents & libc::POLLIN) != 0);

        use std::io::Read;
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).unwrap();
        let msg = std::str::from_utf8(&buf[..n]).unwrap().trim();
        assert!(is_hyprland_layout_event(msg));

        drop(stream);
        drop(server);
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_pop_word_and_modifier_filter() {
        let mut s = "brave browser  ".to_string();
        TodoWidget::pop_word(&mut s);
        assert_eq!(s, "brave ");
        TodoWidget::pop_word(&mut s);
        assert_eq!(s, "");
        assert!(ShellApp::is_modifier_keysym(Keysym::Control_L));
        assert!(!ShellApp::is_modifier_keysym(Keysym::BackSpace));
    }
}
