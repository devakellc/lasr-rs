//! Tests of the scheduler against the test server (VF-6), on a clock that
//! only the test moves and with the jitter the test gives: the limit of IO-6
//! under throttling and as the rate grows, at 1 and at the ceiling; the
//! waits of IO-9; every kind of failure through the retries; the cache of
//! metadata (IO-11); cancelling; and counters checked against what the
//! server saw (IO-13). The server limits its rate as the test grants bytes,
//! so that the bytes of each interval are those the test chose.
//!
//! The tests wait for states, never for time: a state not reached within a
//! minute fails the test instead of hanging the suite. The client's own
//! bounds run on the wall clock (IO-8, D33): the tests whose requests wait
//! at the server for the test turn them off, so that only the test's clock
//! counts.

mod empty;
mod joined;
mod kept;
mod panics;
mod unwanted;

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::clock::ManualClock;
use super::*;
use crate::batch::{Batch, BatchRead};
use crate::copc::{CopcFile, Query};
use crate::env::Environment;
use crate::http::test_server::{CLOSED_PORT, Fault, TestServer};
use crate::las::Selection;
use crate::settings::HttpSettings;

const KIB: usize = 1 << 10;
/// The most bytes that these tests read of a whole object.
const MOST: u64 = 64 << 20;
const SECOND: Duration = Duration::from_secs(1);

/// `length` bytes, byte `i` being `(i * 7 + seed) % 251`.
fn pattern(length: usize, seed: usize) -> Vec<u8> {
    (0..length).map(|i| ((i * 7 + seed) % 251) as u8).collect()
}

/// What an answer without a length may bring once the length is known, for a
/// range that was asked for before it was: as many bytes as the range has in
/// the object, and not as many as it has (IO-1).
#[test]
fn a_range_over_the_end_is_as_long_as_the_object() {
    let object = Object::new(Url::parse("http://host/key").unwrap());
    let learn = |length, given: u64, range| {
        let told = Told {
            length,
            redirected: false,
            stamp: Stamp::default(),
        };
        object.learn(told, given, Some(range))
    };
    assert!(learn(None, 0, 900..1500).is_ok(), "no length is known");
    assert!(learn(Some(1000), 10, 0..10).is_ok());
    assert!(learn(None, 100, 900..1500).is_ok());
    assert!(learn(None, 0, 1000..1500).is_ok());
    assert!(learn(None, 0, 1200..1500).is_ok());
    let error = learn(None, 99, 900..1500).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final));
}

/// Waits until `condition` holds; fails the test after a minute.
#[track_caller]
fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "{what} did not happen within a minute"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

/// What `call` returns, run on a thread of its own; fails the test after a
/// minute.
fn background<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(call());
    });
    receiver
}

/// What `receiver` gives; fails the test after a minute, at the caller's
/// line, which says which of its reads did not end.
#[track_caller]
fn within<T>(receiver: &mpsc::Receiver<T>) -> T {
    receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the reads did not end within a minute")
}

/// A scheduler on a test clock, before a test server. Its client is shut
/// down before the server stops (see `Drop`).
struct Rig {
    clock: Arc<ManualClock>,
    scheduler: Arc<Scheduler>,
    /// Requests seen by the server so far, and the sum of the times, since
    /// the clock was made, at which they reached it.
    arrivals: Mutex<(usize, Duration)>,
    /// Declared last, so dropped last.
    server: TestServer,
}

/// The client's connections are closed before the server stops: the
/// scheduler's workers, which hold the client, end only some time after the
/// scheduler is dropped, and on Windows a server cannot stop while a client
/// keeps a connection open (CI of pull request 12: every test of a rig took
/// 120 s there).
impl Drop for Rig {
    fn drop(&mut self) {
        self.scheduler.shared.client.shutdown();
    }
}

impl Rig {
    /// With the client's bounds in time turned off: an hour for a read or
    /// the headers, no minimum rate.
    fn new(settings: SchedulerSettings, jitter: Jitter) -> Self {
        let hour = Duration::from_secs(3600);
        let http = HttpSettings {
            read_timeout: hour,
            headers_timeout: hour,
            min_body_rate: 0,
            scheduler: settings,
            ..HttpSettings::default()
        };
        Self::with_http(&http, jitter)
    }

    fn with_http(http: &HttpSettings, jitter: Jitter) -> Self {
        let clock = ManualClock::new();
        Self::with_clocks(http, jitter, Clock::Manual(Arc::clone(&clock)), clock)
    }

    /// On the clock given: with the system's, the rig's own moves nothing.
    fn with_clock(http: &HttpSettings, jitter: Jitter, clock: Clock) -> Self {
        Self::with_clocks(http, jitter, clock, ManualClock::new())
    }

    fn with_clocks(
        http: &HttpSettings,
        jitter: Jitter,
        given: Clock,
        clock: Arc<ManualClock>,
    ) -> Self {
        let server = TestServer::start();
        let client = Arc::new(HttpClient::new(http, &Environment::default()).unwrap());
        let scheduler = Arc::new(Scheduler::with_parts(client, http, given, jitter));
        Self {
            clock,
            scheduler,
            arrivals: Mutex::new((0, Duration::ZERO)),
            server,
        }
    }

    fn source(&self, path: &str) -> Arc<dyn ByteSource> {
        let url = Url::parse(&self.server.url(path)).unwrap();
        Arc::new(ScheduledObject::new(Arc::clone(&self.scheduler), url))
    }

    /// Objects of `size` bytes at `/o/0` to `/o/{count - 1}`, the bytes of
    /// object `i` being `pattern(size, i)`.
    fn objects(&self, count: usize, size: usize) -> Vec<String> {
        let paths: Vec<String> = (0..count).map(|i| format!("/o/{i}")).collect();
        for (i, path) in paths.iter().enumerate() {
            self.server.put(path, pattern(size, i));
        }
        paths
    }

    /// Reads the whole of each path in one batch, on a thread of its own:
    /// the results, in the order of the paths.
    fn read_all(&self, paths: &[String]) -> mpsc::Receiver<Vec<Result<Vec<u8>, Error>>> {
        let reads: Vec<BatchRead> = paths
            .iter()
            .map(|path| BatchRead::whole(self.source(path), ReadKind::Points, MOST))
            .collect();
        let batch = Batch::new(reads);
        background(move || {
            let mut reads: Vec<_> = batch.collect();
            reads.sort_by_key(|(index, _)| *index);
            reads.into_iter().map(|(_, read)| read).collect()
        })
    }

    fn received(&self) -> u64 {
        let total = self.scheduler.counts().total;
        total.points.bytes + total.metadata.bytes
    }

    /// Waits until every request in flight waits at the server for a grant
    /// and no request can start, then notes when the new requests arrived.
    fn settle(&self) {
        wait_for("a settled state", || {
            self.server.waiting() == self.scheduler.in_flight() && self.scheduler.startable() == 0
        });
        let seen = self.server.seen().len();
        let mut arrivals = self.arrivals.lock().unwrap();
        let new = seen - arrivals.0;
        arrivals.0 = seen;
        arrivals.1 += self.clock.elapsed() * u32::try_from(new).unwrap();
    }

    /// Lets each body that waits send `each` more bytes, all of them at
    /// most `link`, and waits until the scheduler has received them.
    fn grant(&self, each: u64, link: Option<u64>) {
        let before = self.server.body_bytes();
        let granted = self.server.grant(each, link);
        wait_for("the bytes granted to arrive", || {
            self.server.body_bytes() == before + granted && self.received() == before + granted
        });
        self.settle();
    }

    fn advance(&self, by: Duration) {
        self.clock.advance(by);
        self.settle();
    }

    /// Lets every body send what it has left, a second at a time, until no
    /// request is in flight or waits.
    fn complete(&self) {
        while self.scheduler.in_flight() + self.scheduler.waiting() > 0 {
            self.grant(1 << 40, None);
            self.advance(SECOND);
        }
    }

    /// The sum of the times at which the requests reached the server.
    fn arrival_times(&self) -> Duration {
        self.arrivals.lock().unwrap().1
    }

    /// Follows `count` retries of a request that keeps failing at once: the
    /// wait of each, checked to start nothing a nanosecond before its end.
    fn follow_retries(&self, count: usize) -> Vec<Duration> {
        let mut waits = Vec::new();
        for _ in 0..count {
            wait_for("a retry waiting", || {
                self.scheduler.in_flight() == 0 && self.scheduler.deadlines().len() == 1
            });
            let deadline = self.scheduler.deadlines()[0];
            let wait = deadline - self.clock.now();
            let seen = self.server.seen().len();
            self.clock.advance(wait - Duration::from_nanos(1));
            assert_eq!(self.scheduler.deadlines(), [deadline]);
            assert_eq!(self.server.seen().len(), seen);
            self.clock.advance(Duration::from_nanos(1));
            waits.push(wait);
        }
        waits
    }
}

