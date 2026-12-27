//! The I/O scheduler (section 5.2): one per run, it sends every remote
//! request of the run through one HTTP client, on threads of its own, so
//! that no thread of the computation pool waits for the network (EN-19).
//!
//! It implements IO-6 (the limit of requests in flight, global and adaptive,
//! `limit`), IO-9 (retries with back-off and jitter, `retry`), IO-10
//! (ranges of one object merged, `merge`), IO-11 (metadata kept for the
//! run), IO-13 (the counters, but the connections opened, which the client
//! counts) and what IO-17 needs of it: each read gets its own bytes or its
//! own error, after the retries, and the reads of a batch go on when one of
//! them fails, so that the caller decides whether a missing unit fails the
//! run or is skipped. The rules are those of `core`, a state that is given
//! the time of each event; this module runs them on threads, with the clock
//! and the jitter it is given.
//!
//! Requests. A batch hands over its reads at once ([`Pending`]): the reads
//! of point data of one object are merged into requests, those of metadata
//! are served from the cache, or join a request on its way for the same
//! bytes, or become requests that fill the cache (`cache`), which keeps
//! 256 MiB (D135). An object is what one
//! open of a location made ([`ScheduledObject`]): two opens of one URL are
//! two objects, whose ranges are never merged with each other and whose
//! lengths are learned apart; the cache of metadata is shared by URL. Each
//! request is a job of `core`, queued in the order of need (`queue`): the
//! place that its reader gives it, the chunk it is for, and then the order of
//! submission. The units that several chunks need (IO-12) are kept by
//! [`Units`](crate::Units), which hands its reads over here.
//!
//! Bytes held (IO-14, `arrivals`). The point data received is held until it is
//! decoded: until its reader drops it, or takes it as a plain `Vec`, which
//! nobody can follow. While what is held, with what the requests in flight
//! reserve ([`Sizes`]) and receive beyond it, would pass `max_held_bytes`, no
//! request of point data starts, but one: when a reader blocks, the first
//! request that it waits for is started whatever is held
//! ([`Scheduler::hurry`]), so that a reader always goes on, also when others
//! hold the bytes. The workers, which hold connections, are never blocked by
//! what is held, and a reader that is done with its bytes lets requests start
//! again. What arrives beyond the reservations is bounded too: requests are
//! stopped and queued again. Metadata is never held back.
//!
//! Threads. Whenever something changes (a submission, the end of an
//! attempt, the end of an interval, the end of a back-off), every job that
//! the limit lets start is started at once, in the order of need, and
//! handed to the worker threads: what is in flight depends on the events
//! and their times, not on how fast the threads are. A worker makes one
//! attempt with the client, blocking, and hands its outcome to `core`,
//! which retries it later or ends it. Workers are started as jobs are
//! handed out, up to the ceiling of IO-6 and one more, and wait on a
//! condition variable for a job. One of those that wait, no more, watches
//! the clock: it wakes at the end of the next back-off or interval. An
//! event wakes as many workers as it hands out jobs, and one more when the
//! watch must be taken or its time brought forward; a worker that finds
//! nothing to do wakes no other. The caller of a batch waits on a channel
//! for its results.
//!
//! What IO-6 looks at is each attempt in flight: when it started, when the
//! headers of its object came, and the bytes of the body so far, which the
//! client tells as the call runs ([`Observer`]). They are kept without the
//! lock of the state, on atomics ([`core::Flight`]), and read at each
//! event; the end of an interval is an event of its own, at which a worker
//! wakes when requests waited in it for a place under the limit. Bytes that
//! arrive after the end of an interval and before that worker reads them
//! count in the interval that ends: the latency of a wake-up.
//!
//! Reads that nobody waits for (IO-11). A batch dropped with reads that it has
//! not given, or given up by another thread ([`Cutoff`]), leaves the requests
//! that serve it. A request of metadata that has no read left is withdrawn at
//! once, in the change that took the last one ([`Shared::leave`]), when it is
//! queued, waits for a retry or was not yet taken by a worker; one that a
//! worker makes ends by itself, is not retried, and what it brings goes to
//! nobody and is not kept: a read that comes meanwhile does not join it, but has
//! a request of its own ([`Job::left`]). One of point data belongs to one
//! reader, and is withdrawn in the same way by its [`Ticket`]. The rule of the limit is told of the attempts that ended, and
//! of nothing else.
//!
//! Cancelling (EN-43, EN-45). No job starts or is retried any more; every
//! batch that waits is told at once, and gives [`Error::Cancelled`] for each
//! read it has not given; the client is shut down, which ends at once every
//! request blocked on its connection, but on Windows one that waits for bytes
//! ends when the server closes or at its read timeout (D177), and leaves those
//! that resolve a name or open a TCP connection to their timeouts (IO-8),
//! their results dropped.
//!
//! Panics (EN-43, D130). One in an attempt ends its request
//! ([`Shared::attempt_caught`]). One in what the scheduler does with its
//! state, a defect that leaves the state unfit to go on with, cancels the
//! run with the panic as its cause, on whatever thread it happens: a worker,
//! a reader that submits, takes or drops reads, or the caller that cancels.
//! All of them change the state through [`Shared::guarded`]: the lock lets
//! the state be changed in no other way (`guard`).

mod arrivals;
mod cache;
#[cfg(test)]
mod candidates;
mod clock;
#[cfg(test)]
mod compare;
mod core;
mod guard;
#[cfg(test)]
mod hosts;
mod limit;
mod merge;
mod queue;
mod replaced;
mod retry;
#[cfg(test)]
mod tests;
mod units;

use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, Weak};
use std::time::Instant;

use self::arrivals::{Arrival, Arrivals};
use self::cache::{Cache, CacheKey, CacheName, Waiter};
use self::clock::{Clock, Listener};
use self::core::{Core, Flight, Gate, Job as Queued, Outcome};
use self::guard::{Guarded, Held};
use self::merge::merge;
use self::queue::Ticket;
pub(crate) use self::replaced::Version;
use self::replaced::{Seen, Versions};
use self::retry::Jitter;
pub(crate) use self::units::{OpenChunk, Store};
use crate::batch::{Asked, ReadKind};
use crate::counters::{HostCounts, IoCounts};
use crate::cutoff::Cutoff;
use crate::error::{Error, Failure, literal_message, panic_message};
use crate::http::{Answer, HttpClient, Observer, RequestOptions, Stamp, learn};
use crate::location::{Location, Url};
use crate::s3::S3Object;
use crate::settings::{HttpSettings, SchedulerSettings};
use crate::source::{ByteSource, LastRequest, Reached};
use crate::threads::Threads;
use crate::warning::{Gathered, Warning, WarningKind};

/// A remote object: its URL, the host its requests are counted for, and its
/// length once an answer gave it (IO-1). Shared by the reads of a source.
pub(crate) struct Object {
    url: Url,
    name: CacheName,
    /// What signs its requests, for an object of S3.
    s3: Option<S3Object>,
    /// `host:port`, as the counters name hosts.
    host: Arc<str>,
    length: OnceLock<u64>,
    /// What its answers say of its version (D219).
    versions: Versions,
    redirected: AtomicBool,
    /// What became of the last request, a redirect followed among them.
    last: Mutex<LastRequest>,
    /// Whether the whole of it cannot be 0 bytes: a tile or a hierarchy page
    /// of an EPT dataset. An answer without a byte is then retried (D176).
    never_empty: bool,
}

impl Object {
    fn new(url: Url) -> Self {
        Self {
            host: Arc::from(format!("{}:{}", url.host(), url.port())),
            name: CacheName {
                url: url.clone(),
                of_s3: false,
            },
            url,
            s3: None,
            length: OnceLock::new(),
            versions: Versions::default(),
            redirected: AtomicBool::new(false),
            last: Mutex::new(LastRequest {
                reached: Reached::Nobody,
                led_on: false,
            }),
            never_empty: false,
        }
    }

    /// Its length as another open of it learned it, unless it knows one.
    pub(crate) fn expect_length(&self, length: u64) {
        let _ = self.length.set(length);
    }

    /// Its version once an answer gave its start, and that which another open of
    /// it learned, unless it knows one (D219).
    pub(crate) fn version(&self) -> Option<Version> {
        self.versions.first()
    }

    pub(crate) fn expect_version(&self, version: Version) {
        self.versions.expect(version);
    }

    /// The error of an object that another took the place of (IO-1).
    fn replaced(&self, range: Option<Range<u64>>) -> Error {
        let cause = "the object changed while it was read: its ETag or Last-Modified is not that \
                     which came with its first bytes, and these are others now";
        self.other_version(range, Failure::Final, cause)
    }

    /// The error of an answer of a version of the object whose first bytes did
    /// not come, though they were read again a few times (IO-1). It may pass: the
    /// next answer may be of a version that is known.
    fn mixed(&self, range: Option<Range<u64>>) -> Error {
        let cause = "its servers give different versions of the object, by their ETag or \
                     Last-Modified, and the first bytes of the one that this answer is of did not \
                     come: some of the servers, or a cache, may have an older file";
        self.other_version(range, Failure::Versions, cause)
    }

    fn other_version(&self, range: Option<Range<u64>>, failure: Failure, cause: &str) -> Error {
        Error::Request {
            url: Box::new(self.url.clone()),
            range,
            failure,
            cause: cause.to_owned(),
        }
    }

    fn location(&self) -> Location {
        match &self.s3 {
            Some(s3) => s3.location(),
            None => Location::Http(self.url.clone()),
        }
    }

