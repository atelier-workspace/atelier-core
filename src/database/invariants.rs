//! The rules every database respects, and the errors of its operations.
//!
//! The same error type serves both: an operation that would break a rule is
//! refused with the error naming the rule, and [`Database::validate`] reports
//! the first broken rule of a database (after loading it from disk, and in
//! the tests after every operation).

use std::collections::HashSet;
use std::fmt;

use super::{Database, PropertyType};
use crate::ids::{DocumentId, PropertyId, SelectOptionId};

/// Why a database operation was refused, or which rule a database breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseError {
    /// No property with this id.
    UnknownProperty(PropertyId),
    /// No row for this page.
    UnknownRow(DocumentId),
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
    /// This page is already a row of the database.
    DuplicateRow(DocumentId),
    /// The property has no options (it is not a select, multi-select or
    /// status property).
    NotAnOptionProperty(PropertyId),
    /// The property doesn't store values: the title lives in the page, the
    /// times are computed.
    ReadOnlyProperty(PropertyId),
    /// The value doesn't fit the property's type (wrong kind, unknown
    /// option, number that isn't finite…).
    ValueNotAccepted(PropertyId),
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DatabaseError::UnknownProperty(id) => write!(formatter, "no property {:?}", id.0),
            DatabaseError::UnknownRow(page) => write!(formatter, "page {:?} is not a row", page.0),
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
            DatabaseError::DuplicateRow(page) => {
                write!(formatter, "page {:?} is already a row", page.0)
            }
            DatabaseError::NotAnOptionProperty(id) => {
                write!(formatter, "property {:?} has no options", id.0)
            }
            DatabaseError::ReadOnlyProperty(id) => {
                write!(formatter, "property {:?} can't be edited", id.0)
            }
            DatabaseError::ValueNotAccepted(id) => {
                write!(formatter, "value doesn't fit property {:?}", id.0)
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
    /// - a page is a row at most once;
    /// - every value belongs to an existing property that stores values, and
    ///   fits its type.
    pub fn validate(&self) -> Result<(), DatabaseError> {
        match self.properties.first() {
            Some(first) if first.kind == PropertyType::Title => {}
            _ => return Err(DatabaseError::TitleMustBeFirst),
        }

        let mut seen_properties = HashSet::new();
        for property in &self.properties[1..] {
            if property.kind == PropertyType::Title {
                return Err(DatabaseError::OnlyOneTitle);
            }
        }
        for property in &self.properties {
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
        for row in &self.rows {
            if !seen_rows.insert(row.page) {
                return Err(DatabaseError::DuplicateRow(row.page));
            }
            for (property_id, value) in &row.values {
                let property = self
                    .property(*property_id)
                    .ok_or(DatabaseError::UnknownProperty(*property_id))?;
                if !property.kind.stores_value() {
                    return Err(DatabaseError::ReadOnlyProperty(*property_id));
                }
                if !property.kind.accepts(value) {
                    return Err(DatabaseError::ValueNotAccepted(*property_id));
                }
            }
        }
        Ok(())
    }
}
