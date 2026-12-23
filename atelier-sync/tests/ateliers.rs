//! Two devices of one atelier, each with its folders on disk, connected over
//! a real iroh connection on this computer (ADR 0110).

use std::time::{Duration, Instant};

use atelier_core::{
    Atelier, KeyVault, MemoryKeyVault, OpenedAtelier, OpenedFolder, RecoveryPhrase, Workspace,
    WorkspaceId, WorkspacePlace, open_atelier,
};
use atelier_sync::{AtelierEvent, AtelierSync};

/// How long a test waits for the devices before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// A device: its data folder, its keychain, its atelier and what it has
/// open.
struct Device {
    data: tempfile::TempDir,
    vault: MemoryKeyVault,
    name: &'static str,
    atelier: Option<Atelier>,
    sync: Option<AtelierSync>,
    open: Option<Workspace>,
    removed: bool,
    /// What happened to workspaces, in order.
    heard: Vec<String>,
}

fn id_of(workspace: &Workspace) -> WorkspaceId {
    workspace.backup_source().unwrap().unwrap().workspace_id()
}

impl Device {
    /// A device with an atelier of its own, without workspaces.
    fn with_new_atelier(name: &'static str) -> Self {
        let mut device = Self::empty(name);
        let OpenedAtelier::New(mut new) =
            open_atelier(device.data.path(), &mut device.vault).unwrap()
        else {
            panic!("an empty folder has no atelier");
        };
        device.atelier = Some(new.create(&mut device.vault).unwrap());
        device
    }

    fn empty(name: &'static str) -> Self {
        Device {
            data: tempfile::tempdir().unwrap(),
            vault: MemoryKeyVault::default(),
            name,
            atelier: None,
            sync: None,
            open: None,
            removed: false,
            heard: Vec::new(),
        }
    }

    fn atelier(&mut self) -> &mut Atelier {
        self.atelier.as_mut().unwrap()
    }

    /// Joins the atelier of `other`, as pairing gives it.
    fn join(&mut self, other: &Device) {
        self.sync = None;
        self.open = None;
        self.removed = false;
        let given = other.atelier.as_ref().unwrap().keyring().key_to_give();
        let (id, key) = given.unwrap().unwrap();
        let joined = match self.atelier.take() {
            Some(atelier) => atelier.join(id, key, &mut self.vault).unwrap(),
            None => match open_atelier(self.data.path(), &mut self.vault).unwrap() {
                OpenedAtelier::New(new) => new.join(id, key, &mut self.vault).unwrap(),
                other => panic!("expected no atelier, got {other:?}"),
            },
        };
        self.atelier = Some(joined);
    }

    /// A workspace with one page, closed.
    fn add_workspace(&mut self, name: &str, page: &str) -> WorkspaceId {
        let mut workspace = self.atelier().create_workspace(name).unwrap();
        workspace.create_page(page);
        workspace.save_changes().unwrap();
        id_of(&workspace)
    }

    fn open(&mut self, id: WorkspaceId) {
        self.open = None;
        let atelier = self.atelier.as_mut().unwrap();
        if let Some(sync) = &mut self.sync {
            sync.set_open(atelier, Some(id)).unwrap();
        }
        let OpenedFolder::Unlocked(workspace) =
            atelier.open_workspace(id, &mut self.vault).unwrap()
        else {
            panic!("the keyring has its key");
        };
        self.open = Some(workspace);
    }

    fn start(&mut self) {
        let sync = AtelierSync::start(
            self.atelier.as_mut().unwrap(),
            self.open.as_ref(),
            self.name,
            &mut self.vault,
            false,
            || {},
        );
        self.sync = Some(sync.unwrap());
    }

    fn pump(&mut self) {
        let (Some(sync), Some(atelier)) = (&mut self.sync, &mut self.atelier) else {
            return;
        };
        while let Some(event) = sync.next_event(atelier, self.open.as_mut()) {
            match event {
                AtelierEvent::Removed => self.removed = true,
                AtelierEvent::Offloaded(_) => self.heard.push("offloaded".to_string()),
                AtelierEvent::OffloadStopped(_) => self.heard.push("stopped".to_string()),
                AtelierEvent::KeptAsNew(_, name) => self.heard.push(name),
                AtelierEvent::NewKey(new_key) => {
                    self.heard.push("new phrase".to_string());
                    self.sync = None;
                    let atelier = self.atelier.as_mut().unwrap();
                    atelier.take_new_key(&new_key, &mut self.vault).unwrap();
                    self.start();
                    return;
                }
                AtelierEvent::Failed(error) => panic!("{}: {error}", self.name),
                _ => {}
            }
        }
    }

