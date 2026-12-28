//! Logical geometry shared by the launcher renderer and input hit tests.
#![allow(dead_code)]

pub const LAUNCHER_W: u32 = 860;
pub const LAUNCHER_H: u32 = 444;
const ROW_H: f32 = 60.0;
const LIST_Y: f32 = 96.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceFit {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub top: i32,
}

pub fn fit_surface(screen_w: u32, screen_h: u32) -> SurfaceFit {
    let w = screen_w.max(1);
    let h = screen_h.max(1);
    let width = w.saturating_sub(24).clamp(1, LAUNCHER_W);
    let height = h.saturating_sub(24).clamp(1, LAUNCHER_H);
    let vertical_space = h - height;
    SurfaceFit {
        width,
        height,
        x: ((w - width) / 2) as i32,
        top: (vertical_space / 3).max(vertical_space.min(12)) as i32,
    }
}

pub fn logical_mode(size: (i32, i32), scale: i32, quarter_turn: bool) -> (u32, u32) {
    let scale = scale.max(1);
    let (w, h) = if quarter_turn { (size.1, size.0) } else { size };
    ((w / scale).max(1) as u32, (h / scale).max(1) as u32)
}

/// If placement is not confirmed, size to the smallest known available bounds
/// so the compositor can choose any of the current outputs.
pub fn fit_known_outputs(outputs: impl Iterator<Item = (u32, u32)>) -> Option<(u32, u32)> {
    outputs.reduce(|(w1, h1), (w2, h2)| (w1.min(w2), h1.min(h2)))
}

pub struct LauncherLayout {
    pub search_x: f32,
    pub search_y: f32,
    pub search_w: f32,
    pub search_h: f32,
    pub panel_x: f32,
    pub panel_y: f32,
    pub panel_w: f32,
    pub panel_h: f32,
    pub list_x: f32,
    pub list_w: f32,
    pub detail_x: f32,
    pub detail_y: f32,
    pub detail_w: f32,
    pub detail_h: f32,
    pub show_details: bool,
    pub show_toolbar: bool,
    pub show_row_action: bool,
    pub row_count: usize,
    pub footer_y: f32,
}

impl LauncherLayout {
    pub fn new(width: u32, height: u32, wants_details: bool) -> Self {
        let width = width as f32;
        let height = height as f32;
        let padding = 10.0_f32.min(width * 0.04);
        let available = (width - 2.0 * padding).max(1.0);
        let show_details = wants_details && width >= 760.0 && height >= 434.0;
        let search_w = if show_details {
            available
        } else {
            available.min(600.0)
        };
        let panel_x = (width - search_w) * 0.5;
        let panel_y = 80.0;
        let panel_w = if show_details {
            ((available - 12.0) * (480.0 / 828.0)).round()
        } else {
            search_w
        };
        let panel_h = (height - panel_y - 10.0).max(1.0);
        let footer_y = (height - 30.0).max(panel_y + 10.0);
        let rows = ((footer_y - 14.0 - LIST_Y) / ROW_H).floor();
        let row_count = rows.clamp(1.0, 5.0) as usize;
        Self {
            search_x: panel_x,
            search_y: 8.0,
            search_w,
            search_h: 60.0,
            panel_x,
            panel_y,
            panel_w,
            panel_h,
            list_x: panel_x + 14.0,
            list_w: (panel_w - 28.0).max(1.0),
            detail_x: panel_x + panel_w + 12.0,
            detail_y: panel_y,
            detail_w: if show_details {
                available - panel_w - 12.0
            } else {
                0.0
            },
            detail_h: panel_h,
            show_details,
            show_toolbar: width >= 760.0 && height >= 434.0,
            show_row_action: !show_details && panel_w >= 355.0,
            row_count,
            footer_y,
        }
    }

    pub fn row_height(&self) -> f32 {
        ROW_H
    }

    pub fn row_center(&self, slot: usize) -> f32 {
        LIST_Y + ROW_H * (0.5 + slot as f32)
    }

    pub fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !x.is_finite()
            || !y.is_finite()
            || x < self.list_x
            || x >= self.list_x + self.list_w
            || y < LIST_Y
        {
            return None;
        }
        let slot = ((y - LIST_Y) / ROW_H).floor() as usize;
        (slot < self.row_count).then_some(slot)
    }

    pub fn input_rects(&self) -> [(f32, f32, f32, f32); 3] {
        [
            (self.search_x, self.search_y, self.search_w, self.search_h),
            (self.panel_x, self.panel_y, self.panel_w, self.panel_h),
            (self.detail_x, self.detail_y, self.detail_w, self.detail_h),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_desktop_two_card_balance() {
        let fit = fit_surface(1920, 1080);
        assert_eq!(
            (fit.width, fit.height, fit.x, fit.top),
            (860, 444, 530, 212)
        );
        let l = LauncherLayout::new(fit.width, fit.height, true);
        assert_eq!((l.search_w, l.panel_w, l.detail_w), (840.0, 480.0, 348.0));
        assert_eq!(l.row_count, 5);
        assert!(l.show_details);
        let condensed = LauncherLayout::new(fit.width, fit.height, false);
        assert_eq!(condensed.search_w, 600.0);
        assert!(!condensed.show_details);
    }

    #[test]
    fn compact_fit_and_actions_stay_inside_each_supported_viewport() {
        for (w, h) in [
            (1280, 720),
            (800, 480),
            (768, 480),
            (640, 360),
            (480, 270),
            (360, 240),
        ] {
            let f = fit_surface(w, h);
            let l = LauncherLayout::new(f.width, f.height, true);
            assert!(f.x >= 0 && f.top >= 0);
            assert!((f.x as u32) + f.width <= w && (f.top as u32) + f.height <= h);
            for (x, y, rw, rh) in l.input_rects().into_iter().filter(|r| r.2 > 0.0) {
                assert!(x >= 0.0 && y >= 0.0);
                assert!(x + rw <= f.width as f32 && y + rh <= f.height as f32);
            }
            assert!(l.row_center(l.row_count - 1) + l.row_height() / 2.0 < l.footer_y);
            for n in 0..l.row_count {
                assert_eq!(l.row_at(l.list_x + 10.0, l.row_center(n)), Some(n));
            }
            assert_eq!(l.row_at(l.list_x + 10.0, l.footer_y), None);
            assert_eq!(l.row_at(l.list_x + l.list_w, l.row_center(0)), None);
            if w <= 768 || h < 434 {
                assert!(!l.show_details);
            }
        }
    }

    #[test]
    fn scaled_rotated_and_mixed_outputs_have_order_independent_fallback() {
        assert_eq!(logical_mode((1920, 1080), 2, false), (960, 540));
        assert_eq!(logical_mode((1920, 1080), 2, true), (540, 960));
        let sizes = [(2560, 1440), (800, 480), (700, 1000)];
        assert_eq!(fit_known_outputs(sizes.into_iter()), Some((700, 480)));
        assert_eq!(fit_known_outputs(sizes.into_iter().rev()), Some((700, 480)));
        assert_eq!(fit_known_outputs(std::iter::empty()), None);
    }
}
