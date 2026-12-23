//! An atelier on this device (ADR 0106): its keyring, and the workspaces
//! kept here.
//!
//! ```text
//! <data folder>/
//! ├── atelier/              the keyring: a workspace folder without documents
//! └── workspaces/<id>/      one folder per workspace kept on this device
//! ```
//!
//! The recovery phrase gives the keyring's key; the keyring holds the key
//! of each workspace. So this device keeps one key in its vault, the
//! keyring's, and [`AtelierVault`] gives the others from it.
//!
//! Each workspace's keys file also holds its key wrapped with the
//! atelier's: with the phrase, a workspace folder or a backup opens
//! without the keyring.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::folder::{make_database, open_workspace_folder, read_keys_file, write_atomically};
use super::library::{folders_under, workspace_summary};
use super::sqlite::{copy_with_another_key, io_error};
use super::{
    BackupFolder, DATABASE_FILE_NAME, KEYS_FILE_NAME, LockReason, LockedFolder, MissingDatabase,
    NewWorkspace, OpenedFolder, OpenedWorkspace, PendingUpgrade, SCHEMA_VERSION,
};
use crate::crypto::{DeviceSyncSecret, KeyError, KeyVault, KeysFile, RecoveryPhrase, WorkspaceKey};
use crate::ids::{DevicePeerId, WorkspaceId};
use crate::workspace::{
    FormerKey, KeyringChange, KeyringWorkspace, NewKey, StoreError, SyncDeviceId, Workspace,
};

/// The keyring's folder, in the app's data folder.
const KEYRING_FOLDER_NAME: &str = "atelier";

/// Where a workspace taken off this device goes while it is deleted.
const DISCARDED_FOLDER_NAME: &str = "discarded";

/// In a workspace's folder until its first pages arrived, for one that
/// comes from another device.
const DOWNLOADING_FILE_NAME: &str = "downloading";

/// How long a workspace deleted everywhere can be put back.
pub const KEPT_AFTER_DELETION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Where the keyring that takes the place of this one is made (of an
/// atelier being joined, or of this one with a new key), and where the
/// former one goes while they are swapped.
const JOINED_FOLDER_NAME: &str = "atelier.joined";
const LEFT_FOLDER_NAME: &str = "atelier.left";

/// The workspaces' folder, in the app's data folder.
const WORKSPACES_FOLDER_NAME: &str = "workspaces";

/// The backups' folder, in the app's data folder.
const BACKUPS_FOLDER_NAME: &str = "backups";

/// What [`open_atelier`] found.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "made once per launch and taken apart at once; a box would only add noise"
)]
pub enum OpenedAtelier {
    /// Opened with the key kept on this device.
    Ready(Atelier),
    /// No atelier on this device yet: make one, or join one. Workspaces
    /// made before ateliers may be there ([`NewAtelier::has_workspaces`]).
    New(NewAtelier),
    /// The recovery phrase is needed.
    Locked(LockedAtelier),
}

/// Opens the atelier kept in `data_folder`, whose folders are made as they
/// are needed.
///
/// # Errors
///
/// [`StoreError::AlreadyOpen`] if another app has it open,
/// [`StoreError::NewerDatabase`] if a newer Atelier updated its keyring,
/// and like [`open_workspace_folder`] if it is damaged.
pub fn open_atelier(
    data_folder: &Path,
    vault: &mut dyn KeyVault,
) -> Result<OpenedAtelier, StoreError> {
    let locked = |lock| {
        OpenedAtelier::Locked(LockedAtelier {
            data_folder: data_folder.to_path_buf(),
            lock,
        })
    };
    finish_changing_key(data_folder, vault)?;
    finish_joining(data_folder)?;
    // Best effort: it only takes room.
    let _ = std::fs::remove_dir_all(data_folder.join(DISCARDED_FOLDER_NAME));
    let keyring = match open_workspace_folder(&data_folder.join(KEYRING_FOLDER_NAME), vault)? {
        OpenedFolder::New(keyring) => {
            return Ok(OpenedAtelier::New(NewAtelier {
                data_folder: data_folder.to_path_buf(),
                keyring,
            }));
        }
        OpenedFolder::Locked(folder) => return Ok(locked(KeyringLock::Folder(folder))),
        OpenedFolder::DatabaseMissing(missing) if !missing.has_key() => {
            return Ok(locked(KeyringLock::Missing(missing)));
        }
        // Everything the keyring says of the workspaces kept here is found
        // again from their folders; the rest comes from the other devices.
        OpenedFolder::DatabaseMissing(mut missing) => missing.start_over(None, vault)?,
        OpenedFolder::Unlocked(keyring) => keyring,
        OpenedFolder::NeedsUpgrade(pending) => upgrade_keyring(data_folder, pending)?,
        OpenedFolder::Newer(newer) => {
            return Err(StoreError::NewerDatabase {
                found: newer.found_layout(),
                supported: SCHEMA_VERSION,
                written_by: newer.written_by().map(str::to_string),
            });
        }
    };
    Atelier::settled(data_folder, keyring, vault).map(OpenedAtelier::Ready)
}

