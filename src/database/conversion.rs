//! Converting a value to another property type (ADR 0008).
//!
//! Used when a page entering a database is matched to a property of another
//! type, or that changed type while the page was away. The rule: keep what
//! can be kept, never invent anything. A conversion that makes no sense
//! leaves the cell empty.

use super::names::same_name;
use super::{
    OptionColor, Property, PropertyType, PropertyValue, SelectOption, StatusGroup, StatusOption,
};
use crate::ids::SelectOptionId;

/// An option chosen by a value, as its property snapshot describes it.
struct ChosenOption {
    id: SelectOptionId,
    name: String,
    color: OptionColor,
    group: Option<StatusGroup>,
}

/// Converts `value`, described by its `source` property snapshot, to a value of the
/// `target` type. Options missing in the target are created in it (that is
/// why the target is mutable). Returns `None` when nothing meaningful can
/// be kept.
pub(crate) fn convert(
    value: &PropertyValue,
    source: &Property,
    target: &mut PropertyType,
) -> Option<PropertyValue> {
    match target {
        PropertyType::Title | PropertyType::CreatedTime | PropertyType::LastEditedTime => None,
        PropertyType::Text => Some(PropertyValue::Text(displayed_text(value, &source.kind))),
        PropertyType::Url => text_of(value).map(PropertyValue::Url),
        PropertyType::Email => text_of(value).map(PropertyValue::Email),
        PropertyType::Phone => text_of(value).map(PropertyValue::Phone),
        PropertyType::Number { .. } => match value {
            PropertyValue::Number(number) => Some(PropertyValue::Number(*number)),
            PropertyValue::Text(text) => text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(PropertyValue::Number),
            _ => None,
        },
        // A text is read as a date from today (the day of the change), like
        // a typed cell.
        PropertyType::Date => match value {
            PropertyValue::Date { .. } => Some(value.clone()),
            PropertyValue::Text(text) => {
                let (start, end) = super::date_value::parse_typed_period(
                    text,
                    crate::dates::CalendarDate::today(),
                )?;
                Some(PropertyValue::Date {
                    start,
                    end,
                    reminder: None,
                })
            }
            _ => None,
        },
        PropertyType::Checkbox => match value {
            PropertyValue::Checkbox(ticked) => Some(PropertyValue::Checkbox(*ticked)),
            _ => None,
        },
        PropertyType::Select { options } => {
            let first = chosen_options(value, &source.kind).into_iter().next()?;
            Some(PropertyValue::Select(select_option_for(options, &first)))
        }
        PropertyType::MultiSelect { options } => {
            let chosen = chosen_options(value, &source.kind);
            if chosen.is_empty() {
                return None;
            }
            let mut mapped: Vec<SelectOptionId> = Vec::new();
            for option in &chosen {
                let mapped_id = select_option_for(options, option);
                if !mapped.contains(&mapped_id) {
                    mapped.push(mapped_id);
                }
            }
            Some(PropertyValue::MultiSelect(mapped))
        }
        PropertyType::Status { options } => {
            let first = chosen_options(value, &source.kind).into_iter().next()?;
            Some(PropertyValue::Status(status_option_for(options, &first)))
        }
    }
}

/// The text of a value that is already text (text, URL, email, phone).
fn text_of(value: &PropertyValue) -> Option<String> {
    match value {
        PropertyValue::Text(text)
        | PropertyValue::Url(text)
        | PropertyValue::Email(text)
        | PropertyValue::Phone(text) => Some(text.clone()),
        _ => None,
    }
}

/// What a cell shows for this value, as plain text: a formatted number,
/// "Yes" or "No", option names separated by commas.
fn displayed_text(value: &PropertyValue, source_kind: &PropertyType) -> String {
    match value {
        PropertyValue::Text(text)
        | PropertyValue::Url(text)
        | PropertyValue::Email(text)
        | PropertyValue::Phone(text) => text.clone(),
        PropertyValue::Number(number) => match source_kind {
            PropertyType::Number { format } => format.display(*number),
            _ => number.to_string(),
        },
        PropertyValue::Checkbox(true) => "Yes".to_string(),
        PropertyValue::Checkbox(false) => "No".to_string(),
        PropertyValue::Date { start, end, .. } => {
            super::date_value::date_editing_text(*start, *end)
        }
        PropertyValue::Select(_) | PropertyValue::MultiSelect(_) | PropertyValue::Status(_) => {
            chosen_options(value, source_kind)
                .into_iter()
                .map(|option| option.name)
                .collect::<Vec<_>>()
                .join(", ")
        }
    }
}

