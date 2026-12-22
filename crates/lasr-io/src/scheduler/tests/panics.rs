//! What a panic in the scheduler's own bookkeeping does (EN-43, D130): it
//! cancels the run on whatever thread it happens, and every read that waits
//! or comes later ends with an internal error that gives its message. The
//! rule of the limit and the clock, which the bookkeeping calls at each of
//! its steps, panic here when a test asks for it, on a worker or on a thread
//! of the caller; each test sets a state in which nothing else runs.

use super::super::limit::{Limit, Rule};
use super::*;

const MESSAGE: &str = "a panic of the rule";

/// Which call of the rule panics, and on which threads.
#[derive(Clone, Copy, Debug)]
struct Trap {
    call: &'static str,
    on_worker: bool,
    /// Every such call from now on, not the next one alone.
    always: bool,
    /// The next look at the clock panics too: the cleaning up after the
    /// first panic.
    twice: bool,
}

const TRAP: Trap = Trap {
    call: "tick",
    on_worker: true,
    always: false,
    twice: false,
};

/// The rule of IO-6 with a trap.
#[derive(Debug)]
struct Trapped {
    rule: Limit,
    trap: Arc<Mutex<Option<Trap>>>,
    clock: Arc<ManualClockDebug>,
}

/// The clock, in a rule that prints itself.
struct ManualClockDebug(Arc<ManualClock>);

impl fmt::Debug for ManualClockDebug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ManualClock")
    }
}

impl Trapped {
    fn at(&self, call: &str) {
        let on_worker = thread::current().name() == Some("lasr-io");
        let mut armed = self.trap.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(trap) = *armed else { return };
        if trap.call != call || trap.on_worker != on_worker {
            return;
        }
        if !trap.always {
            *armed = None;
        }
        self.clock.0.panics.store(trap.twice, Ordering::Relaxed);
        drop(armed);
        panic!("{MESSAGE}");
    }
}

impl Rule for Trapped {
    fn get(&self) -> usize {
        self.rule.get()
    }
    fn next_end(&self) -> Option<Instant> {
        self.rule.next_end()
    }
    fn add(&mut self, bytes: u64) {
        self.at("add");
        self.rule.add(bytes);
    }
    fn waited(&mut self) {
        self.rule.waited();
    }
    fn has_waited(&self) -> bool {
        self.at("has_waited");
        self.rule.has_waited()
    }
    fn tick(&mut self, now: Instant) -> bool {
        self.at("tick");
        self.rule.tick(now)
    }
    fn halve(&mut self, now: Instant) -> bool {
        self.at("halve");
        self.rule.halve(now)
    }
}

type Reads = mpsc::Receiver<Vec<Result<Vec<u8>, Error>>>;

/// A rig whose rule has a trap, with reads that wait when the trap springs.
struct Case {
    rig: Rig,
    trap: Arc<Mutex<Option<Trap>>>,
    waiting: Vec<Reads>,
    /// Whether the cleaning up after the panic is done: not when it panics.
    cleaned: bool,
}

impl Case {
    /// With a limit of 3.
    fn new() -> Self {
        let hour = Duration::from_secs(3600);
        let http = HttpSettings {
            read_timeout: hour,
            headers_timeout: hour,
            min_body_rate: 0,
            scheduler: SchedulerSettings {
                initial_limit: 3,
                ..SchedulerSettings::default()
            },
            ..HttpSettings::default()
        };
        let clock = ManualClock::new();
        let trap = Arc::new(Mutex::new(None));
        let rule = Trapped {
            rule: Limit::new(&http.scheduler, 0, clock.now()),
            trap: Arc::clone(&trap),
            clock: Arc::new(ManualClockDebug(Arc::clone(&clock))),
        };
        let server = TestServer::start();
        let client = Arc::new(HttpClient::new(&http, &Environment::default()).unwrap());
        let scheduler = Arc::new(Scheduler::with_rule(
            client,
            &http.scheduler,
            Clock::Manual(Arc::clone(&clock)),
            Jitter::fixed([1.0]),
            Box::new(rule),
        ));
        Self {
            rig: Rig {
                clock,
                scheduler,
                arrivals: Mutex::new((0, Duration::ZERO)),
                server,
            },
            trap,
            waiting: Vec::new(),
            cleaned: true,
        }
    }

