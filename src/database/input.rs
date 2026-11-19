//! Typing a value into a cell: the text shown while editing a cell, and the
//! value read back from what the user typed.
//!
//! These are rules of the app (how "1 234,50 €" becomes a number), so they
//! live in the core: every app reads typed values the same way.

use super::{DatabaseError, Property, PropertyType, PropertyValue};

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
            _ => String::new(),
        }
    }

    /// Whether the cells of this property are edited by typing text (text,
    /// number, URL, email, phone).
    pub fn is_edited_as_text(&self) -> bool {
        matches!(
            self.kind,
            PropertyType::Text
                | PropertyType::Number { .. }
                | PropertyType::Url
                | PropertyType::Email
                | PropertyType::Phone
        )
    }

    /// Reads what the user typed in a cell. `Ok(None)` means an empty cell
    /// (blank text).
    ///
    /// Numbers are read the forgiving way: spaces, currency signs and `%`
    /// are ignored, and a lone comma is a decimal point (`"1 234,5 €"` is
    /// 1234.5); with both a comma and a point, commas group thousands
    /// (`"1,234.5"`). A number is stored as typed, whatever its display
    /// format.
    ///
    /// Fails with [`DatabaseError::ValueNotAccepted`] if the text isn't a
    /// number for a number property, and [`DatabaseError::ReadOnlyProperty`]
    /// for types not edited as text.
    ///
    /// ```
    /// use atelier_core::{NumberFormat, Property, PropertyType, PropertyValue};
    ///
    /// let price = Property::new("Price", PropertyType::Number { format: NumberFormat::default() });
    /// assert_eq!(price.value_from_text("1 234,5 €"), Ok(Some(PropertyValue::Number(1234.5))));
    /// assert_eq!(price.value_from_text("  "), Ok(None));
    /// ```
    pub fn value_from_text(
        &self,
        typed_text: &str,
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
                price.value_from_text(typed),
                Ok(Some(PropertyValue::Number(expected))),
                "{typed}"
            );
        }
    }

    #[test]
    fn text_that_is_not_a_number_is_refused() {
        let price = number_property();
        assert_eq!(
            price.value_from_text("cheap"),
            Err(DatabaseError::ValueNotAccepted(price.id))
        );
        assert_eq!(
            price.value_from_text("1e999"),
            Err(DatabaseError::ValueNotAccepted(price.id))
        );
    }

    #[test]
    fn blank_text_empties_the_cell() {
        let author = Property::new("Author", PropertyType::Text);
        assert_eq!(author.value_from_text("   "), Ok(None));
        assert_eq!(
            author.value_from_text("  Jane Austen "),
            Ok(Some(PropertyValue::Text("Jane Austen".into())))
        );
    }

    #[test]
    fn types_not_edited_as_text_are_refused() {
        let owned = Property::new("Owned", PropertyType::Checkbox);
        assert!(!owned.is_edited_as_text());
        assert_eq!(
            owned.value_from_text("yes"),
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
}
