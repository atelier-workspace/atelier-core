//! The atelier on this iPad (ADR 0110): making it, joining the one another
//! device has, and its workspaces.
//!
//! 1. [`AtelierWorkspace::open`] opens the atelier of the app's data folder,
//!    on the workspace used last. [`FfiError::NoAtelier`]: a new iPad.
//! 2. A new iPad starts from nothing with an [`AtelierDraft`], or takes
//!    another device's atelier with an [`AtelierGrant`], that
//!    [`PairingJoin`](crate::PairingJoin) or [`AtelierJoin`] gives.
//! 3. The sync ([`AtelierWorkspace::start_sync`]) brings the workspaces.
//!
//! An iPad that already has an atelier joins another with
//! [`AtelierWorkspace::join_atelier`]: its workspaces go along.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use atelier_core::{
    Atelier, BackupFolder, KeyVault, NewAtelier, OpenedAtelier, OpenedFolder, RecoveryPhrase,
    SqlitePageStore, Workspace, WorkspaceId, WorkspaceKey, WorkspacePlace, open_atelier,
};
use atelier_sync::{DeviceAddress, SyncConfig, SyncEvent, SyncService};
use uuid::Uuid;

use crate::core_thread::{CoreState, CoreThread};
use crate::sample::fill_sample_workspace;
use crate::sync::{SyncAnnouncement, sockets};
use crate::vault::{ForeignKeyVault, SecretStore};
use crate::{AtelierWorkspace, FfiError};

/// Where a workspace of the atelier is, seen from this iPad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PlaceTag {
    /// On this iPad.
    Here,
    /// Its documents are on their way, or wait for a device that holds it.
    Downloading,
    /// Offloaded from this iPad: [`AtelierWorkspace::download`] brings it
    /// back.
    Elsewhere,
    /// Deleted from every device, and can be
    /// [put back](AtelierWorkspace::restore_workspace) for 30 days.
    Deleted {
        /// When, in seconds since 1970 (UTC).
        at: u64,
    },
}

/// A workspace of the atelier.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ListedWorkspace {
    /// Its id.
    pub id: String,
    /// Its name, empty until the user names it.
    pub name: String,
    /// Where it is.
    pub place: PlaceTag,
    /// Whether it is the one open.
    pub is_open: bool,
    /// Whether it can be offloaded now: another device that holds it is
    /// connected, and it isn't open.
    pub can_offload: bool,
}

/// The words of recovery phrases that start with `prefix`, at most `limit`:
/// offered while a word is typed.
#[uniffi::export]
pub fn phrase_words(prefix: String, limit: u32) -> Vec<String> {
    RecoveryPhrase::words_starting_with(&prefix.to_lowercase())
        .into_iter()
        .take(limit as usize)
        .map(str::to_string)
        .collect()
}

/// A new recovery phrase, its words apart by spaces: shown, and checked,
/// before [`AtelierWorkspace::change_recovery_phrase`] makes it the
/// atelier's.
#[uniffi::export]
pub fn new_recovery_phrase() -> Result<String, FfiError> {
    Ok(RecoveryPhrase::generate()?.words().join(" "))
}

/// An atelier about to be made: its recovery phrase is shown, and checked,
/// before anything of it is written.
#[derive(uniffi::Object)]
pub struct AtelierDraft {
    secrets: Arc<dyn SecretStore>,
    phrase: String,
    has_workspaces: bool,
    /// `None` once the atelier is made.
    new_atelier: Arc<Mutex<Option<NewAtelier>>>,
}

#[uniffi::export]
impl AtelierDraft {
    /// Draws the recovery phrase of an atelier to make in `data_folder`.
    ///
    /// Fails with [`FfiError::Unsupported`] if there is one already.
    #[uniffi::constructor]
    pub fn new(data_folder: String, secrets: Arc<dyn SecretStore>) -> Result<Arc<Self>, FfiError> {
        let new_atelier = new_atelier(&PathBuf::from(data_folder), secrets.clone())?;
        Ok(Arc::new(Self {
            secrets,
            phrase: new_atelier.phrase().words().join(" "),
            has_workspaces: new_atelier.has_workspaces(),
            new_atelier: Arc::new(Mutex::new(Some(new_atelier))),
        }))
    }

