//! The sample workspace of the first iPad prototype (ADR 0093): a few
//! whiteboards in a small tree, with shapes, sticky notes, texts, arrows,
//! a section, a scene and ink, pages (one showing every block), and a
//! "Thoughts" database of drafts. Made through the core's public API only, like everything the
//! app does. Its words are the app's: British English.

use atelier_core::{
    BlockFont, BlockKind, BoardText, BoardTextSize, CanvasPoint, CanvasRect, CanvasSize, Connector,
    ConnectorEnd, ConnectorRoute, DocumentId, DocumentKind, ElementId, ElementKind, OptionColor,
    Shape, ShapeForm, Stroke, StrokeColor, StrokePoint, StrokeTool, Whiteboard, WhiteboardElement,
    Workspace,
};

use crate::sample_page::{ShowcaseLinks, add_showcase};

/// When the sample's strokes were drawn: 2026-12-19, in seconds since
/// 2001-01-01 (the strokes' clock). Fixed, so the sample is the same every
/// time.
const SAMPLE_STROKE_TIME: f64 = 787_795_200.0;

/// The ink width of the sample's handwriting, in sixteenths of a unit (3
/// units).
const HANDWRITING_WIDTH: u16 = 48;

/// What [`fill_sample_workspace`] made, for the tests and the app's first
/// screen.
#[derive(Clone, Debug)]
pub struct SampleDocuments {
    /// The first board the app opens: "Welcome board".
    pub welcome_board: DocumentId,
    /// A board inside it: "Project map".
    pub project_map: DocumentId,
    /// A board of ink only: "Sketches".
    pub sketches: DocumentId,
    /// The "Thoughts" database.
    pub thoughts: DocumentId,
    /// The whiteboards of the drafts in "Thoughts", one per row.
    pub thought_boards: Vec<DocumentId>,
    /// The page "Read me".
    pub read_me: DocumentId,
    /// The page "Page showcase", a card of the welcome board.
    pub showcase: DocumentId,
}

/// Fills an empty workspace with the sample content and saves it.
///
/// # Panics
///
/// If the workspace is read-only: the app only fills a workspace it has
/// just made.
pub fn fill_sample_workspace(
    workspace: &mut Workspace,
) -> Result<SampleDocuments, atelier_core::StoreError> {
    let read_me = add_read_me(workspace);
    let welcome_board = workspace.create_whiteboard("Welcome board");
    workspace.edit_whiteboard(welcome_board, fill_welcome_board);
    let project_map = workspace
        .create_on_whiteboard(
            welcome_board,
            DocumentKind::Whiteboard,
            "Project map",
            CanvasPoint::new(720.0, 360.0),
        )
        .expect("the welcome board is a whiteboard of the tree");
    workspace.edit_whiteboard(project_map, fill_project_map);
    let notes = workspace
        .create_on_whiteboard(
            welcome_board,
            DocumentKind::Page,
            "Meeting notes",
            CanvasPoint::new(720.0, 450.0),
        )
        .expect("the welcome board is a whiteboard of the tree");
    write_lines(
        workspace,
        notes,
        &[
            "Pencil for ink, finger to move around.",
            "Undo: tap with two fingers.",
        ],
    );
    let sketches = workspace.create_whiteboard("Sketches");
    workspace.edit_whiteboard(sketches, |board| {
        add_ink(board, &wave(0.0, 0.0, 600.0, 40.0), OptionColor::Blue);
        add_ink(board, &circle(300.0, 200.0, 90.0), OptionColor::Red);
        add_ink(board, &wave(0.0, 360.0, 600.0, 20.0), OptionColor::Default);
    });
    let (thoughts, thought_boards) = add_thoughts(workspace);
    let showcase = add_showcase(
        workspace,
        &ShowcaseLinks {
            welcome_board,
            mentioned_page: notes,
            database: thoughts,
        },
    );
    workspace.save_changes()?;
    Ok(SampleDocuments {
        welcome_board,
        project_map,
        sketches,
        thoughts,
        thought_boards,
        read_me,
        showcase,
    })
}