/// While requests wait, the limit is raised by half at the end of each
/// interval in which a request started since the last raise received more than
/// its share of 2 KiB/s (IO-6): from 8, each request taking 4,000 bytes a
/// second, to the ceiling, where exactly 64 requests wait at the server. The
/// read completes.
#[test]
fn the_limit_grows_by_half_on_each_proof() {
    let rig = Rig::with_http(&capped(SchedulerSettings::default()), Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let size = 64 * KIB;
    let paths = rig.objects(100, size);
    let reads = rig.read_all(&paths);
    rig.settle();
    assert_eq!((rig.scheduler.limit(), rig.server.waiting()), (8, 8));
    let mut limits = Vec::new();
    for _ in 0..7 {
        rig.grant(4000, None);
        rig.advance(SECOND);
        limits.push(rig.scheduler.limit());
        assert_eq!(rig.server.waiting(), rig.scheduler.limit());
    }
    assert_eq!(limits, [12, 18, 27, 41, 62, 64, 64]);
    rig.complete();
    let reads = within(&reads);
    for (i, read) in reads.into_iter().enumerate() {
        assert_eq!(read.unwrap(), pattern(size, i), "{i}");
    }
    let counts = rig.scheduler.counts().total;
    assert_eq!(counts.points.requests, 100);
    assert_eq!(counts.points.bytes, 100 * size as u64);
    assert_eq!(counts.points.retries, 0);
    assert_eq!(rig.server.seen().len(), 100);
    assert_eq!(counts.connections, rig.server.connections() as u64);
}

/// Without a minimum rate every body counts in full (IO-6), also those of a
/// server that sends nothing after its headers: the limit grows by half at the
/// end of every interval, each time proven by the requests that the last raise
/// started, and nothing takes it down.
#[test]
fn without_a_minimum_rate_silent_bodies_raise_the_limit() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let reads = rig.read_all(&rig.objects(100, 100));
    let mut limits = Vec::new();
    for _ in 0..7 {
        rig.settle();
        wait_for("the headers of every request", || {
            let state = rig.scheduler.shared.lock();
            state.core.shown_now().iter().all(|a| a.body.is_some())
        });
        rig.advance(SECOND);
        limits.push(rig.scheduler.limit());
        assert_eq!(rig.server.waiting(), rig.scheduler.limit());
    }
    assert_eq!(limits, [12, 18, 27, 41, 62, 64, 64]);
    rig.scheduler.cancel();
    assert!(within(&reads).iter().all(Result::is_err));
}

/// A throttling answer among few others halves the limit and holds it for
/// 5 s (IO-6): at 2 s the limit grows to 18 and the answer 503 to one of the
/// new requests halves it to 9; the ends at 3 to 6 s leave it at 9, though the
/// bodies prove that they are fed; the end at 7 s, 5 s after the halving,
/// raises it to 14, which lets no request start, as 17 are in flight, so that
/// the end at 8 s raises it again, to 21 (D148). As they end, the
/// retry starts before the requests that came after it. The read completes,
/// and the counters are exact: the requests the server saw, one retry, one
/// throttling answer, and the time waiting, which is when each request reached
/// the server, the retry's wait counted from the failure.
#[test]
fn throttling_halves_the_limit_and_holds_it_for_five_seconds() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let size = 64 * KIB;
    let paths = rig.objects(40, size);
    rig.server.faults("/o/14", [Fault::Status(503)]);
    let reads = rig.read_all(&paths);
    rig.settle();
    let mut limits = Vec::new();
    let mut each = 1000.0_f64;
    for second in 1..=8 {
        rig.grant(each.round() as u64, None);
        rig.advance(SECOND);
        limits.push(rig.scheduler.limit());
        if second == 2 {
            // The retry waits 0.2 s × 2^0 × 1.0.
            let at = rig.clock.now() + Duration::from_millis(200);
            assert_eq!(rig.scheduler.deadlines(), [at]);
        }
        each *= 1.2;
    }
    assert_eq!(limits, [12, 9, 9, 9, 9, 9, 14, 21]);
    assert_eq!((rig.server.seen().len(), rig.server.waiting()), (22, 21));
    // All 21 end, and the 19 that are left start at once.
    rig.grant(1 << 40, None);
    let seen = rig.server.seen();
    assert_eq!(seen.len(), 41);
    assert!(seen[18..].iter().any(|seen| seen.path() == "/o/14"));
    rig.complete();
    for (i, read) in within(&reads).into_iter().enumerate() {
        assert_eq!(read.unwrap(), pattern(size, i), "{i}");
    }
    let points = rig.scheduler.counts().total.points;
    assert_eq!(points.requests, 41);
    assert_eq!(rig.server.seen().len(), 41);
    assert_eq!((points.retries, points.throttled), (1, 1));
    assert_eq!(points.bytes, 40 * size as u64);
    // The failed attempt took no time: it waited from 0 to 2 s, then from
    // 2 s to its retry.
    assert_eq!(points.waiting, rig.arrival_times() - 2 * SECOND);
}

/// The bounds of the client on the wall clock turned off, as in `Rig::new`,
/// but with the minimum rate of D33, over windows that no test lasts: the
/// limit follows what the bodies receive, as in the product, and nothing is
/// cut.
fn capped(scheduler: SchedulerSettings) -> HttpSettings {
    let hour = Duration::from_secs(3600);
    HttpSettings {
        read_timeout: hour,
        headers_timeout: hour,
        body_rate_window: 24 * hour,
        scheduler,
        ..HttpSettings::default()
    }
}

/// After a wave of throttling answers the run recovers (IO-6). The eight requests of the
/// start are all answered 503, which halves the limit once, to 4. Each request then brings
/// 6,000 bytes a second; the limit is held for 5 s, grows by half at every
/// end, and is at the ceiling 12 s after the wave.
#[test]
fn a_wave_of_throttling_answers_is_recovered_from() {
    let http = capped(SchedulerSettings::default());
    let rig = Rig::with_http(&http, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let size = 128 * KIB;
    let paths = rig.objects(200, size);
    rig.server.faults_any(vec![Fault::Status(503); 8]);
    let reads = rig.read_all(&paths);
    wait_for("the wave", || rig.scheduler.deadlines().len() == 8);
    rig.settle();
    assert_eq!((rig.scheduler.limit(), rig.server.waiting()), (4, 4));
    let mut limits = Vec::new();
    for _ in 0..12 {
        rig.grant(6000, None);
        rig.advance(SECOND);
        limits.push(rig.scheduler.limit());
        assert_eq!(rig.server.waiting(), rig.scheduler.limit());
    }
    assert_eq!(limits, [4, 4, 4, 4, 6, 9, 14, 21, 32, 48, 64, 64]);
    rig.complete();
    for (i, read) in within(&reads).into_iter().enumerate() {
        assert_eq!(read.unwrap(), pattern(size, i), "{i}");
    }
    let points = rig.scheduler.counts().total.points;
    assert_eq!((points.throttled, points.retries), (8, 8));
}

/// Bursts of reads with idle time between them take the limit to what they
/// need and no further: twelve bursts of 40 reads 2 s apart, each answered
/// within its interval. While some wait for a place, each burst raises it;
/// at 41 none waits, and it stays there.
#[test]
fn bursts_raise_the_limit_to_what_they_need() {
    let rig = Rig::with_http(&capped(SchedulerSettings::default()), Jitter::fixed([1.0]));
    let paths = rig.objects(40, 1000);
    let mut limits = Vec::new();
    for _ in 0..12 {
        for (i, read) in within(&rig.read_all(&paths)).into_iter().enumerate() {
            assert_eq!(read.unwrap(), pattern(1000, i));
        }
        rig.clock.advance(2 * SECOND);
        limits.push(rig.scheduler.limit());
    }
    assert_eq!(limits, [12, 18, 27, 41, 41, 41, 41, 41, 41, 41, 41, 41]);
}

/// On a slow link the limit falls to what the link feeds, at twice the
/// minimum rate for each request (D33). Eight bodies share 10 KiB in the
/// first second, 5 shares; 7 KiB in the next, 8.5 KiB/s on average, 4 shares;
/// then nothing: 2 shares of the 17 KiB after 3 and 4 s, 1 after 5 s. The
/// bodies in flight above the limit are not stopped, and no other request
/// starts until they are done.
#[test]
fn a_slow_link_takes_the_limit_down() {
    let settings = SchedulerSettings {
        ceiling: 8,
        ..SchedulerSettings::default()
    };
    let rig = Rig::with_http(&capped(settings), Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let size = 64 * KIB;
    let paths = rig.objects(20, size);
    let reads = rig.read_all(&paths);
    rig.settle();
    let mut limits = Vec::new();
    for kib in [10, 7, 0, 0, 0] {
        rig.grant(1 << 20, Some(kib << 10));
        rig.advance(SECOND);
        limits.push(rig.scheduler.limit());
        assert_eq!(rig.server.waiting(), 8);
    }
    assert_eq!(limits, [5, 4, 2, 2, 1]);
    assert_eq!(rig.server.seen().len(), 8);
    rig.complete();
    assert!(within(&reads).iter().all(Result::is_ok));
}

/// Failures by chance pass (D80): 100 reads answered at once at a limit of 8,
/// among them one refusal, one 500 and two lost connections, leave it as it
/// was; the same four among 20 reads halve it.
#[test]
fn failures_among_many_answers_leave_the_limit() {
    for (count, limit) in [(100, 8), (20, 4)] {
        let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([0.5]));
        let paths = rig.objects(count, 100);
        // Late in the queue, the other answers first.
        let faults = [
            Fault::Status(503),
            Fault::Status(500),
            Fault::Drop,
            Fault::Drop,
        ];
        assert!(within(&rig.read_all(&paths[4..])).iter().all(Result::is_ok));
        for (path, fault) in paths.iter().zip(faults) {
            rig.server.faults(path, [fault]);
        }
        let reads = rig.read_all(&paths[..4]);
        wait_for("four retries", || rig.scheduler.deadlines().len() == 4);
        assert_eq!(rig.scheduler.limit(), limit, "{count}");
        rig.clock.advance(SECOND);
        assert!(within(&reads).iter().all(Result::is_ok));
    }
}

/// The headers that start a body are those of the object, not of a redirect
/// on the way to it, after which the request waits for another server (IO-6).
#[test]
fn a_redirect_starts_no_body() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server
        .faults("/x", [Fault::Redirect(302, "/moved".into())]);
    rig.server.put("/moved", pattern(100, 0));
    rig.server.faults("/moved", [Fault::Stall]);
    let source = rig.source("/x");
    let read = background(move || source.read(0..100));
    wait_for("the redirect to be followed", || {
        rig.server.seen().len() == 2
    });
    let body = || rig.scheduler.shared.lock().core.shown_now()[0].body;
    assert_eq!(body(), None);
    rig.scheduler.cancel();
    assert!(within(&read).is_err());
}

