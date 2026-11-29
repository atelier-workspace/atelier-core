//! A workspace on disk: a folder, encrypted, opened by one app at a time
//! (ADR 0007).
//!
//! ```text
//! <workspace folder>/
//! ├── workspace.db      the pages, encrypted with the workspace key
//! ├── workspace.db-wal  recent changes, while the app is open
//! ├── keys              the workspace's id, and how to recognize its key
//! └── workspace.lock    locked while an app has the workspace open
//! ```
//!
//! The keys file and the database go together: both carry the workspace's
//! id. [`open_workspace_folder`] looks at what the folder holds and never
//! decides alone when something is missing:
//!
//! | The folder holds | Outcome |
//! |---|---|
//! | nothing (new) | [`OpenedFolder::Created`]: a phrase and a key are created; the phrase must be shown |
//! | a plain database (saved before encryption) | [`OpenedFolder::Created`] too: it is encrypted in place |
//! | keys + database, key on this computer | [`OpenedFolder::Unlocked`] |
//! | keys + database, key not here | [`OpenedFolder::Locked`]: ask for the phrase |
//! | a database without keys file | [`OpenedFolder::Locked`]: the phrase reopens it and writes the keys file again |
//! | keys without database | [`OpenedFolder::DatabaseMissing`]: put it back, or start over (same phrase) |
//! | another workspace's database | [`StoreError::WrongDatabase`] |
//!
//! The workspace key is computed from the recovery phrase, so the phrase
//! alone always reopens the database.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use super::SqlitePageStore;
use super::backup::{BackupError, check_backup_of, install_file};
use super::sqlite::{encrypt_plain_database, io_error, is_plain_database, sync_folder_of};
use crate::crypto::{KeyError, KeyVault, KeysFile, RecoveryPhrase, WorkspaceKey};
use crate::ids::WorkspaceId;
use crate::workspace::{StoreError, Workspace};

/// The database file inside a workspace folder.
pub const DATABASE_FILE_NAME: &str = "workspace.db";

/// The keys file inside a workspace folder.
pub const KEYS_FILE_NAME: &str = "keys";

/// The lock file inside a workspace folder: locked while an app has the
/// workspace open, so a second app can't open it too.
pub const LOCK_FILE_NAME: &str = "workspace.lock";

/// What [`open_workspace_folder`] found.
#[derive(Debug)]
pub enum OpenedFolder {
    /// Opened with the key kept on this computer.
    Unlocked(Workspace),
    /// A new workspace (or one saved before encryption, now encrypted). The
    /// phrase must be shown to the user now: it is not kept anywhere.
    Created {
        /// The workspace, empty if the folder was new.
        workspace: Workspace,
        /// The recovery phrase, to show once.
        phrase: RecoveryPhrase,
    },
    /// The recovery phrase is needed (see [`LockedFolder::reason`]).
    Locked(LockedFolder),
    /// The keys file is here but the database (the pages) is not.
    DatabaseMissing(MissingDatabase),
}

/// Why a folder needs its recovery phrase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockReason {
    /// This computer doesn't keep the key (a copy, another computer, a
    /// reset keychain).
    KeyNotOnThisComputer,
    /// The keychain failed or refused.
    KeychainFailed(KeyError),
    /// The keys file is missing: the phrase reopens the database and the
    /// keys file is written again.
    KeysFileMissing,
}

/// A workspace folder waiting for its recovery phrase. It stays locked (no
/// other app can open it) until [`unlock`](Self::unlock) succeeds or it is
/// dropped.
#[derive(Debug)]
pub struct LockedFolder {
    folder: PathBuf,
    keys_file: Option<KeysFile>,
    lock: Option<File>,
    reason: LockReason,
}

impl LockedFolder {
    /// Why the phrase is needed.
    pub fn reason(&self) -> &LockReason {
        &self.reason
    }

