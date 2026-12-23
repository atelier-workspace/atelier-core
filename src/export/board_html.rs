//! A whiteboard in an HTML export: one SVG drawing, the size of what is on
//! the board, with the same lines as in the app (ADR 0067).
//!
//! Shapes, arrows and strokes are SVG shapes; everything holding text (the
//! cards, the text of shapes, the tables) is HTML placed inside the
//! drawing, so it can be selected and its links followed.

use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::text_table::TextTable;
use crate::whiteboard::{
    CanvasPoint, CanvasRect, CanvasSize, Drawn, ElementKind, SECTION_TITLE_HEIGHT, Stroke,
    StrokeColor, StrokeTool, Whiteboard, WhiteboardElement, arrowhead, path_middle,
};

use super::FileLinks;
use super::html_files::{document_link, escape, file_size, text_table_rows};

/// The empty space kept around the board's elements, in pixels.
const MARGIN: f32 = 32.0;

/// How wide an arrow's label may be.
const LABEL_WIDTH: f32 = 160.0;

/// How tall an arrow's label is.
const LABEL_HEIGHT: f32 = 28.0;

/// How much of the board shows through a highlighter's stroke.
const HIGHLIGHTER_OPACITY: &str = "0.35";

/// What is on `whiteboard`, where it is on the canvas. Empty for an empty
/// board.
pub(super) fn board(whiteboard: &Whiteboard, links: &FileLinks) -> String {
    let drawn = whiteboard.drawing_order();
    let ids: Vec<_> = drawn.iter().map(Drawn::id).collect();
    let Some(bounds) = whiteboard.bounds_of_all(&ids) else {
        return String::new();
    };
    // A section's title is above its frame.
    let bounds = bounds.grown_by(MARGIN + SECTION_TITLE_HEIGHT);
    let paths = whiteboard.drawn_connector_paths();
    let mut html = format!(
        "<div class=\"board\">\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"{} {} {} {}\">\n",
        bounds.size.width.round(),
        bounds.size.height.round(),
        number(bounds.origin.x),
        number(bounds.origin.y),
        number(bounds.size.width),
        number(bounds.size.height),
    );
    for drawn in drawn {
        match drawn {
            Drawn::Stroke(drawn_stroke) => html.push_str(&stroke(drawn_stroke)),
            Drawn::Element(drawn_element) => {
                let path = paths.get(&drawn_element.id);
                html.push_str(&element(drawn_element, path, links));
            }
        }
    }
    html.push_str("</svg>\n</div>\n");
    html
}

/// One element of the board; `path` is an arrow's.
fn element(
    element: &WhiteboardElement,
    path: Option<&Vec<CanvasPoint>>,
    links: &FileLinks,
) -> String {
    let frame = element.frame;
    match &element.kind {
        ElementKind::Document(card) | ElementKind::Link(card) => html_at(
            frame,
            &format!(
                "<div class=\"card\">{}</div>",
                document_link(links, card.document)
            ),
        ),
        ElementKind::Shape(shape) => {
            let outline = shape.form.outline(frame);
            let color = line_color(shape.color);
            let fill = if shape.filled {
                tint(shape.color)
            } else {
                "none"
            };
            let mut svg = format!(
                "<polygon points=\"{}\" fill=\"{fill}\" stroke=\"{color}\" stroke-width=\"2\" stroke-linejoin=\"round\"/>\n",
                points(&outline.edge)
            );
            if let Some(inner_line) = outline.inner_line {
                svg.push_str(&line(&inner_line, color));
            }
            if !shape.text.is_empty() {
                svg.push_str(&html_at(
                    shape.form.text_area(frame),
                    &format!(
                        "<div class=\"shape-text{}\">{}</div>",
                        font_class(shape.font),
                        text(&shape.text)
                    ),
                ));
            }
            svg
        }
        ElementKind::Text(board_text) => html_at(
            // Its box follows the app's letters: the browser's may be wider.
            CanvasRect::new(
                frame.origin,
                CanvasSize::new(frame.size.width * 1.1, frame.size.height),
            ),
            &format!(
                "<div class=\"board-text{}\" style=\"font-size: {}px; color: {}\">{}</div>",
                font_class(board_text.font),
                board_text.size.in_canvas_units(),
                line_color(board_text.color),
                text(&board_text.text)
            ),
        ),
        ElementKind::Section { title, color } => format!(
            "<rect {} rx=\"8\" fill=\"{}\" fill-opacity=\"0.5\" stroke=\"{}\"/>\n<text x=\"{}\" y=\"{}\" class=\"section-title\">{}</text>\n",
            rect(frame),
            tint(*color),
            line_color(*color),
            number(frame.origin.x),
            number(frame.origin.y - 10.0),
            escape(title)
        ),
        ElementKind::Connector(connector) => {
            let Some(mut path) = path.cloned() else {
                return String::new();
            };
            let color = line_color(connector.color);
            let mut svg = line(&path, color);
            if connector.end_arrow
                && let Some(head) = arrowhead(&path)
            {
                svg.push_str(&line(&head, color));
            }
            let middle = path_middle(&path);
            path.reverse();
            if connector.start_arrow
                && let Some(head) = arrowhead(&path)
            {
                svg.push_str(&line(&head, color));
            }
            if !connector.label.is_empty()
                && let Some(middle) = middle
            {
                let around = CanvasRect::between(
                    CanvasPoint::new(middle.x - LABEL_WIDTH / 2.0, middle.y - LABEL_HEIGHT / 2.0),
                    CanvasPoint::new(middle.x + LABEL_WIDTH / 2.0, middle.y + LABEL_HEIGHT / 2.0),
                );
                svg.push_str(&html_at(
                    around,
                    &format!(
                        "<div class=\"arrow-label{}\"><span>{}</span></div>",
                        font_class(connector.font),
                        escape(&connector.label)
                    ),
                ));
            }
            svg
        }
        ElementKind::Table(table) => html_at(frame, &board_table(table)),
        ElementKind::Image { image } => match links.attachment(*image) {
            Some(link) => html_at(
                frame,
                &format!(
                    "<img class=\"board-image\" src=\"{}\" alt=\"\">",
                    escape(link)
                ),
            ),
            None => String::new(),
        },
        ElementKind::File { file, name, size } => {
            let name = escape(name);
            let name = match links.attachment(*file) {
                Some(link) => format!("<a href=\"{}\">{name}</a>", escape(link)),
                None => name,
            };
            html_at(
                frame,
                &format!(
                    "<div class=\"card file\">{name}<span class=\"size\">{}</span></div>",
                    file_size(*size)
                ),
            )
        }
    }
}

