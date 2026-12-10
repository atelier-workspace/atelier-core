//! Filters: which rows a view shows (ADR 0008).
//!
//! A view lists filters; a row is shown only if it passes **all** of them.
//! Each filter checks one property with a condition that fits its type:
//!
//! | Condition | Types |
//! |---|---|
//! | is empty, is not empty | every type but the checkbox and the times |
//! | text is, contains, does not contain | title, text, URL, email, phone |
//! | number =, >, < | number |
//! | is any of, is none of (options) | select, status, multi-select |
//! | is checked, is not checked | checkbox |
//! | date is, before, after, on or before, on or after | date |
//!
//! Date conditions compare days, and their day can stay relative ("before
//! today"): see `date_filter`. Filters are looked at from a given `today`.
//! Text compares without case or accents ([`comparable_text`]), as the
//! sorts do. A condition not filled in yet (blank text, no number, no
//! option chosen) lets every row through: a filter just added hides
//! nothing until the user says what to look for.
//!
//! A property can be filtered more than once ("Price > 10" and "Price <
//! 50"), so filters are found by their position in the view's list.
//!
//! The created and last edited times can't be filtered yet: pages don't
//! keep their dates.

use serde::{Deserialize, Serialize};

use super::date_filter::{DateComparison, DateTarget, date_matches};
use super::{
    DataSource, DatabaseError, PropertyType, PropertyValue, RowContent, View, ViewsEditor,
    comparable_text,
};
use crate::dates::CalendarDate;
use crate::ids::{PropertyId, SelectOptionId, ViewId};

/// One filter of a view: a property and the condition its cells must meet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    /// The property whose cells are checked.
    pub property: PropertyId,
    /// What they must be.
    pub condition: FilterCondition,
}

/// What a filter requires of a cell. See the module documentation for
/// which conditions fit which property types.
///
/// A new variant goes **last**: the saved format stores a condition by its
/// position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FilterCondition {
    /// The cell is empty.
    IsEmpty,
    /// The cell is not empty.
    IsNotEmpty,
    /// The text is this one (blank: every row).
    TextIs(String),
    /// The text contains this one (blank: every row).
    TextContains(String),
    /// The text doesn't contain this one (blank: every row). An empty cell
    /// passes.
    TextDoesNotContain(String),
    /// The number equals this one (`None`: every row).
    NumberEquals(Option<f64>),
    /// The number is greater than this one (`None`: every row).
    NumberGreaterThan(Option<f64>),
    /// The number is less than this one (`None`: every row).
    NumberLessThan(Option<f64>),
    /// The cell holds one of these options (none chosen: every row). A
    /// multi-select passes if one of its options is among them.
    IsAnyOf(Vec<SelectOptionId>),
    /// The cell holds none of these options (none chosen: every row). An
    /// empty cell passes.
    IsNoneOf(Vec<SelectOptionId>),
    /// The box is ticked (`true`) or not (`false`).
    IsChecked(bool),
    /// The date is on this day, or the period includes it (`None`: every
    /// row).
    DateIs(Option<DateTarget>),
    /// The date, or the whole period, is before this day (`None`: every
    /// row).
    DateBefore(Option<DateTarget>),
    /// The date, or the whole period, is after this day (`None`: every
    /// row).
    DateAfter(Option<DateTarget>),
    /// The date, or the period's start, is on or before this day (`None`:
    /// every row).
    DateOnOrBefore(Option<DateTarget>),
    /// The date, or the period's end, is on or after this day (`None`:
    /// every row).
    DateOnOrAfter(Option<DateTarget>),
}

