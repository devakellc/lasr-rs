//! What a server sends in place of the file asked for (IO-17, D163, D165, D171,
//! D172): a sign-in page with status 200 once a session has expired, an error in
//! XML or JSON, or nothing at all from a gateway in trouble. Such an answer says
//! nothing of the file, which may well be there; one that begins as the file
//! does and is damaged says that the file is.

use crate::json::Json;

/// What was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// A LAS or LAZ file, the tile of an EPT dataset among them.
    Las,
    /// A page of an EPT hierarchy.
    EptPage,
    /// The `ept.json` of a dataset.
    EptInfo,
}

/// What such an answer most often is.
const MESSAGE: &str = "it may be a sign-in page, which some servers send so once a session has \
                       expired, an error message, or a web page about the file, whose own URL is \
                       another";

/// What the bytes received from a server are when they do not begin as what
/// was asked for, for the message of an error; `None` when they do. `length` is
/// that of the whole answer, when it is known. The text shows none of the
/// bytes: who sends them is not known, nor what they hold (IO-4).
///
/// A LAS file begins with `LASF`, all four bytes of it. A page and an
/// `ept.json` begin with the `{` of a JSON object, after a byte-order mark and
/// white space that their parser passes over too ([`Json::parse`]): any other
/// JSON is neither.
pub(crate) fn foreign(asked: Asked, bytes: &[u8], length: Option<u64>) -> Option<String> {
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let blank = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let first = text.iter().find(|b| !blank(b));
    let (begins, is) = match asked {
        Asked::Las => (
            bytes.starts_with(b"LASF"),
            "no LAS or LAZ file, which begins with \"LASF\"",
        ),
        Asked::EptPage => (
            first == Some(&b'{'),
            "no page of an EPT hierarchy, which is a JSON object and begins with \"{\"",
        ),
        Asked::EptInfo => (
            first == Some(&b'{'),
            "no ept.json, which is a JSON object and begins with \"{\"",
        ),
    };
    if begins {
        return None;
    }
    let long = match length {
        Some(1) => ", 1 byte long".to_owned(),
        Some(length) => format!(", {length} bytes long"),
        None => String::new(),
    };
    let (came, may) = match first {
        None if bytes.is_empty() => (
            "nothing, 0 bytes".to_owned(),
            "the server, or a gateway before it, may be in trouble, or the file is empty there",
        ),
        Some(b'<') => (format!("a page of HTML or XML{long}"), MESSAGE),
        _ if bytes.starts_with(b"\x1f\x8b") => (
            format!("data compressed with gzip{long}"),
            "the file may be stored so, which is not read",
        ),
        _ => (format!("something else{long}"), MESSAGE),
    };
    Some(says(is, &came, may))
}

/// The same for a page of an EPT hierarchy that begins as one and cannot be
/// read: what it is when it is whole, a JSON object, and none of its members is
/// named like a node, such as `{"error": "session expired"}` (D171). `None` for
/// what is a damaged page: a text that is cut or is no JSON further on, and an
/// object with one member at least named like a node, whatever its value and
/// the others are. An object without members names no node either.
///
/// Asked only of a page that was refused: the root page may be empty (IO-44).
pub(crate) fn names_no_node(bytes: &[u8]) -> Option<String> {
    let mut members = Json::parse(bytes).ok()?.all_members()?;
    if members.any(|(name, _)| is_like_a_node(name.raw())) {
        return None;
    }
    Some(says(
        "no page of an EPT hierarchy, whose entries are named like nodes, D-X-Y-Z",
        &format!("a JSON object that names none, {} bytes long", bytes.len()),
        MESSAGE,
    ))
}

/// Whether a name, as the text writes it with its quotes, has the form of the
/// key of a node: four runs of digits with `-` between them. It may name none,
/// one deeper than an octree goes, for example: that is a damaged page.
fn is_like_a_node(name: &str) -> bool {
    let name = name.trim_matches('"');
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.split('-').count() == 4 && name.split('-').all(is_number)
}

