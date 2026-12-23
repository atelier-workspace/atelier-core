//! Elements of a whiteboard as an SVG picture that stands on its own: what
//! "Copy as SVG" and "Export scene" give. Unlike the board of an HTML
//! export ([`board_html`](super::board_html)), it holds no HTML, which
//! drawing apps don't read: its text is SVG text.
//!
//! SVG text doesn't wrap, and the core has no fonts to measure it with. The
//! app, which has laid the text out to show it, says where each line goes
//! ([`BoardSvgText`]).

use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::ElementId;
use crate::whiteboard::{
    CanvasPoint, CanvasRect, Drawn, ElementKind, SECTION_TITLE_HEIGHT, ShapeForm, Whiteboard,
    WhiteboardElement, arrowhead,
};

use super::board_html::{line, line_color, number, points, rect, stroke, tint};
use super::html_files::escape;

/// The empty space kept around the drawing, in canvas units.
const MARGIN: f32 = 24.0;

/// One line of an element's text, where the app shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardSvgText {
    /// The element it belongs to, drawn right before it.
    pub element: ElementId,
    /// The line, as shown.
    pub text: String,
    /// Where it starts: its left end, on its baseline, in canvas units.
    pub start: CanvasPoint,
    /// The height of its letters, in canvas units.
    pub font_size: f32,
}

/// The elements and strokes `ids` of `whiteboard` as an SVG document, back
/// to front, on a transparent background. Unknown ids are left out; `None`
/// when nothing is left to draw. Cards, tables, images and files are drawn
/// as cards holding their `texts`.
pub fn board_svg(
    whiteboard: &Whiteboard,
    ids: &[ElementId],
    texts: &[BoardSvgText],
) -> Option<String> {
    let chosen: Vec<Drawn<'_>> = whiteboard
        .drawing_order()
        .into_iter()
        .filter(|drawn| ids.contains(&drawn.id()))
        .collect();
    let drawn_ids: Vec<ElementId> = chosen.iter().map(Drawn::id).collect();
    let mut bounds = whiteboard.bounds_of_all(&drawn_ids)?;
    let has_section = chosen.iter().any(|drawn| {
        matches!(drawn, Drawn::Element(element) if matches!(element.kind, ElementKind::Section { .. }))
    });
    if has_section {
        // A section's title is above its frame.
        bounds.origin.y -= SECTION_TITLE_HEIGHT;
        bounds.size.height += SECTION_TITLE_HEIGHT;
    }
    let bounds = bounds.grown_by(MARGIN);
    let paths = whiteboard.drawn_connector_paths();
    let (width, height) = (number(bounds.size.width), number(bounds.size.height));
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"{} {} {width} {height}\">\n",
        number(bounds.origin.x),
        number(bounds.origin.y),
    );
    for drawn in chosen {
        match drawn {
            Drawn::Stroke(drawn_stroke) => svg.push_str(&stroke(drawn_stroke)),
            Drawn::Element(drawn_element) => {
                svg.push_str(&element(drawn_element, paths.get(&drawn_element.id)));
                for text in texts.iter().filter(|text| text.element == drawn_element.id) {
                    svg.push_str(&text_line(drawn_element, text));
                }
            }
        }
    }
    svg.push_str("</svg>\n");
    Some(svg)
}

