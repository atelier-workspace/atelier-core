use proptest::prelude::*;

use super::*;
use crate::block::{Block, BlockKind};
use crate::database::{Property, PropertyType, PropertyValue, SortDirection, ViewLayout};
use crate::ids::DocumentId;

const LAPTOP: u64 = 1;
const TABLET: u64 = 2;

/// A page with a title and one paragraph per text, all at the top level.
fn page_with(texts: &[&str]) -> Page {
    let mut blocks = vec![Block::new(BlockKind::Title, "Garden")];
    blocks.extend(
        texts
            .iter()
            .map(|text| Block::new(BlockKind::Paragraph, *text)),
    );
    Page::from_blocks(blocks)
}

fn written(page: &Page, device: u64) -> PageCrdt {
    let mut crdt = PageCrdt::new(device).unwrap();
    crdt.write_page(page).unwrap();
    crdt
}

/// The same page on a second device, from the first device's snapshot.
fn copied_to(crdt: &PageCrdt, device: u64) -> PageCrdt {
    PageCrdt::from_snapshot(&crdt.snapshot().unwrap(), device).unwrap()
}

/// Both devices receive each other's changes.
fn exchange(first: &mut PageCrdt, second: &mut PageCrdt) {
    let from_first = first.snapshot().unwrap();
    let from_second = second.snapshot().unwrap();
    first.merge(&from_second).unwrap();
    second.merge(&from_first).unwrap();
}

/// How many changes the device `device` has written into the document.
fn changes_written(crdt: &PageCrdt, device: u64) -> i32 {
    crdt.sync
        .document
        .oplog_vv()
        .get(&device)
        .copied()
        .unwrap_or(0)
}

fn texts(page: &Page) -> Vec<&str> {
    page.blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect()
}

#[test]
fn a_written_page_is_read_back_the_same() {
    let page = page_with(&["Tomatoes", "Basil"]);
    assert_eq!(written(&page, LAPTOP).read_page(), Ok(page));
}

#[test]
fn the_property_values_of_a_row_are_read_back() {
    let mut row = page_with(&["Sow in March"]);
    let status = Property::new("Status", PropertyType::Text);
    row.properties
        .set(&status, PropertyValue::Text("Sown".into()));
    let mut crdt = written(&row, LAPTOP);
    assert_eq!(crdt.read_page(), Ok(row.clone()));

    row.properties
        .set(&status, PropertyValue::Text("Harvested".into()));
    crdt.write_page(&row).unwrap();
    assert_eq!(crdt.read_page(), Ok(row));
}

#[test]
fn writing_returns_only_the_changes_it_made() {
    let mut page = page_with(&["Tomatoes"]);
    let mut laptop = PageCrdt::new(LAPTOP).unwrap();
    let first = laptop
        .write_page(&page)
        .unwrap()
        .expect("a new page is written");
    assert_eq!(laptop.write_page(&page).unwrap(), None, "nothing changed");

    page.blocks[1].text = "Cherry tomatoes".into();
    let second = laptop
        .write_page(&page)
        .unwrap()
        .expect("the edit is written");
    let mut tablet = PageCrdt::new(TABLET).unwrap();
    tablet.merge(&first).unwrap();
    tablet.merge(&second).unwrap();
    assert_eq!(tablet.read_page(), Ok(page));
}

#[test]
fn an_empty_document_holds_no_page() {
    assert_eq!(
        PageCrdt::new(LAPTOP).unwrap().read_page(),
        Err(CrdtError::NoDocument)
    );
}

#[test]
fn writing_the_same_page_twice_writes_nothing_more() {
    let page = page_with(&["Tomatoes", "Basil"]);
    let mut crdt = written(&page, LAPTOP);
    let before = changes_written(&crdt, LAPTOP);
    crdt.write_page(&page).unwrap();
    assert_eq!(changes_written(&crdt, LAPTOP), before);
}

#[test]
fn editing_one_block_writes_only_that_block() {
    let mut page = page_with(&["Tomatoes", "Basil", "Mint"]);
    let mut crdt = written(&page, LAPTOP);
    let before = changes_written(&crdt, LAPTOP);
    page.blocks[2].text = "Sweet basil".into();
    crdt.write_page(&page).unwrap();
    assert_eq!(changes_written(&crdt, LAPTOP), before + 1);
    assert_eq!(crdt.read_page(), Ok(page));
}

