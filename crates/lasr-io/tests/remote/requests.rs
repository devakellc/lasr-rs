//! Requests and answers: the length of an object (IO-1), the query string
//! (IO-3), messages (IO-4), status codes, `Range`, redirects, encodings and
//! the size of answers (IO-15), and the kinds of failure that IO-6, IO-9 and
//! IO-17 tell apart.

use std::net::TcpListener;
use std::sync::Arc;
use std::thread;

use lasr_io::{ByteSource, ByteSources, Environment, Error, Failure, HttpSettings, Location};

use crate::test_server::{Fault, TestServer};
use crate::{client, object, pattern, within};

/// The length is learned from the first ranged answer, never from a request
/// of its own (IO-1).
#[test]
fn the_length_comes_from_the_first_ranged_answer() {
    let server = TestServer::start();
    let bytes = pattern(1000);
    server.put("/tile.laz", bytes.clone());
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    assert_eq!(tile.length(), None);
    assert_eq!(tile.read(0..100).unwrap(), &bytes[..100]);
    assert_eq!(tile.length(), Some(1000));
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].header("range"), Some("bytes=0-99"));
}

#[test]
fn ranges_past_the_end_are_clamped() {
    let server = TestServer::start();
    let bytes = pattern(1000);
    server.put("/tile.laz", bytes.clone());
    let client = client(&[]);
    // A range that runs past the end is answered up to the end.
    let tile = object(&client, &server.url("/tile.laz"));
    assert_eq!(tile.read(990..1010).unwrap(), &bytes[990..]);
    assert_eq!(tile.length(), Some(1000));
    // A range past the end, with the length unknown: 416, no bytes, and the
    // length from `Content-Range: bytes */1000`.
    let fresh = object(&client, &server.url("/tile.laz"));
    assert!(fresh.read(1000..1100).unwrap().is_empty());
    assert_eq!(fresh.length(), Some(1000));
    // With the length known, nothing past the end is asked for.
    let before = server.seen().len();
    assert!(fresh.read(2000..3000).unwrap().is_empty());
    assert_eq!(fresh.read(900..2000).unwrap(), &bytes[900..]);
    let seen = server.seen();
    assert_eq!(seen.len(), before + 1);
    assert_eq!(seen[before].header("range"), Some("bytes=900-999"));
    // An empty range makes no request.
    assert!(fresh.read(10..10).unwrap().is_empty());
    assert_eq!(server.seen().len(), before + 1);
}

/// A whole object is one request without `Range`, as an EPT tile is (IO-40).
#[test]
fn a_whole_object_is_one_request_without_range() {
    let server = TestServer::start();
    let bytes = pattern(5000);
    server.put("/ept-data/0-0-0-0.laz", bytes.clone());
    let client = client(&[]);
    let tile = object(&client, &server.url("/ept-data/0-0-0-0.laz"));
    assert_eq!(tile.read_all().unwrap(), bytes);
    assert_eq!(tile.length(), Some(5000));
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("range"), None);
}

/// A 200 answer to a ranged request is an error, except when the whole
/// object was asked for (IO-15).
#[test]
fn a_server_that_ignores_range() {
    let server = TestServer::start();
    let bytes = pattern(1000);
    server.put("/tile.laz", bytes.clone());
    server.faults("/tile.laz", vec![Fault::IgnoreRange; 4]);
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let error = tile.read(100..200).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final));
    assert!(error.to_string().contains("ignores Range"), "{error}");
    assert_eq!(tile.length(), None);
    // A range from 0 that holds the whole object asked for the whole object.
    assert_eq!(tile.read(0..1000).unwrap(), bytes);
    assert_eq!(tile.read(0..65536).unwrap(), bytes);
    assert_eq!(tile.length(), Some(1000));
    // A request for the whole object asks for no range.
    assert_eq!(tile.read_all().unwrap(), bytes);
}