/// One element without its text; `path` is the one an arrow is drawn along.
fn element(element: &WhiteboardElement, path: Option<&Vec<CanvasPoint>>) -> String {
    let frame = element.frame;
    match &element.kind {
        ElementKind::Shape(shape) if shape.form == ShapeForm::StickyNote => {
            filled_rect(frame, 2.0, note_paper(shape.color), "none")
        }
        ElementKind::Shape(shape) => {
            let outline = shape.form.outline(frame);
            let color = line_color(shape.color);
            let fill = if shape.filled {
                tint(shape.color)
            } else {
                "none"
            };
            let mut svg = format!(
                "<polygon points=\"{}\" fill=\"{fill}\" stroke=\"{color}\" stroke-width=\"1.5\" stroke-linejoin=\"round\"/>\n",
                points(&outline.edge)
            );
            if let Some(inner_line) = outline.inner_line {
                svg.push_str(&line(&inner_line, color));
            }
            svg
        }
        ElementKind::Section { color, .. } => filled_rect(frame, 10.0, tint(*color), "none"),
        ElementKind::Connector(connector) => {
            let Some(path) = path else {
                return String::new();
            };
            let color = line_color(connector.color);
            let mut svg = line(path, color);
            if connector.end_arrow
                && let Some(head) = arrowhead(path)
            {
                svg.push_str(&line(&head, color));
            }
            let backwards: Vec<CanvasPoint> = path.iter().rev().copied().collect();
            if connector.start_arrow
                && let Some(head) = arrowhead(&backwards)
            {
                svg.push_str(&line(&head, color));
            }
            svg
        }
        ElementKind::Text(_) => String::new(),
        ElementKind::Document(_)
        | ElementKind::Link(_)
        | ElementKind::Table(_)
        | ElementKind::Image { .. }
        | ElementKind::File { .. } => {
            filled_rect(frame, 10.0, "#ffffff", line_color(OptionColor::Gray))
        }
    }
}

/// A rectangle with round corners.
fn filled_rect(frame: CanvasRect, radius: f32, fill: &str, edge: &str) -> String {
    format!(
        "<rect {} rx=\"{radius}\" fill=\"{fill}\" stroke=\"{edge}\"/>\n",
        rect(frame)
    )
}

/// One line of the text of `element`.
fn text_line(element: &WhiteboardElement, line: &BoardSvgText) -> String {
    let color = match &element.kind {
        ElementKind::Text(text) => line_color(text.color),
        ElementKind::Section { color, .. } => line_color(*color),
        _ => line_color(OptionColor::Default),
    };
    let family = match element.font().unwrap_or(BlockFont::Sans) {
        BlockFont::Sans => "system-ui, -apple-system, Helvetica, Arial, sans-serif",
        BlockFont::Serif => "ui-serif, Georgia, serif",
        BlockFont::Mono => "ui-monospace, Menlo, monospace",
    };
    // An arrow passes behind its label: an edge of paper around the letters
    // keeps them readable.
    let halo = match element.kind {
        ElementKind::Connector(_) => {
            " stroke=\"#ffffff\" stroke-width=\"6\" stroke-linejoin=\"round\" paint-order=\"stroke\""
        }
        _ => "",
    };
    format!(
        "<text x=\"{}\" y=\"{}\" font-family=\"{family}\" font-size=\"{}\" fill=\"{color}\"{halo} xml:space=\"preserve\">{}</text>\n",
        number(line.start.x),
        number(line.start.y),
        number(line.font_size),
        escape(&line.text)
    )
}

