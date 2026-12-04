//! The workspace's name, shown at the bottom of the app's sidebar.
//!
//! Like the settings, it lives in the workspace's encrypted database (a
//! `meta` row, see `storage::sqlite`), is saved like an edit, and is not a
//! step of undo. A workspace never named has an empty name: the app shows
//! its own default then.

use super::Workspace;

impl Workspace {
    /// The workspace's name, empty until the user names it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Names the workspace `new_name`, without the spaces around it. It is
    /// saved with the next [`Workspace::save_changes`], and is not a step
    /// of undo. The same name again, or an empty one, changes nothing: a
    /// workspace keeps a name once it has one.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// workspace.rename_workspace("  Home ");
    /// assert_eq!(workspace.name(), "Home");
    /// ```
    pub fn rename_workspace(&mut self, new_name: &str) {
        if self.is_read_only() {
            return;
        }
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name == self.name {
            return;
        }
        self.name = new_name.to_string();
        self.name_changed = true;
        // The app's autosave watches the revision.
        self.revision += 1;
    }
}

#[cfg(test)]
mod tests {
    use crate::caret::Caret;
    use crate::storage::SqlitePageStore;
    use crate::workspace::{MemoryPageStore, PageCaret, Workspace};

    #[test]
    fn a_new_workspace_has_no_name() {
        assert_eq!(Workspace::new().name(), "");
    }

    #[test]
    fn renaming_is_saved_but_never_undone() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        workspace.save_changes().unwrap();
        let revision = workspace.revision();

        workspace.rename_workspace("Home");
        assert_eq!(workspace.name(), "Home");
        assert!(workspace.has_unsaved_changes());
        assert!(workspace.revision() > revision, "the autosave notices it");

        let caret = PageCaret {
            page,
            caret: Caret::new(0, 0),
        };
        workspace.undo(caret);
        assert_eq!(workspace.name(), "Home", "not an undo step");
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());
    }

    #[test]
    fn an_empty_or_unchanged_name_changes_nothing() {
        let mut workspace = Workspace::new();
        workspace.rename_workspace("Home");
        workspace.save_changes().unwrap();
        let revision = workspace.revision();
        workspace.rename_workspace("   ");
        workspace.rename_workspace(" Home");
        assert_eq!(workspace.name(), "Home");
        assert!(!workspace.has_unsaved_changes());
        assert_eq!(workspace.revision(), revision);
    }

    #[test]
    fn the_name_is_back_when_the_workspace_opens_again() {
        let mut workspace = Workspace::open(MemoryPageStore::default()).unwrap();
        workspace.rename_workspace("Home");
        workspace.save_changes().unwrap();
        let reopened = Workspace::open_boxed(workspace.store).unwrap();
        assert_eq!(reopened.name(), "Home");
    }

    #[test]
    fn the_database_keeps_the_latest_name() {
        let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        assert_eq!(workspace.name(), "", "never named: no row");
        workspace.rename_workspace("Home");
        workspace.save_changes().unwrap();
        workspace.rename_workspace("Atelier 🏡");
        workspace.save_changes().unwrap();
        let reopened = Workspace::open_boxed(workspace.store).unwrap();
        assert_eq!(reopened.name(), "Atelier 🏡");
    }
}
