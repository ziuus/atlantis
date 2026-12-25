//! Shared XDG desktop icon resolver, SVG (`resvg`) / PNG decoder, and rounded alpha blitter.
//! Used by both Launcher and Dock so every pinned app displays its real icon instead of
//! generic monochrome outlines.

use std::path::{Path, PathBuf};

fn icon_candidates(icon_name: &str) -> Vec<String> {
    let mut out = vec![icon_name.to_string()];
    let lower = icon_name.to_ascii_lowercase();
    let aliases: &[&str] = match lower.as_str() {
        "terminal" | "foot" => &[
            "foot",
            "utilities-terminal",
            "org.gnome.Terminal",
            "kitty",
            "alacritty",
        ],
        "browser" | "brave" => &[
            "brave-browser",
            "brave-desktop",
            "brave",
            "chromium",
            "google-chrome",
            "firefox",
            "web-browser",
        ],
        "editor" | "code" => &[
            "visual-studio-code",
            "vscode",
            "code",
            "vscodium",
            "text-editor",
        ],
        "folder" | "files" | "thunar" => &[
            "folder-blue",
            "folder",
            "org.kde.dolphin",
            "nautilus",
            "system-file-manager",
            "org.xfce.thunar",
            "thunar",
        ],
        "music" | "spotify" => &[
            "spotify-client",
            "spotify",
            "com.spotify.Client",
            "multimedia-audio-player",
            "audio-x-generic",
        ],
        "settings" => &["preferences-system", "system-settings"],
        _ => &[],
    };
    for alias in aliases {
        if !out.iter().any(|s| s == alias) {
            out.push((*alias).to_string());
        }
    }
    out
}

pub fn find_icon_path(icon_name: &str) -> Option<PathBuf> {
    if icon_name.is_empty() {
        return None;
    }
    let p = Path::new(icon_name);
    if p.is_absolute() && p.exists() {
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "png" || ext == "jpg" || ext == "jpeg" || ext == "svg" {
            return Some(p.to_path_buf());
        }
        return None;
    }

    let home = std::env::var("HOME").unwrap_or_default();
    let bases = [
        format!("{home}/.local/share/icons"),
        format!("{home}/.local/share/flatpak/exports/share/icons"),
        "/var/lib/flatpak/exports/share/icons".to_string(),
        "/usr/share/icons".to_string(),
    ];
    let themes = ["hicolor", "Papirus", "Papirus-Dark", "Adwaita", "breeze"];
    let sizes = ["128x128", "64x64", "256x256", "48x48", "32x32"];

    for cand_name in icon_candidates(icon_name) {
        // Prefer scalable SVGs for crisp high-DPI icon rendering, then high-res PNGs.
        for base in &bases {
            for theme in &themes {
                for dir in [
                    "scalable/apps",
                    "128x128/apps",
                    "64x64/apps",
                    "48x48/apps",
                    "apps/64",
                    "apps/48",
                    "scalable/places",
                    "128x128/places",
                    "64x64/places",
                ] {
                    let cand = PathBuf::from(format!("{base}/{theme}/{dir}/{cand_name}.svg"));
                    if cand.exists() {
                        return Some(cand);
                    }
                }
            }
        }
        for base in &bases {
            for theme in &themes {
                for sz in &sizes {
                    let cand = PathBuf::from(format!("{base}/{theme}/{sz}/apps/{cand_name}.png"));
                    if cand.exists() {
                        return Some(cand);
                    }
                }
            }
        }
        let pixmap = PathBuf::from(format!("/usr/share/pixmaps/{cand_name}.png"));
        if pixmap.exists() {
            return Some(pixmap);
        }
        let pixmap_svg = PathBuf::from(format!("/usr/share/pixmaps/{cand_name}.svg"));
        if pixmap_svg.exists() {
            return Some(pixmap_svg);
        }
        let pix_exact = PathBuf::from(format!("/usr/share/pixmaps/{cand_name}"));
        if pix_exact.exists()
            && pix_exact
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("png") || e.eq_ignore_ascii_case("svg"))
        {
            return Some(pix_exact);
        }
    }
    None
}