impl FilterCondition {
    /// Whether the condition can check a property of this type (see the
    /// module documentation). Numbers must be finite.
    pub fn fits(&self, kind: &PropertyType) -> bool {
        let is_text = matches!(
            kind,
            PropertyType::Title
                | PropertyType::Text
                | PropertyType::Url
                | PropertyType::Email
                | PropertyType::Phone
        );
        let has_options = matches!(
            kind,
            PropertyType::Select { .. }
                | PropertyType::MultiSelect { .. }
                | PropertyType::Status { .. }
        );
        match self {
            FilterCondition::IsEmpty | FilterCondition::IsNotEmpty => !matches!(
                kind,
                PropertyType::Checkbox | PropertyType::CreatedTime | PropertyType::LastEditedTime
            ),
            FilterCondition::TextIs(_)
            | FilterCondition::TextContains(_)
            | FilterCondition::TextDoesNotContain(_) => is_text,
            FilterCondition::NumberEquals(number)
            | FilterCondition::NumberGreaterThan(number)
            | FilterCondition::NumberLessThan(number) => {
                matches!(kind, PropertyType::Number { .. })
                    && number.is_none_or(|number| number.is_finite())
            }
            FilterCondition::IsAnyOf(options) | FilterCondition::IsNoneOf(options) => {
                let known_options = kind.option_ids();
                has_options && options.iter().all(|option| known_options.contains(option))
            }
            FilterCondition::IsChecked(_) => matches!(kind, PropertyType::Checkbox),
            FilterCondition::DateIs(target)
            | FilterCondition::DateBefore(target)
            | FilterCondition::DateAfter(target)
            | FilterCondition::DateOnOrBefore(target)
            | FilterCondition::DateOnOrAfter(target) => {
                let day_is_valid = match target {
                    Some(DateTarget::Day(day)) => day.is_valid(),
                    _ => true,
                };
                *kind == PropertyType::Date && day_is_valid
            }
        }
    }

    /// Whether a cell meets the condition, seen from `today` (for relative
    /// days). `value` is the value the database shows (`None`: an empty
    /// cell); a title is passed as a text value.
    pub fn matches(&self, value: Option<&PropertyValue>, today: CalendarDate) -> bool {
        let is_empty = value.is_none_or(PropertyValue::is_empty);
        match self {
            FilterCondition::IsEmpty => is_empty,
            FilterCondition::IsNotEmpty => !is_empty,
            FilterCondition::TextIs(wanted) => {
                text_matches(wanted, value, |text, wanted| text == wanted)
            }
            FilterCondition::TextContains(wanted) => {
                text_matches(wanted, value, |text, wanted| text.contains(wanted))
            }
            FilterCondition::TextDoesNotContain(wanted) => {
                let unwanted_is_blank = comparable_text(wanted).is_empty();
                unwanted_is_blank
                    || !text_matches(wanted, value, |text, wanted| text.contains(wanted))
            }
            FilterCondition::NumberEquals(wanted) => {
                number_matches(*wanted, value, |number, wanted| number == wanted)
            }
            FilterCondition::NumberGreaterThan(wanted) => {
                number_matches(*wanted, value, |number, wanted| number > wanted)
            }
            FilterCondition::NumberLessThan(wanted) => {
                number_matches(*wanted, value, |number, wanted| number < wanted)
            }
            FilterCondition::IsAnyOf(wanted) => {
                wanted.is_empty() || chosen_options(value).iter().any(|id| wanted.contains(id))
            }
            FilterCondition::IsNoneOf(unwanted) => {
                !chosen_options(value).iter().any(|id| unwanted.contains(id))
            }
            // A row that was never ticked has no value: it is unticked.
            FilterCondition::IsChecked(wanted) => {
                let is_ticked = matches!(value, Some(PropertyValue::Checkbox(true)));
                is_ticked == *wanted
            }
            FilterCondition::DateIs(target) => {
                date_matches(DateComparison::Is, *target, value, today)
            }
            FilterCondition::DateBefore(target) => {
                date_matches(DateComparison::Before, *target, value, today)
            }
            FilterCondition::DateAfter(target) => {
                date_matches(DateComparison::After, *target, value, today)
            }
            FilterCondition::DateOnOrBefore(target) => {
                date_matches(DateComparison::OnOrBefore, *target, value, today)
            }
            FilterCondition::DateOnOrAfter(target) => {
                date_matches(DateComparison::OnOrAfter, *target, value, today)
            }
        }
    }
}

/// A text condition: blank `wanted` lets every row through; otherwise the
/// cell's text and `wanted`, both made comparable, must pass `test`. An
/// empty cell or a value that isn't text doesn't pass.
fn text_matches(
    wanted: &str,
    value: Option<&PropertyValue>,
    test: impl Fn(&str, &str) -> bool,
) -> bool {
    let wanted = comparable_text(wanted);
    if wanted.is_empty() {
        return true;
    }
    match value {
        Some(
            PropertyValue::Text(text)
            | PropertyValue::Url(text)
            | PropertyValue::Email(text)
            | PropertyValue::Phone(text),
        ) => test(&comparable_text(text), &wanted),
        _ => false,
    }
}

