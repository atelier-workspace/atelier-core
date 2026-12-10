//! Typing a value into a cell: the text shown while editing a cell, and the
//! value read back from what the user typed.
//!
//! These are rules of the app (how "1 234,50 €" becomes a number), so they
//! live in the core: every app reads typed values the same way.

use super::date_value::{date_editing_text, parse_typed_period};
use super::{DatabaseError, Property, PropertyType, PropertyValue};
use crate::dates::CalendarDate;

impl Property {
    /// The text a cell starts with when the user edits it: the value as
    /// typed, not as displayed (a number shows its raw value, `0.25` rather
    /// than `25%`). Empty for an empty cell, and for types not edited as
    /// text.
    pub fn text_for_editing(&self, value: Option<&PropertyValue>) -> String {
        match value {
            Some(
                PropertyValue::Text(text)
                | PropertyValue::Url(text)
                | PropertyValue::Email(text)
                | PropertyValue::Phone(text),
            ) => text.clone(),
            Some(PropertyValue::Number(number)) => number.to_string(),
            Some(PropertyValue::Date { start, end, .. }) => date_editing_text(*start, *end),
            _ => String::new(),
        }
    }

    /// Whether the cells of this property are edited by typing text (text,
    /// number, URL, email, phone, date).
    pub fn is_edited_as_text(&self) -> bool {
        matches!(
            self.kind,
            PropertyType::Text
                | PropertyType::Number { .. }
                | PropertyType::Url
                | PropertyType::Email
                | PropertyType::Phone
                | PropertyType::Date
        )
    }

    /// Reads what the user typed in a cell, seen from `today` for dates
    /// (`tomorrow`, `friday`). `Ok(None)` means an empty cell (blank text).
    ///
    /// Numbers are read the forgiving way: spaces, currency signs and `%`
    /// are ignored, and a lone comma is a decimal point (`"1 234,5 €"` is
    /// 1234.5); with both a comma and a point, commas group thousands
    /// (`"1,234.5"`). A number is stored as typed, whatever its display
    /// format.
    ///
    /// Dates are read like dates after `@` (`dec 25 at 5pm`), and a period
    /// puts `to` or `→` between its ends (`dec 24 to dec 28`).
    ///
    /// Fails with [`DatabaseError::ValueNotAccepted`] if the text isn't a
    /// number for a number property, or a date (or a period in order) for
    /// a date property, and [`DatabaseError::ReadOnlyProperty`] for types
    /// not edited as text.
    ///
    /// ```
    /// use atelier_core::{CalendarDate, NumberFormat, Property, PropertyType, PropertyValue};
    ///
    /// let today = CalendarDate::new(2026, 11, 27).unwrap();
    /// let price = Property::new("Price", PropertyType::Number { format: NumberFormat::default() });
    /// assert_eq!(price.value_from_text("1 234,5 €", today), Ok(Some(PropertyValue::Number(1234.5))));
    /// assert_eq!(price.value_from_text("  ", today), Ok(None));
    ///
    /// let due = Property::new("Due", PropertyType::Date);
    /// assert_eq!(
    ///     due.value_from_text("dec 25", today),
    ///     Ok(Some(PropertyValue::Date { start: CalendarDate::new(2026, 12, 25).unwrap(), end: None, reminder: None }))
    /// );
    /// ```
    pub fn value_from_text(
        &self,
        typed_text: &str,
        today: CalendarDate,
    ) -> Result<Option<PropertyValue>, DatabaseError> {
        let trimmed = typed_text.trim();
        if trimmed.is_empty() && self.is_edited_as_text() {
            return Ok(None);
        }
        let value = match self.kind {
            PropertyType::Text => PropertyValue::Text(trimmed.to_string()),
            PropertyType::Url => PropertyValue::Url(trimmed.to_string()),
            PropertyType::Email => PropertyValue::Email(trimmed.to_string()),
            PropertyType::Phone => PropertyValue::Phone(trimmed.to_string()),
            PropertyType::Number { .. } => PropertyValue::Number(
                parse_typed_number(trimmed).ok_or(DatabaseError::ValueNotAccepted(self.id))?,
            ),
            PropertyType::Date => {
                let (start, end) = parse_typed_period(trimmed, today)
                    .ok_or(DatabaseError::ValueNotAccepted(self.id))?;
                PropertyValue::Date {
                    start,
                    end,
                    reminder: None,
                }
            }
            _ => return Err(DatabaseError::ReadOnlyProperty(self.id)),
        };
        Ok(Some(value))
    }
}

