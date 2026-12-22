//! The I/O scheduler through the public interface (5.2): sources opened by
//! `ByteSources`, batches of reads, the counters of IO-13, merged ranges
//! (IO-10), missing units (IO-17) and cancelling (EN-43). On the system
//! clock, these tests assert on requests, bytes and outcomes, never on time;
//! the rules that depend on time are tested on a clock of the tests' own, in
//! the unit tests of the scheduler.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lasr_io::{
    Batch, BatchRead, ByteSource, ByteSources, Environment, Error, Failure, HttpSettings, Location,
    ReadKind,
};

use crate::test_server::{Fault, TestServer};
use crate::{host_key, pattern, within, within_or};

/// Byte sources whose retries wait a millisecond or so.
fn sources(settings: HttpSettings) -> Arc<ByteSources> {
    Arc::new(ByteSources::new(settings, Environment::default()))
}

fn quick() -> HttpSettings {
    let mut settings = HttpSettings::default();
    settings.scheduler.backoff = Duration::from_millis(1);
    settings
}

fn open(sources: &ByteSources, url: &str) -> Arc<dyn ByteSource> {
    sources.open(&Location::parse(url).unwrap()).unwrap()
}

/// What a script of faults gives a read: its attempts, whether it succeeds,
/// the throttling answers it meets and the bytes of bodies sent.
struct Expected {
    attempts: u64,
    ok: bool,
    throttled: u64,
    bytes: u64,
}

/// Follows IO-9: an attempt meets the next fault, or none; a final one ends
/// the read, a transient one is retried up to five times.
fn expect(script: &[Fault], size: u64) -> Expected {
    let mut expected = Expected {
        attempts: 0,
        ok: false,
        throttled: 0,
        bytes: 0,
    };
    for attempt in 0..6 {
        expected.attempts += 1;
        let Some(fault) = script.get(attempt) else {
            expected.ok = true;
            expected.bytes += size;
            return expected;
        };
        match fault {
            Fault::Status(429 | 503) => expected.throttled += 1,
            Fault::Status(404) => return expected,
            Fault::Truncate(bytes) => expected.bytes += *bytes as u64,
            _ => {}
        }
    }
    expected
}

/// The faults of read `j`: transient ones mixed in, a missing object now and
/// then, and one read that runs out of retries.
fn script(j: usize) -> Vec<Fault> {
    if j == 100 {
        return vec![Fault::Status(503); 6];
    }
    let mut faults = Vec::new();
    if j % 5 == 1 {
        faults.push(Fault::Status(503));
    }
    if j % 7 == 2 {
        faults.extend([Fault::Status(500), Fault::Drop]);
    }
    if j % 11 == 3 {
        faults.push(Fault::Truncate(7));
    }
    if j % 13 == 4 {
        faults.extend([Fault::Status(429), Fault::Status(429), Fault::Reset]);
    }
    if j % 17 == 5 {
        faults.push(Fault::Status(404));
    }
    faults
}

