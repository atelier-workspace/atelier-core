//! Layout 20 to 21: the Loro copy of the workspace's own document, for
//! sync (ADR 0082): the tree of its documents, what the sidebar shows of
//! each, its name, settings and favourites. Written from the saved index,
//! in the tables layout 19 added.
//!
//! It keeps older readers: it only adds rows, and an older Atelier still
//! reads the index from `pages` and `meta`.
//!
//! It reads the index with this build's readers, so the index must be in
//! the current layout when it runs: every step before leaves it so. **A
//! future step that changes the `pages` table or the `meta` rows it reads
//! must make this one read layout 21's with a frozen copy.**

use rusqlite::Transaction;

use crate::storage::crdt_copies::{self, CopyWriter};
use crate::workspace::{StoreChanges, StoreError};

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    // With no copy yet, writing one save's changes, even none, writes the
    // whole workspace from what is saved.
    crdt_copies::write_workspace(
        transaction,
        &mut CopyWriter::for_upgrade(),
        &StoreChanges::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SqlitePageStore;
    use crate::workspace::Workspace;

    #[test]
    fn the_workspace_gets_a_loro_copy_equal_to_its_index() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        let garden = workspace.create_page("Garden");
        workspace.create_sub_page(garden, 1, "Tomatoes").unwrap();
        workspace.add_to_favourites(garden);
        workspace.rename_workspace("Home");
        workspace.save_changes_at(1_800_000_000).unwrap();
        drop(workspace);
        let mut connection = rusqlite::Connection::open(&path).unwrap();
        // As layout 20 left it: no copy of the workspace.
        connection
            .execute(
                "DELETE FROM crdt_snapshots WHERE document = ?1",
                [crdt_copies::WORKSPACE_COPY.0.as_bytes()],
            )
            .unwrap();
        connection
            .execute(
                "DELETE FROM crdt_updates WHERE document = ?1",
                [crdt_copies::WORKSPACE_COPY.0.as_bytes()],
            )
            .unwrap();

        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        let copy = crdt_copies::load_workspace(&transaction)
            .unwrap()
            .expect("the workspace has a copy");
        let saved = crdt_copies::saved_workspace(&transaction).unwrap();
        assert_eq!(crdt_copies::compare_workspace_copy(&saved, &copy), None);
        assert_eq!(copy.documents.len(), 2);
        assert_eq!(copy.favourites, vec![garden]);
    }
}