    /// The names of the workspaces this device lists and holds with pages.
    fn held(&mut self) -> Vec<String> {
        let this_device = self.sync.as_ref().unwrap().this_device();
        let mut names: Vec<String> = self
            .atelier()
            .workspaces()
            .unwrap()
            .into_iter()
            .filter(|workspace| workspace.devices.get(&this_device) == Some(&true))
            .map(|workspace| workspace.name)
            .collect();
        names.sort();
        names
    }

    fn has_page(&self, title: &str) -> bool {
        self.open.as_ref().is_some_and(|workspace| {
            workspace
                .root_documents()
                .iter()
                .any(|id| workspace.shown_title(*id) == Some(title))
        })
    }
}

impl Device {
    /// Changes the atelier's phrase, as the app does: the sync stops, then
    /// starts again.
    fn change_phrase(&mut self) -> RecoveryPhrase {
        let phrase = RecoveryPhrase::generate().unwrap();
        self.sync = None;
        let atelier = self.atelier.as_mut().unwrap();
        atelier.change_phrase(&phrase, &mut self.vault).unwrap();
        self.start();
        phrase
    }

    fn has_phrase(&mut self, phrase: &RecoveryPhrase) -> bool {
        self.atelier().is_phrase(phrase).unwrap()
    }
}

/// Pumps both devices for a second: long enough for what must not happen.
fn a_second(mac: &mut Device, ipad: &mut Device) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        mac.pump();
        ipad.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn connect(mac: &Device, ipad: &Device) {
    let address = ipad.sync.as_ref().unwrap().address().unwrap();
    let mac = mac.sync.as_ref().unwrap();
    mac.service().unwrap().connect(&address);
}

