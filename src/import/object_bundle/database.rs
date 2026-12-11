//! The databases of a bundle: one per type of object that has properties of
//! its own, with the objects of that type as rows.
//!
//! - The columns are the properties the type shows, then those its objects
//!   have on top.
//! - What the app keeps about an object for itself (authors, layout, dates of
//!   change) isn't a column.
//! - A property holding other objects becomes text, their names; one holding
//!   files puts them at the top of the row's page.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use super::super::page_content::date_of;
use super::super::{ExportFiles, ImportedDatabase, ImportedProperty, ImportedRow};
use super::markup::text_of;
use crate::database::{
    NumberFormat, OptionColor, PropertyType, PropertyValue, SelectOption, StatusGroup, StatusOption,
};
use crate::dates::CalendarDate;
use crate::ids::SelectOptionId;

/// The internal keys of the properties that don't become columns.
const SYSTEM_KEYS: &[&str] = &[
    "addedDate",
    "backlinks",
    "createdDate",
    "createdInContext",
    "createdInContextRef",
    "creator",
    "fileExt",
    "fileMimeType",
    "headerRelationsLayout",
    "heightInPixels",
    "id",
    "imageKind",
    "importType",
    "isArchived",
    "isFavorite",
    "isHidden",
    "isHiddenDiscovery",
    "lastModifiedBy",
    "lastModifiedDate",
    "lastOpenedDate",
    "layout",
    "layoutAlign",
    "layoutWidth",
    "links",
    "name",
    "origin",
    "pageCover",
    "resolvedLayout",
    "revision",
    "setOf",
    "sizeInBytes",
    "sourceObject",
    "spaceId",
    "type",
    "widthInPixels",
];

/// What the app keeps by itself that is a column all the same when the
/// type's listing shows it, by name and internal key.
const SHOWN_WHEN_LISTED: [(&str, &str); 2] =
    [("Creation date", "createdDate"), ("Created by", "creator")];

/// The properties of the whole bundle, by the name objects give them.
#[derive(Default)]
pub(super) struct Dictionary(HashMap<String, Value>);

impl Dictionary {
    /// Reads the bundle's list of properties.
    pub fn new(written: &Value) -> Self {
        let entries = written["properties"].as_array().into_iter().flatten();
        Dictionary(
            entries
                .map(|entry| (text_of(&entry["property"]).to_string(), entry.clone()))
                .collect(),
        )
    }

    /// Whether the property called `name` is one the app keeps for itself.
    pub fn is_system(&self, name: &str) -> bool {
        let key = self
            .0
            .get(name)
            .map(|entry| text_of(&entry["internal_key"]));
        SYSTEM_KEYS.contains(&key.unwrap_or(name))
            || matches!(name, "Name" | "Creation date" | "Archived")
    }

    fn entry(&self, name: &str) -> &Value {
        self.0.get(name).unwrap_or(&Value::Null)
    }
}

/// Whether a property's value says nothing.
pub(super) fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

/// What reading a database needs besides its rows.
pub(super) struct Surroundings<'a> {
    pub export: &'a ExportFiles,
    pub dictionary: &'a Dictionary,
    /// The name of every object of the bundle, by id.
    pub names: &'a HashMap<String, String>,
    /// The path in the export of each file's content, by the file's id.
    pub files: &'a HashMap<String, String>,
}

/// A property being built.
struct Column {
    name: String,
    kind: PropertyType,
    /// The options of a choice, by name.
    options: HashMap<String, SelectOptionId>,
}

