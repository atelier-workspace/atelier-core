//! The databases of a backup: `collab_jsons/databases/<view id>.json` holds
//! the fields, the rows and the views of a database, once per view.
//!
//! - A field of a type Atelier doesn't have becomes text, or is left out,
//!   with a note.
//! - A checklist becomes to-dos at the top of its row's page.
//! - Every view is kept, with its sorts, its filters, its hidden columns and
//!   its columns' order and widths. Calendar, list and chart views become
//!   tables.

use std::collections::{HashMap, HashSet};

use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::super::{
    ExportFiles, ImportedColumn, ImportedDatabase, ImportedLayout, ImportedProperty, ImportedRow,
    ImportedView,
};
use super::local_file;
use crate::database::{
    DateTarget, FilterCondition, NumberFormat, NumberStyle, OptionColor, PropertyType,
    PropertyValue, SelectOption, SortDirection,
};
use crate::dates::{CalendarDate, TimeOfDay};
use crate::ids::SelectOptionId;

/// The field types of a backup that Atelier tells apart.
mod field_type {
    pub const TEXT: i64 = 0;
    pub const NUMBER: i64 = 1;
    pub const DATE: i64 = 2;
    pub const SELECT: i64 = 3;
    pub const MULTI_SELECT: i64 = 4;
    pub const CHECKBOX: i64 = 5;
    pub const URL: i64 = 6;
    pub const CHECKLIST: i64 = 7;
    pub const LAST_EDITED: i64 = 8;
    pub const CREATED: i64 = 9;
    pub const RELATION: i64 = 10;
    pub const FILES: i64 = 14;
    pub const ROLLUP: i64 = 16;
    pub const CREATED_BY: i64 = 17;
}

/// A database's file.
#[derive(Deserialize)]
pub(super) struct DatabaseFile {
    pub database_id: String,
    #[serde(default)]
    fields: Vec<Field>,
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default)]
    views: Vec<DatabaseView>,
    #[serde(default)]
    pub row_metas: HashMap<String, Value>,
}

/// One column.
#[derive(Deserialize)]
struct Field {
    id: String,
    name: String,
    field_type: i64,
    #[serde(default)]
    is_primary: bool,
    /// The settings of each type the field has had, by type number.
    #[serde(default)]
    type_options: Map<String, Value>,
}

impl Field {
    /// The settings of the field's current type.
    fn options(&self) -> &Value {
        self.type_options
            .get(&self.field_type.to_string())
            .unwrap_or(&Value::Null)
    }
}

/// One row.
#[derive(Deserialize)]
pub(super) struct Row {
    pub id: String,
    #[serde(default)]
    cells: Map<String, Value>,
}

/// One view of a database.
#[derive(Default, Deserialize)]
#[serde(default)]
struct DatabaseView {
    id: String,
    name: String,
    /// 0 table, 1 board, 2 calendar, 3 chart, 4 list, 5 gallery.
    layout: i64,
    filters: Vec<Value>,
    row_orders: Vec<Reference>,
    field_orders: Vec<Reference>,
    field_settings: HashMap<String, Value>,
    sorts: Vec<Value>,
    group_settings: Vec<Value>,
}

#[derive(Deserialize)]
struct Reference {
    id: String,
}