fn render_svg(path: &Path, target_sz: u32) -> Option<image::DynamicImage> {
    use resvg::{tiny_skia, usvg};
    let data = std::fs::read(path).ok()?;
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(target_sz, target_sz)?;
    let size = tree.size();
    let max_dim = size.width().max(size.height()).max(1.0);
    let scale = target_sz as f32 / max_dim;
    let tx = (target_sz as f32 - size.width() * scale) * 0.5;
    let ty = (target_sz as f32 - size.height() * scale) * 0.5;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty),
        &mut pixmap.as_mut(),
    );
    // tiny-skia is premultiplied; blitters expect straight RGBA.
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    image::RgbaImage::from_raw(target_sz, target_sz, rgba).map(image::DynamicImage::ImageRgba8)
}

pub fn decode_icon_rgba(icon_name: &str, target_sz: u32) -> Option<Vec<u8>> {
    find_icon_path(icon_name).and_then(|path| {
        let img = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        {
            render_svg(&path, target_sz)?
        } else {
            image::open(path).ok()?
        };
        if img.width() == target_sz && img.height() == target_sz {
            Some(img.to_rgba8().into_raw())
        } else {
            Some(
                img.resize_exact(target_sz, target_sz, image::imageops::FilterType::Lanczos3)
                    .to_rgba8()
                    .into_raw(),
            )
        }
    })
}

/// Decode the first matching icon among several candidate keys (e.g. icon name, window class, command basename).
pub fn decode_first_icon_rgba(candidates: &[&str], target_sz: u32) -> Option<Vec<u8>> {
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let base = trimmed
            .split_whitespace()
            .next()
            .unwrap_or(trimmed)
            .rsplit('/')
            .next()
            .unwrap_or(trimmed);
        if let Some(px) = decode_icon_rgba(trimmed, target_sz).or_else(|| {
            (base != trimmed)
                .then(|| decode_icon_rgba(base, target_sz))
                .flatten()
        }) {
            return Some(px);
        }
    }
    None
}

/// Bilinearly sampled rounded-square icon blitter with arbitrary draw size.
#[allow(clippy::too_many_arguments)]
pub fn blit_rgba_rounded_scaled(
    buf: &mut [u8],
    buf_size: (u32, u32),
    rgba: &[u8],
    src_size: (u32, u32),
    center: (f32, f32),
    dst_size: f32,
    radius: f32,
    alpha_mul: f32,
) {
    let (bw, bh) = buf_size;
    let (iw, ih) = src_size;
    let (cx, cy) = center;
    let half = dst_size * 0.5;
    let x0 = (cx - half).floor() as i32;
    let y0 = (cy - half).floor() as i32;
    let x1 = (cx + half).ceil() as i32;
    let y1 = (cy + half).ceil() as i32;

    let sample = |u: f32, v: f32| -> [f32; 4] {
        let fx = (u * iw as f32 - 0.5).clamp(0.0, (iw - 1) as f32);
        let fy = (v * ih as f32 - 0.5).clamp(0.0, (ih - 1) as f32);
        let ix0 = fx.floor() as u32;
        let iy0 = fy.floor() as u32;
        let ix1 = (ix0 + 1).min(iw - 1);
        let iy1 = (iy0 + 1).min(ih - 1);
        let tx = fx - ix0 as f32;
        let ty = fy - iy0 as f32;
        let px = |x: u32, y: u32| -> [f32; 4] {
            let i = ((y * iw + x) * 4) as usize;
            [
                rgba[i] as f32,
                rgba[i + 1] as f32,
                rgba[i + 2] as f32,
                rgba[i + 3] as f32,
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
        let ly_rel = dy as f32 + 0.5 - cy;
        let v = (ly_rel + half) / dst_size;
        if !(0.0..=1.0).contains(&v) {
            continue;
        }
        for dx in x0..=x1 {
            if dx < 0 || dx >= bw as i32 {
                continue;
            }
            let lx_rel = dx as f32 + 0.5 - cx;
            let u = (lx_rel + half) / dst_size;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let lx = lx_rel.abs() - (half - radius);
            let ly = ly_rel.abs() - (half - radius);
            let sdf = lx.max(0.0).hypot(ly.max(0.0)) + lx.max(ly).min(0.0) - radius;
            let mask = (0.5 - sdf).clamp(0.0, 1.0);
            if mask <= 0.001 {
                continue;
            }
            let s = sample(u, v);
            let a = (s[3] / 255.0) * mask * alpha_mul;
            if a <= 0.001 {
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