    /// Whether an answer came after a redirect.
    pub(crate) fn was_redirected(&self) -> bool {
        self.redirected.load(Ordering::Relaxed)
    }

    /// What became of the last request. It means something to a reader that is
    /// alone with the object, once its read failed.
    pub(crate) fn last_request(&self) -> LastRequest {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reached(&self, reached: Reached) {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reached = reached;
    }

    /// A request is about to be sent, to the server that a redirect leads to
    /// when it was `led_on`.
    fn asked(&self, led_on: bool) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = LastRequest {
            reached: Reached::NoAnswer,
            led_on,
        };
    }

    fn of_s3(s3: S3Object) -> Self {
        let mut object = Self::new(s3.url().clone());
        object.name.of_s3 = true;
        object.s3 = Some(s3);
        object
    }

    /// Fails an answer without a byte to a read of the whole of an object that
    /// is never empty, as IO-9 fails one with status 503 (D176). Its length is
    /// not learned: the next answer would contradict it (IO-1).
    fn check_empty(&self, answer: &Answer, asked: &Asked) -> Result<(), Error> {
        let whole = matches!(asked, Asked::Whole { .. });
        if !(self.never_empty && whole && answer.bytes.is_empty()) {
            return Ok(());
        }
        Err(Error::Request {
            url: Box::new(self.url.clone()),
            range: None,
            failure: Failure::Empty,
            cause: "the answer stayed empty, 0 bytes: the server, or a gateway before it, may be \
                    in trouble, or the file is empty there"
                .to_owned(),
        })
    }

    /// Learns what an answer says of the object, which gave `given` bytes of
    /// `range` or of the whole, or fails when the answer contradicts the length
    /// learned before ([`learn`], IO-1). An answer to another source of the
    /// same object, whose request this one joined or whose bytes were kept, is
    /// learned from as its own (IO-11).
    fn learn(&self, told: Told, given: u64, range: Option<Range<u64>>) -> Result<(), Error> {
        learn(&self.url, &self.length, told.length, given, range)?;
        if told.redirected {
            self.redirected.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// What is asked of it, a range clamped to the length, when that is known:
    /// nothing past the end is asked for.
    fn clamp(&self, asked: Asked) -> Asked {
        match (asked, self.length.get()) {
            (Asked::Range(range), Some(&length)) => {
                Asked::Range(range.start.min(length)..range.end.min(length))
            }
            (asked, _) => asked,
        }
    }

    /// The bytes of a read that the metadata kept holds, unless they are a
    /// whole object longer than this read takes.
    fn check_whole(&self, bytes: Vec<u8>, asked: &Asked) -> Result<Vec<u8>, Error> {
        match asked {
            Asked::Whole { most } if bytes.len() as u64 > *most => Err(Error::Request {
                url: Box::new(self.url.clone()),
                range: None,
                failure: Failure::TooLong,
                cause: format!(
                    "the object is {} bytes long, more than the {most} bytes that are read of \
                     it at most",
                    bytes.len()
                ),
            }),
            _ => Ok(bytes),
        }
    }
}

/// What an answer says of its object beside the bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Told {
    length: Option<u64>,
    redirected: bool,
    stamp: Stamp,
}

impl Told {
    fn by(answer: &Answer) -> Self {
        Self {
            length: answer.length,
            redirected: answer.redirected,
            stamp: answer.stamp,
        }
    }
}

/// What a batch is told.
enum Message {
    /// The bytes or the error of its read of this index, and the bytes of
    /// point data held for it until it is taken (IO-14).
    Read(usize, Result<Vec<u8>, Error>, u64),
    /// The run was cancelled, or another thread gave up what the batch has
    /// not given ([`Cutoff`]).
    Cancelled,
}

/// What the scheduler knows of a batch, shared with it: whether it was
/// dropped, whether it is told of a cancel, the bytes of point data that wait in
/// its channel, and its requests of point data. Changed under the lock of the
/// state.
#[derive(Default)]
struct BatchState {
    abandoned: AtomicBool,
    listed: AtomicBool,
    held: AtomicU64,
    tickets: Mutex<Vec<Arc<Ticket>>>,
}

impl BatchState {
    fn tickets(&self) -> std::sync::MutexGuard<'_, Vec<Arc<Ticket>>> {
        self.tickets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The way back to a batch, shared by its reads: its channel and its state.
/// When every read is done with it, the channel closes.
struct Link {
    sender: Sender<Message>,
    batch: Arc<BatchState>,
}

/// Where the bytes of one read go.
struct Delivery {
    index: usize,
    link: Arc<Link>,
}

impl Delivery {
    fn send(&self, result: Result<Vec<u8>, Error>) {
        self.send_held(result, 0);
    }

    /// Sends a result whose `held` bytes are held until the reader takes
    /// it.
    fn send_held(&self, result: Result<Vec<u8>, Error>, held: u64) {
        // A batch that was dropped no longer listens; what it held is
        // released when it is dropped.
        let _ = self
            .link
            .sender
            .send(Message::Read(self.index, result, held));
    }

    fn wanted(&self) -> bool {
        !self.link.batch.abandoned.load(Ordering::Relaxed)
    }
}

/// A request: what is asked of an object, and the reads it serves.
struct Job {
    object: Arc<Object>,
    asked: Asked,
    parts: Vec<Part>,
    /// The bytes of bodies received for its host and kind (IO-13).
    received: Arc<AtomicU64>,
    /// The batch whose point data it fetches; none for metadata, which is
    /// never held back.
    batch: Option<Arc<BatchState>>,
    /// Whether the last read of its metadata has gone ([`Cache::leave`]), for
    /// good: what it brings is no longer expected, and the metadata of the
    /// same key may be that of a later request.
    left: Arc<AtomicBool>,
    /// The bytes reserved for it while it is in flight (IO-14): its size, as
    /// far as it was known when it started ([`Sizes`]).
    reserved: u64,
    /// Whether its attempt was stopped since too much had arrived, and what it
    /// is to reserve when it is made again.
    stopped: AtomicBool,
    expects: AtomicU64,
}

impl Job {
    /// Whether someone still waits for its bytes.
    fn wanted(&self) -> bool {
        self.parts.iter().any(|part| match &part.to {
            To::Read(delivery) => delivery.wanted(),
            To::Cache(_) => !self.is_left(),
        })
    }

    /// Whether it is one of metadata that nobody waits for any more.
    fn is_left(&self) -> bool {
        self.left.load(Ordering::Relaxed)
    }
}

/// What a request of point data reserves of the bytes that may be held
/// (IO-14): the bytes of a range, or the length of a whole object once an
/// answer gave it. Until then a whole object reserves twice the mean length of
/// those received from its host, near what arrives, so that many small
/// objects are still read at once; and nothing before any was received. Never
/// more than the most it may have. What a request receives beyond its
/// reservation counts as it arrives ([`Arrival`]); one stopped for it reserves
/// what it said of its length the next time.
///
/// Before the first object arrives nothing better is known. To reserve a share
/// of what may be held would hold requests back on a slow link, where the
/// limit of requests in flight (IO-6) then sees no demand and does not grow.
#[derive(Default)]
struct Sizes {
    /// Per host, the bytes and the number of the whole objects received.
    received: HashMap<Arc<str>, (u64, u64)>,
}

impl Sizes {
    fn of(&self, job: &Job) -> u64 {
        let most = match &job.asked {
            Asked::Range(range) => return range.end - range.start,
            Asked::Whole { most } => *most,
        };
        let mean = || match self.received.get(&job.object.host) {
            Some((bytes, objects)) => (bytes / objects).saturating_mul(2),
            None => 0,
        };
        job.object
            .length
            .get()
            .copied()
            .unwrap_or_else(mean)
            .max(job.expects.load(Ordering::Relaxed))
            .min(most)
    }

    /// A whole object of this length was received from a host.
    fn learn(&mut self, host: &Arc<str>, length: u64) {
        let (bytes, objects) = self.received.entry(Arc::clone(host)).or_default();
        *bytes = bytes.saturating_add(length);
        *objects += 1;
    }
}

/// One read that a request serves.
struct Part {
    /// What the read asks for: a range inside that of the request, or the
    /// whole object as the request does.
    asked: Asked,
    to: To,
}

enum To {
    /// Point data, to a batch.
    Read(Delivery),
    /// Metadata, to the cache, which hands it to the reads that wait for it.
    Cache(CacheKey),
}

/// The bytes of an answer to `asked` when they are the object's from its first
/// on.
fn from_start<'a>(bytes: &'a [u8], asked: &Asked) -> Option<&'a [u8]> {
    let starts = asked.range().is_none_or(|range| range.start == 0);
    starts.then_some(bytes)
}

/// The bytes asked for in those of an answer that start at `start`, as far
/// as the answer goes.
fn slice(bytes: &[u8], start: u64, asked: &Asked) -> Vec<u8> {
    let Asked::Range(range) = asked else {
        return bytes.to_vec();
    };
    let len = bytes.len() as u64;
    let from = range.start.saturating_sub(start).min(len) as usize;
    let to = range.end.saturating_sub(start).min(len) as usize;
    bytes.get(from..to).map(<[u8]>::to_vec).unwrap_or_default()
}

/// The I/O scheduler of a run.
pub(crate) struct Scheduler {
    shared: Arc<Shared>,
}

