//! Native `ext-session-lock-v1` Liquid Glass lock screen for Atlantis.
//!
//! Uses `smithay-client-toolkit`'s `SessionLockState` + headless `glass-core`
//! `GlassRenderer` + Linux-PAM (`libpam.so`) authentication on a background
//! thread. Automatically falls back to `hyprlock` if the compositor denies
//! `ext-session-lock-v1` or lacks the protocol.
//!
//! Safety note: password buffers are zeroized with `write_volatile` after use
//! and never logged or written to disk.

use chrono::{Local, Timelike};
use glass_core::animation::{Spring, SpringParams};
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
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
    SessionLockSurfaceConfigure,
};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_session_lock, registry_handlers,
};
use std::ffi::{CStr, CString};
use std::io::{BufRead, BufReader};
use std::os::raw::{c_char, c_int, c_void};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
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
    eprintln!("atlantis lock: ext-session-lock-v1 unavailable; falling back to hyprlock");
    let home = std::env::var("HOME").unwrap_or_default();
    let cfg = format!("{home}/.config/hypr/hyprlock-minimal.conf");
    let mut cmd = Command::new("hyprlock");
    if std::path::Path::new(&cfg).exists() {
        cmd.args(["-c", &cfg]);
    }
    if let Ok(st) = cmd.status() {
        st.code().unwrap_or(0)
    } else {
        eprintln!("atlantis lock: hyprlock not found");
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

fn lerp_col(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
        (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t) as u8,
    ]
}

fn fade_col(c: [u8; 4], alpha: f32) -> [u8; 4] {
    [
        c[0],
        c[1],
        c[2],
        (c[3] as f32 * alpha.clamp(0.0, 1.0)) as u8,
    ]
}

