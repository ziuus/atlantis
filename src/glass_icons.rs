//! High-Resolution Vector SVG Dock Icon Renderer (`resvg` + `Lanczos3` mipmaps).
//!
//! Three visually distinct, crisp icon styles:
//! - `DockIconStyle::Color` (default): clean, flat-refined full-color squircle vector icons
//!   rendered with restrained gradients and crisp white geometric marks (no neon glow).
//! - `DockIconStyle::Glass`: true monochrome Clear Liquid Glass — neutral translucent crystal
//!   squircles with directional specular rims and pure white (dark) / ink (light) SVG glyphs
//!   using real SVG `<mask>` cutouts so the wallpaper shows through holes and grooves.
//! - `DockIconStyle::App`: delegates to the system's original third-party XDG app icons
//!   decoded at high resolution (128x128).
//!
//! Each SVG is rasterized once via `resvg` at 192x192 and downsampled with `Lanczos3` into
//! crisp 64x64 and 96x96 mipmaps so idle (48px) and magnified (62px) icons stay razor sharp.

use image::imageops::FilterType;
use image::{Rgba, RgbaImage};
use resvg::{tiny_skia, usvg};

const MASTER_PX: u32 = 192;
const MIP_SM_PX: u32 = 64;
const MIP_LG_PX: u32 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockIconStyle {
    /// Clean full-color rounded squircle vector icons (default).
    Color,
    /// True monochrome Clear Liquid Glass squircle icons (zero color wash).
    Glass,
    /// Original system XDG third-party application icons.
    App,
}

