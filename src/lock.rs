//! Native `ext-session-lock-v1` Liquid Glass lock screen for Atlantis.
//!
//! Uses `smithay-client-toolkit`'s `SessionLockState` + headless `glass-core`
//! `GlassRenderer` + Linux-PAM (`libpam.so`) authentication on a background
//! thread. Automatically falls back to `hyprlock` if the compositor denies
//! `ext-session-lock-v1` or lacks the protocol.
//!
//! Safety note: password buffers are zeroized with `write_volatile` after use
//! and never logged or written to disk.

use chrono::Local;
use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu};
use glass_platform::WallpaperManager;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
    SessionLockSurfaceConfigure,
};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_output, delegate_registry, delegate_seat,
    delegate_session_lock, registry_handlers,
};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_seat, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

const PAM_SUCCESS: c_int = 0;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: Option<
        unsafe extern "C" fn(
            num_msg: c_int,
            msg: *mut *const PamMessage,
            resp: *mut *mut PamResponse,
            appdata_ptr: *mut c_void,
        ) -> c_int,
    >,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
extern "C" {
    fn pam_start(
        service_name: *const c_char,
        user: *const c_char,
        pam_conversation: *const PamConv,
        pamh: *mut *mut c_void,
    ) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, pam_status: c_int) -> c_int;
}

unsafe extern "C" fn pam_conv_cb(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return 19; // PAM_CONV_ERR
    }
    let pw = CStr::from_ptr(appdata_ptr as *const c_char);
    let replies =
        libc::calloc(num_msg as usize, std::mem::size_of::<PamResponse>()) as *mut PamResponse;
    if replies.is_null() {
        return 5; // PAM_BUF_ERR
    }
    for i in 0..(num_msg as isize) {
        let m = *msg.offset(i);
        if m.is_null() {
            continue;
        }
        let style = (*m).msg_style;
        if style == PAM_PROMPT_ECHO_OFF || style == PAM_PROMPT_ECHO_ON {
            let dup = libc::strdup(pw.as_ptr());
            if dup.is_null() {
                for j in 0..i {
                    let prev = (*replies.offset(j)).resp;
                    if !prev.is_null() {
                        libc::free(prev as *mut c_void);
                    }
                }
                libc::free(replies as *mut c_void);
                return 5; // PAM_BUF_ERR
            }
            (*replies.offset(i)).resp = dup;
        }
    }
    *resp = replies;
    PAM_SUCCESS
}

fn read_battery_badge() -> Option<String> {
    let dir = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("BAT") {
            continue;
        }
        let p = entry.path();
        let cap = std::fs::read_to_string(p.join("capacity"))
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()?;
        let status = std::fs::read_to_string(p.join("status"))
            .unwrap_or_default()
            .trim()
            .to_string();
        return Some(if status.eq_ignore_ascii_case("Charging") {
            format!("+{cap}%")
        } else {
            format!("{cap}%")
        });
    }
    None
}

fn pick_pam_service() -> &'static str {
    for name in ["hyprlock", "login", "system-auth", "passwd"] {
        if std::path::Path::new(&format!("/etc/pam.d/{name}")).exists() {
            return name;
        }
    }
    "login"
}

fn zeroize_string(s: &mut String) {
    let bytes = unsafe { s.as_bytes_mut() };
    for b in bytes.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

/// Verify `username` + `password` via Linux-PAM (`libpam.so`).
pub fn verify_password_pam(username: &str, mut password: String) -> bool {
    let service = pick_pam_service();
    let Ok(c_svc) = CString::new(service) else {
        zeroize_string(&mut password);
        return false;
    };
    let Ok(c_user) = CString::new(username) else {
        zeroize_string(&mut password);
        return false;
    };
    let mut pw_bytes = password.into_bytes();
    pw_bytes.push(0);
    let conv = PamConv {
        conv: Some(pam_conv_cb),
        appdata_ptr: pw_bytes.as_ptr() as *mut c_void,
    };
    let ok = unsafe {
        let mut handle: *mut c_void = std::ptr::null_mut();
        let rc = pam_start(c_svc.as_ptr(), c_user.as_ptr(), &conv, &mut handle);
        if rc != PAM_SUCCESS || handle.is_null() {
            false
        } else {
            let auth_rc = pam_authenticate(handle, 0);
            pam_end(handle, auth_rc);
            auth_rc == PAM_SUCCESS
        }
    };
    for b in pw_bytes.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    ok
}

fn fallback_hyprlock() -> i32 {
    if let Ok(st) = Command::new("hyprlock").status() {
        st.code().unwrap_or(0)
    } else {
        eprintln!("atlantis lock: ext-session-lock-v1 unavailable and hyprlock not found");
        1
    }
}

struct LockWindowHandle {
    surface: wl_surface::WlSurface,
    display: *mut c_void,
}

unsafe impl Send for LockWindowHandle {}
unsafe impl Sync for LockWindowHandle {}

impl HasWindowHandle for LockWindowHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap();
        let handle = WaylandWindowHandle::new(ptr);
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(handle))) }
    }
}

