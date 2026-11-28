//! Properties: the columns of a database, defined once and available in
//! every page of the database (ADR 0008).

use serde::{Deserialize, Serialize};

use super::{DatabaseError, PropertyValue};
use crate::ids::{PropertyId, SelectOptionId};
use crate::page::PageIcon;

/// One property of a database: a name, a type and the type's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Property {
    /// Stable identifier: values are attached to it, so renaming the
    /// property keeps them.
    pub id: PropertyId,
    /// Name shown in the column header and at the top of each page.
    pub name: String,
    /// What the property holds, with its settings.
    pub kind: PropertyType,
    /// The icon chosen for the property, shown before its name. `None`
    /// shows its type's icon.
    pub icon: Option<PageIcon>,
}

impl Property {
    /// Creates a property with a fresh id.
    pub fn new(name: impl Into<String>, kind: PropertyType) -> Self {
        Self {
            id: PropertyId::new(),
            name: name.into(),
            kind,
            icon: None,
        }
    }

    /// Checks that a page can hold `value` for this property: refused if the
    /// property doesn't store values (title, times) or if the value doesn't
    /// fit its type (see [`PropertyType::accepts`]).
    pub fn check_value(&self, value: &PropertyValue) -> Result<(), DatabaseError> {
        if !self.kind.stores_value() {
            return Err(DatabaseError::ReadOnlyProperty(self.id));
        }
        if !self.kind.accepts(value) {
            return Err(DatabaseError::ValueNotAccepted(self.id));
        }
        Ok(())
    }
}

/// The type of a property, with the settings that belong to the database
/// (not to each page).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PropertyType {
    /// The page title ("Name" in a new database). Every database has exactly
    /// one, always first; its value is the title of each page.
    Title,
    /// Free text.
    Text,
    /// A number, shown with a display format.
    Number {
        /// How numbers are shown. Changing it never changes the values.
        format: NumberFormat,
    },
    /// One option out of a list.
    Select {
        /// The available options, in menu order.
        options: Vec<SelectOption>,
    },
    /// Any number of options out of a list.
    MultiSelect {
        /// The available options, in menu order.
        options: Vec<SelectOption>,
    },
    /// One option out of a list grouped into To-do, In progress and
    /// Complete, as in Notion.
    Status {
        /// The available options, in menu order.
        options: Vec<StatusOption>,
    },
    /// A box to tick.
    Checkbox,
    /// A web address.
    Url,
    /// An email address.
    Email,
    /// A phone number.
    Phone,
    /// When the page was created. Read-only: computed, never stored.
    CreatedTime,
    /// When the page was last changed. Read-only: computed, never stored.
    LastEditedTime,
    /// A day or a period, with times or not. Added last: the saved
    /// databases keep the other types' numbers.
    Date,
}

impl PropertyType {
    /// A status property with Notion's default options: "Not started"
    /// (To-do), "In progress" and "Done" (Complete).
    pub fn status_with_default_options() -> Self {
        PropertyType::Status {
            options: vec![
                StatusOption::new("Not started", OptionColor::Default, StatusGroup::ToDo),
                StatusOption::new("In progress", OptionColor::Blue, StatusGroup::InProgress),
                StatusOption::new("Done", OptionColor::Green, StatusGroup::Complete),
            ],
        }
    }

