//! Two devices as the iPad app runs them, on this computer: one makes a
//! workspace, the other joins it with its recovery phrase, and what one
//! draws reaches the other. Bonjour is left out: each is told where the
//! other is.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atelier_core::{
    CanvasPoint, ElementId, OptionColor, Stroke, StrokeColor, StrokePoint, StrokeTool,
};
use atelier_ffi::stroke_bytes::{FRONT_LAYER, read_strokes, write_strokes};
use atelier_ffi::{
    AtelierDraft, AtelierGrant, AtelierJoin, AtelierWorkspace, FfiError, JoinListener,
    ListedWorkspace, NewElement, NewElementKind, PairingJoin, PairingUpdate, PlaceTag,
    ReceivedDocuments, SecretStore, SyncAnnouncement, SyncListener, SyncState, SyncStatus,
    new_recovery_phrase, phrase_words,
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
    offloads: Mutex<Vec<(String, bool)>>,
    kept_as: Mutex<Vec<String>>,
    new_phrases: Mutex<usize>,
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

    fn atelier_changed(&self) {}

    fn offload_ended(&self, id: String, done: bool) {
        self.offloads.lock().unwrap().push((id, done));
    }

    fn changes_kept_as(&self, name: String) {
        self.kept_as.lock().unwrap().push(name);
    }

    fn phrase_changed(&self) {
        *self.new_phrases.lock().unwrap() += 1;
    }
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
            .start_sync(self.name.to_string(), self.heard.clone())
            .unwrap()
    }

    fn sees(&self, other: &SyncAnnouncement) {
        self.workspace
            .device_found(other.name.clone(), here(), other.port)
            .unwrap();
    }

    /// The workspace called `name`, as this device lists it.
    fn listed(&self, name: &str) -> Option<ListedWorkspace> {
        let workspaces = self.workspace.workspaces().unwrap();
        workspaces.into_iter().find(|listed| listed.name == name)
    }

    fn has(&self, name: &str, place: PlaceTag) -> bool {
        self.listed(name)
            .is_some_and(|listed| listed.place == place)
    }

    fn open(&self, name: &str) {
        let id = self.listed(name).unwrap().id;
        self.workspace.switch_to(Some(id)).unwrap();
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

const SAMPLE: &str = "Sample workspace";

/// A Mac whose atelier has the sample workspace, syncing.
fn mac_alone(temporary: &Path) -> (Device, SyncAnnouncement) {
    let secrets = Arc::new(MemorySecrets::default());
    let workspace =
        AtelierWorkspace::open_sample(folder_in(temporary, "Mac"), secrets.clone()).unwrap();
    let mac = Device::new(workspace, secrets, "MacBook");
    let announced = mac.start_sync().unwrap();
    (mac, announced)
}

/// What the phrase of `mac`'s atelier gives once it answered.
fn found_with_the_phrase(mac: &Device, mac_announced: &SyncAnnouncement) -> Arc<AtelierGrant> {
    let phrase = mac.workspace.recovery_phrase().unwrap().unwrap();
    let (sender, woken) = channel();
    let join = AtelierJoin::search(phrase, Arc::new(Woken(Mutex::new(sender)))).unwrap();
    join.device_found(mac_announced.name.clone(), here(), mac_announced.port);
    // The Mac sees it too: whichever has the smaller id dials.
    mac.sees(&join.announcement());
    loop {
        woken.recv_timeout(PATIENCE).expect("the Mac answered");
        if let Some(grant) = join.grant_if_found() {
            return grant;
        }
    }
}

/// A Mac with the sample workspace, and an iPad that joined its atelier:
/// both connected, their welcome board open.
fn mac_and_ipad(temporary: &Path) -> (Device, Device) {
    let (mac, mac_announced) = mac_alone(temporary);
    let grant = found_with_the_phrase(&mac, &mac_announced);
    let secrets = Arc::new(MemorySecrets::default());
    let workspace =
        AtelierWorkspace::join(folder_in(temporary, "iPad"), grant, secrets.clone()).unwrap();
    let ipad = Device::new(workspace, secrets, "iPad");
    assert_eq!(ipad.workspace.open_workspace_id().unwrap(), None);
    connect(&mac, &mac_announced, &ipad);
    until("the documents arrive", || ipad.has(SAMPLE, PlaceTag::Here));
    ipad.open(SAMPLE);
    open_welcome_board(&mac, &ipad);
    (mac, ipad)
}

fn open_welcome_board(mac: &Device, ipad: &Device) {
    let board = mac
        .workspace
        .boards()
        .unwrap()
        .into_iter()
        .find(|board| board.title == "Welcome board")
        .unwrap();
    for device in [mac, ipad] {
        device.workspace.open_whiteboard(board.id.clone()).unwrap();
    }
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
fn a_misspelt_phrase_is_told_apart() {
    let (sender, _woken) = channel();
    let refused = AtelierJoin::search(
        "garden tomato".to_string(),
        Arc::new(Woken(Mutex::new(sender))),
    );
    assert!(matches!(refused, Err(FfiError::Phrase { .. })));
}

#[test]
fn a_lost_key_comes_back_with_the_phrase() {
    let temporary = tempfile::tempdir().unwrap();
    let folder = folder_in(temporary.path(), "iPad");
    let made =
        AtelierWorkspace::open_sample(folder.clone(), Arc::new(MemorySecrets::default())).unwrap();
    let phrase = made.recovery_phrase().unwrap().unwrap();
    assert!(made.is_recovery_phrase(phrase.clone()).unwrap());
    drop(made);

    let secrets = Arc::new(MemorySecrets::default());
    let locked = AtelierWorkspace::open(folder.clone(), None, secrets.clone());
    assert!(matches!(locked, Err(FfiError::Locked)));
    let another = atelier_core::RecoveryPhrase::generate().unwrap();
    let another = another.to_text().to_string();
    let wrong = AtelierWorkspace::unlock(folder.clone(), another.clone(), secrets.clone());
    assert!(matches!(wrong, Err(FfiError::Phrase { .. })));

    let unlocked = AtelierWorkspace::unlock(folder.clone(), phrase, secrets.clone()).unwrap();
    assert!(!unlocked.tree().unwrap().is_empty());
    assert!(!unlocked.is_recovery_phrase(another).unwrap());
    drop(unlocked);
    // The key is kept again.
    AtelierWorkspace::open(folder, None, secrets).unwrap();
}

#[test]
fn a_word_is_offered_from_its_first_letters() {
    assert_eq!(phrase_words("Gard".to_string(), 3), ["garden"]);
    assert_eq!(phrase_words("a".to_string(), 3).len(), 3);
}

/// What the Mac gives an iPad, told where it is, that asked it for its
/// atelier and was allowed.
fn paired(mac: &Device, mac_announced: &SyncAnnouncement) -> Arc<AtelierGrant> {
    let (sender, _woken) = channel();
    let pairing = PairingJoin::start(Arc::new(Woken(Mutex::new(sender)))).unwrap();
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
    pairing.grant().unwrap()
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
    let (mac, mac_announced) = mac_alone(temporary.path());
    let grant = paired(&mac, &mac_announced);

    let secrets = Arc::new(MemorySecrets::default());
    let folder = folder_in(temporary.path(), "iPad");
    let workspace = AtelierWorkspace::join(folder, grant, secrets.clone()).unwrap();
    let ipad = Device::new(workspace, secrets, "iPad");
    connect(&mac, &mac_announced, &ipad);

    until("the documents arrive", || ipad.has(SAMPLE, PlaceTag::Here));
    ipad.open(SAMPLE);
    assert_eq!(
        ipad.workspace.tree().unwrap().len(),
        mac.workspace.tree().unwrap().len()
    );
    // It can show the phrase it never typed.
    assert_eq!(
        ipad.workspace.recovery_phrase().unwrap(),
        mac.workspace.recovery_phrase().unwrap()
    );
}

#[test]
fn an_ipad_with_its_own_atelier_joins_with_its_workspaces() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, mac_announced) = mac_alone(temporary.path());
    let secrets = Arc::new(MemorySecrets::default());
    let draft = AtelierDraft::new(folder_in(temporary.path(), "iPad"), secrets.clone()).unwrap();
    let workspace = draft.create(Some("Sketches".to_string()), false).unwrap();
    workspace.create_whiteboard("Boat".to_string()).unwrap();
    let ipad = Device::new(workspace, secrets, "iPad");

    ipad.workspace
        .join_atelier(paired(&mac, &mac_announced))
        .unwrap();
    assert!(ipad.listed("Sketches").unwrap().is_open);
    connect(&mac, &mac_announced, &ipad);

    until("each has the other's", || {
        mac.has("Sketches", PlaceTag::Here) && ipad.has(SAMPLE, PlaceTag::Here)
    });
    mac.open("Sketches");
    assert_eq!(mac.workspace.boards().unwrap()[0].title, "Boat");
}

