//! Stylized Dock Icon Synthesizer (Color & Liquid Glass modes).
//!
//! Pre-renders high-DPI (96x96) sculpted Apple-style superellipse icon badges:
//! - `DockIconStyle::Color` (default): vibrant full-color glossy gradient squircles with
//!   crisp luminous glyphs, top watch-crystal sheen, soft glyph depth shadow, and subtle rim.
//! - `DockIconStyle::Glass`: smoked obsidian jewel glass (dark mode) or frosted pearl crystal
//!   (light mode) with directional Fresnel rims and suspended glowing glyphs.
//! - `DockIconStyle::App`: delegates to the system's original third-party XDG app icons.
//!
//! Cached once per `(icon_key, style, is_light)` so per-frame dock rendering is a single
//! fast bilinear blit with zero CPU vector rasterization overhead during hover/scroll.

const ICON_PX: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockIconStyle {
    /// Rich full-color glossy squircle icons (default).
    Color,
    /// Translucent sculpted Liquid Glass squircle icons.
    Glass,
    /// Original system XDG third-party application icons.
    App,
}

impl DockIconStyle {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "glass" | "liquid" | "crystal" | "translucent" => Self::Glass,
            "app" | "apps" | "original" | "system" | "xdg" => Self::App,
            _ => Self::Color,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::Glass => "glass",
            Self::App => "app",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::Color => Self::Glass,
            Self::Glass => Self::App,
            Self::App => Self::Color,
        }
    }
}

