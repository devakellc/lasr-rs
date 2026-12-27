//! The most bytes that are read of a whole object (IO-15, EN-42): every
//! caller says how many it takes, and a server that sends more, or without
//! end, costs no more than that and one byte. Through the HTTP client alone
//! and through the scheduler, whose counters say what was read (IO-13).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;

use lasrust_io::{
    Batch, BatchRead, ByteSource, ByteSources, Counts, Environment, Error, Failure, HttpSettings,
    Location, ReadKind,
};

use crate::test_server::{Fault, TestServer};
use crate::{client, object, pattern, within};

fn sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
}

/// One read of the whole object at `/a`, of at most `most` bytes, through a
/// scheduler of its own, with its counters.
fn read(server: &TestServer, kind: ReadKind, most: u64) -> (Result<Vec<u8>, Error>, Counts) {
    let sources = sources();
    let source = sources
        .open(&Location::parse(&server.url("/a")).unwrap())
        .unwrap();
    within(move || {
        let read = match kind {
            ReadKind::Points => source.read_all(most),
            ReadKind::Metadata => source.read_all_metadata(most),
        };
        let total = sources.counts().total;
        let (own, other) = match kind {
            ReadKind::Points => (total.points, total.metadata),
            ReadKind::Metadata => (total.metadata, total.points),
        };
        assert_eq!(other, Counts::default());
        (read, own)
    })
}

/// That a read was refused as too long, in one request, with an error that
/// names the object and the most.
fn is_refused(error: &Error, most: u64) {
    assert_eq!(error.failure(), Some(Failure::TooLong), "{error}");
    assert!(error.is_too_long() && !Failure::TooLong.is_transient());
    // Of the object, and not of the run (IO-17).
    assert!(!error.concerns_run(), "{error}");
    let text = error.to_string();
    assert!(text.contains("/a failed"), "{text}");
    assert!(
        text.contains(&format!("more than the {most} bytes that are read of it")),
        "{text}"
    );
}

/// An object of exactly the most is read, one of a byte more is not, whether
/// the answer says how long it is, comes in chunks, or ends with the
/// connection. What is announced as longer is not read at all; what is not,
/// up to the byte that is too many. It is asked for once.
#[test]
fn an_object_of_the_most_is_read_and_no_longer_one() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    let client = client(&[]);
    for fault in [Fault::Pass, Fault::Chunked(None), Fault::Unframed(None)] {
        let read_of_999 = if fault == Fault::Pass { 0 } else { 1000 };
        for kind in [ReadKind::Points, ReadKind::Metadata] {
            server.faults("/a", [fault.clone(), fault.clone()]);
            let before = server.seen().len();
            let (whole, counts) = read(&server, kind, 1000);
            assert_eq!(whole.unwrap(), pattern(1000), "{fault:?}");
            assert_eq!(
                (counts.requests, counts.bytes, counts.retries),
                (1, 1000, 0)
            );
            let (long, counts) = read(&server, kind, 999);
            is_refused(&long.unwrap_err(), 999);
            assert_eq!(
                (counts.requests, counts.bytes, counts.retries),
                (1, read_of_999, 0),
                "{fault:?}"
            );
            assert_eq!(server.seen().len(), before + 2);
        }
        // The client alone, as `HttpObject` reads with it.
        server.faults("/a", [fault.clone(), fault.clone()]);
        let whole = object(&client, &server.url("/a"));
        assert_eq!(whole.read_all(1000).unwrap(), pattern(1000));
        is_refused(&whole.read_all(999).unwrap_err(), 999);
    }
}

/// Bodies that have no end: in chunks that go on, and under a
/// `Content-Length` of a petabyte. The first costs the most and a byte, the
/// second nothing; also behind a redirect.
#[test]
fn an_object_without_end_costs_no_more_than_the_most() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    server.put("/b", pattern(1000));
    let most = 3 << 20;
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        for (faults, bytes) in [
            (vec![("/a", Fault::Endless)], most + 1),
            (vec![("/a", Fault::ContentLength(1 << 50))], 0),
            (
                vec![
                    ("/a", Fault::Redirect(302, "/b".into())),
                    ("/b", Fault::Endless),
                ],
                most + 1,
            ),
        ] {
            let requests = faults.len() as u64;
            for (path, fault) in faults {
                server.faults(path, [fault]);
            }
            let (long, counts) = read(&server, kind, most);
            is_refused(&long.unwrap_err(), most);
            assert_eq!(
                (counts.requests, counts.bytes, counts.retries),
                (requests, bytes, 0)
            );
        }
    }
}

/// A `Content-Length` that is shorter than what the server holds is the
/// length of the object, as it is for a range.
#[test]
fn a_false_length_within_the_most_is_what_is_read() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    server.faults("/a", [Fault::ContentLength(10)]);
    let (whole, counts) = read(&server, ReadKind::Points, 999);
    assert_eq!(whole.unwrap(), pattern(10));
    assert_eq!(counts.bytes, 10);
}

