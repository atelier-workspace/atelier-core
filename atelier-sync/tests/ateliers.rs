//! Two devices of one atelier, each with its folders on disk, connected over
//! a real iroh connection on this computer (ADR 0106).

use std::time::{Duration, Instant};

use atelier_core::{
    Atelier, KeyVault, MemoryKeyVault, OpenedAtelier, OpenedFolder, Workspace, WorkspaceId,
    open_atelier,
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
