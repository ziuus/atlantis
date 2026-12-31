use glass_core::font::{FontWeight, UIFont};
use glass_core::geometry::Shape;
use glass_core::{GlassRenderer, GlassSurface, Material, SharedGpu, Tokens};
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
use std::fs::OpenOptions;
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub const COMPACT_PILL_W: f32 = 164.0;

struct WindowCache {
    last_check: Instant,
    rects: Vec<(i32, i32, i32, i32)>, // wx, wy, wr, wb
}

static WINDOW_CACHE: Mutex<Option<WindowCache>> = Mutex::new(None);

pub fn safe_truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max_chars).collect();
        format!("{}…", truncated)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandDockMode {
    Floating,
    AttachedStraight,
    AttachedCurved,
}

impl IslandDockMode {
    #[allow(dead_code)]
    pub fn is_attached(&self) -> bool {
        matches!(
            self,
            IslandDockMode::AttachedStraight | IslandDockMode::AttachedCurved
        )
    }

    pub fn is_curved(&self) -> bool {
        matches!(self, IslandDockMode::AttachedCurved)
    }

    pub fn deformation(&self) -> f32 {
        match self {
            IslandDockMode::Floating => 0.0,
            IslandDockMode::AttachedStraight => 1.0,
            IslandDockMode::AttachedCurved => 2.0,
        }
    }

    pub fn dock_y(&self) -> f32 {
        match self {
            IslandDockMode::Floating => 8.0,
            IslandDockMode::AttachedStraight | IslandDockMode::AttachedCurved => 0.0,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            IslandDockMode::Floating => "floating",
            IslandDockMode::AttachedStraight => "straight",
            IslandDockMode::AttachedCurved => "curved",
        }
    }

    pub fn from_str(s: &str) -> Self {
        let trimmed = s.trim().to_ascii_lowercase();
        if trimmed == "straight" || trimmed == "flush" || trimmed == "attached_straight" {
            IslandDockMode::AttachedStraight
        } else if trimmed == "curved"
            || trimmed == "notch"
            || trimmed == "fillet"
            || trimmed == "attached"
            || trimmed == "attached_curved"
        {
            IslandDockMode::AttachedCurved
        } else {
            IslandDockMode::Floating
        }
    }

    pub fn next(&self) -> Self {
        match self {
            IslandDockMode::AttachedCurved => IslandDockMode::AttachedStraight,
            IslandDockMode::AttachedStraight => IslandDockMode::Floating,
            IslandDockMode::Floating => IslandDockMode::AttachedCurved,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct QuickAccessApp {
    pub name: String,
    pub command: String,
    pub icon: String,
}

impl QuickAccessApp {
    pub fn defaults() -> Vec<Self> {
        vec![
            QuickAccessApp {
                name: "Terminal".to_string(),
                command: "foot".to_string(),
                icon: "terminal".to_string(),
            },
            QuickAccessApp {
                name: "Browser".to_string(),
                command: "brave".to_string(),
                icon: "browser".to_string(),
            },
            QuickAccessApp {
                name: "Editor".to_string(),
                command: "code".to_string(),
                icon: "editor".to_string(),
            },
            QuickAccessApp {
                name: "Files".to_string(),
                command: "thunar".to_string(),
                icon: "files".to_string(),
            },
            QuickAccessApp {
                name: "Music".to_string(),
                command: "spotify".to_string(),
                icon: "music".to_string(),
            },
        ]
    }
}

fn draw_app_icon(
    buf: &mut [u8],
    width: u32,
    height: u32,
    icon: &str,
    cx: f32,
    cy: f32,
    col: [u8; 4],
) {
    match icon.to_ascii_lowercase().as_str() {
        "terminal" | "term" | "console" | "shell" => {
            UIFont::draw_terminal_icon(buf, width, height, cx, cy, col);
        }
        "browser" | "web" | "internet" | "globe" => {
            UIFont::draw_browser_icon(buf, width, height, cx, cy, col);
        }
        "editor" | "code" | "dev" | "text" => {
            UIFont::draw_editor_icon(buf, width, height, cx, cy, col);
        }
        "folder" | "files" | "file" | "explorer" => {
            UIFont::draw_folder_icon(buf, width, height, cx, cy, col);
        }
        "music" | "audio" | "sound" | "player" => {
            UIFont::draw_music_icon(buf, width, height, cx, cy, col);
        }
        "settings" | "config" | "gear" => {
            UIFont::draw_settings_icon(buf, width, height, cx, cy, col);
        }
        "calendar" | "date" => {
            UIFont::draw_calendar_icon(buf, width, height, cx, cy, col);
        }
        "clock" | "time" => {
            UIFont::draw_clock_icon(buf, width, height, cx, cy, col);
        }
        _ => {
            UIFont::draw_terminal_icon(buf, width, height, cx, cy, col);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudKind {
    Volume,
    Brightness,
}

#[derive(Debug, Clone)]
pub struct IslandHud {
    pub kind: HudKind,
    pub value: f32,
    pub text: String,
    pub expires: Instant,
}

pub fn query_wpctl_volume() -> (u32, bool) {
    if let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            let muted = s.contains("[MUTED]");
            for part in s.split_whitespace() {
                if let Ok(v) = part.parse::<f32>() {
                    let pct = ((v * 100.0).round() as u32).min(150);
                    return (pct, muted);
                }
            }
        }
    }
    (50, false)
}

pub fn query_brightness() -> u32 {
    if let Ok(out) = Command::new("brightnessctl").args(["-m"]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(line) = s.lines().next() {
                let parts: Vec<&str> = line.split(',').collect();
                if parts.len() >= 4 {
                    let pct_str = parts[3].trim_end_matches('%');
                    if let Ok(p) = pct_str.parse::<u32>() {
                        return p.min(100);
                    }
                }
            }
        }
    }
    100
}

#[derive(Debug, Clone)]
struct AsyncTelemetry {
    vol_pct: u32,
    vol_muted: bool,
    brightness_pct: u32,
    disk_pct: u32,
}

static ASYNC_TELEMETRY: std::sync::OnceLock<std::sync::Mutex<AsyncTelemetry>> =
    std::sync::OnceLock::new();

static HYPR_EVENTS_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static TELEMETRY_FAST_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn cached_hypr_socket_path() -> Option<&'static str> {
    static SOCK_PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SOCK_PATH
        .get_or_init(|| {
            let his = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
            let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
                let uid = unsafe { libc::getuid() };
                format!("/run/user/{}", uid)
            });
            Some(format!("{}/hypr/{}/.socket.sock", xdg, his))
        })
        .as_deref()
}