impl DockIconStyle {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "glass" | "liquid" | "crystal" | "clear" | "monochrome" => Self::Glass,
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

/// Cached high-DPI premultiplied RGBA mipmaps for a single dock icon.
pub struct IconMip {
    sm: Vec<u8>, // 64x64 straight RGBA
    lg: Vec<u8>, // 96x96 straight RGBA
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

fn classify_icon(icon: &str, name: &str, cmd: &str) -> GlyphKind {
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
        GlyphKind::Terminal
    } else if has(&[
        "browser", "brave", "firefox", "chrome", "chromium", "zen", "safari", "edge", "arc", "web",
    ]) {
        GlyphKind::Browser
    } else if has(&[
        "editor", "code", "vscode", "vscodium", "nvim", "neovim", "vim", "zed", "helix", "cursor",
    ]) {
        GlyphKind::Editor
    } else if has(&[
        "folder", "files", "thunar", "nautilus", "dolphin", "nemo", "finder", "explorer",
    ]) {
        GlyphKind::Folder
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
        GlyphKind::Music
    } else if has(&["launcher", "apps", "grid", "menu", "spotlight"]) {
        GlyphKind::Launcher
    } else if has(&["setting", "config", "pref", "control", "gear", "tweak"]) {
        GlyphKind::Settings
    } else if has(&[
        "discord", "slack", "telegram", "signal", "chat", "mail", "thunder", "message",
    ]) {
        GlyphKind::Chat
    } else {
        GlyphKind::Generic
    }
}

/// Restrained, classic full-color gradient palette `(top, bottom, compass_needle_accent)`.
fn color_palette(kind: GlyphKind, seed: &str) -> (&'static str, &'static str, &'static str) {
    match kind {
        GlyphKind::Terminal => ("#2B303A", "#171A21", "#FFFFFF"),
        GlyphKind::Browser => ("#2592FF", "#1252D6", "#FF453A"),
        GlyphKind::Editor => ("#5248E8", "#352CA6", "#FFFFFF"),
        GlyphKind::Folder => ("#50AEFF", "#2274EA", "#FFFFFF"),
        GlyphKind::Music => ("#22D166", "#149E48", "#FFFFFF"),
        GlyphKind::Launcher => ("#7C5CFA", "#5B3AD6", "#FFFFFF"),
        GlyphKind::Settings => ("#7D8694", "#4E5663", "#FFFFFF"),
        GlyphKind::Chat => ("#3A86FF", "#225BE0", "#FFFFFF"),
        GlyphKind::Generic => {
            let mut hash: u32 = 2166136261;
            for b in seed.bytes() {
                hash ^= b as u32;
                hash = hash.wrapping_mul(16777619);
            }
            const PAL: [(&str, &str, &str); 5] = [
                ("#2592FF", "#1252D6", "#FFFFFF"),
                ("#F43F5E", "#BE123C", "#FFFFFF"),
                ("#10B981", "#047857", "#FFFFFF"),
                ("#7C5CFA", "#5B3AD6", "#FFFFFF"),
                ("#F59E0B", "#B45309", "#FFFFFF"),
            ];
            PAL[(hash as usize) % PAL.len()]
        }
    }
}

/// Build SVG glyph markup (with real black/white `<mask>` cutout support when `masked` is true).
fn build_glyph_svg(kind: GlyphKind, fg: &str, cutout: &str, acc: &str, mask_id: &str) -> String {
    match kind {
        GlyphKind::Terminal => format!(
            r#"<path d="M40 47 L58 64 L40 81" fill="none" stroke="{fg}" stroke-width="8.5" stroke-linecap="round" stroke-linejoin="round"/>
               <line x1="64" y1="81" x2="88" y2="81" stroke="{fg}" stroke-width="8.5" stroke-linecap="round"/>"#
        ),
        GlyphKind::Browser => format!(
            r#"<circle cx="64" cy="64" r="31.5" fill="none" stroke="{fg}" stroke-width="6.2"/>
               <polygon points="79,49 69,69 49,79 59,59" fill="{fg}"/>
               <polygon points="79,49 69,69 59,59" fill="{acc}"/>
               <circle cx="64" cy="64" r="3.4" fill="{cutout}"/>"#
        ),
        GlyphKind::Editor => format!(
            r#"<path d="M48 45 L31 64 L48 83" fill="none" stroke="{fg}" stroke-width="8" stroke-linecap="round" stroke-linejoin="round"/>
               <path d="M80 45 L97 64 L80 83" fill="none" stroke="{fg}" stroke-width="8" stroke-linecap="round" stroke-linejoin="round"/>
               <line x1="70" y1="40" x2="58" y2="88" stroke="{fg}" stroke-width="7.2" stroke-linecap="round"/>"#
        ),
        GlyphKind::Folder => format!(
            r#"<defs><mask id="{mask_id}">
                 <rect width="128" height="128" fill="white"/>
                 <line x1="31" y1="53.5" x2="97" y2="53.5" stroke="black" stroke-width="3.6"/>
               </mask></defs>
               <path mask="url(#{mask_id})" d="M31 46 C31 41.6 34.6 38 39 38 H53.5 C55.9 38 58.2 39.1 59.7 41 L62.8 45 H89 C93.4 45 97 48.6 97 53 V82 C97 86.4 93.4 90 89 90 H39 C34.6 90 31 86.4 31 82 Z" fill="{fg}"/>"#
        ),
        GlyphKind::Music => format!(
            r#"<path d="M51 80 V45 L88 37 V72" fill="none" stroke="{fg}" stroke-width="7.5" stroke-linecap="round" stroke-linejoin="round"/>
               <path d="M51 52 L88 44" stroke="{fg}" stroke-width="9" stroke-linecap="butt"/>
               <ellipse cx="43.5" cy="81" rx="10.5" ry="8" transform="rotate(-18 43.5 81)" fill="{fg}"/>
               <ellipse cx="80.5" cy="73" rx="10.5" ry="8" transform="rotate(-18 80.5 73)" fill="{fg}"/>"#
        ),
        GlyphKind::Launcher => format!(
            r#"<rect x="35" y="35" width="24" height="24" rx="7" fill="{fg}"/>
               <rect x="69" y="35" width="24" height="24" rx="7" fill="{fg}"/>
               <rect x="35" y="69" width="24" height="24" rx="7" fill="{fg}"/>
               <rect x="69" y="69" width="24" height="24" rx="7" fill="{fg}"/>"#
        ),
        GlyphKind::Settings => format!(
            r#"<defs><mask id="{mask_id}">
                 <rect width="128" height="128" fill="white"/>
                 <circle cx="64" cy="64" r="13.5" fill="black"/>
               </mask></defs>
               <path mask="url(#{mask_id})" d="M64 31 L69 31 L71 39.5 C73.7 40.3 76.2 41.4 78.5 42.9 L86.1 38.6 L91.8 44.3 L87.5 51.9 C89 54.2 90.1 56.7 90.9 59.4 L99.4 61.4 L99.4 66.6 L90.9 68.6 C90.1 71.3 89 73.8 87.5 76.1 L91.8 83.7 L86.1 89.4 L78.5 85.1 C76.2 86.6 73.7 87.7 71 88.5 L69 97 L59 97 L57 88.5 C54.3 87.7 51.8 86.6 49.5 85.1 L41.9 89.4 L36.2 83.7 L40.5 76.1 C39 73.8 37.9 71.3 37.1 68.6 L28.6 66.6 L28.6 61.4 L37.1 59.4 C37.9 56.7 39 54.2 40.5 51.9 L36.2 44.3 L41.9 38.6 L49.5 42.9 C51.8 41.4 54.3 40.3 57 39.5 L59 31 Z" fill="{fg}" stroke-linejoin="round"/>"#
        ),
        GlyphKind::Chat => format!(
            r#"<defs><mask id="{mask_id}">
                 <rect width="128" height="128" fill="white"/>
                 <circle cx="49" cy="60" r="4.6" fill="black"/>
                 <circle cx="64" cy="60" r="4.6" fill="black"/>
                 <circle cx="79" cy="60" r="4.6" fill="black"/>
               </mask></defs>
               <path mask="url(#{mask_id})" d="M37 38 H91 C95.4 38 99 41.6 99 46 V74 C99 78.4 95.4 82 91 82 H55 L38 95 V82 H37 C32.6 82 29 78.4 29 74 V46 C29 41.6 32.6 38 37 38 Z" fill="{fg}"/>"#
        ),
        GlyphKind::Generic => format!(
            r#"<defs><mask id="{mask_id}">
                 <rect width="128" height="128" fill="white"/>
                 <circle cx="64" cy="64" r="10.5" fill="black"/>
               </mask></defs>
               <rect mask="url(#{mask_id})" x="42" y="42" width="44" height="44" rx="11" transform="rotate(45 64 64)" fill="{fg}"/>"#
        ),
    }
}

fn build_svg_document(
    icon: &str,
    name: &str,
    cmd: &str,
    style: DockIconStyle,
    is_light: bool,
) -> String {
    let kind = classify_icon(icon, name, cmd);
    let mask_id = "m_cut";

    match style {
        DockIconStyle::Glass if is_light => {
            // Pure monochrome frosted clear glass (light wallpaper) — ZERO color.
            let glyph = build_glyph_svg(kind, "#141820", "#E8ECF2", "#141820", mask_id);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
                  <defs>
                    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
                      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.72"/>
                      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.40"/>
                    </linearGradient>
                    <linearGradient id="rim" x1="0" y1="0" x2="1" y2="1">
                      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.96"/>
                      <stop offset="48%" stop-color="#141820" stop-opacity="0.16"/>
                      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.68"/>
                    </linearGradient>
                  </defs>
                  <rect x="6" y="6" width="116" height="116" rx="28" fill="url(#bg)"/>
                  <rect x="6.9" y="6.9" width="114.2" height="114.2" rx="27.1" fill="none" stroke="url(#rim)" stroke-width="1.8"/>
                  <g opacity="0.90">{glyph}</g>
                </svg>"##
            )
        }
        DockIconStyle::Glass => {
            // Pure monochrome Clear Liquid Glass (dark wallpaper) — ZERO color.
            let glyph = build_glyph_svg(kind, "#FFFFFF", "#2A2E37", "#FFFFFF", mask_id);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
                  <defs>
                    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
                      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.20"/>
                      <stop offset="52%" stop-color="#FFFFFF" stop-opacity="0.07"/>
                      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.12"/>
                    </linearGradient>
                    <linearGradient id="rim" x1="0" y1="0" x2="1" y2="1">
                      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.62"/>
                      <stop offset="42%" stop-color="#FFFFFF" stop-opacity="0.12"/>
                      <stop offset="68%" stop-color="#FFFFFF" stop-opacity="0.10"/>
                      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.44"/>
                    </linearGradient>
                  </defs>
                  <rect x="6" y="6" width="116" height="116" rx="28" fill="url(#bg)"/>
                  <rect x="6.9" y="6.9" width="114.2" height="114.2" rx="27.1" fill="none" stroke="url(#rim)" stroke-width="1.8"/>
                  <g opacity="0.95">{glyph}</g>
                </svg>"##
            )
        }
        DockIconStyle::Color | DockIconStyle::App => {
            // Clean, restrained, Apple-style full-color squircle icon — zero neon glow.
            let (top, bot, needle_acc) = color_palette(kind, name);
            let glyph = build_glyph_svg(kind, "#FFFFFF", top, needle_acc, mask_id);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
                  <defs>
                    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
                      <stop offset="0%" stop-color="{top}"/>
                      <stop offset="100%" stop-color="{bot}"/>
                    </linearGradient>
                    <linearGradient id="rim" x1="0" y1="0" x2="0" y2="1">
                      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.32"/>
                      <stop offset="30%" stop-color="#FFFFFF" stop-opacity="0.06"/>
                      <stop offset="100%" stop-color="#000000" stop-opacity="0.20"/>
                    </linearGradient>
                  </defs>
                  <rect x="6" y="6" width="116" height="116" rx="28" fill="url(#bg)"/>
                  <rect x="6.85" y="6.85" width="114.3" height="114.3" rx="27.15" fill="none" stroke="url(#rim)" stroke-width="1.7"/>
                  {glyph}
                </svg>"##
            )
        }
    }
}

