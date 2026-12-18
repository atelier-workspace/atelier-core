//! A database's values as HTML, drawn as the app draws them: options as
//! coloured chips, a checkbox as a box, web, mail and phone addresses as
//! links, numbers in their display format, dates as `<time>`.

use crate::database::{OptionColor, Property, PropertyType, PropertyValue, SelectOption};
use crate::ids::SelectOptionId;
use crate::page::is_openable_address;

use super::escape;
use crate::export::values::{ValueStyle, value_text};

/// A cell's value as HTML; empty for an empty cell (an empty checkbox is
/// an unticked box).
pub(super) fn value_html(property: &Property, value: Option<&PropertyValue>) -> String {
    let Some(value) = value else {
        return match property.kind {
            PropertyType::Checkbox => checkbox(false),
            _ => String::new(),
        };
    };
    match value {
        PropertyValue::Text(text) => escape(text).replace('\n', "<br>"),
        PropertyValue::Url(address) => web_link(address),
        PropertyValue::Email(address) => link(&format!("mailto:{address}"), address),
        PropertyValue::Phone(number) => {
            // Only the characters a phone dials: nothing else reaches the
            // address.
            let dialled: String = number
                .chars()
                .filter(|character| character.is_ascii_digit() || *character == '+')
                .collect();
            if dialled.is_empty() {
                escape(number)
            } else {
                link(&format!("tel:{dialled}"), number)
            }
        }
        PropertyValue::Number(_) => format!(
            "<span class=\"number\">{}</span>",
            escape(&value_text(property, Some(value), ValueStyle::Reading))
        ),
        PropertyValue::Select(option) => chip(&property.kind, *option, "chip"),
        PropertyValue::Status(option) => chip(&property.kind, *option, "chip status"),
        PropertyValue::MultiSelect(options) => {
            let chips: String = options
                .iter()
                .map(|option| chip(&property.kind, *option, "chip"))
                .collect();
            if chips.is_empty() {
                String::new()
            } else {
                format!("<span class=\"chips\">{chips}</span>")
            }
        }
        PropertyValue::Checkbox(checked) => checkbox(*checked),
        PropertyValue::Date { start, end, .. } => {
            let datetime = match end {
                Some(end) => format!("{start}/{end}"),
                None => start.to_string(),
            };
            format!(
                "<time datetime=\"{datetime}\">{}</time>",
                escape(&value_text(property, Some(value), ValueStyle::Reading))
            )
        }
    }
}

/// An option as a chip of its colour; nothing for an option that is gone.
fn chip(kind: &PropertyType, option: SelectOptionId, class: &str) -> String {
    match find_option(kind, option) {
        Some(found) => format!(
            "<span class=\"{class}{}\">{}</span>",
            option_class(found.color)
                .map(|colour| format!(" {colour}"))
                .unwrap_or_default(),
            escape(&found.name)
        ),
        None => String::new(),
    }
}

/// The option `option` of a select, multi-select or status property.
pub(super) fn find_option(kind: &PropertyType, option: SelectOptionId) -> Option<&SelectOption> {
    match kind {
        PropertyType::Select { options } | PropertyType::MultiSelect { options } => {
            options.iter().find(|candidate| candidate.id == option)
        }
        PropertyType::Status { options } => options
            .iter()
            .map(|status| &status.option)
            .find(|candidate| candidate.id == option),
        _ => None,
    }
}

/// The class giving an option its colour (see `style.css`); `None` for
/// the greys, which the chip's own style draws.
pub(super) fn option_class(colour: OptionColor) -> Option<&'static str> {
    match colour {
        OptionColor::Default | OptionColor::Gray => None,
        OptionColor::Brown => Some("opt-brown"),
        OptionColor::Orange => Some("opt-orange"),
        OptionColor::Yellow => Some("opt-yellow"),
        OptionColor::Green => Some("opt-green"),
        OptionColor::Blue => Some("opt-blue"),
        OptionColor::Purple => Some("opt-purple"),
        OptionColor::Pink => Some("opt-pink"),
        OptionColor::Red => Some("opt-red"),
    }
}

/// A ticked or unticked box that can't be changed.
fn checkbox(checked: bool) -> String {
    format!(
        "<input class=\"checkbox\" type=\"checkbox\" disabled{}>",
        if checked { " checked" } else { "" }
    )
}

/// A web address as a link, when it is one a browser opens safely;
/// otherwise its text.
fn web_link(address: &str) -> String {
    if is_openable_address(address) {
        link(address, address)
    } else {
        escape(address)
    }
}

/// A link to `target` reading `text`.
fn link(target: &str, text: &str) -> String {
    format!("<a href=\"{}\">{}</a>", escape(target), escape(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::CalendarDate;

    #[test]
    fn options_are_chips_of_their_colour() {
        let urgent = SelectOption::new("Urgent & soon", OptionColor::Red);
        let plain = SelectOption::new("Plain", OptionColor::Default);
        let ids = vec![urgent.id, plain.id];
        let tags = Property::new(
            "Tags",
            PropertyType::MultiSelect {
                options: vec![urgent, plain],
            },
        );
        assert_eq!(
            value_html(&tags, Some(&PropertyValue::MultiSelect(ids))),
            "<span class=\"chips\"><span class=\"chip opt-red\">Urgent &amp; soon</span><span class=\"chip\">Plain</span></span>"
        );
    }

    #[test]
    fn a_checkbox_is_a_box_even_when_empty() {
        let done = Property::new("Done", PropertyType::Checkbox);
        assert_eq!(
            value_html(&done, Some(&PropertyValue::Checkbox(true))),
            "<input class=\"checkbox\" type=\"checkbox\" disabled checked>"
        );
        assert_eq!(
            value_html(&done, None),
            "<input class=\"checkbox\" type=\"checkbox\" disabled>"
        );
    }

    #[test]
    fn addresses_are_links_that_run_nothing() {
        let url = Property::new("URL", PropertyType::Url);
        assert_eq!(
            value_html(
                &url,
                Some(&PropertyValue::Url("https://example.com".into()))
            ),
            "<a href=\"https://example.com\">https://example.com</a>"
        );
        assert_eq!(
            value_html(
                &url,
                Some(&PropertyValue::Url("javascript:alert(1)".into()))
            ),
            "javascript:alert(1)"
        );
        let email = Property::new("Email", PropertyType::Email);
        assert_eq!(
            value_html(
                &email,
                Some(&PropertyValue::Email("someone@example.com".into()))
            ),
            "<a href=\"mailto:someone@example.com\">someone@example.com</a>"
        );
        let phone = Property::new("Phone", PropertyType::Phone);
        assert_eq!(
            value_html(
                &phone,
                Some(&PropertyValue::Phone("+33 1 23 45 67 89".into()))
            ),
            "<a href=\"tel:+33123456789\">+33 1 23 45 67 89</a>"
        );
    }

    #[test]
    fn a_period_is_a_time_element() {
        let due = Property::new("Due", PropertyType::Date);
        let value = PropertyValue::Date {
            start: CalendarDate::new(2026, 12, 24).unwrap(),
            end: Some(CalendarDate::new(2026, 12, 28).unwrap()),
            reminder: None,
        };
        assert_eq!(
            value_html(&due, Some(&value)),
            "<time datetime=\"2026-12-24/2026-12-28\">2026-12-24 → 2026-12-28</time>"
        );
    }
}
