//! Comparing property and option names the way people read them.
//!
//! A page entering a database is matched to its properties by name (ADR
//! 0008): "État", "etat" and " ETAT " are the same property. Case, spaces
//! around the name and accents are ignored; everything else counts.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// The form of a text used to compare it the way people read it: trimmed,
/// lowercase, without accents. Accents are removed by splitting each
/// accented letter into its base letter and its accent (Unicode
/// decomposition), then dropping the accents: "É" becomes "E" + "´", then
/// "e". The apps' searches use it too.
///
/// ```
/// assert_eq!(atelier_core::comparable_text(" Été "), "ete");
/// ```
pub fn comparable_text(name: &str) -> String {
    name.trim()
        .nfd()
        .filter(|character| !is_combining_mark(*character))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether two names are the same once case, surrounding spaces and accents
/// are ignored.
pub(crate) fn same_name(first: &str, second: &str) -> bool {
    comparable_text(first) == comparable_text(second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_spaces_and_accents_are_ignored() {
        assert!(same_name("État", "etat"));
        assert!(same_name(" ETAT ", "état"));
        assert!(same_name("Priorité", "PRIORITE"));
        assert!(same_name("Señor", "senor"));
        assert!(same_name("Ça", "ca"));
    }

    #[test]
    fn other_differences_count() {
        assert!(!same_name("État", "États"));
        assert!(!same_name("Due date", "Duedate"));
        assert!(!same_name("Score", "Scores"));
    }
}