/// Two reads of one object that take different numbers of bytes each get what
/// they asked for: neither waits for the request of the other nor is refused
/// for it. Once metadata is kept, a read that takes less than it holds is
/// refused without a request.
#[test]
fn each_read_has_its_own_most() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    let location = Location::parse(&server.url("/a")).unwrap();
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        let sources = sources();
        let source = sources.open(&location).unwrap();
        let before = server.seen().len();
        let mosts = [999, 1000, 5000, 1000];
        let batch = Batch::new(mosts.map(|most| BatchRead::whole(Arc::clone(&source), kind, most)));
        let mut read: Vec<_> = within(move || batch.collect());
        read.sort_by_key(|(index, _)| *index);
        is_refused(read[0].1.as_ref().unwrap_err(), 999);
        for (_, whole) in &read[1..] {
            assert_eq!(whole.as_ref().unwrap(), &pattern(1000));
        }
        // The two reads of the same most share a request.
        assert_eq!(server.seen().len(), before + 3);
        if kind == ReadKind::Metadata {
            is_refused(&source.read_all_metadata(999).unwrap_err(), 999);
            assert_eq!(source.read_all_metadata(1000).unwrap(), pattern(1000));
            assert_eq!(source.read_metadata(10..20).unwrap(), pattern(1000)[10..20]);
            // Past the end too, by a source that does not know the length.
            let other = sources.open(&location).unwrap();
            let end = other.read_metadata(990..2000).unwrap();
            assert_eq!(end, pattern(1000)[990..]);
            assert!(other.read_metadata(5000..6000).unwrap().is_empty());
            assert_eq!(server.seen().len(), before + 3);
        }
    }
}

/// The most may be any number, the largest too.
#[test]
fn the_most_may_be_the_largest_number() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    for fault in [Fault::Pass, Fault::Chunked(None), Fault::Unframed(None)] {
        server.faults("/a", [fault]);
        let (whole, _) = read(&server, ReadKind::Points, u64::MAX);
        assert_eq!(whole.unwrap(), pattern(1000));
    }
}

/// An answer whose end only the end of the connection marks may have been
/// cut. Once the length of the object is known, a shorter body is a lost
/// connection, which the scheduler tries again, and a longer one an object
/// that changed.
#[test]
fn a_cut_body_is_told_by_the_length_known() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    let sources = sources();
    let scheduled = sources
        .open(&Location::parse(&server.url("/a")).unwrap())
        .unwrap();
    let direct: Arc<dyn ByteSource> = Arc::new(object(&client(&[]), &server.url("/a")));
    for (source, retries) in [(direct, false), (scheduled, true)] {
        // The length is not known: the body is taken.
        server.faults("/a", [Fault::Unframed(Some(500))]);
        assert_eq!(source.read_all(2000).unwrap().len(), 500);
        assert_eq!(source.length(), None);
        assert_eq!(source.read_all(2000).unwrap().len(), 1000);
        server.faults("/a", [Fault::Unframed(None), Fault::Unframed(Some(500))]);
        assert_eq!(source.read_all(2000).unwrap().len(), 1000);
        let cut = source.read_all(2000);
        if retries {
            assert_eq!(cut.unwrap(), pattern(1000));
        } else {
            assert_eq!(cut.unwrap_err().failure(), Some(Failure::ConnectionLost));
        }
        server.put("/a", pattern(1200));
        server.faults("/a", [Fault::Unframed(None)]);
        let error = source.read_all(2000).unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final));
        assert!(
            error.to_string().contains("changed while it was read"),
            "{error}"
        );
        server.put("/a", pattern(1000));
    }
    assert_eq!(sources.counts().total.points.retries, 1);
}

/// A server that answers every request with these bytes, then closes.
fn answering(answer: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        let _ = stream.read(&mut request);
        let _ = stream.write_all(answer);
    });
    url
}

/// HTTP/1.0 has no chunks: their framing would be taken for the object.
#[test]
fn an_http_1_0_answer_in_chunks_is_refused() {
    let url =
        answering(b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n");
    let error = object(&client(&[]), &url).read_all(100).unwrap_err();
    assert!(error.to_string().contains("HTTP/1.0"), "{error}");
    // A refusal keeps its status, which says whether to try again.
    let refused = |answer| {
        let url = answering(answer);
        object(&client(&[]), &url).read_all(100).unwrap_err()
    };
    let error = refused(
        b"HTTP/1.0 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
    );
    assert!(error.is_not_found(), "{error}");
    let error = refused(
        b"HTTP/1.0 503 Slow Down\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
    );
    assert!(error.failure().unwrap().is_transient(), "{error}");
}

/// A range up to the largest number, and an answer that claims it all: the
/// numbers are not added past their end.
#[test]
fn the_longest_range_does_not_overflow() {
    let url = answering(
        b"HTTP/1.1 206 Partial Content\r\nConnection: close\r\n\
          Content-Range: bytes 0-18446744073709551614/*\r\n\r\nabc",
    );
    let error = object(&client(&[]), &url).read(0..u64::MAX).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::ConnectionLost), "{error}");
}

/// The error of an object that is too long takes the advice of its reader,
/// such as the setting to raise; no other error does. The settings of a run
/// are those of its sources, which a test can lower.
#[test]
fn a_reader_names_its_setting_in_the_error() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    let mut settings = HttpSettings::default();
    assert_eq!(
        (settings.max_vpc_bytes, settings.max_tile_bytes),
        (512 << 20, 64 << 20)
    );
    settings.max_vpc_bytes = 999;
    let sources = ByteSources::new(settings, Environment::default());
    let open = |path| sources.open(&Location::parse(&server.url(path)).unwrap());
    let read = |path| {
        open(path)
            .unwrap()
            .read_all_metadata(sources.settings().max_vpc_bytes)
            .map_err(|error| error.advising("raise max_vpc_bytes, or download it"))
    };
    let error = read("/a").unwrap_err();
    is_refused(&error, 999);
    assert!(
        error
            .to_string()
            .contains("; raise max_vpc_bytes, or download it"),
        "{error}"
    );
    let missing = read("/b").unwrap_err();
    assert!(!missing.to_string().contains("raise"), "{missing}");
}
