//! A month of the calendar, laid out in weeks: what the date panel draws.
//!
//! The grid starts on Monday and always has [`WEEKS_SHOWN`] weeks, so the
//! panel keeps the same height from one month to the next. The first and
//! last weeks show days of the neighbouring months.

use super::{CalendarDate, YEARS};

/// How many weeks the grid of a month has: enough for a 31-day month
/// starting on a Sunday.
pub const WEEKS_SHOWN: usize = 6;

/// The days of one week of the grid, Monday first. `None` is a day outside
/// the years a date can have (before year 1, after year 9999).
pub type CalendarWeek = [Option<CalendarDate>; 7];

/// Full month names, for the grid's heading; the index is the month minus 1.
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// One month of one year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarMonth {
    /// The first day of the month, which says both the year and the month.
    first_day: CalendarDate,
}

impl CalendarMonth {
    /// The month `date` is in.
    pub fn of(date: CalendarDate) -> Self {
        let first_day = CalendarDate {
            day: 1,
            time: None,
            ..date
        };
        Self { first_day }
    }

    /// The month as a heading: `December 2026`.
    pub fn label(self) -> String {
        let name = MONTH_NAMES[usize::from(self.first_day.month - 1)];
        format!("{name} {}", self.first_day.year)
    }

    /// Whether `date` is a day of this month.
    pub fn contains(self, date: CalendarDate) -> bool {
        Self::of(date) == self
    }

    /// The month before; `None` before year 1.
    pub fn previous(self) -> Option<Self> {
        self.first_day.add_days(-1).map(Self::of)
    }

    /// The month after; `None` after year 9999.
    pub fn next(self) -> Option<Self> {
        // 31 days after the first of a month is always in the next one.
        self.first_day.add_days(31).map(Self::of)
    }

    /// The weeks of the grid, from the Monday on or before the first of
    /// the month.
    ///
    /// ```
    /// use atelier_core::{CalendarDate, CalendarMonth};
    ///
    /// let christmas = CalendarDate::new(2026, 12, 25).unwrap();
    /// let weeks = CalendarMonth::of(christmas).weeks();
    /// assert_eq!(weeks[0][0], CalendarDate::new(2026, 11, 30));
    /// ```
    pub fn weeks(self) -> [CalendarWeek; WEEKS_SHOWN] {
        let days_before = i64::from(
            self.first_day
                .civil()
                .weekday()
                .to_monday_zero_offset()
                .unsigned_abs(),
        );
        let mut weeks = [[None; 7]; WEEKS_SHOWN];
        for (index, day) in weeks.iter_mut().flatten().enumerate() {
            // The grid has 42 cells: the index fits.
            *day = self.first_day.add_days(index as i64 - days_before);
        }
        weeks
    }
}

impl CalendarDate {
    /// The day `days` after this one (before it when negative), at the
    /// same time; `None` outside the years a date can have.
    pub fn add_days(self, days: i64) -> Option<Self> {
        let span = jiff::Span::new().try_days(days).ok()?;
        let date = self.civil().checked_add(span).ok()?;
        YEARS
            .contains(&date.year())
            .then(|| Self::from_civil(date))
            .flatten()
            .map(|day| day.with_time(self.time))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TimeOfDay;
    use proptest::prelude::*;

    fn date(year: i16, month: u8, day: u8) -> CalendarDate {
        CalendarDate::new(year, month, day).unwrap()
    }

    #[test]
    fn a_month_starts_on_the_monday_before_its_first_day() {
        // 1 December 2026 is a Tuesday.
        let weeks = CalendarMonth::of(date(2026, 12, 25)).weeks();
        assert_eq!(weeks[0][0], Some(date(2026, 11, 30)));
        assert_eq!(weeks[0][1], Some(date(2026, 12, 1)));
        assert_eq!(weeks[5][6], Some(date(2027, 1, 10)));
    }

    #[test]
    fn the_months_before_and_after_cross_years() {
        let december = CalendarMonth::of(date(2026, 12, 31));
        let january = december.next().unwrap();
        assert_eq!(january.label(), "January 2027");
        assert_eq!(january.previous(), Some(december));
        assert_eq!(december.label(), "December 2026");
    }

    #[test]
    fn the_calendar_stops_at_its_first_and_last_months() {
        let first = CalendarMonth::of(date(1, 1, 1));
        let last = CalendarMonth::of(date(9999, 12, 31));
        assert_eq!(first.previous(), None);
        assert_eq!(last.next(), None);
        assert_eq!(last.weeks()[5][6], None);
    }

    #[test]
    fn adding_days_keeps_the_time() {
        let morning = date(2026, 12, 31).with_time(TimeOfDay::new(9, 0));
        let next_day = date(2027, 1, 1).with_time(TimeOfDay::new(9, 0));
        assert_eq!(morning.add_days(1), Some(next_day));
        assert_eq!(morning.add_days(i64::MAX), None);
    }

    proptest! {
        #[test]
        fn every_day_of_a_month_is_in_its_grid_once(
            year in 2i16..9998, month in 1u8..=12,
        ) {
            let shown = CalendarMonth::of(date(year, month, 1));
            let days: Vec<CalendarDate> =
                shown.weeks().into_iter().flatten().flatten().collect();
            prop_assert_eq!(days.len(), 7 * WEEKS_SHOWN);
            for pair in days.windows(2) {
                prop_assert_eq!(pair[0].add_days(1), Some(pair[1]));
            }
            let of_the_month = days.iter().filter(|day| shown.contains(**day)).count();
            let length = date(year, month, 1).civil().days_in_month();
            prop_assert_eq!(of_the_month, usize::from(length.unsigned_abs()));
        }
    }
}