/// What the scheduler and its workers share.
struct Shared {
    this: Weak<Shared>,
    client: Arc<HttpClient>,
    clock: Clock,
    settings: SchedulerSettings,
    state: Guarded<State>,
    wake: Condvar,
    /// The workers.
    threads: Threads,
    /// The point data held and in flight (IO-14).
    arrivals: Arrivals,
    /// The bytes of read units kept, of all stores (IO-12).
    kept_units: Arc<AtomicU64>,
    rewritten: Mutex<Rewritten>,
    /// Makes the attempts of a URL whose path ends so panic: a fault for
    /// the tests of what a panic does (EN-43).
    #[cfg(test)]
    panic_on: Mutex<Option<String>>,
    /// Makes an attempt panic once as many bytes of a body arrived; 0 for
    /// never: the same, in the middle of a body.
    #[cfg(test)]
    panic_at: AtomicU64,
    /// How often an idle worker looked at the state, for the test that they
    /// sleep while nothing happens.
    #[cfg(test)]
    looks: AtomicU64,
    /// How often a worker was woken for something to do.
    #[cfg(test)]
    wakes: AtomicU64,
    /// Makes shutting the client down panic: a fault for the tests of what a
    /// panic does (EN-43).
    #[cfg(test)]
    shutdown_panics: AtomicBool,
}

/// The warnings of the objects that may have been written again while they were
/// read (IO-1), one for each, whatever the number of times that it is opened.
#[derive(Default)]
struct Rewritten {
    /// The hashes of the names of those that have one.
    known: HashSet<u64>,
    warnings: Gathered,
}

impl Rewritten {
    fn add(&mut self, object: &Object) {
        let mut hasher = DefaultHasher::new();
        object.name.hash(&mut hasher);
        if self.known.insert(hasher.finish()) {
            self.warnings.push(Warning {
                location: object.location(),
                kind: WarningKind::MayBeRewritten,
            });
        }
    }
}

struct State {
    core: Core<Job>,
    /// Jobs started, in flight for `core`, that no worker has taken yet.
    handoff: VecDeque<Queued<Job>>,
    jitter: Jitter,
    /// Worker threads, and those of them not making a request.
    workers: usize,
    idle: usize,
    /// When the worker that watches the clock wakes; `None` when none does.
    watch: Option<Instant>,
    cache: Cache,
    /// The bytes of bodies received, per host and kind (IO-13), counted by
    /// the observers of the calls without the lock of the state.
    received: HashMap<(Arc<str>, ReadKind), Arc<AtomicU64>>,
    /// What the requests of point data in flight reserve (IO-14).
    reserved: u64,
    sizes: Sizes,
    /// The batches that may wait, told when the run is cancelled.
    links: Vec<Weak<Link>>,
    cancelled: bool,
    /// The panic that cancelled the run, when one did (D130).
    panicked: Option<String>,
    /// The scheduler was dropped: workers stop.
    closing: bool,
}

impl Scheduler {
    /// A scheduler that sends its requests through `client`, on the system's
    /// clock, with random jitter. `settings` are those the client was made
    /// with: the limit of IO-6 looks at the rate under which the client cuts
    /// a body.
    pub(crate) fn new(client: Arc<HttpClient>, settings: &HttpSettings) -> Self {
        Self::with_parts(client, settings, Clock::System, Jitter::random())
    }

    /// A scheduler with the clock and the jitter given.
    fn with_parts(
        client: Arc<HttpClient>,
        settings: &HttpSettings,
        clock: Clock,
        jitter: Jitter,
    ) -> Self {
        let core = Core::new(settings, clock.now());
        Self::with_core(client, &settings.scheduler, clock, jitter, core)
    }

    /// A scheduler whose limit `rule` sets, for the tests that compare
    /// rules (P1-5c).
    #[cfg(test)]
    fn with_rule(
        client: Arc<HttpClient>,
        settings: &SchedulerSettings,
        clock: Clock,
        jitter: Jitter,
        rule: Box<dyn self::limit::Rule>,
    ) -> Self {
        Self::with_core(
            client,
            settings,
            clock,
            jitter,
            Core::with_rule(settings, rule),
        )
    }

    fn with_core(
        client: Arc<HttpClient>,
        settings: &SchedulerSettings,
        clock: Clock,
        jitter: Jitter,
        core: Core<Job>,
    ) -> Self {
        let shared = Arc::new_cyclic(|this| Shared {
            this: this.clone(),
            client,
            clock: clock.clone(),
            settings: settings.clone(),
            state: Guarded::new(State {
                core,
                handoff: VecDeque::new(),
                jitter,
                workers: 0,
                idle: 0,
                watch: None,
                cache: Cache::new(settings.max_metadata_bytes),
                received: HashMap::new(),
                reserved: 0,
                sizes: Sizes::default(),
                links: Vec::new(),
                cancelled: false,
                panicked: None,
                closing: false,
            }),
            wake: Condvar::new(),
            threads: Threads::default(),
            arrivals: Arrivals::new(settings.max_held_bytes),
            kept_units: Arc::default(),
            rewritten: Mutex::default(),
            #[cfg(test)]
            panic_on: Mutex::new(None),
            #[cfg(test)]
            panic_at: AtomicU64::new(0),
            #[cfg(test)]
            looks: AtomicU64::new(0),
            #[cfg(test)]
            wakes: AtomicU64::new(0),
            #[cfg(test)]
            shutdown_panics: AtomicBool::new(false),
        });
        let listener: Weak<dyn Listener> = Arc::downgrade(&shared) as Weak<dyn Listener>;
        clock.listen(listener);
        Self { shared }
    }

    /// Queues `reads`, whose results go to `link`, group by group: each has its
    /// place in the order of need, and its ranges are merged with each other
    /// alone. Gives the request of each read of point data that waits for one.
    fn submit(&self, reads: Vec<Placed>, link: &Arc<Link>) -> Vec<(usize, Arc<Ticket>)> {
        let queued = self.shared.locked(|state| {
            let mut tickets = Vec::new();
            if !self.listen(state, link) {
                return tickets;
            }
            for (place, reads) in reads {
                self.queue(state, place, reads, link, &mut tickets);
            }
            self.shared.dispatch(state);
            tickets
        });
        queued.unwrap_or_default()
    }

    /// Whether reads for `link` are queued: not when it was given up, and told
    /// so, before they were handed over, nor in a run cancelled. The first time,
    /// it is entered among those that are told of a cancel.
    fn listen(&self, state: &mut State, link: &Arc<Link>) -> bool {
        if link.batch.abandoned.load(Ordering::Relaxed) {
            return false;
        }
        if state.cancelled {
            let _ = link.sender.send(Message::Cancelled);
            return false;
        }
        if !link.batch.listed.swap(true, Ordering::Relaxed) {
            state.links.retain(|link| link.strong_count() > 0);
            state.links.push(Arc::downgrade(link));
        }
        true
    }

    /// One group of [`Scheduler::submit`], on the state.
    fn queue(
        &self,
        state: &mut State,
        place: Option<u64>,
        reads: Vec<Read>,
        link: &Arc<Link>,
        tickets: &mut Vec<(usize, Arc<Ticket>)>,
    ) {
        let shared = &self.shared;
        // The parts of each object and kind, in the order given.
        let mut groups: Vec<Group> = Vec::new();
        let mut group_of: HashMap<(*const Object, ReadKind), usize> = HashMap::new();
        for (index, object, asked, kind) in reads {
            let delivery = Delivery {
                index,
                link: Arc::clone(link),
            };
            let asked = object.clamp(asked);
            if matches!(&asked, Asked::Range(range) if range.end <= range.start) {
                delivery.send(Ok(Vec::new()));
                continue;
            }
            let to = match kind {
                ReadKind::Points => To::Read(delivery),
                ReadKind::Metadata => {
                    if let Some(read) = state.cache.get(&object, &asked) {
                        delivery.send(read);
                        continue;
                    }
                    let key = CacheKey {
                        name: object.name.clone(),
                        asked: asked.clone(),
                        known: object.length.get().copied(),
                        version: object.version(),
                    };
                    let waiter = Waiter {
                        delivery,
                        object: Arc::clone(&object),
                    };
                    if state.cache.wait(key.clone(), waiter) {
                        continue;
                    }
                    To::Cache(key)
                }
            };
            let group = *group_of
                .entry((Arc::as_ptr(&object), kind))
                .or_insert_with(|| {
                    groups.push(Group {
                        object: Arc::clone(&object),
                        kind,
                        parts: Vec::new(),
                    });
                    groups.len() - 1
                });
            groups[group].parts.push((index, Part { asked, to }));
        }
        let mut jobs: Vec<(usize, ReadKind, Job)> = Vec::new();
        for group in groups {
            let received = Arc::clone(
                state
                    .received
                    .entry((Arc::clone(&group.object.host), group.kind))
                    .or_default(),
            );
            let batch = (group.kind == ReadKind::Points).then(|| Arc::clone(&link.batch));
            jobs.extend(group.into_jobs(&shared.settings, &received, batch.as_ref()));
        }
        // The order of need: that of the first read each request serves.
        jobs.sort_by_key(|(first, _, _)| *first);
        let now = shared.clock.now();
        for (_, kind, job) in jobs {
            for part in &job.parts {
                if let To::Cache(key) = &part.to
                    && let Some(expected) = state.cache.pending.get_mut(key)
                {
                    expected.left = Arc::clone(&job.left);
                }
            }
            let host = Arc::clone(&job.object.host);
            let indices: Vec<usize> = (job.parts.iter())
                .filter_map(|part| match &part.to {
                    To::Read(delivery) => Some(delivery.index),
                    To::Cache(_) => None,
                })
                .collect();
            // Metadata tells what to read next: it goes before all chunks.
            let place = place.filter(|_| kind == ReadKind::Points);
            let ticket = state.core.submit(now, host, kind, place, job);
            if !indices.is_empty() {
                link.batch.tickets().push(Arc::clone(&ticket));
            }
            tickets.extend(indices.into_iter().map(|i| (i, Arc::clone(&ticket))));
        }
    }