/// Puts the keyring of the atelier just joined in its place, if the app
/// stopped before it did ([`Atelier::join`]): it is whole once the former
/// one has left.
fn finish_joining(data_folder: &Path) -> Result<(), StoreError> {
    let keyring = data_folder.join(KEYRING_FOLDER_NAME);
    let joined = data_folder.join(JOINED_FOLDER_NAME);
    if !keyring.exists() && joined.exists() {
        std::fs::rename(&joined, &keyring).map_err(|error| io_error(&joined, &error))?;
    }
    for left_over in [joined, data_folder.join(LEFT_FOLDER_NAME)] {
        if left_over.exists() {
            std::fs::remove_dir_all(&left_over).map_err(|error| io_error(&left_over, &error))?;
        }
    }
    Ok(())
}

/// Puts the keyring encrypted with the atelier's new key in its place, if
/// the app stopped before it did: the vault holds that key only once this
/// keyring is whole. Otherwise the change is forgotten, and
/// [`finish_joining`] deletes it.
fn finish_changing_key(data_folder: &Path, vault: &dyn KeyVault) -> Result<(), StoreError> {
    let keyring = data_folder.join(KEYRING_FOLDER_NAME);
    let (Ok(Some(current)), Ok(Some(changed))) = (
        read_keys_file(&keyring.join(KEYS_FILE_NAME)),
        read_keys_file(&data_folder.join(JOINED_FOLDER_NAME).join(KEYS_FILE_NAME)),
    ) else {
        return Ok(());
    };
    if current.workspace_id() != changed.workspace_id() {
        return Ok(());
    }
    let key = vault
        .load(changed.workspace_id())
        .map_err(StoreError::Key)?;
    let is_changed = match key {
        Some(key) => changed.matches(&key).map_err(StoreError::Key)?,
        None => false,
    };
    if is_changed {
        move_keyring_away(data_folder)?;
    }
    Ok(())
}

/// Leaves the keyring's place to the one made to replace it, for
/// [`finish_joining`].
fn move_keyring_away(data_folder: &Path) -> Result<(), StoreError> {
    let keyring = data_folder.join(KEYRING_FOLDER_NAME);
    let left = data_folder.join(LEFT_FOLDER_NAME);
    if left.exists() {
        std::fs::remove_dir_all(&left).map_err(|error| io_error(&left, &error))?;
    }
    std::fs::rename(&keyring, &left).map_err(|error| io_error(&keyring, &error))
}

/// Upgrades a keyring an older release saved. It is small and holds no
/// page, so nothing is asked; a backup is made first all the same.
fn upgrade_keyring(data_folder: &Path, pending: PendingUpgrade) -> Result<Workspace, StoreError> {
    let backups = BackupFolder::new(
        data_folder
            .join(BACKUPS_FOLDER_NAME)
            .join(pending.workspace_id().0.to_string()),
    );
    pending
        .upgrade(&backups, SystemTime::now())
        .map_err(|failed| StoreError::Database(failed.error.to_string()))?
        .open()
}

/// An atelier about to be made: like [`NewWorkspace`], its recovery phrase
/// exists only here, and nothing is written before
/// [`create`](Self::create).
#[derive(Debug)]
pub struct NewAtelier {
    data_folder: PathBuf,
    keyring: NewWorkspace,
}

impl NewAtelier {
    /// The recovery phrase of the atelier to make.
    pub fn phrase(&self) -> &RecoveryPhrase {
        self.keyring.phrase()
    }

    /// Takes, instead of a new atelier, the one another device gave: its id
    /// and its key, from pairing or from its recovery phrase. The
    /// workspaces already on this device are added to it.
    ///
    /// # Errors
    ///
    /// Like [`NewWorkspace::create`].
    pub fn join(
        self,
        id: WorkspaceId,
        key: WorkspaceKey,
        vault: &mut dyn KeyVault,
    ) -> Result<Atelier, StoreError> {
        let keyring = self.keyring.join_with_key(key)?.create(id, vault)?;
        Atelier::settled(&self.data_folder, keyring, vault)
    }

    /// Whether this device already holds workspaces, made before ateliers:
    /// they join the atelier made, with the keys they have.
    pub fn has_workspaces(&self) -> bool {
        workspace_folders(&self.data_folder)
            .iter()
            .any(|folder| matches!(read_keys_file(&folder.join(KEYS_FILE_NAME)), Ok(Some(_))))
    }

    /// Makes the atelier, its key kept in `vault`, with the workspaces
    /// already on this device.
    ///
    /// # Errors
    ///
    /// Like [`NewWorkspace::create`]. It can be called again.
    pub fn create(&mut self, vault: &mut dyn KeyVault) -> Result<Atelier, StoreError> {
        let mut keyring = self.keyring.create(vault)?;
        let phrase = copy_of(self.phrase())?;
        keyring.change_keyring(&[KeyringChange::Phrase(phrase)])?;
        Atelier::settled(&self.data_folder, keyring, vault)
    }
}

/// An atelier whose key isn't on this device.
#[derive(Debug)]
pub struct LockedAtelier {
    data_folder: PathBuf,
    lock: KeyringLock,
}

#[derive(Debug)]
enum KeyringLock {
    Folder(LockedFolder),
    Missing(MissingDatabase),
}

impl LockedAtelier {
    /// Why the phrase is needed.
    pub fn reason(&self) -> LockReason {
        match &self.lock {
            KeyringLock::Folder(folder) => folder.reason().clone(),
            KeyringLock::Missing(_) => LockReason::KeyNotOnThisComputer,
        }
    }

