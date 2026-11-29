//! Databases and the pages that move between them (ADR 0008).
//!
//! The scenarios below are the rules Alexandre and Claude agreed on, one test
//! each. The property tests at the end apply random sequences of operations
//! to several databases and pages, and check that nothing ever breaks.

use atelier_core::{
    Database, NumberFormat, OptionColor, PagePropertiesValues, PropertyId, PropertyType,
    PropertyValue, SelectOptionId, StatusGroup, ViewId, ViewLayout,
};
use proptest::prelude::*;
use proptest::sample::Index;

/// The names of the options a page shows for a property in a database.
fn shown_option_names(
    database: &Database,
    page: &PagePropertiesValues,
    property: PropertyId,
) -> Vec<String> {
    let Some(value) = database.source().visible_value(page, property) else {
        return Vec::new();
    };
    let chosen: Vec<SelectOptionId> = match value {
        PropertyValue::Select(option) | PropertyValue::Status(option) => vec![*option],
        PropertyValue::MultiSelect(options) => options.clone(),
        _ => Vec::new(),
    };
    let names_by_id: Vec<(SelectOptionId, String)> =
        match &database.source().property(property).unwrap().kind {
            PropertyType::Select { options } | PropertyType::MultiSelect { options } => options
                .iter()
                .map(|option| (option.id, option.name.clone()))
                .collect(),
            PropertyType::Status { options } => options
                .iter()
                .map(|status| (status.option.id, status.option.name.clone()))
                .collect(),
            _ => Vec::new(),
        };
    chosen
        .iter()
        .filter_map(|chosen_id| {
            names_by_id
                .iter()
                .find(|(id, _)| id == chosen_id)
                .map(|(_, name)| name.clone())
        })
        .collect()
}

/// A "Projet" database with a multi-select "État" holding the given options.
fn project_with_state(state_name: &str, options: &[(&str, OptionColor)]) -> (Database, PropertyId) {
    let mut project = Database::new();
    let state = project
        .source_mut()
        .add_property(
            state_name,
            PropertyType::MultiSelect {
                options: Vec::new(),
            },
        )
        .unwrap();
    for (name, color) in options {
        project
            .source_mut()
            .add_select_option(state, *name, *color)
            .unwrap();
    }
    (project, state)
}

fn option_named(database: &Database, property: PropertyId, name: &str) -> SelectOptionId {
    let (PropertyType::Select { options } | PropertyType::MultiSelect { options }) =
        &database.source().property(property).unwrap().kind
    else {
        panic!("not a select property");
    };
    options
        .iter()
        .find(|option| option.name == name)
        .unwrap()
        .id
}

// --- Scenarios ----------------------------------------------------------------

#[test]
fn a_page_created_in_a_database_has_empty_cells() {
    let (mut project, state) = project_with_state("État", &[("En cours", OptionColor::Blue)]);
    let mut page = PagePropertiesValues::new();
    project.source_mut().adopt(&mut page);
    assert_eq!(project.source().visible_value(&page, state), None);
    assert!(page.entries().is_empty());
}

#[test]
fn a_page_that_leaves_keeps_its_values_hidden_and_finds_them_back() {
    let (mut project, state) = project_with_state("État", &[("En cours", OptionColor::Blue)]);
    let in_progress = option_named(&project, state, "En cours");
    let mut page = PagePropertiesValues::new();
    project
        .source()
        .set_value(
            &mut page,
            state,
            PropertyValue::MultiSelect(vec![in_progress]),
        )
        .unwrap();

    // The page leaves: no database shows the value any more…
    let elsewhere = Database::new();
    assert_eq!(elsewhere.source().visible_value(&page, state), None);
    assert!(!elsewhere.source().is_visible(&page.entries()[0]));
    // …but the page still holds it.
    assert_eq!(page.entries().len(), 1);

    // Back in its database: everything shows again.
    project.source_mut().adopt(&mut page);
    assert_eq!(shown_option_names(&project, &page, state), ["En cours"]);
}

