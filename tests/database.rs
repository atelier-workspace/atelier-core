//! Property-based tests for databases: whatever sequence of operations is
//! applied, refused operations change nothing and the database always
//! passes [`Database::validate`].

use atelier_core::{
    Database, DocumentId, NumberFormat, OptionColor, PropertyId, PropertyType, PropertyValue,
    SelectOptionId, StatusGroup,
};
use proptest::prelude::*;
use proptest::sample::Index;

/// One operation on a database, with random positions mapped onto whatever
/// properties, options and rows exist when it runs.
#[derive(Clone, Debug)]
enum Operation {
    AddProperty(u8),
    RemoveProperty(Index),
    MoveProperty(Index, usize),
    RenameProperty(Index),
    AddOption(Index),
    RemoveOption(Index, Index),
    AddRow,
    RemoveRow(Index),
    SetValue(Index, Index, ValueChoice),
    ClearValue(Index, Index),
}

/// A value to try, built against the chosen property: sometimes the right
/// kind, sometimes not, to check that wrong values are refused.
#[derive(Clone, Debug)]
enum ValueChoice {
    Text,
    Number(f64),
    FirstOption,
    UnknownOption,
    Checkbox(bool),
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        3 => any::<u8>().prop_map(Operation::AddProperty),
        1 => any::<Index>().prop_map(Operation::RemoveProperty),
        1 => (any::<Index>(), 0usize..8).prop_map(|(property, to)| Operation::MoveProperty(property, to)),
        1 => any::<Index>().prop_map(Operation::RenameProperty),
        2 => any::<Index>().prop_map(Operation::AddOption),
        1 => (any::<Index>(), any::<Index>()).prop_map(|(property, option)| Operation::RemoveOption(property, option)),
        2 => Just(Operation::AddRow),
        1 => any::<Index>().prop_map(Operation::RemoveRow),
        4 => (any::<Index>(), any::<Index>(), value_choice())
            .prop_map(|(row, property, value)| Operation::SetValue(row, property, value)),
        1 => (any::<Index>(), any::<Index>()).prop_map(|(row, property)| Operation::ClearValue(row, property)),
    ]
}

fn value_choice() -> impl Strategy<Value = ValueChoice> {
    prop_oneof![
        Just(ValueChoice::Text),
        prop_oneof![any::<f64>(), Just(f64::NAN), Just(-0.5)].prop_map(ValueChoice::Number),
        Just(ValueChoice::FirstOption),
        Just(ValueChoice::UnknownOption),
        any::<bool>().prop_map(ValueChoice::Checkbox),
    ]
}

/// A property type chosen from a random byte, covering every type.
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

fn property_ids(database: &Database) -> Vec<PropertyId> {
    database
        .properties()
        .iter()
        .map(|property| property.id)
        .collect()
}

fn row_pages(database: &Database) -> Vec<DocumentId> {
    database.rows().iter().map(|row| row.page).collect()
}

fn pick<T: Copy>(items: &[T], index: &Index) -> Option<T> {
    (!items.is_empty()).then(|| *index.get(items))
}

/// The value `choice` describes, for `property`.
fn value_for(database: &Database, property: PropertyId, choice: &ValueChoice) -> PropertyValue {
    let first_option = database
        .property(property)
        .and_then(|property| property.kind.option_ids().first().copied());
    let kind = &database.property(property).unwrap().kind;
    match choice {
        ValueChoice::Text => PropertyValue::Text("text".to_string()),
        ValueChoice::Number(number) => PropertyValue::Number(*number),
        ValueChoice::Checkbox(ticked) => PropertyValue::Checkbox(*ticked),
        ValueChoice::FirstOption | ValueChoice::UnknownOption => {
            let option = match choice {
                ValueChoice::FirstOption => first_option.unwrap_or_default(),
                _ => SelectOptionId::new(),
            };
            match kind {
                PropertyType::MultiSelect { .. } => PropertyValue::MultiSelect(vec![option]),
                PropertyType::Status { .. } => PropertyValue::Status(option),
                _ => PropertyValue::Select(option),
            }
        }
    }
}

/// Applies one operation. Returns whether it was accepted.
fn apply(database: &mut Database, operation: &Operation) -> bool {
    let properties = property_ids(database);
    let rows = row_pages(database);
    match operation {
        Operation::AddProperty(choice) => database
            .add_property("Property", property_type(*choice))
            .is_ok(),
        Operation::RemoveProperty(index) => {
            let property = *index.get(&properties);
            database.remove_property(property).is_ok()
        }
        Operation::MoveProperty(index, to) => {
            let property = *index.get(&properties);
            database.move_property(property, *to).is_ok()
        }
        Operation::RenameProperty(index) => {
            let property = *index.get(&properties);
            database.rename_property(property, "Renamed").is_ok()
        }
        Operation::AddOption(index) => {
            let property = *index.get(&properties);
            match database.property(property).unwrap().kind {
                PropertyType::Status { .. } => database
                    .add_status_option(property, "Option", OptionColor::Red, StatusGroup::Complete)
                    .is_ok(),
                _ => database
                    .add_select_option(property, "Option", OptionColor::Blue)
                    .is_ok(),
            }
        }
        Operation::RemoveOption(property_index, option_index) => {
            let property = *property_index.get(&properties);
            let options = database.property(property).unwrap().kind.option_ids();
            match pick(&options, option_index) {
                Some(option) => database.remove_option(property, option).is_ok(),
                None => database
                    .remove_option(property, SelectOptionId::new())
                    .is_ok(),
            }
        }
        Operation::AddRow => database.add_row(DocumentId::new()).is_ok(),
        Operation::RemoveRow(index) => match pick(&rows, index) {
            Some(page) => database.remove_row(page).is_ok(),
            None => false,
        },
        Operation::SetValue(row_index, property_index, choice) => {
            let Some(page) = pick(&rows, row_index) else {
                return false;
            };
            let property = *property_index.get(&properties);
            let value = value_for(database, property, choice);
            database.set_value(page, property, value).is_ok()
        }
        Operation::ClearValue(row_index, property_index) => {
            let Some(page) = pick(&rows, row_index) else {
                return false;
            };
            let property = *property_index.get(&properties);
            database.clear_value(page, property).is_ok()
        }
    }
}

proptest! {
    /// The core property: whatever the user does, the database stays valid,
    /// and a refused operation leaves it exactly as it was.
    #[test]
    fn any_operation_sequence_keeps_the_database_valid(
        operations in prop::collection::vec(operation(), 0..60),
    ) {
        let mut database = Database::new();
        for operation in &operations {
            let before = database.clone();
            let accepted = apply(&mut database, operation);
            prop_assert_eq!(database.validate(), Ok(()), "after {:?}", operation);
            if !accepted {
                prop_assert_eq!(&database, &before, "refused {:?} changed the database", operation);
            }
        }
    }

    /// Whatever happens, the title stays first and stays the only title.
    #[test]
    fn the_title_always_stays_first(
        operations in prop::collection::vec(operation(), 0..60),
    ) {
        let mut database = Database::new();
        let title = database.title_property().id;
        for operation in &operations {
            apply(&mut database, operation);
            prop_assert_eq!(database.properties()[0].id, title);
        }
    }
}
