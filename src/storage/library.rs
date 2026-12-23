//! The workspaces kept on a device, each in a folder of its own: what a
//! folder holds, listing them, finding the one a recovery phrase opens, and
//! taking one off the device.
//!
//! Nothing here opens a workspace, and nothing new is written next to it:
//! a name is read from the encrypted database with the key the device
//! keeps, so no list of names lies in clear on the disk.
//!
//! Making or joining a workspace is [`NewWorkspace`](super::NewWorkspace),
//! through [`open_workspace_folder`](super::open_workspace_folder).

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use super::folder::{
    DATABASE_FILE_NAME, LOCK_FILE_NAME, has_database, lock_folder, read_keys_file,
};
use super::sqlite::io_error;
use super::{KEYS_FILE_NAME, SqlitePageStore};
use crate::crypto::{KeyVault, KeysFile, RecoveryPhrase};
use crate::ids::WorkspaceId;
use crate::workspace::{PageStore, StoreError};

/// A workspace folder of this device, seen from outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSummary {
    /// Its folder.
    pub folder: PathBuf,
    /// The workspace it holds: two folders with the same id are two copies
    /// of one workspace.
    pub workspace_id: WorkspaceId,
    /// What its database says, `None` if it can't be looked into: it is
    /// open, its key isn't on this device, or it can't be read.
    pub contents: Option<WorkspaceContents>,
}

/// What is read in a workspace's database without opening it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceContents {
    /// The name the user gave it, empty if none.
    pub name: String,
    /// Whether this copy was ever connected to another device. If not, it
    /// may be the only copy there is.
    pub has_synced: bool,
}

/// What `folder` holds, `None` if it holds no workspace.
///
/// # Errors
///
/// [`StoreError::Key`] if its keys file is damaged, and
/// [`StoreError::Database`] if the folder can't be read.
pub fn workspace_summary(
    folder: &Path,
    vault: &dyn KeyVault,
) -> Result<Option<WorkspaceSummary>, StoreError> {
    let Some(keys_file) = read_keys_file(&folder.join(KEYS_FILE_NAME))? else {
        return Ok(None);
    };
    Ok(Some(WorkspaceSummary {
        folder: folder.to_path_buf(),
        workspace_id: keys_file.workspace_id(),
        contents: look_inside(folder, &keys_file, vault),
    }))
}

/// The workspaces in the folders directly under `root`, sorted by folder
/// name. A folder that holds none, or whose keys file can't be read, is left
/// out. A `root` that doesn't exist holds none.
///
/// # Errors
///
/// [`StoreError::Database`] if `root` can't be listed.
pub fn workspaces_in(
    root: &Path,
    vault: &dyn KeyVault,
) -> Result<Vec<WorkspaceSummary>, StoreError> {
    let folders = folders_under(root)?;
    Ok(folders
        .iter()
        .filter_map(|folder| workspace_summary(folder, vault).ok().flatten())
        .collect())
}

/// The folders directly under `root`, sorted by name; none if `root` doesn't
/// exist.
pub(super) fn folders_under(root: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(root, &error)),
    };
    let mut folders: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    Ok(folders)
}

/// The first of `folders` holding the workspace that `phrase` opens: asked
/// before joining, so a device never keeps two copies of a workspace.
///
/// # Errors
///
/// [`StoreError::Key`] if the phrase gives no key.
pub fn folder_with_phrase<'folders>(
    folders: impl IntoIterator<Item = &'folders Path>,
    phrase: &RecoveryPhrase,
) -> Result<Option<&'folders Path>, StoreError> {
    let key = phrase.workspace_key().map_err(StoreError::Key)?;
    for folder in folders {
        // A damaged keys file says nothing about the phrase.
        let Ok(Some(keys_file)) = read_keys_file(&folder.join(KEYS_FILE_NAME)) else {
            continue;
        };
        if keys_file.matches(&key).map_err(StoreError::Key)? {
            return Ok(Some(folder));
        }
    }
    Ok(None)
}

/// Takes the workspace in `folder` off this device: deletes the folder, then
/// forgets its keys in `vault`. The other devices keep their copies. It
/// can't be undone here: only another device, with the recovery phrase,
/// brings the workspace back.
///
/// The keys go even if another folder holds the same workspace: see
/// [`folder_with_phrase`].
///
/// # Errors
///
/// [`StoreError::AlreadyOpen`] if the workspace is open,
/// [`StoreError::Database`] if the folder holds no workspace (nothing is
/// deleted) or can't be deleted, and [`StoreError::Key`] if the keys can't
/// be forgotten (the folder is gone by then).
pub fn remove_workspace_folder(folder: &Path, vault: &mut dyn KeyVault) -> Result<(), StoreError> {
    let Some(keys_file) = read_keys_file(&folder.join(KEYS_FILE_NAME))? else {
        return Err(StoreError::Database(format!(
            "{} holds no workspace",
            folder.display()
        )));
    };
    let lock = lock_folder(folder)?;
    // Some systems refuse to delete a file that is still open.
    drop(lock);
    std::fs::remove_dir_all(folder).map_err(|error| io_error(folder, &error))?;
    vault
        .forget(keys_file.workspace_id())
        .map_err(StoreError::Key)
}

/// The folder's lock if nothing holds it, without waiting: listing must not
/// stall on the workspace that is open.
fn lock_if_free(folder: &Path) -> Option<File> {
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(LOCK_FILE_NAME))
        .ok()?;
    lock_file.try_lock().ok()?;
    Some(lock_file)
}

