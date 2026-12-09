//! Copies of database rows, for "Duplicate" and "Paste" on rows: each row
//! is copied with its values, its content and its sub-pages, and the copies
//! go together right after a row of the same database.
//!
//! A row can't be copied with [`Workspace::copy_page`]: a copy there goes
//! into the page tree, while a row's copy must also join its database's
//! rows, in their manual order.

use super::Workspace;
use super::moving::{PagePlace, RowsOfCopiedDatabases, TitleOfCopy};
use crate::database::DataSource;
use crate::database::DatabaseError;
use crate::ids::DocumentId;
use crate::workspace::DocumentKind;

/// What [`Workspace::copy_rows_into`] did: the new rows, and what the
/// target database could not show of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedRows {
    /// The copies, in the order of the rows copied.
    pub rows: Vec<DocumentId>,
    /// The names of the properties whose values the target database does
    /// not show (no property matches them). The values stay in the copies,
    /// hidden, and come back if a copy moves to a database that matches
    /// them (ADR 0008). Each name appears once, in the order met.
    pub unmatched_properties: Vec<String>,
}

/// The databases a list of rows comes from.
#[derive(Default)]
struct RowOrigins {
    /// Each database met, once, with its properties.
    databases: Vec<(DocumentId, DataSource)>,
    /// For each row, the index of its database in `databases`.
    database_of_row: Vec<usize>,
}

impl RowOrigins {
    /// The database the row at `index` comes from.
    fn database_of(&self, index: usize) -> DocumentId {
        self.databases[self.database_of_row[index]].0
    }

    /// The properties of the database the row at `index` comes from.
    fn source_of(&self, index: usize) -> &DataSource {
        &self.databases[self.database_of_row[index]].1
    }
}

impl Workspace {
    /// Copies `rows` (of any databases) into `database`, "Paste" in
    /// another database. The copies go right after `after`, or at the end
    /// when it is `None`. Each copy keeps its content and sub-pages, its
    /// title is unchanged (it is not a double of anything nearby), and its
    /// values are adapted to the target's properties like those of any page
    /// entering a database: same id or name, same type first, then a type
    /// that converts, missing options created. Values that match nothing
    /// stay in the copy, hidden. Like every change, it joins the open undo
    /// step.
    ///
    /// Refused, with nothing changed, in a read-only workspace, when
    /// `rows` is empty, when `database` is not a database or is locked
    /// ([`DatabaseError::DatabaseLocked`]: matching may create options),
    /// when `after` is not a row of it, or when one of `rows` is not a row
    /// (a row in the Bin isn't one).
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let films = workspace.create_database("Films");
    /// let dune = workspace.add_database_row(books, "Dune").unwrap();
    /// let pasted = workspace.copy_rows_into(&[dune], films, None)?;
    /// assert_eq!(workspace.database(films).unwrap().source().rows(), pasted.rows);
    /// assert_eq!(workspace.info(pasted.rows[0]).unwrap().title, "Dune");
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn copy_rows_into(
        &mut self,
        rows: &[DocumentId],
        database_id: DocumentId,
        after: Option<DocumentId>,
    ) -> Result<PastedRows, DatabaseError> {
        self.copy_rows_into_with(rows, database_id, after, RowsOfCopiedDatabases::Copied)
    }

    /// Like [`Workspace::copy_rows_into`], but the databases inside the
    /// copied rows are copied without their own rows (see
    /// [`Workspace::copy_rows_without_inner_rows`]).
    pub fn copy_rows_into_without_inner_rows(
        &mut self,
        rows: &[DocumentId],
        database_id: DocumentId,
        after: Option<DocumentId>,
    ) -> Result<PastedRows, DatabaseError> {
        self.copy_rows_into_with(rows, database_id, after, RowsOfCopiedDatabases::Left)
    }

