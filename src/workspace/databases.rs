//! Databases in a workspace (ADR 0008): creating them, adding and editing
//! their rows.
//!
//! A database is a page holding a [`Database`] (`Page::database`); its rows
//! are its sub-pages. Like every change, these operations go through
//! [`Workspace::edit_page`], so they are saved and undone like any edit.
//!
//! Opening a database ([`Workspace::open_database`]) reads the property
//! values of all its rows, **without** their blocks: the table can show
//! thousands of rows while only the pages the user opens are loaded. The
//! values of rows that are not loaded are kept in
//! `Workspace::unloaded_property_values`.

use super::Workspace;
use crate::block::BlockKind;
use crate::database::{
    BoardColumn, Database, DatabaseError, OptionColor, PagePropertiesValues, PropertyType,
    PropertyValue, RowContent, StatusGroup, View, ViewLayout,
};
use crate::dates::CalendarDate;
use crate::ids::{DocumentId, PropertyId, SelectOptionId, ViewId};
use crate::page::Page;

/// How a new sub-database appears in its parent page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseDisplay {
    /// Its views and rows are shown in the page ([`BlockKind::Database`]).
    Inline,
    /// Only its title is shown, a link opening it ([`BlockKind::Page`]).
    FullPage,
}

impl Workspace {
    /// Creates an empty top-level database, listed last in the sidebar, and
    /// returns its id. It has a single property, the title ("Name").
    pub fn create_database(&mut self, title: impl Into<String>) -> DocumentId {
        let database_page = Page::new_database(title);
        let database_id = database_page.id;
        self.remember_root_documents_before_change();
        self.remember_before_change(database_id);
        self.root_documents.push(database_id);
        self.root_order_changed = true;
        self.add_loaded_page(database_page);
        database_id
    }

    /// Creates an empty database as a sub-page of `parent_id`, at
    /// `block_index` (like [`Workspace::create_sub_page`], which `/database`
    /// mirrors), and returns its id. It has a single property, the title.
    /// `display` says whether the page shows it inline or as a link.
    ///
    /// Returns `None`, and changes nothing, if the parent doesn't exist.
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block of the parent.
    pub fn create_sub_database(
        &mut self,
        parent_id: DocumentId,
        block_index: usize,
        title: impl Into<String>,
        display: DatabaseDisplay,
    ) -> Option<DocumentId> {
        let mut database_page = Page::new_database(title);
        database_page.parent = Some(parent_id);
        let database_id = database_page.id;
        let block_kind = match display {
            DatabaseDisplay::Inline => BlockKind::Database {
                database: database_id,
            },
            DatabaseDisplay::FullPage => BlockKind::Page { page: database_id },
        };
        self.edit_page(parent_id, |parent| {
            parent.place_page_block(block_index, block_kind)
        })?;
        self.remember_before_change(database_id);
        self.add_loaded_page(database_page);
        Some(database_id)
    }

    /// A database that is already loaded, `None` otherwise (or if the
    /// document isn't a database). Never touches the store, so it can be
    /// called on every frame.
    pub fn database(&self, database_id: DocumentId) -> Option<&Database> {
        self.loaded_pages.get(&database_id)?.database.as_ref()
    }

    /// Loads a database and the property values of all its rows (not their
    /// blocks), and returns it. `None` if there is no such database.
    ///
    /// Rows whose values can't be read are shown with empty cells; the
    /// error is kept for [`Workspace::take_load_errors`].
    ///
    /// The apps call it at every frame for the databases they show: when
    /// nothing changed since the last call, it returns at once instead of
    /// checking every row again. Rows only lose their values in memory by
    /// leaving the workspace, which is a change.
    pub fn open_database(&mut self, database_id: DocumentId) -> Option<&Database> {
        if !self.load(database_id) {
            return None;
        }
        if self.databases_with_all_values.get(&database_id) == Some(&self.revision) {
            return self.database(database_id);
        }
        let rows = self.database(database_id)?.source().rows().to_vec();
        let missing_rows: Vec<DocumentId> = rows
            .into_iter()
            .filter(|row_id| {
                !self.loaded_pages.contains_key(row_id)
                    && !self.unloaded_property_values.contains_key(row_id)
            })
            .collect();
        if !missing_rows.is_empty() {
            match self.store.load_property_values(&missing_rows) {
                Ok(found_values) => self.unloaded_property_values.extend(found_values),
                Err(error) => self.load_errors.push(error),
            }
            // Rows without saved values have empty cells.
            for row_id in missing_rows {
                self.unloaded_property_values.entry(row_id).or_default();
            }
        }
        self.databases_with_all_values
            .insert(database_id, self.revision);
        self.database(database_id)
    }

