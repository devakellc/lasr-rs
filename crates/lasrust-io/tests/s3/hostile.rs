//! Hostile input for the parsers of external data, in bounded time: files
//! and answers cut at every offset, bytes set at random by a deterministic
//! loop, through the bodies of the fuzz targets of both parsers
//! (`fuzz/src/s3.rs`, QR-8), and input made to cost more than its size. What a parser refuses, its error
//! never quotes.

use super::budget::unmetered;
use super::fuzz_s3;
use lasrust_io::s3::{
    Credentials, MAX_ANSWER, MAX_SHARED_FILE, Region, SharedFile, parse_credentials,
    parse_shared_file,
};

const FILE: &str = "\
# made for this test
[default]
region = us-east-2
aws_access_key_id = QZXJID
aws_secret_access_key = QZXJKEY/+=
aws_session_token = QZXJTOKEN==

[profile dev]
sso_session = my-sso
services = local
s3 =
    max_concurrent_requests=10
    endpoint_url = http://localhost
[sso-session my-sso]
sso_region = us-east-1
[services local]
s3 =
  endpoint_url = http://localhost:9000
[profile \"with space\"]
credential_process = /bin/x --secret QZXJPROCESS
  continued
";

const ANSWER: &str = r#"{"Code":"Success","LastUpdated":"2012-04-26T16:39:16Z",
"Type":"AWS-HMAC","AccessKeyId":"QZXJID","SecretAccessKey":"QZXJKEY/+=",
"Token":"QZXJTOKEN==","Expiration":"2017-05-17T15:09:54.5+02:00","Nested":[1,{"a":null}]}"#;

const REFUSAL: &str = "<?xml version=\"1.0\"?>\n<Error><Code>ExpiredToken</Code>\
    <Message>QZXJ</Message><Region>eu-west-3</Region><Token>QZXJTOKEN</Token></Error>";

/// What every secret of the inputs starts with. A mutation may leave three
/// of the letters together, never make them.
const SECRET: &str = "QZXJ";

/// Everything a caller does with a shared file, and the body of its fuzz
/// target, which agrees. Returns whether it parsed.
fn exercise_file(bytes: &[u8]) -> bool {
    let mut parsed = false;
    for kind in [SharedFile::Credentials, SharedFile::Config] {
        match parse_shared_file(bytes, kind) {
            Ok(sections) => {
                parsed = true;
                assert!(!format!("{sections:?}").contains(SECRET));
                for section in sections.profiles.values().chain(sections.services.values()) {
                    assert!(!format!("{section:?}").contains(SECRET));
                    for name in section.names() {
                        assert!(section.get(name).is_some_and(|value| !value.is_empty()));
                    }
                    let _ = section.nested("s3", "endpoint_url");
                    if let Some(id) = section.get("aws_access_key_id") {
                        let secret = section.get("aws_secret_access_key").unwrap_or("x");
                        check(Credentials::new(
                            id,
                            secret,
                            section.get("aws_session_token"),
                            None,
                        ));
                    }
                }
            }
            Err(error) => {
                let lines = bytes.split(|&b| b == b'\n').count();
                assert!(error.line <= lines);
                assert!(!format!("{error} {error:?}").contains(SECRET));
            }
        }
    }
    assert_eq!(fuzz_s3::shared_file(bytes, unmetered), parsed);
    parsed
}

/// The same for the answer of an endpoint.
fn exercise_answer(bytes: &[u8]) -> bool {
    let read = check(parse_credentials(bytes));
    assert_eq!(fuzz_s3::credentials(bytes, unmetered), read);
    read
}

/// Credentials that were taken can be sent; an error shows none of them.
fn check<E: std::fmt::Debug + std::fmt::Display>(credentials: Result<Credentials, E>) -> bool {
    match credentials {
        Ok(credentials) => {
            assert!(!format!("{credentials:?}").contains(SECRET));
            let sent = [
                Some(credentials.access_key_id()),
                credentials.session_token(),
            ];
            for value in sent.into_iter().flatten() {
                assert!(!value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic()));
            }
            true
        }
        Err(error) => {
            assert!(!format!("{error} {error:?}").contains(SECRET));
            false
        }
    }
}

#[test]
fn cut_at_every_offset() {
    let mut parsed = 0;
    for end in 0..=FILE.len() {
        parsed += usize::from(exercise_file(&FILE.as_bytes()[..end]));
    }
    assert!(parsed > 0 && parsed < FILE.len());
    for end in 0..ANSWER.len() {
        assert!(!exercise_answer(&ANSWER.as_bytes()[..end]));
    }
    assert!(exercise_answer(ANSWER.as_bytes()));
    for end in 0..=REFUSAL.len() {
        let said = fuzz_s3::refusal(&REFUSAL.as_bytes()[..end], unmetered);
        let whole = REFUSAL.find("</Code>").unwrap() + "</Code>".len();
        assert_eq!(said, end >= whole, "{end}");
    }
}