    /// The workspace folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Opens the workspace with its recovery phrase, writes its keys file
    /// again if it was missing, and keeps the key in `vault` so the next
    /// launches don't ask again.
    ///
    /// A wrong phrase gives [`StoreError::Key`]`(`[`KeyError::WrongPhrase`]`)`
    /// and leaves the folder locked: the user can try again.
    pub fn unlock(
        &mut self,
        phrase: &RecoveryPhrase,
        vault: &mut dyn KeyVault,
    ) -> Result<Workspace, StoreError> {
        let key = phrase.workspace_key().map_err(StoreError::Key)?;
        if let Some(keys_file) = &self.keys_file
            && !keys_file.matches(&key).map_err(StoreError::Key)?
        {
            return Err(StoreError::Key(KeyError::WrongPhrase));
        }
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let mut store = match open_store(&database_path, &key) {
            Ok(store) => store,
            // Without a keys file, the database is the only judge.
            Err(StoreError::CannotDecrypt) if self.keys_file.is_none() => {
                return Err(StoreError::Key(KeyError::WrongPhrase));
            }
            Err(StoreError::CannotDecrypt) => return Err(StoreError::WrongDatabase),
            Err(error) => return Err(error),
        };
        let workspace_id = match &self.keys_file {
            Some(keys_file) => keys_file.workspace_id(),
            None => {
                let workspace_id = store.workspace_id()?.unwrap_or_default();
                let keys_file = KeysFile::new(workspace_id, &key).map_err(StoreError::Key)?;
                write_atomically(&self.folder.join(KEYS_FILE_NAME), &keys_file.encode())?;
                self.keys_file = Some(keys_file);
                workspace_id
            }
        };
        check_workspace_id(&mut store, workspace_id)?;
        // If the keychain refuses, the workspace still opens: the phrase
        // will be asked again next time.
        let _ = vault.store(workspace_id, &key);
        finish_opening(store, &mut self.lock)
    }
}

/// A workspace folder whose keys file is here but whose database is not
/// (moved, deleted, a backup restored half-way).
#[derive(Debug)]
pub struct MissingDatabase {
    folder: PathBuf,
    keys_file: KeysFile,
    lock: Option<File>,
    /// The key, if this computer keeps it.
    key: Option<WorkspaceKey>,
}

impl MissingDatabase {
    /// The workspace folder, to show in the Finder (so the user can put the
    /// database back).
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Whether this computer keeps the key: starting over then needs no
    /// phrase.
    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// Starts over with an empty workspace, **keeping the same recovery
    /// phrase** (and key). Needs the phrase if this computer doesn't keep
    /// the key.
    pub fn start_over(
        &mut self,
        phrase: Option<&RecoveryPhrase>,
        vault: &mut dyn KeyVault,
    ) -> Result<Workspace, StoreError> {
        let key = self.key_with(phrase)?;
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let mut store = SqlitePageStore::open_encrypted(&database_path, &key)?;
        store.set_workspace_id(self.keys_file.workspace_id())?;
        let _ = vault.store(self.keys_file.workspace_id(), &key);
        finish_opening(store, &mut self.lock)
    }

    /// Puts a backup of this workspace in place of the missing database,
    /// then opens the workspace (ADR 0032). Needs the phrase if this
    /// computer doesn't keep the key.
    ///
    /// Fails with [`BackupError::OtherWorkspace`] for another workspace's
    /// backup, and [`BackupError::NotABackup`] for a file the key doesn't
    /// open; the folder is then left as it was.
    pub fn restore_backup(
        &mut self,
        backup: &Path,
        phrase: Option<&RecoveryPhrase>,
        vault: &mut dyn KeyVault,
    ) -> Result<Workspace, BackupError> {
        let key = self.key_with(phrase)?;
        let workspace_id = self.keys_file.workspace_id();
        check_backup_of(backup, Some(&key), workspace_id)?;
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        install_file(backup, &database_path)?;
        let mut store = SqlitePageStore::open_encrypted(&database_path, &key)?;
        check_workspace_id(&mut store, workspace_id)?;
        let _ = vault.store(workspace_id, &key);
        Ok(finish_opening(store, &mut self.lock)?)
    }

