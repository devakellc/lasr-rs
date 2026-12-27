//! S3 locations read as byte sources, through the I/O scheduler, from the
//! test server playing a store (IO-18 to IO-21 with IO-6 to IO-17): what
//! `src/s3/object.rs` decides for one attempt, seen from outside, with the
//! credential chain, the merging of ranges, the retries and the counters.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use lasrust_io::las::LasFile;
use lasrust_io::s3::Outside;
use lasrust_io::{
    Batch, BatchRead, ByteSource, ByteSources, Error, Failure, HttpSettings, Location, ReadKind,
    WarningKind,
};

use super::test_server::{Fault, Seen, TestServer};
use super::{Fakes, MOST, instance, json, lock, ok, refused, status};

pub(super) const KEYS: [(&str, &str); 2] =
    [("AWS_ACCESS_KEY_ID", "ENV"), ("AWS_SECRET_ACCESS_KEY", "s")];
const HOME: (&str, &str) = ("HOME", "/home/user");
const CONTAINER: (&str, &str) = ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/id");

/// Byte sources whose S3 endpoint is `server`, whose retries wait a
/// millisecond or so.
pub(super) fn sources(
    fakes: &Arc<Fakes>,
    server: &TestServer,
    env: &[(&str, &str)],
) -> Arc<ByteSources> {
    let url = server.url("");
    let outside: Outside = fakes.outside(&[env, &[("AWS_ENDPOINT_URL", &url)]].concat());
    let mut settings = HttpSettings::default();
    settings.scheduler.backoff = Duration::from_millis(1);
    Arc::new(ByteSources::with_outside(settings, outside))
}

fn open(sources: &ByteSources, text: &str) -> Arc<dyn ByteSource> {
    sources.open(&Location::parse(text).unwrap()).unwrap()
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i * 7 % 251) as u8).collect()
}

/// The key ID that signed a request, `None` when nothing did.
fn signed_by(seen: &Seen) -> Option<&str> {
    let (_, rest) = seen.header("authorization")?.split_once("Credential=")?;
    rest.split('/').next()
}

pub(super) fn code(status: u16, code: &str) -> Fault {
    Fault::Refuse {
        status,
        headers: Vec::new(),
        body: format!("<Error><Code>{code}</Code></Error>"),
    }
}

/// An object of S3 is a byte source as any other: its length from the first
/// answer, ranges clamped to it, the whole, metadata kept for the run, and a
/// name that is its location.
#[test]
fn an_object_of_s3_is_a_byte_source() {
    let server = TestServer::start();
    let data = pattern(1000);
    server.put("/bucket/a%20b/%C3%A9.laz", data.clone());
    let sources = sources(&Fakes::new(), &server, &KEYS);
    for text in ["s3://bucket/a b/\u{e9}.laz", "/vsis3/bucket/a b/\u{e9}.laz"] {
        let source = open(&sources, text);
        assert_eq!(source.location().to_string(), "s3://bucket/a b/\u{e9}.laz");
        assert_eq!(source.length(), None);
        assert_eq!(source.read(100..200).unwrap(), &data[100..200]);
        assert_eq!(source.length(), Some(1000));
        assert_eq!(source.read(900..5000).unwrap(), &data[900..]);
        assert!(source.read(1000..2000).unwrap().is_empty());
        assert_eq!(source.read_all(MOST).unwrap(), data);
        for _ in 0..3 {
            assert_eq!(source.read_metadata(0..50).unwrap(), &data[..50]);
        }
    }
    let seen = server.seen();
    // Three reads of point data for each open; metadata once, by object.
    assert_eq!(seen.len(), 2 * 3 + 1);
    assert!(seen.iter().all(|request| signed_by(request) == Some("ENV")));
    let total = sources.counts().total;
    assert_eq!(total.points.requests, 6);
    assert_eq!(total.metadata.requests, 1);
    assert_eq!(total.points.retries, 0);
}

