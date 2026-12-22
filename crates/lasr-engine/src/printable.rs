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
    use super::printable;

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