    /// The workspace's key: the one this computer keeps, or the one
    /// `phrase` gives if it is this workspace's.
    fn key_with(&self, phrase: Option<&RecoveryPhrase>) -> Result<WorkspaceKey, StoreError> {
        match (&self.key, phrase) {
            (Some(key), _) => Ok(key.clone()),
            (None, Some(phrase)) => {
                let key = phrase.workspace_key().map_err(StoreError::Key)?;
                if !self.keys_file.matches(&key).map_err(StoreError::Key)? {
                    return Err(StoreError::Key(KeyError::WrongPhrase));
                }
                Ok(key)
            }
            (None, None) => Err(StoreError::Key(KeyError::WrongPhrase)),
        }
    }
}

/// Opens (or creates) the encrypted workspace in `folder`, locking it for
/// this app. See the module documentation for every outcome.
///
/// Fails with [`StoreError::AlreadyOpen`] if another app has it open, with
/// [`StoreError::WrongDatabase`] if its database belongs to another
/// workspace, and like [`Workspace::open`] if it is damaged.
pub fn open_workspace_folder(
    folder: &Path,
    vault: &mut dyn KeyVault,
) -> Result<OpenedFolder, StoreError> {
    std::fs::create_dir_all(folder).map_err(|error| io_error(folder, &error))?;
    let mut lock = Some(lock_folder(folder)?);
    let database_path = folder.join(DATABASE_FILE_NAME);
    let keys_path = folder.join(KEYS_FILE_NAME);
    let keys_file = read_keys_file(&keys_path)?;
    let has_database = has_database(&database_path)?;

    let Some(keys_file) = keys_file else {
        if has_database && !is_plain_database(&database_path)? {
            return Ok(OpenedFolder::Locked(LockedFolder {
                folder: folder.to_path_buf(),
                keys_file: None,
                lock,
                reason: LockReason::KeysFileMissing,
            }));
        }
        // New, or plain: set up encryption.
        let (workspace, phrase) = create(folder, vault, &mut lock)?;
        return Ok(OpenedFolder::Created { workspace, phrase });
    };

    let kept_key = match vault.load(keys_file.workspace_id()) {
        Ok(Some(key)) if keys_file.matches(&key).map_err(StoreError::Key)? => Ok(Some(key)),
        // A key that isn't this workspace's (an old one): ignored.
        Ok(_) => Ok(None),
        Err(error) => Err(error),
    };

    if !has_database {
        return Ok(OpenedFolder::DatabaseMissing(MissingDatabase {
            folder: folder.to_path_buf(),
            keys_file,
            lock,
            key: kept_key.ok().flatten(),
        }));
    }

    match kept_key {
        Ok(Some(key)) => {
            let mut store = match open_store(&database_path, &key) {
                Err(StoreError::CannotDecrypt) => return Err(StoreError::WrongDatabase),
                result => result?,
            };
            check_workspace_id(&mut store, keys_file.workspace_id())?;
            finish_opening(store, &mut lock).map(OpenedFolder::Unlocked)
        }
        Ok(None) => Ok(OpenedFolder::Locked(LockedFolder {
            folder: folder.to_path_buf(),
            keys_file: Some(keys_file),
            lock,
            reason: LockReason::KeyNotOnThisComputer,
        })),
        Err(error) => Ok(OpenedFolder::Locked(LockedFolder {
            folder: folder.to_path_buf(),
            keys_file: Some(keys_file),
            lock,
            reason: LockReason::KeychainFailed(error),
        })),
    }
}

/// A new workspace, or one saved before encryption: creates the phrase and
/// its key, keeps the key in the vault, writes the keys file, then creates
/// or encrypts the database.
///
/// The order matters if the app stops half-way: once the keys file exists,
/// the next launch finds the key and finishes encrypting a database that is
/// still plain.
fn create(
    folder: &Path,
    vault: &mut dyn KeyVault,
    lock: &mut Option<File>,
) -> Result<(Workspace, RecoveryPhrase), StoreError> {
    let workspace_id = WorkspaceId::new();
    let phrase = RecoveryPhrase::generate().map_err(StoreError::Key)?;
    let key = phrase.workspace_key().map_err(StoreError::Key)?;
    let keys_file = KeysFile::new(workspace_id, &key).map_err(StoreError::Key)?;
    vault.store(workspace_id, &key).map_err(StoreError::Key)?;
    write_atomically(&folder.join(KEYS_FILE_NAME), &keys_file.encode())?;
    let mut store = open_store(&folder.join(DATABASE_FILE_NAME), &key)?;
    store.set_workspace_id(workspace_id)?;
    let workspace = finish_opening(store, lock)?;
    Ok((workspace, phrase))
}