    /// The property values of a page, whether it is loaded or not, `None`
    /// if they are not in memory (call [`Workspace::open_database`] first).
    pub fn property_values(&self, page_id: DocumentId) -> Option<&PagePropertiesValues> {
        match self.loaded_pages.get(&page_id) {
            Some(page) => Some(&page.properties),
            None => self.unloaded_property_values.get(&page_id),
        }
    }

    /// Creates a page at the end of a database's rows, and returns its id.
    /// Its cells are empty. Refused if `database_id` is not a database.
    pub fn add_database_row(
        &mut self,
        database_id: DocumentId,
        title: impl Into<String>,
    ) -> Result<DocumentId, DatabaseError> {
        if self.open_database(database_id).is_none() {
            return Err(DatabaseError::NotADatabase(database_id));
        }
        let mut row = Page::new(title);
        row.parent = Some(database_id);
        let row_id = row.id;
        // The new row is loaded: the database keeps all its values.
        self.keeping_all_values(database_id, |workspace| {
            workspace.edit_page(database_id, |database_page| {
                if let Some(database) = &mut database_page.database {
                    database.source_mut().add_row(row_id);
                }
            });
            workspace.remember_before_change(row_id);
            workspace.add_loaded_page(row);
        });
        Ok(row_id)
    }

    /// Adds a property (a column) at the end of a database, and returns its
    /// id. The rows' cells stay empty. Refused if `database_id` is not a
    /// database, or for a second title.
    pub fn add_property(
        &mut self,
        database_id: DocumentId,
        name: impl Into<String>,
        kind: PropertyType,
    ) -> Result<PropertyId, DatabaseError> {
        if self.open_database(database_id).is_none() {
            return Err(DatabaseError::NotADatabase(database_id));
        }
        self.edit_page(database_id, |database_page| {
            match &mut database_page.database {
                Some(database) => database.source_mut().add_property(name, kind),
                None => Err(DatabaseError::NotADatabase(database_id)),
            }
        })
        .unwrap_or(Err(DatabaseError::NotADatabase(database_id)))
    }

    /// Adds an option to a select, multi-select or status property, and
    /// returns its id. A status option goes in the "To-do" group. Refused if
    /// `database_id` is not a database or the property has no options.
    pub fn add_option(
        &mut self,
        database_id: DocumentId,
        property: PropertyId,
        name: impl Into<String>,
        color: OptionColor,
    ) -> Result<SelectOptionId, DatabaseError> {
        let is_status = matches!(
            self.open_database(database_id)
                .ok_or(DatabaseError::NotADatabase(database_id))?
                .source()
                .property(property)
                .ok_or(DatabaseError::UnknownProperty(property))?
                .kind,
            PropertyType::Status { .. }
        );
        self.edit_page(database_id, |database_page| {
            match &mut database_page.database {
                Some(database) if is_status => database.source_mut().add_status_option(
                    property,
                    name,
                    color,
                    StatusGroup::ToDo,
                ),
                Some(database) => database
                    .source_mut()
                    .add_select_option(property, name, color),
                None => Err(DatabaseError::NotADatabase(database_id)),
            }
        })
        .unwrap_or(Err(DatabaseError::NotADatabase(database_id)))
    }

    /// Changes a database's properties with one of the [`Database`] methods
    /// that also update the rows (rename, remove, duplicate or retype a
    /// property; rename, recolor or remove an option…), and saves what
    /// changed: the database, and only the rows whose values changed. One
    /// undo step brings everything back.
    ///
    /// `change` gets the database and the values of all its rows. If it
    /// fails, nothing changes. Refused if `database_id` is not a database.
    ///
    /// ```
    /// use atelier_core::{PropertyType, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let author = workspace.add_property(books, "Author", PropertyType::Text)?;
    ///
    /// workspace.edit_database(books, |database, rows| {
    ///     database.source_mut().rename_property(author, "Writer", rows.iter_mut())
    /// })?;
    ///
    /// assert_eq!(workspace.database(books).unwrap().source().property(author).unwrap().name, "Writer");
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn edit_database<R>(
        &mut self,
        database_id: DocumentId,
        change: impl FnOnce(&mut Database, &mut [PagePropertiesValues]) -> Result<R, DatabaseError>,
    ) -> Result<R, DatabaseError> {
        let mut database = self
            .open_database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?
            .clone();
        let rows = database.source().rows().to_vec();
        let mut row_values: Vec<PagePropertiesValues> = rows
            .iter()
            .map(|&row_id| self.property_values(row_id).cloned().unwrap_or_default())
            .collect();
        let result = change(&mut database, &mut row_values)?;
        self.edit_page(database_id, |database_page| {
            database_page.database = Some(database);
        });
        for (row_id, new_values) in rows.into_iter().zip(row_values) {
            if self.property_values(row_id) != Some(&new_values) {
                self.edit_page(row_id, |row| row.properties = new_values);
            }
        }
        Ok(result)
    }

