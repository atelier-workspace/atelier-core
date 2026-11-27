//! Databases: documents whose pages share properties (ADR 0008).
//!
//! A database **defines** properties (the columns of its table). It lives in
//! a page of the workspace (`Page::database`), and its rows are real pages:
//! the sub-pages of that page, in the order kept here. **The values belong
//! to the pages**:
//! each page keeps its values in a [`PagePropertiesValues`], wherever it is. A
//! database shows the values its pages hold for its properties; a page that
//! leaves keeps them, hidden, and finds them again when it comes back. A
//! page entering a database is matched to its properties
//! ([`Database::adopt`]).
//!
//! - `property`: [`Property`], [`PropertyType`] and their settings;
//! - `value`: [`PropertyValue`], one value;
//! - `date_value`: dates and periods in cells, typed and shown;
//! - `date_filter`: [`DateTarget`], the day a date filter compares with;
//! - `page_properties_values`: [`PagePropertiesValues`], every property value of one page, with snapshots;
//! - `editing`: changing properties and options, setting values;
//! - `input`: the text typed in a cell, read back as a value;
//! - `adoption`: matching a page that enters the database;
//! - `conversion`: turning a value into another type;
//! - `names`: comparing names without case or accents;
//! - `rows`: the manual order of the rows;
//! - `sort`: [`Sort`], ordering a view's rows by its properties;
//! - `filter`: [`Filter`], choosing which rows a view shows;
//! - `view`: [`View`], one way of showing the database (a tab), and
//!   changing views;
//! - `board`: [`BoardColumn`], a board's rows in columns;
//! - `invariants`: the rules of a database, checked by
//!   [`Database::validate`].

mod adoption;
mod board;
mod conversion;
mod date_filter;
mod date_value;
mod editing;
mod filter;
mod input;
mod invariants;
mod names;
mod page_properties_values;
mod property;
mod rows;
mod sort;
mod value;
mod view;

pub use board::{BoardColumn, can_group_by};
pub use date_filter::DateTarget;
pub use filter::{Filter, FilterCondition};
pub use invariants::DatabaseError;
pub use names::comparable_text;
pub use page_properties_values::{PagePropertiesValues, PageProperty};
pub use property::{
    Currency, NumberFormat, NumberStyle, OptionColor, Property, PropertyType, SelectOption,
    StatusGroup, StatusOption,
};
pub use sort::{RowContent, Sort, SortDirection};
pub use value::PropertyValue;
pub use view::{
    ColumnWidth, FIRST_VIEW_NAME, MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, View, ViewLayout,
};

use serde::{Deserialize, Serialize};

use crate::ids::{DocumentId, PropertyId};

/// A database: the definition of its properties, the order of its rows, and
/// its views.
///
/// It has no id of its own: it is held by a page (`Page::database`), whose
/// id, title and icon are the database's.
///
/// The fields are private: every change goes through a method that keeps the
/// rules of [`Database::validate`] (a single title, first; unique ids…).
/// Methods that change a property also update the values of the pages in
/// the database, which the caller passes in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Database {
    properties: Vec<Property>,
    /// The pages of the database, in their manual order (new rows go last).
    rows: Vec<DocumentId>,
    /// The ways of showing the database, in tab order: at least one.
    views: Vec<View>,
}

impl Database {
    /// Creates a database without rows, with a single property, the title,
    /// named "Name" as in Notion, and a single table view showing it.
    pub fn new() -> Self {
        Self {
            properties: vec![Property::new("Name", PropertyType::Title)],
            rows: Vec::new(),
            views: vec![View::new(FIRST_VIEW_NAME, ViewLayout::Table)],
        }
    }

    /// The pages of the database, in their manual order.
    pub fn rows(&self) -> &[DocumentId] {
        &self.rows
    }

    /// Renames every row, for a copied database whose rows are copied too.
    pub(crate) fn replace_rows(&mut self, new_id_of: impl Fn(DocumentId) -> DocumentId) {
        for row in &mut self.rows {
            *row = new_id_of(*row);
        }
    }

    /// Adds a page at the end of the rows. Only the workspace calls this, as
    /// it also creates the page.
    pub(crate) fn add_row(&mut self, page: DocumentId) {
        self.rows.push(page);
    }

    /// Removes a page from the rows and returns the index it had, `None` if
    /// it wasn't a row. Only the workspace calls this, as it also deletes or
    /// moves the page.
    pub(crate) fn remove_row(&mut self, page: DocumentId) -> Option<usize> {
        let row_index = self.rows.iter().position(|&row| row == page)?;
        self.rows.remove(row_index);
        Some(row_index)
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

    /// Whether this database shows a page's value: one of its properties has
    /// the value's id and accepts it. Otherwise the value is hidden (the page
    /// got it elsewhere, or the property changed type): it stays in the page,
    /// out of sight, and exports, sharing and AI don't see it.
    pub fn is_visible(&self, page_property: &PageProperty) -> bool {
        self.property(page_property.property.id)
            .is_some_and(|property| {
                property.kind.stores_value() && property.kind.accepts(&page_property.value)
            })
    }

    /// The value this database shows for a property of a page, if the cell
    /// isn't empty.
    pub fn visible_value<'page>(
        &self,
        page: &'page PagePropertiesValues,
        property: PropertyId,
    ) -> Option<&'page PropertyValue> {
        page.entry(property)
            .filter(|page_property| self.is_visible(page_property))
            .map(|page_property| &page_property.value)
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
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn values_of_other_databases_are_hidden() {
        let mut first = Database::new();
        let state = first.add_property("State", PropertyType::Text).unwrap();
        let mut page = PagePropertiesValues::new();
        first
            .set_value(&mut page, state, PropertyValue::Text("Draft".into()))
            .unwrap();
        let entry = page.entry(state).unwrap();
        assert!(first.is_visible(entry));
        assert!(!Database::new().is_visible(entry));
        assert_eq!(
            first.visible_value(&page, state),
            Some(&PropertyValue::Text("Draft".into()))
        );
    }
}
