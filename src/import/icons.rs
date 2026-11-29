//! The icons of imported pages (ADR 0024, step 4): another app's own
//! symbols matched to the closest symbol of Atelier's set.
//!
//! An exported symbol is named after what it shows, then its colour
//! (`iterate_blue`, `calendar_gray`). The colour is dropped (Atelier's
//! symbols take the text's colour); the name is looked up in a table of
//! words, the most precise first, each giving one of Atelier's symbols.
//! A name the table doesn't know gives no symbol: the writer leaves the
//! icon out and says so.

/// The colours that end an exported symbol's name.
const COLOURS: &[&str] = &[
    "gray",
    "lightgray",
    "grey",
    "brown",
    "orange",
    "yellow",
    "green",
    "blue",
    "purple",
    "pink",
    "red",
];

/// Words of exported symbols' names, and the closest symbol of Atelier's
/// set. Checked in order: the first word found in the name wins, so more
/// precise words come first ("calendar" before "date"). Every symbol here
/// must exist in the apps' set; the desktop app's tests check it through
/// [`IMPORT_SYMBOLS`].
const MATCHES: &[(&str, &str)] = &[
    // Time
    ("calendar", "time"),
    ("clock", "time"),
    ("alarm", "time"),
    ("timer", "time"),
    ("hourglass", "time"),
    ("iterate", "layers"),
    ("repeat", "layers"),
    ("history", "time"),
    // Writing and documents
    ("document", "document"),
    ("page", "document"),
    ("note", "document"),
    ("drafts", "document"),
    ("pencil", "brush"),
    ("compose", "brush"),
    ("book", "book"),
    ("library", "book"),
    ("bookmark", "bookmark"),
    ("folder", "folder"),
    ("archive", "file-tray"),
    ("inbox", "file-tray"),
    ("tray", "file-tray"),
    ("clipboard", "copy"),
    ("copy", "copy"),
    ("checklist", "checkbox"),
    ("checkmark", "checkbox"),
    ("check", "checkbox"),
    ("todo", "checkbox"),
    ("list", "layers"),
    ("table", "grid"),
    ("grid", "grid"),
    ("database", "layers"),
    ("layers", "layers"),
    ("stack", "layers"),
    // People and talking
    ("groups", "people"),
    ("group", "people"),
    ("people", "people"),
    ("user", "people"),
    ("person", "people"),
    ("team", "people"),
    ("mail", "mail"),
    ("envelope", "mail"),
    ("chat", "chatbubbles"),
    ("comment", "chatbubbles"),
    ("message", "chatbubbles"),
    ("phone", "call"),
    ("call", "call"),
    ("megaphone", "megaphone"),
    ("announcement", "megaphone"),
    ("bell", "notifications"),
    ("notification", "notifications"),
    // Work and study
    ("briefcase", "briefcase"),
    ("work", "briefcase"),
    ("graduate", "school"),
    ("school", "school"),
    ("education", "school"),
    ("chart", "stats-chart"),
    ("graph", "stats-chart"),
    ("stats", "stats-chart"),
    ("analytics", "stats-chart"),
    ("target", "flag"),
    ("goal", "flag"),
    ("flag", "flag"),
    ("trophy", "star"),
    ("star", "star"),
    ("sparkle", "sparkles"),
    ("magic", "sparkles"),
    ("idea", "flash"),
    ("lightbulb", "flash"),
    ("light-bulb", "flash"),
    ("lightning", "flash"),
    ("bolt", "flash"),
    ("flash", "flash"),
    ("rocket", "rocket"),
    ("launch", "rocket"),
    ("fire", "flame"),
    ("flame", "flame"),
    ("heart", "heart"),
    ("love", "heart"),
    // Code and tools
    ("code", "code"),
    ("terminal", "terminal"),
    ("command", "terminal"),
    ("bug", "bug"),
    ("hammer", "build"),
    ("wrench", "build"),
    ("tool", "build"),
    ("gear", "construct"),
    ("settings", "construct"),
    ("cog", "construct"),
    ("puzzle", "extension-puzzle"),
    ("extension", "extension-puzzle"),
    ("flask", "flask"),
    ("science", "flask"),
    ("label", "ticket"),
    ("lab", "flask"),
    ("key", "key"),
    ("password", "key"),
    ("lock", "lock-closed"),
    ("security", "lock-closed"),
    ("eye", "eye"),
    ("view", "eye"),
    ("search", "eye"),
    // Places and travel
    ("globe", "globe"),
    ("earth", "globe"),
    ("world", "globe"),
    ("planet", "planet"),
    ("map", "map"),
    ("pin", "location"),
    ("location", "location"),
    ("compass", "navigate"),
    ("navigation", "navigate"),
    ("airplane", "airplane"),
    ("plane", "airplane"),
    ("travel", "airplane"),
    ("home", "bed"),
    ("house", "bed"),
    ("bed", "bed"),
    // Media and arts
    ("image", "image"),
    ("photo", "image"),
    ("picture", "image"),
    ("camera", "image"),
    ("video", "videocam"),
    ("film", "videocam"),
    ("movie", "videocam"),
    ("music", "musical-notes"),
    ("headphones", "musical-notes"),
    ("microphone", "volume-high"),
    ("podcast", "volume-high"),
    ("speaker", "volume-high"),
    ("palette", "color-palette"),
    ("paint", "brush"),
    ("brush", "brush"),
    ("design", "color-palette"),
    ("game", "game-controller"),
    ("controller", "game-controller"),
    // Money and shopping
    ("wallet", "wallet"),
    ("credit-card", "card"),
    ("card", "card"),
    ("money", "cash"),
    ("dollar", "cash"),
    ("currency", "cash"),
    ("cash", "cash"),
    ("bank", "cash"),
    ("receipt", "ticket"),
    ("ticket", "ticket"),
    ("tag", "ticket"),
    ("gift", "gift"),
    ("shirt", "shirt"),
    ("shopping", "basket"),
    ("cart", "basket"),
    ("basket", "basket"),
    // Food, nature, weather
    ("coffee", "cafe"),
    ("cafe", "cafe"),
    ("food", "restaurant"),
    ("restaurant", "restaurant"),
    ("utensils", "restaurant"),
    ("pizza", "pizza"),
    ("burger", "fast-food"),
    ("ice-cream", "ice-cream"),
    ("egg", "egg"),
    ("fish", "fish"),
    ("paw", "paw"),
    ("pet", "paw"),
    ("animal", "paw"),
    ("leaf", "leaf"),
    ("plant", "leaf"),
    ("tree", "leaf"),
    ("flower", "leaf"),
    ("water", "water"),
    ("drop", "water"),
    ("cloud", "cloud"),
    ("weather", "cloud"),
    ("sun", "sunny"),
    ("moon", "moon"),
    ("night", "moon"),
    ("sleep", "bed"),
    // Sport and health
    ("dumbbell", "barbell"),
    ("barbell", "barbell"),
    ("fitness", "barbell"),
    ("gym", "barbell"),
    ("football", "american-football"),
    ("baseball", "baseball"),
    ("basketball", "basket"),
    // Warnings
    ("warning", "warning"),
    ("alert", "warning"),
    ("exclamation", "warning"),
    ("skull", "skull"),
    ("trash", "trash"),
    ("delete", "trash"),
    ("bin", "trash"),
    // Shapes
    ("square", "square"),
    ("triangle", "triangle"),
    ("circle", "ellipse"),
    ("shapes", "shapes"),
];