    /// [`Case::new`] with reads that wait at the server for ever, of point
    /// data and of metadata, one batch waiting for the metadata that another
    /// asked for: two places of three are taken, and nothing else runs.
    fn with_reads() -> Self {
        let mut case = Self::new();
        for path in ["/points", "/metadata"] {
            case.rig.server.put(path, pattern(100, 0));
            case.rig.server.faults(path, [Fault::Stall]);
        }
        for (path, kind) in [
            ("/points", ReadKind::Points),
            ("/metadata", ReadKind::Metadata),
            ("/metadata", ReadKind::Metadata),
        ] {
            let reads = case.read(path, kind);
            case.waiting.push(reads);
        }
        case.asleep(2, 2);
        case
    }

    /// Hands over two reads of the whole of `path`, which one request
    /// serves, on this thread.
    fn batch(&self, path: &str, kind: ReadKind) -> Batch {
        let source = self.rig.source(path);
        Batch::new([0, 1].map(|_| BatchRead::whole(Arc::clone(&source), kind)))
    }

    /// [`Case::batch`], whose reads another thread waits for.
    fn read(&self, path: &str, kind: ReadKind) -> Reads {
        let batch = self.batch(path, kind);
        background(move || batch.map(|(_, read)| read).collect())
    }

    /// Waits until `in_flight` requests of `seen` so far are at the server
    /// and every other
    /// worker sleeps: one that ended an attempt keeps the lock until it does,
    /// and one just started, to watch the clock, has the watch once it does.
    fn asleep(&self, in_flight: usize, seen: usize) {
        wait_for("the workers to have nothing to do", || {
            let state = self.rig.scheduler.shared.lock();
            state.core.in_flight() == in_flight
                && state.handoff.is_empty()
                && state.workers == state.idle + in_flight
                && state.unwatched().is_none()
        });
        wait_for("the requests at the server", || {
            self.rig.server.seen().len() == seen
        });
    }

    fn arm(&self, trap: Trap) {
        *self.trap.lock().unwrap() = Some(trap);
    }

    /// The trap has sprung, and every read that waits, and those that come
    /// now, end with the internal error; no worker is left, and the counters
    /// and the state can be read.
    fn assert_ended(self, message: &str) {
        let Self {
            rig,
            waiting,
            cleaned,
            ..
        } = self;
        for reads in &waiting {
            for read in within(reads) {
                assert_internal(&read.unwrap_err(), message);
            }
        }
        // What the server would answer, had it been asked.
        rig.server.put("/later", pattern(100, 0));
        let seen = rig.server.seen().len();
        for path in ["/later", "/metadata"] {
            for kind in [ReadKind::Points, ReadKind::Metadata] {
                let source = rig.source(path);
                let read = background(move || match kind {
                    ReadKind::Points => source.read(0..10),
                    ReadKind::Metadata => source.read_metadata(None),
                });
                assert_internal(&within(&read).unwrap_err(), message);
            }
        }
        assert_eq!(rig.server.seen().len(), seen);
        wait_for("the workers to end", || {
            let state = rig.scheduler.shared.lock();
            (state.workers, state.idle) == (0, 0)
        });
        assert!(!cleaned || rig.scheduler.waiting() == 0);
        // Each request that the server saw is counted; one that a worker had
        // in its hands is counted too, and refused by the client.
        let total = rig.scheduler.counts().total;
        let counted = total.points.requests + total.metadata.requests;
        assert!(
            (seen as u64..=seen as u64 + 1).contains(&counted),
            "{total:?}"
        );
        let state = format!("{:?}", rig.scheduler);
        assert!(state.contains(message), "{state}");
    }
}

/// The error of a read that a panic of the scheduler stopped: final, not
/// "cancelled", with the panic's message and what was read.
#[track_caller]
fn assert_internal(error: &Error, message: &str) {
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    let text = error.to_string();
    let expected =
        format!("internal error: the I/O scheduler panicked, which cancelled the run: {message}");
    assert!(text.contains(&expected), "{text}");
    assert!(text.contains("http://127.0.0.1:"), "{text}");
}

