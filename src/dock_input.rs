//! Client-side Dock slot geometry and pointer capture shared by rendering
//! and activation. The physical Wayland input region is handled separately.
#![allow(dead_code)]
pub const PRIMARY: u32 = 272;
pub const SECONDARY: u32 = 273;

#[derive(Clone, Copy)]
pub struct Slots {
    left: f32,
    pub step: f32,
    top: f32,
    height: f32,
    count: usize,
}

impl Slots {
    pub fn new(center: f32, width: f32, top: f32, height: f32, count: usize) -> Option<Self> {
        let padded_width = width - 32.0;
        if count == 0
            || !padded_width.is_finite()
            || padded_width <= 0.0
            || !center.is_finite()
            || !top.is_finite()
            || !height.is_finite()
            || height <= 0.0
        {
            return None;
        }
        Some(Self {
            left: center - width * 0.5 + 16.0,
            step: padded_width / count as f32,
            top,
            height,
            count,
        })
    }

    pub fn x(self, index: usize) -> f32 {
        self.left + (index as f32 + 0.5) * self.step
    }

    pub fn hit(self, x: f32, y: f32) -> Option<usize> {
        if !x.is_finite()
            || !y.is_finite()
            || x < self.left
            || y < self.top - 8.0
            || y >= self.top + self.height
        {
            return None;
        }
        let index = ((x - self.left) / self.step).floor() as usize;
        (index < self.count).then_some(index)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Launch(usize),
    CycleMode,
}

#[derive(Default)]
pub struct Gesture(Option<Action>);

impl Gesture {
    pub fn press(&mut self, button: u32, inside: bool, item: Option<usize>) {
        if inside && self.0.is_none() {
            self.0 = match button {
                PRIMARY => item.map(Action::Launch),
                SECONDARY => Some(Action::CycleMode),
                _ => None,
            };
        }
    }

    pub fn release(&mut self, button: u32, inside: bool, item: Option<usize>) -> Option<Action> {
        let original = self.0?;
        match original {
            Action::Launch(_) if button != PRIMARY => return None,
            Action::CycleMode if button != SECONDARY => return None,
            _ => {}
        }
        self.0 = None;
        match original {
            Action::Launch(index) if inside && item == Some(index) => Some(original),
            Action::CycleMode if inside => Some(original),
            _ => None,
        }
    }

    pub fn pressed_item(&self) -> Option<usize> {
        match self.0 {
            Some(Action::Launch(index)) => Some(index),
            _ => None,
        }
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawn_tile_centers_hit_their_own_slots_during_the_spring() {
        for width in [96.0, 220.0, 340.0, 520.0] {
            let dock = Slots::new(320.0, width, 62.0, 22.0, 5).unwrap();
            for index in 0..5 {
                assert_eq!(dock.hit(dock.x(index), 72.0), Some(index));
            }
            assert_eq!(dock.hit(320.0, 53.0), None);
            assert_eq!(dock.hit(320.0, 84.0), None);
            assert_eq!(dock.hit(320.0 - width / 2.0 + 12.0, 73.0), None);
        }
        assert!(Slots::new(320.0, 10.0, 100.0, 30.0, 5).is_none());
        assert!(Slots::new(320.0, 220.0, 100.0, 30.0, 0).is_none());
    }

    #[test]
    fn right_button_cycles_once_only_after_the_matching_release() {
        let mut g = Gesture::default();
        assert_eq!(g.release(SECONDARY, true, None), None);
        g.press(SECONDARY, true, Some(0));
        assert_eq!(g.pressed_item(), None);
        assert_eq!(g.release(PRIMARY, true, Some(0)), None);
        assert_eq!(g.release(SECONDARY, true, Some(0)), Some(Action::CycleMode));
        assert_eq!(g.release(SECONDARY, true, Some(0)), None);
        g.press(SECONDARY, true, None);
        assert_eq!(g.release(SECONDARY, false, None), None);
    }

    #[test]
    fn drag_out_leave_other_slot_middle_and_compact_click_never_open_an_app() {
        let mut g = Gesture::default();
        g.press(PRIMARY, true, Some(1));
        assert_eq!(g.pressed_item(), Some(1));
        assert_eq!(g.release(PRIMARY, true, Some(2)), None);
        assert_eq!(g.pressed_item(), None);
        g.press(PRIMARY, true, Some(1));
        g.cancel();
        assert_eq!(g.release(PRIMARY, true, Some(1)), None);
        g.press(274, true, Some(1));
        assert_eq!(g.release(274, true, Some(1)), None);
        g.press(PRIMARY, true, None);
        assert_eq!(g.release(PRIMARY, true, Some(1)), None);
        g.press(PRIMARY, false, Some(1));
        assert_eq!(g.release(PRIMARY, true, Some(1)), None);
        g.press(PRIMARY, true, Some(1));
        assert_eq!(g.release(PRIMARY, true, Some(1)), Some(Action::Launch(1)));
        assert_eq!(g.release(PRIMARY, true, Some(1)), None);
    }
}