/// The options a value chose, with their names and colors read from the
/// value's property snapshot, in the value's order.
fn chosen_options(value: &PropertyValue, source_kind: &PropertyType) -> Vec<ChosenOption> {
    let chosen_ids = super::page_properties_values::chosen_options(value);
    let described: Vec<ChosenOption> = match source_kind {
        PropertyType::Select { options } | PropertyType::MultiSelect { options } => options
            .iter()
            .map(|option| ChosenOption {
                id: option.id,
                name: option.name.clone(),
                color: option.color,
                group: None,
            })
            .collect(),
        PropertyType::Status { options } => options
            .iter()
            .map(|status| ChosenOption {
                id: status.option.id,
                name: status.option.name.clone(),
                color: status.option.color,
                group: Some(status.group),
            })
            .collect(),
        _ => Vec::new(),
    };
    chosen_ids
        .into_iter()
        .filter_map(|chosen_id| {
            described
                .iter()
                .position(|option| option.id == chosen_id)
                .map(|index| ChosenOption {
                    id: described[index].id,
                    name: described[index].name.clone(),
                    color: described[index].color,
                    group: described[index].group,
                })
        })
        .collect()
}

/// The option of a select or multi-select property matching `wanted`: the
/// same id, else the same name (case and accents ignored), else a new
/// option with its name and color.
fn select_option_for(options: &mut Vec<SelectOption>, wanted: &ChosenOption) -> SelectOptionId {
    if let Some(existing) = options
        .iter()
        .find(|option| option.id == wanted.id)
        .or_else(|| {
            options
                .iter()
                .find(|option| same_name(&option.name, &wanted.name))
        })
    {
        return existing.id;
    }
    let created = SelectOption::new(wanted.name.clone(), wanted.color);
    let created_id = created.id;
    options.push(created);
    created_id
}