    /// [`Workspace::copy_rows_into`], the inner databases' rows copied or
    /// left.
    fn copy_rows_into_with(
        &mut self,
        rows: &[DocumentId],
        database_id: DocumentId,
        after: Option<DocumentId>,
        inner_rows: RowsOfCopiedDatabases,
    ) -> Result<PastedRows, DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        if rows.is_empty() {
            return Err(DatabaseError::NotARow(database_id));
        }
        let target = self
            .open_database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?;
        if target.is_locked() {
            return Err(DatabaseError::DatabaseLocked(database_id));
        }
        let target_rows = target.source().rows().to_vec();
        if let Some(stranger) =
            after.filter(|row| !target_rows.contains(row) || self.is_in_trash(*row))
        {
            return Err(DatabaseError::NotARow(stranger));
        }
        let origins = self.origins_of_rows(rows)?;
        // Every page copied must be readable before anything changes.
        let branches: Vec<DocumentId> = rows.iter().flat_map(|&row| self.branch(row)).collect();
        if let Some(&unreadable) = branches.iter().find(|&&page| !self.load(page)) {
            return Err(DatabaseError::NotARow(unreadable));
        }
        let anchor = after.or_else(|| target_rows.last().copied());
        self.keeping_all_values(database_id, |workspace| {
            let mut copies = Vec::with_capacity(rows.len());
            let mut place = anchor.map_or(PagePlace::Inside(database_id), PagePlace::After);
            for (index, &row) in rows.iter().enumerate() {
                let title = if origins.database_of(index) == database_id {
                    TitleOfCopy::WithCopySuffix
                } else {
                    TitleOfCopy::Unchanged
                };
                let copy = workspace
                    .copy_branch_unchecked(row, Some(database_id), place, inner_rows, title)
                    .ok_or(DatabaseError::NotARow(row))?;
                place = PagePlace::After(copy);
                copies.push(copy);
            }
            let unmatched_properties = workspace.adopt_copies(database_id, &copies, &origins)?;
            workspace.put_rows_after(database_id, &copies, anchor)?;
            Ok(PastedRows {
                rows: copies,
                unmatched_properties,
            })
        })
    }

    /// The database each of `rows` comes from, with its properties as they
    /// are now, to tell afterwards what the target database hides. Refused
    /// when a row is not a row of a database or is in the Bin.
    fn origins_of_rows(&mut self, rows: &[DocumentId]) -> Result<RowOrigins, DatabaseError> {
        let mut origins = RowOrigins::default();
        for &row in rows {
            let database_id = self
                .info(row)
                .and_then(|info| info.parent)
                .filter(|&parent| {
                    self.info(parent)
                        .is_some_and(|info| info.kind == DocumentKind::Database)
                })
                .filter(|_| !self.is_in_trash(row))
                .ok_or(DatabaseError::NotARow(row))?;
            let known = origins
                .databases
                .iter()
                .position(|(known_id, _)| *known_id == database_id);
            let database_index = match known {
                Some(database_index) => database_index,
                None => {
                    let source = self
                        .open_database(database_id)
                        .ok_or(DatabaseError::NotARow(row))?
                        .source()
                        .clone();
                    origins.databases.push((database_id, source));
                    origins.databases.len() - 1
                }
            };
            origins.database_of_row.push(database_index);
        }
        Ok(origins)
    }

    /// Adds the `copies` to the rows of `database_id` (at the end) and
    /// adapts their values to its properties, one copy at a time. Returns
    /// the names of the properties that the origin showed and the database
    /// doesn't, each once.
    fn adopt_copies(
        &mut self,
        database_id: DocumentId,
        copies: &[DocumentId],
        origins: &RowOrigins,
    ) -> Result<Vec<String>, DatabaseError> {
        let mut unmatched_properties: Vec<String> = Vec::new();
        for (index, &copy) in copies.iter().enumerate() {
            // The values of a copy and the database are in two documents:
            // the values leave the copy while the database adopts them.
            let mut values = self
                .edit_page(copy, |page| std::mem::take(&mut page.properties))
                .ok_or(DatabaseError::NotARow(copy))?;
            let origin = origins.source_of(index);
            self.edit_page(database_id, |database_page| {
                let target = database_page.database.as_mut()?.source_mut();
                target.adopt(&mut values);
                target.add_row(copy);
                for entry in values.entries() {
                    let name = &entry.property.name;
                    // A value matched to a property of the target left its
                    // original in the copy, hidden: the adapted value says
                    // where it went (`copied_from`).
                    let matched = values.entries().iter().any(|adapted| {
                        adapted.copied_from == Some(entry.property.id) && target.is_visible(adapted)
                    });
                    if origin.is_visible(entry)
                        && !target.is_visible(entry)
                        && !matched
                        && !unmatched_properties.contains(name)
                    {
                        unmatched_properties.push(name.clone());
                    }
                }
                Some(())
            })
            .flatten()
            .ok_or(DatabaseError::NotADatabase(database_id))?;
            self.edit_page(copy, |page| page.properties = values);
        }
        Ok(unmatched_properties)
    }

    /// Puts `copies`, added last to the rows of `database_id`, right after
    /// `anchor`, or leaves them at the end when it is `None`.
    fn put_rows_after(
        &mut self,
        database_id: DocumentId,
        copies: &[DocumentId],
        anchor: Option<DocumentId>,
    ) -> Result<(), DatabaseError> {
        self.edit_page(database_id, |database_page| {
            let target = database_page
                .database
                .as_mut()
                .ok_or(DatabaseError::NotADatabase(database_id))?
                .source_mut();
            let end_without_copies = target.rows().len() - copies.len();
            let after_index = anchor
                .and_then(|row| target.rows().iter().position(|&existing| existing == row))
                .map_or(end_without_copies, |index| index + 1);
            target.move_rows(copies, after_index)
        })
        .ok_or(DatabaseError::NotADatabase(database_id))?
    }

    /// Copies `rows`, in that order, right after `after` in their
    /// database's manual order, and returns the copies. Each copy keeps
    /// its row's values, content and sub-pages; its title ends in
    /// " (copy)". Like every change, it joins the open undo step.
    ///
    /// Refused, with nothing changed, in a read-only workspace, when
    /// `rows` is empty, or when `after` or one of `rows` is not a row of
    /// the same database (a row in the Bin isn't one).
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let [dune, emma] = ["Dune", "Emma"].map(|title| workspace.add_database_row(books, title).unwrap());
    /// let copies = workspace.copy_rows(&[dune], dune)?;
    /// assert_eq!(workspace.database(books).unwrap().source().rows(), [dune, copies[0], emma]);
    /// assert_eq!(workspace.info(copies[0]).unwrap().title, "Dune (copy)");
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn copy_rows(
        &mut self,
        rows: &[DocumentId],
        after: DocumentId,
    ) -> Result<Vec<DocumentId>, DatabaseError> {
        self.copy_rows_with(rows, after, RowsOfCopiedDatabases::Copied)
    }

    /// Like [`Workspace::copy_rows`], but the databases inside the copied
    /// rows (or their sub-pages) are copied without their own rows: their
    /// properties and views only. The apps offer it when the copies would
    /// hold many rows ([`crate::MANY_ROWS_TO_COPY`], counted with
    /// [`Workspace::rows_copied_with`]).
    pub fn copy_rows_without_inner_rows(
        &mut self,
        rows: &[DocumentId],
        after: DocumentId,
    ) -> Result<Vec<DocumentId>, DatabaseError> {
        self.copy_rows_with(rows, after, RowsOfCopiedDatabases::Left)
    }

    /// [`Workspace::copy_rows`], the inner databases' rows copied or left.
    fn copy_rows_with(
        &mut self,
        rows: &[DocumentId],
        after: DocumentId,
        inner_rows: RowsOfCopiedDatabases,
    ) -> Result<Vec<DocumentId>, DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        if rows.is_empty() {
            return Err(DatabaseError::NotARow(after));
        }
        let database_id = self.database_id_of_row(after)?;
        if self.is_in_trash(after) {
            return Err(DatabaseError::NotARow(after));
        }
        if let Some(&stranger) = rows.iter().find(|&&row| {
            self.database_id_of_row(row).ok() != Some(database_id) || self.is_in_trash(row)
        }) {
            return Err(DatabaseError::NotARow(stranger));
        }
        // Every page copied must be readable before anything changes.
        let branches: Vec<DocumentId> = rows.iter().flat_map(|&row| self.branch(row)).collect();
        if let Some(&unreadable) = branches.iter().find(|&&page| !self.load(page)) {
            return Err(DatabaseError::NotARow(unreadable));
        }
        self.keeping_all_values(database_id, |workspace| {
            let mut copies = Vec::with_capacity(rows.len());
            let mut place = PagePlace::After(after);
            for &row in rows {
                let copy = workspace
                    .copy_branch_unchecked(
                        row,
                        Some(database_id),
                        place,
                        inner_rows,
                        TitleOfCopy::WithCopySuffix,
                    )
                    .ok_or(DatabaseError::NotARow(row))?;
                place = PagePlace::After(copy);
                copies.push(copy);
            }
            // Not `edit_database`: copying rows is allowed in a locked
            // database (ADR 0052), and it changes no property or view.
            workspace
                .edit_page(database_id, |database_page| {
                    if let Some(database) = &mut database_page.database {
                        for &copy in &copies {
                            database.source_mut().add_row(copy);
                        }
                    }
                })
                .ok_or(DatabaseError::NotADatabase(database_id))?;
            workspace.put_rows_after(database_id, &copies, Some(after))?;
            Ok(copies)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::database::{OptionColor, PropertyType, PropertyValue};
    use crate::ids::DocumentId;
    use crate::workspace::{EditKind, PageCaret, Workspace};
    use crate::{Block, BlockKind, Caret, DatabaseError};

    /// A "Books" database with three rows, Dune having a note and a sub-page.
    fn books() -> (Workspace, DocumentId, [DocumentId; 3]) {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let rows = ["Dune", "Emma", "Sapiens"]
            .map(|title| workspace.add_database_row(books, title).unwrap());
        (workspace, books, rows)
    }

    fn order(workspace: &Workspace, books: DocumentId) -> Vec<DocumentId> {
        workspace.database(books).unwrap().source().rows().to_vec()
    }

    #[test]
    fn a_copied_row_comes_right_after_with_its_values_and_content() {
        let (mut workspace, books, [dune, emma, sapiens]) = books();
        let author = workspace
            .add_property(books, "Author", PropertyType::Text)
            .unwrap();
        workspace
            .set_property_value(dune, author, PropertyValue::Text("Herbert".into()))
            .unwrap();
        workspace.edit_page(dune, |page| {
            page.blocks
                .push(Block::new(BlockKind::Paragraph, "A desert planet"));
        });

        let copies = workspace.copy_rows(&[dune], dune).unwrap();
        let [copy] = copies[..] else {
            panic!("one copy: {copies:?}");
        };
        assert_eq!(order(&workspace, books), [dune, copy, emma, sapiens]);
        assert_eq!(workspace.info(copy).unwrap().title, "Dune (copy)");
        assert_eq!(
            workspace
                .property_values(copy)
                .unwrap()
                .entry(author)
                .map(|entry| &entry.value),
            Some(&PropertyValue::Text("Herbert".into()))
        );
        assert_eq!(
            workspace
                .open_page(copy)
                .unwrap()
                .blocks
                .last()
                .unwrap()
                .text,
            "A desert planet"
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn several_rows_are_copied_together_in_their_order() {
        let (mut workspace, books, [dune, emma, sapiens]) = books();
        let copies = workspace.copy_rows(&[sapiens, dune], emma).unwrap();
        assert_eq!(
            order(&workspace, books),
            [dune, emma, copies[0], copies[1], sapiens]
        );
        assert_eq!(workspace.info(copies[0]).unwrap().title, "Sapiens (copy)");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_rows_sub_pages_are_copied_with_it() {
        let (mut workspace, _, [dune, ..]) = books();
        let notes = workspace.create_sub_page(dune, 1, "Notes").unwrap();
        let copy = workspace.copy_rows(&[dune], dune).unwrap()[0];
        let copied_children = &workspace.info(copy).unwrap().children;
        assert_eq!(copied_children.len(), 1);
        assert_ne!(copied_children[0], notes);
        assert_eq!(workspace.info(copied_children[0]).unwrap().title, "Notes");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn one_undo_removes_the_copies() {
        let (mut workspace, books, [dune, emma, sapiens]) = books();
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        let copies = workspace.copy_rows(&[dune, emma], sapiens).unwrap();
        workspace.undo(caret);
        assert_eq!(order(&workspace, books), [dune, emma, sapiens]);
        assert!(copies.iter().all(|&copy| workspace.info(copy).is_none()));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn rows_of_another_database_or_pages_are_refused() {
        let (mut workspace, books, [dune, ..]) = books();
        let films = workspace.create_database("Films");
        let alien = workspace.add_database_row(films, "Alien").unwrap();
        let notes = workspace.create_page("Notes");
        assert_eq!(
            workspace.copy_rows(&[alien], dune),
            Err(DatabaseError::NotARow(alien))
        );
        assert_eq!(
            workspace.copy_rows(&[dune], notes),
            Err(DatabaseError::NotARow(notes))
        );
        assert_eq!(
            workspace.copy_rows(&[notes], dune),
            Err(DatabaseError::NotARow(notes))
        );
        assert_eq!(order(&workspace, books).len(), 3, "nothing changed");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_row_in_the_bin_is_not_copied() {
        let (mut workspace, books, [dune, emma, _]) = books();
        workspace.move_to_trash(emma).unwrap();
        assert_eq!(
            workspace.copy_rows(&[emma], dune),
            Err(DatabaseError::NotARow(emma))
        );
        assert_eq!(order(&workspace, books).len(), 2);
    }

    #[test]
    fn a_rows_inner_database_can_be_copied_without_its_rows() {
        let (mut workspace, _, [dune, ..]) = books();
        // A database under the row (one shown in its content would live at
        // the top level, and not be copied with it: ADR 0023).
        let characters = workspace
            .create_sub_database(dune, 1, "Characters")
            .unwrap();
        for name in ["Paul", "Jessica"] {
            workspace.add_database_row(characters, name).unwrap();
        }
        assert_eq!(workspace.rows_copied_with(dune), 2);

        let copy = workspace
            .copy_rows_without_inner_rows(&[dune], dune)
            .unwrap()[0];
        let copied_database = workspace.info(copy).unwrap().children[0];
        assert_ne!(copied_database, characters);
        assert!(
            workspace
                .database(copied_database)
                .unwrap()
                .source()
                .rows()
                .is_empty()
        );
        assert_eq!(
            workspace
                .database(characters)
                .unwrap()
                .source()
                .rows()
                .len(),
            2
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    // --- Pasting into another database ---------------------------------

    /// "Books" (Dune, Emma) and "Films" (Alien, Heat), both with a
    /// "Rating" number property, ids unrelated.
    fn books_and_films() -> (
        Workspace,
        DocumentId,
        [DocumentId; 2],
        DocumentId,
        [DocumentId; 2],
    ) {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let films = workspace.create_database("Films");
        let book_rows = ["Dune", "Emma"].map(|t| workspace.add_database_row(books, t).unwrap());
        let film_rows = ["Alien", "Heat"].map(|t| workspace.add_database_row(films, t).unwrap());
        (workspace, books, book_rows, films, film_rows)
    }

    #[test]
    fn rows_pasted_into_another_database_keep_their_title_and_content() {
        let (mut workspace, _, [dune, _], films, [alien, heat]) = books_and_films();
        workspace.edit_page(dune, |page| {
            page.blocks
                .push(Block::new(BlockKind::Paragraph, "A desert planet"));
        });
        let notes = workspace.create_sub_page(dune, 1, "Notes").unwrap();
        let pasted = workspace
            .copy_rows_into(&[dune], films, Some(alien))
            .unwrap();
        let [copy] = pasted.rows[..] else {
            panic!("one row")
        };
        assert_eq!(order(&workspace, films), [alien, copy, heat]);
        assert_eq!(workspace.info(copy).unwrap().title, "Dune");
        assert_eq!(
            workspace
                .open_page(copy)
                .unwrap()
                .blocks
                .last()
                .unwrap()
                .text,
            "A desert planet"
        );
        let children = &workspace.info(copy).unwrap().children;
        assert_eq!(children.len(), 1);
        assert_ne!(children[0], notes);
        assert!(pasted.unmatched_properties.is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn pasting_without_a_row_goes_to_the_end() {
        let (mut workspace, _, [dune, emma], films, [alien, heat]) = books_and_films();
        let pasted = workspace
            .copy_rows_into(&[emma, dune], films, None)
            .unwrap();
        assert_eq!(
            order(&workspace, films),
            [alien, heat, pasted.rows[0], pasted.rows[1]]
        );
        assert_eq!(workspace.info(pasted.rows[0]).unwrap().title, "Emma");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn pasting_into_an_empty_database_works() {
        let (mut workspace, _, [dune, _], _, _) = books_and_films();
        let empty = workspace.create_database("Empty");
        let pasted = workspace.copy_rows_into(&[dune], empty, None).unwrap();
        assert_eq!(order(&workspace, empty), pasted.rows);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn values_follow_the_properties_with_the_same_name_and_convert() {
        let (mut workspace, books, [dune, _], films, _) = books_and_films();
        let pages = workspace
            .add_property(
                books,
                "Pages",
                PropertyType::Number {
                    format: Default::default(),
                },
            )
            .unwrap();
        let genre = workspace
            .add_property(books, "Genre", PropertyType::Select { options: vec![] })
            .unwrap();
        let sci_fi = workspace
            .add_option(books, genre, "Sci-fi", OptionColor::Blue)
            .unwrap();
        workspace
            .set_property_value(dune, pages, PropertyValue::Number(412.0))
            .unwrap();
        workspace
            .set_property_value(dune, genre, PropertyValue::Select(sci_fi))
            .unwrap();
        // Films: "pages" is text (another type, matched by name, converted),
        // "Genre" is a select without the option (created).
        let films_pages = workspace
            .add_property(films, "pages", PropertyType::Text)
            .unwrap();
        let films_genre = workspace
            .add_property(films, "Genre", PropertyType::Select { options: vec![] })
            .unwrap();

        let copy = workspace.copy_rows_into(&[dune], films, None).unwrap().rows[0];
        let values = workspace.property_values(copy).unwrap();
        assert_eq!(
            values.entry(films_pages).map(|e| &e.value),
            Some(&PropertyValue::Text("412".into()))
        );
        let Some(PropertyValue::Select(created)) =
            values.entry(films_genre).map(|e| e.value.clone())
        else {
            panic!("the genre was matched");
        };
        let options = workspace
            .database(films)
            .unwrap()
            .source()
            .property(films_genre)
            .unwrap()
            .kind
            .option_ids();
        assert_eq!(options, [created], "the missing option was created");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn values_without_a_matching_property_stay_hidden_and_are_reported() {
        let (mut workspace, books, [dune, _], films, _) = books_and_films();
        let author = workspace
            .add_property(books, "Author", PropertyType::Text)
            .unwrap();
        workspace
            .set_property_value(dune, author, PropertyValue::Text("Herbert".into()))
            .unwrap();
        let pasted = workspace.copy_rows_into(&[dune], films, None).unwrap();
        assert_eq!(pasted.unmatched_properties, ["Author"]);
        let copy = pasted.rows[0];
        // Kept in the copy, out of sight...
        let entry = workspace
            .property_values(copy)
            .unwrap()
            .entry(author)
            .unwrap()
            .clone();
        assert_eq!(entry.value, PropertyValue::Text("Herbert".into()));
        assert!(
            !workspace
                .database(films)
                .unwrap()
                .source()
                .is_visible(&entry)
        );
        // ...and the target gained no property.
        assert_eq!(
            workspace
                .database(films)
                .unwrap()
                .source()
                .properties()
                .len(),
            1
        );
    }

    #[test]
    fn a_property_is_reported_once_for_many_rows() {
        let (mut workspace, books, [dune, emma], films, _) = books_and_films();
        let author = workspace
            .add_property(books, "Author", PropertyType::Text)
            .unwrap();
        for row in [dune, emma] {
            workspace
                .set_property_value(row, author, PropertyValue::Text("x".into()))
                .unwrap();
        }
        let pasted = workspace
            .copy_rows_into(&[dune, emma], films, None)
            .unwrap();
        assert_eq!(pasted.unmatched_properties, ["Author"]);
    }

    #[test]
    fn pasting_into_the_same_database_still_names_the_copy() {
        let (mut workspace, books, [dune, emma], ..) = books_and_films();
        let pasted = workspace
            .copy_rows_into(&[dune], books, Some(dune))
            .unwrap();
        assert_eq!(order(&workspace, books), [dune, pasted.rows[0], emma]);
        assert_eq!(workspace.info(pasted.rows[0]).unwrap().title, "Dune (copy)");
    }

    #[test]
    fn a_locked_target_refuses_the_paste_and_changes_nothing() {
        let (mut workspace, _, [dune, _], films, _) = books_and_films();
        workspace.set_database_locked(films, true).unwrap();
        assert_eq!(
            workspace.copy_rows_into(&[dune], films, None),
            Err(DatabaseError::DatabaseLocked(films))
        );
        assert_eq!(order(&workspace, films).len(), 2);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_locked_source_can_still_be_pasted_elsewhere() {
        let (mut workspace, books, [dune, _], films, _) = books_and_films();
        workspace.set_database_locked(books, true).unwrap();
        assert!(workspace.copy_rows_into(&[dune], films, None).is_ok());
    }

    #[test]
    fn bad_rows_or_targets_are_refused_with_nothing_changed() {
        let (mut workspace, books, [dune, emma], films, [alien, _]) = books_and_films();
        let notes = workspace.create_page("Notes");
        workspace.move_to_trash(emma).unwrap();
        assert_eq!(
            workspace.copy_rows_into(&[], films, None),
            Err(DatabaseError::NotARow(films))
        );
        assert_eq!(
            workspace.copy_rows_into(&[dune], notes, None),
            Err(DatabaseError::NotADatabase(notes))
        );
        assert_eq!(
            workspace.copy_rows_into(&[notes], films, None),
            Err(DatabaseError::NotARow(notes))
        );
        assert_eq!(
            workspace.copy_rows_into(&[emma], films, None),
            Err(DatabaseError::NotARow(emma))
        );
        // `after` must be a row of the target.
        assert_eq!(
            workspace.copy_rows_into(&[dune], films, Some(dune)),
            Err(DatabaseError::NotARow(dune))
        );
        assert_eq!(
            workspace.copy_rows_into(&[dune, alien], films, Some(dune)),
            Err(DatabaseError::NotARow(dune))
        );
        assert_eq!(order(&workspace, films).len(), 2);
        assert_eq!(order(&workspace, books).len(), 1);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn one_undo_removes_the_pasted_rows_and_the_options_created() {
        let (mut workspace, books, [dune, _], films, _) = books_and_films();
        let genre = workspace
            .add_property(books, "Genre", PropertyType::Select { options: vec![] })
            .unwrap();
        let sci_fi = workspace
            .add_option(books, genre, "Sci-fi", OptionColor::Blue)
            .unwrap();
        workspace
            .set_property_value(dune, genre, PropertyValue::Select(sci_fi))
            .unwrap();
        let films_genre = workspace
            .add_property(films, "Genre", PropertyType::Select { options: vec![] })
            .unwrap();
        let caret = PageCaret {
            page: films,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        let pasted = workspace.copy_rows_into(&[dune], films, None).unwrap();
        workspace.undo(caret);
        assert_eq!(order(&workspace, films).len(), 2);
        assert!(pasted.rows.iter().all(|&row| workspace.info(row).is_none()));
        let kind = &workspace
            .database(films)
            .unwrap()
            .source()
            .property(films_genre)
            .unwrap()
            .kind;
        assert!(kind.option_ids().is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn inner_databases_can_be_pasted_without_their_rows() {
        let (mut workspace, _, [dune, _], films, _) = books_and_films();
        let characters = workspace
            .create_sub_database(dune, 1, "Characters")
            .unwrap();
        workspace.add_database_row(characters, "Paul").unwrap();
        let copy = workspace
            .copy_rows_into_without_inner_rows(&[dune], films, None)
            .unwrap()
            .rows[0];
        let inner = workspace.info(copy).unwrap().children[0];
        assert!(
            workspace
                .database(inner)
                .unwrap()
                .source()
                .rows()
                .is_empty()
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_row_can_be_pasted_into_its_own_inner_database() {
        let (mut workspace, _, [dune, _], _, _) = books_and_films();
        let characters = workspace
            .create_sub_database(dune, 1, "Characters")
            .unwrap();
        let paul = workspace.add_database_row(characters, "Paul").unwrap();
        let pasted = workspace.copy_rows_into(&[dune], characters, None).unwrap();
        let copy = pasted.rows[0];
        assert_eq!(order(&workspace, characters), [paul, copy]);
        // The copy of "Dune" has its own copy of the inner database: the
        // original's rows are not touched, and nothing loops.
        let copied_inner = workspace.info(copy).unwrap().children[0];
        assert_ne!(copied_inner, characters);
        assert_eq!(order(&workspace, copied_inner).len(), 1);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_matched_property_is_not_reported_as_unmatched() {
        let (mut workspace, books, [dune, _], films, _) = books_and_films();
        let author = workspace
            .add_property(books, "Author", PropertyType::Text)
            .unwrap();
        let pages = workspace
            .add_property(
                books,
                "Pages",
                PropertyType::Number {
                    format: Default::default(),
                },
            )
            .unwrap();
        workspace
            .set_property_value(dune, author, PropertyValue::Text("Herbert".into()))
            .unwrap();
        workspace
            .set_property_value(dune, pages, PropertyValue::Number(412.0))
            .unwrap();
        // Matched by name (other case), and by name with a conversion.
        workspace
            .add_property(films, "author", PropertyType::Text)
            .unwrap();
        workspace
            .add_property(films, "Pages", PropertyType::Text)
            .unwrap();
        let pasted = workspace.copy_rows_into(&[dune], films, None).unwrap();
        assert_eq!(pasted.unmatched_properties, Vec::<String>::new());
    }

    #[test]
    fn rows_can_be_copied_inside_a_locked_database() {
        let (mut workspace, books, [dune, emma, sapiens]) = books();
        workspace.set_database_locked(books, true).unwrap();
        let copies = workspace.copy_rows(&[dune], emma).unwrap();
        assert_eq!(order(&workspace, books), [dune, emma, copies[0], sapiens]);
        let more = workspace
            .copy_rows_without_inner_rows(&[sapiens], sapiens)
            .unwrap();
        assert_eq!(order(&workspace, books).len(), 5);
        assert!(workspace.database(books).unwrap().is_locked());
        assert_eq!(more.len(), 1);
        assert_eq!(workspace.validate(), Ok(()));
    }
}
