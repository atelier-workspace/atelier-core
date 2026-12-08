//! Dates in the text (ADR 0014): a day on the calendar, with a time of day
//! or not, typed with `@` (`@tomorrow`, `@dec 25 at 5pm`).
//!
//! A [`CalendarDate`] is **floating**: it has no time zone. "Dec 25 at 9:00
//! AM" means 9:00 AM wherever the user is that day, like a date written on
//! paper or an all-day event in a calendar. That is what notes need, and
//! reminders (ADR 0014, step 5b) will ring at that local time.
//!
//! The calendar arithmetic (weekdays, month lengths, "next monday") is done
//! by the `jiff` library, but the saved pages store our own small struct:
//! the saved format never depends on a library's types.
//!
//! [`CalendarDate::parse`] reads what the user types, in English for now:
//! `today`, `tomorrow`, `yesterday`, a weekday (`friday`, `next friday`,
//! `last friday`), `in 3 days` (weeks, months, years), `dec 25`, `25 dec
//! 2027`, `2026-12-25`, each optionally followed by a time (`at 5pm`,
//! `5:30 pm`, `17:45`, `noon`, `midnight`). [`CalendarDate::label`] writes
//! it back for the page: `Today`, `Tomorrow at 5:00 PM`, `Dec 25`.

mod month;
pub(crate) mod text_date;

use std::fmt;

use jiff::civil::{Date, Weekday};
use serde::{Deserialize, Serialize};

pub use month::{CalendarMonth, CalendarWeek, WEEKS_SHOWN};
pub use text_date::{Reminder, TextDate};

/// The years a date can have: four digits, so it is always written the
/// same way (`0001-01-01` to `9999-12-31`).
const YEARS: std::ops::RangeInclusive<i16> = 1..=9999;

/// Month names, for labels; the index is the month minus 1.
const MONTH_LABELS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A time of day, to the minute, with no time zone (see the module doc).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TimeOfDay {
    /// 0 to 23.
    hour: u8,
    /// 0 to 59.
    minute: u8,
}

impl TimeOfDay {
    /// `hour:minute` on a 24-hour clock; `None` when it isn't a time
    /// (`24:00`, `9:60`).
    pub fn new(hour: u8, minute: u8) -> Option<Self> {
        (hour < 24 && minute < 60).then_some(Self { hour, minute })
    }

    /// The hour, 0 to 23.
    pub fn hour(self) -> u8 {
        self.hour
    }

    /// The minute, 0 to 59.
    pub fn minute(self) -> u8 {
        self.minute
    }

    /// Whether the time is one [`TimeOfDay::new`] accepts. Always true,
    /// except for a time read from a damaged saved page.
    pub(crate) fn is_valid(self) -> bool {
        Self::new(self.hour, self.minute).is_some()
    }

    /// The time of day `typed` means, read like the time after a date
    /// (`8am`, `7:30 pm`, `17:45`, `noon`, `at midnight`); `None` when it
    /// isn't one. A bare number (`8`) isn't a time.
    ///
    /// ```
    /// use atelier_core::TimeOfDay;
    ///
    /// assert_eq!(TimeOfDay::parse("7:30 PM"), TimeOfDay::new(19, 30));
    /// assert_eq!(TimeOfDay::parse("8"), None);
    /// ```
    pub fn parse(typed: &str) -> Option<Self> {
        let lowercase = typed.to_lowercase();
        let mut words: Vec<&str> = lowercase.split_whitespace().collect();
        let time = take_time(&mut words)?;
        match words.as_slice() {
            [] | ["at"] => Some(time),
            _ => None,
        }
    }

    /// On a 12-hour clock, as English labels write it: `5:00 PM`,
    /// `12:05 AM`. [`TimeOfDay::parse`] reads it back.
    pub fn label(self) -> String {
        let period = if self.hour < 12 { "AM" } else { "PM" };
        let hour = match self.hour % 12 {
            0 => 12,
            hour => hour,
        };
        format!("{hour}:{:02} {period}", self.minute)
    }
}