/// Opens the database with `key`, encrypting it first if it is still plain
/// (or creating it if there is none).
fn open_store(database_path: &Path, key: &WorkspaceKey) -> Result<SqlitePageStore, StoreError> {
    if has_database(database_path)? && is_plain_database(database_path)? {
        encrypt_plain_database(database_path, key)?;
    }
    SqlitePageStore::open_encrypted(database_path, key)
}

/// Makes sure the database belongs to `workspace_id`, writing the id if
/// the database has none yet (saved before ids were kept).
fn check_workspace_id(
    store: &mut SqlitePageStore,
    workspace_id: WorkspaceId,
) -> Result<(), StoreError> {
    match store.workspace_id()? {
        Some(stored_id) if stored_id == workspace_id => Ok(()),
        Some(_) => Err(StoreError::WrongDatabase),
        None => store.set_workspace_id(workspace_id),
    }
}

/// Hands the folder's lock to the store, then reads the workspace. The lock
/// is only taken on success, so a failure leaves the folder locked for
/// another try.
fn finish_opening(
    mut store: SqlitePageStore,
    lock: &mut Option<File>,
) -> Result<Workspace, StoreError> {
    let Some(workspace_lock) = lock.take() else {
        return Err(StoreError::Database(
            "this workspace folder was already opened".to_string(),
        ));
    };
    store.hold_folder_lock(workspace_lock);
    Workspace::open(store)
}

/// Locks `workspace.lock`, so no other app opens the workspace.
pub(crate) fn lock_folder(folder: &Path) -> Result<File, StoreError> {
    let lock_path = folder.join(LOCK_FILE_NAME);
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|error| io_error(&lock_path, &error))?;
    match lock_file.try_lock() {
        Ok(()) => Ok(lock_file),
        Err(TryLockError::WouldBlock) => Err(StoreError::AlreadyOpen(folder.display().to_string())),
        Err(TryLockError::Error(error)) => Err(io_error(&lock_path, &error)),
    }
}

/// The keys file, `None` if the folder has none.
fn read_keys_file(keys_path: &Path) -> Result<Option<KeysFile>, StoreError> {
    match std::fs::read(keys_path) {
        Ok(bytes) => KeysFile::decode(&bytes).map(Some).map_err(StoreError::Key),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(keys_path, &error)),
    }
}

/// Whether the folder holds a database with something in it. An empty file
/// (created, never written) is removed and counts as none.
fn has_database(database_path: &Path) -> Result<bool, StoreError> {
    match std::fs::metadata(database_path) {
        Ok(metadata) if metadata.len() > 0 => Ok(true),
        Ok(_) => {
            std::fs::remove_file(database_path).map_err(|error| io_error(database_path, &error))?;
            Ok(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(database_path, &error)),
    }
}

/// Writes `bytes` to `path` so that the file is never half written, even
/// after a power cut: into a temporary file first, forced to the disk, then
/// renamed over the old one, and the rename forced to the disk too.
/// Without the first sync, the rename could reach the disk before the
/// bytes, leaving an empty file.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    use std::io::Write;
    let mut temporary_name = path.as_os_str().to_owned();
    temporary_name.push(".new");
    let temporary = PathBuf::from(temporary_name);
    let mut file = File::create(&temporary).map_err(|error| io_error(&temporary, &error))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| io_error(&temporary, &error))?;
    drop(file);
    std::fs::rename(&temporary, path).map_err(|error| io_error(path, &error))?;
    sync_folder_of(path)
}