#[test]
fn moving_the_first_block_to_the_end_is_one_move() {
    let texts_in_order: Vec<String> = (0..20).map(|number| format!("Row {number}")).collect();
    let text_refs: Vec<&str> = texts_in_order.iter().map(String::as_str).collect();
    let mut page = page_with(&text_refs);
    let mut crdt = written(&page, LAPTOP);
    let before = changes_written(&crdt, LAPTOP);
    let first = page.blocks.remove(1);
    page.blocks.push(first);
    crdt.write_page(&page).unwrap();
    assert_eq!(changes_written(&crdt, LAPTOP), before + 1);
    assert_eq!(crdt.read_page(), Ok(page));
}

#[test]
fn a_snapshot_opens_on_another_device() {
    let page = page_with(&["Tomatoes"]);
    let laptop = written(&page, LAPTOP);
    assert_eq!(copied_to(&laptop, TABLET).read_page(), Ok(page));
}

#[test]
fn merging_the_same_changes_twice_changes_nothing() {
    let page = page_with(&["Tomatoes"]);
    let laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);
    let snapshot = laptop.snapshot().unwrap();
    tablet.merge(&snapshot).unwrap();
    tablet.merge(&snapshot).unwrap();
    assert_eq!(tablet.read_page(), Ok(page));
}

#[test]
fn two_devices_editing_different_blocks_keep_both_changes() {
    let page = page_with(&["Tomatoes", "Basil"]);
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = page.clone();
    on_laptop.blocks[1].text = "Cherry tomatoes".into();
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet.blocks[2].text = "Thai basil".into();
    tablet.write_page(&on_tablet).unwrap();

    exchange(&mut laptop, &mut tablet);
    let merged = laptop.read_page().unwrap();
    assert_eq!(texts(&merged), ["Garden", "Cherry tomatoes", "Thai basil"]);
    assert_eq!(tablet.read_page(), Ok(merged));
}

#[test]
fn two_devices_editing_the_same_block_keep_the_same_whole_version() {
    let page = page_with(&["Tomatoes"]);
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = page.clone();
    on_laptop.blocks[1].text = "Written on the laptop".into();
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet.blocks[1].text = "Written on the tablet".into();
    tablet.write_page(&on_tablet).unwrap();

    exchange(&mut laptop, &mut tablet);
    let merged = laptop.read_page().unwrap();
    assert!(
        ["Written on the laptop", "Written on the tablet"]
            .contains(&merged.blocks[1].text.as_str())
    );
    assert_eq!(tablet.read_page(), Ok(merged));
}

#[test]
fn two_devices_adding_blocks_at_the_same_place_keep_both() {
    let page = page_with(&["Tomatoes"]);
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = page.clone();
    on_laptop
        .blocks
        .push(Block::new(BlockKind::Paragraph, "Mint"));
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet
        .blocks
        .push(Block::new(BlockKind::Paragraph, "Thyme"));
    tablet.write_page(&on_tablet).unwrap();

    exchange(&mut laptop, &mut tablet);
    let merged = laptop.read_page().unwrap();
    assert_eq!(merged.blocks.len(), 4);
    assert!(texts(&merged).contains(&"Mint") && texts(&merged).contains(&"Thyme"));
    assert_eq!(tablet.read_page(), Ok(merged));
}

#[test]
fn a_block_deleted_on_one_device_and_edited_on_another_stays_deleted() {
    let page = page_with(&["Tomatoes", "Basil"]);
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = page.clone();
    on_laptop.blocks.remove(2);
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet.blocks[2].text = "Thai basil".into();
    tablet.write_page(&on_tablet).unwrap();

    exchange(&mut laptop, &mut tablet);
    let merged = laptop.read_page().unwrap();
    assert_eq!(texts(&merged), ["Garden", "Tomatoes"]);
    assert_eq!(tablet.read_page(), Ok(merged));
}

#[test]
fn a_block_left_too_deep_by_a_merge_is_brought_up_when_read() {
    let mut page = page_with(&["Vegetables", "Tomatoes", "Cherry tomatoes"]);
    page.blocks[2].depth = 1;
    page.blocks[3].depth = 2;
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    // The laptop removes "Tomatoes" alone; the tablet, unaware, edits its
    // child. Merged, the child is two levels below "Vegetables".
    let mut on_laptop = page.clone();
    on_laptop.blocks.remove(2);
    on_laptop.blocks[2].depth = 1;
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet.blocks[3].text = "Cherry tomatoes, red".into();
    tablet.write_page(&on_tablet).unwrap();

    exchange(&mut laptop, &mut tablet);
    let merged = laptop.read_page().unwrap();
    assert_eq!(merged.validate(), Ok(()));
    assert_eq!(tablet.read_page(), Ok(merged));
}

