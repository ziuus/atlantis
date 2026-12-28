//! UTF-8 safe editing and viewport calculations for the launcher text field.
#![allow(dead_code)]
pub(crate) const QUERY_LIMIT: usize = 96;

#[derive(Clone, Copy)]
pub(crate) enum Cursor {
    Start,
    End,
    Left,
    Right,
    WordLeft,
    WordRight,
}

#[derive(Clone, Default, Hash)]
pub(crate) struct QueryInput {
    text: String,
    caret: usize,
}

pub(crate) struct InputView {
    pub shown: String,
    pub caret_x: f32,
}

impl QueryInput {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn clear(&mut self) -> bool {
        let changed = !self.text.is_empty();
        self.text.clear();
        self.caret = 0;
        changed
    }

    pub(crate) fn insert(&mut self, input: &str) -> bool {
        let remaining = QUERY_LIMIT.saturating_sub(self.text.chars().count());
        let printable: String = input
            .chars()
            .filter(|c| !c.is_control())
            .take(remaining)
            .collect();
        if printable.is_empty() {
            return false;
        }
        self.text.insert_str(self.caret, &printable);
        self.caret += printable.len();
        true
    }

    pub(crate) fn move_cursor(&mut self, direction: Cursor) -> bool {
        let next = self.target(direction);
        if self.caret == next {
            return false;
        }
        self.caret = next;
        true
    }

    pub(crate) fn erase(&mut self, direction: Cursor) -> bool {
        let next = self.target(direction);
        if self.caret == next {
            return false;
        }
        let start = self.caret.min(next);
        self.text.replace_range(start..self.caret.max(next), "");
        self.caret = start;
        true
    }

    fn target(&self, direction: Cursor) -> usize {
        let before = &self.text[..self.caret];
        let after = &self.text[self.caret..];
        match direction {
            Cursor::Start => 0,
            Cursor::End => self.text.len(),
            Cursor::Left => before.char_indices().next_back().map_or(0, |(at, _)| at),
            Cursor::Right => after
                .chars()
                .next()
                .map_or(self.caret, |c| self.caret + c.len_utf8()),
            Cursor::WordLeft => before
                .trim_end_matches(char::is_whitespace)
                .trim_end_matches(|c: char| !c.is_whitespace())
                .len(),
            Cursor::WordRight => {
                let tail = after
                    .trim_start_matches(char::is_whitespace)
                    .trim_start_matches(|c: char| !c.is_whitespace());
                self.text.len() - tail.len()
            }
        }
    }

    // Use the same glyph measurement as the renderer, without accessing a
    // compositor. The viewport follows the caret instead of always cropping
    // the user's new text at the right edge.
    pub(crate) fn view(
        &self,
        width: f32,
        mut measure: impl FnMut(&str) -> f32,
    ) -> Option<InputView> {
        if !width.is_finite() || width <= 0.0 {
            return None;
        }
        let before = &self.text[..self.caret];
        if measure(&self.text) <= width {
            return Some(InputView {
                shown: self.text.clone(),
                caret_x: measure(before).min(width),
            });
        }

        let ellipsis = if measure("…") <= width * 0.5 {
            "…"
        } else {
            ""
        };
        let right_context = if self.caret < self.text.len() {
            (width * 0.24).min(32.0)
        } else {
            0.0
        };
        let before_limit = width - right_context;
        let mut prefix = if self.caret == 0 {
            String::new()
        } else {
            ellipsis.to_string()
        };
        for (index, _) in before.char_indices().rev() {
            let begin_marker = if index == 0 { "" } else { ellipsis };
            let choice = format!("{begin_marker}{}", &before[index..]);
            if measure(&choice) > before_limit {
                break;
            }
            prefix = choice;
        }
        let caret_x = measure(&prefix).min(width);
        let tail = &self.text[self.caret..];
        let mut shown = if !tail.is_empty() && measure(&format!("{prefix}{ellipsis}")) <= width {
            format!("{prefix}{ellipsis}")
        } else {
            prefix.clone()
        };
        for (offset, c) in tail.char_indices() {
            let end = offset + c.len_utf8();
            let end_marker = if end < tail.len() { ellipsis } else { "" };
            let choice = format!("{prefix}{}{end_marker}", &tail[..end]);
            if measure(&choice) > width {
                break;
            }
            shown = choice;
        }
        Some(InputView { shown, caret_x })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_in_the_middle_preserves_both_sides_and_delete_is_forward() {
        let mut input = QueryInput::default();
        assert!(input.insert("wrng"));
        assert!(input.move_cursor(Cursor::Start));
        assert!(!input.erase(Cursor::Left));
        assert!(input.move_cursor(Cursor::Right));
        assert!(input.move_cursor(Cursor::Right));
        assert!(input.insert("o"));
        assert_eq!(input.text(), "wrong");
        assert!(input.erase(Cursor::Right));
        assert_eq!(input.text(), "wrog");
        assert!(input.insert("n"));
        assert!(input.move_cursor(Cursor::End));
        assert!(!input.erase(Cursor::Right));
        assert_eq!(input.text(), "wrong");
    }

    #[test]
    fn unicode_commands_never_split_a_codepoint_and_word_navigation_is_consistent() {
        let mut input = QueryInput::default();
        input.insert("alpha beta αλ é界🙂");
        input.erase(Cursor::Left);
        assert_eq!(input.text(), "alpha beta αλ é界");
        assert!(input.move_cursor(Cursor::WordLeft));
        assert!(input.move_cursor(Cursor::WordLeft));
        assert!(input.erase(Cursor::WordRight));
        assert_eq!(input.text(), "alpha beta  é界");
        assert!(input.move_cursor(Cursor::End));
        assert!(input.erase(Cursor::WordLeft));
        assert_eq!(input.text(), "alpha beta  ");
    }

    #[test]
    fn input_is_bounded_and_clear_resets_the_cursor() {
        let mut input = QueryInput::default();
        assert!(input.insert(&format!("é\0🙂\n{}", "界".repeat(120))));
        assert_eq!(input.text().chars().count(), QUERY_LIMIT);
        assert!(input.text().starts_with("é🙂"));
        assert!(!input.insert("more"));
        assert!(input.clear());
        assert!(!input.clear());
        assert!(input.insert(">"));
        assert_eq!(input.text(), ">");
    }

    #[test]
    fn narrow_view_tracks_both_start_and_end_without_overflow() {
        let mut input = QueryInput::default();
        input.insert("this text contains multibyte é and a final word");
        let measure = |value: &str| value.chars().count() as f32 * 7.0;
        let end = input.view(98.0, measure).unwrap();
        assert!(end.shown.starts_with('…'));
        assert!(end.shown.ends_with("word"));
        assert_eq!(end.caret_x, measure(&end.shown));
        input.move_cursor(Cursor::Start);
        let start = input.view(98.0, measure).unwrap();
        assert!(start.shown.starts_with("this text"));
        assert!(start.shown.ends_with('…'));
        assert_eq!(start.caret_x, 0.0);
        input.move_cursor(Cursor::WordRight);
        let middle = input.view(98.0, measure).unwrap();
        assert!(middle.caret_x > 0.0 && middle.caret_x < 98.0);
        for view in [end, start, middle] {
            assert!(measure(&view.shown) <= 98.0);
        }
        assert!(input.view(0.0, measure).is_none());
    }
}