#[derive(Clone, Copy)]
struct IconTheme {
    /// Primary luminous jewel color (top/main stop)
    c1: [f32; 3],
    /// Secondary luminous jewel color (bottom/accent stop)
    c2: [f32; 3],
    /// Subtle smoked glass body tint (used in `Glass` mode)
    tint: [f32; 3],
    /// Rich full-color tile top gradient stop (used in `Color` mode)
    bg_top: [f32; 3],
    /// Rich full-color tile bottom gradient stop (used in `Color` mode)
    bg_bot: [f32; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GlyphKind {
    Terminal,
    Browser,
    Editor,
    Folder,
    Music,
    Launcher,
    Settings,
    Chat,
    Generic,
}

fn classify_icon(icon: &str, name: &str, cmd: &str) -> (GlyphKind, IconTheme) {
    let key = format!(
        "{} {} {}",
        icon.to_ascii_lowercase(),
        name.to_ascii_lowercase(),
        cmd.to_ascii_lowercase()
    );
    let has = |words: &[&str]| words.iter().any(|w| key.contains(w));

    if has(&[
        "terminal",
        "foot",
        "kitty",
        "alacritty",
        "wezterm",
        "wt.exe",
        "shell",
        "console",
    ]) {
        (
            GlyphKind::Terminal,
            IconTheme {
                c1: [0.34, 0.96, 0.78],
                c2: [0.16, 0.70, 0.96],
                tint: [0.06, 0.14, 0.15],
                bg_top: [0.12, 0.17, 0.21], // Sleek graphite-teal matte terminal
                bg_bot: [0.05, 0.08, 0.11],
            },
        )
    } else if has(&[
        "browser", "brave", "firefox", "chrome", "chromium", "zen", "safari", "edge", "arc", "web",
    ]) {
        (
            GlyphKind::Browser,
            IconTheme {
                c1: [0.28, 0.68, 1.00],
                c2: [0.42, 0.44, 1.00],
                tint: [0.06, 0.10, 0.18],
                bg_top: [0.16, 0.62, 1.00], // Vibrant ocean azure
                bg_bot: [0.12, 0.30, 0.88], // Deep royal sapphire
            },
        )
    } else if has(&[
        "editor", "code", "vscode", "vscodium", "nvim", "neovim", "vim", "zed", "helix", "cursor",
    ]) {
        (
            GlyphKind::Editor,
            IconTheme {
                c1: [0.46, 0.74, 1.00],
                c2: [0.72, 0.48, 1.00],
                tint: [0.10, 0.08, 0.18],
                bg_top: [0.32, 0.56, 1.00], // Electric cobalt-sky
                bg_bot: [0.46, 0.28, 0.90], // Deep studio violet
            },
        )
    } else if has(&[
        "folder", "files", "thunar", "nautilus", "dolphin", "nemo", "finder", "explorer",
    ]) {
        (
            GlyphKind::Folder,
            IconTheme {
                c1: [0.34, 0.60, 1.00],
                c2: [0.52, 0.76, 1.00],
                tint: [0.07, 0.11, 0.19],
                bg_top: [0.36, 0.72, 1.00], // Bright sky blue
                bg_bot: [0.16, 0.44, 0.94], // Clean macOS blue
            },
        )
    } else if has(&[
        "music",
        "spotify",
        "mpv",
        "vlc",
        "audio",
        "sound",
        "player",
        "media",
        "rhythmbox",
    ]) {
        (
            GlyphKind::Music,
            IconTheme {
                c1: [0.24, 0.92, 0.56],
                c2: [0.12, 0.78, 0.72],
                tint: [0.05, 0.15, 0.12],
                bg_top: [0.18, 0.88, 0.50], // Punchy emerald
                bg_bot: [0.06, 0.62, 0.48], // Deep teal-green
            },
        )
    } else if has(&["launcher", "apps", "grid", "menu", "spotlight"]) {
        (
            GlyphKind::Launcher,
            IconTheme {
                c1: [0.50, 0.66, 1.00],
                c2: [0.78, 0.52, 1.00],
                tint: [0.10, 0.09, 0.18],
                bg_top: [0.42, 0.50, 1.00], // Iris blue
                bg_bot: [0.62, 0.30, 0.96], // Rich violet
            },
        )
    } else if has(&["setting", "config", "pref", "control", "gear", "tweak"]) {
        (
            GlyphKind::Settings,
            IconTheme {
                c1: [0.70, 0.80, 0.96],
                c2: [0.50, 0.64, 0.88],
                tint: [0.09, 0.11, 0.15],
                bg_top: [0.56, 0.64, 0.74], // Brushed titanium
                bg_bot: [0.28, 0.34, 0.43], // Deep gunmetal
            },
        )
    } else if has(&[
        "discord", "slack", "telegram", "signal", "chat", "mail", "thunder", "message",
    ]) {
        (
            GlyphKind::Chat,
            IconTheme {
                c1: [0.56, 0.62, 1.00],
                c2: [0.80, 0.48, 1.00],
                tint: [0.10, 0.08, 0.19],
                bg_top: [0.48, 0.42, 1.00], // Vivid indigo
                bg_bot: [0.76, 0.28, 0.92], // Orchid magenta
            },
        )
    } else {
        let mut hash: u32 = 2166136261;
        for b in name.bytes().chain(icon.bytes()) {
            hash ^= b as u32;
            hash = hash.wrapping_mul(16777619);
        }
        let palettes = [
            IconTheme {
                c1: [0.36, 0.82, 1.00],
                c2: [0.32, 0.52, 1.00],
                tint: [0.07, 0.11, 0.17],
                bg_top: [0.20, 0.70, 0.98],
                bg_bot: [0.18, 0.38, 0.88],
            },
            IconTheme {
                c1: [1.00, 0.58, 0.48],
                c2: [0.96, 0.34, 0.56],
                tint: [0.17, 0.08, 0.11],
                bg_top: [1.00, 0.46, 0.40],
                bg_bot: [0.86, 0.20, 0.44],
            },
            IconTheme {
                c1: [0.42, 0.94, 0.72],
                c2: [0.22, 0.76, 0.90],
                tint: [0.06, 0.14, 0.13],
                bg_top: [0.20, 0.84, 0.64],
                bg_bot: [0.10, 0.56, 0.72],
            },
            IconTheme {
                c1: [0.80, 0.56, 1.00],
                c2: [0.48, 0.58, 1.00],
                tint: [0.11, 0.08, 0.18],
                bg_top: [0.64, 0.40, 1.00],
                bg_bot: [0.32, 0.36, 0.88],
            },
            IconTheme {
                c1: [1.00, 0.76, 0.36],
                c2: [0.98, 0.50, 0.32],
                tint: [0.16, 0.11, 0.06],
                bg_top: [1.00, 0.68, 0.24],
                bg_bot: [0.92, 0.36, 0.18],
            },
        ];
        (
            GlyphKind::Generic,
            palettes[(hash as usize) % palettes.len()],
        )
    }
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
fn mix1(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Smooth Apple-style superellipse SDF in centered coordinates (`half` = radius to flat edge).
#[inline]
fn sd_squircle(x: f32, y: f32, half: f32, power: f32) -> f32 {
    let ax = (x.abs() / half).max(1e-6);
    let ay = (y.abs() / half).max(1e-6);
    let norm = (ax.powf(power) + ay.powf(power)).powf(1.0 / power);
    (norm - 1.0) * half
}

#[inline]
fn sd_round_box(x: f32, y: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = x.abs() - (hx - r);
    let qy = y.abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6)).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

#[inline]
fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (px - cx).hypot(py - cy) - r
}

#[inline]
fn sd_triangle_filled(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);
    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);
    let pq0 = {
        let t = ((v0.0 * e0.0 + v0.1 * e0.1) / (e0.0 * e0.0 + e0.1 * e0.1)).clamp(0.0, 1.0);
        (v0.0 - e0.0 * t, v0.1 - e0.1 * t)
    };
    let pq1 = {
        let t = ((v1.0 * e1.0 + v1.1 * e1.1) / (e1.0 * e1.0 + e1.1 * e1.1)).clamp(0.0, 1.0);
        (v1.0 - e1.0 * t, v1.1 - e1.1 * t)
    };
    let pq2 = {
        let t = ((v2.0 * e2.0 + v2.1 * e2.1) / (e2.0 * e2.0 + e2.1 * e2.1)).clamp(0.0, 1.0);
        (v2.0 - e2.0 * t, v2.1 - e2.1 * t)
    };
    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let d0x = pq0.0 * pq0.0 + pq0.1 * pq0.1;
    let d0y = s * (v0.0 * e0.1 - v0.1 * e0.0);
    let d1x = pq1.0 * pq1.0 + pq1.1 * pq1.1;
    let d1y = s * (v1.0 * e1.1 - v1.1 * e1.0);
    let d2x = pq2.0 * pq2.0 + pq2.1 * pq2.1;
    let d2y = s * (v2.0 * e2.1 - v2.1 * e2.0);
    let mx = d0x.min(d1x).min(d2x);
    let my = d0y.min(d1y).min(d2y);
    -mx.sqrt() * my.signum()
}