/// The same on the system's clock with every place taken: a limit at the
/// ceiling, all its workers waiting for a server that sends nothing, falls
/// at the end of the interval with no other event, since one worker more
/// than the ceiling watches the clock.
#[test]
fn a_stalled_link_takes_the_limit_down_from_the_ceiling() {
    // On a slow machine the limit may fall before eight requests came: longer
    // intervals then.
    let took = (0..8).any(|doubled| falls_from_the_ceiling(Duration::from_millis(50 << doubled)));
    assert!(took, "never eight requests at the server");
}

/// `false` when the limit fell before every place was taken.
fn falls_from_the_ceiling(interval: Duration) -> bool {
    let settings = SchedulerSettings {
        ceiling: 8,
        interval,
        ..SchedulerSettings::default()
    };
    let rig = Rig::with_clock(&capped(settings), Jitter::fixed([1.0]), Clock::System);
    rig.server.limit_rate();
    let paths = rig.objects(20, 1000);
    let reads = rig.read_all(&paths);
    let all = || rig.server.waiting() == 8;
    wait_for("eight requests at the server, or a limit below", || {
        all() || rig.scheduler.limit() < 8
    });
    let took = all();
    if took {
        wait_for("the limit to fall", || rig.scheduler.limit() == 1);
        assert_eq!(rig.server.seen().len(), 8);
    }
    rig.scheduler.cancel();
    assert!(within(&reads).iter().all(Result::is_err));
    took
}

/// At a limit of 1, one request is in flight; a throttling answer leaves
/// the limit at 1 and holds it; it grows to 2 at the first end of an
/// interval 5 s after.
#[test]
fn the_limit_at_one() {
    let settings = SchedulerSettings {
        initial_limit: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let size = 64 * KIB;
    let paths = rig.objects(5, size);
    rig.server.faults("/o/0", [Fault::Status(503)]);
    let reads = rig.read_all(&paths);
    // /o/0 was throttled at 0 s and waits for its retry; /o/1 took its
    // place.
    rig.settle();
    assert_eq!((rig.scheduler.limit(), rig.server.waiting()), (1, 1));
    assert_eq!(rig.scheduler.deadlines().len(), 1);
    rig.advance(Duration::from_millis(200));
    assert!(rig.scheduler.deadlines().is_empty());
    assert_eq!(rig.server.waiting(), 1);
    rig.advance(Duration::from_millis(800));
    let mut limits = Vec::new();
    let mut each = 1000.0_f64;
    for _ in 0..4 {
        rig.grant(each.round() as u64, None);
        rig.advance(SECOND);
        limits.push((rig.scheduler.limit(), rig.server.waiting()));
        each *= 1.2;
    }
    // Held at the ends of 2 to 4 s, grown at 5 s, 5 s after the halving; the
    // retry of /o/0 is the second request in flight.
    assert_eq!(limits, [(1, 1), (1, 1), (1, 1), (2, 2)]);
    let seen = rig.server.seen();
    assert_eq!(seen.last().unwrap().path(), "/o/0");
    rig.complete();
    for (i, read) in within(&reads).into_iter().enumerate() {
        assert_eq!(read.unwrap(), pattern(size, i), "{i}");
    }
}

/// Retry k waits 0.2 s × 2^k × u, u the jitter (IO-9): a request that
/// succeeds on its sixth attempt after five waits, and one that fails after
/// its sixth, whose error names the URL, the range, the attempts and the
/// last cause.
#[test]
fn retries_wait_as_io9_says() {
    let jitter = Jitter::fixed([0.5, 1.0, 1.5, 0.5, 1.0, 1.5, 0.5, 1.0, 1.5, 0.5]);
    let rig = Rig::new(SchedulerSettings::default(), jitter);
    rig.server.put("/a", pattern(100, 0));
    rig.server.put("/b", pattern(100, 1));
    rig.server.faults("/a", vec![Fault::Status(503); 5]);
    rig.server.faults("/b", vec![Fault::Status(503); 6]);
    let ms = Duration::from_millis;

    let a = rig.source("/a");
    let read = background(move || a.read(0..10));
    let waits = rig.follow_retries(5);
    assert_eq!(waits, [ms(100), ms(400), ms(1200), ms(800), ms(3200)]);
    assert_eq!(within(&read).unwrap(), pattern(100, 0)[..10]);

    let b = rig.source("/b");
    let read = background(move || b.read(0..10));
    let waits = rig.follow_retries(5);
    assert_eq!(waits, [ms(300), ms(200), ms(800), ms(2400), ms(1600)]);
    let error = within(&read).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Throttled));
    let message = error.to_string();
    assert!(message.contains(&rig.server.url("/b")), "{message}");
    assert!(message.contains("bytes 0-9"), "{message}");
    assert!(message.contains("503 Service Unavailable"), "{message}");
    assert!(message.contains("(6 attempts)"), "{message}");

    let points = rig.scheduler.counts().total.points;
    assert_eq!(points.requests, 12);
    assert_eq!(rig.server.seen().len(), 12);
    assert_eq!((points.retries, points.throttled), (10, 11));
    // Every wait was a back-off: 5.7 s for /a, 5.3 s for /b.
    assert_eq!(points.waiting, ms(11_000));
}