/// The name and the sync of the workspace in `folder`, if its database can
/// be read now.
fn look_inside(
    folder: &Path,
    keys_file: &KeysFile,
    vault: &dyn KeyVault,
) -> Option<WorkspaceContents> {
    let key = vault.load(keys_file.workspace_id()).ok()??;
    let database_path = folder.join(DATABASE_FILE_NAME);
    let _lock = lock_if_free(folder)?;
    if !has_database(&database_path).ok()? {
        return None;
    }
    let store = SqlitePageStore::open_read_only(&database_path, &key).ok()?;
    Some(WorkspaceContents {
        name: store.load_workspace_name().ok()?.unwrap_or_default(),
        has_synced: !store.load_sync_last_seen().ok()?.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::MemoryKeyVault;
    use crate::storage::{OpenedFolder, open_workspace_folder};
    use crate::workspace::{SyncDeviceId, Workspace};

    /// A new workspace in `folder`, open, with its phrase.
    fn make(folder: &Path, vault: &mut MemoryKeyVault) -> (Workspace, RecoveryPhrase) {
        let OpenedFolder::New(mut new) = open_workspace_folder(folder, vault).unwrap() else {
            panic!("a new folder creates a workspace");
        };
        let workspace = new.create(vault).unwrap();
        let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
        (workspace, phrase)
    }

    fn name_of(summary: &WorkspaceSummary) -> Option<&str> {
        summary
            .contents
            .as_ref()
            .map(|contents| contents.name.as_str())
    }

    #[test]
    fn the_workspaces_of_a_folder_are_listed_with_their_names() {
        let root = tempfile::tempdir().unwrap();
        let mut vault = MemoryKeyVault::default();
        for (folder, name) in [("b", "Work"), ("a", "Home")] {
            let (mut workspace, _) = make(&root.path().join(folder), &mut vault);
            workspace.rename_workspace(name);
            workspace.save_changes().unwrap();
        }
        std::fs::create_dir(root.path().join("not a workspace")).unwrap();

        let listed = workspaces_in(root.path(), &vault).unwrap();

        let names: Vec<_> = listed.iter().map(name_of).collect();
        assert_eq!(names, [Some("Home"), Some("Work")]);
        assert_ne!(listed[0].workspace_id, listed[1].workspace_id);
    }

    #[test]
    fn a_folder_that_does_not_exist_lists_nothing() {
        let root = tempfile::tempdir().unwrap();
        let vault = MemoryKeyVault::default();

        let listed = workspaces_in(&root.path().join("nowhere"), &vault).unwrap();

        assert!(listed.is_empty());
    }

    #[test]
    fn an_open_or_locked_workspace_is_listed_without_its_contents() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("home");
        let mut vault = MemoryKeyVault::default();
        let (workspace, _) = make(&folder, &mut vault);

        let open = workspace_summary(&folder, &vault).unwrap().unwrap();
        assert_eq!(open.contents, None);

        drop(workspace);
        let without_key = MemoryKeyVault::default();
        let locked = workspace_summary(&folder, &without_key).unwrap().unwrap();
        assert_eq!(locked.contents, None);
        assert_eq!(locked.workspace_id, open.workspace_id);
    }

    #[test]
    fn a_workspace_says_whether_it_ever_synced() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("home");
        let mut vault = MemoryKeyVault::default();
        let has_synced = |vault: &MemoryKeyVault| {
            let summary = workspace_summary(&folder, vault).unwrap().unwrap();
            summary.contents.unwrap().has_synced
        };
        let (workspace, _) = make(&folder, &mut vault);
        drop(workspace);
        assert!(!has_synced(&vault));

        let OpenedFolder::Unlocked(mut workspace) =
            open_workspace_folder(&folder, &mut vault).unwrap()
        else {
            panic!("its key is kept");
        };
        workspace
            .sync_device_seen(SyncDeviceId([7; 32]), 1_700_000_000)
            .unwrap();
        drop(workspace);
        assert!(has_synced(&vault));
    }

    #[test]
    fn the_phrase_finds_the_workspace_already_on_this_device() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("home");
        let mut vault = MemoryKeyVault::default();
        let (_workspace, phrase) = make(&folder, &mut vault);
        let folders = [folder.as_path()];

        let found = folder_with_phrase(folders, &phrase).unwrap();
        assert_eq!(found, Some(folder.as_path()));

        let other = RecoveryPhrase::generate().unwrap();
        assert_eq!(folder_with_phrase(folders, &other).unwrap(), None);
    }

    #[test]
    fn a_removed_workspace_leaves_no_folder_and_no_key() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("home");
        let mut vault = MemoryKeyVault::default();
        let (workspace, _) = make(&folder, &mut vault);
        drop(workspace);
        let id = workspace_summary(&folder, &vault)
            .unwrap()
            .unwrap()
            .workspace_id;
        vault.device_peer_id(id).unwrap();
        vault.device_sync_secret(id).unwrap();

        remove_workspace_folder(&folder, &mut vault).unwrap();

        assert!(!folder.exists());
        assert!(vault.load(id).unwrap().is_none());
        assert!(vault.load_peer_id(id).unwrap().is_none());
        assert!(vault.load_sync_secret(id).unwrap().is_none());
    }

    #[test]
    fn an_open_workspace_is_not_removed() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("home");
        let mut vault = MemoryKeyVault::default();
        let (_workspace, _) = make(&folder, &mut vault);

        let refused = remove_workspace_folder(&folder, &mut vault);

        assert!(matches!(refused, Err(StoreError::AlreadyOpen(_))));
        assert!(folder.join(DATABASE_FILE_NAME).exists());
    }

    #[test]
    fn a_folder_without_a_workspace_is_not_deleted() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("holiday.jpg"), b"not ours").unwrap();
        let mut vault = MemoryKeyVault::default();

        let refused = remove_workspace_folder(root.path(), &mut vault);

        assert!(matches!(refused, Err(StoreError::Database(_))));
        assert!(root.path().join("holiday.jpg").exists());
    }
}