/// 24 callers at once on two hosts, 192 reads in all, three times the start
/// of the limit, with faults mixed in: every read ends as its faults say, no
/// caller waits for ever, and the counters of each host and kind add up to
/// what its server saw: requests, bytes, retries, throttling answers and
/// connections.
#[test]
fn many_callers_with_faults_end_with_exact_counters() {
    let servers = [TestServer::start(), TestServer::start()];
    let size = 100u64;
    let sources = sources(quick());
    let mut expected: BTreeMap<String, [Expected; 2]> = BTreeMap::new();
    for server in &servers {
        expected.insert(
            host_key(server),
            [0, 1].map(|_| Expected {
                attempts: 0,
                ok: true,
                throttled: 0,
                bytes: 0,
            }),
        );
    }
    let mut outcomes = Vec::new();
    for j in 0..192usize {
        let server = &servers[j % 2];
        let path = format!("/t/{j}");
        server.put(&path, pattern(1000));
        let script = script(j);
        server.faults(&path, script.clone());
        let one = expect(&script, size);
        // Callers of even rank read point data, of odd rank metadata.
        let kind = (j / 8) % 2;
        let sum = &mut expected.get_mut(&host_key(server)).unwrap()[kind];
        sum.attempts += one.attempts;
        sum.throttled += one.throttled;
        sum.bytes += one.bytes;
        outcomes.push((server.url(&path), kind, one.ok, one.attempts));
    }
    // The reads that have not returned and since when, and the longest that
    // have, for the failure of the watchdog.
    let started = Instant::now();
    let reading: Arc<Mutex<BTreeMap<String, Instant>>> = Arc::default();
    let returned: Arc<Mutex<Vec<(Duration, String)>>> = Arc::default();
    let callers: Vec<_> = outcomes
        .chunks(8)
        .map(|reads| {
            let sources = Arc::clone(&sources);
            let reads = reads.to_vec();
            let reading = Arc::clone(&reading);
            let returned = Arc::clone(&returned);
            thread::spawn(move || {
                for (url, kind, ok, attempts) in reads {
                    let source = open(&sources, &url);
                    let since = Instant::now();
                    reading.lock().unwrap().insert(url.clone(), since);
                    let read = if kind == 0 {
                        source.read(0..size)
                    } else {
                        source.read_metadata(Some(0..size))
                    };
                    reading.lock().unwrap().remove(&url);
                    returned
                        .lock()
                        .unwrap()
                        .push((since.elapsed(), url.clone()));
                    match read {
                        Ok(bytes) => {
                            assert!(ok, "{url} succeeded");
                            assert_eq!(bytes, pattern(1000)[..size as usize]);
                        }
                        Err(error) => {
                            assert!(!ok, "{url}: {error}");
                            let message = error.to_string();
                            let shown = match attempts {
                                1 => "(1 attempt)".to_string(),
                                n => format!("({n} attempts)"),
                            };
                            assert!(message.contains(&shown), "{message}");
                        }
                    }
                }
            })
        })
        .collect();
    let describe = || {
        let mut text = format!(
            "after {:.3} s: {sources:?}\n{:#?}\nreads that have not returned:\n",
            started.elapsed().as_secs_f64(),
            sources.counts()
        );
        for (url, since) in reading.lock().unwrap().iter() {
            text += &format!("  {url}, for {:.3} s\n", since.elapsed().as_secs_f64());
        }
        let mut returned = returned.lock().unwrap().clone();
        returned.sort_by_key(|(took, _)| std::cmp::Reverse(*took));
        text += &format!("{} reads have returned; the longest:\n", returned.len());
        for (took, url) in returned.iter().take(12) {
            text += &format!("  {url}, {:.3} s\n", took.as_secs_f64());
        }
        for server in &servers {
            text += &server.describe();
        }
        text
    };
    within_or(
        move || {
            for caller in callers {
                caller.join().unwrap();
            }
        },
        describe,
    );
    let counts = sources.counts();
    for server in &servers {
        let host = &counts.hosts[&host_key(server)];
        let sums = &expected[&host_key(server)];
        for (counts, sum) in [(&host.points, &sums[0]), (&host.metadata, &sums[1])] {
            assert_eq!(counts.requests, sum.attempts);
            assert_eq!(counts.retries, sum.attempts - 48);
            assert_eq!(counts.throttled, sum.throttled);
            assert_eq!(counts.bytes, sum.bytes);
        }
        let seen = server.seen().len() as u64;
        assert_eq!(host.points.requests + host.metadata.requests, seen);
        assert_eq!(host.points.bytes + host.metadata.bytes, server.body_bytes());
        assert_eq!(host.connections, server.connections() as u64);
    }
    let total = &counts.total;
    let seen: usize = servers.iter().map(|server| server.seen().len()).sum();
    assert_eq!(total.points.requests + total.metadata.requests, seen as u64);
    // Three times as many reads as the start of the limit: some waited.
    assert!(total.points.waiting + total.metadata.waiting > Duration::ZERO);
    assert_eq!(total.points.refetched + total.metadata.refetched, 0);
}