/// A day on the calendar, with a time of day or not, and no time zone (see
/// the module doc). Ordered chronologically, a day without a time before
/// the same day with one.
///
/// Written `2026-12-25`, or `2026-12-25 17:00` with a time (its
/// [`Display`](fmt::Display)): how Markdown writes it, and a form
/// [`CalendarDate::parse`] reads back.
///
/// ```
/// use atelier_core::{CalendarDate, TimeOfDay};
///
/// let christmas = CalendarDate::new(2026, 12, 25).unwrap();
/// assert_eq!(christmas.to_string(), "2026-12-25");
/// let evening = christmas.with_time(TimeOfDay::new(17, 0));
/// assert_eq!(evening.to_string(), "2026-12-25 17:00");
/// assert_eq!(CalendarDate::new(2026, 2, 30), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CalendarDate {
    /// 1 to 9999.
    year: i16,
    /// 1 to 12.
    month: u8,
    /// 1 to the length of the month.
    day: u8,
    /// The time of day, when the date has one.
    time: Option<TimeOfDay>,
}

impl CalendarDate {
    /// The day `year-month-day`, without a time; `None` when it isn't a
    /// day of the calendar (`2026-02-30`) or the year has more than four
    /// digits.
    pub fn new(year: i16, month: u8, day: u8) -> Option<Self> {
        let month_number = i8::try_from(month).ok()?;
        let day_number = i8::try_from(day).ok()?;
        let date = Date::new(year, month_number, day_number).ok()?;
        Self::from_civil(date)
    }

    /// Today, in the time zone of the computer, without a time.
    pub fn today() -> Self {
        let today = jiff::ZonedDateTime::now().date();
        // The computer's clock is between years 1 and 9999.
        Self::from_civil(today).expect("today is a four-digit year")
    }

    /// Now, in the time zone of the computer, to the minute.
    pub fn now() -> Self {
        let now = jiff::ZonedDateTime::now();
        Self::today().with_time(TimeOfDay::new(
            now.hour().unsigned_abs(),
            now.minute().unsigned_abs(),
        ))
    }

    /// This date and time, `minutes` earlier (midnight for a date without a
    /// time); `None` before the first year.
    pub(crate) fn minus_minutes(self, minutes: u32) -> Option<Self> {
        let time = self.time.unwrap_or(TimeOfDay { hour: 0, minute: 0 });
        let minutes_of_day = i64::from(time.hour) * 60 + i64::from(time.minute);
        let earlier = minutes_of_day - i64::from(minutes);
        let day = self.add_days(earlier.div_euclid(24 * 60))?;
        let left = earlier.rem_euclid(24 * 60);
        // Below 24 hours: both fit.
        Some(day.with_time(TimeOfDay::new((left / 60) as u8, (left % 60) as u8)))
    }

    /// The year, 1 to 9999.
    pub fn year(self) -> i16 {
        self.year
    }

