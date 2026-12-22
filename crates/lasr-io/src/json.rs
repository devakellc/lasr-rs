//! A view of a JSON text that allocates nothing: serde_json checks the whole
//! text once, then values are found in it by position and only those that a
//! caller asks for are decoded.
//!
//! A tree of the values (`serde_json::Value`) holds some 16 to 50 times the
//! text of arrays of small values, which a hostile file is free to be made of
//! (EN-42). Here what is not asked for costs a pass over its bytes.

use serde_json::value::RawValue;

/// One JSON value of a text that serde_json found valid, without the
/// whitespace around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Json<'a>(&'a str);

impl<'a> Json<'a> {
    /// Checks a text and gives its value. A byte-order mark is passed over,
    /// as lasR's JSON parser passes over it. The error says where the text is
    /// wrong and quotes none of it (IO-4).
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes)
            .map_err(|e| format!("it is not UTF-8 text at byte {}", e.valid_up_to()))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        serde_json::from_str::<&RawValue>(text)
            .map(|raw| Self(raw.get().trim_ascii()))
            .map_err(|e| format!("it is not JSON: {e}"))
    }

    /// The text of the value, as the file writes it.
    pub(crate) fn raw(self) -> &'a str {
        self.0
    }

    /// Whether the value is `null`.
    fn is_null(self) -> bool {
        self.0 == "null"
    }

    /// The elements of an array; `None` when the value is not one.
    pub(crate) fn elements(self) -> Option<impl Iterator<Item = Json<'a>>> {
        let mut rest = self.0.strip_prefix('[')?;
        Some(std::iter::from_fn(move || next_value(&mut rest)))
    }

    /// The values of the members of an object that have these names, `None`
    /// for one that is absent or `null`. Of members of one name the last
    /// counts, as in lasR's parser. `None` when the value is not an object.
    pub(crate) fn members<const N: usize>(self, names: [&str; N]) -> Option<[Option<Self>; N]> {
        let mut found = [None; N];
        for (key, value) in self.all_members()? {
            for (name, slot) in names.iter().zip(&mut found) {
                if key.is_text(name) {
                    *slot = Some(value).filter(|v| !v.is_null());
                }
            }
        }
        Some(found)
    }

    /// Every member of an object, its name as a JSON string.
    pub(crate) fn all_members(self) -> Option<impl Iterator<Item = (Json<'a>, Json<'a>)>> {
        let mut rest = self.0.strip_prefix('{')?;
        Some(std::iter::from_fn(move || {
            Some((next_value(&mut rest)?, next_value(&mut rest)?))
        }))
    }

    /// Whether the value is this string.
    pub(crate) fn is_text(self, text: &str) -> bool {
        match self.0.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            Some(raw) if !raw.contains('\\') => raw == text,
            Some(_) => self.text().is_some_and(|t| t == text),
            None => false,
        }
    }

    /// The string the value is; `None` when it is not one.
    pub(crate) fn text(self) -> Option<String> {
        serde_json::from_str(self.0).ok()
    }

    /// The boolean the value is.
    pub(crate) fn boolean(self) -> Option<bool> {
        serde_json::from_str(self.0).ok()
    }

    /// The number the value is, when an `f64` holds it.
    pub(crate) fn number(self) -> Option<f64> {
        serde_json::from_str(self.0).ok()
    }

    /// The whole number from 0 the value is, also written `113.0` or `1e6`
    /// up to 2^53, beyond which an `f64` no longer tells whole numbers apart.
    pub(crate) fn whole(self) -> Option<u64> {
        serde_json::from_str(self.0).ok().or_else(|| {
            self.number()
                .filter(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_992.0).contains(n))
                // Exact: a whole number that both types hold.
                .map(|n| n as u64)
        })
    }
}

/// Takes the next value from the inside of an array or an object, passing
/// over what separates values; `None` at its end.
fn next_value<'a>(rest: &mut &'a str) -> Option<Json<'a>> {
    let text = rest.trim_start_matches([' ', '\t', '\r', '\n', ',', ':']);
    let end = value_end(text.as_bytes())?;
    let (value, after) = text.split_at_checked(end)?;
    *rest = after;
    Some(Json(value))
}

