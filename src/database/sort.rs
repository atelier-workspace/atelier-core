//! Sorts: the order in which a view shows the rows (ADR 0008).
//!
//! A view lists its sorts, most important first. Each one orders the rows
//! by one property, ascending or descending. Rows a sort finds equal are
//! ordered by the next sort, and rows every sort finds equal keep their
//! manual order (the drag handle's). Empty cells always go last, whatever
//! the direction.
//!
//! Sorting reads each cell once: it turns it into a [`SortKey`], a value
//! that is quick to compare (a text made comparable, an option's place in
//! its menu…), then sorts the rows by their keys. With 10,000 rows a sort
//! compares about 130,000 pairs of rows: computing the keys once, instead
//! of at every comparison, keeps it fast.
//!
//! The created and last edited times have no value yet (the pages don't
//! keep their dates): their cells are empty, so sorting by them keeps the
//! manual order until they do.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::{
    DataSource, DatabaseError, PagePropertiesValues, PropertyType, PropertyValue, View,
    ViewsEditor, comparable_text,
};
use crate::dates::CalendarDate;
use crate::ids::{DocumentId, PropertyId, ViewId};

/// Which way a sort orders the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    /// A to Z, smallest number first, options in menu order, unticked boxes
    /// first.
    Ascending,
    /// The reverse: Z to A, largest number first…
    Descending,
}

/// One sort of a view: the rows ordered by one property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    /// The property whose cells order the rows.
    pub property: PropertyId,
    /// Ascending or descending.
    pub direction: SortDirection,
}

/// What a view needs to know about one row to place it: its page, its
/// title and its values. The workspace gathers them
/// ([`Workspace::rows_in_view`](crate::Workspace::rows_in_view)); the tests
/// build them by hand.
#[derive(Clone, Copy, Debug)]
pub struct RowContent<'row> {
    /// The row's page.
    pub page: DocumentId,
    /// The page's title: the value of the title property.
    pub title: &'row str,
    /// The page's property values.
    pub values: &'row PagePropertiesValues,
}

impl ViewsEditor<'_> {
    /// Sorts a view by a property. A property the view doesn't sort by yet
    /// becomes its last sort (the least important); one it already sorts by
    /// keeps its place and takes the new direction.
    ///
    /// Refused, changing nothing, for an unknown view or property.
    pub fn set_sort(
        &mut self,
        view: ViewId,
        property: PropertyId,
        direction: SortDirection,
    ) -> Result<(), DatabaseError> {
        self.source.property_index(property)?;
        let view = self.view_mut(view)?;
        match view.sorts.iter_mut().find(|sort| sort.property == property) {
            Some(sort) => sort.direction = direction,
            None => view.sorts.push(Sort {
                property,
                direction,
            }),
        }
        Ok(())
    }

    /// Stops sorting a view by a property. Changes nothing if the view
    /// doesn't sort by it. Refused for an unknown view.
    pub fn remove_sort(&mut self, view: ViewId, property: PropertyId) -> Result<(), DatabaseError> {
        self.view_mut(view)?
            .sorts
            .retain(|sort| sort.property != property);
        Ok(())
    }

    /// Stops sorting a view at all: it shows the rows in their manual
    /// order again. Refused for an unknown view.
    pub fn remove_all_sorts(&mut self, view: ViewId) -> Result<(), DatabaseError> {
        self.view_mut(view)?.sorts.clear();
        Ok(())
    }
}

impl DataSource {
    /// The rows a view shows, in the order it shows them. `rows` are the
    /// rows in their manual order (the order of [`DataSource::rows`](super::DataSource::rows)); the
    /// result keeps those passing the view's filters (see `filter`), seen
    /// from `today` for relative days, ordered by its sorts.
    ///
    /// ```
    /// use atelier_core::{
    ///     CalendarDate, Database, DocumentId, PagePropertiesValues, RowContent, SortDirection,
    /// };
    ///
    /// let mut database = Database::new();
    /// let view = database.views()[0].id;
    /// let title = database.source().title_property().id;
    /// database.views_mut().set_sort(view, title, SortDirection::Ascending)?;
    ///
    /// let no_values = PagePropertiesValues::new();
    /// let (dune, emma) = (DocumentId::new(), DocumentId::new());
    /// let rows = [
    ///     RowContent { page: emma, title: "Emma", values: &no_values },
    ///     RowContent { page: dune, title: "Dune", values: &no_values },
    /// ];
    /// let view = database.view(view).unwrap();
    /// let today = CalendarDate::new(2026, 11, 27).unwrap();
    /// assert_eq!(database.source().rows_in_view(view, &rows, today), [dune, emma]);
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn rows_in_view(
        &self,
        view: &View,
        rows: &[RowContent],
        today: CalendarDate,
    ) -> Vec<DocumentId> {
        // Each row with the keys of its cells, one per sort.
        let mut keyed_rows: Vec<(DocumentId, Vec<Option<SortKey>>)> = rows
            .iter()
            .filter(|row| self.passes_filters(view, row, today))
            .map(|row| {
                let keys = view
                    .sorts
                    .iter()
                    .map(|sort| self.cell_sort_key(row, sort.property))
                    .collect();
                (row.page, keys)
            })
            .collect();
        // `sort_by` is stable: rows the sorts find equal keep their manual
        // order.
        keyed_rows.sort_by(|(_, first_keys), (_, second_keys)| {
            compare_rows(&view.sorts, first_keys, second_keys)
        });
        keyed_rows.into_iter().map(|(page, _)| page).collect()
    }

