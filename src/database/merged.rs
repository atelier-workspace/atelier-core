//! A database as its sync copy holds it (ADR 0082): built from its parts,
//! and repaired after a merge.
//!
//! The copy keeps each property and each view as a value of its own, so
//! two devices changing two different ones both keep their change. A merge
//! can then leave what no single device wrote: a view sorting by a
//! property deleted on the other device, a filter on an option deleted
//! there, the title property away from the first column, no view at all
//! (each device deleted a different one of two). Reading the copy repairs
//! these the way the database's own edits would, the same on every device.

use std::collections::HashSet;

use super::{DataSource, Database, FIRST_VIEW_NAME, Property, PropertyType, View, ViewLayout};
use crate::ids::{DocumentId, PropertyId, ViewId};

/// The parts of a database its sync copy keeps apart.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DatabaseParts {
    /// The properties, in column order.
    pub(crate) properties: Vec<Property>,
    /// The views, in tab order.
    pub(crate) views: Vec<View>,
    /// See [`Database::is_made_in_a_page`].
    pub(crate) made_in_a_page: bool,
    /// See [`Database::is_locked`].
    pub(crate) locked: bool,
}

impl Database {
    /// The parts of the database its sync copy keeps apart. Its rows are
    /// not among them: the workspace's tree holds their order.
    pub(crate) fn parts(&self) -> DatabaseParts {
        DatabaseParts {
            properties: self.source.properties.clone(),
            views: self.views.clone(),
            made_in_a_page: self.made_in_a_page,
            locked: self.locked,
        }
    }

    /// The database of `database_id` made of `parts`, as merged from
    /// several devices, with `rows`, repaired (see the module's doc).
    /// Not validated: the caller checks it.
    pub(crate) fn from_merged_parts(
        database_id: DocumentId,
        parts: DatabaseParts,
        rows: Vec<DocumentId>,
    ) -> Database {
        let mut properties = parts.properties;
        // The title first, as it always is.
        if let Some(title_index) = properties
            .iter()
            .position(|property| property.kind == PropertyType::Title)
            && title_index > 0
        {
            let title = properties.remove(title_index);
            properties.insert(0, title);
        }
        let mut views = parts.views;
        if views.is_empty() {
            // Each device deleted a different view: one is made again, with
            // an id every device gives it (the database's own).
            let mut view = View::new(FIRST_VIEW_NAME, ViewLayout::Table);
            view.id = ViewId(database_id.0);
            views.push(view);
        }
        let mut database = Database {
            source: DataSource { properties, rows },
            views,
            made_in_a_page: parts.made_in_a_page,
            locked: parts.locked,
        };
        database.forget_missing_properties();
        let property_ids: Vec<PropertyId> = database
            .source
            .properties
            .iter()
            .map(|property| property.id)
            .collect();
        let mut views_editor = database.views_mut();
        for property in property_ids {
            views_editor.tidy_filters_of(property);
            views_editor.tidy_boards_of(property);
        }
        database
    }

    /// Makes every view forget the properties the database no longer has.
    fn forget_missing_properties(&mut self) {
        let existing: HashSet<PropertyId> = self
            .source
            .properties
            .iter()
            .map(|property| property.id)
            .collect();
        let mut named: HashSet<PropertyId> = HashSet::new();
        for view in &self.views {
            named.extend(view.hidden_properties.iter().copied());
            named.extend(view.property_order.iter().copied());
            named.extend(view.column_widths.iter().map(|column| column.property));
            named.extend(view.sorts.iter().map(|sort| sort.property));
            named.extend(view.filters.iter().map(|filter| filter.property));
            if let ViewLayout::Board {
                group_by: Some(property),
            } = view.layout
            {
                named.insert(property);
            }
        }
        let mut views_editor = self.views_mut();
        for missing in named.difference(&existing) {
            views_editor.forget_property(*missing);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{Sort, SortDirection};

    fn database_with_status() -> (Database, PropertyId) {
        let mut database = Database::new();
        let status = Property::new("Status", PropertyType::Text);
        let status_id = status.id;
        database.source.properties.push(status);
        (database, status_id)
    }

    #[test]
    fn parts_give_the_database_back() {
        let (database, _) = database_with_status();
        let id = DocumentId::new();
        let rebuilt = Database::from_merged_parts(id, database.parts(), Vec::new());
        assert_eq!(rebuilt, database);
    }

    #[test]
    fn a_view_forgets_a_property_deleted_elsewhere() {
        let (mut database, status) = database_with_status();
        database.views[0].sorts.push(Sort {
            property: status,
            direction: SortDirection::Ascending,
        });
        database.views[0].hidden_properties.push(status);
        let mut parts = database.parts();
        parts.properties.retain(|property| property.id != status);

        let rebuilt = Database::from_merged_parts(DocumentId::new(), parts, Vec::new());

        assert!(rebuilt.views[0].sorts.is_empty());
        assert!(rebuilt.views[0].hidden_properties.is_empty());
        assert_eq!(rebuilt.validate(), Ok(()));
    }

    #[test]
    fn the_title_comes_back_first_and_a_database_without_views_gets_one() {
        let (database, _) = database_with_status();
        let mut parts = database.parts();
        parts.properties.reverse();
        parts.views.clear();
        let id = DocumentId::new();

        let rebuilt = Database::from_merged_parts(id, parts.clone(), Vec::new());

        assert_eq!(rebuilt.source.properties[0].kind, PropertyType::Title);
        assert_eq!(rebuilt.views.len(), 1);
        assert_eq!(rebuilt.validate(), Ok(()));
        // Every device makes the same view.
        assert_eq!(Database::from_merged_parts(id, parts, Vec::new()), rebuilt);
    }
}
