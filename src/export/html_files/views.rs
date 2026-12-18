//! A database's views as static HTML: its rows as the view shows them
//! (its filters, sorts and shown properties), with their values drawn as
//! in the app: a table, a board (one column per option) or a gallery of
//! cards.
//!
//! Several views are tabs: radio buttons and their labels, the style
//! sheet showing the panel of the checked one. No script: a click on a
//! label checks its button. Printed, every view is shown.

use crate::database::{
    CardSize, Database, Property, PropertyType, PropertyValue, View, ViewLayout,
};
use crate::dates::CalendarDate;
use crate::ids::DocumentId;
use crate::workspace::Workspace;

use super::values::{find_option, option_class, value_html};
use super::{escape, icon_prefix, icon_text, shown_title};
use crate::export::FileLinks;
use crate::export::plan::ExportPlan;
use crate::export::values::is_exported;

/// What a view needs to be written: the workspace (rows, values, icons),
/// the export's plan (where each row's page is) and the links of the file
/// being written.
pub(super) struct ViewContext<'export> {
    pub(super) workspace: &'export Workspace,
    pub(super) plan: &'export ExportPlan,
    pub(super) links: &'export FileLinks,
}

/// The rows `view` shows, in its order; every row in the database's order
/// without a view.
fn rows_of(
    context: &ViewContext,
    database_id: DocumentId,
    database: &Database,
    view: Option<&View>,
) -> Vec<DocumentId> {
    view.and_then(|view| {
        context
            .workspace
            .rows_shown_by(database_id, view, CalendarDate::today())
            .ok()
    })
    .unwrap_or_else(|| database.source().rows().to_vec())
}

/// A table: the title column, then the properties `view` shows, in its
/// order (every property without a view); one line per row.
fn table_view(
    context: &ViewContext,
    database: &Database,
    view: Option<&View>,
    rows: &[DocumentId],
) -> String {
    let source = database.source();
    let properties: Vec<_> = match view {
        Some(view) => source.shown_properties(view).skip(1).collect(),
        None => source.properties().iter().skip(1).collect(),
    };
    let properties: Vec<_> = properties
        .into_iter()
        .filter(|property| is_exported(property))
        .collect();
    let mut html = String::from("<div class=\"table-scroll\"><table class=\"database\">\n<tr>");
    html.push_str(&format!(
        "<th>{}</th>",
        escape(&source.title_property().name)
    ));
    for property in &properties {
        html.push_str(&format!("<th>{}</th>", escape(&property.name)));
    }
    html.push_str("</tr>\n");
    for &row in rows {
        html.push_str(&format!(
            "<tr><td class=\"row-title\">{}</td>",
            row_link(context, row)
        ));
        let values = context.workspace.property_values(row);
        for property in &properties {
            let value = values.and_then(|values| source.visible_value(values, property.id));
            let class = if value.is_some_and(|value| matches!(value, PropertyValue::Number(_))) {
                " class=\"number\""
            } else {
                ""
            };
            html.push_str(&format!("<td{class}>{}</td>", value_html(property, value)));
        }
        html.push_str("</tr>\n");
    }
    html.push_str("</table></div>\n");
    html
}

/// A row's icon and title, linked to its page when the page is exported.
fn row_link(context: &ViewContext, row: DocumentId) -> String {
    let info = context.workspace.info(row);
    let title = info.map_or("", |info| info.title.as_str());
    let icon = info
        .map(|info| icon_text(info.icon.as_ref()))
        .unwrap_or_default();
    let icon = if icon.is_empty() {
        String::new()
    } else {
        format!("<span class=\"doc-icon\">{icon}</span>")
    };
    match context.plan.document(row) {
        Some(planned) => format!(
            "<a href=\"{}\">{icon}{}</a>",
            escape(&context.links.to_stem(&planned.stem)),
            escape(shown_title(title))
        ),
        None => format!("{icon}{}", escape(shown_title(title))),
    }
}

/// Under a view: how many rows it shows, and the database's CSV file
/// when it is exported.
fn view_footer(context: &ViewContext, database_id: DocumentId, row_count: usize) -> String {
    let count = match row_count {
        1 => "1 row".to_string(),
        count => format!("{count} rows"),
    };
    match context.plan.document(database_id) {
        Some(planned) => format!(
            "<div class=\"view-footer\">{count} · <a href=\"{}\">All rows and properties (CSV)</a></div>\n",
            escape(&context.links.csv(&planned.stem))
        ),
        None => format!("<div class=\"view-footer\">{count}</div>\n"),
    }
}

/// The most views shown as tabs: the style sheet has a rule for each
/// position (see `style.css`). Views past it are left out.
const MAX_TABS: usize = 12;

/// The views of a database, as tabs when there are several; `name` makes
/// the tabs' buttons unique in the page.
pub(super) fn views_html(
    context: &ViewContext,
    database_id: DocumentId,
    database: &Database,
    views: &[View],
    name: &str,
) -> String {
    let mut html = String::new();
    if views.len() > 1 {
        html.push_str("<div class=\"view-tabs\">\n");
        for position in 0..views.len().min(MAX_TABS) {
            html.push_str(&format!(
                "<input type=\"radio\" name=\"{name}\" id=\"{name}-{position}\"{}>",
                if position == 0 { " checked" } else { "" }
            ));
        }
        for (position, view) in views.iter().take(MAX_TABS).enumerate() {
            html.push_str(&format!(
                "<label for=\"{name}-{position}\">{}{}</label>",
                icon_prefix(view.icon.as_ref()),
                escape(&view.name)
            ));
        }
        html.push_str("\n</div>\n");
    }
    html.push_str("<div class=\"view-panels\">\n");
    if views.is_empty() {
        html.push_str(&panel(context, database_id, database, None));
    }
    for view in views.iter().take(MAX_TABS) {
        html.push_str(&panel(context, database_id, database, Some(view)));
    }
    html.push_str("</div>\n");
    html
}