/// The option of a status property matching `wanted`, found or created like
/// [`select_option_for`]. A created option keeps its group if it came from a
/// status, and goes to To-do otherwise.
fn status_option_for(options: &mut Vec<StatusOption>, wanted: &ChosenOption) -> SelectOptionId {
    if let Some(existing) = options
        .iter()
        .find(|status| status.option.id == wanted.id)
        .or_else(|| {
            options
                .iter()
                .find(|status| same_name(&status.option.name, &wanted.name))
        })
    {
        return existing.option.id;
    }
    let group = wanted.group.unwrap_or(StatusGroup::ToDo);
    let created = StatusOption::new(wanted.name.clone(), wanted.color, group);
    let created_id = created.option.id;
    options.push(created);
    created_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{Currency, NumberFormat, NumberStyle};

    fn select_property(name: &str, options: &[(&str, OptionColor)]) -> Property {
        Property::new(
            name,
            PropertyType::Select {
                options: options
                    .iter()
                    .map(|(option_name, color)| SelectOption::new(*option_name, *color))
                    .collect(),
            },
        )
    }

    #[test]
    fn anything_becomes_its_displayed_text() {
        let price = Property::new(
            "Price",
            PropertyType::Number {
                format: NumberFormat {
                    style: NumberStyle::Currency(Currency::Euro),
                    decimal_places: None,
                },
            },
        );
        let mut text = PropertyType::Text;
        assert_eq!(
            convert(&PropertyValue::Number(1234.5), &price, &mut text),
            Some(PropertyValue::Text("€1,234.50".into()))
        );
        let done = Property::new("Done", PropertyType::Checkbox);
        assert_eq!(
            convert(&PropertyValue::Checkbox(true), &done, &mut text),
            Some(PropertyValue::Text("Yes".into()))
        );
    }

    #[test]
    fn text_becomes_a_number_only_if_it_is_one() {
        let note = Property::new("Note", PropertyType::Text);
        let mut number = PropertyType::Number {
            format: NumberFormat::default(),
        };
        assert_eq!(
            convert(&PropertyValue::Text(" 42 ".into()), &note, &mut number),
            Some(PropertyValue::Number(42.0))
        );
        assert_eq!(
            convert(&PropertyValue::Text("forty".into()), &note, &mut number),
            None
        );
        assert_eq!(
            convert(&PropertyValue::Text("NaN".into()), &note, &mut number),
            None
        );
    }

    #[test]
    fn dates_and_texts_convert_into_each_other() {
        let note = Property::new("Note", PropertyType::Text);
        let holidays = PropertyValue::Date {
            start: crate::CalendarDate::new(2026, 12, 24).unwrap(),
            end: crate::CalendarDate::new(2026, 12, 28),
            reminder: None,
        };
        assert_eq!(
            convert(
                &PropertyValue::Text("2026-12-24 to 2026-12-28".into()),
                &note,
                &mut PropertyType::Date
            ),
            Some(holidays.clone())
        );
        assert_eq!(
            convert(
                &PropertyValue::Text("not a date".into()),
                &note,
                &mut PropertyType::Date
            ),
            None
        );
        let due = Property::new("Due", PropertyType::Date);
        assert_eq!(
            convert(&holidays, &due, &mut PropertyType::Text),
            Some(PropertyValue::Text("2026-12-24 → 2026-12-28".into()))
        );
    }

    #[test]
    fn text_kinds_convert_into_each_other() {
        let website = Property::new("Website", PropertyType::Text);
        assert_eq!(
            convert(
                &PropertyValue::Text("atelier.app".into()),
                &website,
                &mut PropertyType::Url
            ),
            Some(PropertyValue::Url("atelier.app".into()))
        );
    }

    #[test]
    fn unrelated_types_give_nothing() {
        let done = Property::new("Done", PropertyType::Checkbox);
        assert_eq!(
            convert(
                &PropertyValue::Checkbox(true),
                &done,
                &mut PropertyType::Url
            ),
            None
        );
        assert_eq!(
            convert(
                &PropertyValue::Checkbox(true),
                &done,
                &mut PropertyType::CreatedTime
            ),
            None
        );
    }

    #[test]
    fn options_are_matched_by_name_and_created_when_missing() {
        let source = select_property(
            "État",
            &[
                ("En cours", OptionColor::Blue),
                ("Fini", OptionColor::Green),
            ],
        );
        let PropertyType::Select { options } = &source.kind else {
            unreachable!()
        };
        let (in_progress, finished) = (options[0].id, options[1].id);

        let mut target = PropertyType::MultiSelect {
            options: vec![SelectOption::new("en cours", OptionColor::Red)],
        };
        let converted = convert(&PropertyValue::Select(in_progress), &source, &mut target);
        let target_options = target.option_ids();
        assert_eq!(
            converted,
            Some(PropertyValue::MultiSelect(vec![target_options[0]]))
        );
        assert_eq!(target_options.len(), 1, "the existing option is reused");

        let converted = convert(&PropertyValue::Select(finished), &source, &mut target);
        let PropertyType::MultiSelect { options } = &target else {
            unreachable!()
        };
        assert_eq!(options.len(), 2, "the missing option is created");
        assert_eq!(options[1].name, "Fini");
        assert_eq!(options[1].color, OptionColor::Green);
        assert_eq!(
            converted,
            Some(PropertyValue::MultiSelect(vec![options[1].id]))
        );
    }

    #[test]
    fn several_options_become_one_by_keeping_the_first() {
        let source = Property::new(
            "Tags",
            PropertyType::MultiSelect {
                options: vec![
                    SelectOption::new("A", OptionColor::Red),
                    SelectOption::new("B", OptionColor::Blue),
                ],
            },
        );
        let chosen = source.kind.option_ids();
        let mut target = PropertyType::Select {
            options: Vec::new(),
        };
        let converted = convert(
            &PropertyValue::MultiSelect(vec![chosen[1], chosen[0]]),
            &source,
            &mut target,
        );
        let PropertyType::Select { options } = &target else {
            unreachable!()
        };
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].name, "B");
        assert_eq!(converted, Some(PropertyValue::Select(options[0].id)));
    }

    #[test]
    fn a_status_keeps_its_group_when_created() {
        let source = Property::new("Status", PropertyType::status_with_default_options());
        let in_progress = source.kind.option_ids()[1];
        let mut target = PropertyType::Status {
            options: Vec::new(),
        };
        convert(&PropertyValue::Status(in_progress), &source, &mut target);
        let PropertyType::Status { options } = &target else {
            unreachable!()
        };
        assert_eq!(options[0].option.name, "In progress");
        assert_eq!(options[0].group, StatusGroup::InProgress);
    }
}