    /// The recovery phrase, its words apart by spaces.
    pub fn phrase(&self) -> String {
        self.phrase.clone()
    }

    /// Whether workspaces made before ateliers are on this iPad: they join
    /// the one made, and none has to be created.
    pub fn has_workspaces(&self) -> bool {
        self.has_workspaces
    }

    /// Makes the atelier and opens it: on a new workspace called
    /// `workspace_name`, empty or `with_sample` documents, or, without a
    /// name, on one that was already here.
    ///
    /// Fails if it was already made. After another failure it can be tried
    /// again, with the same phrase.
    pub fn create(
        &self,
        workspace_name: Option<String>,
        with_sample: bool,
    ) -> Result<Arc<AtelierWorkspace>, FfiError> {
        let draft = self.new_atelier.clone();
        let mut vault = ForeignKeyVault::new(self.secrets.clone());
        let core = CoreThread::start(move || {
            // A panic halfway leaves the draft as it was.
            let mut draft = draft.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(new_atelier) = draft.as_mut() else {
                return Err(FfiError::Unsupported {
                    message: "this atelier was already made".to_string(),
                });
            };
            let mut atelier = new_atelier.create(&mut vault)?;
            *draft = None;
            let Some(name) = workspace_name else {
                return opened_on(atelier, vault, None);
            };
            let mut workspace = atelier.create_workspace(&name)?;
            if with_sample {
                fill_sample_workspace(&mut workspace)?;
            }
            let id = id_of(&workspace)?;
            // Opened again with this iPad's own vault.
            drop(workspace);
            opened_on(atelier, vault, id)
        })?;
        Ok(Arc::new(AtelierWorkspace { core }))
    }
}

/// What makes this iPad part of another device's atelier. Used once.
#[derive(uniffi::Object)]
pub struct AtelierGrant {
    given: Mutex<Option<(WorkspaceId, WorkspaceKey)>>,
}

impl AtelierGrant {
    pub(crate) fn new(id: WorkspaceId, key: WorkspaceKey) -> Arc<Self> {
        Arc::new(Self {
            given: Mutex::new(Some((id, key))),
        })
    }

    fn take(&self) -> Result<(WorkspaceId, WorkspaceKey), FfiError> {
        self.given
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(|| FfiError::Unsupported {
                message: "this atelier was already joined".to_string(),
            })
    }
}

/// What the app hears while it looks for an atelier. Called on a thread of
/// the sync's: an implementation returns at once.
#[uniffi::export(with_foreign)]
pub trait JoinListener: Send + Sync {
    /// Something happened: look at what the search has to say.
    fn something_happened(&self);
}

/// The search for a device whose atelier has a given recovery phrase. The
/// app announces and browses with Bonjour, as for the sync.
#[derive(uniffi::Object)]
pub struct AtelierJoin {
    announcement: SyncAnnouncement,
    /// `None` once an atelier is found.
    search: Mutex<Option<Search>>,
}

struct Search {
    key: WorkspaceKey,
    service: SyncService,
}

#[uniffi::export]
impl AtelierJoin {
    /// Starts looking for the atelier whose recovery phrase is `phrase`.
    ///
    /// Fails with [`FfiError::Phrase`] if a word is missing or misspelt. Any
    /// other valid phrase finds nothing: nobody can tell it is wrong.
    #[uniffi::constructor]
    pub fn search(phrase: String, listener: Arc<dyn JoinListener>) -> Result<Arc<Self>, FfiError> {
        let key = RecoveryPhrase::parse(&phrase)?.workspace_key()?;
        let config = SyncConfig::for_joining(&key, false)?;
        let service = SyncService::start_waking(config, move || listener.something_happened())
            .map_err(|error| FfiError::Store {
                message: error.to_string(),
            })?;
        Ok(Arc::new(Self {
            announcement: service.announcement().into(),
            search: Mutex::new(Some(Search { key, service })),
        }))
    }

    /// What to announce with Bonjour while looking.
    pub fn announcement(&self) -> SyncAnnouncement {
        self.announcement.clone()
    }

    /// Bonjour found the service `name`: see
    /// [`AtelierWorkspace::device_found`].
    pub fn device_found(&self, name: String, addresses: Vec<String>, port: u16) {
        if let Some(search) = &*self.lock()
            && let Some(device) = DeviceAddress::announced(&name, sockets(&addresses, port))
        {
            search.service.found(&device);
        }
    }

