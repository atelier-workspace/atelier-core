//! The data of a database: its properties and its rows (ADR 0023).
//!
//! A [`DataSource`] holds what a database **is**, apart from how it is
//! shown: the properties defined once for every page, and the pages that
//! are its rows, in their manual order. The views that show it are kept
//! beside it, in the [`Database`](super::Database).
//!
//! The values themselves belong to the pages ([`PagePropertiesValues`]): a
//! data source only says which values it shows.

use serde::{Deserialize, Serialize};

use super::{PagePropertiesValues, PageProperty, Property, PropertyType, PropertyValue};
use crate::ids::{DocumentId, PropertyId};

/// The properties of a database and the order of its rows.
///
/// It has no id of its own: a database holds exactly one data source, so
/// the database's document id names it.
///
/// The fields are private: every change goes through a method that keeps the
/// rules of [`Database::validate`](super::Database::validate) (a single
/// title, first; unique ids…). The changes that also concern the views
/// (removing a property, changing its type, removing an option) are made
/// through the [`Database`](super::Database), which tidies its views too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DataSource {
    /// The properties, in column order. The first one is always the title.
    pub(super) properties: Vec<Property>,
    /// The pages of the database, in their manual order (new rows go last).
    pub(super) rows: Vec<DocumentId>,
}

impl DataSource {
    /// Creates a data source without rows, with a single property, the
    /// title, named "Name".
    pub fn new() -> Self {
        Self {
            properties: vec![Property::new("Name", PropertyType::Title)],
            rows: Vec::new(),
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

    /// Gives every row its new id, and forgets those without one, for a
    /// database imported with new ids whose file left some rows out.
    pub(crate) fn rewrite_rows(&mut self, new_id_of: impl Fn(DocumentId) -> Option<DocumentId>) {
        self.rows = self.rows.iter().filter_map(|&row| new_id_of(row)).collect();
    }

    /// Forgets every row, for a copied database whose rows are not copied.
    pub(crate) fn clear_rows(&mut self) {
        self.rows.clear();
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

impl Default for DataSource {
    /// Same as [`DataSource::new`].
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_data_source_only_has_a_title_named_name() {
        let source = DataSource::new();
        assert_eq!(source.properties().len(), 1);
        assert_eq!(source.title_property().name, "Name");
        assert_eq!(source.title_property().kind, PropertyType::Title);
        assert!(source.rows().is_empty());
    }

    #[test]
    fn values_of_other_databases_are_hidden() {
        let mut first = DataSource::new();
        let state = first.add_property("State", PropertyType::Text).unwrap();
        let mut page = PagePropertiesValues::new();
        first
            .set_value(&mut page, state, PropertyValue::Text("Draft".into()))
            .unwrap();
        let entry = page.entry(state).unwrap();
        assert!(first.is_visible(entry));
        assert!(!DataSource::new().is_visible(entry));
        assert_eq!(
            first.visible_value(&page, state),
            Some(&PropertyValue::Text("Draft".into()))
        );
    }
}
