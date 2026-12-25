//! Vertical macOS 26 Control Center panel embedded inside the Right Corner hub (`todo.rs`).
//! Keeps Control Center & quick settings anchored on the right edge of the screen,
//! leaving the Center Dynamic Island focused on Overview, Notifications, and Media.

use glass_core::font::{FontWeight, QuicksandFont, UIFont};
use std::process::Command;
use std::time::{Duration, Instant};

/// Action returned to `TodoWidget` / `ShellApp` when a shell-level toggle changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    None,
    CycleStyle,
    CycleTheme,
    TogglePowerSave,
    ToggleDnd,
}

pub struct RightControlState {
    pub wifi_on: bool,
    pub bt_on: bool,
    pub vol_pct: u32,
    pub vol_muted: bool,
    pub bright_pct: u32,
    pub dragging: Option<u8>, // Some(0) = sound, Some(1) = display
    pub last_poll: Instant,
    pub dnd_on: bool,
}

impl Default for RightControlState {
    fn default() -> Self {
        Self::new()
    }
}

impl RightControlState {
    pub fn new() -> Self {
        Self {
            wifi_on: true,
            bt_on: false,
            vol_pct: 30,
            vol_muted: false,
            bright_pct: 50,
            dragging: None,
            last_poll: Instant::now() - Duration::from_secs(60),
            dnd_on: false,
        }
    }

    /// Lightweight system poll invoked only while the Controls tab is visible (max every 2s).
    pub fn poll(&mut self) -> bool {
        if self.dragging.is_some() || self.last_poll.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.last_poll = Instant::now();
        let prev = (
            self.wifi_on,
            self.bt_on,
            self.vol_pct,
            self.vol_muted,
            self.bright_pct,
        );
        let (vol, muted) = crate::island::query_wpctl_volume();
        self.vol_pct = vol;
        self.vol_muted = muted;
        self.bright_pct = crate::island::query_brightness();
        if let Ok(out) = Command::new("nmcli").args(["radio", "wifi"]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            self.wifi_on = s.trim().eq_ignore_ascii_case("enabled");
        }
        if let Ok(out) = Command::new("bluetoothctl").args(["show"]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            self.bt_on = s.contains("Powered: yes");
        }
        prev != (
            self.wifi_on,
            self.bt_on,
            self.vol_pct,
            self.vol_muted,
            self.bright_pct,
        )
    }

    pub fn hash_into<H: std::hash::Hasher>(&self, h: &mut H) {
        use std::hash::Hash;
        self.wifi_on.hash(h);
        self.bt_on.hash(h);
        self.vol_pct.hash(h);
        self.vol_muted.hash(h);
        self.bright_pct.hash(h);
        self.dnd_on.hash(h);
    }

    pub fn handle_press(&mut self, lx: f32, ly: f32, card_top: f32) -> (bool, ControlAction) {
        let x0 = 18.0f32;
        let full_w = 324.0f32;
        let y_rel = ly - card_top;

        // Row 1: Wi-Fi & Bluetooth capsules (cy = 104, h = 62 -> y = 73..135)
        if (y_rel - 104.0).abs() <= 31.0 {
            if (x0..=x0 + 156.0).contains(&lx) {
                let target = if self.wifi_on { "off" } else { "on" };
                let _ = Command::new("nmcli")
                    .args(["radio", "wifi", target])
                    .spawn();
                self.wifi_on = !self.wifi_on;
                return (true, ControlAction::None);
            }
            if (x0 + 168.0..=x0 + full_w).contains(&lx) {
                let target = if self.bt_on { "off" } else { "on" };
                let _ = Command::new("bluetoothctl").args(["power", target]).spawn();
                self.bt_on = !self.bt_on;
                return (true, ControlAction::None);
            }
        }

        // Row 2: Mute circle, DND pill, Eco pill, Style pill (cy = 176, h = 50 -> y = 151..201)
        if (y_rel - 176.0).abs() <= 25.0 && (x0..=x0 + full_w).contains(&lx) {
            let slot_w = (full_w - 30.0) / 4.0;
            let idx = ((lx - x0) / (slot_w + 10.0)).floor() as i32;
            match idx.clamp(0, 3) {
                0 => {
                    let _ = Command::new("wpctl")
                        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                        .spawn();
                    self.vol_muted = !self.vol_muted;
                    return (true, ControlAction::None);
                }
                1 => {
                    self.dnd_on = !self.dnd_on;
                    return (true, ControlAction::ToggleDnd);
                }
                2 => return (true, ControlAction::TogglePowerSave),
                _ => return (true, ControlAction::CycleStyle),
            }
        }

        // Row 3: Sound chunky capsule slider (cy = 244, h = 44)
        if (x0..=x0 + full_w).contains(&lx) && (y_rel - 244.0).abs() <= 24.0 {
            self.dragging = Some(0);
            self.apply_slider(0, lx);
            return (true, ControlAction::None);
        }

        // Row 4: Display chunky capsule slider (cy = 300, h = 44)
        if (x0..=x0 + full_w).contains(&lx) && (y_rel - 300.0).abs() <= 24.0 {
            self.dragging = Some(1);
            self.apply_slider(1, lx);
            return (true, ControlAction::None);
        }

        // Row 5: Theme selector pill (cy = 356, h = 36)
        if (x0..=x0 + full_w).contains(&lx) && (y_rel - 356.0).abs() <= 20.0 {
            return (true, ControlAction::CycleTheme);
        }

        (false, ControlAction::None)
    }

