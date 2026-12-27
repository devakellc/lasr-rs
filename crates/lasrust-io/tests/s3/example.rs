//! The example `read_source`, with which the owner reads a private bucket by
//! hand: it runs here against the test server, since what it prints is the
//! record of that read.

use std::sync::Arc;

use super::Fakes;
use super::sources::{KEYS, sources};
use super::test_server::{Fault, TestServer};

#[path = "../../examples/read_source.rs"]
#[allow(dead_code)]
mod read_source;

/// The digest of `abcde` (`printf abcde | sha256sum`).
const ABCDE: &str = "sha256    36bbe50ed96841d10443bcb670d6554f0a34b761be67ec9c4a8ad2c0c44ca42c";

fn has(report: &read_source::Report, line: &str) -> bool {
    report.lines.iter().any(|l| l == line)
}

/// It shows the location without its password and its query string.
#[test]
fn it_prints_no_secret_of_its_argument() {
    let server = TestServer::start();
    server.put("/empty", Vec::new());
    server.put("/five", b"abcde".to_vec());
    let host = server.url("").replace("http://", "");
    let sources = sources(&Fakes::new(), &server, &KEYS);
    for name in ["empty", "five", "none"] {
        let text = format!("http://user:QZXJ@{host}/{name}?X-Amz-Signature=QZXJ");
        let report = read_source::report(&sources, &text, u64::MAX);
        assert_eq!(report.failed, name == "none");
        let shown = format!("{:?} {:?}", report.lines, report.errors);
        assert!(!shown.contains("QZXJ") && shown.contains(name), "{shown}");
        assert_eq!(has(&report, ABCDE), name == "five");
    }
    // Neither does the error for what is no location.
    let report = read_source::report(&sources, "http://user:QZXJ@/x?QZXJ", u64::MAX);
    assert!(report.failed);
    assert!(!format!("{:?}", report.errors).contains("QZXJ"));
}

/// It reads to the end of an object whose length no answer gives, and not
/// only the first piece.
#[test]
fn it_reads_to_the_end_without_a_length() {
    let server = TestServer::start();
    let piece = |range: &str, body: &str| Fault::Refuse {
        status: 206,
        headers: vec![("Content-Range".to_string(), format!("bytes {range}/*"))],
        body: body.to_string(),
    };
    let past = Fault::Refuse {
        status: 416,
        headers: Vec::new(),
        body: "<Error><Code>InvalidRange</Code></Error>".to_string(),
    };
    server.faults(
        "/bucket/key",
        [piece("0-2", "abc"), piece("3-4", "de"), past],
    );
    let sources = sources(&Fakes::new(), &server, &KEYS);
    let report = read_source::report(&sources, "s3://bucket/key", u64::MAX);
    assert!(!report.failed, "{:?}", report.errors);
    assert!(has(&report, "bytes     5") && has(&report, ABCDE));
    assert!(has(&report, "requests  3"));
}

/// Several pieces, a limit, and the region that the bucket reported.
#[test]
fn it_says_which_region_the_bucket_reported() {
    let server = TestServer::start();
    server.put("/bucket/key", vec![7; 9_000_000]);
    let sources = Arc::new(sources(&Fakes::new(), &server, &KEYS));
    let report = read_source::report(&sources, "s3://bucket/key", u64::MAX);
    assert!(has(&report, "bytes     9000000"), "{:?}", report.errors);
    assert!(has(&report, "region    not reported by the bucket"));
    let report = read_source::report(&sources, "s3://bucket/key", 5);
    assert!(has(&report, "bytes     5"));
    server.faults(
        "/bucket/key",
        [Fault::Refuse {
            status: 400,
            headers: vec![("x-amz-bucket-region".to_string(), "eu-west-3".to_string())],
            body: String::new(),
        }],
    );
    let report = read_source::report(&sources, "s3://bucket/key", 5);
    assert!(has(&report, "region    eu-west-3, reported by the bucket"));
}

/// A store that refuses the region that is given: the error names the
/// store's, and no line says that none was reported.
#[test]
fn it_does_not_contradict_the_error() {
    let server = TestServer::start();
    server.faults(
        "/bucket/key",
        [Fault::Refuse {
            status: 400,
            headers: vec![("x-amz-bucket-region".to_string(), "eu-west-3".to_string())],
            body: String::new(),
        }],
    );
    let env = [KEYS[0], KEYS[1], ("AWS_REGION", "us-west-2")];
    let sources = sources(&Fakes::new(), &server, &env);
    let report = read_source::report(&sources, "s3://bucket/key", 5);
    assert!(report.failed);
    assert!(
        report.errors[0].contains("eu-west-3"),
        "{:?}",
        report.errors
    );
    let region = report.lines.iter().find(|line| line.starts_with("region"));
    assert_eq!(region, None);
}
