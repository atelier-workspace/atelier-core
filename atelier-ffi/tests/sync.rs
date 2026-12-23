//! Two devices as the iPad app runs them, on this computer: one makes a
//! workspace, the other joins it with its recovery phrase, and what one
//! draws reaches the other. Bonjour is left out: each is told where the
//! other is.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atelier_core::{
    CanvasPoint, ElementId, OptionColor, Stroke, StrokeColor, StrokePoint, StrokeTool,
};
use atelier_ffi::stroke_bytes::{FRONT_LAYER, read_strokes, write_strokes};
use atelier_ffi::{
    AtelierWorkspace, FfiError, JoinListener, NewElement, NewElementKind, PairingJoin,
    PairingUpdate, ReceivedDocuments, SecretStore, SyncAnnouncement, SyncListener, SyncState,
    SyncStatus, WorkspaceJoin, phrase_words,
};

/// How long a test waits for the devices before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct MemorySecrets(Mutex<HashMap<String, Vec<u8>>>);

impl MemorySecrets {
    /// The sync secrets kept, one per workspace.
    fn sync_secrets(&self) -> Vec<Vec<u8>> {
        let kept = self.0.lock().unwrap();
        kept.iter()
            .filter(|(account, _)| account.starts_with("sync-secret-"))
            .map(|(_, secret)| secret.clone())
            .collect()
    }
}

impl SecretStore for MemorySecrets {
    fn read_secret(&self, account: String) -> Result<Option<Vec<u8>>, FfiError> {
        Ok(self.0.lock().unwrap().get(&account).cloned())
    }

    fn write_secret(&self, account: String, secret: Vec<u8>) -> Result<(), FfiError> {
        self.0.lock().unwrap().insert(account, secret);
        Ok(())
    }

    fn delete_secret(&self, account: String) -> Result<(), FfiError> {
        self.0.lock().unwrap().remove(&account);
        Ok(())
    }
}

/// What a device heard of its sync.
#[derive(Default)]
struct Heard {
    states: Mutex<Vec<SyncState>>,
    received: Mutex<Vec<ReceivedDocuments>>,
    /// The pairing requests: device id, name and code.
    requests: Mutex<Vec<(String, String, String)>>,
}

impl SyncListener for Heard {
    fn status_changed(&self, status: SyncStatus) {
        self.states.lock().unwrap().push(status.state);
    }

    fn changes_received(&self, received: ReceivedDocuments) {
        self.received.lock().unwrap().push(received);
    }

    fn pairing_requested(&self, id: String, device_name: String, code: String) {
        self.requests.lock().unwrap().push((id, device_name, code));
    }

    fn pairing_ended(&self, _id: String) {}
}

struct Woken(Mutex<Sender<()>>);

impl JoinListener for Woken {
    fn something_happened(&self) {
        let _ = self.0.lock().unwrap().send(());
    }
}

struct Device {
    workspace: Arc<AtelierWorkspace>,
    secrets: Arc<MemorySecrets>,
    heard: Arc<Heard>,
    name: &'static str,
}

impl Device {
    fn new(
        workspace: Arc<AtelierWorkspace>,
        secrets: Arc<MemorySecrets>,
        name: &'static str,
    ) -> Self {
        Device {
            workspace,
            secrets,
            heard: Arc::default(),
            name,
        }
    }

    fn start_sync(&self) -> Option<SyncAnnouncement> {
        self.workspace
            .start_sync(
                self.name.to_string(),
                self.secrets.clone(),
                self.heard.clone(),
            )
            .unwrap()
    }

    fn sees(&self, other: &SyncAnnouncement) {
        self.workspace
            .device_found(other.name.clone(), here(), other.port)
            .unwrap();
    }

    fn state(&self) -> SyncState {
        self.workspace.sync_status().unwrap().state
    }

    fn texts(&self) -> Vec<String> {
        let mut texts: Vec<String> = self
            .workspace
            .elements()
            .unwrap()
            .into_iter()
            .map(|element| element.text)
            .collect();
        texts.sort();
        texts
    }

