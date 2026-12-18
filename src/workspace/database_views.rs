//! Databases shown in pages through view blocks (ADR 0023).
//!
//! A view block ([`BlockKind::DatabaseView`]) shows a database that lives
//! elsewhere, through views it keeps itself ([`Block::views`]): copies,
//! never synced with the database's own views. Deleting, moving or copying
//! the block never touches the database.
//!
//! The same operations change the views of a database and those of a block:
//! a [`ViewsOwner`] says whose views they are, and a [`ViewsEditor`]
//! changes them. A data source doesn't know the blocks that show it, so a
//! block's views may name a property the data source no longer has: such
//! settings are ignored when the rows are shown, and dropped the next time
//! the block's views change.

use std::collections::HashSet;

use super::Workspace;
use crate::block::{Block, BlockKind};
use crate::database::{DatabaseError, View, ViewLayout, ViewsEditor};
use crate::ids::{BlockId, DocumentId, ElementId, ViewId};
use crate::page::Page;

/// Whose views are shown or changed: a database's own, or those of a view
/// block in a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewsOwner {
    /// The views of a database, shown when it is opened in full page.
    Database(DocumentId),
    /// The views of a database view block.
    Block {
        /// The page holding the block.
        page: DocumentId,
        /// The block.
        block: BlockId,
        /// The database the block shows.
        database: DocumentId,
    },
    /// The views of a database shown by its content on a whiteboard
    /// ([`DocumentCard::views`](crate::DocumentCard::views)).
    Element {
        /// The whiteboard.
        whiteboard: DocumentId,
        /// The element showing the database.
        element: ElementId,
        /// The database it shows.
        database: DocumentId,
    },
}

impl ViewsOwner {
    /// The database whose rows the views show.
    pub fn database(self) -> DocumentId {
        match self {
            ViewsOwner::Database(database)
            | ViewsOwner::Block { database, .. }
            | ViewsOwner::Element { database, .. } => database,
        }
    }
}

/// Where a new view block takes its data from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewSource {
    /// A new database, with a single property (the title). It sits at the
    /// top level, but the sidebar lists it only through the pages that
    /// show it.
    New {
        /// The new database's title.
        title: String,
    },
    /// An existing database.
    Existing {
        /// The database shown.
        database: DocumentId,
        /// The view the block starts with.
        start: ViewStart,
    },
}

/// The view a block showing an existing database starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStart {
    /// A copy of one of the database's views.
    CopyOf(ViewId),
    /// A new table showing every property.
    NewView,
}

/// Whether the database a view block shows can still be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataSourceState {
    /// It exists, out of the trash.
    Present,
    /// It is in the trash: it can be restored.
    InTrash,
    /// It was deleted for good (or never existed in this workspace, like a
    /// block pasted from another one).
    Deleted,
}