/// Reads a typed number (see [`Property::value_from_text`]). `None` if it
/// isn't a finite number.
fn parse_typed_number(typed_text: &str) -> Option<f64> {
    let kept: String = typed_text
        .chars()
        .filter(|character| {
            character.is_ascii_digit() || matches!(character, '.' | ',' | '-' | 'e' | 'E')
        })
        .collect();
    let normalized = if kept.contains('.') {
        kept.replace(',', "")
    } else {
        kept.replace(',', ".")
    };
    normalized
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::NumberFormat;

    /// A Friday.
    fn today() -> CalendarDate {
        CalendarDate::new(2026, 11, 27).unwrap()
    }

    fn number_property() -> Property {
        Property::new(
            "Price",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
    }

    #[test]
    fn typed_numbers_are_read_in_french_and_english_styles() {
        let price = number_property();
        for (typed, expected) in [
            ("42", 42.0),
            ("-3.5", -3.5),
            ("3,5", 3.5),
            ("1 234,50 €", 1234.5),
            ("$1,234.50", 1234.5),
            ("25%", 25.0),
            ("1e3", 1000.0),
        ] {
            assert_eq!(
                price.value_from_text(typed, today()),
                Ok(Some(PropertyValue::Number(expected))),
                "{typed}"
            );
        }
    }

    #[test]
    fn text_that_is_not_a_number_is_refused() {
        let price = number_property();
        assert_eq!(
            price.value_from_text("cheap", today()),
            Err(DatabaseError::ValueNotAccepted(price.id))
        );
        assert_eq!(
            price.value_from_text("1e999", today()),
            Err(DatabaseError::ValueNotAccepted(price.id))
        );
    }

    #[test]
    fn blank_text_empties_the_cell() {
        let author = Property::new("Author", PropertyType::Text);
        assert_eq!(author.value_from_text("   ", today()), Ok(None));
        assert_eq!(
            author.value_from_text("  Jane Austen ", today()),
            Ok(Some(PropertyValue::Text("Jane Austen".into())))
        );
    }

    #[test]
    fn types_not_edited_as_text_are_refused() {
        let owned = Property::new("Owned", PropertyType::Checkbox);
        assert!(!owned.is_edited_as_text());
        assert_eq!(
            owned.value_from_text("yes", today()),
            Err(DatabaseError::ReadOnlyProperty(owned.id))
        );
    }

    #[test]
    fn editing_starts_from_the_raw_value() {
        let price = number_property();
        assert_eq!(
            price.text_for_editing(Some(&PropertyValue::Number(0.25))),
            "0.25"
        );
        assert_eq!(price.text_for_editing(None), "");
        let url = Property::new("Link", PropertyType::Url);
        assert_eq!(
            url.text_for_editing(Some(&PropertyValue::Url("atelier.app".into()))),
            "atelier.app"
        );
    }

    #[test]
    fn dates_and_periods_are_typed_and_edited_as_text() {
        let due = Property::new("Due", PropertyType::Date);
        assert!(due.is_edited_as_text());
        let holidays = PropertyValue::Date {
            start: CalendarDate::new(2026, 12, 24).unwrap(),
            end: CalendarDate::new(2026, 12, 28),
            reminder: None,
        };
        assert_eq!(
            due.value_from_text("Dec 24 to Dec 28", today()),
            Ok(Some(holidays.clone()))
        );
        assert_eq!(
            due.text_for_editing(Some(&holidays)),
            "2026-12-24 → 2026-12-28"
        );
        assert_eq!(
            due.value_from_text("someday", today()),
            Err(DatabaseError::ValueNotAccepted(due.id))
        );
        assert_eq!(due.value_from_text(" ", today()), Ok(None));
    }

    #[test]
    fn a_date_property_refuses_a_period_out_of_order() {
        let backwards = PropertyValue::Date {
            start: CalendarDate::new(2026, 12, 28).unwrap(),
            end: CalendarDate::new(2026, 12, 24),
            reminder: None,
        };
        assert!(!PropertyType::Date.accepts(&backwards));
        assert!(!PropertyType::Text.accepts(&backwards));
    }
}
