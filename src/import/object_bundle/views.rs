//! The views of a list of objects, read as the views of a database.
//!
//! Each view keeps its name, its columns (shown or hidden, order, widths),
//! its sorts and its filters, with the closest layout: a board stays a
//! board, a gallery a gallery, and the others become tables.

use serde_json::Value;

use super::super::{ImportedColumn, ImportedDatabase, ImportedLayout, ImportedView};
use super::markup::text_of;
use crate::database::{DateTarget, FilterCondition, PropertyType, SortDirection};
use crate::ids::SelectOptionId;

/// The views written in a list block, for `database`.
pub(super) fn read(
    written: &Value,
    database: &ImportedDatabase,
    notes: &mut Vec<String>,
) -> Vec<ImportedView> {
    let views = written.as_array().into_iter().flatten();
    views.map(|view| view_of(view, database, notes)).collect()
}

/// The column showing the property called `name`.
fn column_of(name: &str, database: &ImportedDatabase) -> Option<ImportedColumn> {
    if name == database.title_name {
        return Some(ImportedColumn::Title);
    }
    let properties = &database.properties;
    let place = properties.iter().position(|property| property.name == name);
    place.map(ImportedColumn::Property)
}

fn view_of(view: &Value, database: &ImportedDatabase, notes: &mut Vec<String>) -> ImportedView {
    let property_of = |name: &str| match column_of(name, database) {
        Some(ImportedColumn::Property(place)) => Some(place),
        _ => None,
    };
    let layout = match text_of(&view["type"]) {
        "" | "table" => ImportedLayout::Table,
        "gallery" => ImportedLayout::Gallery,
        "kanban" => ImportedLayout::Board {
            group_by: property_of(text_of(&view["group_by"])),
        },
        _ => {
            note(notes, "list, calendar and graph views became tables");
            ImportedLayout::Table
        }
    };

    let mut sorts = Vec::new();
    for sort in view["sorts"].as_array().into_iter().flatten() {
        let direction = match text_of(&sort["direction"]) {
            "desc" => SortDirection::Descending,
            _ => SortDirection::Ascending,
        };
        match column_of(text_of(&sort["property"]), database) {
            Some(column) => sorts.push((column, direction)),
            None => note(notes, "a sort on what isn't a column was left out"),
        }
    }

    let mut filters = Vec::new();
    for filter in view["filters"].as_array().into_iter().flatten() {
        read_filter(filter, database, &mut filters, notes);
    }

    // A view shows the columns it lists and no other.
    let mut column_widths = Vec::new();
    let mut order = Vec::new();
    let mut shown = Vec::new();
    for listed in view["columns"].as_array().into_iter().flatten() {
        let Some(column) = column_of(text_of(&listed["property"]), database) else {
            continue;
        };
        if let Some(width) = listed["width"].as_f64() {
            column_widths.push((column, width as f32));
        }
        if let ImportedColumn::Property(place) = column {
            order.push(place);
            if listed["hidden"] != true {
                shown.push(place);
            }
        }
    }
    let every = 0..database.properties.len();
    let hidden = match view["columns"].is_array() {
        true => every
            .clone()
            .filter(|place| !shown.contains(place))
            .collect(),
        false => Vec::new(),
    };
    let unlisted: Vec<usize> = every.filter(|place| !order.contains(place)).collect();
    order.extend(unlisted);

    ImportedView {
        name: Some(text_of(&view["name"]).to_string()).filter(|name| !name.is_empty()),
        layout,
        sorts,
        filters,
        column_widths,
        hidden,
        order,
    }
}