/// Evaluate glyph color + alpha (straight RGBA in 0..1) plus SDF distance.
/// `color_mode = true` renders bold crisp white/luminous symbols suited to vivid full-color tiles.
/// `color_mode = false` renders jewel-tinted optical symbols suspended inside translucent glass.
fn eval_glyph(
    kind: GlyphKind,
    theme: IconTheme,
    u: f32,
    v: f32,
    is_light: bool,
    color_mode: bool,
) -> ([f32; 3], f32, f32) {
    let grad = (u * 0.35 + v * 0.65 + 0.5).clamp(0.0, 1.0);
    let jewel = mix3(theme.c1, theme.c2, grad);
    let bright_jewel = mix3(jewel, [1.0, 1.0, 1.0], if is_light { 0.04 } else { 0.24 });
    let aa = 0.025;

    let blend_layer =
        |dst_rgb: [f32; 3], dst_a: f32, src_rgb: [f32; 3], src_a: f32| -> ([f32; 3], f32) {
            let out_a = src_a + dst_a * (1.0 - src_a);
            if out_a <= 1e-5 {
                return ([0.0, 0.0, 0.0], 0.0);
            }
            let out_rgb = [
                (src_rgb[0] * src_a + dst_rgb[0] * dst_a * (1.0 - src_a)) / out_a,
                (src_rgb[1] * src_a + dst_rgb[1] * dst_a * (1.0 - src_a)) / out_a,
                (src_rgb[2] * src_a + dst_rgb[2] * dst_a * (1.0 - src_a)) / out_a,
            ];
            (out_rgb, out_a)
        };

    match kind {
        GlyphKind::Terminal => {
            let d_top = sd_segment(u, v, -0.34, -0.26, -0.02, 0.01) - 0.074;
            let d_bot = sd_segment(u, v, -0.02, 0.01, -0.34, 0.28) - 0.074;
            let d_chev = d_top.min(d_bot);
            let d_bar = sd_segment(u, v, 0.06, 0.28, 0.36, 0.28) - 0.070;

            let a_chev = 1.0 - smoothstep(-aa, aa, d_chev);
            let a_bar = 1.0 - smoothstep(-aa, aa, d_bar);
            let chev_col = if color_mode {
                mix3([0.36, 1.00, 0.80], [0.22, 0.84, 1.00], grad)
            } else if is_light {
                mix3([0.04, 0.50, 0.46], [0.06, 0.40, 0.72], grad)
            } else {
                mix3([0.46, 1.00, 0.86], [0.28, 0.86, 1.00], grad)
            };
            let bar_col = if color_mode || !is_light {
                [0.95, 0.99, 1.00]
            } else {
                [0.08, 0.46, 0.88]
            };

            let (mut rgb, mut a) = ([0.0, 0.0, 0.0], 0.0);
            if a_chev > 0.0 {
                (rgb, a) = blend_layer(rgb, a, chev_col, a_chev);
            }
            if a_bar > 0.0 {
                (rgb, a) = blend_layer(rgb, a, bar_col, a_bar);
            }
            (rgb, a, d_chev.min(d_bar))
        }
        GlyphKind::Browser => {
            let r = u.hypot(v);
            let d_outer = (r - 0.50).abs() - 0.040;
            let d_fill = r - 0.47;

            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;

            let a_fill = (1.0 - smoothstep(-aa, aa, d_fill))
                * if color_mode {
                    0.22
                } else if is_light {
                    0.20
                } else {
                    0.26
                };
            if a_fill > 0.0 {
                let dial_col = if color_mode {
                    [0.90, 0.96, 1.00]
                } else {
                    mix3(theme.c1, theme.c2, (v + 0.5).clamp(0.0, 1.0))
                };
                (rgb, a) = blend_layer(rgb, a, dial_col, a_fill);
            }

            let a_ring = 1.0 - smoothstep(-aa, aa, d_outer);
            if a_ring > 0.0 {
                let ring_col = if color_mode {
                    [0.96, 0.98, 1.00]
                } else if is_light {
                    mix3([0.10, 0.40, 0.88], [0.24, 0.26, 0.82], grad)
                } else {
                    mix3([0.52, 0.84, 1.00], [0.56, 0.60, 1.00], grad)
                };
                (rgb, a) = blend_layer(rgb, a, ring_col, a_ring);
            }

            for k in 0..8 {
                let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
                let ca = ang.cos();
                let sa = ang.sin();
                let inner = if k % 2 == 0 { 0.34 } else { 0.38 };
                let dt = sd_segment(u, v, ca * inner, sa * inner, ca * 0.44, sa * 0.44) - 0.015;
                let at = (1.0 - smoothstep(-aa * 0.8, aa * 0.8, dt)) * 0.72;
                if at > 0.0 {
                    let tc = if color_mode || !is_light {
                        [0.94, 0.98, 1.00]
                    } else {
                        [0.10, 0.32, 0.72]
                    };
                    (rgb, a) = blend_layer(rgb, a, tc, at);
                }
            }

            let ang = 0.74f32;
            let (ca, sa) = (ang.cos(), ang.sin());
            let nu = u * ca - v * sa;
            let nv = u * sa + v * ca;
            let d_north = sd_triangle_filled(nu, nv, (0.0, -0.37), (-0.098, 0.0), (0.098, 0.0));
            let d_south = sd_triangle_filled(nu, nv, (0.0, 0.37), (-0.098, 0.0), (0.098, 0.0));
            let d_pin = sd_circle(nu, nv, 0.0, 0.0, 0.044);

            let a_n = 1.0 - smoothstep(-aa, aa, d_north);
            let a_s = 1.0 - smoothstep(-aa, aa, d_south);
            let a_p = 1.0 - smoothstep(-aa, aa, d_pin);
            if a_s > 0.0 {
                (rgb, a) = blend_layer(rgb, a, [0.95, 0.98, 1.00], a_s);
            }
            if a_n > 0.0 {
                (rgb, a) = blend_layer(rgb, a, [1.00, 0.31, 0.36], a_n);
            }
            if a_p > 0.0 {
                (rgb, a) = blend_layer(rgb, a, [0.16, 0.24, 0.42], a_p * 0.70);
            }

            (rgb, a, d_outer.min(d_north).min(d_south))
        }
        GlyphKind::Editor => {
            let d_lt = sd_segment(u, v, -0.22, -0.24, -0.44, 0.0)
                .min(sd_segment(u, v, -0.44, 0.0, -0.22, 0.24))
                - 0.066;
            let d_gt = sd_segment(u, v, 0.22, -0.24, 0.44, 0.0)
                .min(sd_segment(u, v, 0.44, 0.0, 0.22, 0.24))
                - 0.066;
            let d_sl = sd_segment(u, v, 0.09, -0.34, -0.09, 0.34) - 0.058;

            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;
            let c_br = if color_mode {
                [0.98, 0.99, 1.00]
            } else if is_light {
                mix3(
                    [0.16, 0.42, 0.92],
                    [0.46, 0.24, 0.88],
                    (u + 0.5).clamp(0.0, 1.0),
                )
            } else {
                mix3(
                    [0.52, 0.82, 1.00],
                    [0.80, 0.60, 1.00],
                    (u + 0.5).clamp(0.0, 1.0),
                )
            };
            let c_sl = if color_mode {
                [0.80, 0.94, 1.00]
            } else if is_light {
                [0.44, 0.26, 0.92]
            } else {
                [0.95, 0.92, 1.00]
            };

            let a_lt = 1.0 - smoothstep(-aa, aa, d_lt);
            let a_gt = 1.0 - smoothstep(-aa, aa, d_gt);
            let a_sl = 1.0 - smoothstep(-aa, aa, d_sl);
            if a_lt > 0.0 {
                (rgb, a) = blend_layer(rgb, a, c_br, a_lt);
            }
            if a_gt > 0.0 {
                (rgb, a) = blend_layer(rgb, a, c_br, a_gt);
            }
            if a_sl > 0.0 {
                (rgb, a) = blend_layer(rgb, a, c_sl, a_sl);
            }
            (rgb, a, d_lt.min(d_gt).min(d_sl))
        }
        GlyphKind::Folder => {
            let d_back_main = sd_round_box(u, v + 0.04, 0.46, 0.32, 0.11);
            let d_tab = sd_round_box(u + 0.23, v + 0.29, 0.21, 0.12, 0.08);
            let d_back = d_back_main.min(d_tab);
            let d_sheet = sd_round_box(u, v + 0.13, 0.37, 0.22, 0.05);
            let d_front = sd_round_box(u, v - 0.10, 0.47, 0.27, 0.10);

            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;

            let a_back = 1.0 - smoothstep(-aa, aa, d_back);
            if a_back > 0.0 {
                let c_back = if color_mode {
                    mix3(
                        [0.74, 0.88, 1.00],
                        [0.56, 0.76, 1.00],
                        (v + 0.4).clamp(0.0, 1.0),
                    )
                } else {
                    mix3(
                        [0.22, 0.44, 0.90],
                        [0.16, 0.34, 0.78],
                        (v + 0.4).clamp(0.0, 1.0),
                    )
                };
                (rgb, a) = blend_layer(rgb, a, c_back, a_back);
            }
            let a_sheet = 1.0 - smoothstep(-aa, aa, d_sheet);
            if a_sheet > 0.0 {
                let c_sheet = [0.98, 0.99, 1.00];
                (rgb, a) = blend_layer(rgb, a, c_sheet, a_sheet * 0.96);
            }
            let a_front = 1.0 - smoothstep(-aa, aa, d_front);
            if a_front > 0.0 {
                let fv = ((v - (-0.17)) / 0.54).clamp(0.0, 1.0);
                let mut c_front = if color_mode {
                    mix3([0.96, 0.99, 1.00], [0.80, 0.90, 1.00], fv)
                } else {
                    mix3([0.48, 0.74, 1.00], [0.24, 0.52, 0.98], fv)
                };
                let lip = (1.0 - smoothstep(0.0, 0.05, (v - (-0.165)).abs()))
                    * (1.0 - smoothstep(0.32, 0.46, u.abs()));
                c_front = mix3(c_front, [1.0, 1.0, 1.0], lip * 0.55);
                (rgb, a) = blend_layer(rgb, a, c_front, a_front);
            }
            (rgb, a, d_back.min(d_front))
        }
        GlyphKind::Music => {
            let d_stem_l = sd_segment(u, v, -0.14, 0.25, -0.14, -0.28) - 0.046;
            let d_stem_r = sd_segment(u, v, 0.28, 0.16, 0.28, -0.37) - 0.046;
            let d_beam = sd_segment(u, v, -0.14, -0.28, 0.28, -0.37) - 0.070;
            let d_beam2 = sd_segment(u, v, -0.14, -0.11, 0.28, -0.20) - 0.042;
            let head_d = |hx: f32, hy: f32| -> f32 {
                let dx = u - hx;
                let dy = v - hy;
                let rx = dx * 0.94 + dy * 0.34;
                let ry = -dx * 0.34 + dy * 0.94;
                ((rx / 0.148).powi(2) + (ry / 0.110).powi(2)).sqrt() * 0.116 - 0.116
            };
            let d_h1 = head_d(-0.24, 0.26);
            let d_h2 = head_d(0.18, 0.17);
            let d_note = d_stem_l
                .min(d_stem_r)
                .min(d_beam)
                .min(d_beam2)
                .min(d_h1)
                .min(d_h2);

            let a_note = 1.0 - smoothstep(-aa, aa, d_note);
            let col = if color_mode {
                mix3([1.00, 1.00, 1.00], [0.86, 1.00, 0.94], grad)
            } else if is_light {
                mix3([0.06, 0.62, 0.42], [0.05, 0.50, 0.56], grad)
            } else {
                mix3([0.34, 1.00, 0.68], [0.16, 0.88, 0.84], grad)
            };
            let lit = mix3(
                col,
                [1.0, 1.0, 1.0],
                (1.0 - (v + 0.35)).clamp(0.0, 1.0) * 0.20,
            );
            (lit, a_note, d_note)
        }
        GlyphKind::Launcher => {
            let offsets = [(-0.22, -0.22), (0.22, -0.22), (-0.22, 0.22), (0.22, 0.22)];
            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;
            let mut min_d = 10.0f32;
            for (i, &(ox, oy)) in offsets.iter().enumerate() {
                let (du, dv) = if i == 1 {
                    let dx = u - ox;
                    let dy = v - oy;
                    let c = std::f32::consts::FRAC_1_SQRT_2;
                    (dx * c - dy * c, dx * c + dy * c)
                } else {
                    (u - ox, v - oy)
                };
                let half = if i == 1 { 0.135 } else { 0.155 };
                let d = sd_round_box(du, dv, half, half, 0.055);
                min_d = min_d.min(d);
                let ai = 1.0 - smoothstep(-aa, aa, d);
                if ai > 0.0 {
                    let t = (i as f32) / 3.0;
                    let tc = if color_mode {
                        if i == 1 {
                            [1.00, 0.96, 0.86]
                        } else {
                            [0.97, 0.98, 1.00]
                        }
                    } else if is_light {
                        mix3([0.22, 0.42, 0.92], [0.58, 0.28, 0.90], t)
                    } else if i == 1 {
                        [0.94, 0.86, 1.00]
                    } else {
                        mix3([0.52, 0.72, 1.00], [0.80, 0.56, 1.00], t)
                    };
                    (rgb, a) = blend_layer(rgb, a, tc, ai);
                }
            }
            (rgb, a, min_d)
        }
        GlyphKind::Settings => {
            let r = u.hypot(v);
            let ang = v.atan2(u);
            let teeth = (ang * 8.0).cos() * 0.068;
            let d_outer = r - (0.39 + teeth);
            let d_hole = 0.19 - r;
            let d_gear = d_outer.max(d_hole);
            let d_core = (r - 0.125).abs() - 0.025;

            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;
            let a_gear = 1.0 - smoothstep(-aa, aa, d_gear);
            if a_gear > 0.0 {
                let gc = if color_mode {
                    mix3(
                        [0.98, 0.99, 1.00],
                        [0.80, 0.86, 0.94],
                        (v + 0.5).clamp(0.0, 1.0),
                    )
                } else if is_light {
                    mix3(
                        [0.26, 0.34, 0.48],
                        [0.40, 0.50, 0.66],
                        (v + 0.5).clamp(0.0, 1.0),
                    )
                } else {
                    mix3(
                        [0.92, 0.96, 1.00],
                        [0.56, 0.68, 0.86],
                        (v + 0.5).clamp(0.0, 1.0),
                    )
                };
                (rgb, a) = blend_layer(rgb, a, gc, a_gear);
            }
            let a_core = (1.0 - smoothstep(-aa, aa, d_core)) * 0.80;
            if a_core > 0.0 {
                let cc = if color_mode {
                    [0.92, 0.96, 1.00]
                } else {
                    bright_jewel
                };
                (rgb, a) = blend_layer(rgb, a, cc, a_core);
            }
            (rgb, a, d_gear)
        }
        GlyphKind::Chat => {
            let d_body = sd_round_box(u, v + 0.05, 0.41, 0.30, 0.15);
            let d_tail = sd_triangle_filled(u, v, (-0.18, 0.20), (-0.34, 0.42), (0.04, 0.22));
            let d_bub = d_body.min(d_tail);
            let d_dots = sd_circle(u, v, -0.17, -0.05, 0.052)
                .min(sd_circle(u, v, 0.0, -0.05, 0.052))
                .min(sd_circle(u, v, 0.17, -0.05, 0.052));
            let a_bub = 1.0 - smoothstep(-aa, aa, d_bub);
            let a_dots = 1.0 - smoothstep(-aa, aa, d_dots);
            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;
            if a_bub > 0.0 {
                let bc = if color_mode {
                    [0.97, 0.98, 1.00]
                } else if is_light {
                    mix3([0.32, 0.42, 0.94], [0.58, 0.30, 0.94], grad)
                } else {
                    mix3([0.56, 0.66, 1.00], [0.80, 0.50, 1.00], grad)
                };
                (rgb, a) = blend_layer(rgb, a, bc, a_bub * 0.96);
            }
            if a_dots > 0.0 {
                let dc = if color_mode {
                    mix3(theme.bg_top, theme.bg_bot, 0.55)
                } else if is_light {
                    [1.0, 1.0, 1.0]
                } else {
                    [0.08, 0.09, 0.16]
                };
                (rgb, a) = blend_layer(rgb, a, dc, a_dots * 0.92);
            }
            (rgb, a, d_bub)
        }
        GlyphKind::Generic => {
            let d_outer = sd_round_box(
                (u + v) * std::f32::consts::FRAC_1_SQRT_2,
                (v - u) * std::f32::consts::FRAC_1_SQRT_2,
                0.28,
                0.28,
                0.08,
            );
            let d_inner = sd_circle(u, v, 0.0, 0.0, 0.12);
            let mut rgb = [0.0, 0.0, 0.0];
            let mut a = 0.0;
            let a_out = 1.0 - smoothstep(-aa, aa, d_outer);
            if a_out > 0.0 {
                let oc = if color_mode {
                    [0.98, 0.99, 1.00]
                } else if is_light {
                    mix3(theme.c1, theme.c2, grad)
                } else {
                    bright_jewel
                };
                (rgb, a) = blend_layer(rgb, a, oc, a_out * 0.95);
            }
            let a_in = 1.0 - smoothstep(-aa, aa, d_inner);
            if a_in > 0.0 {
                let ic = if color_mode {
                    theme.bg_bot
                } else {
                    [0.98, 0.99, 1.0]
                };
                (rgb, a) = blend_layer(rgb, a, ic, a_in * 0.88);
            }
            (rgb, a, d_outer)
        }
    }
}

