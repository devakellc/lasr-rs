//! What a panic in the scheduler's own bookkeeping does (EN-43, D130): it
//! cancels the run on whatever thread it happens, and every read that waits
//! or comes later ends with an internal error that gives its message. The
//! rule of the limit and the clock, which the bookkeeping calls at each of
//! its steps, panic here when a test asks for it, on a worker or on a thread
//! of the caller; each test sets a state in which nothing else runs.

use super::super::limit::{Attempt, Limit, Rule};
use super::*;
use crate::catalog::{Catalog, CatalogOptions, Readable};
use crate::ept::MissingUnits;
use crate::error::TOLD;
use crate::source::ByteSources;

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
        self.at("get");
        self.rule.get()
    }
    fn next_end(&self) -> Option<Instant> {
        self.rule.next_end()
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
    fn show(&mut self, now: Instant, in_flight: &[Attempt]) {
        self.at("show");
        self.rule.show(now, in_flight);
    }
    fn ended(&mut self, now: Instant, attempt: &Attempt, failure: Option<Failure>) {
        self.at("ended");
        self.rule.ended(now, attempt, failure);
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
            rule: Limit::new(&http, clock.now()),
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
        Batch::new([0, 1].map(|_| BatchRead::whole(Arc::clone(&source), kind, MOST)))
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
                    ReadKind::Metadata => source.read_all_metadata(MOST),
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
        let total = rig.scheduler.counts().total;
        let counted = total.points.requests + total.metadata.requests;
        assert_eq!(counted, seen as u64, "{total:?}");
        let state = format!("{:?}", rig.scheduler);
        assert!(state.contains(message), "{state}");
    }
}

/// The error of a read that a panic of the scheduler stopped: one that ended
/// the run, not a failure of the object nor "cancelled", with the panic's
/// message and what was read.
#[track_caller]
fn assert_internal(error: &Error, message: &str) {
    assert!(
        matches!(error, Error::SchedulerPanicked { .. }),
        "{error:?}"
    );
    assert!(error.ended_run());
    assert_eq!(error.failure(), None);
    let text = error.to_string();
    let expected =
        format!("internal error: the I/O scheduler panicked, which cancelled the run: {message}");
    assert!(text.contains(&expected), "{text}");
    assert!(text.contains("http://127.0.0.1:"), "{text}");
}