/// Every transient failure is retried, and the read succeeds on its second
/// attempt; alone, each halves the limit (D80). Every final failure ends the read at
/// its first attempt. A host that refuses connections is retried five
/// times, then the failure stands.
#[test]
fn every_kind_of_failure_through_the_retries() {
    let http = HttpSettings {
        scheduler: SchedulerSettings {
            backoff: Duration::ZERO,
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    // A stall ends by the idle timeout, on the wall clock: a second, far
    // longer than the answer of the retry takes even on a loaded machine.
    let stalled = HttpSettings {
        read_timeout: SECOND,
        ..http.clone()
    };
    let transient = [
        (Fault::Status(429), Failure::Throttled),
        (Fault::Status(503), Failure::Throttled),
        (Fault::Status(408), Failure::TransientStatus),
        (Fault::Status(500), Failure::TransientStatus),
        (Fault::Status(502), Failure::TransientStatus),
        (Fault::Status(504), Failure::TransientStatus),
        (Fault::Drop, Failure::ConnectionLost),
        (Fault::Reset, Failure::ConnectionLost),
        (Fault::Truncate(5), Failure::ConnectionLost),
        (Fault::Stall, Failure::Timeout),
    ];
    for (fault, failure) in transient {
        let settings = if fault == Fault::Stall {
            &stalled
        } else {
            &http
        };
        let rig = Rig::with_http(settings, Jitter::fixed([1.0]));
        rig.server.put("/x", pattern(100, 0));
        rig.server.faults("/x", [fault.clone()]);
        let read = rig.source("/x").read(0..10);
        assert_eq!(read.unwrap(), pattern(100, 0)[..10], "{fault:?}");
        let points = rig.scheduler.counts().total.points;
        assert_eq!((points.requests, points.retries), (2, 1), "{fault:?}");
        let throttled = u64::from(failure == Failure::Throttled);
        assert_eq!(points.throttled, throttled, "{fault:?}");
        assert_eq!(rig.scheduler.limit(), 4, "{fault:?}");
        assert_eq!(rig.server.seen().len(), 2, "{fault:?}");
    }
    let finals = [
        (Fault::Status(404), Failure::NotFound),
        (Fault::Status(410), Failure::NotFound),
        (Fault::Status(400), Failure::Final),
        (Fault::Status(403), Failure::Refused),
        (Fault::Status(501), Failure::Final),
        (Fault::IgnoreRange, Failure::Final),
    ];
    for (fault, failure) in finals {
        let rig = Rig::with_http(&http, Jitter::fixed([1.0]));
        rig.server.put("/x", pattern(100, 0));
        rig.server.faults("/x", [fault.clone()]);
        let error = rig.source("/x").read(0..10).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{fault:?}");
        assert!(error.to_string().contains("(1 attempt)"), "{error}");
        let points = rig.scheduler.counts().total.points;
        assert_eq!((points.requests, points.retries), (1, 0), "{fault:?}");
        assert_eq!(rig.scheduler.limit(), 8, "{fault:?}");
    }
    let rig = Rig::with_http(&http, Jitter::fixed([1.0]));
    let port = CLOSED_PORT;
    let url = Url::parse(&format!("http://127.0.0.1:{port}/x")).unwrap();
    let refused = ScheduledObject::new(Arc::clone(&rig.scheduler), url);
    let error = refused.read(0..10).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::ConnectFailed), "{error}");
    assert!(error.to_string().contains("(6 attempts)"), "{error}");
    let counts = rig.scheduler.counts();
    let host = format!("127.0.0.1:{port}");
    let points = counts.hosts[&host].points;
    assert_eq!((points.requests, points.retries), (6, 5));
    assert_eq!(counts.hosts[&host].connections, 0);
    // Six failures, of one interval.
    assert_eq!(rig.scheduler.limit(), 4);
}

/// Metadata is kept for the run (IO-11): asked for again, whole or in part,
/// it makes no request; point data is requested each time. Two reads of the
/// same metadata at once make one request, the second waiting for the
/// first's.
#[test]
fn metadata_is_cached_and_point_data_is_not() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let json = pattern(1000, 3);
    rig.server.put("/ept.json", json.clone());
    rig.server.put("/h.json", pattern(500, 4));
    let ept = rig.source("/ept.json");
    let hierarchy = rig.source("/h.json");
    assert_eq!(ept.read_all_metadata(MOST).unwrap(), json);
    assert_eq!(ept.read_all_metadata(MOST).unwrap(), json);
    assert_eq!(ept.read_metadata(10..20).unwrap(), json[10..20]);
    assert_eq!(rig.server.seen().len(), 1);
    assert_eq!(
        hierarchy.read_metadata(100..300).unwrap(),
        pattern(500, 4)[100..300]
    );
    assert_eq!(
        hierarchy.read_metadata(150..160).unwrap(),
        pattern(500, 4)[150..160]
    );
    // Past the end, once the length is known: clamped, then found.
    assert_eq!(hierarchy.read_metadata(200..300).unwrap().len(), 100);
    assert_eq!(rig.server.seen().len(), 2);
    // Not inside what was read: a request.
    assert_eq!(
        hierarchy.read_metadata(0..10).unwrap(),
        pattern(500, 4)[..10]
    );
    assert_eq!(rig.server.seen().len(), 3);
    // Point data is never kept.
    assert_eq!(ept.read(0..100).unwrap(), json[..100]);
    assert_eq!(ept.read(0..100).unwrap(), json[..100]);
    assert_eq!(rig.server.seen().len(), 5);
    let counts = rig.scheduler.counts().total;
    assert_eq!((counts.metadata.requests, counts.points.requests), (3, 2));
    assert_eq!(counts.metadata.bytes, 1000 + 200 + 10);
    assert_eq!(counts.points.bytes, 200);
    // Reading the same point data again is not a unit fetched again: only
    // the cache of read units, which dropped it, can say so.
    assert_eq!(counts.points.refetched, 0);

    // Two reads at once: the second joins the request of the first, which
    // waits at the server until both are in.
    rig.server.limit_rate();
    rig.server.put("/p.json", pattern(300, 5));
    let first = rig.source("/p.json");
    let second = rig.source("/p.json");
    let one = background(move || first.read_all_metadata(MOST));
    wait_for("the first request at the server", || {
        rig.server.waiting() == 1
    });
    let two = background(move || second.read_all_metadata(MOST));
    wait_for("the second read to wait", || {
        rig.scheduler.metadata_waiting() == 2
    });
    rig.server.grant(1 << 20, None);
    assert_eq!(within(&one).unwrap(), pattern(300, 5));
    assert_eq!(within(&two).unwrap(), pattern(300, 5));
    assert_eq!(rig.server.seen().len(), 6);
}