/// A number condition: no `wanted` number lets every row through;
/// otherwise the cell's number must pass `test`. An empty cell doesn't
/// pass.
fn number_matches(
    wanted: Option<f64>,
    value: Option<&PropertyValue>,
    test: impl Fn(f64, f64) -> bool,
) -> bool {
    let Some(wanted) = wanted else {
        return true;
    };
    match value {
        Some(PropertyValue::Number(number)) => test(*number, wanted),
        _ => false,
    }
}

/// The options a cell holds: one for a select or status, any number for a
/// multi-select, none otherwise.
fn chosen_options(value: Option<&PropertyValue>) -> Vec<SelectOptionId> {
    match value {
        Some(PropertyValue::Select(option) | PropertyValue::Status(option)) => vec![*option],
        Some(PropertyValue::MultiSelect(options)) => options.clone(),
        _ => Vec::new(),
    }
}

impl ViewsEditor<'_> {
    /// Adds a filter at the end of a view's filters, and returns its
    /// position. Refused, changing nothing, for an unknown view or
    /// property, or a condition that doesn't fit the property's type.
    pub fn add_filter(&mut self, view: ViewId, filter: Filter) -> Result<usize, DatabaseError> {
        self.source.check_filter(&filter)?;
        let view = self.view_mut(view)?;
        view.filters.push(filter);
        Ok(view.filters.len() - 1)
    }

    /// Replaces the filter at `position` in a view's filters (to change
    /// its property or its condition). Refused like
    /// [`ViewsEditor::add_filter`], or for a position with no filter.
    pub fn set_filter(
        &mut self,
        view: ViewId,
        position: usize,
        filter: Filter,
    ) -> Result<(), DatabaseError> {
        self.source.check_filter(&filter)?;
        let slot = self
            .view_mut(view)?
            .filters
            .get_mut(position)
            .ok_or(DatabaseError::UnknownFilter(position))?;
        *slot = filter;
        Ok(())
    }

    /// Removes the filter at `position` in a view's filters. Refused for an
    /// unknown view or a position with no filter.
    pub fn remove_filter(&mut self, view: ViewId, position: usize) -> Result<(), DatabaseError> {
        let filters = &mut self.view_mut(view)?.filters;
        if position >= filters.len() {
            return Err(DatabaseError::UnknownFilter(position));
        }
        filters.remove(position);
        Ok(())
    }

    /// Keeps the filters on a property valid after its options or its type
    /// changed: removed options leave the option lists, and filters whose
    /// condition no longer fits the type are removed.
    pub(super) fn tidy_filters_of(&mut self, property: PropertyId) {
        let Some(kind) = self
            .source
            .property(property)
            .map(|found| found.kind.clone())
        else {
            return;
        };
        let known_options = kind.option_ids();
        for view in self.views.iter_mut() {
            for filter in &mut view.filters {
                if filter.property != property {
                    continue;
                }
                if let FilterCondition::IsAnyOf(options) | FilterCondition::IsNoneOf(options) =
                    &mut filter.condition
                {
                    options.retain(|option| known_options.contains(option));
                }
            }
            view.filters
                .retain(|filter| filter.property != property || filter.condition.fits(&kind));
        }
    }
}

impl DataSource {
    /// Whether a row passes every filter of a view, seen from `today`.
    pub(super) fn passes_filters(
        &self,
        view: &View,
        row: &RowContent,
        today: CalendarDate,
    ) -> bool {
        view.filters.iter().all(|filter| {
            let Some(property) = self.property(filter.property) else {
                return true;
            };
            if property.kind == PropertyType::Title {
                let title = PropertyValue::Text(row.title.to_string());
                return filter.condition.matches(Some(&title), today);
            }
            let value = self.visible_value(row.values, property.id);
            filter.condition.matches(value, today)
        })
    }