/// The length of the value that starts `bytes`; `None` where none starts.
fn value_end(bytes: &[u8]) -> Option<usize> {
    match bytes.first()? {
        b']' | b'}' => None,
        b'"' => string_end(bytes, 0),
        b'[' | b'{' => {
            let mut depth = 0usize;
            let mut at = 0;
            loop {
                match bytes.get(at)? {
                    b'"' => {
                        at = string_end(bytes, at)?;
                        continue;
                    }
                    b'[' | b'{' => depth += 1,
                    b']' | b'}' => depth -= 1,
                    _ => {}
                }
                at += 1;
                if depth == 0 {
                    return Some(at);
                }
            }
        }
        _ => Some(
            bytes
                .iter()
                .position(|b| matches!(b, b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n'))
                .unwrap_or(bytes.len()),
        ),
    }
}

/// The position after the string whose opening quote is at `at`.
fn string_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut at = at + 1;
    loop {
        match bytes.get(at)? {
            b'"' => return Some(at + 1),
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Json<'_> {
        Json::parse(text.as_bytes()).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn values_are_found_where_serde_json_finds_them() {
        let text = " {\"a\" : [1, \"]},\\\"\" ,{\"b\":[[],{}]}, -2.5e1 ],\n \"\\u0062\":null , \
                    \"c}\":{\"d\":\"\\\\\"},\"e\":true} ";
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        let members: Vec<(String, serde_json::Value)> = json(text)
            .all_members()
            .unwrap()
            .map(|(k, v)| (k.text().unwrap(), serde_json::from_str(v.0).unwrap()))
            .collect();
        assert_eq!(members.len(), 4);
        for (name, found) in members {
            assert_eq!(value[&name], found, "{name}");
        }
        let [a, b, c] = json(text).members(["a", "b", "c}"]).unwrap();
        let elements: Vec<serde_json::Value> = a
            .unwrap()
            .elements()
            .unwrap()
            .map(|v| serde_json::from_str(v.0).unwrap())
            .collect();
        assert_eq!(serde_json::Value::from(elements), value["a"]);
        assert_eq!(b, None, "null is absent");
        assert_eq!(c.unwrap().members(["d"]).unwrap()[0].unwrap().0, "\"\\\\\"");
        assert_eq!(json("[ ]").elements().unwrap().count(), 0);
        assert_eq!(json("{ }").all_members().unwrap().count(), 0);
        assert!(json("[]").all_members().is_none());
        assert!(json("{}").elements().is_none());
    }

    #[test]
    fn the_last_member_of_a_name_counts_however_it_is_escaped() {
        let [a] = json(r#"{"a":1,"\u0061":2,"b":3}"#).members(["a"]).unwrap();
        assert_eq!(a.unwrap().whole(), Some(2));
        // `null` too: the member is then absent.
        let [a] = json(r#"{"a":1,"a":null}"#).members(["a"]).unwrap();
        assert_eq!(a, None);
    }

    #[test]
    fn whole_numbers() {
        for (text, expected) in [
            ("0", Some(0)),
            ("18446744073709551615", Some(u64::MAX)),
            ("18446744073709551616", None),
            ("113.0", Some(113)),
            ("1e6", Some(1_000_000)),
            ("9007199254740992.0", Some(1 << 53)),
            ("1e17", None),
            ("1.5", None),
            ("-1", None),
            ("\"1\"", None),
            ("true", None),
        ] {
            assert_eq!(json(text).whole(), expected, "{text}");
        }
    }

    #[test]
    fn malformed_texts_are_errors_that_quote_nothing() {
        for text in [
            "",
            "{",
            "[1,]",
            "{\"a\":1}x",
            "\"secret",
            "[1e]",
            "nul",
            "{a:1}",
        ] {
            let message = Json::parse(text.as_bytes()).unwrap_err();
            assert!(message.starts_with("it is not JSON"), "{message}");
            assert!(!message.contains("secret"), "{message}");
        }
        assert_eq!(
            Json::parse(b"{\"a\":\"\xff\"}").unwrap_err(),
            "it is not UTF-8 text at byte 6"
        );
        assert!(Json::parse(b"\xef\xbb\xbf{}").is_ok());
    }
}
