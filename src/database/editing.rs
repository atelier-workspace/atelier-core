//! Changing a database: its properties, their options, its rows and their
//! values.
//!
//! Every operation checks its request first and changes nothing when it is
//! refused, so a database always respects the rules of
//! [`Database::validate`].

use super::{Database, DatabaseError, OptionColor, Property, PropertyType, PropertyValue, Row};
use super::{SelectOption, StatusGroup, StatusOption};
use crate::ids::{DocumentId, PropertyId, SelectOptionId};

impl Database {
    // --- Properties ---------------------------------------------------------

    /// Adds a property after the existing ones, and returns its id. Every
    /// page of the database gets an empty cell for it.
    ///
    /// Refused for a second title.
    pub fn add_property(
        &mut self,
        name: impl Into<String>,
        kind: PropertyType,
    ) -> Result<PropertyId, DatabaseError> {
        if kind == PropertyType::Title {
            return Err(DatabaseError::OnlyOneTitle);
        }
        let property = Property::new(name, kind);
        let property_id = property.id;
        self.properties.push(property);
        Ok(property_id)
    }

    /// Renames a property (the title too). Values are kept: they are
    /// attached to the property's id, not its name.
    pub fn rename_property(
        &mut self,
        property: PropertyId,
        new_name: impl Into<String>,
    ) -> Result<(), DatabaseError> {
        self.property_mut(property)?.name = new_name.into();
        Ok(())
    }

    /// Removes a property and its value in every page. Refused for the
    /// title.
    pub fn remove_property(&mut self, property: PropertyId) -> Result<(), DatabaseError> {
        let index = self.property_index(property)?;
        if index == 0 {
            return Err(DatabaseError::CannotRemoveTitle);
        }
        self.properties.remove(index);
        for row in &mut self.rows {
            row.values.remove(&property);
        }
        Ok(())
    }

    /// Moves a property to another column. The title stays first: it can't
    /// be moved, and nothing can be moved before it. A position past the
    /// end moves the property to the last column.
    pub fn move_property(
        &mut self,
        property: PropertyId,
        new_index: usize,
    ) -> Result<(), DatabaseError> {
        let index = self.property_index(property)?;
        if index == 0 || new_index == 0 {
            return Err(DatabaseError::TitleMustBeFirst);
        }
        let moved = self.properties.remove(index);
        let new_index = new_index.min(self.properties.len());
        self.properties.insert(new_index, moved);
        Ok(())
    }

    // --- Options ------------------------------------------------------------