/// Synthesize a 96x96 straight-RGBA Dock squircle icon badge (`Color` or `Glass` style).
pub fn render_dock_icon_rgba(
    icon: &str,
    name: &str,
    cmd: &str,
    style: DockIconStyle,
    is_light: bool,
) -> Vec<u8> {
    let color_mode = !matches!(style, DockIconStyle::Glass);
    let (kind, theme) = classify_icon(icon, name, cmd);
    let mut out = vec![0u8; ICON_PX * ICON_PX * 4];

    let center = (ICON_PX as f32) * 0.5;
    let half = (ICON_PX as f32) * 0.42;
    let power = 4.6f32;
    let inner_scale = 1.0 / half;

    for py in 0..ICON_PX {
        for px in 0..ICON_PX {
            let x = px as f32 + 0.5 - center;
            let y = py as f32 + 0.5 - center;

            let sd = sd_squircle(x, y, half, power);
            let sd_sh = sd_squircle(x, y - 3.0, half * 0.99, power);
            let sh_a = if sd > -0.5 {
                (1.0 - smoothstep(-2.0, 7.5, sd_sh))
                    * if color_mode {
                        if is_light {
                            0.20
                        } else {
                            0.36
                        }
                    } else if is_light {
                        0.16
                    } else {
                        0.32
                    }
            } else {
                0.0
            };

            let body_cov = 1.0 - smoothstep(-0.75, 0.75, sd);
            if body_cov <= 0.001 && sh_a <= 0.001 {
                continue;
            }

            let mut rgb = [0.0f32, 0.0f32, 0.0f32];
            let mut alpha = sh_a;

            if body_cov > 0.001 {
                let u = x * inner_scale;
                let v = y * inner_scale;
                let vn = (v * 0.5 + 0.5).clamp(0.0, 1.0);
                let diag = (u * 0.28 + v * 0.72 + 0.5).clamp(0.0, 1.0);
                let dist_in = (-sd).max(0.0);

                let (mut col, base_alpha) = if color_mode {
                    // Rich glossy full-color squircle (macOS 26 / iOS 26 inspired)
                    let mut c = mix3(theme.bg_top, theme.bg_bot, diag);
                    // Subtle warm/bright top-center internal radiance
                    let glow_pt = (u * 0.85).hypot((v + 0.32) * 0.85);
                    let lift = (1.0 - smoothstep(0.0, 0.95, glow_pt)).powf(1.8);
                    c = mix3(c, mix3(c, [1.0, 1.0, 1.0], 0.38), lift * 0.32);
                    // Subtle rich vignette at bottom edges for 3D depth
                    let bot_shade = (vn - 0.55).max(0.0) * 0.35;
                    c = [
                        c[0] * (1.0 - bot_shade),
                        c[1] * (1.0 - bot_shade),
                        c[2] * (1.0 - bot_shade),
                    ];
                    (c, 0.985f32)
                } else if is_light {
                    let c = mix3(
                        mix3([0.96, 0.98, 1.00], theme.c1, 0.06),
                        mix3([0.84, 0.89, 0.96], theme.c2, 0.10),
                        vn,
                    );
                    (c, 0.86f32)
                } else {
                    let c = mix3(
                        mix3([0.13, 0.15, 0.19], theme.tint, 0.55),
                        mix3([0.04, 0.05, 0.07], theme.tint, 0.65),
                        vn,
                    );
                    (c, 0.81f32)
                };

                // Subtle internal jewel caustic bounce in Glass mode (or gentle accent in Terminal Color)
                let caustic_col = mix3(theme.c1, theme.c2, vn);
                if !color_mode || kind == GlyphKind::Terminal {
                    let r_caustic = (u * 0.95).hypot((v - 0.18) * 0.95);
                    let caustic = (1.0 - smoothstep(0.0, 0.92, r_caustic)).powf(1.8);
                    let amt = if color_mode {
                        0.16
                    } else if is_light {
                        0.10
                    } else {
                        0.20
                    };
                    col = mix3(col, caustic_col, caustic * amt);
                }

                // Evaluate glyph + soft shadow (Color) or luminous backlight glow (Glass)
                let (g_rgb, g_a, g_sdf) = eval_glyph(kind, theme, u, v, is_light, color_mode);
                if color_mode {
                    // Tight subtle ambient shadow slightly below glyph for crisp sculpted pop
                    let (_, sh_g_a, _) =
                        eval_glyph(kind, theme, u, v - 0.055, is_light, color_mode);
                    let g_sh = sh_g_a * 0.24;
                    col = [
                        col[0] * (1.0 - g_sh),
                        col[1] * (1.0 - g_sh),
                        col[2] * (1.0 - g_sh),
                    ];
                } else {
                    let glow = (1.0 - smoothstep(0.0, 0.34, g_sdf.max(0.0))).powf(2.2);
                    let glow_strength = if is_light { 0.06 } else { 0.24 };
                    col = [
                        (col[0] + caustic_col[0] * glow * glow_strength).min(1.0),
                        (col[1] + caustic_col[1] * glow * glow_strength).min(1.0),
                        (col[2] + caustic_col[2] * glow * glow_strength).min(1.0),
                    ];
                }

                if g_a > 0.001 {
                    col = mix3(col, g_rgb, g_a);
                }

                // Top watch-crystal glossy sheen arc
                let arc_v = v + 0.32 + u * u * 0.30;
                let gloss_mask = (1.0 - smoothstep(-0.68, 0.02, arc_v))
                    * smoothstep(0.0, 2.2, dist_in)
                    * (1.0 - smoothstep(0.35, 1.0, u.abs()));
                let gloss_strength = (1.0 - vn).powf(1.6)
                    * if color_mode {
                        0.19
                    } else if is_light {
                        0.34
                    } else {
                        0.15
                    };
                col = mix3(col, [1.0, 1.0, 1.0], gloss_mask * gloss_strength);

                // Directional Fresnel inner rim (brightest at crown & corners)
                let rim_band = 1.0 - smoothstep(0.0, 1.9, (dist_in - 0.85).abs());
                let top_dir = (-v * 0.82 - u * 0.20 + 0.45).clamp(0.0, 1.0);
                let bot_bounce = (v * 0.65 - 0.15).clamp(0.0, 1.0);
                let corner_boost = (u.abs() * v.abs() * 2.4).clamp(0.0, 1.0);
                let (rim_col, rim_strength) = if color_mode {
                    (
                        [1.0, 1.0, 1.0],
                        rim_band * (0.42 * top_dir + 0.16 * corner_boost + 0.06 * bot_bounce),
                    )
                } else if is_light {
                    (
                        mix3([1.0, 1.0, 1.0], theme.c1, 0.16 * bot_bounce),
                        rim_band * (0.52 * top_dir + 0.24 * corner_boost + 0.14 * bot_bounce),
                    )
                } else {
                    (
                        mix3(
                            [0.98, 0.99, 1.00],
                            caustic_col,
                            0.46 * (0.35 + 0.65 * bot_bounce),
                        ),
                        rim_band * (0.58 * top_dir + 0.34 * corner_boost + 0.20 * bot_bounce),
                    )
                };
                col = mix3(col, rim_col, rim_strength.clamp(0.0, 0.88));

                if !color_mode && is_light {
                    let edge_line = 1.0 - smoothstep(0.0, 1.1, dist_in);
                    col = mix3(col, [0.16, 0.22, 0.34], edge_line * 0.16);
                }

                let fg_a = base_alpha * body_cov;
                let out_a = fg_a + sh_a * (1.0 - fg_a);
                if out_a > 1e-5 {
                    rgb = [
                        (col[0] * fg_a + rgb[0] * sh_a * (1.0 - fg_a)) / out_a,
                        (col[1] * fg_a + rgb[1] * sh_a * (1.0 - fg_a)) / out_a,
                        (col[2] * fg_a + rgb[2] * sh_a * (1.0 - fg_a)) / out_a,
                    ];
                }
                alpha = out_a;
            }

            let idx = (py * ICON_PX + px) * 4;
            out[idx] = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            out[idx + 1] = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            out[idx + 2] = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
            out[idx + 3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    out
}

/// Bilinear RGBA blitter preserving the source texture's native superellipse alpha channel.
pub fn blit_icon_rgba(
    buf: &mut [u8],
    buf_dims: (u32, u32),
    src: &[u8],
    center: (f32, f32),
    dst_size: f32,
    alpha_mul: f32,
) {
    let (bw, bh) = buf_dims;
    let (cx, cy) = center;
    let sw = ICON_PX;
    let sh = ICON_PX;
    if src.len() < sw * sh * 4 || dst_size < 1.0 {
        return;
    }

    let half = dst_size * 0.5;
    let x0 = (cx - half).floor() as i32;
    let y0 = (cy - half).floor() as i32;
    let x1 = (cx + half).ceil() as i32;
    let y1 = (cy + half).ceil() as i32;

    let sample = |u: f32, v: f32| -> [f32; 4] {
        let sx = (u * (sw as f32 - 1.0)).clamp(0.0, sw as f32 - 1.0);
        let sy = (v * (sh as f32 - 1.0)).clamp(0.0, sh as f32 - 1.0);
        let ix0 = sx.floor() as usize;
        let iy0 = sy.floor() as usize;
        let ix1 = (ix0 + 1).min(sw - 1);
        let iy1 = (iy0 + 1).min(sh - 1);
        let tx = sx - ix0 as f32;
        let ty = sy - iy0 as f32;
        let px = |x: usize, y: usize| -> [f32; 4] {
            let i = (y * sw + x) * 4;
            [
                src[i] as f32,
                src[i + 1] as f32,
                src[i + 2] as f32,
                src[i + 3] as f32,
            ]
        };
        let p00 = px(ix0, iy0);
        let p10 = px(ix1, iy0);
        let p01 = px(ix0, iy1);
        let p11 = px(ix1, iy1);
        let mut out = [0.0f32; 4];
        for c in 0..4 {
            let top = p00[c] + (p10[c] - p00[c]) * tx;
            let bot = p01[c] + (p11[c] - p01[c]) * tx;
            out[c] = mix1(top, bot, ty);
        }
        out
    };

    for dy in y0..=y1 {
        if dy < 0 || dy >= bh as i32 {
            continue;
        }
        let v = (dy as f32 + 0.5 - (cy - half)) / dst_size;
        if !(0.0..=1.0).contains(&v) {
            continue;
        }
        for dx in x0..=x1 {
            if dx < 0 || dx >= bw as i32 {
                continue;
            }
            let u = (dx as f32 + 0.5 - (cx - half)) / dst_size;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let s = sample(u, v);
            let a = (s[3] / 255.0) * alpha_mul;
            if a <= 0.002 {
                continue;
            }
            let di = ((dy as u32 * bw + dx as u32) * 4) as usize;
            let inv_a = 1.0 - a;
            buf[di] = (s[0] * a + buf[di] as f32 * inv_a).min(255.0) as u8;
            buf[di + 1] = (s[1] * a + buf[di + 1] as f32 * inv_a).min(255.0) as u8;
            buf[di + 2] = (s[2] * a + buf[di + 2] as f32 * inv_a).min(255.0) as u8;
            buf[di + 3] = ((a * 255.0) + buf[di + 3] as f32 * inv_a).min(255.0) as u8;
        }
    }
}