    fn stroke_ids(&self) -> Vec<ElementId> {
        let mut ids: Vec<ElementId> = read_strokes(&self.workspace.load_strokes().unwrap())
            .unwrap()
            .iter()
            .map(|stroke| stroke.id)
            .collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    fn draw(&self) -> ElementId {
        let stroke = Stroke {
            id: ElementId::new(),
            layer: FRONT_LAYER,
            tool: StrokeTool::Pen,
            color: StrokeColor::Named(OptionColor::Red),
            width: 48,
            started_at: 787_795_300.0,
            points: (0..20)
                .map(|step| StrokePoint::new(CanvasPoint::new(step as f32 * 4.0, 900.0), step * 8))
                .collect(),
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
        };
        let id = stroke.id;
        self.workspace
            .apply_change(write_strokes([&stroke]), Vec::new())
            .unwrap();
        id
    }

    fn add(&self, kind: NewElementKind, text: &str) -> String {
        self.workspace
            .add_element(NewElement {
                kind,
                text: text.to_string(),
                centre_x: 2000.0,
                centre_y: 2000.0,
                width: 0.0,
                height: 0.0,
                form: 0,
                color: 0,
                document_id: String::new(),
            })
            .unwrap()
            .id
    }
}

/// This computer, as Bonjour gives it.
fn here() -> Vec<String> {
    vec!["127.0.0.1".to_string()]
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn folder_in(temporary: &Path, name: &str) -> String {
    temporary.join(name).to_string_lossy().to_string()
}

/// Looks for the workspace of `phrase`, told where `mac` is.
fn join(
    temporary: &Path,
    phrase: &str,
    mac: &SyncAnnouncement,
) -> (Arc<WorkspaceJoin>, Arc<MemorySecrets>, Receiver<()>) {
    let secrets = Arc::new(MemorySecrets::default());
    let (sender, woken) = channel();
    let join = WorkspaceJoin::search(
        folder_in(temporary, "iPad"),
        phrase.to_string(),
        Vec::new(),
        secrets.clone(),
        Arc::new(Woken(Mutex::new(sender))),
    )
    .unwrap();
    join.device_found(mac.name.clone(), here(), mac.port);
    (join, secrets, woken)
}

/// A Mac with the sample workspace, and an iPad that joined it: both
/// connected, their welcome board open.
fn mac_and_ipad(temporary: &Path) -> (Device, Device) {
    let secrets = Arc::new(MemorySecrets::default());
    let workspace =
        AtelierWorkspace::open_sample(folder_in(temporary, "Mac"), secrets.clone()).unwrap();
    let phrase = workspace.new_recovery_phrase().unwrap().unwrap();
    let mac = Device::new(workspace, secrets, "MacBook");
    let mac_announced = mac.start_sync().unwrap();

    let (join, secrets, woken) = join(temporary, &phrase, &mac_announced);
    // The Mac sees it too: whichever has the smaller id dials.
    mac.sees(&join.announcement());
    let workspace = loop {
        woken.recv_timeout(PATIENCE).expect("the Mac answered");
        if let Some(workspace) = join.open_if_found().unwrap() {
            break workspace;
        }
    };
    let ipad = Device::new(workspace, secrets, "iPad");
    assert!(ipad.workspace.is_waiting_for_documents().unwrap());
    connect(&mac, &mac_announced, &ipad);
    until("the documents arrive", || {
        !ipad.workspace.is_waiting_for_documents().unwrap()
    });

    let board = mac
        .workspace
        .boards()
        .unwrap()
        .into_iter()
        .find(|board| board.title == "Welcome board")
        .unwrap();
    for device in [&mac, &ipad] {
        device.workspace.open_whiteboard(board.id.clone()).unwrap();
    }
    (mac, ipad)
}

/// Starts the iPad's sync, and tells each where the other is.
fn connect(mac: &Device, mac_announced: &SyncAnnouncement, ipad: &Device) {
    let ipad_announced = ipad.start_sync().unwrap();
    mac.sees(&ipad_announced);
    ipad.sees(mac_announced);
    until("they connect", || {
        mac.state() == SyncState::Synced && ipad.state() == SyncState::Synced
    });
}

#[test]
fn a_joined_board_is_the_same_and_changes_go_both_ways() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    assert_eq!(ipad.texts(), mac.texts());
    assert_eq!(ipad.stroke_ids(), mac.stroke_ids());

    // From the iPad: a Pencil stroke, a sticky note, a shape.
    let stroke = ipad.draw();
    ipad.add(NewElementKind::StickyNote, "Buy seeds");
    ipad.add(NewElementKind::Shape, "Greenhouse");
    until("the Mac has them", || {
        mac.stroke_ids().contains(&stroke)
            && ["Buy seeds", "Greenhouse"]
                .iter()
                .all(|text| mac.texts().contains(&text.to_string()))
    });

    // From the Mac; the iPad's app is told its board changed.
    ipad.heard.received.lock().unwrap().clear();
    let stroke = mac.draw();
    mac.add(NewElementKind::StickyNote, "Water the beans");
    until("the iPad has them", || {
        ipad.stroke_ids().contains(&stroke) && ipad.texts().contains(&"Water the beans".to_string())
    });
    assert!(
        ipad.heard
            .received
            .lock()
            .unwrap()
            .iter()
            .any(|received| received.open_board_changed)
    );
    assert_eq!(ipad.texts(), mac.texts());
    assert_eq!(ipad.stroke_ids(), mac.stroke_ids());
}

#[test]
fn what_changed_while_the_ipad_was_asleep_is_caught_up() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    ipad.workspace.stop_sync().unwrap();
    assert_eq!(ipad.state(), SyncState::Off);
    until("the Mac sees it leave", || {
        mac.state() == SyncState::Looking
    });