    /// The rows a view of a database shows, in the order it shows them (see
    /// [`DataSource::rows_in_view`](crate::DataSource::rows_in_view)). Rows whose values are not in memory
    /// have empty cells. Relative days in filters ("before today") are seen
    /// from `today`. Refused if `database_id` is not a loaded database (call
    /// [`Workspace::open_database`] first) or the view doesn't exist.
    pub fn rows_in_view(
        &self,
        database_id: DocumentId,
        view: ViewId,
        today: CalendarDate,
    ) -> Result<Vec<DocumentId>, DatabaseError> {
        let database = self
            .database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?;
        let view = database
            .view(view)
            .ok_or(DatabaseError::UnknownView(view))?;
        self.rows_shown_by(database_id, view, today)
    }

    /// The rows `view` would show in a database, in order, whether or not
    /// it is one of its views: the apps preview a setting being typed (a
    /// filter's text) without saving it at every key. Refused if
    /// `database_id` is not a loaded database.
    pub fn rows_shown_by(
        &self,
        database_id: DocumentId,
        view: &View,
        today: CalendarDate,
    ) -> Result<Vec<DocumentId>, DatabaseError> {
        let database = self
            .database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?;
        let no_values = PagePropertiesValues::new();
        let rows = self.row_contents(database, &no_values);
        Ok(database.source().rows_in_view(view, &rows, today))
    }

    /// The columns of a board view of a database (see
    /// [`DataSource::board_columns`](crate::DataSource::board_columns)), for `view` whether or not it is saved.
    /// `None` when the database isn't loaded, the view isn't a board, or it
    /// groups by nothing.
    pub fn board_columns(
        &self,
        database_id: DocumentId,
        view: &View,
        today: CalendarDate,
    ) -> Option<Vec<BoardColumn>> {
        let database = self.database(database_id)?;
        let no_values = PagePropertiesValues::new();
        let rows = self.row_contents(database, &no_values);
        database.source().board_columns(view, &rows, today)
    }

