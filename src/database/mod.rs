//! Databases: documents whose pages share properties (ADR 0008).
//!
//! A database **defines** properties (the columns of its table). It lives in
//! a page of the workspace (`Page::database`), and its rows are real pages:
//! the sub-pages of that page, in the order kept here. Its properties and
//! rows form its [`DataSource`], kept apart from its views (ADR 0023). **The values belong
//! to the pages**:
//! each page keeps its values in a [`PagePropertiesValues`], wherever it is. A
//! database shows the values its pages hold for its properties; a page that
//! leaves keeps them, hidden, and finds them again when it comes back. A
//! page entering a database is matched to its properties
//! ([`DataSource::adopt`]).
//!
//! - `data_source`: [`DataSource`], the properties and the rows;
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
//!   [`ViewsEditor`], changing a list of views;
//! - `board`: [`BoardColumn`], a board's rows in columns;
//! - `invariants`: the rules of a database, checked by
//!   [`Database::validate`].

mod adoption;
mod board;
mod conversion;
mod data_source;
mod date_filter;
mod date_value;
mod editing;
mod filter;
mod input;
mod invariants;
mod merged;
mod names;
mod page_properties_values;
mod property;
mod rows;
mod sort;
mod value;
mod view;

pub use board::{BoardColumn, can_group_by};
pub use data_source::DataSource;
pub use date_filter::DateTarget;
pub use filter::{Filter, FilterCondition};
pub use invariants::DatabaseError;
pub(crate) use merged::DatabaseParts;
pub use names::comparable_text;
pub use page_properties_values::{PagePropertiesValues, PageProperty};
pub use property::{
    Currency, NumberFormat, NumberStyle, OptionColor, Property, PropertyType, SelectOption,
    StatusGroup, StatusOption,
};
pub use sort::{RowContent, Sort, SortDirection};
pub use value::PropertyValue;
pub use view::{
    CardSize, ColumnWidth, FIRST_VIEW_NAME, MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, PageOpening,
    RowLimit, View, ViewLayout, ViewsEditor,
};

use serde::{Deserialize, Serialize};

/// A database: its data (a [`DataSource`]: properties and rows) and its
/// views (ADR 0023).
///
/// It has no id of its own: it is held by a page (`Page::database`), whose
/// id, title and icon are the database's.
///
/// The fields are private: every change goes through a method that keeps the
/// rules of [`Database::validate`] (a single title, first; unique ids…).
/// Changes to the data are made on [`Database::source_mut`], except those
/// that also concern the views ([`Database::remove_property`],
/// [`Database::change_property_type`], [`Database::remove_option`]).
/// Methods that change a property also update the values of the pages in
/// the database, which the caller passes in.
///
/// Saved, a database is its properties, its rows, its views, whether it
/// was made in a page, then whether it is locked, one after the other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Database {
    /// The properties and rows.
    source: DataSource,
    /// The ways of showing the database, in tab order: at least one.
    views: Vec<View>,
    /// Whether it was made by a view block in a page ("New data source",
    /// ADR 0023): it then sits at the top level, but the sidebar lists it
    /// only through the pages that show it, as long as one does.
    made_in_a_page: bool,
    /// Whether its views, properties and values are locked in the views
    /// (format 15, ADR 0051): pages can still be added and removed, and
    /// edited in themselves.
    locked: bool,
}

impl Database {
    /// Creates a database without rows, with a single property, the title,
    /// named "Name", and a single table view showing it.
    pub fn new() -> Self {
        Self {
            source: DataSource::new(),
            views: vec![View::new(FIRST_VIEW_NAME, ViewLayout::Table)],
            made_in_a_page: false,
            locked: false,
        }
    }

    /// Whether its views, properties and values are locked in the views
    /// (ADR 0051).
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Locks or unlocks the database. Only the workspace calls this, as it
    /// also makes the undo step.
    pub(crate) fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
    }

    /// Whether it was made by a view block in a page, and is listed in the
    /// sidebar only through the pages that show it (ADR 0023).
    pub fn is_made_in_a_page(&self) -> bool {
        self.made_in_a_page
    }

    /// Marks a database made by a view block in a page. Only the workspace
    /// calls this, as it also makes the block.
    pub(crate) fn mark_made_in_a_page(&mut self) {
        self.made_in_a_page = true;
    }

    /// The data of the database: its properties and its rows.
    pub fn source(&self) -> &DataSource {
        &self.source
    }

    /// The data of the database, to change it. The changes that also
    /// concern the views are not offered there: they are methods of the
    /// database itself.
    pub fn source_mut(&mut self) -> &mut DataSource {
        &mut self.source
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
    fn a_new_database_has_a_valid_source_and_one_table_view() {
        let database = Database::new();
        assert_eq!(database.source().properties().len(), 1);
        assert_eq!(database.source().title_property().kind, PropertyType::Title);
        assert!(database.source().rows().is_empty());
        assert_eq!(database.views().len(), 1);
        assert_eq!(database.views()[0].layout, ViewLayout::Table);
        assert_eq!(database.validate(), Ok(()));
    }
}
