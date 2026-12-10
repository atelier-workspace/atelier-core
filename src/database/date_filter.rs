//! Filtering date cells (ADR 0008): the day a date filter compares with,
//! and how a cell compares with it.
//!
//! The day is either fixed (`Dec 25`) or **relative**: `today`, `tomorrow`
//! and `yesterday` stay relative, so a filter "before today" keeps showing
//! what is overdue on the following days.
//!
//! Filters compare **days**: times of day don't count ("is Dec 25" passes
//! a cell on Dec 25 at 5 PM). A period covers every day from its start to
//! its end:
//!
//! - **before** a day: the whole cell is before it (a period ended before);
//! - **after** a day: the whole cell is after it;
//! - **on or before**: the cell is not after it (it starts on or before);
//! - **on or after**: the cell is not before it (it ends on or after);
//! - **is**: on or before and on or after (a period passes if the day is
//!   in it).

use serde::{Deserialize, Serialize};

use super::PropertyValue;
use crate::dates::CalendarDate;

/// The day a date filter compares cells with.
///
/// A new variant goes **last**: the saved format stores it by its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateTarget {
    /// The day the filter is looked at.
    Today,
    /// The day after it.
    Tomorrow,
    /// The day before it.
    Yesterday,
    /// A fixed day (its time, if any, is ignored).
    Day(CalendarDate),
}

impl DateTarget {
    /// Reads a typed day, seen from `today`: `today`, `tomorrow` and
    /// `yesterday` stay relative, anything else the date parser understands
    /// (`dec 25`, `friday`, `in 2 weeks`) becomes a fixed day. `None` when it
    /// isn't a date.
    ///
    /// ```
    /// use atelier_core::{CalendarDate, DateTarget};
    ///
    /// let today = CalendarDate::new(2026, 11, 27).unwrap();
    /// assert_eq!(DateTarget::parse(" Today ", today), Some(DateTarget::Today));
    /// assert_eq!(
    ///     DateTarget::parse("dec 25", today),
    ///     CalendarDate::new(2026, 12, 25).map(DateTarget::Day)
    /// );
    /// ```
    pub fn parse(typed: &str, today: CalendarDate) -> Option<Self> {
        match typed.trim().to_lowercase().as_str() {
            "today" => Some(DateTarget::Today),
            "tomorrow" => Some(DateTarget::Tomorrow),
            "yesterday" => Some(DateTarget::Yesterday),
            other => {
                CalendarDate::parse(other, today).map(|day| DateTarget::Day(day.with_time(None)))
            }
        }
    }

    /// The day it means, seen from `today`, without a time.
    pub fn resolve(self, today: CalendarDate) -> CalendarDate {
        let relative = |word: &str| {
            CalendarDate::parse(word, today)
                .expect("the parser knows today, tomorrow and yesterday")
        };
        let day = match self {
            DateTarget::Today => today,
            DateTarget::Tomorrow => relative("tomorrow"),
            DateTarget::Yesterday => relative("yesterday"),
            DateTarget::Day(day) => day,
        };
        day.with_time(None)
    }

    /// The text a filter's field shows for it: `today`, `tomorrow`,
    /// `yesterday`, or the day written out (`2026-12-25`), which
    /// [`DateTarget::parse`] reads back.
    pub fn editing_text(self) -> String {
        match self {
            DateTarget::Today => "today".to_string(),
            DateTarget::Tomorrow => "tomorrow".to_string(),
            DateTarget::Yesterday => "yesterday".to_string(),
            DateTarget::Day(day) => day.with_time(None).to_string(),
        }
    }

    /// How a filter's chip shows it: `today`, or the day's label
    /// (`Dec 25`).
    pub fn label(self, today: CalendarDate) -> String {
        match self {
            DateTarget::Day(day) => day.with_time(None).label(today),
            relative => relative.editing_text(),
        }
    }
}

/// How a date condition compares a cell with its day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DateComparison {
    Is,
    Before,
    After,
    OnOrBefore,
    OnOrAfter,
}