/// One set of files, credentials and warnings for a run, whatever the number
/// of objects and threads: nothing is looked up before the first request, and
/// the warning about a profile is given once.
#[test]
fn what_s3_needs_is_looked_up_once_for_a_run() {
    let server = TestServer::start();
    for i in 0..24 {
        server.put(&format!("/bucket/{i}"), pattern(100));
    }
    let fakes = Fakes::new();
    fakes.file(
        "/home/user/.aws/config",
        "[default]\nregion = eu-west-1\nsso_session = x\naws_access_key_id = FILE\n\
         aws_secret_access_key = s\n",
    );
    let sources = sources(&fakes, &server, &[HOME]);
    assert!(lock(&fakes.read).is_empty());
    let threads: Vec<_> = (0..24)
        .map(|i| {
            let sources = Arc::clone(&sources);
            thread::spawn(move || {
                let source = open(&sources, &format!("s3://bucket/{i}"));
                source.read_all(MOST).unwrap()
            })
        })
        .collect();
    for thread in threads {
        assert_eq!(thread.join().unwrap(), pattern(100));
    }
    assert_eq!(lock(&fakes.read).len(), 2);
    let seen = server.seen();
    assert!(
        seen.iter()
            .all(|request| signed_by(request) == Some("FILE"))
    );
    let warnings = sources.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(matches!(
        warnings[0].kind,
        WarningKind::S3SettingsPassedOver { .. }
    ));
    assert_eq!(sources.warnings(), warnings);
}

/// Every attempt is signed anew, at the time it is made, and a retry with
/// the credentials of then.
#[test]
fn each_attempt_is_signed_when_it_is_made() {
    let server = TestServer::start();
    server.put("/bucket/key", b"x".to_vec());
    server.faults(
        "/bucket/key",
        [Fault::Status(503), Fault::Drop, code(503, "SlowDown")],
    );
    let fakes = Fakes::new();
    let mut outside = fakes.outside(&[KEYS[0], KEYS[1], ("AWS_ENDPOINT_URL", &server.url(""))]);
    // A clock that moves by a second each time it is read.
    let ticks = Arc::new(std::sync::Mutex::new(0));
    outside.clock = Arc::new(move || {
        *lock(&ticks) += 1;
        super::start() + Duration::from_secs(*lock(&ticks))
    });
    let mut settings = HttpSettings::default();
    settings.scheduler.backoff = Duration::from_millis(1);
    let sources = ByteSources::with_outside(settings, outside);
    assert_eq!(
        open(&sources, "s3://bucket/key").read_all(MOST).unwrap(),
        b"x"
    );
    let seen = server.seen();
    assert_eq!(seen.len(), 4);
    let dates: Vec<_> = seen
        .iter()
        .map(|r| r.header("x-amz-date").unwrap())
        .collect();
    let signatures: Vec<_> = seen
        .iter()
        .map(|r| r.header("authorization").unwrap())
        .collect();
    for pair in dates.windows(2).chain(signatures.windows(2)) {
        assert_ne!(pair[0], pair[1]);
    }
    let total = sources.counts().total;
    assert_eq!((total.points.requests, total.points.retries), (4, 3));
    assert_eq!(total.points.throttled, 2);
}

/// A range inside an object whose length is known never comes back short in
/// silence: neither when the server says 416 without the size, alone or for
/// ranges that were merged, nor when a 206 without the length ends early.
#[test]
fn a_range_inside_the_object_is_never_short() {
    let server = TestServer::start();
    server.put("/bucket/key", pattern(1000));
    let sources = sources(&Fakes::new(), &server, &KEYS);
    let source = open(&sources, "s3://bucket/key");
    // As long as no length is known, the code says that the end was passed.
    server.faults("/bucket/key", [code(416, "InvalidRange")]);
    assert!(source.read(5000..6000).unwrap().is_empty());
    assert_eq!(source.length(), None);
    assert_eq!(source.read(0..10).unwrap(), &pattern(1000)[..10]);
    assert_eq!(source.length(), Some(1000));
    let check = |error: Error| {
        assert_eq!(error.failure(), Some(Failure::Final));
        let text = error.to_string();
        assert!(
            text.contains("the object changed while it was read: it was 1000 bytes long"),
            "{text}"
        );
    };
    server.faults("/bucket/key", [code(416, "InvalidRange")]);
    check(source.read(100..200).unwrap_err());
    server.faults("/bucket/key", [code(416, "InvalidRange")]);
    let before = server.seen().len();
    let reads = [100..200, 300..400, 900..1500]
        .map(|range| BatchRead::range(Arc::clone(&source), range, ReadKind::Points));
    let mut failed = 0;
    for (_, read) in Batch::new(reads) {
        check(read.unwrap_err());
        failed += 1;
    }
    assert_eq!(failed, 3);
    assert_eq!(server.seen().len() - before, 1, "one request for the three");
    server.faults(
        "/bucket/key",
        [Fault::Refuse {
            status: 206,
            headers: vec![("Content-Range".to_string(), "bytes 100-104/*".to_string())],
            body: "abcde".to_string(),
        }],
    );
    check(source.read(100..200).unwrap_err());
    // Past the end nothing is asked for.
    let before = server.seen().len();
    assert!(source.read(1000..2000).unwrap().is_empty());
    assert_eq!(server.seen().len(), before);
}