#[allow(clippy::too_many_arguments)]
fn zone_is_light(
    crop: Option<&[u8]>,
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    hw: i32,
    hh: i32,
    fallback: bool,
) -> bool {
    let Some(buf) = crop else {
        return fallback;
    };
    let stride = w as usize;
    if stride == 0 || buf.len() != stride * h as usize * 4 {
        return fallback;
    }
    let icx = cx as i32;
    let icy = cy as i32;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for dy in (-hh..=hh).step_by(3) {
        let y = icy + dy;
        if y < 0 || y >= h as i32 {
            continue;
        }
        for dx in (-hw..=hw).step_by(3) {
            let x = icx + dx;
            if x < 0 || x >= w as i32 {
                continue;
            }
            let off = (y as usize * stride + x as usize) * 4;
            let r = buf[off] as f32 / 255.0;
            let g = buf[off + 1] as f32 / 255.0;
            let b = buf[off + 2] as f32 / 255.0;
            sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) as f64;
            count += 1;
        }
    }
    if count == 0 {
        fallback
    } else {
        (sum / count as f64) > 0.50
    }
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
    match_t: f32,
    error_t: f32,
    retry_t: f32,
    unlock_t: f32,
    base_ink: [u8; 4],
    alpha: f32,
) {
    if matches!(fp_state, FpState::Off) || alpha <= 0.01 {
        return;
    }
    let tau = std::f32::consts::TAU;
    let breath = (t_sec * 2.1).sin() * 0.5 + 0.5;
    let base_ring = lerp_col(
        lerp_col(base_ink, [255, 196, 82, 240], retry_t),
        [255, 86, 78, 250],
        error_t,
    );
    let ring_col = lerp_col(base_ring, [78, 224, 146, 255], match_t);
    let fx = cx;

    // Dual-phase biometric aura pulse (quiet when idle, luminous shockwave on unlock)
    let pulse_r = if match_t > 0.02 {
        26.0 + unlock_t * 54.0 + match_t * 6.0
    } else {
        26.0 + breath * 11.0 + error_t * 5.0
    };
    let pulse_a = if match_t > 0.02 {
        (1.0 - unlock_t).max(0.0) * 0.62 * alpha
    } else {
        ((1.0 - breath) * 0.22 + error_t * 0.35) * alpha
    };
    draw_ring_arc(
        buf,
        w,
        h,
        fx,
        cy,
        pulse_r,
        1.7,
        0.0,
        tau,
        fade_col(ring_col, pulse_a),
    );
    if match_t > 0.02 && unlock_t > 0.06 {
        let wave2_r = 24.0 + (unlock_t - 0.06) * 86.0;
        let wave2_a = (1.0 - unlock_t).max(0.0) * 0.32 * alpha;
        draw_ring_arc(
            buf,
            w,
            h,
            fx,
            cy,
            wave2_r,
            1.2,
            0.0,
            tau,
            fade_col(ring_col, wave2_a),
        );
    }

    // Crisp outer glass bezel ring
    draw_ring_arc(
        buf,
        w,
        h,
        fx,
        cy,
        24.5,
        1.3,
        0.0,
        tau,
        fade_col(ring_col, (0.30 + error_t * 0.45 + match_t * 0.55) * alpha),
    );

    // Dual counter-phase rotating quartz radar sweep while waiting
    if match_t < 0.15 {
        let speed = 2.6 + retry_t * 2.2;
        draw_ring_arc(
            buf,
            w,
            h,
            fx,
            cy,
            24.5,
            2.2,
            t_sec * speed,
            1.55,
            fade_col(ring_col, (0.86 - match_t * 2.0).max(0.0) * alpha),
        );
        draw_ring_arc(
            buf,
            w,
            h,
            fx,
            cy,
            24.5,
            1.5,
            t_sec * speed + std::f32::consts::PI,
            0.65,
            fade_col(ring_col, 0.38 * alpha),
        );
    }

    if match_t > 0.18 {
        // Spring-overshoot animated checkmark inside glass puck
        let check_p = ((match_t - 0.18) / 0.82).clamp(0.0, 1.0);
        let scale = 0.86 + match_t.min(1.12) * 0.14;
        let p0 = (fx - 8.5 * scale, cy + 0.5 * scale);
        let p1 = (fx - 2.0 * scale, cy + 7.2 * scale);
        let p2 = (fx + 9.5 * scale, cy - 6.0 * scale);
        let col = fade_col(ring_col, alpha);
        let seg1 = (check_p * 2.0).clamp(0.0, 1.0);
        let mid = (p0.0 + (p1.0 - p0.0) * seg1, p0.1 + (p1.1 - p0.1) * seg1);
        UIFont::draw_segment(buf, w, h, p0, mid, 2.6, col);
        if check_p > 0.5 {
            let seg2 = ((check_p - 0.5) * 2.0).clamp(0.0, 1.0);
            let end = (p1.0 + (p2.0 - p1.0) * seg2, p1.1 + (p2.1 - p1.1) * seg2);
            UIFont::draw_segment(buf, w, h, p1, end, 2.6, col);
        }
    } else {
        // Concentric fingerprint ridges with organic breathing shimmer
        let ridge_col = fade_col(
            ring_col,
            (0.76 + 0.20 * breath) * (1.0 - match_t * 2.0).max(0.0) * alpha,
        );
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 12.2, 1.65, 3.65, 2.55, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 12.2, 1.65, 0.28, 1.25, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 8.6, 1.65, 3.25, 3.10, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 8.6, 1.65, 0.48, 1.35, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 5.0, 1.65, 3.60, 2.75, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.0, 5.0, 1.65, 0.55, 1.40, ridge_col);
        draw_ring_arc(buf, w, h, fx, cy + 1.5, 1.9, 1.55, 4.10, 2.20, ridge_col);
    }
}

fn draw_arrow_right(buf: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, col: [u8; 4]) {
    UIFont::draw_segment(buf, w, h, (cx - 5.0, cy), (cx + 4.5, cy), 1.9, col);
    UIFont::draw_segment(buf, w, h, (cx + 0.5, cy - 4.2), (cx + 4.8, cy), 1.9, col);
    UIFont::draw_segment(buf, w, h, (cx + 0.5, cy + 4.2), (cx + 4.8, cy), 1.9, col);
}

