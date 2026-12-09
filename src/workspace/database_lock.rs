//! Locking a database (ADR 0051, ADR 0052): a locked database keeps its
//! properties, its options and its views as they are, in every view that
//! shows it, until it is unlocked.
//!
//! The rule lives here, in the core: the methods that change the structure
//! of a database ask [`Workspace::refuse_if_locked`] first. The app only
//! greys out the controls. Rows are not structure: pages can still be
//! added to and removed from a locked database, and every page stays
//! editable in itself, values included. Whether a cell may be edited
//! *inside a view* is the app's rule, not the core's (ADR 0052).

use super::Workspace;
use crate::database::DatabaseError;
use crate::ids::DocumentId;

impl Workspace {
    /// Locks or unlocks a database. One undo step. Locking a locked
    /// database, or unlocking an unlocked one, changes nothing.
    ///
    /// This is the only change a locked database accepts on its structure:
    /// without it, a database could never be unlocked.
    ///
    /// Refused, with nothing changed, in a read-only workspace or if
    /// `database_id` is not a database.
    ///
    /// ```
    /// use atelier_core::{DatabaseError, PropertyType, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// workspace.set_database_locked(books, true)?;
    /// assert_eq!(
    ///     workspace.add_property(books, "Author", PropertyType::Text),
    ///     Err(DatabaseError::DatabaseLocked(books)),
    /// );
    /// # Ok::<(), DatabaseError>(())
    /// ```
    pub fn set_database_locked(
        &mut self,
        database_id: DocumentId,
        locked: bool,
    ) -> Result<(), DatabaseError> {
        if self.is_read_only() {
            return Err(DatabaseError::ReadOnlyWorkspace);
        }
        let database = self
            .open_database(database_id)
            .ok_or(DatabaseError::NotADatabase(database_id))?;
        if database.is_locked() == locked {
            return Ok(());
        }
        self.edit_page(database_id, |database_page| {
            if let Some(database) = &mut database_page.database {
                database.set_locked(locked);
            }
        });
        Ok(())
    }

    /// Fails with [`DatabaseError::DatabaseLocked`] if `database_id` is a
    /// locked database. A document that is not a database passes: the
    /// method that called this reports its own error for it.
    pub(super) fn refuse_if_locked(
        &mut self,
        database_id: DocumentId,
    ) -> Result<(), DatabaseError> {
        match self.open_database(database_id) {
            Some(database) if database.is_locked() => {
                Err(DatabaseError::DatabaseLocked(database_id))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::caret::Caret;
    use crate::database::{DatabaseError, OptionColor, PropertyType, PropertyValue, ViewLayout};
    use crate::ids::{DocumentId, PropertyId, SelectOptionId, ViewId};
    use crate::workspace::{EditKind, PageCaret, ViewSource, ViewStart, ViewsOwner, Workspace};

    /// A locked database "Tasks" with a row, a text property and a board
    /// view, and the page of a view block that shows it.
    struct Locked {
        workspace: Workspace,
        database: DocumentId,
        row: DocumentId,
        text: PropertyId,
        board: ViewId,
        notes: DocumentId,
        block_owner: ViewsOwner,
    }

    fn a_locked_database() -> Locked {
        let mut workspace = Workspace::new();
        let database = workspace.create_database("Tasks");
        let row = workspace.add_database_row(database, "Write").unwrap();
        let text = workspace
            .add_property(database, "Note", PropertyType::Text)
            .unwrap();
        let status = workspace
            .add_property(database, "Kind", PropertyType::Select { options: vec![] })
            .unwrap();
        workspace
            .add_option(database, status, "Chore", OptionColor::Default)
            .unwrap();
        let board = workspace
            .edit_views(ViewsOwner::Database(database), |views| {
                Ok(views.add_view(
                    "Board",
                    ViewLayout::Board {
                        group_by: Some(status),
                    },
                ))
            })
            .unwrap();
        let notes = workspace.create_page("Notes");
        let (_, block) = workspace
            .create_database_view(
                notes,
                1,
                ViewSource::Existing {
                    database,
                    start: ViewStart::NewView,
                },
            )
            .unwrap();
        workspace.set_database_locked(database, true).unwrap();
        Locked {
            workspace,
            database,
            row,
            text,
            board,
            notes,
            block_owner: ViewsOwner::Block {
                page: notes,
                block,
                database,
            },
        }
    }

    fn caret(page: DocumentId) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(1, 0),
        }
    }

    #[test]
    fn a_new_database_is_unlocked() {
        let mut workspace = Workspace::new();
        let database = workspace.create_database("Books");
        assert!(!workspace.open_database(database).unwrap().is_locked());
    }

    #[test]
    fn locking_a_database_is_one_undo_step() {
        let mut workspace = Workspace::new();
        let database = workspace.create_database("Books");
        workspace.start_undo_step(caret(database), EditKind::Other);
        workspace.set_database_locked(database, true).unwrap();
        assert!(workspace.database(database).unwrap().is_locked());
        workspace.undo(caret(database));
        assert!(!workspace.database(database).unwrap().is_locked());
        workspace.redo(caret(database));
        assert!(workspace.database(database).unwrap().is_locked());
    }

    #[test]
    fn locking_twice_changes_nothing() {
        let mut workspace = Workspace::new();
        let database = workspace.create_database("Books");
        workspace.set_database_locked(database, true).unwrap();
        let revision_before = workspace.revision;
        workspace.set_database_locked(database, true).unwrap();
        assert_eq!(workspace.revision, revision_before);
    }

    #[test]
    fn locking_something_that_is_not_a_database_is_refused() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        assert_eq!(
            workspace.set_database_locked(page, true),
            Err(DatabaseError::NotADatabase(page))
        );
    }

