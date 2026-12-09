//! The rules every database respects, and the errors of its operations.
//!
//! The same error type serves both: an operation that would break a rule is
//! refused with the error naming the rule, and [`Database::validate`] reports
//! the first broken rule of a database (after loading it from disk, and in
//! the tests after every operation).

use std::collections::HashSet;
use std::fmt;

use super::{DataSource, Database, MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, PropertyType};
use crate::ids::{BlockId, DocumentId, PropertyId, SelectOptionId, ViewId};

/// Why a database operation was refused, or which rule a database breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseError {
    /// No property with this id.
    UnknownProperty(PropertyId),
    /// No option with this id in the property.
    UnknownOption(SelectOptionId),
    /// The first property is not the title (or there is no property).
    TitleMustBeFirst,
    /// A database has exactly one title property.
    OnlyOneTitle,
    /// The title property cannot be removed.
    CannotRemoveTitle,
    /// Two properties share this id.
    DuplicateProperty(PropertyId),
    /// Two options of a property share this id.
    DuplicateOption(SelectOptionId),
    /// The property has no options (it is not a select, multi-select or
    /// status property).
    NotAnOptionProperty(PropertyId),
    /// The property doesn't store values: the title lives in the page, the
    /// times are computed.
    ReadOnlyProperty(PropertyId),
    /// The database is locked: its properties and views can't be changed
    /// until it is unlocked (ADR 0052).
    DatabaseLocked(DocumentId),
    /// The whole workspace is read-only (a newer Atelier's, ADR 0039):
    /// no database can be changed.
    ReadOnlyWorkspace,
    /// The value doesn't fit the property's type (wrong kind, unknown
    /// option, number that isn't finite…).
    ValueNotAccepted(PropertyId),
    /// A page value is marked as edited after the page's latest edit.
    EditOrderOutOfRange(PropertyId),
    /// This page is listed twice among the rows.
    DuplicateRow(DocumentId),
    /// No database with this id: the document doesn't exist, or it is a
    /// page that isn't a database.
    NotADatabase(DocumentId),
    /// This page is not a row of a database: it has no database properties
    /// to edit.
    NotARow(DocumentId),
    /// No view with this id.
    UnknownView(ViewId),
    /// No database view block with this id in the page.
    NotAViewBlock(BlockId),
    /// Two views share this id.
    DuplicateView(ViewId),
    /// A database has no view: it always has at least one.
    NoView,
    /// The last view of a database can't be removed.
    CannotRemoveLastView,
    /// The title can't be hidden: every view shows it.
    CannotHideTitle,
    /// The title is always the first column: it can't be moved, and nothing
    /// goes before it.
    CannotMoveTitle,
    /// An icon is a blank emoji or a malformed symbol name.
    InvalidIcon,
    /// A column's width isn't a number between the minimum and the
    /// maximum, or the property has two widths in the same view.
    InvalidColumnWidth(PropertyId),
    /// No filter at this position in the view's filters.
    UnknownFilter(usize),
    /// A filter's condition doesn't fit the property's type, names an
    /// option the property doesn't have, or a number that isn't finite.
    FilterNotAccepted(PropertyId),
    /// The view isn't a board: it has no columns to group by.
    NotABoard(ViewId),
    /// A board can't group by this property (only select and status can).
    CannotGroupBy(PropertyId),
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DatabaseError::UnknownProperty(id) => write!(formatter, "no property {:?}", id.0),
            DatabaseError::UnknownOption(id) => write!(formatter, "no option {:?}", id.0),
            DatabaseError::TitleMustBeFirst => {
                write!(formatter, "the first property must be the title")
            }
            DatabaseError::OnlyOneTitle => write!(formatter, "a database has a single title"),
            DatabaseError::CannotRemoveTitle => write!(formatter, "the title can't be removed"),
            DatabaseError::DuplicateProperty(id) => {
                write!(formatter, "property {:?} appears twice", id.0)
            }
            DatabaseError::DuplicateOption(id) => {
                write!(formatter, "option {:?} appears twice", id.0)
            }
            DatabaseError::NotAnOptionProperty(id) => {
                write!(formatter, "property {:?} has no options", id.0)
            }
            DatabaseError::DatabaseLocked(id) => {
                write!(formatter, "database {:?} is locked", id.0)
            }
            DatabaseError::ReadOnlyWorkspace => write!(formatter, "the workspace is read-only"),
            DatabaseError::ReadOnlyProperty(id) => {
                write!(formatter, "property {:?} can't be edited", id.0)
            }
            DatabaseError::ValueNotAccepted(id) => {
                write!(formatter, "value doesn't fit property {:?}", id.0)
            }
            DatabaseError::EditOrderOutOfRange(id) => {
                write!(
                    formatter,
                    "value of property {:?} has a wrong edit order",
                    id.0
                )
            }
            DatabaseError::DuplicateRow(id) => write!(formatter, "row {:?} appears twice", id.0),
            DatabaseError::NotADatabase(id) => {
                write!(formatter, "document {:?} is not a database", id.0)
            }
            DatabaseError::NotARow(id) => {
                write!(formatter, "page {:?} is not in a database", id.0)
            }
            DatabaseError::UnknownView(id) => write!(formatter, "no view {:?}", id.0),
            DatabaseError::NotAViewBlock(id) => {
                write!(formatter, "block {:?} is not a database view", id.0)
            }
            DatabaseError::DuplicateView(id) => {
                write!(formatter, "view {:?} appears twice", id.0)
            }
            DatabaseError::NoView => write!(formatter, "a database has at least one view"),
            DatabaseError::CannotRemoveLastView => {
                write!(formatter, "the last view can't be removed")
            }
            DatabaseError::CannotHideTitle => write!(formatter, "the title can't be hidden"),
            DatabaseError::CannotMoveTitle => {
                write!(formatter, "the title is always the first column")
            }
            DatabaseError::InvalidIcon => write!(formatter, "the icon is not valid"),
            DatabaseError::InvalidColumnWidth(id) => {
                write!(formatter, "column {:?} has a wrong width", id.0)
            }
            DatabaseError::UnknownFilter(position) => {
                write!(formatter, "no filter at position {position}")
            }
            DatabaseError::FilterNotAccepted(id) => {
                write!(formatter, "the filter doesn't fit property {:?}", id.0)
            }
            DatabaseError::NotABoard(id) => write!(formatter, "view {:?} is not a board", id.0),
            DatabaseError::CannotGroupBy(id) => {
                write!(formatter, "a board can't group by property {:?}", id.0)
            }
        }
    }
}