/// The page "Read me": what the sample is.
fn add_read_me(workspace: &mut Workspace) -> DocumentId {
    let page = workspace.create_page("Read me");
    write_lines(
        workspace,
        page,
        &[
            "This sample workspace shows Atelier's whiteboards on the iPad.",
            "Open the Welcome board to start, or a draft in Thoughts.",
        ],
    );
    page
}

/// Writes `lines` as paragraphs at the start of the page `page_id`.
fn write_lines(workspace: &mut Workspace, page_id: DocumentId, lines: &[&str]) {
    workspace.edit_page(page_id, |page| {
        for (index, line) in lines.iter().enumerate() {
            let block = index + 1;
            if index > 0 {
                page.insert_block_after(index, BlockKind::Paragraph);
            }
            page.replace_text(block, 0..0, line);
        }
    });
}

/// "Thoughts": a database of drafts, each row a page holding the
/// whiteboard of the draft. (Rows are pages in the core today: a database
/// whose rows are whiteboards is still to design, ADR 0093.)
fn add_thoughts(workspace: &mut Workspace) -> (DocumentId, Vec<DocumentId>) {
    let thoughts = workspace.create_database("Thoughts");
    let drafts = [
        ("A garden by the window", "Herbs?", OptionColor::Green),
        ("Gift ideas", "Books, a lamp", OptionColor::Pink),
        ("Weekend trip", "Train at 9", OptionColor::Blue),
    ];
    let mut boards = Vec::new();
    for (title, note, color) in drafts {
        let row = workspace
            .add_database_row(thoughts, title)
            .expect("Thoughts is a database");
        let board = workspace
            .create_sub_whiteboard(row, 1, title)
            .expect("a row is a page");
        workspace.edit_whiteboard(board, |board| {
            let sticky = add_sticky_note(board, 0.0, 0.0, note);
            board.change_element(sticky, |element| element.set_color(color));
            add_ink(board, &wave(-20.0, 180.0, 240.0, 12.0), color);
        });
        boards.push(board);
    }
    (thoughts, boards)
}

/// The welcome board: a section with sticky notes, shapes joined by
/// arrows, a big title, ink (some written on a shape) and a scene.
fn fill_welcome_board(board: &mut Whiteboard) {
    let section = board.add_element(WhiteboardElement::new(
        ElementKind::Section {
            title: "This week".to_string(),
            color: OptionColor::Blue,
        },
        rect(-60.0, -60.0, 660.0, 420.0),
    ));
    let title = board.add_element(WhiteboardElement::new(
        ElementKind::Text(BoardText {
            text: "Week plan".to_string(),
            size: BoardTextSize::Huge,
            color: OptionColor::Default,
            font: BlockFont::Serif,
        }),
        rect(0.0, -180.0, 420.0, 72.0),
    ));
    let monday = add_sticky_note(board, 0.0, 0.0, "Monday\nCall the plumber");
    let tuesday = add_sticky_note(board, 200.0, 0.0, "Tuesday\nSketch the shelf");
    let idea = add_shape(
        board,
        ShapeForm::Ellipse,
        rect(0.0, 200.0, 144.0, 100.0),
        "Idea",
    );
    let decide = add_shape(
        board,
        ShapeForm::Diamond,
        rect(240.0, 190.0, 144.0, 120.0),
        "Decide?",
    );
    let data = add_shape(
        board,
        ShapeForm::Cylinder,
        rect(460.0, 200.0, 110.0, 100.0),
        "Data",
    );
    add_arrow(board, idea, decide, ConnectorRoute::Curved, "maybe");
    add_arrow(board, decide, data, ConnectorRoute::Elbow, "");
    add_arrow(board, monday, tuesday, ConnectorRoute::Straight, "");
    let note = add_text(
        board,
        rect(0.0, 420.0, 360.0, 40.0),
        "Ink stays on its shape.",
    );
    // Handwriting on the diamond: it belongs to it and moves with it.
    add_ink(board, &wave(270.0, 270.0, 80.0, 6.0), OptionColor::Default);
    // A highlighter over the note, and a red circle around the title.
    let mut highlight = stroke(&[(0.0, 440.0), (360.0, 440.0)], OptionColor::Yellow);
    highlight.tool = StrokeTool::Highlighter;
    highlight.width = 320;
    board.add_stroke(highlight);
    add_ink(board, &circle(210.0, -144.0, 230.0), OptionColor::Red);
    if let Some(scene) = board.create_scene(&[section, title, monday, tuesday, note]) {
        board.rename_scene(scene, "This week");
    }
    add_gesture_notes(board);
}