    let on_the_mac = mac.draw();
    let on_the_ipad = ipad.draw();
    // The Mac's service goes on, found again where it was.
    let mac_announced = mac.start_sync().unwrap();
    connect(&mac, &mac_announced, &ipad);
    for device in [&mac, &ipad] {
        until("both strokes are there", || {
            let ids = device.stroke_ids();
            ids.contains(&on_the_mac) && ids.contains(&on_the_ipad)
        });
    }
}

#[test]
fn a_drag_is_not_disturbed_and_the_changes_come_after_it() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    let note = ipad.add(NewElementKind::StickyNote, "Dragged");
    until("the Mac has the note", || {
        mac.texts().contains(&"Dragged".to_string())
    });

    ipad.workspace.begin_move(vec![note.clone()]).unwrap();
    ipad.workspace
        .move_elements(vec![note.clone()], 100.0, 0.0)
        .unwrap();
    mac.add(NewElementKind::StickyNote, "Meanwhile");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ipad.texts().contains(&"Meanwhile".to_string()));

    ipad.workspace.end_move().unwrap();
    until("the iPad catches up", || {
        ipad.texts().contains(&"Meanwhile".to_string())
    });
    let place = |device: &Device| {
        let elements = device.workspace.elements().unwrap();
        let note = elements.iter().find(|element| element.id == note).unwrap();
        note.frame.clone()
    };
    until("the Mac has the move", || place(&mac) == place(&ipad));
}

#[test]
fn each_device_knows_the_others_name() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    let sees = |device: &Device, name: &str| {
        let status = device.workspace.sync_status().unwrap();
        status
            .devices
            .iter()
            .any(|other| other.name == name && other.is_connected && !other.is_this_device)
    };
    until("the names arrive", || {
        sees(&mac, "iPad") && sees(&ipad, "MacBook")
    });
    assert!(
        ipad.heard
            .states
            .lock()
            .unwrap()
            .contains(&SyncState::Synced)
    );
}

#[test]
fn a_workspace_already_on_the_device_is_not_joined_twice() {
    let temporary = tempfile::tempdir().unwrap();
    let here = folder_in(temporary.path(), "Home");
    let secrets = Arc::new(MemorySecrets::default());
    let workspace = AtelierWorkspace::open(here.clone(), secrets.clone()).unwrap();
    let phrase = workspace.new_recovery_phrase().unwrap().unwrap();
    let (sender, _woken) = channel();

    let refused = WorkspaceJoin::search(
        folder_in(temporary.path(), "Again"),
        phrase,
        vec![here.clone()],
        secrets,
        Arc::new(Woken(Mutex::new(sender))),
    );

    assert!(matches!(refused, Err(FfiError::AlreadyHere { folder }) if folder == here));
}

#[test]
fn a_misspelt_phrase_is_told_apart_and_leaves_the_folder_empty() {
    let temporary = tempfile::tempdir().unwrap();
    let folder = folder_in(temporary.path(), "iPad");
    let (sender, _woken) = channel();
    let refused = WorkspaceJoin::search(
        folder.clone(),
        "garden tomato".to_string(),
        Vec::new(),
        Arc::new(MemorySecrets::default()),
        Arc::new(Woken(Mutex::new(sender))),
    );
    assert!(matches!(refused, Err(FfiError::Phrase { .. })));
    let made = AtelierWorkspace::open(folder, Arc::new(MemorySecrets::default())).unwrap();
    assert!(made.new_recovery_phrase().unwrap().is_some());
}