fn says(is: &str, came: &str, may: &str) -> String {
    format!("the server answered as if it sent the file, and what came is {is}, but {came}; {may}")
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
            let begins = |asked| foreign(asked, bytes, Some(bytes.len() as u64)).is_none();
            assert_eq!(begins(Asked::Las), tile, "{bytes:?}");
            assert_eq!(begins(Asked::EptPage), page, "{bytes:?}");
            assert_eq!(begins(Asked::EptInfo), page, "{bytes:?}");
        }
    }

    /// Every text that the parser of pages takes for an object begins as one.
    #[test]
    fn a_page_that_is_read_begins_as_one() {
        for mark in ["", "\u{feff}"] {
            for blank in ["", " ", "\n", "\r\n\t ", "\u{c}", "\u{a0}"] {
                let text = format!("{mark}{blank}{{}}{blank}");
                if Json::parse(text.as_bytes()).is_ok() {
                    assert_eq!(
                        foreign(Asked::EptPage, text.as_bytes(), None),
                        None,
                        "{text:?}"
                    );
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
                ["HTML or XML, 20 bytes long", "a sign-in page"],
            ),
            (
                b"\x1f\x8bS3CR3T",
                ["compressed with gzip, 8 bytes long", "stored so"],
            ),
            (
                b"[\"S3CR3T\"]",
                ["something else, 10 bytes long", "an error message"],
            ),
        ] {
            for (asked, what) in [
                (Asked::Las, "no LAS or LAZ file"),
                (Asked::EptPage, "no page of an EPT hierarchy"),
                (Asked::EptInfo, "no ept.json"),
            ] {
                let text = foreign(asked, bytes, Some(bytes.len() as u64)).unwrap();
                for part in [what, words[0], words[1]] {
                    assert!(text.contains(part), "{part}: {text}");
                }
                assert!(!text.contains("S3CR3T"), "{text}");
            }
        }
    }

    /// Of the objects that are refused as pages, which are damaged pages and
    /// which are none (D171).
    #[test]
    fn a_page_names_nodes() {
        for text in [
            r#"{}"#,
            " { } ",
            r#"{"error":"session expired"}"#,
            "\u{feff}{\"code\":401,\"message\":null}",
            // Named deeper down, or in a value.
            r#"{"error":{"1-1-0-0":53}}"#,
            r#"{"nodes":[{"1-1-0-0":53}],"file":"1-1-0-0"}"#,
            // Not the form of a key.
            r#"{"":1,"-":1,"---":1,"1-1-0":1,"1-1-0-0-0":1,"1-1-0-x":1,"1--1-0-0":1,"-1-1-0-0":1}"#,
            r#"{"1-1-0-0.json":1," 1-1-0-0":1,"+1-1-0-0":1,"2026-12-23":1}"#,
        ] {
            let said = names_no_node(text.as_bytes()).unwrap_or_else(|| panic!("{text}"));
            let long = format!("names none, {} bytes long", text.len());
            assert!(said.contains(&long), "{said}");
            for shown in ["session expired", "\"error\"", "401", "code", "1-1-0-0"] {
                assert!(!said.contains(shown), "{said}");
            }
        }
        for text in [
            r#"{"1-1-0-0":53}"#,
            // Beside others, wherever it stands.
            r#"{"1-1-0-0":53,"error":"x"}"#,
            r#"{"error":"x","1-1-0-0":53}"#,
            // A value or a key that makes no sense, one that no octree has
            // among them.
            r#"{"1-1-0-0":"many"}"#,
            r#"{"1-1-0-0":{}}"#,
            r#"{"2-4-0-0":1}"#,
            r#"{"99-0-0-0":1}"#,
            r#"{"01-1-0-0":1}"#,
            r#"{"99999999999999999999-0-0-0":1}"#,
            // Cut, or no JSON further on.
            "{",
            r#"{"error":"session expired""#,
            r#"{"error":"session expired"}{}"#,
            r#"{"error":}"#,
            "{{ login }}",
            // No object, of which `foreign` judges.
            "[]",
            "",
        ] {
            assert_eq!(names_no_node(text.as_bytes()), None, "{text}");
        }
        assert_eq!(names_no_node(b"{\"error\":\"\xff\"}"), None);
    }
}
