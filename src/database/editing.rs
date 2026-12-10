//! Changing a database's data source: its properties, their options, and
//! the values of its pages; and the few changes that also tidy the views.
//!
//! Every operation checks its request first and changes nothing when it is
//! refused. Changes to a property apply to the pages **in** the database,
//! which the caller passes in (`pages_in_database`): their values and property snapshots
//! follow. Pages that left keep what they had (ADR 0008).

use super::conversion::convert;
use super::names::same_name;
use super::page_properties_values::{ValueChange, property_snapshot};
use super::view::check_icon;
use super::{
    DataSource, Database, DatabaseError, OptionColor, PagePropertiesValues, Property, PropertyType,
    PropertyValue,
};
use super::{SelectOption, StatusGroup, StatusOption};
use crate::ids::{PropertyId, SelectOptionId};
use crate::page::PageIcon;

impl DataSource {
    // --- Properties ---------------------------------------------------------

    /// Adds a property after the existing ones, and returns its id. The pages
    /// of the database get an empty cell for it. Refused for a second title.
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

    /// Renames a property (the title too). Values are attached to the
    /// property's id, so they stay; the property snapshots of the pages in the database
    /// take the new name.
    pub fn rename_property<'page>(
        &mut self,
        property: PropertyId,
        new_name: impl Into<String>,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        self.property_mut(property)?.name = new_name.into();
        self.refresh_snapshots(property, pages_in_database);
        Ok(())
    }

    /// Removes a property, and its value in every page of the database.
    /// Refused for the title. The views are tidied by
    /// [`Database::remove_property`], the only caller.
    pub(super) fn remove_property<'page>(
        &mut self,
        property: PropertyId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        let index = self.property_index(property)?;
        if index == 0 {
            return Err(DatabaseError::CannotRemoveTitle);
        }
        self.properties.remove(index);
        for page in pages_in_database {
            page.remove(property);
        }
        Ok(())
    }

    /// Changes a property's type, and converts its values in the pages of
    /// the database: what can be converted is kept (options are matched by
    /// name, or created), the rest is emptied. Pages that left the database
    /// keep their values, converted if they come back. Refused for the title
    /// and to make a second title. The views are tidied by
    /// [`Database::change_property_type`], the only caller.
    pub(super) fn change_property_type<'page>(
        &mut self,
        property: PropertyId,
        new_kind: PropertyType,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        let index = self.property_index(property)?;
        if index == 0 {
            return Err(DatabaseError::TitleMustBeFirst);
        }
        if new_kind == PropertyType::Title {
            return Err(DatabaseError::OnlyOneTitle);
        }
        self.properties[index].kind = new_kind;
        for page in pages_in_database {
            let Some(old) = page.entry(property).cloned() else {
                continue;
            };
            match convert(&old.value, &old.property, &mut self.properties[index].kind) {
                Some(converted) => {
                    let snapshot = property_snapshot(&self.properties[index], &converted);
                    page.put(snapshot, converted, old.edit_order, old.copied_from);
                }
                None => page.remove(property),
            }
        }
        Ok(())
    }

    /// Duplicates a property right after it, with the same type and options
    /// and a numbered name ("Date 1", then "Date 2"), and copies its values in the pages of the database. Returns
    /// the new property's id. Refused for the title.
    pub fn duplicate_property<'page>(
        &mut self,
        property: PropertyId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<PropertyId, DatabaseError> {
        let index = self.property_index(property)?;
        if index == 0 {
            return Err(DatabaseError::OnlyOneTitle);
        }
        let mut copy = self.properties[index].clone();
        copy.name = self.numbered_name(&copy.name);
        Ok(self.insert_copy(copy, property, index + 1, pages_in_database))
    }

    /// Pastes a copied property right after `after`, and returns the new
    /// property's id. It keeps its name unless a property already has it,
    /// in which case it is numbered. A property still in this database is
    /// copied as it is now, with its values in `pages_in_database`; one from
    /// elsewhere (another database, or deleted since) brings its type and
    /// options only. Refused for a title.
    pub fn paste_property<'page>(
        &mut self,
        copied: &Property,
        after: PropertyId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<PropertyId, DatabaseError> {
        if matches!(copied.kind, PropertyType::Title) {
            return Err(DatabaseError::OnlyOneTitle);
        }
        let position = self.property_index(after)? + 1;
        let mut copy = self.property(copied.id).unwrap_or(copied).clone();
        if self
            .properties
            .iter()
            .any(|property| same_name(&property.name, &copy.name))
        {
            copy.name = self.numbered_name(&copy.name);
        }
        Ok(self.insert_copy(copy, copied.id, position, pages_in_database))
    }

    /// Inserts `copy` at `position` under a fresh id, with the values the
    /// pages hold for the `original` property.
    fn insert_copy<'page>(
        &mut self,
        mut copy: Property,
        original: PropertyId,
        position: usize,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> PropertyId {
        copy.id = PropertyId::new();
        // Another database's property: whatever its pages hold under that
        // id isn't its values.
        if self.property(original).is_some() {
            for page in pages_in_database {
                let Some(entry) = page.entry(original).cloned() else {
                    continue;
                };
                let snapshot = property_snapshot(&copy, &entry.value);
                page.put(snapshot, entry.value, entry.edit_order, None);
            }
        }
        let copy_id = copy.id;
        self.properties.insert(position, copy);
        copy_id
    }

    /// The first "name 1", "name 2"… no property has. The number of a name
    /// that is itself a copy's is replaced, not added to.
    fn numbered_name(&self, name: &str) -> String {
        let is_taken = |candidate: &str| {
            self.properties
                .iter()
                .any(|property| same_name(&property.name, candidate))
        };
        let base = match name.rsplit_once(' ') {
            Some((base, number)) if number.parse::<u32>().is_ok() && is_taken(base) => base,
            _ => name,
        };
        let mut number = 1_u32;
        loop {
            let candidate = format!("{base} {number}");
            if !is_taken(&candidate) {
                return candidate;
            }
            number += 1;
        }
    }

    /// Moves a property to another column. The title stays first: it can't
    /// be moved, and nothing can be moved before it. A position past the end
    /// moves the property to the last column.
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

    /// Gives a property an icon, or `None` to show its type's icon again.
    /// Only the database changes: the pages' snapshots take the icon the
    /// next time their value is set. Refused for a blank emoji or a
    /// malformed symbol name.
    pub fn set_property_icon(
        &mut self,
        property: PropertyId,
        icon: Option<PageIcon>,
    ) -> Result<(), DatabaseError> {
        check_icon(icon.as_ref())?;
        self.property_mut(property)?.icon = icon;
        Ok(())
    }

    // --- Options ------------------------------------------------------------

    /// Adds an option to a select or multi-select property, and returns its
    /// id. Status properties use [`DataSource::add_status_option`].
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

    /// Renames an option. The pages of the database that use it show the new
    /// name, and their property snapshots follow.
    pub fn rename_option<'page>(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        new_name: impl Into<String>,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        self.option_mut(property, option)?.name = new_name.into();
        self.refresh_snapshots(property, pages_in_database);
        Ok(())
    }

    /// Changes the color of an option. The property snapshots of the pages follow.
    pub fn recolor_option<'page>(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        new_color: OptionColor,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        self.option_mut(property, option)?.color = new_color;
        self.refresh_snapshots(property, pages_in_database);
        Ok(())
    }

    /// Moves an option of a select, multi-select or status property just
    /// before another, or last when `before` is `None`. Menus, sorts and
    /// board columns follow this order; the values keep their option.
    ///
    /// A status option also takes `group` (its own, or another to change
    /// group): its place among the options of that group is what counts.
    /// `group` is ignored for the other types. Fails, changing nothing, if
    /// either option is unknown.
    pub fn move_option(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        before: Option<SelectOptionId>,
        group: Option<StatusGroup>,
    ) -> Result<(), DatabaseError> {
        match &mut self.property_mut(property)?.kind {
            PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
                move_before(options, |candidate| candidate.id, option, before)
            }
            PropertyType::Status { options } => {
                move_before(options, |candidate| candidate.option.id, option, before)?;
                if let Some(group) = group
                    && let Some(moved) = options
                        .iter_mut()
                        .find(|candidate| candidate.option.id == option)
                {
                    moved.group = group;
                }
                Ok(())
            }
            _ => Err(DatabaseError::NotAnOptionProperty(property)),
        }
    }

    /// Removes an option, and takes it out of the pages of the database: a
    /// select or status cell that showed it becomes empty, a multi-select
    /// loses it. The views are tidied by [`Database::remove_option`], the
    /// only caller.
    pub(super) fn remove_option<'page>(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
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
        let definition = self
            .property(property)
            .expect("the property was found above")
            .clone();
        for page in pages_in_database {
            page.update(&definition, |value| match value {
                PropertyValue::Select(chosen) | PropertyValue::Status(chosen)
                    if *chosen == option =>
                {
                    ValueChange::Remove
                }
                PropertyValue::MultiSelect(chosen) => {
                    chosen.retain(|chosen_id| *chosen_id != option);
                    ValueChange::Keep
                }
                _ => ValueChange::Keep,
            });
        }
        Ok(())
    }

    // --- Values -------------------------------------------------------------

    /// Sets the value of a property in a page of the database. Refused if the
    /// property doesn't store values (title, times) or if the value doesn't
    /// fit its type (see [`PropertyType::accepts`]).
    pub fn set_value(
        &self,
        page: &mut PagePropertiesValues,
        property: PropertyId,
        value: PropertyValue,
    ) -> Result<(), DatabaseError> {
        let definition = self
            .property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?;
        definition.check_value(&value)?;
        page.set(definition, value);
        Ok(())
    }

    /// Empties a cell of a page of the database.
    pub fn clear_value(
        &self,
        page: &mut PagePropertiesValues,
        property: PropertyId,
    ) -> Result<(), DatabaseError> {
        self.property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?;
        page.remove(property);
        Ok(())
    }

    // --- Helpers for the operations above -----------------------------------

    /// Rewrites the snapshots of a property's values in the given pages from
    /// what the property is now.
    fn refresh_snapshots<'page>(
        &self,
        property: PropertyId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) {
        let Some(definition) = self.property(property) else {
            return;
        };
        for page in pages_in_database {
            // A value kept from an older type of the property (hidden, ADR
            // 0008) keeps its own snapshot: the new definition would not
            // accept it.
            let same_type = page.entry(property).is_some_and(|entry| {
                std::mem::discriminant(&entry.property.kind)
                    == std::mem::discriminant(&definition.kind)
            });
            if same_type {
                page.update(definition, |_| ValueChange::Keep);
            }
        }
    }

    pub(super) fn property_index(&self, property: PropertyId) -> Result<usize, DatabaseError> {
        self.properties
            .iter()
            .position(|candidate| candidate.id == property)
            .ok_or(DatabaseError::UnknownProperty(property))
    }

    pub(super) fn property_mut(
        &mut self,
        property: PropertyId,
    ) -> Result<&mut Property, DatabaseError> {
        self.properties
            .iter_mut()
            .find(|candidate| candidate.id == property)
            .ok_or(DatabaseError::UnknownProperty(property))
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

/// Moves the entry of `options` whose id is `moved` just before the one
/// whose id is `before`, or to the end. Both ids are checked first, so a
/// refused move changes nothing.
fn move_before<Entry>(
    options: &mut Vec<Entry>,
    id_of: impl Fn(&Entry) -> SelectOptionId,
    moved: SelectOptionId,
    before: Option<SelectOptionId>,
) -> Result<(), DatabaseError> {
    let position_of = |options: &[Entry], wanted: SelectOptionId| {
        options
            .iter()
            .position(|entry| id_of(entry) == wanted)
            .ok_or(DatabaseError::UnknownOption(wanted))
    };
    let from = position_of(options, moved)?;
    if let Some(before) = before {
        position_of(options, before)?;
        if before == moved {
            return Ok(());
        }
    }
    let entry = options.remove(from);
    let to = match before {
        Some(before) => position_of(options, before)?,
        None => options.len(),
    };
    options.insert(to, entry);
    Ok(())
}

/// The changes to the data that also concern the views: the data source
/// changes, then the views forget or tidy what no longer fits.
impl Database {
    /// Removes a property, and its value in every page of the database. The
    /// views forget it (hidden, width, sort, filter, board grouping).
    /// Refused for the title.
    pub fn remove_property<'page>(
        &mut self,
        property: PropertyId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        self.source.remove_property(property, pages_in_database)?;
        self.views_mut().forget_property(property);
        Ok(())
    }

    /// Changes a property's type, and converts its values in the pages of
    /// the database (see [`DataSource`]'s rules: what can be converted is
    /// kept, the rest is emptied). The views drop the filters that no longer
    /// fit, and a board stops grouping by it if it can't. Refused for the
    /// title and to make a second title.
    pub fn change_property_type<'page>(
        &mut self,
        property: PropertyId,
        new_kind: PropertyType,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        self.source
            .change_property_type(property, new_kind, pages_in_database)?;
        let mut views = self.views_mut();
        views.tidy_filters_of(property);
        views.tidy_boards_of(property);
        Ok(())
    }

    /// Removes an option, and takes it out of the pages of the database: a
    /// select or status cell that showed it becomes empty, a multi-select
    /// loses it. The views' filters forget it.
    pub fn remove_option<'page>(
        &mut self,
        property: PropertyId,
        option: SelectOptionId,
        pages_in_database: impl IntoIterator<Item = &'page mut PagePropertiesValues>,
    ) -> Result<(), DatabaseError> {
        self.source
            .remove_option(property, option, pages_in_database)?;
        self.views_mut().tidy_filters_of(property);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::NumberFormat;

    /// A database of books with a status, a score and tags, and one page in
    /// it.
    struct Books {
        database: Database,
        dune: PagePropertiesValues,
        status: PropertyId,
        score: PropertyId,
        tags: PropertyId,
    }

    fn books() -> Books {
        let mut database = Database::new();
        let status = database
            .source_mut()
            .add_property("Status", PropertyType::status_with_default_options())
            .unwrap();
        let score = database
            .source_mut()
            .add_property(
                "Score",
                PropertyType::Number {
                    format: NumberFormat::default(),
                },
            )
            .unwrap();
        let tags = database
            .source_mut()
            .add_property(
                "Tags",
                PropertyType::MultiSelect {
                    options: Vec::new(),
                },
            )
            .unwrap();
        Books {
            database,
            dune: PagePropertiesValues::new(),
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
            .source()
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
            database
                .source_mut()
                .add_property("Other title", PropertyType::Title),
            Err(DatabaseError::OnlyOneTitle)
        );
    }

    #[test]
    fn renaming_a_property_keeps_values_and_updates_snapshots() {
        let mut books = books();
        books
            .database
            .source()
            .set_value(&mut books.dune, books.score, PropertyValue::Number(9.0))
            .unwrap();
        books
            .database
            .source_mut()
            .rename_property(books.score, "Rating", [&mut books.dune])
            .unwrap();
        let entry = books.dune.entry(books.score).unwrap();
        assert_eq!(entry.value, PropertyValue::Number(9.0));
        assert_eq!(entry.property.name, "Rating");
    }

    #[test]
    fn a_value_kept_from_an_older_type_keeps_its_own_type_when_renamed() {
        // Found by the property tests: Dune left the database with a score,
        // the score became a "Created time" meanwhile, and Dune came back
        // with its old number, kept hidden (ADR 0008). Renaming the property
        // gave that number the "Created time" type: an invalid page.
        let mut books = books();
        books
            .database
            .source()
            .set_value(&mut books.dune, books.score, PropertyValue::Number(9.0))
            .unwrap();
        let no_page_in_the_database: [&mut PagePropertiesValues; 0] = [];
        books
            .database
            .change_property_type(
                books.score,
                PropertyType::CreatedTime,
                no_page_in_the_database,
            )
            .unwrap();
        books
            .database
            .source_mut()
            .rename_property(books.score, "Added", [&mut books.dune])
            .unwrap();
        assert_eq!(books.dune.validate(), Ok(()));
        let entry = books.dune.entry(books.score).unwrap();
        assert_eq!(
            entry.value,
            PropertyValue::Number(9.0),
            "the old value stays"
        );
    }

    #[test]
    fn removing_a_property_removes_its_values_in_the_database_only() {
        let mut books = books();
        let mut left_the_database = PagePropertiesValues::new();
        for page in [&mut books.dune, &mut left_the_database] {
            books
                .database
                .source()
                .set_value(page, books.score, PropertyValue::Number(9.0))
                .unwrap();
        }
        books
            .database
            .remove_property(books.score, [&mut books.dune])
            .unwrap();
        assert_eq!(books.database.source().property(books.score), None);
        assert_eq!(books.dune.entry(books.score), None);
        assert!(left_the_database.entry(books.score).is_some());
        assert_eq!(books.database.validate(), Ok(()));
    }

    #[test]
    fn the_title_cannot_be_removed_or_moved() {
        let mut books = books();
        let title = books.database.source().title_property().id;
        assert_eq!(
            books.database.remove_property(title, []),
            Err(DatabaseError::CannotRemoveTitle)
        );
        assert_eq!(
            books.database.source_mut().move_property(title, 2),
            Err(DatabaseError::TitleMustBeFirst)
        );
        assert_eq!(
            books.database.source_mut().move_property(books.tags, 0),
            Err(DatabaseError::TitleMustBeFirst)
        );
    }

    #[test]
    fn moving_a_property_changes_the_column_order() {
        let mut books = books();
        books
            .database
            .source_mut()
            .move_property(books.tags, 1)
            .unwrap();
        books
            .database
            .source_mut()
            .move_property(books.status, 99)
            .unwrap();
        let ids: Vec<PropertyId> = books
            .database
            .source()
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
            books.database.source().set_value(
                &mut books.dune,
                books.score,
                PropertyValue::Text("nine".into())
            ),
            Err(DatabaseError::ValueNotAccepted(books.score))
        );
        let title = books.database.source().title_property().id;
        assert_eq!(
            books.database.source().set_value(
                &mut books.dune,
                title,
                PropertyValue::Text("Dune".into())
            ),
            Err(DatabaseError::ReadOnlyProperty(title))
        );
        assert!(books.dune.entries().is_empty());
    }

    #[test]
    fn status_values_use_existing_options() {
        let mut books = books();
        let reading = books
            .database
            .source_mut()
            .add_status_option(
                books.status,
                "Reading",
                OptionColor::Yellow,
                StatusGroup::InProgress,
            )
            .unwrap();
        books
            .database
            .source()
            .set_value(
                &mut books.dune,
                books.status,
                PropertyValue::Status(reading),
            )
            .unwrap();
        assert_eq!(
            books.database.source().set_value(
                &mut books.dune,
                books.status,
                PropertyValue::Status(SelectOptionId::new())
            ),
            Err(DatabaseError::ValueNotAccepted(books.status))
        );
        assert_eq!(books.dune.validate(), Ok(()));
    }

    #[test]
    fn removing_an_option_takes_it_out_of_the_pages() {
        let mut books = books();
        let fiction = books
            .database
            .source_mut()
            .add_select_option(books.tags, "Fiction", OptionColor::Purple)
            .unwrap();
        let classic = books
            .database
            .source_mut()
            .add_select_option(books.tags, "Classic", OptionColor::Brown)
            .unwrap();
        books
            .database
            .source()
            .set_value(
                &mut books.dune,
                books.tags,
                PropertyValue::MultiSelect(vec![fiction, classic]),
            )
            .unwrap();
        books
            .database
            .remove_option(books.tags, fiction, [&mut books.dune])
            .unwrap();
        let entry = books.dune.entry(books.tags).unwrap();
        assert_eq!(entry.value, PropertyValue::MultiSelect(vec![classic]));
        assert_eq!(entry.property.kind.option_ids(), [classic]);
        assert_eq!(books.dune.validate(), Ok(()));
    }

    #[test]
    fn removing_a_chosen_status_empties_the_cell() {
        let mut books = books();
        let not_started = books
            .database
            .source()
            .property(books.status)
            .unwrap()
            .kind
            .option_ids()[0];
        books
            .database
            .source()
            .set_value(
                &mut books.dune,
                books.status,
                PropertyValue::Status(not_started),
            )
            .unwrap();
        books
            .database
            .remove_option(books.status, not_started, [&mut books.dune])
            .unwrap();
        assert_eq!(books.dune.entry(books.status), None);
    }

    #[test]
    fn renaming_and_recoloring_an_option_updates_snapshots() {
        let mut books = books();
        let fiction = books
            .database
            .source_mut()
            .add_select_option(books.tags, "Fiction", OptionColor::Purple)
            .unwrap();
        books
            .database
            .source()
            .set_value(
                &mut books.dune,
                books.tags,
                PropertyValue::MultiSelect(vec![fiction]),
            )
            .unwrap();
        books
            .database
            .source_mut()
            .rename_option(books.tags, fiction, "Novel", [&mut books.dune])
            .unwrap();
        books
            .database
            .source_mut()
            .recolor_option(books.tags, fiction, OptionColor::Pink, [&mut books.dune])
            .unwrap();
        let PropertyType::MultiSelect { options } =
            &books.dune.entry(books.tags).unwrap().property.kind
        else {
            panic!("not a multi-select");
        };
        assert_eq!(options[0].name, "Novel");
        assert_eq!(options[0].color, OptionColor::Pink);
    }

    #[test]
    fn a_duplicated_property_gets_the_first_free_number() {
        let mut books = books();
        let score = books.score;
        let source = books.database.source_mut();
        let name_of = |source: &DataSource, id| source.property(id).unwrap().name.clone();
        let original = name_of(source, score);
        let first = source.duplicate_property(score, []).unwrap();
        let second = source.duplicate_property(score, []).unwrap();
        let of_a_copy = source.duplicate_property(first, []).unwrap();
        assert_eq!(name_of(source, first), format!("{original} 1"));
        assert_eq!(name_of(source, second), format!("{original} 2"));
        assert_eq!(name_of(source, of_a_copy), format!("{original} 3"));
    }

    #[test]
    fn a_pasted_property_brings_its_values_in_its_own_database_only() {
        let mut source_books = books();
        let score = source_books.score;
        source_books
            .database
            .source()
            .set_value(&mut source_books.dune, score, PropertyValue::Number(9.5))
            .unwrap();
        let copied = source_books
            .database
            .source()
            .property(score)
            .unwrap()
            .clone();
        let title = source_books.database.source().title_property().id;
        let source = source_books.database.source_mut();
        let here = source
            .paste_property(&copied, title, [&mut source_books.dune])
            .unwrap();
        assert_eq!(source.properties()[1].id, here);
        assert_eq!(source.properties()[1].name, format!("{} 1", copied.name));
        assert_eq!(
            source.visible_value(&source_books.dune, here),
            Some(&PropertyValue::Number(9.5))
        );

        let mut other_books = books();
        let other_title = other_books.database.source().title_property().id;
        let other = other_books.database.source_mut();
        other.remove_property(other_books.score, []).unwrap();
        let there = other
            .paste_property(&copied, other_title, [&mut other_books.dune])
            .unwrap();
        assert_eq!(other.properties()[1].name, copied.name, "the name is free");
        assert_eq!(other.visible_value(&other_books.dune, there), None);
        assert_eq!(
            source.paste_property(&source.properties()[0].clone(), title, []),
            Err(DatabaseError::OnlyOneTitle)
        );
    }

    #[test]
    fn an_option_moves_before_another_or_last() {
        let mut books = books();
        let source = books.database.source_mut();
        let first = source
            .add_select_option(books.tags, "A", OptionColor::Red)
            .unwrap();
        let second = source
            .add_select_option(books.tags, "B", OptionColor::Blue)
            .unwrap();
        let names = |source: &DataSource| -> Vec<SelectOptionId> {
            source.property(books.tags).unwrap().kind.option_ids()
        };
        let before_all = names(source);
        source
            .move_option(books.tags, second, Some(before_all[0]), None)
            .unwrap();
        assert_eq!(names(source)[0], second);
        source.move_option(books.tags, second, None, None).unwrap();
        assert_eq!(names(source).last(), Some(&second));
        source
            .move_option(books.tags, first, Some(first), None)
            .unwrap();
        let kept = names(source);
        let unknown = SelectOptionId::new();
        assert!(
            source
                .move_option(books.tags, first, Some(unknown), None)
                .is_err()
        );
        assert!(source.move_option(books.tags, unknown, None, None).is_err());
        assert_eq!(names(source), kept, "a refused move changes nothing");
    }

    #[test]
    fn a_status_option_can_move_to_another_group() {
        let mut books = books();
        let source = books.database.source_mut();
        let PropertyType::Status { options } = &source.property(books.status).unwrap().kind else {
            panic!("a status");
        };
        let (to_do, done) = (options[0].option.id, options[2].option.id);
        source
            .move_option(books.status, to_do, None, Some(StatusGroup::Complete))
            .unwrap();
        let PropertyType::Status { options } = &source.property(books.status).unwrap().kind else {
            panic!("a status");
        };
        assert_eq!(options.last().map(|status| status.option.id), Some(to_do));
        assert_eq!(
            options.last().map(|status| status.group),
            Some(StatusGroup::Complete)
        );
        assert!(options.iter().any(|status| status.option.id == done));
    }

    #[test]
    fn options_only_exist_on_option_properties() {
        let mut books = books();
        assert_eq!(
            books
                .database
                .source_mut()
                .add_select_option(books.score, "High", OptionColor::Red),
            Err(DatabaseError::NotAnOptionProperty(books.score))
        );
    }

    #[test]
    fn duplicating_a_property_copies_it_and_its_values_right_after_it() {
        let mut books = books();
        books
            .database
            .source()
            .set_value(&mut books.dune, books.score, PropertyValue::Number(9.5))
            .unwrap();
        let score_index = books
            .database
            .source()
            .properties()
            .iter()
            .position(|property| property.id == books.score)
            .unwrap();
        let copy = books
            .database
            .source_mut()
            .duplicate_property(books.score, [&mut books.dune])
            .unwrap();
        assert_eq!(
            books.database.source().properties()[score_index + 1].id,
            copy
        );
        assert_eq!(
            books.database.source().property(copy).unwrap().name,
            "Score 1"
        );
        assert_eq!(
            books.database.source().visible_value(&books.dune, copy),
            Some(&PropertyValue::Number(9.5))
        );
        let title = books.database.source().title_property().id;
        assert_eq!(
            books.database.source_mut().duplicate_property(title, []),
            Err(DatabaseError::OnlyOneTitle)
        );
        assert_eq!(books.database.validate(), Ok(()));
        assert_eq!(books.dune.validate(), Ok(()));
    }

    #[test]
    fn changing_the_type_converts_the_values_inside() {
        let mut books = books();
        books
            .database
            .source()
            .set_value(&mut books.dune, books.score, PropertyValue::Number(9.5))
            .unwrap();
        books
            .database
            .change_property_type(books.score, PropertyType::Text, [&mut books.dune])
            .unwrap();
        assert_eq!(
            books
                .database
                .source()
                .visible_value(&books.dune, books.score),
            Some(&PropertyValue::Text("9.5".into()))
        );
        books
            .database
            .change_property_type(books.score, PropertyType::Checkbox, [&mut books.dune])
            .unwrap();
        assert_eq!(
            books.dune.entry(books.score),
            None,
            "text can't be a checkbox"
        );
        let title = books.database.source().title_property().id;
        assert_eq!(
            books
                .database
                .change_property_type(title, PropertyType::Text, []),
            Err(DatabaseError::TitleMustBeFirst)
        );
    }

    #[test]
    fn clearing_a_value_empties_the_cell() {
        let mut books = books();
        books
            .database
            .source()
            .set_value(&mut books.dune, books.score, PropertyValue::Number(7.5))
            .unwrap();
        books
            .database
            .source()
            .clear_value(&mut books.dune, books.score)
            .unwrap();
        assert_eq!(
            books
                .database
                .source()
                .visible_value(&books.dune, books.score),
            None
        );
    }
}
