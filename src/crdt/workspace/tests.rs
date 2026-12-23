use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;
use crate::dates::TimeOfDay;

const LAPTOP: u64 = 1;
const TABLET: u64 = 2;

/// A workspace as the tests see it: its documents, the order under each
/// parent (leaving out the Bin), its name and favourites.
#[derive(Clone, Debug, Default)]
struct Sidebar {
    documents: BTreeMap<DocumentId, TreeDocument>,
    orders: BTreeMap<Option<DocumentId>, Vec<DocumentId>>,
    name: String,
    favourites: Vec<DocumentId>,
}

impl Sidebar {
    /// Adds a page titled `title` at the end of `parent`'s documents.
    fn add(&mut self, title: &str, parent: Option<DocumentId>) -> DocumentId {
        let id = DocumentId::new();
        self.documents.insert(
            id,
            TreeDocument {
                id,
                kind: DocumentKind::Page,
                parent,
                title: title.to_string(),
                icon: None,
                cover: None,
                trashed_at: None,
            },
        );
        self.orders.entry(parent).or_default().push(id);
        id
    }

    /// Moves `id` to `place` among the documents of `new_parent`.
    fn move_to(&mut self, id: DocumentId, new_parent: Option<DocumentId>, place: usize) {
        let old_parent = self.documents[&id].parent;
        self.orders
            .get_mut(&old_parent)
            .unwrap()
            .retain(|listed| *listed != id);
        let siblings = self.orders.entry(new_parent).or_default();
        siblings.insert(place.min(siblings.len()), id);
        self.documents.get_mut(&id).unwrap().parent = new_parent;
    }

    fn order(&self, parent: Option<DocumentId>) -> Vec<DocumentId> {
        self.orders.get(&parent).cloned().unwrap_or_default()
    }
}

/// Writes all of `sidebar` (every document and every order) into `crdt`.
fn write_all(crdt: &mut WorkspaceCrdt, sidebar: &Sidebar) -> Option<Vec<u8>> {
    write_some(
        crdt,
        sidebar,
        &sidebar.documents.keys().copied().collect::<Vec<_>>(),
        &[],
    )
}

/// Writes the documents `saved` of `sidebar`, every order, and the
/// deletion of `removed`, as a save would.
fn write_some(
    crdt: &mut WorkspaceCrdt,
    sidebar: &Sidebar,
    saved: &[DocumentId],
    removed: &[DocumentId],
) -> Option<Vec<u8>> {
    let orders: Vec<(Option<DocumentId>, &[DocumentId])> = sidebar
        .orders
        .iter()
        .map(|(parent, order)| (*parent, order.as_slice()))
        .collect();
    crdt.write_changes(&WorkspaceChanges {
        documents: saved
            .iter()
            .map(|id| sidebar.documents[id].clone())
            .collect(),
        removed,
        orders: &orders,
        name: Some(&sidebar.name),
        settings: None,
        favourites: Some(&sidebar.favourites),
        devices: &[],
        keyring: &[],
    })
    .unwrap()
}

/// Whether what `crdt` holds is `sidebar`.
fn assert_holds(crdt: &WorkspaceCrdt, sidebar: &Sidebar) {
    let read = crdt.read_workspace().unwrap();
    let read_documents: BTreeMap<DocumentId, TreeDocument> = read
        .documents
        .iter()
        .map(|document| (document.id, document.clone()))
        .collect();
    assert_eq!(read_documents, sidebar.documents);
    for parent in sidebar.orders.keys() {
        assert_eq!(read.listed_under(*parent), sidebar.order(*parent));
    }
    assert_eq!(read.name.as_deref(), Some(sidebar.name.as_str()));
    assert_eq!(read.favourites, sidebar.favourites);
}

fn written(sidebar: &Sidebar, peer: u64) -> WorkspaceCrdt {
    let mut crdt = WorkspaceCrdt::new(peer).unwrap();
    write_all(&mut crdt, sidebar);
    crdt
}

fn copied_to(crdt: &WorkspaceCrdt, peer: u64) -> WorkspaceCrdt {
    WorkspaceCrdt::from_snapshot(&crdt.snapshot().unwrap(), peer).unwrap()
}