/// Credentials that S3 keeps refusing, from an endpoint that has no others:
/// however many reads follow, the endpoint is asked once in 30 s for the
/// refusals (IO-19).
#[test]
fn an_endpoint_whose_credentials_are_refused_is_asked_every_30_s() {
    let server = TestServer::start();
    server.put("/bucket/key", b"x".to_vec());
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("SAME", None)));
    let sources = sources(&fakes, &server, &[CONTAINER]);
    let source = open(&sources, "s3://bucket/key");
    // The requests that a read sends, all of them refused.
    let refused = |requests| {
        let before = server.seen().len();
        server.faults(
            "/bucket/key",
            std::iter::repeat_n(code(400, "ExpiredToken"), requests),
        );
        let error = source.read_all(MOST).unwrap_err().to_string();
        assert!(error.contains("(ExpiredToken)"), "{error}");
        assert_eq!(server.seen().len() - before, requests);
    };
    // The first look-up, and once more for the first refusal, at once.
    refused(2);
    assert_eq!(fakes.asked().len(), 2);
    for at in [0, 1, 29] {
        fakes.at(at);
        for _ in 0..10 {
            refused(1);
        }
    }
    assert_eq!(fakes.asked().len(), 2);
    // S3 takes them after a while: they work without a request for others.
    assert_eq!(source.read_all(MOST).unwrap(), b"x");
    assert_eq!(fakes.asked().len(), 2);
    // After 30 s the next read asks before it sends anything.
    fakes.at(30);
    refused(1);
    refused(1);
    assert_eq!(fakes.asked().len(), 3);
    fakes.answer(|_| ok(json("NEW", None)));
    fakes.at(60);
    assert_eq!(source.read_all(MOST).unwrap(), b"x");
    assert_eq!(fakes.asked().len(), 4);
    assert_eq!(signed_by(server.seen().last().unwrap()), Some("NEW"));
    // An endpoint that fails when it is asked for others: its failure, once.
    server.faults("/bucket/key", [code(400, "ExpiredToken")]);
    fakes.answer(|_| status(403));
    let sent = server.seen().len();
    fakes.at(90);
    for _ in 0..10 {
        let error = source.read_all(MOST).unwrap_err().to_string();
        assert!(error.contains("it answered 403"), "{error}");
    }
    assert_eq!((fakes.asked().len(), server.seen().len()), (5, sent + 1));
}

/// A bucket that refuses the credentials does not keep those that take them
/// from being read (IO-19).
#[test]
fn a_bucket_that_refuses_the_credentials_stops_no_other() {
    let server = TestServer::start();
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("SAME", None)));
    let sources = sources(&fakes, &server, &[CONTAINER]);
    server.put("/good/key", b"x".to_vec());
    server.faults(
        "/bad/key",
        std::iter::repeat_n(code(400, "InvalidToken"), 11),
    );
    for at in 0..10 {
        fakes.at(at);
        let error = open(&sources, "s3://bad/key").read_all(MOST).unwrap_err();
        assert!(error.to_string().contains("(InvalidToken)"), "{error}");
        assert_eq!(
            open(&sources, "s3://good/key").read_all(MOST).unwrap(),
            b"x"
        );
    }
    assert_eq!(fakes.asked().len(), 2);
}