/// One view's panel: its rows laid out as it lays them out, and how many
/// there are.
fn panel(
    context: &ViewContext,
    database_id: DocumentId,
    database: &Database,
    view: Option<&View>,
) -> String {
    let rows = rows_of(context, database_id, database, view);
    let content = match view.map(|view| &view.layout) {
        None | Some(ViewLayout::Table) => table_view(context, database, view, &rows),
        Some(ViewLayout::Gallery) => gallery_view(context, database, view, &rows),
        Some(ViewLayout::Board { .. }) => match view {
            Some(view) => board_view(context, database_id, database, view, &rows),
            None => String::new(),
        },
    };
    format!(
        "<div class=\"view-panel\" data-view=\"{}\">\n{content}{}</div>\n",
        escape(view.map_or("", |view| view.name.as_str())),
        view_footer(context, database_id, rows.len())
    )
}

/// A gallery: a card per row, as big as the view's card size.
fn gallery_view(
    context: &ViewContext,
    database: &Database,
    view: Option<&View>,
    rows: &[DocumentId],
) -> String {
    let size = match view.map(|view| view.card_size) {
        Some(CardSize::Small) => " small",
        Some(CardSize::Large) => " large",
        _ => "",
    };
    let mut html = format!("<div class=\"gallery-view{size}\">\n");
    for row in rows {
        html.push_str(&card(context, database, view, *row, true));
    }
    html.push_str("</div>\n");
    html
}

/// A board: one column per option of the property it groups by (the rows
/// without a value first), each holding its rows' cards. A board grouping
/// by nothing is drawn as a table.
fn board_view(
    context: &ViewContext,
    database_id: DocumentId,
    database: &Database,
    view: &View,
    rows: &[DocumentId],
) -> String {
    let ViewLayout::Board {
        group_by: Some(group_by),
    } = view.layout
    else {
        return table_view(context, database, Some(view), rows);
    };
    let Some(columns) = context
        .workspace
        .board_columns(database_id, view, CalendarDate::today())
    else {
        return table_view(context, database, Some(view), rows);
    };
    let source = database.source();
    let grouping = source.property(group_by);
    let mut html = String::from("<div class=\"board-view\">\n");
    for column in columns {
        let option = column
            .option
            .and_then(|option| grouping.and_then(|property| find_option(&property.kind, option)));
        let colour = option
            .filter(|_| view.colours_board_columns)
            .and_then(|option| option_class(option.color))
            .map(|class| format!(" {class}"))
            .unwrap_or_default();
        let heading = match (option, grouping) {
            (Some(option), Some(property)) => {
                let chip_class = option_class(option.color)
                    .map(|class| format!(" {class}"))
                    .unwrap_or_default();
                let status = if matches!(property.kind, PropertyType::Status { .. }) {
                    " status"
                } else {
                    ""
                };
                format!(
                    "<span class=\"chip{status}{chip_class}\">{}</span>",
                    escape(&option.name)
                )
            }
            _ => format!(
                "<span class=\"empty\">No {}</span>",
                escape(grouping.map_or("value", |property| property.name.as_str()))
            ),
        };
        html.push_str(&format!(
            "<div class=\"board-column{colour}\"><header>{heading}<span class=\"count\">{}</span></header>\n",
            column.rows.len()
        ));
        for row in &column.rows {
            html.push_str(&card(context, database, Some(view), *row, false));
        }
        html.push_str("</div>\n");
    }
    html.push_str("</div>\n");
    html
}

/// A row's card: its cover (in a gallery), its title, then the values of
/// the properties the view shows that aren't empty.
fn card(
    context: &ViewContext,
    database: &Database,
    view: Option<&View>,
    row: DocumentId,
    with_cover: bool,
) -> String {
    let source = database.source();
    let mut html = String::from("<div class=\"view-card\">");
    if with_cover {
        let cover = context
            .workspace
            .info(row)
            .and_then(|info| info.cover)
            .and_then(|image| context.links.attachment(image));
        match cover {
            Some(link) => html.push_str(&format!(
                "<div class=\"card-cover\"><img src=\"{}\" alt=\"\"></div>",
                escape(link)
            )),
            None => html.push_str("<div class=\"card-cover\"></div>"),
        }
    }
    html.push_str(&format!(
        "<div class=\"card-body\"><span class=\"card-title\">{}</span>",
        row_link(context, row)
    ));
    let properties: Vec<&Property> = match view {
        Some(view) => source.shown_properties(view).skip(1).collect(),
        None => Vec::new(),
    };
    let values = context.workspace.property_values(row);
    for property in properties
        .into_iter()
        .filter(|property| is_exported(property))
    {
        let value = values.and_then(|values| source.visible_value(values, property.id));
        if value.is_some() {
            html.push_str(&format!(
                "<span class=\"card-value\">{}</span>",
                value_html(property, value)
            ));
        }
    }
    html.push_str("</div></div>\n");
    html
}