    /// The month, 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    pub fn day(self) -> u8 {
        self.day
    }

    /// The time of day, if the date has one.
    pub fn time(self) -> Option<TimeOfDay> {
        self.time
    }

    /// The same day, at `time` (`None`: the whole day).
    pub fn with_time(self, time: Option<TimeOfDay>) -> Self {
        Self { time, ..self }
    }

    /// Whether the date is one [`CalendarDate::new`] accepts. Always true,
    /// except for a date read from a damaged saved page: `Page::validate`
    /// checks it.
    pub fn is_valid(self) -> bool {
        let day_is_valid = CalendarDate::new(self.year, self.month, self.day)
            .is_some_and(|day| day.with_time(self.time) == self);
        day_is_valid && self.time.is_none_or(TimeOfDay::is_valid)
    }

    /// How the page shows the date, seen from `today`: `Yesterday`,
    /// `Today`, `Tomorrow`, then `Dec 25` in the same year and `Jan 2,
    /// 2027` otherwise; with ` at 5:00 PM` when it has a time. In English
    /// until the app is translated.
    pub fn label(self, today: CalendarDate) -> String {
        let today = today.civil();
        let date = self.civil();
        let day_label = if date == today {
            "Today".to_string()
        } else if today.tomorrow().is_ok_and(|tomorrow| tomorrow == date) {
            "Tomorrow".to_string()
        } else if today.yesterday().is_ok_and(|yesterday| yesterday == date) {
            "Yesterday".to_string()
        } else {
            let month = MONTH_LABELS[usize::from(self.month - 1)];
            if self.year == today.year() {
                format!("{month} {}", self.day)
            } else {
                format!("{month} {}, {}", self.day, self.year)
            }
        };
        match self.time {
            Some(time) => format!("{day_label} at {}", time.label()),
            None => day_label,
        }
    }

    /// The date the user means by `typed`, seen from `today` (see the
    /// module doc for what is understood). `None` when it isn't a date.
    /// Without a year, a month and day are in `today`'s year; a time alone
    /// is today.
    ///
    /// ```
    /// use atelier_core::{CalendarDate, TimeOfDay};
    ///
    /// // A Wednesday.
    /// let today = CalendarDate::new(2026, 11, 18).unwrap();
    /// let next_friday = CalendarDate::new(2026, 11, 20).unwrap();
    /// assert_eq!(CalendarDate::parse("friday", today), Some(next_friday));
    /// assert_eq!(
    ///     CalendarDate::parse("Dec 25 at 5pm", today),
    ///     CalendarDate::new(2026, 12, 25).map(|day| day.with_time(TimeOfDay::new(17, 0)))
    /// );
    /// assert_eq!(CalendarDate::parse("hello", today), None);
    /// ```
    pub fn parse(typed: &str, today: CalendarDate) -> Option<Self> {
        let lowercase = typed.to_lowercase().replace(',', " ");
        let mut words: Vec<&str> = lowercase.split_whitespace().collect();
        let time = take_time(&mut words);
        if time.is_some() && words.last() == Some(&"at") {
            words.pop();
        }
        let day = if words.is_empty() {
            // A time alone is today; nothing at all is no date.
            time.map(|_| today.with_time(None))?
        } else {
            parse_day(&words, today.civil())?
        };
        Some(day.with_time(time))
    }

    /// Whether `typed` may be the start of a date not finished yet (`d`,
    /// `dec 2`, `friday at 5`): every word starts with a digit or is the
    /// start of a word dates are made of. The `@` menu stays open on such
    /// text even when nothing matches yet. Empty text may become anything.
    ///
    /// ```
    /// use atelier_core::CalendarDate;
    ///
    /// assert!(CalendarDate::may_become_a_date("dec 2"));
    /// assert!(CalendarDate::may_become_a_date("in 2 we"));
    /// assert!(!CalendarDate::may_become_a_date("kyoto"));
    /// ```
    pub fn may_become_a_date(typed: &str) -> bool {
        const DATE_WORDS: [&str; 35] = [
            "today",
            "tomorrow",
            "yesterday",
            "this",
            "next",
            "last",
            "in",
            "at",
            "noon",
            "midnight",
            "am",
            "pm",
            "days",
            "weeks",
            "months",
            "years",
            "january",
            "february",
            "march",
            "april",
            "may",
            "june",
            "july",
            "august",
            "september",
            "october",
            "november",
            "december",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
        ];
        let lowercase = typed.to_lowercase().replace(',', " ");
        lowercase.split_whitespace().all(|word| {
            word.starts_with(|character: char| character.is_ascii_digit())
                || DATE_WORDS
                    .iter()
                    .any(|date_word| date_word.starts_with(word))
        })
    }

    /// The same day as a `jiff` date, for calendar arithmetic.
    fn civil(self) -> Date {
        // `self` is valid: made by `new` or checked by `is_valid`.
        Date::new(self.year, self.month as i8, self.day as i8).expect("a valid calendar date")
    }

    /// A `jiff` date as a day without a time; `None` outside four-digit
    /// years.
    fn from_civil(date: Date) -> Option<Self> {
        YEARS.contains(&date.year()).then(|| Self {
            year: date.year(),
            month: date.month().unsigned_abs(),
            day: date.day().unsigned_abs(),
            time: None,
        })
    }
}

impl fmt::Display for CalendarDate {
    /// `2026-12-25`, or `2026-12-25 17:00` with a time.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        )?;
        if let Some(time) = self.time {
            write!(formatter, " {:02}:{:02}", time.hour, time.minute)?;
        }
        Ok(())
    }
}

/// Removes the time at the end of the typed words, and returns it: `5pm`,
/// `5:30 pm`, `17:45`, `noon`, `midnight`. A bare number (`5`) is not a
/// time: it could be a day.
fn take_time(words: &mut Vec<&str>) -> Option<TimeOfDay> {
    let last_word = *words.last()?;
    let one_word_time = match last_word {
        "noon" => TimeOfDay::new(12, 0),
        "midnight" => TimeOfDay::new(0, 0),
        _ => parse_clock(last_word),
    };
    if let Some(time) = one_word_time {
        words.pop();
        return Some(time);
    }
    // `5 pm`: the period as its own word.
    if matches!(last_word, "am" | "pm")
        && words.len() >= 2
        && let Some(time) = parse_clock(&format!("{}{last_word}", words[words.len() - 2]))
    {
        words.truncate(words.len() - 2);
        return Some(time);
    }
    None
}