/// Ranges of one object merge when the gap is at most 64 KiB and the request
/// at most 8 MiB (IO-10): at each limit and one byte past it, out of order,
/// overlapping, repeated, and across the end of the object. Each read gets
/// its own bytes; the server sees the merged ranges.
#[test]
fn ranges_merge_at_the_limits_of_io10() {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    let server = TestServer::start();
    let length = 30 * MIB;
    let object = pattern(length as usize);
    server.put("/c.copc.laz", object.clone());
    let sources = sources(quick());
    let source = open(&sources, &server.url("/c.copc.laz"));
    let ranges = [
        // A gap of exactly 64 KiB: one request.
        100..200,
        0..100,
        200 + 64 * KIB..300 + 64 * KIB,
        // A gap of 64 KiB and one byte: two requests.
        MIB..MIB + 10,
        MIB + 10 + 64 * KIB + 1..MIB + 20 + 64 * KIB + 1,
        // Exactly 8 MiB: one request; overlapping and repeated ranges.
        4 * MIB..6 * MIB,
        5 * MIB..12 * MIB,
        5 * MIB..12 * MIB,
        // 8 MiB and one byte: two requests.
        14 * MIB..16 * MIB,
        16 * MIB..22 * MIB + 1,
        // Across the end of the object: up to the end, and nothing past it.
        30 * MIB - 10..30 * MIB + 10,
        30 * MIB + 20..30 * MIB + 30,
    ];
    let batch = Batch::new(
        ranges
            .iter()
            .map(|range| BatchRead::range(Arc::clone(&source), range.clone(), ReadKind::Points)),
    );
    let mut reads: Vec<_> = batch.collect();
    reads.sort_by_key(|(index, _)| *index);
    for ((index, read), range) in reads.into_iter().zip(&ranges) {
        let start = range.start.min(length) as usize;
        let end = range.end.min(length) as usize;
        assert_eq!(read.unwrap(), object[start..end], "{index}");
    }
    let mut asked: Vec<String> = server
        .seen()
        .iter()
        .filter_map(|seen| seen.header("range").map(str::to_string))
        .collect();
    asked.sort();
    let mut expected: Vec<String> = [
        (0, 300 + 64 * KIB),
        (MIB, MIB + 10),
        (MIB + 10 + 64 * KIB + 1, MIB + 20 + 64 * KIB + 1),
        (4 * MIB, 12 * MIB),
        (14 * MIB, 16 * MIB),
        (16 * MIB, 22 * MIB + 1),
        (30 * MIB - 10, 30 * MIB + 30),
    ]
    .iter()
    .map(|(start, end)| format!("bytes={start}-{}", end - 1))
    .collect();
    expected.sort();
    assert_eq!(asked, expected);
    let points = sources.counts().total.points;
    assert_eq!(points.requests, 7);
}

