//! The XML in which S3 says why it refuses a request, read as a function of
//! its bytes, which a server controls.
//!
//! The body holds much that must not be shown: with `SignatureDoesNotMatch`
//! S3 sends back the canonical request, in which the session token is, and
//! with `InvalidAccessKeyId` the key ID. Nothing of its text is therefore
//! kept but what is known beforehand, a code of the list below, a region, a
//! size, and a code that is not known, when it has the form of one and is no
//! piece of what signed the request ([`UnknownCode`]).

use super::region::Region;

/// The most bytes read of the body of a refusal. S3's take one or two KB.
pub const MAX_REFUSAL: usize = 64 << 10;

/// What a refusal is about, which decides whether a run that allows missing
/// units may go on without what it asked for (IO-17, D145).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum About {
    /// The object asked for: it is not there, or S3 does not give it. Another
    /// may be read. So are the refusals that pass and are retried.
    Object,
    /// The access of the run: its credentials, their account, its clock, the
    /// bucket or how requests are made. Another object of the bucket is
    /// refused the same way.
    Access,
}

/// The codes that a message may name, and what each is about: those of
/// "Error", Amazon S3 API Reference, that a GET of an object can meet;
/// `UserSuspended`, which other stores send; and `InvalidTokenId`, which MinIO
/// and its fork send for `InvalidToken`. Any other is an [`UnknownCode`].
///
/// `AccessDenied` is what S3 says of a key that is not there to a caller who
/// may not list the bucket. `InvalidRequest` and `InvalidArgument` say several
/// things, of the object (one encrypted with a key of its owner) as of the
/// request: they are taken for the worse.
pub(super) const CODES: [(&str, About); 35] = [
    ("AccessDenied", About::Object),
    ("AccountProblem", About::Access),
    ("AllAccessDisabled", About::Access),
    ("AuthorizationHeaderMalformed", About::Access),
    ("ExpiredToken", About::Access),
    ("InternalError", About::Object),
    ("InvalidAccessKeyId", About::Access),
    ("InvalidArgument", About::Access),
    ("InvalidBucketName", About::Access),
    ("InvalidObjectState", About::Object),
    ("InvalidPayer", About::Access),
    ("InvalidRange", About::Object),
    ("InvalidRequest", About::Access),
    ("InvalidSecurity", About::Access),
    ("InvalidToken", About::Access),
    ("InvalidTokenId", About::Access),
    ("InvalidURI", About::Object),
    ("KeyTooLongError", About::Object),
    ("MethodNotAllowed", About::Access),
    ("MissingSecurityHeader", About::Access),
    ("NoSuchBucket", About::Access),
    ("NoSuchKey", About::Object),
    ("NoSuchVersion", About::Object),
    ("NotImplemented", About::Access),
    ("NotSignedUp", About::Access),
    ("OperationAborted", About::Object),
    ("PermanentRedirect", About::Access),
    ("RequestTimeTooSkewed", About::Access),
    ("RequestTimeout", About::Object),
    ("ServiceUnavailable", About::Object),
    ("SignatureDoesNotMatch", About::Access),
    ("SlowDown", About::Object),
    ("TemporaryRedirect", About::Access),
    ("TokenRefreshRequired", About::Access),
    ("UserSuspended", About::Access),
];

/// What the body of a refusal says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refusal {
    /// The code, when it is one that is known.
    pub code: Option<&'static str>,
    /// The region of the bucket, which S3 gives with
    /// `AuthorizationHeaderMalformed`.
    pub region: Option<Region>,
    /// The size of the object, which S3 gives with `InvalidRange`.
    pub size: Option<u64>,
    /// The code, when it is not one that is known.
    pub(super) unknown: Option<UnknownCode>,
}

/// A code of another store, or a new one of S3, that has the form of one:
/// letters, with dots between words, the first of them large and one at least
/// small, 64 at most, such as `SecurityTokenExpired` or
/// `KMS.DisabledException`. Key IDs, secret keys and session tokens do not
/// have it, but for rare ones: it is shown only when compared with those of
/// the request.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct UnknownCode(String);

impl UnknownCode {
    fn parse(text: &str) -> Option<Self> {
        let form = text.len() <= 64
            && text.starts_with(|c: char| c.is_ascii_uppercase())
            && text.bytes().any(|b| b.is_ascii_lowercase())
            && text.bytes().all(|b| b.is_ascii_alphabetic() || b == b'.');
        form.then(|| Self(text.to_string()))
    }