impl std::error::Error for DatabaseError {}

impl Database {
    /// Checks every rule of the database, and returns the first broken one:
    ///
    /// - the first property is the title, and it is the only title;
    /// - property ids are unique, and option ids are unique in each property;
    /// - each row is listed once;
    /// - there is at least one view, and view ids are unique;
    /// - each view hides existing properties, each once, never the title;
    /// - each view's column widths are for existing properties, each once,
    ///   between the minimum and the maximum;
    /// - each view sorts by existing properties, each once;
    /// - each view's filters are on existing properties, with conditions
    ///   that fit their types;
    /// - a board groups by a select or status property, or by none;
    /// - every property and view icon is valid.
    ///
    /// The values of each page are checked by
    /// [`PagePropertiesValues::validate`](super::PagePropertiesValues::validate).
    pub fn validate(&self) -> Result<(), DatabaseError> {
        self.source.validate()?;
        self.validate_views()
    }

    /// The view rules of [`Database::validate`].
    fn validate_views(&self) -> Result<(), DatabaseError> {
        if self.views.is_empty() {
            return Err(DatabaseError::NoView);
        }
        let title = self.source.title_property().id;
        let mut seen_views = HashSet::new();
        for view in &self.views {
            if !seen_views.insert(view.id) {
                return Err(DatabaseError::DuplicateView(view.id));
            }
            super::view::check_icon(view.icon.as_ref())?;
            let mut seen_hidden = HashSet::new();
            for &hidden in &view.hidden_properties {
                if hidden == title {
                    return Err(DatabaseError::CannotHideTitle);
                }
                self.source
                    .property(hidden)
                    .ok_or(DatabaseError::UnknownProperty(hidden))?;
                if !seen_hidden.insert(hidden) {
                    return Err(DatabaseError::DuplicateProperty(hidden));
                }
            }
            let mut seen_order = HashSet::new();
            for &property in &view.property_order {
                if property == title {
                    return Err(DatabaseError::CannotMoveTitle);
                }
                self.source
                    .property(property)
                    .ok_or(DatabaseError::UnknownProperty(property))?;
                if !seen_order.insert(property) {
                    return Err(DatabaseError::DuplicateProperty(property));
                }
            }
            let mut seen_widths = HashSet::new();
            for column in &view.column_widths {
                self.source
                    .property(column.property)
                    .ok_or(DatabaseError::UnknownProperty(column.property))?;
                let in_range = (MIN_COLUMN_WIDTH..=MAX_COLUMN_WIDTH).contains(&column.width);
                if !in_range || !seen_widths.insert(column.property) {
                    return Err(DatabaseError::InvalidColumnWidth(column.property));
                }
            }
            let mut seen_sorts = HashSet::new();
            for sort in &view.sorts {
                self.source
                    .property(sort.property)
                    .ok_or(DatabaseError::UnknownProperty(sort.property))?;
                if !seen_sorts.insert(sort.property) {
                    return Err(DatabaseError::DuplicateProperty(sort.property));
                }
            }
            for filter in &view.filters {
                self.source.check_filter(filter)?;
            }
            if let super::ViewLayout::Board {
                group_by: Some(property),
            } = view.layout
            {
                self.source.check_group_by(property)?;
            }
        }
        Ok(())
    }
}

impl DataSource {
    /// The data source rules of [`Database::validate`]: a single title,
    /// first; unique property, option and row ids; valid property icons.
    pub(super) fn validate(&self) -> Result<(), DatabaseError> {
        match self.properties.first() {
            Some(first) if first.kind == PropertyType::Title => {}
            _ => return Err(DatabaseError::TitleMustBeFirst),
        }
        if self.properties[1..]
            .iter()
            .any(|property| property.kind == PropertyType::Title)
        {
            return Err(DatabaseError::OnlyOneTitle);
        }

        let mut seen_properties = HashSet::new();
        for property in &self.properties {
            super::view::check_icon(property.icon.as_ref())?;
            if !seen_properties.insert(property.id) {
                return Err(DatabaseError::DuplicateProperty(property.id));
            }
            let mut seen_options = HashSet::new();
            for option_id in property.kind.option_ids() {
                if !seen_options.insert(option_id) {
                    return Err(DatabaseError::DuplicateOption(option_id));
                }
            }
        }
        let mut seen_rows = HashSet::new();
        for &row in &self.rows {
            if !seen_rows.insert(row) {
                return Err(DatabaseError::DuplicateRow(row));
            }
        }
        Ok(())
    }
}
