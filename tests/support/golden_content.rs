//! The content of a golden workspace (ADR 0037): a little of every kind
//! of thing a workspace keeps, so that every new version proves it still
//! reads all of it.
//!
//! Shared by `examples/make_golden_workspace.rs`, which makes the golden
//! workspace of a release, and `tests/golden.rs`, which checks that this
//! content comes back whole after saving.
//!
//! When Atelier learns to keep something new (a block kind, a property
//! type, a setting…), add it here: the next golden workspace will hold it.

use atelier_core::{
    Block, BlockFont, BlockKind, BoardText, BoardTextSize, CalendarDate, CanvasPoint, CanvasRect,
    Caret, Connector, ConnectorEnd, ConnectorRoute, CoverPattern, Currency, DocumentId,
    DocumentKind, ElementId, ElementKind, Filter, FilterCondition, NumberFormat, NumberStyle,
    OptionColor, PageCover, PageIcon, PropertyType, PropertyValue, SECTION_SIZE, SHAPE_SIZE, Shape,
    ShapeForm, SortDirection, Stroke, StrokePoint, StrokeTool, TEXT_SIZE, TextMark, TextStyle,
    TextTable, TimeOfDay, ViewLayout, ViewSource, ViewStart, ViewsOwner, WhiteboardElement,
    Workspace, WorkspaceSettings,
};

/// The smallest image there is: a GIF of one pixel.
const ONE_PIXEL_GIF: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xff, 0xff, 0xff,
    0x00, 0x00, 0x00, 0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
];

/// Fills `workspace` with every kind of content, and saves it.
pub fn fill_every_kind(workspace: &mut Workspace) {
    workspace.rename_workspace("Golden workspace");
    workspace.set_settings(WorkspaceSettings {
        default_reminder_time: TimeOfDay::new(9, 30).unwrap(),
    });
    page_with_every_block(workspace);
    let database = database_with_every_property(workspace);
    page_with_views_of(workspace, database);
    whiteboard_with_cards(workspace);
    page_with_an_image_cover(workspace);
    let binned = workspace.create_page("In the Bin");
    workspace
        .create_sub_page(binned, 1, "Binned with its parent")
        .unwrap();
    workspace.move_to_trash(binned).unwrap();
    // Built by hand: checked before it is saved for good.
    workspace.validate().expect("the golden content is valid");
    workspace.save_changes().unwrap();
}

/// A page holding each block kind, each text style and each font, with a
/// sub-page, an emoji icon and a pattern cover.
fn page_with_every_block(workspace: &mut Workspace) {
    let page = workspace.create_page("Every block");
    workspace.set_document_icon(page, Some(PageIcon::emoji("📚")));
    let image = workspace.add_image(ONE_PIXEL_GIF.to_vec()).unwrap();
    let file_bytes = b"A file kept in the workspace.\n".to_vec();
    let file_size = file_bytes.len() as u64;
    let file = workspace.add_file(file_bytes).unwrap();
    let styled_text = "bold italic underline struck code link";
    let style_ranges = [
        (0..4, TextStyle::Bold),
        (5..11, TextStyle::Italic),
        (12..21, TextStyle::Underline),
        (22..28, TextStyle::Strikethrough),
        (29..33, TextStyle::Code),
        (
            34..38,
            TextStyle::Link {
                url: "https://example.com".to_string(),
            },
        ),
    ];
    workspace.edit_page(page, |page| {
        page.cover = Some(PageCover::Pattern(CoverPattern::DotGrid));
        let mut styled = Block::new(BlockKind::Paragraph, styled_text);
        styled.marks = style_ranges
            .into_iter()
            .map(|(range, style)| TextMark::new(range, style))
            .collect();
        page.blocks.push(styled);
        for kind in [
            BlockKind::Heading1,
            BlockKind::Heading2,
            BlockKind::Heading3,
            BlockKind::Heading4,
            BlockKind::ToggleHeading1 { open: true },
            BlockKind::ToggleHeading2 { open: false },
            BlockKind::ToggleHeading3 { open: true },
            BlockKind::ToggleHeading4 { open: false },
            BlockKind::Bulleted,
            BlockKind::Numbered,
            BlockKind::Todo { checked: true },
            BlockKind::Todo { checked: false },
            BlockKind::Toggle { open: false },
            BlockKind::Quote,
            BlockKind::Callout,
            BlockKind::Divider,
            BlockKind::Code,
            BlockKind::Equation,
            BlockKind::Image { image },
            BlockKind::File {
                file,
                size: file_size,
            },
        ] {
            let text = match kind {
                BlockKind::Divider | BlockKind::Image { .. } => String::new(),
                BlockKind::Code => "fn main() {}".to_string(),
                BlockKind::Equation => "e^{i\\pi} + 1 = 0".to_string(),
                BlockKind::File { .. } => "notes.txt".to_string(),
                other => format!("{other:?}"),
            };
            page.blocks.push(Block::new(kind, text));
            if kind == BlockKind::Bulleted {
                let mut nested = Block::new(BlockKind::Bulleted, "Nested one level");
                nested.depth = 1;
                page.blocks.push(nested);
            }
        }
        for font in [BlockFont::Serif, BlockFont::Mono] {
            let mut block = Block::new(BlockKind::Paragraph, format!("In {font:?}"));
            block.font = font;
            page.blocks.push(block);
        }
        page.blocks
            .push(Block::new(BlockKind::Paragraph, "Inline objects: "));
    });
    let sub_page = workspace
        .create_sub_page(page, 1, "A sub-page")
        .expect("a page takes sub-pages");
    workspace.set_document_icon(sub_page, Some(PageIcon::Symbol("star".to_string())));
    workspace.edit_page(page, |page| {
        let last = page.blocks.len() - 1;
        let end = page.blocks[last].text.len();
        let caret = page
            .insert_mention(Caret::new(last, end), sub_page)
            .unwrap();
        let caret = page.insert_equation(caret, "x^2").unwrap();
        page.insert_date(caret, CalendarDate::new(2026, 12, 14).unwrap())
            .unwrap();
    });
}