/// What IO-17 needs of the scheduler: in a batch of tiles, a missing tile
/// and one that cannot be fetched after its retries give their own errors
/// while the others arrive, so that a reader skips them when asked, or
/// fails the run, cancelling what is left.
#[test]
fn a_missing_unit_fails_or_is_skipped_as_asked() {
    let server = TestServer::start();
    for i in [0, 1, 3, 4] {
        server.put(&format!("/ept-data/0-0-0-{i}.laz"), pattern(500 + i));
    }
    server.faults("/ept-data/0-0-0-4.laz", vec![Fault::Status(503); 6]);

    /// The tiles read, and those skipped with their errors, by index.
    type Tiles = (BTreeMap<usize, Vec<u8>>, BTreeMap<usize, Error>);

    /// Reads the tiles; skips those that cannot be read when allowed, else
    /// cancels the run and fails with the first error.
    fn read_tiles(
        sources: &ByteSources,
        server: &TestServer,
        allow_missing: bool,
    ) -> Result<Tiles, Error> {
        let tiles: Vec<_> = (0..5)
            .map(|i| open(sources, &server.url(&format!("/ept-data/0-0-0-{i}.laz"))))
            .collect();
        let batch = Batch::new(
            tiles
                .iter()
                .map(|tile| BatchRead::whole(Arc::clone(tile), ReadKind::Points)),
        );
        let mut read = BTreeMap::new();
        let mut skipped = BTreeMap::new();
        for (index, result) in batch {
            match result {
                Ok(bytes) => {
                    read.insert(index, bytes);
                }
                Err(error) if allow_missing => {
                    skipped.insert(index, error);
                }
                Err(error) => {
                    sources.cancel();
                    return Err(error);
                }
            }
        }
        Ok((read, skipped))
    }

    let allowed = sources(quick());
    let (read, skipped) = read_tiles(&allowed, &server, true).unwrap();
    assert_eq!(read.keys().copied().collect::<Vec<_>>(), [0, 1, 3]);
    for (index, bytes) in &read {
        assert_eq!(*bytes, pattern(500 + index));
    }
    assert!(skipped[&2].is_not_found(), "{}", skipped[&2]);
    assert!(skipped[&2].to_string().contains("(1 attempt)"));
    assert_eq!(skipped[&4].failure(), Some(Failure::Throttled));
    assert!(skipped[&4].to_string().contains("(6 attempts)"));

    // Without the option, the first unit that cannot be read fails the run;
    // later reads fail as cancelled, without a request. (Requests of the
    // batch that were in flight when it was cancelled may still reach the
    // server: what is checked is that the later read never does.)
    let strict = sources(quick());
    let error = read_tiles(&strict, &server, false).unwrap_err();
    assert!(error.is_not_found(), "{error}");
    server.put("/ept-data/later.laz", pattern(10));
    let after = open(&strict, &server.url("/ept-data/later.laz")).read_all();
    assert!(matches!(after, Err(Error::Cancelled { .. })), "{after:?}");
    assert!(
        server
            .seen()
            .iter()
            .all(|seen| seen.path() != "/ept-data/later.laz")
    );
}

/// The errors that the scheduler makes, after the retries and on
/// cancelling, hold no query string and no credential (IO-4).
#[test]
fn scheduled_errors_hold_no_query_string() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults("/tile.laz", vec![Fault::Status(503); 6]);
    let query = "?X-Amz-Signature=secret&X-Amz-Credential=key";
    let target = format!("http://user:password@{}/tile.laz{query}", server.addr());
    let sources = sources(quick());
    let tile = open(&sources, &target);
    let retried = tile.read(0..10).unwrap_err();
    sources.cancel();
    let cancelled = tile.read(0..10).unwrap_err();
    assert!(matches!(cancelled, Error::Cancelled { .. }));
    for error in [&retried, &cancelled] {
        for shown in [error.to_string(), format!("{error:?}")] {
            for secret in ["secret", "password", "user:", "X-Amz", "?"] {
                assert!(!shown.contains(secret), "{secret} in {shown}");
            }
            assert!(shown.contains("/tile.laz"), "{shown}");
        }
    }
    assert!(retried.to_string().contains("(6 attempts)"), "{retried}");
    assert!(server.seen()[0].target.ends_with(query));
}

/// Cancelling through `ByteSources` ends a read that a stalled server
/// would hold for an hour, at once; local files are not concerned, and the
/// counters stay available.
#[test]
fn cancelling_the_sources_ends_a_stalled_read() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults("/tile.laz", [Fault::Stall]);
    let mut settings = HttpSettings::default();
    settings.read_timeout = Duration::from_secs(3600);
    settings.headers_timeout = Duration::from_secs(3600);
    let sources = sources(settings);
    let tile = open(&sources, &server.url("/tile.laz"));
    let reader = {
        let tile = Arc::clone(&tile);
        thread::spawn(move || tile.read(0..10))
    };
    while server.seen().is_empty() {
        thread::yield_now();
    }
    sources.cancel();
    let read = within(move || reader.join().unwrap());
    assert!(matches!(read, Err(Error::Cancelled { .. })), "{read:?}");
    let counts = sources.counts();
    assert_eq!(counts.total.points.requests, 1);
    assert_eq!(counts.hosts[&host_key(&server)].connections, 1);
    // A local file is still read.
    let path = crate::temp_file("cancelled.bin", b"local");
    assert_eq!(open(&sources, &path).read_all().unwrap(), b"local");
}

