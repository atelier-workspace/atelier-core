//! A database's cells as text, and as a CSV file.
//!
//! The CSV file holds every row and every property of a database, in the
//! database's own order (not a view's), for spreadsheets: UTF-8 with a
//! byte order mark (so Excel and Numbers read accents right), lines ending
//! in CRLF, fields quoted when they need it (RFC 4180).

use crate::database::{Property, PropertyType, PropertyValue};
use crate::dates::CalendarDate;

/// Whether a value is written for a spreadsheet (raw numbers, "Yes" and
/// "No") or for a reader (numbers in their display format).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ValueStyle {
    /// For a CSV file.
    Spreadsheet,
    /// For a Markdown or HTML table.
    Reading,
}

/// Whether the property's cells are exported. The created and last edited
/// times are computed from dates the workspace doesn't keep yet: left out.
pub(super) fn is_exported(property: &Property) -> bool {
    !matches!(
        property.kind,
        PropertyType::CreatedTime | PropertyType::LastEditedTime
    )
}

/// A cell's value as text; empty for an empty cell. Options are written by
/// name (several joined with `, `), dates in ISO form (`2026-12-24 →
/// 2026-12-28` for a period).
pub(super) fn value_text(
    property: &Property,
    value: Option<&PropertyValue>,
    style: ValueStyle,
) -> String {
    let Some(value) = value else {
        return match (&property.kind, style) {
            (PropertyType::Checkbox, ValueStyle::Spreadsheet) => "No".to_string(),
            _ => String::new(),
        };
    };
    match value {
        PropertyValue::Text(text)
        | PropertyValue::Url(text)
        | PropertyValue::Email(text)
        | PropertyValue::Phone(text) => text.clone(),
        PropertyValue::Number(number) => match (&property.kind, style) {
            (PropertyType::Number { format }, ValueStyle::Reading) => format.display(*number),
            _ => number.to_string(),
        },
        PropertyValue::Select(option) | PropertyValue::Status(option) => {
            option_name(&property.kind, *option).unwrap_or_default()
        }
        PropertyValue::MultiSelect(options) => options
            .iter()
            .filter_map(|option| option_name(&property.kind, *option))
            .collect::<Vec<_>>()
            .join(", "),
        PropertyValue::Checkbox(true) => "Yes".to_string(),
        PropertyValue::Checkbox(false) => "No".to_string(),
        PropertyValue::Date { start, end, .. } => date_text(*start, *end),
    }
}

/// `2026-12-25`, or `2026-12-24 → 2026-12-28` for a period.
pub(super) fn date_text(start: CalendarDate, end: Option<CalendarDate>) -> String {
    match end {
        Some(end) => format!("{start} → {end}"),
        None => start.to_string(),
    }
}

/// The name of the option `option` of a select, multi-select or status
/// property.
pub(super) fn option_name(
    kind: &PropertyType,
    option: crate::ids::SelectOptionId,
) -> Option<String> {
    match kind {
        PropertyType::Select { options } | PropertyType::MultiSelect { options } => options
            .iter()
            .find(|candidate| candidate.id == option)
            .map(|found| found.name.clone()),
        PropertyType::Status { options } => options
            .iter()
            .find(|candidate| candidate.option.id == option)
            .map(|found| found.option.name.clone()),
        _ => None,
    }
}

/// The byte order mark a CSV file starts with.
pub(super) const CSV_BYTE_ORDER_MARK: &str = "\u{feff}";

/// A CSV file: a byte order mark, then each row (the header first) as
/// fields separated by commas, each line ended by CRLF.
pub(super) fn csv_file(rows: &[Vec<String>]) -> String {
    let mut file = String::from(CSV_BYTE_ORDER_MARK);
    for row in rows {
        let fields: Vec<String> = row.iter().map(|field| csv_field(field)).collect();
        file.push_str(&fields.join(","));
        file.push_str("\r\n");
    }
    file
}

/// One field: quoted (its quotes doubled) when it holds a comma, a quote,
/// a line break, or spaces at an end that a spreadsheet would drop.
fn csv_field(field: &str) -> String {
    let needs_quotes =
        field.contains([',', '"', '\n', '\r']) || field.starts_with(' ') || field.ends_with(' ');
    if needs_quotes {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{NumberFormat, OptionColor, SelectOption};

    #[test]
    fn fields_are_quoted_only_when_needed() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a, b"), "\"a, b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_field(" padded"), "\" padded\"");
        assert_eq!(csv_field(""), "");
    }

    #[test]
    fn a_csv_file_starts_with_a_byte_order_mark_and_ends_lines_with_crlf() {
        let file = csv_file(&[
            vec!["Name".to_string(), "Tags".to_string()],
            vec!["Dune".to_string(), "sf, classic".to_string()],
        ]);
        assert_eq!(file, "\u{feff}Name,Tags\r\nDune,\"sf, classic\"\r\n");
    }

    #[test]
    fn values_read_as_text() {
        let tags = SelectOption::new("sf", OptionColor::Blue);
        let classic = SelectOption::new("classic", OptionColor::Red);
        let tag_ids = vec![tags.id, classic.id];
        let property = Property::new(
            "Tags",
            PropertyType::MultiSelect {
                options: vec![tags, classic],
            },
        );
        assert_eq!(
            value_text(
                &property,
                Some(&PropertyValue::MultiSelect(tag_ids)),
                ValueStyle::Reading
            ),
            "sf, classic"
        );
        let price = Property::new(
            "Price",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        );
        assert_eq!(
            value_text(
                &price,
                Some(&PropertyValue::Number(12.5)),
                ValueStyle::Spreadsheet
            ),
            "12.5"
        );
        let done = Property::new("Done", PropertyType::Checkbox);
        assert_eq!(value_text(&done, None, ValueStyle::Spreadsheet), "No");
        assert_eq!(value_text(&done, None, ValueStyle::Reading), "");
        let due = Property::new("Due", PropertyType::Date);
        let start = CalendarDate::new(2026, 12, 24).unwrap();
        let end = CalendarDate::new(2026, 12, 28).unwrap();
        assert_eq!(
            value_text(
                &due,
                Some(&PropertyValue::Date {
                    start,
                    end: Some(end),
                    reminder: None
                }),
                ValueStyle::Reading
            ),
            "2026-12-24 → 2026-12-28"
        );
    }
}
