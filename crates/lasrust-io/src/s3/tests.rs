//! Signed requests sent through the HTTP client to the test server, which
//! checks the signature of what it received; and what is logged and printed
//! on the way. The rest is tested from outside, in `tests/s3`.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::sign::{EMPTY_PAYLOAD, Parts, sign};
use super::*;
use crate::batch::Asked;
use crate::env::Environment;
use crate::error::Error;
use crate::http::test_server::{Fault as ServerFault, Seen, TestServer};
use crate::http::{HttpClient, RequestOptions};
use crate::location::Location;
use crate::{Batch, BatchRead, ByteSources, EndpointClient, HttpSettings, ReadKind, Url};

/// The most bytes that these tests read of a whole object.
const MOST: u64 = 64 << 20;
/// A whole object, as these tests ask for one.
const WHOLE: Asked = Asked::Whole { most: MOST };

const ID: &str = "AKIDEXAMPLE";
const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
const SESSION: &str = "AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22w==";

/// No file anywhere: a test never reads those of who runs it.
struct NoFiles;

impl Files for NoFiles {
    fn read(&self, _: &Path, _: usize) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_440_938_160)
}

fn outside(pairs: &[(&str, &str)]) -> Outside {
    let env = Environment::from_pairs(pairs.iter().copied());
    Outside {
        files: Arc::new(NoFiles),
        endpoints: Arc::new(EndpointClient::new(env.clone())),
        clock: Arc::new(now),
        wait: Arc::new(|pause| panic!("a wait of {pause:?}")),
        env,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            out.push(u8::from_str_radix(&text[at + 1..at + 3], 16).unwrap());
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// Checks a request as S3 does: signs what arrived, the headers that the
/// `Authorization` header names, and compares.
fn check_signature(seen: &Seen, region: &str) {
    let authorization = seen.header("authorization").expect("a signed request");
    let field = |name: &str| {
        let (_, rest) = authorization.split_once(name).unwrap();
        rest.split(", ").next().unwrap()
    };
    let names: Vec<&str> = field("SignedHeaders=").split(';').collect();
    let headers: Vec<(&str, &str)> = names
        .iter()
        .map(|name| (*name, seen.header(name).expect(name)))
        .collect();
    let credentials = Credentials::new(ID, SECRET, None, None).unwrap();
    let expected = sign(
        &Parts {
            method: &seen.method,
            path: &percent_decode(seen.path()),
            query: &[],
            headers: &headers,
            payload: seen.header("x-amz-content-sha256").unwrap(),
        },
        &credentials,
        region,
        "s3",
        now(),
    );
    assert_eq!(authorization, expected.authorization());
    // Everything that AWS requires to be signed is: `Host` and what starts
    // with `x-amz-`; and the range.
    for (name, _) in &seen.headers {
        let name = name.to_ascii_lowercase();
        if name == "host" || name == "range" || name.starts_with("x-amz-") {
            assert!(names.contains(&name.as_str()), "{name} is not signed");
        }
    }
}

/// Sends a request as [`S3Object`](super::object::S3Object) does: no redirect is
/// followed, and its headers are those that were signed.
fn send(request: S3Request) -> Result<Vec<u8>, Error> {
    let client = HttpClient::new(&HttpSettings::default(), &Environment::default()).unwrap();
    let (url, asked) = (request.url().clone(), request.asked().clone());
    let options = RequestOptions {
        follow_redirects: false,
        headers: request.into_headers(),
        ..RequestOptions::default()
    };
    Ok(client.get_with(&url, &asked, &options)?.bytes)
}

#[test]
fn what_the_client_sends_is_what_was_signed() {
    let server = TestServer::start();
    // A key with every kind of character: its path is encoded once, and
    // neither its double slash nor its dot segments are touched.
    let key = "a b//c+d/../e%20f/\u{e9}(1)@x?y#z&=,'*.laz";
    let path = "/data.bucket/a%20b//c%2Bd/../e%2520f/%C3%A9%281%29%40x%3Fy%23z%26%3D%2C%27%2A.laz";
    server.put(path, (0..100).collect::<Vec<u8>>());
    let address = server.addr().to_string();
    let access = S3Access::new(outside(&[
        ("AWS_S3_ENDPOINT", &address),
        ("AWS_HTTPS", "NO"),
        ("AWS_REGION", "eu-west-1"),
        ("AWS_ACCESS_KEY_ID", ID),
        ("AWS_SECRET_ACCESS_KEY", SECRET),
        ("AWS_SESSION_TOKEN", SESSION),
        ("AWS_REQUEST_PAYER", "requester"),
    ]))
    .unwrap();
    for (asked, sent) in [
        (Asked::Range(10..20), Some("bytes=10-19")),
        (Asked::Range(0..1), Some("bytes=0-0")),
        (WHOLE, None),
    ] {
        let request = access.get("data.bucket", key, &asked, None).unwrap();
        assert_eq!(request.url().host(), "127.0.0.1");
        let bytes = send(request).unwrap();
        let range = asked.range().unwrap_or(0..100);
        assert_eq!(
            bytes,
            (range.start as u8..range.end as u8).collect::<Vec<_>>()
        );
        let seen = server.seen().pop().unwrap();
        assert_eq!(seen.target, path);
        assert_eq!(seen.header("range"), sent);
        assert_eq!(seen.header("host"), Some(address.as_str()));
        assert_eq!(seen.header("x-amz-date"), Some("20150830T123600Z"));
        assert_eq!(seen.header("x-amz-content-sha256"), Some(EMPTY_PAYLOAD));
        assert_eq!(seen.header("x-amz-security-token"), Some(SESSION));
        assert_eq!(seen.header("x-amz-request-payer"), Some("requester"));
        check_signature(&seen, "eu-west-1");
    }
}

/// Through the scheduler, each request is signed for what it asks: ranges
/// that are merged for the merged range, those that are not for their own,
/// and the whole object for none (IO-10, IO-18).
#[test]
fn the_requests_of_the_scheduler_are_signed_for_their_ranges() {
    let server = TestServer::start();
    let data: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
    server.put("/bucket/key", data.clone());
    let sources = ByteSources::with_outside(
        HttpSettings::default(),
        outside(&[
            ("AWS_ENDPOINT_URL", &server.url("")),
            ("AWS_REGION", "eu-west-1"),
            ("AWS_ACCESS_KEY_ID", ID),
            ("AWS_SECRET_ACCESS_KEY", SECRET),
            ("AWS_SESSION_TOKEN", SESSION),
        ]),
    );
    let source = sources
        .open(&Location::parse("s3://bucket/key").unwrap())
        .unwrap();
    // The first three are near each other, the last is far.
    let ranges = [0..100, 200..300, 60_000..60_100, 300_000..300_050];
    let reads = ranges
        .iter()
        .map(|range| BatchRead::range(Arc::clone(&source), range.clone(), ReadKind::Points));
    for (index, read) in Batch::new(reads.collect::<Vec<_>>()) {
        let range = ranges[index].start as usize..ranges[index].end as usize;
        assert_eq!(read.unwrap(), &data[range]);
    }
    assert_eq!(source.read_all(MOST).unwrap(), data);
    let seen = server.seen();
    let mut sent: Vec<_> = seen.iter().map(|request| request.header("range")).collect();
    sent.sort_unstable();
    assert_eq!(
        sent,
        [None, Some("bytes=0-60099"), Some("bytes=300000-300049")]
    );
    for request in &seen {
        check_signature(request, "eu-west-1");
    }
}

/// `Host` is signed as the client writes it: the URL's, in lower case,
/// whatever the capitals of a region or of an endpoint (the review of part 1
/// found the region's signed as given).
#[test]
fn the_host_that_is_signed_is_the_host_of_the_url() {
    let keys = [("AWS_ACCESS_KEY_ID", ID), ("AWS_SECRET_ACCESS_KEY", SECRET)];
    for (env, host, region) in [
        (
            vec![("AWS_REGION", "RegionOne")],
            "bucket.s3.regionone.amazonaws.com",
            "RegionOne",
        ),
        (
            vec![("AWS_S3_ENDPOINT", "Store.Example:9000")],
            "bucket.store.example:9000",
            "us-east-1",
        ),
        (
            vec![("AWS_S3_ENDPOINT", "https://Store.Example:443")],
            "bucket.store.example",
            "us-east-1",
        ),
    ] {
        let access = S3Access::new(outside(&[&keys[..], &env].concat())).unwrap();
        let request = access.get("bucket", "key", &WHOLE, None).unwrap();
        let mut headers = vec![("host".to_string(), host.to_string())];
        headers.extend(request.headers().iter().cloned());
        let seen = Seen {
            connection: 0,
            method: "GET".to_string(),
            target: "/key".to_string(),
            headers,
        };
        check_signature(&seen, region);
    }
}

#[test]
fn a_request_without_credentials_has_no_signature() {
    let server = TestServer::start();
    server.put("/bucket/key", b"x".to_vec());
    let access = S3Access::new(outside(&[
        ("AWS_ENDPOINT_URL", &server.url("/")),
        ("AWS_NO_SIGN_REQUEST", "YES"),
        ("AWS_ACCESS_KEY_ID", ID),
        ("AWS_SECRET_ACCESS_KEY", SECRET),
    ]))
    .unwrap();
    let request = access.get("bucket", "key", &WHOLE, None).unwrap();
    assert!(request.headers().is_empty());
    assert_eq!(send(request).unwrap(), b"x");
    let seen = server.seen().pop().unwrap();
    assert_eq!(seen.header("authorization"), None);
    assert!(
        !seen
            .headers
            .iter()
            .any(|(name, _)| name.starts_with("x-amz-"))
    );
}

/// Every line that `ureq` and its protocol crate log in this process, from
/// the test of secrets on. Other tests add theirs, in which no secret may be
/// either.
static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());
const SECRETS: [&str; 6] = [
    "SECRETID-4711",
    "SECRETKEY-4711",
    "SECRETSESSION-4711",
    "SECRETCONTAINER-4711",
    "Credential=",
    "Signature=",
];

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        LOGGED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(record.args().to_string());
    }

    fn flush(&self) {}
}