#[test]
fn a_page_moving_to_another_database_is_matched_by_name() {
    let (project_one, state_one) = project_with_state(
        "État",
        &[
            ("En cours", OptionColor::Blue),
            ("Fini", OptionColor::Green),
        ],
    );
    let in_progress = option_named(&project_one, state_one, "En cours");
    let finished = option_named(&project_one, state_one, "Fini");
    let mut page = PagePropertiesValues::new();
    project_one
        .source()
        .set_value(
            &mut page,
            state_one,
            PropertyValue::MultiSelect(vec![in_progress, finished]),
        )
        .unwrap();

    // "Projet 2" has a property "etat" (no accent, lowercase) and only an
    // option "en cours" (lowercase, another color).
    let (mut project_two, state_two) =
        project_with_state("etat", &[("en cours", OptionColor::Red)]);
    project_two.source_mut().adopt(&mut page);

    // "en cours" is reused as it is; "Fini" is created with its color.
    assert_eq!(
        shown_option_names(&project_two, &page, state_two),
        ["en cours", "Fini"]
    );
    let PropertyType::MultiSelect { options } =
        &project_two.source().property(state_two).unwrap().kind
    else {
        unreachable!()
    };
    assert_eq!(options.len(), 2);
    assert_eq!(
        options[0].color,
        OptionColor::Red,
        "existing option untouched"
    );
    assert_eq!(options[1].color, OptionColor::Green);

    // The values of "Projet 1" are still in the page, hidden in "Projet 2".
    assert_eq!(
        shown_option_names(&project_one, &page, state_one),
        ["En cours", "Fini"]
    );
    assert_eq!(project_two.validate(), Ok(()));
    assert_eq!(page.validate(), Ok(()));
}

#[test]
fn the_property_of_the_same_type_is_preferred_over_the_first_one() {
    let (project_one, state_one) = project_with_state("État", &[("Fini", OptionColor::Green)]);
    let finished = option_named(&project_one, state_one, "Fini");
    let mut page = PagePropertiesValues::new();
    project_one
        .source()
        .set_value(
            &mut page,
            state_one,
            PropertyValue::MultiSelect(vec![finished]),
        )
        .unwrap();

    // "Projet 2" has two "État": a text first, a multi-select second.
    let mut project_two = Database::new();
    let state_as_text = project_two
        .source_mut()
        .add_property("État", PropertyType::Text)
        .unwrap();
    let state_as_tags = project_two
        .source_mut()
        .add_property(
            "État",
            PropertyType::MultiSelect {
                options: Vec::new(),
            },
        )
        .unwrap();
    project_two.source_mut().adopt(&mut page);

    assert_eq!(
        shown_option_names(&project_two, &page, state_as_tags),
        ["Fini"]
    );
    assert_eq!(
        project_two.source().visible_value(&page, state_as_text),
        None
    );
}