/// Rasterize an SVG document at `MASTER_PX` (192x192) via `resvg` and build Lanczos3 mipmaps.
pub fn render_dock_icon_mip(
    icon: &str,
    name: &str,
    cmd: &str,
    style: DockIconStyle,
    is_light: bool,
) -> IconMip {
    let svg = build_svg_document(icon, name, cmd, style, is_light);
    let tree = usvg::Tree::from_data(svg.as_bytes(), &usvg::Options::default())
        .expect("built-in dock icon SVG must be valid");
    let mut pixmap = tiny_skia::Pixmap::new(MASTER_PX, MASTER_PX).expect("alloc icon pixmap");
    let sz = tree.size();
    let scale = MASTER_PX as f32 / sz.width().max(sz.height()).max(1.0);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );

    // tiny-skia outputs premultiplied RGBA; convert to straight RGBA for Lanczos3 resize & blitting.
    let mut master = RgbaImage::new(MASTER_PX, MASTER_PX);
    for (i, p) in pixmap.pixels().iter().enumerate() {
        let c = p.demultiply();
        let x = (i as u32) % MASTER_PX;
        let y = (i as u32) / MASTER_PX;
        master.put_pixel(x, y, Rgba([c.red(), c.green(), c.blue(), c.alpha()]));
    }

    let sm =
        image::imageops::resize(&master, MIP_SM_PX, MIP_SM_PX, FilterType::Lanczos3).into_raw();
    let lg =
        image::imageops::resize(&master, MIP_LG_PX, MIP_LG_PX, FilterType::Lanczos3).into_raw();

    IconMip { sm, lg }
}