/// Each device receives what the other wrote.
fn exchange(laptop: &mut WorkspaceCrdt, tablet: &mut WorkspaceCrdt) {
    let from_laptop = laptop.snapshot().unwrap();
    let from_tablet = tablet.snapshot().unwrap();
    laptop.merge(&from_tablet).unwrap();
    tablet.merge(&from_laptop).unwrap();
}

/// Three top-level pages, the first holding two sub-pages, the second a
/// favourite.
fn sample_sidebar() -> (Sidebar, [DocumentId; 5]) {
    let mut sidebar = Sidebar {
        name: "Home".to_string(),
        ..Sidebar::default()
    };
    let garden = sidebar.add("Garden", None);
    let travel = sidebar.add("Travel", None);
    let recipes = sidebar.add("Recipes", None);
    let tomatoes = sidebar.add("Tomatoes", Some(garden));
    let basil = sidebar.add("Basil", Some(garden));
    sidebar.favourites = vec![travel];
    (sidebar, [garden, travel, recipes, tomatoes, basil])
}

#[test]
fn a_written_workspace_is_read_back_the_same() {
    let (sidebar, _) = sample_sidebar();
    let crdt = written(&sidebar, LAPTOP);
    assert_holds(&crdt, &sidebar);
    assert_holds(&copied_to(&crdt, TABLET), &sidebar);
}

#[test]
fn the_settings_are_read_back() {
    let mut crdt = WorkspaceCrdt::new(LAPTOP).unwrap();
    let settings = WorkspaceSettings {
        default_reminder_time: TimeOfDay::new(7, 30).unwrap(),
    };
    crdt.write_changes(&WorkspaceChanges {
        settings: Some(&settings),
        ..WorkspaceChanges::default()
    })
    .unwrap();
    assert_eq!(crdt.read_workspace().unwrap().settings, Some(settings));
}

#[test]
fn an_empty_document_holds_an_empty_workspace() {
    let crdt = WorkspaceCrdt::new(LAPTOP).unwrap();
    assert_eq!(crdt.read_workspace(), Ok(WorkspaceTree::default()));
}

#[test]
fn writing_the_same_workspace_twice_writes_nothing() {
    let (sidebar, _) = sample_sidebar();
    let mut crdt = written(&sidebar, LAPTOP);
    assert_eq!(write_all(&mut crdt, &sidebar), None);
}

#[test]
fn moves_and_new_pages_are_read_back() {
    let (mut sidebar, [garden, travel, recipes, tomatoes, _]) = sample_sidebar();
    let mut crdt = written(&sidebar, LAPTOP);

    sidebar.move_to(recipes, None, 0);
    sidebar.move_to(tomatoes, Some(travel), 0);
    let flights = sidebar.add("Flights", Some(travel));
    sidebar.move_to(garden, Some(travel), 1);
    write_some(
        &mut crdt,
        &sidebar,
        &[recipes, tomatoes, flights, garden],
        &[],
    );

    assert_holds(&crdt, &sidebar);
}

#[test]
fn moving_a_page_under_one_of_its_sub_pages_after_moving_it_out_works() {
    let (mut sidebar, [garden, _, _, tomatoes, _]) = sample_sidebar();
    let mut crdt = written(&sidebar, LAPTOP);

    // Tomatoes comes out to the top, then Garden goes under it: written
    // Garden first, Loro would refuse it as a loop.
    sidebar.move_to(tomatoes, None, 0);
    sidebar.move_to(garden, Some(tomatoes), 0);
    write_some(&mut crdt, &sidebar, &[garden, tomatoes], &[]);

    assert_holds(&crdt, &sidebar);
}

