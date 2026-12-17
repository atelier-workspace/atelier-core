//! The property values a page holds, wherever it is (ADR 0008).
//!
//! Values belong to the page, not to its database: a page that leaves its
//! database keeps them, hidden, and a page entering a database is matched
//! to its properties. To make that possible, each value carries a **snapshot
//! of its property**, a copy of what that property was when the value was set (name, type, the
//! chosen options), so the page knows what its values are even far from the
//! database that defined them.

use serde::{Deserialize, Serialize};

use super::{DatabaseError, Property, PropertyType, PropertyValue};
use crate::dates::TextDate;
use crate::ids::{PropertyId, SelectOptionId};

/// One property of a page, with its value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageProperty {
    /// The property as it was when the value was set (id, name, type), whose
    /// options are only the ones the value uses. It is a snapshot: the
    /// database's own definition of the property may have changed since.
    pub property: Property,
    /// The value itself.
    pub value: PropertyValue,
    /// When the value was last set, compared to the page's other values: a
    /// higher number is more recent. When several values could fill a
    /// property, the most recent one wins.
    pub edit_order: u64,
    /// The property this value was copied from when the page entered a
    /// database, until it is edited by hand. A value whose copy is already
    /// shown by a database is not copied again into that database.
    pub copied_from: Option<PropertyId>,
}

/// Every property value of one page, visible or hidden.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PagePropertiesValues {
    entries: Vec<PageProperty>,
    next_edit_order: u64,
}

impl PagePropertiesValues {
    /// A page without any value: a new page, or a page that never was in a
    /// database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Values read from an older saved format, as they were.
    pub(crate) fn from_saved_parts(entries: Vec<PageProperty>, next_edit_order: u64) -> Self {
        Self {
            entries,
            next_edit_order,
        }
    }

    /// The edit order the next value set gets: higher than every value's.
    pub(crate) fn next_edit_order(&self) -> u64 {
        self.next_edit_order
    }

    /// The date values with a reminder, in the order of the entries.
    pub(crate) fn reminders(&self) -> impl Iterator<Item = TextDate> {
        self.entries
            .iter()
            .filter(|entry| entry.property.kind == PropertyType::Date)
            .filter_map(|entry| entry.value.date())
            .filter(|date| date.reminder.is_some())
    }

    /// Every value of the page, visible or hidden.
    pub fn entries(&self) -> &[PageProperty] {
        &self.entries
    }

    /// The value held for a property id, visible or not.
    pub fn entry(&self, property: PropertyId) -> Option<&PageProperty> {
        self.entries
            .iter()
            .find(|entry| entry.property.id == property)
    }

    /// Sets the value of a property, with a snapshot of what the property is now,
    /// as the most recent edit of the page. An edited value is an original:
    /// it is no longer a copy of anything.
    pub(crate) fn set(&mut self, property: &Property, value: PropertyValue) {
        let edit_order = self.next_edit_order;
        self.next_edit_order += 1;
        self.put(property_snapshot(property, &value), value, edit_order, None);
    }

    /// Stores a value with a given property snapshot, edit order and origin, replacing
    /// the value of the same property. Used to copy a value without making it
    /// look more recent than it is.
    pub(crate) fn put(
        &mut self,
        property: Property,
        value: PropertyValue,
        edit_order: u64,
        copied_from: Option<PropertyId>,
    ) {
        let entry = PageProperty {
            property,
            value,
            edit_order,
            copied_from,
        };
        match self
            .entries
            .iter_mut()
            .find(|existing| existing.property.id == entry.property.id)
        {
            Some(existing) => *existing = entry,
            None => self.entries.push(entry),
        }
        self.next_edit_order = self.next_edit_order.max(edit_order + 1);
    }

    /// Removes the value of a property, if there is one.
    pub(crate) fn remove(&mut self, property: PropertyId) {
        self.entries.retain(|entry| entry.property.id != property);
    }