/// Cancelling stops everything (EN-43): the reads that wait, queued, in a
/// back-off or in flight, end at once with an error that says the run was
/// cancelled; the requests in flight, which timeouts of an hour would
/// hold, end as the client shuts their connections; no request starts
/// after, and a later read fails at once without one.
#[test]
fn cancelling_stops_waiting_and_in_flight_requests() {
    let hour = Duration::from_secs(3600);
    let http = HttpSettings {
        read_timeout: hour,
        headers_timeout: hour,
        scheduler: SchedulerSettings {
            initial_limit: 2,
            failure_percent: 100,
            backoff: hour,
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    let rig = Rig::with_http(&http, Jitter::fixed([1.0]));
    let paths = rig.objects(6, 100);
    // /o/0 fails and waits an hour for its retry; /o/1 and /o/2 stall; the
    // others wait for a place.
    rig.server.faults("/o/0", [Fault::Status(500)]);
    rig.server.faults("/o/1", [Fault::Stall]);
    rig.server.faults("/o/2", [Fault::Stall]);
    let batch = rig.read_all(&paths);
    wait_for("two requests stalled and a retry waiting", || {
        rig.scheduler.in_flight() == 2
            && rig.server.seen().len() == 3
            && rig.scheduler.deadlines().len() == 1
    });
    let single = rig.source("/o/5");
    let alone = background(move || single.read(0..10));
    wait_for("the single read queued", || rig.scheduler.waiting() == 5);
    rig.scheduler.cancel();
    for (i, read) in within(&batch).into_iter().enumerate() {
        let error = read.unwrap_err();
        assert!(matches!(error, Error::Cancelled { .. }), "{i}: {error}");
        assert!(
            error.to_string().contains("the run was cancelled"),
            "{error}"
        );
        assert!(error.to_string().contains(&format!("/o/{i}")), "{error}");
    }
    assert!(matches!(within(&alone), Err(Error::Cancelled { .. })));
    wait_for("the requests in flight to end", || {
        rig.scheduler.in_flight() == 0
    });
    let after = rig.source("/o/3");
    assert!(matches!(after.read(0..10), Err(Error::Cancelled { .. })));
    assert_eq!(rig.server.seen().len(), 3);
}

/// A batch that is dropped leaves its reads that have not started: they
/// are never requested.
#[test]
fn a_dropped_batch_abandons_its_reads() {
    let settings = SchedulerSettings {
        initial_limit: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let paths = rig.objects(10, 100);
    let reads: Vec<BatchRead> = paths
        .iter()
        .map(|path| BatchRead::whole(rig.source(path), ReadKind::Points, MOST))
        .collect();
    let batch = Batch::new(reads);
    rig.settle();
    assert_eq!(rig.server.waiting(), 1);
    drop(batch);
    rig.grant(1 << 20, None);
    wait_for("the queue to empty", || {
        rig.scheduler.in_flight() == 0 && rig.scheduler.waiting() == 0
    });
    assert_eq!(rig.server.seen().len(), 1);
}

/// The ranges of a batch are merged (IO-10), and each read gets its own
/// bytes back, in the order the requests complete.
#[test]
fn merged_requests_are_split_back() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let object = pattern(1 << 20, 9);
    rig.server.put("/c.copc.laz", object.clone());
    let source = rig.source("/c.copc.laz");
    let ranges = [
        5000..6000,
        0..1000,
        500..1500,
        5000..6000,
        900_000..1_100_000,
    ];
    let batch = Batch::new(
        ranges
            .iter()
            .map(|range| BatchRead::range(Arc::clone(&source), range.clone(), ReadKind::Points)),
    );
    let mut reads: Vec<_> = batch.collect();
    reads.sort_by_key(|(index, _)| *index);
    for ((_, read), range) in reads.into_iter().zip(&ranges) {
        let end = (range.end as usize).min(object.len());
        assert_eq!(read.unwrap(), object[range.start as usize..end]);
    }
    let mut asked: Vec<_> = rig
        .server
        .seen()
        .iter()
        .filter_map(|seen| seen.header("range").map(str::to_string))
        .collect();
    asked.sort();
    assert_eq!(asked, ["bytes=0-5999", "bytes=900000-1099999"]);
    // A unit fetched again is counted when the cache of read units says so,
    // for the host of its source.
    assert_eq!(rig.scheduler.counts().total.points.refetched, 0);
    let (scheduler, object) = scheduled(&source).unwrap();
    scheduler.refetched(&object);
    let counts = rig.scheduler.counts();
    let host = format!("127.0.0.1:{}", rig.server.addr().port());
    assert_eq!(counts.hosts[&host].points.refetched, 1);
}

/// A panic in an attempt, a defect, ends that request with a final error
/// that says so (EN-43): the readers waiting for it, two reads of the same
/// metadata among them, get it; its place under the limit of 1 is given
/// back, and the next reads are answered.
#[test]
fn a_panic_in_an_attempt_fails_its_request_and_nothing_else() {
    let settings = SchedulerSettings {
        initial_limit: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.put("/boom.json", pattern(100, 0));
    rig.server.put("/ok.laz", pattern(100, 1));
    *rig.scheduler.shared.panic_on.lock().unwrap() = Some("/boom.json".into());
    // The first read waits at the server so that the two reads of
    // /boom.json queue behind it and the second joins the first.
    rig.server.limit_rate();
    let ok = rig.source("/ok.laz");
    let first = background(move || ok.read(0..10));
    wait_for("the first read at the server", || rig.server.waiting() == 1);
    let boom = rig.source("/boom.json");
    let one = {
        let boom = Arc::clone(&boom);
        background(move || boom.read_all_metadata(MOST))
    };
    wait_for("a metadata read queued", || rig.scheduler.waiting() == 1);
    let two = background(move || boom.read_all_metadata(MOST));
    wait_for("both reads of the metadata waiting", || {
        rig.scheduler.metadata_waiting() == 2
    });
    rig.server.grant(1 << 20, None);
    assert_eq!(within(&first).unwrap(), pattern(100, 1)[..10]);
    for read in [within(&one), within(&two)] {
        let error = read.unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final), "{error}");
        let message = error.to_string();
        assert!(message.contains("internal error"), "{message}");
        assert!(
            message.contains("the request panicked: a message that is not shown"),
            "{message}"
        );
        assert!(message.contains("(1 attempt)"), "{message}");
    }
    // The place is back: the limit of 1 lets the next read through.
    wait_for("nothing in flight", || rig.scheduler.in_flight() == 0);
    let again = rig.source("/ok.laz");
    let next = background(move || again.read(10..20));
    wait_for("the next read at the server", || rig.server.waiting() == 1);
    rig.server.grant(1 << 20, None);
    assert_eq!(within(&next).unwrap(), pattern(100, 1)[10..20]);
    assert_eq!(rig.scheduler.limit(), 1);
}

/// A panic in an attempt whose body has arrived in part leaves nothing of
/// it counted (IO-14): neither the bytes beyond what it reserved, here all of
/// them since nobody knew the length, nor a reservation or a place.
#[test]
fn a_panic_in_a_body_gives_its_bytes_back() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let paths = rig.objects(1, 1 << 20);
    let shared = &rig.scheduler.shared;
    shared.panic_at.store(300_000, Ordering::Relaxed);
    let reads = rig.read_all(&paths);
    wait_for("the request at the server", || rig.server.waiting() == 1);
    rig.server.grant(200_000, None);
    let beyond = || shared.arrivals.beyond();
    wait_for("the bytes to be counted", || beyond() == 200_000);
    rig.server.grant(200_000, None);
    let error = within(&reads).remove(0).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final));
    let message = error.to_string();
    assert!(message.contains("a panic injected in a body"), "{message}");
    assert_eq!(beyond(), 0);
    let state = shared.lock();
    assert_eq!(
        (
            state.reserved,
            shared.arrivals.held(),
            state.core.in_flight()
        ),
        (0, 0, 0)
    );
}

/// What `read` gives while every body that waits at the server, of requests
/// made again too, is let go.
fn fed<T>(rig: &Rig, read: &mpsc::Receiver<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        rig.server.grant(1 << 30, None);
        match read.recv_timeout(Duration::from_millis(1)) {
            Ok(read) => return read,
            Err(mpsc::RecvTimeoutError::Timeout) => assert!(Instant::now() < end, "no read"),
            Err(error) => panic!("{error}"),
        }
    }
}