impl HasDisplayHandle for LockWindowHandle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.display).unwrap();
        let handle = WaylandDisplayHandle::new(ptr);
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(handle))) }
    }
}

struct LockSurfaceState {
    _lock_surface: SessionLockSurface,
    renderer: Option<GlassRenderer>,
    width: u32,
    height: u32,
    overlay_buf: Vec<u8>,
    is_light: bool,
    wallpaper_crop: Option<Vec<u8>>,
}

struct LockConfig {
    style_mode: f32,
    theme_mode: u32,
    blur_radius: f32,
    accent: [u8; 3],
}

impl LockConfig {
    fn load() -> Self {
        let mut cfg = Self {
            style_mode: 2.0,
            theme_mode: 0,
            blur_radius: 4.0,
            accent: [18, 108, 224],
        };
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.config/atlantis/config.json");
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(s) = val.get("style_mode").and_then(|v| v.as_f64()) {
                    cfg.style_mode = s as f32;
                }
                if let Some(t) = val.get("theme_mode").and_then(|v| v.as_u64()) {
                    cfg.theme_mode = t as u32;
                }
                if let Some(b) = val.get("blur_radius").and_then(|v| v.as_f64()) {
                    cfg.blur_radius = (b as f32).max(2.0);
                }
                if let Some(arr) = val.get("accent_color").and_then(|v| v.as_array()) {
                    if arr.len() >= 3 {
                        cfg.accent = [
                            arr[0].as_u64().unwrap_or(18) as u8,
                            arr[1].as_u64().unwrap_or(108) as u8,
                            arr[2].as_u64().unwrap_or(224) as u8,
                        ];
                    }
                }
            }
        }
        cfg
    }
}

struct LockApp {
    registry_state: RegistryState,
    compositor_state: CompositorState,
    output_state: OutputState,
    seat_state: SeatState,
    session_lock_state: SessionLockState,
    gpu: SharedGpu,
    display_ptr: *mut c_void,
    wallpaper: Option<Vec<u8>>,
    cfg: LockConfig,
    font: QuicksandFont,

    lock: Option<SessionLock>,
    surfaces: Vec<LockSurfaceState>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    modifiers: Modifiers,

    username: String,
    hostname: String,
    password: String,
    verifying: bool,
    auth_rx: Option<Receiver<bool>>,
    failed_at: Option<Instant>,
    error_msg: &'static str,

    locked: bool,
    finished: bool,
    unlocked: bool,
    dirty: bool,
    start_time: Instant,
}

