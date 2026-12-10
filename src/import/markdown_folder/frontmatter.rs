//! The properties at the top of a note, between two `---` lines: the flat
//! YAML the notes apps write (`name: value`, and lists). Anything richer is
//! kept as it is, to be shown as code rather than guessed.

/// The properties of a note.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum Frontmatter {
    /// The note has none.
    #[default]
    None,
    /// Each name with its values (one, or a list; none when left blank).
    Properties(Vec<(String, Vec<String>)>),
    /// Properties this reader doesn't understand, as written.
    Raw(String),
}

impl Frontmatter {
    /// The other names the note gives itself.
    pub fn aliases(&self) -> Vec<String> {
        match self {
            Frontmatter::Properties(properties) => properties
                .iter()
                .filter(|(name, _)| name == "aliases" || name == "alias")
                .flat_map(|(_, values)| values.iter().cloned())
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Splits a note into its properties and the rest of its text.
pub(super) fn split(note: &str) -> (Frontmatter, &str) {
    let note = note.strip_prefix('\u{feff}').unwrap_or(note);
    let mut lines = note.split_inclusive('\n');
    let Some(first) = lines.next().filter(|line| line.trim_end() == "---") else {
        return (Frontmatter::None, note);
    };
    let mut end = first.len();
    for line in lines {
        if line.trim_end() == "---" {
            let source = &note[first.len()..end];
            return (read(source), &note[end + line.len()..]);
        }
        end += line.len();
    }
    // Never closed: it is text.
    (Frontmatter::None, note)
}

/// Reads the lines between the two `---`.
fn read(source: &str) -> Frontmatter {
    let mut properties: Vec<(String, Vec<String>)> = Vec::new();
    for line in source.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let raw = || Frontmatter::Raw(source.trim_end().to_string());
        if let Some(item) = line.trim_start().strip_prefix('-') {
            let Some((_, values)) = properties.last_mut() else {
                return raw();
            };
            let Some(value) = scalar(item) else {
                return raw();
            };
            values.extend(Some(value).filter(|value| !value.is_empty()));
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return raw();
        }
        let Some((name, written)) = line.split_once(':') else {
            return raw();
        };
        let written = written.trim();
        let values = if let Some(list) = written
            .strip_prefix('[')
            .filter(|_| !written.starts_with("[["))
        {
            let Some(list) = list.strip_suffix(']') else {
                return raw();
            };
            list.split(',')
                .filter_map(scalar)
                .filter(|value| !value.is_empty())
                .collect()
        } else {
            let Some(value) = scalar(written) else {
                return raw();
            };
            Some(value)
                .filter(|value| !value.is_empty())
                .into_iter()
                .collect()
        };
        properties.push((name.trim().to_string(), values));
    }
    Frontmatter::Properties(properties)
}

/// One value, without its quotes; `None` for what isn't a simple value.
fn scalar(written: &str) -> Option<String> {
    let written = written.trim();
    for quote in ['"', '\''] {
        if let Some(inside) = written.strip_prefix(quote) {
            let inside = inside.strip_suffix(quote)?;
            return Some(inside.replace("\\\"", "\"").replace("''", "'"));
        }
    }
    let structured = written.starts_with(['{', '|', '>', '&', '*']);
    (!structured).then(|| written.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property(name: &str, values: &[&str]) -> (String, Vec<String>) {
        (
            name.to_string(),
            values.iter().map(ToString::to_string).collect(),
        )
    }

    #[test]
    fn simple_values_and_lists_are_read() {
        let (read, rest) = split(
            "---\nauthor: George\nempty:\nlink: \"[[A]]\"\ntags:\n  - a\n  - b\naliases: [x, 'y']\n---\nText",
        );
        assert_eq!(
            read,
            Frontmatter::Properties(vec![
                property("author", &["George"]),
                property("empty", &[]),
                property("link", &["[[A]]"]),
                property("tags", &["a", "b"]),
                property("aliases", &["x", "y"]),
            ])
        );
        assert_eq!(rest, "Text");
        assert_eq!(read.aliases(), ["x", "y"]);
    }

    #[test]
    fn nested_or_broken_properties_are_kept_as_written() {
        for source in ["parent:\n  child: 1", "title: \"open", "{\n \"a\": 1\n}"] {
            let note = format!("---\n{source}\n---\n");
            assert_eq!(split(&note).0, Frontmatter::Raw(source.to_string()));
        }
    }

    #[test]
    fn an_unclosed_frontmatter_is_text() {
        assert_eq!(split("---\nText"), (Frontmatter::None, "---\nText"));
    }
}