/// Redirects are followed for plain URLs, and the range is asked of the new
/// URL (IO-15).
#[test]
fn redirects_are_followed_for_plain_urls() {
    let server = TestServer::start();
    let bytes = pattern(1000);
    server.put("/store/tile.laz", bytes.clone());
    server.faults("/tile.laz", [Fault::Redirect(302, "/hop".into())]);
    let absolute = server.url("/store/tile.laz");
    server.faults("/hop", [Fault::Redirect(307, absolute)]);
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    assert_eq!(tile.read(10..20).unwrap(), &bytes[10..20]);
    let seen = server.seen();
    let paths: Vec<_> = seen.iter().map(|s| s.path().to_string()).collect();
    assert_eq!(paths, ["/tile.laz", "/hop", "/store/tile.laz"]);
    assert!(
        seen.iter()
            .all(|s| s.header("range") == Some("bytes=10-19"))
    );
    // A relative Location is resolved as RFC 3986 says: dot segments
    // removed, and a query string alone replaces the request's (F8 of the
    // review).
    server.put("/a/c.json", b"{}".to_vec());
    server.put("/a/b/ept.json", b"[]".to_vec());
    server.faults("/a/b/ept.json", [Fault::Redirect(302, "../c.json".into())]);
    let ept = object(&client, &server.url("/a/b/ept.json?v=1"));
    assert_eq!(ept.read_all().unwrap(), b"{}");
    server.faults("/a/b/ept.json", [Fault::Redirect(302, "?v=2".into())]);
    let ept = object(&client, &server.url("/a/b/ept.json?v=1"));
    assert_eq!(ept.read_all().unwrap(), b"[]");
    let targets: Vec<_> = server
        .seen()
        .into_iter()
        .skip(3)
        .map(|s| s.target)
        .collect();
    assert_eq!(
        targets,
        [
            "/a/b/ept.json?v=1",
            "/a/c.json",
            "/a/b/ept.json?v=1",
            "/a/b/ept.json?v=2"
        ]
    );
    // A Location with an @ after the host, as a server may send it, is
    // followed: only a URL that a user gives is refused for it.
    server.put("/u@v/x.laz", pattern(10));
    let target = format!(
        "{}?GoogleAccessId=sa@proj&Signature=s",
        server.url("/u@v/x.laz")
    );
    server.faults("/signed.laz", [Fault::Redirect(302, target)]);
    let signed = object(&client, &server.url("/signed.laz"));
    assert_eq!(signed.read_all().unwrap(), pattern(10));
    let last = server.seen().pop().unwrap();
    assert_eq!(last.target, "/u@v/x.laz?GoogleAccessId=sa@proj&Signature=s");
    assert!(lasr_io::Url::parse(&server.url("/u@v/x.laz")).is_err());
    // A loop of redirects ends with an error.
    server.faults("/loop", vec![Fault::Redirect(301, "/loop".into()); 20]);
    let error = object(&client, &server.url("/loop"))
        .read(0..1)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final));
    assert!(
        error.to_string().contains("more than 10 redirects"),
        "{error}"
    );
}

/// `ureq` stops `read_to_vec` at 10 MB; answers of any size are accepted
/// (IO-15).
#[test]
fn answers_larger_than_the_default_body_limit() {
    let server = TestServer::start();
    let bytes = pattern(12 << 20);
    server.put("/big.laz", bytes.clone());
    let client = client(&[]);
    let big = object(&client, &server.url("/big.laz"));
    assert_eq!(big.read_all().unwrap().len(), bytes.len());
    let range = 1..(12 << 20) as u64;
    assert!(big.read(range).unwrap() == bytes[1..]);
}

/// Requests ask for no content encoding, and an answer that has one anyway
/// is refused: its bytes are not those of the object (IO-15).
#[test]
fn an_encoded_answer_is_refused() {
    let server = TestServer::start();
    let bytes = pattern(100);
    server.put("/hierarchy.json", bytes.clone());
    let encoded = |value: &str| Fault::Header("Content-Encoding".into(), value.into());
    server.faults(
        "/hierarchy.json",
        [
            encoded("gzip"),
            encoded("br"),
            encoded("identity"),
            encoded("Identity"),
        ],
    );
    let client = client(&[]);
    let hierarchy = object(&client, &server.url("/hierarchy.json"));
    for encoding in ["gzip", "br"] {
        let error = hierarchy.read_all().unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final), "{error}");
        assert!(
            error
                .to_string()
                .contains(&format!("encoded with {encoding}")),
            "{error}"
        );
    }
    assert_eq!(hierarchy.read_all().unwrap(), bytes);
    assert_eq!(hierarchy.read(0..4).unwrap(), &bytes[..4]);
    for seen in server.seen() {
        assert_eq!(seen.header("accept-encoding"), Some("identity"));
    }
    // Every value of every header counts, and a transfer coding other than
    // chunked is refused too: `ureq` would remove the chunks only.
    let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
    server.faults(
        "/hierarchy.json",
        [
            Fault::Headers(vec![
                pair("Content-Encoding", "identity"),
                pair("Content-Encoding", "gzip"),
            ]),
            Fault::Header("Content-Encoding".into(), "identity, br".into()),
            Fault::Header("Transfer-Encoding".into(), "gzip, chunked".into()),
        ],
    );
    for coding in [
        "encoded with gzip",
        "encoded with br",
        "transfer coding gzip",
    ] {
        let error = hierarchy.read_all().unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final), "{error}");
        assert!(error.to_string().contains(coding), "{coding}: {error}");
    }
}