    /// Stops the remote I/O of the run, for good (EN-43, EN-45).
    pub(crate) fn cancel(&self) {
        if self.shared.locked(|state| self.shared.stop(state, None)) == Some(true) {
            self.shared.halt();
        }
    }

    /// Waits until the workers are gone, up to `until`. To be called once it was
    /// cancelled.
    pub(crate) fn join(&self, until: Instant) {
        self.shared.threads.join(until);
    }

    /// The warnings of the objects read so far that may have been written again
    /// meanwhile (IO-1): the first few, then a count of the others.
    pub(crate) fn warnings(&self) -> Vec<Warning> {
        let rewritten = (self.shared.rewritten.lock()).unwrap_or_else(PoisonError::into_inner);
        let warnings = &rewritten.warnings;
        (warnings.kept().iter().cloned())
            .chain(warnings.omitted())
            .collect()
    }

    /// The counters of IO-13, with the connections the client opened.
    pub(crate) fn counts(&self) -> IoCounts {
        let (hosts, received) = {
            let state = self.shared.lock();
            let now = self.shared.clock.now();
            let received: Vec<_> = state
                .received
                .iter()
                .map(|((host, kind), bytes)| {
                    // Pairs with the addition in `Observing::received`: who
                    // sees the bytes here sees them in the attempt too.
                    (host.to_string(), *kind, bytes.load(Ordering::Acquire))
                })
                .collect();
            (state.core.hosts_at(now), received)
        };
        let mut counts = IoCounts::default();
        for (host, kinds) in hosts {
            let entry = counts.hosts.entry(host.to_string()).or_default();
            entry.metadata = kinds.metadata;
            entry.points = kinds.points;
        }
        for (host, kind, bytes) in received {
            let entry = counts.hosts.entry(host).or_default();
            match kind {
                ReadKind::Metadata => entry.metadata.bytes = bytes,
                ReadKind::Points => entry.points.bytes = bytes,
            }
        }
        for (host, opened) in self.shared.client.connections_opened() {
            counts.hosts.entry(host).or_default().connections = opened;
        }
        let mut total = HostCounts::default();
        for host in counts.hosts.values() {
            total.metadata.add(&host.metadata);
            total.points.add(&host.points);
            total.connections += host.connections;
        }
        counts.total = total;
        counts
    }
}

impl Scheduler {
    /// Counts a read unit of `object` fetched again (IO-13): the cache of
    /// read units, which alone knows that it dropped one, says so.
    pub(crate) fn refetched(&self, object: &Object) {
        self.shared
            .locked(|state| state.core.refetched(&object.host, ReadKind::Points));
    }

    /// Drops the metadata received of `object`, by its name (IO-11), all of it
    /// or that within `range`. What is on its way still reaches the reads that
    /// wait for it.
    pub(crate) fn forget(&self, object: &Object, range: Option<&Range<u64>>) {
        self.shared
            .locked(|state| state.cache.forget(&object.name, range));
    }

    /// The bound of a unit asked for whole on the word of a table (EN-42).
    pub(crate) fn max_unit_bytes(&self) -> u64 {
        self.shared.settings.max_unit_bytes
    }

    /// The bytes of read units that are kept for other chunks (IO-12).
    pub(crate) fn max_shared_bytes(&self) -> u64 {
        self.shared.settings.max_shared_bytes
    }

    /// How many are kept now, by all that keep some.
    pub(crate) fn kept_units(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.shared.kept_units)
    }

    /// A reader blocks, and `ticket` is that of the first read it waits for:
    /// its request starts, whatever is held, and is not stopped (IO-14).
    fn hurry(&self, ticket: &Ticket) {
        if ticket.is_urgent() {
            return;
        }
        self.shared.locked(|state| {
            // One that waits for nothing but its place under the limit starts
            // when it has one, as it would have.
            if state.core.urge(ticket).is_some() {
                self.shared.dispatch(state);
            }
        });
    }

    /// A reader took `held` bytes of point data from the channel of `batch`:
    /// they are held by what this returns.
    fn taken(self: &Arc<Self>, batch: &BatchState, held: u64) -> Option<HeldBytes> {
        if held == 0 {
            return None;
        }
        // Under the lock, as what gives and drops them: a batch that another
        // thread gave up has let go of them already.
        let taken = self.shared.locked(|_| {
            let taken = held.min(batch.held.load(Ordering::Relaxed));
            batch.held.fetch_sub(taken, Ordering::Relaxed);
            taken
        });
        Some(HeldBytes {
            scheduler: Arc::clone(self),
            bytes: taken?,
        })
    }

    /// `bytes` of point data are decoded, or dropped: they are no longer held,
    /// and requests held back may start.
    fn let_go(&self, bytes: u64) {
        self.shared.locked(|state| {
            self.shared.arrivals.let_go(bytes);
            self.shared.dispatch(state);
        });
    }

    /// A batch was dropped, `left` when reads of it had not been given: what
    /// waited in its channel is no longer held, and its requests that nobody
    /// else waits for are withdrawn.
    fn abandon(&self, batch: &BatchState, left: bool) {
        self.shared.locked(|state| {
            batch.abandoned.store(true, Ordering::Relaxed);
            let held = batch.held.swap(0, Ordering::Relaxed);
            self.shared.arrivals.let_go(held);
            if left {
                let tickets = std::mem::take(&mut *batch.tickets());
                self.shared.leave(state, &tickets);
            }
            self.shared.dispatch(state);
        });
    }

    /// Withdraws the requests of `tickets`, for which their batch no longer
    /// waits, while it waits for others.
    pub(crate) fn withdraw(&self, tickets: &[Arc<Ticket>]) {
        self.shared.locked(|state| {
            self.shared.leave(state, tickets);
            self.shared.dispatch(state);
        });
    }

    /// Another thread than the one that waits gives reads up: each batch is
    /// told, and gives [`Error::Cancelled`] for what it has not given; the
    /// rest is as when it is dropped. All in one change, so that none of them
    /// starts in the place of another.
    fn give_up(&self, links: &[Arc<Link>]) {
        self.shared.locked(|state| {
            let mut tickets = Vec::new();
            for link in links {
                link.batch.abandoned.store(true, Ordering::Relaxed);
                tickets.append(&mut link.batch.tickets());
                let _ = link.sender.send(Message::Cancelled);
            }
            self.shared.leave(state, &tickets);
            self.shared.dispatch(state);
        });
    }

    /// The panic that cancelled the run, when one did (D130).
    fn panicked(&self) -> Option<String> {
        self.shared.lock().panicked.clone()
    }
}

/// What the tests of the scheduler look at.
#[cfg(test)]
impl Scheduler {
    fn limit(&self) -> usize {
        self.shared.lock().core.limit()
    }

    fn in_flight(&self) -> usize {
        self.shared.lock().core.in_flight()
    }

    /// Requests started that no worker has taken, or that could start now,
    /// the clock as it is.
    fn startable(&self) -> usize {
        let now = self.shared.clock.now();
        let startable = self.shared.locked(|state| {
            state.core.tick(now);
            state.handoff.len() + state.core.startable()
        });
        startable.expect("the scheduler panicked")
    }

    /// Requests that wait: queued, or for a retry.
    fn waiting(&self) -> usize {
        self.shared.lock().core.waiting()
    }

    /// The ends of the waits of the retries, in order.
    fn deadlines(&self) -> Vec<Instant> {
        self.shared.lock().core.deadlines()
    }

    /// Point data received and not yet decoded.
    pub(crate) fn held(&self) -> u64 {
        self.shared.arrivals.held()
    }

    /// Reads of metadata that wait for a request on its way.
    fn metadata_waiting(&self) -> usize {
        self.shared
            .lock()
            .cache
            .pending
            .values()
            .map(|expected| expected.reads.len())
            .sum()
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.shared.locked(|state| {
            state.closing = true;
            state.cache = Cache::default();
            let now = self.shared.clock.now();
            drop(state.core.cancel(now));
            state.release_handoff();
        });
        self.shared.wake.notify_all();
    }
}

impl fmt::Debug for Scheduler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("Scheduler");
        debug.field("settings", &self.shared.settings);
        // Never waits for the lock: what prints it may hold it. A lock
        // that a panic poisoned is free.
        if let Some(state) = self.shared.state.try_lock() {
            debug
                .field("limit", &state.core.limit())
                .field("in_flight", &state.core.in_flight())
                .field("waiting", &state.core.waiting())
                .field("started_not_taken", &state.handoff.len())
                .field("workers", &state.workers)
                .field("idle_workers", &state.idle)
                .field("held", &self.shared.arrivals.held())
                .field("reserved", &state.reserved)
                .field("cancelled", &state.cancelled)
                .field("panicked", &state.panicked);
        } else {
            debug.field("state", &"locked");
        }
        debug.finish_non_exhaustive()
    }
}

/// The reads of one object and one kind in a submission.
struct Group {
    object: Arc<Object>,
    kind: ReadKind,
    parts: Vec<(usize, Part)>,
}

