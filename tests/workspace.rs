//! Integration tests: building and browsing a workspace through the public
//! API, the way the desktop app does (sidebar, `/page`, breadcrumbs).

use atelier_core::{BlockKind, Caret, PageIcon, Workspace};

#[test]
fn a_user_builds_a_small_tree_of_pages() {
    let mut workspace = Workspace::new();

    // A top-level page, with some text and an icon.
    let travel = workspace.create_page("Travel");
    workspace.edit_page(travel, |page| {
        page.icon = Some(PageIcon::emoji("🌍"));
        page.replace_text(1, 0..0, "Ideas for next year")
    });

    // `/page` typed in the empty paragraph under the text: that paragraph
    // becomes the page block of the new sub-page.
    let below_text = workspace
        .edit_page(travel, |page| page.split(Caret::new(1, 19)))
        .unwrap();
    let japan = workspace
        .create_sub_page(travel, below_text.block, "")
        .unwrap();
    workspace.edit_page(japan, |page| page.blocks[0].text = "Japan".to_string());

    // A sub-sub-page, added under the page's last block.
    let kyoto = workspace.create_sub_page(japan, 1, "Kyoto").unwrap();

    assert_eq!(workspace.validate(), Ok(()));
    assert_eq!(workspace.root_documents(), [travel]);
    assert_eq!(workspace.info(travel).unwrap().children, [japan]);
    assert_eq!(workspace.info(japan).unwrap().title, "Japan");
    assert_eq!(workspace.ancestors(kyoto), [travel, japan]);

    let travel_page = workspace.open_page(travel).unwrap();
    let travel_kinds: Vec<BlockKind> = travel_page.blocks.iter().map(|block| block.kind).collect();
    assert_eq!(
        travel_kinds,
        [
            BlockKind::Title,
            BlockKind::Paragraph,
            BlockKind::Page { page: japan }
        ]
    );
}

#[test]
fn backspace_under_a_sub_page_keeps_it() {
    let mut workspace = Workspace::new();
    let parent = workspace.create_page("Parent");
    let child = workspace.create_sub_page(parent, 1, "Child").unwrap();

    // Click under the page block: a new empty paragraph, then Backspace.
    let caret = workspace
        .edit_page(parent, |page| {
            let below = page.split(Caret::new(1, 0));
            page.backspace_at_start(below.block)
        })
        .unwrap();

    assert_eq!(caret, Some(Caret::new(0, "Parent".len())));
    assert_eq!(workspace.info(parent).unwrap().children, [child]);
    assert_eq!(workspace.validate(), Ok(()));
}