/// The body of a 206 is bounded by its `Content-Range`: no more than one
/// byte past it is read, a body longer than the range or a `Content-Length`
/// that contradicts it is final, and only a connection that ended early is
/// a lost connection (F1 of the review).
#[test]
fn the_body_of_a_range_is_bounded_by_its_content_range() {
    let server = TestServer::start();
    let bytes = pattern(1000);
    server.put("/tile.laz", bytes.clone());
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let cases = [
        // A chunked body that never ends: it would never return.
        (
            Fault::Endless,
            Failure::Final,
            "longer than its Content-Range, 10 bytes",
        ),
        (
            Fault::ContentLength(40 << 20),
            Failure::Final,
            "Content-Length, 41943040 bytes, contradicts its Content-Range, 10 bytes",
        ),
        (
            Fault::ContentLength(5),
            Failure::Final,
            "contradicts its Content-Range",
        ),
        (
            Fault::Chunked(Some(5)),
            Failure::Final,
            "ends after 5 bytes, short of",
        ),
        (
            Fault::Unframed(Some(5)),
            Failure::ConnectionLost,
            "connection ended after 5 bytes",
        ),
        (
            Fault::Truncate(5),
            Failure::ConnectionLost,
            "connection ended before",
        ),
    ];
    // An unbounded read of the endless body would never return: each read
    // runs under the watchdog of `within`.
    let tile = Arc::new(tile);
    for (fault, failure, cause) in cases {
        server.faults("/tile.laz", [fault.clone()]);
        let reader = Arc::clone(&tile);
        let error = within(move || reader.read(0..10)).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{fault:?}: {error}");
        assert!(error.to_string().contains(cause), "{fault:?}: {error}");
    }
    // Framed with chunks, or not at all, a complete body is taken.
    server.faults("/tile.laz", [Fault::Chunked(None), Fault::Unframed(None)]);
    assert_eq!(tile.read(0..10).unwrap(), &bytes[..10]);
    assert_eq!(tile.read(10..20).unwrap(), &bytes[10..20]);
}

/// A whole object whose end is only the end of the connection is taken, but
/// it does not give the length of the object, since a cut connection looks
/// the same (F10 of the review).
#[test]
fn an_unframed_whole_object_gives_no_length() {
    let server = TestServer::start();
    let bytes = pattern(1000);
    server.put("/ept.json", bytes.clone());
    server.faults(
        "/ept.json",
        [
            Fault::Unframed(Some(500)),
            Fault::Unframed(None),
            Fault::Chunked(None),
        ],
    );
    let client = client(&[]);
    let cut = object(&client, &server.url("/ept.json"));
    assert_eq!(cut.read_all().unwrap(), &bytes[..500]);
    assert_eq!(cut.length(), None);
    let whole = object(&client, &server.url("/ept.json"));
    assert_eq!(whole.read_all().unwrap(), bytes);
    assert_eq!(whole.length(), None);
    let chunked = object(&client, &server.url("/ept.json"));
    assert_eq!(chunked.read_all().unwrap(), bytes);
    assert_eq!(chunked.length(), Some(1000));
}

/// An answer that gives another length than the one learned is final: the
/// object changed while it was read (F9 of the review).
#[test]
fn an_object_that_changes_while_it_is_read() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    tile.read(0..100).unwrap();
    assert_eq!(tile.length(), Some(1000));
    // The object grows: a read across the old end must not return new bytes.
    server.put("/tile.laz", pattern(2000));
    let error = tile.read(900..2000).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    let message = error.to_string();
    assert!(message.contains("changed while it was read"), "{message}");
    assert!(
        message.contains("1000 bytes long and is now 2000"),
        "{message}"
    );
    // It shrinks.
    server.put("/tile.laz", pattern(500));
    let error = tile.read(0..10).unwrap_err();
    assert!(error.to_string().contains("is now 500"), "{error}");
    let error = tile.read_all().unwrap_err();
    assert!(error.to_string().contains("is now 500"), "{error}");
    assert_eq!(tile.length(), Some(1000));
}

