//! Boards: a view whose rows are cards in columns, one column per option
//! of a select or status property (ADR 0008).
//!
//! The rows a board shows are the ones its view shows, in the same order
//! (its filters and sorts, see `filter` and `sort`); the board only puts
//! them in columns. The first column holds the rows without a value ("No
//! Status"), then comes one column per option in menu order (a status's
//! options by group: To-do, In progress, Complete).
//!
//! The property a board groups by is part of its layout
//! ([`ViewLayout::Board`]). Only select and status properties can group a
//! board for now: a multi-select would put a row in several columns.

use super::{
    DataSource, DatabaseError, PropertyType, PropertyValue, RowContent, View, ViewLayout,
    ViewsEditor,
};
use crate::dates::CalendarDate;
use crate::ids::{DocumentId, PropertyId, SelectOptionId, ViewId};

/// One column of a board: an option and the rows holding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardColumn {
    /// The option of the column; `None` for the rows without a value.
    pub option: Option<SelectOptionId>,
    /// Its rows, in the view's order.
    pub rows: Vec<DocumentId>,
}

/// Whether a board can group its rows by a property of this type: select
/// and status.
pub fn can_group_by(kind: &PropertyType) -> bool {
    matches!(
        kind,
        PropertyType::Select { .. } | PropertyType::Status { .. }
    )
}

/// The options of a select or status property, in the order of a board's
/// columns: menu order, a status's options by group first.
fn options_in_column_order(kind: &PropertyType) -> Vec<SelectOptionId> {
    match kind {
        PropertyType::Select { options } => options.iter().map(|option| option.id).collect(),
        PropertyType::Status { options } => {
            let mut in_order: Vec<(usize, usize, SelectOptionId)> = options
                .iter()
                .enumerate()
                .map(|(position, status)| (status.group as usize, position, status.option.id))
                .collect();
            in_order.sort_by_key(|&(group, position, _)| (group, position));
            in_order.into_iter().map(|(_, _, id)| id).collect()
        }
        _ => Vec::new(),
    }
}

impl ViewsEditor<'_> {
    /// Makes a board group its rows by another property, or by none.
    /// Refused for a view that isn't a board, or a property that can't
    /// group a board (see [`can_group_by`]).
    pub fn set_board_group_by(
        &mut self,
        view: ViewId,
        group_by: Option<PropertyId>,
    ) -> Result<(), DatabaseError> {
        if let Some(property) = group_by {
            self.source.check_group_by(property)?;
        }
        match &mut self.view_mut(view)?.layout {
            ViewLayout::Board { group_by: current } => {
                *current = group_by;
                Ok(())
            }
            _ => Err(DatabaseError::NotABoard(view)),
        }
    }

    /// Boards that group by `property` stop grouping when it no longer can
    /// (removed, or changed to another type).
    pub(super) fn tidy_boards_of(&mut self, property: PropertyId) {
        let still_groups = self.source.check_group_by(property).is_ok();
        for view in self.views.iter_mut() {
            if let ViewLayout::Board { group_by } = &mut view.layout
                && *group_by == Some(property)
                && !still_groups
            {
                *group_by = None;
            }
        }
    }
}

impl DataSource {
    /// The property a new board of this database groups by: its first
    /// status property, or else its first select property.
    pub fn default_group_by(&self) -> Option<PropertyId> {
        let first_of = |wanted: fn(&PropertyType) -> bool| {
            self.properties()
                .iter()
                .find(|property| wanted(&property.kind))
                .map(|property| property.id)
        };
        first_of(|kind| matches!(kind, PropertyType::Status { .. }))
            .or_else(|| first_of(|kind| matches!(kind, PropertyType::Select { .. })))
    }

    /// Refuses a property that doesn't exist or can't group a board.
    pub(super) fn check_group_by(&self, property: PropertyId) -> Result<(), DatabaseError> {
        let definition = self
            .property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?;
        if !can_group_by(&definition.kind) {
            return Err(DatabaseError::CannotGroupBy(property));
        }
        Ok(())
    }

