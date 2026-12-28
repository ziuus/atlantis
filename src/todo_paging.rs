//! Bounded Tasks viewport. Independent of file storage and render surfaces.
use std::ops::Range;

pub(crate) const TASK_ROWS: usize = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TaskPage {
    total: usize,
    index: usize,
}

impl TaskPage {
    pub(crate) fn new(total: usize, requested: usize) -> Self {
        let last = total.saturating_sub(1) / TASK_ROWS;
        Self {
            total,
            index: requested.min(last),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn index(self) -> usize {
        self.index
    }

    pub(crate) fn last(self) -> usize {
        self.total.saturating_sub(1) / TASK_ROWS
    }

    pub(crate) fn rows_in_card(self) -> usize {
        self.total.min(TASK_ROWS)
    }

    pub(crate) fn show_controls(self) -> bool {
        self.last() != 0
    }

    pub(crate) fn range(self) -> Range<usize> {
        let first = self.index * TASK_ROWS;
        first..first.saturating_add(TASK_ROWS).min(self.total)
    }

    pub(crate) fn step(self, forward: bool) -> usize {
        if forward {
            self.index.saturating_add(1).min(self.last())
        } else {
            self.index.saturating_sub(1)
        }
    }

    pub(crate) fn label(self) -> String {
        let visible = self.range();
        if visible.is_empty() {
            "0 tasks".into()
        } else {
            format!("{}–{} of {}", visible.start + 1, visible.end, self.total)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_task_is_reachable_exactly_once() {
        for count in 0..64 {
            let last = TaskPage::new(count, 0).last();
            let displayed: Vec<_> = (0..=last)
                .flat_map(|page| TaskPage::new(count, page).range())
                .collect();
            assert_eq!(displayed, (0..count).collect::<Vec<_>>(), "{count} tasks");
        }
    }

    #[test]
    fn boundaries_do_not_wrap_and_removing_rows_clamps_the_view() {
        assert_eq!(TaskPage::new(20, 0).step(false), 0);
        assert_eq!(TaskPage::new(20, 3).step(true), 3);
        assert_eq!(TaskPage::new(7, 3).index(), 1);
        assert_eq!(TaskPage::new(6, 3).range(), 0..6);
        assert!(!TaskPage::new(6, 3).show_controls());
        assert_eq!(
            TaskPage::new(usize::MAX, usize::MAX).range().end,
            usize::MAX
        );
    }

    #[test]
    fn final_partial_page_stays_on_the_same_card_geometry() {
        let first = TaskPage::new(14, 0);
        let final_page = TaskPage::new(14, 2);
        assert_eq!(first.rows_in_card(), final_page.rows_in_card());
        assert_eq!(final_page.range(), 12..14);
        assert_eq!(final_page.label(), "13–14 of 14");
        assert_eq!(TaskPage::new(0, 1).label(), "0 tasks");
        assert!(final_page.show_controls());
    }
}