    /// The code for a message, unless it is a piece of what signed the
    /// request, or holds one.
    #[cfg(feature = "remote")]
    pub(super) fn shown(&self, signed_by: Option<&super::Credentials>) -> Option<&str> {
        let secrets = signed_by.into_iter().flat_map(|by| {
            let keys = [by.access_key_id(), by.secret_access_key()];
            keys.into_iter().chain(by.session_token())
        });
        let mut secrets = secrets.filter(|secret| !secret.is_empty());
        let found = secrets.any(|secret| secret.contains(&self.0) || self.0.contains(secret));
        (!found).then_some(&self.0)
    }
}

/// Without the text, which was not compared with the secrets of the request.
impl std::fmt::Debug for UnknownCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UnknownCode(..)")
    }
}

/// Reads the body of a refusal: the elements `Code`, `Region` and
/// `ActualObjectSize` that are children of the root `Error`, the first of
/// each. Anything else is passed over; what is no such XML says nothing.
///
/// It uses the bytes and nothing else, reads at most [`MAX_REFUSAL`] of them,
/// goes through them once, and allocates nothing but the name of a region and an
/// unknown code.
pub fn parse_refusal(bytes: &[u8]) -> Refusal {
    let bytes = &bytes[..bytes.len().min(MAX_REFUSAL)];
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut refusal = Refusal::default();
    let mut tags = Tags { rest: bytes };
    match tags.next() {
        Some((_, Tag::Open(b"Error"))) => {}
        _ => return refusal,
    }
    // The child of the root that is open, and how deep in it the text is.
    let mut child: Option<&[u8]> = None;
    let mut depth = 0u32;
    while let Some((text, tag)) = tags.next() {
        match tag {
            Tag::Open(name) => {
                if depth == 0 {
                    child = Some(name);
                } else {
                    // A child with children is none of those read.
                    child = None;
                }
                depth += 1;
            }
            Tag::Close if depth == 0 => break,
            Tag::Close => {
                depth -= 1;
                if depth == 0
                    && let Some(name) = child.take()
                {
                    refusal.read(name, text);
                }
            }
            Tag::Empty => {}
        }
    }
    refusal
}

impl Refusal {
    /// What a refusal with this status is about: what its code says, else the
    /// status. Without a code that is known (an answer without a body, a
    /// proxy, another store), the object is taken for missing only for what
    /// says that it is not there, that the range is not, or that the server is
    /// in trouble, and for a 403 whose body is `empty`; any other answer says
    /// that the requests of the run are not taken. A 403 with a body gives a
    /// reason that is not known, which may be the credentials.
    #[cfg(feature = "remote")]
    pub(super) fn about(&self, status: u16, empty: bool) -> About {
        let known = CODES.iter().find(|(code, _)| self.code == Some(*code));
        match (known, status) {
            (Some((_, about)), _) => *about,
            (None, 403) if empty => About::Object,
            (None, 404 | 408 | 410 | 416 | 429 | 500 | 502 | 503 | 504) => About::Object,
            (None, _) => About::Access,
        }
    }

    /// The text of a child of the root, the first of its name.
    fn read(&mut self, name: &[u8], text: &[u8]) {
        let Ok(text) = std::str::from_utf8(text) else {
            return;
        };
        let text = text.trim();
        match name {
            b"Code" if self.code.is_none() && self.unknown.is_none() => {
                self.code = CODES
                    .iter()
                    .map(|(code, _)| *code)
                    .find(|code| *code == text);
                if self.code.is_none() {
                    self.unknown = UnknownCode::parse(text);
                }
            }
            b"Region" if self.region.is_none() => self.region = Region::parse(text),
            b"ActualObjectSize" if self.size.is_none() => {
                self.size = text
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                    .then(|| text.parse().ok())
                    .flatten();
            }
            _ => {}
        }
    }
}

/// A tag of XML.
enum Tag<'a> {
    /// `<name ...>`.
    Open(&'a [u8]),
    /// `</name>`: which one is not checked.
    Close,
    /// `<name ... />`.
    Empty,
}

/// The tags of a document, each with the text before it since the last one.
/// Declarations and comments are passed over, with the text before them; a
/// document type, which S3 never sends, ends the document.
struct Tags<'a> {
    rest: &'a [u8],
}