/// A line drawn by hand.
pub(super) fn stroke(stroke: &Stroke) -> String {
    let mut path: Vec<CanvasPoint> = stroke
        .points
        .iter()
        .map(|point| stroke.drawn_place(*point))
        .collect();
    if let [only] = path[..] {
        // A dot: a line that goes nowhere shows its round ends.
        path.push(only);
    }
    // Inks this export can't draw are drawn as a pen; a highlighter shows
    // what is under it.
    let opacity = match stroke.tool.drawn_as() {
        StrokeTool::Highlighter | StrokeTool::Watercolor => HIGHLIGHTER_OPACITY,
        _ => "1",
    };
    let color = match stroke.color {
        StrokeColor::Named(named) => line_color(named).to_string(),
        StrokeColor::Rgba {
            red,
            green,
            blue,
            alpha,
        } => {
            let byte = |component: f64| (component.clamp(0.0, 1.0) * 255.0).round() as u8;
            format!(
                "#{:02x}{:02x}{:02x}{:02x}",
                byte(red),
                byte(green),
                byte(blue),
                byte(alpha)
            )
        }
    };
    format!(
        "<polyline points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-opacity=\"{opacity}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n",
        points(&path),
        color,
        number(stroke.canvas_width()),
    )
}

/// The table of an element, filling it.
fn board_table(table: &TextTable) -> String {
    format!(
        "<table class=\"board-table\">{}</table>",
        text_table_rows(table)
    )
}

/// `html` placed in `frame`, inside the drawing.
fn html_at(frame: CanvasRect, html: &str) -> String {
    format!(
        "<foreignObject {}><div xmlns=\"http://www.w3.org/1999/xhtml\" class=\"in-board\">{html}</div></foreignObject>\n",
        rect(frame)
    )
}

/// An open line through `path`.
pub(super) fn line(path: &[CanvasPoint], color: &str) -> String {
    format!(
        "<polyline points=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>\n",
        points(path)
    )
}

/// Text on several lines.
fn text(text: &str) -> String {
    escape(text).replace('\n', "<br/>")
}

/// `x="…" y="…" width="…" height="…"` for `frame`.
pub(super) fn rect(frame: CanvasRect) -> String {
    format!(
        "x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"",
        number(frame.origin.x),
        number(frame.origin.y),
        number(frame.size.width),
        number(frame.size.height)
    )
}

/// Points as SVG writes them: `x,y x,y`.
pub(super) fn points(path: &[CanvasPoint]) -> String {
    path.iter()
        .map(|point| format!("{},{}", number(point.x), number(point.y)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A coordinate with at most two decimals.
pub(super) fn number(value: f32) -> f32 {
    (value * 100.0).round() / 100.0
}

/// The colour of lines and text.
pub(super) fn line_color(color: OptionColor) -> &'static str {
    match color {
        OptionColor::Default => "#2b2a27",
        OptionColor::Gray => "#8a8780",
        OptionColor::Brown => "#8f6a4f",
        OptionColor::Orange => "#c9701f",
        OptionColor::Yellow => "#c29216",
        OptionColor::Green => "#3f8a5b",
        OptionColor::Blue => "#3b6fd8",
        OptionColor::Purple => "#8457b8",
        OptionColor::Pink => "#c04f86",
        OptionColor::Red => "#c8443c",
    }
}

/// The colour inside shapes and sections.
pub(super) fn tint(color: OptionColor) -> &'static str {
    match color {
        OptionColor::Default => "#ffffff",
        OptionColor::Gray => "#eeece7",
        OptionColor::Brown => "#f0e7e0",
        OptionColor::Orange => "#fbe9d8",
        OptionColor::Yellow => "#faf0cf",
        OptionColor::Green => "#e1f0e6",
        OptionColor::Blue => "#e1eafb",
        OptionColor::Purple => "#ede4f7",
        OptionColor::Pink => "#f9e3ee",
        OptionColor::Red => "#fae2e0",
    }
}

/// The class added to a text in `font` (see `html_files::STYLE_SHEET`);
/// nothing for the document's own font.
fn font_class(font: BlockFont) -> &'static str {
    match font {
        BlockFont::Sans => "",
        BlockFont::Serif => " serif",
        BlockFont::Mono => " mono",
    }
}