    pub fn handle_drag(&mut self, lx: f32) -> bool {
        if let Some(which) = self.dragging {
            self.apply_slider(which, lx);
            true
        } else {
            false
        }
    }

    pub fn release_drag(&mut self) {
        self.dragging = None;
    }

    fn apply_slider(&mut self, which: u8, lx: f32) {
        let ratio = ((lx - 62.0) / 232.0).clamp(0.0, 1.0);
        if which == 0 {
            let pct = (ratio * 100.0).round() as u32;
            if pct != self.vol_pct {
                let arg = format!("{pct}%");
                let _ = Command::new("wpctl")
                    .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg])
                    .spawn();
                self.vol_pct = pct;
            }
        } else {
            let pct = (ratio * 100.0).round().max(5.0) as u32;
            if pct != self.bright_pct {
                let arg = format!("{pct}%");
                let _ = Command::new("brightnessctl").args(["set", &arg]).spawn();
                self.bright_pct = pct;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        buf: &mut [u8],
        font: &QuicksandFont,
        content_w: u32,
        content_h: u32,
        offset_x: f32,
        is_light: bool,
        accent: [u8; 3],
        style_mode: f32,
        theme_mode: u32,
        power_save: bool,
    ) {
        let x0 = 18.0 + offset_x;
        let full_w = 324.0f32;
        let col_ink = if is_light {
            [14, 18, 26, 255]
        } else {
            [248, 250, 255, 255]
        };
        let col_sub = if is_light {
            [40, 48, 64, 200]
        } else {
            [218, 226, 240, 195]
        };
        let col_shadow = [0, 0, 0, 0];
        let tile_bg = if is_light {
            [0, 0, 0, 14]
        } else {
            [255, 255, 255, 20]
        };
        let accent_rgba = [accent[0], accent[1], accent[2], 255];
        let accent_ink = crate::theme::contrast_ink(accent);

        // ── Row 1: Wi-Fi & Bluetooth Capsules (cy = 104, h = 62) ──
        let row1_tiles = [
            (
                x0,
                156.0f32,
                "Wi-Fi",
                if self.wifi_on { "On" } else { "Off" },
                self.wifi_on,
                glass_core::font::icons::ICON_WIFI,
            ),
            (
                x0 + 168.0,
                156.0f32,
                "Bluetooth",
                if self.bt_on { "On" } else { "Off" },
                self.bt_on,
                glass_core::font::icons::ICON_BLUETOOTH,
            ),
        ];
        for (tx, tw, title, sub, is_on, icon) in row1_tiles {
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                tx + tw * 0.5,
                104.0,
                tw * 0.5,
                31.0,
                22.0,
                tile_bg,
            );
            let badge_cx = tx + 28.0;
            let badge_bg = if is_on {
                accent_rgba
            } else if is_light {
                [0, 0, 0, 26]
            } else {
                [255, 255, 255, 32]
            };
            UIFont::draw_rounded_rect_fill(
                buf, content_w, content_h, badge_cx, 104.0, 18.0, 18.0, 18.0, badge_bg,
            );
            glass_core::font::icons::draw_vector_icon(
                buf,
                content_w,
                content_h,
                badge_cx,
                104.0,
                15.5,
                1.7,
                if is_on { accent_ink } else { col_ink },
                icon,
            );
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                title,
                tx + 54.0,
                96.0,
                13.5,
                col_ink,
                col_shadow,
                FontWeight::SemiBold,
            );
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                sub,
                tx + 54.0,
                113.0,
                11.8,
                col_sub,
                col_shadow,
                FontWeight::Medium,
            );
        }

        // ── Row 2: Mute, DND, Eco, Style (cy = 176, h = 50) ──
        let style_lbl = if style_mode >= 1.5 {
            "Liquid"
        } else if style_mode >= 0.5 {
            "Frost"
        } else {
            "Solid"
        };
        let slot_w = (full_w - 30.0) / 4.0;
        let quick = [
            (
                if self.vol_muted { "Muted" } else { "Mute" },
                self.vol_muted,
                true,
                if self.vol_muted {
                    glass_core::font::icons::ICON_VOLUME_OFF
                } else {
                    glass_core::font::icons::ICON_VOLUME
                },
            ),
            (
                "DND",
                self.dnd_on,
                false,
                glass_core::font::icons::ICON_MOON,
            ),
            (
                if power_save { "Eco" } else { "Full" },
                power_save,
                false,
                glass_core::font::icons::ICON_CPU,
            ),
            (
                style_lbl,
                style_mode >= 1.5,
                false,
                glass_core::font::icons::ICON_SUN,
            ),
        ];
        for (i, (lbl, active, alert, icon)) in quick.iter().enumerate() {
            let cx = x0 + slot_w * 0.5 + i as f32 * (slot_w + 10.0);
            let bg = if *alert {
                [255, 69, 58, 235]
            } else if *active {
                [accent[0], accent[1], accent[2], 220]
            } else {
                tile_bg
            };
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                cx,
                176.0,
                slot_w * 0.5,
                25.0,
                18.0,
                bg,
            );
            let fg = if *alert {
                [255, 255, 255, 255]
            } else if *active {
                accent_ink
            } else {
                col_ink
            };
            glass_core::font::icons::draw_vector_icon(
                buf, content_w, content_h, cx, 167.0, 14.5, 1.6, fg, icon,
            );
            font.draw_text_centered(
                buf,
                content_w,
                content_h,
                lbl,
                cx,
                187.0,
                11.0,
                fg,
                col_shadow,
                FontWeight::SemiBold,
            );
        }

        // ── Rows 3 & 4: Sleek macOS 26 Glass Rail Sliders (no heavy white slab overlay) ──
        let sliders = [
            (
                244.0f32,
                "Sound",
                self.vol_pct as f32 / 100.0,
                format!("{}%", self.vol_pct),
                true,
            ),
            (
                300.0f32,
                "Display",
                self.bright_pct as f32 / 100.0,
                format!("{}%", self.bright_pct),
                false,
            ),
        ];
        for (sy, label, ratio, pct_s, is_vol) in sliders {
            // Subtle label above the rail inside the capsule (matches uploaded_media_0)
            let label_y = sy - 11.0;
            let rail_y = sy + 9.0;
            let rail_left = x0 + 44.0;
            let rail_right = x0 + full_w - 48.0;
            let rail_w = (rail_right - rail_left).max(80.0);
            let rail_cx = (rail_left + rail_right) * 0.5;

            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                label,
                x0 + 18.0,
                label_y,
                11.8,
                col_sub,
                col_shadow,
                FontWeight::SemiBold,
            );
            let pct_w = font.measure_text(&pct_s, 11.5, FontWeight::SemiBold);
            font.draw_text_centered_y(
                buf,
                content_w,
                content_h,
                &pct_s,
                x0 + full_w - pct_w - 16.0,
                label_y,
                11.5,
                col_sub,
                col_shadow,
                FontWeight::SemiBold,
            );

            if is_vol {
                crate::island::IslandWidget::draw_speaker_icon(
                    buf,
                    content_w,
                    content_h,
                    x0 + 22.0,
                    rail_y,
                    col_ink,
                    !self.vol_muted && self.vol_pct > 0,
                );
            } else {
                crate::island::IslandWidget::draw_brightness_icon(
                    buf,
                    content_w,
                    content_h,
                    x0 + 22.0,
                    rail_y,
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
                content_w,
                content_h,
                rail_cx,
                rail_y,
                rail_w * 0.5,
                2.2,
                2.2,
                track_col,
            );
            let clamped = ratio.clamp(0.0, 1.0);
            let fill_w = (rail_w * clamped).max(4.4);
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                rail_left + fill_w * 0.5,
                rail_y,
                fill_w * 0.5,
                2.2,
                2.2,
                fill_col,
            );
            // Tiny crisp glowing thumb
            UIFont::draw_rounded_rect_fill(
                buf,
                content_w,
                content_h,
                rail_left + rail_w * clamped,
                rail_y,
                5.5,
                5.5,
                5.5,
                fill_col,
            );
            // Subtle right-end icon mirror matching macOS 26 Sound/Display capsules
            if is_vol {
                crate::island::IslandWidget::draw_speaker_icon(
                    buf,
                    content_w,
                    content_h,
                    x0 + full_w - 22.0,
                    rail_y,
                    col_sub,
                    true,
                );
            } else {
                crate::island::IslandWidget::draw_brightness_icon(
                    buf,
                    content_w,
                    content_h,
                    x0 + full_w - 22.0,
                    rail_y,
                    col_sub,
                );
            }
        }

        // ── Row 5: Appearance Mode Pill (Auto / Dark / Light) ──
        let mode_lbl = match theme_mode {
            1 => "Appearance: Dark",
            2 => "Appearance: Light",
            _ => "Appearance: Auto",
        };
        UIFont::draw_rounded_rect_fill(
            buf,
            content_w,
            content_h,
            x0 + full_w * 0.5,
            356.0,
            full_w * 0.5,
            18.0,
            14.0,
            tile_bg,
        );
        font.draw_text_centered(
            buf,
            content_w,
            content_h,
            mode_lbl,
            x0 + full_w * 0.5,
            356.0,
            12.2,
            col_ink,
            col_shadow,
            FontWeight::SemiBold,
        );
    }
}