/// Adds a filter to a view's. A group of filters all to pass is opened; a
/// group of which one is enough can't be kept.
fn read_filter(
    filter: &Value,
    database: &ImportedDatabase,
    filters: &mut Vec<(ImportedColumn, FilterCondition)>,
    notes: &mut Vec<String>,
) {
    if filter["filters"].is_array() {
        if filter["operator"] == "or" {
            note(notes, "filters joined by “or” were left out");
            return;
        }
        for child in filter["filters"].as_array().into_iter().flatten() {
            read_filter(child, database, filters, notes);
        }
        return;
    }
    let column = column_of(text_of(&filter["property"]), database);
    let condition = column.and_then(|column| {
        let kind = match column {
            ImportedColumn::Title => &PropertyType::Title,
            ImportedColumn::Property(place) => &database.properties[place].kind,
        };
        condition_of(filter, kind)
    });
    match column.zip(condition) {
        Some(read) => filters.push(read),
        None => note(notes, "a filter Atelier doesn't have was left out"),
    }
}

/// The Atelier condition of a filter on a property of this type.
fn condition_of(filter: &Value, kind: &PropertyType) -> Option<FilterCondition> {
    let condition = text_of(&filter["condition"]);
    match condition {
        "empty" => return Some(FilterCondition::IsEmpty),
        "not_empty" => return Some(FilterCondition::IsNotEmpty),
        _ => {}
    }
    let value = &filter["value"];
    let read = match kind {
        PropertyType::Checkbox => {
            let ticked = value.as_bool()?;
            match condition {
                "equal" => FilterCondition::IsChecked(ticked),
                "not_equal" => FilterCondition::IsChecked(!ticked),
                _ => return None,
            }
        }
        PropertyType::Number { .. } => {
            let number = Some(value.as_f64()?);
            match condition {
                "equal" => FilterCondition::NumberEquals(number),
                "greater" => FilterCondition::NumberGreaterThan(number),
                "less" => FilterCondition::NumberLessThan(number),
                _ => return None,
            }
        }
        // Only days said relative to today are kept.
        PropertyType::Date => {
            let day = Some(match text_of(&filter["date_preset"]) {
                "today" => DateTarget::Today,
                "tomorrow" => DateTarget::Tomorrow,
                "yesterday" => DateTarget::Yesterday,
                _ => return None,
            });
            match condition {
                "equal" | "in" => FilterCondition::DateIs(day),
                "less" => FilterCondition::DateBefore(day),
                "greater" => FilterCondition::DateAfter(day),
                "less_or_equal" => FilterCondition::DateOnOrBefore(day),
                "greater_or_equal" => FilterCondition::DateOnOrAfter(day),
                _ => return None,
            }
        }
        PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
            let ids = options.iter().map(|option| (&option.name, option.id));
            options_condition(condition, value, ids)?
        }
        PropertyType::Status { options } => {
            let ids = options.iter().map(|s| (&s.option.name, s.option.id));
            options_condition(condition, value, ids)?
        }
        _ => {
            let text = value.as_str()?.to_string();
            match condition {
                "equal" => FilterCondition::TextIs(text),
                "contains" => FilterCondition::TextContains(text),
                "not_contains" => FilterCondition::TextDoesNotContain(text),
                _ => return None,
            }
        }
    };
    Some(read)
}

/// A condition on chosen options, given by their names.
fn options_condition<'a>(
    condition: &str,
    value: &Value,
    options: impl Iterator<Item = (&'a String, SelectOptionId)>,
) -> Option<FilterCondition> {
    let wanted: Vec<&str> = match value {
        Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
        _ => value.as_str().into_iter().collect(),
    };
    let ids: Vec<SelectOptionId> = options
        .filter(|(name, _)| wanted.contains(&name.as_str()))
        .map(|(_, id)| id)
        .collect();
    // No known option would let every row through.
    if ids.is_empty() {
        return None;
    }
    match condition {
        "equal" | "in" => Some(FilterCondition::IsAnyOf(ids)),
        "not_equal" | "not_in" => Some(FilterCondition::IsNoneOf(ids)),
        _ => None,
    }
}

fn note(notes: &mut Vec<String>, note: &str) {
    if !notes.iter().any(|kept| kept == note) {
        notes.push(note.to_string());
    }
}