    /// Name of the type, shown in the "Add property" menu.
    pub fn label(&self) -> &'static str {
        match self {
            PropertyType::Title => "Title",
            PropertyType::Text => "Text",
            PropertyType::Number { .. } => "Number",
            PropertyType::Select { .. } => "Select",
            PropertyType::MultiSelect { .. } => "Multi-select",
            PropertyType::Status { .. } => "Status",
            PropertyType::Checkbox => "Checkbox",
            PropertyType::Url => "URL",
            PropertyType::Email => "Email",
            PropertyType::Phone => "Phone",
            PropertyType::CreatedTime => "Created time",
            PropertyType::LastEditedTime => "Last edited time",
            PropertyType::Date => "Date",
        }
    }

    /// Whether each page stores a value for this property. The title lives
    /// in the page itself, and both times are computed from the page.
    pub fn stores_value(&self) -> bool {
        !matches!(
            self,
            PropertyType::Title | PropertyType::CreatedTime | PropertyType::LastEditedTime
        )
    }

    /// Whether `value` can be stored in a property of this type: the right
    /// kind of value, an option that exists, a finite number, no option
    /// chosen twice.
    pub fn accepts(&self, value: &PropertyValue) -> bool {
        match (self, value) {
            (PropertyType::Text, PropertyValue::Text(_))
            | (PropertyType::Checkbox, PropertyValue::Checkbox(_))
            | (PropertyType::Url, PropertyValue::Url(_))
            | (PropertyType::Email, PropertyValue::Email(_))
            | (PropertyType::Phone, PropertyValue::Phone(_)) => true,
            (PropertyType::Number { .. }, PropertyValue::Number(number)) => number.is_finite(),
            (PropertyType::Date, PropertyValue::Date { start, end }) => {
                start.is_valid()
                    && end.is_none_or(|end| {
                        end.is_valid() && super::date_value::period_is_ordered(*start, end)
                    })
            }
            (PropertyType::Select { options }, PropertyValue::Select(chosen)) => {
                options.iter().any(|option| option.id == *chosen)
            }
            (PropertyType::MultiSelect { options }, PropertyValue::MultiSelect(chosen)) => {
                let all_exist = chosen
                    .iter()
                    .all(|chosen_id| options.iter().any(|option| option.id == *chosen_id));
                let no_duplicates = chosen
                    .iter()
                    .enumerate()
                    .all(|(index, chosen_id)| !chosen[..index].contains(chosen_id));
                all_exist && no_duplicates
            }
            (PropertyType::Status { options }, PropertyValue::Status(chosen)) => {
                options.iter().any(|status| status.option.id == *chosen)
            }
            _ => false,
        }
    }

    /// The value that picks `option` in a property of this type: a select
    /// or status value, or a multi-select value holding only that option.
    /// `None` for the types without options.
    ///
    /// Choosing a board column, giving a new row the option of a filter:
    /// everywhere an option becomes a cell value, it goes through here.
    /// The option is not checked to exist ([`PropertyType::accepts`] does
    /// that).
    pub fn option_value(&self, option: SelectOptionId) -> Option<PropertyValue> {
        match self {
            PropertyType::Select { .. } => Some(PropertyValue::Select(option)),
            PropertyType::MultiSelect { .. } => Some(PropertyValue::MultiSelect(vec![option])),
            PropertyType::Status { .. } => Some(PropertyValue::Status(option)),
            _ => None,
        }
    }

    /// The ids of the options of a select, multi-select or status property,
    /// in menu order. Empty for other types.
    pub fn option_ids(&self) -> Vec<SelectOptionId> {
        match self {
            PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
                options.iter().map(|option| option.id).collect()
            }
            PropertyType::Status { options } => {
                options.iter().map(|status| status.option.id).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// One option of a select or multi-select property.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SelectOption {
    /// Stable identifier: values point to it.
    pub id: SelectOptionId,
    /// Name shown in the cell and in the menu.
    pub name: String,
    /// Color of the option's tag.
    pub color: OptionColor,
}

impl SelectOption {
    /// Creates an option with a fresh id.
    pub fn new(name: impl Into<String>, color: OptionColor) -> Self {
        Self {
            id: SelectOptionId::new(),
            name: name.into(),
            color,
        }
    }
}

/// One option of a status property: a select option in a group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusOption {
    /// The option itself (id, name, color).
    pub option: SelectOption,
    /// Which of the three groups it belongs to.
    pub group: StatusGroup,
}

impl StatusOption {
    /// Creates a status option with a fresh id.
    pub fn new(name: impl Into<String>, color: OptionColor, group: StatusGroup) -> Self {
        Self {
            option: SelectOption::new(name, color),
            group,
        }
    }
}

/// The three groups of a status property, as in Notion. A board view groups
/// pages by them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatusGroup {
    /// Not started yet.
    ToDo,
    /// Being worked on.
    InProgress,
    /// Finished.
    Complete,
}

/// Colors of option tags, Notion's palette. The apps decide the exact
/// shades (light and dark themes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OptionColor {
    /// Neutral grey tag.
    Default,
    /// Grey.
    Gray,
    /// Brown.
    Brown,
    /// Orange.
    Orange,
    /// Yellow.
    Yellow,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Purple.
    Purple,
    /// Pink.
    Pink,
    /// Red.
    Red,
}