    /// What views need to know of each row of `database`, in the
    /// database's order: its title and its values. A row whose values are
    /// not in memory gets `no_values` (empty cells), which the caller
    /// owns so the result can borrow it.
    fn row_contents<'workspace>(
        &'workspace self,
        database: &Database,
        no_values: &'workspace PagePropertiesValues,
    ) -> Vec<RowContent<'workspace>> {
        database
            .source()
            .rows()
            .iter()
            .map(|&row_id| RowContent {
                page: row_id,
                title: self.info(row_id).map_or("", |info| info.title.as_str()),
                values: self.property_values(row_id).unwrap_or(no_values),
            })
            .collect()
    }

    /// Moves a board's card to the column of `option` (`None`: the column
    /// of the rows without a value), by setting or clearing its value. When
    /// the board isn't sorted, the card also takes its place in the manual
    /// order: right before the card `before`, or after the column's last
    /// card when `before` is `None`.
    ///
    /// Refused if the view isn't a board grouping by a property, or the
    /// page isn't a row of the database.
    pub fn move_card(
        &mut self,
        database_id: DocumentId,
        view_id: ViewId,
        row: DocumentId,
        option: Option<SelectOptionId>,
        before: Option<DocumentId>,
    ) -> Result<(), DatabaseError> {
        let database = self
            .database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?;
        if !database.source().rows().contains(&row) {
            return Err(DatabaseError::NotARow(row));
        }
        let view = database
            .view(view_id)
            .ok_or(DatabaseError::UnknownView(view_id))?;
        let ViewLayout::Board {
            group_by: Some(group_by),
        } = view.layout
        else {
            return Err(DatabaseError::NotABoard(view_id));
        };
        let is_sorted = !view.sorts.is_empty();
        let kind = database
            .source()
            .property(group_by)
            .ok_or(DatabaseError::UnknownProperty(group_by))?
            .kind
            .clone();
        match option {
            Some(option) => {
                let value = kind
                    .option_value(option)
                    .ok_or(DatabaseError::NotAnOptionProperty(group_by))?;
                self.set_property_value(row, group_by, value)?;
            }
            None => self.clear_property_value(row, group_by)?,
        }
        if is_sorted {
            return Ok(());
        }
        let database = self
            .database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?;
        let index_of = |page: DocumentId| {
            database
                .source()
                .rows()
                .iter()
                .position(|&each| each == page)
        };
        let gap = match before.filter(|&before| before != row) {
            Some(before) => index_of(before),
            None => {
                let view = database
                    .view(view_id)
                    .ok_or(DatabaseError::UnknownView(view_id))?
                    .clone();
                self.board_columns(database_id, &view, CalendarDate::today())
                    .and_then(|columns| {
                        columns
                            .into_iter()
                            .find(|column| column.option == option)?
                            .rows
                            .into_iter()
                            .rfind(|&page| page != row)
                    })
                    .and_then(index_of)
                    .map(|last| last + 1)
            }
        };
        if let Some(gap) = gap {
            self.edit_database(database_id, |database, _| {
                database.source_mut().move_rows(&[row], gap)
            })?;
        }
        Ok(())
    }

    /// Sets the value of a row's cell. Refused if the page is not a row of a
    /// database, if the property doesn't exist or doesn't store values
    /// (title, times), or if the value doesn't fit its type.
    pub fn set_property_value(
        &mut self,
        row_id: DocumentId,
        property: PropertyId,
        value: PropertyValue,
    ) -> Result<(), DatabaseError> {
        let definition = self
            .database_of_row(row_id)?
            .source()
            .property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?
            .clone();
        definition.check_value(&value)?;
        let database_id = self.database_id_of_row(row_id)?;
        self.keeping_all_values(database_id, |workspace| {
            workspace.edit_page(row_id, |row| row.properties.set(&definition, value))
        })
        .ok_or(DatabaseError::NotARow(row_id))
    }

    /// Empties a row's cell. Refused if the page is not a row of a database,
    /// or if the property doesn't exist.
    pub fn clear_property_value(
        &mut self,
        row_id: DocumentId,
        property: PropertyId,
    ) -> Result<(), DatabaseError> {
        self.database_of_row(row_id)?
            .source()
            .property(property)
            .ok_or(DatabaseError::UnknownProperty(property))?;
        let database_id = self.database_id_of_row(row_id)?;
        self.keeping_all_values(database_id, |workspace| {
            workspace.edit_page(row_id, |row| row.properties.remove(property))
        })
        .ok_or(DatabaseError::NotARow(row_id))
    }

    /// Runs `change`, which keeps the values of every row of `database_id`
    /// in memory (it adds a loaded row, or changes a cell): if the database
    /// had all its values before, it still has them after, so the next
    /// [`Workspace::open_database`] needn't check every row. Filling many
    /// rows in a row then stays linear.
    fn keeping_all_values<R>(
        &mut self,
        database_id: DocumentId,
        change: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let had_all_values =
            self.databases_with_all_values.get(&database_id) == Some(&self.revision);
        let result = change(self);
        if had_all_values {
            self.databases_with_all_values
                .insert(database_id, self.revision);
        }
        result
    }

    /// The id of the database a page is a row of (its parent).
    fn database_id_of_row(&self, row_id: DocumentId) -> Result<DocumentId, DatabaseError> {
        self.info(row_id)
            .and_then(|info| info.parent)
            .ok_or(DatabaseError::NotARow(row_id))
    }

    /// The database a page is a row of, loaded if needed.
    fn database_of_row(&mut self, row_id: DocumentId) -> Result<&Database, DatabaseError> {
        let parent_id = self.database_id_of_row(row_id)?;
        if !self.load(parent_id) {
            return Err(DatabaseError::NotARow(row_id));
        }
        self.database(parent_id)
            .ok_or(DatabaseError::NotARow(row_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caret::Caret;
    use crate::database::{NumberFormat, OptionColor};
    use crate::workspace::{DocumentKind, EditKind, PageCaret, PagePlace};
    use crate::{MemoryPageStore, SqlitePageStore};

    fn score_kind() -> PropertyType {
        PropertyType::Number {
            format: NumberFormat::default(),
        }
    }

    /// A workspace with a "Books" database, a "Score" column and one row.
    fn books() -> (Workspace, DocumentId, PropertyId, DocumentId) {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let score = workspace
            .add_property(books, "Score", score_kind())
            .unwrap();
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        (workspace, books, score, dune)
    }

    #[test]
    fn a_new_database_is_listed_with_its_kind() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let info = workspace.info(books).unwrap();
        assert_eq!(info.kind, DocumentKind::Database);
        assert_eq!(info.title, "Books");
        assert_eq!(workspace.root_documents(), [books]);
        assert_eq!(
            workspace
                .database(books)
                .unwrap()
                .source()
                .properties()
                .len(),
            1
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_database_can_be_created_inside_a_page() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let books = workspace
            .create_sub_database(notes, 1, "Books", DatabaseDisplay::FullPage)
            .unwrap();
        assert_eq!(workspace.info(books).unwrap().kind, DocumentKind::Database);
        assert_eq!(workspace.info(books).unwrap().parent, Some(notes));
        assert_eq!(workspace.info(notes).unwrap().children, [books]);
        workspace.add_database_row(books, "Dune").unwrap();
        assert_eq!(workspace.validate(), Ok(()));
    }

    /// A "Notes" page with an inline "Books" database (its second block),
    /// holding one row.
    fn notes_with_inline_books() -> (Workspace, DocumentId, DocumentId) {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let books = workspace
            .create_sub_database(notes, 1, "Books", DatabaseDisplay::Inline)
            .unwrap();
        workspace.add_database_row(books, "Dune").unwrap();
        (workspace, notes, books)
    }

    #[test]
    fn an_inline_database_is_a_database_block_in_its_page() {
        let (workspace, notes, books) = notes_with_inline_books();
        let page = workspace.page(notes).unwrap();
        assert_eq!(page.blocks[1].kind, BlockKind::Database { database: books });
        assert_eq!(page.blocks[1].kind.linked_page(), Some(books));
        assert_eq!(workspace.info(notes).unwrap().children, [books]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn trashing_an_inline_database_removes_its_block_and_undo_brings_it_back() {
        let (mut workspace, notes, books) = notes_with_inline_books();
        let caret = PageCaret {
            page: notes,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace.move_to_trash(books).unwrap();
        let block_kinds = |workspace: &Workspace| -> Vec<BlockKind> {
            workspace
                .page(notes)
                .unwrap()
                .blocks
                .iter()
                .map(|block| block.kind)
                .collect()
        };
        assert!(!block_kinds(&workspace).contains(&BlockKind::Database { database: books }));
        workspace.undo(caret);
        assert!(block_kinds(&workspace).contains(&BlockKind::Database { database: books }));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn copying_a_page_copies_its_inline_database_and_links_the_copy() {
        let (mut workspace, notes, books) = notes_with_inline_books();
        let notes_copy = workspace.copy_page(notes, PagePlace::After(notes)).unwrap();
        let books_copy = workspace.info(notes_copy).unwrap().children[0];
        assert_ne!(books_copy, books);
        workspace.open_page(notes_copy);
        assert_eq!(
            workspace.page(notes_copy).unwrap().blocks[1].kind,
            BlockKind::Database {
                database: books_copy
            }
        );
        workspace.open_database(books_copy);
        assert_eq!(
            workspace
                .database(books_copy)
                .unwrap()
                .source()
                .rows()
                .len(),
            1
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    /// A "Tasks" database with a status, a board grouping by it, and rows
    /// Write (no status), Read (done) and Ship (done), in that order.
    fn tasks_board() -> (
        Workspace,
        DocumentId,
        ViewId,
        [DocumentId; 3],
        Vec<SelectOptionId>,
    ) {
        let mut workspace = Workspace::new();
        let tasks = workspace.create_database("Tasks");
        let status = workspace
            .add_property(tasks, "Status", PropertyType::status_with_default_options())
            .unwrap();
        let options = workspace
            .database(tasks)
            .unwrap()
            .source()
            .property(status)
            .unwrap()
            .kind
            .option_ids();
        let rows = ["Write", "Read", "Ship"]
            .map(|title| workspace.add_database_row(tasks, title).unwrap());
        for &row in &rows[1..] {
            workspace
                .set_property_value(row, status, PropertyValue::Status(options[2]))
                .unwrap();
        }
        let board = workspace
            .edit_database(tasks, |database, _| {
                Ok(database
                    .views_mut()
                    .add_view("Board", ViewLayout::Board { group_by: None }))
            })
            .unwrap();
        (workspace, tasks, board, rows, options)
    }

    fn column_rows(
        workspace: &Workspace,
        tasks: DocumentId,
        board: ViewId,
    ) -> Vec<Vec<DocumentId>> {
        let view = workspace
            .database(tasks)
            .unwrap()
            .view(board)
            .unwrap()
            .clone();
        workspace
            .board_columns(tasks, &view, CalendarDate::today())
            .unwrap()
            .into_iter()
            .map(|column| column.rows)
            .collect()
    }

    #[test]
    fn a_new_board_groups_by_the_first_status() {
        let (workspace, tasks, board, [write, read, ship], _) = tasks_board();
        let _ = workspace.database(tasks).unwrap().view(board).unwrap();
        assert_eq!(
            column_rows(&workspace, tasks, board),
            vec![vec![write], vec![], vec![], vec![read, ship]]
        );
    }

    #[test]
    fn a_card_moves_to_another_column_and_place_and_undo_brings_it_back() {
        let (mut workspace, tasks, board, [write, read, ship], options) = tasks_board();
        let caret = PageCaret {
            page: tasks,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .move_card(tasks, board, write, Some(options[2]), Some(ship))
            .unwrap();
        assert_eq!(
            column_rows(&workspace, tasks, board),
            vec![vec![], vec![], vec![], vec![read, write, ship]]
        );
        workspace.undo(caret);
        assert_eq!(
            column_rows(&workspace, tasks, board),
            vec![vec![write], vec![], vec![], vec![read, ship]]
        );
        // Without a card to go before: the end of the column.
        workspace
            .move_card(tasks, board, write, Some(options[2]), None)
            .unwrap();
        assert_eq!(
            column_rows(&workspace, tasks, board)[3],
            [read, ship, write]
        );
        workspace.move_card(tasks, board, ship, None, None).unwrap();
        assert_eq!(column_rows(&workspace, tasks, board)[0], [ship]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_card_cannot_move_on_a_table() {
        let (mut workspace, tasks, _, [write, ..], options) = tasks_board();
        let table = workspace.database(tasks).unwrap().views()[0].id;
        assert_eq!(
            workspace.move_card(tasks, table, write, Some(options[0]), None),
            Err(DatabaseError::NotABoard(table))
        );
    }

    #[test]
    fn options_can_be_added_to_select_and_status_properties() {
        let (mut workspace, books, score, _) = books();
        let genres = workspace
            .add_property(
                books,
                "Genres",
                PropertyType::MultiSelect {
                    options: Vec::new(),
                },
            )
            .unwrap();
        let novel = workspace
            .add_option(books, genres, "Novel", OptionColor::Purple)
            .unwrap();
        let status = workspace
            .add_property(books, "Status", PropertyType::status_with_default_options())
            .unwrap();
        let waiting = workspace
            .add_option(books, status, "Waiting", OptionColor::Orange)
            .unwrap();
        let database = workspace.database(books).unwrap();
        assert!(
            database
                .source()
                .property(genres)
                .unwrap()
                .kind
                .option_ids()
                .contains(&novel)
        );
        assert!(
            database
                .source()
                .property(status)
                .unwrap()
                .kind
                .option_ids()
                .contains(&waiting)
        );
        assert_eq!(
            workspace.add_option(books, score, "High", OptionColor::Red),
            Err(DatabaseError::NotAnOptionProperty(score))
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn editing_a_database_updates_only_the_rows_that_change() {
        let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        let books = workspace.create_database("Books");
        let score = workspace
            .add_property(books, "Score", score_kind())
            .unwrap();
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        let emma = workspace.add_database_row(books, "Emma").unwrap();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        workspace.save_changes().unwrap();
        let mut reopened = Workspace::open_boxed(workspace.store).unwrap();
        reopened.open_database(books);

        reopened
            .edit_database(books, |database, rows| {
                database.change_property_type(score, PropertyType::Text, rows.iter_mut())
            })
            .unwrap();
        assert_eq!(
            reopened
                .property_values(dune)
                .and_then(|values| values.entry(score))
                .map(|entry| &entry.value),
            Some(&PropertyValue::Text("4".into()))
        );
        // Emma had no value: her page was left alone, not even loaded.
        assert!(!reopened.is_loaded(emma));
        assert_eq!(reopened.validate(), Ok(()));
    }

    #[test]
    fn a_failed_database_edit_changes_nothing() {
        let (mut workspace, books, _, _) = books();
        let title = workspace
            .database(books)
            .unwrap()
            .source()
            .title_property()
            .id;
        let revision = workspace.revision();
        assert_eq!(
            workspace.edit_database(books, |database, rows| {
                database.remove_property(title, rows.iter_mut())
            }),
            Err(DatabaseError::CannotRemoveTitle)
        );
        assert_eq!(workspace.revision(), revision);
    }

    #[test]
    fn moved_rows_change_the_sub_pages_order_and_undo_puts_them_back() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        let emma = workspace.add_database_row(books, "Emma").unwrap();
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .edit_database(books, |database, _| {
                database.source_mut().move_rows(&[emma], 0)
            })
            .unwrap();
        assert_eq!(workspace.info(books).unwrap().children, [emma, dune]);
        workspace.undo(caret);
        assert_eq!(workspace.info(books).unwrap().children, [dune, emma]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sorted_view_orders_the_rows_and_undo_brings_the_manual_order_back() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let [sapiens, dune, emma] = ["Sapiens", "Dune", "Emma"]
            .map(|title| workspace.add_database_row(books, title).unwrap());
        let database = workspace.database(books).unwrap();
        let (view, title) = (
            database.views()[0].id,
            database.source().title_property().id,
        );
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .edit_database(books, |database, _| {
                database
                    .views_mut()
                    .set_sort(view, title, crate::SortDirection::Ascending)
            })
            .unwrap();
        assert_eq!(
            workspace.rows_in_view(books, view, CalendarDate::today()),
            Ok(vec![dune, emma, sapiens])
        );
        workspace.undo(caret);
        assert_eq!(
            workspace.rows_in_view(books, view, CalendarDate::today()),
            Ok(vec![sapiens, dune, emma])
        );
        let unknown = ViewId::new();
        assert_eq!(
            workspace.rows_in_view(books, unknown, CalendarDate::today()),
            Err(DatabaseError::UnknownView(unknown))
        );
    }

    #[test]
    fn a_filtered_view_hides_rows_and_undo_shows_them_again() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let [dune, emma] =
            ["Dune", "Emma"].map(|title| workspace.add_database_row(books, title).unwrap());
        let database = workspace.database(books).unwrap();
        let (view, title) = (
            database.views()[0].id,
            database.source().title_property().id,
        );
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .edit_database(books, |database, _| {
                database.views_mut().add_filter(
                    view,
                    crate::Filter {
                        property: title,
                        condition: crate::FilterCondition::TextIs("emma".into()),
                    },
                )
            })
            .unwrap();
        assert_eq!(
            workspace.rows_in_view(books, view, CalendarDate::today()),
            Ok(vec![emma])
        );
        let mut draft = workspace.database(books).unwrap().views()[0].clone();
        draft.filters.clear();
        assert_eq!(
            workspace.rows_shown_by(books, &draft, CalendarDate::today()),
            Ok(vec![dune, emma])
        );
        workspace.undo(caret);
        assert_eq!(
            workspace.rows_in_view(books, view, CalendarDate::today()),
            Ok(vec![dune, emma])
        );
    }

    #[test]
    fn undo_brings_back_a_hidden_property() {
        let (mut workspace, books, score, _) = books();
        let view = workspace.database(books).unwrap().views()[0].id;
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .edit_database(books, |database, _| {
                database.views_mut().set_property_hidden(view, score, true)
            })
            .unwrap();
        let shows_score =
            |workspace: &Workspace| workspace.database(books).unwrap().views()[0].shows(score);
        assert!(!shows_score(&workspace));
        workspace.undo(caret);
        assert!(shows_score(&workspace));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undo_brings_back_a_removed_property_and_its_values() {
        let (mut workspace, books, score, dune) = books();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .edit_database(books, |database, rows| {
                database.remove_property(score, rows.iter_mut())
            })
            .unwrap();
        assert!(
            workspace
                .database(books)
                .unwrap()
                .source()
                .property(score)
                .is_none()
        );
        workspace.undo(caret);
        assert!(
            workspace
                .database(books)
                .unwrap()
                .source()
                .property(score)
                .is_some()
        );
        assert_eq!(
            workspace
                .property_values(dune)
                .and_then(|values| values.entry(score))
                .map(|entry| &entry.value),
            Some(&PropertyValue::Number(4.0))
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn rows_are_sub_pages_of_the_database_in_order() {
        let (mut workspace, books, _, dune) = books();
        let emma = workspace.add_database_row(books, "Emma").unwrap();
        assert_eq!(
            workspace.database(books).unwrap().source().rows(),
            [dune, emma]
        );
        assert_eq!(workspace.info(books).unwrap().children, [dune, emma]);
        assert_eq!(workspace.info(emma).unwrap().parent, Some(books));
        assert_eq!(workspace.ancestors(emma), [books]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_row_can_only_be_added_to_a_database() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        assert_eq!(
            workspace.add_database_row(notes, "Dune"),
            Err(DatabaseError::NotADatabase(notes))
        );
        assert_eq!(workspace.document_count(), 1);
    }

    #[test]
    fn setting_and_clearing_a_cell() {
        let (mut workspace, _, score, dune) = books();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        let values = workspace.property_values(dune).unwrap();
        assert_eq!(
            values.entry(score).map(|entry| &entry.value),
            Some(&PropertyValue::Number(4.0))
        );
        workspace.clear_property_value(dune, score).unwrap();
        assert_eq!(workspace.property_values(dune).unwrap().entry(score), None);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_wrong_value_or_a_page_outside_a_database_is_refused() {
        let (mut workspace, _, score, dune) = books();
        assert_eq!(
            workspace.set_property_value(dune, score, PropertyValue::Checkbox(true)),
            Err(DatabaseError::ValueNotAccepted(score))
        );
        let notes = workspace.create_page("Notes");
        assert_eq!(
            workspace.set_property_value(notes, score, PropertyValue::Number(1.0)),
            Err(DatabaseError::NotARow(notes))
        );
    }

    #[test]
    fn deleting_a_row_removes_it_from_its_database() {
        let (mut workspace, books, _, dune) = books();
        let deletion = workspace.delete_page(dune).unwrap();
        assert_eq!(deletion.parent, Some(books));
        assert_eq!(deletion.page_block_index, None);
        assert!(
            workspace
                .database(books)
                .unwrap()
                .source()
                .rows()
                .is_empty()
        );
        assert_eq!(workspace.info(dune), None);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn deleting_a_database_deletes_its_rows() {
        let (mut workspace, books, _, dune) = books();
        workspace.delete_page(books).unwrap();
        assert_eq!(workspace.info(dune), None);
        assert_eq!(workspace.document_count(), 0);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undo_brings_back_a_deleted_row_with_its_values() {
        let (mut workspace, books, score, dune) = books();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace.delete_page(dune);
        workspace.undo(caret);
        assert_eq!(workspace.database(books).unwrap().source().rows(), [dune]);
        assert_eq!(
            workspace
                .property_values(dune)
                .and_then(|values| values.entry(score))
                .map(|entry| &entry.value),
            Some(&PropertyValue::Number(4.0))
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_saved_database_opens_with_its_values_but_without_loading_rows() {
        let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        let books = workspace.create_database("Books");
        let score = workspace
            .add_property(books, "Score", score_kind())
            .unwrap();
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        let emma = workspace.add_database_row(books, "Emma").unwrap();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        workspace.save_changes().unwrap();
        let store = workspace.store;

        let mut reopened = Workspace::open_boxed(store).unwrap();
        assert_eq!(reopened.info(books).unwrap().kind, DocumentKind::Database);
        assert_eq!(reopened.info(books).unwrap().children, [dune, emma]);
        reopened.open_database(books).unwrap();
        assert!(!reopened.is_loaded(dune));
        assert_eq!(
            reopened
                .property_values(dune)
                .and_then(|values| values.entry(score))
                .map(|entry| &entry.value),
            Some(&PropertyValue::Number(4.0))
        );
        assert_eq!(reopened.property_values(emma).unwrap().entries(), []);
        assert_eq!(reopened.validate(), Ok(()));

        // Opening a row loads it, values included; editing it then works as
        // for any page.
        reopened.open_page(dune).unwrap();
        reopened
            .set_property_value(dune, score, PropertyValue::Number(5.0))
            .unwrap();
        assert_eq!(reopened.validate(), Ok(()));
    }

    #[test]
    fn a_released_row_keeps_its_values_in_memory() {
        let mut workspace = Workspace::open(MemoryPageStore::default()).unwrap();
        let books = workspace.create_database("Books");
        let score = workspace
            .add_property(books, "Score", score_kind())
            .unwrap();
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        workspace.save_changes().unwrap();
        // Visiting many other pages releases the row.
        for number in 0..40 {
            let other = workspace.create_page(format!("Page {number}"));
            workspace.save_changes().unwrap();
            workspace.open_page(other);
        }
        workspace.open_database(books);
        assert!(!workspace.is_loaded(dune));
        assert_eq!(
            workspace
                .property_values(dune)
                .and_then(|values| values.entry(score))
                .map(|entry| &entry.value),
            Some(&PropertyValue::Number(4.0))
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_row_deleted_then_brought_back_keeps_its_values_after_the_database_reopens() {
        let mut workspace = Workspace::open(MemoryPageStore::default()).unwrap();
        let books = workspace.create_database("Books");
        let score = workspace
            .add_property(books, "Score", score_kind())
            .unwrap();
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        workspace
            .set_property_value(dune, score, PropertyValue::Number(4.0))
            .unwrap();
        workspace.save_changes().unwrap();
        workspace.open_database(books);
        // Opening again without a change skips the check of every row.
        workspace.open_database(books);

        let caret = PageCaret {
            page: books,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace.delete_page(dune);
        workspace.open_database(books);
        workspace.undo(caret);
        workspace.open_database(books);
        assert_eq!(
            workspace
                .property_values(dune)
                .and_then(|values| values.entry(score))
                .map(|entry| &entry.value),
            Some(&PropertyValue::Number(4.0))
        );
        assert_eq!(workspace.validate(), Ok(()));
    }
}
