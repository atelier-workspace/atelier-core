//! The content of an exported database (ADR 0024, step 3): its
//! properties, their types and options, and its rows with their values.
//!
//! Where each piece comes from:
//!
//! - **the columns and the rows' order**: the table of the database's page
//!   (an export of pages), or else its CSV (`Title <id>_all.csv` or
//!   `.csv`, a whole-workspace export), whose first column is the title. A
//!   page in the database's folder that neither lists is a template, left
//!   out;
//! - **each property's type**: the table of properties at the top of each
//!   row's page, where every line is marked with its type
//!   (`property-row-number`…);
//! - **the values and the options' colours**: the same tables;
//! - **the table view's sorts**: the list of filters and sorts a
//!   whole-workspace export writes on the database's page;
//! - **the columns' widths**: the table of the database's page.
//!
//! A database exported without its page takes its columns' order and widths
//! from the table of a page showing it. That table may be a filtered view:
//! the rows still come from the CSV.
//!
//! A CSV lists the columns alphabetically: the rows' tables of properties
//! then give their order. The export describes neither the views (names,
//! layouts) nor the hidden columns.
//!
//! Types Atelier doesn't have are converted the way ADR 0024 decided, each
//! with a note for the report.

use std::collections::HashMap;

use scraper::{ElementRef, Html};

use super::page_content::{date_of, id_in_file_name, percent_decode, resolve};
use super::{ExportFiles, ImportedTree};
use crate::database::{
    Currency, FilterCondition, NumberFormat, NumberStyle, OptionColor, PropertyType, PropertyValue,
    SelectOption, SortDirection, StatusGroup, StatusOption,
};
use crate::ids::SelectOptionId;

/// The width, in pixels, given to an exported table's most frequent column
/// width: the one the apps give a column nobody resized.
const DEFAULT_COLUMN_WIDTH: f32 = 200.;

/// A column of an imported database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportedColumn {
    /// The title.
    Title,
    /// A property, by index in [`ImportedDatabase::properties`].
    Property(usize),
}

/// How an imported view shows its rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportedLayout {
    /// A table.
    #[default]
    Table,
    /// Cards.
    Gallery,
    /// Columns of cards.
    Board {
        /// The property whose options make the columns (an index in
        /// [`ImportedDatabase::properties`]), `None` for the usual one.
        group_by: Option<usize>,
    },
}

/// One view of an imported database.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportedView {
    /// Its name, `None` for the name a new view has.
    pub name: Option<String>,
    /// How it shows the rows.
    pub layout: ImportedLayout,
    /// Its sorts, most important first.
    pub sorts: Vec<(ImportedColumn, SortDirection)>,
    /// A row is shown only if it passes all of these.
    pub filters: Vec<(ImportedColumn, FilterCondition)>,
    /// The widths of its resized columns, in pixels. They may be outside
    /// the bounds a view accepts.
    pub column_widths: Vec<(ImportedColumn, f32)>,
    /// The properties it hides (indexes in
    /// [`ImportedDatabase::properties`]).
    pub hidden: Vec<usize>,
    /// Its order of all the properties, when it has its own.
    pub order: Vec<usize>,
}

/// A database of an export, read: what the writer needs to fill it.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedDatabase {
    /// The name of its title property (its first column).
    pub title_name: String,
    /// Its other properties, in column order.
    pub properties: Vec<ImportedProperty>,
    /// Its rows, in order.
    pub rows: Vec<ImportedRow>,
    /// Its views, in order. Empty keeps the single table of a new
    /// database.
    pub views: Vec<ImportedView>,
    /// What was converted or left out, each once.
    pub notes: Vec<String>,
}

/// One property of an imported database.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedProperty {
    /// Its name.
    pub name: String,
    /// Its Atelier type, with its options when it has some (the values
    /// point to them).
    pub kind: PropertyType,
}

/// One row of an imported database.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedRow {
    /// The row's page, as an index in [`ImportedTree::documents`].
    pub document: usize,
    /// Its values, by index in [`ImportedDatabase::properties`].
    pub values: Vec<(usize, PropertyValue)>,
    /// The files of its file properties, as paths in the export: they go
    /// at the top of its page, as file blocks.
    pub files: Vec<String>,
}