fn until(
    mac: &mut Device,
    ipad: &mut Device,
    what: &str,
    done: impl Fn(&mut Device, &mut Device) -> bool,
) {
    let start = Instant::now();
    while !done(mac, ipad) {
        assert!(
            start.elapsed() < PATIENCE,
            "never happened: {what}; the Mac holds {:?}, the iPad {:?}",
            mac.held(),
            ipad.held()
        );
        mac.pump();
        ipad.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A Mac whose atelier has "Home" and "Work", and an iPad that joined it:
/// both hold everything, nothing is open.
fn two_devices() -> (Device, Device) {
    let mut mac = Device::with_new_atelier("Mac");
    mac.add_workspace("Home", "Groceries");
    mac.add_workspace("Work", "Meeting");
    let mut ipad = Device::empty("iPad");
    ipad.join(&mac);
    mac.start();
    ipad.start();
    connect(&mac, &ipad);
    until(&mut mac, &mut ipad, "the iPad downloads all", |_, ipad| {
        ipad.held() == ["Home", "Work"]
    });
    (mac, ipad)
}

#[test]
fn a_device_that_joins_downloads_every_workspace() {
    let (mut mac, mut ipad) = two_devices();
    let names: Vec<String> = ipad
        .atelier()
        .keyring()
        .sync_devices()
        .unwrap()
        .into_iter()
        .map(|device| device.name)
        .collect();
    assert_eq!(names, ["iPad", "Mac"]);
    let work = ipad.atelier().workspaces().unwrap()[1].id;
    ipad.open(work);
    assert!(ipad.has_page("Meeting"));
    // The Mac knows the iPad holds them too.
    until(&mut mac, &mut ipad, "the Mac hears of it", |mac, _| {
        let workspaces = mac.atelier().workspaces().unwrap();
        workspaces
            .iter()
            .all(|workspace| workspace.devices.len() == 2)
    });
}

#[test]
fn a_change_reaches_a_workspace_that_is_not_open_there() {
    let (mut mac, mut ipad) = two_devices();
    let home = mac.atelier().workspaces().unwrap()[0].id;
    mac.open(home);
    let open = mac.open.as_mut().unwrap();
    open.create_page("Holidays");
    open.save_changes().unwrap();
    mac.sync.as_ref().unwrap().changes_saved();

    // The iPad has nothing open: it goes there in the background.
    let start = Instant::now();
    loop {
        mac.pump();
        ipad.pump();
        ipad.open(home);
        if ipad.has_page("Holidays") {
            break;
        }
        ipad.open = None;
        let atelier = ipad.atelier.as_mut().unwrap();
        ipad.sync.as_mut().unwrap().set_open(atelier, None).unwrap();
        assert!(start.elapsed() < PATIENCE);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_workspace_added_later_goes_to_the_other_device() {
    let (mut mac, mut ipad) = two_devices();
    ipad.add_workspace("Travel", "Kyoto");
    let atelier = ipad.atelier.as_mut().unwrap();
    ipad.sync
        .as_mut()
        .unwrap()
        .atelier_changed(atelier)
        .unwrap();

    until(&mut mac, &mut ipad, "the Mac gets it", |mac, _| {
        mac.held() == ["Home", "Travel", "Work"]
    });
}

#[test]
fn joining_with_an_atelier_already_there_adds_the_workspaces_of_both() {
    let mut mac = Device::with_new_atelier("Mac");
    mac.add_workspace("Home", "Groceries");
    let mut ipad = Device::with_new_atelier("iPad");
    ipad.add_workspace("Sketches", "Boat");
    let former = ipad.atelier().id();

    ipad.join(&mac);
    assert_eq!(ipad.atelier().id(), mac.atelier().id());
    assert!(ipad.vault.load(former).unwrap().is_none());
    mac.start();
    ipad.start();
    connect(&mac, &ipad);

    until(&mut mac, &mut ipad, "both have both", |mac, ipad| {
        mac.held() == ["Home", "Sketches"] && ipad.held() == ["Home", "Sketches"]
    });
}

#[test]
fn a_removed_device_keeps_its_workspaces_and_comes_back_with_its_changes() {
    let (mut mac, mut ipad) = two_devices();
    let ipad_id = ipad.sync.as_ref().unwrap().this_device();
    let home = mac.atelier().workspaces().unwrap()[0].id;
    mac.atelier()
        .keyring_mut()
        .remove_sync_device(ipad_id)
        .unwrap();
    let atelier = mac.atelier.as_mut().unwrap();
    mac.sync.as_mut().unwrap().atelier_changed(atelier).unwrap();
    until(&mut mac, &mut ipad, "the iPad hears of it", |_, ipad| {
        ipad.removed
    });
    assert!(ipad.sync.as_ref().unwrap().is_removed());

    ipad.open(home);
    let open = ipad.open.as_mut().unwrap();
    open.create_page("Written alone");
    open.save_changes().unwrap();
    ipad.join(&mac);
    mac.open(home);
    ipad.start();
    assert!(!ipad.sync.as_ref().unwrap().is_removed());
    connect(&mac, &ipad);

    until(&mut mac, &mut ipad, "what it wrote arrives", |mac, _| {
        mac.has_page("Written alone")
    });
}

#[test]
fn a_device_of_another_atelier_gets_nothing() {
    let mut mac = Device::with_new_atelier("Mac");
    mac.add_workspace("Home", "Groceries");
    let mut stranger = Device::with_new_atelier("Stranger");
    mac.start();
    stranger.start();
    connect(&mac, &stranger);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        mac.pump();
        stranger.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(stranger.atelier().workspaces().unwrap().is_empty());
}

impl Device {
    fn id_named(&mut self, name: &str) -> WorkspaceId {
        let workspaces = self.atelier().workspaces().unwrap();
        workspaces
            .into_iter()
            .find(|workspace| workspace.name == name)
            .unwrap()
            .id
    }

    fn place_of(&mut self, id: WorkspaceId) -> WorkspacePlace {
        let workspace = self.atelier().workspace(id).unwrap().unwrap();
        self.atelier().place_of(&workspace)
    }

    fn offload(&mut self, id: WorkspaceId) -> bool {
        let atelier = self.atelier.as_ref().unwrap();
        self.sync.as_mut().unwrap().offload(atelier, id).unwrap()
    }

    fn can_offload(&self, id: WorkspaceId) -> bool {
        let atelier = self.atelier.as_ref().unwrap();
        self.sync
            .as_ref()
            .unwrap()
            .can_offload(atelier, id)
            .unwrap()
    }

    fn delete(&mut self, id: WorkspaceId) {
        let atelier = self.atelier.as_mut().unwrap();
        self.sync.as_mut().unwrap().delete(atelier, id).unwrap();
    }

    /// Opens the workspace `id`, adds a page to it, saves and closes it.
    fn write_in(&mut self, id: WorkspaceId, page: &str) {
        self.open(id);
        let open = self.open.as_mut().unwrap();
        open.create_page(page);
        open.save_changes().unwrap();
        self.open = None;
        if let Some(sync) = &mut self.sync {
            sync.changes_saved();
            let atelier = self.atelier.as_mut().unwrap();
            sync.set_open(atelier, None).unwrap();
        }
    }
}

#[test]
fn an_offloaded_workspace_leaves_this_device_only_and_downloads_again() {
    let (mut mac, mut ipad) = two_devices();
    let work = mac.id_named("Work");
    // Just written: the iPad must have it before the Mac lets go.
    mac.write_in(work, "Last minute");

    until(&mut mac, &mut ipad, "the Mac may offload", |mac, _| {
        mac.offload(work)
    });
    until(&mut mac, &mut ipad, "it is gone", |mac, _| {
        mac.heard == ["offloaded"]
    });
    assert_eq!(mac.place_of(work), WorkspacePlace::Elsewhere);
    assert_eq!(ipad.place_of(work), WorkspacePlace::Here);
    ipad.open(work);
    assert!(ipad.has_page("Last minute"));

    // It stays away by itself, even after a restart, until asked for.
    mac.sync = None;
    mac.start();
    connect(&mac, &ipad);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        mac.pump();
        ipad.pump();
    }
    assert_eq!(mac.place_of(work), WorkspacePlace::Elsewhere);
    let atelier = mac.atelier.as_mut().unwrap();
    mac.sync.as_mut().unwrap().download(atelier, work).unwrap();
    until(&mut mac, &mut ipad, "it is back", |mac, _| {
        mac.held() == ["Home", "Work"]
    });
    mac.open(work);
    assert!(mac.has_page("Last minute"));
}

#[test]
fn the_last_copy_and_a_lone_device_cannot_offload() {
    let (mut mac, mut ipad) = two_devices();
    let work = mac.id_named("Work");
    until(&mut mac, &mut ipad, "the Mac may offload", |mac, _| {
        mac.offload(work)
    });
    until(&mut mac, &mut ipad, "it is gone", |mac, ipad| {
        mac.heard == ["offloaded"] && !ipad.can_offload(work)
    });
    assert!(!ipad.offload(work), "the iPad has the last copy");

    let home = ipad.id_named("Home");
    ipad.sync = None;
    until_alone(&mut mac, |mac| !mac.offload(home));
}

/// Reads the events of a device left alone until `done` holds.
fn until_alone(device: &mut Device, done: impl Fn(&mut Device) -> bool) {
    let start = Instant::now();
    while !done(device) {
        assert!(start.elapsed() < PATIENCE);
        device.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn two_devices_offloading_the_same_workspace_never_both_lose_it() {
    let (mut mac, mut ipad) = two_devices();
    let work = mac.id_named("Work");
    until(&mut mac, &mut ipad, "both may", |mac, ipad| {
        mac.can_offload(work) && ipad.can_offload(work)
    });
    assert!(mac.offload(work) && ipad.offload(work));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        mac.pump();
        ipad.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        mac.place_of(work) == WorkspacePlace::Here || ipad.place_of(work) == WorkspacePlace::Here
    );
}

#[test]
fn a_deleted_workspace_leaves_every_device_and_can_be_put_back() {
    let (mut mac, mut ipad) = two_devices();
    let work = mac.id_named("Work");
    until(&mut mac, &mut ipad, "the Mac holds all", |mac, _| {
        mac.held().len() == 2
    });
    mac.delete(work);
    until(&mut mac, &mut ipad, "the iPad hears of it", |_, ipad| {
        matches!(ipad.place_of(work), WorkspacePlace::Deleted(_))
    });
    assert!(ipad.heard.is_empty(), "all was shared: {:?}", ipad.heard);

    let atelier = mac.atelier.as_mut().unwrap();
    atelier.restore_workspace(work).unwrap();
    mac.sync.as_mut().unwrap().atelier_changed(atelier).unwrap();
    until(&mut mac, &mut ipad, "it is back there", |_, ipad| {
        ipad.place_of(work) == WorkspacePlace::Here
    });
    ipad.open(work);
    assert!(ipad.has_page("Meeting"));
}

#[test]
fn changes_made_far_from_a_deletion_are_kept_in_a_new_workspace() {
    let (mut mac, mut ipad) = two_devices();
    let work = mac.id_named("Work");
    let home = mac.id_named("Home");
    until(&mut mac, &mut ipad, "they are connected", |mac, _| {
        mac.can_offload(home)
    });
    ipad.sync = None;
    ipad.write_in(work, "Written on the train");
    until_alone(&mut mac, |mac| !mac.can_offload(home));
    mac.delete(work);

    ipad.start();
    connect(&mac, &ipad);
    until(&mut mac, &mut ipad, "both have the new one", |mac, ipad| {
        ipad.heard == ["Work (kept changes)"]
            && mac.held() == ["Home", "Work", "Work (kept changes)"]
    });
    let kept = mac.id_named("Work (kept changes)");
    mac.open(kept);
    assert!(mac.has_page("Written on the train") && mac.has_page("Meeting"));
    assert!(matches!(mac.place_of(work), WorkspacePlace::Deleted(_)));
}

#[test]
fn a_device_hears_of_the_new_phrase_and_goes_on_syncing() {
    let (mut mac, mut ipad) = two_devices();
    ipad.add_workspace("Sketches", "Cat");
    let phrase = mac.change_phrase();
    connect(&mac, &ipad);
    until(&mut mac, &mut ipad, "the iPad takes the key", |_, ipad| {
        ipad.heard == ["new phrase"]
    });
    assert!(ipad.has_phrase(&phrase));

    connect(&mac, &ipad);

    until(&mut mac, &mut ipad, "both sync again", |mac, _| {
        mac.held() == ["Home", "Sketches", "Work"]
    });
}

#[test]
fn a_device_that_missed_two_changes_gets_the_last_phrase() {
    let (mut mac, mut ipad) = two_devices();
    ipad.sync = None;
    mac.change_phrase();
    let last = mac.change_phrase();
    ipad.start();
    connect(&ipad, &mac);
    until(&mut mac, &mut ipad, "the iPad takes the key", |_, ipad| {
        ipad.heard == ["new phrase"]
    });
    assert!(ipad.has_phrase(&last));
}

#[test]
fn a_removed_device_does_not_get_the_new_phrase() {
    let (mut mac, mut ipad) = two_devices();
    let ipad_id = ipad.sync.as_ref().unwrap().this_device();
    ipad.sync = None;
    let keyring = mac.atelier().keyring_mut();
    keyring.remove_sync_device(ipad_id).unwrap();
    let phrase = mac.change_phrase();
    ipad.start();
    connect(&mac, &ipad);

    // Told all the same that it was removed.
    until(&mut mac, &mut ipad, "it hears of it", |_, ipad| {
        ipad.removed
    });
    assert!(!ipad.has_phrase(&phrase));

    // Let in again, it takes the key of now.
    ipad.join(&mac);
    ipad.start();
    connect(&mac, &ipad);
    ipad.add_workspace("Sketches", "Cat");
    until(&mut mac, &mut ipad, "it syncs again", |mac, _| {
        mac.held() == ["Home", "Sketches", "Work"]
    });
    assert!(ipad.has_phrase(&phrase));
}

#[test]
fn a_device_that_joined_with_the_former_phrase_gets_nothing() {
    let (mut mac, mut ipad) = two_devices();
    let mut thief = Device::empty("Thief");
    thief.join(&ipad);
    ipad.sync = None;
    let phrase = mac.change_phrase();
    thief.start();
    connect(&mac, &thief);
    a_second(&mut mac, &mut thief);
    assert!(!thief.has_phrase(&phrase));
    assert!(thief.atelier().workspaces().unwrap().is_empty());

    // Even once a device that hadn't heard of the change let it in.
    ipad.start();
    connect(&ipad, &thief);
    until(&mut ipad, &mut thief, "it is let in", |_, thief| {
        thief.held() == ["Home", "Work"]
    });
    connect(&mac, &ipad);
    until(&mut mac, &mut ipad, "the iPad takes the key", |_, ipad| {
        ipad.heard == ["new phrase"]
    });
    connect(&ipad, &thief);
    a_second(&mut ipad, &mut thief);
    assert!(!thief.has_phrase(&phrase));
}

#[test]
fn two_phrases_changed_apart_end_as_one() {
    let (mut mac, mut ipad) = two_devices();
    mac.sync = None;
    ipad.sync = None;
    let phrases = [mac.change_phrase(), ipad.change_phrase()];
    connect(&mac, &ipad);
    until(&mut mac, &mut ipad, "one takes the other's", |mac, ipad| {
        mac.heard.len() + ipad.heard.len() == 1
    });
    ipad.add_workspace("Sketches", "Cat");
    connect(&mac, &ipad);
    until(&mut mac, &mut ipad, "both sync again", |mac, _| {
        mac.held() == ["Home", "Sketches", "Work"]
    });
    let kept = phrases.iter().find(|phrase| mac.has_phrase(phrase));
    let kept = kept.expect("one of the two");
    assert!(ipad.has_phrase(kept));
    let shown = mac.atelier().phrase().unwrap().unwrap();
    assert_eq!(*shown.to_text(), *kept.to_text());
}