impl DatabaseFile {
    /// The views to import: those of `wanted` it has, in that order, or
    /// else its first.
    fn views_in<'a>(&'a self, wanted: &[String]) -> Vec<&'a DatabaseView> {
        let mut views: Vec<&DatabaseView> = wanted
            .iter()
            .filter_map(|id| self.views.iter().find(|view| view.id == *id))
            .collect();
        if views.is_empty() {
            views.extend(self.views.first());
        }
        views
    }

    /// Puts the rows in the order of the view.
    pub fn order_rows(&mut self, wanted: &[String]) {
        let places: HashMap<String, usize> = self
            .views_in(wanted)
            .first()
            .into_iter()
            .flat_map(|view| &view.row_orders)
            .enumerate()
            .map(|(place, row)| (row.id.clone(), place))
            .collect();
        self.rows
            .sort_by_key(|row| places.get(&row.id).copied().unwrap_or(usize::MAX));
    }

    /// The text of the row's title.
    pub fn title_of(&self, row: &Row) -> String {
        self.fields
            .iter()
            .find(|field| field.is_primary)
            .map(|field| text_of(&row.cells, &field.id).replace(['\n', '\r'], " "))
            .unwrap_or_default()
    }

    /// The checklists of a row: each field's name and its items, ticked or
    /// not.
    pub fn checklists(&self, row: &str) -> Vec<(String, Vec<(String, bool)>)> {
        let Some(row) = self.rows.iter().find(|kept| kept.id == row) else {
            return Vec::new();
        };
        self.fields
            .iter()
            .filter(|field| field.field_type == field_type::CHECKLIST)
            .filter_map(|field| {
                let list: Value = serde_json::from_str(&text_of(&row.cells, &field.id)).ok()?;
                let ticked: HashSet<&str> = list["selected_option_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let items: Vec<(String, bool)> = list["options"]
                    .as_array()?
                    .iter()
                    .filter_map(|item| {
                        let id = item["id"].as_str().unwrap_or_default();
                        Some((item["name"].as_str()?.to_string(), ticked.contains(id)))
                    })
                    .collect();
                (!items.is_empty()).then(|| (field.name.clone(), items))
            })
            .collect()
    }
}

/// What reading a database needs besides its file.
pub(super) struct Surroundings<'a> {
    pub export: &'a ExportFiles,
    pub root: &'a str,
    /// The title of every row of the backup, for relations.
    pub row_titles: &'a HashMap<String, String>,
    /// The database's views as the index lists them, first one first.
    pub views: &'a [String],
}

/// A property being built from a field.
struct Column<'a> {
    field: &'a Field,
    kind: PropertyType,
    /// The options of a select, by their id in the backup.
    options: HashMap<String, SelectOptionId>,
}

/// What Atelier keeps of a database; `rows` gives each row's place in the
/// import's tree.
pub(super) fn read(
    database: &DatabaseFile,
    rows: &HashMap<&str, usize>,
    around: &Surroundings,
) -> ImportedDatabase {
    let mut notes = Vec::new();
    let views = database.views_in(around.views);
    let title_name = database
        .fields
        .iter()
        .find(|field| field.is_primary)
        .map_or_else(|| "Name".to_string(), |field| field.name.clone());

    // The view's order of the fields; those it doesn't list come last.
    let mut fields: Vec<&Field> = database.fields.iter().filter(|f| !f.is_primary).collect();
    if let Some(view) = views.first() {
        fields.sort_by_key(|field| place_in(&view.field_orders, &field.id));
    }
    let columns: Vec<Column> = fields
        .into_iter()
        .filter_map(|field| column_of(field, &mut notes))
        .collect();

    let imported_rows = database
        .rows
        .iter()
        .filter_map(|row| {
            let document = *rows.get(row.id.as_str())?;
            let mut values = Vec::new();
            let mut files = Vec::new();
            for (place, column) in columns.iter().enumerate() {
                let Some(cell) = row.cells.get(&column.field.id) else {
                    continue;
                };
                if let Some(value) = value_of(column, cell, around, &mut files, &mut notes) {
                    values.push((place, value));
                }
            }
            Some(ImportedRow {
                document,
                values,
                files,
            })
        })
        .collect();

    let place_of = |field_id: &str| {
        if database
            .fields
            .iter()
            .any(|field| field.is_primary && field.id == field_id)
        {
            return Some(ImportedColumn::Title);
        }
        columns
            .iter()
            .position(|column| column.field.id == field_id)
            .map(ImportedColumn::Property)
    };
    let views = views
        .into_iter()
        .map(|view| view_of(view, &columns, &place_of, &mut notes))
        .collect();

    let mut names = HashSet::from([title_name.to_lowercase()]);
    let properties = columns
        .into_iter()
        .map(|column| {
            // Two properties can't share a name.
            let mut name = column.field.name.clone();
            let mut number = 1;
            while !names.insert(name.to_lowercase()) {
                number += 1;
                name = format!("{} {number}", column.field.name);
            }
            ImportedProperty {
                name,
                kind: column.kind,
            }
        })
        .collect();

    ImportedDatabase {
        title_name,
        properties,
        rows: imported_rows,
        views,
        notes,
    }
}

/// Where a view's order puts a field; those it doesn't list come last.
fn place_in(order: &[Reference], field: &str) -> usize {
    order
        .iter()
        .position(|kept| kept.id == field)
        .unwrap_or(usize::MAX)
}

