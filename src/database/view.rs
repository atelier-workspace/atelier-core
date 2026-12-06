//! Views: the ways a database is shown, one tab each (ADR 0008).
//!
//! A database has one or more views. Each one has a name, a layout (a
//! table today; a gallery and a board later) and its own settings: which
//! properties it hides, its column widths, its sorts (see `sort`) and its
//! filters (see `filter`). Conditional colors come later.
//!
//! Views only change how the database is **shown**: hiding a property in a
//! view never touches the property or the values of the pages.

use serde::{Deserialize, Serialize};

use super::{DataSource, Database, DatabaseError, Filter, Property, Sort};
use crate::ids::{PropertyId, ViewId};
use crate::page::PageIcon;

/// Name of the view every new database starts with.
pub const FIRST_VIEW_NAME: &str = "Table";

/// The narrowest a table column can be, in pixels: room for an icon and a
/// few letters.
pub const MIN_COLUMN_WIDTH: f32 = 80.;

/// The widest a table column can be, in pixels.
pub const MAX_COLUMN_WIDTH: f32 = 800.;

/// How many rows a view block shows at first, then adds each time its
/// last row comes into view (ADR 0051). A database opened in full page
/// shows every row.
///
/// A new value goes **last**: the saved format stores it by its position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowLimit {
    /// 10 rows at a time.
    Ten,
    /// 25 rows at a time: the default.
    #[default]
    TwentyFive,
    /// 50 rows at a time.
    Fifty,
    /// 100 rows at a time.
    Hundred,
}

impl RowLimit {
    /// Every value, smallest first, as the view's settings offer them.
    pub const ALL: [RowLimit; 4] = [Self::Ten, Self::TwentyFive, Self::Fifty, Self::Hundred];

    /// The number of rows.
    pub fn rows(self) -> usize {
        match self {
            Self::Ten => 10,
            Self::TwentyFive => 25,
            Self::Fifty => 50,
            Self::Hundred => 100,
        }
    }
}

/// Where a view opens the page of one of its rows (ADR 0048, ADR 0051).
///
/// A new value goes **last**: the saved format stores it by its position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageOpening {
    /// In the side panel, on the right: the default.
    #[default]
    SidePanel,
    /// Over the view, in the centre of the window.
    Centre,
    /// In full page, instead of the view.
    FullPage,
}

/// How big a gallery's cards are (ADR 0051).
///
/// A new value goes **last**: the saved format stores it by its position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CardSize {
    /// Smaller cards, more of them in a row.
    Small,
    /// The default.
    #[default]
    Medium,
    /// Larger cards, fewer of them in a row.
    Large,
}

/// The width a view gives one property's column, chosen by resizing it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColumnWidth {
    /// The property of the column.
    pub property: PropertyId,
    /// Its width in pixels, between [`MIN_COLUMN_WIDTH`] and
    /// [`MAX_COLUMN_WIDTH`].
    pub width: f32,
}

/// One view of a database: a tab above its rows.
///
/// The fields can be read by anyone, but only changed through a
/// [`ViewsEditor`] (`add_view`, `rename_view`, `set_property_hidden`…),
/// which keeps the rules of [`Database::validate`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// Stable identifier: the app remembers the shown view by it.
    pub id: ViewId,
    /// Name shown in the view's tab.
    pub name: String,
    /// How the rows are laid out.
    pub layout: ViewLayout,
    /// The properties this view doesn't show, each listed once. Never the
    /// title, which every view shows.
    pub hidden_properties: Vec<PropertyId>,
    /// The icon chosen for the view, shown in its tab. `None` shows its
    /// layout's icon.
    pub icon: Option<PageIcon>,
    /// The widths chosen for some columns, each property listed once. The
    /// others keep the app's default width for their type.
    pub column_widths: Vec<ColumnWidth>,
    /// How the view orders the rows, most important first: the second sort
    /// only orders rows the first one finds equal, and so on. Each property
    /// is listed once. Empty: the manual order.
    pub sorts: Vec<Sort>,
    /// Which rows the view shows: only those passing every filter. A
    /// property can be filtered more than once. Empty: every row.
    pub filters: Vec<Filter>,
    /// How many rows a view block shows at a time (format 15, ADR 0051).
    pub row_limit: RowLimit,
    /// The order of this view's columns, each property listed once; the
    /// properties left out follow, in the database's order. Empty: the
    /// database's order (format 15, ADR 0051).
    pub property_order: Vec<PropertyId>,
    /// Where a row's page opens (format 15, ADR 0051).
    pub page_opening: PageOpening,
    /// Whether a view block shows its database's name above its tabs
    /// (format 15, ADR 0051).
    pub shows_database_name: bool,
    /// Whether a board's columns take their option's colour (format 15,
    /// ADR 0051).
    pub colours_board_columns: bool,
    /// How big a gallery's cards are (format 15, ADR 0051).
    pub card_size: CardSize,
}

