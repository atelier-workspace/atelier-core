//! Layout 11 to 12: a date value can have a reminder (ADR 0054). The
//! property values go from format 2 to format 3, each date value gaining
//! "no reminder". Nothing else changes.

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::database::{PagePropertiesValues, PageProperty, Property, PropertyValue};
use crate::dates::CalendarDate;
use crate::ids::{PropertyId, SelectOptionId};
use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::storage::{PageFormatError, encode_property_values};
use crate::workspace::StoreError;

/// The format of the property values this step reads.
const OLD_FORMAT: u16 = 2;

/// A value as saved in format 2. The order of the variants is the saved
/// one: never change it.
#[derive(Serialize, Deserialize)]
enum PropertyValueV2 {
    Text(String),
    Number(f64),
    Select(SelectOptionId),
    MultiSelect(Vec<SelectOptionId>),
    Status(SelectOptionId),
    Checkbox(bool),
    Url(String),
    Email(String),
    Phone(String),
    Date {
        start: CalendarDate,
        end: Option<CalendarDate>,
    },
}

/// One value of a page as saved in format 2. The property snapshot hasn't
/// changed since; the pinned bytes of the tests would catch it.
#[derive(Serialize, Deserialize)]
struct PagePropertyV2 {
    property: Property,
    value: PropertyValueV2,
    edit_order: u64,
    copied_from: Option<PropertyId>,
}

/// The values of a page as saved in format 2.
#[derive(Serialize, Deserialize)]
struct PagePropertiesValuesV2 {
    entries: Vec<PagePropertyV2>,
    next_edit_order: u64,
}

impl From<PropertyValueV2> for PropertyValue {
    fn from(old: PropertyValueV2) -> Self {
        match old {
            PropertyValueV2::Text(text) => Self::Text(text),
            PropertyValueV2::Number(number) => Self::Number(number),
            PropertyValueV2::Select(option) => Self::Select(option),
            PropertyValueV2::MultiSelect(options) => Self::MultiSelect(options),
            PropertyValueV2::Status(option) => Self::Status(option),
            PropertyValueV2::Checkbox(ticked) => Self::Checkbox(ticked),
            PropertyValueV2::Url(url) => Self::Url(url),
            PropertyValueV2::Email(email) => Self::Email(email),
            PropertyValueV2::Phone(phone) => Self::Phone(phone),
            PropertyValueV2::Date { start, end } => Self::Date {
                start,
                end,
                reminder: None,
            },
        }
    }
}

/// The values in `bytes`, saved in format 2, as bytes of the current
/// format. `None` if they aren't whole format 2 values.
fn upgraded(bytes: &[u8]) -> Option<Vec<u8>> {
    let (version, values) = bytes.split_first_chunk::<2>()?;
    if u16::from_le_bytes(*version) != OLD_FORMAT {
        return None;
    }
    let (old, extra) = postcard::take_from_bytes::<PagePropertiesValuesV2>(values).ok()?;
    if !extra.is_empty() {
        return None;
    }
    let entries = old
        .entries
        .into_iter()
        .map(|entry| PageProperty {
            property: entry.property,
            value: entry.value.into(),
            edit_order: entry.edit_order,
            copied_from: entry.copied_from,
        })
        .collect();
    let values = PagePropertiesValues::from_saved_parts(entries, old.next_edit_order);
    Some(encode_property_values(&values))
}

/// Rewrites every page's property values in format 3.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let rows: Vec<(Vec<u8>, Vec<u8>)> = transaction
        .prepare("SELECT id, property_values FROM page_properties_values")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        })
        .map_err(database_error)?;
    let mut update = transaction
        .prepare("UPDATE page_properties_values SET property_values = ?2 WHERE id = ?1")
        .map_err(database_error)?;
    for (id, bytes) in rows {
        let new_bytes = upgraded(&bytes).ok_or_else(|| match document_id_from_bytes(&id) {
            Ok(page) => StoreError::DamagedPage(
                page,
                PageFormatError::Damaged("unreadable property values".to_string()),
            ),
            Err(error) => error,
        })?;
        update
            .execute(params![id, new_bytes])
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::PropertyType;
    use crate::storage::decode_property_values;

    #[test]
    fn values_of_format_2_gain_no_reminder_and_keep_everything_else() {
        let due = Property::new("Due", PropertyType::Date);
        let note = Property::new("Note", PropertyType::Text);
        let start = CalendarDate::new(2026, 12, 24).unwrap();
        let end = CalendarDate::new(2026, 12, 28);
        let old = PagePropertiesValuesV2 {
            entries: vec![
                PagePropertyV2 {
                    property: due.clone(),
                    value: PropertyValueV2::Date { start, end },
                    edit_order: 0,
                    copied_from: None,
                },
                PagePropertyV2 {
                    property: note.clone(),
                    value: PropertyValueV2::Text("Great".to_string()),
                    edit_order: 1,
                    copied_from: Some(due.id),
                },
            ],
            next_edit_order: 2,
        };
        let mut bytes = OLD_FORMAT.to_le_bytes().to_vec();
        bytes.extend(postcard::to_allocvec(&old).unwrap());

        let values = decode_property_values(&upgraded(&bytes).unwrap()).unwrap();
        let entries = values.entries();
        assert_eq!(
            entries[0].value,
            PropertyValue::Date {
                start,
                end,
                reminder: None
            }
        );
        assert_eq!(entries[1].value, PropertyValue::Text("Great".to_string()));
        assert_eq!(entries[1].copied_from, Some(due.id));
        assert_eq!(upgraded(&bytes[..bytes.len() - 1]), None);
    }
}
