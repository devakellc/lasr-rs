//! The bodies of the fuzz targets of S3 access (QR-8, IO-19): the shared
//! credentials and config files of AWS, the JSON in which a credential
//! endpoint gives keys, and the XML in which S3 says why it refuses a
//! request, through the public interface of `lasr-io`.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input; that a value read is a piece of the input; that
//! keys which are taken can be sent in a header without ending it; and that
//! no error and no `Debug` quotes the input, which holds secrets: whatever
//! it is, they are one short line of ASCII, and the `Debug` of credentials is
//! that of others with the same expiration.
//!
//! This file is the body of the targets `s3_shared_file`, `s3_credentials` and
//! `s3_refusal` of the fuzz package, and it is compiled into the tests of
//! `lasr-io` on stable as well (`crates/lasr-io/tests/s3/hostile.rs`), which
//! run it over a deterministic loop of mutations. It uses nothing but the
//! public interface of `lasr-io`, and `budget.rs`.

use std::fmt::{Debug, Display};

use lasr_io::s3::{
    Credentials, MAX_REFUSAL, Section, SharedFile, parse_credentials, parse_refusal,
    parse_shared_file,
};

use super::budget::{Budget, Meter};

// The budgets of memory, per byte of input, over the most that was measured,
// on files made to cost the most (`fuzz/seeds.py` keeps the worst) and on
// what libFuzzer made of them (docs/spec.md, appendix C).

/// Of reading a shared file. The most measured is 123: sections of one letter
/// or two with one setting that has one setting nested under it, 12 bytes of
/// text for a node of each of the two maps, which has room for eleven.
const SHARED_FILE: Budget = Budget {
    per_byte: 160,
    fixed: 64 << 10,
};

/// Of reading the credentials of an answer. The most measured is 126: objects
/// of one member with an empty name, one in the other, 5 bytes of text for a
/// node of the map of an object, which has room for eleven too.
const CREDENTIALS: Budget = Budget {
    per_byte: 160,
    fixed: 64 << 10,
};

/// Of reading why S3 refuses a request: the name of a region is all that is
/// kept, whatever the input.
const REFUSAL: Budget = Budget {
    per_byte: 0,
    fixed: 1 << 10,
};

/// Of printing what was read, or an error: it does not grow with the input.
const PRINT: Budget = Budget {
    per_byte: 0,
    fixed: 16 << 10,
};

/// Reads `data` as a credentials file and as a config file, and everything a
/// caller can ask of them. Returns whether one of the two could be read.
pub fn shared_file(data: &[u8], meter: Meter) -> bool {
    let mut read = false;
    // Looking for a value in the input takes time in proportion to it: it is
    // done for the first ones, not for the tens of thousands a file may have.
    let mut looked_for = 64;
    for kind in [SharedFile::Credentials, SharedFile::Config] {
        let parsed = SHARED_FILE.run(meter, "reading a shared file", data.len(), || {
            parse_shared_file(data, kind)
        });
        match parsed {
            Ok(sections) => {
                read = true;
                check_text(&sections, meter);
                for section in sections.profiles.values().chain(sections.services.values()) {
                    check_section(section, data, &mut looked_for, meter);
                }
            }
            Err(error) => {
                let lines = data.split(|&b| b == b'\n').count();
                assert!(error.line <= lines, "line {} of {lines}", error.line);
                check_text(&error, meter);
                check_message(&error);
            }
        }
    }
    read
}

/// Reads `data` as the answer of a credential endpoint. Returns whether it
/// holds credentials.
pub fn credentials(data: &[u8], meter: Meter) -> bool {
    let parsed = CREDENTIALS.run(meter, "reading credentials", data.len(), || {
        parse_credentials(data)
    });
    match parsed {
        Ok(credentials) => {
            check_credentials(&credentials, meter);
            true
        }
        Err(error) => {
            check_message(&error);
            false
        }
    }
}

/// Reads `data` as the body of an answer in which S3 refuses a request.
/// Returns whether it says anything that is known.
pub fn refusal(data: &[u8], meter: Meter) -> bool {
    let refusal = REFUSAL.run(meter, "reading a refusal", data.len(), || {
        parse_refusal(data)
    });
    check_text(&refusal, meter);
    // The code is one of a list that is not the input's; the region is a
    // piece of the input that can be part of a host name.
    if let Some(region) = &refusal.region {
        let name = region.name();
        assert!((1..=63).contains(&name.len()));
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "a region that can change a host"
        );
        assert!(contains(data, name.as_bytes()));
    }
    // What is beyond the bytes that are read changes nothing.
    if data.len() > MAX_REFUSAL {
        assert_eq!(parse_refusal(&data[..MAX_REFUSAL]), refusal);
    }
    refusal.code.is_some() || refusal.region.is_some() || refusal.size.is_some()
}

/// The settings of a section, one by one, and the keys it holds.
fn check_section(section: &Section, data: &[u8], looked_for: &mut usize, meter: Meter) {
    check_text(section, meter);
    for name in section.names() {
        let value = section.get(name).expect("a setting that has a value");
        assert!(!value.is_empty(), "an empty value");
        // A value of one line is a piece of the input; a longer one has the
        // spaces at the ends of its lines left out.
        let piece = value.split('\n').next().unwrap_or_default();
        if *looked_for > 0 && !piece.is_empty() {
            *looked_for -= 1;
            assert!(
                contains(data, piece.as_bytes()),
                "a value that is not in the input"
            );
        }
        assert!(!name.contains('\n'), "a name of two lines");
    }
    for name in ["region", "endpoint_url", "services"] {
        let _ = section.get(name);
    }
    let _ = section.nested("s3", "endpoint_url");
    if let (Some(id), Some(secret)) = (
        section.get("aws_access_key_id"),
        section.get("aws_secret_access_key"),
    ) {
        let token = section.get("aws_session_token");
        match Credentials::new(id, secret, token, None) {
            Ok(credentials) => check_credentials(&credentials, meter),
            Err(error) => check_message(&error),
        }
    }
}

/// Credentials that were taken can be sent in headers, and print nothing of
/// what they are.
fn check_credentials(credentials: &Credentials, meter: Meter) {
    let sent = [
        Some(credentials.access_key_id()),
        credentials.session_token(),
    ];
    for value in sent.into_iter().flatten() {
        assert!(
            !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic()),
            "a value that no header can hold"
        );
    }
    assert!(!credentials.access_key_id().contains(','));
    let secret = credentials.secret_access_key();
    assert!(!secret.is_empty() && !secret.chars().any(char::is_control));
    check_text(credentials, meter);
    // The same but for its values: `Debug` cannot tell the two apart.
    let token = credentials.session_token().map(|_| "t");
    let other = Credentials::new("a", "s", token, credentials.expires());
    assert_eq!(
        format!("{credentials:?}"),
        format!("{:?}", other.expect("credentials"))
    );
}

/// `Debug` gives one short line, whatever the value holds.
fn check_text(value: &dyn Debug, meter: Meter) {
    let text = PRINT.run(meter, "printing", 0, || format!("{value:?}"));
    check_message(&text);
}

/// A message is one short line of ASCII.
fn check_message(message: &dyn Display) {
    let text = message.to_string();
    assert!(
        !text.is_empty() && text.len() < 200 && text.bytes().all(|b| (b' '..=b'~').contains(&b)),
        "a message that may quote the input"
    );
}

fn contains(data: &[u8], piece: &[u8]) -> bool {
    data.windows(piece.len()).any(|window| window == piece)
}