/// The region that a bucket reports is given only when it is written as
/// those of AWS are: a server may send back a key.
#[test]
fn a_reported_region_that_is_no_name_of_one_is_not_given() {
    let server = TestServer::start();
    server.put("/bucket/key", b"x".to_vec());
    server.faults(
        "/bucket/key",
        [Fault::Refuse {
            status: 400,
            headers: vec![("x-amz-bucket-region".to_string(), "AKIAQZXJ".to_string())],
            body: String::new(),
        }],
    );
    let sources = sources(&Fakes::new(), &server, &KEYS);
    let source = open(&sources, "s3://bucket/key");
    assert_eq!(source.read_all(MOST).unwrap(), b"x");
    let authorization = server.seen()[1]
        .header("authorization")
        .unwrap()
        .to_string();
    assert!(authorization.contains("/AKIAQZXJ/"), "it was followed");
    assert_eq!(sources.reported_region(source.location()), None);
}

/// Of the body of a refusal, 64 KiB are read and no more, whatever its size.
#[test]
fn the_body_of_a_refusal_is_read_to_a_limit() {
    let server = TestServer::start();
    let body = format!(
        "<Error><Code>AccessDenied</Code><Message>{}</Message></Error>",
        "x".repeat(8 << 20)
    );
    server.faults(
        "/bucket/key",
        [Fault::Refuse {
            status: 403,
            headers: Vec::new(),
            body,
        }],
    );
    let sources = sources(&Fakes::new(), &server, &KEYS);
    let error = open(&sources, "s3://bucket/key")
        .read_all(MOST)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Refused));
    assert_eq!(sources.counts().total.points.bytes, 64 << 10);
}

/// Requests to S3 go through the proxy of the environment (IO-16).
#[test]
fn requests_go_through_the_proxy() {
    let server = TestServer::start();
    server.put("/bucket/key", b"x".to_vec());
    let proxy = TestServer::start();
    let proxy_url = proxy.url("");
    let read = |env: &[(&str, &str)]| {
        let sources = sources(&Fakes::new(), &server, &[&KEYS[..], env].concat());
        assert_eq!(
            open(&sources, "s3://bucket/key").read_all(MOST).unwrap(),
            b"x"
        );
        proxy.connections()
    };
    let variable = ("HTTP_PROXY", proxy_url.as_str());
    assert_eq!(read(&[]), 0);
    assert_eq!(read(&[variable]), 1);
    assert_eq!(read(&[variable, ("NO_PROXY", "127.0.0.1")]), 1);
}

/// The first object of a bucket learns its region, the others are asked for
/// there at once; a request made again for the region is no retry.
#[test]
fn the_region_of_a_bucket_is_learned_once() {
    let server = TestServer::start();
    server.put("/bucket/a", b"a".to_vec());
    server.put("/bucket/b", b"b".to_vec());
    let redirect = Fault::Refuse {
        status: 301,
        headers: vec![
            ("x-amz-bucket-region".to_string(), "eu-west-3".to_string()),
            ("Location".to_string(), server.url("/elsewhere")),
        ],
        body: "<Error><Code>PermanentRedirect</Code></Error>".to_string(),
    };
    server.faults("/bucket/a", [redirect]);
    let sources = sources(&Fakes::new(), &server, &KEYS);
    assert_eq!(
        open(&sources, "s3://bucket/a").read_all(MOST).unwrap(),
        b"a"
    );
    assert_eq!(
        open(&sources, "s3://bucket/b").read_all(MOST).unwrap(),
        b"b"
    );
    let seen = server.seen();
    let paths: Vec<_> = seen.iter().map(Seen::path).collect();
    // Location is not followed.
    assert_eq!(paths, ["/bucket/a", "/bucket/a", "/bucket/b"]);
    for (request, region) in seen.iter().zip(["us-east-1", "eu-west-3", "eu-west-3"]) {
        let authorization = request.header("authorization").unwrap();
        assert!(
            authorization.contains(&format!("/{region}/s3/")),
            "{authorization}"
        );
    }
    let bucket = |text| Location::parse(text).unwrap();
    let reported = sources.reported_region(&bucket("s3://bucket/c"));
    assert_eq!(reported.as_deref(), Some("eu-west-3"));
    assert_eq!(sources.reported_region(&bucket("s3://other/c")), None);
    let total = sources.counts().total;
    assert_eq!((total.points.requests, total.points.retries), (3, 0));
    // The body was read to its end: one connection served all.
    assert_eq!(server.connections(), 1);
}