fn start_async_telemetry_poller() {
    if ASYNC_TELEMETRY.get().is_some() {
        return;
    }
    let (v, m) = query_wpctl_volume();
    let b = query_brightness();
    let store = ASYNC_TELEMETRY.get_or_init(|| {
        std::sync::Mutex::new(AsyncTelemetry {
            vol_pct: v,
            vol_muted: m,
            brightness_pct: b,
            disk_pct: 0,
        })
    });
    let _ = std::thread::Builder::new()
        .name("atlantis-telemetry".into())
        .spawn(move || {
            let mut last_disk_check = None;
            let mut last_hw_check = Instant::now();
            loop {
                let fast = TELEMETRY_FAST_MODE.load(std::sync::atomic::Ordering::Relaxed);
                let hw_interval = if fast {
                    Duration::from_millis(1500)
                } else {
                    Duration::from_secs(15)
                };
                if last_hw_check.elapsed() >= hw_interval {
                    last_hw_check = Instant::now();
                    let (vol_pct, vol_muted) = query_wpctl_volume();
                    let brightness_pct = query_brightness();
                    let mut disk_pct = 0u32;
                    if last_disk_check
                        .is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(60))
                    {
                        last_disk_check = Some(Instant::now());
                        if let Ok(out) = std::process::Command::new("df").args(["-P", "/"]).output()
                        {
                            if let Ok(txt) = String::from_utf8(out.stdout) {
                                if let Some(line) = txt.lines().nth(1) {
                                    if let Some(pct_tok) = line.split_whitespace().nth(4) {
                                        if let Ok(p) = pct_tok.trim_end_matches('%').parse::<u32>()
                                        {
                                            disk_pct = p.min(100);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Ok(mut lock) = store.lock() {
                        lock.vol_pct = vol_pct;
                        lock.vol_muted = vol_muted;
                        lock.brightness_pct = brightness_pct;
                        if disk_pct > 0 {
                            lock.disk_pct = disk_pct;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandMode {
    Hidden,
    CompactPill,
    MusicExpanded,
    Notification,
    Notifications,
    ControlCenter,
    QuickAccess,
    SystemOverview,
    PowerMenu,
}

#[derive(Debug, Clone)]
pub struct NotificationData {
    pub app: String,
    pub summary: String,
    pub body: String,
    pub timestamp: Instant,
}

type ArtPendingPayload = (String, Vec<u8>, Vec<u8>, Vec<u8>, bool);
type ArtPendingSlot = std::sync::Arc<std::sync::Mutex<Option<ArtPendingPayload>>>;
type LyricsPendingSlot = std::sync::Arc<std::sync::Mutex<Option<(String, Vec<(f32, String)>)>>>;

struct MediaPollResult {
    has_player: bool,
    is_playing: bool,
    meta_line: Option<String>,
    pos_sec: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct MusicState {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub is_playing: bool,
    pub is_video: bool,
    pub progress: f32,
    pub duration_sec: f32,
    pub elapsed_sec: f32,
    pub art_url: String,
    pub media_url: String,
    pub art_thumbnail: Option<Vec<u8>>,
    pub art_thumb_small: Option<Vec<u8>>,
    pub art_thumb_wide: Option<Vec<u8>>,
    pub art_pending: ArtPendingSlot,
    pub lyrics_key: String,
    pub lyrics_lines: Vec<(f32, String)>,
    pub lyrics_pending: LyricsPendingSlot,
    pub disc_rotation: f32,
}

impl MusicState {
    /// Return the synced lyric line matching `elapsed_sec`, if loaded.
    pub fn current_lyric(&self) -> Option<&str> {
        if self.lyrics_lines.is_empty() {
            return None;
        }
        let mut cur: Option<&str> = None;
        for (ts, line) in &self.lyrics_lines {
            if *ts <= self.elapsed_sec + 0.35 {
                if !line.trim().is_empty() {
                    cur = Some(line.as_str());
                }
            } else {
                break;
            }
        }
        cur
    }
}

fn parse_lrc(raw: &str) -> Vec<(f32, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((ts_str, text)) = rest.split_once(']') else {
            continue;
        };
        let Some((mm_s, ss_s)) = ts_str.split_once(':') else {
            continue;
        };
        let (Ok(mm), Ok(ss)) = (mm_s.trim().parse::<f32>(), ss_s.trim().parse::<f32>()) else {
            continue;
        };
        let clean = text.trim();
        if !clean.is_empty() {
            out.push((mm * 60.0 + ss, clean.to_string()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn spawn_lyrics_fetch(artist: String, title: String, key: String, slot: LyricsPendingSlot) {
    if artist.is_empty() || title.is_empty() || artist == "System Idle" {
        return;
    }
    std::thread::spawn(move || {
        let out = Command::new("curl")
            .args([
                "-sS",
                "--max-time",
                "4",
                "--get",
                "--data-urlencode",
                &format!("track_name={title}"),
                "--data-urlencode",
                &format!("artist_name={artist}"),
                "https://lrclib.net/api/get",
            ])
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&o.stdout) {
                    if let Some(synced) = val.get("syncedLyrics").and_then(|v| v.as_str()) {
                        let parsed = parse_lrc(synced);
                        if !parsed.is_empty() {
                            if let Ok(mut guard) = slot.lock() {
                                *guard = Some((key, parsed));
                            }
                        }
                    }
                }
            }
        }
    });
}

#[derive(Debug, Clone)]
pub struct SysStats {
    pub cpu_pct: u32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub bat_pct: u32,
    pub bat_charging: bool,
    pub uptime_hrs: u32,
    pub uptime_mins: u32,
    pub vol_pct: u32,
    pub vol_muted: bool,
    pub brightness_pct: u32,
    pub is_online: bool,
    pub wifi_enabled: bool,
    pub bt_enabled: bool,
    pub cpu_temp_c: u32,
    pub disk_pct: u32,
    prev_idle: u64,
    prev_total: u64,
    pub last_poll: Instant,
}

impl SysStats {
    pub fn new() -> Self {
        Self {
            cpu_pct: 0,
            ram_used_gb: 0.0,
            ram_total_gb: 1.0,
            bat_pct: 100,
            bat_charging: false,
            uptime_hrs: 0,
            uptime_mins: 0,
            vol_pct: 30,
            vol_muted: false,
            brightness_pct: 50,
            is_online: true,
            wifi_enabled: true,
            bt_enabled: false,
            cpu_temp_c: 0,
            disk_pct: 0,
            prev_idle: 0,
            prev_total: 0,
            last_poll: Instant::now() - Duration::from_secs(5),
        }
    }
}

impl Default for SysStats {
    fn default() -> Self {
        Self::new()
    }
}

impl SysStats {
    pub fn poll(&mut self) {
        if self.last_poll.elapsed() < Duration::from_millis(1500) {
            return;
        }
        self.last_poll = Instant::now();

        // Non-blocking read from background telemetry thread (zero frame drops!)
        if let Some(store) = ASYNC_TELEMETRY.get() {
            if let Ok(t) = store.try_lock() {
                self.vol_pct = t.vol_pct;
                self.vol_muted = t.vol_muted;
                self.brightness_pct = t.brightness_pct;
                if t.disk_pct > 0 {
                    self.disk_pct = t.disk_pct;
                }
            }
        }

        // Sample network online state
        self.is_online = std::path::Path::new("/sys/class/net/wlan0/carrier").exists()
            || std::path::Path::new("/sys/class/net/eth0/carrier").exists()
            || std::fs::read_to_string("/sys/class/net/wlan0/operstate")
                .map(|s| s.trim() == "up")
                .unwrap_or(false);

        // Sample CPU from /proc/stat
        if let Ok(s) = std::fs::read_to_string("/proc/stat") {
            if let Some(line) = s.lines().next() {
                let parts: Vec<u64> = line
                    .split_whitespace()
                    .skip(1)
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if parts.len() >= 4 {
                    let idle = parts[3];
                    let total: u64 = parts.iter().sum();
                    let d_idle = idle.saturating_sub(self.prev_idle);
                    let d_total = total.saturating_sub(self.prev_total);
                    if d_total > 0 {
                        self.cpu_pct = (((d_total - d_idle) as f32 / d_total as f32) * 100.0)
                            .clamp(0.0, 100.0) as u32;
                    }
                    self.prev_idle = idle;
                    self.prev_total = total;
                }
            }
        }

        // Sample RAM from /proc/meminfo
        if let Ok(s) = std::fs::read_to_string("/proc/meminfo") {
            let mut total_kb = 0u64;
            let mut avail_kb = 0u64;
            for line in s.lines() {
                if line.starts_with("MemTotal:") {
                    total_kb = line
                        .split_whitespace()
                        .nth(1)
                        .and_then(|x| x.parse().ok())
                        .unwrap_or(0);
                } else if line.starts_with("MemAvailable:") {
                    avail_kb = line
                        .split_whitespace()
                        .nth(1)
                        .and_then(|x| x.parse().ok())
                        .unwrap_or(0);
                }
            }
            if total_kb > 0 {
                self.ram_total_gb = total_kb as f32 / 1024.0 / 1024.0;
                self.ram_used_gb = total_kb.saturating_sub(avail_kb) as f32 / 1024.0 / 1024.0;
            }
        }

        // Sample Battery
        if let Ok(s) = std::fs::read_to_string("/sys/class/power_supply/BAT0/capacity")
            .or_else(|_| std::fs::read_to_string("/sys/class/power_supply/BAT1/capacity"))
        {
            self.bat_pct = s.trim().parse().unwrap_or(100);
        }
        if let Ok(s) = std::fs::read_to_string("/sys/class/power_supply/BAT0/status")
            .or_else(|_| std::fs::read_to_string("/sys/class/power_supply/BAT1/status"))
        {
            self.bat_charging = s.trim().eq_ignore_ascii_case("charging");
        }

        // Sample Uptime
        if let Ok(s) = std::fs::read_to_string("/proc/uptime") {
            if let Some(sec_str) = s.split_whitespace().next() {
                if let Ok(sec) = sec_str.parse::<f32>() {
                    let total_sec = sec as u32;
                    self.uptime_hrs = total_sec / 3600;
                    self.uptime_mins = (total_sec % 3600) / 60;
                }
            }
        }

        // Sample Wi-Fi & Bluetooth rfkill/sysfs state (non-blocking)
        self.wifi_enabled = self.is_online
            || std::fs::read_to_string("/sys/class/net/wlan0/operstate")
                .map(|s| s.trim() == "up")
                .unwrap_or(false);
        self.bt_enabled = (0..6).any(|idx| {
            let base = format!("/sys/class/rfkill/rfkill{}", idx);
            let is_bt = std::fs::read_to_string(format!("{}/type", base))
                .map(|s| s.trim() == "bluetooth")
                .unwrap_or(false);
            let soft_unblocked = std::fs::read_to_string(format!("{}/soft", base))
                .map(|s| s.trim() == "0")
                .unwrap_or(false);
            is_bt && soft_unblocked
        });

        // Sample CPU package temperature (millidegrees C -> C)
        for z in 0..4 {
            let p = format!("/sys/class/thermal/thermal_zone{}/temp", z);
            if let Ok(s) = std::fs::read_to_string(&p) {
                if let Ok(mc) = s.trim().parse::<u32>() {
                    if mc > 1000 {
                        self.cpu_temp_c = mc / 1000;
                        break;
                    }
                }
            }
        }
    }
}

pub enum IslandIpcEvent {
    Toggle,
    ShowMode(IslandMode),
    ToggleTodo,
    ToggleClock,
    ToggleControls,
    TogglePowerMenu,
    ToggleClipboard,
    ToggleWallpaper,
    ToggleRecord,
    ToggleTools,
    ShowOsd(u8, u32),
    SetDockIcons(u8),
    SetEdgePosition(u8),
    SetPanelLayout(u8),
    SetSubGlass(u8),
    SetTrayStrip(u8),
    ToggleSettings,
    ToggleTray,
    OpenNotifs,
    ClearNotifs,
    OpenWindows,
    OpenKeys,
    ToggleAppDock,
    ToggleLauncher,
    Notification(NotificationData),
    NextMenu,
    PrevMenu,
    SetStyle(f32),
    CycleStyle,
    ToggleAppBackdrop,
    SetAppBackdrop(bool),
    TogglePowerSave,
    SetPowerSave(bool),
    ToggleHoverEffects,
    SetHoverEffects(bool),
    SetFontScale(f32),
    SetTheme(u32),
    CycleTheme,
    SetDock(IslandDockMode),
    ToggleDock,
    SetFillet(f32),
    SetFilletCompact(f32),
    SetFilletExpanded(f32),
    SetBlur(f32),
    SetSpeed(f32),
    ToggleHoverExpand,
    SetHoverExpand(bool),
    ReloadConfig,
    VolumeUp,
    VolumeDown,
    VolumeSet(u32),
    VolumeToggleMute,
    BrightnessUp,
    BrightnessDown,
    BrightnessSet(u32),
    SwitchAudioSink,
    ToggleAutoHide,
    SetAutoHide(bool),
    SetClockTheme(String),
    TriggerRipple(Option<[f32; 2]>),
    Toast {
        app: String,
        title: String,
        body: String,
    },
}

pub struct WaylandWindow {
    pub surface: wl_surface::WlSurface,
    pub display: *mut std::ffi::c_void,
}

unsafe impl Send for WaylandWindow {}
unsafe impl Sync for WaylandWindow {}

impl HasWindowHandle for WaylandWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = WaylandWindowHandle::new(
            std::ptr::NonNull::new(self.surface.id().as_ptr() as *mut _).unwrap(),
        );
        unsafe { Ok(WindowHandle::borrow_raw(RawWindowHandle::Wayland(raw))) }
    }
}

impl HasDisplayHandle for WaylandWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = WaylandDisplayHandle::new(std::ptr::NonNull::new(self.display).unwrap());
        unsafe { Ok(DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(raw))) }
    }
}

pub struct IslandWidget {
    #[allow(dead_code)]
    pub layer_surface: Option<LayerSurface>,
    pub surface: wl_surface::WlSurface,
    pub renderer: Option<GlassRenderer>,
    pub window_wrapper: Arc<WaylandWindow>,

    pub cursor_pos: [f32; 2],
    pub is_pressed: bool,
    pub is_hovered: bool,

    pub current_w: f32,
    pub target_w: f32,
    pub vel_w: f32,

    pub current_h: f32,
    pub target_h: f32,
    pub vel_h: f32,

    pub current_alpha: f32,
    pub target_alpha: f32,
    pub vel_alpha: f32,

    pub current_y: f32,
    pub target_y: f32,
    pub vel_y: f32,

    pub dock_mode: IslandDockMode,
    pub fillet_radius_compact: f32,
    pub fillet_radius_expanded: f32,
    pub quick_access: Vec<QuickAccessApp>,

    pub mode: IslandMode,
    pub prev_mode: IslandMode,

    pub slide_offset: f32,
    pub slide_vel: f32,
    pub slide_dir: f32,
    pub transition_from_mode: Option<IslandMode>,

    pub music: MusicState,
    pub last_music_poll: Instant,
    media_poll_rx: Option<std::sync::mpsc::Receiver<MediaPollResult>>,

    pub active_notif: Option<NotificationData>,
    pub notif_history: Vec<NotificationData>,
    pub notif_timeout_secs: f32,

    pub ipc_rx: Receiver<IslandIpcEvent>,

    pub font: UIFont,
    pub overlay_buffer: Vec<u8>,
    pub overlay_dirty: bool,
    pub last_overlay_key: u64,
    pub pending_ripple: Option<Option<[f32; 2]>>,
    pub pending_toggle_controls: bool,
    pub pending_toggle_power: bool,
    pub pending_toggle_clipboard: bool,
    pub pending_toggle_wallpaper: bool,
    pub pending_toggle_record: bool,
    pub pending_toggle_tools: bool,
    pub pending_osd: Option<(u8, u32)>,
    pub pending_dock_icons: Option<u8>,
    pub pending_edge_position: Option<u8>,
    pub pending_panel_layout: Option<u8>,
    pub pending_sub_glass: Option<u8>,
    pub pending_tray_strip: Option<u8>,
    pub pending_toggle_settings: bool,
    pub pending_toggle_tray: bool,
    pub pending_open_notifs: bool,
    pub pending_open_windows: bool,
    pub pending_open_keys: bool,

    pub press_pos: [f32; 2],
    pub press_time: Instant,
    pub last_click_time: Instant,
    pub last_click_pos: [f32; 2],
    pub is_swiping: bool,
    pub last_interaction: Instant,
    pub last_mode_cycle: Instant,

    pub power_held: Option<(usize, Instant)>,
    pub sys_stats: SysStats,

    pub is_window_overlapping: bool,
    pub last_window_check: Instant,

    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,
    pub animating: bool,
    pub needs_redraw: bool,

    pub is_wallpaper_light: bool,
    pub wallpaper_crop: Option<Vec<u8>>,
    pub start_time: Instant,
    pub style_mode: f32,
    pub panel_layout: crate::appearance::PanelLayout,
    pub sub_glass: crate::appearance::SubGlassMode,
    pub bar_style: crate::appearance::BarStyle,
    pub show_clock: bool,
    pub radius_preset: crate::appearance::RadiusPreset,
    pub radius_px: Option<f32>,
    pub app_backdrop_solid: bool,
    pub power_save: bool,
    pub hover_effects: bool,
    pub control_expand_t: f32,
    pub dnd_enabled: bool,
    pub opened_via_shortcut: bool,
    pub theme_mode: u32,
    /// Customizable accent color (RGB). Default: Apple-blue [18, 108, 224].
    pub accent_color: [u8; 3],
    /// When true, primary text uses exact #000 / #FFF.
    pub pure_bw: bool,
    pub wp_music_enabled: bool,
    pub wp_music_path: String,
    pub wp_volume: u32,
    pub blur_radius: f32,
    pub anim_speed: f32,
    pub hover_to_expand: bool,
    pub auto_hide: bool,
    pub hover_dwell_start: Option<Instant>,
    pub hot_edge_dwell_start: Option<Instant>,
    pub needs_input_region_update: bool,
    pub needs_wallpaper_recrop: bool,
    pub hud: Option<IslandHud>,
    pub hover_ramp: crate::appearance::HoverRamp,
}

impl IslandWidget {
    pub fn focus_or_launch_app(app: &str) {
        crate::compositor::focus_window(app);
    }

    pub fn copy_notification(n: &NotificationData) {
        let msg = if n.body.is_empty() {
            format!("{}: {}", n.app, n.summary)
        } else {
            format!("{}: {} — {}", n.app, n.summary, n.body)
        };
        let _ = Command::new("wl-copy").arg(msg.trim()).spawn();
    }

    pub fn default_expanded_mode(&self) -> IslandMode {
        if self.music.is_playing {
            IslandMode::MusicExpanded
        } else {
            // Center Island leads with Overview; Power/Session lives on the side hub.
            IslandMode::SystemOverview
        }
    }

    pub fn effective_style_mode(&self) -> f32 {
        if self.app_backdrop_solid && self.is_window_overlapping {
            0.0
        } else {
            self.style_mode
        }
    }

    pub fn dismiss_with_escape(&mut self) -> bool {
        if !self.is_hovered
            && (self.mode == IslandMode::CompactPill || self.mode == IslandMode::Hidden)
        {
            return false;
        }
        self.is_hovered = false;
        self.opened_via_shortcut = false;
        self.hover_dwell_start = None;
        self.hot_edge_dwell_start = None;
        self.hud = None;
        if self.is_window_overlapping {
            self.set_mode(IslandMode::Hidden);
        } else {
            self.set_mode(IslandMode::CompactPill);
        }
        if let Some(ls) = &self.layer_surface {
            ls.set_keyboard_interactivity(KeyboardInteractivity::None);
        }
        self.needs_input_region_update = true;
        self.needs_redraw = true;
        true
    }

    pub fn current_fillet_radius(&self) -> f32 {
        let h_span = (Tokens::ISLAND_EXPANDED_H - Tokens::ISLAND_COMPACT_H).max(1.0);
        let h_t = ((self.current_h - Tokens::ISLAND_COMPACT_H) / h_span).clamp(0.0, 1.0);
        self.fillet_radius_compact
            + (self.fillet_radius_expanded - self.fillet_radius_compact) * h_t
    }

    pub fn sample_island_is_light(&self) -> bool {
        if let Some(crop) = &self.wallpaper_crop {
            let tw = self.target_w.max(Tokens::ISLAND_COMPACT_W);
            let th = self.target_h.max(Tokens::ISLAND_COMPACT_H);
            let ty = self.target_y.max(8.0);
            let cx = self.width as f32 * 0.5;
            let cy = ty + th * 0.5;
            return crate::dock::DockWidget::region_is_light(
                Some(crop.as_slice()),
                (self.width as usize, self.height as usize),
                (cx, cy),
                ((tw * 0.45) as i32, (th * 0.42) as i32),
                self.is_wallpaper_light,
            );
        }
        self.is_wallpaper_light
    }

    pub fn effective_is_light(&self) -> bool {
        match self.theme_mode {
            1 => false, // Forced Dark
            2 => true,  // Forced Light
            _ => self.sample_island_is_light(),
        }
    }

    fn save_notif_history(&self) {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = format!("{home}/.local/state");
        let _ = std::fs::create_dir_all(&dir);
        let path = format!("{dir}/atlantis_notifs.json");
        let items: Vec<serde_json::Value> = self
            .notif_history
            .iter()
            .map(|n| {
                serde_json::json!({
                    "app": n.app,
                    "summary": n.summary,
                    "body": n.body,
                })
            })
            .collect();
        if let Ok(raw) = serde_json::to_string_pretty(&items) {
            let _ = std::fs::write(&path, raw);
        }
    }

    pub fn show_toast(&mut self, app: &str, summary: &str, body: &str) {
        let data = NotificationData {
            app: app.to_string(),
            summary: summary.to_string(),
            body: body.to_string(),
            timestamp: Instant::now(),
        };
        self.notif_history
            .retain(|n| !(n.app == data.app && n.summary == data.summary));
        self.notif_history.insert(0, data.clone());
        self.notif_history.truncate(20);
        self.save_notif_history();
        self.active_notif = Some(data);
        self.set_mode(IslandMode::Notification);
    }

    pub fn toggle_audio_sink(&mut self) {
        if let Ok(output) = Command::new("wpctl").args(["status"]).output() {
            let text = String::from_utf8_lossy(&output.stdout);
            let mut sinks = Vec::new();
            let mut in_sinks = false;
            for line in text.lines() {
                if line.contains("Sinks:") {
                    in_sinks = true;
                    continue;
                } else if in_sinks
                    && (line.contains("Sink endpoints:")
                        || line.contains("Sources:")
                        || line.trim().is_empty())
                {
                    in_sinks = false;
                }
                if in_sinks {
                    let trimmed = line.trim();
                    let is_active = trimmed.contains('*');
                    let name = trimmed
                        .trim_start_matches('*')
                        .trim()
                        .split_once('.')
                        .map(|(_, r)| r)
                        .unwrap_or(trimmed)
                        .split('[')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    for word in trimmed.split_whitespace() {
                        let clean = word.trim_matches(|c: char| !c.is_ascii_digit());
                        if let Ok(id) = clean.parse::<u32>() {
                            sinks.push((id, is_active, name));
                            break;
                        }
                    }
                }
            }
            if sinks.len() >= 2 {
                if let Some(pos) = sinks.iter().position(|(_, active, _)| *active) {
                    let next_idx = (pos + 1) % sinks.len();
                    let target_id = sinks[next_idx].0;
                    let target_name = sinks[next_idx].2.clone();
                    let _ = Command::new("wpctl")
                        .args(["set-default", &target_id.to_string()])
                        .spawn();
                    self.show_toast("Audio Output", "Switched to", &target_name);
                    return;
                }
            }
        }
        let _ = Command::new("pavucontrol").spawn();
    }

    pub fn trigger_hud(&mut self, kind: HudKind, val: f32, text: String) {
        self.hud = Some(IslandHud {
            kind,
            value: val.clamp(0.0, 1.5),
            text,
            expires: Instant::now() + Duration::from_millis(2500),
        });
        self.target_w = 320.0;
        self.target_h = 44.0;
        self.target_y = self.dock_mode.dock_y();
        self.target_alpha = 1.0;
        self.animating = true;
        self.needs_redraw = true;
        self.needs_input_region_update = true;
    }

    pub fn draw_speaker_icon(
        buf: &mut [u8],
        width: u32,
        height: u32,
        cx: f32,
        cy: f32,
        col: [u8; 4],
        has_sound: bool,
    ) {
        let s = 1.3f32;
        UIFont::draw_segment(
            buf,
            width,
            height,
            (cx - 5.5, cy - 2.2),
            (cx - 2.8, cy - 2.2),
            s,
            col,
        );
        UIFont::draw_segment(
            buf,
            width,
            height,
            (cx - 5.5, cy + 2.2),
            (cx - 2.8, cy + 2.2),
            s,
            col,
        );
        UIFont::draw_segment(
            buf,
            width,
            height,
            (cx - 5.5, cy - 2.2),
            (cx - 5.5, cy + 2.2),
            s,
            col,
        );
        UIFont::draw_segment(
            buf,
            width,
            height,
            (cx - 2.8, cy - 2.2),
            (cx + 0.8, cy - 5.0),
            s,
            col,
        );
        UIFont::draw_segment(
            buf,
            width,
            height,
            (cx - 2.8, cy + 2.2),
            (cx + 0.8, cy + 5.0),
            s,
            col,
        );
        UIFont::draw_segment(
            buf,
            width,
            height,
            (cx + 0.8, cy - 5.0),
            (cx + 0.8, cy + 5.0),
            s,
            col,
        );
        if has_sound {
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + 3.4, cy - 2.6),
                (cx + 4.3, cy),
                s,
                col,
            );
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + 4.3, cy),
                (cx + 3.4, cy + 2.6),
                s,
                col,
            );
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + 5.8, cy - 4.4),
                (cx + 7.1, cy),
                s,
                col,
            );
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + 7.1, cy),
                (cx + 5.8, cy + 4.4),
                s,
                col,
            );
        } else {
            let dim = [col[0], col[1], col[2], (col[3] as f32 * 0.7) as u8];
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + 3.5, cy - 2.5),
                (cx + 7.5, cy + 2.5),
                s,
                dim,
            );
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + 7.5, cy - 2.5),
                (cx + 3.5, cy + 2.5),
                s,
                dim,
            );
        }
    }

    pub fn draw_brightness_icon(
        buf: &mut [u8],
        width: u32,
        height: u32,
        cx: f32,
        cy: f32,
        col: [u8; 4],
    ) {
        UIFont::draw_rounded_rect_stroke(buf, width, height, cx, cy, 3.2, 3.2, 3.2, 1.3, col);
        let r0 = 5.4f32;
        let r1 = 7.2f32;
        for i in 0..8 {
            let a = (i as f32) * std::f32::consts::FRAC_PI_4;
            let (sin_a, cos_a) = a.sin_cos();
            UIFont::draw_segment(
                buf,
                width,
                height,
                (cx + cos_a * r0, cy + sin_a * r0),
                (cx + cos_a * r1, cy + sin_a * r1),
                1.2,
                col,
            );
        }
    }

    pub fn render_hud_overlay(
        &self,
        buf: &mut [u8],
        hud: &IslandHud,
        is_light: bool,
        cx: f32,
        cy: f32,
        width: f32,
    ) {
        let col_ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
        let is_liquid = self.effective_style_mode() >= 1.5;
        let col_shadow = crate::dock::DockWidget::optical_shadow(is_light, is_liquid, 1.0);

        let icon_x = cx - width * 0.5 + 24.0;
        match hud.kind {
            HudKind::Volume => {
                Self::draw_speaker_icon(
                    buf,
                    self.width,
                    self.height,
                    icon_x,
                    cy,
                    col_ink,
                    hud.value > 0.01,
                );
            }
            HudKind::Brightness => {
                Self::draw_brightness_icon(buf, self.width, self.height, icon_x, cy, col_ink);
            }
        }

        let label_x = icon_x + 18.0;
        let label = match hud.kind {
            HudKind::Volume => format!("Volume {}", hud.text),
            HudKind::Brightness => format!("Brightness {}", hud.text),
        };
        self.font.draw_text_centered_y(
            buf,
            self.width,
            self.height,
            &label,
            label_x,
            cy,
            Tokens::TYPE_BODY_SM,
            col_ink,
            col_shadow,
            FontWeight::Medium,
        );

        let bar_w = 110.0;
        let bar_cx = cx + width * 0.5 - 20.0 - bar_w * 0.5;
        let track_bg = if is_light {
            [0, 0, 0, 30]
        } else {
            [255, 255, 255, 45]
        };
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            bar_cx,
            cy,
            bar_w * 0.5,
            3.0,
            3.0,
            track_bg,
        );

        let fill_w = (bar_w * hud.value.clamp(0.0, 1.0)).max(3.0);
        let fill_cx = bar_cx - bar_w * 0.5 + fill_w * 0.5;
        let fill_col = if is_light {
            match hud.kind {
                HudKind::Volume => [0, 122, 255, 240],
                HudKind::Brightness => [255, 149, 0, 240],
            }
        } else {
            match hud.kind {
                HudKind::Volume => [52, 199, 89, 250],
                HudKind::Brightness => [255, 214, 10, 250],
            }
        };
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            fill_cx,
            cy,
            fill_w * 0.5,
            3.0,
            3.0,
            fill_col,
        );

        let knob_x = bar_cx - bar_w * 0.5 + fill_w;
        UIFont::draw_rounded_rect_fill(
            buf,
            self.width,
            self.height,
            knob_x,
            cy,
            4.0,
            4.0,
            4.0,
            col_ink,
        );
    }
    pub fn new<D>(
        qh: &QueueHandle<D>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        display_ptr: *mut std::ffi::c_void,
        wakeup_fd: Option<i32>,
    ) -> Self
    where
        D: Dispatch<wl_surface::WlSurface, SurfaceData>
            + Dispatch<ZwlrLayerSurfaceV1, LayerSurfaceData>
            + 'static,
    {
        let width = 640u32;
        let height = 280u32;
        let pos_y = 0i32;

        let surface = compositor.create_surface(qh);
        let layer_surface = layer_shell.create_layer_surface(
            qh,
            surface.clone(),
            Layer::Overlay,
            Some("glass_island"),
            None,
        );

        layer_surface.set_anchor(Anchor::TOP);
        layer_surface.set_size(width, height);
        layer_surface.set_margin(pos_y, 0, 0, 0);
        layer_surface.set_exclusive_zone(0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.commit();

        let window_wrapper = Arc::new(WaylandWindow {
            surface: surface.clone(),
            display: display_ptr,
        });

        let (ipc_tx, ipc_rx) = channel();
        crate::dbus_notify::start(ipc_tx.clone(), wakeup_fd.unwrap_or(-1));
        start_fifo_listener(ipc_tx, wakeup_fd);
        start_async_telemetry_poller();

        let font = UIFont::new();

        let (
            dock_mode,
            fillet_compact,
            fillet_expanded,
            quick_access,
            style_mode,
            theme_mode,
            blur_radius,
            anim_speed,
            hover_to_expand,
            auto_hide,
        ) = Self::load_config_values();
        let init_y = dock_mode.dock_y();

        let mut widget = Self {
            layer_surface: Some(layer_surface),
            surface,
            renderer: None,
            window_wrapper,

            cursor_pos: [-1.0, -1.0],
            is_pressed: false,
            is_hovered: false,

            current_w: COMPACT_PILL_W,
            target_w: COMPACT_PILL_W,
            vel_w: 0.0,

            current_h: Tokens::ISLAND_COMPACT_H,
            target_h: Tokens::ISLAND_COMPACT_H,
            vel_h: 0.0,

            current_alpha: 1.0,
            target_alpha: 1.0,
            vel_alpha: 0.0,

            current_y: init_y,
            target_y: init_y,
            vel_y: 0.0,

            dock_mode,
            fillet_radius_compact: fillet_compact,
            fillet_radius_expanded: fillet_expanded,
            quick_access,

            mode: IslandMode::CompactPill,
            prev_mode: IslandMode::CompactPill,

            slide_offset: 0.0,
            slide_vel: 0.0,
            slide_dir: 1.0,
            transition_from_mode: None,

            music: MusicState {
                title: "No Media Playing".to_string(),
                artist: String::new(),
                album: String::new(),
                is_playing: false,
                is_video: false,
                progress: 0.0,
                duration_sec: 0.0,
                elapsed_sec: 0.0,
                art_url: String::new(),
                media_url: String::new(),
                art_thumbnail: None,
                art_thumb_small: None,
                art_thumb_wide: None,
                art_pending: std::sync::Arc::new(std::sync::Mutex::new(None)),
                lyrics_key: String::new(),
                lyrics_lines: Vec::new(),
                lyrics_pending: std::sync::Arc::new(std::sync::Mutex::new(None)),
                disc_rotation: 0.0,
            },
            last_music_poll: Instant::now() - Duration::from_secs(10),
            media_poll_rx: None,

            active_notif: None,
            notif_history: Vec::new(),
            notif_timeout_secs: 3.5,
            ipc_rx,

            font,
            overlay_buffer: Vec::new(),
            overlay_dirty: true,
            last_overlay_key: 0,
            pending_ripple: None,
            pending_toggle_controls: false,
            pending_toggle_power: false,
            pending_toggle_clipboard: false,
            pending_toggle_wallpaper: false,
            pending_toggle_record: false,
            pending_toggle_tools: false,
            pending_osd: None,
            pending_dock_icons: None,
            pending_edge_position: None,
            pending_panel_layout: None,
            pending_sub_glass: None,
            pending_tray_strip: None,
            pending_toggle_settings: false,
            pending_toggle_tray: false,
            pending_open_notifs: false,
            pending_open_windows: false,
            pending_open_keys: false,

            press_pos: [0.0, 0.0],
            press_time: Instant::now(),
            last_click_time: Instant::now() - Duration::from_secs(10),
            last_click_pos: [-100.0, -100.0],
            is_swiping: false,
            last_interaction: Instant::now() - Duration::from_secs(60),
            last_mode_cycle: Instant::now() - Duration::from_secs(10),

            power_held: None,
            sys_stats: SysStats::new(),

            is_window_overlapping: false,
            last_window_check: Instant::now() - Duration::from_secs(10),

            width,
            height,
            pos_x: 640,
            pos_y,
            animating: false,
            needs_redraw: true,

            is_wallpaper_light: false,
            wallpaper_crop: None,
            start_time: Instant::now(),
            style_mode,
            panel_layout: crate::appearance::PanelLayout::Unified,
            sub_glass: crate::appearance::SubGlassMode::Flat,
            bar_style: crate::appearance::BarStyle::Pill,
            show_clock: false,
            radius_preset: crate::appearance::RadiusPreset::Pill,
            radius_px: None,
            app_backdrop_solid: true,
            power_save: false,
            hover_effects: true,
            control_expand_t: 0.0,
            dnd_enabled: false,
            opened_via_shortcut: false,
            theme_mode,
            accent_color: [18, 108, 224],
            pure_bw: true,
            wp_music_enabled: false,
            wp_music_path: String::new(),
            wp_volume: 35,
            blur_radius,
            anim_speed,
            hover_to_expand,
            auto_hide,
            hover_dwell_start: None,
            hot_edge_dwell_start: None,
            needs_input_region_update: true,
            needs_wallpaper_recrop: false,
            hud: None,
            hover_ramp: crate::appearance::HoverRamp::new(),
        };
        widget.check_window_overlap();
        if widget.mode == IslandMode::Hidden {
            widget.current_w = widget.target_w;
            widget.current_h = widget.target_h;
            widget.current_y = widget.target_y;
            widget.current_alpha = widget.target_alpha;
            widget.vel_w = 0.0;
            widget.vel_h = 0.0;
            widget.vel_y = 0.0;
            widget.vel_alpha = 0.0;
            widget.animating = false;
        }
        widget
    }

    pub fn surface_id(&self) -> ObjectId {
        self.surface.id()
    }

    pub fn is_inside_island(&self, lx: f32, ly: f32) -> bool {
        if self.mode == IslandMode::Hidden {
            return false;
        }
        let island_cx = (self.width as f32) * 0.5;
        let (half_w, h, top) = if self.hud.is_some() {
            (160.0, 44.0, self.target_y)
        } else if self.mode == IslandMode::CompactPill {
            if self.bar_style == crate::appearance::BarStyle::Topbar {
                (self.width as f32 * 0.5, 36.0, 0.0)
            } else {
                (self.target_w * 0.5, Tokens::ISLAND_COMPACT_H, self.target_y)
            }
        } else {
            (self.target_w * 0.5, self.target_h, self.current_y)
        };

        // Cover strictly the island bounds without bleeding into adjacent apps
        lx >= (island_cx - half_w) && lx <= (island_cx + half_w) && (0.0..=(top + h)).contains(&ly)
    }

    pub fn apply_input_region<D>(&mut self, compositor: &CompositorState, qh: &QueueHandle<D>)
    where
        D: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        self.needs_input_region_update = false;
        let region = compositor.wl_compositor().create_region(qh, ());
        if self.mode != IslandMode::Hidden && self.current_alpha > 0.01 {
            if self.hud.is_some() {
                let hud_w = 320;
                let hud_h = (self.target_y + 44.0) as i32;
                let hud_x = (self.width as i32 - hud_w) / 2;
                region.add(hud_x, 0, hud_w, hud_h);
            } else {
                match self.mode {
                    IslandMode::CompactPill => {
                        if self.bar_style == crate::appearance::BarStyle::Topbar {
                            region.add(0, 0, self.width as i32, 36);
                        } else {
                            let pill_w = self.target_w as i32;
                            let pill_h = (self.target_y + Tokens::ISLAND_COMPACT_H) as i32;
                            let pill_x = (self.width as i32 - pill_w) / 2;
                            region.add(pill_x, 0, pill_w, pill_h);
                        }
                    }
                    _ => {
                        let card_w = self.target_w as i32;
                        let card_h = (self.target_y + self.target_h) as i32;
                        let card_x = (self.width as i32 - card_w) / 2;
                        region.add(card_x, 0, card_w, card_h);
                    }
                }
            }
        } else {
            // Invisible 2px hair strip across top center for immediate edge contact
            let strip_w = 400;
            let strip_x = (self.width as i32 - strip_w) / 2;
            region.add(strip_x, 0, strip_w, 2);
        }
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.commit();
    }

    pub fn init_gpu(&mut self, gpu: &SharedGpu) {
        let mut renderer = gpu
            .create_renderer(self.window_wrapper.clone(), self.width, self.height)
            .expect("Failed to create GlassRenderer for island");

        let expected = (self.width as usize) * (self.height as usize) * 4;
        if let Some(crop) = &self.wallpaper_crop {
            if crop.len() == expected {
                renderer.update_background(self.width, self.height, crop);
            } else {
                self.needs_wallpaper_recrop = true;
            }
        }
        self.renderer = Some(renderer);
    }

    pub fn configure(&mut self, configure: LayerSurfaceConfigure) {
        let prev_w = self.width;
        let prev_h = self.height;
        if configure.new_size.0 != 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 != 0 {
            self.height = configure.new_size.1;
        }
        let size_changed = self.width != prev_w || self.height != prev_h;
        if size_changed {
            self.overlay_dirty = true;
            self.last_overlay_key = 0;
            self.needs_input_region_update = true;
            self.needs_wallpaper_recrop = true;
            self.pos_x = if self.bar_style == crate::appearance::BarStyle::Topbar {
                0
            } else {
                let (mw, _) = crate::compositor::monitor_size();
                ((mw - self.width as i32) / 2).max(0)
            };
        }
        if self.bar_style == crate::appearance::BarStyle::Topbar
            && self.mode == IslandMode::CompactPill
        {
            self.target_w = self.compact_target_w();
            self.current_w = self.target_w;
            self.target_h = self.compact_target_h();
            self.current_h = self.target_h;
            self.target_y = 0.0;
            self.current_y = 0.0;
            self.overlay_dirty = true;
            self.needs_input_region_update = true;
        }
        let expected = (self.width as usize) * (self.height as usize) * 4;
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(self.width, self.height);
            if let Some(crop) = &self.wallpaper_crop {
                if crop.len() == expected {
                    renderer.update_background(self.width, self.height, crop);
                } else {
                    self.needs_wallpaper_recrop = true;
                }
            }
        }
    }

    pub fn update_wallpaper(&mut self, crop: Vec<u8>) {
        let expected = (self.width as usize) * (self.height as usize) * 4;
        if crop.len() != expected {
            self.needs_wallpaper_recrop = true;
            return;
        }
        self.is_wallpaper_light = is_buffer_light(&crop);
        if let Some(renderer) = &mut self.renderer {
            renderer.update_background(self.width, self.height, &crop);
        }
        self.wallpaper_crop = Some(crop);
        self.needs_redraw = true;
    }

    pub fn on_pointer_event(&mut self, event: &PointerEvent) -> bool {
        match event.kind {
            PointerEventKind::Enter { .. } => {
                let lx = event.position.0 as f32;
                let ly = event.position.1 as f32;
                self.cursor_pos = [lx / (self.width as f32), ly / (self.height as f32)];
                self.hot_edge_dwell_start = None;
                if self.mode == IslandMode::Hidden {
                    self.set_mode(IslandMode::CompactPill);
                    self.is_hovered = true;
                    self.last_interaction = Instant::now();
                    if let Some(ls) = &self.layer_surface {
                        ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                    }
                    self.needs_input_region_update = true;
                    return true;
                }
                if self.is_inside_island(lx, ly) {
                    self.is_hovered = true;
                    self.last_interaction = Instant::now();
                    if self.hover_effects {
                        self.hover_ramp
                            .set_active(self.hover_control_key_at(lx, ly));
                    }
                    if let Some(ls) = &self.layer_surface {
                        ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                    }
                    self.needs_input_region_update = true;
                    if self.hover_to_expand
                        && self.mode == IslandMode::CompactPill
                        && self.hud.is_none()
                    {
                        self.hover_dwell_start = Some(Instant::now());
                    }
                } else {
                    self.is_hovered = false;
                    self.hover_ramp.set_active(None);
                    self.opened_via_shortcut = false;
                    self.hover_dwell_start = None;
                    if let Some(ls) = &self.layer_surface {
                        ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                    }
                    self.needs_input_region_update = true;
                }
                true
            }
            PointerEventKind::Leave { .. } => {
                self.is_hovered = false;
                self.hover_ramp.set_active(None);
                self.opened_via_shortcut = false;
                self.opened_via_shortcut = false;
                self.is_pressed = false;
                self.is_swiping = false;
                self.hot_edge_dwell_start = None;
                self.hover_dwell_start = None;
                self.cursor_pos = [-10.0, -10.0];
                self.last_interaction = Instant::now();
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
                self.needs_input_region_update = true;
                true
            }
            PointerEventKind::Motion { .. } => {
                let lx = event.position.0 as f32;
                let ly = event.position.1 as f32;
                self.cursor_pos = [lx / (self.width as f32), ly / (self.height as f32)];

                if self.mode == IslandMode::Hidden {
                    self.set_mode(IslandMode::CompactPill);
                    self.is_hovered = true;
                    self.last_interaction = Instant::now();
                    return true;
                }

                let inside = self.is_inside_island(lx, ly);
                let prev_hover = self.is_hovered;
                if inside {
                    self.is_hovered = true;
                    self.last_interaction = Instant::now();
                    if self.hover_effects {
                        self.hover_ramp
                            .set_active(self.hover_control_key_at(lx, ly));
                    } else {
                        self.hover_ramp.set_active(None);
                    }
                    if self.hover_to_expand
                        && self.mode == IslandMode::CompactPill
                        && self.hud.is_none()
                    {
                        if let Some(start) = self.hover_dwell_start {
                            if start.elapsed() >= Duration::from_millis(70) {
                                self.set_mode(self.default_expanded_mode());
                                self.hover_dwell_start = None;
                            }
                        } else {
                            self.hover_dwell_start = Some(Instant::now());
                        }
                    }
                } else {
                    self.is_hovered = false;
                    self.hover_ramp.set_active(None);
                    self.opened_via_shortcut = false;
                    self.hover_dwell_start = None;
                }

                if self.is_pressed && inside {
                    let dx = lx - self.press_pos[0];
                    let dy = ly - self.press_pos[1];
                    let dist = (dx * dx + dy * dy).sqrt();

                    if dist > 8.0 {
                        self.power_held = None;
                    }

                    let in_cc_slider = self.mode == IslandMode::ControlCenter
                        && self.press_pos[1] >= self.current_y + 84.0
                        && self.press_pos[1] <= self.current_y + 166.0;
                    if in_cc_slider {
                        let island_cx = (self.width as f32) * 0.5;
                        let slider_left = island_cx - 212.0 + 42.0;
                        let slider_w = 330.0f32;
                        let ratio = ((lx - slider_left) / slider_w).clamp(0.0, 1.0);
                        if (self.press_pos[1] - (self.current_y + 103.0)).abs() <= 19.0 {
                            let pct = (ratio * 100.0).round() as u32;
                            if pct != self.sys_stats.vol_pct {
                                let arg = format!("{}%", pct);
                                let _ = Command::new("wpctl")
                                    .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg])
                                    .spawn();
                                self.sys_stats.vol_pct = pct;
                                self.sys_stats.last_poll = Instant::now();
                                self.needs_redraw = true;
                            }
                        } else if (self.press_pos[1] - (self.current_y + 145.0)).abs() <= 19.0 {
                            let pct = (ratio * 100.0).round().max(5.0) as u32;
                            if pct != self.sys_stats.brightness_pct {
                                let arg = format!("{}%", pct);
                                let _ = Command::new("brightnessctl").args(["set", &arg]).spawn();
                                self.sys_stats.brightness_pct = pct;
                                self.sys_stats.last_poll = Instant::now();
                                self.needs_redraw = true;
                            }
                        }
                        return true;
                    }

                    if !self.is_swiping
                        && dx.abs() > 55.0
                        && self.press_time.elapsed() >= Duration::from_millis(80)
                    {
                        self.is_swiping = true;
                        if dx > 0.0 {
                            self.cycle_mode_backward();
                        } else {
                            self.cycle_mode_forward();
                        }
                    }
                }
                (self.hover_effects && (self.is_hovered || self.hover_ramp.is_animating()))
                    || !(self.mode == IslandMode::CompactPill
                        && !self.is_pressed
                        && prev_hover == self.is_hovered)
            }
            PointerEventKind::Press { button, .. } => {
                let lx = event.position.0 as f32;
                let ly = event.position.1 as f32;
                let inside = self.is_inside_island(lx, ly);

                if !inside {
                    self.is_pressed = false;
                    self.is_swiping = false;
                    self.power_held = None;
                    if self.mode != IslandMode::CompactPill && self.mode != IslandMode::Hidden {
                        self.set_mode(IslandMode::CompactPill);
                    }
                    return true;
                }

                // Right click toggles attachment mode: Floating -> Attached Straight -> Attached Curved Notch
                if button == 273 {
                    self.dock_mode = match self.dock_mode {
                        IslandDockMode::Floating => IslandDockMode::AttachedStraight,
                        IslandDockMode::AttachedStraight => IslandDockMode::AttachedCurved,
                        IslandDockMode::AttachedCurved => IslandDockMode::Floating,
                    };
                    self.needs_input_region_update = true;
                    self.animating = true;
                    return true;
                }

                self.is_pressed = true;
                self.is_swiping = false;
                self.press_time = Instant::now();
                self.last_interaction = Instant::now();
                self.press_pos = [lx, ly];

                if self.mode == IslandMode::PowerMenu
                    && self.last_mode_cycle.elapsed() >= Duration::from_millis(400)
                {
                    let island_cx = (self.width as f32) * 0.5;
                    let island_top = self.current_y;
                    let island_w = self.current_w;
                    let item_w = (island_w - 52.0) / 4.0;
                    let start_x = island_cx - island_w * 0.5 + 26.0 + item_w * 0.5;
                    let cy = island_top + 64.0;

                    for idx in 2..=3 {
                        let cx = start_x + (idx as f32) * item_w;
                        if (lx - cx).abs() <= (item_w - 10.0) * 0.5 && (ly - cy).abs() <= 25.0 {
                            self.power_held = Some((idx, Instant::now()));
                            break;
                        }
                    }
                }
                true
            }
            PointerEventKind::Release { button, .. } => {
                let lx = event.position.0 as f32;
                let ly = event.position.1 as f32;
                let dist =
                    ((lx - self.press_pos[0]).powi(2) + (ly - self.press_pos[1]).powi(2)).sqrt();

                if self.is_inside_island(lx, ly)
                    && !self.is_swiping
                    && dist < 12.0
                    && self.press_time.elapsed() < Duration::from_millis(600)
                {
                    if button == 273 {
                        // Right-click toggles between Attached (docked to top edge) and Floating styles
                        self.toggle_dock_mode();
                    } else if button == 274 {
                        // Middle click cycles desktop glass style mode
                        self.style_mode = (self.style_mode + 1.0) % 3.0;
                        self.needs_redraw = true;
                    } else {
                        self.handle_click(self.press_pos[0], self.press_pos[1]);
                    }
                }
                self.is_pressed = false;
                self.is_swiping = false;
                self.power_held = None;
                true
            }
            PointerEventKind::Axis {
                horizontal,
                vertical,
                ..
            } => {
                let lx = event.position.0 as f32;
                let ly = event.position.1 as f32;
                if !self.is_inside_island(lx, ly) || self.mode == IslandMode::Hidden {
                    return false;
                }

                self.last_interaction = Instant::now();
                self.power_held = None;

                let v_delta = if vertical.discrete != 0 {
                    vertical.discrete as f64
                } else if vertical.absolute.abs() > 0.1 {
                    vertical.absolute
                } else {
                    0.0
                };
                let h_delta = if horizontal.discrete != 0 {
                    horizontal.discrete as f64
                } else if horizontal.absolute.abs() > 0.5 {
                    horizontal.absolute
                } else {
                    0.0
                };

                // Vertical scroll on CompactPill expands the Island; never cycles pages horizontally.
                if self.mode == IslandMode::CompactPill && self.hud.is_none() && v_delta > 0.1 {
                    self.set_mode(self.default_expanded_mode());
                    self.last_mode_cycle = Instant::now();
                    self.is_swiping = false;
                    return true;
                }

                // Vertical scroll in expanded Island modes progressively expands/collapses extra details (0..1);
                // once collapsed at 0.0, scrolling up returns to CompactPill.
                if v_delta.abs() > 0.1 {
                    if matches!(
                        self.mode,
                        IslandMode::ControlCenter
                            | IslandMode::Notifications
                            | IslandMode::MusicExpanded
                            | IslandMode::SystemOverview
                    ) {
                        let extra_h = match self.mode {
                            IslandMode::Notifications => 90.0,
                            IslandMode::ControlCenter => 84.0,
                            _ => 52.0,
                        };
                        let step = if vertical.discrete != 0 {
                            vertical.discrete as f32 * 0.25
                        } else {
                            (vertical.absolute as f32) / 90.0
                        };
                        let base_h = if self.mode == IslandMode::ControlCenter {
                            Tokens::ISLAND_EXPANDED_H + 16.0
                        } else {
                            Tokens::ISLAND_EXPANDED_H
                        };
                        if (step > 0.0 && self.control_expand_t < 1.0)
                            || (step < 0.0 && self.control_expand_t > 0.0)
                        {
                            self.control_expand_t = (self.control_expand_t + step).clamp(0.0, 1.0);
                            self.target_h = base_h + extra_h * self.control_expand_t;
                            self.animating = true;
                            self.needs_redraw = true;
                            self.needs_input_region_update = true;
                            return true;
                        }
                        if step < 0.0 && self.control_expand_t <= 0.0 && h_delta.abs() <= 0.1 {
                            self.set_mode(IslandMode::CompactPill);
                        }
                        return true;
                    }
                    if v_delta < -0.1 && h_delta.abs() <= 0.1 {
                        self.set_mode(IslandMode::CompactPill);
                    }
                    return true;
                }

                // Horizontal scroll cycles Island pages cleanly.
                if h_delta.abs() > 0.1
                    && self.last_mode_cycle.elapsed() >= Duration::from_millis(220)
                {
                    if h_delta > 0.0 {
                        self.cycle_mode_forward();
                    } else {
                        self.cycle_mode_backward();
                    }
                    self.last_mode_cycle = Instant::now();
                    self.is_swiping = false;
                    return true;
                }
                true
            }
        }
    }

    fn page_index(mode: IslandMode) -> Option<usize> {
        match mode {
            // Center Island focuses on Overview, Notifications, and Media.
            // Control Center lives on the right screen edge; Power/Session on the left.
            IslandMode::SystemOverview => Some(0),
            IslandMode::Notifications => Some(1),
            IslandMode::MusicExpanded => Some(2),
            _ => None,
        }
    }

    pub fn set_bar_style(&mut self, style: crate::appearance::BarStyle) {
        if self.bar_style == style {
            return;
        }
        self.bar_style = style;
        self.needs_wallpaper_recrop = true;
        if let Some(ls) = &self.layer_surface {
            match style {
                crate::appearance::BarStyle::Topbar => {
                    ls.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
                    ls.set_size(0, 280);
                    ls.set_exclusive_zone(34);
                    self.pos_x = 0;
                }
                crate::appearance::BarStyle::Pill => {
                    ls.set_anchor(Anchor::TOP);
                    ls.set_size(640, 280);
                    ls.set_exclusive_zone(0);
                    let (mw, _) = crate::compositor::monitor_size();
                    self.pos_x = ((mw - 640) / 2).max(0);
                }
            }
            ls.commit();
        }
        if self.mode == IslandMode::CompactPill {
            self.target_w = self.compact_target_w();
            self.target_h = self.compact_target_h();
            self.target_y = self.compact_target_y();
        }
        self.overlay_dirty = true;
        self.last_overlay_key = 0;
        self.needs_input_region_update = true;
        self.needs_redraw = true;
        self.animating = true;
    }

    fn compact_target_w(&self) -> f32 {
        if self.bar_style == crate::appearance::BarStyle::Topbar {
            (self.width as f32).max(640.0)
        } else if self.music.is_playing {
            236.0
        } else if self.show_clock {
            308.0
        } else {
            COMPACT_PILL_W
        }
    }

    fn compact_target_h(&self) -> f32 {
        if self.bar_style == crate::appearance::BarStyle::Topbar {
            34.0
        } else {
            Tokens::ISLAND_COMPACT_H
        }
    }

    fn compact_target_y(&self) -> f32 {
        if self.bar_style == crate::appearance::BarStyle::Topbar {
            0.0
        } else {
            self.dock_mode.dock_y()
        }
    }

    fn set_mode(&mut self, new_mode: IslandMode) {
        if self.mode == new_mode {
            return;
        }
        self.hud = None;
        if !matches!(
            new_mode,
            IslandMode::ControlCenter
                | IslandMode::Notifications
                | IslandMode::MusicExpanded
                | IslandMode::SystemOverview
        ) {
            self.control_expand_t = 0.0;
        }
        let old_mode = self.mode;
        self.prev_mode = old_mode;
        self.mode = new_mode;

        if let (Some(from_idx), Some(to_idx)) =
            (Self::page_index(old_mode), Self::page_index(new_mode))
        {
            if from_idx != to_idx {
                let dir = if (to_idx > from_idx && !(from_idx == 0 && to_idx == 5))
                    || (from_idx == 5 && to_idx == 0)
                {
                    1.0f32
                } else {
                    -1.0f32
                };
                self.transition_from_mode = Some(old_mode);
                self.slide_dir = dir;
                self.slide_offset = dir * 460.0;
                self.slide_vel = 0.0;
            }
        }

        let dock_y = self.dock_mode.dock_y();

        match new_mode {
            IslandMode::Hidden => {
                self.target_w = 160.0;
                self.target_h = 10.0;
                self.target_y = -30.0;
                self.target_alpha = 0.0;
            }
            IslandMode::CompactPill => {
                self.target_w = self.compact_target_w();
                self.target_h = self.compact_target_h();
                self.target_y = self.compact_target_y();
                self.target_alpha = 1.0;
            }
            IslandMode::Notification => {
                // Snug compact notification banner: 420x76px
                self.target_w = 420.0;
                self.target_h = 76.0;
                self.target_y = dock_y;
                self.target_alpha = 1.0;
            }
            IslandMode::MusicExpanded
            | IslandMode::Notifications
            | IslandMode::ControlCenter
            | IslandMode::QuickAccess
            | IslandMode::SystemOverview
            | IslandMode::PowerMenu => {
                // Unified standard geometry: ControlCenter grows smoothly with scroll progress
                self.target_w = Tokens::ISLAND_EXPANDED_W;
                self.target_h = match new_mode {
                    IslandMode::ControlCenter => {
                        Tokens::ISLAND_EXPANDED_H + 16.0 + 84.0 * self.control_expand_t
                    }
                    IslandMode::Notifications => {
                        Tokens::ISLAND_EXPANDED_H + 90.0 * self.control_expand_t
                    }
                    IslandMode::MusicExpanded | IslandMode::SystemOverview => {
                        Tokens::ISLAND_EXPANDED_H + 52.0 * self.control_expand_t
                    }
                    _ => Tokens::ISLAND_EXPANDED_H,
                };
                self.target_y = dock_y;
                self.target_alpha = 1.0;
            }
        }
        self.last_interaction = Instant::now();
        self.last_mode_cycle = Instant::now();
        self.power_held = None;
        self.animating = true;
        self.needs_redraw = true;
        self.needs_input_region_update = true;
    }

    fn cycle_mode_forward(&mut self) {
        let next = match self.mode {
            IslandMode::Hidden | IslandMode::CompactPill => IslandMode::SystemOverview,
            IslandMode::SystemOverview => IslandMode::Notifications,
            IslandMode::Notifications => IslandMode::MusicExpanded,
            IslandMode::MusicExpanded => IslandMode::CompactPill,
            IslandMode::Notification => IslandMode::Notifications,
            _ => IslandMode::CompactPill,
        };
        self.set_mode(next);
    }

    fn cycle_mode_backward(&mut self) {
        let prev = match self.mode {
            IslandMode::Hidden | IslandMode::CompactPill => IslandMode::MusicExpanded,
            IslandMode::SystemOverview => IslandMode::CompactPill,
            IslandMode::Notifications => IslandMode::SystemOverview,
            IslandMode::MusicExpanded => IslandMode::Notifications,
            IslandMode::Notification => IslandMode::Notifications,
            _ => IslandMode::CompactPill,
        };
        self.set_mode(prev);
    }

    #[allow(dead_code)]
    pub fn config_path() -> String {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{}/.config/liquid-glass/config.json", home)
    }

    pub fn load_config_values() -> (
        IslandDockMode,
        f32,
        f32,
        Vec<QuickAccessApp>,
        f32,
        u32,
        f32,
        f32,
        bool,
        bool,
    ) {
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

        if let Ok(content) = std::fs::read_to_string(&conf_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                let island_val = val.get("island");
                let dock_mode = island_val
                    .and_then(|i| i.get("edge_style").or_else(|| i.get("dock")))
                    .or_else(|| val.get("edge_style"))
                    .and_then(|s| s.as_str())
                    .map(IslandDockMode::from_str)
                    .unwrap_or(IslandDockMode::AttachedCurved);
                let fillet_compact = island_val
                    .and_then(|i| {
                        i.get("fillet_radius_compact")
                            .or_else(|| i.get("fillet_compact"))
                    })
                    .or_else(|| val.get("fillet_radius_compact"))
                    .or_else(|| val.get("fillet_compact"))
                    .and_then(|f| f.as_f64())
                    .map(|f| f as f32)
                    .unwrap_or(10.0);
                let fillet_expanded = island_val
                    .and_then(|i| {
                        i.get("fillet_radius_expanded")
                            .or_else(|| i.get("fillet_radius"))
                            .or_else(|| i.get("fillet_expanded"))
                    })
                    .or_else(|| val.get("fillet_radius_expanded"))
                    .or_else(|| val.get("fillet_radius"))
                    .or_else(|| val.get("fillet_expanded"))
                    .and_then(|f| f.as_f64())
                    .map(|f| f as f32)
                    .unwrap_or(24.0);
                let quick_access = island_val
                    .and_then(|i| i.get("quick_access"))
                    .or_else(|| val.get("quick_access"))
                    .and_then(|q| serde_json::from_value::<Vec<QuickAccessApp>>(q.clone()).ok())
                    .unwrap_or_else(QuickAccessApp::defaults);
                let style_mode = island_val
                    .and_then(|i| i.get("style_mode"))
                    .or_else(|| val.get("style_mode"))
                    .and_then(|s| s.as_f64())
                    .map(|s| s as f32)
                    .unwrap_or(2.0);
                let theme_mode = island_val
                    .and_then(|i| i.get("theme_mode"))
                    .or_else(|| val.get("theme_mode"))
                    .and_then(|t| t.as_u64())
                    .map(|t| t as u32)
                    .unwrap_or(0);
                let blur_radius = island_val
                    .and_then(|i| i.get("blur_radius").or_else(|| i.get("blur")))
                    .or_else(|| val.get("blur_radius"))
                    .or_else(|| val.get("blur"))
                    .and_then(|b| b.as_f64())
                    .map(|b| b as f32)
                    .unwrap_or(0.0);
                let anim_speed = island_val
                    .and_then(|i| i.get("animation_speed").or_else(|| i.get("speed")))
                    .or_else(|| val.get("animation_speed"))
                    .or_else(|| val.get("speed"))
                    .and_then(|s| s.as_f64())
                    .map(|s| s as f32)
                    .unwrap_or(1.0);
                let hover_to_expand = island_val
                    .and_then(|i| i.get("hover_to_expand").or_else(|| i.get("hover_expand")))
                    .or_else(|| val.get("hover_to_expand"))
                    .and_then(|h| h.as_bool())
                    .unwrap_or(true);
                let auto_hide = island_val
                    .and_then(|i| i.get("auto_hide"))
                    .or_else(|| val.get("auto_hide"))
                    .and_then(|h| h.as_bool())
                    .unwrap_or(true);
                return (
                    dock_mode,
                    fillet_compact,
                    fillet_expanded,
                    quick_access,
                    style_mode,
                    theme_mode,
                    blur_radius,
                    anim_speed,
                    hover_to_expand,
                    auto_hide,
                );
            }
        }
        let dock_path = format!("{}/.config/liquid-glass/island_dock.txt", home);
        let dock_mode = if let Ok(content) = std::fs::read_to_string(&dock_path) {
            IslandDockMode::from_str(&content)
        } else {
            IslandDockMode::AttachedCurved
        };
        (
            dock_mode,
            10.0,
            24.0,
            QuickAccessApp::defaults(),
            2.0,
            0,
            0.0,
            1.0,
            true,
            true,
        )
    }

    pub fn save_config(&self) {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = format!("{}/.config/atlantis", home);
        let _ = std::fs::create_dir_all(&dir);
        let conf_path = format!("{dir}/config.json");
        let mut root_val = std::fs::read_to_string(&conf_path)
            .ok()
            .and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok())
            .unwrap_or_else(|| serde_json::json!({}));

        // Remove legacy flat keys to keep the file cleanly organized by component
        if let Some(obj) = root_val.as_object_mut() {
            obj.remove("edge_style");
            obj.remove("fillet_radius_compact");
            obj.remove("fillet_radius_expanded");
            obj.remove("quick_access");
        }

        // Global defaults
        root_val["theme_mode"] = serde_json::json!(self.theme_mode);
        root_val["style_mode"] = serde_json::json!(self.style_mode);
        root_val["app_backdrop_solid"] = serde_json::json!(self.app_backdrop_solid);
        root_val["power_save"] = serde_json::json!(self.power_save);
        root_val["hover_effects"] = serde_json::json!(self.hover_effects);
        root_val["font_scale"] = serde_json::json!(glass_core::font::UIFont::global_scale());
        root_val["blur_radius"] = serde_json::json!(self.blur_radius);
        root_val["animation_speed"] = serde_json::json!(self.anim_speed);
        root_val["accent_color"] = serde_json::json!([
            self.accent_color[0],
            self.accent_color[1],
            self.accent_color[2]
        ]);
        root_val["pure_bw"] = serde_json::json!(self.pure_bw);
        let mut wp_obj = root_val
            .get("wallpaper")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        wp_obj["music_enabled"] = serde_json::json!(self.wp_music_enabled);
        if !self.wp_music_path.is_empty() {
            wp_obj["music_path"] = serde_json::json!(self.wp_music_path);
        }
        wp_obj["volume"] = serde_json::json!(self.wp_volume);
        root_val["wallpaper"] = wp_obj;

        // Island component section
        let mut island_obj = root_val
            .get("island")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        island_obj["edge_style"] = serde_json::json!(self.dock_mode.as_str());
        island_obj["fillet_radius_compact"] = serde_json::json!(self.fillet_radius_compact);
        island_obj["fillet_radius_expanded"] = serde_json::json!(self.fillet_radius_expanded);
        island_obj["blur_radius"] = serde_json::json!(self.blur_radius);
        island_obj["style_mode"] = serde_json::json!(self.style_mode);
        island_obj["animation_speed"] = serde_json::json!(self.anim_speed);
        island_obj["hover_to_expand"] = serde_json::json!(self.hover_to_expand);
        island_obj["quick_access"] = serde_json::json!(self.quick_access);
        root_val["island"] = island_obj;

        // Clock component section
        if root_val.get("clock").is_none() {
            root_val["clock"] = serde_json::json!({
                "enabled": true,
                "style_mode": self.style_mode,
                "blur_radius": self.blur_radius,
                "animation_speed": 1.0,
            });
        }

        // Todo component section
        if root_val.get("todo").is_none() {
            root_val["todo"] = serde_json::json!({
                "enabled": true,
                "style_mode": self.style_mode,
                "blur_radius": self.blur_radius,
                "animation_speed": 1.0,
            });
        }

        if let Ok(formatted) = serde_json::to_string_pretty(&root_val) {
            let _ = std::fs::write(&conf_path, formatted);
        }
        let _ = std::fs::write(format!("{dir}/island_dock.txt"), self.dock_mode.as_str());
    }

    pub fn set_dock_mode(&mut self, mode: IslandDockMode) {
        self.dock_mode = mode;
        if self.mode != IslandMode::Hidden {
            self.target_y = mode.dock_y();
            self.animating = true;
            self.needs_redraw = true;
            self.needs_input_region_update = true;
        }
        self.save_config();
    }

    pub fn toggle_dock_mode(&mut self) {
        let next = self.dock_mode.next();
        self.set_dock_mode(next);
    }

    pub fn set_fillet_radius(&mut self, r: f32) {
        self.fillet_radius_compact = r.clamp(4.0, 32.0);
        self.fillet_radius_expanded = (r * 2.2).clamp(8.0, 48.0);
        self.needs_redraw = true;
        self.needs_input_region_update = true;
        self.save_config();
    }

    pub fn set_fillet_radius_compact(&mut self, r: f32) {
        self.fillet_radius_compact = r.clamp(4.0, 32.0);
        self.needs_redraw = true;
        self.needs_input_region_update = true;
        self.save_config();
    }

    pub fn set_fillet_radius_expanded(&mut self, r: f32) {
        self.fillet_radius_expanded = r.clamp(4.0, 48.0);
        self.needs_redraw = true;
        self.needs_input_region_update = true;
        self.save_config();
    }

    pub fn reload_config(&mut self) {
        let (mode, r_c, r_e, apps, style, theme, blur, speed, hover, auto_hide) =
            Self::load_config_values();
        self.fillet_radius_compact = r_c;
        self.fillet_radius_expanded = r_e;
        self.quick_access = apps;
        self.style_mode = style;
        self.theme_mode = theme;
        self.blur_radius = blur;
        self.anim_speed = speed;
        self.hover_to_expand = hover;
        self.auto_hide = auto_hide;
        self.set_dock_mode(mode);
    }

    fn toggle(&mut self) {
        match self.mode {
            IslandMode::Hidden | IslandMode::CompactPill => {
                self.opened_via_shortcut = true;
                self.set_mode(self.default_expanded_mode());
                self.last_interaction = Instant::now();
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
                self.needs_input_region_update = true;
                self.needs_redraw = true;
            }
            _ => {
                self.opened_via_shortcut = false;
                if self.is_window_overlapping {
                    self.set_mode(IslandMode::Hidden);
                } else {
                    self.set_mode(IslandMode::CompactPill);
                }
                if let Some(ls) = &self.layer_surface {
                    ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                }
                self.needs_input_region_update = true;
                self.needs_redraw = true;
            }
        }
    }

    #[allow(clippy::type_complexity)]
    pub fn check_ipc(
        &mut self,
    ) -> (
        Option<f32>,
        Option<u32>,
        Option<f32>,
        bool,
        bool,
        bool,
        Option<String>,
        bool,
    ) {
        let mut style_changed = None;
        let mut theme_changed = None;
        let mut blur_changed = None;
        let mut toggle_todo = false;
        let mut toggle_clock = false;
        let mut toggle_dock = false;
        let mut toggle_launcher = false;
        let mut clock_theme_changed: Option<String> = None;
        while let Ok(evt) = self.ipc_rx.try_recv() {
            match evt {
                IslandIpcEvent::TriggerRipple(pos) => {
                    self.pending_ripple = Some(pos);
                }
                IslandIpcEvent::Toggle => self.toggle(),
                IslandIpcEvent::ShowMode(m) => {
                    if self.mode == m && m != IslandMode::CompactPill {
                        self.set_mode(IslandMode::CompactPill);
                    } else {
                        self.set_mode(m);
                    }
                }
                IslandIpcEvent::ToggleTodo => {
                    toggle_todo = true;
                }
                IslandIpcEvent::ToggleClock => {
                    toggle_clock = true;
                }
                IslandIpcEvent::ToggleControls => {
                    self.pending_toggle_controls = true;
                }
                IslandIpcEvent::TogglePowerMenu => {
                    self.pending_toggle_power = true;
                }
                IslandIpcEvent::ToggleClipboard => {
                    self.pending_toggle_clipboard = true;
                }
                IslandIpcEvent::ToggleWallpaper => {
                    self.pending_toggle_wallpaper = true;
                }
                IslandIpcEvent::ToggleRecord => {
                    self.pending_toggle_record = true;
                }
                IslandIpcEvent::ToggleTools => {
                    self.pending_toggle_tools = true;
                }
                IslandIpcEvent::ShowOsd(kind, val) => {
                    self.pending_osd = Some((kind, val));
                }
                IslandIpcEvent::SetDockIcons(mode) => {
                    self.pending_dock_icons = Some(mode);
                }
                IslandIpcEvent::SetEdgePosition(mode) => {
                    self.pending_edge_position = Some(mode);
                }
                IslandIpcEvent::SetPanelLayout(mode) => {
                    self.pending_panel_layout = Some(mode);
                }
                IslandIpcEvent::SetSubGlass(mode) => {
                    self.pending_sub_glass = Some(mode);
                }
                IslandIpcEvent::SetTrayStrip(mode) => {
                    self.pending_tray_strip = Some(mode);
                }
                IslandIpcEvent::ToggleSettings => {
                    self.pending_toggle_settings = true;
                }
                IslandIpcEvent::ToggleTray => {
                    self.pending_toggle_tray = true;
                }
                IslandIpcEvent::OpenNotifs => {
                    self.pending_open_notifs = true;
                }
                IslandIpcEvent::ClearNotifs => {
                    self.notif_history.clear();
                    self.active_notif = None;
                    self.save_notif_history();
                    self.overlay_dirty = true;
                    self.needs_redraw = true;
                }
                IslandIpcEvent::OpenWindows => {
                    self.pending_open_windows = true;
                }
                IslandIpcEvent::OpenKeys => {
                    self.pending_open_keys = true;
                }
                IslandIpcEvent::ToggleAppDock => {
                    toggle_dock = true;
                }
                IslandIpcEvent::ToggleLauncher => {
                    toggle_launcher = true;
                }
                IslandIpcEvent::NextMenu => self.cycle_mode_forward(),
                IslandIpcEvent::PrevMenu => self.cycle_mode_backward(),
                IslandIpcEvent::SetStyle(s) => {
                    self.style_mode = s;
                    self.needs_redraw = true;
                    style_changed = Some(s);
                    self.save_config();
                }
                IslandIpcEvent::CycleStyle => {
                    self.style_mode = (self.style_mode + 1.0) % 3.0;
                    self.needs_redraw = true;
                    style_changed = Some(self.style_mode);
                    self.save_config();
                }
                IslandIpcEvent::ToggleAppBackdrop => {
                    self.app_backdrop_solid = !self.app_backdrop_solid;
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::SetAppBackdrop(v) => {
                    self.app_backdrop_solid = v;
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::TogglePowerSave => {
                    self.power_save = !self.power_save;
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::SetPowerSave(v) => {
                    self.power_save = v;
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::ToggleHoverEffects => {
                    self.hover_effects = !self.hover_effects;
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::SetHoverEffects(v) => {
                    self.hover_effects = v;
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::SetFontScale(fs) => {
                    glass_core::font::UIFont::set_global_scale(fs);
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::SetTheme(t) => {
                    self.theme_mode = t;
                    self.needs_redraw = true;
                    theme_changed = Some(t);
                    self.save_config();
                }
                IslandIpcEvent::CycleTheme => {
                    self.theme_mode = (self.theme_mode + 1) % 3;
                    self.needs_redraw = true;
                    theme_changed = Some(self.theme_mode);
                    self.save_config();
                }
                IslandIpcEvent::Notification(notif) => {
                    self.notif_history
                        .retain(|n| !(n.app == notif.app && n.summary == notif.summary));
                    self.notif_history.insert(0, notif.clone());
                    self.notif_history.truncate(20);
                    self.save_notif_history();
                    if !self.dnd_enabled {
                        self.active_notif = Some(notif);
                        self.set_mode(IslandMode::Notification);
                    } else {
                        self.needs_redraw = true;
                    }
                }
                IslandIpcEvent::SetDock(d) => self.set_dock_mode(d),
                IslandIpcEvent::ToggleDock => self.toggle_dock_mode(),
                IslandIpcEvent::SetFillet(r) => self.set_fillet_radius(r),
                IslandIpcEvent::SetFilletCompact(r) => self.set_fillet_radius_compact(r),
                IslandIpcEvent::SetFilletExpanded(r) => self.set_fillet_radius_expanded(r),
                IslandIpcEvent::SetBlur(b) => {
                    self.blur_radius = b.clamp(0.0, 48.0);
                    self.needs_redraw = true;
                    blur_changed = Some(self.blur_radius);
                    self.save_config();
                }
                IslandIpcEvent::SetSpeed(s) => {
                    self.anim_speed = s.clamp(0.1, 5.0);
                    self.needs_redraw = true;
                    self.save_config();
                }
                IslandIpcEvent::ToggleHoverExpand => {
                    self.hover_to_expand = !self.hover_to_expand;
                    self.save_config();
                }
                IslandIpcEvent::SetHoverExpand(h) => {
                    self.hover_to_expand = h;
                    self.save_config();
                }
                IslandIpcEvent::ReloadConfig => self.reload_config(),
                IslandIpcEvent::ToggleAutoHide => {
                    self.auto_hide = !self.auto_hide;
                    if !self.auto_hide && self.mode == IslandMode::Hidden {
                        self.set_mode(IslandMode::CompactPill);
                    }
                }
                IslandIpcEvent::SetAutoHide(val) => {
                    self.auto_hide = val;
                    if !self.auto_hide && self.mode == IslandMode::Hidden {
                        self.set_mode(IslandMode::CompactPill);
                    }
                }
                IslandIpcEvent::VolumeUp => {
                    let _ = Command::new("wpctl")
                        .args(["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", "5%+"])
                        .status();
                    let (vol, muted) = query_wpctl_volume();
                    self.sys_stats.vol_pct = vol;
                    self.sys_stats.vol_muted = muted;
                    let text = if muted {
                        "Muted".into()
                    } else {
                        format!("{}%", vol)
                    };
                    self.trigger_hud(HudKind::Volume, vol as f32 / 100.0, text);
                }
                IslandIpcEvent::VolumeDown => {
                    let _ = Command::new("wpctl")
                        .args(["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", "5%-"])
                        .status();
                    let (vol, muted) = query_wpctl_volume();
                    self.sys_stats.vol_pct = vol;
                    self.sys_stats.vol_muted = muted;
                    let text = if muted {
                        "Muted".into()
                    } else {
                        format!("{}%", vol)
                    };
                    self.trigger_hud(HudKind::Volume, vol as f32 / 100.0, text);
                }
                IslandIpcEvent::VolumeSet(pct) => {
                    let val_f = pct as f32 / 100.0;
                    let _ = Command::new("wpctl")
                        .args([
                            "set-volume",
                            "-l",
                            "1.5",
                            "@DEFAULT_AUDIO_SINK@",
                            &format!("{:.2}", val_f),
                        ])
                        .status();
                    let (vol, muted) = query_wpctl_volume();
                    self.sys_stats.vol_pct = vol;
                    self.sys_stats.vol_muted = muted;
                    let text = if muted {
                        "Muted".into()
                    } else {
                        format!("{}%", vol)
                    };
                    self.trigger_hud(HudKind::Volume, vol as f32 / 100.0, text);
                }
                IslandIpcEvent::VolumeToggleMute => {
                    let _ = Command::new("wpctl")
                        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                        .status();
                    let (vol, muted) = query_wpctl_volume();
                    self.sys_stats.vol_pct = vol;
                    self.sys_stats.vol_muted = muted;
                    let text = if muted {
                        "Muted".into()
                    } else {
                        format!("{}%", vol)
                    };
                    self.trigger_hud(HudKind::Volume, vol as f32 / 100.0, text);
                }
                IslandIpcEvent::BrightnessUp => {
                    let _ = Command::new("brightnessctl").args(["set", "5%+"]).status();
                    let bri = query_brightness();
                    self.sys_stats.brightness_pct = bri;
                    self.trigger_hud(HudKind::Brightness, bri as f32 / 100.0, format!("{}%", bri));
                }
                IslandIpcEvent::BrightnessDown => {
                    let _ = Command::new("brightnessctl").args(["set", "5%-"]).status();
                    let bri = query_brightness();
                    self.sys_stats.brightness_pct = bri;
                    self.trigger_hud(HudKind::Brightness, bri as f32 / 100.0, format!("{}%", bri));
                }
                IslandIpcEvent::BrightnessSet(pct) => {
                    let _ = Command::new("brightnessctl")
                        .args(["set", &format!("{}%", pct)])
                        .status();
                    let bri = query_brightness();
                    self.sys_stats.brightness_pct = bri;
                    self.trigger_hud(HudKind::Brightness, bri as f32 / 100.0, format!("{}%", bri));
                }
                IslandIpcEvent::SwitchAudioSink => {
                    self.toggle_audio_sink();
                }
                IslandIpcEvent::SetClockTheme(theme) => {
                    clock_theme_changed = Some(theme);
                }
                IslandIpcEvent::Toast { app, title, body } => {
                    self.show_toast(&app, &title, &body);
                }
            }
        }
        (
            style_changed,
            theme_changed,
            blur_changed,
            toggle_todo,
            toggle_clock,
            toggle_dock,
            clock_theme_changed,
            toggle_launcher,
        )
    }

    // Wake at the expiration deadline once the entrance animation settles.
    pub fn next_timeout(&self) -> Option<Duration> {
        let mut delay = self.retract_in();
        if self.mode == IslandMode::Notification {
            if let Some(notif) = &self.active_notif {
                delay = Some(
                    Duration::from_secs_f32(self.notif_timeout_secs)
                        .saturating_sub(notif.timestamp.elapsed()),
                );
            }
        }
        if let Some(hud) = &self.hud {
            let remaining = hud.expires.saturating_duration_since(Instant::now());
            delay = Some(delay.map_or(remaining, |d| d.min(remaining)));
        }
        delay
    }

    fn retract_in(&self) -> Option<Duration> {
        let expanded_idle = !self.is_hovered
            && !self.is_pressed
            && self.hud.is_none()
            && matches!(
                self.mode,
                IslandMode::MusicExpanded
                    | IslandMode::Notifications
                    | IslandMode::ControlCenter
                    | IslandMode::QuickAccess
                    | IslandMode::SystemOverview
                    | IslandMode::PowerMenu
            );

        let grace_ms = if self.opened_via_shortcut { 8000 } else { 1200 };
        expanded_idle.then(|| {
            Duration::from_millis(grace_ms).saturating_sub(self.last_interaction.elapsed())
        })
    }

    pub fn update_physics(&mut self, dt: f32) -> bool {
        if self.power_save {
            let changed = (self.current_w - self.target_w).abs() > 0.5
                || (self.current_h - self.target_h).abs() > 0.5
                || (self.current_y - self.target_y).abs() > 0.5
                || (self.current_alpha - self.target_alpha).abs() > 0.01;
            self.current_w = self.target_w;
            self.current_h = self.target_h;
            self.current_y = self.target_y;
            self.current_alpha = self.target_alpha;
            self.vel_w = 0.0;
            self.vel_h = 0.0;
            self.vel_y = 0.0;
            self.vel_alpha = 0.0;
            if self.mode == IslandMode::Notification {
                if let Some(notif) = &self.active_notif {
                    if notif.timestamp.elapsed().as_secs_f32() > self.notif_timeout_secs {
                        self.active_notif = None;
                        let return_mode = if self.prev_mode == IslandMode::Hidden {
                            IslandMode::Hidden
                        } else {
                            IslandMode::CompactPill
                        };
                        self.set_mode(return_mode);
                    }
                }
            }
            if let Some(ref hud) = self.hud {
                if Instant::now() >= hud.expires {
                    self.hud = None;
                    self.set_mode(self.mode);
                }
            }
            if self.retract_in() == Some(Duration::ZERO) {
                self.set_mode(IslandMode::CompactPill);
            }
            if changed || self.power_held.is_some() {
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
            self.animating = self.power_held.is_some();
            self.hover_ramp.clear();
            return self.power_held.is_some();
        }
        let effective_dt = (dt * self.anim_speed).clamp(0.0, 0.05);

        // Crisp Apple Liquid Motion: snappy settle with gentle overshoot (~0.79 damping ratio).
        let spring_k = 360.0f32;
        let damping = 30.0f32;

        let min_w = if self.mode == IslandMode::Hidden {
            self.target_w
        } else {
            Tokens::ISLAND_COMPACT_W * 0.6
        };
        let min_h = if self.mode == IslandMode::Hidden {
            self.target_h
        } else {
            Tokens::ISLAND_COMPACT_H * 0.6
        };

        let max_sub_dt = 1.0 / 240.0;
        let steps = (effective_dt / max_sub_dt).ceil().clamp(1.0, 12.0) as usize;
        let sub_dt = effective_dt / steps as f32;
        for _ in 0..steps {
            let squash_h = -self.vel_w * 0.14 * (self.current_h / self.current_w.max(20.0));
            let squash_w = -self.vel_h * 0.14 * (self.current_w / self.current_h.max(20.0));

            let force_w =
                -spring_k * (self.current_w - self.target_w) - damping * self.vel_w + squash_w;
            self.vel_w += force_w * sub_dt;
            self.current_w = (self.current_w + self.vel_w * sub_dt).max(min_w);

            let force_h =
                -spring_k * (self.current_h - self.target_h) - damping * self.vel_h + squash_h;
            self.vel_h += force_h * sub_dt;
            self.current_h = (self.current_h + self.vel_h * sub_dt).max(min_h);

            let force_y = -spring_k * (self.current_y - self.target_y) - damping * self.vel_y;
            self.vel_y += force_y * sub_dt;
            self.current_y += self.vel_y * sub_dt;

            let force_a =
                -spring_k * (self.current_alpha - self.target_alpha) - damping * self.vel_alpha;
            self.vel_alpha += force_a * sub_dt;
            self.current_alpha = (self.current_alpha + self.vel_alpha * sub_dt).clamp(0.0, 1.0);
        }

        let mut settling = (self.current_w - self.target_w).abs() < 0.5
            && (self.current_h - self.target_h).abs() < 0.5
            && (self.current_y - self.target_y).abs() < 0.5
            && (self.current_alpha - self.target_alpha).abs() < 0.01
            && self.vel_w.abs() < 1.0
            && self.vel_h.abs() < 1.0
            && self.vel_y.abs() < 1.0;

        if self.mode == IslandMode::Hidden && self.current_alpha <= 0.02 && self.current_y <= -25.0
        {
            settling = true;
        }

        let mut slide_settling = true;
        if self.transition_from_mode.is_some() {
            let force_slide = -520.0 * self.slide_offset - 38.0 * self.slide_vel;
            self.slide_vel += force_slide * effective_dt;
            self.slide_offset += self.slide_vel * effective_dt;

            if self.slide_offset.abs() < 0.5 && self.slide_vel.abs() < 1.0 {
                self.slide_offset = 0.0;
                self.slide_vel = 0.0;
                self.transition_from_mode = None;
            } else {
                slide_settling = false;
            }
        }

        if settling {
            self.current_w = self.target_w;
            self.current_h = self.target_h;
            self.current_y = self.target_y;
            self.current_alpha = self.target_alpha;
            self.vel_w = 0.0;
            self.vel_h = 0.0;
            self.vel_y = 0.0;
            self.vel_alpha = 0.0;
        }

        if !settling || !slide_settling {
            self.animating = true;
            self.needs_redraw = true;
        }

        let mut expired = false;
        // Notification expiration timer
        if self.mode == IslandMode::Notification {
            if let Some(notif) = &self.active_notif {
                if notif.timestamp.elapsed().as_secs_f32() > self.notif_timeout_secs {
                    expired = true;
                    self.active_notif = None;
                    let return_mode = if self.prev_mode == IslandMode::Hidden {
                        IslandMode::Hidden
                    } else {
                        IslandMode::CompactPill
                    };
                    self.set_mode(return_mode);
                }
            }
        }

        // Advance live/simulated music playback and spinning disc
        if self.music.is_playing && self.mode != IslandMode::Hidden {
            self.music.elapsed_sec += dt;
            self.music.disc_rotation += dt * 3.5;
            if self.music.elapsed_sec >= self.music.duration_sec {
                self.music.elapsed_sec = 0.0;
            }
            self.music.progress =
                (self.music.elapsed_sec / self.music.duration_sec).clamp(0.0, 1.0);
        }

        // Active HUD timeout check
        if let Some(ref hud) = self.hud {
            if Instant::now() < hud.expires {
                self.target_w = 320.0;
                self.target_h = 44.0;
                self.target_y = self.dock_mode.dock_y();
                self.target_alpha = 1.0;
            } else {
                expired = true;
                self.hud = None;
                self.target_w = match self.mode {
                    IslandMode::CompactPill => {
                        if self.music.is_playing {
                            236.0
                        } else {
                            COMPACT_PILL_W
                        }
                    }
                    IslandMode::Notification => 420.0,
                    IslandMode::Hidden => 160.0,
                    _ => Tokens::ISLAND_EXPANDED_W,
                };
                self.target_h = match self.mode {
                    IslandMode::CompactPill => Tokens::ISLAND_COMPACT_H,
                    IslandMode::Notification => 76.0,
                    IslandMode::Hidden => 10.0,
                    _ => Tokens::ISLAND_EXPANDED_H,
                };
                self.target_y = self.dock_mode.dock_y();
                self.animating = true;
                self.needs_redraw = true;
                self.needs_input_region_update = true;
            }
        }

        // Hover to expand dwell trigger (crisp 70ms responsiveness)
        if self.hover_to_expand
            && self.is_hovered
            && self.mode == IslandMode::CompactPill
            && self.hud.is_none()
        {
            if let Some(start) = self.hover_dwell_start {
                if start.elapsed() >= Duration::from_millis(70) {
                    self.set_mode(self.default_expanded_mode());
                    self.hover_dwell_start = None;
                }
            }
        }

        let retracting = self.retract_in() == Some(Duration::ZERO);
        if retracting {
            self.set_mode(IslandMode::CompactPill);
        }

        // Power menu hold-to-confirm progress update
        let mut hold_active = false;
        if let Some((idx, start)) = self.power_held {
            hold_active = true;
            if start.elapsed() >= Duration::from_millis(1200) {
                self.power_held = None;
                match idx {
                    2 => {
                        let _ = Command::new("systemctl").arg("reboot").spawn();
                    }
                    3 => {
                        let _ = Command::new("systemctl").arg("poweroff").spawn();
                    }
                    _ => {}
                }
                self.set_mode(IslandMode::CompactPill);
            }
        }

        let hover_anim = self.hover_ramp.update(dt);
        if hover_anim {
            self.overlay_dirty = true;
            self.needs_redraw = true;
        }

        let is_active = !settling
            || hover_anim
            || self.hover_ramp.is_animating()
            || (!self.power_save
                && self.music.is_playing
                && matches!(
                    self.mode,
                    IslandMode::CompactPill | IslandMode::MusicExpanded
                ))
            || expired
            || !slide_settling
            || (!self.power_save
                && self.hover_dwell_start.is_some()
                && self.mode == IslandMode::CompactPill)
            || hold_active
            || retracting;
        self.animating = is_active;
        is_active
    }

    pub fn check_music(&mut self) {
        let poll_interval = if self.power_save {
            Duration::from_secs(10)
        } else if self.music.is_playing {
            Duration::from_millis(2000)
        } else {
            Duration::from_millis(5000)
        };
        // Apply any completed async media poll first (never blocks the UI thread).
        if let Some(rx) = &self.media_poll_rx {
            if let Ok(res) = rx.try_recv() {
                self.media_poll_rx = None;
                self.apply_media_poll(res);
            }
        }
        // Apply async art fetch even between polls.
        if let Ok(mut guard) = self.music.art_pending.try_lock() {
            if let Some((url, big, small, wide, is_wide)) = guard.take() {
                if url == self.music.art_url {
                    self.music.art_thumbnail = Some(big);
                    self.music.art_thumb_small = Some(small);
                    self.music.art_thumb_wide = Some(wide);
                    self.music.is_video = is_wide;
                    self.needs_redraw = true;
                }
            }
        }
        if let Ok(mut guard) = self.music.lyrics_pending.try_lock() {
            if let Some((k, lines)) = guard.take() {
                if k == self.music.lyrics_key {
                    self.music.lyrics_lines = lines;
                    self.overlay_dirty = true;
                }
            }
        }

        if self.media_poll_rx.is_some() || self.last_music_poll.elapsed() < poll_interval {
            return;
        }
        self.last_music_poll = Instant::now();

        let prev_playing = self.music.is_playing;
        let prev_title = self.music.title.clone();
        let mode_is_music = self.mode == IslandMode::MusicExpanded;
        let (tx, rx) = std::sync::mpsc::channel();
        self.media_poll_rx = Some(rx);
        std::thread::spawn(move || {
            let mut res = MediaPollResult {
                has_player: false,
                is_playing: false,
                meta_line: None,
                pos_sec: None,
            };
            if let Ok(out) = Command::new("playerctl").args(["status"]).output() {
                if out.status.success() {
                    res.has_player = true;
                    let status_str = String::from_utf8_lossy(&out.stdout).trim().to_lowercase();
                    res.is_playing = status_str.contains("playing");
                    let need_meta = res.is_playing
                        || prev_playing
                        || prev_title.is_empty()
                        || prev_title == "No Media Playing"
                        || mode_is_music;
                    if need_meta {
                        if let Ok(meta_out) = Command::new("playerctl")
                            .args([
                                "metadata",
                                "--format",
                                "{{title}}||{{artist}}||{{mpris:length}}||{{mpris:artUrl}}||{{album}}||{{xesam:url}}||{{playerName}}",
                            ])
                            .output()
                        {
                            if meta_out.status.success() {
                                res.meta_line = Some(String::from_utf8_lossy(&meta_out.stdout).into_owned());
                            }
                        }
                    }
                    if res.is_playing {
                        if let Ok(pos_out) = Command::new("playerctl").args(["position"]).output() {
                            if pos_out.status.success() {
                                res.pos_sec = String::from_utf8_lossy(&pos_out.stdout)
                                    .trim()
                                    .parse::<f32>()
                                    .ok();
                            }
                        }
                    }
                }
            }
            let _ = tx.send(res);
        });
    }

    fn apply_media_poll(&mut self, res: MediaPollResult) {
        if !res.has_player {
            self.music.is_playing = false;
            if self.music.title.is_empty() || self.music.title == "Starboy" {
                self.music.title = "No Media Playing".to_string();
                self.music.artist = "System Idle".to_string();
            }
            return;
        }
        let was_playing = self.music.is_playing;
        self.music.is_playing = res.is_playing;
        if self.mode == IslandMode::CompactPill && self.hud.is_none() {
            let desired_w = self.compact_target_w();
            if (self.target_w - desired_w).abs() > 0.5 {
                self.target_w = desired_w;
                self.animating = true;
                self.needs_input_region_update = true;
                self.needs_redraw = true;
            }
        }
        if self.music.is_playing && !was_playing && self.mode == IslandMode::Hidden {
            self.set_mode(IslandMode::CompactPill);
        }
        if let Some(text) = res.meta_line {
            let parts: Vec<&str> = text.trim().split("||").collect();
            if !parts.is_empty() && !parts[0].is_empty() {
                self.music.title = parts[0].to_string();
            }
            if parts.len() > 1 && !parts[1].is_empty() {
                self.music.artist = parts[1].to_string();
            }
            let new_lk = format!("{}|{}", self.music.artist, self.music.title);
            if new_lk != self.music.lyrics_key
                && !self.music.title.is_empty()
                && self.music.artist != "System Idle"
            {
                self.music.lyrics_key = new_lk.clone();
                self.music.lyrics_lines.clear();
                spawn_lyrics_fetch(
                    self.music.artist.clone(),
                    self.music.title.clone(),
                    new_lk,
                    self.music.lyrics_pending.clone(),
                );
            }
            if parts.len() > 2 {
                if let Ok(len_us) = parts[2].parse::<f32>() {
                    if len_us > 1000.0 {
                        self.music.duration_sec = len_us / 1_000_000.0;
                    }
                }
            }
            if parts.len() > 4 && !parts[4].is_empty() {
                self.music.album = parts[4].trim().to_string();
            }
            let media_url = parts.get(5).map(|s| s.trim()).unwrap_or("");
            let player_name = parts
                .get(6)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let lower_m = media_url.to_ascii_lowercase();
            let url_is_video = [".mp4", ".mkv", ".webm", ".mov", ".avi", ".m4v"]
                .iter()
                .any(|ext| lower_m.ends_with(ext))
                || matches!(
                    player_name.as_str(),
                    "mpv" | "vlc" | "celluloid" | "totem" | "haruna"
                );
            let art_url = parts
                .get(3)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let art_key = if !art_url.is_empty() {
                art_url.clone()
            } else {
                media_url.to_string()
            };
            if art_key != self.music.art_url || media_url != self.music.media_url {
                self.music.art_url = art_key.clone();
                self.music.media_url = media_url.to_string();
                self.music.art_thumbnail = None;
                self.music.art_thumb_small = None;
                self.music.art_thumb_wide = None;
                self.music.is_video = url_is_video;

                if art_url.starts_with("file://") {
                    let raw_path = art_url.trim_start_matches("file://");
                    let clean_path = raw_path.replace("%20", " ");
                    if let Ok(bytes) = std::fs::read(&clean_path) {
                        if let Ok(img) = image::load_from_memory(&bytes) {
                            let is_wide =
                                url_is_video || (img.width() as f32 > img.height() as f32 * 1.15);
                            let thumb = img
                                .resize_exact(46, 46, image::imageops::FilterType::Triangle)
                                .to_rgba8();
                            let small = img
                                .resize_exact(22, 22, image::imageops::FilterType::Triangle)
                                .to_rgba8();
                            let wide = img
                                .resize_exact(72, 42, image::imageops::FilterType::Triangle)
                                .to_rgba8();
                            self.music.is_video = is_wide;
                            self.music.art_thumbnail = Some(thumb.into_raw());
                            self.music.art_thumb_small = Some(small.into_raw());
                            self.music.art_thumb_wide = Some(wide.into_raw());
                            self.needs_redraw = true;
                        }
                    }
                } else if art_url.starts_with("http://") || art_url.starts_with("https://") {
                    let slot = self.music.art_pending.clone();
                    let url_clone = art_key.clone();
                    std::thread::spawn(move || {
                        if let Ok(out) = Command::new("curl")
                            .args(["-sL", "--max-time", "4", &url_clone])
                            .output()
                        {
                            if out.status.success() && !out.stdout.is_empty() {
                                if let Ok(img) = image::load_from_memory(&out.stdout) {
                                    let is_wide = url_is_video
                                        || (img.width() as f32 > img.height() as f32 * 1.15);
                                    let thumb = img
                                        .resize_exact(46, 46, image::imageops::FilterType::Triangle)
                                        .to_rgba8()
                                        .into_raw();
                                    let small = img
                                        .resize_exact(22, 22, image::imageops::FilterType::Triangle)
                                        .to_rgba8()
                                        .into_raw();
                                    let wide = img
                                        .resize_exact(72, 42, image::imageops::FilterType::Triangle)
                                        .to_rgba8()
                                        .into_raw();
                                    if let Ok(mut guard) = slot.lock() {
                                        *guard = Some((url_clone, thumb, small, wide, is_wide));
                                    }
                                }
                            }
                        }
                    });
                } else if url_is_video && media_url.starts_with("file://") {
                    let slot = self.music.art_pending.clone();
                    let key_clone = art_key.clone();
                    let vid_path = media_url.trim_start_matches("file://").replace("%20", " ");
                    let seek_sec = self.music.elapsed_sec.max(3.0) as u32;
                    std::thread::spawn(move || {
                        if let Ok(out) = Command::new("ffmpeg")
                            .args([
                                "-ss",
                                &seek_sec.to_string(),
                                "-i",
                                &vid_path,
                                "-vframes",
                                "1",
                                "-f",
                                "image2pipe",
                                "-vcodec",
                                "png",
                                "-",
                            ])
                            .output()
                        {
                            if out.status.success() && !out.stdout.is_empty() {
                                if let Ok(img) = image::load_from_memory(&out.stdout) {
                                    let thumb = img
                                        .resize_exact(46, 46, image::imageops::FilterType::Triangle)
                                        .to_rgba8()
                                        .into_raw();
                                    let small = img
                                        .resize_exact(22, 22, image::imageops::FilterType::Triangle)
                                        .to_rgba8()
                                        .into_raw();
                                    let wide = img
                                        .resize_exact(72, 42, image::imageops::FilterType::Triangle)
                                        .to_rgba8()
                                        .into_raw();
                                    if let Ok(mut guard) = slot.lock() {
                                        *guard = Some((key_clone, thumb, small, wide, true));
                                    }
                                }
                            }
                        }
                    });
                }
            }
        }
        if let Some(pos_sec) = res.pos_sec {
            self.music.elapsed_sec = pos_sec;
            if self.music.duration_sec > 0.0 {
                self.music.progress = (pos_sec / self.music.duration_sec).clamp(0.0, 1.0);
            }
        }
    }

    pub fn set_hypr_events_active(active: bool) {
        HYPR_EVENTS_ACTIVE.store(active, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn set_telemetry_fast_mode(fast: bool) {
        TELEMETRY_FAST_MODE.store(fast, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn invalidate_window_cache() {
        if let Ok(mut lock) = WINDOW_CACHE.lock() {
            *lock = None;
        }
    }

    pub fn force_next_window_check(&mut self) {
        self.last_window_check = Instant::now() - Duration::from_secs(10);
    }

    pub fn check_window_overlap(&mut self) {
        let check_interval = Duration::from_millis(150);
        if self.last_window_check.elapsed() < check_interval {
            return;
        }
        self.last_window_check = Instant::now();

        // Stable monitor top-center zone: x in 820..1100, y in 0..50
        let mon_w = 1920i32;
        let check_w = 280i32;
        let check_x = (mon_w - check_w) / 2;
        let check_y = 0i32;
        let check_h = 50i32;

        let compact_overlapping = Self::query_hyprland_overlap(check_x, check_y, check_w, check_h);
        let expanded_overlapping =
            if self.mode != IslandMode::CompactPill && self.mode != IslandMode::Hidden {
                let exp_w = (self.current_w as i32).max(check_w);
                let exp_x = self.pos_x + (self.width as i32 - exp_w) / 2;
                let exp_y = self.pos_y + (self.current_y as i32).max(0);
                let exp_h = (self.current_h as i32).max(check_h);
                Self::query_hyprland_overlap(exp_x, exp_y, exp_w, exp_h)
            } else {
                false
            };
        let overlapping = compact_overlapping || expanded_overlapping;
        if overlapping != self.is_window_overlapping {
            self.is_window_overlapping = overlapping;
            self.animating = true;
            self.needs_redraw = true;
            self.needs_input_region_update = true;
        }

        if !self.auto_hide {
            if self.mode == IslandMode::Hidden {
                self.set_mode(IslandMode::CompactPill);
            }
            return;
        }

        // Never auto-collapse if user is actively interacting or looking at an expanded page!
        if self.is_hovered
            || self.is_pressed
            || self.mode == IslandMode::MusicExpanded
            || self.mode == IslandMode::Notifications
            || self.mode == IslandMode::ControlCenter
            || self.mode == IslandMode::SystemOverview
            || self.mode == IslandMode::QuickAccess
            || self.mode == IslandMode::PowerMenu
        {
            return;
        }

        if !compact_overlapping {
            // Always show on desktop when no window is overlapping
            self.hot_edge_dwell_start = None;
            if self.mode == IslandMode::Hidden {
                self.set_mode(IslandMode::CompactPill);
            }
        } else {
            // Apps/windows are overlapping underneath the island zone
            if let Some((cx, cy)) = Self::query_hyprland_cursor() {
                // Reaching top edge: x in [700, 1220], y <= 8
                let is_at_top_edge = (700..=1220).contains(&cx) && cy <= 8;
                let island_w = self.current_w as i32;
                let island_left = (mon_w - island_w) / 2 - 12;
                let island_right = (mon_w + island_w) / 2 + 12;
                let island_bottom = (self.current_y + self.current_h + 16.0) as i32;
                let is_inside_island =
                    (island_left..=island_right).contains(&cx) && (0..=island_bottom).contains(&cy);

                if is_at_top_edge || is_inside_island {
                    if self.mode == IslandMode::Hidden {
                        self.set_mode(IslandMode::CompactPill);
                    }
                    self.last_interaction = Instant::now();
                    self.hot_edge_dwell_start = None;
                } else if self.mode != IslandMode::Hidden {
                    self.hot_edge_dwell_start = None;
                    self.set_mode(IslandMode::Hidden);
                }
            } else if self.mode != IslandMode::Hidden {
                self.hot_edge_dwell_start = None;
                self.set_mode(IslandMode::Hidden);
            }
        }
    }

    fn ws_cache() -> &'static std::sync::Mutex<Option<(Instant, i32)>> {
        static WS_CACHE: std::sync::Mutex<Option<(Instant, i32)>> = std::sync::Mutex::new(None);
        &WS_CACHE
    }

    pub fn switch_workspace(ws: usize) {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        let ws_str = ws.to_string();
        if let Ok(his) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
            let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
                let uid = unsafe { libc::getuid() };
                format!("/run/user/{}", uid)
            });
            let sock_path = format!("{}/hypr/{}/.socket.sock", xdg, his);
            let is_hyprlua = std::env::var("HYPRLAND_CONFIG")
                .map(|c| c.ends_with(".lua"))
                .unwrap_or(false);
            let primary = if is_hyprlua {
                format!("dispatch hl.dsp.focus({{ workspace = {} }})", ws_str)
            } else {
                format!("dispatch workspace {}", ws_str)
            };
            let fallback = if is_hyprlua {
                format!("dispatch workspace {}", ws_str)
            } else {
                format!("dispatch hl.dsp.focus({{ workspace = {} }})", ws_str)
            };
            let send_cmd = |cmd: &str| -> Option<String> {
                let mut s = UnixStream::connect(&sock_path).ok()?;
                let _ = s.set_read_timeout(Some(Duration::from_millis(120)));
                s.write_all(cmd.as_bytes()).ok()?;
                let mut buf = [0u8; 256];
                let n = s.read(&mut buf).unwrap_or(0);
                Some(String::from_utf8_lossy(&buf[..n]).to_string())
            };
            let ok = match send_cmd(&primary) {
                Some(resp) if !resp.starts_with("error:") && !resp.starts_with("unknown") => true,
                _ => matches!(
                    send_cmd(&fallback),
                    Some(resp) if !resp.starts_with("error:") && !resp.starts_with("unknown")
                ),
            };
            if !ok {
                let _ = Command::new("hyprctl")
                    .args(["dispatch", "workspace", &ws_str])
                    .spawn();
            }
        } else if std::env::var_os("SWAYSOCK").is_some() {
            let _ = Command::new("swaymsg")
                .args(["workspace", "number", &ws_str])
                .spawn();
        } else if std::env::var_os("NIRI_SOCKET").is_some() {
            let _ = Command::new("niri")
                .args(["msg", "action", "focus-workspace", &ws_str])
                .spawn();
        }
        if let Ok(mut lock) = Self::ws_cache().lock() {
            *lock = Some((Instant::now(), ws as i32));
        }
    }

    pub fn query_active_workspace() -> i32 {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;

        if let Ok(mut lock) = Self::ws_cache().lock() {
            if let Some((last_check, cached_ws)) = *lock {
                if last_check.elapsed() < Duration::from_millis(1000) {
                    return cached_ws;
                }
            }
            let mut ws_id = 1i32;
            if let Ok(his) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
                let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
                    let uid = unsafe { libc::getuid() };
                    format!("/run/user/{}", uid)
                });
                let sock_path = format!("{}/hypr/{}/.socket.sock", xdg, his);
                if let Ok(mut stream) = UnixStream::connect(&sock_path) {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
                    let _ = stream.write_all(b"j/activeworkspace");
                    let mut out = String::new();
                    if stream.read_to_string(&mut out).is_ok() {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&out) {
                            if let Some(id) = val.get("id").and_then(|v| v.as_i64()) {
                                ws_id = id as i32;
                            }
                        }
                    }
                }
            }
            *lock = Some((Instant::now(), ws_id));
            ws_id
        } else {
            1
        }
    }

    pub fn query_hyprland_cursor() -> Option<(i32, i32)> {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;

        struct CursorCache {
            last_check: Instant,
            pos: Option<(i32, i32)>,
        }
        static CURSOR_CACHE: std::sync::Mutex<Option<CursorCache>> = std::sync::Mutex::new(None);

        if let Ok(mut lock) = CURSOR_CACHE.lock() {
            if let Some(ref c) = *lock {
                if c.last_check.elapsed() < Duration::from_millis(8) {
                    return c.pos;
                }
            }

            let mut pos = None;
            if let Some(sock_path) = cached_hypr_socket_path() {
                if let Ok(mut stream) = UnixStream::connect(sock_path) {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(80)));
                    if stream.write_all(b"j/cursorpos").is_ok()
                        || stream.write_all(b"cursorpos").is_ok()
                    {
                        let mut buf = [0u8; 128];
                        if let Ok(n) = stream.read(&mut buf) {
                            let trimmed = std::str::from_utf8(&buf[..n]).unwrap_or("").trim();
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                                if let (Some(x), Some(y)) = (
                                    val.get("x").and_then(|v| v.as_i64()),
                                    val.get("y").and_then(|v| v.as_i64()),
                                ) {
                                    pos = Some((x as i32, y as i32));
                                }
                            } else {
                                let parts: Vec<&str> =
                                    trimmed.split(',').map(|s| s.trim()).collect();
                                if parts.len() == 2 {
                                    if let (Ok(x), Ok(y)) =
                                        (parts[0].parse::<i32>(), parts[1].parse::<i32>())
                                    {
                                        pos = Some((x, y));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            *lock = Some(CursorCache {
                last_check: Instant::now(),
                pos,
            });
            pos
        } else {
            None
        }
    }

    pub fn query_hyprland_overlap(
        island_x: i32,
        island_y: i32,
        island_w: i32,
        island_h: i32,
    ) -> bool {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;

        let island_r = island_x + island_w;
        let island_b = island_y + island_h;

        let mut lock = match WINDOW_CACHE.lock() {
            Ok(l) => l,
            Err(_) => return false,
        };

        let cache_ttl = if HYPR_EVENTS_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
            Duration::from_millis(2000)
        } else {
            Duration::from_millis(350)
        };
        let cache_valid = if let Some(ref c) = *lock {
            c.last_check.elapsed() < cache_ttl
        } else {
            false
        };

        if !cache_valid {
            let mut rects = Vec::new();
            if let Some(sock_path) = cached_hypr_socket_path() {
                let mut active_ws_id = None;
                if let Ok(mut stream) = UnixStream::connect(sock_path) {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(80)));
                    if stream.write_all(b"j/activeworkspace").is_ok() {
                        let mut buf = vec![0u8; 8192];
                        if let Ok(n) = stream.read(&mut buf) {
                            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&buf[..n])
                            {
                                active_ws_id = val.get("id").and_then(|id| id.as_i64());
                            }
                        }
                    }
                }

                if let Some(ws_id) = active_ws_id {
                    if let Ok(mut stream) = UnixStream::connect(sock_path) {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(80)));
                        if stream.write_all(b"j/clients").is_ok() {
                            let mut buf = vec![0u8; 65536];
                            if let Ok(n) = stream.read(&mut buf) {
                                let resp = &buf[..n];
                                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(resp) {
                                    if let Some(arr) = val.as_array() {
                                        for client in arr {
                                            let mapped = client
                                                .get("mapped")
                                                .and_then(|m| m.as_bool())
                                                .unwrap_or(false);
                                            let hidden = client
                                                .get("hidden")
                                                .and_then(|h| h.as_bool())
                                                .unwrap_or(false);
                                            let client_ws = client
                                                .get("workspace")
                                                .and_then(|w| w.get("id"))
                                                .and_then(|id| id.as_i64());

                                            if mapped && !hidden && client_ws == Some(ws_id) {
                                                let at =
                                                    client.get("at").and_then(|a| a.as_array());
                                                let sz =
                                                    client.get("size").and_then(|s| s.as_array());
                                                if let (Some(at), Some(sz)) = (at, sz) {
                                                    if at.len() >= 2 && sz.len() >= 2 {
                                                        let wx = at[0].as_i64().unwrap_or(0) as i32;
                                                        let wy = at[1].as_i64().unwrap_or(0) as i32;
                                                        let ww = sz[0].as_i64().unwrap_or(0) as i32;
                                                        let wh = sz[1].as_i64().unwrap_or(0) as i32;
                                                        rects.push((wx, wy, wx + ww, wy + wh));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                rects = crate::compositor::active_window_rects();
            }

            *lock = Some(WindowCache {
                last_check: Instant::now(),
                rects,
            });
        }

        if let Some(ref c) = *lock {
            for &(wx, wy, wr, wb) in &c.rects {
                if wx < island_r && wr > island_x && wy < island_b && wb > island_y {
                    return true;
                }
            }
        }

        false
    }

    #[allow(dead_code)]
    fn check_wallpaper(&mut self) {}

    #[allow(clippy::too_many_arguments)]
    fn draw_page_dots(
        buf: &mut [u8],
        width: u32,
        height: u32,
        island_cx: f32,
        island_top: f32,
        island_w: f32,
        is_light: bool,
        active_idx: usize,
    ) {
        let dot_start_x = island_cx + island_w * 0.5 - 52.0;
        let dot_y = island_top + 22.0;

        for i in 0..3 {
            let dx = dot_start_x + (i as f32) * 11.0;
            let (half_r, col) = if i == active_idx {
                (
                    3.2f32,
                    if is_light {
                        [12, 16, 24, 255]
                    } else {
                        [255, 255, 255, 255]
                    },
                )
            } else {
                (
                    2.0f32,
                    if is_light {
                        [140, 150, 165, 180]
                    } else {
                        [255, 255, 255, 90]
                    },
                )
            };
            UIFont::draw_rounded_rect_fill(
                buf, width, height, dx, dot_y, half_r, half_r, half_r, col,
            );
        }
    }

    fn render_ui_overlay(&mut self) {
        let req_len = (self.width * self.height * 4) as usize;
        if self.overlay_buffer.len() != req_len {
            self.overlay_buffer.resize(req_len, 0);
        }
        self.overlay_buffer.fill(0);

        if self.current_alpha <= 0.01 {
            return;
        }

        let mut overlay_vec = std::mem::take(&mut self.overlay_buffer);
        let buf = &mut overlay_vec[..];

        let is_light = self.effective_is_light();
        let col_ink = crate::theme::sloped_ink(is_light, self.pure_bw, self.accent_color);
        let col_dim = col_ink;
        let is_liquid = self.effective_style_mode() >= 1.5;
        let col_shadow =
            crate::dock::DockWidget::optical_shadow(is_light, is_liquid, self.current_alpha);

        let island_cx = (self.width as f32) * 0.5;
        let island_top = self.current_y;
        let island_w = self.current_w;
        let island_h = self.current_h;
        let island_cy = island_top + island_h * 0.5;

        if let Some(ref hud) = self.hud {
            self.render_hud_overlay(buf, hud, is_light, island_cx, island_cy, island_w);
            self.overlay_buffer = overlay_vec;
            return;
        }

        match self.mode {
            IslandMode::CompactPill => {
                let disc_cx = island_cx - island_w * 0.5 + 22.0;
                let right_x = island_cx + island_w * 0.5 - 22.0;

                if self.bar_style == crate::appearance::BarStyle::Topbar {
                    // Subtle full-width bar backing so text & workspaces read cleanly over busy foliage
                    let bar_bg = if self.effective_style_mode() < 0.5 {
                        if is_light {
                            [244, 242, 238, 245]
                        } else {
                            [22, 24, 30, 245]
                        }
                    } else if is_light {
                        [248, 246, 242, 168]
                    } else {
                        [12, 14, 20, 148]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        island_cx,
                        island_cy,
                        self.width as f32 * 0.5,
                        island_h * 0.5,
                        0.0,
                        bar_bg,
                    );
                    let sep_col = if is_light {
                        [0, 0, 0, 28]
                    } else {
                        [255, 255, 255, 34]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        island_cx,
                        island_h - 0.5,
                        self.width as f32 * 0.5,
                        0.5,
                        0.0,
                        sep_col,
                    );
                    // ── Full-Width Minimal Top Bar (inspired by clean Fedora/Hyprland bars) ──
                    let ws_id = Self::query_active_workspace().clamp(1, 5) as usize;
                    let accent_rgba = [
                        self.accent_color[0],
                        self.accent_color[1],
                        self.accent_color[2],
                        235,
                    ];
                    let accent_ink = crate::theme::contrast_ink(self.accent_color);
                    let mut wx = 20.0f32;
                    for i in 1..=5usize {
                        let lbl = i.to_string();
                        if i == ws_id {
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                wx + 12.0,
                                island_cy,
                                12.0,
                                10.0,
                                self.radius_preset.scale(10.0),
                                accent_rgba,
                            );
                            self.font.draw_text_centered(
                                buf,
                                self.width,
                                self.height,
                                &lbl,
                                wx + 12.0,
                                island_cy,
                                11.8,
                                accent_ink,
                                [0, 0, 0, 0],
                                FontWeight::SemiBold,
                            );
                        } else {
                            self.font.draw_text_centered(
                                buf,
                                self.width,
                                self.height,
                                &lbl,
                                wx + 12.0,
                                island_cy,
                                11.8,
                                [col_ink[0], col_ink[1], col_ink[2], 150],
                                col_shadow,
                                FontWeight::Medium,
                            );
                        }
                        wx += 26.0;
                    }
                    // Center: Live clock or active track
                    let center_txt = if self.music.is_playing && !self.music.title.is_empty() {
                        format!(
                            "{}  ·  {}",
                            safe_truncate(&self.music.title, 28),
                            chrono::Local::now().format("%H:%M")
                        )
                    } else {
                        chrono::Local::now()
                            .format("%a %b %-d  ·  %H:%M")
                            .to_string()
                    };
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &center_txt,
                        island_cx,
                        island_cy,
                        12.4,
                        col_ink,
                        col_shadow,
                        FontWeight::SemiBold,
                    );
                    // Right: Compact system status + bell (shifted clear of top-right Tray & Control Center pills)
                    let cc_reserve = 164.0f32;
                    let bell_x = self.width as f32 - cc_reserve - 16.0;
                    let status = if self.sys_stats.vol_muted {
                        format!("Mute  ·  {}%", self.sys_stats.bat_pct)
                    } else {
                        format!(
                            "Vol {}%  ·  {}%",
                            self.sys_stats.vol_pct, self.sys_stats.bat_pct
                        )
                    };
                    let sw = self.font.measure_text(&status, 11.8, FontWeight::Medium);
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        &status,
                        bell_x - 20.0 - sw,
                        island_cy,
                        11.8,
                        [col_ink[0], col_ink[1], col_ink[2], 200],
                        col_shadow,
                        FontWeight::Medium,
                    );
                    UIFont::draw_bell_icon(
                        buf,
                        self.width,
                        self.height,
                        bell_x,
                        island_cy,
                        6.2,
                        col_ink,
                    );
                    if !self.notif_history.is_empty() {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            bell_x + 5.0,
                            island_cy - 5.0,
                            2.0,
                            2.0,
                            2.0,
                            [255, 69, 58, 240],
                        );
                    }
                } else if self.music.is_playing {
                    // ── Active Music Playing Mode ──
                    // Left: Album Art Thumbnail (22x22) or Spinning Vinyl fallback
                    if let Some(small) = &self.music.art_thumb_small {
                        let thumb_r = if self.music.is_video { 5.5 } else { 11.0 };
                        UIFont::draw_rounded_thumbnail(
                            buf,
                            self.width,
                            self.height,
                            disc_cx,
                            island_cy,
                            small,
                            22,
                            22,
                            thumb_r,
                        );
                        UIFont::draw_rounded_rect_stroke(
                            buf,
                            self.width,
                            self.height,
                            disc_cx,
                            island_cy,
                            11.0,
                            11.0,
                            thumb_r,
                            0.9,
                            if is_light {
                                [0, 0, 0, 70]
                            } else {
                                [255, 255, 255, 90]
                            },
                        );
                    } else {
                        UIFont::draw_spinning_vinyl(
                            buf,
                            self.width,
                            self.height,
                            disc_cx,
                            island_cy,
                            11.0,
                            self.music.disc_rotation,
                            is_light,
                        );
                    }

                    // Center: Track Title (measured to never overlap thumbnail or equalizer)
                    let max_title_w = (island_w - 86.0).max(40.0);
                    let mut title = self.music.title.clone();
                    if self
                        .font
                        .measure_text(&title, Tokens::TYPE_BODY_SM, FontWeight::Medium)
                        > max_title_w
                    {
                        let mut chars: Vec<char> = title.chars().collect();
                        while !chars.is_empty() {
                            chars.pop();
                            let cand: String = chars.iter().collect::<String>() + "…";
                            if self.font.measure_text(
                                &cand,
                                Tokens::TYPE_BODY_SM,
                                FontWeight::Medium,
                            ) <= max_title_w
                            {
                                title = cand;
                                break;
                            }
                        }
                    }
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &title,
                        island_cx,
                        island_cy,
                        Tokens::TYPE_BODY_SM,
                        col_ink,
                        col_shadow,
                        FontWeight::Medium,
                    );

                    // Right: Dynamic animated 3-bar equalizer
                    let t_sec = self.start_time.elapsed().as_secs_f32();
                    for i in 0..3 {
                        let bx = right_x - 6.0 + (i as f32) * 4.5;
                        let wave = ((t_sec * (6.0 + i as f32 * 2.0)).sin() * 0.5 + 0.5) * 4.5 + 2.2;
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            bx,
                            island_cy,
                            1.0,
                            wave,
                            1.0,
                            col_ink,
                        );
                    }
                } else if self.show_clock {
                    // ── All-In-One Single-Island Pill (286px: Live Clock • Workspace Dots • Battery • Bell) ──
                    let pill_left = island_cx - island_w * 0.5;
                    let pill_right = island_cx + island_w * 0.5;
                    let time_s = chrono::Local::now().format("%H:%M").to_string();
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        &time_s,
                        pill_left + 18.0,
                        island_cy,
                        12.4,
                        col_ink,
                        col_shadow,
                        FontWeight::SemiBold,
                    );

                    let ws_id = Self::query_active_workspace().clamp(1, 5) as usize;
                    let total_dots = 5usize;
                    let step = 11.0f32;
                    let start_x = island_cx - ((total_dots - 1) as f32 * step) * 0.5 - 16.0;
                    let active_dot_col = if self.pure_bw {
                        col_ink
                    } else {
                        [
                            self.accent_color[0],
                            self.accent_color[1],
                            self.accent_color[2],
                            245,
                        ]
                    };
                    for i in 1..=total_dots {
                        let dx = start_x + ((i - 1) as f32) * step;
                        if i == ws_id {
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                dx,
                                island_cy,
                                5.5,
                                2.3,
                                2.3,
                                active_dot_col,
                            );
                        } else {
                            let dot_c = if is_light {
                                [8, 12, 20, 58]
                            } else {
                                [245, 247, 250, 48]
                            };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                dx,
                                island_cy,
                                1.8,
                                1.8,
                                1.8,
                                dot_c,
                            );
                        }
                    }

                    let bat_s = format!("{}%", self.sys_stats.bat_pct);
                    let bw = self.font.measure_text(&bat_s, 11.4, FontWeight::Medium);
                    let bell_x = pill_right - 19.0;
                    let bat_x = bell_x - 14.0 - bw;
                    let status_col = if self.sys_stats.vol_muted {
                        [255, 95, 86, 235]
                    } else if !self.sys_stats.wifi_enabled || !self.sys_stats.is_online {
                        [255, 179, 64, 235]
                    } else {
                        [52, 199, 89, 215]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        bat_x - 11.0,
                        island_cy,
                        2.6,
                        2.6,
                        2.6,
                        status_col,
                    );
                    let bat_col = if self.sys_stats.bat_charging {
                        [52, 199, 89, 230]
                    } else {
                        [col_ink[0], col_ink[1], col_ink[2], 195]
                    };
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        &bat_s,
                        bat_x,
                        island_cy,
                        11.4,
                        bat_col,
                        col_shadow,
                        FontWeight::Medium,
                    );
                    UIFont::draw_bell_icon(
                        buf,
                        self.width,
                        self.height,
                        bell_x,
                        island_cy,
                        6.2,
                        if self.dnd_enabled {
                            [255, 179, 64, 220]
                        } else if self.notif_history.is_empty() {
                            [col_ink[0], col_ink[1], col_ink[2], 185]
                        } else {
                            col_ink
                        },
                    );
                    if !self.notif_history.is_empty() && !self.dnd_enabled {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            bell_x + 5.0,
                            island_cy - 5.0,
                            2.0,
                            2.0,
                            2.0,
                            [255, 69, 58, 240],
                        );
                    }
                } else {
                    // ── Sleek Compact Dynamic Island (164px: Media Icon • Workspace Dots • Bell) ──
                    let col_dim_icon = if is_light {
                        if self.pure_bw {
                            [0, 0, 0, 255]
                        } else {
                            [8, 12, 20, 180]
                        }
                    } else if self.pure_bw {
                        [255, 255, 255, 255]
                    } else {
                        [245, 247, 250, 180]
                    };

                    // Left: Hairline music note icon (ready for playback)
                    let left_icon_x = island_cx - island_w * 0.5 + 22.0;
                    UIFont::draw_music_icon(
                        buf,
                        self.width,
                        self.height,
                        left_icon_x,
                        island_cy,
                        col_dim_icon,
                    );

                    // Center: Minimal Workspace Pill Dots (1..=5, active elongated into 10px pill)
                    let ws_id = Self::query_active_workspace().clamp(1, 5) as usize;
                    let total_dots = 5usize;
                    let step = 11.0f32;
                    let start_x = island_cx - ((total_dots - 1) as f32 * step) * 0.5;
                    for i in 1..=total_dots {
                        let dx = start_x + ((i - 1) as f32) * step;
                        if i == ws_id {
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                dx,
                                island_cy,
                                5.5,
                                2.2,
                                2.2,
                                col_ink,
                            );
                        } else {
                            let dot_c = if is_light {
                                if self.pure_bw {
                                    [0, 0, 0, 65]
                                } else {
                                    [8, 12, 20, 55]
                                }
                            } else if self.pure_bw {
                                [255, 255, 255, 42]
                            } else {
                                [245, 247, 250, 38]
                            };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                dx,
                                island_cy,
                                1.8,
                                1.8,
                                1.8,
                                dot_c,
                            );
                        }
                    }

                    // Right: Hairline notification bell icon
                    let right_icon_x = island_cx + island_w * 0.5 - 22.0;
                    UIFont::draw_bell_icon(
                        buf,
                        self.width,
                        self.height,
                        right_icon_x,
                        island_cy,
                        6.5,
                        if self.notif_history.is_empty() {
                            col_dim_icon
                        } else {
                            col_ink
                        },
                    );
                    if !self.notif_history.is_empty() {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            right_icon_x + 5.0,
                            island_cy - 5.0,
                            2.0,
                            2.0,
                            2.0,
                            [255, 69, 58, 240],
                        );
                    }
                }
            }
            IslandMode::Hidden => {}
            _ => {
                if self.current_h < 68.0 {
                    self.overlay_buffer = overlay_vec;
                    return;
                }
                if let Some(active_idx) = Self::page_index(self.mode) {
                    if self.mode == IslandMode::ControlCenter {
                        let dot_start_x = island_cx + 212.0 - 62.0;
                        let dot_y = island_top + 11.0;
                        for i in 0..6 {
                            let dx = dot_start_x + (i as f32) * 11.0;
                            let (half_r, col) = if i == active_idx {
                                (
                                    3.0f32,
                                    if is_light {
                                        [12, 16, 24, 255]
                                    } else {
                                        [255, 255, 255, 255]
                                    },
                                )
                            } else {
                                (
                                    2.0f32,
                                    if is_light {
                                        [140, 150, 165, 180]
                                    } else {
                                        [255, 255, 255, 95]
                                    },
                                )
                            };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                dx,
                                dot_y,
                                half_r,
                                half_r,
                                half_r,
                                col,
                            );
                        }
                    } else {
                        Self::draw_page_dots(
                            buf,
                            self.width,
                            self.height,
                            island_cx,
                            island_top,
                            island_w,
                            is_light,
                            active_idx,
                        );
                    }
                }

                if let Some(from_mode) = self.transition_from_mode {
                    let from_offset_x = self.slide_offset - self.slide_dir * island_w;
                    self.render_expanded_page_content(
                        buf,
                        from_mode,
                        island_cx + from_offset_x,
                        island_cy,
                        island_top,
                        island_w,
                        island_h,
                        is_light,
                        col_ink,
                        col_dim,
                        col_shadow,
                    );
                }

                self.render_expanded_page_content(
                    buf,
                    self.mode,
                    island_cx + self.slide_offset,
                    island_cy,
                    island_top,
                    island_w,
                    island_h,
                    is_light,
                    col_ink,
                    col_dim,
                    col_shadow,
                );
            }
        }
        self.overlay_buffer = overlay_vec;
    }

    #[allow(clippy::too_many_arguments)]
    fn render_expanded_page_content(
        &self,
        buf: &mut [u8],
        mode: IslandMode,
        cx: f32,
        island_cy: f32,
        island_top: f32,
        island_w: f32,
        _island_h: f32,
        is_light: bool,
        col_ink: [u8; 4],
        col_dim: [u8; 4],
        col_shadow: [u8; 4],
    ) {
        match mode {
            IslandMode::MusicExpanded => {
                // Tier 1: Video 16:9 Preview OR Circular Album Art + Track Title + Artist • Album
                let disc_cx = cx - island_w * 0.5
                    + if self.music.is_video && self.music.art_thumb_wide.is_some() {
                        60.0
                    } else {
                        46.0
                    };
                let disc_cy = island_top + 36.0;
                let disc_r = 21.0;

                if let Some(wide) = self
                    .music
                    .art_thumb_wide
                    .as_ref()
                    .filter(|_| self.music.is_video)
                {
                    UIFont::draw_rounded_thumbnail(
                        buf,
                        self.width,
                        self.height,
                        disc_cx,
                        disc_cy,
                        wide,
                        72,
                        42,
                        8.0,
                    );
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        self.width,
                        self.height,
                        disc_cx,
                        disc_cy,
                        36.0,
                        21.0,
                        8.0,
                        1.0,
                        if is_light {
                            [0, 0, 0, 55]
                        } else {
                            [255, 255, 255, 85]
                        },
                    );
                } else if let Some(thumb) = &self.music.art_thumbnail {
                    // Pulsing audio-reactive halo ring behind thumbnail when playing
                    if self.music.is_playing {
                        let pulse =
                            (self.start_time.elapsed().as_secs_f32() * 4.2).sin() * 0.5 + 0.5;
                        let halo_r = disc_r + 2.0 + pulse * 1.5;
                        let halo_a = (45.0 + pulse * 55.0) as u8;
                        UIFont::draw_rounded_rect_stroke(
                            buf,
                            self.width,
                            self.height,
                            disc_cx,
                            disc_cy,
                            halo_r,
                            halo_r,
                            halo_r,
                            1.2,
                            if is_light {
                                [0, 0, 0, halo_a]
                            } else {
                                [255, 255, 255, halo_a]
                            },
                        );
                    }
                    // Full circular thumbnail clip (corner_radius = 21.0)
                    UIFont::draw_rounded_thumbnail(
                        buf,
                        self.width,
                        self.height,
                        disc_cx,
                        disc_cy,
                        thumb,
                        42,
                        42,
                        disc_r,
                    );
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        self.width,
                        self.height,
                        disc_cx,
                        disc_cy,
                        disc_r,
                        disc_r,
                        disc_r,
                        1.0,
                        if is_light {
                            [0, 0, 0, 45]
                        } else {
                            [255, 255, 255, 70]
                        },
                    );
                } else {
                    UIFont::draw_spinning_vinyl(
                        buf,
                        self.width,
                        self.height,
                        disc_cx,
                        disc_cy,
                        disc_r,
                        self.music.disc_rotation,
                        is_light,
                    );
                }

                // Track Title & Subtitle
                let title_x = cx - island_w * 0.5
                    + if self.music.is_video && self.music.art_thumb_wide.is_some() {
                        108.0
                    } else {
                        78.0
                    };
                let title = if !self.music.title.is_empty() {
                    safe_truncate(&self.music.title, 26)
                } else {
                    "No Media Playing".to_string()
                };
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    &title,
                    title_x,
                    island_top + 28.0,
                    Tokens::TYPE_BODY,
                    col_ink,
                    FontWeight::Medium,
                );

                let subtitle = if self.music.is_playing {
                    if let Some(lyric) = self.music.current_lyric() {
                        lyric.to_string()
                    } else if !self.music.album.is_empty() && self.music.album != self.music.title {
                        format!("{} • {}", self.music.artist, self.music.album)
                    } else if !self.music.artist.is_empty() {
                        self.music.artist.clone()
                    } else {
                        "Ready to stream".to_string()
                    }
                } else if !self.music.album.is_empty() && self.music.album != self.music.title {
                    format!("{} • {}", self.music.artist, self.music.album)
                } else if !self.music.artist.is_empty() {
                    self.music.artist.clone()
                } else {
                    "Ready to stream".to_string()
                };
                let subtitle = safe_truncate(&subtitle, 32);
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    &subtitle,
                    title_x,
                    island_top + 46.0,
                    Tokens::TYPE_BODY_SM,
                    col_dim,
                    FontWeight::Medium,
                );

                // 6-bar Audio Spectrum Visualizer (aligned below page dots, zero overlap)
                let t_sec = self.start_time.elapsed().as_secs_f32();
                let eq_base_x = cx + island_w * 0.5 - 52.0;
                let eq_cy = island_top + 52.0;
                for i in 0..6 {
                    let bx = eq_base_x + (i as f32) * 5.0;
                    let amp = if self.music.is_playing {
                        ((t_sec * (5.2 + i as f32 * 1.35) + i as f32 * 0.9).sin() * 0.5 + 0.5) * 7.5
                            + 2.0
                    } else {
                        2.0
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        bx,
                        eq_cy,
                        1.2,
                        amp,
                        1.0,
                        if self.music.is_playing {
                            col_ink
                        } else {
                            col_dim
                        },
                    );
                }

                // Tier 2: Floating Timestamps & Continuous Seekbar
                let bar_w = island_w - 56.0;
                let bar_y = island_top + 88.0;
                let is_media_active = self.music.is_playing || self.music.duration_sec > 0.0;

                // Timestamps (placed above rail, aligned to bar ends)
                let (elapsed_str, rem_str) = if self.music.duration_sec > 0.0 {
                    let elapsed_m = (self.music.elapsed_sec / 60.0).floor() as u32;
                    let elapsed_s = (self.music.elapsed_sec % 60.0).floor() as u32;
                    let rem_sec = (self.music.duration_sec - self.music.elapsed_sec).max(0.0);
                    let rem_m = (rem_sec / 60.0).floor() as u32;
                    let rem_s = (rem_sec % 60.0).floor() as u32;
                    (
                        format!("{}:{:02}", elapsed_m, elapsed_s),
                        format!("-{}:{:02}", rem_m, rem_s),
                    )
                } else {
                    ("0:00".to_string(), "-0:00".to_string())
                };

                let time_col = if self.pure_bw {
                    col_dim
                } else {
                    [col_dim[0], col_dim[1], col_dim[2], 210]
                };
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    &elapsed_str,
                    cx - bar_w * 0.5,
                    island_top + 74.0,
                    12.2,
                    time_col,
                    FontWeight::Medium,
                );

                let rem_w = self.font.measure_text(&rem_str, 10.5, FontWeight::Medium);
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    &rem_str,
                    cx + bar_w * 0.5 - rem_w,
                    island_top + 74.0,
                    12.2,
                    time_col,
                    FontWeight::Medium,
                );

                // Inactive rail background (4px tall, > 3.5:1 contrast against backdrop)
                let track_bg = if is_light {
                    [40, 50, 70, 110]
                } else {
                    [190, 210, 235, 120]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    cx,
                    bar_y,
                    bar_w * 0.5,
                    2.0,
                    2.0,
                    track_bg,
                );

                // Active rail fill and scrubber knob
                let fill_w = (bar_w * self.music.progress.clamp(0.0, 1.0)).max(2.0);
                let fill_cx = cx - bar_w * 0.5 + fill_w * 0.5;
                let active_rail_col = if is_light {
                    [20, 24, 34, 240]
                } else {
                    [255, 255, 255, 245]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    fill_cx,
                    bar_y,
                    fill_w * 0.5,
                    2.0,
                    2.0,
                    active_rail_col,
                );

                // Scrubber knob (circular white knob with subtle border)
                let knob_x = cx - bar_w * 0.5 + fill_w;
                let knob_col = if is_light {
                    [20, 24, 34, 255]
                } else {
                    [255, 255, 255, 255]
                };
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    knob_x,
                    bar_y,
                    5.0,
                    5.0,
                    5.0,
                    knob_col,
                );

                // Tier 3: Balanced Transport Controls (Replay | Prev | Play/Pause | Next | Output)
                let ctrl_y = island_top + 122.0;
                let replay_cx = cx - bar_w * 0.5 + 16.0;
                let prev_cx = cx - 44.0;
                let play_cx = cx;
                let next_cx = cx + 44.0;
                let output_cx = cx + bar_w * 0.5 - 16.0;

                let ctrl_col = if is_media_active {
                    col_ink
                } else {
                    [col_ink[0], col_ink[1], col_ink[2], 120]
                };
                let sec_col = if self.pure_bw {
                    col_dim
                } else {
                    [col_dim[0], col_dim[1], col_dim[2], 200]
                };

                // Smooth HoverRamp circular halos behind transport controls (zero unhovered box clutter)
                let draw_ctrl_hover = |buf: &mut [u8], hx: f32, r: f32, key: u64| {
                    let ht = self.hover_ramp.get(key);
                    if ht > 0.01 {
                        let ha = ((if is_light { 24.0 } else { 32.0 }) * ht).round() as u8;
                        let hc = if is_light {
                            [0, 0, 0, ha]
                        } else {
                            [255, 255, 255, ha]
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            hx,
                            ctrl_y,
                            r,
                            r,
                            r,
                            hc,
                        );
                    }
                };
                draw_ctrl_hover(buf, replay_cx, 14.0, 100);
                draw_ctrl_hover(buf, prev_cx, 15.0, 101);
                draw_ctrl_hover(buf, play_cx, 17.5, 102);
                draw_ctrl_hover(buf, next_cx, 15.0, 103);
                draw_ctrl_hover(buf, output_cx, 14.0, 104);

                // Replay / Loop (secondary action left)
                UIFont::draw_replay_icon(
                    buf,
                    self.width,
                    self.height,
                    replay_cx,
                    ctrl_y,
                    8.5,
                    sec_col,
                );

                // Previous
                UIFont::draw_prev_icon(
                    buf,
                    self.width,
                    self.height,
                    prev_cx,
                    ctrl_y,
                    9.0,
                    ctrl_col,
                );

                // Play / Pause (clean unboxed vector glyphs matching inspiration)
                if self.music.is_playing {
                    UIFont::draw_pause_icon(
                        buf,
                        self.width,
                        self.height,
                        play_cx,
                        ctrl_y,
                        9.5,
                        ctrl_col,
                    );
                } else {
                    UIFont::draw_play_icon(
                        buf,
                        self.width,
                        self.height,
                        play_cx,
                        ctrl_y,
                        9.5,
                        ctrl_col,
                    );
                }

                // Next
                UIFont::draw_next_icon(
                    buf,
                    self.width,
                    self.height,
                    next_cx,
                    ctrl_y,
                    9.0,
                    ctrl_col,
                );

                let music_drawer_t =
                    ((self.current_h - Tokens::ISLAND_EXPANDED_H) / 52.0).clamp(0.0, 1.0);
                if music_drawer_t > 0.15 {
                    let row_alpha = ((music_drawer_t - 0.15) / 0.85).clamp(0.0, 1.0);
                    let row_y = island_top + 132.0 + 26.0 * music_drawer_t;
                    let album_txt = if self.music.album.is_empty() {
                        "System Audio".to_string()
                    } else {
                        safe_truncate(&self.music.album, 26)
                    };
                    let vol_txt = if self.sys_stats.vol_muted {
                        "Muted".to_string()
                    } else {
                        format!("Vol {}%", self.sys_stats.vol_pct)
                    };
                    let pill_ink = [
                        col_ink[0],
                        col_ink[1],
                        col_ink[2],
                        (col_ink[3] as f32 * row_alpha) as u8,
                    ];
                    let pill_bg = if is_light {
                        [0, 0, 0, (12.0 * row_alpha) as u8]
                    } else {
                        [255, 255, 255, (16.0 * row_alpha) as u8]
                    };
                    UIFont::draw_glass_pill(
                        buf,
                        self.width,
                        self.height,
                        cx - 72.0,
                        row_y,
                        126.0,
                        13.0,
                        13.0,
                        pill_bg,
                        is_light,
                        false,
                    );
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &album_txt,
                        cx - 72.0,
                        row_y,
                        13.0,
                        pill_ink,
                        col_shadow,
                        FontWeight::Medium,
                    );
                    UIFont::draw_glass_pill(
                        buf,
                        self.width,
                        self.height,
                        cx + 130.0,
                        row_y,
                        68.0,
                        13.0,
                        13.0,
                        pill_bg,
                        is_light,
                        false,
                    );
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &vol_txt,
                        cx + 130.0,
                        row_y,
                        13.0,
                        pill_ink,
                        col_shadow,
                        FontWeight::Medium,
                    );
                }

                // Airplay / Output Device (secondary action right)
                UIFont::draw_airplay_icon(
                    buf,
                    self.width,
                    self.height,
                    output_cx,
                    ctrl_y,
                    8.5,
                    sec_col,
                );
            }
            IslandMode::Notifications => {
                let hdr_title = if self.notif_history.is_empty() {
                    "NOTIFICATIONS".to_string()
                } else {
                    format!("NOTIFICATIONS ({})", self.notif_history.len())
                };
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    &hdr_title,
                    cx - island_w * 0.5 + 32.0,
                    island_top + 24.0,
                    Tokens::TYPE_CAPTION - 0.5,
                    col_dim,
                    FontWeight::Medium,
                );

                // DND toggle pill (shifted left of page dots)
                let dnd_x = cx + island_w * 0.5 - 186.0;
                let dnd_y = island_top + 22.0;
                let dnd_base = if self.dnd_enabled {
                    if is_light {
                        [0, 0, 0, 32]
                    } else {
                        [255, 255, 255, 44]
                    }
                } else if is_light {
                    [0, 0, 0, 12]
                } else {
                    [255, 255, 255, 16]
                };
                let dnd_hi = if is_light {
                    [0, 0, 0, 46]
                } else {
                    [255, 255, 255, 62]
                };
                let dnd_bg = crate::appearance::HoverRamp::lerp_rgba(
                    dnd_base,
                    dnd_hi,
                    self.hover_ramp.get(200),
                );
                UIFont::draw_rounded_rect_fill(
                    buf,
                    self.width,
                    self.height,
                    dnd_x,
                    dnd_y,
                    28.0,
                    9.5,
                    9.5,
                    dnd_bg,
                );
                self.font.draw_text_centered(
                    buf,
                    self.width,
                    self.height,
                    if self.dnd_enabled {
                        "DND: On"
                    } else {
                        "DND: Off"
                    },
                    dnd_x,
                    dnd_y,
                    Tokens::TYPE_CAPTION - 1.0,
                    if self.dnd_enabled { col_ink } else { col_dim },
                    col_shadow,
                    FontWeight::Medium,
                );

                if !self.notif_history.is_empty() {
                    let clr_x = cx + island_w * 0.5 - 124.0;
                    let clr_y = island_top + 22.0;
                    let clr_base = if is_light {
                        [0, 0, 0, 16]
                    } else {
                        [255, 255, 255, 22]
                    };
                    let clr_hi = if is_light {
                        [0, 0, 0, 36]
                    } else {
                        [255, 255, 255, 48]
                    };
                    let clr_bg = crate::appearance::HoverRamp::lerp_rgba(
                        clr_base,
                        clr_hi,
                        self.hover_ramp.get(201),
                    );
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        clr_x,
                        clr_y,
                        22.0,
                        9.5,
                        9.5,
                        clr_bg,
                    );
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        "Clear",
                        clr_x,
                        clr_y,
                        Tokens::TYPE_CAPTION - 1.0,
                        col_dim,
                        col_shadow,
                        FontWeight::Medium,
                    );
                }

                if self.notif_history.is_empty() {
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        "No notifications",
                        cx,
                        island_top + 86.0,
                        Tokens::TYPE_BODY_SM,
                        col_dim,
                        col_shadow,
                        FontWeight::Medium,
                    );
                } else {
                    let row_w = island_w - 56.0;
                    let row_r = cx + row_w * 0.5;
                    let extra_rows =
                        (((self.current_h - Tokens::ISLAND_EXPANDED_H).max(0.0) / 30.0).floor()
                            as usize)
                            .min(3);
                    for (idx, n) in self.notif_history.iter().take(3 + extra_rows).enumerate() {
                        let ry = island_top + 52.0 + (idx as f32) * 32.0;
                        let ht = self.hover_ramp.get(210 + idx as u64);
                        if ht > 0.01 {
                            let row_a = ((if is_light { 20.0 } else { 26.0 }) * ht).round() as u8;
                            let row_bg = if is_light {
                                [0, 0, 0, row_a]
                            } else {
                                [255, 255, 255, row_a]
                            };
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                cx,
                                ry,
                                row_w * 0.5,
                                13.0,
                                9.0,
                                row_bg,
                            );
                        }
                        let app_tag = safe_truncate(&n.app, 9);
                        let summary_txt = safe_truncate(&n.summary, 24);
                        let line = if summary_txt.is_empty() {
                            safe_truncate(&n.body, 28)
                        } else {
                            format!("{} · {}", app_tag, summary_txt)
                        };
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &line,
                            cx - row_w * 0.5 + 12.0,
                            ry,
                            Tokens::TYPE_CAPTION,
                            col_ink,
                            col_shadow,
                            FontWeight::Medium,
                        );

                        // Copy pill + Dismiss × pill on right of row
                        let copy_cx = row_r - 48.0;
                        let dismiss_cx = row_r - 18.0;
                        let pill_bg = if is_light {
                            [0, 0, 0, 16]
                        } else {
                            [255, 255, 255, 22]
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            copy_cx,
                            ry,
                            17.0,
                            9.0,
                            7.0,
                            pill_bg,
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            "Copy",
                            copy_cx,
                            ry,
                            Tokens::TYPE_CAPTION - 1.5,
                            col_dim,
                            col_shadow,
                            FontWeight::Medium,
                        );
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            dismiss_cx,
                            ry,
                            9.0,
                            9.0,
                            9.0,
                            pill_bg,
                        );
                        UIFont::draw_close_icon(
                            buf,
                            self.width,
                            self.height,
                            dismiss_cx,
                            ry,
                            3.5,
                            col_dim,
                        );

                        let secs = n.timestamp.elapsed().as_secs();
                        let age = if secs < 60 {
                            "now".to_string()
                        } else if secs < 3600 {
                            format!("{}m", secs / 60)
                        } else {
                            format!("{}h", secs / 3600)
                        };
                        let age_w = self.font.measure_text(
                            &age,
                            Tokens::TYPE_CAPTION - 1.5,
                            FontWeight::Medium,
                        );
                        self.font.draw_text_centered_y(
                            buf,
                            self.width,
                            self.height,
                            &age,
                            copy_cx - 24.0 - age_w,
                            ry,
                            Tokens::TYPE_CAPTION - 1.5,
                            col_dim,
                            col_shadow,
                            FontWeight::Medium,
                        );
                    }
                }
            }
            IslandMode::Notification => {
                if let Some(notif) = &self.active_notif {
                    // Left App Icon badge (half_w = 20.0, half_h = 20.0) with clean monochrome badge
                    let badge_cx = cx - island_w * 0.5 + 42.0;
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        badge_cx,
                        island_cy,
                        20.0,
                        20.0,
                        14.0,
                        if is_light {
                            [0, 0, 0, 18]
                        } else {
                            [255, 255, 255, 36]
                        },
                    );
                    UIFont::draw_rounded_rect_stroke(
                        buf,
                        self.width,
                        self.height,
                        badge_cx,
                        island_cy,
                        20.0,
                        20.0,
                        14.0,
                        1.0,
                        if is_light {
                            [0, 0, 0, 38]
                        } else {
                            [255, 255, 255, 68]
                        },
                    );
                    UIFont::draw_bell_icon(
                        buf,
                        self.width,
                        self.height,
                        badge_cx,
                        island_cy,
                        9.5,
                        if is_light {
                            [0, 0, 0, 255]
                        } else {
                            [255, 255, 255, 255]
                        },
                    );

                    // App Name Header
                    let content_x = cx - island_w * 0.5 + 76.0;
                    self.font.draw_text(
                        buf,
                        self.width,
                        self.height,
                        &notif.app.to_uppercase(),
                        content_x,
                        island_top + 23.0,
                        12.2,
                        col_dim,
                        FontWeight::Medium,
                    );

                    // Summary
                    let summary = safe_truncate(&notif.summary, 28);
                    self.font.draw_text(
                        buf,
                        self.width,
                        self.height,
                        &summary,
                        content_x,
                        island_top + 42.0,
                        14.5,
                        col_ink,
                        FontWeight::Medium,
                    );

                    // Body
                    let body = safe_truncate(&notif.body, 36);
                    self.font.draw_text(
                        buf,
                        self.width,
                        self.height,
                        &body,
                        content_x,
                        island_top + 60.0,
                        13.5,
                        col_dim,
                        FontWeight::Medium,
                    );

                    // Right-side actions: "Copy" pill + "✕" dismiss button
                    let right_x = cx + island_w * 0.5 - 34.0;
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        right_x - 40.0,
                        island_cy,
                        20.0,
                        11.0,
                        8.0,
                        if is_light {
                            [0, 0, 0, 16]
                        } else {
                            [255, 255, 255, 28]
                        },
                    );
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        "Copy",
                        right_x - 40.0,
                        island_cy,
                        12.2,
                        col_ink,
                        [0, 0, 0, 0],
                        FontWeight::Medium,
                    );

                    // Close/dismiss button circle (r = 13.0)
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        right_x,
                        island_cy,
                        13.0,
                        13.0,
                        13.0,
                        if is_light {
                            [0, 0, 0, 16]
                        } else {
                            [255, 255, 255, 24]
                        },
                    );
                    UIFont::draw_close_icon(
                        buf,
                        self.width,
                        self.height,
                        right_x,
                        island_cy,
                        5.0,
                        col_dim,
                    );
                }
            }
            IslandMode::QuickAccess => {
                // Header
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    "QUICK ACCESS",
                    cx - island_w * 0.5 + 32.0,
                    island_top + 24.0,
                    12.5,
                    col_dim,
                    FontWeight::Medium,
                );

                let app_count = self.quick_access.len().max(1);
                let item_w = (island_w - 50.0) / (app_count as f32);
                let start_x = cx - island_w * 0.5 + 25.0 + item_w * 0.5;

                let cur_lx = self.cursor_pos[0] * (self.width as f32);
                let cur_ly = self.cursor_pos[1] * (self.height as f32);

                for (idx, app) in self.quick_access.iter().enumerate() {
                    let cx = start_x + (idx as f32) * item_w;
                    let cy = island_top + 78.0;

                    let is_tile_hover = self.is_hovered
                        && (cur_lx - cx).abs() <= (item_w - 10.0) * 0.5
                        && (cur_ly - cy).abs() <= 28.0;

                    let tile_bg = if is_tile_hover {
                        if is_light {
                            [0, 0, 0, 14]
                        } else {
                            [255, 255, 255, 14]
                        }
                    } else if is_light {
                        [0, 0, 0, 6]
                    } else {
                        [255, 255, 255, 5]
                    };

                    // Clean, modern inner tile (NO top line segment, NO wireframe outline)
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        cx,
                        cy,
                        (item_w - 10.0) * 0.5,
                        28.0,
                        Tokens::RADIUS_INNER_TILE,
                        tile_bg,
                    );

                    let icon_cy = cy - 7.0;
                    draw_app_icon(
                        buf,
                        self.width,
                        self.height,
                        &app.icon,
                        cx,
                        icon_cy,
                        col_ink,
                    );

                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &app.name,
                        cx,
                        cy + 13.0,
                        Tokens::TYPE_CAPTION,
                        col_ink,
                        col_shadow,
                        FontWeight::Medium,
                    );
                }
            }
            IslandMode::ControlCenter => {
                // macOS 26 floating modular Control Center:
                // Drawn directly over individual refracting GlassSurface lenses (no wireframe wrapper box).
                let left = cx - 212.0;
                let cur_lx = self.cursor_pos[0] * (self.width as f32);
                let cur_ly = self.cursor_pos[1] * (self.height as f32);
                let cc_accent_rgb = if self.accent_color == [0, 0, 0] {
                    if is_light {
                        [0, 0, 0]
                    } else {
                        [255, 255, 255]
                    }
                } else {
                    self.accent_color
                };
                let cc_accent = [cc_accent_rgb[0], cc_accent_rgb[1], cc_accent_rgb[2], 238];
                let cc_accent_ink = crate::theme::contrast_ink(cc_accent_rgb);
                let row1_cy = island_top + 50.0;
                let dim_sub = if is_light {
                    [28, 36, 52, 190]
                } else {
                    [225, 232, 242, 190]
                };

                // Two capsule tiles (Wi-Fi, Bluetooth) with circular status badge + primary/subtitle text
                let wide_tiles = [
                    (
                        left,
                        145.0f32,
                        "Wi-Fi",
                        if self.sys_stats.wifi_enabled {
                            "On"
                        } else {
                            "Off"
                        },
                        self.sys_stats.wifi_enabled,
                        glass_core::font::icons::ICON_WIFI,
                    ),
                    (
                        left + 155.0,
                        145.0f32,
                        "Bluetooth",
                        if self.sys_stats.bt_enabled {
                            "On"
                        } else {
                            "Off"
                        },
                        self.sys_stats.bt_enabled,
                        glass_core::font::icons::ICON_BLUETOOTH,
                    ),
                ];
                for (tx, tw, title, sub, is_on, icon) in wide_tiles {
                    let badge_cx = tx + 26.0;
                    let badge_r = 17.0f32;
                    let hovered = self.is_hovered
                        && cur_lx >= tx
                        && cur_lx <= tx + tw
                        && (cur_ly - row1_cy).abs() <= 26.0;
                    let badge_bg = if is_on {
                        cc_accent
                    } else if hovered {
                        if is_light {
                            [0, 0, 0, 42]
                        } else {
                            [255, 255, 255, 48]
                        }
                    } else if is_light {
                        [0, 0, 0, 24]
                    } else {
                        [255, 255, 255, 30]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        badge_cx,
                        row1_cy,
                        badge_r,
                        badge_r,
                        badge_r,
                        badge_bg,
                    );
                    let icon_col = if is_on { cc_accent_ink } else { col_ink };
                    glass_core::font::icons::draw_vector_icon(
                        buf,
                        self.width,
                        self.height,
                        badge_cx,
                        row1_cy,
                        15.0,
                        1.7,
                        icon_col,
                        icon,
                    );
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        title,
                        tx + 51.0,
                        row1_cy - 7.5,
                        13.5,
                        col_ink,
                        col_shadow,
                        FontWeight::SemiBold,
                    );
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        sub,
                        tx + 51.0,
                        row1_cy + 8.5,
                        11.8,
                        dim_sub,
                        col_shadow,
                        FontWeight::Medium,
                    );
                }

                // Two circular toggle lenses (Ambient Audio, Sound Mute)
                let circ_tiles = [
                    (
                        left + 310.0 + 26.0,
                        self.wp_music_enabled,
                        false,
                        glass_core::font::icons::ICON_MUSIC,
                    ),
                    (
                        left + 372.0 + 26.0,
                        !self.sys_stats.vol_muted,
                        self.sys_stats.vol_muted,
                        if self.sys_stats.vol_muted {
                            glass_core::font::icons::ICON_VOLUME_OFF
                        } else {
                            glass_core::font::icons::ICON_VOLUME
                        },
                    ),
                ];
                for (ccx, is_on, is_alert, icon) in circ_tiles {
                    let hovered = self.is_hovered
                        && ((cur_lx - ccx).powi(2) + (cur_ly - row1_cy).powi(2)).sqrt() <= 26.0;
                    if is_alert {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            ccx,
                            row1_cy,
                            24.0,
                            24.0,
                            24.0,
                            [255, 69, 58, 240],
                        );
                    } else if is_on {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            ccx,
                            row1_cy,
                            24.0,
                            24.0,
                            24.0,
                            if is_light {
                                [20, 26, 38, 235]
                            } else {
                                [248, 250, 255, 238]
                            },
                        );
                    } else if hovered {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            ccx,
                            row1_cy,
                            24.0,
                            24.0,
                            24.0,
                            if is_light {
                                [0, 0, 0, 26]
                            } else {
                                [255, 255, 255, 32]
                            },
                        );
                    }
                    let icon_col = if is_alert {
                        [255, 255, 255, 255]
                    } else if is_on {
                        if is_light {
                            [250, 252, 255, 255]
                        } else {
                            [18, 24, 34, 255]
                        }
                    } else {
                        col_ink
                    };
                    glass_core::font::icons::draw_vector_icon(
                        buf,
                        self.width,
                        self.height,
                        ccx,
                        row1_cy,
                        18.5,
                        1.7,
                        icon_col,
                        icon,
                    );
                }

                // Sleek macOS 26 glass rail sliders inside pure refracting capsules (zero white slab overlay)
                let slider_w = 424.0f32;
                let sliders = [
                    (
                        island_top + 103.0,
                        self.sys_stats.vol_pct as f32 / 100.0,
                        format!("{}%", self.sys_stats.vol_pct),
                        true,
                    ),
                    (
                        island_top + 145.0,
                        self.sys_stats.brightness_pct as f32 / 100.0,
                        format!("{}%", self.sys_stats.brightness_pct),
                        false,
                    ),
                ];

                for (sy, ratio, pct_str, is_vol) in sliders {
                    let rail_left = left + 42.0;
                    let rail_right = left + slider_w - 52.0;
                    let rail_w = (rail_right - rail_left).max(80.0);
                    let rail_cx = (rail_left + rail_right) * 0.5;
                    if is_vol {
                        Self::draw_speaker_icon(
                            buf,
                            self.width,
                            self.height,
                            left + 21.0,
                            sy,
                            col_ink,
                            !self.sys_stats.vol_muted && self.sys_stats.vol_pct > 0,
                        );
                    } else {
                        Self::draw_brightness_icon(
                            buf,
                            self.width,
                            self.height,
                            left + 21.0,
                            sy,
                            col_ink,
                        );
                    }
                    let track_col = if is_light {
                        [0, 0, 0, 32]
                    } else {
                        [255, 255, 255, 42]
                    };
                    let fill_col = if is_light {
                        [18, 24, 34, 235]
                    } else {
                        [255, 255, 255, 242]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        rail_cx,
                        sy,
                        rail_w * 0.5,
                        2.2,
                        2.2,
                        track_col,
                    );
                    let clamped = ratio.clamp(0.0, 1.0);
                    let fill_w = (rail_w * clamped).max(4.4);
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        rail_left + fill_w * 0.5,
                        sy,
                        fill_w * 0.5,
                        2.2,
                        2.2,
                        fill_col,
                    );
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        rail_left + rail_w * clamped,
                        sy,
                        5.5,
                        5.5,
                        5.5,
                        fill_col,
                    );
                    let pct_w = self.font.measure_text(&pct_str, 12.2, FontWeight::SemiBold);
                    self.font.draw_text_centered_y(
                        buf,
                        self.width,
                        self.height,
                        &pct_str,
                        left + slider_w - pct_w - 14.0,
                        sy,
                        12.2,
                        col_ink,
                        col_shadow,
                        FontWeight::SemiBold,
                    );
                }

                // Scroll-expanded drawer pills (rendered cleanly over their own floating GlassSurfaces)
                let drawer_t =
                    ((self.current_h - (Tokens::ISLAND_EXPANDED_H + 16.0)) / 84.0).clamp(0.0, 1.0);
                if drawer_t > 0.15 {
                    let row_alpha = ((drawer_t - 0.15) / 0.85).clamp(0.0, 1.0);
                    let pill_ink = [
                        col_ink[0],
                        col_ink[1],
                        col_ink[2],
                        (col_ink[3] as f32 * row_alpha) as u8,
                    ];
                    let r1_y = island_top + 162.0 + 27.0 * drawer_t;
                    let r1_items = [
                        (
                            if self.hover_effects { "FX" } else { "Still" },
                            self.hover_effects,
                        ),
                        ("Splash", false),
                        (
                            if self.power_save { "Eco" } else { "Full" },
                            self.power_save,
                        ),
                        (
                            if self.dnd_enabled { "DND" } else { "Alert" },
                            self.dnd_enabled,
                        ),
                        (
                            if self.app_backdrop_solid {
                                "BG: Solid"
                            } else {
                                "BG: Glass"
                            },
                            self.app_backdrop_solid,
                        ),
                    ];
                    let r1_gap = 6.0f32;
                    let r1_pw = (slider_w - r1_gap * 4.0) / 5.0;
                    for (idx, (lbl, active)) in r1_items.iter().enumerate() {
                        let px_c = left + r1_pw * 0.5 + idx as f32 * (r1_pw + r1_gap);
                        if *active {
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                px_c,
                                r1_y,
                                r1_pw * 0.5,
                                15.0,
                                15.0,
                                [
                                    cc_accent_rgb[0],
                                    cc_accent_rgb[1],
                                    cc_accent_rgb[2],
                                    (82.0 * row_alpha) as u8,
                                ],
                            );
                        }
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            lbl,
                            px_c,
                            r1_y,
                            12.0,
                            pill_ink,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                    }

                    let row_y = island_top + 162.0 + 65.0 * drawer_t;
                    let style_lbl = if self.style_mode >= 1.5 {
                        "Liquid"
                    } else if self.style_mode >= 0.5 {
                        "Frost"
                    } else {
                        "Obsidian"
                    };
                    let theme_lbl = match self.theme_mode {
                        1 => "Dark",
                        2 => "Light",
                        _ => "Auto",
                    };
                    let hide_lbl = if self.auto_hide {
                        "Hide: On"
                    } else {
                        "Hide: Off"
                    };
                    let edge_lbl = match self.dock_mode {
                        IslandDockMode::Floating => "Float",
                        IslandDockMode::AttachedStraight => "Edge",
                        IslandDockMode::AttachedCurved => "Notch",
                    };
                    let extra_pills = [style_lbl, theme_lbl, hide_lbl, edge_lbl];
                    let r2_gap = 8.0f32;
                    let r2_pw = (slider_w - r2_gap * 3.0) / 4.0;
                    for (idx, lbl) in extra_pills.iter().enumerate() {
                        let ex = left + r2_pw * 0.5 + idx as f32 * (r2_pw + r2_gap);
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            lbl,
                            ex,
                            row_y,
                            12.5,
                            pill_ink,
                            col_shadow,
                            FontWeight::SemiBold,
                        );
                    }
                }
            }
            IslandMode::SystemOverview => {
                // Header: quiet title-case label + translucent workspace pills (zero stark white square)
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    "System",
                    cx - island_w * 0.5 + 26.0,
                    island_top + 24.0,
                    12.5,
                    [
                        col_dim[0],
                        col_dim[1],
                        col_dim[2],
                        (col_dim[3] as f32 * 0.78) as u8,
                    ],
                    FontWeight::SemiBold,
                );

                // Header center: sleek workspace switcher (1..=5)
                let active_ws = Self::query_active_workspace().clamp(1, 5) as usize;
                let ws_y = island_top + 22.0;
                let ws_step = 26.0f32;
                let ws_start_x = cx - 2.0 * ws_step;
                let ac = if self.pure_bw || self.accent_color == [0, 0, 0] {
                    if is_light {
                        [0, 0, 0]
                    } else {
                        [255, 255, 255]
                    }
                } else {
                    self.accent_color
                };
                for ws in 1..=5 {
                    let wx = ws_start_x + ((ws - 1) as f32) * ws_step;
                    let is_act = ws == active_ws;
                    let bg = if is_act {
                        [ac[0], ac[1], ac[2], 242]
                    } else if is_light {
                        [0, 0, 0, 6]
                    } else {
                        [255, 255, 255, 6]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        wx,
                        ws_y,
                        9.5,
                        9.5,
                        9.5,
                        bg,
                    );
                    let lbl_col = if is_act {
                        crate::theme::contrast_ink(ac)
                    } else {
                        [col_ink[0], col_ink[1], col_ink[2], 200]
                    };
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        &ws.to_string(),
                        wx,
                        ws_y,
                        11.5,
                        lbl_col,
                        col_shadow,
                        FontWeight::SemiBold,
                    );
                }

                // 4 floating metrics directly on pure Liquid Glass (ZERO grey slab boxes, ZERO overflow!)
                let ram_ratio = (self.sys_stats.ram_used_gb / self.sys_stats.ram_total_gb.max(0.1))
                    .clamp(0.0, 1.0);
                let cpu_lbl = if self.sys_stats.cpu_temp_c > 0 {
                    format!("CPU · {}°C", self.sys_stats.cpu_temp_c)
                } else {
                    "CPU".to_string()
                };
                let bat_lbl = if self.power_save {
                    "Battery · Eco"
                } else if self.sys_stats.bat_charging {
                    "Charging"
                } else {
                    "Battery"
                };
                let disk_lbl = format!("Disk · {}h", self.sys_stats.uptime_hrs);
                let stat_items = [
                    (
                        cpu_lbl,
                        format!("{}%", self.sys_stats.cpu_pct),
                        self.sys_stats.cpu_pct as f32 / 100.0,
                        self.sys_stats.cpu_pct > 80,
                    ),
                    (
                        "Memory".to_string(),
                        format!("{:.1}G", self.sys_stats.ram_used_gb),
                        ram_ratio,
                        ram_ratio > 0.88,
                    ),
                    (
                        bat_lbl.to_string(),
                        format!("{}%", self.sys_stats.bat_pct),
                        self.sys_stats.bat_pct as f32 / 100.0,
                        self.sys_stats.bat_pct <= 20 && !self.sys_stats.bat_charging,
                    ),
                    (
                        disk_lbl,
                        format!("{}%", self.sys_stats.disk_pct),
                        self.sys_stats.disk_pct as f32 / 100.0,
                        self.sys_stats.disk_pct >= 92,
                    ),
                ];

                let item_w = (island_w - 48.0) / 4.0;
                let start_x = cx - island_w * 0.5 + 24.0 + item_w * 0.5;
                let cy = island_top + 74.0;
                let divider_col = if is_light {
                    [0, 0, 0, 22]
                } else {
                    [255, 255, 255, 22]
                };

                for (idx, (lbl, val, ratio, alert)) in stat_items.iter().enumerate() {
                    let col_cx = start_x + (idx as f32) * item_w;
                    // Subtle 1px vertical hairline between columns (skip when glass tiles already frame them)
                    if idx > 0 && self.sub_glass != crate::appearance::SubGlassMode::Glass {
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            col_cx - item_w * 0.5,
                            cy + 2.0,
                            0.6,
                            24.0,
                            0.6,
                            divider_col,
                        );
                    }

                    // Crisp monochrome icon
                    match idx {
                        0 => UIFont::draw_cpu_icon(
                            buf,
                            self.width,
                            self.height,
                            col_cx,
                            cy - 20.0,
                            [col_ink[0], col_ink[1], col_ink[2], 225],
                        ),
                        1 => UIFont::draw_ram_icon(
                            buf,
                            self.width,
                            self.height,
                            col_cx,
                            cy - 20.0,
                            [col_ink[0], col_ink[1], col_ink[2], 225],
                        ),
                        2 => {
                            let bat_col = if *alert {
                                Tokens::STATUS_AMBER
                            } else {
                                [col_ink[0], col_ink[1], col_ink[2], 225]
                            };
                            UIFont::draw_battery_icon(
                                buf,
                                self.width,
                                self.height,
                                col_cx,
                                cy - 20.0,
                                self.sys_stats.bat_pct,
                                self.sys_stats.bat_charging,
                                bat_col,
                            );
                        }
                        _ => UIFont::draw_clock_icon(
                            buf,
                            self.width,
                            self.height,
                            col_cx,
                            cy - 20.0,
                            [col_ink[0], col_ink[1], col_ink[2], 225],
                        ),
                    }

                    // Hero metric numeral
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        val,
                        col_cx,
                        cy + 1.0,
                        18.5,
                        col_ink,
                        col_shadow,
                        FontWeight::SemiBold,
                    );

                    // Quiet concise caption (guaranteed zero horizontal overflow)
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        lbl,
                        col_cx,
                        cy + 19.0,
                        11.0,
                        [
                            col_dim[0],
                            col_dim[1],
                            col_dim[2],
                            (col_dim[3] as f32 * 0.72) as u8,
                        ],
                        col_shadow,
                        FontWeight::Medium,
                    );

                    // Clean 2.5px recessed bar well inside column padding (zero corner collision)
                    let bar_w = item_w - 30.0;
                    let bar_y = cy + 31.0;
                    let track_c = if is_light {
                        [0, 0, 0, 26]
                    } else {
                        [255, 255, 255, 32]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        col_cx,
                        bar_y,
                        bar_w * 0.5,
                        1.3,
                        1.3,
                        track_c,
                    );
                    let fill_w = (bar_w * ratio.clamp(0.06, 1.0)).max(3.0);
                    let fill_cx = (col_cx - bar_w * 0.5) + fill_w * 0.5;
                    let bar_col = if *alert {
                        Tokens::STATUS_AMBER
                    } else if is_light {
                        [18, 24, 34, 225]
                    } else {
                        [245, 248, 255, 225]
                    };
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        fill_cx,
                        bar_y,
                        fill_w * 0.5,
                        1.3,
                        1.3,
                        bar_col,
                    );
                }

                let sys_drawer_t =
                    ((self.current_h - Tokens::ISLAND_EXPANDED_H) / 52.0).clamp(0.0, 1.0);
                if sys_drawer_t > 0.15 {
                    let row_alpha = ((sys_drawer_t - 0.15) / 0.85).clamp(0.0, 1.0);
                    let row_y = island_top + 132.0 + 26.0 * sys_drawer_t;
                    let ram_lbl = format!(
                        "RAM {:.1}/{:.0}G",
                        self.sys_stats.ram_used_gb, self.sys_stats.ram_total_gb
                    );
                    let mode_lbl = if self.power_save {
                        "Mode: Eco"
                    } else {
                        "Mode: Perf"
                    };
                    let net_lbl = if self.sys_stats.is_online {
                        "Net: Online"
                    } else {
                        "Net: Offline"
                    };
                    let extra_sys = [ram_lbl.as_str(), mode_lbl, net_lbl];
                    let ep_w = (island_w - 56.0) / 3.0;
                    let ep_start_x = cx - island_w * 0.5 + 28.0 + ep_w * 0.5;
                    let pill_ink = [
                        col_ink[0],
                        col_ink[1],
                        col_ink[2],
                        (col_ink[3] as f32 * row_alpha) as u8,
                    ];
                    let pill_bg = if is_light {
                        [0, 0, 0, (12.0 * row_alpha) as u8]
                    } else {
                        [255, 255, 255, (16.0 * row_alpha) as u8]
                    };
                    for (idx, lbl) in extra_sys.iter().enumerate() {
                        let ex = ep_start_x + (idx as f32) * ep_w;
                        UIFont::draw_glass_pill(
                            buf,
                            self.width,
                            self.height,
                            ex,
                            row_y,
                            (ep_w - 8.0) * 0.5,
                            13.0,
                            13.0,
                            pill_bg,
                            is_light,
                            false,
                        );
                        self.font.draw_text_centered(
                            buf,
                            self.width,
                            self.height,
                            lbl,
                            ex,
                            row_y,
                            13.5,
                            pill_ink,
                            col_shadow,
                            FontWeight::Medium,
                        );
                    }
                }
            }
            IslandMode::PowerMenu => {
                // Header
                self.font.draw_text(
                    buf,
                    self.width,
                    self.height,
                    "SESSION & POWER",
                    cx - island_w * 0.5 + 32.0,
                    island_top + 24.0,
                    Tokens::TYPE_CAPTION,
                    col_dim,
                    FontWeight::Medium,
                );

                // 4 Action buttons: Lock, Suspend, Restart, Shut Down (Apple HIG Color System)
                let actions: [(&str, [u8; 4]); 4] = [
                    ("Lock", [94, 92, 230, 255]),      // Apple System Indigo
                    ("Suspend", [175, 82, 222, 255]),  // Apple System Purple
                    ("Restart", [255, 149, 0, 255]),   // Apple System Amber Gold
                    ("Power Off", [255, 69, 58, 255]), // Apple System Coral Red
                ];

                let item_w = (island_w - 52.0) / 4.0;
                let start_x = cx - island_w * 0.5 + 26.0 + item_w * 0.5;
                let cy = island_top + 78.0;

                let cur_lx = self.cursor_pos[0] * (self.width as f32);
                let cur_ly = self.cursor_pos[1] * (self.height as f32);

                for (idx, (name, accent_col)) in actions.iter().enumerate() {
                    let cx = start_x + (idx as f32) * item_w;

                    let is_tile_hover = self.is_hovered
                        && (cur_lx - cx).abs() <= (item_w - 10.0) * 0.5
                        && (cur_ly - cy).abs() <= 28.0;

                    let is_tile_pressed = self.power_held.is_some_and(|(h_idx, _)| h_idx == idx);
                    let hold_progress = if let Some((h_idx, start)) = self.power_held {
                        if h_idx == idx {
                            (start.elapsed().as_secs_f32() / 1.2).clamp(0.0, 1.0)
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };

                    let tile_bg = if is_tile_pressed && (idx == 2 || idx == 3) {
                        if is_light {
                            let glow_a = (22.0 + hold_progress * 55.0) as u8;
                            [accent_col[0], accent_col[1], accent_col[2], glow_a]
                        } else {
                            let glow_a = (30.0 + hold_progress * 65.0) as u8;
                            [
                                accent_col[0] / 3,
                                accent_col[1] / 3,
                                accent_col[2] / 3,
                                glow_a,
                            ]
                        }
                    } else if is_tile_hover {
                        if is_light {
                            [0, 0, 0, 14]
                        } else {
                            [255, 255, 255, 14]
                        }
                    } else if is_light {
                        [0, 0, 0, 6]
                    } else {
                        [255, 255, 255, 5]
                    };

                    // Clean, modern inner tile with elastic liquid-press compression while holding
                    let hold_squish = if hold_progress > 0.01 && (idx == 2 || idx == 3) {
                        1.0 - 0.06 * hold_progress.powf(0.8)
                            + 0.015 * (hold_progress * 16.0).sin() * hold_progress
                    } else {
                        1.0
                    };
                    let max_tile_w = (item_w - 10.0) * 0.5 * hold_squish;
                    let max_tile_h = 28.0 * hold_squish;
                    UIFont::draw_rounded_rect_fill(
                        buf,
                        self.width,
                        self.height,
                        cx,
                        cy,
                        max_tile_w,
                        max_tile_h,
                        Tokens::RADIUS_INNER_TILE * hold_squish,
                        tile_bg,
                    );

                    // Modernized Apple liquid hold-to-confirm: Outward Shockwave + Symmetric Center-to-Edge Expansion
                    if hold_progress > 0.01 && (idx == 2 || idx == 3) {
                        let bar_y = cy + 20.5 * hold_squish;
                        let max_bar_w = (item_w - 20.0) * 0.5 * hold_squish;

                        // 0. Pulsing liquid meniscus shockwave ring around tile perimeter
                        let phase = (hold_progress * 2.0).fract();
                        let ring_pad = 6.0 * phase;
                        let ring_a = ((1.0 - phase) * 150.0 * hold_progress) as u8;
                        UIFont::draw_rounded_rect_stroke(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            cy,
                            max_tile_w + ring_pad,
                            max_tile_h + ring_pad * 0.65,
                            Tokens::RADIUS_INNER_TILE + ring_pad * 0.4,
                            1.6,
                            [accent_col[0], accent_col[1], accent_col[2], ring_a],
                        );

                        // 1. Center-outward radial liquid wave wash through the tile body
                        let wave_ease = hold_progress.powf(0.85);
                        let wave_w = max_tile_w * wave_ease;
                        let wave_h = max_tile_h * wave_ease;
                        let wave_alpha = if is_light {
                            (hold_progress * 48.0) as u8
                        } else {
                            (hold_progress * 60.0) as u8
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            cy,
                            wave_w,
                            wave_h,
                            Tokens::RADIUS_INNER_TILE * wave_ease,
                            [accent_col[0], accent_col[1], accent_col[2], wave_alpha],
                        );

                        // 2. Precision translucent guide track (symmetrical)
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            bar_y,
                            max_bar_w,
                            2.0,
                            1.5,
                            if is_light {
                                [accent_col[0], accent_col[1], accent_col[2], 35]
                            } else {
                                [accent_col[0], accent_col[1], accent_col[2], 48]
                            },
                        );

                        // 3. High-energy laser capsule expanding from CENTER to BOTH EDGES simultaneously
                        let cur_half_w = (max_bar_w * wave_ease).max(2.0);
                        let fill_alpha = if hold_progress > 0.88 {
                            255 // Confirmation flash at peak
                        } else {
                            (180.0 + hold_progress * 70.0) as u8
                        };
                        UIFont::draw_rounded_rect_fill(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            bar_y,
                            cur_half_w,
                            2.0,
                            1.5,
                            [accent_col[0], accent_col[1], accent_col[2], fill_alpha],
                        );

                        // Specular glint on the laser beam core
                        if cur_half_w > 4.0 {
                            UIFont::draw_rounded_rect_fill(
                                buf,
                                self.width,
                                self.height,
                                cx,
                                bar_y - 0.5,
                                cur_half_w * 0.7,
                                0.8,
                                0.6,
                                [255, 255, 255, if hold_progress > 0.88 { 240 } else { 130 }],
                            );
                        }
                    }

                    let icon_ink = if is_tile_pressed && (idx == 2 || idx == 3) {
                        if is_light {
                            [
                                accent_col[0] * 3 / 4,
                                accent_col[1] * 3 / 4,
                                accent_col[2] * 3 / 4,
                                255,
                            ]
                        } else {
                            [255, 255, 255, 255]
                        }
                    } else {
                        col_ink
                    };

                    // Precision Lucide Vector Icon (clean monochrome B&W)
                    match idx {
                        0 => UIFont::draw_lock_icon(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            cy - 10.0,
                            icon_ink,
                        ),
                        1 => UIFont::draw_moon_icon(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            cy - 10.0,
                            icon_ink,
                        ),
                        2 => UIFont::draw_restart_icon(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            cy - 10.0,
                            icon_ink,
                        ),
                        _ => UIFont::draw_power_icon(
                            buf,
                            self.width,
                            self.height,
                            cx,
                            cy - 10.0,
                            icon_ink,
                        ),
                    }

                    // Text (hold hint / action name)
                    let display_text = if is_tile_pressed && (idx == 2 || idx == 3) {
                        if hold_progress < 0.85 {
                            "Hold..."
                        } else {
                            "Release!"
                        }
                    } else {
                        name
                    };
                    self.font.draw_text_centered(
                        buf,
                        self.width,
                        self.height,
                        display_text,
                        cx,
                        cy + 12.0,
                        Tokens::TYPE_CAPTION,
                        icon_ink,
                        col_shadow,
                        FontWeight::Medium,
                    );
                }
            }
            _ => {}
        }
    }

    fn hover_control_key_at(&self, lx: f32, ly: f32) -> Option<u64> {
        let cx = (self.width as f32) * 0.5;
        let top = self.current_y;
        match self.mode {
            IslandMode::MusicExpanded => {
                let ctrl_y = top + 122.0;
                let bar_w = self.current_w - 56.0;
                let targets = [
                    (cx - bar_w * 0.5 + 16.0, 18.0f32, 100u64),
                    (cx - 44.0, 18.0, 101),
                    (cx, 20.0, 102),
                    (cx + 44.0, 18.0, 103),
                    (cx + bar_w * 0.5 - 16.0, 18.0, 104),
                ];
                for (tx, r, key) in targets {
                    if ((lx - tx).powi(2) + (ly - ctrl_y).powi(2)).sqrt() <= r {
                        return Some(key);
                    }
                }
                None
            }
            IslandMode::Notifications => {
                let hdr_y = top + 22.0;
                let dnd_x = cx + self.current_w * 0.5 - 186.0;
                if (lx - dnd_x).abs() <= 30.0 && (ly - hdr_y).abs() <= 12.0 {
                    return Some(200);
                }
                if !self.notif_history.is_empty() {
                    let clr_x = cx + self.current_w * 0.5 - 124.0;
                    if (lx - clr_x).abs() <= 24.0 && (ly - hdr_y).abs() <= 12.0 {
                        return Some(201);
                    }
                    let row_w = self.current_w - 56.0;
                    let extra_rows =
                        (((self.current_h - Tokens::ISLAND_EXPANDED_H).max(0.0) / 30.0).floor()
                            as usize)
                            .min(3);
                    for idx in 0..self.notif_history.len().min(3 + extra_rows) {
                        let ry = top + 52.0 + (idx as f32) * 32.0;
                        if (lx - cx).abs() <= row_w * 0.5 && (ly - ry).abs() <= 13.0 {
                            return Some(210 + idx as u64);
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn hovered_zone_key(&self) -> i32 {
        if !self.is_hovered {
            return -1;
        }
        let lx = self.cursor_pos[0] * (self.width as f32);
        let ly = self.cursor_pos[1] * (self.height as f32);
        let cx = (self.width as f32) * 0.5;
        let top = self.current_y;
        let left = cx - self.current_w * 0.5;
        if ly <= top + 36.0 {
            if lx >= cx - 134.0 && lx <= cx - 85.0 {
                return 100;
            }
            if lx >= cx - 84.0 && lx <= cx - 34.0 {
                return 101;
            }
            if lx >= cx - 33.0 && lx <= cx + 9.0 {
                return 102;
            }
            if lx >= cx + 10.0 && lx <= cx + 60.0 {
                return 103;
            }
            if lx >= cx + 61.0 && lx <= cx + 132.0 {
                return 104;
            }
            return 110 + ((lx - left).max(0.0) / 14.0) as i32;
        }
        match self.mode {
            IslandMode::ControlCenter => {
                let left = cx - 212.0;
                if (ly - (top + 50.0)).abs() <= 28.0 {
                    let idx = if lx < left + 150.0 {
                        0
                    } else if lx < left + 305.0 {
                        1
                    } else if lx < left + 367.0 {
                        2
                    } else {
                        3
                    };
                    200 + idx
                } else {
                    210
                }
            }
            IslandMode::SystemOverview | IslandMode::QuickAccess | IslandMode::PowerMenu => {
                if (ly - (top + 78.0)).abs() <= 28.0 {
                    let item_w = (self.current_w - 52.0) / 4.0;
                    let idx = ((lx - (left + 26.0)) / item_w).floor() as i32;
                    300 + idx.clamp(0, 3)
                } else {
                    310
                }
            }
            IslandMode::Notifications => {
                let row = ((ly - (top + 38.0)) / 36.0).floor() as i32;
                let right_side = if lx > cx + self.current_w * 0.5 - 76.0 {
                    10
                } else {
                    0
                };
                400 + row.clamp(0, 4) + right_side
            }
            _ => 500,
        }
    }

    fn overlay_state_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.width.hash(&mut h);
        self.height.hash(&mut h);
        ((self.control_expand_t * 20.0).round() as i32).hash(&mut h);
        std::mem::discriminant(&self.mode).hash(&mut h);
        self.transition_from_mode
            .map(|m| std::mem::discriminant(&m))
            .hash(&mut h);
        ((self.current_w * 2.0) as i32).hash(&mut h);
        ((self.current_h * 2.0) as i32).hash(&mut h);
        ((self.current_y * 2.0) as i32).hash(&mut h);
        ((self.current_alpha * 100.0) as i32).hash(&mut h);
        ((self.slide_offset * 12.0) as i32).hash(&mut h);
        self.is_pressed.hash(&mut h);
        self.hovered_zone_key().hash(&mut h);
        self.hover_ramp.hash_into(&mut h);
        self.effective_is_light().hash(&mut h);
        (self.effective_style_mode() * 10.0)
            .round()
            .to_bits()
            .hash(&mut h);
        self.pure_bw.hash(&mut h);
        self.accent_color.hash(&mut h);
        (self.dock_mode as u32).hash(&mut h);
        self.bar_style.hash(&mut h);
        self.show_clock.hash(&mut h);
        self.radius_preset.hash(&mut h);
        self.radius_px.map(f32::to_bits).hash(&mut h);
        if (self.bar_style == crate::appearance::BarStyle::Topbar || self.show_clock)
            && self.mode == IslandMode::CompactPill
        {
            chrono::Local::now().format("%H%M").to_string().hash(&mut h);
            Self::query_active_workspace().hash(&mut h);
        }
        self.dnd_enabled.hash(&mut h);
        self.app_backdrop_solid.hash(&mut h);
        self.power_save.hash(&mut h);
        self.hover_effects.hash(&mut h);
        self.wp_music_enabled.hash(&mut h);
        self.music.is_playing.hash(&mut h);
        if self.music.is_playing {
            ((self.music.disc_rotation * 16.0) as i32).hash(&mut h);
            ((self.music.progress * 200.0) as i32).hash(&mut h);
        }
        self.music.title.hash(&mut h);
        self.music.artist.hash(&mut h);
        self.music.current_lyric().hash(&mut h);
        self.music.art_thumb_small.is_some().hash(&mut h);
        self.music.art_thumb_wide.is_some().hash(&mut h);
        if self.mode == IslandMode::SystemOverview {
            Self::query_active_workspace().hash(&mut h);
        }
        self.sys_stats.cpu_pct.hash(&mut h);
        self.sys_stats.cpu_temp_c.hash(&mut h);
        ((self.sys_stats.ram_used_gb * 10.0) as i32).hash(&mut h);
        self.sys_stats.bat_pct.hash(&mut h);
        self.sys_stats.bat_charging.hash(&mut h);
        self.sys_stats.vol_muted.hash(&mut h);
        self.sys_stats.wifi_enabled.hash(&mut h);
        self.sys_stats.is_online.hash(&mut h);
        self.sys_stats.bat_charging.hash(&mut h);
        self.sys_stats.vol_pct.hash(&mut h);
        self.sys_stats.vol_muted.hash(&mut h);
        self.sys_stats.brightness_pct.hash(&mut h);
        self.sys_stats.disk_pct.hash(&mut h);
        self.sys_stats.wifi_enabled.hash(&mut h);
        self.sys_stats.bt_enabled.hash(&mut h);
        self.sys_stats.uptime_hrs.hash(&mut h);
        self.sys_stats.uptime_mins.hash(&mut h);
        self.notif_history.len().hash(&mut h);
        self.active_notif.is_some().hash(&mut h);
        if self.mode == IslandMode::Notifications {
            chrono::Local::now().format("%H%M").to_string().hash(&mut h);
        }
        self.quick_access.len().hash(&mut h);
        h.finish()
    }

    pub fn draw(&mut self) -> bool {
        self.check_ipc();
        self.check_music();
        self.check_window_overlap();
        self.sys_stats.poll();

        // Safety: if compact/hidden and idle >1s, always release keyboard to prevent sticky focus
        if matches!(self.mode, IslandMode::CompactPill | IslandMode::Hidden)
            && !self.is_hovered
            && self.last_interaction.elapsed() > Duration::from_millis(1000)
        {
            if let Some(ls) = &self.layer_surface {
                ls.set_keyboard_interactivity(KeyboardInteractivity::None);
            }
        }

        let overlay_key = self.overlay_state_key();
        let force_overlay =
            self.overlay_dirty || self.power_held.is_some() || overlay_key != self.last_overlay_key;
        if force_overlay {
            self.render_ui_overlay();
        }

        let is_light = if self.effective_is_light() { 1.0 } else { 0.0 };
        let current_fillet = self.current_fillet_radius();

        let eff_style = self.effective_style_mode();
        if let Some(renderer) = &mut self.renderer {
            if self.current_alpha <= 0.01 {
                self.overlay_dirty = true;
                self.last_overlay_key = 0;
                let _ = renderer.render(&[]);
                return false;
            }

            if force_overlay {
                renderer.update_overlay(self.width, self.height, &self.overlay_buffer);
                self.overlay_dirty = false;
                self.last_overlay_key = overlay_key;
            }

            let w_norm = self.current_w / (self.width as f32);
            let h_norm = self.current_h / (self.height as f32);
            let x_norm = 0.50 - w_norm * 0.5;
            let y_norm = self.current_y / (self.height as f32);

            let cap = self.current_h * 0.5;
            let expand_t = ((self.current_h - Tokens::ISLAND_COMPACT_H)
                / (Tokens::ISLAND_EXPANDED_H - Tokens::ISLAND_COMPACT_H))
                .clamp(0.0, 1.0);
            let smooth_t = expand_t * expand_t * (3.0 - 2.0 * expand_t);
            let island_shape = Shape::RoundedRectangle {
                radius: if self.bar_style == crate::appearance::BarStyle::Topbar
                    && self.mode == IslandMode::CompactPill
                {
                    0.0
                } else {
                    let exp_r =
                        crate::appearance::resolve_outer_radius(self.radius_preset, self.radius_px)
                            .min(cap);
                    let base_cap = crate::appearance::resolve_scaled_radius(
                        self.radius_preset,
                        self.radius_px,
                        cap,
                    );
                    base_cap + (exp_r - base_cap) * smooth_t
                },
            };

            let motion_speed =
                ((self.vel_w.hypot(self.vel_h) + self.slide_vel.abs()) / 320.0).clamp(0.0, 1.0);
            let dynamic_refraction = 14.0 + motion_speed * 16.0;
            let dynamic_bevel = 14.0 + motion_speed * 7.0;
            let dynamic_specular = 1.10 + motion_speed * 0.90;
            let dynamic_dispersion = 0.12 + motion_speed * 0.08;
            let dynamic_rim = 1.0 + motion_speed * 0.55;

            let ptr = if self.hover_effects && self.is_hovered {
                self.cursor_pos
            } else {
                [-10.0, -10.0]
            };

            if self.mode == IslandMode::ControlCenter
                && self.transition_from_mode.is_none()
                && smooth_t > 0.30
                && (self.panel_layout == crate::appearance::PanelLayout::Fragmented
                    || self.sub_glass == crate::appearance::SubGlassMode::Glass)
            {
                let sw = self.width as f32;
                let sh = self.height as f32;
                let left = sw * 0.5 - 212.0;
                let top = self.current_y;
                let a = self.current_alpha * ((smooth_t - 0.30) / 0.70).clamp(0.0, 1.0);
                let is_frag = self.panel_layout == crate::appearance::PanelLayout::Fragmented;
                let gp = crate::appearance::GlassParams {
                    surf_w: sw,
                    surf_h: sh,
                    blur_radius: self.blur_radius,
                    style_mode: eff_style,
                    is_light,
                    alpha: a,
                    pointer: (ptr[0], ptr[1]),
                    element_type: 24.0,
                };
                let mut surfaces: Vec<GlassSurface> = Vec::with_capacity(16);
                if !is_frag {
                    surfaces.push(
                        GlassSurface::new()
                            .material(Material::LiquidGlass)
                            .shape(island_shape)
                            .bounds(x_norm, y_norm, w_norm, h_norm)
                            .curvature(current_fillet)
                            .bevel(dynamic_bevel)
                            .refraction(dynamic_refraction)
                            .dispersion(dynamic_dispersion)
                            .blur(self.blur_radius)
                            .specular(dynamic_specular)
                            .fresnel(0.60 + motion_speed * 0.25)
                            .rim_boost(dynamic_rim)
                            .style_mode(eff_style)
                            .tint(0.0, 0.0, self.current_alpha, is_light)
                            .element_type(27.0)
                            .deformation(self.dock_mode.deformation())
                            .pointer_pos(ptr[0], ptr[1]),
                    );
                }
                let push_lens = |v: &mut Vec<GlassSurface>,
                                 x: f32,
                                 y: f32,
                                 w: f32,
                                 h: f32,
                                 r: f32,
                                 alpha: f32| {
                    let mut p = gp;
                    p.alpha = alpha;
                    if is_frag {
                        v.push(crate::appearance::floating_tile(x, y, w, h, r, p, false));
                    } else {
                        v.push(crate::appearance::nested_tile(x, y, w, h, r, p, false));
                    }
                };
                // Row 1: Wi-Fi capsule, Bluetooth capsule, Ambient Audio circle, Mute circle
                push_lens(&mut surfaces, left, top + 24.0, 145.0, 52.0, 26.0, a);
                push_lens(
                    &mut surfaces,
                    left + 155.0,
                    top + 24.0,
                    145.0,
                    52.0,
                    26.0,
                    a,
                );
                push_lens(&mut surfaces, left + 310.0, top + 24.0, 52.0, 52.0, 26.0, a);
                push_lens(&mut surfaces, left + 372.0, top + 24.0, 52.0, 52.0, 26.0, a);
                // Row 2 & 3: Chunky capsule sliders (Sound, Display)
                push_lens(&mut surfaces, left, top + 86.0, 424.0, 34.0, 17.0, a);
                push_lens(&mut surfaces, left, top + 128.0, 424.0, 34.0, 17.0, a);
                // Scroll-expanded drawer pills
                let drawer_t =
                    ((self.current_h - (Tokens::ISLAND_EXPANDED_H + 16.0)) / 84.0).clamp(0.0, 1.0);
                if drawer_t > 0.15 {
                    let row_a = a * ((drawer_t - 0.15) / 0.85).clamp(0.0, 1.0);
                    let r1_top = top + 162.0 + 27.0 * drawer_t - 15.0;
                    let r1_gap = 6.0f32;
                    let r1_pw = (424.0 - r1_gap * 4.0) / 5.0;
                    for idx in 0..5 {
                        push_lens(
                            &mut surfaces,
                            left + idx as f32 * (r1_pw + r1_gap),
                            r1_top,
                            r1_pw,
                            30.0,
                            15.0,
                            row_a,
                        );
                    }
                    let r2_top = top + 162.0 + 65.0 * drawer_t - 15.0;
                    let r2_gap = 8.0f32;
                    let r2_pw = (424.0 - r2_gap * 3.0) / 4.0;
                    for idx in 0..4 {
                        push_lens(
                            &mut surfaces,
                            left + idx as f32 * (r2_pw + r2_gap),
                            r2_top,
                            r2_pw,
                            30.0,
                            15.0,
                            row_a,
                        );
                    }
                }
                let _ = renderer.render(&surfaces);
                return self.animating;
            }

            let island = GlassSurface::new()
                .material(Material::LiquidGlass)
                .shape(island_shape)
                .bounds(x_norm, y_norm, w_norm, h_norm)
                .curvature(current_fillet)
                .bevel(dynamic_bevel)
                .refraction(dynamic_refraction)
                .dispersion(dynamic_dispersion)
                .blur(self.blur_radius)
                .specular(dynamic_specular)
                .fresnel(0.60 + motion_speed * 0.25)
                .rim_boost(dynamic_rim)
                .style_mode(eff_style)
                .tint(
                    if self.music.is_playing { 1.0 } else { 0.0 },
                    if self.is_pressed { 1.0 } else { 0.0 },
                    self.current_alpha,
                    is_light,
                )
                .element_type(27.0)
                .deformation(self.dock_mode.deformation())
                .pointer_pos(ptr[0], ptr[1]);

            if self.sub_glass == crate::appearance::SubGlassMode::Glass
                && self.transition_from_mode.is_none()
                && smooth_t > 0.35
                && matches!(
                    self.mode,
                    IslandMode::SystemOverview | IslandMode::MusicExpanded
                )
            {
                let sw = self.width as f32;
                let sh = self.height as f32;
                let a = self.current_alpha * ((smooth_t - 0.35) / 0.65).clamp(0.0, 1.0);
                let gp = crate::appearance::GlassParams {
                    surf_w: sw,
                    surf_h: sh,
                    blur_radius: self.blur_radius,
                    style_mode: eff_style,
                    is_light,
                    alpha: a,
                    pointer: (ptr[0], ptr[1]),
                    element_type: 27.0,
                };
                let mut surfaces = vec![island];
                let il = sw * 0.5 - self.current_w * 0.5;
                let it = self.current_y;
                if self.mode == IslandMode::SystemOverview {
                    // 4 subtle glass metric tiles inside System Overview
                    let item_w = (self.current_w - 48.0) / 4.0;
                    for i in 0..4 {
                        let tx = il + 24.0 + i as f32 * item_w + 5.0;
                        surfaces.push(crate::appearance::nested_tile(
                            tx,
                            it + 48.0,
                            item_w - 10.0,
                            74.0,
                            14.0,
                            gp,
                            false,
                        ));
                    }
                }
                let _ = renderer.render(&surfaces);
                return self.animating;
            }

            let _ = renderer.render(&[island]);
            self.animating
        } else {
            false
        }
    }

    fn handle_click(&mut self, lx: f32, ly: f32) {
        let island_cx = (self.width as f32) * 0.5;
        let island_top = self.current_y;
        let island_w = self.current_w;
        let island_h = self.current_h;

        // Check if click was inside current island capsule, flared wings, or top edge
        let active_fillet = self.current_fillet_radius();
        let flare = if self.dock_mode.is_curved() && ly <= active_fillet {
            active_fillet
        } else {
            0.0
        };
        if lx < island_cx - (island_w * 0.5 + flare)
            || lx > island_cx + (island_w * 0.5 + flare)
            || ly < 0.0
            || ly > island_top + island_h + 6.0
        {
            return;
        }

        // Track navigation button exemption (allows rapid skipping without triggering double-click collapse)
        let ctrl_y = island_top + 122.0;
        let play_cx = island_cx;
        let prev_cx = play_cx - 44.0;
        let next_cx = play_cx + 44.0;
        let bar_w = island_w - 56.0;
        let replay_cx = island_cx - bar_w * 0.5 + 16.0;
        let output_cx = island_cx + bar_w * 0.5 - 16.0;
        let is_track_nav = self.mode == IslandMode::MusicExpanded
            && (((lx - prev_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt() <= 20.0
                || ((lx - next_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt() <= 20.0
                || ((lx - replay_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt() <= 20.0
                || ((lx - output_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt() <= 20.0);

        if self.hud.is_some() {
            self.hud = None;
            self.set_mode(self.mode);
            return;
        }

        // Double-click detection: collapses expanded island or expands compact pill
        // Exempt ControlCenter so rapid slider/toggle clicks don't collapse the panel
        if !is_track_nav && self.mode != IslandMode::ControlCenter {
            let click_dt = self.last_click_time.elapsed();
            let click_dx = lx - self.last_click_pos[0];
            let click_dy = ly - self.last_click_pos[1];
            let click_dist = (click_dx * click_dx + click_dy * click_dy).sqrt();

            if click_dt < Duration::from_millis(500) && click_dist < 45.0 {
                self.last_click_time = Instant::now() - Duration::from_secs(10);
                if self.mode == IslandMode::CompactPill {
                    if self.music.is_playing {
                        self.set_mode(IslandMode::MusicExpanded);
                    } else {
                        self.set_mode(IslandMode::SystemOverview);
                    }
                } else {
                    self.set_mode(IslandMode::CompactPill);
                }
                return;
            }
        }

        self.last_click_time = Instant::now();
        self.last_click_pos = [lx, ly];

        // Page dot clicks across the 3 focused Center Island modes
        let (dot_start_x, dot_y) = if self.mode == IslandMode::ControlCenter {
            (island_cx + 212.0 - 62.0, island_top + 11.0)
        } else {
            (island_cx + island_w * 0.5 - 52.0, island_top + 22.0)
        };
        if ly >= dot_y - 12.0
            && ly <= dot_y + 12.0
            && lx >= dot_start_x - 8.0
            && lx <= dot_start_x + 36.0
        {
            let dot_idx = (((lx - dot_start_x + 5.0) / 11.0).floor() as usize).min(2);
            match dot_idx {
                0 => self.set_mode(IslandMode::SystemOverview),
                1 => self.set_mode(IslandMode::Notifications),
                _ => self.set_mode(IslandMode::MusicExpanded),
            }
            return;
        }

        match self.mode {
            IslandMode::CompactPill => {
                if self.bar_style == crate::appearance::BarStyle::Topbar {
                    if (20.0..=152.0).contains(&lx) {
                        let ws = (((lx - 20.0) / 26.0).floor() as i32 + 1).clamp(1, 5) as usize;
                        Self::switch_workspace(ws);
                        self.overlay_dirty = true;
                        self.needs_redraw = true;
                    } else if lx >= self.width as f32 - 200.0 && lx <= self.width as f32 - 160.0 {
                        self.set_mode(IslandMode::Notifications);
                    } else if self.music.is_playing {
                        self.set_mode(IslandMode::MusicExpanded);
                    } else {
                        self.set_mode(IslandMode::SystemOverview);
                    }
                    return;
                }
                // On CompactPill, single click on the disc/icon toggles playback if playing; clicking anywhere else expands
                let disc_cx = island_cx - island_w * 0.5 + 20.0;
                let island_cy = island_top + island_h * 0.5;
                let d_disc = ((lx - disc_cx).powi(2) + (ly - island_cy).powi(2)).sqrt();
                let bell_cx = island_cx + island_w * 0.5 - 22.0;
                let d_bell = ((lx - bell_cx).powi(2) + (ly - island_cy).powi(2)).sqrt();
                if d_disc <= 18.0 && self.music.is_playing {
                    let _ = Command::new("playerctl").args(["play-pause"]).spawn();
                    self.music.is_playing = !self.music.is_playing;
                } else if !self.music.is_playing
                    && (lx - island_cx).abs() <= 28.0
                    && (ly - island_cy).abs() <= 14.0
                {
                    // Clickable workspace dots 1..=5 in CompactPill
                    let step = 11.0f32;
                    let start_x = island_cx - 2.0 * step;
                    let ws = (((lx - start_x) / step).round() as i32 + 1).clamp(1, 5) as usize;
                    Self::switch_workspace(ws);
                    self.needs_redraw = true;
                } else if d_bell <= 18.0 && !self.music.is_playing {
                    self.set_mode(IslandMode::Notifications);
                } else if self.music.is_playing {
                    self.set_mode(IslandMode::MusicExpanded);
                } else {
                    self.set_mode(IslandMode::SystemOverview);
                }
            }
            IslandMode::MusicExpanded => {
                let d_play = ((lx - play_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt();
                let d_prev = ((lx - prev_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt();
                let d_next = ((lx - next_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt();
                let d_replay = ((lx - replay_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt();
                let d_output = ((lx - output_cx).powi(2) + (ly - ctrl_y).powi(2)).sqrt();

                if d_play <= 22.0 {
                    let _ = Command::new("playerctl").args(["play-pause"]).spawn();
                    self.music.is_playing = !self.music.is_playing;
                } else if d_prev <= 20.0 {
                    let _ = Command::new("playerctl").args(["previous"]).spawn();
                } else if d_next <= 20.0 {
                    let _ = Command::new("playerctl").args(["next"]).spawn();
                } else if d_replay <= 20.0 {
                    let _ = Command::new("playerctl").args(["position", "0"]).spawn();
                    self.music.elapsed_sec = 0.0;
                    self.music.progress = 0.0;
                } else if d_output <= 20.0 {
                    self.toggle_audio_sink();
                } else if ly >= island_top + 68.0 && ly <= island_top + 98.0 {
                    let bar_left = island_cx - bar_w * 0.5;
                    let ratio = ((lx - bar_left) / bar_w).clamp(0.0, 1.0);
                    self.music.progress = ratio;
                    self.music.elapsed_sec = ratio * self.music.duration_sec;
                    let pos_str = format!("{:.1}", self.music.elapsed_sec);
                    let _ = Command::new("playerctl")
                        .args(["position", &pos_str])
                        .spawn();
                }
            }
            IslandMode::Notifications => {
                let dnd_x = island_cx + island_w * 0.5 - 186.0;
                let hdr_y = island_top + 22.0;
                if (lx - dnd_x).abs() <= 30.0 && (ly - hdr_y).abs() <= 12.0 {
                    self.dnd_enabled = !self.dnd_enabled;
                    self.needs_redraw = true;
                    return;
                }
                if !self.notif_history.is_empty() {
                    let clr_x = island_cx + island_w * 0.5 - 124.0;
                    if (lx - clr_x).abs() <= 24.0 && (ly - hdr_y).abs() <= 12.0 {
                        self.notif_history.clear();
                        self.active_notif = None;
                        self.needs_redraw = true;
                        return;
                    }
                    let row_w = island_w - 56.0;
                    let row_r = island_cx + row_w * 0.5;
                    let copy_cx = row_r - 48.0;
                    let dismiss_cx = row_r - 18.0;
                    let count = self.notif_history.len().min(3);
                    for idx in 0..count {
                        let ry = island_top + 52.0 + (idx as f32) * 32.0;
                        if (ly - ry).abs() <= 14.0 && (lx - island_cx).abs() <= row_w * 0.5 {
                            if (lx - dismiss_cx).abs() <= 12.0 {
                                self.notif_history.remove(idx);
                                self.needs_redraw = true;
                            } else if (lx - copy_cx).abs() <= 20.0 {
                                Self::copy_notification(&self.notif_history[idx]);
                                self.needs_redraw = true;
                            } else {
                                let app = self.notif_history[idx].app.clone();
                                Self::focus_or_launch_app(&app);
                                self.dismiss_with_escape();
                            }
                            return;
                        }
                    }
                }
            }
            IslandMode::Notification => {
                let right_x = island_cx + island_w * 0.5 - 34.0;
                if let Some(notif) = self.active_notif.take() {
                    if (lx - (right_x - 40.0)).abs() <= 22.0 {
                        Self::copy_notification(&notif);
                    } else if (lx - right_x).abs() > 16.0 {
                        Self::focus_or_launch_app(&notif.app);
                    }
                }
                let return_mode = if self.prev_mode == IslandMode::Hidden {
                    IslandMode::Hidden
                } else {
                    IslandMode::CompactPill
                };
                self.set_mode(return_mode);
            }
            IslandMode::ControlCenter => {
                let left = island_cx - 212.0;
                let slider_w = 424.0f32;
                let drawer_t =
                    ((self.current_h - (Tokens::ISLAND_EXPANDED_H + 16.0)) / 84.0).clamp(0.0, 1.0);
                if drawer_t > 0.5 && (ly - (island_top + 162.0 + 27.0 * drawer_t)).abs() <= 16.0 {
                    let r1_gap = 6.0f32;
                    let r1_pw = (slider_w - r1_gap * 4.0) / 5.0;
                    for idx in 0..5 {
                        let px_c = left + r1_pw * 0.5 + idx as f32 * (r1_pw + r1_gap);
                        if (lx - px_c).abs() <= r1_pw * 0.5 {
                            match idx {
                                0 => {
                                    self.hover_effects = !self.hover_effects;
                                    self.save_config();
                                }
                                1 => {
                                    self.pending_ripple = Some(None);
                                    self.set_mode(IslandMode::CompactPill);
                                }
                                2 => {
                                    self.power_save = !self.power_save;
                                    self.save_config();
                                }
                                3 => {
                                    self.dnd_enabled = !self.dnd_enabled;
                                }
                                _ => {
                                    self.app_backdrop_solid = !self.app_backdrop_solid;
                                    self.save_config();
                                }
                            }
                            self.needs_redraw = true;
                            return;
                        }
                    }
                }
                if drawer_t > 0.5 && (ly - (island_top + 162.0 + 65.0 * drawer_t)).abs() <= 16.0 {
                    let r2_gap = 8.0f32;
                    let r2_pw = (slider_w - r2_gap * 3.0) / 4.0;
                    for idx in 0..4 {
                        let ex = left + r2_pw * 0.5 + idx as f32 * (r2_pw + r2_gap);
                        if (lx - ex).abs() <= r2_pw * 0.5 {
                            match idx {
                                0 => {
                                    self.style_mode = if self.style_mode >= 1.5 {
                                        1.0
                                    } else if self.style_mode >= 0.5 {
                                        0.0
                                    } else {
                                        2.0
                                    };
                                }
                                1 => {
                                    self.theme_mode = (self.theme_mode + 1) % 3;
                                }
                                2 => {
                                    self.auto_hide = !self.auto_hide;
                                }
                                _ => {
                                    self.dock_mode = self.dock_mode.next();
                                    self.target_y = self.dock_mode.dock_y();
                                    self.needs_input_region_update = true;
                                }
                            }
                            self.needs_redraw = true;
                            self.save_config();
                            return;
                        }
                    }
                }
                if (ly - (island_top + 50.0)).abs() <= 28.0 {
                    let hit = if lx >= left && lx <= left + 145.0 {
                        Some(0)
                    } else if lx >= left + 155.0 && lx <= left + 300.0 {
                        Some(1)
                    } else if lx >= left + 310.0 && lx <= left + 362.0 {
                        Some(2)
                    } else if lx >= left + 372.0 && lx <= left + 424.0 {
                        Some(3)
                    } else {
                        None
                    };
                    if let Some(idx) = hit {
                        match idx {
                            0 => {
                                let target = if self.sys_stats.wifi_enabled {
                                    "off"
                                } else {
                                    "on"
                                };
                                let _ = Command::new("nmcli")
                                    .args(["radio", "wifi", target])
                                    .spawn();
                                self.sys_stats.wifi_enabled = !self.sys_stats.wifi_enabled;
                            }
                            1 => {
                                let target = if self.sys_stats.bt_enabled {
                                    "off"
                                } else {
                                    "on"
                                };
                                let _ =
                                    Command::new("bluetoothctl").args(["power", target]).spawn();
                                self.sys_stats.bt_enabled = !self.sys_stats.bt_enabled;
                            }
                            2 => {
                                self.wp_music_enabled = !self.wp_music_enabled;
                                self.save_config();
                                let _ = Command::new("pkill")
                                    .args(["-f", "/tmp/atlantis_wp_music.sock"])
                                    .status();
                                if self.wp_music_enabled && !self.wp_music_path.is_empty() {
                                    let vol_arg = format!("--volume={}", self.wp_volume.min(100));
                                    let _ = Command::new("mpv")
                                        .args([
                                            "--no-video",
                                            "--loop-playlist=inf",
                                            "--really-quiet",
                                            "--input-ipc-server=/tmp/atlantis_wp_music.sock",
                                            &vol_arg,
                                            &self.wp_music_path,
                                        ])
                                        .spawn();
                                }
                            }
                            _ => {
                                let _ = Command::new("wpctl")
                                    .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                                    .spawn();
                                self.sys_stats.vol_muted = !self.sys_stats.vol_muted;
                            }
                        }
                        self.sys_stats.last_poll = Instant::now();
                        self.needs_redraw = true;
                        return;
                    }
                }

                if lx >= left && lx <= left + slider_w {
                    let ratio = ((lx - (left + 42.0)) / 330.0).clamp(0.0, 1.0);
                    if (ly - (island_top + 103.0)).abs() <= 19.0 {
                        let pct = (ratio * 100.0).round() as u32;
                        let arg = format!("{}%", pct);
                        let _ = Command::new("wpctl")
                            .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg])
                            .spawn();
                        self.sys_stats.vol_pct = pct;
                        self.needs_redraw = true;
                    } else if (ly - (island_top + 145.0)).abs() <= 19.0 {
                        let pct = (ratio * 100.0).round().max(5.0) as u32;
                        let arg = format!("{}%", pct);
                        let _ = Command::new("brightnessctl").args(["set", &arg]).spawn();
                        self.sys_stats.brightness_pct = pct;
                        self.needs_redraw = true;
                    }
                }
            }
            IslandMode::QuickAccess => {
                let app_count = self.quick_access.len().max(1);
                let item_w = (island_w - 50.0) / (app_count as f32);
                let start_x = island_cx - island_w * 0.5 + 25.0 + item_w * 0.5;

                for (idx, app) in self.quick_access.iter().enumerate() {
                    let cx = start_x + (idx as f32) * item_w;
                    let cy = island_top + 78.0;
                    if (lx - cx).abs() <= item_w * 0.45 && (ly - cy).abs() <= 28.0 {
                        let _ = Command::new("sh").args(["-c", &app.command]).spawn();
                        self.set_mode(IslandMode::CompactPill);
                        break;
                    }
                }
            }
            IslandMode::SystemOverview => {
                // Header workspace switcher pills 1..=5
                let ws_y = island_top + 22.0;
                let ws_step = 24.0f32;
                let ws_start_x = island_cx - 2.0 * ws_step;
                if (ly - ws_y).abs() <= 13.0
                    && lx >= ws_start_x - 14.0
                    && lx <= ws_start_x + 4.0 * ws_step + 14.0
                {
                    let ws =
                        (((lx - ws_start_x) / ws_step).round() as i32 + 1).clamp(1, 5) as usize;
                    Self::switch_workspace(ws);
                    self.needs_redraw = true;
                    return;
                }
                let item_w = (island_w - 52.0) / 4.0;
                let start_x = island_cx - island_w * 0.5 + 26.0 + item_w * 0.5;
                let cy = island_top + 78.0;

                for idx in 0..4 {
                    let cx = start_x + (idx as f32) * item_w;
                    if (lx - cx).abs() <= (item_w - 10.0) * 0.5 && (ly - cy).abs() <= 28.0 {
                        match idx {
                            0 | 1 => {
                                let _ = Command::new("foot").args(["-e", "btop"]).spawn();
                                self.set_mode(IslandMode::CompactPill);
                            }
                            2 => {
                                self.power_save = !self.power_save;
                                self.needs_redraw = true;
                                self.save_config();
                            }
                            3 => {
                                let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
                                let _ = Command::new("xdg-open").arg(&home).spawn();
                                self.set_mode(IslandMode::CompactPill);
                            }
                            _ => {}
                        }
                        break;
                    }
                }
            }
            IslandMode::PowerMenu => {
                let item_w = (island_w - 52.0) / 4.0;
                let start_x = island_cx - island_w * 0.5 + 26.0 + item_w * 0.5;
                let cy = island_top + 78.0;

                for idx in 0..4 {
                    let cx = start_x + (idx as f32) * item_w;
                    if (lx - cx).abs() <= (item_w - 10.0) * 0.5 && (ly - cy).abs() <= 25.0 {
                        match idx {
                            0 => {
                                // Lock screen (safe immediate)
                                let _ = Command::new("hyprlock").spawn();
                                self.set_mode(IslandMode::CompactPill);
                            }
                            1 => {
                                // Suspend (safe immediate)
                                let _ = Command::new("systemctl").arg("suspend").spawn();
                                self.set_mode(IslandMode::CompactPill);
                            }
                            // 2 (Restart) and 3 (Power Off) require Hold-to-Confirm!
                            // Instant clicks do nothing to prevent accidents.
                            _ => {}
                        }
                        break;
                    }
                }
            }
            IslandMode::Hidden => {}
        }
    }
}
#[allow(dead_code)]
fn is_buffer_light(buf: &[u8]) -> bool {
    glass_platform::wallpaper::WallpaperManager::is_buffer_light(buf)
}
fn start_fifo_listener(tx: Sender<IslandIpcEvent>, wakeup_fd: Option<i32>) {
    let _ = std::thread::Builder::new()
        .name("island-fifo".into())
        .spawn(move || {
            let fifo = crate::ipc::fifo_path();
            let _ = std::fs::remove_file(&fifo);
            if let Ok(c_path) = std::ffi::CString::new(fifo.as_str()) {
                unsafe {
                    libc::mkfifo(c_path.as_ptr(), 0o600);
                }
            }
            for legacy in ["/tmp/liquid_island.fifo", "/tmp/atlantis.fifo"] {
                let _ = std::fs::remove_file(legacy);
                let _ = std::os::unix::fs::symlink(&fifo, legacy);
            }

            let send_evt = |evt: IslandIpcEvent| {
                let _ = tx.send(evt);
                if let Some(fd) = wakeup_fd {
                    unsafe {
                        let b = [1u8];
                        libc::write(fd, b.as_ptr() as *const _, 1);
                    }
                }
            };

            loop {
                // Open with read-write so the descriptor remains open across client invocations
                // and read never returns premature EOF on FIFO close!
                let file = OpenOptions::new().read(true).write(true).open(&fifo);
                if let Ok(f) = file {
                    use std::io::{BufRead, BufReader};
                    let reader = BufReader::new(f);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if trimmed == "toggle" {
                            send_evt(IslandIpcEvent::Toggle);
                        } else if trimmed == "hide" {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::Hidden));
                        } else if trimmed == "show" || trimmed == "compact" {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::CompactPill));
                        } else if trimmed == "music"
                            || trimmed == "slide_music"
                            || trimmed == "slide:music"
                        {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::MusicExpanded));
                        } else if trimmed == "sys"
                            || trimmed == "system"
                            || trimmed == "slide_system"
                            || trimmed == "slide:system"
                            || trimmed == "slide_sys"
                        {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::SystemOverview));
                        } else if trimmed == "power"
                            || trimmed == "slide_power"
                            || trimmed == "slide:power"
                        {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::PowerMenu));
                        } else if trimmed == "control"
                            || trimmed == "control_center"
                            || trimmed == "cc"
                            || trimmed == "slide_control"
                            || trimmed == "slide:control"
                        {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::ControlCenter));
                        } else if trimmed == "notif"
                            || trimmed == "notifications"
                            || trimmed == "notifs"
                        {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::Notifications));
                        } else if trimmed == "apps"
                            || trimmed == "quick"
                            || trimmed == "slide_apps"
                            || trimmed == "slide:apps"
                        {
                            send_evt(IslandIpcEvent::ShowMode(IslandMode::QuickAccess));
                        } else if trimmed == "todo"
                            || trimmed == "tasks"
                            || trimmed == "toggle_todo"
                            || trimmed == "toggle_tasks"
                        {
                            send_evt(IslandIpcEvent::ToggleTodo);
                        } else if trimmed == "clock" || trimmed == "toggle_clock" {
                            send_evt(IslandIpcEvent::ToggleClock);
                        } else if trimmed == "controls"
                            || trimmed == "cc"
                            || trimmed == "toggle_controls"
                        {
                            send_evt(IslandIpcEvent::ToggleControls);
                        } else if trimmed == "session"
                            || trimmed == "power_menu"
                            || trimmed == "powermenu"
                            || trimmed == "logout_menu"
                        {
                            send_evt(IslandIpcEvent::TogglePowerMenu);
                        } else if trimmed == "clipboard" || trimmed == "clip" || trimmed == "cb" {
                            send_evt(IslandIpcEvent::ToggleClipboard);
                        } else if trimmed == "wallpaper" || trimmed == "wall" || trimmed == "wp" {
                            send_evt(IslandIpcEvent::ToggleWallpaper);
                        } else if trimmed == "record" || trimmed == "rec" {
                            send_evt(IslandIpcEvent::ToggleRecord);
                        } else if trimmed == "tools" || trimmed == "studio" {
                            send_evt(IslandIpcEvent::ToggleTools);
                        } else if let Some(rest) = trimmed.strip_prefix("osd ") {
                            let mut parts = rest.split_whitespace();
                            let kind_s = parts.next().unwrap_or("");
                            let val_n = parts
                                .next()
                                .and_then(|v| v.parse::<u32>().ok())
                                .unwrap_or(0)
                                .min(100);
                            let kind_id = match kind_s {
                                "mute" | "muted" => 1u8,
                                "bright" | "brightness" | "br" => 2u8,
                                _ => 0u8,
                            };
                            send_evt(IslandIpcEvent::ShowOsd(kind_id, val_n));
                        } else if let Some(rest) = trimmed
                            .strip_prefix("dock-icons ")
                            .or_else(|| trimmed.strip_prefix("dock_icons "))
                            .or_else(|| trimmed.strip_prefix("dock icons "))
                        {
                            let mode = match rest.trim().to_ascii_lowercase().as_str() {
                                "color" | "colour" | "vivid" | "0" => 0u8,
                                "glass" | "liquid" | "crystal" | "1" => 1u8,
                                "app" | "apps" | "original" | "xdg" | "2" => 2u8,
                                _ => 3u8, // cycle
                            };
                            send_evt(IslandIpcEvent::SetDockIcons(mode));
                        } else if trimmed == "dock-icons"
                            || trimmed == "dock_icons"
                            || trimmed == "dock icons"
                        {
                            send_evt(IslandIpcEvent::SetDockIcons(3u8));
                        } else if let Some(rest) = trimmed
                            .strip_prefix("edges ")
                            .or_else(|| trimmed.strip_prefix("edge-pos "))
                        {
                            let mode = match rest.trim().to_ascii_lowercase().as_str() {
                                "middle" | "mid" | "center" | "0" => 0u8,
                                "bottom" | "bot" | "corner" | "corners" | "1" => 1u8,
                                _ => 2u8, // toggle
                            };
                            send_evt(IslandIpcEvent::SetEdgePosition(mode));
                        } else if trimmed == "edges" || trimmed == "edge-pos" {
                            send_evt(IslandIpcEvent::SetEdgePosition(2u8));
                        } else if let Some(rest) = trimmed
                            .strip_prefix("layout ")
                            .or_else(|| trimmed.strip_prefix("panel-layout "))
                        {
                            let mode = match rest.trim().to_ascii_lowercase().as_str() {
                                "unified" | "single" | "card" | "0" => 0u8,
                                "fragmented" | "split" | "floating" | "tiles" | "1" => 1u8,
                                _ => 2u8, // toggle
                            };
                            send_evt(IslandIpcEvent::SetPanelLayout(mode));
                        } else if trimmed == "layout" || trimmed == "panel-layout" {
                            send_evt(IslandIpcEvent::SetPanelLayout(2u8));
                        } else if let Some(rest) = trimmed
                            .strip_prefix("sub-glass ")
                            .or_else(|| trimmed.strip_prefix("sub_glass "))
                            .or_else(|| trimmed.strip_prefix("subglass "))
                        {
                            let mode = match rest.trim().to_ascii_lowercase().as_str() {
                                "flat" | "fill" | "0" => 0u8,
                                "glass" | "liquid" | "nested" | "1" => 1u8,
                                _ => 2u8, // toggle
                            };
                            send_evt(IslandIpcEvent::SetSubGlass(mode));
                        } else if trimmed == "sub-glass"
                            || trimmed == "sub_glass"
                            || trimmed == "subglass"
                        {
                            send_evt(IslandIpcEvent::SetSubGlass(2u8));
                        } else if trimmed == "settings"
                            || trimmed == "prefs"
                            || trimmed == "preferences"
                            || trimmed == "config"
                        {
                            send_evt(IslandIpcEvent::ToggleSettings);
                        } else if trimmed == "tray" || trimmed == "systray" {
                            send_evt(IslandIpcEvent::ToggleTray);
                        } else if let Some(rest) = trimmed
                            .strip_prefix("tray-strip ")
                            .or_else(|| trimmed.strip_prefix("tray_strip "))
                        {
                            let mode = match rest.trim().to_ascii_lowercase().as_str() {
                                "on" | "true" | "1" | "show" => 1u8,
                                "off" | "false" | "0" | "hide" => 0u8,
                                _ => 2u8, // toggle
                            };
                            send_evt(IslandIpcEvent::SetTrayStrip(mode));
                        } else if trimmed == "tray-strip" || trimmed == "tray_strip" {
                            send_evt(IslandIpcEvent::SetTrayStrip(2u8));
                        } else if trimmed == "notifs" || trimmed == "notif-history" {
                            send_evt(IslandIpcEvent::OpenNotifs);
                        } else if trimmed == "notifs clear" || trimmed == "clear-notifs" {
                            send_evt(IslandIpcEvent::ClearNotifs);
                        } else if trimmed == "windows" || trimmed == "win" {
                            send_evt(IslandIpcEvent::OpenWindows);
                        } else if trimmed == "keys" || trimmed == "keybinds" || trimmed == "binds" {
                            send_evt(IslandIpcEvent::OpenKeys);
                        } else if trimmed == "launcher"
                            || trimmed == "launch"
                            || trimmed == "search"
                        {
                            send_evt(IslandIpcEvent::ToggleLauncher);
                        } else if trimmed == "dock" || trimmed == "bar" || trimmed == "toggle_dock"
                        {
                            send_evt(IslandIpcEvent::ToggleAppDock);
                        } else if trimmed == "next"
                            || trimmed == "next_slide"
                            || trimmed == "slide_next"
                        {
                            send_evt(IslandIpcEvent::NextMenu);
                        } else if trimmed == "prev"
                            || trimmed == "prev_slide"
                            || trimmed == "slide_prev"
                        {
                            send_evt(IslandIpcEvent::PrevMenu);
                        } else if trimmed == "style obsidian"
                            || trimmed == "obsidian"
                            || trimmed == "style 0"
                        {
                            send_evt(IslandIpcEvent::SetStyle(0.0));
                        } else if trimmed == "style frost"
                            || trimmed == "style glassmorphism"
                            || trimmed == "frost"
                            || trimmed == "style 1"
                        {
                            send_evt(IslandIpcEvent::SetStyle(1.0));
                        } else if trimmed == "style liquid"
                            || trimmed == "liquid"
                            || trimmed == "style 2"
                        {
                            send_evt(IslandIpcEvent::SetStyle(2.0));
                        } else if trimmed == "style" || trimmed == "style cycle" {
                            send_evt(IslandIpcEvent::CycleStyle);
                        } else if trimmed == "app_backdrop" || trimmed == "app_bg" {
                            send_evt(IslandIpcEvent::ToggleAppBackdrop);
                        } else if trimmed == "app_backdrop on" || trimmed == "app_bg on" {
                            send_evt(IslandIpcEvent::SetAppBackdrop(true));
                        } else if trimmed == "app_backdrop off" || trimmed == "app_bg off" {
                            send_evt(IslandIpcEvent::SetAppBackdrop(false));
                        } else if trimmed == "power_save" || trimmed == "eco" {
                            send_evt(IslandIpcEvent::TogglePowerSave);
                        } else if trimmed == "power_save on" || trimmed == "eco on" {
                            send_evt(IslandIpcEvent::SetPowerSave(true));
                        } else if trimmed == "power_save off" || trimmed == "eco off" {
                            send_evt(IslandIpcEvent::SetPowerSave(false));
                        } else if trimmed == "hover" || trimmed == "hover toggle" {
                            send_evt(IslandIpcEvent::ToggleHoverEffects);
                        } else if trimmed == "hover on" || trimmed == "hover_effects on" {
                            send_evt(IslandIpcEvent::SetHoverEffects(true));
                        } else if trimmed == "hover off" || trimmed == "hover_effects off" {
                            send_evt(IslandIpcEvent::SetHoverEffects(false));
                        } else if trimmed == "font_scale +" || trimmed == "font +" {
                            let cur = glass_core::font::UIFont::global_scale();
                            send_evt(IslandIpcEvent::SetFontScale(cur + 0.06));
                        } else if trimmed == "font_scale -" || trimmed == "font -" {
                            let cur = glass_core::font::UIFont::global_scale();
                            send_evt(IslandIpcEvent::SetFontScale(cur - 0.06));
                        } else if trimmed == "font_scale reset" || trimmed == "font reset" {
                            send_evt(IslandIpcEvent::SetFontScale(1.12));
                        } else if let Some(rest) = trimmed.strip_prefix("font_scale ") {
                            if let Ok(v) = rest.trim().parse::<f32>() {
                                send_evt(IslandIpcEvent::SetFontScale(v));
                            }
                        } else if trimmed == "theme auto"
                            || trimmed == "auto"
                            || trimmed == "theme 0"
                        {
                            send_evt(IslandIpcEvent::SetTheme(0));
                        } else if trimmed == "theme dark"
                            || trimmed == "dark"
                            || trimmed == "pure black"
                            || trimmed == "theme 1"
                        {
                            send_evt(IslandIpcEvent::SetTheme(1));
                        } else if trimmed == "theme light"
                            || trimmed == "light"
                            || trimmed == "pure white"
                            || trimmed == "theme 2"
                        {
                            send_evt(IslandIpcEvent::SetTheme(2));
                        } else if trimmed == "theme"
                            || trimmed == "theme toggle"
                            || trimmed == "theme cycle"
                        {
                            send_evt(IslandIpcEvent::CycleTheme);
                        } else if trimmed.starts_with("set_dock ")
                            || trimmed.starts_with("set_dock:")
                            || trimmed.starts_with("set_edge ")
                            || trimmed.starts_with("set_edge:")
                        {
                            let mode_part = trimmed
                                .trim_start_matches("set_dock ")
                                .trim_start_matches("set_dock:")
                                .trim_start_matches("set_edge ")
                                .trim_start_matches("set_edge:")
                                .trim();
                            send_evt(IslandIpcEvent::SetDock(IslandDockMode::from_str(mode_part)));
                        } else if trimmed == "edge curved"
                            || trimmed == "edge:curved"
                            || trimmed == "curved"
                            || trimmed == "notch"
                            || trimmed == "fillet"
                            || trimmed == "dock attached"
                            || trimmed == "dock:attached"
                            || trimmed == "attached"
                        {
                            send_evt(IslandIpcEvent::SetDock(IslandDockMode::AttachedCurved));
                        } else if trimmed == "edge straight"
                            || trimmed == "edge:straight"
                            || trimmed == "straight"
                            || trimmed == "flush"
                            || trimmed == "attached_straight"
                        {
                            send_evt(IslandIpcEvent::SetDock(IslandDockMode::AttachedStraight));
                        } else if trimmed == "edge floating"
                            || trimmed == "edge:floating"
                            || trimmed == "floating"
                            || trimmed == "float"
                            || trimmed == "dock floating"
                            || trimmed == "dock:floating"
                            || trimmed == "not attached"
                            || trimmed == "not_attached"
                            || trimmed == "unattached"
                            || trimmed == "detached"
                        {
                            send_evt(IslandIpcEvent::SetDock(IslandDockMode::Floating));
                        } else if trimmed == "edge toggle"
                            || trimmed == "edge:toggle"
                            || trimmed == "dock toggle"
                            || trimmed == "dock:toggle"
                            || trimmed == "toggle edge"
                            || trimmed == "toggle dock"
                            || trimmed == "dock"
                            || trimmed == "edge"
                        {
                            send_evt(IslandIpcEvent::ToggleDock);
                        } else if trimmed.starts_with("fillet_compact:")
                            || trimmed.starts_with("fillet_compact ")
                            || trimmed.starts_with("fillet compact ")
                        {
                            let num_part = trimmed
                                .trim_start_matches("fillet_compact:")
                                .trim_start_matches("fillet_compact ")
                                .trim_start_matches("fillet compact ")
                                .trim();
                            if let Ok(r) = num_part.parse::<f32>() {
                                send_evt(IslandIpcEvent::SetFilletCompact(r));
                            }
                        } else if trimmed.starts_with("fillet_expanded:")
                            || trimmed.starts_with("fillet_expanded ")
                            || trimmed.starts_with("fillet expanded ")
                        {
                            let num_part = trimmed
                                .trim_start_matches("fillet_expanded:")
                                .trim_start_matches("fillet_expanded ")
                                .trim_start_matches("fillet expanded ")
                                .trim();
                            if let Ok(r) = num_part.parse::<f32>() {
                                send_evt(IslandIpcEvent::SetFilletExpanded(r));
                            }
                        } else if trimmed.starts_with("fillet ")
                            || trimmed.starts_with("fillet:")
                            || trimmed.starts_with("radius ")
                            || trimmed.starts_with("radius:")
                        {
                            let num_part = trimmed
                                .trim_start_matches("fillet ")
                                .trim_start_matches("fillet:")
                                .trim_start_matches("radius ")
                                .trim_start_matches("radius:")
                                .trim();
                            if let Ok(r) = num_part.parse::<f32>() {
                                send_evt(IslandIpcEvent::SetFillet(r));
                            }
                        } else if trimmed.starts_with("set_blur ")
                            || trimmed.starts_with("set_blur:")
                            || trimmed.starts_with("blur ")
                            || trimmed.starts_with("blur:")
                        {
                            let num_part = trimmed
                                .trim_start_matches("set_blur ")
                                .trim_start_matches("set_blur:")
                                .trim_start_matches("blur ")
                                .trim_start_matches("blur:")
                                .trim();
                            if let Ok(b) = num_part.parse::<f32>() {
                                send_evt(IslandIpcEvent::SetBlur(b));
                            }
                        } else if trimmed.starts_with("set_speed ")
                            || trimmed.starts_with("set_speed:")
                            || trimmed.starts_with("speed ")
                            || trimmed.starts_with("speed:")
                            || trimmed.starts_with("anim_speed ")
                            || trimmed.starts_with("anim_speed:")
                        {
                            let num_part = trimmed
                                .trim_start_matches("set_speed ")
                                .trim_start_matches("set_speed:")
                                .trim_start_matches("speed ")
                                .trim_start_matches("speed:")
                                .trim_start_matches("anim_speed ")
                                .trim_start_matches("anim_speed:")
                                .trim();
                            if let Ok(s) = num_part.parse::<f32>() {
                                send_evt(IslandIpcEvent::SetSpeed(s));
                            }
                        } else if trimmed == "reload"
                            || trimmed == "reload config"
                            || trimmed == "reload_config"
                        {
                            send_evt(IslandIpcEvent::ReloadConfig);
                        } else if trimmed == "toggle_hover_expand"
                            || trimmed == "toggle hover expand"
                            || trimmed == "toggle_hover"
                        {
                            send_evt(IslandIpcEvent::ToggleHoverExpand);
                        } else if trimmed == "hover_expand:true"
                            || trimmed == "hover_expand 1"
                            || trimmed == "hover_to_expand:true"
                            || trimmed == "hover_to_expand 1"
                        {
                            send_evt(IslandIpcEvent::SetHoverExpand(true));
                        } else if trimmed == "hover_expand:false"
                            || trimmed == "hover_expand 0"
                            || trimmed == "hover_to_expand:false"
                            || trimmed == "hover_to_expand 0"
                        {
                            send_evt(IslandIpcEvent::SetHoverExpand(false));
                        } else if trimmed == "autohide"
                            || trimmed == "toggle_autohide"
                            || trimmed == "auto_hide"
                            || trimmed == "toggle_auto_hide"
                        {
                            send_evt(IslandIpcEvent::ToggleAutoHide);
                        } else if trimmed == "autohide:true"
                            || trimmed == "autohide 1"
                            || trimmed == "auto_hide:true"
                            || trimmed == "autohide on"
                        {
                            send_evt(IslandIpcEvent::SetAutoHide(true));
                        } else if trimmed == "autohide:false"
                            || trimmed == "autohide 0"
                            || trimmed == "auto_hide:false"
                            || trimmed == "autohide off"
                        {
                            send_evt(IslandIpcEvent::SetAutoHide(false));
                        } else if trimmed == "vol_up"
                            || trimmed == "volume_up"
                            || trimmed == "vol+"
                            || trimmed == "volume+"
                            || trimmed == "volume-up"
                        {
                            send_evt(IslandIpcEvent::VolumeUp);
                        } else if trimmed == "vol_down"
                            || trimmed == "volume_down"
                            || trimmed == "vol-"
                            || trimmed == "volume-"
                            || trimmed == "volume-down"
                        {
                            send_evt(IslandIpcEvent::VolumeDown);
                        } else if trimmed.starts_with("vol ")
                            || trimmed.starts_with("volume ")
                            || trimmed.starts_with("volume-set ")
                        {
                            if let Some(arg) = trimmed.split_whitespace().nth(1) {
                                let clean = arg.trim_end_matches('%');
                                if let Ok(pct) = clean.parse::<u32>() {
                                    send_evt(IslandIpcEvent::VolumeSet(pct));
                                }
                            }
                        } else if trimmed == "mute"
                            || trimmed == "toggle_mute"
                            || trimmed == "vol_mute"
                        {
                            send_evt(IslandIpcEvent::VolumeToggleMute);
                        } else if trimmed == "bri_up"
                            || trimmed == "brightness_up"
                            || trimmed == "bri+"
                            || trimmed == "brightness+"
                            || trimmed == "brightness-up"
                        {
                            send_evt(IslandIpcEvent::BrightnessUp);
                        } else if trimmed == "bri_down"
                            || trimmed == "brightness_down"
                            || trimmed == "bri-"
                            || trimmed == "brightness-"
                            || trimmed == "brightness-down"
                        {
                            send_evt(IslandIpcEvent::BrightnessDown);
                        } else if trimmed.starts_with("bri ")
                            || trimmed.starts_with("brightness ")
                            || trimmed.starts_with("brightness-set ")
                        {
                            if let Some(arg) = trimmed.split_whitespace().nth(1) {
                                let clean = arg.trim_end_matches('%');
                                if let Ok(pct) = clean.parse::<u32>() {
                                    send_evt(IslandIpcEvent::BrightnessSet(pct));
                                }
                            }
                        } else if trimmed.starts_with("clock_theme ")
                            || trimmed.starts_with("clock-theme ")
                            || trimmed.starts_with("numeral_theme ")
                        {
                            let theme_val = trimmed
                                .trim_start_matches("clock_theme ")
                                .trim_start_matches("clock-theme ")
                                .trim_start_matches("numeral_theme ")
                                .trim()
                                .to_string();
                            send_evt(IslandIpcEvent::SetClockTheme(theme_val));
                        } else if trimmed == "output"
                            || trimmed == "switch_audio"
                            || trimmed == "toggle_output"
                            || trimmed == "sink"
                        {
                            send_evt(IslandIpcEvent::SwitchAudioSink);
                        } else if trimmed == "ripple"
                            || trimmed == "splash"
                            || trimmed.starts_with("ripple ")
                        {
                            let mut pts = trimmed.split_whitespace().skip(1);
                            let pos = match (
                                pts.next().and_then(|v| v.parse::<f32>().ok()),
                                pts.next().and_then(|v| v.parse::<f32>().ok()),
                            ) {
                                (Some(x), Some(y)) => Some([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]),
                                _ => None,
                            };
                            send_evt(IslandIpcEvent::TriggerRipple(pos));
                        } else if trimmed.starts_with("toast ") || trimmed.starts_with("notify ") {
                            let parts: Vec<&str> = trimmed.splitn(3, ' ').collect();
                            let title = parts.get(1).unwrap_or(&"Atlantis").to_string();
                            let body = parts.get(2).unwrap_or(&"").to_string();
                            send_evt(IslandIpcEvent::Toast {
                                app: "Atlantis".into(),
                                title,
                                body,
                            });
                        } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                            if val.get("type").and_then(|t| t.as_str()) == Some("notification") {
                                let app = val
                                    .get("app")
                                    .and_then(|a| a.as_str())
                                    .unwrap_or("System")
                                    .to_string();
                                let summary = val
                                    .get("summary")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let body = val
                                    .get("body")
                                    .and_then(|b| b.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                send_evt(IslandIpcEvent::Notification(NotificationData {
                                    app,
                                    summary,
                                    body,
                                    timestamp: Instant::now(),
                                }));
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        });
}
