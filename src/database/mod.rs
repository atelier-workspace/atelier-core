//! Databases: documents whose pages share properties (ADR 0008).
//!
//! A database defines its **properties** once (the columns of its table);
//! each of its **rows** is a real page of the workspace, and holds a value
//! for each property. The pages themselves (title, blocks) live in the
//! workspace like any page: the database keeps what is specific to it, the
//! properties and the values of every row, so a table can be drawn, sorted
//! and filtered without loading a single page.
//!
//! - `property`: [`Property`], [`PropertyType`] and their settings;
//! - `value`: [`PropertyValue`], the value of one property in one page;
//! - `editing`: adding, renaming, moving and removing properties and
//!   options, adding rows, setting values;
//! - `invariants`: the rules a database always respects, checked by
//!   [`Database::validate`].

mod editing;
mod invariants;
mod property;
mod value;

pub use invariants::DatabaseError;
pub use property::{
    Currency, NumberFormat, NumberStyle, OptionColor, Property, PropertyType, SelectOption,
    StatusGroup, StatusOption,
};
pub use value::PropertyValue;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{DocumentId, PropertyId};

/// A database: its properties, and the values of each of its pages.
///
/// The fields are private: every change goes through a method that keeps the
/// rules of [`Database::validate`] (a single title, first; values matching
/// their property's type; options that exist…).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Database {
    id: DocumentId,
    properties: Vec<Property>,
    rows: Vec<Row>,
}

/// One page of a database, and its values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// The page this row is: its title and blocks live in the workspace.
    pub page: DocumentId,
    /// The value of each property, by property. A property without an entry
    /// is an empty cell.
    values: BTreeMap<PropertyId, PropertyValue>,
}

impl Row {
    fn new(page: DocumentId) -> Self {
        Self {
            page,
            values: BTreeMap::new(),
        }
    }

    /// The value of a property in this row, if the cell isn't empty.
    pub fn value(&self, property: PropertyId) -> Option<&PropertyValue> {
        self.values.get(&property)
    }
}

impl Database {
    /// Creates an empty database with a fresh id and a single property, the
    /// title, named "Name" as in Notion.
    pub fn new() -> Self {
        Self {
            id: DocumentId::new(),
            properties: vec![Property::new("Name", PropertyType::Title)],
            rows: Vec::new(),
        }
    }

    /// The database's id in the workspace.
    pub fn id(&self) -> DocumentId {
        self.id
    }

    /// The properties, in column order. The first one is always the title.
    pub fn properties(&self) -> &[Property] {
        &self.properties
    }

    /// The property with this id, if it exists.
    pub fn property(&self, property: PropertyId) -> Option<&Property> {
        self.properties
            .iter()
            .find(|candidate| candidate.id == property)
    }

    /// The title property (always the first one).
    pub fn title_property(&self) -> &Property {
        &self.properties[0]
    }

    /// The rows, in their manual order (views can sort them differently).
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The row of this page, if the page belongs to the database.
    pub fn row(&self, page: DocumentId) -> Option<&Row> {
        self.rows.iter().find(|row| row.page == page)
    }

    /// The value of a property in a page, if the cell isn't empty.
    pub fn value(&self, page: DocumentId, property: PropertyId) -> Option<&PropertyValue> {
        self.row(page)?.value(property)
    }
}

impl Default for Database {
    /// Same as [`Database::new`].
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_database_only_has_a_title_named_name() {
        let database = Database::new();
        assert_eq!(database.properties().len(), 1);
        assert_eq!(database.title_property().name, "Name");
        assert_eq!(database.title_property().kind, PropertyType::Title);
        assert!(database.rows().is_empty());
        assert_eq!(database.validate(), Ok(()));
    }
}