/// How a number property displays its numbers. Only the display changes:
/// the stored value stays the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumberFormat {
    /// Plain, with thousands separators, percent or currency.
    pub style: NumberStyle,
    /// Number of digits after the decimal point; `None` shows the number as
    /// it is (currencies then use 2, the yen 0).
    pub decimal_places: Option<u8>,
}

/// The display style of a number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberStyle {
    /// `1234.5`
    #[default]
    Plain,
    /// `1,234.5`
    Thousands,
    /// `0.25` is shown as `25%`, as in Notion.
    Percent,
    /// `€1,234.50`
    Currency(Currency),
}

/// Currencies a number can be shown in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Currency {
    /// `€`
    Euro,
    /// `$`
    Dollar,
    /// `£`
    Pound,
    /// `¥`, shown without decimals by default.
    Yen,
    /// `CHF`
    SwissFranc,
}

impl Currency {
    /// The symbol written before the amount.
    fn symbol(self) -> &'static str {
        match self {
            Currency::Euro => "€",
            Currency::Dollar => "$",
            Currency::Pound => "£",
            Currency::Yen => "¥",
            Currency::SwissFranc => "CHF ",
        }
    }

    /// Digits after the decimal point when the format doesn't say.
    fn default_decimal_places(self) -> u8 {
        match self {
            Currency::Yen => 0,
            Currency::Euro | Currency::Dollar | Currency::Pound | Currency::SwissFranc => 2,
        }
    }
}

impl NumberFormat {
    /// The text shown in a cell for `value`, in English style (`,` between
    /// thousands, `.` before decimals) since the app ships in English first.
    pub fn display(&self, value: f64) -> String {
        let shown_value = match self.style {
            NumberStyle::Percent => value * 100.0,
            _ => value,
        };
        let decimal_places = match (self.decimal_places, self.style) {
            (Some(places), _) => Some(places),
            (None, NumberStyle::Currency(currency)) => Some(currency.default_decimal_places()),
            (None, _) => None,
        };
        let digits = match decimal_places {
            Some(places) => format!("{:.*}", usize::from(places), shown_value.abs()),
            None => format!("{}", shown_value.abs()),
        };
        let digits = match self.style {
            NumberStyle::Plain | NumberStyle::Percent => digits,
            NumberStyle::Thousands | NumberStyle::Currency(_) => group_thousands(&digits),
        };
        let sign = if shown_value < 0.0 { "-" } else { "" };
        match self.style {
            NumberStyle::Plain | NumberStyle::Thousands => format!("{sign}{digits}"),
            NumberStyle::Percent => format!("{sign}{digits}%"),
            NumberStyle::Currency(currency) => format!("{sign}{}{digits}", currency.symbol()),
        }
    }
}

