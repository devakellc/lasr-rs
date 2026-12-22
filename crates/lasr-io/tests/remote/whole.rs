//! The most bytes that are read of a whole object (IO-15, EN-42): every
//! caller says how many it takes, and a server that sends more, or without
//! end, costs no more than that and one byte. Through the HTTP client alone
//! and through the scheduler, whose counters say what was read (IO-13).

use std::sync::Arc;

use lasr_io::{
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
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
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
            assert_eq!(server.seen().len(), before + 3);
        }
    }
}