    /// The sort key of one cell of a row, `None` if the cell is empty (or
    /// the property doesn't exist).
    fn cell_sort_key(&self, row: &RowContent, property: PropertyId) -> Option<SortKey> {
        let property = self.property(property)?;
        if property.kind == PropertyType::Title {
            return text_key(row.title);
        }
        let value = self.visible_value(row.values, property.id)?;
        sort_key(&property.kind, value)
    }
}

/// A cell turned into something quick to compare. Two cells of the same
/// property always give the same kind of key.
#[derive(Clone, Debug, PartialEq)]
enum SortKey {
    /// A text, made comparable: lowercase, without accents (see
    /// [`comparable_text`]), so "émile" sorts with "Emma".
    Text(String),
    /// A number.
    Number(f64),
    /// One option's place: its status group first (To-do, then In progress,
    /// then Complete; always 0 for a select), then its position in the
    /// menu.
    OptionPlace {
        /// The status group's rank: 0, 1 or 2.
        group: usize,
        /// The option's position in the property's menu.
        position: usize,
    },
    /// The menu positions of a multi-select's options, in the order the
    /// page lists them.
    OptionPositions(Vec<usize>),
    /// A checkbox: unticked (`false`) sorts before ticked.
    Checkbox(bool),
    /// A date: by its start, then its end (a single day before a period
    /// starting that day). The same day, a date without a time sorts
    /// before one with a time.
    Date {
        /// The day, or the period's first day.
        start: CalendarDate,
        /// The period's last day; `None` for a single day.
        end: Option<CalendarDate>,
    },
}

/// The key of a text cell or of a title, `None` when it is blank.
fn text_key(text: &str) -> Option<SortKey> {
    let comparable = comparable_text(text);
    if comparable.is_empty() {
        None
    } else {
        Some(SortKey::Text(comparable))
    }
}

/// The sort key of a value of a property of type `kind`, `None` when the
/// cell counts as empty: blank text, a multi-select without options, an
/// option the property doesn't have, or a value that doesn't fit the type.
///
/// - text, URL, email, phone: [`text_key`];
/// - number: the number;
/// - select: `OptionPlace { group: 0, position }`, its position in the menu;
/// - status: `OptionPlace` with the rank of its group (To-do 0, In
///   progress 1, Complete 2) and its position in the menu;
/// - multi-select: the positions of its options, skipping unknown ones;
/// - checkbox: whether it is ticked.
fn sort_key(kind: &PropertyType, value: &PropertyValue) -> Option<SortKey> {
    match (kind, value) {
        (PropertyType::Text, PropertyValue::Text(text))
        | (PropertyType::Url, PropertyValue::Url(text))
        | (PropertyType::Email, PropertyValue::Email(text))
        | (PropertyType::Phone, PropertyValue::Phone(text)) => text_key(text),
        (PropertyType::Number { .. }, PropertyValue::Number(number)) => {
            Some(SortKey::Number(*number))
        }
        (PropertyType::Checkbox, PropertyValue::Checkbox(ticked)) => {
            Some(SortKey::Checkbox(*ticked))
        }
        (PropertyType::Date, PropertyValue::Date { start, end, .. }) => Some(SortKey::Date {
            start: *start,
            end: *end,
        }),
        (PropertyType::Select { options }, PropertyValue::Select(option_id)) => {
            let position = options.iter().position(|option| option.id == *option_id)?;
            Some(SortKey::OptionPlace { group: 0, position })
        }
        (PropertyType::Status { options }, PropertyValue::Status(option_id)) => {
            let position = options
                .iter()
                .position(|status| status.option.id == *option_id)?;
            Some(SortKey::OptionPlace {
                // The groups are declared in their order: To-do, In
                // progress, Complete.
                group: options[position].group as usize,
                position,
            })
        }
        (PropertyType::MultiSelect { options }, PropertyValue::MultiSelect(option_ids)) => {
            let positions: Vec<usize> = option_ids
                .iter()
                .filter_map(|option_id| options.iter().position(|option| option.id == *option_id))
                .collect();
            if positions.is_empty() {
                None
            } else {
                Some(SortKey::OptionPositions(positions))
            }
        }
        // A value that doesn't fit the type, or a type without values
        // (title, times).
        _ => None,
    }
}