impl Group {
    /// The requests that serve these reads, each with the index of the
    /// first read it serves: the reads of the whole object in one, and the
    /// ranges merged (IO-10).
    fn into_jobs(
        self,
        settings: &SchedulerSettings,
        received: &Arc<AtomicU64>,
        batch: Option<&Arc<BatchState>>,
    ) -> Vec<(usize, ReadKind, Job)> {
        // One request for the reads of the whole object that take as many
        // bytes at most.
        let mut wholes: BTreeMap<u64, Vec<(usize, Part)>> = BTreeMap::new();
        let mut ranged = Vec::new();
        let mut ranges = Vec::new();
        for (index, part) in self.parts {
            match &part.asked {
                Asked::Whole { most } => wholes.entry(*most).or_default().push((index, part)),
                Asked::Range(range) => {
                    ranges.push(range.clone());
                    ranged.push((index, part));
                }
            }
        }
        let mut jobs = Vec::new();
        for (most, whole) in wholes {
            let first = whole.iter().map(|(index, _)| *index).min().unwrap_or(0);
            jobs.push((
                first,
                self.kind,
                Job {
                    object: Arc::clone(&self.object),
                    asked: Asked::Whole { most },
                    parts: whole.into_iter().map(|(_, part)| part).collect(),
                    received: Arc::clone(received),
                    batch: batch.cloned(),
                    left: Arc::default(),
                    reserved: 0,
                    stopped: AtomicBool::new(false),
                    expects: AtomicU64::new(0),
                },
            ));
        }
        let mut ranged: Vec<Option<(usize, Part)>> = ranged.into_iter().map(Some).collect();
        for merged in merge(&ranges, settings.merge_gap, settings.merge_max) {
            let parts: Vec<(usize, Part)> = merged
                .parts
                .iter()
                .filter_map(|&i| ranged[i].take())
                .collect();
            let first = parts.iter().map(|(index, _)| *index).min().unwrap_or(0);
            jobs.push((
                first,
                self.kind,
                Job {
                    object: Arc::clone(&self.object),
                    asked: Asked::Range(merged.range),
                    parts: parts.into_iter().map(|(_, part)| part).collect(),
                    received: Arc::clone(received),
                    batch: batch.cloned(),
                    left: Arc::default(),
                    reserved: 0,
                    stopped: AtomicBool::new(false),
                    expects: AtomicU64::new(0),
                },
            ));
        }
        jobs
    }
}

impl State {
    /// Gives back to `core` the jobs started that no worker took.
    fn release_handoff(&mut self) {
        for job in std::mem::take(&mut self.handoff) {
            self.ended(&job);
            drop(self.core.release(job));
        }
    }

    /// A job of point data starts: its size is reserved, as far as it is known.
    fn started(&mut self, job: &mut Queued<Job>) {
        let size = self.sizes.of(&job.data);
        if job.data.batch.is_some() {
            self.reserved = self.reserved.saturating_add(size);
            // What is given back is what was taken, also when the attempt
            // learns the length of the object.
            job.data.reserved = size;
        }
    }

    /// The time that a worker must watch for: the next event of `core`,
    /// when no worker wakes by then.
    fn unwatched(&self) -> Option<Instant> {
        let next = self.core.next_wake()?;
        self.watch.is_none_or(|watch| next < watch).then_some(next)
    }

    /// A job is no longer in flight.
    fn ended(&mut self, job: &Queued<Job>) {
        if job.data.batch.is_some() {
            self.reserved = self.reserved.saturating_sub(job.data.reserved);
        }
    }
}