/// A name that does not resolve is a connection that could not be opened,
/// and says so (F5 of the review). `.invalid` never resolves (RFC 6761).
#[test]
fn a_name_that_does_not_resolve() {
    let client = client(&[]);
    let error = object(&client, "http://lasr-rs-test.invalid/x.laz")
        .read(0..10)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::ConnectFailed), "{error}");
    assert!(
        error.to_string().contains("could not be resolved"),
        "{error}"
    );
}

/// The query string is sent with every request for a URL and for the URLs
/// derived from it (IO-3, IO-41).
#[test]
fn the_query_string_is_sent_with_every_request() {
    let server = TestServer::start();
    server.put("/data/ept.json", b"{}".to_vec());
    server.put("/data/ept-hierarchy/0-0-0-0.json", b"{}".to_vec());
    server.put("/data/ept-data/0-0-0-0.laz", pattern(100));
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let ept = Location::parse(&server.url("/data/ept.json?sig=abc&t=1")).unwrap();
    sources.open(&ept).unwrap().read_all().unwrap();
    let hierarchy = ept.resolve("ept-hierarchy/0-0-0-0.json").unwrap();
    let hierarchy = sources.open(&hierarchy).unwrap();
    hierarchy.read_all().unwrap();
    let tile = sources
        .open(&ept.resolve("ept-data/0-0-0-0.laz").unwrap())
        .unwrap();
    tile.read(0..10).unwrap();
    tile.read_all().unwrap();
    let targets: Vec<_> = server.seen().into_iter().map(|s| s.target).collect();
    assert_eq!(
        targets,
        [
            "/data/ept.json?sig=abc&t=1",
            "/data/ept-hierarchy/0-0-0-0.json?sig=abc&t=1",
            "/data/ept-data/0-0-0-0.laz?sig=abc&t=1",
            "/data/ept-data/0-0-0-0.laz?sig=abc&t=1",
        ]
    );
}

/// Each way a request fails gives the kind of failure that the retries
/// (IO-9) and the limit of requests in flight (IO-6) need, and a missing
/// object is not found (IO-17).
#[test]
fn failures_are_classified() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    let cases = [
        (Fault::Status(429), Failure::Throttled),
        (Fault::Status(503), Failure::Throttled),
        (Fault::Status(408), Failure::TransientStatus),
        (Fault::Status(500), Failure::TransientStatus),
        (Fault::Status(502), Failure::TransientStatus),
        (Fault::Status(504), Failure::TransientStatus),
        (Fault::Status(404), Failure::NotFound),
        (Fault::Status(410), Failure::NotFound),
        (Fault::Status(403), Failure::Final),
        (Fault::Status(400), Failure::Final),
        (Fault::Drop, Failure::ConnectionLost),
        (Fault::Reset, Failure::ConnectionLost),
        (Fault::Truncate(10), Failure::ConnectionLost),
    ];
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    for (fault, failure) in cases {
        server.faults("/tile.laz", [fault.clone()]);
        let error = tile.read(0..100).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{fault:?}: {error}");
        assert_eq!(error.is_not_found(), failure == Failure::NotFound);
        assert_eq!(
            error.failure().unwrap().is_transient(),
            !matches!(failure, Failure::NotFound | Failure::Final)
        );
        let message = error.to_string();
        assert!(message.contains("bytes 0-99"), "{message}");
        assert!(message.contains(&server.url("/tile.laz")), "{message}");
    }
    // A missing object.
    let missing = object(&client, &server.url("/missing.laz"))
        .read_all()
        .unwrap_err();
    assert!(missing.is_not_found(), "{missing}");
    assert!(missing.to_string().contains("404 Not Found"), "{missing}");
    // A port where nothing listens.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let refused = object(&client, &format!("http://127.0.0.1:{port}/x"))
        .read(0..1)
        .unwrap_err();
    assert_eq!(refused.failure(), Some(Failure::ConnectFailed), "{refused}");
}

