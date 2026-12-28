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
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FpEvent {
    Ready,
    Match,
    NoMatch,
    Retry(&'static str),
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FpState {
    Off,
    Ready,
    Matched,
    Failed,
    Retry(&'static str),
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

fn fade_col(c: [u8; 4], alpha: f32) -> [u8; 4] {
    [c[0], c[1], c[2], (c[3] as f32 * alpha.clamp(0.0, 1.0)) as u8]
}

fn blend_px(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, col: [u8; 4], cov: f32) {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return;
    }
    let a = (col[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if a <= 0.004 {
        return;
    }
    let off = (y as usize * w as usize + x as usize) * 4;
    let inv = 1.0 - a;
    buf[off] = (buf[off] as f32 * inv + col[0] as f32 * a) as u8;
    buf[off + 1] = (buf[off + 1] as f32 * inv + col[1] as f32 * a) as u8;
    buf[off + 2] = (buf[off + 2] as f32 * inv + col[2] as f32 * a) as u8;
    buf[off + 3] = (buf[off + 3] as f32 * inv + 255.0 * a).min(255.0) as u8;
}

#[allow(clippy::too_many_arguments)]
fn draw_ring_arc(
    buf: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    start_ang: f32,
    sweep_ang: f32,
    col: [u8; 4],
) {
    if col[3] == 0 || sweep_ang <= 0.0 || radius <= 0.5 {
        return;
    }
    let pad = (radius + thickness + 2.0).ceil() as i32;
    let x0 = (cx as i32 - pad).max(0);
    let x1 = (cx as i32 + pad).min(w as i32 - 1);
    let y0 = (cy as i32 - pad).max(0);
    let y1 = (cy as i32 + pad).min(h as i32 - 1);
    let half_t = thickness * 0.5;
    let tau = std::f32::consts::TAU;
    let full = sweep_ang >= tau - 0.01;
    let start = start_ang.rem_euclid(tau);
    for y in y0..=y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let d = (dist - radius).abs() - half_t;
            if d > 1.0 {
                continue;
            }
            let radial_cov = (0.5 - d).clamp(0.0, 1.0);
            let cov = if full {
                radial_cov
            } else {
                let ang = dy.atan2(dx).rem_euclid(tau);
                let rel = (ang - start).rem_euclid(tau);
                if rel <= sweep_ang {
                    // Soft round cap fade at ends
                    let end_px = rel.min(sweep_ang - rel) * radius;
                    radial_cov * (end_px / 1.5).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            };
            if cov > 0.005 {
                blend_px(buf, w, h, x, y, col, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_fingerprint_badge(
    buf: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    t_sec: f32,
    fp_state: FpState,
    fp_event_age: f32,
    unlock_t: f32,
    base_ink: [u8; 4],
    alpha: f32,
) {
    if matches!(fp_state, FpState::Off) || alpha <= 0.01 {
        return;
    }
    let tau = std::f32::consts::TAU;
    let breath = (t_sec * 2.2).sin() * 0.5 + 0.5;
    let (ring_col, shake_x) = match fp_state {
        FpState::Matched => ([78, 224, 146, 255], 0.0),
        FpState::Failed => {
            let sh = if fp_event_age < 0.45 {
                (fp_event_age * 52.0).sin() * 9.0 * (1.0 - fp_event_age / 0.45)
            } else {
                0.0
            };
            ([255, 86, 78, 245], sh)
        }
        FpState::Retry(_) => ([255, 196, 82, 235], 0.0),
        _ => (base_ink, 0.0),
    };
    let fx = cx + shake_x;

    // Expanding biometric pulse halo
    let pulse_r = if matches!(fp_state, FpState::Matched) {
        24.0 + unlock_t * 36.0
    } else {
        24.0 + breath * 10.0
    };
    let pulse_a = if matches!(fp_state, FpState::Matched) {
        (1.0 - unlock_t) * 0.55 * alpha
    } else {
        (1.0 - breath) * 0.24 * alpha
    };
    draw_ring_arc(
        buf,
        w,
        h,
        fx,
        cy,
        pulse_r,
        1.6,
        0.0,
        tau,
        fade_col(ring_col, pulse_a),
    );

    // Subtle glass ring bezel
    draw_ring_arc(
        buf,
        w,
        h,
        fx,
        cy,
        24.0,
        1.3,
        0.0,
        tau,
        fade_col(ring_col, 0.34 * alpha),
    );

    // Rotating luminous radar sweep while waiting for finger
    if matches!(fp_state, FpState::Ready | FpState::Retry(_)) {
        draw_ring_arc(
            buf,
            w,
            h,
            fx,
            cy,
            24.0,
            2.1,
            t_sec * 2.8,
            1.65,
            fade_col(ring_col, 0.85 * alpha),
        );
    }

    if matches!(fp_state, FpState::Matched) {
        // Animated crisp checkmark inside ring on unlock
        let check_p = (fp_event_age / 0.22).clamp(0.0, 1.0);
        let p0 = (fx - 8.5, cy + 0.5);
        let p1 = (fx - 2.0, cy + 7.0);
        let p2 = (fx + 9.5, cy - 6.0);
        let col = fade_col(ring_col, alpha);
        let seg1 = (check_p * 2.0).clamp(0.0, 1.0);
        let mid = (p0.0 + (p1.0 - p0.0) * seg1, p0.1 + (p1.1 - p0.1) * seg1);
        UIFont::draw_segment(buf, w, h, p0, mid, 2.4, col);
        if check_p > 0.5 {
            let seg2 = ((check_p - 0.5) * 2.0).clamp(0.0, 1.0);
            let end = (p1.0 + (p2.0 - p1.0) * seg2, p1.1 + (p2.1 - p1.1) * seg2);
            UIFont::draw_segment(buf, w, h, p1, end, 2.4, col);
        }
    } else {
        // Procedural concentric fingerprint ridges with gentle shimmer
        let ridge_col = fade_col(ring_col, (0.72 + 0.22 * breath) * alpha);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 12.2, 1.6, 3.65, 2.55, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 12.2, 1.6, 0.28, 1.25, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 8.6, 1.6, 3.25, 3.10, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 8.6, 1.6, 0.48, 1.35, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 5.0, 1.6, 3.60, 2.75, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 5.0, 1.6, 0.55, 1.40, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.5, 1.9, 1.5, 4.10, 2.20, ridge_col);
    }
}

fn spawn_fingerprint_worker(
    username: String,
    stop: Arc<AtomicBool>,
    child_pid: Arc<AtomicU32>,
    tx: Sender<FpEvent>,
) {
    thread::spawn(move || {
        // Check if fprintd-list reports an enrolled finger for this user.
        let list_ok = Command::new("fprintd-list")
            .arg(&username)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .is_some_and(|out| {
                let s = String::from_utf8_lossy(&out.stdout);
                out.status.success() && s.contains(" - #")
            });
        if !list_ok || stop.load(Ordering::Relaxed) {
            let _ = tx.send(FpEvent::Unavailable);
            return;
        }
        let _ = tx.send(FpEvent::Ready);

        while !stop.load(Ordering::Relaxed) {
            let mut child = match Command::new("fprintd-verify")
                .arg(&username)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(_) => {
                    let _ = tx.send(FpEvent::Unavailable);
                    return;
                }
            };
            child_pid.store(child.id(), Ordering::Relaxed);
            let mut matched = false;
            let mut retry_delay_ms = 250u64;
            if let Some(stdout) = child.stdout.take() {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let l = line.trim();
                    if l.contains("verify-match") {
                        matched = true;
                        let _ = tx.send(FpEvent::Match);
                        break;
                    } else if l.contains("verify-no-match") {
                        retry_delay_ms = 850;
                        let _ = tx.send(FpEvent::NoMatch);
                    } else if l.contains("verify-swipe-too-short") {
                        let _ = tx.send(FpEvent::Retry("Swipe too short"));
                    } else if l.contains("verify-finger-not-centered") {
                        let _ = tx.send(FpEvent::Retry("Center finger"));
                    } else if l.contains("verify-remove-and-retry") {
                        let _ = tx.send(FpEvent::Retry("Lift and try again"));
                    } else if l.contains("verify-retry-scan") {
                        let _ = tx.send(FpEvent::Retry("Try again"));
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            child_pid.store(0, Ordering::Relaxed);
            if matched || stop.load(Ordering::Relaxed) {
                return;
            }
            let waited_end = Instant::now() + Duration::from_millis(retry_delay_ms);
            while Instant::now() < waited_end {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(40));
            }
        }
    });
}

fn kill_child_pid(pid: u32) {
    if pid > 0 {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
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
    unlock_started: Option<Instant>,
    fp_state: FpState,
    fp_event_at: Instant,
    fp_rx: Option<Receiver<FpEvent>>,
    fp_stop: Arc<AtomicBool>,
    fp_pid: Arc<AtomicU32>,
}

impl LockApp {
    fn begin_unlock(&mut self, via_fingerprint: bool) {
        if self.unlock_started.is_some() {
            return;
        }
        self.fp_stop.store(true, Ordering::Relaxed);
        kill_child_pid(self.fp_pid.swap(0, Ordering::Relaxed));
        if via_fingerprint {
            self.fp_state = FpState::Matched;
            self.fp_event_at = Instant::now();
        }
        self.failed_at = None;
        self.unlock_started = Some(Instant::now());
        self.dirty = true;
    }

    fn draw_all(&mut self) {
        let now = Local::now();
        let time_str = now.format("%-I:%M").to_string();
        let date_str = now.format("%A, %B %-d").to_string();
        let user_line = format!("{}@{}", self.username, self.hostname);
        let t_sec = self.start_time.elapsed().as_secs_f32();
        let enter_raw = (t_sec / 0.34).clamp(0.0, 1.0);
        let enter_t = ease_out_cubic(enter_raw);
        let unlock_raw = self
            .unlock_started
            .map(|u| (u.elapsed().as_secs_f32() / 0.34).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let unlock_t = ease_in_out_cubic(unlock_raw);
        let ui_alpha = (enter_t * (1.0 - unlock_t)).clamp(0.0, 1.0);
        let clock_dy = -20.0 * (1.0 - enter_t) - 24.0 * unlock_t;
        let pill_dy = 22.0 * (1.0 - enter_t) + 18.0 * unlock_t;
        let blur_mul = enter_t * (1.0 - unlock_t);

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
        let blur_radius = self.cfg.blur_radius * blur_mul;
        let accent = self.cfg.accent;
        let verifying = self.verifying;
        let caps = self.modifiers.caps_lock;
        let err_msg = self.error_msg;
        let fp_state = self.fp_state;
        let fp_event_age = self.fp_event_at.elapsed().as_secs_f32();
        let fp_alpha = if matches!(fp_state, FpState::Matched) {
            // Keep checkmark visible briefly as unlock starts
            (enter_t * (1.0 - (unlock_raw - 0.35).max(0.0) / 0.65)).clamp(0.0, 1.0)
        } else {
            ui_alpha
        };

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
            let ink = fade_col(
                if is_light {
                    [0, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                },
                ui_alpha,
            );
            let sub = fade_col(
                if is_light {
                    [0, 0, 0, 215]
                } else {
                    [255, 255, 255, 220]
                },
                ui_alpha,
            );
            let shadow = fade_col(
                if is_light {
                    [0, 0, 0, 0]
                } else {
                    [0, 0, 0, 110]
                },
                ui_alpha,
            );
            let fp_ink = if is_light {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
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
                cy - 150.0 + clock_dy,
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
                cy - 88.0 + clock_dy,
                84.0,
                ink,
                shadow,
                FontWeight::SemiBold,
            );

            // Password capsule text (centered inside 332×50 glass pill)
            let pill_w = 332.0f32;
            let pill_h = 50.0f32;
            let pill_x = cx - pill_w * 0.5 + shake_x;
            let pill_y = cy + 28.0 + pill_dy;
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
                    fade_col([255, 76, 68, 220], ui_alpha),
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

            let fp_cy = pill_y + pill_h + 62.0;
            draw_fingerprint_badge(
                &mut st.overlay_buf,
                w,
                h,
                cx,
                fp_cy,
                t_sec,
                fp_state,
                fp_event_age,
                unlock_t,
                fp_ink,
                fp_alpha,
            );

            let status_y = if matches!(fp_state, FpState::Off) {
                pill_y + pill_h + 24.0
            } else {
                fp_cy + 40.0
            };
            if show_err && !err_msg.is_empty() {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    err_msg,
                    cx,
                    status_y,
                    12.5,
                    fade_col([255, 110, 102, 245], ui_alpha),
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
                    status_y,
                    12.5,
                    fade_col([accent_ui[0], accent_ui[1], accent_ui[2], 245], ui_alpha),
                    shadow,
                    FontWeight::SemiBold,
                );
            } else if let FpState::Retry(hint) = fp_state {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    hint,
                    cx,
                    status_y,
                    12.5,
                    fade_col([255, 196, 82, 245], ui_alpha),
                    shadow,
                    FontWeight::SemiBold,
                );
            } else if matches!(fp_state, FpState::Ready) {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    "Touch sensor or enter password",
                    cx,
                    status_y,
                    12.0,
                    fade_col(sub, 0.85),
                    shadow,
                    FontWeight::Medium,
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
                let _ = if ui_alpha > 0.04 {
                    let pw_pill = GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::Capsule)
                        .bounds(pill_x / sw, pill_y / sh, pill_w / sw, pill_h / sh)
                        .curvature(20.0 * ui_alpha)
                        .bevel(12.0 * ui_alpha)
                        .refraction(16.0 * ui_alpha)
                        .dispersion(0.10 * ui_alpha)
                        .blur(blur_radius)
                        .specular(1.30 * ui_alpha)
                        .fresnel(0.68 * ui_alpha)
                        .rim_boost(1.18 * ui_alpha)
                        .style_mode(style_mode)
                        .tint(0.0, 0.0, 1.0, is_l)
                        .element_type(27.0);
                    renderer.render(&[backdrop, pw_pill])
                } else {
                    renderer.render(&[backdrop])
                };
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
        if self.verifying || self.unlock_started.is_some() {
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

    let fp_stop = Arc::new(AtomicBool::new(false));
    let fp_pid = Arc::new(AtomicU32::new(0));
    let (fp_tx, fp_rx) = mpsc::channel();
    spawn_fingerprint_worker(username.clone(), fp_stop.clone(), fp_pid.clone(), fp_tx);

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
        unlock_started: None,
        fp_state: FpState::Off,
        fp_event_at: Instant::now(),
        fp_rx: Some(fp_rx),
        fp_stop: fp_stop.clone(),
        fp_pid: fp_pid.clone(),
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
                    app.begin_unlock(false);
                } else {
                    app.failed_at = Some(Instant::now());
                    app.error_msg = "Incorrect password";
                    app.dirty = true;
                }
            }
        }
        while let Some(ev) = app.fp_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match ev {
                FpEvent::Ready => {
                    app.fp_state = FpState::Ready;
                    app.fp_event_at = Instant::now();
                }
                FpEvent::Match => {
                    app.begin_unlock(true);
                }
                FpEvent::NoMatch => {
                    app.fp_state = FpState::Failed;
                    app.fp_event_at = Instant::now();
                    app.failed_at = Some(Instant::now());
                    app.error_msg = "Fingerprint not recognized";
                }
                FpEvent::Retry(msg) => {
                    app.fp_state = FpState::Retry(msg);
                    app.fp_event_at = Instant::now();
                }
                FpEvent::Unavailable => {
                    app.fp_state = FpState::Off;
                    app.fp_rx = None;
                }
            }
            app.dirty = true;
        }
        // Reset Failed badge back to Ready after brief flash
        if matches!(app.fp_state, FpState::Failed | FpState::Retry(_))
            && app.fp_event_at.elapsed() > Duration::from_millis(1200)
        {
            app.fp_state = FpState::Ready;
            app.dirty = true;
        }
        if let Some(u) = app.unlock_started {
            if u.elapsed() >= Duration::from_millis(340) {
                app.unlocked = true;
                break;
            }
        }
        let entering = app.start_time.elapsed() < Duration::from_millis(360);
        let unlocking = app.unlock_started.is_some();
        let shaking = app
            .failed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(480));
        let fp_active = !matches!(app.fp_state, FpState::Off);
        if app.dirty || entering || unlocking || shaking || fp_active || !app.password.is_empty() {
            app.draw_all();
        }
        if queue.flush().is_err() {
            break;
        }
        if queue.dispatch_pending(&mut app).is_err() {
            break;
        }
        if let Some(guard) = queue.prepare_read() {
            use std::os::fd::AsRawFd;
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 0) };
            if ready > 0 {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
        if queue.dispatch_pending(&mut app).is_err() {
            break;
        }
        let sleep_ms = if entering || unlocking || shaking {
            16
        } else if fp_active {
            33
        } else {
            40
        };
        std::thread::sleep(Duration::from_millis(sleep_ms));
    }

    fp_stop.store(true, Ordering::Relaxed);
    kill_child_pid(fp_pid.swap(0, Ordering::Relaxed));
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