/// Credentials that expire while requests are in flight: every read
/// completes, and the endpoint is asked once, not once for each request that
/// was refused.
#[test]
fn credentials_that_expire_in_flight_are_renewed_once() {
    const READS: usize = 8;
    let server = TestServer::start();
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("OLD", None)));
    let sources = sources(&fakes, &server, &[CONTAINER]);
    server.put("/bucket/first", b"x".to_vec());
    assert_eq!(
        open(&sources, "s3://bucket/first").read_all(MOST).unwrap(),
        b"x"
    );
    fakes.answer(|_| ok(json("NEW", None)));
    fakes.at(60);
    let reads = (0..READS).map(|i| {
        let path = format!("/bucket/{i}");
        server.put(&path, pattern(100 + i));
        // All of them are in flight with the old credentials when the first
        // is refused.
        server.faults(
            &path,
            [Fault::HoldThen(READS, Box::new(code(400, "ExpiredToken")))],
        );
        BatchRead::whole(
            open(&sources, &format!("s3://bucket/{i}")),
            ReadKind::Points,
            MOST,
        )
    });
    let batch = Batch::new(reads.collect::<Vec<_>>());
    for (i, read) in batch {
        assert_eq!(read.unwrap(), pattern(100 + i));
    }
    assert_eq!(fakes.asked().len(), 2);
    let seen = server.seen();
    let by = |id| seen.iter().filter(|r| signed_by(r) == Some(id)).count();
    assert_eq!((by("OLD"), by("NEW")), (1 + READS, READS));
    assert_eq!(sources.counts().total.points.retries, 0);
}

/// A credential endpoint that fails had its own attempts: the reads that need
/// it end with its error, as it is, without a request to S3 and without the
/// retries of IO-9, which would meet the same error (IO-19).
#[test]
fn a_credential_endpoint_that_fails_ends_the_reads() {
    let server = TestServer::start();
    let fakes = Fakes::new();
    fakes.answer(|_| Err(refused()));
    let sources = sources(&fakes, &server, &[CONTAINER]);
    let source = open(&sources, "s3://bucket/key");
    let mut reads: Vec<BatchRead> = (0..4)
        .map(|i| {
            BatchRead::range(
                Arc::clone(&source),
                i * 1_000_000..i * 1_000_000 + 10,
                ReadKind::Points,
            )
        })
        .collect();
    reads.push(BatchRead::whole(source, ReadKind::Metadata, MOST));
    for (_, read) in Batch::new(reads) {
        let error = read.unwrap_err();
        assert!(matches!(error, Error::S3Setup { .. }), "{error:?}");
        assert!(error.is_transient());
        assert!(
            error
                .to_string()
                .contains("the container credential endpoint")
        );
    }
    // The three attempts on the endpoint, shared by all.
    assert_eq!(fakes.asked().len(), 3);
    assert!(server.seen().is_empty());
    let total = sources.counts().total;
    assert_eq!(total.points.retries + total.metadata.retries, 0);
    // Later it works again.
    server.put("/bucket/key", b"x".to_vec());
    fakes.answer(|_| ok(json("ID", None)));
    fakes.at(30);
    assert_eq!(
        open(&sources, "s3://bucket/key").read_all(MOST).unwrap(),
        b"x"
    );
}

/// What cannot be set up is an error when the location is opened, and a
/// setup refused by name when it is read.
#[test]
fn a_setup_that_cannot_be_used_is_an_error() {
    let server = TestServer::start();
    let fakes = Fakes::new();
    let location = Location::parse("s3://bucket/key").unwrap();
    let broken = sources(&fakes, &server, &[KEYS[0], KEYS[1], ("AWS_REGION", "a/b")]);
    for _ in 0..2 {
        let error = broken.open(&location).unwrap_err();
        assert!(error.to_string().contains("AWS_REGION: it is not a region"));
    }
    // Another location is opened all the same.
    server.put("/plain", b"x".to_vec());
    assert_eq!(
        open(&broken, &server.url("/plain")).read_all(MOST).unwrap(),
        b"x"
    );
    let role = ("AWS_WEB_IDENTITY_TOKEN_FILE", "/x");
    let unsupported = sources(&fakes, &server, &[role]);
    let error = unsupported
        .open(&location)
        .unwrap()
        .read_all(MOST)
        .unwrap_err();
    assert!(matches!(error, Error::S3Unsupported { .. }), "{error:?}");
    assert_eq!(server.seen().len(), 1);
}