    /// Opens the atelier with its recovery phrase, and keeps its key in
    /// `vault`.
    ///
    /// # Errors
    ///
    /// [`KeyError::WrongPhrase`] in [`StoreError::Key`] for another phrase:
    /// it can be tried again.
    pub fn unlock(
        &mut self,
        phrase: &RecoveryPhrase,
        vault: &mut dyn KeyVault,
    ) -> Result<Atelier, StoreError> {
        let keyring = match &mut self.lock {
            KeyringLock::Missing(missing) => missing.start_over(Some(phrase), vault)?,
            KeyringLock::Folder(folder) => match folder.unlock(phrase, vault)? {
                OpenedWorkspace::Ready(keyring) => *keyring,
                OpenedWorkspace::NeedsUpgrade(pending) => {
                    upgrade_keyring(&self.data_folder, pending)?
                }
                OpenedWorkspace::Newer(newer) => {
                    return Err(StoreError::NewerDatabase {
                        found: newer.found_layout(),
                        supported: SCHEMA_VERSION,
                        written_by: newer.written_by().map(str::to_string),
                    });
                }
            },
        };
        Atelier::settled(&self.data_folder, keyring, vault)
    }
}

/// Where a workspace of the atelier is, seen from this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspacePlace {
    /// On this device, ready to open.
    Here,
    /// Its pages are on their way, or wait for a device that holds it.
    Downloading,
    /// Offloaded from this device: it downloads when asked.
    Elsewhere,
    /// Deleted from every device then (seconds since 1970, UTC), and can be
    /// put back for [`KEPT_AFTER_DELETION`].
    Deleted(u64),
}

/// The atelier of this device, open: its keyring stays locked for this app
/// until it is dropped.
#[derive(Debug)]
pub struct Atelier {
    data_folder: PathBuf,
    keyring: Workspace,
    /// The keyring's id, which is the atelier's.
    id: WorkspaceId,
    key: WorkspaceKey,
}

impl Atelier {
    /// The atelier of the keyring just opened, [settled](Self::settle).
    fn settled(
        data_folder: &Path,
        keyring: Workspace,
        vault: &mut dyn KeyVault,
    ) -> Result<Self, StoreError> {
        let (id, key) = keyring
            .key_to_give()?
            .ok_or_else(|| StoreError::Database("the keyring has no key".to_string()))?;
        let mut atelier = Atelier {
            data_folder: data_folder.to_path_buf(),
            keyring,
            id,
            key,
        };
        // As safe with the one drawn for this opening, if the vault
        // refuses (ADR 0084).
        let _ = atelier.keyring.use_this_device_peer_id(vault);
        atelier.settle(vault)?;
        atelier.keep_unshared(None)?;
        atelier.drop_long_deleted(SystemTime::now())?;
        Ok(atelier)
    }

    /// Joins the atelier another device gave, `id` with its `key`, in place
    /// of this one: the workspaces kept on this device are added to it, and
    /// go to its devices; those it only listed stay with its other devices.
    /// If it is this same atelier (this device was removed from it), it
    /// syncs again as a new device.
    ///
    /// Close every workspace and stop the sync first.
    ///
    /// # Errors
    ///
    /// Like the store and the vault. The device then stays in its former
    /// atelier, which the next [`open_atelier`] finds.
    pub fn join(
        mut self,
        id: WorkspaceId,
        key: WorkspaceKey,
        vault: &mut dyn KeyVault,
    ) -> Result<Self, StoreError> {
        if id == self.id {
            // Given by a device that hasn't heard of the new phrase yet,
            // the key may be one this atelier left.
            let is_former = (self.keyring.keyring_contents()?.former_keys.iter())
                .any(|former| former.key.as_bytes() == key.as_bytes());
            if !is_former && key.as_bytes() != self.key.as_bytes() {
                let former = KeyringChange::Former(FormerKey {
                    key: self.key.clone(),
                    // The devices that gave the key know which ones.
                    devices: BTreeSet::new(),
                });
                self.replace_key(key, &[former], vault)?;
            }
            self.keyring.rejoin_sync(id, vault)?;
            return Ok(self);
        }
        let joined_folder = self.data_folder.join(JOINED_FOLDER_NAME);
        let OpenedFolder::New(new) = open_workspace_folder(&joined_folder, vault)? else {
            return Err(StoreError::Database(
                "an atelier was already being joined: open Atelier again".to_string(),
            ));
        };
        let mut joined = new.join_with_key(key)?.create(id, vault)?;
        let mut changes = Vec::new();
        for workspace in self.workspaces()? {
            if let Some(key) = workspace.key.clone()
                && workspace.deleted_at.is_none()
                && self.folder_of(workspace.id).is_some()
            {
                changes.push(KeyringChange::Key(workspace.id, key));
                changes.push(KeyringChange::Named(workspace.id, workspace.name.clone()));
                // The devices of the atelier joined never saw it.
                if let Some(kept) = self.kept(&workspace)? {
                    kept.set_unshared()?;
                }
            }
        }
        joined.change_keyring(&changes)?;
        // Both let go of their folders, then swapped: `finish_joining` takes
        // over if the app stops here.
        let Atelier {
            data_folder,
            keyring,
            id: former_id,
            ..
        } = self;
        drop((joined, keyring));
        move_keyring_away(&data_folder)?;
        finish_joining(&data_folder)?;
        // Best effort: a key kept for nothing opens nothing any more.
        let _ = vault.forget(former_id);
        match open_atelier(&data_folder, vault)? {
            OpenedAtelier::Ready(atelier) => Ok(atelier),
            _ => Err(StoreError::Database(
                "the atelier joined couldn't be opened".to_string(),
            )),
        }
    }

