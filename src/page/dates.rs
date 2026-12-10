//! Dates in the text (`@tomorrow`, ADR 0014 step 5a).
//!
//! A date is an inline object (see `inline_objects`): one
//! [`INLINE_OBJECT_CHARACTER`](crate::INLINE_OBJECT_CHARACTER) with a
//! `TextStyle::Date` mark holding a [`TextDate`]. The app picks it in
//! the `@` menu, draws its label (`Tomorrow at 5:00 PM`), and opens a panel
//! to change or remove it.

use std::ops::Range;

use super::Page;
use crate::block::BlockKind;
use crate::block::TextStyle;
use crate::caret::Caret;
use crate::dates::TextDate;

impl Page {
    /// Puts `date` at the cursor, and returns the cursor right after it.
    /// Returns `None`, and changes nothing, in a block whose text can't
    /// have styles (the title, code).
    pub fn insert_date(&mut self, caret: Caret, date: impl Into<TextDate>) -> Option<Caret> {
        let date = date.into();
        debug_assert!(date.is_valid());
        self.insert_inline_object(caret, TextStyle::Date { date })
    }

    /// The date whose character is at `offset` of a block, with its range
    /// there: what the app opens to change.
    pub fn date_at(&self, block_index: usize, offset: usize) -> Option<(Range<usize>, TextDate)> {
        self.blocks[block_index].marks.iter().find_map(|mark| {
            let date = mark.style.date()?;
            (mark.range.start == offset).then(|| (mark.range.clone(), date))
        })
    }

    /// Changes the date at `offset` of a block to `new_date`; `None`
    /// removes it. Returns the cursor right after the date (or where it
    /// was), `None` if there is no date there.
    pub fn set_date(
        &mut self,
        block_index: usize,
        offset: usize,
        new_date: Option<TextDate>,
    ) -> Option<Caret> {
        let (range, _) = self.date_at(block_index, offset)?;
        let Some(new_date) = new_date else {
            self.replace_text(block_index, range.clone(), "");
            return Some(Caret::new(block_index, range.start));
        };
        debug_assert!(new_date.is_valid());
        let mark = self.blocks[block_index]
            .marks
            .iter_mut()
            .find(|mark| mark.range == range && mark.style.date().is_some())?;
        mark.style = TextStyle::Date { date: new_date };
        Some(Caret::new(block_index, range.end))
    }

    /// The dates with a reminder still wanted, in reading order: those of a
    /// ticked to-do are done.
    pub fn reminders(&self) -> Vec<TextDate> {
        self.blocks
            .iter()
            .filter(|block| !matches!(block.kind, BlockKind::Todo { checked: true }))
            .flat_map(|block| block.marks.iter().filter_map(|mark| mark.style.date()))
            .filter(|date| date.reminder.is_some())
            .chain(self.properties.reminders())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, INLINE_OBJECT_CHARACTER, TextMark};
    use crate::{CalendarDate, Reminder, TimeOfDay};

    fn page_with_text(text: &str) -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Paragraph, text),
        ])
    }

    fn christmas() -> CalendarDate {
        CalendarDate::new(2026, 12, 25).unwrap()
    }

    fn date_mark(at: usize, date: CalendarDate) -> TextMark {
        TextMark::new(
            at..at + INLINE_OBJECT_CHARACTER.len_utf8(),
            TextStyle::Date { date: date.into() },
        )
    }

    #[test]
    fn a_date_is_one_character_with_its_day() {
        let mut page = page_with_text("on  then");
        let caret = page.insert_date(Caret::new(1, 3), christmas()).unwrap();
        assert_eq!(
            page.blocks[1].text,
            format!("on {INLINE_OBJECT_CHARACTER} then")
        );
        assert_eq!(page.blocks[1].marks, [date_mark(3, christmas())]);
        assert_eq!(caret, Caret::new(1, 6));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_date_is_changed_or_removed() {
        let mut page = page_with_text("ab");
        page.insert_date(Caret::new(1, 1), christmas()).unwrap();
        assert_eq!(page.date_at(1, 1), Some((1..4, christmas().into())));
        let evening = christmas().with_time(TimeOfDay::new(18, 30));
        assert_eq!(
            page.set_date(1, 1, Some(evening.into())),
            Some(Caret::new(1, 4))
        );
        assert_eq!(page.blocks[1].marks, [date_mark(1, evening)]);
        assert_eq!(page.set_date(1, 1, None), Some(Caret::new(1, 1)));
        assert_eq!(page.blocks[1].text, "ab");
        assert!(page.blocks[1].marks.is_empty());
        assert_eq!(
            page.set_date(1, 1, Some(christmas().into())),
            None,
            "no date left"
        );
    }

    #[test]
    fn two_dates_side_by_side_stay_two() {
        let mut page = page_with_text("");
        let caret = page.insert_date(Caret::new(1, 0), christmas()).unwrap();
        page.insert_date(caret, christmas()).unwrap();
        assert_eq!(
            page.blocks[1].marks,
            [date_mark(0, christmas()), date_mark(3, christmas())]
        );
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn no_date_in_a_title_or_code() {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Code, "x"),
        ]);
        assert_eq!(page.insert_date(Caret::new(0, 0), christmas()), None);
        assert_eq!(page.insert_date(Caret::new(1, 0), christmas()), None);
    }

    #[test]
    fn a_date_turned_into_code_or_merged_into_the_title_is_written_out() {
        let mut page = page_with_text("on ");
        page.insert_date(Caret::new(1, 3), christmas()).unwrap();
        let mut merged = page.clone();
        page.turn_into(1, BlockKind::Code);
        assert_eq!(page.blocks[1].text, "on 2026-12-25");
        assert_eq!(page.validate(), Ok(()));
        merged.delete_at_end(0);
        assert_eq!(merged.blocks[0].text, "Ton 2026-12-25");
        assert_eq!(merged.validate(), Ok(()));
    }

    #[test]
    fn a_ticked_to_do_has_no_reminder_left() {
        let mut page = page_with_text("");
        let reminded = TextDate {
            reminder: Some(Reminder::AtTime),
            ..christmas().into()
        };
        page.insert_date(Caret::new(1, 0), reminded).unwrap();
        page.insert_date(Caret::new(1, 0), christmas()).unwrap();
        assert_eq!(page.reminders(), [reminded]);
        page.blocks[1].kind = BlockKind::Todo { checked: true };
        assert!(page.reminders().is_empty());
    }

    #[test]
    fn styles_never_make_a_date() {
        let mut page = page_with_text("x");
        let style = TextStyle::Date {
            date: christmas().into(),
        };
        assert_eq!(page.toggle_style(1, 0..1, &style), None);
        page.set_style(1, 0..1, &style, true);
        assert!(page.blocks[1].marks.is_empty());
    }
}