/// A worker that ends an attempt, `Shared::finish`: before anything is
/// counted (`add`), in the middle, when the failure halves the limit
/// (`halve`), and after the reads have their bytes, when the next requests
/// are dispatched (`tick`). The reads that met the panic are of point data,
/// whose way back is lost with the job, or of metadata. Once the rule panics
/// at every later call too, and once the cleaning up panics.
#[test]
fn at_the_end_of_an_attempt() {
    for (call, always, twice) in [
        ("add", false, false),
        ("halve", false, false),
        ("tick", false, false),
        ("halve", true, false),
        ("halve", false, true),
    ] {
        for kind in [ReadKind::Points, ReadKind::Metadata] {
            let mut case = Case::with_reads();
            case.cleaned = !twice;
            case.rig.server.limit_rate();
            case.rig.server.put("/met", pattern(100, 0));
            let trap = Trap {
                call,
                always,
                twice,
                ..TRAP
            };
            if call == "halve" {
                case.rig.server.faults("/met", [Fault::Status(503)]);
                case.arm(trap);
                case.waiting.push(case.read("/met", kind));
            } else {
                let met = case.read("/met", kind);
                wait_for("the read at the server", || case.rig.server.waiting() == 1);
                // Behind it in the queue, the limit being reached.
                case.waiting.push(case.read("/queued", ReadKind::Points));
                case.asleep(3, 3);
                case.arm(trap);
                case.rig.server.grant(1 << 20, None);
                if call == "tick" {
                    for read in within(&met) {
                        assert_eq!(read.unwrap(), pattern(100, 0));
                    }
                } else {
                    case.waiting.push(met);
                }
            }
            case.assert_ended(MESSAGE);
        }
    }
}

/// A worker that takes a job and looks whether another must watch the
/// clock: the job in its hands is not made, or fails at once.
#[test]
fn when_a_worker_takes_a_job() {
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        // The first worker of the scheduler, which finds the job when it
        // starts.
        let mut case = Case::new();
        case.arm(Trap {
            call: "has_waited",
            ..TRAP
        });
        case.waiting.push(case.read("/taken", kind));
        case.assert_ended(MESSAGE);
    }
}

/// An idle worker that looks for something to do, woken here for nothing as
/// a condition variable may.
#[test]
fn when_an_idle_worker_looks() {
    let case = Case::with_reads();
    case.rig.server.put("/read", pattern(100, 0));
    let read = within(&case.read("/read", ReadKind::Points));
    assert!(read.iter().all(Result::is_ok));
    case.asleep(2, 3);
    case.arm(TRAP);
    case.rig.scheduler.shared.wake.notify_all();
    case.assert_ended(MESSAGE);
}

/// A trap for the thread of a caller.
const CALLER: Trap = Trap {
    on_worker: false,
    ..TRAP
};

/// The thread that hands reads over, `Scheduler::submit`: it goes on, and
/// its reads end with the error.
#[test]
fn when_reads_are_handed_over() {
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        let mut case = Case::with_reads();
        case.arm(CALLER);
        let batch = case.batch("/submitted", kind);
        assert!(case.trap.lock().unwrap().is_none());
        case.waiting
            .push(background(move || batch.map(|(_, read)| read).collect()));
        case.assert_ended(MESSAGE);
    }
}

/// The thread that takes point data, `Scheduler::release`: the read it took
/// is given, the next one of its batch ends with the error.
#[test]
fn when_bytes_are_taken() {
    let case = Case::with_reads();
    case.rig.server.put("/taken", pattern(100, 0));
    case.rig.server.put("/other", pattern(100, 0));
    case.rig.server.faults("/other", [Fault::Stall]);
    let mut batch = Batch::new(
        ["/taken", "/other"].map(|path| BatchRead::whole(case.rig.source(path), ReadKind::Points)),
    );
    wait_for("the bytes to be held", || case.rig.scheduler.held() == 100);
    case.asleep(3, 4);
    case.arm(CALLER);
    let (index, read) = batch.next().unwrap();
    assert_eq!((index, read.unwrap()), (0, pattern(100, 0)));
    assert!(case.trap.lock().unwrap().is_none());
    let (index, read) = batch.next().unwrap();
    assert_eq!(index, 1);
    assert_internal(&read.unwrap_err(), MESSAGE);
    assert!(batch.next().is_none());
    drop(batch);
    case.assert_ended(MESSAGE);
}

