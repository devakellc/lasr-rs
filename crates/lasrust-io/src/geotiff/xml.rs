//! Text in the XML files that GDAL reads.

use std::borrow::Cow;

/// Adds `text` as the content of an element. GDAL's parser skips the spaces
/// before a text but not a space given by its number, and leaves the ends of
/// lines as they are. A character that XML cannot hold becomes a space.
pub(super) fn push(to: &mut String, text: &str) {
    let leading = text.len() - text.trim_start().len();
    for (i, c) in text.char_indices() {
        match c {
            '&' => to.push_str("&amp;"),
            '<' => to.push_str("&lt;"),
            '>' => to.push_str("&gt;"),
            '"' => to.push_str("&quot;"),
            ' ' | '\t' | '\n' | '\r' if i < leading || c == '\r' => {
                to.push_str(&format!("&#{};", u32::from(c)));
            }
            '\t' | '\n' => to.push(c),
            '\u{FFFE}' | '\u{FFFF}' => to.push(' '),
            c if c.is_control() => to.push(' '),
            c => to.push(c),
        }
    }
}

/// The text of a WKT, which a LAS file may hold in another encoding than
/// UTF-8: then each byte is the character of its number, as in Latin-1.
pub(crate) fn text(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => Cow::Owned(bytes.iter().map(|&b| char::from(b)).collect()),
    }
}