/// Failures keep the kinds that IO-9 and IO-17 go by, and only a missing key
/// is said not to be found.
#[test]
fn failures_of_s3_keep_their_kinds() {
    let server = TestServer::start();
    let signed = sources(&Fakes::new(), &server, &KEYS);
    for (fault, failure, requests) in [
        (code(404, "NoSuchKey"), Failure::NotFound, 1),
        (code(403, "AccessDenied"), Failure::Refused, 1),
        (code(404, "NoSuchBucket"), Failure::Access, 1),
        (code(503, "SlowDown"), Failure::Throttled, 6),
        (code(400, "RequestTimeout"), Failure::TransientStatus, 6),
        (code(409, "OperationAborted"), Failure::TransientStatus, 6),
        // Not counted as throttling answers, though their status is that of one
        // (IO-13).
        (code(503, "OperationAborted"), Failure::TransientStatus, 6),
        (code(503, "RequestTimeout"), Failure::TransientStatus, 6),
    ] {
        let before = server.seen().len();
        let throttled = signed.counts().total.points.throttled;
        server.faults("/bucket/key", std::iter::repeat_n(fault, requests));
        let error = open(&signed, "s3://bucket/key").read_all(MOST).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{error}");
        assert_eq!(error.is_not_found(), failure == Failure::NotFound);
        assert_eq!(server.seen().len() - before, requests, "{error}");
        let throttled = signed.counts().total.points.throttled - throttled;
        let expected = if failure == Failure::Throttled { 6 } else { 0 };
        assert_eq!(throttled, expected, "{error}");
        let attempts = format!("({requests} attempt");
        assert!(error.to_string().contains(&attempts), "{error}");
    }
}

/// A refusal of the credentials says in which of the shared files they are,
/// and neither the path, nor the profile, nor the keys.
#[test]
fn a_refusal_names_the_file_of_the_keys() {
    let server = TestServer::start();
    for (file, section) in [("credentials", ""), ("config", "profile ")] {
        let fakes = Fakes::new();
        fakes.file(
            &format!("/home/user/.aws/{file}"),
            &format!("[{section}qzxj]\naws_access_key_id=QZXJ\naws_secret_access_key=QZXJ\n"),
        );
        let signed = sources(&fakes, &server, &[HOME, ("AWS_PROFILE", "qzxj")]);
        server.faults("/bucket/key", [code(403, "InvalidAccessKeyId")]);
        let error = open(&signed, "s3://bucket/key").read_all(MOST).unwrap_err();
        let said = error.to_string();
        let named = format!("(from the AWS profile in ~/.aws/{file})");
        assert!(said.contains(&named), "{said}");
        let shown = format!("{said} {error:?}").to_lowercase();
        assert!(
            !shown.contains("qzxj") && !shown.contains("/home"),
            "{said}"
        );
    }
}

/// A refusal of the credentials says which endpoint gave them.
#[test]
fn a_refusal_names_the_endpoint_of_the_keys() {
    let server = TestServer::start();
    let metadata = ("AWS_EC2_METADATA_DISABLED", "false");
    for (env, named) in [
        (CONTAINER, "(from the container credential endpoint)"),
        (metadata, "(from the EC2 metadata service)"),
    ] {
        let fakes = Fakes::new();
        fakes.answer(move |asked| match env == metadata {
            true => instance(asked, &json("ID", Some(3600))),
            false => ok(json("ID", Some(3600))),
        });
        let signed = sources(&fakes, &server, &[env]);
        server.faults("/bucket/key", [code(403, "InvalidAccessKeyId")]);
        let error = open(&signed, "s3://bucket/key").read_all(MOST).unwrap_err();
        assert!(error.to_string().contains(named), "{error}");
    }
}

