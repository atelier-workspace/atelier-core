//! The `.base` file of an exported database: its views, written the way
//! Obsidian's Bases read them (ADR 0064).
//!
//! A Markdown export already holds a database's rows as notes in a folder
//! (`Books/Dune.md`, their properties in the front matter), and the database
//! itself as a page with a table and a CSV file. The `.base` file beside
//! them (`Books.base`, beside `Books.md`) gives Obsidian the live views. A row
//! is a note of the folder named like the base, next to it, whichever folder
//! of the vault the export was put in:
//!
//! ```yaml
//! filters:
//!   and:
//!     - 'file.folder == if(this.file.folder == "/" || …) + this.file.basename'
//! views:
//!   - type: table
//!     name: "Table"
//!     order:
//!       - file.name
//!       - Status
//!     sort:
//!       - property: Price
//!         direction: DESC
//! ```
//!
//! | In Atelier | In the `.base` file |
//! |---|---|
//! | Table | `type: table` |
//! | Gallery | `type: cards` |
//! | Board grouped by a select or status | `type: kanban`, `groupBy`, `groupOrder` |
//! | Board with no grouping property | `type: table` |
//! | Shown properties, in column order | `order` (the title is `file.name`) |
//! | Sorts | `sort` |
//!
//! Left out for now: the views' filters (they would need translating into
//! Obsidian's expressions), widths, row limits and colours.

use std::collections::HashSet;

use crate::database::{Database, Property, PropertyType, SortDirection, View, ViewLayout};
use crate::ids::PropertyId;

use super::DocumentContent;
use super::markdown_files::yaml_string;
use super::plan::ExportPlan;
use super::values::is_exported;

/// What makes a note a row: it sits in the folder named like the base, in
/// the base's own folder (`Books.base` and `Books/`). No path is written, so
/// the exported folder works wherever it is put in a vault, and a note
/// inside a row's own folder is not taken for a row.
///
/// `this` is the base itself when it is opened on its own, and the page
/// embedding it when it is shown in one: the page has the base's name and
/// folder, so both give the same rows. The `if` covers a base at the root of
/// a vault, whose folder is written `/` or empty. The documentation of
/// Bases doesn't say which: both are handled.
const ROWS_FILTER: &str = "file.folder == if(this.file.folder == \"/\" || this.file.folder == \"\", \"\", this.file.folder + \"/\") + this.file.basename";

/// Where a database's `.base` file goes: beside its page (`Books.base`
/// next to `Books.md`). `stem` is the database's path without extension
/// (`Books`, `Trip to Kyoto/Budget`).
pub(super) fn base_path(stem: &str) -> String {
    format!("{stem}.base")
}

/// The `.base` file of a database, `None` for any other document (or a
/// database that isn't in the plan).
pub(super) fn database_base(plan: &ExportPlan, content: &DocumentContent) -> Option<String> {
    let DocumentContent::Database { id, database, .. } = content else {
        return None;
    };
    plan.document(*id)?;
    let mut lines = vec![
        "filters:".to_string(),
        "  and:".to_string(),
        format!("    - {}", single_quoted(ROWS_FILTER)),
        "views:".to_string(),
    ];
    let references = PropertyReferences::new(database);
    for view in database.views() {
        view_lines(&mut lines, database, view, &references);
    }
    Some(format!("{}\n", lines.join("\n")))
}

/// How a `.base` file names the properties of a database: the same names as
/// the front matter keys of its rows, and `file.name` for the title.
struct PropertyReferences {
    /// Each nameable property with its reference, in the database's order.
    /// A property is missing when the front matter doesn't write it (not
    /// exported, or the same name as an earlier one ignoring case) or when
    /// its name can't be written in an expression.
    named: Vec<(PropertyId, String)>,
}

impl PropertyReferences {
    fn new(database: &Database) -> Self {
        let source = database.source();
        let mut taken_keys = HashSet::new();
        let mut named = Vec::new();
        for (index, property) in source.properties().iter().enumerate() {
            if index == 0 {
                named.push((property.id, "file.name".to_string()));
                continue;
            }
            if !is_exported(property) || !taken_keys.insert(property.name.to_lowercase()) {
                continue;
            }
            if let Some(reference) = property_reference(&property.name) {
                named.push((property.id, reference));
            }
        }
        Self { named }
    }