impl View {
    /// Creates a view with a fresh id, showing every property.
    pub fn new(name: impl Into<String>, layout: ViewLayout) -> Self {
        Self {
            id: ViewId::new(),
            name: name.into(),
            layout,
            hidden_properties: Vec::new(),
            icon: None,
            column_widths: Vec::new(),
            sorts: Vec::new(),
            filters: Vec::new(),
            row_limit: RowLimit::default(),
            property_order: Vec::new(),
            page_opening: PageOpening::default(),
            shows_database_name: true,
            colours_board_columns: true,
            card_size: CardSize::default(),
        }
    }

    /// The width chosen for a property's column, `None` if it has its
    /// default width.
    pub fn column_width(&self, property: PropertyId) -> Option<f32> {
        self.column_widths
            .iter()
            .find(|column| column.property == property)
            .map(|column| column.width)
    }

    /// Whether this view shows the property: it does unless it hides it.
    pub fn shows(&self, property: PropertyId) -> bool {
        !self.hidden_properties.contains(&property)
    }

    /// A copy of this view with a fresh id: the same name, layout and
    /// settings (a view block starting from one of its database's views).
    pub fn copy_with_new_id(&self) -> Self {
        Self {
            id: ViewId::new(),
            ..self.clone()
        }
    }

    /// Drops the settings that no longer fit `source`: hidden properties,
    /// widths, sorts and filters on properties it doesn't have (or filters
    /// whose condition no longer fits their type), and a board's grouping
    /// by a property that can't group one. A view block's views need it:
    /// the data source they show changes without knowing them (ADR 0023).
    pub fn tidy_for(&mut self, source: &DataSource) {
        let exists = |property: PropertyId| source.property(property).is_some();
        self.hidden_properties.retain(|&property| exists(property));
        self.column_widths.retain(|column| exists(column.property));
        self.property_order.retain(|&property| exists(property));
        self.sorts.retain(|sort| exists(sort.property));
        self.filters
            .retain(|filter| source.check_filter(filter).is_ok());
        if let ViewLayout::Board { group_by } = &mut self.layout
            && group_by.is_some_and(|property| source.check_group_by(property).is_err())
        {
            *group_by = None;
        }
    }
}

/// How a view lays out the rows of a database.
///
/// A new layout goes **last**: the saved format stores a layout by its
/// position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewLayout {
    /// A header with the properties, then one line per page.
    Table,
    /// A grid of cards: each page's title, then its shown properties.
    Gallery,
    /// Cards in columns, one per option of a select or status property
    /// (see `board`).
    Board {
        /// The property whose options make the columns; `None` until one
        /// is chosen (the database has no select or status property).
        group_by: Option<PropertyId>,
    },
}

impl ViewLayout {
    /// Name of the layout, shown in the view menu.
    pub fn label(self) -> &'static str {
        match self {
            ViewLayout::Table => "Table",
            ViewLayout::Gallery => "Gallery",
            ViewLayout::Board { .. } => "Board",
        }
    }
}

impl Database {
    /// The views of the database, in tab order. There is always at least
    /// one.
    pub fn views(&self) -> &[View] {
        &self.views
    }

    /// The view with this id, if it exists.
    pub fn view(&self, view: ViewId) -> Option<&View> {
        self.views.iter().find(|candidate| candidate.id == view)
    }

    /// Adds `view` after the database's views. Only the workspace calls
    /// this ("Push to data source"), after tidying it for the data source.
    pub(crate) fn push_view(&mut self, view: View) {
        self.views.push(view);
    }

    /// The views of the database, lent with its data source to change them
    /// (add a view, sort, filter, hide a property…).
    pub fn views_mut(&mut self) -> ViewsEditor<'_> {
        ViewsEditor {
            source: &self.source,
            views: &mut self.views,
        }
    }
}

/// A list of views and the data source they show, borrowed together to
/// change the views (ADR 0023).
///
/// The same code changes a database's own views
/// ([`Database::views_mut`]) and the views of a block that shows a
/// database in a page: the data source is only read, to refuse a view
/// setting on a property that doesn't exist or doesn't fit (a sort, a
/// filter, a board's grouping…).
///
/// ```
/// use atelier_core::{Database, SortDirection};
///
/// let mut database = Database::new();
/// let view = database.views()[0].id;
/// let title = database.source().title_property().id;
/// database.views_mut().set_sort(view, title, SortDirection::Descending)?;
/// assert_eq!(database.view(view).unwrap().sorts.len(), 1);
/// # Ok::<(), atelier_core::DatabaseError>(())
/// ```
pub struct ViewsEditor<'a> {
    /// The data the views show, to check the properties they name.
    pub(super) source: &'a DataSource,
    /// The views changed.
    pub(super) views: &'a mut Vec<View>,
}