impl<'a> Tags<'a> {
    fn next(&mut self) -> Option<(&'a [u8], Tag<'a>)> {
        loop {
            let at = self.rest.iter().position(|&b| b == b'<')?;
            let (text, rest) = self.rest.split_at(at);
            let passed_over: Option<&[u8]> = if rest.starts_with(b"<?") {
                Some(b"?>")
            } else if rest.starts_with(b"<!--") {
                Some(b"-->")
            } else if rest.starts_with(b"<!") {
                return None;
            } else {
                None
            };
            if let Some(end) = passed_over {
                let at = rest.windows(end.len()).position(|w| w == end)?;
                self.rest = &rest[at + end.len()..];
                continue;
            }
            let end = rest.iter().position(|&b| b == b'>')?;
            let tag = &rest[1..end];
            self.rest = &rest[end + 1..];
            let tag = if tag.starts_with(b"/") {
                Tag::Close
            } else if tag.ends_with(b"/") {
                Tag::Empty
            } else {
                let name = tag
                    .iter()
                    .position(u8::is_ascii_whitespace)
                    .unwrap_or(tag.len());
                Tag::Open(&tag[..name])
            };
            return Some((text, tag));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Option<&'static str>, Option<String>, Option<u64>) {
        let refusal = parse_refusal(text.as_bytes());
        let region = refusal.region.map(|region| region.name().to_string());
        (refusal.code, region, refusal.size)
    }

    /// The shape of "REST error responses", Amazon S3 API Reference.
    #[test]
    fn the_answers_of_s3_are_read() {
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        assert_eq!(
            read(&format!(
                "{head}<Error>\n  <Code>NoSuchKey</Code>\n  <Message>The resource you requested \
                 does not exist</Message>\n  <Resource>/mybucket/myfoto.jpg</Resource> \n  \
                 <RequestId>4442587FB7D0A2F9</RequestId>\n</Error>"
            )),
            (Some("NoSuchKey"), None, None)
        );
        assert_eq!(
            read(&format!(
                "{head}<Error><Code>AuthorizationHeaderMalformed</Code><Message>m</Message>\
                 <Region>eu-west-3</Region></Error>"
            )),
            (
                Some("AuthorizationHeaderMalformed"),
                Some("eu-west-3".to_string()),
                None
            )
        );
        assert_eq!(
            read(
                "<Error><Code>InvalidRange</Code><ActualObjectSize>100</ActualObjectSize></Error>"
            ),
            (Some("InvalidRange"), None, Some(100))
        );
    }

    /// An unknown code is kept when it has the form of one, and `Debug` does not
    /// show it.
    #[test]
    fn an_unknown_code_has_the_form_of_one() {
        let kept = |code: &str| {
            let body = format!("<Error><Code>{code}</Code></Error>");
            let refusal = parse_refusal(body.as_bytes());
            assert!(refusal.code.is_none(), "{code}");
            assert!(code.is_empty() || !format!("{refusal:?}").contains(code));
            refusal.unknown.map(|code| code.0)
        };
        let longest = format!("A{}", "b".repeat(63));
        for code in ["SecurityTokenExpired", "KMS.DisabledException", &longest] {
            assert_eq!(kept(code).as_deref(), Some(code));
        }
        let too_long = format!("{longest}b");
        for code in [
            "",
            "AKIAIOSFODNN",
            "Bearer x",
            "Http://host",
            "A1b",
            "a.b",
            "Line\nbreak",
            "\u{202e}Code",
            &too_long,
        ] {
            assert_eq!(kept(code), None, "{code}");
        }
        // The first code counts, known or not.
        let two = b"<Error><Code>Unknown</Code><Code>SlowDown</Code></Error>";
        assert!(parse_refusal(two).code.is_none());
    }

    #[test]
    fn only_the_children_of_the_root_count_and_the_first_of_each() {
        let nothing = (None, None, None);
        for (text, expected) in [
            ("", nothing.clone()),
            ("AccessDenied", nothing.clone()),
            ("<Code>AccessDenied</Code>", nothing.clone()),
            ("<html><Code>AccessDenied</Code></html>", nothing.clone()),
            (
                "<!DOCTYPE x><Error><Code>SlowDown</Code></Error>",
                nothing.clone(),
            ),
            ("<Error/><Code>SlowDown</Code>", nothing.clone()),
            ("<Error></Error><Code>SlowDown</Code>", nothing.clone()),
            (
                "<Error><a><Code>SlowDown</Code></a></Error>",
                nothing.clone(),
            ),
            (
                "<Error><Code><a/>SlowDown<b></b></Code></Error>",
                nothing.clone(),
            ),
            (
                "<Error><a><Code></Code>SlowDown</a></Error>",
                nothing.clone(),
            ),
            ("<Error><Code>SlowDown", nothing.clone()),
            ("<Error><Code>QZXJ</Code></Error>", nothing.clone()),
            ("<Error><Region>a.b/</Region></Error>", nothing.clone()),
            (
                "<Error><ActualObjectSize>+5</ActualObjectSize></Error>",
                nothing.clone(),
            ),
            (
                "<Error><ActualObjectSize>99999999999999999999</ActualObjectSize></Error>",
                nothing,
            ),
            (
                "\u{feff} <!-- c --><Error xmlns=\"x\"><b/><Code> SlowDown </Code>\
                 <Code>AccessDenied</Code></Error>",
                (Some("SlowDown"), None, None),
            ),
        ] {
            assert_eq!(read(text), expected, "{text}");
        }
    }
}