/// How the export marks a property's type (`property-row-<type>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceType {
    Text,
    Number,
    Select,
    MultiSelect,
    Status,
    Checkbox,
    Url,
    Email,
    Phone,
    Date,
    CreatedTime,
    LastEditedTime,
    /// Formula, rollup, place: their value, as text.
    ValueAsText,
    /// A relation: the related pages' titles, as text.
    Relation,
    /// Person, created by, last edited by: the names, as text.
    People,
    /// Files: their names as text, the files on the row's page.
    Files,
    /// Button, verification: nothing to keep.
    Dropped,
}

impl SourceType {
    fn of(written: &str) -> Self {
        match written {
            "number" | "auto_increment_id" => SourceType::Number,
            "select" => SourceType::Select,
            "multi_select" => SourceType::MultiSelect,
            "status" => SourceType::Status,
            "checkbox" => SourceType::Checkbox,
            "url" => SourceType::Url,
            "email" => SourceType::Email,
            "phone_number" => SourceType::Phone,
            "date" => SourceType::Date,
            "created_time" => SourceType::CreatedTime,
            "last_edited_time" => SourceType::LastEditedTime,
            "formula" | "rollup" | "place" => SourceType::ValueAsText,
            "relation" => SourceType::Relation,
            "person" | "created_by" | "last_edited_by" => SourceType::People,
            "file" => SourceType::Files,
            "button" | "verification" => SourceType::Dropped,
            _ => SourceType::Text,
        }
    }

    /// The note for the report about this conversion, if it is one.
    fn note(self) -> Option<&'static str> {
        match self {
            SourceType::ValueAsText => {
                Some("formulas, rollups and places became text with their values")
            }
            SourceType::Relation => Some("relations became text: the related pages' titles"),
            SourceType::People => Some("people properties became text: the names"),
            SourceType::Files => {
                Some("file properties became text, their files were put at the top of each row")
            }
            SourceType::Dropped => Some("buttons and verifications were left out"),
            SourceType::CreatedTime | SourceType::LastEditedTime => {
                Some("created and last edited times are now the import's")
            }
            _ => None,
        }
    }
}

/// One line of a row page's table of properties.
struct PropertyLine<'html> {
    name: String,
    source_type: SourceType,
    cell: ElementRef<'html>,
}

/// A property being read across the rows.
struct PropertyBuilder {
    name: String,
    source_type: SourceType,
    format: Option<NumberFormat>,
    /// Option names and colours, in the order they were met.
    options: Vec<(String, OptionColor)>,
}