    /// The values a row added to a view should get so that its filters
    /// don't hide it right away, where one value is enough: the text of a
    /// "text is", the number of a "number =", the first option of an "is
    /// any of", a ticked or unticked box, the day of a "date is" (seen from
    /// `today`). The title is left to the user.
    ///
    /// Each property gets at most one value, from its first such filter.
    pub fn values_for_new_row(
        &self,
        view: &View,
        today: CalendarDate,
    ) -> Vec<(PropertyId, PropertyValue)> {
        let mut values: Vec<(PropertyId, PropertyValue)> = Vec::new();
        for filter in &view.filters {
            let Some(property) = self.property(filter.property) else {
                continue;
            };
            if !property.kind.stores_value()
                || values.iter().any(|(given, _)| *given == property.id)
            {
                continue;
            }
            let value = match (&filter.condition, &property.kind) {
                (FilterCondition::TextIs(text), kind) if !comparable_text(text).is_empty() => {
                    match kind {
                        PropertyType::Text => Some(PropertyValue::Text(text.clone())),
                        PropertyType::Url => Some(PropertyValue::Url(text.clone())),
                        PropertyType::Email => Some(PropertyValue::Email(text.clone())),
                        PropertyType::Phone => Some(PropertyValue::Phone(text.clone())),
                        _ => None,
                    }
                }
                (FilterCondition::NumberEquals(Some(number)), _) => {
                    Some(PropertyValue::Number(*number))
                }
                (FilterCondition::IsAnyOf(options), kind) => options
                    .first()
                    .and_then(|&option| kind.option_value(option)),
                (FilterCondition::IsChecked(ticked), _) => Some(PropertyValue::Checkbox(*ticked)),
                (FilterCondition::DateIs(Some(target)), _) => Some(PropertyValue::Date {
                    start: target.resolve(today),
                    end: None,
                    reminder: None,
                }),
                _ => None,
            };
            if let Some(value) = value.filter(|value| property.kind.accepts(value)) {
                values.push((property.id, value));
            }
        }
        values
    }

    /// Refuses a filter on an unknown property, or whose condition doesn't
    /// fit the property's type.
    pub(super) fn check_filter(&self, filter: &Filter) -> Result<(), DatabaseError> {
        let property = self
            .property(filter.property)
            .ok_or(DatabaseError::UnknownProperty(filter.property))?;
        if !filter.condition.fits(&property.kind) {
            return Err(DatabaseError::FilterNotAccepted(filter.property));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::database::Database;
    use crate::database::{OptionColor, PagePropertiesValues};
    use crate::ids::DocumentId;

    /// A row of a test database: its page, title and values.
    struct TestRow {
        page: DocumentId,
        title: String,
        values: PagePropertiesValues,
    }

    /// The titles of the rows the first view shows, in order.
    fn shown_titles(database: &Database, rows: &[TestRow]) -> Vec<String> {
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

    /// A database with a property of type `kind` and rows with the given
    /// titles and values for it (`None`: empty), with the property's and
    /// the first view's ids.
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
                let mut values = PagePropertiesValues::new();
                if let Some(value) = value {
                    database
                        .source()
                        .set_value(&mut values, property, value)
                        .unwrap();
                }
                TestRow {
                    page: DocumentId::new(),
                    title: title.to_string(),
                    values,
                }
            })
            .collect();
        (database, rows, property, view)
    }

    fn text(text: &str) -> Option<PropertyValue> {
        Some(PropertyValue::Text(text.to_string()))
    }

    fn number(number: f64) -> Option<PropertyValue> {
        Some(PropertyValue::Number(number))
    }

    fn filter(property: PropertyId, condition: FilterCondition) -> Filter {
        Filter {
            property,
            condition,
        }
    }

    // Which rows pass.

