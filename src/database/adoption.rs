//! A page entering a database: matching its values to the database's
//! properties (ADR 0008).
//!
//! The page is adapted to the database, never the opposite. For each
//! property of the database, in column order, the page's values with the
//! same id or the same name are candidates:
//!
//! 1. first those of the same type, the most recently edited one wins;
//! 2. otherwise those of another type that convert, most recent first.
//!
//! A page value fills one property at most, and a value whose copy the
//! database already shows is not copied again. Original values stay in the
//! page (hidden when nothing shows them), so moving back restores them.
//! Missing options are created in the database.

use std::collections::HashSet;
use std::mem::discriminant;

use super::conversion::convert;
use super::names::same_name;
use super::page_properties_values::property_snapshot;
use super::{DataSource, PagePropertiesValues, PageProperty, Property, PropertyType};
use crate::ids::PropertyId;

impl DataSource {
    /// Matches the values of a page that enters this database to its
    /// properties: afterwards, the database shows every value it could
    /// recognize. Missing options are created in the database. Nothing is
    /// ever removed from the page.
    pub fn adopt(&mut self, page: &mut PagePropertiesValues) {
        let mut used_values: HashSet<PropertyId> = HashSet::new();
        let mut filled_properties: HashSet<PropertyId> = HashSet::new();

        // A value whose copy this database already shows was matched before
        // (the page is coming back): it must not be copied a second time.
        for page_property in page.entries() {
            if let Some(source) = page_property.copied_from
                && self.is_visible(page_property)
            {
                used_values.insert(source);
            }
        }

        // First pass: values of the same type.
        for property_index in 0..self.properties.len() {
            let property = &self.properties[property_index];
            if !property.kind.stores_value() {
                continue;
            }
            let chosen = most_recent(page, property, &used_values, |candidate| {
                same_type(&candidate.property.kind, &property.kind)
            });
            if let Some(chosen) = chosen
                && self.fill(property_index, &chosen, page)
            {
                let filled = self.properties[property_index].id;
                used_values.insert(chosen.property.id);
                used_values.insert(filled);
                filled_properties.insert(filled);
            }
        }

        // Second pass: values of another type, converted when possible.
        for property_index in 0..self.properties.len() {
            let property = &self.properties[property_index];
            if !property.kind.stores_value() || filled_properties.contains(&property.id) {
                continue;
            }
            let mut candidates = candidates(page, property, &used_values);
            candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.edit_order));
            for candidate in candidates {
                if self.fill(property_index, &candidate, page) {
                    let filled = self.properties[property_index].id;
                    used_values.insert(candidate.property.id);
                    used_values.insert(filled);
                    filled_properties.insert(filled);
                    break;
                }
            }
        }
    }

    /// Stores `chosen` (converted if needed) as the value of the property at
    /// `property_index`. Returns `false`, changing nothing, if the value
    /// can't be converted to the property's type.
    fn fill(
        &mut self,
        property_index: usize,
        chosen: &PageProperty,
        page: &mut PagePropertiesValues,
    ) -> bool {
        let Some(converted) = convert(
            &chosen.value,
            &chosen.property,
            &mut self.properties[property_index].kind,
        ) else {
            return false;
        };
        let property = &self.properties[property_index];
        let snapshot = property_snapshot(property, &converted);
        let copied_from = if chosen.property.id == property.id {
            chosen.copied_from
        } else {
            Some(chosen.property.id)
        };
        page.put(snapshot, converted, chosen.edit_order, copied_from);
        true
    }
}

/// The page's values that could fill `property`: same id or same name, not
/// already used for another property.
fn candidates(
    page: &PagePropertiesValues,
    property: &Property,
    used_values: &HashSet<PropertyId>,
) -> Vec<PageProperty> {
    page.entries()
        .iter()
        .filter(|entry| !used_values.contains(&entry.property.id))
        .filter(|entry| {
            entry.property.id == property.id || same_name(&entry.property.name, &property.name)
        })
        .cloned()
        .collect()
}

/// The most recently edited candidate for `property` that passes `keep`.
fn most_recent(
    page: &PagePropertiesValues,
    property: &Property,
    used_values: &HashSet<PropertyId>,
    keep: impl Fn(&PageProperty) -> bool,
) -> Option<PageProperty> {
    candidates(page, property, used_values)
        .into_iter()
        .filter(|candidate| keep(candidate))
        .max_by_key(|candidate| candidate.edit_order)
}

/// Whether two property types are the same type, whatever their settings
/// (two number properties with different formats are the same type).
fn same_type(first: &PropertyType, second: &PropertyType) -> bool {
    discriminant(first) == discriminant(second)
}