/// One word of a clock: `5pm`, `5:30am`, `12am`, or `17:45` on a 24-hour
/// clock.
fn parse_clock(word: &str) -> Option<TimeOfDay> {
    let (clock, period) = if let Some(clock) = word.strip_suffix("am") {
        (clock, Some(false))
    } else if let Some(clock) = word.strip_suffix("pm") {
        (clock, Some(true))
    } else {
        (word, None)
    };
    let (hour_text, minute_text) = match clock.split_once(':') {
        Some((hour_text, minute_text)) => (hour_text, Some(minute_text)),
        // Without a period, only `17:45` is a time.
        None if period.is_some() => (clock, None),
        None => return None,
    };
    let hour: u8 = parse_digits(hour_text, 1..=2)?;
    let minute: u8 = match minute_text {
        Some(minute_text) => parse_digits(minute_text, 2..=2)?,
        None => 0,
    };
    let hour = match period {
        None => hour,
        // `12am` is midnight, `12pm` noon; `13pm` is no time.
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(is_afternoon) => hour % 12 + if is_afternoon { 12 } else { 0 },
    };
    TimeOfDay::new(hour, minute)
}

/// The day meant by the typed words (without their time).
fn parse_day(words: &[&str], today: Date) -> Option<CalendarDate> {
    let day = match words {
        ["today"] => Some(today),
        ["tomorrow"] => today.tomorrow().ok(),
        ["yesterday"] => today.yesterday().ok(),
        // The coming one, today included.
        [weekday] | ["this", weekday] if parse_weekday(weekday).is_some() => {
            let weekday = parse_weekday(weekday)?;
            today.yesterday().ok()?.nth_weekday(1, weekday).ok()
        }
        ["next", weekday] => today.nth_weekday(1, parse_weekday(weekday)?).ok(),
        ["last", weekday] => today.nth_weekday(-1, parse_weekday(weekday)?).ok(),
        ["in", count, unit] => {
            let count: i64 = parse_digits(count, 1..=4)?;
            let span = match unit.strip_suffix('s').unwrap_or(unit) {
                "day" => jiff::Span::new().days(count),
                "week" => jiff::Span::new().weeks(count),
                "month" => jiff::Span::new().months(count),
                "year" => jiff::Span::new().years(count),
                _ => return None,
            };
            today.checked_add(span).ok()
        }
        [iso] => parse_iso_day(iso),
        // `dec 25`, `dec 25 2027`, `25 dec`, `25 dec 2027`.
        [first, second, year @ ..] if year.len() <= 1 => {
            let (month, day) = match (parse_month(first), parse_month(second)) {
                (Some(month), None) => (month, parse_day_of_month(second)?),
                (None, Some(month)) => (month, parse_day_of_month(first)?),
                _ => return None,
            };
            let year = match year {
                [year] => parse_digits(year, 4..=4)?,
                _ => today.year(),
            };
            return CalendarDate::new(year, month, day);
        }
        _ => None,
    };
    CalendarDate::from_civil(day?)
}

/// `2026-12-25`.
fn parse_iso_day(word: &str) -> Option<Date> {
    let mut parts = word.split('-');
    let year: i16 = parse_digits(parts.next()?, 4..=4)?;
    let month: i8 = parse_digits(parts.next()?, 2..=2)?;
    let day: i8 = parse_digits(parts.next()?, 2..=2)?;
    if parts.next().is_some() {
        return None;
    }
    Date::new(year, month, day).ok()
}

/// A day of the month: `25`, `25th`, `1st`.
fn parse_day_of_month(word: &str) -> Option<u8> {
    let digits = ["st", "nd", "rd", "th"]
        .iter()
        .find_map(|suffix| word.strip_suffix(suffix))
        .unwrap_or(word);
    parse_digits(digits, 1..=2)
}

/// A month by its English name or its first three letters (`sept` too).
fn parse_month(word: &str) -> Option<u8> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    if word == "sept" {
        return Some(9);
    }
    let position = MONTHS
        .iter()
        .position(|month| *month == word || (word.len() == 3 && month.starts_with(word)))?;
    u8::try_from(position + 1).ok()
}

