//! Date values (ADR 0008): a day, or a period from one day to another,
//! each with a time of day or not.
//!
//! A date cell is typed like a date after `@` (ADR 0014): `dec 25`,
//! `tomorrow at 5pm`, `2026-12-25`. A period puts `to` or `→` between its
//! two ends: `dec 24 to dec 28`. Edited again, a cell starts from its dates
//! written out (`2026-12-24 → 2026-12-28`), which read back the same.
//!
//! Dates are **floating** ([`CalendarDate`]): no time zone.

use super::PropertyValue;
use crate::dates::CalendarDate;
use crate::dates::text_date::period_label;
pub(super) use crate::dates::text_date::{
    parse_typed_period, period_is_ordered, period_text as date_editing_text,
};

impl PropertyValue {
    /// What a date cell shows, seen from `today`: `Today`, `Dec 25 at 5:00
    /// PM`, `Dec 24 → Dec 28`. `None` for a value that isn't a date.
    ///
    /// ```
    /// use atelier_core::{CalendarDate, PropertyValue};
    ///
    /// let today = CalendarDate::new(2026, 11, 27).unwrap();
    /// let holidays = PropertyValue::Date {
    ///     start: CalendarDate::new(2026, 12, 24).unwrap(),
    ///     end: CalendarDate::new(2026, 12, 28),
    ///     reminder: None,
    /// };
    /// assert_eq!(holidays.date_label(today).as_deref(), Some("Dec 24 → Dec 28"));
    /// ```
    pub fn date_label(&self, today: CalendarDate) -> Option<String> {
        let PropertyValue::Date { start, end, .. } = self else {
            return None;
        };
        Some(period_label(*start, *end, today))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::TimeOfDay;

    fn day(year: i16, month: u8, day: u8) -> CalendarDate {
        CalendarDate::new(year, month, day).unwrap()
    }

    fn at(date: CalendarDate, hour: u8, minute: u8) -> CalendarDate {
        date.with_time(TimeOfDay::new(hour, minute))
    }

    /// A Friday.
    fn today() -> CalendarDate {
        day(2026, 11, 27)
    }

    #[test]
    fn a_period_must_not_end_before_it_starts() {
        let christmas = day(2026, 12, 25);
        assert!(period_is_ordered(christmas, day(2026, 12, 28)));
        assert!(period_is_ordered(christmas, christmas));
        assert!(!period_is_ordered(christmas, day(2026, 12, 24)));
        // The same day: times count only when both ends have one.
        assert!(period_is_ordered(at(christmas, 9, 0), at(christmas, 17, 0)));
        assert!(!period_is_ordered(
            at(christmas, 17, 0),
            at(christmas, 9, 0)
        ));
        assert!(period_is_ordered(at(christmas, 17, 0), christmas));
    }

    #[test]
    fn typed_dates_and_periods_are_read() {
        assert_eq!(
            parse_typed_period("Dec 25 at 5pm", today()),
            Some((at(day(2026, 12, 25), 17, 0), None))
        );
        assert_eq!(
            parse_typed_period("dec 24 to dec 28", today()),
            Some((day(2026, 12, 24), Some(day(2026, 12, 28))))
        );
        assert_eq!(
            parse_typed_period("today → tomorrow", today()),
            Some((today(), Some(day(2026, 11, 28))))
        );
        assert_eq!(parse_typed_period("someday", today()), None);
        assert_eq!(parse_typed_period("dec 28 to dec 24", today()), None);
        assert_eq!(parse_typed_period("dec 24 to never", today()), None);
    }

    #[test]
    fn the_editing_text_reads_back_the_same() {
        for (start, end) in [
            (day(2026, 12, 25), None),
            (at(day(2026, 12, 25), 17, 30), None),
            (day(2026, 12, 24), Some(day(2027, 1, 2))),
            (
                at(day(2026, 12, 24), 9, 0),
                Some(at(day(2026, 12, 24), 18, 0)),
            ),
        ] {
            let text = date_editing_text(start, end);
            assert_eq!(
                parse_typed_period(&text, today()),
                Some((start, end)),
                "{text}"
            );
        }
    }

    #[test]
    fn labels_are_relative_to_today() {
        let tomorrow_evening = PropertyValue::Date {
            start: at(day(2026, 11, 28), 17, 0),
            end: None,
            reminder: None,
        };
        assert_eq!(
            tomorrow_evening.date_label(today()).as_deref(),
            Some("Tomorrow at 5:00 PM")
        );
        assert_eq!(PropertyValue::Checkbox(true).date_label(today()), None);
    }
}