/// Whether a cell passes a date condition (see the module documentation).
/// No `target` lets every row through; an empty cell, or a value that
/// isn't a date, doesn't pass.
pub(super) fn date_matches(
    comparison: DateComparison,
    target: Option<DateTarget>,
    value: Option<&PropertyValue>,
    today: CalendarDate,
) -> bool {
    let Some(target) = target else {
        return true;
    };
    let Some(PropertyValue::Date { start, end, .. }) = value else {
        return false;
    };
    let day = target.resolve(today);
    let first_day = start.with_time(None);
    let last_day = end.unwrap_or(*start).with_time(None);
    let is_before = last_day < day;
    let is_after = first_day > day;
    match comparison {
        DateComparison::Before => is_before,
        DateComparison::After => is_after,
        DateComparison::OnOrBefore => !is_after,
        DateComparison::OnOrAfter => !is_before,
        DateComparison::Is => !is_before && !is_after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::TimeOfDay;

    fn day(year: i16, month: u8, day: u8) -> CalendarDate {
        CalendarDate::new(year, month, day).unwrap()
    }

    /// A Friday.
    fn today() -> CalendarDate {
        day(2026, 11, 27)
    }

    fn cell(start: CalendarDate, end: Option<CalendarDate>) -> PropertyValue {
        PropertyValue::Date {
            start,
            end,
            reminder: None,
        }
    }

    /// Which comparisons a cell passes against `target`, in the order Is,
    /// Before, After, OnOrBefore, OnOrAfter.
    fn passes(target: DateTarget, value: &PropertyValue) -> [bool; 5] {
        [
            DateComparison::Is,
            DateComparison::Before,
            DateComparison::After,
            DateComparison::OnOrBefore,
            DateComparison::OnOrAfter,
        ]
        .map(|comparison| date_matches(comparison, Some(target), Some(value), today()))
    }

    #[test]
    fn a_day_compares_by_day_whatever_its_time() {
        let christmas = DateTarget::Day(day(2026, 12, 25));
        let christmas_evening = cell(day(2026, 12, 25).with_time(TimeOfDay::new(17, 0)), None);
        assert_eq!(
            passes(christmas, &christmas_evening),
            [true, false, false, true, true]
        );
        let christmas_eve = cell(day(2026, 12, 24), None);
        assert_eq!(
            passes(christmas, &christmas_eve),
            [false, true, false, true, false]
        );
    }

    #[test]
    fn a_period_passes_is_when_the_day_is_in_it() {
        let holidays = cell(day(2026, 12, 24), Some(day(2026, 12, 28)));
        let christmas = DateTarget::Day(day(2026, 12, 25));
        assert_eq!(
            passes(christmas, &holidays),
            [true, false, false, true, true]
        );
        let new_year = DateTarget::Day(day(2027, 1, 1));
        assert_eq!(
            passes(new_year, &holidays),
            [false, true, false, true, false]
        );
    }

    #[test]
    fn relative_days_follow_today() {
        let tomorrow = cell(day(2026, 11, 28), None);
        assert!(passes(DateTarget::Tomorrow, &tomorrow)[0]);
        assert!(passes(DateTarget::Today, &tomorrow)[2]);
        let yesterday = cell(day(2026, 11, 26), None);
        assert!(passes(DateTarget::Yesterday, &yesterday)[0]);
        assert!(passes(DateTarget::Today, &yesterday)[1], "overdue");
    }

    #[test]
    fn no_day_lets_everything_through_and_empty_cells_never_pass() {
        assert!(date_matches(DateComparison::Before, None, None, today()));
        assert!(!date_matches(
            DateComparison::OnOrAfter,
            Some(DateTarget::Today),
            None,
            today()
        ));
        assert!(!date_matches(
            DateComparison::Is,
            Some(DateTarget::Today),
            Some(&PropertyValue::Text("today".into())),
            today()
        ));
    }

    #[test]
    fn typed_days_read_back_from_their_editing_text() {
        for target in [
            DateTarget::Today,
            DateTarget::Tomorrow,
            DateTarget::Yesterday,
            DateTarget::Day(day(2026, 12, 25)),
        ] {
            assert_eq!(
                DateTarget::parse(&target.editing_text(), today()),
                Some(target)
            );
        }
        assert_eq!(DateTarget::parse("someday", today()), None);
        assert_eq!(DateTarget::Today.label(today()), "today");
        assert_eq!(DateTarget::Day(day(2026, 12, 25)).label(today()), "Dec 25");
    }
}