#[test]
fn a_different_type_with_the_same_name_is_converted() {
    let mut first = Database::new();
    let price = first
        .source_mut()
        .add_property(
            "Price",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
        .unwrap();
    let mut page = PagePropertiesValues::new();
    first
        .source()
        .set_value(&mut page, price, PropertyValue::Number(12.5))
        .unwrap();

    let mut second = Database::new();
    let price_as_text = second
        .source_mut()
        .add_property("price", PropertyType::Text)
        .unwrap();
    second.source_mut().adopt(&mut page);
    assert_eq!(
        second.source().visible_value(&page, price_as_text),
        Some(&PropertyValue::Text("12.5".into()))
    );
}

#[test]
fn values_are_matched_even_when_their_database_is_gone() {
    let mut page = PagePropertiesValues::new();
    {
        let (project_one, state_one) = project_with_state("État", &[("Fini", OptionColor::Green)]);
        let finished = option_named(&project_one, state_one, "Fini");
        project_one
            .source()
            .set_value(
                &mut page,
                state_one,
                PropertyValue::MultiSelect(vec![finished]),
            )
            .unwrap();
        // "Projet 1" is dropped here, like a deleted database.
    }
    let (mut project_two, state_two) = project_with_state("Etat", &[]);
    project_two.source_mut().adopt(&mut page);
    assert_eq!(shown_option_names(&project_two, &page, state_two), ["Fini"]);
}

#[test]
fn a_type_changed_while_the_page_was_away_is_converted_on_return() {
    let mut project = Database::new();
    let score = project
        .source_mut()
        .add_property(
            "Score",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
        .unwrap();
    let mut page = PagePropertiesValues::new();
    project
        .source()
        .set_value(&mut page, score, PropertyValue::Number(12.0))
        .unwrap();

    // The page leaves; while it is away, "Score" becomes a text property.
    project
        .change_property_type(score, PropertyType::Text, [])
        .unwrap();
    assert_eq!(
        project.source().visible_value(&page, score),
        None,
        "hidden: wrong type"
    );

    project.source_mut().adopt(&mut page);
    assert_eq!(
        project.source().visible_value(&page, score),
        Some(&PropertyValue::Text("12".into()))
    );
}

#[test]
fn the_most_recent_value_wins_after_a_round_trip() {
    // A page goes A → B → A, and its state is edited while in B.
    let mut project_a = Database::new();
    let state_a = project_a
        .source_mut()
        .add_property(
            "État",
            PropertyType::Select {
                options: Vec::new(),
            },
        )
        .unwrap();
    let in_progress_a = project_a
        .source_mut()
        .add_select_option(state_a, "En cours", OptionColor::Blue)
        .unwrap();
    let mut page = PagePropertiesValues::new();
    project_a
        .source()
        .set_value(&mut page, state_a, PropertyValue::Select(in_progress_a))
        .unwrap();

    let mut project_b = Database::new();
    let state_b = project_b
        .source_mut()
        .add_property(
            "État",
            PropertyType::Select {
                options: Vec::new(),
            },
        )
        .unwrap();
    project_b.source_mut().adopt(&mut page);
    let finished_b = project_b
        .source_mut()
        .add_select_option(state_b, "Fini", OptionColor::Green)
        .unwrap();
    project_b
        .source()
        .set_value(&mut page, state_b, PropertyValue::Select(finished_b))
        .unwrap();

    project_a.source_mut().adopt(&mut page);
    let shown = project_a.source().visible_value(&page, state_a);
    let PropertyValue::Select(shown_option) = shown.unwrap() else {
        panic!("not a select value");
    };
    let PropertyType::Select { options } = &project_a.source().property(state_a).unwrap().kind
    else {
        unreachable!()
    };
    let shown_name = &options
        .iter()
        .find(|option| option.id == *shown_option)
        .unwrap()
        .name;
    assert_eq!(shown_name, "Fini", "the edit made in B wins");
}

#[test]
fn status_options_keep_their_group_when_created() {
    let mut project_one = Database::new();
    let status_one = project_one
        .source_mut()
        .add_property("Status", PropertyType::status_with_default_options())
        .unwrap();
    let blocked = project_one
        .source_mut()
        .add_status_option(
            status_one,
            "Blocked",
            OptionColor::Red,
            StatusGroup::InProgress,
        )
        .unwrap();
    let mut page = PagePropertiesValues::new();
    project_one
        .source()
        .set_value(&mut page, status_one, PropertyValue::Status(blocked))
        .unwrap();

    let mut project_two = Database::new();
    let status_two = project_two
        .source_mut()
        .add_property("Status", PropertyType::status_with_default_options())
        .unwrap();
    project_two.source_mut().adopt(&mut page);
    let PropertyType::Status { options } = &project_two.source().property(status_two).unwrap().kind
    else {
        unreachable!()
    };
    let created = options.last().unwrap();
    assert_eq!(created.option.name, "Blocked");
    assert_eq!(created.group, StatusGroup::InProgress);
}

/// Found by the property tests: a value converted into the first of two
/// properties with the same name was copied again into the second one when
/// the page left and came back.
#[test]
fn a_value_already_copied_is_not_copied_again_on_return() {
    let mut first = Database::new();
    let website = first
        .source_mut()
        .add_property("État", PropertyType::Url)
        .unwrap();
    let mut page = PagePropertiesValues::new();
    first
        .source()
        .set_value(&mut page, website, PropertyValue::Url("a.b".into()))
        .unwrap();

    let mut second = Database::new();
    let first_state = second
        .source_mut()
        .add_property("État", PropertyType::Text)
        .unwrap();
    let second_state = second
        .source_mut()
        .add_property("État", PropertyType::Text)
        .unwrap();
    second.source_mut().adopt(&mut page);
    assert_eq!(
        second.source().visible_value(&page, first_state),
        Some(&PropertyValue::Text("a.b".into()))
    );
    assert_eq!(second.source().visible_value(&page, second_state), None);

    // Leave and come back: still shown once.
    second.source_mut().adopt(&mut page);
    assert_eq!(second.source().visible_value(&page, second_state), None);
}

#[test]
fn adopting_twice_changes_nothing_more() {
    let (project_one, state_one) = project_with_state("État", &[("Fini", OptionColor::Green)]);
    let finished = option_named(&project_one, state_one, "Fini");
    let mut page = PagePropertiesValues::new();
    project_one
        .source()
        .set_value(
            &mut page,
            state_one,
            PropertyValue::MultiSelect(vec![finished]),
        )
        .unwrap();
    let (mut project_two, _) = project_with_state("État", &[]);
    project_two.source_mut().adopt(&mut page);
    let (database_after_first, page_after_first) = (project_two.clone(), page.clone());
    project_two.source_mut().adopt(&mut page);
    assert_eq!(project_two, database_after_first);
    assert_eq!(page, page_after_first);
}

// --- Property tests -------------------------------------------------------------
//
// Three databases and four pages. Each page is in at most one database at a
// time; operations add and change properties, set values, and move pages
// between databases (or out of all of them).

const DATABASES: usize = 3;
const PAGES: usize = 4;

/// One operation, with random positions mapped onto what exists when it runs.
#[derive(Clone, Debug)]
enum Operation {
    AddProperty(Index, u8, Index),
    RemoveProperty(Index, Index),
    RenameProperty(Index, Index, Index),
    ChangeType(Index, Index, u8),
    AddOption(Index, Index, Index),
    RemoveOption(Index, Index, Index),
    SetValue(Index, Index, ValueChoice),
    ClearValue(Index, Index),
    MovePage(Index, Option<Index>),
    AddView(Index),
    RemoveView(Index, Index),
    SetPropertyHidden(Index, Index, Index, bool),
}

#[derive(Clone, Debug)]
enum ValueChoice {
    Text,
    Number(f64),
    FirstOption,
    Checkbox(bool),
}

/// A few names, some of them equal once accents and case are ignored, so
/// matching by name is exercised often.
const NAMES: [&str; 5] = ["État", "etat", "Score", "Tags", "score"];

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        3 => (any::<Index>(), any::<u8>(), any::<Index>())
            .prop_map(|(database, kind, name)| Operation::AddProperty(database, kind, name)),
        1 => (any::<Index>(), any::<Index>())
            .prop_map(|(database, property)| Operation::RemoveProperty(database, property)),
        1 => (any::<Index>(), any::<Index>(), any::<Index>())
            .prop_map(|(database, property, name)| Operation::RenameProperty(database, property, name)),
        1 => (any::<Index>(), any::<Index>(), any::<u8>())
            .prop_map(|(database, property, kind)| Operation::ChangeType(database, property, kind)),
        2 => (any::<Index>(), any::<Index>(), any::<Index>())
            .prop_map(|(database, property, name)| Operation::AddOption(database, property, name)),
        1 => (any::<Index>(), any::<Index>(), any::<Index>())
            .prop_map(|(database, property, option)| Operation::RemoveOption(database, property, option)),
        4 => (any::<Index>(), any::<Index>(), value_choice())
            .prop_map(|(page, property, value)| Operation::SetValue(page, property, value)),
        1 => (any::<Index>(), any::<Index>())
            .prop_map(|(page, property)| Operation::ClearValue(page, property)),
        3 => (any::<Index>(), proptest::option::of(any::<Index>()))
            .prop_map(|(page, database)| Operation::MovePage(page, database)),
        1 => any::<Index>().prop_map(Operation::AddView),
        1 => (any::<Index>(), any::<Index>())
            .prop_map(|(database, view)| Operation::RemoveView(database, view)),
        2 => (any::<Index>(), any::<Index>(), any::<Index>(), any::<bool>())
            .prop_map(|(database, view, property, hidden)| {
                Operation::SetPropertyHidden(database, view, property, hidden)
            }),
    ]
}

