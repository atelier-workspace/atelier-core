//! Copies of database rows, for "Duplicate" and "Paste" on rows: each row
//! is copied with its values, its content and its sub-pages, and the copies
//! go together right after a row of the same database.
//!
//! A row can't be copied with [`Workspace::copy_page`]: a copy there goes
//! into the page tree, while a row's copy must also join its database's
//! rows, in their manual order.

use super::Workspace;
use super::moving::{PagePlace, RowsOfCopiedDatabases};
use crate::database::DatabaseError;
use crate::ids::DocumentId;

impl Workspace {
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
                    .copy_branch_unchecked(row, Some(database_id), place, inner_rows)
                    .ok_or(DatabaseError::NotARow(row))?;
                place = PagePlace::After(copy);
                copies.push(copy);
            }
            workspace.edit_database(database_id, |database, _| {
                let source = database.source_mut();
                for &copy in &copies {
                    source.add_row(copy);
                }
                let after_index = source
                    .rows()
                    .iter()
                    .position(|&row| row == after)
                    .map_or(source.rows().len(), |index| index + 1);
                source.move_rows(&copies, after_index)
            })?;
            Ok(copies)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::database::{PropertyType, PropertyValue};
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
}