/// Workers without a request sleep while nothing happens, also while a
/// request waits for a place and a retry for its time, on the system's
/// clock: one of them wakes for the next deadline, and none wakes the
/// others. They once woke each other without end, which on Windows left the
/// lock to a worker that ended a request only after 0.2 s on average (CI of
/// pull request 12). The wait here can only miss such a loop on a stopped
/// machine, never report one that is not there: each worker may still look
/// a few times for what happened before.
#[test]
fn idle_workers_sleep_while_nothing_happens() {
    let hour = Duration::from_secs(3600);
    let http = HttpSettings {
        read_timeout: hour,
        headers_timeout: hour,
        scheduler: SchedulerSettings {
            interval: hour,
            backoff: hour,
            max_backoff: hour,
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    let rig = Rig::with_clock(&http, Jitter::fixed([1.0]), Clock::System);
    let paths = rig.objects(12, 100);
    // Eight requests at once start eight workers and one that watches the
    // clock. Seven are throttled, wait an hour for their retry and leave a
    // limit of 4; the last one and the next three stall, and the last of all
    // waits for a place.
    for (i, path) in paths.iter().enumerate() {
        let throttled = (1..8).contains(&i);
        let fault = if throttled {
            Fault::Status(503)
        } else {
            Fault::Stall
        };
        rig.server.faults(path, [fault]);
    }
    let reads = rig.read_all(&paths);
    let settled = || {
        rig.scheduler.in_flight() == 4
            && rig.scheduler.deadlines().len() == 7
            && rig.scheduler.waiting() == 8
    };
    wait_for("four requests in flight, seven retries waiting", settled);
    let before = rig.scheduler.shared.looks.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(200));
    let looks = rig.scheduler.shared.looks.load(Ordering::Relaxed) - before;
    assert!(settled());
    assert!(looks <= 40, "idle workers looked {looks} times in 0.2 s");
    rig.scheduler.cancel();
    assert!(within(&reads).iter().all(Result::is_err));
}

/// The worker that watches the clock hands the watch over when it takes a
/// request. One worker watches for a retry an hour away; the others each
/// make a request after that, so that they sleep behind it; then all the
/// idle workers but one are given a request that stalls, and the one left
/// must watch. Where a condition variable wakes its waiters in order, the
/// one that watched is among those woken; where it does not, it may be the
/// one left, and the test shows nothing but does not fail.
#[test]
fn the_watch_is_handed_over() {
    let hour = Duration::from_secs(3600);
    let http = HttpSettings {
        read_timeout: hour,
        headers_timeout: hour,
        scheduler: SchedulerSettings {
            // The failure leaves the limit as it is.
            failure_percent: 100,
            backoff: hour,
            max_backoff: hour,
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    let rig = Rig::with_clock(&http, Jitter::fixed([1.0]), Clock::System);
    // As many workers busy, the others idle, and one of these watching.
    let watched = |busy: usize| {
        let state = rig.scheduler.shared.lock();
        state.core.in_flight() == busy
            && state.handoff.is_empty()
            && state.workers == state.idle + busy
            && state.watch.is_some()
    };
    // Five requests at once leave five idle workers or more.
    let paths = rig.objects(5, 100);
    rig.server.faults_any(vec![Fault::Hold(5); 5]);
    assert!(within(&rig.read_all(&paths)).iter().all(Result::is_ok));
    rig.server.put("/retried", pattern(100, 0));
    rig.server.faults("/retried", [Fault::Status(500)]);
    let retried = rig.read_all(&["/retried".to_string()]);
    wait_for("a retry watched for", || {
        rig.scheduler.deadlines().len() == 1 && watched(0)
    });
    let others = rig.scheduler.shared.lock().idle - 1;
    assert!((4..8).contains(&others), "{others}");
    let paths = rig.objects(others, 100);
    rig.server.faults_any(vec![Fault::Hold(others); others]);
    assert!(within(&rig.read_all(&paths)).iter().all(Result::is_ok));
    wait_for("the others asleep behind it", || watched(0));
    rig.server.faults_any(vec![Fault::Stall; others]);
    let stalled = rig.read_all(&paths);
    wait_for("the worker left to watch", || watched(others));
    rig.scheduler.cancel();
    for reads in [&stalled, &retried] {
        assert!(within(reads).iter().all(Result::is_err));
    }
}

/// A worker that wakes and finds nothing to do wakes no other, not even the
/// one that watches the clock, which takes the watch again itself: else two
/// workers could wake each other until the time they watch for. Every idle
/// worker is woken here for nothing, as a condition variable may; each looks
/// once and sleeps again.
#[test]
fn a_worker_with_nothing_to_do_wakes_no_other() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let paths = rig.objects(5, 100);
    rig.server.faults_any(vec![Fault::Hold(5); 5]);
    assert!(within(&rig.read_all(&paths)).iter().all(Result::is_ok));
    // A retry to watch for, at a time that does not come.
    rig.server.faults("/o/0", [Fault::Status(500)]);
    let read = rig.read_all(&paths[..1]);
    let shared = &rig.scheduler.shared;
    let watched = || {
        let state = shared.lock();
        state.watch.is_some() && state.idle == state.workers
    };
    wait_for("a worker that watches for the retry", || {
        rig.scheduler.deadlines().len() == 1 && watched()
    });
    for _ in 0..20 {
        let state = shared.lock();
        let (idle, wakes) = (state.idle, shared.wakes.load(Ordering::Relaxed));
        assert!(idle >= 5, "{idle}");
        let looks = shared.looks.load(Ordering::Relaxed) + idle as u64;
        shared.wake.notify_all();
        drop(state);
        wait_for("every worker to look", || {
            shared.looks.load(Ordering::Relaxed) >= looks && watched()
        });
        let state = shared.lock();
        assert_eq!(shared.wakes.load(Ordering::Relaxed), wakes);
        drop(state);
    }
    rig.advance(SECOND);
    assert!(within(&read).iter().all(Result::is_ok));
}

/// An event that leaves nothing to start but a time to wait for wakes a
/// worker to watch for it, on the system's clock: a request that must wait
/// for the only place, taken by one whose body stalls, starts at the end of an
/// interval, which raises the limit: without a minimum rate no body is too
/// slow. Once with no worker watching, once
/// with one that watches for a retry an hour away.
#[test]
fn a_nearer_time_is_watched_for() {
    for far in [false, true] {
        let hour = Duration::from_secs(3600);
        let http = HttpSettings {
            read_timeout: hour,
            headers_timeout: hour,
            min_body_rate: 0,
            scheduler: SchedulerSettings {
                initial_limit: 3,
                interval: Duration::from_millis(50),
                hold_after_halving: Duration::ZERO,
                retries: u32::from(far),
                backoff: hour,
                max_backoff: 2 * hour,
                ..SchedulerSettings::default()
            },
            ..HttpSettings::default()
        };
        let rig = Rig::with_clock(&http, Jitter::fixed([1.0]), Clock::System);
        let paths = rig.objects(3, 100);
        // Three workers; then a throttling answer leaves a limit of 1, and
        // a retry an hour away or a failure.
        rig.server.faults_any(vec![Fault::Hold(3); 3]);
        assert!(within(&rig.read_all(&paths)).iter().all(Result::is_ok));
        rig.server.faults("/o/0", [Fault::Status(503)]);
        let throttled = rig.read_all(&paths[..1]);
        let asleep = |in_flight: usize| {
            wait_for("the workers to have nothing else to do", || {
                let state = rig.scheduler.shared.lock();
                let due = state.core.next_wake();
                state.core.in_flight() == in_flight
                    && state.handoff.is_empty()
                    && state.workers == state.idle + in_flight
                    && state.watch == due
                    && due.is_some_and(|due| due > Instant::now() + hour / 2) == far
                    && due.is_some() == far
            });
        };
        asleep(0);
        assert_eq!(rig.scheduler.limit(), 1);
        rig.server.faults("/o/1", [Fault::StallBody(5)]);
        let stalled = rig.read_all(&paths[1..2]);
        asleep(1);
        rig.server.put("/waits", pattern(100, 1));
        let waits = rig.read_all(&["/waits".to_string()]);
        assert_eq!(within(&waits)[0].as_ref().unwrap(), &pattern(100, 1));
        rig.scheduler.cancel();
        for reads in [&stalled, &throttled] {
            assert!(within(reads).iter().all(Result::is_err));
        }
    }
}

/// One read alone, on the system's clock: its only worker watches for the
/// time of each retry, starts the retry itself and must take it, since no
/// other worker is there to be woken for it.
#[test]
fn a_retry_with_one_worker() {
    let http = HttpSettings {
        scheduler: SchedulerSettings {
            backoff: Duration::from_millis(20),
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    let rig = Rig::with_clock(&http, Jitter::fixed([1.0]), Clock::System);
    rig.server.put("/r", pattern(100, 0));
    rig.server
        .faults("/r", [Fault::Status(500), Fault::Status(503)]);
    let source = rig.source("/r");
    let read = background(move || source.read_all(MOST));
    assert_eq!(within(&read).unwrap(), pattern(100, 0));
    assert_eq!(rig.scheduler.counts().total.points.retries, 2);
    assert_eq!(rig.scheduler.shared.lock().workers, 1);
}

/// The workers end when the run is cancelled, and when the scheduler is
/// dropped, those that sleep included.
#[test]
fn idle_workers_end_with_the_scheduler() {
    for cancelled in [true, false] {
        let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
        let paths = rig.objects(5, 100);
        rig.server.faults_any(vec![Fault::Hold(5); 5]);
        assert!(within(&rig.read_all(&paths)).iter().all(Result::is_ok));
        let shared = Arc::clone(&rig.scheduler.shared);
        wait_for("idle workers", || {
            let state = shared.lock();
            state.workers >= 5 && state.idle == state.workers
        });
        // Asleep, so that only a wake ends them.
        thread::sleep(Duration::from_millis(20));
        let rig = if cancelled {
            rig.scheduler.cancel();
            Some(rig)
        } else {
            drop(rig);
            None
        };
        wait_for("the workers to end", || shared.lock().workers == 0);
        drop(rig);
    }
}

/// The bytes that arrive for a batch dropped meanwhile are not held: nobody
/// would ever take them, and the bound of IO-14 would stay reached.
#[test]
fn bytes_for_a_dropped_batch_are_not_held() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let paths = rig.objects(3, 1000);
    let batch = Batch::new(
        paths
            .iter()
            .map(|path| BatchRead::whole(rig.source(path), ReadKind::Points, MOST)),
    );
    rig.settle();
    assert_eq!(rig.server.waiting(), 3);
    drop(batch);
    rig.grant(1 << 20, None);
    wait_for("no request in flight", || rig.scheduler.in_flight() == 0);
    assert_eq!(rig.received(), 3000);
    assert_eq!(rig.scheduler.held(), 0);
}

/// When no thread can be started, the reads that wait fail with an error
/// that says so. The system cannot be made to refuse a thread here: the
/// test calls what follows such a refusal, with two reads queued.
#[test]
fn without_a_thread_the_reads_that_wait_fail() {
    let settings = SchedulerSettings {
        initial_limit: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let paths = rig.objects(3, 100);
    let first = rig.read_all(&paths[..1]);
    rig.settle();
    let queued = rig.read_all(&paths[1..]);
    wait_for("two reads queued", || rig.scheduler.waiting() == 2);
    let refusal = std::io::Error::other("no more threads");
    let shared = &rig.scheduler.shared;
    shared.locked(|state| shared.no_worker(state, &refusal));
    for read in within(&queued) {
        let error = read.unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final), "{error}");
        let message = error.to_string();
        assert!(
            message.contains("no thread could be started for remote reads: no more threads"),
            "{message}"
        );
    }
    rig.server.grant(1 << 20, None);
    assert!(within(&first).iter().all(Result::is_ok));
}

/// A COPC file with pages below its root page, whose root page is kept
/// already: the next query asks for the two others alone.
fn copc_after_its_root_page(rig: &Rig) -> Arc<CopcFile> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/copc/made/pages.copc.laz"
    );
    rig.server.put("/f.copc.laz", std::fs::read(path).unwrap());
    let source = rig.source("/f.copc.laz");
    let file = CopcFile::open(Arc::clone(&source)).unwrap();
    source.read_metadata(file.info().root_page()).unwrap();
    Arc::new(file)
}

/// How many nodes a query that allows missing pages gives, and the pages.
fn nodes_and_missing(file: &CopcFile) -> Result<(usize, u64), Error> {
    let selected = file.las().select(&Selection::all());
    file.nodes_but_missing(&Query::default(), &selected)
        .map(|(nodes, missing)| (nodes.len(), missing.count()))
}