/// The paper of a sticky note: richer than the inside of a shape.
fn note_paper(color: OptionColor) -> &'static str {
    match color {
        OptionColor::Default => "#ffffff",
        OptionColor::Gray => "#e9e9ea",
        OptionColor::Brown => "#ffddca",
        OptionColor::Orange => "#ffdab3",
        OptionColor::Yellow => "#f8e3ab",
        OptionColor::Green => "#c2f3cb",
        OptionColor::Blue => "#b8ecff",
        OptionColor::Purple => "#f4d7ff",
        OptionColor::Pink => "#ffd1ec",
        OptionColor::Red => "#ffd2cc",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whiteboard::{
        CanvasSize, Connector, ConnectorEnd, ConnectorRoute, Shape, StrokeColor, stroke_through,
    };

    fn shape(form: ShapeForm, x: f32) -> WhiteboardElement {
        let frame = CanvasRect::new(CanvasPoint::new(x, 0.0), CanvasSize::new(100.0, 80.0));
        WhiteboardElement::new(ElementKind::Shape(Shape::new(form)), frame)
    }

    fn line_of(element: ElementId, text: &str) -> BoardSvgText {
        BoardSvgText {
            element,
            text: text.to_string(),
            start: CanvasPoint::new(10.0, 40.0),
            font_size: 16.0,
        }
    }

    #[test]
    fn only_what_is_asked_for_is_drawn_framed_by_it() {
        let mut board = Whiteboard::new("Plan");
        let circle = board.add_element(shape(ShapeForm::Ellipse, 0.0));
        let far_away = board.add_element(shape(ShapeForm::Diamond, 5000.0));
        let texts = [line_of(circle, "Here"), line_of(far_away, "There")];

        let svg = board_svg(&board, &[circle], &texts).unwrap();

        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("width=\"148\" height=\"128\" viewBox=\"-24 -24 148 128\""));
        assert_eq!(svg.matches("<polygon").count(), 1);
        assert!(svg.contains(">Here</text>") && !svg.contains("There"));
    }

    #[test]
    fn nothing_on_the_board_gives_no_picture() {
        let board = Whiteboard::new("Plan");
        assert_eq!(board_svg(&board, &[], &[]), None);
        assert_eq!(board_svg(&board, &[ElementId::new()], &[]), None);
    }

    #[test]
    fn text_is_escaped_and_never_html() {
        let mut board = Whiteboard::new("Plan");
        let note = board.add_element(shape(ShapeForm::StickyNote, 0.0));
        let svg = board_svg(&board, &[note], &[line_of(note, "a < b & <script>")]).unwrap();
        assert!(svg.contains("a &lt; b &amp; &lt;script&gt;</text>"));
        assert!(!svg.contains("foreignObject") && !svg.contains("<script>"));
    }

    #[test]
    fn the_text_of_an_arrow_is_in_its_font() {
        let mut board = Whiteboard::new("Plan");
        let mut connector = Connector::new(
            ConnectorEnd::Free(CanvasPoint::new(0.0, 0.0)),
            ConnectorEnd::Free(CanvasPoint::new(200.0, 0.0)),
            ConnectorRoute::Straight,
            true,
        );
        connector.label = "then".to_string();
        let arrow = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(connector),
            CanvasRect::default(),
        ));
        for (font, family) in [
            (BlockFont::Sans, "system-ui"),
            (BlockFont::Serif, "ui-serif"),
            (BlockFont::Mono, "ui-monospace"),
        ] {
            board.change_element(arrow, |arrow| arrow.set_font(font));
            let svg = board_svg(&board, &[arrow], &[line_of(arrow, "then")]).unwrap();
            assert!(svg.contains(&format!("font-family=\"{family}")), "{svg}");
        }
    }

    #[test]
    fn arrows_and_ink_are_drawn_too() {
        let mut board = Whiteboard::new("Plan");
        let arrow = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(
                ConnectorEnd::Free(CanvasPoint::new(0.0, 0.0)),
                ConnectorEnd::Free(CanvasPoint::new(200.0, 0.0)),
                ConnectorRoute::Straight,
                true,
            )),
            CanvasRect::new(CanvasPoint::new(0.0, 0.0), CanvasSize::new(0.0, 0.0)),
        ));
        let mut stroke = stroke_through(&[(0.0, 50.0), (80.0, 60.0)]);
        stroke.color = StrokeColor::Named(OptionColor::Red);
        let ink = board.add_stroke(stroke);
        let svg = board_svg(&board, &[arrow, ink], &[]).unwrap();
        // The arrow, its head, and the stroke.
        assert_eq!(svg.matches("<polyline").count(), 3);
        assert!(svg.contains(line_color(OptionColor::Red)));
    }

    #[test]
    fn a_held_arrow_stops_outside_of_the_shapes() {
        let mut board = Whiteboard::new("Plan");
        let left = board.add_element(shape(ShapeForm::Rectangle, 0.0));
        let right = board.add_element(shape(ShapeForm::Ellipse, 400.0));
        let held = |element| ConnectorEnd::Attached {
            element,
            side: None,
        };
        let arrow = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(
                held(left),
                held(right),
                ConnectorRoute::Straight,
                true,
            )),
            CanvasRect::default(),
        ));

        let svg = board_svg(&board, &[left, right, arrow], &[]).unwrap();

        let drawn = board.drawn_connector_path(arrow).unwrap();
        let head = arrowhead(&drawn).unwrap();
        for expected in [points(&drawn), points(&head)] {
            assert!(
                svg.contains(&format!("<polyline points=\"{expected}\"")),
                "{expected} is not in {svg}"
            );
        }
        assert_ne!(Some(drawn), board.connector_path(arrow));
    }
}