    /// Brings the workspaces kept on this device and the keyring together:
    /// one the keyring lacks (made before ateliers, or whose keyring was
    /// lost) is added with its key, and each keys file holds its key
    /// wrapped with this atelier's. One whose key can't be found is left as
    /// it is.
    ///
    /// Done as the atelier opens. Nothing is written when all is in place.
    fn settle(&mut self, vault: &dyn KeyVault) -> Result<(), StoreError> {
        let known: HashMap<WorkspaceId, WorkspaceKey> = self.keys()?;
        for folder in workspace_folders(&self.data_folder) {
            let keys_path = folder.join(KEYS_FILE_NAME);
            // Nothing there, or damaged: opening it says so.
            let Ok(Some(keys_file)) = read_keys_file(&keys_path) else {
                continue;
            };
            let id = keys_file.workspace_id();
            let wrapped = keys_file.unwrap_key(&self.key);
            let is_wrapped = wrapped.is_some();
            let key = known
                .get(&id)
                .cloned()
                .or(wrapped)
                // The keychain refused, or doesn't have it: tried again at
                // the next opening.
                .or_else(|| vault.load(id).ok().flatten());
            let Some(key) = key else {
                continue;
            };
            if !keys_file.matches(&key).map_err(StoreError::Key)? {
                continue;
            }
            if !known.contains_key(&id) {
                let mut changes = vec![KeyringChange::Key(id, key.clone())];
                let one_key = OneKey {
                    id,
                    key: key.clone(),
                    peer_id: None,
                };
                let name = workspace_summary(&folder, &one_key)?
                    .and_then(|summary| summary.contents)
                    .map(|contents| contents.name);
                changes.extend(name.map(|name| KeyringChange::Named(id, name)));
                let kept = KeptWorkspace {
                    folder: folder.clone(),
                    id,
                    key: key.clone(),
                };
                kept.set_unshared()?;
                self.keyring.change_keyring(&changes)?;
            }
            if !is_wrapped {
                let keys_file =
                    KeysFile::in_atelier(id, &key, &self.key).map_err(StoreError::Key)?;
                // The one kept with its backups first: `keys_path` says
                // whether both are done.
                let with_backups = self.backups_of(id).join(KEYS_FILE_NAME);
                if with_backups.exists() {
                    write_atomically(&with_backups, &keys_file.encode())?;
                }
                write_atomically(&keys_path, &keys_file.encode())?;
            }
        }
        Ok(())
    }

    /// The atelier's id: the one its devices know it by.
    pub fn id(&self) -> WorkspaceId {
        self.id
    }

    /// The app's data folder it is kept in.
    pub fn data_folder(&self) -> &Path {
        &self.data_folder
    }

    /// Where the backups of the workspace `id` go.
    pub fn backups_of(&self, id: WorkspaceId) -> PathBuf {
        self.data_folder
            .join(BACKUPS_FOLDER_NAME)
            .join(id.0.to_string())
    }

    /// The keyring, for the sync: its list of devices is the atelier's.
    pub fn keyring(&self) -> &Workspace {
        &self.keyring
    }

    /// [`keyring`](Self::keyring), to merge what other devices send.
    pub fn keyring_mut(&mut self) -> &mut Workspace {
        &mut self.keyring
    }

    /// The workspaces of the atelier, oldest first, kept on this device or
    /// not, deleted ones included.
    pub fn workspaces(&self) -> Result<Vec<KeyringWorkspace>, StoreError> {
        Ok(self.keyring.keyring_contents()?.workspaces)
    }

    /// The folder of the workspace `id`, `None` if it isn't on this device.
    pub fn folder_of(&self, id: WorkspaceId) -> Option<PathBuf> {
        workspace_folders(&self.data_folder)
            .into_iter()
            .find(|folder| {
                matches!(read_keys_file(&folder.join(KEYS_FILE_NAME)),
                    Ok(Some(keys_file)) if keys_file.workspace_id() == id)
            })
    }

    /// Makes a workspace, empty, called `name`, with a key of its own.
    ///
    /// # Errors
    ///
    /// Like the store, if its folder can't be written.
    pub fn create_workspace(&mut self, name: &str) -> Result<Workspace, StoreError> {
        let id = WorkspaceId::new();
        let key = WorkspaceKey::generate().map_err(StoreError::Key)?;
        // The folder first: stopped half-way, the next opening adds it.
        let mut workspace = self.make_folder(id, &key, false)?;
        workspace.rename_workspace(name);
        workspace.save_changes()?;
        self.keyring.change_keyring(&[
            KeyringChange::Key(id, key),
            KeyringChange::Named(id, workspace.name().to_string()),
        ])?;
        Ok(workspace)
    }