impl<'a> ViewsEditor<'a> {
    /// Lends `views` and the data source they show, to change the views.
    pub fn new(source: &'a DataSource, views: &'a mut Vec<View>) -> Self {
        Self { source, views }
    }
}

impl ViewsEditor<'_> {
    /// Adds a view after the existing ones, showing every property, and
    /// returns its id. A board grouping by nothing, or by a property that
    /// can't group one, groups by the default property
    /// ([`DataSource::default_group_by`]).
    pub fn add_view(&mut self, name: impl Into<String>, layout: ViewLayout) -> ViewId {
        let layout = match layout {
            ViewLayout::Board {
                group_by: Some(property),
            } if self.source.check_group_by(property).is_ok() => layout,
            ViewLayout::Board { .. } => ViewLayout::Board {
                group_by: self.source.default_group_by(),
            },
            other => other,
        };
        let view = View::new(name, layout);
        let view_id = view.id;
        self.views.push(view);
        view_id
    }

    /// Renames a view.
    pub fn rename_view(
        &mut self,
        view: ViewId,
        new_name: impl Into<String>,
    ) -> Result<(), DatabaseError> {
        self.view_mut(view)?.name = new_name.into();
        Ok(())
    }

    /// Changes where the view opens the page of one of its rows.
    pub fn set_page_opening(
        &mut self,
        view: ViewId,
        page_opening: PageOpening,
    ) -> Result<(), DatabaseError> {
        self.view_mut(view)?.page_opening = page_opening;
        Ok(())
    }

    /// Shows or hides the database's name above a view block's tabs.
    pub fn set_shows_database_name(
        &mut self,
        view: ViewId,
        shows_database_name: bool,
    ) -> Result<(), DatabaseError> {
        self.view_mut(view)?.shows_database_name = shows_database_name;
        Ok(())
    }

    /// Gives a board's columns their option's colour, or a plain one. A
    /// view that isn't a board keeps it for when it becomes one.
    pub fn set_colours_board_columns(
        &mut self,
        view: ViewId,
        colours_board_columns: bool,
    ) -> Result<(), DatabaseError> {
        self.view_mut(view)?.colours_board_columns = colours_board_columns;
        Ok(())
    }

    /// Changes how big a gallery's cards are. A view that isn't a
    /// gallery keeps it for when it becomes one.
    pub fn set_card_size(
        &mut self,
        view: ViewId,
        card_size: CardSize,
    ) -> Result<(), DatabaseError> {
        self.view_mut(view)?.card_size = card_size;
        Ok(())
    }

    /// Changes how many rows a view block shows at a time.
    pub fn set_row_limit(
        &mut self,
        view: ViewId,
        row_limit: RowLimit,
    ) -> Result<(), DatabaseError> {
        self.view_mut(view)?.row_limit = row_limit;
        Ok(())
    }

    /// Changes how a view lays out the rows. Its other settings stay. A
    /// board that groups by nothing groups by the database's first status
    /// or select property ([`DataSource::default_group_by`]). Refused for a
    /// board grouping by a property that can't group one.
    pub fn set_view_layout(
        &mut self,
        view: ViewId,
        layout: ViewLayout,
    ) -> Result<(), DatabaseError> {
        let layout = match layout {
            ViewLayout::Board { group_by: None } => ViewLayout::Board {
                group_by: self.source.default_group_by(),
            },
            ViewLayout::Board {
                group_by: Some(property),
            } => {
                self.source.check_group_by(property)?;
                layout
            }
            other => other,
        };
        self.view_mut(view)?.layout = layout;
        Ok(())
    }

    /// Removes a view. Refused for the last one: a database is always shown
    /// some way.
    pub fn remove_view(&mut self, view: ViewId) -> Result<(), DatabaseError> {
        let index = self.view_index(view)?;
        if self.views.len() == 1 {
            return Err(DatabaseError::CannotRemoveLastView);
        }
        self.views.remove(index);
        Ok(())
    }

    /// Moves a view to another tab position. A position past the end moves
    /// it to the last tab.
    pub fn move_view(&mut self, view: ViewId, new_index: usize) -> Result<(), DatabaseError> {
        let index = self.view_index(view)?;
        let moved = self.views.remove(index);
        let new_index = new_index.min(self.views.len());
        self.views.insert(new_index, moved);
        Ok(())
    }

    /// Hides a property in a view, or shows it again. Hiding a hidden
    /// property, or showing a shown one, changes nothing. Refused for the
    /// title, which every view shows.
    pub fn set_property_hidden(
        &mut self,
        view: ViewId,
        property: PropertyId,
        hidden: bool,
    ) -> Result<(), DatabaseError> {
        let index = self.source.property_index(property)?;
        if index == 0 {
            return Err(DatabaseError::CannotHideTitle);
        }
        let view = self.view_mut(view)?;
        if hidden {
            if view.shows(property) {
                view.hidden_properties.push(property);
            }
        } else {
            view.hidden_properties
                .retain(|&candidate| candidate != property);
        }
        Ok(())
    }

    /// Gives a view an icon, or `None` to show its layout's icon again.
    /// Refused for a blank emoji or a malformed symbol name.
    pub fn set_view_icon(
        &mut self,
        view: ViewId,
        icon: Option<PageIcon>,
    ) -> Result<(), DatabaseError> {
        check_icon(icon.as_ref())?;
        self.view_mut(view)?.icon = icon;
        Ok(())
    }

    /// Gives a property's column a width in a view. The width is kept
    /// between [`MIN_COLUMN_WIDTH`] and [`MAX_COLUMN_WIDTH`]: a narrower or
    /// wider one is brought back to the nearest bound. Refused for a width
    /// that isn't a number.
    pub fn set_column_width(
        &mut self,
        view: ViewId,
        property: PropertyId,
        width: f32,
    ) -> Result<(), DatabaseError> {
        if width.is_nan() {
            return Err(DatabaseError::InvalidColumnWidth(property));
        }
        self.source.property_index(property)?;
        let width = width.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        let view = self.view_mut(view)?;
        match view
            .column_widths
            .iter_mut()
            .find(|column| column.property == property)
        {
            Some(column) => column.width = width,
            None => view.column_widths.push(ColumnWidth { property, width }),
        }
        Ok(())
    }

    /// Moves a property's column in a view: just before `before`, or last
    /// when `before` is `None`. The view then keeps the full order, hidden
    /// properties included, so showing one again puts it back in its place.
    /// Refused for the title, which stays first, and for a place before it.
    pub fn move_property(
        &mut self,
        view: ViewId,
        property: PropertyId,
        before: Option<PropertyId>,
    ) -> Result<(), DatabaseError> {
        let title = self.source.title_property().id;
        self.source.property_index(property)?;
        if let Some(before) = before {
            self.source.property_index(before)?;
        }
        if property == title || before == Some(title) {
            return Err(DatabaseError::CannotMoveTitle);
        }
        let mut order: Vec<PropertyId> = {
            let index = self.view_index(view)?;
            self.source
                .ordered_properties(&self.views[index])
                .skip(1)
                .map(|property| property.id)
                .collect()
        };
        order.retain(|&candidate| candidate != property);
        let position = before
            .and_then(|before| order.iter().position(|&candidate| candidate == before))
            .unwrap_or(order.len());
        order.insert(position, property);
        self.view_mut(view)?.property_order = order;
        Ok(())
    }

    /// Forgets a removed property in every view.
    pub(super) fn forget_property(&mut self, property: PropertyId) {
        for view in self.views.iter_mut() {
            view.hidden_properties
                .retain(|&candidate| candidate != property);
            view.column_widths
                .retain(|column| column.property != property);
            view.property_order
                .retain(|&candidate| candidate != property);
            view.sorts.retain(|sort| sort.property != property);
            view.filters.retain(|filter| filter.property != property);
            if let ViewLayout::Board { group_by } = &mut view.layout
                && *group_by == Some(property)
            {
                *group_by = None;
            }
        }
    }

    pub(super) fn view_index(&self, view: ViewId) -> Result<usize, DatabaseError> {
        self.views
            .iter()
            .position(|candidate| candidate.id == view)
            .ok_or(DatabaseError::UnknownView(view))
    }

    pub(super) fn view_mut(&mut self, view: ViewId) -> Result<&mut View, DatabaseError> {
        self.views
            .iter_mut()
            .find(|candidate| candidate.id == view)
            .ok_or(DatabaseError::UnknownView(view))
    }
}