#[test]
fn a_title_moved_away_from_the_top_by_a_merge_comes_back_when_read() {
    let page = page_with(&["Tomatoes"]);
    let mut crdt = written(&page, LAPTOP);
    let mut misplaced = page.clone();
    misplaced.blocks.swap(0, 1);
    crdt.write_page(&misplaced).unwrap();
    assert_eq!(crdt.read_page(), Ok(page));
}

#[test]
fn a_block_from_a_newer_format_is_refused() {
    let crdt = written(&page_with(&["Tomatoes"]), LAPTOP);
    let key = order_of(&crdt.sync.document.get_movable_list(BLOCK_ORDER))[1].clone();
    let mut newer = 99u16.to_le_bytes().to_vec();
    newer.extend_from_slice(b"from a newer Atelier");
    crdt.sync
        .document
        .get_map(BLOCK_VALUES)
        .insert(&key, newer)
        .unwrap();
    assert_eq!(crdt.read_page(), Err(CrdtError::UnknownFormat(99)));
}

#[test]
fn foreign_bytes_are_refused() {
    assert!(matches!(
        PageCrdt::from_snapshot(b"not a snapshot", LAPTOP),
        Err(CrdtError::Loro(_))
    ));
}

/// One change the user can make to a page's blocks (the title stays).
#[derive(Clone, Debug)]
enum Edit {
    Type { at: usize, text: String },
    Add { at: usize, text: String },
    Remove { at: usize },
    Move { from: usize, to: usize },
}

fn edit_strategy() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (any::<usize>(), "[a-z ]{0,12}").prop_map(|(at, text)| Edit::Type { at, text }),
        (any::<usize>(), "[a-z ]{0,12}").prop_map(|(at, text)| Edit::Add { at, text }),
        any::<usize>().prop_map(|at| Edit::Remove { at }),
        (any::<usize>(), any::<usize>()).prop_map(|(from, to)| Edit::Move { from, to }),
    ]
}

/// Applies `edit` to the blocks after the title, all at the top level.
fn apply(page: &mut Page, edit: &Edit) {
    let body_length = page.blocks.len() - 1;
    match edit {
        Edit::Type { at, text } if body_length > 0 => {
            page.blocks[1 + at % body_length].text = text.clone();
        }
        Edit::Add { at, text } => {
            let block = Block::new(BlockKind::Paragraph, text.clone());
            page.blocks.insert(1 + at % (body_length + 1), block);
        }
        Edit::Remove { at } if body_length > 0 => {
            page.blocks.remove(1 + at % body_length);
        }
        Edit::Move { from, to } if body_length > 0 => {
            let moved = page.blocks.remove(1 + from % body_length);
            page.blocks.insert(1 + to % body_length, moved);
        }
        _ => {}
    }
}

proptest! {
    /// Whatever the user does, writing the page then reading it gives it
    /// back: the order of the blocks and each block.
    #[test]
    fn any_edited_page_is_read_back_the_same(
        edits in prop::collection::vec(edit_strategy(), 0..40),
    ) {
        let mut page = page_with(&["one", "two", "three", "four"]);
        let mut crdt = written(&page, LAPTOP);
        for edit in &edits {
            apply(&mut page, edit);
            crdt.write_page(&page).unwrap();
            prop_assert_eq!(crdt.read_page(), Ok(page.clone()));
        }
    }

    /// Two devices editing the same page apart end up with the same valid
    /// page once they have exchanged their changes.
    #[test]
    fn two_devices_editing_apart_end_up_with_the_same_page(
        laptop_edits in prop::collection::vec(edit_strategy(), 0..20),
        tablet_edits in prop::collection::vec(edit_strategy(), 0..20),
    ) {
        let page = page_with(&["one", "two", "three", "four"]);
        let mut laptop = written(&page, LAPTOP);
        let mut tablet = copied_to(&laptop, TABLET);
        let mut on_laptop = page.clone();
        for edit in &laptop_edits {
            apply(&mut on_laptop, edit);
            laptop.write_page(&on_laptop).unwrap();
        }
        let mut on_tablet = page.clone();
        for edit in &tablet_edits {
            apply(&mut on_tablet, edit);
            tablet.write_page(&on_tablet).unwrap();
        }
        exchange(&mut laptop, &mut tablet);
        let merged = laptop.read_page().unwrap();
        prop_assert_eq!(merged.validate(), Ok(()));
        prop_assert_eq!(tablet.read_page(), Ok(merged));
    }
}

// --- Databases and rows ------------------------------------------------------