    /// Makes the folder of the workspace `id`, empty; `joined` if its pages
    /// come from another device.
    fn make_folder(
        &self,
        id: WorkspaceId,
        key: &WorkspaceKey,
        joined: bool,
    ) -> Result<Workspace, StoreError> {
        let folder = self
            .data_folder
            .join(WORKSPACES_FOLDER_NAME)
            .join(id.0.to_string());
        std::fs::create_dir_all(&folder).map_err(|error| io_error(&folder, &error))?;
        let keys_file = KeysFile::in_atelier(id, key, &self.key).map_err(StoreError::Key)?;
        if joined {
            let mark = folder.join(DOWNLOADING_FILE_NAME);
            std::fs::write(&mark, []).map_err(|error| io_error(&mark, &error))?;
        }
        make_database(&folder, &keys_file, key, joined)
    }

    /// Opens the workspace `id` kept on this device, with the key the
    /// keyring holds.
    ///
    /// # Errors
    ///
    /// Like [`open_workspace_folder`], and [`StoreError::Database`] if it
    /// isn't on this device.
    pub fn open_workspace(
        &self,
        id: WorkspaceId,
        vault: &mut dyn KeyVault,
    ) -> Result<OpenedFolder, StoreError> {
        let folder = self.folder_of(id).ok_or_else(|| {
            StoreError::Database("this workspace isn't on this device".to_string())
        })?;
        open_workspace_folder(&folder, &mut self.vault(vault)?)
    }

    /// `workspace` as this device keeps it, to open it on any thread; `None`
    /// if it isn't here.
    pub fn kept(&self, workspace: &KeyringWorkspace) -> Result<Option<KeptWorkspace>, StoreError> {
        Ok(workspace.key.as_ref().and_then(|key| {
            Some(KeptWorkspace {
                folder: self.folder_of(workspace.id)?,
                id: workspace.id,
                key: key.clone(),
            })
        }))
    }

    /// Makes the folder of `workspace`, empty: the sync brings its pages.
    /// `None` for one half received, whose key isn't known yet.
    pub fn start_download(
        &self,
        workspace: &KeyringWorkspace,
    ) -> Result<Option<KeptWorkspace>, StoreError> {
        if let Some(key) = &workspace.key {
            drop(self.make_folder(workspace.id, key, true)?);
        }
        self.kept(workspace)
    }

    /// The workspace `id` as the keyring lists it.
    pub fn workspace(&self, id: WorkspaceId) -> Result<Option<KeyringWorkspace>, StoreError> {
        Ok(self
            .workspaces()?
            .into_iter()
            .find(|workspace| workspace.id == id))
    }

    /// Where `workspace` is, seen from this device.
    pub fn place_of(&self, workspace: &KeyringWorkspace) -> WorkspacePlace {
        if let Some(deleted_at) = workspace.deleted_at {
            return WorkspacePlace::Deleted(deleted_at);
        }
        match self.folder_of(workspace.id) {
            None => WorkspacePlace::Elsewhere,
            Some(folder) if folder.join(DOWNLOADING_FILE_NAME).exists() => {
                WorkspacePlace::Downloading
            }
            Some(_) => WorkspacePlace::Here,
        }
    }

    /// Takes the workspace `id`, closed, off this device, with its backups,
    /// and says so to the others. Only once another device holds all of it:
    /// the sync asks first.
    ///
    /// # Errors
    ///
    /// [`StoreError::Database`] if its folder can't be moved away.
    pub fn offload(&mut self, id: WorkspaceId, device: SyncDeviceId) -> Result<(), StoreError> {
        // Said first: stopped here, the copy still there is held again.
        self.set_held(id, device, Some(false))?;
        self.discard(id)
    }

    /// Deletes the folder and the backups of the workspace `id` from this
    /// device, if they are there.
    fn discard(&self, id: WorkspaceId) -> Result<(), StoreError> {
        let discarded = self.data_folder.join(DISCARDED_FOLDER_NAME);
        let backups = self.backups_of(id);
        for folder in self.folder_of(id).into_iter().chain([backups]) {
            if !folder.exists() {
                continue;
            }
            // Moved away whole first: stopped halfway, no damaged workspace
            // is left, and the next opening deletes the rest.
            std::fs::create_dir_all(&discarded).map_err(|error| io_error(&discarded, &error))?;
            let away = discarded.join(WorkspaceId::new().0.to_string());
            std::fs::rename(&folder, &away).map_err(|error| io_error(&folder, &error))?;
        }
        let _ = std::fs::remove_dir_all(&discarded);
        Ok(())
    }

    /// Deletes the workspace `id`, closed here, from every device. For
    /// [`KEPT_AFTER_DELETION`], each keeps its copy and
    /// [`restore_workspace`](Self::restore_workspace) puts it back.
    pub fn delete_workspace(&mut self, id: WorkspaceId, now: SystemTime) -> Result<(), StoreError> {
        let Some(workspace) = self.workspace(id)? else {
            return Ok(());
        };
        // Who deletes it saw what this copy holds: nothing to keep apart.
        if let Some(mut open) = self.kept(&workspace)?.and_then(|kept| kept.open_here()) {
            open.set_unshared_changes(false)?;
        }
        self.keyring
            .change_keyring(&[KeyringChange::Deleted(id, Some(seconds(now)))])
    }

    /// Puts back the workspace `id`, deleted less than
    /// [`KEPT_AFTER_DELETION`] ago.
    pub fn restore_workspace(&mut self, id: WorkspaceId) -> Result<(), StoreError> {
        let Some(workspace) = self.workspace(id)? else {
            return Ok(());
        };
        if let Some(kept) = self.kept(&workspace)? {
            kept.set_unshared()?;
        }
        self.keyring
            .change_keyring(&[KeyringChange::Deleted(id, None)])
    }