#[test]
fn deterministic_mutations() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    // The bytes that mean something to one of the parsers, and some that
    // mean nothing.
    let marks = b"[]{}\"'\\=:#; \t\r\n,-+.TZ019\0\x7f\x80\xc3\xff";
    let mut mutate = |data: &[u8]| {
        let mut data = data.to_vec();
        for _ in 0..1 + next() % 6 {
            let r = next();
            let at = (r >> 16) as usize % data.len();
            let mark = marks[(r >> 8) as usize % marks.len()];
            match r % 5 {
                0 => data[at] = mark,
                1 => data.insert(at, mark),
                2 => data[at] ^= 1 << ((r >> 4) % 8),
                3 => drop(data.remove(at)),
                _ => {
                    // A piece of the data again, elsewhere.
                    let from = (r >> 40) as usize % data.len();
                    let piece = data[from..data.len().min(from + 40)].to_vec();
                    data.splice(at..at, piece);
                }
            }
        }
        data
    };
    let (mut files, mut answers, mut refusals) = (0, 0, 0);
    const ROUNDS: usize = 20_000;
    for _ in 0..ROUNDS {
        files += usize::from(exercise_file(&mutate(FILE.as_bytes())));
        answers += usize::from(exercise_answer(&mutate(ANSWER.as_bytes())));
        refusals += usize::from(fuzz_s3::refusal(&mutate(REFUSAL.as_bytes()), unmetered));
        let region = mutate(b"us-west-2");
        if let Some(region) = Region::parse(&String::from_utf8_lossy(&region)) {
            assert!(!region.name().contains(['.', '/', ':', '@', '\r', '\n']));
        }
    }
    // Some mutations leave input that is read, and some do not.
    for read in [files, answers, refusals] {
        assert!(read > ROUNDS / 20 && read < ROUNDS, "{read} of {ROUNDS}");
    }
}

/// The seeds of the two targets, those that cost the most among them.
#[test]
fn the_seeds_of_the_fuzz_targets() {
    let seeds = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fuzz/seeds");
    let mut read = 0;
    for entry in std::fs::read_dir(seeds).unwrap() {
        let path = entry.unwrap().path();
        // The other seeds, and the directory of those of the CRS, are not
        // read.
        let extension = path.extension().and_then(|extension| extension.to_str());
        if !matches!(extension, Some("aws" | "json" | "xml")) {
            continue;
        }
        let data = std::fs::read(&path).unwrap();
        match extension {
            Some("aws") => assert!(exercise_file(&data), "{}", path.display()),
            Some("json") => drop(exercise_answer(&data)),
            _ => drop(fuzz_s3::refusal(&data, unmetered)),
        }
        read += 1;
    }
    assert_eq!(read, 15);
}

/// Input whose cost could grow faster than its size: a copy of a long name
/// for each short line under it would take tens of gigabytes here.
#[test]
fn the_cost_of_a_file_is_that_of_its_size() {
    let half = MAX_SHARED_FILE / 2;
    let long = "a".repeat(half);
    // A long name of a section or of a setting, then as many short lines as
    // fit, settings of it or nested under it.
    for (head, line) in [
        (format!("[profile {long}]\n"), ""),
        (format!("[default]\n{long} =\n"), " "),
    ] {
        let mut text = head;
        let mut count = 0;
        while text.len() < MAX_SHARED_FILE - 20 {
            text.push_str(&format!("{line}{count:x}=\n"));
            count += 1;
        }
        assert!(count > 50_000);
        let sections = parse_shared_file(text.as_bytes(), SharedFile::Config).unwrap();
        assert_eq!(sections.profiles.len(), 1);
    }
    // A value that goes on, and a section that starts again, line after line.
    let continued = format!("[default]\nb = 1\n{}", " x\n".repeat(half / 2));
    let sections = parse_shared_file(continued.as_bytes(), SharedFile::Config).unwrap();
    let value = sections.profiles["default"].get("b").unwrap();
    assert_eq!(value.len(), 1 + 2 * (half / 2));
    let sections = parse_shared_file("[a]\n".repeat(half / 4).as_bytes(), SharedFile::Credentials);
    assert_eq!(sections.unwrap().profiles.len(), 1);
}

/// Nesting without end does not exhaust the stack.
#[test]
fn deeply_nested_json_is_refused() {
    for open in ["[", "{\"a\":"] {
        let deep = open.repeat(MAX_ANSWER / open.len());
        assert!(!exercise_answer(deep.as_bytes()));
    }
    let wide = format!("[{}0]", "0,".repeat(MAX_ANSWER / 2 - 2));
    assert!(!exercise_answer(wide.as_bytes()));
}
