//! Integration tests: exporting an encrypted workspace folder through the
//! public API only, the way the app does (ADR 0032).

use std::time::Instant;

use atelier_core::{
    Block, BlockFont, BlockKind, CanvasPoint, CanvasRect, Connector, ConnectorEnd, ConnectorRoute,
    ElementKind, ExportError, ExportFormat, ExportJob, ExportProgress, MemoryKeyVault,
    OpenedFolder, WhiteboardElement, Workspace, open_workspace_folder,
};

/// A small PNG: only its header is read.
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n secret holiday pixels";

#[test]
fn an_encrypted_workspace_exports_its_images_decrypted() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::New(mut new) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("a new workspace");
    };
    let mut workspace = new.create(&mut vault).unwrap();
    let page = workspace.create_page("Holiday");
    let image = workspace.add_image(IMAGE.to_vec()).unwrap();
    workspace.edit_page(page, |holiday| {
        holiday.blocks[1].text = "The beach".to_string();
        holiday
            .blocks
            .push(Block::new(BlockKind::Image { image }, ""));
    });
    workspace.save_changes().unwrap();

    // The app works a little at a time, between frames.
    let destination = root.path().join("Holiday export");
    let mut job = ExportJob::new(&workspace, &[page], ExportFormat::Html, &destination).unwrap();
    assert_eq!(job.progress(), ExportProgress { done: 0, total: 1 });
    while !job.work(&mut workspace, Instant::now()).unwrap() {}
    let report = job.finish().unwrap();
    assert_eq!(report.documents, 1);
    assert_eq!(report.attachments, 1);
    assert_eq!(report.folder, destination.canonicalize().unwrap());

    let html = std::fs::read_to_string(destination.join("Holiday.html")).unwrap();
    assert!(html.contains("The beach"));
    let attachments: Vec<_> = std::fs::read_dir(destination.join("attachments"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(attachments.len(), 1);
    assert_eq!(std::fs::read(&attachments[0]).unwrap(), IMAGE, "decrypted");
    assert!(destination.join("index.html").exists());
    assert!(destination.join("style.css").exists());

    // Never inside the workspace's own folder.
    assert_eq!(
        ExportJob::new(
            &workspace,
            &[page],
            ExportFormat::Markdown,
            &folder.join("Export")
        )
        .err(),
        Some(ExportError::InsideWorkspace)
    );
}

#[test]
fn the_text_of_an_arrow_is_exported_in_its_font() {
    let root = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let board = workspace.create_whiteboard("Plan");
    workspace.edit_whiteboard(board, |board| {
        for (label, font) in [("plain", BlockFont::Sans), ("typed", BlockFont::Mono)] {
            let mut arrow = Connector::new(
                ConnectorEnd::Free(CanvasPoint::new(0.0, 0.0)),
                ConnectorEnd::Free(CanvasPoint::new(300.0, 0.0)),
                ConnectorRoute::Straight,
                true,
            );
            arrow.label = label.to_string();
            arrow.font = font;
            board.add_element(WhiteboardElement::new(
                ElementKind::Connector(arrow),
                CanvasRect::default(),
            ));
        }
    });

    let destination = root.path().join("Plan export");
    ExportJob::new(&workspace, &[board], ExportFormat::Html, &destination)
        .unwrap()
        .run(&mut workspace)
        .unwrap();

    let html = std::fs::read_to_string(destination.join("Plan.html")).unwrap();
    assert!(html.contains("<div class=\"arrow-label\"><span>plain</span>"));
    assert!(html.contains("<div class=\"arrow-label mono\"><span>typed</span>"));
}