impl Workspace {
    /// Puts a view block at `block_index` of a page (an empty paragraph
    /// there is replaced, any other block is kept and the new one goes
    /// right below it), and returns the database it shows and the block's
    /// id.
    ///
    /// Refused, changing nothing, if the page doesn't exist, the existing
    /// database doesn't, or the view to copy isn't one of its views.
    ///
    /// ```
    /// use atelier_core::{BlockKind, ViewSource, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let notes = workspace.create_page("Notes");
    /// let (books, block) = workspace
    ///     .create_database_view(notes, 1, ViewSource::New { title: "Books".into() })?;
    /// // The database sits at the top level, not under the page.
    /// assert_eq!(workspace.info(books).unwrap().parent, None);
    /// assert!(workspace.database(books).unwrap().is_made_in_a_page());
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block of the page.
    pub fn create_database_view(
        &mut self,
        page_id: DocumentId,
        block_index: usize,
        source: ViewSource,
    ) -> Result<(DocumentId, BlockId), DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        if self.page(page_id).is_none() {
            return Err(DatabaseError::NotADatabase(page_id));
        }
        let (database_id, views) = match source {
            ViewSource::New { title } => {
                let mut database_page = Page::new_database(title);
                let database = database_page
                    .database
                    .as_mut()
                    .expect("a new database page holds a database");
                database.mark_made_in_a_page();
                let views = copies_of(database.views());
                let database_id = database_page.id;
                self.remember_root_documents_before_change();
                self.remember_before_change(database_id);
                self.root_documents.push(database_id);
                self.root_order_changed = true;
                self.add_loaded_page(database_page);
                (database_id, views)
            }
            ViewSource::Existing { database, start } => {
                let shown = self
                    .open_database(database)
                    .ok_or(DatabaseError::NotADatabase(database))?;
                let view = match start {
                    ViewStart::CopyOf(view_id) => shown
                        .view(view_id)
                        .ok_or(DatabaseError::UnknownView(view_id))?
                        .copy_with_new_id(),
                    ViewStart::NewView => View::new("Table", ViewLayout::Table),
                };
                (database, vec![view])
            }
        };
        let block_id = self
            .edit_page(page_id, |page| {
                let landed = page.place_block(
                    block_index,
                    BlockKind::DatabaseView {
                        database: database_id,
                    },
                );
                page.blocks[landed].views = views;
                page.blocks[landed].id
            })
            .ok_or(DatabaseError::NotADatabase(page_id))?;
        Ok((database_id, block_id))
    }

    /// The views of a database or of a view block, in tab order. `None` if
    /// the database or the page isn't loaded (call
    /// [`Workspace::open_database`] or [`Workspace::open_page`] first), or
    /// the block isn't a view block.
    pub fn views(&self, owner: ViewsOwner) -> Option<&[View]> {
        match owner {
            ViewsOwner::Database(database) => Some(self.database(database)?.views()),
            ViewsOwner::Block { page, block, .. } => {
                Some(&view_block(self.page(page)?, block)?.views)
            }
            ViewsOwner::Element {
                whiteboard,
                element,
                database,
            } => {
                let card = self
                    .whiteboard(whiteboard)?
                    .element(element)?
                    .document_card()?;
                (card.document == database).then_some(card.views.as_slice())
            }
        }
    }

    /// Changes the views of a database, of a view block or of a database
    /// on a whiteboard (add a view,
    /// sort, filter, hide a property…) with a [`ViewsEditor`], checked
    /// against the database's data source. One undo step. A block's
    /// settings naming a property the data source no longer has are
    /// dropped first. If `change` fails, nothing changes.
    ///
    /// Refused if the database doesn't exist, the page doesn't, or the
    /// block isn't a view block of that database.
    pub fn edit_views<R>(
        &mut self,
        owner: ViewsOwner,
        change: impl FnOnce(&mut ViewsEditor) -> Result<R, DatabaseError>,
    ) -> Result<R, DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        self.refuse_if_locked(owner.database())?;
        let database_id = owner.database();
        let source = self
            .open_database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?
            .source()
            .clone();
        let (page_id, block_id) = match owner {
            ViewsOwner::Database(_) => {
                let mut database = self.database(database_id).expect("opened above").clone();
                let result = change(&mut database.views_mut())?;
                self.edit_page(database_id, |database_page| {
                    database_page.database = Some(database);
                });
                return Ok(result);
            }
            ViewsOwner::Element {
                whiteboard,
                element,
                ..
            } => {
                self.open_whiteboard(whiteboard);
                let mut views = self
                    .views(owner)
                    .ok_or(DatabaseError::NotADatabase(database_id))?
                    .to_vec();
                for view in &mut views {
                    view.tidy_for(&source);
                }
                let result = change(&mut ViewsEditor::new(&source, &mut views))?;
                self.edit_whiteboard(whiteboard, |board| {
                    board.change_element(element, |element| {
                        if let Some(card) = element.document_card_mut() {
                            card.views = views;
                        }
                    })
                });
                return Ok(result);
            }
            ViewsOwner::Block { page, block, .. } => (page, block),
        };
        let mut views = self
            .open_page(page_id)
            .and_then(|page| view_block(page, block_id))
            .filter(|block| {
                block.kind
                    == BlockKind::DatabaseView {
                        database: database_id,
                    }
            })
            .ok_or(DatabaseError::NotAViewBlock(block_id))?
            .views
            .clone();
        for view in &mut views {
            view.tidy_for(&source);
        }
        let result = change(&mut ViewsEditor::new(&source, &mut views))?;
        self.edit_page(page_id, |page| {
            if let Some(block) = page.blocks.iter_mut().find(|block| block.id == block_id) {
                block.views = views;
            }
        });
        Ok(result)
    }

    /// "Push to data source": adds a copy of a view block's view to the
    /// database's own views, after the last one, and returns its id. Its
    /// name gets a number when the database already has a view of that
    /// name ("Table 2"). The block keeps its view: nothing is ever synced
    /// (ADR 0023). One undo step.
    ///
    /// The same goes for a database shown on a whiteboard.
    ///
    /// Refused if `owner` is the database itself, or the view isn't one of
    /// its views.
    pub fn push_view_to_data_source(
        &mut self,
        owner: ViewsOwner,
        view_id: ViewId,
    ) -> Result<ViewId, DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        self.refuse_if_locked(owner.database())?;
        match owner {
            ViewsOwner::Database(_) => return Err(DatabaseError::UnknownView(view_id)),
            ViewsOwner::Block { page, .. } => {
                self.open_page(page);
            }
            ViewsOwner::Element { whiteboard, .. } => {
                self.open_whiteboard(whiteboard);
            }
        }
        let database_id = owner.database();
        let source = self
            .open_database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?
            .source()
            .clone();
        let mut pushed = self
            .views(owner)
            .ok_or(DatabaseError::UnknownView(view_id))?
            .iter()
            .find(|view| view.id == view_id)
            .ok_or(DatabaseError::UnknownView(view_id))?
            .copy_with_new_id();
        pushed.tidy_for(&source);
        let database_views = self
            .views(ViewsOwner::Database(database_id))
            .unwrap_or_default();
        pushed.name = unused_view_name(&pushed.name, database_views);
        let pushed_id = pushed.id;
        self.edit_page(database_id, |database_page| {
            if let Some(database) = &mut database_page.database {
                database.push_view(pushed);
            }
        });
        Ok(pushed_id)
    }

    /// "Change source": plugs a view block into another database. The
    /// block keeps its place and its id, and its views give way to one
    /// view, as when a block is made from an existing database: a copy of
    /// one of the new database's views, or a new table (`start`). Its old
    /// sorts, filters and columns name properties the new database doesn't
    /// have. One undo step, which gives back the old database and the old
    /// views. Choosing the database already shown changes nothing.
    ///
    /// Refused if `new_database` isn't a database out of the Bin, or the
    /// block isn't a view block of the page.
    ///
    /// ```
    /// use atelier_core::{ViewSource, ViewStart, ViewsOwner, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let films = workspace.create_database("Films");
    /// let notes = workspace.create_page("Notes");
    /// let (_, block) = workspace
    ///     .create_database_view(notes, 1, ViewSource::New { title: "Books".into() })?;
    /// workspace.change_view_block_source(notes, block, films, ViewStart::NewView)?;
    /// let owner = ViewsOwner::Block { page: notes, block, database: films };
    /// assert_eq!(workspace.views(owner).unwrap().len(), 1);
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn change_view_block_source(
        &mut self,
        page_id: DocumentId,
        block_id: BlockId,
        new_database: DocumentId,
        start: ViewStart,
    ) -> Result<(), DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        if self.data_source_state(new_database) != DataSourceState::Present {
            return Err(DatabaseError::NotADatabase(new_database));
        }
        let shown = self
            .open_page(page_id)
            .and_then(|page| view_block(page, block_id))
            .map(|block| block.kind)
            .ok_or(DatabaseError::NotAViewBlock(block_id))?;
        if shown
            == (BlockKind::DatabaseView {
                database: new_database,
            })
        {
            return Ok(());
        }
        let shown = self
            .open_database(new_database)
            .ok_or(DatabaseError::NotADatabase(new_database))?;
        let view = match start {
            ViewStart::CopyOf(view_id) => shown
                .view(view_id)
                .ok_or(DatabaseError::UnknownView(view_id))?
                .copy_with_new_id(),
            ViewStart::NewView => View::new("Table", ViewLayout::Table),
        };
        let views = vec![view];
        self.edit_page(page_id, |page| {
            if let Some(block) = page.blocks.iter_mut().find(|block| block.id == block_id) {
                block.kind = BlockKind::DatabaseView {
                    database: new_database,
                };
                block.views = views;
            }
        });
        Ok(())
    }

    /// Whether the database a view block shows can still be shown: present,
    /// in the trash, or deleted for good.
    pub fn data_source_state(&self, database_id: DocumentId) -> DataSourceState {
        match self.info(database_id) {
            Some(_) if self.is_in_trash(database_id) => DataSourceState::InTrash,
            Some(info) if info.kind == super::DocumentKind::Database => DataSourceState::Present,
            _ => DataSourceState::Deleted,
        }
    }

    /// The top-level documents the sidebar lists, in order: every one but
    /// the databases made by a view block that a page out of the trash
    /// still shows (the sidebar lists those under that page, ADR 0023).
    /// Read from the index: no page is loaded.
    pub fn top_level_in_sidebar(&self) -> Vec<DocumentId> {
        let shown_in_pages: HashSet<DocumentId> = self
            .index
            .values()
            .filter(|info| !self.is_in_trash(info.id))
            .flat_map(|info| {
                info.view_blocks
                    .iter()
                    .map(|view_block| view_block.database)
            })
            .collect();
        self.root_documents
            .iter()
            .copied()
            .filter(|document| {
                let made_in_a_page = self.info(*document).is_some_and(|info| info.made_in_a_page);
                !(made_in_a_page && shown_in_pages.contains(document))
            })
            .collect()
    }

    /// The pages out of the trash whose view blocks show `database_id`, in
    /// no particular order. Read from the index: no page is loaded.
    pub fn pages_showing(&self, database_id: DocumentId) -> Vec<DocumentId> {
        self.index
            .values()
            .filter(|info| {
                info.view_blocks
                    .iter()
                    .any(|view_block| view_block.database == database_id)
                    && !self.is_in_trash(info.id)
            })
            .map(|info| info.id)
            .collect()
    }
}