/// A reader that skips units does not skip those whose request panicked: the
/// query ends, and the file is read whole afterwards (IO-17, D149).
#[test]
fn a_panic_in_a_request_leaves_no_page_out() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let file = copc_after_its_root_page(&rig);
    let panic_on = |path: Option<&str>| {
        // The panic is raised while the lock is held, which poisons it.
        let mut fault = rig
            .scheduler
            .shared
            .panic_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *fault = path.map(String::from);
    };
    panic_on(Some("/f.copc.laz"));
    let query = |file: &Arc<CopcFile>| {
        let file = Arc::clone(file);
        within(&background(move || nodes_and_missing(&file)))
    };
    let error = query(&file).unwrap_err();
    assert!(error.to_string().contains("panicked"), "{error}");
    assert!(error.concerns_run() && !error.ended_run(), "{error}");
    assert_eq!(file.missing().0.count(), 0);
    panic_on(None);
    assert_eq!(query(&file).unwrap(), (149, 0));
}

/// Nor those for which no thread could be started.
#[test]
fn a_thread_that_cannot_be_started_leaves_no_page_out() {
    let settings = SchedulerSettings {
        initial_limit: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let file = copc_after_its_root_page(&rig);
    rig.server.limit_rate();
    let first = rig.read_all(&rig.objects(1, 100));
    rig.settle();
    let query = {
        let file = Arc::clone(&file);
        background(move || nodes_and_missing(&file))
    };
    wait_for("the pages queued", || rig.scheduler.waiting() == 1);
    let refusal = std::io::Error::other("no more threads");
    let shared = &rig.scheduler.shared;
    shared.locked(|state| shared.no_worker(state, &refusal));
    let error = within(&query).unwrap_err();
    assert!(error.to_string().contains("no more threads"), "{error}");
    assert!(error.concerns_run() && !error.ended_run(), "{error}");
    assert_eq!(file.missing().0.count(), 0);
    rig.grant(1 << 20, None);
    assert!(within(&first).iter().all(Result::is_ok));
}

/// Metadata that could not be read is asked for again (IO-11). The bytes of
/// the error page, read so that its connection is reused, are counted
/// (IO-13).
#[test]
fn metadata_that_failed_is_asked_for_again() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/ept.json", pattern(100, 0));
    let page = Fault::TricklePage {
        status: 404,
        every: Duration::ZERO,
    };
    rig.server.faults("/ept.json", [page]);
    let source = rig.source("/ept.json");
    let read = {
        let source = Arc::clone(&source);
        background(move || source.read_all_metadata(MOST))
    };
    assert!(within(&read).unwrap_err().is_not_found());
    assert_eq!(rig.scheduler.counts().total.metadata.bytes, 1000);
    let read = background(move || source.read_all_metadata(MOST));
    assert_eq!(within(&read).unwrap(), pattern(100, 0));
    assert_eq!(rig.server.seen().len(), 2);
}

/// Whole objects under the bound of IO-14. Until an answer gives its length
/// a whole object reserves nothing, so that the first reads of 12 tiles of
/// 1 MiB all start under a bound of 2 MiB, up to the limit of requests in
/// flight; read again, their lengths known, two start.
#[test]
fn whole_objects_reserve_their_length_once_known() {
    let settings = SchedulerSettings {
        initial_limit: 12,
        max_held_bytes: 2 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let sources: Vec<_> = rig
        .objects(12, 1 << 20)
        .iter()
        .map(|path| rig.source(path))
        .collect();
    let batch = || {
        Batch::new(
            sources
                .iter()
                .map(|source| BatchRead::whole(Arc::clone(source), ReadKind::Points, MOST)),
        )
    };
    let first = batch();
    wait_for("12 requests at the server", || {
        rig.scheduler.in_flight() == 12 && rig.server.waiting() == 12
    });
    let read: Vec<_> = fed(
        &rig,
        &background(move || first.map(|(_, read)| read).collect()),
    );
    assert!(read.iter().all(Result::is_ok));
    wait_for("nothing held", || rig.scheduler.held() == 0);
    let seen = rig.server.seen().len();
    let second = batch();
    wait_for("their bodies", || rig.server.waiting() == 2);
    rig.server.grant(1 << 30, None);
    wait_for("no request in flight", || rig.scheduler.in_flight() == 0);
    assert_eq!(rig.server.seen().len(), seen + 2);
    assert_eq!(rig.scheduler.held(), 2 << 20);
    assert_eq!(rig.scheduler.shared.lock().reserved, 0);
    drop(second);
    assert_eq!(rig.scheduler.waiting(), 0);
}

/// A request gives back the bytes it reserved (IO-14), not those its answer
/// taught: a whole object, read for the first time beside a range that
/// stalls, leaves the reservation of the range as it was.
#[test]
fn a_length_learned_in_flight_is_not_given_back() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let paths = rig.objects(2, 2000);
    rig.server.faults(&paths[0], [Fault::Stall]);
    let range = rig.source(&paths[0]);
    let stalled = background(move || range.read(0..1000));
    wait_for("the range in flight", || rig.scheduler.in_flight() == 1);
    assert!(within(&rig.read_all(&paths[1..])).iter().all(Result::is_ok));
    wait_for("the range alone in flight", || {
        rig.scheduler.in_flight() == 1
    });
    assert_eq!(rig.scheduler.shared.lock().reserved, 1000);
    rig.scheduler.cancel();
    assert!(within(&stalled).is_err());
}