#[test]
fn a_lost_key_comes_back_with_the_phrase() {
    let temporary = tempfile::tempdir().unwrap();
    let folder = folder_in(temporary.path(), "iPad");
    let made =
        AtelierWorkspace::open_sample(folder.clone(), Arc::new(MemorySecrets::default())).unwrap();
    let phrase = made.new_recovery_phrase().unwrap().unwrap();
    drop(made);

    let secrets = Arc::new(MemorySecrets::default());
    let locked = AtelierWorkspace::open(folder.clone(), secrets.clone());
    assert!(matches!(locked, Err(FfiError::Locked)));
    let another = atelier_core::RecoveryPhrase::generate().unwrap();
    let wrong = AtelierWorkspace::unlock(
        folder.clone(),
        another.to_text().to_string(),
        secrets.clone(),
    );
    assert!(matches!(wrong, Err(FfiError::Phrase { .. })));

    let unlocked = AtelierWorkspace::unlock(folder.clone(), phrase, secrets.clone()).unwrap();
    assert!(!unlocked.tree().unwrap().is_empty());
    drop(unlocked);
    // The key is kept again.
    AtelierWorkspace::open(folder, secrets).unwrap();
}

#[test]
fn a_word_is_offered_from_its_first_letters() {
    assert_eq!(phrase_words("Gard".to_string(), 3), ["garden"]);
    assert_eq!(phrase_words("a".to_string(), 3).len(), 3);
}

/// An iPad keeping its keys in `secrets`, told where the Mac is, that asked
/// it for the workspace and was allowed.
fn paired(
    mac: &Device,
    mac_announced: &SyncAnnouncement,
    secrets: Arc<MemorySecrets>,
) -> Arc<PairingJoin> {
    let (sender, _woken) = channel();
    let pairing = PairingJoin::start(secrets.clone(), Arc::new(Woken(Mutex::new(sender)))).unwrap();
    pairing.device_found(mac_announced.name.clone(), here(), mac_announced.port);
    let id = loop_until(&pairing, |update| match update {
        PairingUpdate::Found { id, .. } => Some(id),
        _ => None,
    });
    pairing.ask(id, "iPad".to_string());
    let code = loop_until(&pairing, |update| match update {
        PairingUpdate::Code { code } => Some(code),
        _ => None,
    });
    until("the Mac is asked", || {
        !mac.heard.requests.lock().unwrap().is_empty()
    });
    let (request, name, shown) = mac.heard.requests.lock().unwrap().remove(0);
    assert_eq!((name.as_str(), shown), ("iPad", code));
    mac.workspace.answer_pairing(request, true).unwrap();
    loop_until(&pairing, |update| {
        (update == PairingUpdate::Allowed).then_some(())
    });
    pairing
}

/// The first update `wanted` makes something of.
fn loop_until<Found>(
    pairing: &PairingJoin,
    wanted: impl Fn(PairingUpdate) -> Option<Found>,
) -> Found {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < PATIENCE, "the pairing went nowhere");
        match pairing.next_update() {
            Some(update) => {
                if let Some(found) = wanted(update) {
                    return found;
                }
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[test]
fn a_paired_ipad_gets_the_documents_without_the_phrase() {
    let temporary = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let workspace =
        AtelierWorkspace::open_sample(folder_in(temporary.path(), "Mac"), secrets.clone()).unwrap();
    let mac = Device::new(workspace, secrets, "MacBook");
    let mac_announced = mac.start_sync().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let pairing = paired(&mac, &mac_announced, secrets.clone());

    let workspace = pairing
        .confirm(folder_in(temporary.path(), "iPad"), Vec::new())
        .unwrap();
    let ipad = Device::new(workspace, secrets, "iPad");
    connect(&mac, &mac_announced, &ipad);

    until("the documents arrive", || {
        !ipad.workspace.is_waiting_for_documents().unwrap()
    });
    assert_eq!(
        ipad.workspace.tree().unwrap().len(),
        mac.workspace.tree().unwrap().len()
    );
}

#[test]
fn a_paired_device_that_holds_the_workspace_syncs_again_as_a_new_one() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    let mac_announced = mac.start_sync().unwrap();
    let earlier = ipad.secrets.sync_secrets();
    let pairing = paired(&mac, &mac_announced, ipad.secrets.clone());

    pairing.rejoin(ipad.workspace.clone()).unwrap();

    assert_ne!(ipad.secrets.sync_secrets(), earlier);
    connect(&mac, &mac_announced, &ipad);
    assert!(!ipad.workspace.tree().unwrap().is_empty());
}

/// The names `device` lists, sorted.
fn device_names(device: &Device) -> Vec<String> {
    let status = device.workspace.sync_status().unwrap();
    let mut names: Vec<String> = status.devices.into_iter().map(|d| d.name).collect();
    names.sort();
    names
}

fn id_of(device: &Device, name: &str) -> String {
    let status = device.workspace.sync_status().unwrap();
    let listed = status.devices.into_iter().find(|d| d.name == name);
    listed.expect("the device is listed").id
}

#[test]
fn a_device_renamed_here_is_renamed_there() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    until("the iPad is listed", || {
        device_names(&mac) == ["MacBook", "iPad"]
    });

    ipad.workspace
        .rename_sync_device(id_of(&ipad, "iPad"), "Studio iPad".to_string())
        .unwrap();

    until("the Mac has the new name", || {
        device_names(&mac) == ["MacBook", "Studio iPad"]
    });
}