impl Shared {
    /// The lock of the state, to read it; [`Shared::guarded`] changes it.
    fn lock(&self) -> Held<'_, State> {
        self.state.lock()
    }

    /// Runs `change` on the state, whose lock the caller holds. A panic in
    /// it, a defect of lasrust, may leave the state half changed: it cancels
    /// the run and becomes the error of every read that waits or comes later
    /// (D130). It goes no further, so that the lock is not poisoned, a worker
    /// ends as after any cancel, and a reader that drops its reads while it
    /// unwinds does not abort the process. Returns the lock, which a panic
    /// makes it let go for a moment, and what `change` returned, `None` after
    /// a panic.
    fn guarded<'a, T>(
        &'a self,
        mut state: Held<'a, State>,
        change: impl FnOnce(&mut State) -> T,
    ) -> (Held<'a, State>, Option<T>) {
        match state.change(change) {
            Ok(value) => (state, Some(value)),
            Err(payload) => {
                let message = panic_message(payload.as_ref());
                // What waits is told first; a second panic, in the state left
                // half changed, only costs counts.
                let _ = state.change(|state| self.stop(state, Some(message)));
                drop(state);
                self.halt();
                (self.lock(), None)
            }
        }
    }

    /// [`Shared::guarded`] for a thread that does not hold the lock.
    fn locked<T>(&self, change: impl FnOnce(&mut State) -> T) -> Option<T> {
        self.guarded(self.lock(), change).1
    }

    /// Cancels the run, `panicked` being the panic that made it, if one did:
    /// every batch that waits is told, and nothing starts any more. The
    /// caller then calls [`Shared::halt`], without the lock. Returns whether
    /// the run was not cancelled before.
    fn stop(&self, state: &mut State, panicked: Option<String>) -> bool {
        if state.cancelled {
            return false;
        }
        state.cancelled = true;
        state.panicked = panicked;
        // Told first: a link may be held by the reads of metadata alone.
        for link in std::mem::take(&mut state.links) {
            if let Some(link) = link.upgrade() {
                let _ = link.sender.send(Message::Cancelled);
            }
        }
        state.cache.pending.clear();
        let now = self.clock.now();
        drop(state.core.cancel(now));
        state.release_handoff();
        true
    }

    /// Ends the workers and the requests in flight of a run cancelled. The
    /// workers that sleep are woken first, and a panic of the client goes no
    /// further: a reader may be here that unwinds.
    fn halt(&self) {
        self.wake.notify_all();
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            #[cfg(test)]
            assert!(
                !self.shutdown_panics.load(Ordering::Relaxed),
                "a panic of the client"
            );
            self.client.shutdown();
        }));
    }

    /// Reads were dropped or given up, those of point data that the requests of
    /// `tickets` serve among them: the requests of these and of metadata that
    /// nobody waits for any more are withdrawn, those queued, those that wait
    /// for a retry and those started that no worker has taken. One that a worker
    /// makes goes on, and is not retried ([`Shared::finish`]).
    fn leave(&self, state: &mut State, tickets: &[Arc<Ticket>]) {
        let now = self.clock.now();
        if !tickets.is_empty() {
            drop(state.core.withdraw_tickets(now, tickets));
        }
        if state.cache.leave() {
            drop(state.core.withdraw(now, Job::is_left));
        } else if tickets.is_empty() {
            return;
        }
        for job in std::mem::take(&mut state.handoff) {
            if job.data.is_left() || job.ticket().is_given_up() {
                state.ended(&job);
                drop(state.core.release(job));
            } else {
                state.handoff.push_back(job);
            }
        }
    }

    /// Starts every job that the limit lets start now and hands them to the
    /// workers: one per job, up to the ceiling, and one more that watches
    /// the clock when something is due later, also when every other makes a
    /// request.
    ///
    /// This is for the threads that wait for nothing here: it wakes as many
    /// workers as were given something to do, the watch of the clock
    /// included. A worker calls [`Shared::dispatch_own`].
    fn dispatch(&self, state: &mut State) {
        self.dispatch_own(state);
        if !state.cancelled && !state.closing && state.unwatched().is_some() {
            self.wake_one();
        }
    }

    /// [`Shared::dispatch`] for a worker that goes on to look for a job
    /// itself: it wakes no other for the watch, which it takes before it
    /// sleeps, or hands over when it takes a job. Were it to wake another,
    /// two workers that both once watched for one time could give up each
    /// other's watch and wake each other until that time.
    fn dispatch_own(&self, state: &mut State) {
        if state.cancelled || state.closing {
            return;
        }
        let now = self.clock.now();
        while let Some(mut job) = {
            let State {
                core,
                sizes,
                reserved,
                ..
            } = &mut *state;
            // Metadata starts: it left the queue if nobody waits for it any
            // more ([`Shared::leave`]). Point data starts when what it reserves
            // fits (IO-14).
            core.start(now, |job| match &job.batch {
                Some(batch) if batch.abandoned.load(Ordering::Relaxed) => Gate::Drop,
                Some(_) if !self.arrivals.fits(*reserved, sizes.of(job)) => Gate::Hold,
                _ => Gate::Start,
            })
        } {
            state.started(&mut job);
            state.handoff.push_back(job);
        }
        // One worker per job handed out, and one more that waits for the
        // clock when something is due later: the end of a back-off, or the
        // end of the interval while requests wait for a place.
        let needed = state.handoff.len() + usize::from(state.core.next_wake().is_some());
        if needed == 0 {
            return;
        }
        while state.idle < needed && state.workers <= self.settings.ceiling() {
            let Some(shared) = self.this.upgrade() else {
                break;
            };
            let spawned = self.threads.spawn("lasrust-io", move || work(&shared));
            match spawned {
                Ok(()) => {
                    state.workers += 1;
                    state.idle += 1;
                }
                Err(error) => {
                    if state.workers == 0 {
                        self.no_worker(state, &error);
                    }
                    break;
                }
            }
        }
        // As many as have something to do: workers that woke each other for
        // nothing would keep the lock from those that end a request.
        for _ in 0..state.handoff.len() {
            self.wake_one();
        }
    }

    /// Wakes one worker that sleeps, if one does.
    fn wake_one(&self) {
        #[cfg(test)]
        self.wakes.fetch_add(1, Ordering::Relaxed);
        self.wake.notify_one();
    }

    /// What a worker does next: a job, handed out before or by its own look
    /// at the clock, or to wait, until the next event of `core` when no
    /// other worker watches for it.
    fn next(&self, state: &mut State) -> Next {
        if let Some(job) = self.take(state) {
            return Next::Attempt(job);
        }
        #[cfg(test)]
        self.looks.fetch_add(1, Ordering::Relaxed);
        self.dispatch_own(state);
        if let Some(job) = self.take(state) {
            return Next::Attempt(job);
        }
        let watched = state.unwatched();
        if watched.is_some() {
            state.watch = watched;
        }
        Next::Wait(watched)
    }

    /// A worker takes a job handed out, if there is one. The job leaves the
    /// queue last, so that a panic does not lose it.
    fn take(&self, state: &mut State) -> Option<Queued<Job>> {
        if state.handoff.is_empty() {
            return None;
        }
        // This worker may have been the one that watches the clock.
        if state.unwatched().is_some() {
            self.wake_one();
        }
        state.idle -= 1;
        state.handoff.pop_front()
    }

    /// No worker could be started and none runs: the reads that wait fail.
    fn no_worker(&self, state: &mut State, error: &std::io::Error) {
        let cause = format!("no thread could be started for remote reads: {error}");
        let mut jobs = Vec::new();
        for job in std::mem::take(&mut state.handoff) {
            state.ended(&job);
            jobs.push(state.core.release(job));
        }
        let now = self.clock.now();
        jobs.extend(state.core.take_waiting(now));
        for job in jobs {
            self.fail(state, job, Failure::Final, &cause);
        }
    }

    /// One attempt of `job`, on this thread. A panic in it, a defect of
    /// lasrust, ends the request with a final error that says so (EN-43):
    /// the thread goes on, the place under the limit is given back, and
    /// every read waiting for the request, metadata included, gets the
    /// error. The place of the panic is what the panic hook prints; its message
    /// is given when it can hold nothing of the URL ([`literal_message`]).
    fn attempt_caught(&self, job: &Queued<Job>) -> Result<Answer, Error> {
        panic::catch_unwind(AssertUnwindSafe(|| self.attempt(job))).unwrap_or_else(|payload| {
            let message = literal_message(payload.as_ref());
            // It says nothing of the server.
            job.data.object.reached(Reached::Nobody);
            Err(Error::Request {
                url: Box::new(job.data.object.url.clone()),
                range: job.data.asked.range(),
                failure: Failure::Final,
                cause: format!("internal error: the request panicked: {message}"),
            })
        })
    }

    /// One attempt of `job`, on this thread.
    fn attempt(&self, job: &Queued<Job>) -> Result<Answer, Error> {
        let data = &job.data;
        data.object.asked(false);
        #[cfg(test)]
        if let Some(path) = self
            .panic_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            && job.data.object.url.to_string().ends_with(path)
        {
            panic!("a panic injected for {path}");
        }
        let observer = Observing {
            shared: self,
            host: job.host(),
            kind: job.kind(),
            object: &job.data.object,
            received: &job.data.received,
            arrival: (job.data.batch.as_ref())
                .map(|_| Arrival::start(&self.arrivals, job.ticket(), job.data.reserved)),
            stopped: &job.data.stopped,
            expects: &job.data.expects,
            flight: job.flight(),
        };
        // The client reads the body to its end inside this call, on this
        // thread, and the meter that bounds the call in time (D33) is kept
        // for the thread: a body handed to another thread before it is
        // complete would no longer be bounded.
        let answer = self.send(&data.object, &data.asked, false, &observer)?;
        data.object.check_empty(&answer, &data.asked)?;
        // What comes for nobody teaches nobody: a later read has a request of
        // its own.
        if !data.is_left() {
            let given = answer.bytes.len() as u64;
            data.object
                .learn(Told::by(&answer), given, data.asked.range())?;
            self.check_version(job, &answer)?;
        }
        Ok(answer)
    }

    /// One request of `object` as its location needs it, by the client; one that
    /// is `fresh` is not to be answered with what a cache kept.
    fn send(
        &self,
        object: &Object,
        asked: &Asked,
        fresh: bool,
        observer: &Observing<'_>,
    ) -> Result<Answer, Error> {
        let Some(s3) = &object.s3 else {
            let options = RequestOptions {
                fresh,
                ..RequestOptions::default()
            };
            return (self.client).get_observed(&object.url, asked, &options, observer);
        };
        // Signed here, for each attempt and what the request asks for, a
        // range merged or not. It may wait for a credential endpoint,
        // some seconds at most (IO-19).
        s3.attempt(asked, |request| {
            // A refusal that leads to another host, or to another
            // signature, is no answer to what is asked next.
            object.asked(false);
            let url = request.url().clone();
            let asked = request.asked().clone();
            let options = RequestOptions {
                follow_redirects: false,
                keep_refusals: true,
                fresh,
                headers: request.into_headers(),
                ..RequestOptions::default()
            };
            self.client.request(&url, &asked, &options, observer)
        })
    }

    /// Fails the attempt of `job` when `answer` is of another object than the
    /// one whose start was read (D219). Where its `ETag` or `Last-Modified` is
    /// not known, the start is read again, on this thread and in the place that
    /// the job has under the limit, so that no request waits for one behind it.
    fn check_version(&self, job: &Queued<Job>, answer: &Answer) -> Result<(), Error> {
        let (object, asked) = (&job.data.object, &job.data.asked);
        let seen = (object.versions).look(answer.stamp, from_start(&answer.bytes, asked));
        let seen = match seen {
            Seen::Unknown(_, failures) => {
                let wanted = || job.data.wanted() && !job.ticket().is_given_up();
                let read = |range| self.read_start(job, range);
                (object.versions).check(answer.stamp, failures, wanted, read)?
            }
            seen => seen,
        };
        match seen {
            Seen::Same => {}
            Seen::Other => return Err(object.replaced(asked.range())),
            // Nobody gets the error of an answer that nobody waits for.
            Seen::Mixed | Seen::Unknown(..) => return Err(object.mixed(asked.range())),
        }
        if object.versions.take_rewritten() {
            let mut rewritten = self
                .rewritten
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            rewritten.add(object);
        }
        Ok(())
    }

    /// Reads the start of the object of `job` again, as its server has it now and
    /// not as a cache kept it: a request of metadata (IO-13). One that fails for good fails the job for good, whatever the
    /// status is: the object was there a moment ago, so that no unit is missing
    /// for it (IO-17).
    fn read_start(&self, job: &Queued<Job>, range: Range<u64>) -> Result<(Vec<u8>, Stamp), Error> {
        let object = &job.data.object;
        let received = self.locked(|state| {
            let of = (Arc::clone(&object.host), ReadKind::Metadata);
            Arc::clone(state.received.entry(of).or_default())
        });
        let observer = Observing {
            shared: self,
            host: job.host(),
            kind: ReadKind::Metadata,
            object,
            received: &received.unwrap_or_default(),
            arrival: None,
            stopped: &AtomicBool::new(false),
            expects: &AtomicU64::new(0),
            flight: None,
        };
        let asked = Asked::Range(range);
        let read = self
            .send(object, &asked, true, &observer)
            .and_then(|answer| {
                let given = answer.bytes.len() as u64;
                object.learn(Told::by(&answer), given, asked.range())?;
                Ok((answer.bytes, answer.stamp))
            });
        read.map_err(|error| match error {
            Error::Request {
                url,
                range,
                failure,
                cause,
            } => Error::Request {
                url,
                range,
                failure: match failure {
                    Failure::NotFound | Failure::Refused | Failure::TooLong => Failure::Final,
                    other => other,
                },
                cause: format!(
                    "{cause}, when the start of the object was read again, whose ETag or \
                     Last-Modified had changed"
                ),
            },
            other => other,
        })
    }

    /// The attempt of `job` ended: `core` decides what follows, and the
    /// reads get their bytes or their error when the request is over.
    fn finish(&self, state: &mut State, mut job: Queued<Job>, result: Result<Answer, Error>) {
        state.ended(&job);
        if !job.data.wanted() {
            job.give_up();
        }
        let now = self.clock.now();
        if job.data.stopped.swap(false, Ordering::Relaxed) && result.is_err() {
            if state.cancelled || !job.data.wanted() || job.ticket().is_given_up() {
                drop(state.core.release(job));
            } else {
                state.core.stopped(now, job);
            }
            self.dispatch_own(state);
            return;
        }
        let failure = result
            .as_ref()
            .err()
            .map(|error| error.failure().unwrap_or(Failure::Final));
        let State { core, jitter, .. } = state;
        let outcome = core.finished(now, job, failure.map_or(Ok(()), Err), || jitter.draw());
        if state.cancelled {
            // The batches were told; the reads are dropped.
            return;
        }
        match (outcome, result) {
            (Outcome::Done(job), Ok(answer)) => self.deliver(state, job, answer),
            // What S3 access is set up with is wrong, or a credential endpoint
            // failed, which had its own attempts (IO-19): the error is that of
            // the run, not of the request, and each read gets it as it is.
            (
                Outcome::Failed { data, .. },
                Err(error @ (Error::S3Setup { .. } | Error::S3Unsupported { .. })),
            ) => self.fail_with(state, &data, &|| same_error(&error)),
            (Outcome::Failed { data, attempts }, Err(error)) => {
                let (failure, cause) = failure_and_cause(error);
                let attempts = match attempts {
                    1 => "1 attempt".to_string(),
                    n => format!("{n} attempts"),
                };
                self.fail(state, data, failure, &format!("{cause} ({attempts})"));
            }
            _ => {}
        }
        self.dispatch_own(state);
    }

    /// Gives each read of `job` its bytes, cut from those of the answer.
    /// The point data given to a batch is held until its reader is done with it
    /// (IO-14); that of a batch dropped is not given.
    fn deliver(&self, state: &mut State, job: Job, answer: Answer) {
        let start = job.asked.range().map_or(0, |range| range.start);
        if job.batch.is_some() && job.asked.range().is_none() {
            let length = answer.bytes.len() as u64;
            state.sizes.learn(&job.object.host, length);
        }
        let alone = job.parts.len() == 1;
        let told = Told::by(&answer);
        let mut bytes = Some(answer.bytes);
        for part in job.parts {
            let read = match bytes.take() {
                Some(all) if alone && part.asked == job.asked => all,
                Some(all) => {
                    let read = slice(&all, start, &part.asked);
                    bytes = Some(all);
                    read
                }
                None => Vec::new(),
            };
            match part.to {
                To::Read(delivery) => {
                    if !delivery.wanted() {
                        continue;
                    }
                    let size = read.len() as u64;
                    self.arrivals.hold(size);
                    delivery.link.batch.held.fetch_add(size, Ordering::Relaxed);
                    delivery.send_held(Ok(read), size);
                }
                To::Cache(_) if job.left.load(Ordering::Relaxed) => {}
                To::Cache(key) => state.cache.arrived(key, read, told),
            }
        }
    }

    /// Gives each read of `job` the error of its request: it names the URL,
    /// the range asked of the server and the cause, with the attempts made
    /// (IO-4, IO-9).
    fn fail(&self, state: &mut State, job: Job, failure: Failure, cause: &str) {
        let error = || Error::Request {
            url: Box::new(job.object.url.clone()),
            range: job.asked.range(),
            failure,
            cause: cause.to_string(),
        };
        self.fail_with(state, &job, &error);
    }

    /// Gives each read of `job` an error that `error` makes.
    fn fail_with(&self, state: &mut State, job: &Job, error: &dyn Fn() -> Error) {
        for part in &job.parts {
            match &part.to {
                To::Read(delivery) => delivery.send(Err(error())),
                To::Cache(_) if job.is_left() => {}
                To::Cache(key) => state.cache.fail(key, error),
            }
        }
    }
}