impl LockApp {
    fn draw_all(&mut self) {
        let now = Local::now();
        let time_str = now.format("%-I:%M").to_string();
        let date_str = now.format("%A, %B %-d").to_string();
        let user_line = format!("{}@{}", self.username, self.hostname);
        let shake_x = self
            .failed_at
            .map(|t| {
                let s = t.elapsed().as_secs_f32();
                if s < 0.45 {
                    (s * 54.0).sin() * 14.0 * (1.0 - s / 0.45)
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0);
        let show_err = self
            .failed_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        let pw_dots = "•".repeat(self.password.chars().count().min(32));
        let blink_on = (self.start_time.elapsed().as_millis() / 520).is_multiple_of(2);
        let theme_mode = self.cfg.theme_mode;
        let style_mode = self.cfg.style_mode;
        let blur_radius = self.cfg.blur_radius;
        let accent = self.cfg.accent;
        let verifying = self.verifying;
        let caps = self.modifiers.caps_lock;
        let err_msg = self.error_msg;

        for st in &mut self.surfaces {
            let w = st.width;
            let h = st.height;
            if w == 0 || h == 0 {
                continue;
            }
            let req = (w * h * 4) as usize;
            if st.overlay_buf.len() != req {
                st.overlay_buf.resize(req, 0);
            }
            st.overlay_buf.fill(0);

            let is_light = match theme_mode {
                1 => false,
                2 => true,
                _ => st.is_light,
            };
            let ink = if is_light {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            };
            let sub = if is_light {
                [0, 0, 0, 215]
            } else {
                [255, 255, 255, 220]
            };
            let shadow = if is_light {
                [0, 0, 0, 0]
            } else {
                [0, 0, 0, 110]
            };
            let accent_ui = if accent == [0, 0, 0] {
                if is_light {
                    [0, 0, 0]
                } else {
                    [255, 255, 255]
                }
            } else {
                accent
            };
            let cx = w as f32 * 0.5;
            let cy = h as f32 * 0.5;

            // Giant optical clock & date
            self.font.draw_text_centered(
                &mut st.overlay_buf,
                w,
                h,
                &date_str,
                cx,
                cy - 150.0,
                19.0,
                sub,
                shadow,
                FontWeight::Medium,
            );
            self.font.draw_text_centered(
                &mut st.overlay_buf,
                w,
                h,
                &time_str,
                cx,
                cy - 88.0,
                84.0,
                ink,
                shadow,
                FontWeight::SemiBold,
            );

            // Password capsule text (centered inside 332×50 glass pill)
            let pill_w = 332.0f32;
            let pill_h = 50.0f32;
            let pill_x = cx - pill_w * 0.5 + shake_x;
            let pill_y = cy + 28.0;
            let pill_cy = pill_y + pill_h * 0.5;

            if show_err {
                UIFont::draw_rounded_rect_stroke(
                    &mut st.overlay_buf,
                    w,
                    h,
                    cx + shake_x,
                    pill_cy,
                    pill_w * 0.5,
                    pill_h * 0.5,
                    25.0,
                    1.6,
                    [255, 76, 68, 220],
                );
            }
            if verifying {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    "Verifying...",
                    cx + shake_x,
                    pill_cy,
                    14.5,
                    sub,
                    [0, 0, 0, 0],
                    FontWeight::Medium,
                );
            } else if pw_dots.is_empty() {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    "Enter password",
                    cx + shake_x,
                    pill_cy,
                    14.5,
                    sub,
                    [0, 0, 0, 0],
                    FontWeight::Medium,
                );
            } else {
                let end_x = self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    &pw_dots,
                    cx + shake_x,
                    pill_cy,
                    18.0,
                    ink,
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
                if blink_on {
                    UIFont::draw_rounded_rect_fill(
                        &mut st.overlay_buf,
                        w,
                        h,
                        end_x + 4.0,
                        pill_cy,
                        1.0,
                        10.0,
                        1.0,
                        ink,
                    );
                }
            }

            if show_err && !err_msg.is_empty() {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    err_msg,
                    cx,
                    pill_y + pill_h + 24.0,
                    12.5,
                    [255, 110, 102, 245],
                    shadow,
                    FontWeight::SemiBold,
                );
            } else if caps {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    "Caps Lock is on",
                    cx,
                    pill_y + pill_h + 24.0,
                    12.5,
                    [accent_ui[0], accent_ui[1], accent_ui[2], 245],
                    shadow,
                    FontWeight::SemiBold,
                );
            }