    #[test]
    fn text_filters_ignore_case_and_accents() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Text,
            vec![
                ("a", text("Émile Zola")),
                ("b", text("Jane Austen")),
                ("c", None),
            ],
        );
        database
            .views_mut()
            .add_filter(
                view,
                filter(cell, FilterCondition::TextContains("EMILE".into())),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["a"]);

        database
            .views_mut()
            .set_filter(
                view,
                0,
                filter(cell, FilterCondition::TextIs("jane austen".into())),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["b"]);

        database
            .views_mut()
            .set_filter(
                view,
                0,
                filter(cell, FilterCondition::TextDoesNotContain("zola".into())),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["b", "c"]);
    }

    #[test]
    fn the_title_can_be_filtered() {
        let (mut database, rows, _, view) = database_with(
            PropertyType::Text,
            vec![("Dune", None), ("Children of Dune", None), ("Emma", None)],
        );
        let title = database.source().title_property().id;
        database
            .views_mut()
            .add_filter(
                view,
                filter(title, FilterCondition::TextContains("dune".into())),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["Dune", "Children of Dune"]);
    }

    #[test]
    fn a_condition_not_filled_in_hides_nothing() {
        let (mut database, rows, cell, view) =
            database_with(PropertyType::Text, vec![("a", text("x")), ("b", None)]);
        database
            .views_mut()
            .add_filter(
                view,
                filter(cell, FilterCondition::TextContains("  ".into())),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["a", "b"]);
    }

    #[test]
    fn empty_and_not_empty() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Text,
            vec![
                ("filled", text("x")),
                ("blank", text("  ")),
                ("missing", None),
            ],
        );
        database
            .views_mut()
            .add_filter(view, filter(cell, FilterCondition::IsEmpty))
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["blank", "missing"]);
        database
            .views_mut()
            .set_filter(view, 0, filter(cell, FilterCondition::IsNotEmpty))
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["filled"]);
    }

    #[test]
    fn two_number_filters_make_a_range() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Number {
                format: Default::default(),
            },
            vec![
                ("five", number(5.)),
                ("twenty", number(20.)),
                ("eighty", number(80.)),
                ("none", None),
            ],
        );
        database
            .views_mut()
            .add_filter(
                view,
                filter(cell, FilterCondition::NumberGreaterThan(Some(10.))),
            )
            .unwrap();
        database
            .views_mut()
            .add_filter(
                view,
                filter(cell, FilterCondition::NumberLessThan(Some(50.))),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["twenty"]);
        database
            .views_mut()
            .set_filter(
                view,
                1,
                filter(cell, FilterCondition::NumberEquals(Some(80.))),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["eighty"]);
    }

    #[test]
    fn options_are_matched_by_any_of_and_none_of() {
        let (mut database, mut rows, cell, view) = database_with(
            PropertyType::MultiSelect {
                options: Vec::new(),
            },
            vec![
                ("novel", None),
                ("essay", None),
                ("both", None),
                ("none", None),
            ],
        );
        let [novel, essay] = ["Novel", "Essay"].map(|name| {
            database
                .source_mut()
                .add_select_option(cell, name, OptionColor::Default)
                .unwrap()
        });
        for (row, chosen) in rows
            .iter_mut()
            .zip([vec![novel], vec![essay], vec![novel, essay]])
        {
            database
                .source()
                .set_value(&mut row.values, cell, PropertyValue::MultiSelect(chosen))
                .unwrap();
        }
        database
            .views_mut()
            .add_filter(view, filter(cell, FilterCondition::IsAnyOf(vec![novel])))
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["novel", "both"]);
        database
            .views_mut()
            .set_filter(
                view,
                0,
                filter(cell, FilterCondition::IsNoneOf(vec![novel])),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["essay", "none"]);
    }

    #[test]
    fn an_unticked_box_and_a_box_never_ticked_are_the_same() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Checkbox,
            vec![
                ("ticked", Some(PropertyValue::Checkbox(true))),
                ("unticked", Some(PropertyValue::Checkbox(false))),
                ("never", None),
            ],
        );
        database
            .views_mut()
            .add_filter(view, filter(cell, FilterCondition::IsChecked(false)))
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["unticked", "never"]);
    }

    #[test]
    fn filters_and_sorts_work_together() {
        let (mut database, rows, cell, view) = database_with(
            PropertyType::Text,
            vec![
                ("Sapiens", text("keep")),
                ("Dune", text("keep")),
                ("Emma", None),
            ],
        );
        let title = database.source().title_property().id;
        database
            .views_mut()
            .add_filter(view, filter(cell, FilterCondition::IsNotEmpty))
            .unwrap();
        database
            .views_mut()
            .set_sort(view, title, crate::database::SortDirection::Ascending)
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["Dune", "Sapiens"]);
    }

    // Keeping filters valid.

    #[test]
    fn filters_that_do_not_fit_are_refused() {
        let (mut database, _, cell, view) = database_with(PropertyType::Text, vec![]);
        assert_eq!(
            database
                .views_mut()
                .add_filter(view, filter(cell, FilterCondition::IsChecked(true))),
            Err(DatabaseError::FilterNotAccepted(cell))
        );
        let unknown = PropertyId::new();
        assert_eq!(
            database
                .views_mut()
                .add_filter(view, filter(unknown, FilterCondition::IsEmpty)),
            Err(DatabaseError::UnknownProperty(unknown))
        );
        assert_eq!(
            database.views_mut().remove_filter(view, 0),
            Err(DatabaseError::UnknownFilter(0))
        );
        assert!(database.view(view).unwrap().filters.is_empty());

        let created = database
            .source_mut()
            .add_property("Created", PropertyType::CreatedTime)
            .unwrap();
        assert_eq!(
            database
                .views_mut()
                .add_filter(view, filter(created, FilterCondition::IsEmpty)),
            Err(DatabaseError::FilterNotAccepted(created))
        );
    }

    #[test]
    fn removing_a_property_or_an_option_or_changing_a_type_keeps_filters_valid() {
        let (mut database, mut rows, cell, view) = database_with(
            PropertyType::Select {
                options: Vec::new(),
            },
            vec![("a", None)],
        );
        let [red, blue] = ["Red", "Blue"].map(|name| {
            database
                .source_mut()
                .add_select_option(cell, name, OptionColor::Default)
                .unwrap()
        });
        database
            .views_mut()
            .add_filter(
                view,
                filter(cell, FilterCondition::IsAnyOf(vec![red, blue])),
            )
            .unwrap();
        database
            .views_mut()
            .add_filter(view, filter(cell, FilterCondition::IsNotEmpty))
            .unwrap();

        database
            .remove_option(cell, red, rows.iter_mut().map(|row| &mut row.values))
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().filters[0].condition,
            FilterCondition::IsAnyOf(vec![blue])
        );
        assert_eq!(database.validate(), Ok(()));

        // A text property can't keep an option filter, but keeps "is not
        // empty".
        database
            .change_property_type(
                cell,
                PropertyType::Text,
                rows.iter_mut().map(|row| &mut row.values),
            )
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().filters,
            vec![filter(cell, FilterCondition::IsNotEmpty)]
        );
        assert_eq!(database.validate(), Ok(()));

        database
            .remove_property(cell, rows.iter_mut().map(|row| &mut row.values))
            .unwrap();
        assert!(database.view(view).unwrap().filters.is_empty());
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn validate_reports_broken_filters() {
        let (mut database, _, cell, _) = database_with(PropertyType::Text, vec![]);
        database.views[0].filters = vec![filter(cell, FilterCondition::IsChecked(true))];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::FilterNotAccepted(cell))
        );
        let unknown = PropertyId::new();
        database.views[0].filters = vec![filter(unknown, FilterCondition::IsEmpty)];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::UnknownProperty(unknown))
        );
        database.views[0].filters =
            vec![filter(cell, FilterCondition::NumberEquals(Some(f64::NAN)))];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::FilterNotAccepted(cell))
        );
    }

    // Values for a new row.

    #[test]
    fn a_new_row_gets_the_values_its_filters_ask_for() {
        let mut database = Database::new();
        let view = database.views()[0].id;
        let owned = database
            .source_mut()
            .add_property("Owned", PropertyType::Checkbox)
            .unwrap();
        let status = database
            .source_mut()
            .add_property("Status", PropertyType::status_with_default_options())
            .unwrap();
        let note = database
            .source_mut()
            .add_property("Note", PropertyType::Text)
            .unwrap();
        let done = database
            .source()
            .property(status)
            .unwrap()
            .kind
            .option_ids()[2];
        for new_filter in [
            filter(owned, FilterCondition::IsChecked(true)),
            filter(status, FilterCondition::IsAnyOf(vec![done])),
            filter(note, FilterCondition::TextContains("later".into())),
            filter(
                database.source().title_property().id,
                FilterCondition::TextIs("x".into()),
            ),
        ] {
            database.views_mut().add_filter(view, new_filter).unwrap();
        }
        assert_eq!(
            database.source().values_for_new_row(
                database.view(view).unwrap(),
                CalendarDate::new(2026, 11, 27).unwrap()
            ),
            vec![
                (owned, PropertyValue::Checkbox(true)),
                (status, PropertyValue::Status(done)),
            ]
        );
    }

    #[test]
    fn a_date_filter_before_today_shows_what_is_overdue() {
        // Seen from Friday Nov 27, 2026 (see `shown_titles`).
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
                ("last week", date(day(11, 20), None)),
                ("this week", date(day(11, 23), Some(day(11, 29)))),
                ("today", date(day(11, 27), None)),
                ("no date", None),
            ],
        );
        database
            .views_mut()
            .add_filter(
                view,
                filter(cell, FilterCondition::DateBefore(Some(DateTarget::Today))),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["last week"]);
        database
            .views_mut()
            .set_filter(
                view,
                0,
                filter(cell, FilterCondition::DateIs(Some(DateTarget::Today))),
            )
            .unwrap();
        assert_eq!(shown_titles(&database, &rows), ["this week", "today"]);
        database
            .views_mut()
            .set_filter(view, 0, filter(cell, FilterCondition::DateOnOrAfter(None)))
            .unwrap();
        assert_eq!(
            shown_titles(&database, &rows),
            ["last week", "this week", "today", "no date"]
        );
    }

    #[test]
    fn date_filters_fit_date_properties_only_and_fill_new_rows() {
        let (mut database, _, cell, view) = database_with(PropertyType::Text, vec![]);
        assert_eq!(
            database
                .views_mut()
                .add_filter(view, filter(cell, FilterCondition::DateIs(None))),
            Err(DatabaseError::FilterNotAccepted(cell))
        );
        let due = database
            .source_mut()
            .add_property("Due", PropertyType::Date)
            .unwrap();
        database
            .views_mut()
            .add_filter(
                view,
                filter(due, FilterCondition::DateIs(Some(DateTarget::Tomorrow))),
            )
            .unwrap();
        let today = CalendarDate::new(2026, 11, 27).unwrap();
        assert_eq!(
            database
                .source()
                .values_for_new_row(database.view(view).unwrap(), today),
            vec![(
                due,
                PropertyValue::Date {
                    start: CalendarDate::new(2026, 11, 28).unwrap(),
                    end: None,
                    reminder: None
                }
            )]
        );
    }

    proptest! {
        /// Whatever the filter, the rows shown are a subset of the rows,
        /// in their order, and each one passes the filter.
        #[test]
        fn filtering_numbers_keeps_only_passing_rows_in_order(
            cells in prop::collection::vec(prop::option::of(-50i32..50), 0..25),
            threshold in -60i32..60,
            kind_of_test in 0usize..3,
        ) {
            let named: Vec<(String, Option<PropertyValue>)> = cells
                .iter()
                .enumerate()
                .map(|(index, cell)| (index.to_string(), cell.map(|n| PropertyValue::Number(n.into()))))
                .collect();
            let (mut database, rows, cell, view) = database_with(
                PropertyType::Number { format: Default::default() },
                named.iter().map(|(name, value)| (name.as_str(), value.clone())).collect(),
            );
            let wanted = Some(f64::from(threshold));
            let condition = match kind_of_test {
                0 => FilterCondition::NumberEquals(wanted),
                1 => FilterCondition::NumberGreaterThan(wanted),
                _ => FilterCondition::NumberLessThan(wanted),
            };
            database.views_mut().add_filter(view, filter(cell, condition.clone())).unwrap();
            let shown: Vec<usize> = shown_titles(&database, &rows)
                .iter()
                .map(|title| title.parse().unwrap())
                .collect();
            let expected: Vec<usize> = cells
                .iter()
                .enumerate()
                .filter(|(_, cell)| match cell {
                    None => false,
                    Some(number) => match kind_of_test {
                        0 => *number == threshold,
                        1 => *number > threshold,
                        _ => *number < threshold,
                    },
                })
                .map(|(index, _)| index)
                .collect();
            prop_assert_eq!(shown, expected);
        }
    }
}