/// A weekday by its English name or a usual short form (`fri`, `tues`).
fn parse_weekday(word: &str) -> Option<Weekday> {
    let weekday = match word {
        "monday" | "mon" => Weekday::Monday,
        "tuesday" | "tue" | "tues" => Weekday::Tuesday,
        "wednesday" | "wed" => Weekday::Wednesday,
        "thursday" | "thu" | "thur" | "thurs" => Weekday::Thursday,
        "friday" | "fri" => Weekday::Friday,
        "saturday" | "sat" => Weekday::Saturday,
        "sunday" | "sun" => Weekday::Sunday,
        _ => return None,
    };
    Some(weekday)
}

/// A number written with a number of digits in `digit_counts`, and only
/// digits (no sign, no spaces).
fn parse_digits<Number: std::str::FromStr>(
    text: &str,
    digit_counts: std::ops::RangeInclusive<usize>,
) -> Option<Number> {
    let only_digits = text.bytes().all(|byte| byte.is_ascii_digit());
    if !only_digits || !digit_counts.contains(&text.len()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Wednesday.
    fn today() -> CalendarDate {
        day(2026, 11, 18)
    }

    fn day(year: i16, month: u8, day: u8) -> CalendarDate {
        CalendarDate::new(year, month, day).unwrap()
    }

    fn at(date: CalendarDate, hour: u8, minute: u8) -> CalendarDate {
        date.with_time(TimeOfDay::new(hour, minute))
    }

    fn parse(typed: &str) -> Option<CalendarDate> {
        CalendarDate::parse(typed, today())
    }

    #[test]
    fn only_days_of_the_calendar_are_dates() {
        assert!(CalendarDate::new(2028, 2, 29).is_some(), "leap year");
        assert_eq!(CalendarDate::new(2026, 2, 29), None);
        assert_eq!(CalendarDate::new(2026, 13, 1), None);
        assert_eq!(CalendarDate::new(2026, 1, 0), None);
        assert_eq!(CalendarDate::new(0, 1, 1), None, "four-digit years");
        assert_eq!(TimeOfDay::new(24, 0), None);
        assert_eq!(TimeOfDay::new(9, 60), None);
    }

    #[test]
    fn a_date_read_from_a_damaged_page_is_not_valid() {
        assert!(today().is_valid());
        let damaged = CalendarDate {
            day: 31,
            month: 11,
            ..today()
        };
        assert!(!damaged.is_valid());
        let damaged_time = today().with_time(Some(TimeOfDay {
            hour: 25,
            minute: 0,
        }));
        assert!(!damaged_time.is_valid());
    }

    #[test]
    fn dates_are_written_in_iso_form() {
        assert_eq!(day(2026, 1, 2).to_string(), "2026-01-02");
        assert_eq!(at(day(987, 1, 2), 7, 5).to_string(), "0987-01-02 07:05");
    }

    #[test]
    fn dates_are_ordered_chronologically() {
        assert!(day(2026, 11, 18) < day(2026, 12, 1));
        assert!(day(2026, 12, 31) < day(2027, 1, 1));
        assert!(today() < at(today(), 0, 0), "the whole day first");
        assert!(at(today(), 9, 0) < at(today(), 17, 0));
    }

    #[test]
    fn days_near_today_are_named() {
        assert_eq!(today().label(today()), "Today");
        assert_eq!(day(2026, 11, 19).label(today()), "Tomorrow");
        assert_eq!(day(2026, 11, 17).label(today()), "Yesterday");
        assert_eq!(day(2026, 12, 25).label(today()), "Dec 25");
        assert_eq!(day(2027, 1, 2).label(today()), "Jan 2, 2027");
        assert_eq!(
            day(2026, 12, 31).label(day(2027, 1, 1)),
            "Yesterday",
            "across a new year"
        );
    }

    #[test]
    fn times_are_labeled_on_a_twelve_hour_clock() {
        assert_eq!(at(today(), 17, 0).label(today()), "Today at 5:00 PM");
        assert_eq!(at(today(), 0, 5).label(today()), "Today at 12:05 AM");
        assert_eq!(at(today(), 12, 30).label(today()), "Today at 12:30 PM");
        assert_eq!(
            at(day(2026, 12, 25), 9, 0).label(today()),
            "Dec 25 at 9:00 AM"
        );
    }

    #[test]
    fn named_days_are_read() {
        assert_eq!(parse("today"), Some(today()));
        assert_eq!(parse("Tomorrow"), Some(day(2026, 11, 19)));
        assert_eq!(parse("  yesterday "), Some(day(2026, 11, 17)));
    }

    #[test]
    fn weekdays_are_the_coming_ones() {
        assert_eq!(parse("friday"), Some(day(2026, 11, 20)));
        assert_eq!(
            parse("mon"),
            Some(day(2026, 11, 23)),
            "already past this week"
        );
        assert_eq!(parse("wednesday"), Some(today()), "today is one");
        assert_eq!(parse("this thurs"), Some(day(2026, 11, 19)));
        assert_eq!(parse("next wednesday"), Some(day(2026, 11, 25)));
        assert_eq!(parse("last monday"), Some(day(2026, 11, 16)));
        assert_eq!(parse("next week"), None);
    }

    #[test]
    fn days_from_now_are_read() {
        assert_eq!(parse("in 1 day"), Some(day(2026, 11, 19)));
        assert_eq!(parse("in 2 weeks"), Some(day(2026, 12, 2)));
        assert_eq!(parse("in 3 months"), Some(day(2027, 2, 18)));
        assert_eq!(parse("in 1 year"), Some(day(2027, 11, 18)));
        assert_eq!(parse("in 9999 years"), None, "past the year 9999");
        assert_eq!(parse("in two days"), None);
    }

    #[test]
    fn written_days_are_read() {
        assert_eq!(parse("dec 25"), Some(day(2026, 12, 25)));
        assert_eq!(parse("December 25th, 2027"), Some(day(2027, 12, 25)));
        assert_eq!(parse("1st march"), Some(day(2026, 3, 1)));
        assert_eq!(parse("25 sept 2027"), Some(day(2027, 9, 25)));
        assert_eq!(parse("2026-02-03"), Some(day(2026, 2, 3)));
        assert_eq!(parse("feb 30"), None);
        assert_eq!(parse("2026-2-3"), None);
        assert_eq!(parse("dec dec"), None);
        assert_eq!(
            parse("ma 3"),
            None,
            "month names have three letters at least"
        );
    }

    #[test]
    fn a_time_can_follow_the_day() {
        assert_eq!(parse("tomorrow at 5pm"), Some(at(day(2026, 11, 19), 17, 0)));
        assert_eq!(parse("friday 9:30 am"), Some(at(day(2026, 11, 20), 9, 30)));
        assert_eq!(parse("dec 25 noon"), Some(at(day(2026, 12, 25), 12, 0)));
        assert_eq!(
            parse("2026-12-25 17:00"),
            Some(at(day(2026, 12, 25), 17, 0))
        );
        assert_eq!(parse("12am"), Some(at(today(), 0, 0)));
        assert_eq!(parse("at midnight"), Some(at(today(), 0, 0)));
    }

    #[test]
    fn a_time_alone_is_today() {
        assert_eq!(parse("5pm"), Some(at(today(), 17, 0)));
        assert_eq!(parse("at 17:45"), Some(at(today(), 17, 45)));
    }

    #[test]
    fn what_is_not_a_date_is_not_read() {
        for typed in [
            "",
            "at",
            "hello",
            "13pm",
            "5",
            "25:00",
            "9:5pm",
            "tomorrow at",
            "-5pm",
        ] {
            assert_eq!(parse(typed), None, "{typed:?}");
        }
    }

    #[test]
    fn the_start_of_a_date_may_become_one() {
        for typed in [
            "",
            "d",
            "dec 2",
            "tom",
            "next fr",
            "in 2 we",
            "5:3",
            "friday at 5",
            "Dec, 2",
        ] {
            assert!(CalendarDate::may_become_a_date(typed), "{typed:?}");
        }
        for typed in ["kyoto", "zzz", "dec zz", "meeting at 5"] {
            assert!(!CalendarDate::may_become_a_date(typed), "{typed:?}");
        }
    }

    #[test]
    fn a_time_alone_is_read_and_its_label_read_back() {
        assert_eq!(TimeOfDay::parse("8am"), TimeOfDay::new(8, 0));
        assert_eq!(TimeOfDay::parse(" at 7:30 PM "), TimeOfDay::new(19, 30));
        assert_eq!(TimeOfDay::parse("noon"), TimeOfDay::new(12, 0));
        for typed in ["", "8", "tomorrow 8am", "8am tomorrow", "25:00"] {
            assert_eq!(TimeOfDay::parse(typed), None, "{typed:?}");
        }
        let evening = TimeOfDay::new(21, 5).unwrap();
        assert_eq!(TimeOfDay::parse(&evening.label()), Some(evening));
    }

    #[test]
    fn today_is_a_valid_date() {
        assert!(CalendarDate::today().is_valid());
    }
}