    /// The service `name` left the network.
    pub fn device_lost(&self, name: String) {
        if let Some(search) = &*self.lock() {
            search.service.lost(&name);
        }
    }

    /// What joins the atelier, once a device of it answered; `None` before
    /// that, and once given. The search is over then.
    pub fn grant_if_found(&self) -> Option<Arc<AtelierGrant>> {
        let mut search = self.lock();
        let found = search.as_ref().and_then(|search| {
            std::iter::from_fn(|| search.service.try_event()).find_map(|event| match event {
                SyncEvent::WorkspaceFound { workspace_id, .. } => Some(workspace_id),
                _ => None,
            })
        })?;
        let Search { key, service } = search.take()?;
        drop(service);
        Some(AtelierGrant::new(found, key))
    }
}

impl AtelierJoin {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Search>> {
        // A panic halfway leaves the search as it was, or gone.
        self.search.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[uniffi::export]
impl AtelierWorkspace {
    /// Opens the atelier in `data_folder`, its key in `secrets`, on the
    /// workspace `last_open` if it is still here, or on another; on none if
    /// this iPad holds none ([`open_workspace_id`](Self::open_workspace_id)).
    ///
    /// A workspace saved by an older Atelier is backed up and upgraded first
    /// (ADR 0037): it can take a moment for a large one.
    ///
    /// Fails with [`FfiError::NoAtelier`] on a new iPad, with
    /// [`FfiError::Locked`] if the key is not in `secrets`, and with
    /// [`FfiError::Unsupported`] for what this version can't open.
    #[uniffi::constructor]
    pub fn open(
        data_folder: String,
        last_open: Option<String>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>, FfiError> {
        let core = CoreThread::start(move || {
            let mut vault = ForeignKeyVault::new(secrets);
            match open_atelier(&PathBuf::from(data_folder), &mut vault)? {
                OpenedAtelier::Ready(atelier) => opened_on(atelier, vault, workspace_id(last_open)),
                OpenedAtelier::New(_) => Err(FfiError::NoAtelier),
                OpenedAtelier::Locked(_) => Err(FfiError::Locked),
            }
        })?;
        Ok(Arc::new(Self { core }))
    }

    /// [`open`](Self::open), making an atelier with a sample workspace (see
    /// `sample`) if there is none: for the tests, and the simulator.
    #[uniffi::constructor]
    pub fn open_sample(
        data_folder: String,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>, FfiError> {
        match Self::open(data_folder.clone(), None, secrets.clone()) {
            Err(FfiError::NoAtelier) => AtelierDraft::new(data_folder, secrets)?
                .create(Some("Sample workspace".to_string()), true),
            opened => opened,
        }
    }

    /// Opens the atelier whose key `secrets` lost ([`FfiError::Locked`]),
    /// with its recovery `phrase`, and keeps the key again.
    ///
    /// Fails with [`FfiError::Phrase`] if it isn't this atelier's.
    #[uniffi::constructor]
    pub fn unlock(
        data_folder: String,
        phrase: String,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>, FfiError> {
        let phrase = RecoveryPhrase::parse(&phrase)?;
        let core = CoreThread::start(move || {
            let mut vault = ForeignKeyVault::new(secrets);
            let atelier = match open_atelier(&PathBuf::from(data_folder), &mut vault)? {
                OpenedAtelier::Ready(atelier) => atelier,
                OpenedAtelier::Locked(mut locked) => locked.unlock(&phrase, &mut vault)?,
                OpenedAtelier::New(_) => return Err(FfiError::NoAtelier),
            };
            opened_on(atelier, vault, None)
        })?;
        Ok(Arc::new(Self { core }))
    }

    /// Joins, on a new iPad, the atelier another device gave: its
    /// workspaces come with the sync.
    ///
    /// Fails with [`FfiError::Unsupported`] if there is an atelier already:
    /// see [`join_atelier`](Self::join_atelier).
    #[uniffi::constructor]
    pub fn join(
        data_folder: String,
        grant: Arc<AtelierGrant>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>, FfiError> {
        let new_atelier = new_atelier(&PathBuf::from(data_folder), secrets.clone())?;
        let (id, key) = grant.take()?;
        let core = CoreThread::start(move || {
            let mut vault = ForeignKeyVault::new(secrets);
            let atelier = new_atelier.join(id, key, &mut vault)?;
            opened_on(atelier, vault, None)
        })?;
        Ok(Arc::new(Self { core }))
    }

    /// Joins the atelier another device gave, in place of this iPad's, with
    /// the workspaces that are here. If it is the same (this iPad was removed
    /// from it), it syncs again. The app then starts the sync.
    ///
    /// The devices of the former atelier stay on it.
    pub fn join_atelier(&self, grant: Arc<AtelierGrant>) -> Result<(), FfiError> {
        let (id, key) = grant.take()?;
        self.core.run(move |state| {
            state.sync = None;
            state.workspace.save_changes()?;
            let open = state.open;
            state.show(nothing_open()?, None);
            let atelier = state.atelier.take().ok_or(FfiError::NoAtelier)?;
            let data_folder = atelier.data_folder().to_path_buf();
            let joined = atelier.join(id, key, &mut state.vault);
            // Refused, the device is still in its former atelier.
            let (atelier, refused) = match joined {
                Ok(atelier) => (atelier, None),
                Err(error) => match open_atelier(&data_folder, &mut state.vault)? {
                    OpenedAtelier::Ready(atelier) => (atelier, Some(error)),
                    _ => return Err(error.into()),
                },
            };
            state.atelier = Some(atelier);
            state.open_one(open)?;
            refused.map_or(Ok(()), |error| Err(error.into()))
        })?
    }

    /// The workspace open, `None` if this iPad holds none.
    pub fn open_workspace_id(&self) -> Result<Option<String>, FfiError> {
        self.core.run(|state| state.open.map(|id| id.0.to_string()))
    }

    /// The workspaces of the atelier, oldest first, wherever they are.
    pub fn workspaces(&self) -> Result<Vec<ListedWorkspace>, FfiError> {
        self.core.run(|state| {
            let atelier = state.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
            let mut listed = Vec::new();
            for workspace in atelier.workspaces()? {
                let is_open = state.open == Some(workspace.id);
                listed.push(ListedWorkspace {
                    id: workspace.id.0.to_string(),
                    place: match atelier.place_of(&workspace) {
                        WorkspacePlace::Here => PlaceTag::Here,
                        WorkspacePlace::Downloading => PlaceTag::Downloading,
                        WorkspacePlace::Elsewhere => PlaceTag::Elsewhere,
                        WorkspacePlace::Deleted(at) => PlaceTag::Deleted { at },
                    },
                    is_open,
                    can_offload: match &state.sync {
                        Some(run) => run.sync.can_offload(atelier, workspace.id)?,
                        None => false,
                    },
                    name: workspace.name,
                });
            }
            Ok(listed)
        })?
    }

    /// Opens the workspace `id` of the atelier, in place of the one open;
    /// `None` closes that one.
    ///
    /// Fails if it isn't on this iPad: none is open then.
    pub fn switch_to(&self, id: Option<String>) -> Result<(), FfiError> {
        let id = match id {
            Some(id) => Some(parse_workspace_id(&id)?),
            None => None,
        };
        self.core.run(move |state| state.switch_to(id))?
    }

    /// Makes an empty workspace called `name`, and opens it. It goes to the
    /// other devices by itself. Returns its id.
    pub fn create_workspace(&self, name: String) -> Result<String, FfiError> {
        self.core.run(move |state| {
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            let id = id_of(&atelier.create_workspace(&name)?)?
                .ok_or_else(|| missing("the workspace made has no id"))?;
            state.switch_to(Some(id))?;
            state.atelier_changed()?;
            Ok(id.0.to_string())
        })?
    }

    /// Frees the space the workspace `id` takes on this iPad: once another
    /// device holds all of it, it goes, and the listener hears of it.
    /// Returns whether it can be offloaded now.
    pub fn offload(&self, id: String) -> Result<bool, FfiError> {
        let id = parse_workspace_id(&id)?;
        self.core.run(move |state| {
            let atelier = state.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
            match &mut state.sync {
                Some(run) => Ok(run.sync.offload(atelier, id)?),
                None => Ok(false),
            }
        })?
    }

    /// Downloads the workspace `id` again, offloaded earlier.
    pub fn download(&self, id: String) -> Result<(), FfiError> {
        let id = parse_workspace_id(&id)?;
        self.core.run(move |state| {
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            match &mut state.sync {
                Some(run) => Ok(run.sync.download(atelier, id)?),
                None => Err(missing("the sync is off")),
            }
        })?
    }

    /// Deletes the workspace `id`, which must not be open, from every
    /// device. It can be put back for 30 days.
    pub fn delete_workspace(&self, id: String) -> Result<(), FfiError> {
        let id = parse_workspace_id(&id)?;
        self.core.run(move |state| {
            if state.open == Some(id) {
                return Err(missing("this workspace is open"));
            }
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            match &mut state.sync {
                Some(run) => run.sync.delete(atelier, id)?,
                None => atelier.delete_workspace(id, SystemTime::now())?,
            }
            Ok(())
        })?
    }

    /// Puts back the workspace `id`, deleted less than 30 days ago.
    pub fn restore_workspace(&self, id: String) -> Result<(), FfiError> {
        let id = parse_workspace_id(&id)?;
        self.core.run(move |state| {
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            atelier.restore_workspace(id)?;
            state.atelier_changed()
        })?
    }

    /// The atelier's recovery phrase, its words apart by spaces: the app asks
    /// for the person first. `None` while this iPad, which joined, hasn't
    /// received it.
    pub fn recovery_phrase(&self) -> Result<Option<String>, FfiError> {
        self.core.run(|state| {
            let atelier = state.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
            Ok(atelier.phrase()?.map(|phrase| phrase.words().join(" ")))
        })?
    }

    /// Whether `phrase` is this atelier's recovery phrase.
    ///
    /// Fails with [`FfiError::Phrase`] if a word is missing or misspelt.
    pub fn is_recovery_phrase(&self, phrase: String) -> Result<bool, FfiError> {
        let phrase = RecoveryPhrase::parse(&phrase)?;
        self.core.run(move |state| {
            let atelier = state.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
            Ok(atelier.is_phrase(&phrase)?)
        })?
    }

    /// Makes `phrase`, from [`new_recovery_phrase`], the atelier's: the
    /// former one opens nothing any more, and the other devices take the new
    /// one when they are around. The sync stops: the app starts it again.
    pub fn change_recovery_phrase(&self, phrase: String) -> Result<(), FfiError> {
        let phrase = RecoveryPhrase::parse(&phrase)?;
        self.core.run(move |state| {
            state.sync = None;
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            Ok(atelier.change_phrase(&phrase, &mut state.vault)?)
        })?
    }

    /// Whether the workspace open still waits for its first documents.
    pub fn is_waiting_for_documents(&self) -> Result<bool, FfiError> {
        self.core
            .run(|state| Ok(state.workspace.is_waiting_for_its_pages()?))?
    }
}

impl CoreState {
    /// Shows `workspace`, in place of the one open, which closes.
    fn show(&mut self, workspace: Workspace, open: Option<WorkspaceId>) {
        self.workspace = workspace;
        self.open = open;
        self.board_id = None;
        self.moving = None;
    }

    /// Opens the workspace `id` in place of the one open.
    fn switch_to(&mut self, id: Option<WorkspaceId>) -> Result<(), FfiError> {
        if id == self.open {
            return Ok(());
        }
        self.workspace.save_changes()?;
        self.show(nothing_open()?, None);
        let atelier = self.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
        if let Some(run) = &mut self.sync {
            // The background lets go of it first.
            run.sync.set_open(atelier, id)?;
        }
        if let Some(id) = id {
            let workspace = open_in(atelier, id, &mut self.vault)?;
            self.show(workspace, Some(id));
        }
        self.sync_opened()
    }

    /// Opens `wanted` if it is here, or another workspace, or none.
    fn open_one(&mut self, wanted: Option<WorkspaceId>) -> Result<(), FfiError> {
        let atelier = self.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
        let mut here: Vec<(bool, WorkspaceId)> = atelier
            .workspaces()?
            .iter()
            .filter_map(|workspace| match atelier.place_of(workspace) {
                WorkspacePlace::Here => Some((true, workspace.id)),
                WorkspacePlace::Downloading => Some((false, workspace.id)),
                WorkspacePlace::Elsewhere | WorkspacePlace::Deleted(_) => None,
            })
            .collect();
        // The one wanted, then one whose documents are here.
        here.sort_by_key(|(is_here, id)| (Some(*id) != wanted, !is_here));
        self.switch_to(here.first().map(|(_, id)| *id))
    }

    /// The atelier changed here: the other devices are told.
    pub(crate) fn atelier_changed(&mut self) -> Result<(), FfiError> {
        let atelier = self.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
        if let Some(run) = &mut self.sync {
            run.sync.atelier_changed(atelier)?;
        }
        Ok(())
    }
}

/// The atelier a new iPad is about to have in `data_folder`.
fn new_atelier(data_folder: &Path, secrets: Arc<dyn SecretStore>) -> Result<NewAtelier, FfiError> {
    match open_atelier(data_folder, &mut ForeignKeyVault::new(secrets))? {
        OpenedAtelier::New(new_atelier) => Ok(new_atelier),
        _ => Err(missing("there is an atelier on this device already")),
    }
}

/// What the core thread holds of `atelier`, opened on the workspace `wanted`
/// if it is here.
fn opened_on(
    atelier: Atelier,
    vault: ForeignKeyVault,
    wanted: Option<WorkspaceId>,
) -> Result<CoreState, FfiError> {
    let mut state = CoreState {
        workspace: nothing_open()?,
        open: None,
        atelier: Some(atelier),
        vault,
        board_id: None,
        moving: None,
        sync: None,
    };
    state.open_one(wanted)?;
    Ok(state)
}

/// Stands for the workspace while none is open: empty, never saved.
fn nothing_open() -> Result<Workspace, FfiError> {
    Ok(Workspace::open(SqlitePageStore::open_in_memory()?)?)
}

/// Opens the workspace `id` of `atelier`, upgraded first if an older Atelier
/// saved it (ADR 0037). It writes its sync copies as this device.
fn open_in(
    atelier: &mut Atelier,
    id: WorkspaceId,
    vault: &mut dyn KeyVault,
) -> Result<Workspace, FfiError> {
    let mut workspace = match atelier.open_workspace(id, vault)? {
        OpenedFolder::Unlocked(workspace) => workspace,
        OpenedFolder::NeedsUpgrade(pending) => {
            let backups = BackupFolder::new(atelier.backups_of(id));
            pending
                .upgrade(&backups, SystemTime::now())
                .map_err(|failed| FfiError::Store {
                    message: format!("the workspace could not be upgraded: {}", failed.error),
                })?
                .open()?
        }
        OpenedFolder::Newer(_) => {
            return Err(missing(
                "the workspace was saved by a newer version of Atelier",
            ));
        }
        OpenedFolder::DatabaseMissing(_) | OpenedFolder::New(_) => {
            return Err(missing("the workspace's database is missing"));
        }
        OpenedFolder::Locked(_) => return Err(FfiError::Locked),
    };
    // Refused by the vault, the one drawn for this opening is as safe (ADR
    // 0083 §3).
    let _ = workspace.use_this_device_peer_id(&mut atelier.vault(vault)?);
    // Its own name wins: renamed by an Atelier that had no keyring.
    if !workspace.name().is_empty() {
        atelier.name_workspace(id, workspace.name())?;
    }
    Ok(workspace)
}

/// The id of a workspace kept on this iPad.
fn id_of(workspace: &Workspace) -> Result<Option<WorkspaceId>, FfiError> {
    Ok(workspace
        .backup_source()?
        .map(|source| source.workspace_id()))
}

/// The workspace remembered by the app; one it wrote badly is none.
fn workspace_id(remembered: Option<String>) -> Option<WorkspaceId> {
    Uuid::parse_str(&remembered?).ok().map(WorkspaceId)
}

fn parse_workspace_id(id: &str) -> Result<WorkspaceId, FfiError> {
    Uuid::parse_str(id)
        .map(WorkspaceId)
        .map_err(|error| missing(&format!("{id} is not an id: {error}")))
}

fn missing(message: &str) -> FfiError {
    FfiError::Unsupported {
        message: message.to_string(),
    }
}