    /// The workspaces deleted by another device while this one held changes
    /// no other device has: each becomes a new workspace, returned with its
    /// name (ADR 0106 §8). The one `open` in the app is left for when it is
    /// closed.
    pub fn keep_unshared(
        &mut self,
        open: Option<WorkspaceId>,
    ) -> Result<Vec<(WorkspaceId, String)>, StoreError> {
        let mut kept_apart = Vec::new();
        for workspace in self.workspaces()? {
            if workspace.deleted_at.is_none() || Some(workspace.id) == open {
                continue;
            }
            let Some(kept) = self.kept(&workspace)? else {
                continue;
            };
            let Some(mut copy) = kept.open_here() else {
                continue;
            };
            if !copy.has_unshared_changes()? {
                continue;
            }
            let id = WorkspaceId::new();
            copy.rename_workspace(&format!("{} (kept changes)", workspace.name));
            copy.save_changes()?;
            let name = copy.name().to_string();
            // The database first, then its keys file, then the keyring:
            // stopped in between, the next opening finishes.
            copy.become_workspace(id)?;
            drop(copy);
            let keys_file =
                KeysFile::in_atelier(id, &kept.key, &self.key).map_err(StoreError::Key)?;
            write_atomically(&kept.folder.join(KEYS_FILE_NAME), &keys_file.encode())?;
            self.keyring.change_keyring(&[
                KeyringChange::Key(id, kept.key.clone()),
                KeyringChange::Named(id, name.clone()),
            ])?;
            kept_apart.push((id, name));
        }
        Ok(kept_apart)
    }

    /// Deletes this device's copies of the workspaces deleted more than
    /// [`KEPT_AFTER_DELETION`] before `now`.
    pub fn drop_long_deleted(&mut self, now: SystemTime) -> Result<(), StoreError> {
        for workspace in self.workspaces()? {
            let is_old = workspace.deleted_at.is_some_and(|deleted_at| {
                seconds(now).saturating_sub(deleted_at) > KEPT_AFTER_DELETION.as_secs()
            });
            if is_old {
                self.discard(workspace.id)?;
            }
        }
        Ok(())
    }

    /// Keeps, for every device, that `device` holds the workspace `id`
    /// (`Some(true)`), that it was offloaded from it (`Some(false)`), or
    /// that it is to be downloaded there (`None`). Returns whether something
    /// changed.
    pub fn set_held(
        &mut self,
        id: WorkspaceId,
        device: SyncDeviceId,
        held: Option<bool>,
    ) -> Result<bool, StoreError> {
        let Some(known) = self.workspace(id)? else {
            return Ok(false);
        };
        if held == Some(true)
            && let Some(folder) = self.folder_of(id)
        {
            // Best effort: it is written again at the next opening.
            let _ = std::fs::remove_file(folder.join(DOWNLOADING_FILE_NAME));
        }
        if known.devices.get(&device).copied() == held {
            return Ok(false);
        }
        self.keyring
            .change_keyring(&[KeyringChange::Held(id, device, held)])?;
        Ok(true)
    }

    /// Keeps the name of the workspace `id` for the other devices and the
    /// menus: called when it is renamed, and as it opens.
    pub fn name_workspace(&mut self, id: WorkspaceId, name: &str) -> Result<(), StoreError> {
        let known = self.workspace(id)?;
        if known.is_none_or(|workspace| workspace.name == name) {
            return Ok(());
        }
        self.keyring
            .change_keyring(&[KeyringChange::Named(id, name.to_string())])
    }

    /// The atelier's recovery phrase, to show it again: ask the system for
    /// the person first. `None` for an atelier joined by this device before
    /// it received the phrase.
    pub fn phrase(&self) -> Result<Option<RecoveryPhrase>, StoreError> {
        // The one kept is the former one until the sync brings the new one.
        match self.keyring.keyring_contents()?.phrase {
            Some(phrase) if self.is_phrase(&phrase)? => Ok(Some(phrase)),
            _ => Ok(None),
        }
    }

    /// Gives the atelier a new recovery phrase, and the key that goes with
    /// it (ADR 0106 §10): the keyring is encrypted again, each workspace's
    /// key wrapped again, no page touched. The former phrase opens nothing
    /// here any more; the devices of the atelier are
    /// [given](Self::new_key) the new key when they are around.
    ///
    /// Stop the sync first: it still has the former key. An open workspace
    /// can stay open.
    ///
    /// # Errors
    ///
    /// Like the store and the vault: the atelier then keeps its phrase.
    pub fn change_phrase(
        &mut self,
        phrase: &RecoveryPhrase,
        vault: &mut dyn KeyVault,
    ) -> Result<(), StoreError> {
        let changes = [self.leave_key()?, KeyringChange::Phrase(copy_of(phrase)?)];
        let key = phrase.workspace_key().map_err(StoreError::Key)?;
        self.replace_key(key, &changes, vault)
    }