/// A database with a "Status" property and one row, and that property.
fn sample_database() -> (Page, crate::ids::PropertyId) {
    let mut page = Page::new_database("Seeds");
    let database = page.database.as_mut().unwrap();
    let status = database
        .source_mut()
        .add_property("Status", PropertyType::Text)
        .unwrap();
    database.views_mut().add_view("Board", ViewLayout::Table);
    (page, status)
}

/// `page` as its copy gives it back: a database without its rows.
fn without_rows(page: &Page) -> Page {
    let mut page = page.clone();
    if let Some(database) = page.database.as_mut() {
        database.source_mut().clear_rows();
    }
    page
}

#[test]
fn a_database_is_read_back_without_its_rows() {
    let (mut page, _) = sample_database();
    page.database
        .as_mut()
        .unwrap()
        .source_mut()
        .add_row(DocumentId::new());
    assert_eq!(written(&page, LAPTOP).read_page(), Ok(without_rows(&page)));
}

#[test]
fn renaming_a_property_writes_only_that_property() {
    let (mut page, status) = sample_database();
    let mut crdt = written(&page, LAPTOP);
    let before = changes_written(&crdt, LAPTOP);

    page.database
        .as_mut()
        .unwrap()
        .source_mut()
        .rename_property(status, "Stage", [])
        .unwrap();
    crdt.write_page(&page).unwrap();

    assert_eq!(changes_written(&crdt, LAPTOP) - before, 1);
    assert_eq!(crdt.read_page(), Ok(page));
}

#[test]
fn a_property_renamed_on_one_device_and_a_view_sorted_on_another_both_stay() {
    let (page, status) = sample_database();
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);
    let first_view = page.database.as_ref().unwrap().views()[0].id;

    let mut on_laptop = page.clone();
    on_laptop
        .database
        .as_mut()
        .unwrap()
        .source_mut()
        .rename_property(status, "Stage", [])
        .unwrap();
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet
        .database
        .as_mut()
        .unwrap()
        .views_mut()
        .set_sort(first_view, status, SortDirection::Descending)
        .unwrap();
    tablet.write_page(&on_tablet).unwrap();
    exchange(&mut laptop, &mut tablet);

    let mut both = on_laptop.clone();
    both.database
        .as_mut()
        .unwrap()
        .views_mut()
        .set_sort(first_view, status, SortDirection::Descending)
        .unwrap();
    assert_eq!(laptop.read_page(), Ok(both));
    assert_eq!(tablet.read_page(), laptop.read_page());
}

#[test]
fn a_view_sorting_by_a_property_deleted_elsewhere_forgets_it() {
    let (page, status) = sample_database();
    let mut laptop = written(&page, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);
    let first_view = page.database.as_ref().unwrap().views()[0].id;

    let mut on_laptop = page.clone();
    on_laptop
        .database
        .as_mut()
        .unwrap()
        .remove_property(status, [])
        .unwrap();
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = page.clone();
    on_tablet
        .database
        .as_mut()
        .unwrap()
        .views_mut()
        .set_sort(first_view, status, SortDirection::Ascending)
        .unwrap();
    tablet.write_page(&on_tablet).unwrap();
    exchange(&mut laptop, &mut tablet);

    assert_eq!(laptop.read_page(), Ok(on_laptop));
    assert_eq!(tablet.read_page(), laptop.read_page());
}

#[test]
fn two_devices_filling_two_properties_of_a_row_keep_both_values() {
    let status = Property::new("Status", PropertyType::Text);
    let place = Property::new("Place", PropertyType::Text);
    let row = page_with(&["Sow in March"]);
    let mut laptop = written(&row, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = row.clone();
    on_laptop
        .properties
        .set(&status, PropertyValue::Text("Sown".into()));
    laptop.write_page(&on_laptop).unwrap();
    let mut on_tablet = row.clone();
    on_tablet
        .properties
        .set(&place, PropertyValue::Text("Greenhouse".into()));
    tablet.write_page(&on_tablet).unwrap();
    exchange(&mut laptop, &mut tablet);

    let merged = laptop.read_page().unwrap();
    let value_of = |property: &Property| {
        merged
            .properties
            .entry(property.id)
            .map(|entry| entry.value.clone())
    };
    assert_eq!(value_of(&status), Some(PropertyValue::Text("Sown".into())));
    assert_eq!(
        value_of(&place),
        Some(PropertyValue::Text("Greenhouse".into()))
    );
    // Both values had edit order 0: the next one set comes after both.
    assert_eq!(merged.properties.next_edit_order(), 1);
    assert_eq!(merged.properties.validate(), Ok(()));
    assert_eq!(tablet.read_page(), Ok(merged));
}