#[test]
fn a_workspace_is_made_offloaded_downloaded_and_deleted_from_the_ipad() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());

    let id = ipad
        .workspace
        .create_workspace("Travel".to_string())
        .unwrap();
    ipad.workspace
        .create_whiteboard("Kyoto".to_string())
        .unwrap();
    until("the Mac has it", || mac.has("Travel", PlaceTag::Here));
    assert!(!ipad.workspace.offload(id.clone()).unwrap(), "it is open");

    ipad.open(SAMPLE);
    until("it can be offloaded", || {
        ipad.workspace.offload(id.clone()).unwrap()
    });
    until("it is gone", || ipad.has("Travel", PlaceTag::Elsewhere));
    assert_eq!(*ipad.heard.offloads.lock().unwrap(), [(id.clone(), true)]);

    ipad.workspace.download(id.clone()).unwrap();
    until("it is back", || ipad.has("Travel", PlaceTag::Here));
    ipad.open("Travel");
    assert_eq!(ipad.workspace.boards().unwrap()[0].title, "Kyoto");

    ipad.open(SAMPLE);
    ipad.workspace.delete_workspace(id.clone()).unwrap();
    let is_deleted = |device: &Device| {
        let listed = device.listed("Travel").unwrap();
        matches!(listed.place, PlaceTag::Deleted { .. })
    };
    until("the Mac deleted it", || is_deleted(&mac));
    ipad.workspace.restore_workspace(id).unwrap();
    until("the Mac has it again", || mac.has("Travel", PlaceTag::Here));
    assert!(ipad.heard.kept_as.lock().unwrap().is_empty());
}

