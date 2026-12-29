//! Caelestia/Material-inspired dynamic accent palette extraction from the active wallpaper.

/// Default fallback accent when the wallpaper is monochrome, pure black, or pure white.
pub const DEFAULT_ACCENT: [u8; 3] = [58, 163, 255];

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() <= 1e-5 {
        let mut v = (g - b) / d;
        if g < b {
            v += 6.0;
        }
        v
    } else if (max - g).abs() <= 1e-5 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } / 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    if s <= 1e-5 {
        let v = (l.clamp(0.0, 1.0) * 255.0).round() as u8;
        return [v, v, v];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |t_raw: f32| -> f32 {
        let t = t_raw.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [
        to_u8(hue_to_rgb(h + 1.0 / 3.0)),
        to_u8(hue_to_rgb(h)),
        to_u8(hue_to_rgb(h - 1.0 / 3.0)),
    ]
}

/// Extract a harmonious, readable accent color from a wallpaper RGBA buffer.
/// Samples ~400 pixels across the frame (`< 0.05 ms`), groups vibrant mid-tone hues into
/// 24 circular bins, and normalizes saturation & lightness for crisp UI badges.
pub fn extract_wallpaper_accent(rgba: &[u8], width: u32, height: u32) -> [u8; 3] {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return DEFAULT_ACCENT;
    }
    const BINS: usize = 24;
    let mut weights = [0.0f64; BINS];
    let mut sin_sum = [0.0f64; BINS];
    let mut cos_sum = [0.0f64; BINS];
    let mut sat_sum = [0.0f64; BINS];

    let step_x = (width / 20).max(1) as usize;
    let step_y = (height / 20).max(1) as usize;
    let w = width as usize;

    for y in (0..height as usize).step_by(step_y) {
        for x in (0..w).step_by(step_x) {
            let idx = (y * w + x) * 4;
            let r = rgba[idx] as f32 / 255.0;
            let g = rgba[idx + 1] as f32 / 255.0;
            let b = rgba[idx + 2] as f32 / 255.0;
            let (h, s, l) = rgb_to_hsl(r, g, b);
            if s < 0.16 || !(0.14..=0.88).contains(&l) {
                continue;
            }
            // Prefer rich mid-tone hues over near-black/near-white highlights.
            let l_weight = 1.0 - ((l - 0.50).abs() / 0.42).clamp(0.0, 1.0);
            let wt = (s as f64).powf(1.4) * (0.25 + 0.75 * l_weight as f64);
            let bin = ((h * BINS as f32) as usize).min(BINS - 1);
            let angle = (h as f64) * std::f64::consts::TAU;
            weights[bin] += wt;
            sin_sum[bin] += angle.sin() * wt;
            cos_sum[bin] += angle.cos() * wt;
            sat_sum[bin] += s as f64 * wt;
        }
    }

    let (best_bin, &best_w) = weights
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap_or((0, &0.0));
    if best_w < 0.35 {
        return DEFAULT_ACCENT;
    }

    let mean_angle = sin_sum[best_bin].atan2(cos_sum[best_bin]);
    let mean_h = (mean_angle / std::f64::consts::TAU).rem_euclid(1.0) as f32;
    let mean_s = (sat_sum[best_bin] / best_w) as f32;
    let norm_s = mean_s.clamp(0.58, 0.80);
    let norm_l = 0.56f32;
    hsl_to_rgb(mean_h, norm_s, norm_l)
}

/// High-contrast icon/label ink guaranteed readable atop `accent`.
pub fn contrast_ink(accent: [u8; 3]) -> [u8; 4] {
    let luma = 0.2126 * accent[0] as f32 + 0.7152 * accent[1] as f32 + 0.0722 * accent[2] as f32;
    if luma > 165.0 {
        [14, 18, 26, 255]
    } else {
        [255, 255, 255, 255]
    }
}

/// Icon and primary label ink subtly sloped toward `accent` when `pure_bw` is false.
/// Keeps >12:1 legibility while harmonizing icons/text with the active wallpaper hue.
pub fn sloped_ink(is_light_bg: bool, pure_bw: bool, accent: [u8; 3]) -> [u8; 4] {
    if pure_bw || accent == [0, 0, 0] {
        return if is_light_bg {
            [0, 0, 0, 255]
        } else {
            [255, 255, 255, 255]
        };
    }
    let lerp = |a: u8, b: u8, t: f32| -> u8 {
        ((a as f32) * (1.0 - t) + (b as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    if is_light_bg {
        // Deep ink sloped ~20% toward a darkened accent (rich espresso on warm, navy on cool)
        [
            lerp(12, (accent[0] / 4).max(8), 0.35),
            lerp(12, (accent[1] / 4).max(8), 0.35),
            lerp(14, (accent[2] / 4).max(8), 0.35),
            255,
        ]
    } else {
        // Luminous white sloped ~16% toward accent (warm ivory on amber, ice on cyan)
        [
            lerp(255, accent[0], 0.16),
            lerp(255, accent[1], 0.16),
            lerp(255, accent[2], 0.16),
            255,
        ]
    }
}

/// Chromatic drop shadow sloped toward a deep darkened `accent` instead of flat black.
pub fn sloped_shadow(pure_bw: bool, accent: [u8; 3], alpha: u8) -> [u8; 4] {
    if pure_bw || accent == [0, 0, 0] {
        return [0, 0, 0, alpha];
    }
    [accent[0] / 6, accent[1] / 6, accent[2] / 6, alpha]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(rgb: [u8; 3]) -> Vec<u8> {
        [rgb[0], rgb[1], rgb[2], 255].repeat(40 * 40)
    }

    #[test]
    fn monochrome_falls_back_to_default_accent() {
        assert_eq!(
            extract_wallpaper_accent(&solid([0, 0, 0]), 40, 40),
            DEFAULT_ACCENT
        );
        assert_eq!(
            extract_wallpaper_accent(&solid([255, 255, 255]), 40, 40),
            DEFAULT_ACCENT
        );
        assert_eq!(
            extract_wallpaper_accent(&solid([128, 128, 128]), 40, 40),
            DEFAULT_ACCENT
        );
    }

    #[test]
    fn extracts_dominant_hue_family() {
        let teal = extract_wallpaper_accent(&solid([20, 120, 110]), 40, 40);
        assert!(teal[1] > teal[0] && teal[2] > teal[0], "teal={teal:?}");
        let warm = extract_wallpaper_accent(&solid([220, 110, 40]), 40, 40);
        assert!(warm[0] > warm[2], "warm={warm:?}");
    }

    #[test]
    fn contrast_ink_flips_on_bright_accent() {
        assert_eq!(contrast_ink([10, 80, 200]), [255, 255, 255, 255]);
        assert_eq!(contrast_ink([240, 230, 110]), [14, 18, 26, 255]);
    }

    #[test]
    fn sloped_ink_and_shadow_track_accent_when_enabled() {
        assert_eq!(
            sloped_ink(false, true, [240, 120, 30]),
            [255, 255, 255, 255]
        );
        let warm_white = sloped_ink(false, false, [240, 120, 30]);
        assert!(warm_white[0] > warm_white[2], "warm_white={warm_white:?}");
        let warm_shadow = sloped_shadow(false, [240, 120, 30], 110);
        assert!(warm_shadow[0] > warm_shadow[2] && warm_shadow[3] == 110);
    }
}