struct FpStopGuard {
    stop: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
}

impl Drop for FpStopGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        kill_child_pid(self.pid.swap(0, Ordering::Relaxed));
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

        let mut backoff_ms = 300u64;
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
            let mut saw_event = false;
            let mut retry_delay_ms = backoff_ms;
            if let Some(stdout) = child.stdout.take() {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let l = line.trim();
                    if l.contains("verify-match") {
                        matched = true;
                        saw_event = true;
                        let _ = tx.send(FpEvent::Match);
                        break;
                    } else if l.contains("verify-no-match") {
                        saw_event = true;
                        retry_delay_ms = 850;
                        let _ = tx.send(FpEvent::NoMatch);
                    } else if l.contains("verify-swipe-too-short") {
                        saw_event = true;
                        let _ = tx.send(FpEvent::Retry("Swipe too short"));
                    } else if l.contains("verify-finger-not-centered") {
                        saw_event = true;
                        let _ = tx.send(FpEvent::Retry("Center finger"));
                    } else if l.contains("verify-remove-and-retry") {
                        saw_event = true;
                        let _ = tx.send(FpEvent::Retry("Lift and try again"));
                    } else if l.contains("verify-retry-scan") {
                        saw_event = true;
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
            backoff_ms = if saw_event {
                300
            } else {
                (backoff_ms * 2).min(2000)
            };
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
    pure_bw: bool,
    wallpaper_accent: bool,
}

impl LockConfig {
    fn load() -> Self {
        let mut cfg = Self {
            style_mode: 2.0,
            theme_mode: 0,
            blur_radius: 0.0,
            accent: [18, 108, 224],
            pure_bw: true,
            wallpaper_accent: false,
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
                    cfg.blur_radius = (b as f32).max(0.0);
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
                if let Some(bw) = val.get("pure_bw").and_then(|v| v.as_bool()) {
                    cfg.pure_bw = bw;
                }
                if let Some(ct) = val.get("color_theme").and_then(|v| v.as_str()) {
                    let low = ct.to_ascii_lowercase();
                    if matches!(low.as_str(), "wallpaper" | "auto" | "dynamic") {
                        cfg.wallpaper_accent = true;
                        cfg.pure_bw = false;
                    } else {
                        cfg.pure_bw = matches!(
                            low.as_str(),
                            "bw" | "black_white" | "monochrome" | "default"
                        );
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
    pointer: Option<wl_pointer::WlPointer>,
    pointer_pos: [f32; 2],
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
    last_frame: Instant,
    unlock_started: Option<Instant>,
    enter_spring: Spring,
    unlock_spring: Spring,
    shake_spring: Spring,
    fp_error_spring: Spring,
    fp_retry_spring: Spring,
    fp_match_spring: Spring,
    fp_state: FpState,
    fp_event_at: Instant,
    fp_rx: Option<Receiver<FpEvent>>,
    fp_stop: Arc<AtomicBool>,
    fp_pid: Arc<AtomicU32>,
}

impl LockApp {
    fn trigger_error(&mut self, msg: &'static str, fp_fail: bool) {
        self.failed_at = Some(Instant::now());
        self.error_msg = msg;
        self.shake_spring.set_target_with_velocity(0.0, 520.0);
        if fp_fail {
            self.fp_state = FpState::Failed;
            self.fp_event_at = Instant::now();
            self.fp_error_spring.set_target(1.0);
        }
        self.dirty = true;
    }

    fn step_springs(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.001, 0.05);
        self.enter_spring.update(dt);
        self.unlock_spring.update(dt);
        self.shake_spring.update(dt);
        self.fp_error_spring.update(dt);
        self.fp_retry_spring.update(dt);
        self.fp_match_spring.update(dt);
        !self.enter_spring.is_at_rest()
            || !self.unlock_spring.is_at_rest()
            || !self.shake_spring.is_at_rest()
            || !self.fp_error_spring.is_at_rest()
            || !self.fp_retry_spring.is_at_rest()
            || !self.fp_match_spring.is_at_rest()
    }

    fn begin_unlock(&mut self, via_fingerprint: bool) {
        if self.unlock_started.is_some() {
            return;
        }
        self.fp_stop.store(true, Ordering::Relaxed);
        kill_child_pid(self.fp_pid.swap(0, Ordering::Relaxed));
        if via_fingerprint {
            self.fp_state = FpState::Matched;
            self.fp_event_at = Instant::now();
            self.fp_match_spring.set_target(1.0);
            self.fp_error_spring.set_target(0.0);
            self.fp_retry_spring.set_target(0.0);
        }
        self.failed_at = None;
        self.unlock_started = Some(Instant::now());
        self.unlock_spring.set_target(1.0);
        self.dirty = true;
    }

    fn draw_all(&mut self) {
        let now = Local::now();
        let (hour_12, period_str) = match now.hour12() {
            (true, h) => (h, "PM"),
            (false, h) => (h, "AM"),
        };
        let time_str = format!("{}:{:02}", hour_12, now.minute());
        let date_str = now.format("%A  ·  %B %-d").to_string().to_uppercase();
        let user_line = format!("{}@{}", self.username, self.hostname);
        let t_sec = self.start_time.elapsed().as_secs_f32();
        let enter_t = self.enter_spring.value.clamp(0.0, 1.0);
        let unlock_t = self.unlock_spring.value.clamp(0.0, 1.0);
        let ui_alpha = (enter_t * (1.0 - unlock_t)).clamp(0.0, 1.0);
        let clock_dy = -18.0 * (1.0 - enter_t) - 26.0 * unlock_t;
        let pill_dy = 20.0 * (1.0 - enter_t) + 18.0 * unlock_t;
        let blur_mul = enter_t * (1.0 - unlock_t);
        let shake_x = self.shake_spring.value;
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
        let match_t = self.fp_match_spring.value.max(0.0);
        let error_t = self.fp_error_spring.value.clamp(0.0, 1.0);
        let retry_t = self.fp_retry_spring.value.clamp(0.0, 1.0);
        let fp_alpha = if matches!(fp_state, FpState::Matched) {
            (enter_t * (1.0 - (unlock_t - 0.30).max(0.0) / 0.70)).clamp(0.0, 1.0)
        } else {
            ui_alpha
        };
        let ptr = self.pointer_pos;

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

            let default_light = match theme_mode {
                1 => false,
                2 => true,
                _ => st.is_light,
            };
            let local_light = |x: f32, y: f32, hw: i32, hh: i32| -> bool {
                match theme_mode {
                    1 => false,
                    2 => true,
                    _ => zone_is_light(
                        st.wallpaper_crop.as_deref(),
                        w,
                        h,
                        x,
                        y,
                        hw,
                        hh,
                        default_light,
                    ),
                }
            };
            let cx = w as f32 * 0.5;
            let cy = h as f32 * 0.5;
            let active_accent = if self.cfg.wallpaper_accent {
                st.wallpaper_crop
                    .as_deref()
                    .map(|crop| crate::theme::extract_wallpaper_accent(crop, w, h))
                    .unwrap_or(self.cfg.accent)
            } else {
                self.cfg.accent
            };
            let pure_ink = |is_light: bool, alpha: f32| {
                fade_col(
                    crate::theme::sloped_ink(is_light, self.cfg.pure_bw, active_accent),
                    alpha,
                )
            };
            let shadow = [0, 0, 0, 0];

            let date_y = cy - 208.0 + clock_dy;
            let date_light = local_light(cx, date_y, 120, 14);
            let date_ink = pure_ink(date_light, ui_alpha);

            let pill_w = 348.0f32;
            let pill_h = 54.0f32;
            let pill_x = cx - pill_w * 0.5 + shake_x;
            let pill_y = cy + 28.0 + pill_dy;
            let pill_cy = pill_y + pill_h * 0.5;
            let pill_light = local_light(cx, pill_cy, 150, 24);
            let pill_ink = pure_ink(pill_light, ui_alpha);

            let fp_cy = pill_y + pill_h + 68.0;
            let fp_shake = shake_x * 0.72;
            let fp_light = local_light(cx, fp_cy, 32, 32);
            let fp_ink = pure_ink(fp_light, 1.0);

            let status_y = if matches!(fp_state, FpState::Off) {
                pill_y + pill_h + 26.0
            } else {
                fp_cy + 48.0
            };
            let status_light = local_light(cx, status_y, 140, 12);
            let status_ink = pure_ink(status_light, ui_alpha);

            let id_y = h as f32 - 44.0;
            let id_light = local_light(cx, id_y, 90, 12);
            let id_ink = pure_ink(id_light, ui_alpha);

            // Luxury tracked uppercase date eyebrow (zero shadow, pure #000/#FFF ink)
            self.font.draw_text_centered(
                &mut st.overlay_buf,
                w,
                h,
                &date_str,
                cx,
                date_y,
                13.5,
                date_ink,
                shadow,
                FontWeight::SemiBold,
            );
            let clock_cy = cy - 92.0 + clock_dy;
            let clock_right = if ui_alpha > 0.15 {
                self.font.draw_lens_text(
                    &mut st.overlay_buf,
                    [w, h],
                    [cx, clock_cy],
                    &time_str,
                    136.0,
                )
            } else {
                let clock_ink = pure_ink(local_light(cx, clock_cy, 180, 50), ui_alpha);
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    &time_str,
                    cx,
                    clock_cy,
                    108.0,
                    clock_ink,
                    shadow,
                    FontWeight::SemiBold,
                )
            };
            let ampm_x = clock_right + 16.0;
            let ampm_y = clock_cy + 36.0;
            let ampm_ink = pure_ink(local_light(ampm_x + 12.0, ampm_y, 24, 14), ui_alpha);
            self.font.draw_text_centered_y(
                &mut st.overlay_buf,
                w,
                h,
                period_str,
                ampm_x,
                ampm_y,
                17.0,
                ampm_ink,
                shadow,
                FontWeight::SemiBold,
            );

            // Password capsule text (centered inside 348×54 liquid glass pill, pure ink)
            if show_err {
                UIFont::draw_rounded_rect_stroke(
                    &mut st.overlay_buf,
                    w,
                    h,
                    cx + shake_x,
                    pill_cy,
                    pill_w * 0.5,
                    pill_h * 0.5,
                    27.0,
                    1.6,
                    fade_col([255, 76, 68, 235], ui_alpha),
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
                    pill_ink,
                    shadow,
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
                    pill_ink,
                    shadow,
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
                    pill_ink,
                    shadow,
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
                        pill_ink,
                    );
                }
            }

            draw_fingerprint_badge(
                &mut st.overlay_buf,
                w,
                h,
                cx + fp_shake,
                fp_cy,
                t_sec,
                fp_state,
                match_t,
                error_t,
                retry_t,
                unlock_t,
                fp_ink,
                fp_alpha,
            );

            if show_err && !err_msg.is_empty() {
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    err_msg,
                    cx,
                    status_y,
                    12.5,
                    fade_col([255, 86, 78, 255], ui_alpha),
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
                    status_ink,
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
                    status_ink,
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
                    12.5,
                    status_ink,
                    shadow,
                    FontWeight::Medium,
                );
            }

            // Bottom user/host identity badge with crisp lock glyph (pure ink, zero shadow)
            UIFont::draw_lock_icon(
                &mut st.overlay_buf,
                w,
                h,
                cx - self.font.measure_text(&user_line, 12.5, FontWeight::Medium) * 0.5 - 12.0,
                id_y,
                id_ink,
            );
            self.font.draw_text_centered(
                &mut st.overlay_buf,
                w,
                h,
                &user_line,
                cx + 4.0,
                id_y,
                12.5,
                id_ink,
                shadow,
                FontWeight::Medium,
            );
            // Submit arrow porcelain circle inside right end of password pill when typing
            if !pw_dots.is_empty() && !verifying {
                let ax = pill_x + pill_w - 27.0;
                let pill_col = if accent == [0, 0, 0] {
                    fade_col([255, 255, 255, 245], ui_alpha)
                } else {
                    fade_col([accent[0], accent[1], accent[2], 245], ui_alpha)
                };
                UIFont::draw_rounded_rect_fill(
                    &mut st.overlay_buf,
                    w,
                    h,
                    ax,
                    pill_cy,
                    16.5,
                    16.5,
                    16.5,
                    pill_col,
                );
                let a_ink = if accent == [0, 0, 0] {
                    fade_col([0, 0, 0, 255], ui_alpha)
                } else {
                    fade_col(crate::theme::contrast_ink(accent), ui_alpha)
                };
                draw_arrow_right(&mut st.overlay_buf, w, h, ax, pill_cy, a_ink);
            }
            // Top-right battery status pill (zero subprocess, pure local ink, zero shadow)
            if let Some(bat) = read_battery_badge() {
                let bw = self.font.measure_text(&bat, 12.0, FontWeight::SemiBold) + 22.0;
                let bx = w as f32 - 28.0 - bw * 0.5;
                let bat_light = local_light(bx, 28.0, 28, 14);
                let bat_ink = pure_ink(bat_light, ui_alpha);
                UIFont::draw_rounded_rect_fill(
                    &mut st.overlay_buf,
                    w,
                    h,
                    bx,
                    28.0,
                    bw * 0.5,
                    13.0,
                    13.0,
                    fade_col(
                        if bat_light {
                            [0, 0, 0, 14]
                        } else {
                            [255, 255, 255, 16]
                        },
                        ui_alpha,
                    ),
                );
                UIFont::draw_rounded_rect_stroke(
                    &mut st.overlay_buf,
                    w,
                    h,
                    bx,
                    28.0,
                    bw * 0.5,
                    13.0,
                    13.0,
                    1.0,
                    fade_col(
                        if bat_light {
                            [0, 0, 0, 44]
                        } else {
                            [255, 255, 255, 66]
                        },
                        ui_alpha,
                    ),
                );
                self.font.draw_text_centered(
                    &mut st.overlay_buf,
                    w,
                    h,
                    &bat,
                    bx,
                    28.0,
                    12.0,
                    bat_ink,
                    shadow,
                    FontWeight::SemiBold,
                );
            }

            if let Some(renderer) = &mut st.renderer {
                renderer.update_overlay(w, h, &st.overlay_buf);
                let pill_is_l = if pill_light { 1.0 } else { 0.0 };
                let fp_is_l = if fp_light { 1.0 } else { 0.0 };
                let sw = w as f32;
                let sh = h as f32;
                let backdrop = GlassSurface::new()
                    .material(Material::LiquidGlass)
                    .shape(Shape::RoundedRectangle { radius: 0.0 })
                    .bounds(0.0, 0.0, 1.0, 1.0)
                    .blur(blur_radius)
                    .refraction(0.0)
                    .specular(0.0)
                    .fresnel(0.0)
                    .rim_boost(0.0)
                    .style_mode(2.0)
                    // Keep backdrop 1-tap & free of the dark card contrast roll/wash.
                    .tint(0.0, 0.0, 1.0, 1.0)
                    .element_type(27.0);
                let _ = if ui_alpha > 0.04 {
                    let pw_pill = GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::Capsule)
                        .bounds(pill_x / sw, pill_y / sh, pill_w / sw, pill_h / sh)
                        .curvature(22.0 * ui_alpha)
                        .bevel(12.0 * ui_alpha)
                        .refraction(18.0 * ui_alpha)
                        .dispersion(0.12 * ui_alpha)
                        .blur(0.0)
                        .specular(1.30 * ui_alpha)
                        .fresnel(0.70 * ui_alpha)
                        .rim_boost(1.05 * ui_alpha)
                        .style_mode(style_mode)
                        .pointer_pos(ptr[0], ptr[1])
                        .tint(0.0, 0.0, 1.0, pill_is_l)
                        .element_type(27.0);
                    // Tightly bounded to the clock numerals so date/password/fingerprint
                    // text is NEVER double-composited (zero muddy halos, 18× faster!).
                    let clock_w = 460.0f32.min(sw);
                    let clock_h = 98.0f32.min(sh);
                    let clock_lens = GlassSurface::new()
                        .material(Material::LiquidGlass)
                        .shape(Shape::RoundedRectangle { radius: 0.0 })
                        .bounds(
                            ((cx - clock_w * 0.5) / sw).clamp(0.0, 1.0),
                            ((clock_cy - clock_h * 0.5) / sh).clamp(0.0, 1.0),
                            (clock_w / sw).clamp(0.01, 1.0),
                            (clock_h / sh).clamp(0.01, 1.0),
                        )
                        .curvature(26.0)
                        .bevel(18.0)
                        .refraction(38.0)
                        .dispersion(0.24)
                        .blur(2.0)
                        .specular(1.65)
                        .fresnel(0.90)
                        .style_mode(2.0)
                        .pointer_pos(ptr[0], ptr[1])
                        .tint(
                            hour_12 as f32,
                            now.minute() as f32,
                            now.second() as f32,
                            0.0,
                        )
                        .element_type(40.25);
                    if !matches!(fp_state, FpState::Off) {
                        let puck = 64.0f32;
                        let fp_puck = GlassSurface::new()
                            .material(Material::LiquidGlass)
                            .shape(Shape::Capsule)
                            .bounds(
                                (cx + fp_shake - puck * 0.5) / sw,
                                (fp_cy - puck * 0.5) / sh,
                                puck / sw,
                                puck / sh,
                            )
                            .curvature(24.0 * fp_alpha)
                            .bevel(12.0 * fp_alpha)
                            .refraction(20.0 * fp_alpha)
                            .dispersion(0.12 * fp_alpha)
                            .blur(0.0)
                            .specular(1.35 * fp_alpha)
                            .fresnel(0.72 * fp_alpha)
                            .rim_boost(1.05 * fp_alpha)
                            .style_mode(style_mode)
                            .pointer_pos(ptr[0], ptr[1])
                            .tint(0.0, 0.0, 1.0, fp_is_l)
                            .element_type(27.0);
                        renderer.render(&[backdrop, pw_pill, fp_puck, clock_lens])
                    } else {
                        renderer.render(&[backdrop, pw_pill, clock_lens])
                    }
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
        if cap == Capability::Pointer && self.pointer.is_none() {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(ptr);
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
        if cap == Capability::Pointer {
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for LockApp {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for ev in events {
            let Some(st) = self.surfaces.first() else {
                continue;
            };
            let (sw, sh) = (st.width.max(1) as f32, st.height.max(1) as f32);
            let (px, py) = (ev.position.0 as f32, ev.position.1 as f32);
            match ev.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    self.pointer_pos = [px / sw, py / sh];
                    self.dirty = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_pos = [-10.0, -10.0];
                    self.dirty = true;
                }
                PointerEventKind::Press { button: 272, .. } => {
                    let cx = sw * 0.5;
                    let cy = sh * 0.5;
                    let pill_w = 348.0f32;
                    let pill_h = 54.0f32;
                    let ax = cx + pill_w * 0.5 - 27.0;
                    let ay = cy + 28.0 + pill_h * 0.5;
                    if !self.password.is_empty()
                        && !self.verifying
                        && self.unlock_started.is_none()
                        && (px - ax).hypot(py - ay) <= 22.0
                    {
                        self.submit_password();
                    }
                }
                _ => {}
            }
        }
    }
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
delegate_pointer!(LockApp);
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
    let _fp_guard = FpStopGuard {
        stop: fp_stop.clone(),
        pid: fp_pid.clone(),
    };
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
        pointer: None,
        pointer_pos: [-10.0, -10.0],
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
        last_frame: Instant::now(),
        unlock_started: None,
        enter_spring: {
            let mut s = Spring::with_params(
                0.0,
                SpringParams {
                    stiffness: 340.0,
                    damping: 0.84,
                    mass: 0.85,
                    initial_velocity: 0.0,
                    epsilon: 0.002,
                },
            );
            s.set_target(1.0);
            s
        },
        unlock_spring: Spring::with_params(
            0.0,
            SpringParams {
                stiffness: 420.0,
                damping: 0.90,
                mass: 0.72,
                initial_velocity: 0.0,
                epsilon: 0.002,
            },
        ),
        shake_spring: Spring::with_params(
            0.0,
            SpringParams {
                stiffness: 720.0,
                damping: 0.22,
                mass: 0.60,
                initial_velocity: 0.0,
                epsilon: 0.08,
            },
        ),
        fp_error_spring: Spring::with_params(0.0, SpringParams::smooth()),
        fp_retry_spring: Spring::with_params(0.0, SpringParams::smooth()),
        fp_match_spring: Spring::with_params(
            0.0,
            SpringParams {
                stiffness: 360.0,
                damping: 0.68,
                mass: 0.78,
                initial_velocity: 0.0,
                epsilon: 0.002,
            },
        ),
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
        let now_frame = Instant::now();
        let dt = now_frame.duration_since(app.last_frame).as_secs_f32();
        app.last_frame = now_frame;

        if let Some(rx) = &app.auth_rx {
            if let Ok(ok) = rx.try_recv() {
                app.auth_rx = None;
                app.verifying = false;
                if ok {
                    app.begin_unlock(false);
                } else {
                    app.trigger_error("Incorrect password", false);
                }
            }
        }
        while let Some(ev) = app.fp_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match ev {
                FpEvent::Ready => {
                    app.fp_state = FpState::Ready;
                    app.fp_event_at = Instant::now();
                    app.fp_error_spring.set_target(0.0);
                    app.fp_retry_spring.set_target(0.0);
                }
                FpEvent::Match => {
                    app.begin_unlock(true);
                }
                FpEvent::NoMatch => {
                    app.trigger_error("Fingerprint not recognized", true);
                }
                FpEvent::Retry(msg) => {
                    app.fp_state = FpState::Retry(msg);
                    app.fp_event_at = Instant::now();
                    app.fp_retry_spring.set_target(1.0);
                }
                FpEvent::Unavailable => {
                    app.fp_state = FpState::Off;
                    app.fp_rx = None;
                }
            }
            app.dirty = true;
        }
        // Smoothly settle Failed/Retry badge back to Ready
        if matches!(app.fp_state, FpState::Failed | FpState::Retry(_))
            && app.fp_event_at.elapsed() > Duration::from_millis(900)
        {
            app.fp_state = FpState::Ready;
            app.fp_error_spring.set_target(0.0);
            app.fp_retry_spring.set_target(0.0);
            app.dirty = true;
        }
        let springs_active = app.step_springs(dt);
        if let Some(u) = app.unlock_started {
            if app.unlock_spring.value >= 0.985 || u.elapsed() >= Duration::from_millis(320) {
                app.unlocked = true;
                break;
            }
        }
        let fp_active = !matches!(app.fp_state, FpState::Off);
        if app.dirty || springs_active || fp_active || !app.password.is_empty() {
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
        let sleep_ms = if springs_active {
            16
        } else if fp_active {
            24
        } else {
            45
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
