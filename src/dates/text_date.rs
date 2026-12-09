//! A date as it sits in the text (ADR 0054): a day or a period, with a
//! reminder or not.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::{CalendarDate, TimeOfDay};

/// What separates the two ends of a period, as the app writes it.
const PERIOD_ARROW: &str = "→";

/// Whether a period's end is not before its start. The days are compared;
/// on the same day, the times too when both ends have one (a day without a
/// time covers the whole day).
pub(crate) fn period_is_ordered(start: CalendarDate, end: CalendarDate) -> bool {
    let (start_day, end_day) = (start.with_time(None), end.with_time(None));
    if start_day != end_day {
        return end_day > start_day;
    }
    match (start.time(), end.time()) {
        (Some(start_time), Some(end_time)) => end_time >= start_time,
        _ => true,
    }
}

/// A date or a period written out: `2026-12-25`, `2026-12-25 17:00`,
/// `2026-12-24 → 2026-12-28`.
pub(crate) fn period_text(start: CalendarDate, end: Option<CalendarDate>) -> String {
    match end {
        Some(end) => format!("{start} {PERIOD_ARROW} {end}"),
        None => start.to_string(),
    }
}

/// A date or a period as shown, seen from `today`: `Today`, `Dec 24 → Dec
/// 28`.
pub(crate) fn period_label(
    start: CalendarDate,
    end: Option<CalendarDate>,
    today: CalendarDate,
) -> String {
    match end {
        Some(end) => format!("{} {PERIOD_ARROW} {}", start.label(today), end.label(today)),
        None => start.label(today),
    }
}

/// Reads a typed date or period (`dec 24 to dec 28`), seen from `today`.
/// `None` when one of its ends isn't a date, or the period ends before it
/// starts.
pub(crate) fn parse_typed_period(
    typed: &str,
    today: CalendarDate,
) -> Option<(CalendarDate, Option<CalendarDate>)> {
    // `CalendarDate::parse` ignores case, so the halves can be cut from the
    // lowercase text.
    let lowercase = typed.to_lowercase();
    let halves = lowercase
        .split_once(PERIOD_ARROW)
        .or_else(|| lowercase.split_once(" to "));
    match halves {
        None => Some((CalendarDate::parse(&lowercase, today)?, None)),
        Some((start_text, end_text)) => {
            let start = CalendarDate::parse(start_text, today)?;
            let end = CalendarDate::parse(end_text, today)?;
            period_is_ordered(start, end).then_some((start, Some(end)))
        }
    }
}

/// When a reminder rings, counted from the start of its date. A date
/// without a time rings at the workspace's default reminder time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Reminder {
    /// At the date's time; on the day, for a date without one.
    AtTime,
    /// 5 minutes before.
    FiveMinutesBefore,
    /// 15 minutes before.
    FifteenMinutesBefore,
    /// 1 hour before.
    OneHourBefore,
    /// 1 day before.
    OneDayBefore,
}

impl Reminder {
    /// The reminders offered for a date, with a time or without.
    pub fn choices(has_time: bool) -> &'static [Reminder] {
        if has_time {
            &[
                Reminder::AtTime,
                Reminder::FiveMinutesBefore,
                Reminder::FifteenMinutesBefore,
                Reminder::OneHourBefore,
                Reminder::OneDayBefore,
            ]
        } else {
            &[Reminder::AtTime, Reminder::OneDayBefore]
        }
    }

    /// This reminder, or the closest one offered once the date has lost its
    /// time: minutes and hours mean nothing then.
    pub fn fitting(self, has_time: bool) -> Self {
        if Self::choices(has_time).contains(&self) {
            self
        } else {
            Reminder::AtTime
        }
    }

    /// How menus name it.
    pub fn label(self, has_time: bool) -> &'static str {
        match self {
            Reminder::AtTime if has_time => "At time of date",
            Reminder::AtTime => "On the day",
            Reminder::FiveMinutesBefore => "5 minutes before",
            Reminder::FifteenMinutesBefore => "15 minutes before",
            Reminder::OneHourBefore => "1 hour before",
            Reminder::OneDayBefore => "1 day before",
        }
    }

    /// The day and time it rings for a date starting at `start`; `None`
    /// before the first year of the calendar.
    pub fn rings_at(self, start: CalendarDate, default_time: TimeOfDay) -> Option<CalendarDate> {
        let timed = start.with_time(Some(start.time().unwrap_or(default_time)));
        let minutes = match self {
            Reminder::AtTime => 0,
            Reminder::FiveMinutesBefore => 5,
            Reminder::FifteenMinutesBefore => 15,
            Reminder::OneHourBefore => 60,
            Reminder::OneDayBefore => 24 * 60,
        };
        timed.minus_minutes(minutes)
    }
}