/// The point data that readers have not taken is bounded (IO-14): with a
/// limit of 4 MiB and reads of 1 MiB, four requests start, and one more each
/// time the reader takes a result; dropping the batch releases what it held
/// and its reads that had not started are never requested.
#[test]
fn bytes_not_taken_hold_back_new_requests() {
    let settings = SchedulerSettings {
        max_held_bytes: 4 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let size = 1 << 20;
    let paths = rig.objects(12, size);
    let reads: Vec<BatchRead> = paths
        .iter()
        .map(|path| BatchRead::range(rig.source(path), 0..size as u64, ReadKind::Points))
        .collect();
    let mut batch = Batch::new(reads);
    let quiet = || wait_for("no request in flight", || rig.scheduler.in_flight() == 0);
    quiet();
    assert_eq!(
        (rig.server.seen().len(), rig.scheduler.held()),
        (4, 4 << 20)
    );
    for taken in 1..=4 {
        let (index, read) = batch.next().unwrap();
        assert_eq!(read.unwrap(), pattern(size, index));
        quiet();
        assert_eq!(rig.server.seen().len(), 4 + taken);
        assert_eq!(rig.scheduler.held(), 4 << 20);
    }
    drop(batch);
    quiet();
    assert_eq!(rig.scheduler.held(), 0);
    assert_eq!(rig.scheduler.waiting(), 0);
    assert_eq!(rig.server.seen().len(), 8);
}

/// A batch never waits for ever on the bytes of another: with a limit of
/// 2 MiB held by a batch nobody reads, a second batch still gets its reads,
/// one request at a time, and metadata is never held back.
#[test]
fn a_reader_goes_on_while_another_batch_holds_the_bytes() {
    let settings = SchedulerSettings {
        max_held_bytes: 2 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let size = 1 << 20;
    let paths = rig.objects(10, size);
    let reads = |range: std::ops::Range<usize>| -> Vec<BatchRead> {
        paths[range]
            .iter()
            .map(|path| BatchRead::range(rig.source(path), 0..size as u64, ReadKind::Points))
            .collect()
    };
    let held = Batch::new(reads(0..5));
    wait_for("no request in flight", || rig.scheduler.in_flight() == 0);
    assert_eq!(rig.scheduler.held(), 2 << 20);
    let other = Batch::new(reads(5..10));
    let read = within(&background(move || {
        other
            .map(|(index, read)| (index, read.unwrap()))
            .collect::<Vec<_>>()
    }));
    assert_eq!(read.len(), 5);
    for (index, bytes) in read {
        assert_eq!(bytes, pattern(size, 5 + index));
    }
    rig.server.put("/ept.json", pattern(100, 7));
    assert_eq!(
        rig.source("/ept.json").read_all_metadata(MOST).unwrap(),
        pattern(100, 7)
    );
    drop(held);
    wait_for("nothing held", || rig.scheduler.held() == 0);
}

/// A request of point data, as the gate sees it, and what it reserves.
fn reserved(sizes: &Sizes, rig: &Rig, length: Option<u64>, asked: Asked) -> u64 {
    let url = Url::parse(&rig.server.url("/a")).unwrap();
    let object = Object::new(url);
    if let Some(length) = length {
        object.length.set(length).unwrap();
    }
    sizes.of(&Job {
        object: Arc::new(object),
        asked,
        parts: Vec::new(),
        received: Arc::default(),
        batch: Some(Arc::default()),
        left: Arc::default(),
        reserved: 0,
        stopped: AtomicBool::new(false),
        expects: AtomicU64::new(0),
    })
}

/// What a request reserves (IO-14): the bytes of its range; the length of a
/// whole object, when an answer gave it, but no more than is read of it,
/// whatever a server claims; else twice the mean of those received from its
/// host, and nothing before the first.
#[test]
fn what_a_request_reserves() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let mut sizes = Sizes::default();
    let whole = |most| Asked::Whole { most };
    let of = |sizes: &Sizes, length, asked| reserved(sizes, &rig, length, asked);
    assert_eq!(of(&sizes, None, Asked::Range(100..350)), 250);
    assert_eq!(of(&sizes, Some(700), whole(1000)), 700);
    assert_eq!(of(&sizes, Some(1 << 60), whole(1000)), 1000);
    assert_eq!(of(&sizes, None, whole(1000)), 0);
    let host = Object::new(Url::parse(&rig.server.url("/")).unwrap()).host;
    sizes.learn(&"other:80".into(), 1 << 40);
    sizes.learn(&host, 100);
    sizes.learn(&host, 300);
    assert_eq!(of(&sizes, None, whole(1000)), 400);
    assert_eq!(of(&sizes, None, whole(350)), 350);
    assert_eq!(of(&sizes, Some(700), whole(1000)), 700);
}

/// A length that a server claims beyond the most that is read of an object
/// holds no other read back.
#[test]
fn a_false_length_holds_no_other_read_back() {
    let settings = SchedulerSettings {
        initial_limit: 12,
        max_held_bytes: 8 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.put("/false", pattern(100, 0));
    let bad = rig.source("/false");
    // As an earlier answer to a range of it claimed.
    let (_, target) = scheduled(&bad).unwrap();
    let _ = target.length.set(1 << 60);
    rig.server.limit_rate();
    let mut reads = vec![BatchRead::whole(bad, ReadKind::Points, 1 << 20)];
    for path in rig.objects(7, 1000) {
        reads.push(BatchRead::range(
            rig.source(&path),
            0..1000,
            ReadKind::Points,
        ));
    }
    let batch = Batch::new(reads);
    // All of them are in flight at once.
    wait_for("the requests at the server", || rig.server.waiting() == 8);
    rig.server.grant(1 << 30, None);
    let read = batch.map(|(index, read)| (index, read.is_ok()));
    let failed: Vec<_> = read.filter(|(_, ok)| !ok).collect();
    assert_eq!(failed, [(0, false)]);
}

/// What requests in flight receive beyond what they reserved is held as it
/// arrives: a whole object whose length nobody knew, of which 3 MiB arrived
/// under a bound of 2 MiB, holds the reads of another batch back, until a
/// reader waits for them. When it ends, nothing of it stays counted.
#[test]
fn bytes_that_arrive_beyond_the_reservation_are_held() {
    let settings = SchedulerSettings {
        initial_limit: 12,
        max_held_bytes: 2 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let paths = rig.objects(4, 4 << 20);
    let whole = |path: &String| BatchRead::whole(rig.source(path), ReadKind::Points, MOST);
    let first = Batch::new([whole(&paths[0])]);
    wait_for("the first request", || rig.server.waiting() == 1);
    rig.server.grant(3 << 20, None);
    let beyond = || rig.scheduler.shared.arrivals.beyond();
    wait_for("3 MiB to arrive", || beyond() == 3 << 20);
    let others = Batch::new(paths[1..].iter().map(whole));
    assert_eq!((rig.scheduler.in_flight(), rig.scheduler.waiting()), (1, 3));
    rig.server.grant(1 << 30, None);
    for (_, read) in first {
        assert_eq!(read.unwrap().len(), 4 << 20);
    }
    let others = background(move || others.map(|(_, read)| read.unwrap().len()).sum());
    let read: usize = fed(&rig, &others);
    assert_eq!(read, 3 * (4 << 20));
    assert_eq!(beyond(), 0);
}

/// Metadata is kept once an object: whole reads that take different numbers
/// of bytes, and ranges read before, leave the whole object alone.
#[test]
fn metadata_is_kept_once() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/ept.json", pattern(1000, 0));
    let source = rig.source("/ept.json");
    source.read_metadata(0..100).unwrap();
    source.read_metadata(500..600).unwrap();
    let mosts = [1000, 2000, 3000, 4000];
    let batch = Batch::new(
        mosts.map(|most| BatchRead::whole(Arc::clone(&source), ReadKind::Metadata, most)),
    );
    assert_eq!(batch.filter(|(_, read)| read.is_ok()).count(), 4);
    let state = rig.scheduler.shared.lock();
    let kept: Vec<_> = state.cache.ready.values().flatten().collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].whole && kept[0].bytes.len() == 1000);
    assert_eq!(kept[0].bytes.capacity(), 1000);
}

/// Once an object of 1 MiB came from a host, others of it reserve 2 MiB each:
/// of 12 tiles never read, two start under a bound of 4 MiB.
#[test]
fn objects_received_say_what_the_next_reserve() {
    let settings = SchedulerSettings {
        initial_limit: 12,
        max_held_bytes: 4 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let paths = rig.objects(13, 1 << 20);
    rig.source(&paths[0]).read_all(MOST).unwrap();
    rig.server.limit_rate();
    let batch = Batch::new(
        paths[1..]
            .iter()
            .map(|path| BatchRead::whole(rig.source(path), ReadKind::Points, MOST)),
    );
    assert_eq!(
        (rig.scheduler.in_flight(), rig.scheduler.waiting()),
        (2, 10)
    );
    drop(batch);
    rig.server.grant(1 << 30, None);
}

/// Beside a whole object nothing is kept, whichever arrives last, and what is
/// kept takes no more room than its bytes.
#[test]
fn nothing_is_kept_beside_a_whole_object() {
    let mut cache = Cache::new(1 << 20);
    let name = CacheName {
        url: Url::parse("http://host/a").unwrap(),
        of_s3: false,
    };
    for asked in [
        Asked::Range(0..10),
        Asked::Whole { most: 1000 },
        Asked::Range(20..30),
        Asked::Whole { most: 2000 },
    ] {
        let mut bytes = Vec::with_capacity(5000);
        bytes.extend(match &asked {
            Asked::Range(range) => vec![1; (range.end - range.start) as usize],
            Asked::Whole { .. } => vec![2; 100],
        });
        let key = CacheKey {
            name: name.clone(),
            asked,
            known: None,
            version: None,
        };
        let told = Told {
            length: Some(100),
            redirected: false,
            stamp: Stamp::default(),
        };
        cache.resolve(key, bytes, told);
        let kept = &cache.ready[&name];
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].bytes.capacity(), kept[0].bytes.len());
    }
    assert!(cache.ready[&name][0].whole);
}

/// Metadata is never held back, and holds no point data back (IO-14): what
/// arrives of it does not count, and its length says nothing of tiles.
#[test]
fn metadata_counts_for_no_tile() {
    let settings = SchedulerSettings {
        initial_limit: 12,
        max_held_bytes: 2 << 20,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    let paths = rig.objects(5, 4 << 20);
    let source = rig.source(&paths[0]);
    let metadata = background(move || source.read_all_metadata(MOST));
    wait_for("the request", || rig.server.waiting() == 1);
    rig.server.grant(3 << 20, None);
    wait_for("3 MiB to arrive", || {
        rig.scheduler.counts().total.metadata.bytes == 3 << 20
    });
    let beyond = || rig.scheduler.shared.arrivals.beyond();
    assert_eq!(beyond(), 0);
    let tiles = |paths: &[String]| {
        let whole = |path: &String| BatchRead::whole(rig.source(path), ReadKind::Points, MOST);
        Batch::new(paths.iter().map(whole).collect::<Vec<_>>())
    };
    let first = tiles(&paths[1..3]);
    assert_eq!((rig.scheduler.in_flight(), rig.scheduler.waiting()), (3, 0));
    wait_for("their bodies", || rig.server.waiting() == 3);
    let first = background(move || first.filter(|(_, read)| read.is_ok()).count());
    assert_eq!(fed(&rig, &first), 2);
    assert_eq!(within(&metadata).unwrap().len(), 4 << 20);
    wait_for("no request in flight", || rig.scheduler.in_flight() == 0);
    // The two tiles, and not the metadata.
    let (_, objects) = *rig
        .scheduler
        .shared
        .lock()
        .sizes
        .received
        .values()
        .next()
        .unwrap();
    assert_eq!(objects, 2);
}

/// An error of an attempt that is of no known kind says nothing of the
/// object, though the same error may be of one source elsewhere (IO-17). No
/// attempt gives one: it is made here by hand.
#[test]
fn an_error_of_no_known_kind_is_of_the_run() {
    let other = Error::InvalidLas {
        location: "f".into(),
        offset: None,
        reason: "no".into(),
    };
    assert!(!other.concerns_run());
    let (failure, cause) = failure_and_cause(other);
    assert_eq!(failure, Failure::Final);
    assert!(cause.contains("no"), "{cause}");
}