fn assert_no_secret(what: &str, text: &str) {
    for secret in SECRETS {
        assert!(!text.contains(secret), "{what} holds {secret}: {text}");
    }
}

/// Neither `ureq`'s log at its debug level, nor what `Debug` and `Display`
/// give of anything on the way, holds a key, a token or a signature: when
/// requests succeed, when S3 refuses them, when the endpoint fails. (At the
/// trace level `ureq` logs every byte sent and received, which IO-4 keeps any
/// logger from enabling.)
#[test]
fn no_secret_is_logged_or_printed() {
    static SET: OnceLock<()> = OnceLock::new();
    SET.get_or_init(|| {
        log::set_logger(&Logger).unwrap();
        log::set_max_level(log::LevelFilter::Debug);
    });
    let server = TestServer::start();
    let credentials = br#"{"AccessKeyId":"SECRETID-4711","SecretAccessKey":"SECRETKEY-4711",
        "Token":"SECRETSESSION-4711","Expiration":"2015-08-30T18:36:00Z"}"#;
    let path = "/credentials".to_string();
    server.put(&path, credentials.to_vec());
    let object = "/bucket/key".to_string();
    server.put(&object, b"x".to_vec());
    let environment = [
        ("AWS_CONTAINER_CREDENTIALS_FULL_URI", server.url(&path)),
        (
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
            "SECRETCONTAINER-4711".to_string(),
        ),
        ("AWS_ENDPOINT_URL_S3", server.url("")),
        ("AWS_REGION", "us-east-1".to_string()),
    ];
    let environment: Vec<(&str, &str)> = environment.iter().map(|(n, v)| (*n, &**v)).collect();
    let outside = outside(&environment);
    assert_no_secret("Outside", &format!("{outside:?}"));
    let access = S3Access::new(outside.clone()).unwrap();
    let request = access
        .get("bucket", "key", &Asked::Range(0..1), None)
        .unwrap();
    // The secrets are there.
    let sent = format!("{:?}", request.headers());
    for secret in ["SECRETID-4711", "SECRETSESSION-4711", "Signature="] {
        assert!(sent.contains(secret));
    }
    let token = server.seen()[0].header("authorization").map(str::to_string);
    assert_eq!(token.as_deref(), Some("SECRETCONTAINER-4711"));

    assert_no_secret("S3Request", &format!("{request:?}"));
    assert_no_secret("S3Access", &format!("{access:?}"));
    // What the client of the endpoints was asked, and what it answered.
    let url = Url::parse(&server.url(&path)).unwrap();
    let asked = EndpointRequest {
        method: Method::Get,
        url: &url,
        headers: vec![("Authorization", "SECRETCONTAINER-4711".to_string())],
        deadline: std::time::Instant::now() + Duration::from_secs(60),
    };
    assert_no_secret("EndpointRequest", &format!("{asked:?}"));
    let answer = outside.endpoints.send(&asked).unwrap();
    assert!(String::from_utf8_lossy(&answer.body).contains("SECRETKEY-4711"));
    assert_no_secret("EndpointAnswer", &format!("{answer:?}"));
    let found = access.chain().credentials().unwrap().unwrap();
    assert_no_secret("Credentials", &format!("{found:?}"));
    let options = RequestOptions {
        headers: request.headers().to_vec(),
        ..RequestOptions::default()
    };
    assert_no_secret("RequestOptions", &format!("{options:?}"));

    assert_eq!(send(request).unwrap(), b"x");
    server.faults(&object, [ServerFault::Status(403)]);
    let request = access
        .get("bucket", "key", &Asked::Range(0..1), None)
        .unwrap();
    let error = send(request).unwrap_err();
    assert_no_secret("the error of S3", &format!("{error} {error:?}"));

    server.put(&path, credentials[..100].to_vec());
    let failing = S3Access::new(outside).unwrap();
    let error = failing.get("bucket", "key", &WHOLE, None).unwrap_err();
    let shown = format!("{error} {error:?}");
    assert!(shown.contains("not a JSON object"), "{shown}");
    assert_no_secret("the error of the endpoint", &shown);

    let logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    // The logger was there, and `ureq` wrote of these requests to it.
    let address = server.addr().to_string();
    assert!(logged.iter().any(|line| line.contains(&address)));
    assert!(
        logged
            .iter()
            .any(|line| line.contains("HEADERS ARE REDACTED"))
    );
    for line in logged.iter() {
        assert_no_secret("the log", line);
    }
}