    /// The columns of a board: the rows `view` shows (filtered and sorted,
    /// seen from `today`), each in the column of its option. `None` when the
    /// view isn't a board, or groups by nothing.
    pub fn board_columns(
        &self,
        view: &View,
        rows: &[RowContent],
        today: CalendarDate,
    ) -> Option<Vec<BoardColumn>> {
        let ViewLayout::Board {
            group_by: Some(group_by),
        } = view.layout
        else {
            return None;
        };
        let property = self.property(group_by)?;
        let mut columns: Vec<BoardColumn> = std::iter::once(None)
            .chain(
                options_in_column_order(&property.kind)
                    .into_iter()
                    .map(Some),
            )
            .map(|option| BoardColumn {
                option,
                rows: Vec::new(),
            })
            .collect();
        let values_by_page: std::collections::HashMap<DocumentId, &RowContent> =
            rows.iter().map(|row| (row.page, row)).collect();
        for page in self.rows_in_view(view, rows, today) {
            let option = values_by_page
                .get(&page)
                .and_then(|row| self.visible_value(row.values, group_by))
                .and_then(|value| match value {
                    PropertyValue::Select(option) | PropertyValue::Status(option) => Some(*option),
                    _ => None,
                });
            let column = columns
                .iter_mut()
                .find(|column| column.option == option)
                .expect("every option of the property has a column");
            column.rows.push(page);
        }
        Some(columns)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::database::Database;
    use crate::database::{OptionColor, PagePropertiesValues, StatusGroup};

    /// A Friday.
    fn today() -> CalendarDate {
        CalendarDate::new(2026, 11, 27).unwrap()
    }

    /// A database with a status property, its board view, and rows with
    /// the given titles and statuses (an index in the status's options, or
    /// `None`).
    fn board_with(
        statuses: &[(&str, Option<usize>)],
    ) -> (
        Database,
        PropertyId,
        ViewId,
        Vec<(DocumentId, String, PagePropertiesValues)>,
    ) {
        let mut database = Database::new();
        let status = database
            .source_mut()
            .add_property("Status", PropertyType::status_with_default_options())
            .unwrap();
        let view = database.views_mut().add_view(
            "Board",
            ViewLayout::Board {
                group_by: Some(status),
            },
        );
        let options = database
            .source()
            .property(status)
            .unwrap()
            .kind
            .option_ids();
        let rows = statuses
            .iter()
            .map(|&(title, chosen)| {
                let mut values = PagePropertiesValues::new();
                if let Some(index) = chosen {
                    database
                        .source()
                        .set_value(&mut values, status, PropertyValue::Status(options[index]))
                        .unwrap();
                }
                (DocumentId::new(), title.to_string(), values)
            })
            .collect();
        (database, status, view, rows)
    }

    /// The titles in each column of a board.
    fn column_titles(
        database: &Database,
        view: ViewId,
        rows: &[(DocumentId, String, PagePropertiesValues)],
    ) -> Option<Vec<Vec<String>>> {
        let contents: Vec<RowContent> = rows
            .iter()
            .map(|(page, title, values)| RowContent {
                page: *page,
                title,
                values,
            })
            .collect();
        let columns = database
            .source()
            .board_columns(database.view(view)?, &contents, today())?;
        Some(
            columns
                .into_iter()
                .map(|column| {
                    column
                        .rows
                        .iter()
                        .map(|page| rows.iter().find(|row| row.0 == *page).unwrap().1.clone())
                        .collect()
                })
                .collect(),
        )
    }

    #[test]
    fn rows_go_to_the_column_of_their_option_and_empty_ones_first() {
        let (database, _, view, rows) = board_with(&[
            ("Dune", Some(2)),
            ("Emma", None),
            ("Sapiens", Some(0)),
            ("Persuasion", Some(2)),
        ]);
        assert_eq!(
            column_titles(&database, view, &rows),
            Some(vec![
                vec!["Emma".to_string()],
                vec!["Sapiens".to_string()],
                vec![],
                vec!["Dune".to_string(), "Persuasion".to_string()],
            ])
        );
    }

    #[test]
    fn status_columns_follow_the_groups() {
        let (mut database, status, view, rows) = board_with(&[]);
        // Added last to the menu, but in the To-do group.
        database
            .source_mut()
            .add_status_option(status, "Blocked", OptionColor::Red, StatusGroup::ToDo)
            .unwrap();
        let columns = column_titles(&database, view, &rows).unwrap();
        assert_eq!(columns.len(), 5);
        let contents: Vec<RowContent> = Vec::new();
        let options: Vec<Option<SelectOptionId>> = database
            .source()
            .board_columns(database.view(view).unwrap(), &contents, today())
            .unwrap()
            .into_iter()
            .map(|column| column.option)
            .collect();
        let ids = database
            .source()
            .property(status)
            .unwrap()
            .kind
            .option_ids();
        assert_eq!(
            options,
            [None, Some(ids[0]), Some(ids[3]), Some(ids[1]), Some(ids[2])]
        );
    }

    #[test]
    fn a_table_or_a_board_without_group_has_no_columns() {
        let (mut database, _, view, rows) = board_with(&[("Dune", Some(0))]);
        let table = database.views()[0].id;
        assert_eq!(column_titles(&database, table, &rows), None);
        database.views_mut().set_board_group_by(view, None).unwrap();
        assert_eq!(column_titles(&database, view, &rows), None);
    }

    #[test]
    fn the_default_group_is_the_first_status_then_the_first_select() {
        let mut database = Database::new();
        assert_eq!(database.source().default_group_by(), None);
        let kind = database
            .source_mut()
            .add_property(
                "Kind",
                PropertyType::Select {
                    options: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(database.source().default_group_by(), Some(kind));
        let status = database
            .source_mut()
            .add_property("Status", PropertyType::status_with_default_options())
            .unwrap();
        assert_eq!(database.source().default_group_by(), Some(status));
    }

    #[test]
    fn only_boards_group_and_only_by_select_or_status() {
        let (mut database, status, view, _) = board_with(&[]);
        let note = database
            .source_mut()
            .add_property("Note", PropertyType::Text)
            .unwrap();
        assert_eq!(
            database.views_mut().set_board_group_by(view, Some(note)),
            Err(DatabaseError::CannotGroupBy(note))
        );
        let table = database.views()[0].id;
        assert_eq!(
            database.views_mut().set_board_group_by(table, Some(status)),
            Err(DatabaseError::NotABoard(table))
        );
        database.views[1].layout = ViewLayout::Board {
            group_by: Some(note),
        };
        assert_eq!(database.validate(), Err(DatabaseError::CannotGroupBy(note)));
    }

    #[test]
    fn a_board_stops_grouping_by_a_removed_or_changed_property() {
        let (mut database, status, view, _) = board_with(&[]);
        database
            .change_property_type(
                status,
                PropertyType::Text,
                [&mut PagePropertiesValues::new()],
            )
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().layout,
            ViewLayout::Board { group_by: None }
        );
        assert_eq!(database.validate(), Ok(()));

        let kind = database
            .source_mut()
            .add_property(
                "Kind",
                PropertyType::Select {
                    options: Vec::new(),
                },
            )
            .unwrap();
        database
            .views_mut()
            .set_board_group_by(view, Some(kind))
            .unwrap();
        database
            .remove_property(kind, [&mut PagePropertiesValues::new()])
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().layout,
            ViewLayout::Board { group_by: None }
        );
        assert_eq!(database.validate(), Ok(()));
    }

    proptest! {
        /// Whatever the statuses, every row the view shows is in exactly
        /// one column, the one of its option.
        #[test]
        fn every_row_is_in_exactly_one_column(
            statuses in prop::collection::vec(prop::option::of(0usize..3), 0..30),
        ) {
            let named: Vec<(String, Option<usize>)> = statuses
                .iter()
                .enumerate()
                .map(|(index, status)| (index.to_string(), *status))
                .collect();
            let borrowed: Vec<(&str, Option<usize>)> =
                named.iter().map(|(name, status)| (name.as_str(), *status)).collect();
            let (database, _, view, rows) = board_with(&borrowed);
            let columns = column_titles(&database, view, &rows).unwrap();
            let mut seen: Vec<usize> = columns
                .iter()
                .flatten()
                .map(|title| title.parse().unwrap())
                .collect();
            seen.sort();
            prop_assert_eq!(seen, (0..statuses.len()).collect::<Vec<_>>());
            for (column_index, column) in columns.iter().enumerate() {
                for title in column {
                    let index: usize = title.parse().unwrap();
                    // Column 0 is "No Status"; the default options are
                    // already in group order.
                    let expected = statuses[index].map_or(0, |option| option + 1);
                    prop_assert_eq!(column_index, expected);
                }
            }
        }
    }
}