/// Adds a `,` between groups of three digits in the integer part:
/// `"1234567.5"` → `"1,234,567.5"`.
fn group_thousands(digits: &str) -> String {
    let (integer_part, decimal_part) = match digits.split_once('.') {
        Some((integer_part, decimal_part)) => (integer_part, Some(decimal_part)),
        None => (digits, None),
    };
    let mut grouped = String::new();
    for (index, digit) in integer_part.chars().enumerate() {
        let digits_left = integer_part.len() - index;
        if index > 0 && digits_left % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if let Some(decimal_part) = decimal_part {
        grouped.push('.');
        grouped.push_str(decimal_part);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(style: NumberStyle, decimal_places: Option<u8>) -> NumberFormat {
        NumberFormat {
            style,
            decimal_places,
        }
    }

    #[test]
    fn plain_numbers_are_shown_as_typed() {
        let plain = NumberFormat::default();
        assert_eq!(plain.display(3.0), "3");
        assert_eq!(plain.display(1234.5), "1234.5");
        assert_eq!(plain.display(-0.25), "-0.25");
    }

    #[test]
    fn decimal_places_round_the_display() {
        assert_eq!(format(NumberStyle::Plain, Some(0)).display(2.6), "3");
        assert_eq!(format(NumberStyle::Plain, Some(2)).display(2.0), "2.00");
    }

    #[test]
    fn thousands_are_separated() {
        let thousands = format(NumberStyle::Thousands, None);
        assert_eq!(thousands.display(1234567.5), "1,234,567.5");
        assert_eq!(thousands.display(999.0), "999");
        assert_eq!(thousands.display(-1000.0), "-1,000");
    }

    #[test]
    fn percent_multiplies_by_one_hundred() {
        assert_eq!(format(NumberStyle::Percent, None).display(0.25), "25%");
        assert_eq!(
            format(NumberStyle::Percent, Some(1)).display(0.125),
            "12.5%"
        );
    }

    #[test]
    fn currencies_show_a_symbol_and_two_decimals() {
        let euros = format(NumberStyle::Currency(Currency::Euro), None);
        assert_eq!(euros.display(1234.5), "€1,234.50");
        assert_eq!(euros.display(-3.0), "-€3.00");
        let yen = format(NumberStyle::Currency(Currency::Yen), None);
        assert_eq!(yen.display(1500.0), "¥1,500");
        let francs = format(NumberStyle::Currency(Currency::SwissFranc), Some(0));
        assert_eq!(francs.display(12.0), "CHF 12");
    }

    #[test]
    fn values_must_match_the_property_type() {
        assert!(PropertyType::Text.accepts(&PropertyValue::Text("a".into())));
        assert!(!PropertyType::Text.accepts(&PropertyValue::Url("a".into())));
        let number = PropertyType::Number {
            format: NumberFormat::default(),
        };
        assert!(number.accepts(&PropertyValue::Number(1.5)));
        assert!(!number.accepts(&PropertyValue::Number(f64::NAN)));
        assert!(!number.accepts(&PropertyValue::Number(f64::INFINITY)));
        assert!(!PropertyType::Title.accepts(&PropertyValue::Text("a".into())));
        assert!(!PropertyType::CreatedTime.accepts(&PropertyValue::Text("a".into())));
    }

    #[test]
    fn select_values_must_be_existing_options() {
        let todo = SelectOption::new("To read", OptionColor::Blue);
        let todo_id = todo.id;
        let select = PropertyType::Select {
            options: vec![todo],
        };
        assert!(select.accepts(&PropertyValue::Select(todo_id)));
        assert!(!select.accepts(&PropertyValue::Select(SelectOptionId::new())));
    }

    #[test]
    fn multi_select_refuses_unknown_and_repeated_options() {
        let fiction = SelectOption::new("Fiction", OptionColor::Purple);
        let classic = SelectOption::new("Classic", OptionColor::Brown);
        let (fiction_id, classic_id) = (fiction.id, classic.id);
        let tags = PropertyType::MultiSelect {
            options: vec![fiction, classic],
        };
        assert!(tags.accepts(&PropertyValue::MultiSelect(vec![fiction_id, classic_id])));
        assert!(tags.accepts(&PropertyValue::MultiSelect(Vec::new())));
        assert!(!tags.accepts(&PropertyValue::MultiSelect(vec![fiction_id, fiction_id])));
        assert!(!tags.accepts(&PropertyValue::MultiSelect(vec![SelectOptionId::new()])));
    }

    #[test]
    fn default_status_has_one_option_per_group() {
        let PropertyType::Status { options } = PropertyType::status_with_default_options() else {
            panic!("not a status property");
        };
        let groups: Vec<StatusGroup> = options.iter().map(|status| status.group).collect();
        assert_eq!(
            groups,
            [
                StatusGroup::ToDo,
                StatusGroup::InProgress,
                StatusGroup::Complete
            ]
        );
    }

    #[test]
    fn only_editable_types_store_a_value() {
        assert!(!PropertyType::Title.stores_value());
        assert!(!PropertyType::CreatedTime.stores_value());
        assert!(!PropertyType::LastEditedTime.stores_value());
        assert!(PropertyType::Checkbox.stores_value());
    }

    #[test]
    fn an_option_becomes_the_value_of_its_property_type() {
        let option = SelectOptionId::new();
        let select = PropertyType::Select { options: vec![] };
        let multi_select = PropertyType::MultiSelect { options: vec![] };
        let status = PropertyType::Status { options: vec![] };
        assert_eq!(
            select.option_value(option),
            Some(PropertyValue::Select(option))
        );
        assert_eq!(
            multi_select.option_value(option),
            Some(PropertyValue::MultiSelect(vec![option]))
        );
        assert_eq!(
            status.option_value(option),
            Some(PropertyValue::Status(option))
        );
        assert_eq!(PropertyType::Text.option_value(option), None);
        assert_eq!(PropertyType::Checkbox.option_value(option), None);
    }
}