/// A worker that ends an attempt, `Shared::finish`: before anything is
/// counted (`show`, `tick`), when the rule is told of the attempt, an answer
/// or a refusal (`ended`), and after the reads have their bytes, when the next
/// requests are dispatched (`get`). The reads that met the panic are of point data,
/// whose way back is lost with the job, or of metadata. Once the rule panics
/// at every later call too, and once the cleaning up panics.
#[test]
fn at_the_end_of_an_attempt() {
    for (call, refused, always, twice) in [
        ("show", false, false, false),
        ("tick", false, false, false),
        ("ended", false, false, false),
        ("ended", true, false, false),
        ("get", false, false, false),
        ("ended", true, true, false),
        ("ended", true, false, true),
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
            if refused {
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
                if call == "get" {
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
/// clock: no attempt is made of the job.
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

/// Headers on their way for a catalog (IO-45): it ends with the error of the
/// run, not as one whose file cannot be read. So does one that goes on past
/// such files (D104).
#[test]
fn when_a_catalog_reads_headers() {
    a_catalog_that_reads_headers(|inputs, sources| Catalog::build(inputs, sources).map(drop));
    a_catalog_that_reads_headers(|inputs, sources| build_readable(inputs, sources).map(drop));
}

fn build_readable(inputs: &[Location], sources: &ByteSources) -> Result<Readable, Error> {
    Catalog::build_readable(inputs, sources, CatalogOptions::default())
}

fn a_catalog_that_reads_headers(build: fn(&[Location], &ByteSources) -> Result<(), Error>) {
    let case = Case::with_reads();
    case.rig.server.faults("/a.las", [Fault::Stall]);
    case.rig.server.faults("/b.las", [Fault::Stall]);
    let inputs =
        ["/a.las", "/b.las"].map(|path| Location::parse(&case.rig.server.url(path)).unwrap());
    let sources = ByteSources::with_scheduler(Arc::clone(&case.rig.scheduler));
    let catalog = background(move || build(&inputs, &sources));
    // The limit leaves room for one of the two.
    case.asleep(3, 3);
    case.arm(CALLER);
    drop(case.batch("/submitted", ReadKind::Points));
    assert_internal(&within(&catalog).unwrap_err(), MESSAGE);
    case.assert_ended(MESSAGE);
}

/// A panic of a thread that reads headers (EN-43): the catalog ends with an
/// error that says so, no file after those on their way is asked for, and the
/// run is not cancelled.
///
/// Every thread has a file and a place under the limit. That of the last but
/// one panics once all the others are asked for; the read of the last, which is
/// never answered, is given up, which says that the panic is known; and only
/// then are those before answered.
#[test]
fn of_a_reader_of_headers() {
    let las = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/synthetic/formats/las1.2_pdrf1.las");
    let las = std::fs::read(las).unwrap();
    let threads = SchedulerSettings::default().ceiling;
    let settings = SchedulerSettings {
        initial_limit: threads,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let before = threads - 2;
    let location = |i: usize| {
        let path = if i == before {
            "/panics-told.las".to_string()
        } else {
            format!("/{i}.las")
        };
        rig.server.put(&path, las.clone());
        if i < before {
            rig.server.faults(&path, [Fault::Hold(before + 1)]);
        } else if i == before + 1 {
            rig.server.faults(&path, [Fault::Stall]);
        }
        Location::parse(&rig.server.url(&path)).unwrap()
    };
    let inputs: Vec<Location> = (0..500).map(location).collect();
    let sources = Arc::new(ByteSources::with_scheduler(Arc::clone(&rig.scheduler)));
    let build = |inputs: &[Location]| {
        let (sources, inputs) = (Arc::clone(&sources), inputs.to_vec());
        background(move || Catalog::build(&inputs, &sources))
    };
    let (tell, told) = mpsc::channel();
    TOLD.lock()
        .unwrap()
        .push((inputs[before].to_string(), told));
    let catalog = build(&inputs);
    wait_for("the other headers asked for", || {
        rig.server.seen().len() == before + 1
    });
    tell.send(()).unwrap();
    wait_for("the file after the panic to be given up", || {
        rig.scheduler.metadata_waiting() == before
    });
    assert!(catalog.try_recv().is_err());
    rig.server.put("/release", pattern(10, 0));
    rig.server.faults("/release", [Fault::Hold(before + 1)]);
    let release = rig.source("/release");
    within(&background(move || release.read_all(MOST))).unwrap();
    let error = within(&catalog).unwrap_err();
    assert!(error.to_string().ends_with(READER), "{error}");
    assert!(!error.ended_run() && !error.is_not_found());
    // Those before, the one after, and the release.
    assert_eq!(rig.server.seen().len(), before + 2);
    within(&build(&inputs[..before])).unwrap();
}

/// Panics of the threads that read headers (EN-43) while a catalog goes on past
/// the files that cannot be read: it names each and reads every other (D173),
/// here with more panics than there are threads. So on the calling thread,
/// which reads local files, and where a run ends with one.
#[test]
fn of_readers_of_headers_that_are_passed_over() {
    let las = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/synthetic/formats/las1.2_pdrf1.las");
    let las = std::fs::read(las).unwrap();
    let settings = SchedulerSettings {
        initial_limit: 4,
        ceiling: 4,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let panics = |i: usize| i >= 20 && i.is_multiple_of(5);
    let names: Vec<String> = (0..500)
        .map(|i| match i {
            30 => "30-panics-with-its-name.las".to_string(),
            i if panics(i) => format!("{i}-panics.las"),
            i => format!("{i}.las"),
        })
        .collect();
    let location = |name: &String| {
        let path = format!("/{name}");
        rig.server.put(&path, las.clone());
        Location::parse(&rig.server.url(&path)).unwrap()
    };
    let inputs: Vec<Location> = names.iter().map(location).collect();
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let threads = sources.requests_at_once();
    assert!((0..500).filter(|&i| panics(i)).count() > threads);

    // The same files as a VPC lists them, and on this machine.
    let dir = std::env::temp_dir().join(format!("lasr-panics-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let features: Vec<String> = names
        .iter()
        .map(|name| {
            std::fs::write(dir.join(name), &las).unwrap();
            format!(
                r#"{{"type": "Feature", "stac_version": "1.0.0", "properties": {{}},
                "assets": {{"data": {{"href": "{name}"}}}}}}"#
            )
        })
        .collect();
    let vpc = format!(
        r#"{{"type": "FeatureCollection", "features": [{}]}}"#,
        features.join(",")
    );
    rig.server.put("/a.vpc", vpc.clone());
    std::fs::write(dir.join("a.vpc"), vpc).unwrap();
    let local = |name: &str| Location::Local(dir.join(name));
    let remote_vpc = [Location::parse(&rig.server.url("/a.vpc")).unwrap()];
    let locals: Vec<Location> = names.iter().map(|name| local(name)).collect();
    for inputs in [&inputs[..], &remote_vpc, &locals, &[local("a.vpc")]] {
        let found = build_readable(inputs, &sources).unwrap();
        let (bad, good): (Vec<usize>, Vec<usize>) = (0..500).partition(|&i| panics(i));
        let read = found.catalog.unwrap();
        assert_eq!(read.sources().len(), good.len());
        for (source, i) in read.sources().iter().zip(good) {
            let end = format!("/{}", names[i]);
            assert!(
                source
                    .location()
                    .to_string()
                    .replace('\\', "/")
                    .ends_with(&end)
            );
        }
        assert_eq!(found.unreadable.len(), bad.len());
        for (source, i) in found.unreadable.iter().zip(bad) {
            let error = source.error.to_string();
            assert!(
                matches!(source.error, Error::HeaderPanicked { .. }),
                "{error}"
            );
            assert!(
                error.contains(&names[i]) && !error.contains("SECRET"),
                "{error}"
            );
            let hidden =
                error.ends_with("a message that is not shown, as it may hold a part of a location");
            assert!(
                if i == 30 {
                    hidden
                } else {
                    error.ends_with(READER)
                },
                "{error}"
            );
        }
    }
    // Alone; and a run ends with it, here too.
    let alone = [local(&names[20])];
    let found = build_readable(&alone, &sources).unwrap();
    assert!(found.catalog.is_none() && found.unreadable.len() == 1);
    let error = Catalog::build(&alone, &sources).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(error, Error::HeaderPanicked { .. }), "{error}");
}

/// A request that panics says nothing of its server, however many do: none is
/// given up for it (D168), and each file is named with the panic.
#[test]
fn of_the_requests_for_headers() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    *rig.scheduler.shared.panic_on.lock().unwrap() = Some(".las".into());
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let location = |i| Location::parse(&rig.server.url(&format!("/{i}.las"))).unwrap();
    let inputs: Vec<Location> = (0..8).map(location).collect();
    let found = build_readable(&inputs, &sources).unwrap();
    assert_eq!(found.unreadable.len(), 8);
    for source in found.unreadable {
        let error = source.error.to_string();
        assert!(error.contains("the request panicked"), "{error}");
    }
}

/// The end of the message of a reader that panicked.
const READER: &str = "was not read: internal error, a defect of lasr-rs to be reported: its reader \
                      panicked: a panic of the header reader";

/// A panic while an EPT dataset is opened for the catalog (EN-43): the error
/// names the probe tile, or the `ept.json` for anything else, also when units
/// may be missing, and the sources serve the next catalog.
#[test]
fn of_the_opening_of_a_dataset() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/synthetic/pdrf6/ept");
    let scratch = std::env::temp_dir().join(format!("lasr-ept-{}", std::process::id()));
    let names = [
        "ept.json",
        "ept-hierarchy/0-0-0-0.json",
        "ept-data/0-0-0-0.laz",
    ];
    let datasets = [
        ("panics-tile", Some("ept-data/0-0-0-0.laz")),
        ("panics-json", Some("ept.json")),
        ("sound", None),
    ];
    for (directory, named) in datasets {
        let local = scratch.join(directory);
        for name in names {
            let bytes = std::fs::read(from.join(name)).unwrap();
            let to = local.join(name);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, &bytes).unwrap();
            rig.server.put(&format!("/{directory}/{name}"), bytes);
        }
        let url = rig.server.url(&format!("/{directory}/ept.json"));
        for location in [
            Location::Local(local.join("ept.json")),
            Location::parse(&url).unwrap(),
        ] {
            for missing in [MissingUnits::Fail, MissingUnits::Skip] {
                let options = CatalogOptions {
                    missing,
                    ..CatalogOptions::default()
                };
                let input = std::slice::from_ref(&location);
                let built = Catalog::build_with(input, &sources, options);
                // Going on past it, the dataset is the source that is named.
                let past = Catalog::build_readable(input, &sources, options).unwrap();
                assert_eq!(past.catalog.is_some(), built.is_ok());
                let errors = past.unreadable.iter().map(|u| u.error.to_string());
                let error = built.as_ref().err().map(|e| e.to_string());
                assert_eq!(errors.collect::<Vec<_>>(), Vec::from_iter(error));
                assert!(past.unreadable.iter().all(|u| u.location == location));
                match (built, named) {
                    (Ok(_), None) => {}
                    (Err(error @ Error::HeaderPanicked { .. }), Some(name)) => {
                        let expected = location.resolve(name).unwrap().to_string();
                        let expected = format!("{expected} {READER}");
                        assert_eq!(error.to_string(), expected);
                    }
                    (built, _) => panic!("{location}: {built:?}"),
                }
            }
        }
    }
    std::fs::remove_dir_all(&scratch).unwrap();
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
        ["/taken", "/other"]
            .map(|path| BatchRead::whole(case.rig.source(path), ReadKind::Points, MOST)),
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

/// The clock that a test moves, `Listener::tick`, on the thread that moves
/// it.
#[test]
fn when_the_clock_moves() {
    let case = Case::with_reads();
    case.arm(CALLER);
    case.rig.clock.advance(SECOND);
    assert!(case.trap.lock().unwrap().is_none());
    case.assert_ended(MESSAGE);
}

/// A panic after requests were started and before a worker took them, here
/// on the thread that hands them over: they are given back, and nothing
/// stays in flight or reserved.
#[test]
fn requests_that_no_worker_took_are_given_back() {
    let mut case = Case::new();
    let scheduler = Arc::clone(&case.rig.scheduler);
    case.arm(Trap {
        call: "has_waited",
        ..CALLER
    });
    let source = case.rig.source("/started");
    let batch = Batch::new([BatchRead::range(source, 0..100, ReadKind::Points)]);
    assert!(case.trap.lock().unwrap().is_none());
    case.waiting
        .push(background(move || batch.map(|(_, read)| read).collect()));
    {
        let state = scheduler.shared.lock();
        assert_eq!(state.core.in_flight(), 0);
        assert!(state.handoff.is_empty());
        assert_eq!(state.reserved, 0);
    }
    case.assert_ended(MESSAGE);
}

/// One batch read through two schedulers, of which either panics: every
/// read not given ends with the panic's error.
#[test]
fn in_one_of_two_schedulers_of_a_batch() {
    for panicking in [0, 1] {
        let cases = [Case::with_reads(), Case::with_reads()];
        let batch = Batch::new(cases.iter().map(|case| {
            case.rig.server.faults("/shared", [Fault::Stall]);
            BatchRead::whole(case.rig.source("/shared"), ReadKind::Points, MOST)
        }));
        let shared = &cases[panicking].rig.scheduler.shared;
        assert_eq!(shared.locked(|_| -> u8 { panic!("{MESSAGE}") }), None);
        let reads = within(&background(move || batch.collect::<Vec<_>>()));
        assert_eq!(reads.len(), 2);
        for (_, read) in reads {
            assert_internal(&read.unwrap_err(), MESSAGE);
        }
    }
}

/// A panic of the client as it is shut down, the last step of a cancel and
/// of the guard: it goes no further, also in a reader that unwinds, and the
/// workers that sleep are woken all the same.
#[test]
fn when_the_client_is_shut_down() {
    for guard in [false, true] {
        let case = Case::new();
        case.rig.server.put("/read", pattern(100, 0));
        let read = within(&case.read("/read", ReadKind::Points));
        assert!(read.iter().all(Result::is_ok));
        case.asleep(0, 1);
        let shared = Arc::clone(&case.rig.scheduler.shared);
        assert_eq!(shared.lock().workers, 1);
        shared.shutdown_panics.store(true, Ordering::Relaxed);
        if guard {
            let scheduler = Arc::clone(&case.rig.scheduler);
            case.arm(CALLER);
            let reader = thread::spawn(move || {
                /// Drops reads, as `Pending` does.
                struct Reads(Arc<Scheduler>);
                impl Drop for Reads {
                    fn drop(&mut self) {
                        self.0.abandon(&BatchState::default(), true);
                    }
                }
                let _reads = Reads(scheduler);
                panic!("a panic of the reader");
            });
            let payload = reader.join().unwrap_err();
            assert_eq!(panic_message(payload.as_ref()), "a panic of the reader");
            assert!(case.trap.lock().unwrap().is_none());
        } else {
            case.rig.scheduler.cancel();
        }
        wait_for("the workers to end", || shared.lock().workers == 0);
    }
}

/// A long message is cut, between characters: each read that waits gets a
/// copy.
#[test]
fn a_long_message_is_cut() {
    let case = Case::with_reads();
    let long = "é".repeat(5000);
    let shared = &case.rig.scheduler.shared;
    assert_eq!(shared.locked(|_| -> u8 { panic!("{long}") }), None);
    let error = within(&case.waiting[0]).remove(0).unwrap_err();
    let cut = format!("{}…", "é".repeat(300));
    assert!(error.to_string().ends_with(&format!(": {cut}")));
    // One of just that length is not.
    assert_eq!(panic_message(&"é".repeat(300)), "é".repeat(300));
    assert_eq!(panic_message(&1), "no message");
}

/// What every change of the state goes through (`guard`). The panic that is
/// reported is the first, and one after a cancel changes nothing.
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
