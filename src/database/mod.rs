//! Databases: documents whose pages share properties (ADR 0008).
//!
//! A database **defines** properties (the columns of its table). Its rows
//! are real pages of the workspace, and **the values belong to the pages**:
//! each page keeps its values in a [`PagePropertiesValues`], wherever it is. A
//! database shows the values its pages hold for its properties; a page that
//! leaves keeps them, hidden, and finds them again when it comes back. A
//! page entering a database is matched to its properties
//! ([`Database::adopt`]).
//!
//! - `property`: [`Property`], [`PropertyType`] and their settings;
//! - `value`: [`PropertyValue`], one value;
//! - `page_properties_values`: [`PagePropertiesValues`], every property value of one page, with snapshots;
//! - `editing`: changing properties and options, setting values;
//! - `adoption`: matching a page that enters the database;
//! - `conversion`: turning a value into another type;
//! - `names`: comparing names without case or accents;
//! - `invariants`: the rules of a database, checked by
//!   [`Database::validate`].

mod adoption;
mod conversion;
mod editing;
mod invariants;
mod names;
mod page_properties_values;
mod property;
mod value;

pub use invariants::DatabaseError;
pub use page_properties_values::{PagePropertiesValues, PageProperty};
pub use property::{
    Currency, NumberFormat, NumberStyle, OptionColor, Property, PropertyType, SelectOption,
    StatusGroup, StatusOption,
};
pub use value::PropertyValue;

use serde::{Deserialize, Serialize};

use crate::ids::{DocumentId, PropertyId};

/// A database: the definition of its properties.
///
/// The fields are private: every change goes through a method that keeps the
/// rules of [`Database::validate`] (a single title, first; unique ids…).
/// Methods that change a property also update the values of the pages in
/// the database, which the caller passes in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Database {
    id: DocumentId,
    properties: Vec<Property>,
}

impl Database {
    /// Creates a database with a fresh id and a single property, the title,
    /// named "Name" as in Notion.
    pub fn new() -> Self {
        Self {
            id: DocumentId::new(),
            properties: vec![Property::new("Name", PropertyType::Title)],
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