/// The kind of failure of a request that is over, and its cause. An attempt
/// gives no other error than that of a request, but for those of S3 access,
/// which are passed on as they are; any other would say nothing of the object.
fn failure_and_cause(error: Error) -> (Failure, String) {
    match error {
        Error::Request { failure, cause, .. } => (failure, cause),
        other => (Failure::Final, other.to_string()),
    }
}

/// The same error once more, for each read that a request serves and each chunk
/// that needs its unit: one of those that a scheduler gives, which hold text
/// alone.
pub(crate) fn same_error(error: &Error) -> Error {
    match error {
        Error::Request {
            url,
            range,
            failure,
            cause,
        } => Error::Request {
            url: url.clone(),
            range: range.clone(),
            failure: *failure,
            cause: cause.clone(),
        },
        Error::Cancelled { url, range } => Error::Cancelled {
            url: url.clone(),
            range: range.clone(),
        },
        Error::SchedulerPanicked {
            url,
            range,
            message,
        } => Error::SchedulerPanicked {
            url: url.clone(),
            range: range.clone(),
            message: message.clone(),
        },
        Error::S3Setup {
            place,
            reason,
            transient,
        } => Error::S3Setup {
            place: place.clone(),
            reason: reason.clone(),
            transient: *transient,
        },
        Error::S3Unsupported { setup, instead } => Error::S3Unsupported {
            setup: setup.clone(),
            instead,
        },
        other => Error::S3Setup {
            place: "S3".to_string(),
            reason: other.to_string(),
            transient: false,
        },
    }
}

impl Listener for Shared {
    /// The test clock moved: the intervals that ended are closed and the
    /// retries that are due are queued, and what may start starts.
    fn tick(&self) {
        self.locked(|state| self.dispatch(state));
    }
}

/// What a worker does next.
enum Next {
    /// Make an attempt of this job.
    Attempt(Queued<Job>),
    /// Wait to be woken, until this time when it watches the clock.
    Wait(Option<Instant>),
}

/// The loop of a worker thread: take a job handed out, make one attempt,
/// hand over its outcome; else look at the clock for retries that are due,
/// and wait. After a panic the run is cancelled, which ends the loop.
fn work(shared: &Arc<Shared>) {
    let mut state = shared.lock();
    while !state.cancelled && !state.closing {
        let next;
        (state, next) = shared.guarded(state, |state| shared.next(state));
        match next {
            None => {}
            Some(Next::Attempt(job)) => {
                drop(state);
                let result = shared.attempt_caught(&job);
                (state, _) = shared.guarded(shared.lock(), |state| {
                    state.idle += 1;
                    shared.finish(state, job, result);
                });
            }
            Some(Next::Wait(watched)) => {
                state = state.wait(&shared.wake, shared.clock.timeout(watched));
                if watched.is_some() {
                    (state, _) = shared.guarded(state, |state| {
                        // Unless another worker has taken the watch for an
                        // earlier time.
                        if state.watch == watched {
                            state.watch = None;
                        }
                    });
                }
            }
        }
    }
    let _ = shared.guarded(state, |state| {
        state.workers -= 1;
        state.idle -= 1;
    });
}

/// What the client tells of a call: counted for the host and kind of its
/// job, and for its attempt, at which IO-6 looks, without the lock of the
/// state: a body is read some 64 times a MiB over TLS.
struct Observing<'a> {
    shared: &'a Shared,
    host: &'a Arc<str>,
    kind: ReadKind,
    object: &'a Object,
    received: &'a AtomicU64,
    /// For point data, which is held back (IO-14).
    arrival: Option<Arrival<'a>>,
    /// Where it is kept that the attempt was stopped ([`Job::stopped`]).
    stopped: &'a AtomicBool,
    expects: &'a AtomicU64,
    /// The attempt, for the limit of IO-6.
    flight: Option<&'a Arc<Flight>>,
}

impl Observer for Observing<'_> {
    fn sent(&self) {
        self.shared
            .locked(|state| state.core.sent(self.host, self.kind));
    }

    fn replied(&self) {
        self.object.reached(Reached::Answer);
    }

    fn not_sent(&self) {
        self.object.reached(Reached::Nobody);
    }

    fn led_on(&self) {
        self.object.asked(true);
    }

    fn received(&self, bytes: u64) {
        // The attempt first: who sees the bytes in the counter, a test that
        // waits for them, finds that the rule of the limit sees them too.
        if let Some(flight) = self.flight {
            flight.received(bytes);
        }
        self.received.fetch_add(bytes, Ordering::Release);
        if let Some(arrival) = &self.arrival {
            arrival.add(bytes);
            #[cfg(test)]
            {
                let at = self.shared.panic_at.load(Ordering::Relaxed);
                let received = arrival.received();
                assert!(at == 0 || received < at, "a panic injected in a body");
            }
        }
    }

    fn answered(&self, length: Option<u64>) {
        if let Some(flight) = self.flight {
            flight.answered(self.shared.clock.now());
        }
        if let Some(arrival) = &self.arrival {
            arrival.answered(length);
        }
    }

    fn goes_on(&self) -> bool {
        let Some(arrival) = self.arrival.as_ref().filter(|a| a.is_surplus()) else {
            return true;
        };
        self.expects.store(arrival.expected(), Ordering::Relaxed);
        self.stopped.store(true, Ordering::Relaxed);
        false
    }
}

/// A remote source opened by [`ByteSources`](crate::ByteSources): its reads
/// go through the scheduler of the run.
pub(crate) struct ScheduledObject {
    scheduler: Arc<Scheduler>,
    object: Arc<Object>,
    location: Location,
}

impl ScheduledObject {
    /// The object at `url`, read through `scheduler`. Nothing is requested
    /// yet.
    pub(crate) fn new(scheduler: Arc<Scheduler>, url: Url) -> Self {
        Self {
            scheduler,
            location: Location::Http(url.clone()),
            object: Arc::new(Object::new(url)),
        }
    }

    /// An object of S3 at `location`, read through `scheduler` by signed
    /// requests. Nothing is requested yet.
    pub(crate) fn of_s3(scheduler: Arc<Scheduler>, location: Location, s3: S3Object) -> Self {
        Self {
            scheduler,
            location,
            object: Arc::new(Object::of_s3(s3)),
        }
    }

    /// The same object, of which an empty answer to a read of the whole is
    /// retried ([`Object::never_empty`]).
    pub(crate) fn never_empty(mut self) -> Self {
        if let Some(object) = Arc::get_mut(&mut self.object) {
            object.never_empty = true;
        }
        self
    }

    /// One read, waited for.
    fn one(&self, asked: Asked, kind: ReadKind) -> Result<Vec<u8>, Error> {
        let target = (Arc::clone(&self.scheduler), Arc::clone(&self.object));
        read_one(target, asked, kind, None)
    }
}