/// What Atelier keeps of one view. `place_of` finds the column of a field.
fn view_of(
    view: &DatabaseView,
    columns: &[Column],
    place_of: &impl Fn(&str) -> Option<ImportedColumn>,
    notes: &mut Vec<String>,
) -> ImportedView {
    let property_of = |field: &str| match place_of(field) {
        Some(ImportedColumn::Property(place)) => Some(place),
        _ => None,
    };
    let layout = match view.layout {
        0 => ImportedLayout::Table,
        1 => ImportedLayout::Board {
            group_by: view
                .group_settings
                .iter()
                .find_map(|group| group["field_id"].as_str())
                .and_then(property_of),
        },
        5 => ImportedLayout::Gallery,
        _ => {
            note(notes, "calendar, list and chart views became tables");
            ImportedLayout::Table
        }
    };
    let sorts = view
        .sorts
        .iter()
        .filter_map(|sort| {
            let column = place_of(sort["field_id"].as_str()?)?;
            let direction = match sort["condition"].as_i64() {
                Some(1) => SortDirection::Descending,
                _ => SortDirection::Ascending,
            };
            Some((column, direction))
        })
        .collect();
    let mut filters = Vec::new();
    for filter in &view.filters {
        read_filter(filter, columns, place_of, &mut filters, notes);
    }
    let mut column_widths = Vec::new();
    let mut hidden = Vec::new();
    for (field, settings) in &view.field_settings {
        if let (Some(column), Some(width)) = (place_of(field), settings["width"].as_f64()) {
            column_widths.push((column, width as f32));
        }
        // 2 is "always hidden".
        if settings["visibility"] == 2 {
            hidden.extend(property_of(field));
        }
    }
    hidden.sort_unstable();
    // Every property, so the ones the view doesn't list stay last.
    let mut order: Vec<usize> = (0..columns.len()).collect();
    order.sort_by_key(|&place| place_in(&view.field_orders, &columns[place].field.id));
    ImportedView {
        name: Some(view.name.clone()).filter(|name| !name.is_empty()),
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
    columns: &[Column],
    place_of: &impl Fn(&str) -> Option<ImportedColumn>,
    filters: &mut Vec<(ImportedColumn, FilterCondition)>,
    notes: &mut Vec<String>,
) {
    match filter["ty"].as_i64() {
        Some(1) => {
            for child in filter["children"].as_array().into_iter().flatten() {
                read_filter(child, columns, place_of, filters, notes);
            }
            return;
        }
        Some(2) => {
            note(notes, "filters joined by “or” were left out");
            return;
        }
        _ => {}
    }
    let column = filter["field_id"].as_str().and_then(place_of);
    let condition = column.and_then(|column| {
        let (kind, options) = match column {
            ImportedColumn::Title => (None, None),
            ImportedColumn::Property(place) => {
                let column = &columns[place];
                (Some(column.field.field_type), Some(&column.options))
            }
        };
        condition_of(
            kind.unwrap_or(field_type::TEXT),
            filter["condition"].as_i64()?,
            filter["content"].as_str().unwrap_or_default(),
            options,
        )
    });
    match (column, condition) {
        (Some(column), Some(condition)) => filters.push((column, condition)),
        _ => note(notes, "a filter Atelier doesn't have was left out"),
    }
}

/// The Atelier condition for a condition number of a field type.
fn condition_of(
    kind: i64,
    condition: i64,
    content: &str,
    options: Option<&HashMap<String, SelectOptionId>>,
) -> Option<FilterCondition> {
    let text = || content.to_string();
    let chosen = || -> Vec<SelectOptionId> {
        content
            .split(',')
            .filter_map(|id| options?.get(id).copied())
            .collect()
    };
    let number = || content.trim().parse::<f64>().ok();
    let day = || {
        let written: Value = serde_json::from_str(content).ok()?;
        date_at(&written["timestamp"], false).map(DateTarget::Day)
    };
    Some(match (kind, condition) {
        (field_type::TEXT | field_type::URL, 0) => FilterCondition::TextIs(text()),
        (field_type::TEXT | field_type::URL, 2) => FilterCondition::TextContains(text()),
        (field_type::TEXT | field_type::URL, 3) => FilterCondition::TextDoesNotContain(text()),
        (field_type::TEXT | field_type::URL, 6) => FilterCondition::IsEmpty,
        (field_type::TEXT | field_type::URL, 7) => FilterCondition::IsNotEmpty,
        (field_type::NUMBER, 0) => FilterCondition::NumberEquals(number()),
        (field_type::NUMBER, 2) => FilterCondition::NumberGreaterThan(number()),
        (field_type::NUMBER, 3) => FilterCondition::NumberLessThan(number()),
        (field_type::NUMBER, 6) => FilterCondition::IsEmpty,
        (field_type::NUMBER, 7) => FilterCondition::IsNotEmpty,
        (field_type::SELECT | field_type::MULTI_SELECT, 0 | 2) => {
            FilterCondition::IsAnyOf(chosen())
        }
        (field_type::SELECT | field_type::MULTI_SELECT, 1 | 3) => {
            FilterCondition::IsNoneOf(chosen())
        }
        (field_type::SELECT | field_type::MULTI_SELECT, 4) => FilterCondition::IsEmpty,
        (field_type::SELECT | field_type::MULTI_SELECT, 5) => FilterCondition::IsNotEmpty,
        (field_type::CHECKBOX, 0) => FilterCondition::IsChecked(true),
        (field_type::CHECKBOX, 1) => FilterCondition::IsChecked(false),
        (field_type::DATE, 0) => FilterCondition::DateIs(day()),
        (field_type::DATE, 1) => FilterCondition::DateBefore(day()),
        (field_type::DATE, 2) => FilterCondition::DateAfter(day()),
        (field_type::DATE, 3) => FilterCondition::DateOnOrBefore(day()),
        (field_type::DATE, 4) => FilterCondition::DateOnOrAfter(day()),
        _ => return None,
    })
}

/// The property a field becomes; `None` for a checklist, which goes to the
/// rows' pages.
fn column_of<'a>(field: &'a Field, notes: &mut Vec<String>) -> Option<Column<'a>> {
    let mut options = HashMap::new();
    let kind = match field.field_type {
        field_type::TEXT => PropertyType::Text,
        field_type::NUMBER => {
            let format = field.options()["format"].as_i64().unwrap_or(0);
            if format != 0 && format != 36 {
                note(notes, "number formats were left out");
            }
            PropertyType::Number {
                format: NumberFormat {
                    style: if format == 36 {
                        NumberStyle::Percent
                    } else {
                        NumberStyle::Plain
                    },
                    decimal_places: None,
                },
            }
        }
        field_type::DATE => PropertyType::Date,
        field_type::SELECT | field_type::MULTI_SELECT => {
            let written: Value = field.options()["content"]
                .as_str()
                .and_then(|content| serde_json::from_str(content).ok())
                .unwrap_or(Value::Null);
            let list: Vec<SelectOption> = written["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let imported = SelectOption::new(
                        option["name"].as_str()?,
                        colour_of(option["color"].as_str().unwrap_or_default()),
                    );
                    options.insert(option["id"].as_str()?.to_string(), imported.id);
                    Some(imported)
                })
                .collect();
            if field.field_type == field_type::SELECT {
                PropertyType::Select { options: list }
            } else {
                PropertyType::MultiSelect { options: list }
            }
        }
        field_type::CHECKBOX => PropertyType::Checkbox,
        field_type::URL => PropertyType::Url,
        field_type::CHECKLIST => {
            note(notes, "checklists became to-dos in the rows' pages");
            return None;
        }
        field_type::LAST_EDITED => {
            note(notes, "creation and edit times are those of the import");
            PropertyType::LastEditedTime
        }
        field_type::CREATED => {
            note(notes, "creation and edit times are those of the import");
            PropertyType::CreatedTime
        }
        field_type::RELATION => {
            note(notes, "relations became text");
            PropertyType::Text
        }
        field_type::FILES => {
            note(notes, "files of a property are on their row's page");
            PropertyType::Text
        }
        field_type::ROLLUP => {
            note(notes, "rollups are left empty");
            PropertyType::Text
        }
        field_type::CREATED_BY => {
            note(notes, "people are left empty: a backup doesn't name them");
            PropertyType::Text
        }
        _ => {
            note(notes, "properties of other types became text");
            PropertyType::Text
        }
    };
    Some(Column {
        field,
        kind,
        options,
    })
}