    /// Changes a stored value in place, then refreshes its property snapshot from what
    /// the property is now. Does nothing if the page has no value for it.
    pub(crate) fn update(
        &mut self,
        property: &Property,
        change: impl FnOnce(&mut PropertyValue) -> ValueChange,
    ) {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.property.id == property.id)
        else {
            return;
        };
        match change(&mut self.entries[index].value) {
            ValueChange::Keep => {
                let snapshot = property_snapshot(property, &self.entries[index].value);
                self.entries[index].property = snapshot;
            }
            ValueChange::Remove => {
                self.entries.remove(index);
            }
        }
    }

    /// Checks that the page's values are consistent: one value per property
    /// id, each accepted by its own property snapshot.
    pub fn validate(&self) -> Result<(), DatabaseError> {
        for (index, entry) in self.entries.iter().enumerate() {
            let property = entry.property.id;
            if self.entries[..index]
                .iter()
                .any(|earlier| earlier.property.id == property)
            {
                return Err(DatabaseError::DuplicateProperty(property));
            }
            if !entry.property.kind.stores_value() {
                return Err(DatabaseError::ReadOnlyProperty(property));
            }
            if !entry.property.kind.accepts(&entry.value) {
                return Err(DatabaseError::ValueNotAccepted(property));
            }
            if entry.edit_order >= self.next_edit_order {
                return Err(DatabaseError::EditOrderOutOfRange(property));
            }
        }
        Ok(())
    }
}

/// What to do with a stored value after changing it.
pub(crate) enum ValueChange {
    /// The value is still meaningful: keep it.
    Keep,
    /// The value lost its meaning (its option was removed): empty the cell.
    Remove,
}

/// The snapshot of a property kept with a value: a copy of the property,
/// keeping only the options the value uses, so snapshots stay small whatever
/// the number of options.
pub(crate) fn property_snapshot(property: &Property, value: &PropertyValue) -> Property {
    let chosen = chosen_options(value);
    let kind = match &property.kind {
        PropertyType::Select { options } => PropertyType::Select {
            options: options
                .iter()
                .filter(|option| chosen.contains(&option.id))
                .cloned()
                .collect(),
        },
        PropertyType::MultiSelect { options } => PropertyType::MultiSelect {
            options: options
                .iter()
                .filter(|option| chosen.contains(&option.id))
                .cloned()
                .collect(),
        },
        PropertyType::Status { options } => PropertyType::Status {
            options: options
                .iter()
                .filter(|status| chosen.contains(&status.option.id))
                .cloned()
                .collect(),
        },
        other => other.clone(),
    };
    Property {
        id: property.id,
        name: property.name.clone(),
        kind,
        icon: property.icon.clone(),
    }
}

/// The options a value points to (none for values that aren't options).
pub(crate) fn chosen_options(value: &PropertyValue) -> Vec<SelectOptionId> {
    match value {
        PropertyValue::Select(option) | PropertyValue::Status(option) => vec![*option],
        PropertyValue::MultiSelect(options) => options.clone(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{NumberFormat, OptionColor, SelectOption};

    fn score() -> Property {
        Property::new(
            "Score",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
    }

    #[test]
    fn setting_a_value_snapshots_its_property_and_orders_it() {
        let score = score();
        let mut values = PagePropertiesValues::new();
        values.set(&score, PropertyValue::Number(3.0));
        values.set(&score, PropertyValue::Number(4.0));
        let entry = values.entry(score.id).unwrap();
        assert_eq!(entry.value, PropertyValue::Number(4.0));
        assert_eq!(entry.property.name, "Score");
        assert_eq!(entry.edit_order, 1);
        assert_eq!(values.entries().len(), 1);
        assert_eq!(values.validate(), Ok(()));
    }

    #[test]
    fn snapshots_keep_only_the_chosen_options() {
        let fiction = SelectOption::new("Fiction", OptionColor::Purple);
        let classic = SelectOption::new("Classic", OptionColor::Brown);
        let fiction_id = fiction.id;
        let tags = Property::new(
            "Tags",
            PropertyType::MultiSelect {
                options: vec![fiction, classic],
            },
        );
        let snapshot = property_snapshot(&tags, &PropertyValue::MultiSelect(vec![fiction_id]));
        assert_eq!(snapshot.kind.option_ids(), [fiction_id]);
    }

    #[test]
    fn a_copied_value_keeps_its_edit_order() {
        let score = score();
        let mut values = PagePropertiesValues::new();
        values.put(score.clone(), PropertyValue::Number(1.0), 7, None);
        assert_eq!(values.entry(score.id).unwrap().edit_order, 7);
        values.set(
            &Property::new("Other", PropertyType::Text),
            PropertyValue::Text("a".into()),
        );
        assert!(values.entries().iter().any(|entry| entry.edit_order == 8));
        assert_eq!(values.validate(), Ok(()));
    }

    #[test]
    fn removing_a_value_empties_the_cell() {
        let score = score();
        let mut values = PagePropertiesValues::new();
        values.set(&score, PropertyValue::Number(1.0));
        values.remove(score.id);
        assert_eq!(values.entry(score.id), None);
    }
}