/// The database of a type: `definitions` are the properties the type lists,
/// `rows` each row's place in the import's tree and its properties.
pub(super) fn read(
    definitions: &[Value],
    listed: &HashSet<&str>,
    rows: &[(usize, Map<String, Value>)],
    around: &Surroundings,
) -> ImportedDatabase {
    let mut notes = Vec::new();
    // Each column's name and format, in order.
    let mut wanted: Vec<(&str, &str)> = definitions
        .iter()
        .filter(|property| property["section"] != "hidden")
        .filter(|property| {
            let key = text_of(&property["internal_key"]);
            let kept = SHOWN_WHEN_LISTED.iter().any(|&(_, shown)| shown == key);
            kept || !SYSTEM_KEYS.contains(&key)
        })
        .map(|property| (text_of(&property["property"]), text_of(&property["format"])))
        .collect();
    for (_, properties) in rows {
        for (name, value) in properties {
            let known = wanted.iter().any(|(kept, _)| kept == name);
            if !known && !is_empty(value) {
                wanted.push((name, text_of(&around.dictionary.entry(name)["format"])));
            }
        }
    }
    wanted.retain(|(name, _)| {
        let shown = SHOWN_WHEN_LISTED.iter().any(|(kept, _)| kept == name);
        let column = match shown {
            true => listed.contains(name),
            false => !around.dictionary.is_system(name),
        };
        !name.is_empty() && column
    });

    // Files aren't a column: they go on the row's page.
    let (file_properties, wanted): (Vec<_>, Vec<_>) = wanted
        .into_iter()
        .partition(|(_, format)| *format == "files");
    let columns: Vec<Column> = wanted
        .into_iter()
        .map(|(name, format)| column_of(name, format, rows, around.dictionary))
        .collect();

    let imported_rows = rows
        .iter()
        .map(|(document, properties)| {
            let values = columns
                .iter()
                .enumerate()
                .filter_map(|(place, column)| {
                    let written = properties.get(&column.name)?;
                    if is_empty(written) {
                        return None;
                    }
                    let value = value_of(column, written, around);
                    if value.is_none() {
                        note(&mut notes, "a value that couldn't be read was left out");
                    }
                    Some((place, value?))
                })
                .collect();
            let mut files = Vec::new();
            for (name, _) in &file_properties {
                for id in properties.get(*name).map(items).unwrap_or_default() {
                    match around.files.get(id).filter(|p| around.export.contains(p)) {
                        Some(path) => files.push(path.clone()),
                        None => note(
                            &mut notes,
                            "an image or file the export doesn't hold was left out",
                        ),
                    }
                }
            }
            ImportedRow {
                document: *document,
                values,
                files,
            }
        })
        .collect();

    // Two properties can't share a name.
    let mut names = HashSet::from(["name".to_string()]);
    let properties = columns
        .into_iter()
        .map(|column| {
            let mut name = column.name.clone();
            let mut number = 1;
            while !names.insert(name.to_lowercase()) {
                number += 1;
                name = format!("{} {number}", column.name);
            }
            ImportedProperty {
                name,
                kind: column.kind,
            }
        })
        .collect();

    ImportedDatabase {
        title_name: "Name".to_string(),
        properties,
        rows: imported_rows,
        views: Vec::new(),
        notes,
    }
}

/// The column for a property of this format.
fn column_of(
    name: &str,
    format: &str,
    rows: &[(usize, Map<String, Value>)],
    dictionary: &Dictionary,
) -> Column {
    // The options the property declares, then those only its values use.
    let mut choices: Vec<(&str, OptionColor)> = dictionary.entry(name)["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| {
            (
                text_of(&option["name"]),
                color_of(text_of(&option["color"])),
            )
        })
        .collect();
    if matches!(format, "select" | "multi_select") {
        for used in rows.iter().filter_map(|(_, p)| p.get(name)).flat_map(items) {
            if !choices.iter().any(|(kept, _)| *kept == used) {
                choices.push((used, OptionColor::Default));
            }
        }
    }
    choices.retain(|(name, _)| !name.is_empty());

    let mut options = HashMap::new();
    let mut select_options = || -> Vec<SelectOption> {
        choices
            .iter()
            .map(|(name, color)| {
                let option = SelectOption::new(*name, *color);
                options.insert(option.name.clone(), option.id);
                option
            })
            .collect()
    };
    let kind = match format {
        "number" => PropertyType::Number {
            format: NumberFormat::default(),
        },
        // The status of a task.
        "select" if dictionary.entry(name)["internal_key"] == "status" => PropertyType::Status {
            options: select_options()
                .into_iter()
                .map(|option| {
                    let group = match option.name.as_str() {
                        "Done" => StatusGroup::Complete,
                        "In Progress" => StatusGroup::InProgress,
                        _ => StatusGroup::ToDo,
                    };
                    StatusOption { option, group }
                })
                .collect(),
        },
        "select" => PropertyType::Select {
            options: select_options(),
        },
        "multi_select" => PropertyType::MultiSelect {
            options: select_options(),
        },
        "checkbox" => PropertyType::Checkbox,
        "date" => PropertyType::Date,
        "url" => PropertyType::Url,
        "email" => PropertyType::Email,
        "phone" => PropertyType::Phone,
        _ => PropertyType::Text,
    };
    Column {
        name: name.to_string(),
        kind,
        options,
    }
}

