//! Text that comes from a file or a name, made safe to show on a terminal.

use std::borrow::Cow;
use std::fmt::Write;

/// The text with its control characters written as escapes (`\u{1b}`, `\n`):
/// the user ID of a record, the name of an extra-bytes attribute, a WKT and a
/// file name are chosen by whoever made the file, and could act on the
/// terminal that shows them, add a line to a report, or, with a character
/// that changes the direction of the text, pass for another name.
pub fn printable(text: &str) -> Cow<'_, str> {
    if !text.chars().any(acts) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        if acts(c) {
            // Writing to a String does not fail.
            let _ = write!(shown, "{}", c.escape_default());
        } else {
            shown.push(c);
        }
    }
    Cow::Owned(shown)
}

/// A JSON text with the same characters as `\uXXXX`, which a parser reads as
/// the characters themselves: JSON asks to escape those below U+0020 only, and
/// serde_json escapes no other. Outside strings a JSON text is ASCII, whose
/// line ends stay.
pub(crate) fn printable_json(json: String) -> String {
    let hidden = |c: char| c > '\u{1f}' && acts(c);
    if !json.chars().any(hidden) {
        return json;
    }
    let mut shown = String::with_capacity(json.len());
    for c in json.chars() {
        if hidden(c) {
            // All of them are below U+10000: one escape each.
            let _ = write!(shown, "\\u{:04x}", u32::from(c));
        } else {
            shown.push(c);
        }
    }
    shown
}

/// Whether a character acts rather than shows: a control character, a line or
/// paragraph separator, or one of Unicode's `Bidi_Control`.
fn acts(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

#[cfg(test)]
mod tests {
    use super::{printable, printable_json};

    /// Unicode's `Bidi_Control`, one by one.
    const BIDI: [char; 12] = [
        '\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
        '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    ];

    /// Every character that acts, in both forms, and neighbours that do not.
    #[test]
    fn every_character_that_acts_is_escaped() {
        let control = (0..0x20).chain(0x7f..0xa0).chain([0x2028, 0x2029]);
        for c in control.filter_map(char::from_u32).chain(BIDI) {
            let shown = printable(&c.to_string()).into_owned();
            assert!(
                shown.is_ascii() && shown.starts_with('\\'),
                "{c:?}: {shown}"
            );
            let json = printable_json(serde_json::json!({ "a": c }).to_string());
            assert!(
                json.bytes().all(|b| (0x20..0x7f).contains(&b)),
                "{c:?}: {json}"
            );
            let read: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(read["a"], c.to_string());
        }
        for c in [
            ' ', '~', '\u{a0}', '\u{200d}', '\u{2027}', '\u{202f}', '\u{2065}', '\u{206a}',
        ] {
            assert_eq!(printable(&c.to_string()), c.to_string());
            assert_eq!(printable_json(c.to_string()), c.to_string());
        }
        // The line ends of an indented text stay.
        let text = "{\n  \"a\": 1\n}";
        assert_eq!(printable_json(text.into()), text);
    }

    #[test]
    fn control_characters_are_escaped_and_the_rest_is_kept() {
        for kept in ["", "LASF_Projection", r"C:\data\a b.las", "Tôle – 測量"] {
            assert_eq!(printable(kept), kept);
        }
        assert_eq!(
            printable("a\u{1b}[31mb\nc\u{9b}d\u{202e}e\u{7f}"),
            "a\\u{1b}[31mb\\nc\\u{9b}d\\u{202e}e\\u{7f}"
        );
    }
}