/// The Atelier colour closest to an option's.
fn colour_of(written: &str) -> OptionColor {
    match written {
        "Purple" => OptionColor::Purple,
        "Pink" | "LightPink" => OptionColor::Pink,
        "Orange" => OptionColor::Orange,
        "Yellow" => OptionColor::Yellow,
        "Lime" | "Green" => OptionColor::Green,
        "Aqua" | "Blue" => OptionColor::Blue,
        _ => OptionColor::Default,
    }
}

/// The value of one cell, `None` when it is empty or left out. The files it
/// holds are added to `files`.
fn value_of(
    column: &Column,
    cell: &Value,
    around: &Surroundings,
    files: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Option<PropertyValue> {
    let data = &cell["data"];
    let written = data.as_str().unwrap_or_default();
    let value = match column.field.field_type {
        field_type::NUMBER => match written.trim().parse::<f64>() {
            Ok(number) if number.is_finite() => PropertyValue::Number(number),
            _ => {
                if !written.is_empty() {
                    note(notes, "a value that isn't a number was left out");
                }
                return None;
            }
        },
        field_type::DATE => {
            let with_time = cell["include_time"] == true;
            let start = date_at(data, with_time)?;
            let end = (cell["is_range"] == true)
                .then(|| date_at(&cell["end_timestamp"], with_time))
                .flatten()
                .filter(|end| *end >= start);
            if cell["reminder_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
            {
                note(notes, "reminders on dates were left out");
            }
            PropertyValue::Date {
                start,
                end,
                reminder: None,
            }
        }
        field_type::SELECT => PropertyValue::Select(*column.options.get(written)?),
        field_type::MULTI_SELECT => PropertyValue::MultiSelect(
            written
                .split(',')
                .filter_map(|id| column.options.get(id).copied())
                .collect(),
        ),
        field_type::CHECKBOX => PropertyValue::Checkbox(written == "Yes"),
        field_type::URL => PropertyValue::Url(written.to_string()),
        field_type::RELATION => PropertyValue::Text(
            data.as_array()?
                .iter()
                .filter_map(|row| around.row_titles.get(row.as_str()?))
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        ),
        field_type::FILES => PropertyValue::Text(read_files(data, around, files)),
        field_type::LAST_EDITED
        | field_type::CREATED
        | field_type::ROLLUP
        | field_type::CREATED_BY => return None,
        _ => PropertyValue::Text(written.to_string()),
    };
    (!value.is_empty()).then_some(value)
}

/// The names of a cell's files; those the backup holds are added to
/// `files`. Each is described by an object, or a JSON text of one.
fn read_files(data: &Value, around: &Surroundings, files: &mut Vec<String>) -> String {
    let mut names = Vec::new();
    for item in data.as_array().into_iter().flatten() {
        let parsed = item
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        let file = parsed.as_ref().unwrap_or(item);
        let Some(address) = file["url"].as_str().or_else(|| item.as_str()) else {
            continue;
        };
        match local_file(around.export, around.root, address) {
            Some(path) => {
                files.push(path);
                names.push(file["name"].as_str().unwrap_or("file").to_string());
            }
            // The address of a file kept on the web is kept itself.
            None => names.push(address.to_string()),
        }
    }
    names.join(", ")
}

/// The date of a time in seconds since 1970, written as a number or a text,
/// in the computer's time zone.
fn date_at(seconds: &Value, with_time: bool) -> Option<CalendarDate> {
    let seconds = seconds
        .as_i64()
        .or_else(|| seconds.as_str()?.parse().ok())?;
    let timestamp = jiff::Timestamp::from_second(seconds).ok()?;
    let local = TimeZone::system().to_datetime(timestamp);
    let date = CalendarDate::new(
        local.year(),
        u8::try_from(local.month()).ok()?,
        u8::try_from(local.day()).ok()?,
    )?;
    let time = TimeOfDay::new(
        u8::try_from(local.hour()).ok()?,
        u8::try_from(local.minute()).ok()?,
    );
    Some(date.with_time(time.filter(|_| with_time)))
}

/// The text of a cell, empty when there is none.
fn text_of(cells: &Map<String, Value>, field: &str) -> String {
    cells
        .get(field)
        .and_then(|cell| cell["data"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// Adds a note, once.
fn note(notes: &mut Vec<String>, note: &str) {
    if !notes.iter().any(|kept| kept == note) {
        notes.push(note.to_string());
    }
}