#[test]
fn two_devices_moving_two_pages_into_each_other_end_up_without_a_loop() {
    let (sidebar, [garden, travel, ..]) = sample_sidebar();
    let mut laptop = written(&sidebar, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = sidebar.clone();
    on_laptop.move_to(garden, Some(travel), 0);
    write_some(&mut laptop, &on_laptop, &[garden], &[]);
    let mut on_tablet = sidebar.clone();
    on_tablet.move_to(travel, Some(garden), 0);
    write_some(&mut tablet, &on_tablet, &[travel], &[]);
    exchange(&mut laptop, &mut tablet);

    let read = laptop.read_workspace().unwrap();
    assert_eq!(tablet.read_workspace().unwrap(), read);
    // Both are still there, and one of them is at the top.
    let parent_of = |id| {
        read.documents
            .iter()
            .find(|document| document.id == id)
            .unwrap()
            .parent
    };
    assert!(parent_of(garden).is_none() || parent_of(travel).is_none());
}

#[test]
fn two_devices_moving_two_pages_keep_both_moves() {
    let (sidebar, [garden, travel, recipes, ..]) = sample_sidebar();
    let mut laptop = written(&sidebar, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = sidebar.clone();
    on_laptop.move_to(recipes, None, 0);
    write_some(&mut laptop, &on_laptop, &[], &[]);
    let mut on_tablet = sidebar.clone();
    on_tablet.move_to(garden, Some(travel), 0);
    write_some(&mut tablet, &on_tablet, &[garden], &[]);
    exchange(&mut laptop, &mut tablet);

    let mut both = sidebar.clone();
    both.move_to(recipes, None, 0);
    both.move_to(garden, Some(travel), 0);
    assert_holds(&laptop, &both);
    assert_holds(&tablet, &both);
}

#[test]
fn a_page_moved_into_one_deleted_elsewhere_goes_with_it() {
    let (sidebar, [garden, _, recipes, tomatoes, basil]) = sample_sidebar();
    let mut laptop = written(&sidebar, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = sidebar.clone();
    on_laptop.move_to(recipes, Some(garden), 0);
    write_some(&mut laptop, &on_laptop, &[recipes], &[]);
    let mut on_tablet = sidebar.clone();
    for deleted in [garden, tomatoes, basil] {
        on_tablet.documents.remove(&deleted);
    }
    on_tablet.orders.remove(&Some(garden));
    on_tablet
        .orders
        .get_mut(&None)
        .unwrap()
        .retain(|id| *id != garden);
    write_some(&mut tablet, &on_tablet, &[], &[garden, tomatoes, basil]);
    exchange(&mut laptop, &mut tablet);

    let read = laptop.read_workspace().unwrap();
    assert_eq!(tablet.read_workspace().unwrap(), read);
    assert!(!read.documents.iter().any(|document| document.id == recipes));
}

#[test]
fn a_title_changed_on_one_device_and_an_icon_on_another_both_stay() {
    let (sidebar, [garden, ..]) = sample_sidebar();
    let mut laptop = written(&sidebar, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = sidebar.clone();
    on_laptop.documents.get_mut(&garden).unwrap().title = "Vegetable garden".into();
    write_some(&mut laptop, &on_laptop, &[garden], &[]);
    let mut on_tablet = sidebar.clone();
    on_tablet.documents.get_mut(&garden).unwrap().icon = Some(PageIcon::symbol("leaf"));
    write_some(&mut tablet, &on_tablet, &[garden], &[]);
    exchange(&mut laptop, &mut tablet);

    let mut both = sidebar.clone();
    let both_garden = both.documents.get_mut(&garden).unwrap();
    both_garden.title = "Vegetable garden".into();
    both_garden.icon = Some(PageIcon::symbol("leaf"));
    assert_holds(&laptop, &both);
    assert_holds(&tablet, &both);
}

#[test]
fn a_document_in_the_bin_stays_out_of_its_parents_order() {
    let (mut sidebar, [garden, _, _, tomatoes, basil]) = sample_sidebar();
    let mut crdt = written(&sidebar, LAPTOP);

    sidebar.documents.get_mut(&tomatoes).unwrap().trashed_at = Some(1_800_000_000);
    sidebar
        .orders
        .get_mut(&Some(garden))
        .unwrap()
        .retain(|id| *id != tomatoes);
    write_some(&mut crdt, &sidebar, &[tomatoes], &[]);
    assert_holds(&crdt, &sidebar);
    assert_eq!(
        crdt.read_workspace().unwrap().listed_under(Some(garden)),
        vec![basil]
    );

    // Restored, it comes back where the workspace puts it.
    sidebar.documents.get_mut(&tomatoes).unwrap().trashed_at = None;
    sidebar
        .orders
        .get_mut(&Some(garden))
        .unwrap()
        .push(tomatoes);
    write_some(&mut crdt, &sidebar, &[tomatoes], &[]);
    assert_holds(&crdt, &sidebar);
}

#[test]
fn a_favourite_deleted_elsewhere_or_added_twice_is_listed_once() {
    let (sidebar, [garden, travel, recipes, ..]) = sample_sidebar();
    let mut laptop = written(&sidebar, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    // Both devices make Garden a favourite; the tablet deletes Recipes,
    // which the laptop made a favourite.
    let mut on_laptop = sidebar.clone();
    on_laptop.favourites = vec![travel, garden, recipes];
    write_some(&mut laptop, &on_laptop, &[], &[]);
    let mut on_tablet = sidebar.clone();
    on_tablet.favourites = vec![travel, garden];
    on_tablet.documents.remove(&recipes);
    on_tablet
        .orders
        .get_mut(&None)
        .unwrap()
        .retain(|id| *id != recipes);
    write_some(&mut tablet, &on_tablet, &[], &[recipes]);
    exchange(&mut laptop, &mut tablet);

    let read = laptop.read_workspace().unwrap();
    assert_eq!(read.favourites, vec![travel, garden]);
    assert_eq!(tablet.read_workspace().unwrap(), read);
}

#[test]
fn a_document_written_on_two_devices_before_they_synced_is_read_once() {
    let (sidebar, _) = sample_sidebar();
    let mut laptop = written(&sidebar, LAPTOP);
    let mut tablet = written(&sidebar, TABLET);
    exchange(&mut laptop, &mut tablet);

    let read = laptop.read_workspace().unwrap();
    assert_eq!(read.documents.len(), sidebar.documents.len());
    assert_eq!(tablet.read_workspace().unwrap(), read);
}

/// A move in a sidebar of eight pages: which page, under which (an index
/// into the pages, or the top level) and to which place.
fn any_move() -> impl Strategy<Value = (usize, Option<usize>, usize)> {
    (0..8usize, proptest::option::of(0..8usize), 0..8usize)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever pages move where, saved one move at a time, the copy holds
    /// the sidebar.
    #[test]
    fn any_moves_are_read_back(moves in proptest::collection::vec(any_move(), 1..20)) {
        let mut sidebar = Sidebar::default();
        let pages: Vec<DocumentId> = (0..8)
            .map(|number| sidebar.add(&format!("Page {number}"), None))
            .collect();
        let mut crdt = written(&sidebar, LAPTOP);
        for (moved, under, place) in moves {
            let new_parent = under.map(|index| pages[index]);
            // A page can't go under itself or one of its sub-pages.
            let mut ancestor = new_parent;
            let mut makes_a_loop = false;
            while let Some(ancestor_id) = ancestor {
                makes_a_loop |= ancestor_id == pages[moved];
                ancestor = sidebar.documents[&ancestor_id].parent;
            }
            if makes_a_loop {
                continue;
            }
            sidebar.move_to(pages[moved], new_parent, place);
            write_some(&mut crdt, &sidebar, &[pages[moved]], &[]);
            assert_holds(&crdt, &sidebar);
        }
    }
}

#[test]
fn a_name_given_on_one_device_and_a_removal_on_another_both_stay() {
    let mac = SyncDeviceId([1; 32]);
    let linux = SyncDeviceId([2; 32]);
    let mut on_mac = WorkspaceCrdt::new(LAPTOP).unwrap();
    on_mac
        .write_changes(&WorkspaceChanges {
            devices: &[
                SyncDeviceChange::Named(mac, "MacBook".to_string()),
                SyncDeviceChange::Named(linux, "Desktop".to_string()),
            ],
            ..WorkspaceChanges::default()
        })
        .unwrap();
    let mut on_linux = copied_to(&on_mac, TABLET);

    let renamed = on_linux
        .write_changes(&WorkspaceChanges {
            devices: &[SyncDeviceChange::Named(linux, "Workshop PC".to_string())],
            ..WorkspaceChanges::default()
        })
        .unwrap()
        .unwrap();
    let removed = on_mac
        .write_changes(&WorkspaceChanges {
            devices: &[SyncDeviceChange::Removed(linux)],
            ..WorkspaceChanges::default()
        })
        .unwrap()
        .unwrap();
    on_mac.merge(&renamed).unwrap();
    on_linux.merge(&removed).unwrap();

    let expected = vec![
        SyncDevice {
            id: mac,
            name: "MacBook".to_string(),
            removed: false,
            last_seen: None,
        },
        SyncDevice {
            id: linux,
            name: "Workshop PC".to_string(),
            removed: true,
            last_seen: None,
        },
    ];
    assert_eq!(on_mac.read_workspace().unwrap().devices, expected);
    assert_eq!(on_linux.read_workspace().unwrap().devices, expected);
}