    /// What to give a device of this atelier that has only a former key:
    /// `None` if the phrase was never changed, or isn't known here yet.
    pub fn new_key(&self) -> Result<Option<NewKey>, StoreError> {
        let former_keys = self.keyring.keyring_contents()?.former_keys;
        if former_keys.is_empty() {
            return Ok(None);
        }
        Ok(self
            .phrase()?
            .map(|phrase| NewKey::new(&phrase, &former_keys)))
    }

    /// Takes the new key another device of the atelier gave. Stop the sync
    /// first, and start it again after.
    ///
    /// # Errors
    ///
    /// Like [`change_phrase`](Self::change_phrase).
    pub fn take_new_key(
        &mut self,
        new_key: &NewKey,
        vault: &mut dyn KeyVault,
    ) -> Result<(), StoreError> {
        let phrase = new_key.phrase().map_err(StoreError::Key)?;
        let key = phrase.workspace_key().map_err(StoreError::Key)?;
        if key.as_bytes() == self.key.as_bytes() {
            return Ok(());
        }
        let former_keys = new_key.former_keys().map_err(StoreError::Key)?;
        let mut changes = vec![KeyringChange::Phrase(phrase)];
        // Unless both devices changed the phrase, the other one knows who
        // may be given the new key: devices that joined here since, with
        // the former phrase, may not.
        if !former_keys
            .iter()
            .any(|former| former.key.as_bytes() == self.key.as_bytes())
        {
            changes.push(self.leave_key()?);
        }
        changes.extend(former_keys.into_iter().map(KeyringChange::Former));
        self.replace_key(key, &changes, vault)
    }

    /// This atelier's key as a former one, for the devices it has now.
    fn leave_key(&self) -> Result<KeyringChange, StoreError> {
        let devices = self.keyring.sync_devices()?;
        Ok(KeyringChange::Former(FormerKey {
            key: self.key.clone(),
            devices: devices
                .into_iter()
                .filter(|device| !device.removed)
                .map(|device| device.id)
                .collect(),
        }))
    }

    /// Makes `key` the atelier's: a copy of the keyring encrypted with it,
    /// where `changes` are written, takes the place of this one. The vault
    /// takes the key once the copy is whole, so that stopped at any moment,
    /// the next [`open_atelier`] finds one or the other.
    fn replace_key(
        &mut self,
        key: WorkspaceKey,
        changes: &[KeyringChange],
        vault: &mut dyn KeyVault,
    ) -> Result<(), StoreError> {
        let folder = self.data_folder.join(KEYRING_FOLDER_NAME);
        let copy = self.data_folder.join(JOINED_FOLDER_NAME);
        if copy.exists() {
            std::fs::remove_dir_all(&copy).map_err(|error| io_error(&copy, &error))?;
        }
        std::fs::create_dir_all(&copy).map_err(|error| io_error(&copy, &error))?;
        copy_with_another_key(
            &folder.join(DATABASE_FILE_NAME),
            &self.key,
            &copy.join(DATABASE_FILE_NAME),
            &key,
        )?;
        let keys_file = KeysFile::new(self.id, &key).map_err(StoreError::Key)?;
        write_atomically(&copy.join(KEYS_FILE_NAME), &keys_file.encode())?;
        let mut changed = open_keyring(&copy, self.id, &key)?;
        changed.change_keyring(changes)?;
        drop(changed);

        vault.store(self.id, &key).map_err(StoreError::Key)?;
        // Closed for the swap: an open folder can't be moved everywhere.
        self.keyring = Workspace::new();
        let swapped = move_keyring_away(&self.data_folder)
            .and_then(|()| finish_joining(&self.data_folder))
            .and_then(|()| open_keyring(&folder, self.id, &key));
        match swapped {
            Ok(keyring) => {
                self.keyring = keyring;
                self.key = key;
            }
            Err(error) => {
                // The former keyring didn't move: back to it.
                self.keyring = open_keyring(&folder, self.id, &self.key)?;
                vault.store(self.id, &self.key).map_err(StoreError::Key)?;
                return Err(error);
            }
        }
        let _ = self.keyring.use_this_device_peer_id(vault);
        self.settle(vault)
    }

    /// Whether `phrase` is this atelier's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Key`] if the key can't be computed.
    pub fn is_phrase(&self, phrase: &RecoveryPhrase) -> Result<bool, StoreError> {
        let key = phrase.workspace_key().map_err(StoreError::Key)?;
        Ok(key.as_bytes() == self.key.as_bytes())
    }

    /// `vault` with the keys this keyring holds, for whatever opens a
    /// workspace.
    pub fn vault<'vault>(
        &self,
        vault: &'vault mut dyn KeyVault,
    ) -> Result<AtelierVault<'vault>, StoreError> {
        Ok(AtelierVault {
            atelier: self.id,
            keys: self.keys()?,
            device: vault,
        })
    }

    fn keys(&self) -> Result<HashMap<WorkspaceId, WorkspaceKey>, StoreError> {
        Ok(self
            .workspaces()?
            .into_iter()
            .filter_map(|workspace| Some((workspace.id, workspace.key?)))
            .collect())
    }
}

/// A workspace kept on this device, closed: what it takes to open it, on
/// whichever thread does.
#[derive(Clone, Debug)]
pub struct KeptWorkspace {
    folder: PathBuf,
    id: WorkspaceId,
    key: WorkspaceKey,
}

impl KeptWorkspace {
    /// Which workspace it is.
    pub fn id(&self) -> WorkspaceId {
        self.id
    }