fn value_choice() -> impl Strategy<Value = ValueChoice> {
    prop_oneof![
        Just(ValueChoice::Text),
        prop_oneof![any::<f64>(), Just(f64::NAN), Just(2.5)].prop_map(ValueChoice::Number),
        Just(ValueChoice::FirstOption),
        any::<bool>().prop_map(ValueChoice::Checkbox),
    ]
}

/// A property type chosen from a random byte, every type included.
fn property_type(choice: u8) -> PropertyType {
    match choice % 12 {
        0 => PropertyType::Title,
        1 => PropertyType::Text,
        2 => PropertyType::Number {
            format: NumberFormat::default(),
        },
        3 => PropertyType::Select {
            options: Vec::new(),
        },
        4 => PropertyType::MultiSelect {
            options: Vec::new(),
        },
        5 => PropertyType::status_with_default_options(),
        6 => PropertyType::Checkbox,
        7 => PropertyType::Url,
        8 => PropertyType::Email,
        9 => PropertyType::Phone,
        10 => PropertyType::CreatedTime,
        _ => PropertyType::LastEditedTime,
    }
}

/// Several databases, several pages, and which database each page is in.
struct World {
    databases: Vec<Database>,
    pages: Vec<PagePropertiesValues>,
    page_location: Vec<Option<usize>>,
}