/// Cancelling a run while a thread waits for credentials: the reads end at
/// once, whatever the endpoint does.
#[test]
fn cancelling_does_not_wait_for_credentials() {
    let server = TestServer::start();
    let fakes = Fakes::new();
    let (reached, wait_reached) = std::sync::mpsc::channel();
    let (release, wait_release) = std::sync::mpsc::channel::<()>();
    let wait_release = std::sync::Mutex::new(wait_release);
    fakes.answer(move |_| {
        let _ = reached.send(());
        let _ = lock(&wait_release).recv();
        status(403)
    });
    let sources = sources(&fakes, &server, &[CONTAINER]);
    let source = open(&sources, "s3://bucket/key");
    let read = thread::spawn(move || source.read_all(MOST));
    wait_reached.recv_timeout(Duration::from_secs(60)).unwrap();
    sources.cancel();
    let error = read.join().unwrap().unwrap_err();
    assert!(matches!(error, Error::Cancelled { .. }), "{error:?}");
    drop(release);
    assert!(server.seen().is_empty());
}

/// An object of S3 read whole is of as many bytes as its reader takes at most,
/// and not of one more, whatever the attempt: after a retry, and signed again
/// for the region that the bucket reports or with renewed credentials.
#[test]
fn a_whole_object_has_a_maximum_on_every_attempt() {
    let moved = || Fault::Refuse {
        status: 301,
        headers: vec![("x-amz-bucket-region".into(), "eu-west-3".into())],
        body: "<Error><Code>PermanentRedirect</Code></Error>".into(),
    };
    let expired = || code(400, "ExpiredToken");
    for first in [
        vec![],
        vec![Fault::Status(503)],
        vec![moved()],
        vec![expired()],
        vec![moved(), expired()],
    ] {
        for kind in [ReadKind::Points, ReadKind::Metadata] {
            for framing in [Fault::Pass, Fault::Chunked(None)] {
                for (most, fits) in [(1000, true), (999, false)] {
                    let server = TestServer::start();
                    server.put("/bucket/key", pattern(1000));
                    // At another store, a region is followed when none is set.
                    // The endpoint gives other keys each time it is asked.
                    let (fakes, asked) = (Fakes::new(), AtomicUsize::new(0));
                    fakes.answer(move |_| {
                        let n = asked.fetch_add(1, Ordering::SeqCst);
                        ok(json(&format!("KEY{n}"), None))
                    });
                    let sources = sources(&fakes, &server, &[CONTAINER]);
                    let faults = first.iter().cloned().chain([framing.clone()]);
                    server.faults("/bucket/key", faults);
                    let source = open(&sources, "s3://bucket/key");
                    let read = match kind {
                        ReadKind::Points => source.read_all(most),
                        ReadKind::Metadata => source.read_all_metadata(most),
                    };
                    assert_eq!(server.seen().len(), first.len() + 1, "asked for again");
                    let renewals = first.iter().filter(|f| **f == expired()).count();
                    let last = server.seen().pop().unwrap();
                    assert_eq!(signed_by(&last), Some(&*format!("KEY{renewals}")));
                    match read {
                        Ok(bytes) => assert!(fits && bytes == pattern(1000)),
                        Err(error) => {
                            assert!(!fits && error.is_too_long(), "{error}");
                            assert!(error.to_string().contains("999 bytes"), "{error}");
                        }
                    }
                }
            }
        }
    }
}

/// A LAZ file whose two point counts disagree has its chunk table read when it
/// is opened (IO-24). When S3 refuses that read, for the run or for the object,
/// the file does not open, rather than open with no list of its chunks.
#[test]
fn a_refused_chunk_table_ends_the_opening() {
    let from = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/synthetic/defects/counts_legacy_smaller.laz"
    );
    for (refusal, run) in [
        (code(400, "ExpiredToken"), true),
        (code(403, "AccessDenied"), false),
    ] {
        let server = TestServer::start();
        server.put("/bucket/a.laz", std::fs::read(from).unwrap());
        let sources = sources(&Fakes::new(), &server, &KEYS);
        // The first request brings the header, the second the table.
        server.faults("/bucket/a.laz", [Fault::Pass, refusal]);
        let error = LasFile::open(open(&sources, "s3://bucket/a.laz")).unwrap_err();
        assert_eq!(error.concerns_run(), run, "{error}");
        assert_eq!(server.seen().len(), 2);
        let file = LasFile::open(open(&sources, "s3://bucket/a.laz")).unwrap();
        assert_eq!(file.units().unwrap().unwrap().len(), 10);
    }
}