/// A database with a property of each type, a row with each value, and a
/// view of each layout, sorted and filtered.
fn database_with_every_property(workspace: &mut Workspace) -> DocumentId {
    let database = workspace.create_database("Every property");
    let mut add =
        |name: &str, kind: PropertyType| workspace.add_property(database, name, kind).unwrap();
    let text = add("Text", PropertyType::Text);
    let number = add(
        "Number",
        PropertyType::Number {
            format: NumberFormat {
                style: NumberStyle::Currency(Currency::Euro),
                decimal_places: Some(2),
            },
        },
    );
    let select = add(
        "Select",
        PropertyType::Select {
            options: Vec::new(),
        },
    );
    let tags = add(
        "Tags",
        PropertyType::MultiSelect {
            options: Vec::new(),
        },
    );
    let status = add("Status", PropertyType::status_with_default_options());
    let checkbox = add("Checkbox", PropertyType::Checkbox);
    let url = add("URL", PropertyType::Url);
    let email = add("Email", PropertyType::Email);
    let phone = add("Phone", PropertyType::Phone);
    add("Created", PropertyType::CreatedTime);
    add("Edited", PropertyType::LastEditedTime);
    let date = add("Date", PropertyType::Date);
    let urgent = workspace
        .add_option(database, select, "Urgent", OptionColor::Red)
        .unwrap();
    let home = workspace
        .add_option(database, tags, "Home", OptionColor::Green)
        .unwrap();
    let work = workspace
        .add_option(database, tags, "Work", OptionColor::Blue)
        .unwrap();
    let in_progress = match &workspace
        .database(database)
        .unwrap()
        .source()
        .property(status)
    {
        Some(property) => match &property.kind {
            PropertyType::Status { options } => options[1].option.id,
            _ => unreachable!("a status property"),
        },
        None => unreachable!("the property was just added"),
    };

    let row = workspace.add_database_row(database, "A full row").unwrap();
    for (property, value) in [
        (text, PropertyValue::Text("Some text".to_string())),
        (number, PropertyValue::Number(12.5)),
        (select, PropertyValue::Select(urgent)),
        (tags, PropertyValue::MultiSelect(vec![home, work])),
        (status, PropertyValue::Status(in_progress)),
        (checkbox, PropertyValue::Checkbox(true)),
        (url, PropertyValue::Url("https://example.com".to_string())),
        (
            email,
            PropertyValue::Email("someone@example.com".to_string()),
        ),
        (phone, PropertyValue::Phone("+33 1 23 45 67 89".to_string())),
        (
            date,
            PropertyValue::Date {
                start: CalendarDate::new(2026, 12, 14).unwrap(),
                end: Some(CalendarDate::new(2026, 12, 18).unwrap()),
                reminder: None,
            },
        ),
    ] {
        workspace.set_property_value(row, property, value).unwrap();
    }
    workspace
        .add_database_row(database, "An empty row")
        .unwrap();

    let table = workspace.views(ViewsOwner::Database(database)).unwrap()[0].id;
    workspace
        .edit_views(ViewsOwner::Database(database), |views| {
            views.set_sort(table, number, SortDirection::Descending)?;
            views.add_filter(
                table,
                Filter {
                    property: text,
                    condition: FilterCondition::IsNotEmpty,
                },
            )?;
            views.set_property_hidden(table, phone, true)?;
            views.add_view("Gallery", ViewLayout::Gallery);
            views.add_view(
                "Board",
                ViewLayout::Board {
                    group_by: Some(status),
                },
            );
            Ok(())
        })
        .unwrap();
    database
}