impl World {
    fn new() -> Self {
        Self {
            databases: (0..DATABASES).map(|_| Database::new()).collect(),
            pages: (0..PAGES).map(|_| PagePropertiesValues::new()).collect(),
            page_location: vec![None; PAGES],
        }
    }

    /// The pages currently in database `database_index`, and the database.
    fn database_and_its_pages(
        &mut self,
        database_index: usize,
    ) -> (&mut Database, Vec<&mut PagePropertiesValues>) {
        let pages = self
            .pages
            .iter_mut()
            .zip(&self.page_location)
            .filter(|(_, location)| **location == Some(database_index))
            .map(|(page, _)| page)
            .collect();
        (&mut self.databases[database_index], pages)
    }

    fn property_ids(&self, database_index: usize) -> Vec<PropertyId> {
        self.databases[database_index]
            .source()
            .properties()
            .iter()
            .map(|property| property.id)
            .collect()
    }

    fn view_ids(&self, database_index: usize) -> Vec<ViewId> {
        self.databases[database_index]
            .views()
            .iter()
            .map(|view| view.id)
            .collect()
    }

    /// Moves a page into a database (matching it to its properties) or out
    /// of every database.
    fn move_page(&mut self, page: usize, destination: Option<usize>) {
        self.page_location[page] = destination;
        if let Some(destination) = destination {
            self.databases[destination]
                .source_mut()
                .adopt(&mut self.pages[page]);
        }
    }

    fn apply(&mut self, operation: &Operation) {
        match operation {
            Operation::AddProperty(database, kind, name) => {
                let database = database.index(DATABASES);
                let _ = self.databases[database]
                    .source_mut()
                    .add_property(*name.get(&NAMES), property_type(*kind));
            }
            Operation::RemoveProperty(database, property) => {
                let database = database.index(DATABASES);
                let property = *property.get(&self.property_ids(database));
                let (database, pages) = self.database_and_its_pages(database);
                let _ = database.remove_property(property, pages);
            }
            Operation::RenameProperty(database, property, name) => {
                let database = database.index(DATABASES);
                let property = *property.get(&self.property_ids(database));
                let (database, pages) = self.database_and_its_pages(database);
                let _ = database
                    .source_mut()
                    .rename_property(property, *name.get(&NAMES), pages);
            }
            Operation::ChangeType(database, property, kind) => {
                let database = database.index(DATABASES);
                let property = *property.get(&self.property_ids(database));
                let (database, pages) = self.database_and_its_pages(database);
                let _ = database.change_property_type(property, property_type(*kind), pages);
            }
            Operation::AddOption(database, property, name) => {
                let database = database.index(DATABASES);
                let property = *property.get(&self.property_ids(database));
                let database = &mut self.databases[database];
                let name = *name.get(&["En cours", "en cours", "Fini"]);
                let _ = match database.source().property(property).unwrap().kind {
                    PropertyType::Status { .. } => database
                        .source_mut()
                        .add_status_option(property, name, OptionColor::Red, StatusGroup::Complete)
                        .map(|_| ()),
                    _ => database
                        .source_mut()
                        .add_select_option(property, name, OptionColor::Blue)
                        .map(|_| ()),
                };
            }
            Operation::RemoveOption(database, property, option) => {
                let database = database.index(DATABASES);
                let property = *property.get(&self.property_ids(database));
                let options = self.databases[database]
                    .source()
                    .property(property)
                    .unwrap()
                    .kind
                    .option_ids();
                if options.is_empty() {
                    return;
                }
                let option = *option.get(&options);
                let (database, pages) = self.database_and_its_pages(database);
                let _ = database.remove_option(property, option, pages);
            }
            Operation::SetValue(page, property, choice) => {
                let page = page.index(PAGES);
                let Some(database) = self.page_location[page] else {
                    return;
                };
                let property = *property.get(&self.property_ids(database));
                let database = &self.databases[database];
                let kind = &database.source().property(property).unwrap().kind;
                let first_option = kind.option_ids().first().copied();
                let value = match (choice, kind) {
                    (ValueChoice::Text, PropertyType::Url) => PropertyValue::Url("a.b".into()),
                    (ValueChoice::Text, _) => PropertyValue::Text("text".into()),
                    (ValueChoice::Number(number), _) => PropertyValue::Number(*number),
                    (ValueChoice::Checkbox(ticked), _) => PropertyValue::Checkbox(*ticked),
                    (ValueChoice::FirstOption, PropertyType::MultiSelect { .. }) => {
                        PropertyValue::MultiSelect(first_option.into_iter().collect())
                    }
                    (ValueChoice::FirstOption, PropertyType::Status { .. }) => {
                        PropertyValue::Status(first_option.unwrap_or_default())
                    }
                    (ValueChoice::FirstOption, _) => {
                        PropertyValue::Select(first_option.unwrap_or_default())
                    }
                };
                let _ = database
                    .source()
                    .set_value(&mut self.pages[page], property, value);
            }
            Operation::ClearValue(page, property) => {
                let page = page.index(PAGES);
                let Some(database) = self.page_location[page] else {
                    return;
                };
                let property = *property.get(&self.property_ids(database));
                let _ = self.databases[database]
                    .source()
                    .clear_value(&mut self.pages[page], property);
            }
            Operation::MovePage(page, destination) => {
                let page = page.index(PAGES);
                let destination = destination.as_ref().map(|index| index.index(DATABASES));
                self.move_page(page, destination);
            }
            Operation::AddView(database) => {
                let database = database.index(DATABASES);
                self.databases[database]
                    .views_mut()
                    .add_view("View", ViewLayout::Table);
            }
            Operation::RemoveView(database, view) => {
                let database = database.index(DATABASES);
                let view = *view.get(&self.view_ids(database));
                let _ = self.databases[database].views_mut().remove_view(view);
            }
            Operation::SetPropertyHidden(database, view, property, hidden) => {
                let database = database.index(DATABASES);
                let view = *view.get(&self.view_ids(database));
                let property = *property.get(&self.property_ids(database));
                let _ = self.databases[database]
                    .views_mut()
                    .set_property_hidden(view, property, *hidden);
            }
        }
    }
}