impl DataSource {
    /// Every property, in the order a view lays them out: the title first,
    /// then the properties of the view's `property_order`, then those it
    /// leaves out (a property added since), in the database's order.
    pub fn ordered_properties<'source>(
        &'source self,
        view: &'source View,
    ) -> impl Iterator<Item = &'source Property> {
        let ordered = view
            .property_order
            .iter()
            .filter_map(|&property| self.property(property))
            .filter(|property| property.id != self.properties[0].id);
        let left_out = self
            .properties
            .iter()
            .skip(1)
            .filter(|property| !view.property_order.contains(&property.id));
        self.properties
            .iter()
            .take(1)
            .chain(ordered)
            .chain(left_out)
    }

    /// The properties a view shows, in column order. The title is always
    /// first.
    pub fn shown_properties<'source>(
        &'source self,
        view: &'source View,
    ) -> impl Iterator<Item = &'source Property> {
        self.ordered_properties(view)
            .filter(|property| view.shows(property.id))
    }
}

/// Refuses an icon that breaks its rules (see [`PageIcon`]).
pub(super) fn check_icon(icon: Option<&PageIcon>) -> Result<(), DatabaseError> {
    if icon.is_some_and(|icon| !icon.is_valid()) {
        return Err(DatabaseError::InvalidIcon);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{PagePropertiesValues, PropertyType};

    #[test]
    fn an_editor_changes_views_kept_apart_from_the_database() {
        // The views of a block showing the database in a page: a copy,
        // changed through the same editor, checked against the same source.
        let (database, author, view) = books();
        let mut block_views = database.views().to_vec();
        let mut editor = ViewsEditor::new(database.source(), &mut block_views);
        editor
            .set_sort(view, author, crate::SortDirection::Ascending)
            .unwrap();
        let stranger = PropertyId::new();
        assert_eq!(
            editor.set_sort(view, stranger, crate::SortDirection::Ascending),
            Err(DatabaseError::UnknownProperty(stranger))
        );
        assert_eq!(block_views[0].sorts.len(), 1);
        assert!(database.views()[0].sorts.is_empty());
    }

    #[test]
    fn a_new_view_has_the_default_settings_of_format_15() {
        let view = View::new("Table", ViewLayout::Table);
        assert_eq!(view.row_limit, RowLimit::TwentyFive);
        assert_eq!(view.row_limit.rows(), 25);
        assert!(view.property_order.is_empty());
        assert_eq!(view.page_opening, PageOpening::SidePanel);
        assert!(view.shows_database_name);
        assert!(view.colours_board_columns);
        assert_eq!(view.card_size, CardSize::Medium);
    }

    #[test]
    fn the_row_limit_changes_and_a_gone_property_leaves_the_column_order() {
        let (database, author, view) = books();
        let mut block_views = database.views().to_vec();
        ViewsEditor::new(database.source(), &mut block_views)
            .set_row_limit(view, RowLimit::Ten)
            .unwrap();
        assert_eq!(block_views[0].row_limit.rows(), 10);
        block_views[0].property_order = vec![PropertyId::new(), author];
        block_views[0].tidy_for(database.source());
        assert_eq!(block_views[0].property_order, [author]);
    }

    #[test]
    fn the_database_name_and_the_board_colours_can_be_turned_off() {
        let (database, _, view) = books();
        let mut views = database.views().to_vec();
        let mut editor = ViewsEditor::new(database.source(), &mut views);
        editor.set_shows_database_name(view, false).unwrap();
        editor.set_colours_board_columns(view, false).unwrap();
        assert!(!views[0].shows_database_name);
        assert!(!views[0].colours_board_columns);
    }

    #[test]
    fn the_page_opening_changes() {
        let (database, _, view) = books();
        let mut views = database.views().to_vec();
        ViewsEditor::new(database.source(), &mut views)
            .set_page_opening(view, PageOpening::FullPage)
            .unwrap();
        assert_eq!(views[0].page_opening, PageOpening::FullPage);
    }

    #[test]
    fn the_card_size_changes() {
        let (database, _, view) = books();
        let mut views = database.views().to_vec();
        ViewsEditor::new(database.source(), &mut views)
            .set_card_size(view, CardSize::Large)
            .unwrap();
        assert_eq!(views[0].card_size, CardSize::Large);
        assert!(
            ViewsEditor::new(database.source(), &mut views)
                .set_card_size(ViewId::new(), CardSize::Small)
                .is_err(),
            "a view that doesn't exist is refused"
        );
    }

    /// A database titled, then "Author", "Year" and "Genre", with its first
    /// view.
    fn library() -> (Database, [PropertyId; 4], ViewId) {
        let mut database = Database::new();
        let title = database.source().title_property().id;
        let mut add = |name: &str| {
            database
                .source_mut()
                .add_property(name, PropertyType::Text)
                .unwrap()
        };
        let (author, year, genre) = (add("Author"), add("Year"), add("Genre"));
        let first_view = database.views()[0].id;
        (database, [title, author, year, genre], first_view)
    }

    fn shown_ids(database: &Database, view: ViewId) -> Vec<PropertyId> {
        let view = database.view(view).unwrap();
        database
            .source()
            .shown_properties(view)
            .map(|property| property.id)
            .collect()
    }

    #[test]
    fn a_view_without_a_column_order_shows_the_databases_order() {
        let (database, [title, author, year, genre], view) = library();
        assert_eq!(shown_ids(&database, view), [title, author, year, genre]);
    }

    #[test]
    fn moving_a_property_before_another_reorders_the_columns() {
        let (mut database, [title, author, year, genre], view) = library();
        database
            .views_mut()
            .move_property(view, genre, Some(author))
            .unwrap();
        assert_eq!(shown_ids(&database, view), [title, genre, author, year]);
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn moving_a_property_before_nothing_sends_it_last() {
        let (mut database, [title, author, year, genre], view) = library();
        database
            .views_mut()
            .move_property(view, author, None)
            .unwrap();
        assert_eq!(shown_ids(&database, view), [title, year, genre, author]);
    }

    #[test]
    fn the_column_order_belongs_to_its_view() {
        let (mut database, [title, author, year, genre], first) = library();
        let second = database.views_mut().add_view("Other", ViewLayout::Table);
        database
            .views_mut()
            .move_property(first, genre, Some(author))
            .unwrap();
        assert_eq!(shown_ids(&database, second), [title, author, year, genre]);
    }

    #[test]
    fn hidden_properties_keep_their_place_in_the_order() {
        let (mut database, [title, author, year, genre], view) = library();
        database
            .views_mut()
            .move_property(view, genre, Some(author))
            .unwrap();
        database
            .views_mut()
            .set_property_hidden(view, genre, true)
            .unwrap();
        assert_eq!(shown_ids(&database, view), [title, author, year]);
        database
            .views_mut()
            .set_property_hidden(view, genre, false)
            .unwrap();
        assert_eq!(shown_ids(&database, view), [title, genre, author, year]);
    }

    #[test]
    fn a_property_added_later_comes_last() {
        let (mut database, [title, author, year, genre], view) = library();
        database
            .views_mut()
            .move_property(view, genre, Some(author))
            .unwrap();
        let rating = database
            .source_mut()
            .add_property("Rating", PropertyType::Text)
            .unwrap();
        assert_eq!(
            shown_ids(&database, view),
            [title, genre, author, year, rating]
        );
    }

    #[test]
    fn the_title_stays_first_and_cannot_be_moved() {
        let (mut database, [title, author, ..], view) = library();
        assert_eq!(
            database.views_mut().move_property(view, title, None),
            Err(DatabaseError::CannotMoveTitle)
        );
        assert_eq!(
            database
                .views_mut()
                .move_property(view, author, Some(title)),
            Err(DatabaseError::CannotMoveTitle)
        );
    }

    #[test]
    fn moving_an_unknown_property_or_in_an_unknown_view_is_refused() {
        let (mut database, [_, author, ..], view) = library();
        let stranger = PropertyId::new();
        assert_eq!(
            database.views_mut().move_property(view, stranger, None),
            Err(DatabaseError::UnknownProperty(stranger))
        );
        assert_eq!(
            database
                .views_mut()
                .move_property(view, author, Some(stranger)),
            Err(DatabaseError::UnknownProperty(stranger))
        );
        let unknown_view = ViewId::new();
        assert_eq!(
            database
                .views_mut()
                .move_property(unknown_view, author, None),
            Err(DatabaseError::UnknownView(unknown_view))
        );
    }

    #[test]
    fn removing_a_property_forgets_it_in_every_column_order() {
        let (mut database, [_, author, _, genre], view) = library();
        database
            .views_mut()
            .move_property(view, genre, Some(author))
            .unwrap();
        database
            .remove_property(genre, [&mut PagePropertiesValues::new()])
            .unwrap();
        assert!(!database.view(view).unwrap().property_order.contains(&genre));
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn validate_refuses_a_broken_column_order() {
        let (mut database, [title, author, ..], view) = library();
        let broken = |database: &mut Database, order: Vec<PropertyId>| {
            database.views_mut().view_mut(view).unwrap().property_order = order;
            database.validate()
        };
        let stranger = PropertyId::new();
        assert_eq!(
            broken(&mut database, vec![stranger]),
            Err(DatabaseError::UnknownProperty(stranger))
        );
        assert_eq!(
            broken(&mut database, vec![author, author]),
            Err(DatabaseError::DuplicateProperty(author))
        );
        assert_eq!(
            broken(&mut database, vec![title]),
            Err(DatabaseError::CannotMoveTitle)
        );
    }

    proptest::proptest! {
        /// Whatever the moves, a view shows every property once, title first.
        #[test]
        fn any_sequence_of_moves_keeps_every_property_once(
            moves in proptest::collection::vec((1usize..4, 0usize..5), 0..20),
        ) {
            let (mut database, ids, view) = library();
            for (moved, before) in moves {
                // `before` 4 means "last"; 0 (the title) is refused, which is fine.
                let before = ids.get(before).copied();
                let _ = database.views_mut().move_property(view, ids[moved], before);
            }
            let mut shown = shown_ids(&database, view);
            proptest::prop_assert_eq!(shown[0], ids[0]);
            shown.sort_by_key(|id| ids.iter().position(|known| known == id));
            proptest::prop_assert_eq!(shown, ids.to_vec());
            proptest::prop_assert_eq!(database.validate(), Ok(()));
        }
    }

    /// A database with an "Author" property, and the id of its first view.
    fn books() -> (Database, PropertyId, ViewId) {
        let mut database = Database::new();
        let author = database
            .source_mut()
            .add_property("Author", PropertyType::Text)
            .unwrap();
        let first_view = database.views()[0].id;
        (database, author, first_view)
    }

    #[test]
    fn a_new_database_has_one_table_view_showing_everything() {
        let database = Database::new();
        assert_eq!(database.views().len(), 1);
        let view = &database.views()[0];
        assert_eq!(view.name, FIRST_VIEW_NAME);
        assert_eq!(view.layout, ViewLayout::Table);
        assert!(view.hidden_properties.is_empty());
    }

    #[test]
    fn a_hidden_property_is_not_shown_by_that_view_only() {
        let (mut database, author, first_view) = books();
        let second_view = database.views_mut().add_view("All", ViewLayout::Table);
        database
            .views_mut()
            .set_property_hidden(first_view, author, true)
            .unwrap();

        let shown_in = |database: &Database, view: ViewId| -> Vec<PropertyId> {
            let view = database.view(view).unwrap();
            database
                .source()
                .shown_properties(view)
                .map(|property| property.id)
                .collect()
        };
        let title = database.source().title_property().id;
        assert_eq!(shown_in(&database, first_view), vec![title]);
        assert_eq!(shown_in(&database, second_view), vec![title, author]);
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn hiding_twice_lists_the_property_once_and_showing_brings_it_back() {
        let (mut database, author, view) = books();
        database
            .views_mut()
            .set_property_hidden(view, author, true)
            .unwrap();
        database
            .views_mut()
            .set_property_hidden(view, author, true)
            .unwrap();
        assert_eq!(database.view(view).unwrap().hidden_properties, vec![author]);
        database
            .views_mut()
            .set_property_hidden(view, author, false)
            .unwrap();
        assert!(database.view(view).unwrap().shows(author));
    }

    #[test]
    fn the_title_cannot_be_hidden() {
        let (mut database, _, view) = books();
        let title = database.source().title_property().id;
        assert_eq!(
            database.views_mut().set_property_hidden(view, title, true),
            Err(DatabaseError::CannotHideTitle)
        );
    }

    #[test]
    fn removing_a_property_forgets_it_in_every_view() {
        let (mut database, author, view) = books();
        database
            .views_mut()
            .set_property_hidden(view, author, true)
            .unwrap();
        let mut page = PagePropertiesValues::new();
        database.remove_property(author, [&mut page]).unwrap();
        assert!(database.view(view).unwrap().hidden_properties.is_empty());
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn the_last_view_cannot_be_removed() {
        let (mut database, _, first_view) = books();
        assert_eq!(
            database.views_mut().remove_view(first_view),
            Err(DatabaseError::CannotRemoveLastView)
        );
        let second_view = database.views_mut().add_view("Second", ViewLayout::Table);
        database.views_mut().remove_view(first_view).unwrap();
        assert_eq!(database.views().len(), 1);
        assert_eq!(database.views()[0].id, second_view);
    }

    #[test]
    fn views_are_renamed_and_moved() {
        let (mut database, _, first_view) = books();
        let second_view = database.views_mut().add_view("Second", ViewLayout::Table);
        database
            .views_mut()
            .rename_view(first_view, "My view")
            .unwrap();
        database.views_mut().move_view(first_view, 99).unwrap();
        let names: Vec<&str> = database
            .views()
            .iter()
            .map(|view| view.name.as_str())
            .collect();
        assert_eq!(names, vec!["Second", "My view"]);
        database.views_mut().move_view(first_view, 0).unwrap();
        assert_eq!(database.views()[1].id, second_view);
    }

    #[test]
    fn unknown_views_are_refused() {
        let (mut database, author, _) = books();
        let unknown = ViewId::new();
        assert_eq!(
            database.views_mut().rename_view(unknown, "Lost"),
            Err(DatabaseError::UnknownView(unknown))
        );
        assert_eq!(
            database
                .views_mut()
                .set_property_hidden(unknown, author, true),
            Err(DatabaseError::UnknownView(unknown))
        );
        assert_eq!(
            database.views_mut().remove_view(unknown),
            Err(DatabaseError::UnknownView(unknown))
        );
    }

    #[test]
    fn properties_and_views_get_and_lose_an_icon() {
        let (mut database, author, view) = books();
        database
            .source_mut()
            .set_property_icon(author, Some(PageIcon::emoji("✍️")))
            .unwrap();
        database
            .views_mut()
            .set_view_icon(view, Some(PageIcon::symbol("book")))
            .unwrap();
        assert_eq!(
            database.source().property(author).unwrap().icon,
            Some(PageIcon::emoji("✍️"))
        );
        assert_eq!(
            database.view(view).unwrap().icon,
            Some(PageIcon::symbol("book"))
        );
        database.views_mut().set_view_icon(view, None).unwrap();
        assert_eq!(database.view(view).unwrap().icon, None);
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn invalid_icons_are_refused() {
        let (mut database, author, view) = books();
        assert_eq!(
            database
                .source_mut()
                .set_property_icon(author, Some(PageIcon::emoji("  "))),
            Err(DatabaseError::InvalidIcon)
        );
        assert_eq!(
            database
                .views_mut()
                .set_view_icon(view, Some(PageIcon::symbol("Not A Name"))),
            Err(DatabaseError::InvalidIcon)
        );
        database.views[0].icon = Some(PageIcon::emoji(""));
        assert_eq!(database.validate(), Err(DatabaseError::InvalidIcon));
    }

    #[test]
    fn a_value_snapshot_keeps_the_property_icon() {
        let (mut database, author, _) = books();
        database
            .source_mut()
            .set_property_icon(author, Some(PageIcon::emoji("✍️")))
            .unwrap();
        let mut page = PagePropertiesValues::new();
        database
            .source()
            .set_value(
                &mut page,
                author,
                crate::database::PropertyValue::Text("Herbert".into()),
            )
            .unwrap();
        assert_eq!(
            page.entry(author).unwrap().property.icon,
            Some(PageIcon::emoji("✍️"))
        );
    }

    #[test]
    fn a_column_width_is_kept_between_the_minimum_and_the_maximum() {
        let (mut database, author, view) = books();
        database
            .views_mut()
            .set_column_width(view, author, 250.)
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().column_width(author),
            Some(250.)
        );
        database
            .views_mut()
            .set_column_width(view, author, 10.)
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().column_width(author),
            Some(MIN_COLUMN_WIDTH)
        );
        database
            .views_mut()
            .set_column_width(view, author, f32::INFINITY)
            .unwrap();
        assert_eq!(
            database.view(view).unwrap().column_width(author),
            Some(MAX_COLUMN_WIDTH)
        );
        assert_eq!(database.view(view).unwrap().column_widths.len(), 1);
        assert_eq!(
            database
                .views_mut()
                .set_column_width(view, author, f32::NAN),
            Err(DatabaseError::InvalidColumnWidth(author))
        );
        assert_eq!(database.validate(), Ok(()));
    }

    #[test]
    fn column_widths_belong_to_one_view_and_go_with_their_property() {
        let (mut database, author, first_view) = books();
        let second_view = database.views_mut().add_view("Second", ViewLayout::Table);
        database
            .views_mut()
            .set_column_width(first_view, author, 300.)
            .unwrap();
        assert_eq!(
            database.view(second_view).unwrap().column_width(author),
            None
        );
        database
            .remove_property(author, [&mut PagePropertiesValues::new()])
            .unwrap();
        assert!(database.view(first_view).unwrap().column_widths.is_empty());
    }

    #[test]
    fn validate_reports_broken_views() {
        let (mut database, author, view) = books();
        database.views[0].hidden_properties.push(PropertyId::new());
        assert!(matches!(
            database.validate(),
            Err(DatabaseError::UnknownProperty(_))
        ));

        database.views[0].hidden_properties = vec![author, author];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::DuplicateProperty(author))
        );

        database.views[0].hidden_properties = vec![database.source().title_property().id];
        assert_eq!(database.validate(), Err(DatabaseError::CannotHideTitle));

        database.views[0].hidden_properties.clear();
        database.views[0].column_widths = vec![ColumnWidth {
            property: author,
            width: 5.,
        }];
        assert_eq!(
            database.validate(),
            Err(DatabaseError::InvalidColumnWidth(author))
        );

        database.views[0].column_widths.clear();
        let copy = database.views[0].clone();
        database.views.push(copy);
        assert_eq!(database.validate(), Err(DatabaseError::DuplicateView(view)));

        database.views.clear();
        assert_eq!(database.validate(), Err(DatabaseError::NoView));
    }
}