/// What the hands do on the iPad, as sticky notes under the rest of the
/// welcome board (ADR 0093).
fn add_gesture_notes(board: &mut Whiteboard) {
    add_text(board, rect(0.0, 540.0, 420.0, 40.0), "How to use it");
    let gestures = [
        ("Write anywhere with the Pencil", OptionColor::Yellow),
        (
            "One finger moves around, two fingers zoom",
            OptionColor::Blue,
        ),
        ("Tap to select, then drag", OptionColor::Green),
        (
            "Long-press the empty board for a lasso",
            OptionColor::Purple,
        ),
        ("Tap with two fingers to undo", OptionColor::Pink),
    ];
    for (index, (text, color)) in gestures.into_iter().enumerate() {
        let note = add_sticky_note(board, index as f32 * 200.0, 600.0, text);
        board.change_element(note, |element| element.set_color(color));
    }
}

/// The project map: a small diagram of four shapes.
fn fill_project_map(board: &mut Whiteboard) {
    let shapes = [
        ("Ideas", ShapeForm::Ellipse, 0.0, 0.0),
        ("Plan", ShapeForm::Rectangle, 260.0, 0.0),
        ("Build", ShapeForm::Rectangle, 520.0, 0.0),
        ("Share", ShapeForm::Pill, 780.0, 0.0),
    ];
    let ids: Vec<ElementId> = shapes
        .iter()
        .map(|(text, form, x, y)| add_shape(board, *form, rect(*x, *y, 160.0, 100.0), text))
        .collect();
    for pair in ids.windows(2) {
        add_arrow(board, pair[0], pair[1], ConnectorRoute::Straight, "");
    }
    add_ink(board, &wave(20.0, 140.0, 860.0, 10.0), OptionColor::Purple);
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> CanvasRect {
    CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height))
}

/// A sticky note: a yellow square with text.
fn add_sticky_note(board: &mut Whiteboard, x: f32, y: f32, text: &str) -> ElementId {
    let mut shape = Shape::new(ShapeForm::StickyNote);
    shape.color = OptionColor::Yellow;
    shape.text = text.to_string();
    board.add_element(WhiteboardElement::new(
        ElementKind::Shape(shape),
        rect(x, y, 160.0, 160.0),
    ))
}

fn add_shape(board: &mut Whiteboard, form: ShapeForm, frame: CanvasRect, text: &str) -> ElementId {
    let mut shape = Shape::new(form);
    shape.filled = false;
    shape.text = text.to_string();
    board.add_element(WhiteboardElement::new(ElementKind::Shape(shape), frame))
}

fn add_text(board: &mut Whiteboard, frame: CanvasRect, text: &str) -> ElementId {
    board.add_element(WhiteboardElement::new(
        ElementKind::Text(BoardText {
            text: text.to_string(),
            size: BoardTextSize::Medium,
            color: OptionColor::Default,
            font: BlockFont::Sans,
        }),
        frame,
    ))
}

fn add_arrow(
    board: &mut Whiteboard,
    from: ElementId,
    to: ElementId,
    route: ConnectorRoute,
    label: &str,
) -> ElementId {
    let held = |element| ConnectorEnd::Attached {
        element,
        side: None,
    };
    let mut arrow = Connector::new(held(from), held(to), route, true);
    arrow.label = label.to_string();
    board.add_element(WhiteboardElement::new(
        ElementKind::Connector(arrow),
        CanvasRect::default(),
    ))
}

