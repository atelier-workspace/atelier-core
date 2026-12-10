//! The value a page of a database holds for one property.

use serde::{Deserialize, Serialize};

use crate::dates::{CalendarDate, Reminder, TextDate};
use crate::ids::SelectOptionId;

/// The value of one property, in one page of a database.
///
/// There is one variant per property type that stores something. The title,
/// the created time and the last edited time are not here: the title is the
/// page's own title, and both times are read from the page itself.
///
/// A page with no value for a property simply has no `PropertyValue` for it:
/// the cell is empty.
///
/// `PartialEq` but not `Eq`: a number can be `NaN`, which is not equal to
/// itself. The database refuses non-finite numbers anyway (see
/// [`PropertyType::accepts`](super::PropertyType::accepts)).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PropertyValue {
    /// Free text.
    Text(String),
    /// A number. How it is displayed (decimals, percent, currency) is a
    /// setting of the property, not part of the value.
    Number(f64),
    /// One option of a select property.
    Select(SelectOptionId),
    /// Several options of a multi-select property, in the order they were
    /// added.
    MultiSelect(Vec<SelectOptionId>),
    /// One option of a status property.
    Status(SelectOptionId),
    /// Whether the box is ticked.
    Checkbox(bool),
    /// A web address, as typed.
    Url(String),
    /// An email address, as typed.
    Email(String),
    /// A phone number, as typed.
    Phone(String),
    /// A day, or a period from `start` to `end` (never before `start`),
    /// each with a time of day or not. Added last: the saved values keep
    /// the other variants' numbers.
    Date {
        /// The day, or the first day of the period.
        start: CalendarDate,
        /// The last day of a period; `None` for a single day.
        end: Option<CalendarDate>,
        /// When to be reminded of it, `None` for no reminder.
        reminder: Option<Reminder>,
    },
}

impl From<TextDate> for PropertyValue {
    fn from(date: TextDate) -> Self {
        Self::Date {
            start: date.start,
            end: date.end,
            reminder: date.reminder,
        }
    }
}

impl PropertyValue {
    /// The day or period of a date value, with its reminder.
    pub fn date(&self) -> Option<TextDate> {
        match *self {
            Self::Date {
                start,
                end,
                reminder,
            } => Some(TextDate {
                start,
                end,
                reminder,
            }),
            _ => None,
        }
    }

    /// Whether the cell shows nothing, for the "is empty" filter.
    ///
    /// Empty text and an empty multi-select are empty. A number, an option
    /// and a checkbox always show something: an unticked box is a real
    /// answer ("no"), not a missing one.
    pub fn is_empty(&self) -> bool {
        match self {
            PropertyValue::Text(text)
            | PropertyValue::Url(text)
            | PropertyValue::Email(text)
            | PropertyValue::Phone(text) => text.trim().is_empty(),
            PropertyValue::MultiSelect(options) => options.is_empty(),
            PropertyValue::Number(_)
            | PropertyValue::Select(_)
            | PropertyValue::Status(_)
            | PropertyValue::Checkbox(_)
            | PropertyValue::Date { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_text_is_empty() {
        for text_value in [
            PropertyValue::Text(String::new()),
            PropertyValue::Url("  ".to_string()),
            PropertyValue::Email(String::new()),
            PropertyValue::Phone(String::new()),
        ] {
            assert!(text_value.is_empty(), "{text_value:?}");
        }
        assert!(!PropertyValue::Text("Dune".to_string()).is_empty());
    }

    #[test]
    fn multi_select_is_empty_without_options() {
        assert!(PropertyValue::MultiSelect(Vec::new()).is_empty());
        assert!(!PropertyValue::MultiSelect(vec![SelectOptionId::new()]).is_empty());
    }

    #[test]
    fn numbers_options_and_checkboxes_are_never_empty() {
        for value in [
            PropertyValue::Number(0.0),
            PropertyValue::Select(SelectOptionId::new()),
            PropertyValue::Status(SelectOptionId::new()),
            PropertyValue::Checkbox(false),
        ] {
            assert!(!value.is_empty(), "{value:?}");
        }
    }
}