    /// Adds an option to a select or multi-select property, and returns its
    /// id. Status properties use [`Database::add_status_option`].
    pub fn add_select_option(
        &mut self,
        property: PropertyId,
        name: impl Into<String>,
        color: OptionColor,
    ) -> Result<SelectOptionId, DatabaseError> {
        match &mut self.property_mut(property)?.kind {
            PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
                let option = SelectOption::new(name, color);
                let option_id = option.id;
                options.push(option);
                Ok(option_id)
            }
            _ => Err(DatabaseError::NotAnOptionProperty(property)),
        }
    }

    /// Adds an option to a status property, in one of its three groups, and
    /// returns its id.
    pub fn add_status_option(
        &mut self,
        property: PropertyId,
        name: impl Into<String>,
        color: OptionColor,
        group: StatusGroup,
    ) -> Result<SelectOptionId, DatabaseError> {
        match &mut self.property_mut(property)?.kind {
            PropertyType::Status { options } => {
                let status = StatusOption::new(name, color, group);
                let option_id = status.option.id;
                options.push(status);
                Ok(option_id)
            }
            _ => Err(DatabaseError::NotAnOptionProperty(property)),
        }
    }

    /// Renames an option. Every page that uses it shows the new name.
    pub fn rename_option(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        new_name: impl Into<String>,
    ) -> Result<(), DatabaseError> {
        self.option_mut(property, option)?.name = new_name.into();
        Ok(())
    }

    /// Changes the color of an option.
    pub fn recolor_option(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        new_color: OptionColor,
    ) -> Result<(), DatabaseError> {
        self.option_mut(property, option)?.color = new_color;
        Ok(())
    }

    /// Removes an option, and takes it out of every page: a select or status
    /// cell that showed it becomes empty, a multi-select loses it.
    pub fn remove_option(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
    ) -> Result<(), DatabaseError> {
        match &mut self.property_mut(property)?.kind {
            PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
                let index = options
                    .iter()
                    .position(|candidate| candidate.id == option)
                    .ok_or(DatabaseError::UnknownOption(option))?;
                options.remove(index);
            }
            PropertyType::Status { options } => {
                let index = options
                    .iter()
                    .position(|candidate| candidate.option.id == option)
                    .ok_or(DatabaseError::UnknownOption(option))?;
                options.remove(index);
            }
            _ => return Err(DatabaseError::NotAnOptionProperty(property)),
        }
        for row in &mut self.rows {
            let cell_becomes_empty = match row.values.get_mut(&property) {
                Some(PropertyValue::Select(chosen) | PropertyValue::Status(chosen)) => {
                    *chosen == option
                }
                Some(PropertyValue::MultiSelect(chosen)) => {
                    chosen.retain(|chosen_id| *chosen_id != option);
                    false
                }
                _ => false,
            };
            if cell_becomes_empty {
                row.values.remove(&property);
            }
        }
        Ok(())
    }

    // --- Rows and values ----------------------------------------------------

    /// Adds a page as the last row, with empty cells. The page itself is
    /// created in the workspace, whose parent is the database.
    pub fn add_row(&mut self, page: DocumentId) -> Result<(), DatabaseError> {
        if self.row(page).is_some() {
            return Err(DatabaseError::DuplicateRow(page));
        }
        self.rows.push(Row::new(page));
        Ok(())
    }

    /// Removes a page's row and its values.
    pub fn remove_row(&mut self, page: DocumentId) -> Result<(), DatabaseError> {
        let index = self
            .rows
            .iter()
            .position(|row| row.page == page)
            .ok_or(DatabaseError::UnknownRow(page))?;
        self.rows.remove(index);
        Ok(())
    }

    /// Sets the value of a property in a page. Refused if the property
    /// doesn't store values (title, times) or if the value doesn't fit its
    /// type (see [`PropertyType::accepts`]).
    pub fn set_value(
        &mut self,
        page: DocumentId,
        property: PropertyId,
        value: PropertyValue,
    ) -> Result<(), DatabaseError> {
        let property_type = &self
            .property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?
            .kind;
        if !property_type.stores_value() {
            return Err(DatabaseError::ReadOnlyProperty(property));
        }
        if !property_type.accepts(&value) {
            return Err(DatabaseError::ValueNotAccepted(property));
        }
        self.row_mut(page)?.values.insert(property, value);
        Ok(())
    }

    /// Empties a cell.
    pub fn clear_value(
        &mut self,
        page: DocumentId,
        property: PropertyId,
    ) -> Result<(), DatabaseError> {
        self.property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?;
        self.row_mut(page)?.values.remove(&property);
        Ok(())
    }

    // --- Lookups used by the operations above -------------------------------

    fn property_index(&self, property: PropertyId) -> Result<usize, DatabaseError> {
        self.properties
            .iter()
            .position(|candidate| candidate.id == property)
            .ok_or(DatabaseError::UnknownProperty(property))
    }

    fn property_mut(&mut self, property: PropertyId) -> Result<&mut Property, DatabaseError> {
        self.properties
            .iter_mut()
            .find(|candidate| candidate.id == property)
            .ok_or(DatabaseError::UnknownProperty(property))
    }

    fn row_mut(&mut self, page: DocumentId) -> Result<&mut Row, DatabaseError> {
        self.rows
            .iter_mut()
            .find(|row| row.page == page)
            .ok_or(DatabaseError::UnknownRow(page))
    }

    /// The option `option` of the select, multi-select or status property
    /// `property`.
    fn option_mut(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
    ) -> Result<&mut SelectOption, DatabaseError> {
        let found = match &mut self.property_mut(property)?.kind {
            PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
                options.iter_mut().find(|candidate| candidate.id == option)
            }
            PropertyType::Status { options } => options
                .iter_mut()
                .map(|status| &mut status.option)
                .find(|candidate| candidate.id == option),
            _ => return Err(DatabaseError::NotAnOptionProperty(property)),
        };
        found.ok_or(DatabaseError::UnknownOption(option))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{NumberFormat, StatusGroup};

    /// A database of books with a status, a score and tags, and one row.
    struct Books {
        database: Database,
        dune: DocumentId,
        status: PropertyId,
        score: PropertyId,
        tags: PropertyId,
    }

    fn books() -> Books {
        let mut database = Database::new();
        let status = database
            .add_property("Status", PropertyType::status_with_default_options())
            .unwrap();
        let score = database
            .add_property(
                "Score",
                PropertyType::Number {
                    format: NumberFormat::default(),
                },
            )
            .unwrap();
        let tags = database
            .add_property(
                "Tags",
                PropertyType::MultiSelect {
                    options: Vec::new(),
                },
            )
            .unwrap();
        let dune = DocumentId::new();
        database.add_row(dune).unwrap();
        Books {
            database,
            dune,
            status,
            score,
            tags,
        }
    }

    #[test]
    fn adding_properties_keeps_the_title_first() {
        let books = books();
        let names: Vec<&str> = books
            .database
            .properties()
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["Name", "Status", "Score", "Tags"]);
        assert_eq!(books.database.validate(), Ok(()));
    }

    #[test]
    fn a_second_title_is_refused() {
        let mut database = Database::new();
        assert_eq!(
            database.add_property("Other title", PropertyType::Title),
            Err(DatabaseError::OnlyOneTitle)
        );
    }

    #[test]
    fn renaming_a_property_keeps_its_values() {
        let mut books = books();
        books
            .database
            .set_value(books.dune, books.score, PropertyValue::Number(9.0))
            .unwrap();
        books
            .database
            .rename_property(books.score, "Rating")
            .unwrap();
        assert_eq!(
            books.database.value(books.dune, books.score),
            Some(&PropertyValue::Number(9.0))
        );
    }

    #[test]
    fn removing_a_property_removes_its_values() {
        let mut books = books();
        books
            .database
            .set_value(books.dune, books.score, PropertyValue::Number(9.0))
            .unwrap();
        books.database.remove_property(books.score).unwrap();
        assert_eq!(books.database.property(books.score), None);
        assert_eq!(books.database.value(books.dune, books.score), None);
        assert_eq!(books.database.validate(), Ok(()));
    }

    #[test]
    fn the_title_cannot_be_removed_or_moved() {
        let mut books = books();
        let title = books.database.title_property().id;
        assert_eq!(
            books.database.remove_property(title),
            Err(DatabaseError::CannotRemoveTitle)
        );
        assert_eq!(
            books.database.move_property(title, 2),
            Err(DatabaseError::TitleMustBeFirst)
        );
        assert_eq!(
            books.database.move_property(books.tags, 0),
            Err(DatabaseError::TitleMustBeFirst)
        );
    }

    #[test]
    fn moving_a_property_changes_the_column_order() {
        let mut books = books();
        books.database.move_property(books.tags, 1).unwrap();
        books.database.move_property(books.status, 99).unwrap();
        let ids: Vec<PropertyId> = books
            .database
            .properties()
            .iter()
            .map(|property| property.id)
            .collect();
        assert_eq!(ids[1..], [books.tags, books.score, books.status]);
    }

    #[test]
    fn values_must_fit_the_property() {
        let mut books = books();
        assert_eq!(
            books
                .database
                .set_value(books.dune, books.score, PropertyValue::Text("nine".into())),
            Err(DatabaseError::ValueNotAccepted(books.score))
        );
        let title = books.database.title_property().id;
        assert_eq!(
            books
                .database
                .set_value(books.dune, title, PropertyValue::Text("Dune".into())),
            Err(DatabaseError::ReadOnlyProperty(title))
        );
        let unknown_page = DocumentId::new();
        assert_eq!(
            books
                .database
                .set_value(unknown_page, books.score, PropertyValue::Number(1.0)),
            Err(DatabaseError::UnknownRow(unknown_page))
        );
    }

    #[test]
    fn status_values_use_existing_options() {
        let mut books = books();
        let reading = books
            .database
            .add_status_option(
                books.status,
                "Reading",
                OptionColor::Yellow,
                StatusGroup::InProgress,
            )
            .unwrap();
        books
            .database
            .set_value(books.dune, books.status, PropertyValue::Status(reading))
            .unwrap();
        assert_eq!(
            books.database.set_value(
                books.dune,
                books.status,
                PropertyValue::Status(SelectOptionId::new())
            ),
            Err(DatabaseError::ValueNotAccepted(books.status))
        );
        assert_eq!(books.database.validate(), Ok(()));
    }

    #[test]
    fn removing_an_option_empties_the_cells_that_used_it() {
        let mut books = books();
        let fiction = books
            .database
            .add_select_option(books.tags, "Fiction", OptionColor::Purple)
            .unwrap();
        let classic = books
            .database
            .add_select_option(books.tags, "Classic", OptionColor::Brown)
            .unwrap();
        books
            .database
            .set_value(
                books.dune,
                books.tags,
                PropertyValue::MultiSelect(vec![fiction, classic]),
            )
            .unwrap();
        books.database.remove_option(books.tags, fiction).unwrap();
        assert_eq!(
            books.database.value(books.dune, books.tags),
            Some(&PropertyValue::MultiSelect(vec![classic]))
        );
        assert_eq!(books.database.validate(), Ok(()));
    }

    #[test]
    fn renaming_and_recoloring_an_option() {
        let mut books = books();
        let fiction = books
            .database
            .add_select_option(books.tags, "Fiction", OptionColor::Purple)
            .unwrap();
        books
            .database
            .rename_option(books.tags, fiction, "Novel")
            .unwrap();
        books
            .database
            .recolor_option(books.tags, fiction, OptionColor::Pink)
            .unwrap();
        let PropertyType::MultiSelect { options } =
            &books.database.property(books.tags).unwrap().kind
        else {
            panic!("not a multi-select");
        };
        assert_eq!(options[0].name, "Novel");
        assert_eq!(options[0].color, OptionColor::Pink);
    }

    #[test]
    fn options_only_exist_on_option_properties() {
        let mut books = books();
        assert_eq!(
            books
                .database
                .add_select_option(books.score, "High", OptionColor::Red),
            Err(DatabaseError::NotAnOptionProperty(books.score))
        );
    }

    #[test]
    fn a_page_is_a_row_once() {
        let mut books = books();
        assert_eq!(
            books.database.add_row(books.dune),
            Err(DatabaseError::DuplicateRow(books.dune))
        );
        books.database.remove_row(books.dune).unwrap();
        assert!(books.database.rows().is_empty());
    }

    #[test]
    fn clearing_a_value_empties_the_cell() {
        let mut books = books();
        books
            .database
            .set_value(books.dune, books.score, PropertyValue::Number(7.5))
            .unwrap();
        books.database.clear_value(books.dune, books.score).unwrap();
        assert_eq!(books.database.value(books.dune, books.score), None);
    }
}