/// A run over local files opens no scheduler: its counters are empty.
#[test]
fn local_files_count_nothing() {
    let path = crate::temp_file("local-counts.bin", b"0123456789");
    let sources = sources(HttpSettings::default());
    let file = open(&sources, &path);
    let batch = Batch::new([
        BatchRead::range(Arc::clone(&file), 2..4, ReadKind::Points),
        BatchRead::whole(file, ReadKind::Metadata),
    ]);
    assert_eq!(batch.count(), 2);
    assert_eq!(sources.counts(), lasr_io::IoCounts::default());
}

/// On the system clock, the end of an interval is an event of its own: a
/// limit that is raised starts the requests that wait at once, with no other
/// event (IO-6). Here eight requests wait at a server that sends nothing, so
/// that no request ends and no byte arrives; at the end of the interval of
/// 100 ms the limit is raised on trial and four more reach the server. The
/// raise brings nothing and is taken back, and no other request ever starts.
/// Without a minimum rate, which would cap the limit at 1 here.
#[test]
fn the_limit_grows_at_the_end_of_an_interval_without_another_event() {
    let server = TestServer::start();
    server.limit_rate();
    // Nothing else may happen: no read times out while the test waits.
    let mut settings = quick();
    settings.scheduler.interval = Duration::from_millis(100);
    settings.min_body_rate = 0;
    settings.read_timeout = Duration::from_secs(3600);
    settings.headers_timeout = Duration::from_secs(3600);
    let sources = sources(settings);
    let reads: Vec<BatchRead> = (0..40)
        .map(|i| {
            let path = format!("/t/{i}");
            server.put(&path, pattern(10_000));
            BatchRead::whole(open(&sources, &server.url(&path)), ReadKind::Points)
        })
        .collect();
    let batch = Batch::new(reads);
    let deadline = Instant::now() + Duration::from_secs(60);
    while server.waiting() < 12 {
        assert!(Instant::now() < deadline, "the limit did not grow");
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(server.seen().len(), 12);

    // Let every body go, so that the batch ends.
    let reader = thread::spawn(move || batch.count());
    while !reader.is_finished() {
        server.grant(1 << 20, None);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(reader.join().unwrap(), 40);
}

/// An object read whole through `open_whole` may be as long as it says, and
/// no byte longer, whether its answer announces its length or not; its
/// ranges are not concerned.
#[test]
fn an_object_longer_than_the_most_is_refused() {
    let server = TestServer::start();
    server.put("/a", pattern(1000));
    let location = Location::parse(&server.url("/a")).unwrap();
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        for fault in [Fault::Pass, Fault::Chunked(None), Fault::Unframed(None)] {
            let read = |most| {
                let sources = sources(quick());
                server.faults("/a", [fault.clone()]);
                let before = server.seen().len();
                let source = sources.open_whole(&location, most).unwrap();
                let read = match kind {
                    ReadKind::Points => source.read_all(),
                    ReadKind::Metadata => source.read_metadata(None),
                };
                assert_eq!(server.seen().len(), before + 1, "asked for again");
                (read, sources.counts().total)
            };
            assert_eq!(read(1000).0.unwrap(), pattern(1000), "{fault:?}");
            let (refused, counts) = read(999);
            let error = refused.unwrap_err();
            assert_eq!(error.failure(), Some(Failure::Final), "{error}");
            assert!(error.to_string().contains("more than the 999"), "{error}");
            // Announced, its body is not read.
            let bytes = counts.points.bytes + counts.metadata.bytes;
            assert_eq!(bytes, if fault == Fault::Pass { 0 } else { 1000 });
        }
    }
    let sources = sources(quick());
    let source = sources.open_whole(&location, 10).unwrap();
    assert_eq!(source.read(100..200).unwrap(), pattern(1000)[100..200]);
}
