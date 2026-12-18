//! A database's views as static HTML: its rows as the view shows them
//! (its filters, sorts and shown properties), with their values drawn as
//! in the app.

use crate::database::{Database, PropertyValue, View};
use crate::dates::CalendarDate;
use crate::ids::DocumentId;
use crate::workspace::Workspace;

use super::values::value_html;
use super::{escape, icon_text, shown_title};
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
pub(super) fn rows_of(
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
pub(super) fn table_view(
    context: &ViewContext,
    database_id: DocumentId,
    database: &Database,
    view: Option<&View>,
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
    for row in rows_of(context, database_id, database, view) {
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
pub(super) fn row_link(context: &ViewContext, row: DocumentId) -> String {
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
pub(super) fn view_footer(
    context: &ViewContext,
    database_id: DocumentId,
    row_count: usize,
) -> String {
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