            // Bottom user/host identity pill
            let id_y = h as f32 - 44.0;
            self.font.draw_text_centered(
                &mut st.overlay_buf,
                w,
                h,
                &user_line,
                cx,
                id_y,
                12.5,
                sub,
                shadow,
                FontWeight::Medium,
            );
            // Submit arrow circle inside right end of password pill when typing
            if !pw_dots.is_empty() && !verifying {
                let ax = pill_x + pill_w - 24.0;
                UIFont::draw_rounded_rect_fill(
                    &mut st.overlay_buf,
                    w,
                    h,
                    ax,
                    pill_cy,
                    15.0,
                    15.0,
                    15.0,
                    [accent_ui[0], accent_ui[1], accent_ui[2], 235],
                );
                let a_ink = crate::theme::contrast_ink(accent_ui);
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    ">",
                    ax + 0.5,
                    pill_cy,
                    13.5,
                    a_ink,
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
            }
            // Top-right battery status pill (zero subprocess)
            if let Some(bat) = read_battery_badge() {
                let bw = self.font.measure_text(&bat, 12.0, FontWeight::SemiBold) + 20.0;
                let bx = w as f32 - 28.0 - bw * 0.5;
                UIFont::draw_rounded_rect_fill(
                    &mut st.overlay_buf,
                    w,
                    h,
                    bx,
                    28.0,
                    bw * 0.5,
                    12.5,
                    12.5,
                    if is_light {
                        [0, 0, 0, 8]
                    } else {
                        [255, 255, 255, 8]
                    },
                );
                UIFont::draw_rounded_rect_stroke(
                    &mut st.overlay_buf,
                    w,
                    h,
                    bx,
                    28.0,
                    bw * 0.5,
                    12.5,
                    12.5,
                    1.0,
                    if is_light {
                        [0, 0, 0, 42]
                    } else {
                        [255, 255, 255, 62]
                    },
                );
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    &bat,
                    bx,
                    28.0,
                    12.0,
                    ink,
                    [0, 0, 0, 0],
                    FontWeight::SemiBold,
                );
            }

            if let Some(renderer) = &mut st.renderer {
                renderer.update_overlay(w, h, &st.overlay_buf);
                let is_l = if is_light { 1.0 } else { 0.0 };
                let sw = w as f32;
                let sh = h as f32;
                let backdrop = GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::RoundedRectangle { radius: 0.0 })
                    .bounds(0.0, 0.0, 1.0, 1.0)
                    .blur(blur_radius)
                    .style_mode(style_mode.max(1.0))
                    .tint(0.0, 0.0, 1.0, is_l)
                    .element_type(27.0);
                let pw_pill = GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::Capsule)
                    .bounds(pill_x / sw, pill_y / sh, pill_w / sw, pill_h / sh)
                    .curvature(20.0)
                    .bevel(12.0)
                    .refraction(16.0)
                    .dispersion(0.10)
                    .blur(blur_radius)
                    .specular(1.30)
                    .fresnel(0.68)
                    .rim_boost(1.18)
                    .style_mode(style_mode)
                    .tint(0.0, 0.0, 1.0, is_l)
                    .element_type(27.0);
                let _ = renderer.render(&[backdrop, pw_pill]);
            }
        }
        self.dirty = false;
    }

    fn submit_password(&mut self) {
        if self.verifying || self.password.is_empty() {
            return;
        }
        self.verifying = true;
        self.failed_at = None;
        self.dirty = true;
        let user = self.username.clone();
        let pw = std::mem::take(&mut self.password);
        let (tx, rx) = mpsc::channel();
        self.auth_rx = Some(rx);
        thread::spawn(move || {
            let ok = verify_password_pam(&user, pw);
            let _ = tx.send(ok);
        });
    }
}

impl ProvidesRegistryState for LockApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl CompositorHandler for LockApp {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
}

impl OutputHandler for LockApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl SeatHandler for LockApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kb) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(kb);
            }
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Keyboard {
            if let Some(kb) = self.keyboard.take() {
                kb.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for LockApp {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.modifiers = Modifiers::default();
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if self.verifying {
            return;
        }
        match event.keysym {
            Keysym::Return | Keysym::ISO_Enter | Keysym::KP_Enter => self.submit_password(),
            Keysym::BackSpace => {
                if self.modifiers.ctrl {
                    zeroize_string(&mut self.password);
                } else {
                    self.password.pop();
                }
                self.dirty = true;
            }
            Keysym::Escape => {
                zeroize_string(&mut self.password);
                self.dirty = true;
            }
            Keysym::u | Keysym::U if self.modifiers.ctrl => {
                zeroize_string(&mut self.password);
                self.dirty = true;
            }
            _ => {
                if self.modifiers.ctrl || self.modifiers.alt || self.modifiers.logo {
                    return;
                }
                if let Some(txt) = &event.utf8 {
                    for ch in txt.chars() {
                        if !ch.is_control() {
                            self.password.push(ch);
                            self.dirty = true;
                        }
                    }
                }
            }
        }
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
    ) {
        self.modifiers = modifiers;
        self.dirty = true;
    }
}

impl SessionLockHandler for LockApp {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.locked = true;
        self.dirty = true;
    }
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.finished = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let w = configure.new_size.0.max(1);
        let h = configure.new_size.1.max(1);
        if let Some(st) = self
            .surfaces
            .iter_mut()
            .find(|s| s._lock_surface.wl_surface().id() == surface.wl_surface().id())
        {
            st.width = w;
            st.height = h;
            if let Some(r) = &mut st.renderer {
                r.resize(w, h);
            } else {
                let handle = Arc::new(LockWindowHandle {
                    surface: surface.wl_surface().clone(),
                    display: self.display_ptr,
                });
                if let Ok(mut r) = self.gpu.create_renderer(handle, w, h) {
                    if let Some(wp) = &self.wallpaper {
                        let crop = WallpaperManager::get_wallpaper_crop(wp, 0, 0, w, h);
                        st.is_light = WallpaperManager::is_buffer_light(&crop);
                        r.update_background(w, h, &crop);
                        st.wallpaper_crop = Some(crop);
                    }
                    st.renderer = Some(r);
                }
            }
            self.dirty = true;
        }
    }
}