proptest! {
    /// Whatever happens, databases and pages stay valid, and a page never
    /// loses a value by moving: it can only gain some.
    #[test]
    fn databases_and_pages_stay_valid(
        operations in prop::collection::vec(operation(), 0..80),
    ) {
        let mut world = World::new();
        for operation in &operations {
            let values_before: Vec<usize> = world.pages.iter().map(|page| page.entries().len()).collect();
            world.apply(operation);
            for database in &world.databases {
                prop_assert_eq!(database.validate(), Ok(()), "after {:?}", operation);
            }
            for page in &world.pages {
                prop_assert_eq!(page.validate(), Ok(()), "after {:?}", operation);
            }
            if let Operation::MovePage(page, _) = operation {
                let page = page.index(PAGES);
                prop_assert!(world.pages[page].entries().len() >= values_before[page]);
            }
        }
    }

    /// A page already matched to a database's current properties shows
    /// exactly the same values after leaving it and coming straight back.
    ///
    /// The page is matched again first: properties added to the database
    /// after the page entered are only matched when the page enters again
    /// (found by this test, see the database product spec).
    #[test]
    fn leaving_and_coming_back_restores_every_visible_value(
        operations in prop::collection::vec(operation(), 0..60),
        page in any::<Index>(),
    ) {
        let mut world = World::new();
        for operation in &operations {
            world.apply(operation);
        }
        let page = page.index(PAGES);
        let Some(database) = world.page_location[page] else {
            return Ok(());
        };
        world.move_page(page, Some(database));
        let shown_before: Vec<Option<PropertyValue>> = world
            .property_ids(database)
            .into_iter()
            .map(|property| world.databases[database].source().visible_value(&world.pages[page], property).cloned())
            .collect();
        world.move_page(page, None);
        world.move_page(page, Some(database));
        let shown_after: Vec<Option<PropertyValue>> = world
            .property_ids(database)
            .into_iter()
            .map(|property| world.databases[database].source().visible_value(&world.pages[page], property).cloned())
            .collect();
        prop_assert_eq!(shown_after, shown_before);
    }
}