/// The thread that drops reads, `Scheduler::abandon` in the `Drop` of
/// `Pending`: it goes on, also when it drops them because it panics, where
/// a second panic that left the `Drop` would abort the process.
#[test]
fn when_reads_are_dropped() {
    for unwinding in [false, true] {
        let case = Case::with_reads();
        case.rig.server.faults("/dropped", [Fault::Stall]);
        let batch = case.batch("/dropped", ReadKind::Points);
        case.asleep(3, 3);
        case.arm(CALLER);
        let reader = thread::spawn(move || {
            let _batch = batch;
            assert!(!unwinding, "a panic of the reader");
        });
        match reader.join() {
            Ok(()) => assert!(!unwinding),
            Err(payload) => {
                assert!(unwinding);
                assert_eq!(panic_message(payload.as_ref()), "a panic of the reader");
            }
        }
        assert!(case.trap.lock().unwrap().is_none());
        case.assert_ended(MESSAGE);
    }
}

/// The caller that cancels, `Scheduler::cancel`: the reads that wait are
/// told first, that the run was cancelled, which is true.
#[test]
fn when_the_run_is_cancelled() {
    let case = Case::with_reads();
    case.rig.clock.panics.store(true, Ordering::Relaxed);
    case.rig.scheduler.cancel();
    assert!(!case.rig.clock.panics.load(Ordering::Relaxed));
    for read in case.waiting.iter().flat_map(within) {
        assert!(matches!(read, Err(Error::Cancelled { .. })), "{read:?}");
    }
    let shared = &case.rig.scheduler.shared;
    wait_for("the workers to end", || shared.lock().workers == 0);
    case.rig.scheduler.counts();
}

/// The `Drop` of the scheduler, also while its owner unwinds: the workers
/// that sleep end.
#[test]
fn when_the_scheduler_is_dropped() {
    for unwinding in [false, true] {
        let case = Case::new();
        case.rig.server.put("/read", pattern(100, 0));
        let read = within(&case.read("/read", ReadKind::Points));
        assert!(read.iter().all(Result::is_ok));
        case.asleep(0, 1);
        let shared = Arc::clone(&case.rig.scheduler.shared);
        // The thread that read may still hold the scheduler.
        wait_for("the last owner", || {
            Arc::strong_count(&case.rig.scheduler) == 1
        });
        let clock = Arc::clone(&case.rig.clock);
        clock.panics.store(true, Ordering::Relaxed);
        let owner = thread::spawn(move || {
            let _case = case;
            assert!(!unwinding, "a panic of the owner");
        });
        assert_eq!(owner.join().is_err(), unwinding);
        assert!(!clock.panics.load(Ordering::Relaxed));
        wait_for("the workers to end", || shared.lock().workers == 0);
    }
}

/// What every change of the state goes through, for those that call neither
/// the rule nor the clock: the count of a request sent and of a unit fetched
/// again. The panic that is reported is the first, and one after a cancel
/// changes nothing.
#[test]
fn in_any_change_of_the_state() {
    let case = Case::with_reads();
    let shared = Arc::clone(&case.rig.scheduler.shared);
    for message in ["the first panic", "the second panic"] {
        assert_eq!(shared.locked(|_| -> u8 { panic!("{message}") }), None);
    }
    case.assert_ended("the first panic");
    let case = Case::with_reads();
    case.rig.scheduler.cancel();
    let shared = Arc::clone(&case.rig.scheduler.shared);
    assert_eq!(shared.locked(|_| -> u8 { panic!("{MESSAGE}") }), None);
    for read in case.waiting.iter().flat_map(within) {
        assert!(matches!(read, Err(Error::Cancelled { .. })), "{read:?}");
    }
}

/// The state is shown when the lock is only poisoned, by a panic outside
/// the guard, and called locked only while a thread holds it.
#[test]
fn a_poisoned_lock_is_not_shown_as_locked() {
    let case = Case::new();
    let shared = Arc::clone(&case.rig.scheduler.shared);
    let holder = thread::spawn(move || {
        let _state = shared.lock();
        panic!("a panic with the lock");
    });
    assert!(holder.join().is_err());
    assert!(case.rig.scheduler.shared.state.is_poisoned());
    let shown = format!("{:?}", case.rig.scheduler);
    assert!(shown.contains("in_flight: 0"), "{shown}");
    let _state = case.rig.scheduler.shared.lock();
    let shown = format!("{:?}", case.rig.scheduler);
    assert!(shown.contains("state: \"locked\""), "{shown}");
}