/// The value of a property that has one, `None` when it can't be read.
fn value_of(column: &Column, written: &Value, around: &Surroundings) -> Option<PropertyValue> {
    let text = || written.as_str().map(str::to_string);
    let option = |name: &str| column.options.get(name).copied();
    Some(match column.kind {
        PropertyType::Number { .. } => {
            PropertyValue::Number(written.as_f64().filter(|number| number.is_finite())?)
        }
        PropertyType::Select { .. } => PropertyValue::Select(option(items(written).first()?)?),
        PropertyType::Status { .. } => PropertyValue::Status(option(items(written).first()?)?),
        PropertyType::MultiSelect { .. } => {
            let mut chosen: Vec<SelectOptionId> =
                items(written).into_iter().filter_map(option).collect();
            chosen.dedup();
            PropertyValue::MultiSelect(chosen)
        }
        PropertyType::Checkbox => PropertyValue::Checkbox(written.as_bool()?),
        PropertyType::Date => PropertyValue::Date {
            start: day_of(written.as_str()?)?,
            end: None,
            reminder: None,
        },
        PropertyType::Url => PropertyValue::Url(text()?),
        PropertyType::Email => PropertyValue::Email(text()?),
        PropertyType::Phone => PropertyValue::Phone(text()?),
        _ => match written {
            Value::String(text) if !around.names.contains_key(text) => {
                PropertyValue::Text(text.clone())
            }
            Value::Number(number) => PropertyValue::Text(number.to_string()),
            // Other objects: their names.
            _ => {
                let names: Vec<&str> = items(written)
                    .into_iter()
                    .filter_map(|id| around.names.get(id).map(String::as_str))
                    .collect();
                PropertyValue::Text((!names.is_empty()).then(|| names.join(", "))?)
            }
        },
    })
}

/// The texts of a value: itself, or those of its list.
fn items(value: &Value) -> Vec<&str> {
    match value {
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => value.as_str().into_iter().collect(),
    }
}

/// The day of a date, here: an instant is read in the computer's time zone.
fn day_of(written: &str) -> Option<CalendarDate> {
    let Ok(instant) = written.parse::<Timestamp>() else {
        return date_of(written);
    };
    let day = TimeZone::system().to_datetime(instant);
    CalendarDate::new(
        day.year(),
        u8::try_from(day.month()).ok()?,
        u8::try_from(day.day()).ok()?,
    )
}

/// The Atelier colour closest to a tag colour of the bundle.
fn color_of(written: &str) -> OptionColor {
    match written {
        "grey" => OptionColor::Gray,
        "yellow" => OptionColor::Yellow,
        "orange" => OptionColor::Orange,
        "red" => OptionColor::Red,
        "pink" => OptionColor::Pink,
        "purple" => OptionColor::Purple,
        "blue" | "ice" => OptionColor::Blue,
        "teal" | "lime" => OptionColor::Green,
        _ => OptionColor::Default,
    }
}

fn note(notes: &mut Vec<String>, note: &str) {
    if !notes.iter().any(|kept| kept == note) {
        notes.push(note.to_string());
    }
}