#[test]
fn a_removed_device_joins_again_as_a_new_one() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    let mac_announced = mac.start_sync().unwrap();
    let earlier = ipad.secrets.sync_secrets();
    let grant = paired(&mac, &mac_announced);

    ipad.workspace.join_atelier(grant).unwrap();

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

    ipad.workspace
        .join_atelier(paired(&mac, &mac_announced))
        .unwrap();
    ipad.open(SAMPLE);
    ipad.workspace.open_whiteboard(board.clone()).unwrap();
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

#[test]
fn a_phrase_changed_on_one_device_reaches_the_other() {
    let temporary = tempfile::tempdir().unwrap();
    let (mac, ipad) = mac_and_ipad(temporary.path());
    let phrase = new_recovery_phrase().unwrap();
    mac.workspace
        .change_recovery_phrase(phrase.clone())
        .unwrap();
    let announced = mac.start_sync().unwrap();
    mac.sees(&ipad.start_sync().unwrap());
    ipad.sees(&announced);
    until("the iPad takes the new phrase", || {
        *ipad.heard.new_phrases.lock().unwrap() == 1
    });
    let shown = ipad.workspace.recovery_phrase().unwrap();
    assert_eq!(shown, Some(phrase));

    // The workspace open stayed open, and both sync again.
    connect(&mac, &announced, &ipad);
    let drawn = mac.draw();
    until("the drawing arrives", || ipad.stroke_ids().contains(&drawn));
}