/// Reads the properties and rows of `tree.documents[database]`.
pub fn read_database_content(
    export: &mut ExportFiles,
    tree: &ImportedTree,
    database: usize,
) -> ImportedDatabase {
    let mut notes = Vec::new();
    let page = database_page(export, tree, database);
    let ListedContent {
        mut columns,
        row_ids,
        from_csv,
    } = listed_content(export, tree, database, page.as_ref());
    if page.as_ref().is_some_and(has_description) {
        add_note(
            &mut notes,
            "its description was left out: databases don't have one",
        );
    }
    let children = &tree.documents[database].children;
    let rows: Vec<usize> = match row_ids {
        Some(ids) => ids
            .into_iter()
            .filter_map(|id| {
                children
                    .iter()
                    .copied()
                    .find(|&child| tree.documents[child].source_id == id)
            })
            .collect(),
        None => children.clone(),
    };
    if rows.len() < children.len() {
        add_note(&mut notes, "database templates were left out");
    }

    // Each row's lines, read once.
    let mut row_htmls = Vec::with_capacity(rows.len());
    for &row in &rows {
        let path = &tree.documents[row].content_path;
        let html = export
            .read(path)
            .map(|bytes| Html::parse_document(&String::from_utf8_lossy(&bytes)))
            .ok();
        let folder = path
            .rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_string();
        row_htmls.push((row, folder, html));
    }

    // Without its own page, a table of it shown elsewhere.
    let showing_page = match page {
        Some(_) => None,
        None => page_showing(export, tree, database),
    };
    let table = match &showing_page {
        Some(showing) => table_showing(showing, tree, database),
        None => page.as_ref().and_then(rows_table),
    };
    if from_csv {
        order_as_rows_show(
            &mut columns,
            row_htmls.iter().filter_map(|row| row.2.as_ref()),
        );
        if let Some(table) = table {
            order_as_listed(&mut columns, &column_names(table));
        }
    }

    // The properties: the columns' order, each type from the first row
    // that has it.
    let mut builders: Vec<PropertyBuilder> = Vec::new();
    let title_name = columns
        .first()
        .cloned()
        .unwrap_or_else(|| "Name".to_string());
    for name in columns.iter().skip(1) {
        builders.push(PropertyBuilder {
            name: name.clone(),
            source_type: SourceType::Text,
            format: None,
            options: Vec::new(),
        });
    }
    let mut typed: Vec<bool> = vec![false; builders.len()];
    for (_, _, html) in &row_htmls {
        let Some(html) = html else { continue };
        for line in property_lines(html) {
            let index = match builders
                .iter()
                .position(|builder| builder.name == line.name)
            {
                Some(index) => index,
                None => {
                    builders.push(PropertyBuilder {
                        name: line.name.clone(),
                        source_type: line.source_type,
                        format: None,
                        options: Vec::new(),
                    });
                    typed.push(false);
                    builders.len() - 1
                }
            };
            if !typed[index] {
                builders[index].source_type = line.source_type;
                typed[index] = true;
            }
            let builder = &mut builders[index];
            match builder.source_type {
                SourceType::Number if builder.format.is_none() => {
                    let written = text_of(line.cell);
                    if !written.trim().is_empty() {
                        builder.format = Some(number_format(&written, &mut notes));
                    }
                }
                SourceType::Select | SourceType::MultiSelect | SourceType::Status => {
                    for (name, color) in chosen_options(line.cell) {
                        if !builder.options.iter().any(|(known, _)| *known == name) {
                            builder.options.push((name, color));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if typed.iter().any(|known| !known) && !rows.is_empty() {
        add_note(&mut notes, "properties no row showed became text");
    } else if rows.is_empty() && !builders.is_empty() {
        add_note(
            &mut notes,
            "the database has no row: its properties became text",
        );
    }

    // Atelier's properties, and where each builder went (`None`: left
    // out).
    let mut properties = Vec::new();
    let mut property_of: Vec<Option<usize>> = Vec::new();
    let mut option_ids: Vec<HashMap<String, SelectOptionId>> = Vec::new();
    for builder in &builders {
        if let Some(note) = builder.source_type.note() {
            add_note(&mut notes, note);
        }
        if builder.source_type == SourceType::Dropped {
            property_of.push(None);
            option_ids.push(HashMap::new());
            continue;
        }
        let (kind, ids) = property_type(builder, &mut notes);
        property_of.push(Some(properties.len()));
        option_ids.push(ids);
        properties.push(ImportedProperty {
            name: builder.name.clone(),
            kind,
        });
    }

    // The values.
    let mut imported_rows = Vec::with_capacity(rows.len());
    for (row, folder, html) in &row_htmls {
        let mut imported = ImportedRow {
            document: *row,
            values: Vec::new(),
            files: Vec::new(),
        };
        if let Some(html) = html {
            for line in property_lines(html) {
                let Some(index) = builders
                    .iter()
                    .position(|builder| builder.name == line.name)
                else {
                    continue;
                };
                let Some(property) = property_of[index] else {
                    continue;
                };
                let builder = &builders[index];
                if builder.source_type == SourceType::Files {
                    for link in links_of(line.cell) {
                        let path = resolve(folder, &percent_decode(link));
                        if export.contains(&path) && !imported.files.contains(&path) {
                            imported.files.push(path);
                        }
                    }
                }
                if let Some(value) = value_of(builder, &option_ids[index], line.cell) {
                    imported.values.push((property, value));
                }
            }
        }
        imported_rows.push(imported);
    }
    // A column by its name, `None` for one left out.
    let column_named = |name: &str| {
        if name == title_name {
            return Some(ImportedColumn::Title);
        }
        let index = builders.iter().position(|builder| builder.name == name)?;
        property_of[index].map(ImportedColumn::Property)
    };
    let sorts = page.as_ref().map_or_else(Vec::new, |page| {
        listed_sorts(page, column_named, &mut notes)
    });
    let column_widths = table.map_or_else(Vec::new, |table| {
        resized_widths(table, column_named, &mut notes)
    });
    let views = if sorts.is_empty() && column_widths.is_empty() {
        Vec::new()
    } else {
        vec![ImportedView {
            sorts,
            column_widths,
            ..ImportedView::default()
        }]
    };
    ImportedDatabase {
        title_name,
        properties,
        rows: imported_rows,
        views,
        notes,
    }
}

/// The columns and rows a database's export lists.
#[derive(Default)]
struct ListedContent {
    /// The columns' names, the title first.
    columns: Vec<String>,
    /// The ids of the rows in order, `None` when nothing lists them.
    row_ids: Option<Vec<String>>,
    /// Whether they come from the CSV, whose columns are in alphabetical
    /// order.
    from_csv: bool,
}

/// The database's own page, when the export has it.
fn database_page(export: &mut ExportFiles, tree: &ImportedTree, database: usize) -> Option<Html> {
    let path = &tree.documents[database].content_path;
    if path.is_empty() {
        return None;
    }
    let bytes = export.read(path).ok()?;
    Some(Html::parse_document(&String::from_utf8_lossy(&bytes)))
}

/// The table of the database's rows on its page.
fn rows_table(page: &Html) -> Option<ElementRef<'_>> {
    descendants(page.root_element())
        .find(|table| table.value().name() == "table" && has_class(*table, "collection-content"))
}

/// The names of a table's columns.
fn column_names(table: ElementRef) -> Vec<String> {
    descendants(table)
        .filter(|cell| cell.value().name() == "th")
        .map(|cell| text_of(cell).trim().to_string())
        .collect()
}

/// The table of a page holding some of this database's rows.
fn table_showing<'html>(
    page: &'html Html,
    tree: &ImportedTree,
    database: usize,
) -> Option<ElementRef<'html>> {
    let is_row = |id: &str| {
        let id = id.replace('-', "");
        tree.documents[database]
            .children
            .iter()
            .any(|&child| tree.documents[child].source_id == id)
    };
    descendants(page.root_element())
        .filter(|table| table.value().name() == "table" && has_class(*table, "collection-content"))
        .find(|table| {
            descendants(*table)
                .filter_map(|link| link.value().attr("data-notion-page-id"))
                .any(is_row)
        })
}

/// The first page of the export showing this database's rows in a table.
fn page_showing(export: &mut ExportFiles, tree: &ImportedTree, database: usize) -> Option<Html> {
    tree.documents
        .iter()
        .filter(|document| !document.content_path.is_empty())
        .find_map(|document| {
            let bytes = export.read(&document.content_path).ok()?;
            let text = String::from_utf8_lossy(&bytes);
            // Parsing is the costly part: only pages with a table.
            if !text.contains("collection-content") {
                return None;
            }
            let page = Html::parse_document(&text);
            table_showing(&page, tree, database)
                .is_some()
                .then_some(page)
        })
}

/// What the database lists: from its page's table, or else its CSV.
fn listed_content(
    export: &mut ExportFiles,
    tree: &ImportedTree,
    database: usize,
    page: Option<&Html>,
) -> ListedContent {
    let document = &tree.documents[database];
    if let Some(table) = page.and_then(rows_table) {
        let columns = column_names(table);
        let rows = descendants(table)
            .filter(|row| row.value().name() == "tr")
            .filter_map(|row| {
                descendants(row)
                    .find_map(|link| link.value().attr("data-notion-page-id"))
                    .map(|id| id.replace('-', ""))
            })
            .collect();
        return ListedContent {
            columns,
            row_ids: Some(rows),
            from_csv: false,
        };
    }
    // The CSV: the one with every column first.
    let table_path = export
        .paths()
        .iter()
        .filter(|path| path.ends_with(".csv"))
        .filter(|path| id_in_file_name(path).as_deref() == Some(document.source_id.as_str()))
        .max_by_key(|path| path.ends_with("_all.csv"))
        .cloned();
    let Some(table_path) = table_path else {
        return ListedContent::default();
    };
    let Ok(bytes) = export.read(&table_path) else {
        return ListedContent::default();
    };
    let mut lines = parse_csv(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}'));
    if lines.is_empty() {
        return ListedContent::default();
    }
    let columns = lines.remove(0);
    // Rows are matched to the database's pages by title, in order.
    let mut unmatched: Vec<usize> = document.children.clone();
    let mut rows = Vec::new();
    for line in &lines {
        let title = line.first().map_or("", |title| title.as_str());
        let found = unmatched.iter().position(|&child| {
            let child_title = &tree.documents[child].title;
            child_title == title || (title.is_empty() && child_title == "Untitled")
        });
        if let Some(position) = found {
            rows.push(tree.documents[unmatched.remove(position)].source_id.clone());
        }
    }
    ListedContent {
        columns,
        row_ids: Some(rows),
        from_csv: true,
    }
}

/// Whether the database's page shows a description.
fn has_description(page: &Html) -> bool {
    descendants(page.root_element()).any(|element| {
        has_class(element, "page-description") && !text_of(element).trim().is_empty()
    })
}

/// Reorders `columns` (but the title, which stays first) as the rows' tables
/// of properties list them. The fullest table sets the order; a property it
/// lacks goes after the one preceding it in another row. Columns no row
/// shows stay last.
fn order_as_rows_show<'html>(columns: &mut [String], rows: impl Iterator<Item = &'html Html>) {
    let mut shown: Vec<Vec<String>> = rows
        .map(|row| {
            property_lines(row)
                .into_iter()
                .map(|line| line.name)
                .collect()
        })
        .collect();
    // A stable sort: among equally full rows, the first one wins.
    shown.sort_by_key(|names| std::cmp::Reverse(names.len()));
    let mut order: Vec<String> = Vec::new();
    for names in shown {
        let mut after_previous = 0;
        for name in names {
            match order.iter().position(|placed| *placed == name) {
                Some(position) => after_previous = position + 1,
                None => {
                    order.insert(after_previous, name);
                    after_previous += 1;
                }
            }
        }
    }
    order_as_listed(columns, &order);
}

/// Reorders `columns` as `order` lists them, the title staying first. Those
/// `order` doesn't list keep their order, after the others.
fn order_as_listed(columns: &mut [String], order: &[String]) {
    if let Some((_, others)) = columns.split_first_mut() {
        others.sort_by_key(|name| {
            order
                .iter()
                .position(|placed| placed == name)
                .unwrap_or(order.len())
        });
    }
}

/// The sorts the database's page lists (a table headed “Property name”,
/// “Type”, “Condition”). Its filters come without their values: each is
/// only reported.
fn listed_sorts(
    page: &Html,
    column_named: impl Fn(&str) -> Option<ImportedColumn>,
    notes: &mut Vec<String>,
) -> Vec<(ImportedColumn, SortDirection)> {
    let cells = |line: ElementRef| -> Vec<String> {
        descendants(line)
            .filter(|cell| matches!(cell.value().name(), "th" | "td"))
            .map(|cell| text_of(cell).trim().to_string())
            .collect()
    };
    let lines = descendants(page.root_element())
        .filter(|table| table.value().name() == "table")
        .map(|table| {
            descendants(table)
                .filter(|line| line.value().name() == "tr")
                .map(cells)
                .collect::<Vec<_>>()
        })
        .find(|lines| {
            lines
                .first()
                .is_some_and(|header| *header == ["Property name", "Type", "Condition"])
        });
    let mut sorts = Vec::new();
    for line in lines.iter().flatten().skip(1) {
        let [name, kind, condition] = line.as_slice() else {
            continue;
        };
        match kind.as_str() {
            "Filter" => add_note(
                notes,
                &format!("the filter on “{name}” was left out: the export doesn't give its value"),
            ),
            "Sort" => {
                let direction = if condition == "Descending" {
                    SortDirection::Descending
                } else {
                    SortDirection::Ascending
                };
                match column_named(name) {
                    Some(column) => sorts.push((column, direction)),
                    None => add_note(notes, "a sort on a property left out was dropped"),
                }
            }
            _ => {}
        }
    }
    sorts
}

/// The widths of the resized columns of a table of the database. The export gives
/// each column's share of the table, not pixels: the most frequent share
/// (the title aside, which is wider by default) stands for the default
/// width, and the others are scaled from it. When no share repeats, there
/// is nothing to scale from.
fn resized_widths(
    table: ElementRef,
    column_named: impl Fn(&str) -> Option<ImportedColumn>,
    notes: &mut Vec<String>,
) -> Vec<(ImportedColumn, f32)> {
    let names = column_names(table);
    let shares: Vec<Option<f32>> = descendants(table)
        .filter(|column| column.value().name() == "col")
        .map(|column| column.value().attr("style").and_then(share_of))
        .collect();
    if shares.len() != names.len() {
        return Vec::new();
    }
    let same = |first: f32, second: f32| (first - second).abs() <= first * 0.001;
    // The most frequent share and how often it appears; the first one met
    // wins a tie.
    let mut default_share: Option<(f32, usize)> = None;
    for &share in shares.iter().skip(1).flatten() {
        let count = shares
            .iter()
            .skip(1)
            .flatten()
            .filter(|&&other| same(share, other))
            .count();
        if default_share.is_none_or(|(_, most)| count > most) {
            default_share = Some((share, count));
        }
    }
    let Some((default_share, 2..)) = default_share else {
        return Vec::new();
    };
    let widths: Vec<(ImportedColumn, f32)> = names
        .iter()
        .zip(shares)
        .filter_map(|(name, share)| {
            let share = share.filter(|&share| !same(default_share, share))?;
            let width = (share / default_share * DEFAULT_COLUMN_WIDTH).round();
            Some((column_named(name)?, width))
        })
        .collect();
    if !widths.is_empty() {
        add_note(notes, "its column widths are approximate");
    }
    widths
}

/// A column's share of its table, from its style (`width:12.5%`).
fn share_of(style: &str) -> Option<f32> {
    let share: f32 = style
        .split(';')
        .find_map(|rule| rule.trim().strip_prefix("width:"))?
        .trim()
        .strip_suffix('%')?
        .parse()
        .ok()?;
    (share.is_finite() && share > 0.).then_some(share)
}

/// The lines of a row page's table of properties.
fn property_lines(html: &Html) -> Vec<PropertyLine<'_>> {
    descendants(html.root_element())
        .filter(|line| line.value().name() == "tr" && has_class(*line, "property-row"))
        .filter_map(|line| {
            let written_type = line
                .value()
                .classes()
                .find_map(|class| class.strip_prefix("property-row-"))?;
            let name = descendants(line).find(|cell| cell.value().name() == "th")?;
            let cell = descendants(line).find(|cell| cell.value().name() == "td")?;
            Some(PropertyLine {
                name: text_of(name).trim().to_string(),
                source_type: SourceType::of(written_type),
                cell,
            })
        })
        .collect()
}

/// The Atelier type of a property, and the ids of its options by name.
fn property_type(
    builder: &PropertyBuilder,
    notes: &mut Vec<String>,
) -> (PropertyType, HashMap<String, SelectOptionId>) {
    let select_options = || -> Vec<SelectOption> {
        builder
            .options
            .iter()
            .map(|(name, color)| SelectOption::new(name.clone(), *color))
            .collect()
    };
    let ids_of = |options: &[SelectOption]| {
        options
            .iter()
            .map(|option| (option.name.clone(), option.id))
            .collect()
    };
    match builder.source_type {
        SourceType::Number => (
            PropertyType::Number {
                format: builder.format.unwrap_or_default(),
            },
            HashMap::new(),
        ),
        SourceType::Select => {
            let options = select_options();
            let ids = ids_of(&options);
            (PropertyType::Select { options }, ids)
        }
        SourceType::MultiSelect => {
            let options = select_options();
            let ids = ids_of(&options);
            (PropertyType::MultiSelect { options }, ids)
        }
        SourceType::Status => {
            let options: Vec<StatusOption> = builder
                .options
                .iter()
                .map(|(name, color)| {
                    let group = match name.as_str() {
                        "Not started" => StatusGroup::ToDo,
                        "In progress" => StatusGroup::InProgress,
                        "Done" => StatusGroup::Complete,
                        _ => {
                            add_note(notes, "statuses other than “Not started”, “In progress” and “Done” went to the To-do group");
                            StatusGroup::ToDo
                        }
                    };
                    StatusOption::new(name.clone(), *color, group)
                })
                .collect();
            let ids = options
                .iter()
                .map(|status| (status.option.name.clone(), status.option.id))
                .collect();
            (PropertyType::Status { options }, ids)
        }
        SourceType::Checkbox => (PropertyType::Checkbox, HashMap::new()),
        SourceType::Url => (PropertyType::Url, HashMap::new()),
        SourceType::Email => (PropertyType::Email, HashMap::new()),
        SourceType::Phone => (PropertyType::Phone, HashMap::new()),
        SourceType::Date => (PropertyType::Date, HashMap::new()),
        SourceType::CreatedTime => (PropertyType::CreatedTime, HashMap::new()),
        SourceType::LastEditedTime => (PropertyType::LastEditedTime, HashMap::new()),
        SourceType::Text
        | SourceType::ValueAsText
        | SourceType::Relation
        | SourceType::People
        | SourceType::Files
        | SourceType::Dropped => (PropertyType::Text, HashMap::new()),
    }
}

/// The value of one cell, `None` when it is empty or computed.
fn value_of(
    builder: &PropertyBuilder,
    option_ids: &HashMap<String, SelectOptionId>,
    cell: ElementRef,
) -> Option<PropertyValue> {
    let text = text_of(cell).trim().to_string();
    let value = match builder.source_type {
        SourceType::Number => PropertyValue::Number(number_of(&text)?),
        SourceType::Select => {
            let (name, _) = chosen_options(cell).into_iter().next()?;
            PropertyValue::Select(*option_ids.get(&name)?)
        }
        SourceType::MultiSelect => PropertyValue::MultiSelect(
            chosen_options(cell)
                .into_iter()
                .filter_map(|(name, _)| option_ids.get(&name).copied())
                .collect(),
        ),
        SourceType::Status => {
            let (name, _) = chosen_options(cell).into_iter().next()?;
            PropertyValue::Status(*option_ids.get(&name)?)
        }
        SourceType::Checkbox => PropertyValue::Checkbox(is_ticked(cell)?),
        SourceType::Url => PropertyValue::Url(text),
        SourceType::Email => PropertyValue::Email(text),
        SourceType::Phone => PropertyValue::Phone(text),
        SourceType::Date => {
            let mut dates = descendants(cell)
                .filter_map(|time| time.value().attr("datetime"))
                .filter_map(date_of);
            let start = dates.next()?;
            PropertyValue::Date {
                start,
                end: dates.next(),
                reminder: None,
            }
        }
        SourceType::CreatedTime | SourceType::LastEditedTime | SourceType::Dropped => return None,
        SourceType::Relation | SourceType::People => {
            let names: Vec<String> = child_texts(cell);
            PropertyValue::Text(names.join(", "))
        }
        SourceType::Files => {
            let names: Vec<String> = links_of(cell)
                .map(|link| {
                    let decoded = percent_decode(link);
                    decoded.rsplit('/').next().unwrap_or_default().to_string()
                })
                .collect();
            PropertyValue::Text(names.join(", "))
        }
        SourceType::Text | SourceType::ValueAsText => match is_ticked(cell) {
            // A formula giving a checkbox.
            Some(ticked) => PropertyValue::Text(if ticked { "Yes" } else { "No" }.to_string()),
            None => PropertyValue::Text(text),
        },
    };
    (!value.is_empty()).then_some(value)
}

/// The display format of a number, from how one of its values is written:
/// `75%`, `US$12,000.00`, `€5,000.00`, `5,000`, `5000`.
fn number_format(written: &str, notes: &mut Vec<String>) -> NumberFormat {
    let written = written.trim();
    let style = if written.ends_with('%') {
        NumberStyle::Percent
    } else if let Some(currency) = currency_of(written) {
        NumberStyle::Currency(currency)
    } else if written.starts_with(|first: char| first.is_ascii_digit() || first == '-') {
        if written.contains(',') {
            NumberStyle::Thousands
        } else {
            NumberStyle::Plain
        }
    } else {
        add_note(
            notes,
            "currencies Atelier doesn't have became plain numbers",
        );
        NumberStyle::Thousands
    };
    NumberFormat {
        style,
        decimal_places: None,
    }
}

/// The currency written before an amount, if Atelier has it.
fn currency_of(written: &str) -> Option<Currency> {
    let prefix: String = written
        .chars()
        .take_while(|character| !character.is_ascii_digit() && *character != '-')
        .collect();
    match prefix.trim() {
        "$" | "US$" => Some(Currency::Dollar),
        "€" => Some(Currency::Euro),
        "£" => Some(Currency::Pound),
        "¥" | "JP¥" => Some(Currency::Yen),
        "CHF" => Some(Currency::SwissFranc),
        _ => None,
    }
}

/// The number in a written value: `US$12,000.00` → 12000, `75%` → 0.75.
fn number_of(written: &str) -> Option<f64> {
    let digits: String = written
        .chars()
        .filter(|character| character.is_ascii_digit() || matches!(character, '.' | '-'))
        .collect();
    let number: f64 = digits.parse().ok()?;
    let number = if written.trim_end().ends_with('%') {
        number / 100.
    } else {
        number
    };
    number.is_finite().then_some(number)
}

/// The options shown in a cell (select, multi-select, status), with their
/// colours.
fn chosen_options(cell: ElementRef) -> Vec<(String, OptionColor)> {
    descendants(cell)
        .filter(|option| has_class(*option, "selected-value") || has_class(*option, "status-value"))
        .map(|option| {
            let color = option
                .value()
                .classes()
                .find_map(|class| class.strip_prefix("select-value-color-"))
                .map_or(OptionColor::Default, color_of);
            (text_of(option).trim().to_string(), color)
        })
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

/// An option colour by its name in the export.
fn color_of(name: &str) -> OptionColor {
    match name {
        "gray" => OptionColor::Gray,
        "brown" => OptionColor::Brown,
        "orange" => OptionColor::Orange,
        "yellow" => OptionColor::Yellow,
        "green" => OptionColor::Green,
        "blue" => OptionColor::Blue,
        "purple" => OptionColor::Purple,
        "pink" => OptionColor::Pink,
        "red" => OptionColor::Red,
        _ => OptionColor::Default,
    }
}

/// Whether the cell's box is ticked, `None` when it has no box.
fn is_ticked(cell: ElementRef) -> Option<bool> {
    descendants(cell)
        .find(|input| input.value().name() == "input")
        .map(|input| has_class(input, "checkbox-on"))
}

/// The texts of a cell's people or linked pages, each once.
fn child_texts(cell: ElementRef) -> Vec<String> {
    let parts: Vec<String> = descendants(cell)
        .filter(|part| matches!(part.value().name(), "a") || has_class(*part, "user"))
        .map(|part| text_of(part).trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    if parts.is_empty() {
        let text = text_of(cell).trim().to_string();
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![text]
        };
    }
    parts
}

/// The links of a cell.
fn links_of<'cell>(cell: ElementRef<'cell>) -> impl Iterator<Item = &'cell str> {
    descendants(cell).filter_map(|link| {
        (link.value().name() == "a")
            .then(|| link.value().attr("href"))
            .flatten()
    })
}