/// A page showing `database` in a view block, and holding a database of
/// its own.
fn page_with_views_of(workspace: &mut Workspace, database: DocumentId) {
    let page = workspace.create_page("Views in a page");
    workspace
        .create_database_view(
            page,
            1,
            ViewSource::Existing {
                database,
                start: ViewStart::NewView,
            },
        )
        .unwrap();
    workspace
        .create_database_view(
            page,
            1,
            ViewSource::New {
                title: "Made in the page".to_string(),
            },
        )
        .unwrap();
    workspace
        .create_sub_database(page, 1, "A sub-database")
        .unwrap();
}

/// A whiteboard with a card of each kind, and a whiteboard inside it.
fn whiteboard_with_cards(workspace: &mut Workspace) {
    let whiteboard = workspace.create_whiteboard("Ideas");
    workspace.set_document_icon(whiteboard, Some(PageIcon::emoji("💡")));
    for (kind, title, x) in [
        (DocumentKind::Page, "A page card", 0.0),
        (DocumentKind::Database, "A database card", 320.0),
        (DocumentKind::Whiteboard, "A whiteboard card", 640.0),
    ] {
        workspace
            .create_on_whiteboard(whiteboard, kind, title, CanvasPoint::new(x, 40.0))
            .unwrap();
    }
    elements_of_every_kind(workspace, whiteboard);
}

/// Everything a whiteboard can hold besides its cards, with a scene.
fn elements_of_every_kind(workspace: &mut Workspace, whiteboard: DocumentId) {
    let linked = workspace.create_page("Linked from a board");
    workspace.place_link_on_whiteboard(whiteboard, linked, CanvasPoint::new(0.0, 240.0));
    let image = workspace.add_image(ONE_PIXEL_GIF.to_vec()).unwrap();
    let mut shape = Shape::new(ShapeForm::Cylinder);
    shape.text = "Text in\na shape".to_string();
    shape.color = OptionColor::Green;
    let mut table = TextTable::new(2, 2);
    table.set_cell(0, 1, "A cell");
    workspace.edit_whiteboard(whiteboard, |board| {
        let held = |index: usize| ConnectorEnd::Attached {
            element: board.elements[index].id,
            side: None,
        };
        let mut arrow = Connector::new(held(0), held(1), ConnectorRoute::Curved, true);
        arrow.label = "leads to".to_string();
        arrow.font = BlockFont::Serif;
        let kinds = [
            (ElementKind::Connector(arrow), CanvasRect::default()),
            (
                ElementKind::Section {
                    title: "A section".to_string(),
                    color: OptionColor::Blue,
                },
                CanvasRect::new(CanvasPoint::new(-24.0, 480.0), SECTION_SIZE),
            ),
            (
                ElementKind::Shape(shape),
                CanvasRect::new(CanvasPoint::new(0.0, 504.0), SHAPE_SIZE),
            ),
            (
                ElementKind::Text(BoardText {
                    text: "Free text".to_string(),
                    size: BoardTextSize::Large,
                    color: OptionColor::Red,
                    font: BlockFont::Serif,
                }),
                CanvasRect::new(CanvasPoint::new(240.0, 504.0), TEXT_SIZE),
            ),
            (
                ElementKind::Table(table),
                CanvasRect::new(CanvasPoint::new(240.0, 600.0), SHAPE_SIZE),
            ),
            (
                ElementKind::Image { image },
                CanvasRect::new(CanvasPoint::new(600.0, 504.0), SHAPE_SIZE),
            ),
        ];
        let added: Vec<_> = kinds
            .into_iter()
            .map(|(kind, frame)| board.add_element(WhiteboardElement::new(kind, frame)))
            .collect();
        let stroke = board.add_stroke(Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Highlighter,
            color: atelier_core::StrokeColor::Named(OptionColor::Yellow),
            width: 200,
            started_at: 1_800_000_000_000.0 / 1000.0,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
            points: vec![
                StrokePoint::new(CanvasPoint::new(10.0, 700.0), 0),
                StrokePoint::new(CanvasPoint::new(90.5, 712.0), 16),
            ],
        });
        board.create_scene(&[added[1], stroke]);
    });
}

/// A page whose cover is an image.
fn page_with_an_image_cover(workspace: &mut Workspace) {
    let page = workspace.create_page("Image cover");
    let image = workspace.add_image(ONE_PIXEL_GIF.to_vec()).unwrap();
    workspace.edit_page(page, |page| {
        page.cover = Some(PageCover::Image {
            image,
            vertical_position: 30,
        });
    });
}