/// Every symbol of Atelier's set an import can give: the apps check they
/// have each.
pub const IMPORT_SYMBOLS: &[&str] = &[
    "airplane",
    "american-football",
    "barbell",
    "baseball",
    "basket",
    "bed",
    "book",
    "bookmark",
    "brush",
    "bug",
    "build",
    "cafe",
    "call",
    "card",
    "cash",
    "chatbubbles",
    "checkbox",
    "cloud",
    "code",
    "color-palette",
    "construct",
    "copy",
    "document",
    "egg",
    "ellipse",
    "extension-puzzle",
    "eye",
    "fast-food",
    "file-tray",
    "fish",
    "flag",
    "flame",
    "flash",
    "flask",
    "folder",
    "game-controller",
    "gift",
    "globe",
    "grid",
    "heart",
    "ice-cream",
    "image",
    "key",
    "layers",
    "leaf",
    "location",
    "lock-closed",
    "mail",
    "map",
    "megaphone",
    "moon",
    "musical-notes",
    "navigate",
    "notifications",
    "paw",
    "people",
    "pizza",
    "planet",
    "restaurant",
    "rocket",
    "school",
    "shapes",
    "shirt",
    "skull",
    "sparkles",
    "square",
    "star",
    "stats-chart",
    "sunny",
    "terminal",
    "ticket",
    "time",
    "trash",
    "triangle",
    "videocam",
    "volume-high",
    "wallet",
    "warning",
    "water",
    "briefcase",
];

/// The closest symbol of Atelier's set to an exported symbol named
/// `name` (`iterate_blue`), `None` when nothing comes close.
pub fn closest_symbol(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    let without_colour = match name.rsplit_once('_') {
        Some((shown, colour)) if COLOURS.contains(&colour) => shown,
        _ => name.as_str(),
    };
    // `chart-bar`, `chart_line`: one way of writing the words.
    let shown = without_colour.replace('_', "-");
    MATCHES
        .iter()
        .find(|(word, _)| shown.contains(word))
        .map(|(_, symbol)| *symbol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_symbols_become_the_closest_atelier_symbol() {
        assert_eq!(closest_symbol("iterate_blue"), Some("layers"));
        assert_eq!(closest_symbol("groups_blue"), Some("people"));
        assert_eq!(closest_symbol("calendar_gray"), Some("time"));
        assert_eq!(closest_symbol("chart-bar_green"), Some("stats-chart"));
        assert_eq!(closest_symbol("Rocket_Red"), Some("rocket"));
        assert_eq!(closest_symbol("something_unknown"), None);
    }

    #[test]
    fn every_match_gives_a_symbol_the_apps_are_told_about() {
        for (word, symbol) in MATCHES {
            assert!(
                IMPORT_SYMBOLS.contains(symbol),
                "{word} gives {symbol}, missing from IMPORT_SYMBOLS"
            );
        }
        for symbol in IMPORT_SYMBOLS {
            assert!(
                MATCHES.iter().any(|(_, matched)| matched == symbol),
                "{symbol} is never given"
            );
        }
    }
}