/// Compares two keys of the same property, in ascending order.
fn compare_keys(first: &SortKey, second: &SortKey) -> Ordering {
    match (first, second) {
        (SortKey::Text(first), SortKey::Text(second)) => first.cmp(second),
        // `f64` has no total order because of NaN; the database refuses
        // NaN, and `total_cmp` orders every number anyway.
        (SortKey::Number(first), SortKey::Number(second)) => first.total_cmp(second),
        (
            SortKey::OptionPlace {
                group: first_group,
                position: first_position,
            },
            SortKey::OptionPlace {
                group: second_group,
                position: second_position,
            },
        ) => (first_group, first_position).cmp(&(second_group, second_position)),
        (SortKey::OptionPositions(first), SortKey::OptionPositions(second)) => first.cmp(second),
        (SortKey::Checkbox(first), SortKey::Checkbox(second)) => first.cmp(second),
        (
            SortKey::Date {
                start: first_start,
                end: first_end,
            },
            SortKey::Date {
                start: second_start,
                end: second_end,
            },
        ) => (first_start, first_end).cmp(&(second_start, second_end)),
        // Keys of one property are always of one kind.
        _ => Ordering::Equal,
    }
}

/// Compares two rows by their keys, one per sort, most important first.
/// Empty cells go last whatever the direction.
fn compare_rows(
    sorts: &[Sort],
    first_keys: &[Option<SortKey>],
    second_keys: &[Option<SortKey>],
) -> Ordering {
    for (sort, (first_key, second_key)) in sorts.iter().zip(first_keys.iter().zip(second_keys)) {
        let ordering = match (first_key, second_key) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(first_key), Some(second_key)) => {
                let ascending = compare_keys(first_key, second_key);
                match sort.direction {
                    SortDirection::Ascending => ascending,
                    SortDirection::Descending => ascending.reverse(),
                }
            }
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::database::Database;
    use crate::database::{OptionColor, StatusGroup};
    use crate::ids::SelectOptionId;

    /// A row of a test database: its page, title and values.
    struct TestRow {
        page: DocumentId,
        title: String,
        values: PagePropertiesValues,
    }

    impl TestRow {
        fn new(title: &str) -> Self {
            Self {
                page: DocumentId::new(),
                title: title.to_string(),
                values: PagePropertiesValues::new(),
            }
        }
    }

    /// The titles of `rows` in the order the first view shows them.
    fn titles_in_view(database: &Database, rows: &[TestRow]) -> Vec<String> {
        let contents: Vec<RowContent> = rows
            .iter()
            .map(|row| RowContent {
                page: row.page,
                title: &row.title,
                values: &row.values,
            })
            .collect();
        database
            .source()
            .rows_in_view(
                &database.views()[0],
                &contents,
                CalendarDate::new(2026, 11, 27).unwrap(),
            )
            .into_iter()
            .map(|page| {
                let row = rows.iter().find(|row| row.page == page).unwrap();
                row.title.clone()
            })
            .collect()
    }

    /// A database with the given rows and a property of type `kind`, the
    /// rows' values for it (`None`: empty), and the id of the property and
    /// of the first view.
    fn database_with(
        kind: PropertyType,
        cells: Vec<(&str, Option<PropertyValue>)>,
    ) -> (Database, Vec<TestRow>, PropertyId, ViewId) {
        let mut database = Database::new();
        let property = database.source_mut().add_property("Cell", kind).unwrap();
        let view = database.views()[0].id;
        let rows = cells
            .into_iter()
            .map(|(title, value)| {
                let mut row = TestRow::new(title);
                if let Some(value) = value {
                    database
                        .source()
                        .set_value(&mut row.values, property, value)
                        .unwrap();
                }
                row
            })
            .collect();
        (database, rows, property, view)
    }

    fn text(text: &str) -> PropertyValue {
        PropertyValue::Text(text.to_string())
    }

    // Setting and removing sorts.

    #[test]
    fn a_new_sort_goes_last_and_an_existing_one_changes_direction() {
        let (mut database, _, cell, view) = database_with(PropertyType::Text, vec![]);
        let title = database.source().title_property().id;
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        database
            .views_mut()
            .set_sort(view, title, SortDirection::Ascending)
            .unwrap();
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Descending)
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().sorts,
            vec![
                Sort {
                    property: cell,
                    direction: SortDirection::Descending
                },
                Sort {
                    property: title,
                    direction: SortDirection::Ascending
                },
            ]
        );
        database.views_mut().remove_sort(view, cell).unwrap();
        assert_eq!(database.view(view).unwrap().sorts.len(), 1);
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn sorts_on_unknown_views_or_properties_are_refused() {
        let (mut database, _, cell, view) = database_with(PropertyType::Text, vec![]);
        let unknown_property = PropertyId::new();
        assert_eq!(
            database
                .views_mut()
                .set_sort(view, unknown_property, SortDirection::Ascending),
            Err(DatabaseError::UnknownProperty(unknown_property))
        );
        let unknown_view = ViewId::new();
        assert_eq!(
            database
                .views_mut()
                .set_sort(unknown_view, cell, SortDirection::Ascending),
            Err(DatabaseError::UnknownView(unknown_view))
        );
        assert!(database.view(view).unwrap().sorts.is_empty());
    }

    #[test]
    fn removing_all_sorts_gives_the_manual_order_back() {
        let (mut database, _, cell, view) = database_with(PropertyType::Text, vec![]);
        let title = database.source().title_property().id;
        for property in [title, cell] {
            database
                .views_mut()
                .set_sort(view, property, SortDirection::Ascending)
                .unwrap();
        }
        database.views_mut().remove_all_sorts(view).unwrap();
        assert!(database.view(view).unwrap().sorts.is_empty());
        let unknown_view = ViewId::new();
        assert_eq!(
            database.views_mut().remove_all_sorts(unknown_view),
            Err(DatabaseError::UnknownView(unknown_view))
        );
    }

    #[test]
    fn removing_a_property_removes_its_sorts() {
        let (mut database, _, cell, view) = database_with(PropertyType::Text, vec![]);
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        database
            .remove_property(cell, [&mut PagePropertiesValues::new()])
            .unwrap();
        assert!(database.view(view).unwrap().sorts.is_empty());
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn validate_reports_broken_sorts() {
        let (mut database, _, cell, _) = database_with(PropertyType::Text, vec![]);
        let ascending = |property| Sort {
            property,
            direction: SortDirection::Ascending,
        };
        let unknown = PropertyId::new();
        database.views[0].sorts = vec![ascending(unknown)];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::UnknownProperty(unknown))
        );
        database.views[0].sorts = vec![ascending(cell), ascending(cell)];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::DuplicateProperty(cell))
        );
    }

    // Ordering the rows.

    #[test]
    fn without_sorts_the_manual_order_is_kept() {
        let (database, rows, _, _) = database_with(
            PropertyType::Text,
            vec![("Emma", None), ("Dune", None), ("Sapiens", None)],
        );
        assert_eq!(
            titles_in_view(&database, &rows),
            ["Emma", "Dune", "Sapiens"]
        );
    }

    #[test]
    fn titles_sort_without_case_or_accents_and_untitled_rows_go_last() {
        let (mut database, rows, _, view) = database_with(
            PropertyType::Text,
            vec![("emma", None), ("", None), ("Émile", None), ("Dune", None)],
        );
        let title = database.source().title_property().id;
        database
            .views_mut()
            .set_sort(view, title, SortDirection::Ascending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["Dune", "Émile", "emma", ""]
        );
        database
            .views_mut()
            .set_sort(view, title, SortDirection::Descending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["emma", "Émile", "Dune", ""]
        );
    }

    #[test]
    fn numbers_sort_by_value_and_empty_cells_go_last_both_ways() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Number {
                format: Default::default(),
            },
            vec![
                ("ten", Some(PropertyValue::Number(10.))),
                ("none", None),
                ("minus two", Some(PropertyValue::Number(-2.))),
                ("three", Some(PropertyValue::Number(3.))),
            ],
        );
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["minus two", "three", "ten", "none"]
        );
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Descending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["ten", "three", "minus two", "none"]
        );
    }

    #[test]
    fn selects_sort_in_menu_order() {
        let (mut database, mut rows, cell, view) = database_with(
            PropertyType::Select {
                options: Vec::new(),
            },
            vec![("high", None), ("low", None), ("none", None)],
        );
        let low = database
            .source_mut()
            .add_select_option(cell, "Low", OptionColor::Green)
            .unwrap();
        let high = database
            .source_mut()
            .add_select_option(cell, "High", OptionColor::Red)
            .unwrap();
        database
            .source()
            .set_value(&mut rows[0].values, cell, PropertyValue::Select(high))
            .unwrap();
        database
            .source()
            .set_value(&mut rows[1].values, cell, PropertyValue::Select(low))
            .unwrap();
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        // "Low" comes first in the menu, though "High" is first in A to Z.
        assert_eq!(titles_in_view(&database, &rows), ["low", "high", "none"]);
    }

    #[test]
    fn statuses_sort_by_group_then_menu_order() {
        let (mut database, mut rows, cell, view) = database_with(
            PropertyType::status_with_default_options(),
            vec![("done", None), ("blocked", None), ("started", None)],
        );
        // Added last to the menu, but in the To-do group.
        let blocked = database
            .source_mut()
            .add_status_option(cell, "Blocked", OptionColor::Red, StatusGroup::ToDo)
            .unwrap();
        let option_named = |database: &Database, name: &str| -> SelectOptionId {
            match &database.source().property(cell).unwrap().kind {
                PropertyType::Status { options } => {
                    options
                        .iter()
                        .find(|status| status.option.name == name)
                        .unwrap()
                        .option
                        .id
                }
                _ => unreachable!(),
            }
        };
        let done = option_named(&database, "Done");
        let in_progress = option_named(&database, "In progress");
        for (row, option) in rows.iter_mut().zip([done, blocked, in_progress]) {
            database
                .source()
                .set_value(&mut row.values, cell, PropertyValue::Status(option))
                .unwrap();
        }
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["blocked", "started", "done"]
        );
    }

    #[test]
    fn unticked_boxes_sort_before_ticked_ones() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Checkbox,
            vec![
                ("ticked", Some(PropertyValue::Checkbox(true))),
                ("unticked", Some(PropertyValue::Checkbox(false))),
            ],
        );
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        assert_eq!(titles_in_view(&database, &rows), ["unticked", "ticked"]);
    }

    #[test]
    fn a_second_sort_orders_what_the_first_finds_equal() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Text,
            vec![
                ("Dune", Some(text("Herbert"))),
                ("Emma", Some(text("Austen"))),
                ("Children of Dune", Some(text("Herbert"))),
                ("Persuasion", Some(text("austen"))),
            ],
        );
        let title = database.source().title_property().id;
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        // Without a second sort, equal authors keep the manual order.
        assert_eq!(
            titles_in_view(&database, &rows),
            ["Emma", "Persuasion", "Dune", "Children of Dune"]
        );
        database
            .views_mut()
            .set_sort(view, title, SortDirection::Ascending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["Emma", "Persuasion", "Children of Dune", "Dune"]
        );
    }

    // The exercise: turning a value into its sort key.

    #[test]
    fn sort_keys_of_texts_are_comparable_and_blank_texts_have_none() {
        assert_eq!(
            sort_key(&PropertyType::Text, &text(" Émile ")),
            Some(SortKey::Text("emile".to_string()))
        );
        assert_eq!(
            sort_key(
                &PropertyType::Url,
                &PropertyValue::Url("Example.org".into())
            ),
            Some(SortKey::Text("example.org".to_string()))
        );
        assert_eq!(sort_key(&PropertyType::Text, &text("   ")), None);
    }

    #[test]
    fn sort_keys_of_numbers_and_checkboxes_are_their_value() {
        let number = PropertyType::Number {
            format: Default::default(),
        };
        assert_eq!(
            sort_key(&number, &PropertyValue::Number(4.5)),
            Some(SortKey::Number(4.5))
        );
        assert_eq!(
            sort_key(&PropertyType::Checkbox, &PropertyValue::Checkbox(false)),
            Some(SortKey::Checkbox(false))
        );
    }

    #[test]
    fn sort_keys_of_options_are_their_place_in_the_menu() {
        let mut database = Database::new();
        let tags = database
            .source_mut()
            .add_property(
                "Tags",
                PropertyType::MultiSelect {
                    options: Vec::new(),
                },
            )
            .unwrap();
        let [novel, classic, short] = ["Novel", "Classic", "Short"].map(|name| {
            database
                .source_mut()
                .add_select_option(tags, name, OptionColor::Default)
                .unwrap()
        });
        let kind = database.source().property(tags).unwrap().kind.clone();
        assert_eq!(
            sort_key(&kind, &PropertyValue::MultiSelect(vec![short, novel])),
            Some(SortKey::OptionPositions(vec![2, 0]))
        );
        // An unknown option is skipped; no option left: empty.
        assert_eq!(
            sort_key(
                &kind,
                &PropertyValue::MultiSelect(vec![SelectOptionId::new(), classic])
            ),
            Some(SortKey::OptionPositions(vec![1]))
        );
        assert_eq!(sort_key(&kind, &PropertyValue::MultiSelect(vec![])), None);

        let status = PropertyType::status_with_default_options();
        let PropertyType::Status { options } = &status else {
            unreachable!()
        };
        let done = options[2].option.id;
        assert_eq!(
            sort_key(&status, &PropertyValue::Status(done)),
            Some(SortKey::OptionPlace {
                group: 2,
                position: 2
            })
        );
        assert_eq!(
            sort_key(&status, &PropertyValue::Status(SelectOptionId::new())),
            None
        );
    }

    #[test]
    fn sort_keys_of_values_that_do_not_fit_the_type_are_none() {
        assert_eq!(sort_key(&PropertyType::Checkbox, &text("yes")), None);
        assert_eq!(
            sort_key(&PropertyType::CreatedTime, &PropertyValue::Number(1.)),
            None
        );
    }

    #[test]
    fn dates_sort_by_start_then_end_and_untimed_days_first() {
        let day = |month, day| CalendarDate::new(2026, month, day).unwrap();
        let date = |start, end| {
            Some(PropertyValue::Date {
                start,
                end,
                reminder: None,
            })
        };
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Date,
            vec![
                ("holidays", date(day(12, 24), Some(day(12, 28)))),
                (
                    "evening",
                    date(day(12, 24).with_time(crate::TimeOfDay::new(18, 0)), None),
                ),
                ("none", None),
                ("christmas eve", date(day(12, 24), None)),
                ("november", date(day(11, 30), None)),
            ],
        );
        database
            .views_mut()
            .set_sort(view, cell, SortDirection::Ascending)
            .unwrap();
        assert_eq!(
            titles_in_view(&database, &rows),
            ["november", "christmas eve", "holidays", "evening", "none"]
        );
    }

    proptest! {
        /// Whatever the numbers, sorting keeps every row once, puts the
        /// numbers in order and the empty cells last.
        #[test]
        fn sorting_numbers_only_reorders_the_rows(
            cells in prop::collection::vec(prop::option::of(-1000i32..1000), 0..30),
            descending in any::<bool>(),
        ) {
            let named_cells: Vec<(String, Option<PropertyValue>)> = cells
                .iter()
                .enumerate()
                .map(|(index, cell)| {
                    (index.to_string(), cell.map(|number| PropertyValue::Number(number.into())))
                })
                .collect();
            let (mut database, rows, cell, view) = database_with(
                PropertyType::Number { format: Default::default() },
                named_cells.iter().map(|(name, value)| (name.as_str(), value.clone())).collect(),
            );
            let direction = if descending {
                SortDirection::Descending
            } else {
                SortDirection::Ascending
            };
            database.views_mut().set_sort(view, cell, direction).unwrap();
            let titles = titles_in_view(&database, &rows);

            let mut sorted_titles = titles.clone();
            let mut original_titles: Vec<String> = rows.iter().map(|row| row.title.clone()).collect();
            sorted_titles.sort();
            original_titles.sort();
            prop_assert_eq!(sorted_titles, original_titles);

            let shown_cells: Vec<Option<i32>> = titles
                .iter()
                .map(|title| cells[title.parse::<usize>().unwrap()])
                .collect();
            let filled_count = shown_cells.iter().filter(|cell| cell.is_some()).count();
            prop_assert!(shown_cells[filled_count..].iter().all(Option::is_none));
            let numbers: Vec<i32> = shown_cells.iter().flatten().copied().collect();
            for pair in numbers.windows(2) {
                if descending {
                    prop_assert!(pair[0] >= pair[1]);
                } else {
                    prop_assert!(pair[0] <= pair[1]);
                }
            }
        }
    }
}