#[test]
fn a_device_removed_here_stops_syncing_and_leaves_the_list() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    until("the iPad is listed", || {
        device_names(&mac) == ["MacBook", "iPad"]
    });

    mac.workspace
        .remove_sync_device(id_of(&mac, "iPad"))
        .unwrap();

    assert_eq!(device_names(&mac), ["MacBook"]);
    until("the iPad is told", || ipad.state() == SyncState::Removed);
}

#[test]
fn a_device_cannot_remove_itself_nor_a_device_it_does_not_list() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, _ipad) = mac_and_ipad(temporary.path());

    let itself = mac.workspace.remove_sync_device(id_of(&mac, "MacBook"));
    let unknown = mac.workspace.remove_sync_device("nobody".to_string());

    assert!(matches!(itself, Err(FfiError::Unsupported { .. })));
    assert!(matches!(unknown, Err(FfiError::Unsupported { .. })));
}

#[test]
fn what_both_sides_changed_while_apart_is_merged_when_the_device_returns() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    let mac_announced = mac.start_sync().unwrap();
    connect(&mac, &mac_announced, &ipad);
    let board = mac.workspace.boards().unwrap()[0].id.clone();
    mac.workspace.open_whiteboard(board.clone()).unwrap();
    ipad.workspace.open_whiteboard(board.clone()).unwrap();
    let both = mac.add(NewElementKind::Text, "written by both");
    let deleted = mac.add(NewElementKind::Text, "deleted on the Mac");
    until("the iPad has them", || {
        ipad.texts().contains(&"deleted on the Mac".to_string())
    });

    mac.workspace
        .remove_sync_device(id_of(&mac, "iPad"))
        .unwrap();
    until("the iPad is told", || ipad.state() == SyncState::Removed);
    mac.add(NewElementKind::Text, "new on the Mac");
    ipad.add(NewElementKind::Text, "new on the iPad");
    mac.workspace
        .set_text(both.clone(), "the Mac's words".to_string())
        .unwrap();
    ipad.workspace
        .set_text(both, "the iPad's words".to_string())
        .unwrap();
    mac.workspace.remove(vec![deleted.clone()]).unwrap();
    ipad.workspace
        .set_text(deleted, "edited on the iPad".to_string())
        .unwrap();
    ipad.workspace
        .create_whiteboard("Made apart".to_string())
        .unwrap();
    assert!(!mac.texts().contains(&"new on the iPad".to_string()));

    let pairing = paired(&mac, &mac_announced, ipad.secrets.clone());
    pairing.rejoin(ipad.workspace.clone()).unwrap();
    connect(&mac, &mac_announced, &ipad);
    until("both converge", || mac.texts() == ipad.texts());
    std::thread::sleep(Duration::from_secs(1));

    assert_eq!(mac.texts(), ipad.texts());
    assert!(mac.texts().contains(&"new on the Mac".to_string()));
    assert!(mac.texts().contains(&"new on the iPad".to_string()));
    // The same element changed on both: one whole version wins.
    let kept = |words: &str| mac.texts().contains(&words.to_string());
    assert!(kept("the Mac's words") != kept("the iPad's words"));
    // Deleted on one side, changed on the other: the deletion wins.
    assert!(!kept("deleted on the Mac") && !kept("edited on the iPad"));
    let titles: Vec<String> = mac
        .workspace
        .tree()
        .unwrap()
        .into_iter()
        .map(|e| e.title)
        .collect();
    assert!(titles.contains(&"Made apart".to_string()), "{titles:?}");
}