/// A date in the text: when it starts, when it ends if it is a period, and
/// its reminder if it has one. Its start and end are valid dates, in order.
///
/// ```
/// use atelier_core::{CalendarDate, TextDate};
///
/// let today = CalendarDate::new(2026, 12, 8).unwrap();
/// let holidays = TextDate::parse("dec 24 to dec 28", today).unwrap();
/// assert_eq!(holidays.label(today), "Dec 24 → Dec 28");
/// assert_eq!(holidays.to_string(), "2026-12-24 → 2026-12-28");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TextDate {
    /// The day it starts, with a time or not.
    pub start: CalendarDate,
    /// The day a period ends; `None` for a single date.
    pub end: Option<CalendarDate>,
    /// Its reminder, counted from `start`.
    pub reminder: Option<Reminder>,
}

impl From<CalendarDate> for TextDate {
    /// A single date, with no reminder.
    fn from(start: CalendarDate) -> Self {
        Self {
            start,
            end: None,
            reminder: None,
        }
    }
}

impl TextDate {
    /// The date or period meant by `typed`, with no reminder.
    pub fn parse(typed: &str, today: CalendarDate) -> Option<Self> {
        let (start, end) = parse_typed_period(typed, today)?;
        Some(Self {
            start,
            end,
            reminder: None,
        })
    }

    /// Whether both ends are days of the calendar, in order.
    pub fn is_valid(self) -> bool {
        self.start.is_valid()
            && self
                .end
                .is_none_or(|end| end.is_valid() && period_is_ordered(self.start, end))
    }

    /// How the page shows it, seen from `today`.
    pub fn label(self, today: CalendarDate) -> String {
        period_label(self.start, self.end, today)
    }

    /// The day and time its reminder rings, if it has one.
    pub fn rings_at(self, default_time: TimeOfDay) -> Option<CalendarDate> {
        self.reminder?.rings_at(self.start, default_time)
    }
}

impl fmt::Display for TextDate {
    /// The ISO form, as exports write it; the reminder isn't written.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&period_text(self.start, self.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(month: u8, day: u8, hour: u8, minute: u8) -> CalendarDate {
        CalendarDate::new(2026, month, day)
            .unwrap()
            .with_time(TimeOfDay::new(hour, minute))
    }

    fn eight() -> TimeOfDay {
        TimeOfDay::new(8, 0).unwrap()
    }

    #[test]
    fn a_reminder_rings_before_the_time_of_its_date() {
        let meeting = at(12, 25, 0, 10);
        let rings = |reminder: Reminder| reminder.rings_at(meeting, eight());
        assert_eq!(rings(Reminder::AtTime), Some(meeting));
        assert_eq!(
            rings(Reminder::FifteenMinutesBefore),
            Some(at(12, 24, 23, 55))
        );
        assert_eq!(rings(Reminder::OneDayBefore), Some(at(12, 24, 0, 10)));
    }

    #[test]
    fn a_date_without_a_time_rings_at_the_default_time() {
        let christmas = CalendarDate::new(2026, 12, 25).unwrap();
        let rings = Reminder::OneDayBefore.rings_at(christmas, eight());
        assert_eq!(rings, Some(at(12, 24, 8, 0)));
        assert_eq!(Reminder::OneHourBefore.fitting(false), Reminder::AtTime);
        assert_eq!(
            Reminder::OneDayBefore.fitting(false),
            Reminder::OneDayBefore
        );
    }

    #[test]
    fn a_period_that_ends_before_it_starts_is_not_a_date() {
        let today = at(12, 8, 9, 0).with_time(None);
        assert_eq!(TextDate::parse("dec 28 to dec 24", today), None);
        let backwards = TextDate {
            start: today,
            end: today.add_days(-1),
            reminder: None,
        };
        assert!(!backwards.is_valid());
    }
}