/// `name`, or `name` followed by the first number that no view in `views`
/// is called ("Table 2", "Table 3"…).
fn unused_view_name(name: &str, views: &[View]) -> String {
    let is_taken = |candidate: &str| views.iter().any(|view| view.name == candidate);
    if !is_taken(name) {
        return name.to_string();
    }
    (2..)
        .map(|number| format!("{name} {number}"))
        .find(|candidate| !is_taken(candidate))
        .expect("a list of views is finite")
}

/// Copies of `views` with fresh ids, for a block that starts from them.
fn copies_of(views: &[View]) -> Vec<View> {
    views.iter().map(View::copy_with_new_id).collect()
}

/// The view block `block_id` of `page`, if it is one.
fn view_block(page: &Page, block_id: BlockId) -> Option<&Block> {
    page.blocks
        .iter()
        .find(|block| block.id == block_id && matches!(block.kind, BlockKind::DatabaseView { .. }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caret::Caret;
    use crate::database::{PropertyType, SortDirection};
    use crate::storage::SqlitePageStore;
    use crate::workspace::{EditKind, PageCaret, PagePlace};

    /// A "Notes" page whose second block shows a new "Books" database with
    /// one row.
    fn notes_showing_books() -> (Workspace, DocumentId, DocumentId, BlockId) {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let (books, block) = workspace
            .create_database_view(
                notes,
                1,
                ViewSource::New {
                    title: "Books".into(),
                },
            )
            .unwrap();
        workspace.add_database_row(books, "Dune").unwrap();
        (workspace, notes, books, block)
    }

    fn block_owner(notes: DocumentId, block: BlockId, books: DocumentId) -> ViewsOwner {
        ViewsOwner::Block {
            page: notes,
            block,
            database: books,
        }
    }

    #[test]
    fn changing_the_source_copies_the_chosen_view_and_undo_gives_the_old_ones_back() {
        let (mut workspace, notes, books, block) = notes_showing_books();
        let films = workspace.create_database("Films");
        let posters = workspace
            .edit_views(ViewsOwner::Database(films), |views| {
                Ok(views.add_view("Posters", ViewLayout::Gallery))
            })
            .unwrap();
        let old_views = workspace
            .views(block_owner(notes, block, books))
            .unwrap()
            .to_vec();
        let caret = PageCaret {
            page: notes,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace
            .change_view_block_source(notes, block, films, ViewStart::CopyOf(posters))
            .unwrap();
        let block_views = workspace.views(block_owner(notes, block, films)).unwrap();
        assert_eq!(block_views.len(), 1, "only the chosen view");
        assert_eq!(block_views[0].name, "Posters");
        assert_eq!(block_views[0].layout, ViewLayout::Gallery);
        assert_ne!(block_views[0].id, posters, "a copy, with its own id");
        assert_eq!(workspace.pages_showing(films), [notes]);
        assert!(workspace.pages_showing(books).is_empty());
        assert_eq!(workspace.validate(), Ok(()));

        workspace.undo(caret);
        assert_eq!(
            workspace.views(block_owner(notes, block, books)).unwrap(),
            old_views.as_slice()
        );
        assert_eq!(workspace.pages_showing(books), [notes]);
    }

    #[test]
    fn changing_the_source_to_the_same_database_or_a_binned_one_changes_nothing() {
        let (mut workspace, notes, books, block) = notes_showing_books();
        let views_before = workspace
            .views(block_owner(notes, block, books))
            .unwrap()
            .to_vec();
        workspace
            .change_view_block_source(notes, block, books, ViewStart::NewView)
            .unwrap();
        assert_eq!(
            workspace.views(block_owner(notes, block, books)).unwrap(),
            views_before.as_slice(),
            "the same views, ids included"
        );
        let films = workspace.create_database("Films");
        workspace.move_to_trash(films).unwrap();
        assert_eq!(
            workspace.change_view_block_source(notes, block, films, ViewStart::NewView),
            Err(DatabaseError::NotADatabase(films))
        );
        let paragraph = workspace.page(notes).unwrap().blocks[0].id;
        assert_eq!(
            workspace.change_view_block_source(notes, paragraph, books, ViewStart::NewView),
            Err(DatabaseError::NotAViewBlock(paragraph))
        );
    }

    #[test]
    fn a_new_data_source_sits_at_the_top_level_and_the_block_copies_its_views() {
        let (workspace, notes, books, block) = notes_showing_books();
        assert_eq!(workspace.info(books).unwrap().parent, None);
        assert!(workspace.root_documents().contains(&books));
        assert!(workspace.info(books).unwrap().made_in_a_page);
        // The block is not a link: the page has no sub-page.
        assert!(workspace.info(notes).unwrap().children.is_empty());
        let block_views = workspace.views(block_owner(notes, block, books)).unwrap();
        let database_views = workspace.views(ViewsOwner::Database(books)).unwrap();
        assert_eq!(block_views.len(), 1);
        assert_eq!(block_views[0].name, database_views[0].name);
        assert_ne!(block_views[0].id, database_views[0].id);
        assert_eq!(
            workspace.info(notes).unwrap().view_blocks[0].database,
            books
        );
        assert_eq!(workspace.pages_showing(books), [notes]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn an_existing_data_source_starts_from_a_copy_of_a_view_or_a_new_one() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let notes = workspace.create_page("Notes");
        let short = workspace
            .edit_views(ViewsOwner::Database(books), |views| {
                Ok(views.add_view("Short", ViewLayout::Gallery))
            })
            .unwrap();
        let (shown, copied) = workspace
            .create_database_view(
                notes,
                1,
                ViewSource::Existing {
                    database: books,
                    start: ViewStart::CopyOf(short),
                },
            )
            .unwrap();
        assert_eq!(shown, books);
        let copy = &workspace.views(block_owner(notes, copied, books)).unwrap()[0];
        assert_eq!(
            (copy.name.as_str(), copy.layout),
            ("Short", ViewLayout::Gallery)
        );
        assert_ne!(copy.id, short);

        let (_, fresh) = workspace
            .create_database_view(
                notes,
                1,
                ViewSource::Existing {
                    database: books,
                    start: ViewStart::NewView,
                },
            )
            .unwrap();
        let fresh_view = &workspace.views(block_owner(notes, fresh, books)).unwrap()[0];
        assert_eq!(fresh_view.layout, ViewLayout::Table);
        // A database made with "New database" stays listed at the top level.
        assert!(!workspace.info(books).unwrap().made_in_a_page);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn an_unknown_database_or_view_is_refused_and_changes_nothing() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let notes = workspace.create_page("Notes");
        let before = workspace.page(notes).unwrap().clone();
        let stranger = DocumentId::new();
        assert_eq!(
            workspace.create_database_view(
                notes,
                1,
                ViewSource::Existing {
                    database: stranger,
                    start: ViewStart::NewView,
                },
            ),
            Err(DatabaseError::NotADatabase(stranger))
        );
        let unknown_view = ViewId::new();
        assert_eq!(
            workspace.create_database_view(
                notes,
                1,
                ViewSource::Existing {
                    database: books,
                    start: ViewStart::CopyOf(unknown_view),
                },
            ),
            Err(DatabaseError::UnknownView(unknown_view))
        );
        assert_eq!(workspace.page(notes), Some(&before));
    }

    #[test]
    fn a_block_and_its_database_change_their_views_apart() {
        let (mut workspace, notes, books, block) = notes_showing_books();
        let owner = block_owner(notes, block, books);
        let title = workspace
            .database(books)
            .unwrap()
            .source()
            .title_property()
            .id;
        let block_view = workspace.views(owner).unwrap()[0].id;
        workspace
            .edit_views(owner, |views| {
                views.set_sort(block_view, title, SortDirection::Descending)
            })
            .unwrap();
        assert_eq!(workspace.views(owner).unwrap()[0].sorts.len(), 1);
        assert!(
            workspace.database(books).unwrap().views()[0]
                .sorts
                .is_empty()
        );

        let database_view = workspace.database(books).unwrap().views()[0].id;
        workspace
            .edit_views(ViewsOwner::Database(books), |views| {
                views.rename_view(database_view, "Everything")
            })
            .unwrap();
        assert_eq!(workspace.views(owner).unwrap()[0].name, "Table");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_block_drops_the_settings_of_a_removed_property_when_its_views_change() {
        let (mut workspace, notes, books, block) = notes_showing_books();
        let owner = block_owner(notes, block, books);
        let author = workspace
            .add_property(books, "Author", PropertyType::Text)
            .unwrap();
        let block_view = workspace.views(owner).unwrap()[0].id;
        workspace
            .edit_views(owner, |views| {
                views.set_sort(block_view, author, SortDirection::Ascending)
            })
            .unwrap();
        workspace
            .edit_database(books, |database, rows| {
                database.remove_property(author, rows.iter_mut())
            })
            .unwrap();
        // The block still names the property, but shows the rows anyway.
        let stale = workspace.views(owner).unwrap()[0].clone();
        assert_eq!(stale.sorts.len(), 1);
        let today = crate::CalendarDate::new(2026, 11, 29).unwrap();
        assert_eq!(
            workspace.rows_shown_by(books, &stale, today).unwrap().len(),
            1
        );
        // The next change drops it.
        workspace
            .edit_views(owner, |views| views.rename_view(block_view, "Mine"))
            .unwrap();
        assert!(workspace.views(owner).unwrap()[0].sorts.is_empty());
    }

    #[test]
    fn deleting_the_block_keeps_the_database_and_undo_brings_the_block_back() {
        let (mut workspace, notes, books, block) = notes_showing_books();
        let caret = PageCaret {
            page: notes,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace.delete_blocks(notes, 1..2);
        assert!(workspace.pages_showing(books).is_empty());
        assert_eq!(workspace.data_source_state(books), DataSourceState::Present);
        assert_eq!(workspace.database(books).unwrap().source().rows().len(), 1);
        workspace.undo(caret);
        assert!(workspace.views(block_owner(notes, block, books)).is_some());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn the_sidebar_lists_a_database_made_in_a_page_only_while_a_page_shows_it() {
        let (mut workspace, notes, books, _) = notes_showing_books();
        let tasks = workspace.create_database("Tasks");
        // "Books" shows under "Notes"; "Tasks", made with "New database",
        // stays at the top level even once a page shows it.
        workspace
            .create_database_view(
                notes,
                1,
                ViewSource::Existing {
                    database: tasks,
                    start: ViewStart::NewView,
                },
            )
            .unwrap();
        assert_eq!(workspace.top_level_in_sidebar(), [notes, tasks]);
        // No page shows "Books" any more: it comes back to the top level.
        workspace.move_to_trash(notes).unwrap();
        assert_eq!(workspace.top_level_in_sidebar(), [books, tasks]);
    }

    #[test]
    fn pushing_a_block_view_adds_a_copy_to_the_database() {
        let (mut workspace, notes, books, block) = notes_showing_books();
        let owner = block_owner(notes, block, books);
        let block_view = workspace.views(owner).unwrap()[0].id;
        workspace
            .edit_views(owner, |views| {
                views.set_view_layout(block_view, ViewLayout::Gallery)
            })
            .unwrap();
        let pushed = workspace
            .push_view_to_data_source(owner, block_view)
            .unwrap();
        let database_views = workspace.database(books).unwrap().views();
        assert_eq!(database_views.len(), 2);
        let copy = &database_views[1];
        // The database already had a "Table": the copy gets a number.
        assert_eq!((copy.id, copy.name.as_str()), (pushed, "Table 2"));
        assert_eq!(copy.layout, ViewLayout::Gallery);
        assert_ne!(copy.id, block_view);
        // Nothing is synced: the block keeps its own view.
        assert_eq!(workspace.views(owner).unwrap()[0].id, block_view);
        assert_eq!(workspace.validate(), Ok(()));
        // A database's own view can't be pushed.
        assert!(
            workspace
                .push_view_to_data_source(ViewsOwner::Database(books), pushed)
                .is_err()
        );
    }

    #[test]
    fn unused_view_names_get_the_first_free_number() {
        let views = [
            View::new("Table", ViewLayout::Table),
            View::new("Table 2", ViewLayout::Table),
        ];
        assert_eq!(unused_view_name("Board", &views), "Board");
        assert_eq!(unused_view_name("Table", &views), "Table 3");
    }

    #[test]
    fn trashing_the_page_keeps_the_database_out_of_the_trash() {
        let (mut workspace, notes, books, _) = notes_showing_books();
        workspace.move_to_trash(notes).unwrap();
        assert!(!workspace.is_in_trash(books));
        assert!(workspace.pages_showing(books).is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_block_knows_when_its_database_is_in_the_trash_or_deleted() {
        let (mut workspace, _, books, _) = notes_showing_books();
        workspace.move_to_trash(books).unwrap();
        assert_eq!(workspace.data_source_state(books), DataSourceState::InTrash);
        workspace.empty_trash();
        assert_eq!(workspace.data_source_state(books), DataSourceState::Deleted);
        assert_eq!(
            workspace.data_source_state(DocumentId::new()),
            DataSourceState::Deleted
        );
    }

    #[test]
    fn copying_a_page_shows_the_same_database() {
        let (mut workspace, notes, books, _) = notes_showing_books();
        let copy = workspace.copy_page(notes, PagePlace::After(notes)).unwrap();
        workspace.open_page(copy);
        let copied_block = &workspace.page(copy).unwrap().blocks[1];
        assert_eq!(
            copied_block.kind,
            BlockKind::DatabaseView { database: books }
        );
        assert_eq!(copied_block.views.len(), 1);
        let mut showing = workspace.pages_showing(books);
        showing.sort();
        let mut expected = vec![notes, copy];
        expected.sort();
        assert_eq!(showing, expected);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn view_blocks_survive_saving_and_reopening() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let (notes, books, block) = {
            let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
            let notes = workspace.create_page("Notes");
            let (books, block) = workspace
                .create_database_view(
                    notes,
                    1,
                    ViewSource::New {
                        title: "Books".into(),
                    },
                )
                .unwrap();
            workspace.save_changes().unwrap();
            (notes, books, block)
        };
        let mut reopened = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        // The index alone knows the block and the database's origin.
        assert_eq!(reopened.info(notes).unwrap().view_blocks[0].block, block);
        assert!(reopened.info(books).unwrap().made_in_a_page);
        assert_eq!(reopened.pages_showing(books), [notes]);
        reopened.open_page(notes);
        assert!(reopened.views(block_owner(notes, block, books)).is_some());
        assert_eq!(reopened.validate(), Ok(()));
    }
}