delegate_compositor!(LockApp);
delegate_output!(LockApp);
delegate_seat!(LockApp);
delegate_keyboard!(LockApp);
delegate_session_lock!(LockApp);
delegate_registry!(LockApp);

pub fn check_pam_status() -> i32 {
    let svc = pick_pam_service();
    let user = std::env::var("USER").unwrap_or_else(|_| "unknown".into());
    println!("PAM service: /etc/pam.d/{svc}\nUser: {user}");
    0
}

pub fn run_lock_screen() -> i32 {
    let Ok(conn) = Connection::connect_to_env() else {
        return fallback_hyprlock();
    };
    let display_ptr = conn.display().id().as_ptr() as *mut c_void;
    let Ok((globals, mut queue)) = registry_queue_init::<LockApp>(&conn) else {
        return fallback_hyprlock();
    };
    let qh = queue.handle();
    let registry_state = RegistryState::new(&globals);
    let compositor_state = match CompositorState::bind(&globals, &qh) {
        Ok(c) => c,
        Err(_) => return fallback_hyprlock(),
    };
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);
    let session_lock_state = SessionLockState::new(&globals, &qh);

    let gpu = match pollster::block_on(SharedGpu::new()) {
        Ok(g) => g,
        Err(_) => return fallback_hyprlock(),
    };

    let mut wp_mgr = WallpaperManager::new();
    let _ = wp_mgr.check_update();
    let wallpaper = wp_mgr.cached_buffer().map(|b| b.to_vec());
    wp_mgr.release_full_buffer();

    let username = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let hostname = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "linux".into());

    let mut app = LockApp {
        registry_state,
        compositor_state,
        output_state,
        seat_state,
        session_lock_state,
        gpu,
        display_ptr,
        wallpaper,
        cfg: LockConfig::load(),
        font: QuicksandFont::new(),
        lock: None,
        surfaces: Vec::new(),
        keyboard: None,
        modifiers: Modifiers::default(),
        username,
        hostname,
        password: String::new(),
        verifying: false,
        auth_rx: None,
        failed_at: None,
        error_msg: "",
        locked: false,
        finished: false,
        unlocked: false,
        dirty: true,
        start_time: Instant::now(),
    };

    if queue.roundtrip(&mut app).is_err() {
        return fallback_hyprlock();
    }

    let lock = match app.session_lock_state.lock(&qh) {
        Ok(l) => l,
        Err(_) => return fallback_hyprlock(),
    };
    let outputs: Vec<wl_output::WlOutput> = app.output_state.outputs().collect();
    if outputs.is_empty() {
        return fallback_hyprlock();
    }
    for out in outputs {
        let surf = app.compositor_state.create_surface(&qh);
        let ls = lock.create_lock_surface(surf, &out, &qh);
        app.surfaces.push(LockSurfaceState {
            _lock_surface: ls,
            renderer: None,
            width: 0,
            height: 0,
            overlay_buf: Vec::new(),
            is_light: false,
            wallpaper_crop: None,
        });
    }
    app.lock = Some(lock);

    while !app.finished && !app.unlocked {
        if let Some(rx) = &app.auth_rx {
            if let Ok(ok) = rx.try_recv() {
                app.auth_rx = None;
                app.verifying = false;
                if ok {
                    app.unlocked = true;
                    break;
                } else {
                    app.failed_at = Some(Instant::now());
                    app.error_msg = "Incorrect password";
                    app.dirty = true;
                }
            }
        }
        let shaking = app
            .failed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(480));
        if app.dirty || shaking || !app.password.is_empty() {
            app.draw_all();
        }
        if queue.flush().is_err() {
            break;
        }
        if queue.roundtrip(&mut app).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(if shaking { 16 } else { 40 }));
    }

    let fell_back = app.finished && !app.locked;
    zeroize_string(&mut app.password);
    drop(app.surfaces);
    drop(app.lock);
    let _ = conn.roundtrip();
    if fell_back {
        return fallback_hyprlock();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeroize_clears_string() {
        let mut s = String::from("hunter2");
        zeroize_string(&mut s);
        assert!(s.is_empty());
    }

    #[test]
    fn pick_pam_service_returns_known_name() {
        let svc = pick_pam_service();
        assert!(["hyprlock", "login", "system-auth", "passwd"].contains(&svc));
    }
}