/// Mip-aware bilinear blitter preserving native SVG anti-aliasing and crisp edges.
pub fn blit_icon_mip(
    buf: &mut [u8],
    buf_dims: (u32, u32),
    mip: &IconMip,
    center: (f32, f32),
    dst_size: f32,
    alpha_mul: f32,
) {
    let (src, sw) = if dst_size <= 64.0 {
        (&mip.sm, MIP_SM_PX as usize)
    } else {
        (&mip.lg, MIP_LG_PX as usize)
    };
    let (bw, bh) = buf_dims;
    let (cx, cy) = center;
    if dst_size < 1.0 {
        return;
    }

    let half = dst_size * 0.5;
    let x0 = (cx - half).floor() as i32;
    let y0 = (cy - half).floor() as i32;
    let x1 = (cx + half).ceil() as i32;
    let y1 = (cy + half).ceil() as i32;

    let sample = |u: f32, v: f32| -> [f32; 4] {
        let sx = (u * sw as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
        let sy = (v * sw as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
        let ix0 = sx.floor() as usize;
        let iy0 = sy.floor() as usize;
        let ix1 = (ix0 + 1).min(sw - 1);
        let iy1 = (iy0 + 1).min(sw - 1);
        let tx = sx - ix0 as f32;
        let ty = sy - iy0 as f32;
        let px = |x: usize, y: usize| -> [f32; 4] {
            let i = (y * sw + x) * 4;
            let a = src[i + 3] as f32 / 255.0;
            // Sample in premultiplied space so transparent borders never leak dark/grey fringes.
            [
                src[i] as f32 * a,
                src[i + 1] as f32 * a,
                src[i + 2] as f32 * a,
                a * 255.0,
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
            out[c] = top + (bot - top) * ty;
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
            // `s[0..3]` is already premultiplied by source alpha; scale by `alpha_mul`.
            buf[di] = (s[0] * alpha_mul + buf[di] as f32 * inv_a).min(255.0) as u8;
            buf[di + 1] = (s[1] * alpha_mul + buf[di + 1] as f32 * inv_a).min(255.0) as u8;
            buf[di + 2] = (s[2] * alpha_mul + buf[di + 2] as f32 * inv_a).min(255.0) as u8;
            buf[di + 3] = ((a * 255.0) + buf[di + 3] as f32 * inv_a).min(255.0) as u8;
        }
    }
}