/// One read of `target`, waited for; one of a [`Cutoff`] ends with
/// [`Error::Cancelled`] once it is given up.
pub(crate) fn read_one(
    target: Target,
    asked: Asked,
    kind: ReadKind,
    turn: Option<(&Cutoff, usize)>,
) -> Result<Vec<u8>, Error> {
    let range = asked.range();
    let url = target.1.url.clone();
    let mut pending = Pending::start_in(vec![(0, target, asked, kind)], None, turn);
    match pending.next() {
        Some((_, result)) => result.map(|(bytes, _)| bytes),
        None => Err(Error::Cancelled {
            url: Box::new(url),
            range,
        }),
    }
}

/// Reads handed over that another thread may give up ([`Cutoff`]).
pub(crate) struct Waiting {
    scheduler: Arc<Scheduler>,
    link: Weak<Link>,
}

impl Waiting {
    /// Whether a read of them may still wait for its request.
    pub(crate) fn is_open(&self) -> bool {
        self.link.strong_count() > 0
    }
}

/// Gives these reads up, those of one scheduler in one change of its state.
pub(crate) fn give_up(mut reads: Vec<Waiting>) {
    while let Some(first) = reads.first() {
        let scheduler = Arc::clone(&first.scheduler);
        let of_it = |read: &mut Waiting| Arc::ptr_eq(&read.scheduler, &scheduler);
        let links: Vec<_> = (reads.extract_if(.., of_it))
            .filter_map(|read| read.link.upgrade())
            .collect();
        scheduler.give_up(&links);
    }
}

impl ByteSource for ScheduledObject {
    fn location(&self) -> &Location {
        &self.location
    }

    fn length(&self) -> Option<u64> {
        self.object.length.get().copied()
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.one(Asked::Range(range), ReadKind::Points)
    }

    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.one(Asked::Whole { most }, ReadKind::Points)
    }

    fn read_metadata(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.one(Asked::Range(range), ReadKind::Metadata)
    }

    fn read_all_metadata(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.one(Asked::Whole { most }, ReadKind::Metadata)
    }

    fn max_unit_bytes(&self) -> u64 {
        self.scheduler.max_unit_bytes()
    }
}

impl fmt::Debug for ScheduledObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScheduledObject")
            .field("url", &self.object.url)
            .field("length", &self.object.length.get())
            .finish()
    }
}

/// A read handed to a scheduler: its index in its batch, its object or its
/// [`Target`], what it asks for, and its kind.
pub(crate) type Handed<T> = (usize, T, Asked, ReadKind);

type Read = Handed<Arc<Object>>;

/// Reads with their place in the order of need: the index of the chunk they
/// are for, or none.
type Placed = (Option<u64>, Vec<Read>);

/// A source that a scheduler serves, as a batch hands its reads over.
pub(crate) type Target = (Arc<Scheduler>, Arc<Object>);

/// The scheduler and the object of `source`, when a scheduler serves it.
pub(crate) fn scheduled(source: &Arc<dyn ByteSource>) -> Option<Target> {
    let any: &dyn Any = source.as_ref();
    any.downcast_ref::<ScheduledObject>()
        .map(|object| (Arc::clone(&object.scheduler), Arc::clone(&object.object)))
}

/// Bytes of point data given to a reader and not yet decoded: they count as
/// held until this is dropped (IO-14).
pub(crate) struct HeldBytes {
    scheduler: Arc<Scheduler>,
    bytes: u64,
}

impl Drop for HeldBytes {
    fn drop(&mut self) {
        self.scheduler.let_go(self.bytes);
    }
}

/// The bytes of a read that arrived, held as long as the second lives, or its
/// error.
pub(crate) type Arrived = Result<(Vec<u8>, Option<HeldBytes>), Error>;

/// A read of a batch that has not been given: what a cancelled one names, and
/// the request that it waits for.
struct Missing {
    url: Url,
    range: Option<Range<u64>>,
    group: usize,
    /// Of point data alone: metadata is never held back.
    ticket: Option<Arc<Ticket>>,
}

/// The remote reads of a batch, as their results arrive.
pub(crate) struct Pending {
    receiver: Receiver<Message>,
    /// Each scheduler the batch uses, with what it knows of the batch.
    groups: Vec<(Arc<Scheduler>, Arc<BatchState>)>,
    /// The reads not given yet, by index.
    waiting: BTreeMap<usize, Missing>,
    cancelled: bool,
}

impl Pending {
    /// Hands `reads` to the schedulers that serve them, at `place` in their
    /// order of need.
    pub(crate) fn start(reads: Vec<Handed<Target>>, place: Option<u64>) -> Self {
        Self::start_in(reads, place, None)
    }

    /// [`Pending::start`], for reads that a [`Cutoff`] may give up, by their
    /// place in its order.
    fn start_in(
        reads: Vec<Handed<Target>>,
        place: Option<u64>,
        turn: Option<(&Cutoff, usize)>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let mut waiting = BTreeMap::new();
        let mut groups: Vec<(Arc<Scheduler>, Arc<BatchState>)> = Vec::new();
        let mut reads_of: Vec<Vec<Read>> = Vec::new();
        for (index, (scheduler, object), asked, kind) in reads {
            let group = match groups.iter().position(|(s, _)| Arc::ptr_eq(s, &scheduler)) {
                Some(group) => group,
                None => {
                    groups.push((scheduler, Arc::new(BatchState::default())));
                    reads_of.push(Vec::new());
                    groups.len() - 1
                }
            };
            let missing = Missing {
                url: object.url.clone(),
                range: asked.range(),
                group,
                ticket: None,
            };
            waiting.insert(index, missing);
            reads_of[group].push((index, object, asked, kind));
        }
        for ((scheduler, batch), reads) in groups.iter().zip(reads_of) {
            let link = Arc::new(Link {
                sender: sender.clone(),
                batch: Arc::clone(batch),
            });
            // Entered first: given up from here on, they are not queued.
            let entered = turn.is_none_or(|(cutoff, place)| {
                let waiting = Waiting {
                    scheduler: Arc::clone(scheduler),
                    link: Arc::downgrade(&link),
                };
                cutoff.enter(place, waiting)
            });
            if entered {
                for (index, ticket) in scheduler.submit(vec![(place, reads)], &link) {
                    if let Some(missing) = waiting.get_mut(&index) {
                        missing.ticket = Some(ticket);
                    }
                }
            } else {
                let _ = link.sender.send(Message::Cancelled);
            }
        }
        Self {
            receiver,
            groups,
            waiting,
            cancelled: false,
        }
    }

    /// A read that has arrived, without waiting.
    pub(crate) fn try_next(&mut self) -> Option<(usize, Arrived)> {
        loop {
            if self.waiting.is_empty() {
                return None;
            }
            if self.cancelled {
                return self.cancelled_read();
            }
            match self.receiver.try_recv() {
                Ok(message) => {
                    if let Some(read) = self.take(message) {
                        return Some(read);
                    }
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => self.cancelled = true,
            }
        }
    }

    /// The next read to arrive, waited for; `None` when every read was
    /// given.
    pub(crate) fn next(&mut self) -> Option<(usize, Arrived)> {
        loop {
            if let Some(read) = self.try_next() {
                return Some(read);
            }
            let (_, first) = self.waiting.first_key_value()?;
            if let Some(ticket) = &first.ticket {
                self.groups[first.group].0.hurry(ticket);
            }
            match self.receiver.recv() {
                Ok(message) => {
                    if let Some(read) = self.take(message) {
                        return Some(read);
                    }
                }
                // Every request that could answer is gone: the scheduler
                // was cancelled.
                Err(_) => self.cancelled = true,
            }
        }
    }

    /// A message taken from the channel: a read is given, and holds its point
    /// data from now on itself (IO-14).
    fn take(&mut self, message: Message) -> Option<(usize, Arrived)> {
        match message {
            Message::Read(index, result, held) => {
                let missing = self.waiting.remove(&index)?;
                let (scheduler, batch) = &self.groups[missing.group];
                let held = scheduler.taken(batch, held);
                Some((index, result.map(|bytes| (bytes, held))))
            }
            Message::Cancelled => {
                self.cancelled = true;
                None
            }
        }
    }

    /// A read not given of a run cancelled.
    fn cancelled_read(&mut self) -> Option<(usize, Arrived)> {
        let (index, missing) = self.waiting.pop_first()?;
        let schedulers = self.groups.iter().map(|(scheduler, _)| scheduler);
        let error = cancelled_error(schedulers, missing.url, missing.range);
        Some((index, Err(error)))
    }
}

/// The error of a read of a run cancelled: it says so, or gives the panic of
/// the scheduler that cancelled the run (D130).
fn cancelled_error<'a>(
    mut schedulers: impl Iterator<Item = &'a Arc<Scheduler>>,
    url: Url,
    range: Option<Range<u64>>,
) -> Error {
    let url = Box::new(url);
    match schedulers.find_map(|scheduler| scheduler.panicked()) {
        Some(message) => Error::SchedulerPanicked {
            url,
            range,
            message,
        },
        None => Error::Cancelled { url, range },
    }
}

/// A batch dropped: its schedulers release what it held, and withdraw its
/// requests that have not started.
impl Drop for Pending {
    fn drop(&mut self) {
        // A run that ended took the reads of the others with it.
        let left = self.cancelled || !self.waiting.is_empty();
        for (scheduler, batch) in &self.groups {
            scheduler.abandon(batch, left);
        }
    }
}