/// A throttling answer leaves its connection open for the next request.
#[test]
fn error_answers_keep_their_connection() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(100));
    server.faults(
        "/tile.laz",
        [Fault::Status(503), Fault::Status(500), Fault::Status(404)],
    );
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    for _ in 0..3 {
        assert!(tile.read(0..10).is_err());
    }
    assert_eq!(tile.read(0..10).unwrap().len(), 10);
    assert_eq!(server.connections(), 1);
}

/// No message holds the query string or the credentials of a URL (IO-4),
/// whatever the failure.
#[test]
fn no_message_contains_a_query_string() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    let faults = [
        Fault::Status(503),
        Fault::Status(403),
        Fault::Drop,
        Fault::Truncate(5),
        Fault::IgnoreRange,
        Fault::Redirect(302, "/elsewhere?X-Amz-Signature=secret2".into()),
    ];
    let client = client(&[]);
    let query = "?X-Amz-Signature=secret&X-Amz-Credential=key";
    let target = format!("http://user:password@{}/tile.laz{query}", server.addr());
    let tile = object(&client, &target);
    let mut errors: Vec<Error> = Vec::new();
    for fault in faults {
        server.faults("/tile.laz", [fault]);
        errors.push(tile.read(100..200).unwrap_err());
    }
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let refused = format!("http://user:password@127.0.0.1:{port}/x{query}");
    errors.push(object(&client, &refused).read(0..1).unwrap_err());
    for error in &errors {
        for shown in [error.to_string(), format!("{error:?}")] {
            for secret in ["secret", "password", "user:", "X-Amz", "?"] {
                assert!(!shown.contains(secret), "{secret} in {shown}");
            }
        }
        assert!(error.to_string().contains("bytes "), "{error}");
    }
    assert!(errors[0].to_string().contains(&server.url("/tile.laz")));
    // The query and the credentials did reach the server.
    let seen = server.seen();
    assert!(seen[0].target.ends_with(query), "{}", seen[0].target);
    assert!(
        seen[0]
            .header("authorization")
            .is_some_and(|v| v.starts_with("Basic "))
    );
    assert!(format!("{tile:?}").contains("/tile.laz"));
    assert!(!format!("{tile:?}").contains("secret"));
}

/// One client serves many threads at once.
#[test]
fn many_threads_share_a_client() {
    let server = TestServer::start();
    let bytes = Arc::new(pattern(64 << 10));
    server.put("/tile.laz", bytes.to_vec());
    let client = client(&[]);
    let tile = Arc::new(object(&client, &server.url("/tile.laz")));
    let threads: Vec<_> = (0..16u64)
        .map(|t| {
            let tile = Arc::clone(&tile);
            let bytes = Arc::clone(&bytes);
            thread::spawn(move || {
                for i in 0..20u64 {
                    let start = (t * 4099 + i * 1013) % (64 << 10);
                    let end = start + 1 + (t * 31 + i * 17) % 4000;
                    let read = tile.read(start..end).unwrap();
                    let end = end.min(64 << 10);
                    assert_eq!(read, &bytes[start as usize..end as usize]);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(server.seen().len(), 16 * 20);
}

/// Opening a remote location makes the client once, from the settings and
/// the environment, and an unreadable bundle is an error that names it.
#[test]
fn byte_sources_open_urls_with_one_client() {
    let server = TestServer::start();
    server.put("/a.laz", pattern(10));
    server.put("/b.laz", pattern(20));
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let a = sources
        .open(&Location::parse(&server.url("/a.laz")).unwrap())
        .unwrap();
    let b = sources
        .open(&Location::parse(&server.url("/b.laz")).unwrap())
        .unwrap();
    assert_eq!(a.read_all().unwrap().len(), 10);
    assert_eq!(b.read_all().unwrap().len(), 20);
    assert_eq!(server.connections(), 1);
    let client = sources.http_client().unwrap();
    assert_eq!(client.connections_opened().values().sum::<u64>(), 1);

    let env = Environment::from_pairs([("AWS_CA_BUNDLE", "/no/such/bundle.pem")]);
    let broken = ByteSources::new(HttpSettings::default(), env);
    let error = broken
        .open(&Location::parse(&server.url("/a.laz")).unwrap())
        .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("AWS_CA_BUNDLE"), "{message}");
    assert!(message.contains("bundle.pem"), "{message}");
}