    fn of(&self, property: PropertyId) -> Option<&str> {
        self.named
            .iter()
            .find(|(candidate, _)| *candidate == property)
            .map(|(_, reference)| reference.as_str())
    }
}

/// A property as a `.base` file names it: the bare name when it is a plain
/// word, `note["Due date"]` otherwise. `None` for a name holding a quote or
/// a backslash, which the expression can't hold safely.
fn property_reference(name: &str) -> Option<String> {
    let mut characters = name.chars();
    let is_word = characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_');
    if is_word {
        return Some(name.to_string());
    }
    if name.contains(['"', '\\']) || name.chars().any(char::is_control) {
        return None;
    }
    Some(single_quoted(&format!("note[\"{name}\"]")))
}

/// A YAML single-quoted string: only the quote itself needs doubling.
fn single_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Appends one view to the `views:` list.
fn view_lines(
    lines: &mut Vec<String>,
    database: &Database,
    view: &View,
    references: &PropertyReferences,
) {
    let source = database.source();
    // A board needs a select or status property to group by; without one
    // it is a table.
    let grouping = match view.layout {
        ViewLayout::Board {
            group_by: Some(property),
        } => source
            .property(property)
            .zip(references.of(property))
            .filter(|(property, _)| options_of(property).is_some()),
        _ => None,
    };
    let view_type = match (&view.layout, &grouping) {
        (ViewLayout::Gallery, _) => "cards",
        (ViewLayout::Board { .. }, Some(_)) => "kanban",
        _ => "table",
    };
    lines.push(format!("  - type: {view_type}"));
    lines.push(format!("    name: {}", yaml_string(&view.name)));

    lines.push("    order:".to_string());
    for property in source.shown_properties(view) {
        if let Some(reference) = references.of(property.id) {
            lines.push(format!("      - {reference}"));
        }
    }

    let sorts: Vec<_> = view
        .sorts
        .iter()
        .filter_map(|sort| Some((references.of(sort.property)?, sort.direction)))
        .collect();
    if !sorts.is_empty() {
        lines.push("    sort:".to_string());
        for (reference, direction) in sorts {
            lines.push(format!("      - property: {reference}"));
            let direction = match direction {
                SortDirection::Ascending => "ASC",
                SortDirection::Descending => "DESC",
            };
            lines.push(format!("        direction: {direction}"));
        }
    }

    if let Some((property, reference)) = grouping {
        lines.push("    groupBy:".to_string());
        lines.push(format!("      property: {reference}"));
        lines.push("      direction: ASC".to_string());
        lines.push("    groupOrder:".to_string());
        for name in options_of(property).unwrap_or_default() {
            lines.push(format!("      - {}", yaml_string(&name)));
        }
    }
}

/// The names of a select or status property's options, in menu order;
/// `None` for any other property (it can't make a board's columns).
fn options_of(property: &Property) -> Option<Vec<String>> {
    match &property.kind {
        PropertyType::Select { options } => {
            Some(options.iter().map(|option| option.name.clone()).collect())
        }
        PropertyType::Status { options } => Some(
            options
                .iter()
                .map(|status| status.option.name.clone())
                .collect(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_are_named_as_they_are() {
        assert_eq!(property_reference("Status").as_deref(), Some("Status"));
        assert_eq!(
            property_reference("page_count").as_deref(),
            Some("page_count")
        );
    }

    #[test]
    fn other_names_are_note_properties() {
        assert_eq!(
            property_reference("Due date").as_deref(),
            Some("'note[\"Due date\"]'")
        );
        assert_eq!(
            property_reference("Prix €").as_deref(),
            Some("'note[\"Prix €\"]'")
        );
        assert_eq!(
            property_reference("2nd").as_deref(),
            Some("'note[\"2nd\"]'")
        );
    }

    #[test]
    fn a_name_with_a_quote_or_a_backslash_cannot_be_named() {
        assert_eq!(property_reference("Say \"hi\""), None);
        assert_eq!(property_reference("a\\b"), None);
    }

    #[test]
    fn a_single_quote_is_doubled() {
        assert_eq!(single_quoted("it's"), "'it''s'");
    }
}