    /// Its folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Opens it, writing its sync copies under `peer_id`, this device's.
    /// `Ok(None)` if it can't be used as it is: another release saved it.
    ///
    /// # Errors
    ///
    /// Like [`open_workspace_folder`].
    pub fn open(&self, peer_id: DevicePeerId) -> Result<Option<Workspace>, StoreError> {
        self.open_as(Some(peer_id))
    }

    /// Opens it for the atelier's own upkeep. `None` if it can't be opened
    /// now: opening it for good says why.
    fn open_here(&self) -> Option<Workspace> {
        self.open_as(None).ok().flatten()
    }

    /// Keeps that no other device has what this copy holds.
    fn set_unshared(&self) -> Result<(), StoreError> {
        match self.open_here() {
            Some(mut workspace) => workspace.set_unshared_changes(true),
            None => Ok(()),
        }
    }

    fn open_as(&self, peer_id: Option<DevicePeerId>) -> Result<Option<Workspace>, StoreError> {
        let mut vault = OneKey {
            id: self.id,
            key: self.key.clone(),
            peer_id,
        };
        match open_workspace_folder(&self.folder, &mut vault)? {
            OpenedFolder::Unlocked(mut workspace) => {
                workspace.use_this_device_peer_id(&mut vault)?;
                Ok(Some(workspace))
            }
            _ => Ok(None),
        }
    }
}

/// Opens the keyring kept in `folder`, of the atelier `id`, with `key`.
fn open_keyring(
    folder: &Path,
    id: WorkspaceId,
    key: &WorkspaceKey,
) -> Result<Workspace, StoreError> {
    let mut vault = OneKey {
        id,
        key: key.clone(),
        peer_id: None,
    };
    match open_workspace_folder(folder, &mut vault)? {
        OpenedFolder::Unlocked(keyring) => Ok(keyring),
        _ => Err(StoreError::Database(
            "the keyring couldn't be opened again".to_string(),
        )),
    }
}

/// `phrase` again: a phrase is never copied without saying so.
fn copy_of(phrase: &RecoveryPhrase) -> Result<RecoveryPhrase, StoreError> {
    RecoveryPhrase::from_secret(&phrase.secret()).map_err(StoreError::Key)
}

/// Seconds since 1970 (UTC).
fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The folders of the workspaces under `data_folder`; none if they can't be
/// listed.
fn workspace_folders(data_folder: &Path) -> Vec<PathBuf> {
    folders_under(&data_folder.join(WORKSPACES_FOLDER_NAME)).unwrap_or_default()
}

/// The keys of an atelier's workspaces, from its keyring, over the vault of
/// this device: opening a workspace asks the keychain for nothing more than
/// the atelier's own entries. This device has one peer id and one sync
/// secret, the atelier's, for all of them.
pub struct AtelierVault<'vault> {
    atelier: WorkspaceId,
    keys: HashMap<WorkspaceId, WorkspaceKey>,
    device: &'vault mut dyn KeyVault,
}

impl KeyVault for AtelierVault<'_> {
    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        match self.keys.get(&workspace_id) {
            Some(key) => Ok(Some(key.clone())),
            None => self.device.load(workspace_id),
        }
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        if self.keys.contains_key(&workspace_id) {
            return Ok(());
        }
        self.device.store(workspace_id, key)
    }

    fn load_peer_id(&self, _: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        self.device.load_peer_id(self.atelier)
    }

    fn store_peer_id(&mut self, _: WorkspaceId, peer_id: DevicePeerId) -> Result<(), KeyError> {
        self.device.store_peer_id(self.atelier, peer_id)
    }

    fn load_sync_secret(&self, _: WorkspaceId) -> Result<Option<DeviceSyncSecret>, KeyError> {
        self.device.load_sync_secret(self.atelier)
    }

    fn store_sync_secret(
        &mut self,
        _: WorkspaceId,
        secret: &DeviceSyncSecret,
    ) -> Result<(), KeyError> {
        self.device.store_sync_secret(self.atelier, secret)
    }

    fn forget(&mut self, workspace_id: WorkspaceId) -> Result<(), KeyError> {
        self.keys.remove(&workspace_id);
        self.device.forget(workspace_id)
    }
}

/// A vault that holds what opens one workspace, and keeps nothing.
struct OneKey {
    id: WorkspaceId,
    key: WorkspaceKey,
    peer_id: Option<DevicePeerId>,
}

impl KeyVault for OneKey {
    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        Ok((workspace_id == self.id).then(|| self.key.clone()))
    }

    fn store(&mut self, _: WorkspaceId, _: &WorkspaceKey) -> Result<(), KeyError> {
        Ok(())
    }

    fn load_peer_id(&self, _: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        Ok(self.peer_id)
    }

    fn store_peer_id(&mut self, _: WorkspaceId, _: DevicePeerId) -> Result<(), KeyError> {
        Ok(())
    }

    fn load_sync_secret(&self, _: WorkspaceId) -> Result<Option<DeviceSyncSecret>, KeyError> {
        Ok(None)
    }

    fn store_sync_secret(&mut self, _: WorkspaceId, _: &DeviceSyncSecret) -> Result<(), KeyError> {
        Ok(())
    }

    fn forget(&mut self, _: WorkspaceId) -> Result<(), KeyError> {
        Ok(())
    }
}