/// A pen stroke through `places`, one point every 8 ms, in front of
/// everything.
fn add_ink(board: &mut Whiteboard, places: &[(f32, f32)], color: OptionColor) -> ElementId {
    board.add_stroke(stroke(places, color))
}

fn stroke(places: &[(f32, f32)], color: OptionColor) -> Stroke {
    Stroke {
        id: ElementId::new(),
        layer: 0,
        tool: StrokeTool::Pen,
        color: StrokeColor::Named(color),
        width: HANDWRITING_WIDTH,
        started_at: SAMPLE_STROKE_TIME,
        points: places
            .iter()
            .enumerate()
            .map(|(index, (x, y))| StrokePoint::new(CanvasPoint::new(*x, *y), index as u32 * 8))
            .collect(),
        transform: None,
        mask: None,
        random_seed: 0,
        engine: None,
    }
}

/// A wavy line from (`x`, `y`), `width` long, waving `height` up and down:
/// something like handwriting.
fn wave(x: f32, y: f32, width: f32, height: f32) -> Vec<(f32, f32)> {
    (0..=40)
        .map(|step| {
            let along = step as f32 / 40.0;
            (x + along * width, y + (along * 24.0).sin() * height)
        })
        .collect()
}

/// A circle of `radius` around (`x`, `y`), closed.
fn circle(x: f32, y: f32, radius: f32) -> Vec<(f32, f32)> {
    (0..=48)
        .map(|step| {
            let angle = step as f32 / 48.0 * std::f32::consts::TAU;
            (x + angle.cos() * radius, y + angle.sin() * radius * 0.6)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_holds_boards_in_a_tree_with_every_kind_the_ipad_draws() {
        let mut workspace = Workspace::new();
        let sample = fill_sample_workspace(&mut workspace).unwrap();

        let welcome = workspace.open_whiteboard(sample.welcome_board).unwrap();
        let kinds: Vec<&ElementKind> = welcome
            .elements
            .iter()
            .map(|element| &element.kind)
            .collect();
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, ElementKind::Section { .. }))
        );
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, ElementKind::Text(_)))
        );
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, ElementKind::Connector(_)))
        );
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, ElementKind::Document(_)))
        );
        assert!(welcome.strokes.len() >= 3);
        assert_eq!(welcome.scenes.len(), 1);
        assert!(
            welcome
                .elements
                .iter()
                .any(|element| element.text() == Some("Tap with two fingers to undo")),
            "the board teaches the gestures"
        );
        welcome.validate().unwrap();

        let diamond = welcome
            .elements
            .iter()
            .find(|element| element.text() == Some("Decide?"))
            .unwrap();
        assert_eq!(welcome.ink_on(diamond.id).len(), 1, "ink is written on it");

        let project_map = workspace.info(sample.project_map).unwrap();
        assert_eq!(project_map.parent, Some(sample.welcome_board));
        assert_eq!(project_map.kind, DocumentKind::Whiteboard);

        let thoughts = workspace.info(sample.thoughts).unwrap();
        assert_eq!(thoughts.kind, DocumentKind::Database);
        assert_eq!(thoughts.children.len(), 3);
        assert_eq!(sample.thought_boards.len(), 3);
        for board in &sample.thought_boards {
            assert_eq!(
                workspace.info(*board).unwrap().kind,
                DocumentKind::Whiteboard
            );
        }
        assert_eq!(
            workspace.root_documents(),
            [
                sample.read_me,
                sample.welcome_board,
                sample.sketches,
                sample.thoughts
            ]
        );
    }

    #[test]
    fn the_showcase_page_is_a_valid_card_of_the_welcome_board() {
        let mut workspace = Workspace::new();
        let sample = fill_sample_workspace(&mut workspace).unwrap();

        workspace
            .open_page(sample.showcase)
            .unwrap()
            .validate()
            .unwrap();
        let welcome = workspace.open_whiteboard(sample.welcome_board).unwrap();
        assert!(welcome.card_of(sample.showcase).is_some());
    }
}