/// The lines of a CSV text (commas, quotes doubling a quote inside a quoted
/// field, line breaks inside quotes).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut lines = Vec::new();
    let mut line: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match (character, in_quotes) {
            ('"', true) if characters.peek() == Some(&'"') => {
                field.push('"');
                characters.next();
            }
            ('"', _) => in_quotes = !in_quotes,
            (',', false) => line.push(std::mem::take(&mut field)),
            ('\r', false) => {}
            ('\n', false) => {
                line.push(std::mem::take(&mut field));
                lines.push(std::mem::take(&mut line));
            }
            _ => field.push(character),
        }
    }
    if !field.is_empty() || !line.is_empty() {
        line.push(field);
        lines.push(line);
    }
    lines
}

fn add_note(notes: &mut Vec<String>, note: &str) {
    if !notes.iter().any(|kept| kept == note) {
        notes.push(note.to_string());
    }
}

fn descendants(element: ElementRef) -> impl Iterator<Item = ElementRef> {
    element.descendants().filter_map(ElementRef::wrap)
}

fn text_of(element: ElementRef) -> String {
    element.text().collect()
}

fn has_class(element: ElementRef, class: &str) -> bool {
    element.value().classes().any(|each| each == class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_lines_keep_quoted_commas_quotes_and_line_breaks() {
        assert_eq!(
            parse_csv("Name,Budget\r\nDune,\"$1,000\"\n\"Say \"\"hi\"\"\",\"a\nb\"\n"),
            [
                vec!["Name".to_string(), "Budget".to_string()],
                vec!["Dune".to_string(), "$1,000".to_string()],
                vec!["Say \"hi\"".to_string(), "a\nb".to_string()],
            ]
        );
    }

    #[test]
    fn numbers_and_their_formats_are_read_from_how_they_are_written() {
        let mut notes = Vec::new();
        assert_eq!(number_of("US$12,000.00"), Some(12000.));
        assert_eq!(number_of("75%"), Some(0.75));
        assert_eq!(number_of("-3.5"), Some(-3.5));
        assert_eq!(number_of(""), None);
        let style = |written: &str, notes: &mut Vec<String>| number_format(written, notes).style;
        assert_eq!(
            style("US$12,000.00", &mut notes),
            NumberStyle::Currency(Currency::Dollar)
        );
        assert_eq!(
            style("€5,000.00", &mut notes),
            NumberStyle::Currency(Currency::Euro)
        );
        assert_eq!(style("75%", &mut notes), NumberStyle::Percent);
        assert_eq!(style("5,000", &mut notes), NumberStyle::Thousands);
        assert_eq!(style("5000", &mut notes), NumberStyle::Plain);
        assert!(notes.is_empty());
        assert_eq!(style("ARS 5,000.00", &mut notes), NumberStyle::Thousands);
        assert_eq!(
            notes,
            ["currencies Atelier doesn't have became plain numbers"]
        );
    }
}
