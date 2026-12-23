//! What a server sends in place of a tile or a page (IO-17, D163, D165): a
//! sign-in page with status 200 once a session has expired, an error in XML, or
//! nothing at all from a gateway in trouble. Such an answer says nothing of the unit asked
//! for, whose data may well be there; one that begins as the unit does and is
//! damaged says that the unit is.

use super::ledger::EptUnit;

/// What the bytes received for a unit are when they do not begin as one, for
/// the message of an error; `None` when they do. The text shows none of the
/// bytes: who sends them is not known, nor what they hold (IO-4).
///
/// A tile begins with `LASF`, all four bytes of it. A page begins with the
/// `{` of a JSON object, after a byte-order mark and white space that its
/// parser passes over too ([`Json::parse`](crate::json::Json::parse)): any
/// other JSON is no page.
pub(super) fn foreign(unit: EptUnit, bytes: &[u8]) -> Option<String> {
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let blank = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let first = text.iter().find(|b| !blank(b));
    let (begins, is) = match unit {
        EptUnit::Tile => (
            bytes.starts_with(b"LASF"),
            "no LAS or LAZ file, which begins with \"LASF\"",
        ),
        EptUnit::Page => (
            first == Some(&b'{'),
            "no page of an EPT hierarchy, which is a JSON object and begins with \"{\"",
        ),
    };
    if begins {
        return None;
    }
    const MESSAGE: &str = "it may be a sign-in page, which some servers send so once a session \
                           has expired, or an error message";
    let length = match bytes.len() {
        1 => "1 byte".to_owned(),
        length => format!("{length} bytes"),
    };
    let (came, may) = match first {
        None if bytes.is_empty() => (
            "nothing, 0 bytes".to_owned(),
            "the server, or a gateway before it, may be in trouble, or the file is empty there",
        ),
        Some(b'<') => (format!("a page of HTML or XML of {length}"), MESSAGE),
        _ if bytes.starts_with(b"\x1f\x8b") => (
            format!("{length} compressed with gzip"),
            "the file may be stored so, which is not read",
        ),
        _ => (format!("something else, of {length}"), MESSAGE),
    };
    Some(format!(
        "the server answered as if it sent the file, and what came is {is}, but {came}; {may}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the line is, for both kinds of unit.
    #[test]
    fn a_unit_is_told_by_how_it_begins() {
        let long_blank = [b" \r\n\t".repeat(1000), b"{".to_vec()].concat();
        for (bytes, tile, page) in [
            (&b"LASF"[..], true, false),
            (b"LASF\x00\x01 and what makes no sense", true, false),
            // Not the four bytes, or not first.
            (b"", false, false),
            (b"L", false, false),
            (b"LAS", false, false),
            (b"lasf", false, false),
            (b" LASF", false, false),
            (b"\xef\xbb\xbfLASF", false, false),
            (b"{", false, true),
            (b"{\"0-0-0-0\":1}", false, true),
            // Damaged from the second byte on, or of another meaning.
            (b"{\xff", false, true),
            (b"{\"error\":\"session expired\"}", false, true),
            (b" \t\r\n{}", false, true),
            (&long_blank, false, true),
            (b"\xef\xbb\xbf{}", false, true),
            (b"\xef\xbb\xbf\n {}", false, true),
            // JSON takes no mark after white space, no second one, and no
            // other white space.
            (b" \xef\xbb\xbf{}", false, false),
            (b"\xef\xbb\xbf\xef\xbb\xbf{}", false, false),
            (b"\x0c{}", false, false),
            (b"\0{}", false, false),
            // UTF-16.
            (b"\xff\xfe{\0}\0", false, false),
            (b"\xef\xbb\xbf", false, false),
            (b" \n", false, false),
            // JSON, and no object.
            (b"[]", false, false),
            (b"[{\"0-0-0-0\":1}]", false, false),
            (b"\"{}\"", false, false),
            (b"12", false, false),
            (b"null", false, false),
            (b"<!DOCTYPE html><html>{}</html>", false, false),
            (b"\x1f\x8b\x08\0", false, false),
        ] {
            let begins = |unit| foreign(unit, bytes).is_none();
            assert_eq!(begins(EptUnit::Tile), tile, "{bytes:?}");
            assert_eq!(begins(EptUnit::Page), page, "{bytes:?}");
        }
    }

    /// Every text that the parser of pages takes for an object begins as one.
    #[test]
    fn a_page_that_is_read_begins_as_one() {
        for mark in ["", "\u{feff}"] {
            for blank in ["", " ", "\n", "\r\n\t ", "\u{c}", "\u{a0}"] {
                let text = format!("{mark}{blank}{{}}{blank}");
                if crate::json::Json::parse(text.as_bytes()).is_ok() {
                    assert_eq!(foreign(EptUnit::Page, text.as_bytes()), None, "{text:?}");
                }
            }
        }
    }

    #[test]
    fn the_message_says_what_came_and_shows_none_of_it() {
        for (bytes, words) in [
            (&b""[..], ["nothing, 0 bytes", "in trouble"]),
            (
                b"\n<html>S3CR3T</html>",
                ["HTML or XML of 20 bytes", "a sign-in page"],
            ),
            (
                b"\x1f\x8bS3CR3T",
                ["8 bytes compressed with gzip", "stored so"],
            ),
            (
                b"[\"S3CR3T\"]",
                ["something else, of 10 bytes", "an error message"],
            ),
        ] {
            for (unit, what) in [
                (EptUnit::Tile, "no LAS or LAZ file"),
                (EptUnit::Page, "no page of an EPT hierarchy"),
            ] {
                let text = foreign(unit, bytes).unwrap();
                for part in [what, words[0], words[1]] {
                    assert!(text.contains(part), "{part}: {text}");
                }
                assert!(!text.contains("S3CR3T"), "{text}");
            }
        }
    }
}