    #[test]
    fn a_locked_database_refuses_changes_to_its_properties() {
        let Locked {
            mut workspace,
            database,
            text,
            ..
        } = a_locked_database();
        let refused = DatabaseError::DatabaseLocked(database);
        assert_eq!(
            workspace.add_property(database, "New", PropertyType::Text),
            Err(refused)
        );
        assert_eq!(
            workspace
                .add_option(database, PropertyId::new(), "New", OptionColor::Default)
                .map(|_| ()),
            Err(refused)
        );
        assert_eq!(
            workspace.edit_database(database, |database, rows| {
                database
                    .source_mut()
                    .rename_property(text, "Renamed", rows.iter_mut())
            }),
            Err(refused)
        );
        let name = &workspace
            .database(database)
            .unwrap()
            .source()
            .property(text)
            .unwrap()
            .name;
        assert_eq!(name, "Note");
    }

    #[test]
    fn a_locked_database_refuses_changes_to_its_own_views() {
        let Locked {
            mut workspace,
            database,
            ..
        } = a_locked_database();
        let owner = ViewsOwner::Database(database);
        let views_before = workspace.views(owner).unwrap().to_vec();
        assert_eq!(
            workspace.edit_views(owner, |views| {
                views.add_view("Extra", ViewLayout::Table);
                Ok(())
            }),
            Err(DatabaseError::DatabaseLocked(database))
        );
        assert_eq!(workspace.views(owner).unwrap(), views_before);
    }

    #[test]
    fn a_locked_database_refuses_changes_to_the_views_of_its_blocks() {
        let Locked {
            mut workspace,
            database,
            block_owner,
            ..
        } = a_locked_database();
        assert_eq!(
            workspace.edit_views(block_owner, |_| Ok(())),
            Err(DatabaseError::DatabaseLocked(database))
        );
        assert_eq!(
            workspace
                .push_view_to_data_source(block_owner, workspace.views(block_owner).unwrap()[0].id,)
                .map(|_| ()),
            Err(DatabaseError::DatabaseLocked(database))
        );
    }

    #[test]
    fn a_locked_database_refuses_to_move_a_card() {
        let Locked {
            mut workspace,
            database,
            row,
            board,
            ..
        } = a_locked_database();
        assert_eq!(
            workspace.move_card(
                ViewsOwner::Database(database),
                board,
                row,
                Some(SelectOptionId::new()),
                None,
            ),
            Err(DatabaseError::DatabaseLocked(database))
        );
    }

    #[test]
    fn a_locked_database_still_accepts_rows_and_values() {
        let Locked {
            mut workspace,
            database,
            row,
            text,
            ..
        } = a_locked_database();
        let added = workspace.add_database_row(database, "Read").unwrap();
        workspace
            .set_property_value(row, text, PropertyValue::Text("done".into()))
            .unwrap();
        assert!(workspace.move_to_trash(added).is_some());
    }

    #[test]
    fn a_locked_database_can_still_be_shown_by_a_new_block() {
        let Locked {
            mut workspace,
            database,
            notes,
            ..
        } = a_locked_database();
        assert!(
            workspace
                .create_database_view(
                    notes,
                    1,
                    ViewSource::Existing {
                        database,
                        start: ViewStart::NewView,
                    },
                )
                .is_ok()
        );
    }

    #[test]
    fn unlocking_gives_the_changes_back() {
        let Locked {
            mut workspace,
            database,
            ..
        } = a_locked_database();
        workspace.set_database_locked(database, false).unwrap();
        assert!(
            workspace
                .add_property(database, "New", PropertyType::Text)
                .is_ok()
        );
    }
}
