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
//! bytes, or become requests that fill the cache. An object is what one
//! open of a location made ([`ScheduledObject`]): two opens of one URL are
//! two objects, whose ranges are never merged with each other and whose
//! lengths are learned apart; the cache of metadata is shared by URL. Each
//! request is a job of `core`, queued in the order of need, which is the
//! order of submission; the cache of read units of P2a-4 (IO-12) will order
//! jobs by chunk.
//!
//! Bytes held for readers (IO-14). The point data received that a reader
//! has not taken from its batch is held by the scheduler. While what is
//! held, with what the requests in flight reserve ([`Sizes`]) and receive
//! beyond it ([`Progress`]), would pass `max_held_bytes`, no request of
//! point data starts: the workers, which hold connections, are never
//! blocked, and a reader that takes its results lets requests start
//! again. A batch that holds nothing and has nothing in flight may still
//! start one request, so that a reader that waits on one batch while
//! another holds the bytes always goes on. Metadata is never held back.
//! P2a-4 extends what is held to the bytes taken and not yet decoded.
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
//! The rate of IO-6 is measured on the bytes of bodies as each read of a
//! body returns, which the client tells as the call runs ([`Observer`]).
//! They are counted without the lock of the state, on atomic counters, and
//! moved into the interval open now at each event; the end of an interval
//! is an event of its own, at which a worker wakes when requests waited in
//! it for a place under the limit. Bytes that arrive after the
//! end of an interval and before that worker takes them count in the
//! interval that ends: the latency of a wake-up.
//!
//! Cancelling (EN-43, EN-45). No job starts or is retried any more; every
//! batch that waits is told at once, and gives [`Error::Cancelled`] for each
//! read it has not given; the client is shut down, which ends at once every
//! request blocked on its connection and leaves those that resolve a name
//! or open a TCP connection to their timeouts (IO-8), their results
//! dropped.
//!
//! Panics (EN-43, D130). One in an attempt ends its request
//! ([`Shared::attempt_caught`]). One in what the scheduler does with its
//! state, a defect that leaves the state unfit to go on with, cancels the
//! run with the panic as its cause, on whatever thread it happens: a worker,
//! a reader that submits, takes or drops reads, or the caller that cancels.
//! All of them change the state through [`Shared::guarded`]: the lock lets
//! the state be changed in no other way (`guard`).

#[cfg(test)]
mod candidates;
mod clock;
#[cfg(test)]
mod compare;
mod core;
mod guard;
mod limit;
mod merge;
mod retry;
#[cfg(test)]
mod sim;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, OnceLock, Weak};
#[cfg(test)]
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Instant;

use self::clock::{Clock, Listener};
use self::core::{Core, Gate, Job as Queued, Outcome};
use self::guard::{Guarded, Held};
use self::merge::merge;
use self::retry::Jitter;
use crate::batch::{Asked, ReadKind};
use crate::counters::{HostCounts, IoCounts};
use crate::error::{Error, Failure};
use crate::http::{Answer, HttpClient, Observer, RequestOptions, learn};
use crate::location::{Location, Url};
use crate::s3::S3Object;
use crate::settings::{HttpSettings, SchedulerSettings};
use crate::source::ByteSource;

/// A remote object: its URL, the host its requests are counted for, and its
/// length once an answer gave it (IO-1). Shared by the reads of a source.
pub(crate) struct Object {
    url: Url,
    /// What signs its requests, for an object of S3.
    s3: Option<S3Object>,
    /// `host:port`, as the counters name hosts.
    host: Arc<str>,
    length: OnceLock<u64>,
}

impl Object {
    fn new(url: Url) -> Self {
        Self {
            host: Arc::from(format!("{}:{}", url.host(), url.port())),
            url,
            s3: None,
            length: OnceLock::new(),
        }
    }

    fn of_s3(s3: S3Object) -> Self {
        let url = s3.url().clone();
        Self {
            s3: Some(s3),
            ..Self::new(url)
        }
    }

    /// Learns the length an answer gives, or fails when the answer contradicts
    /// the one learned before ([`learn`], IO-1).
    fn learn(&self, answer: &Answer, range: &Option<Range<u64>>) -> Result<(), Error> {
        learn(&self.url, &self.length, answer, range.clone())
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

/// What a batch is told.
enum Message {
    /// The bytes or the error of its read of this index, and the bytes of
    /// point data held for it until it is taken (IO-14).
    Read(usize, Result<Vec<u8>, Error>, u64),
    /// The run was cancelled.
    Cancelled,
}

/// What the scheduler knows of a batch, shared with it: whether it was
/// dropped, the bytes of point data it holds that its reader has not
/// taken, and its requests in flight.
#[derive(Default)]
struct BatchState {
    abandoned: AtomicBool,
    held: AtomicU64,
    in_flight: AtomicUsize,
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
    /// The bytes reserved for it while it is in flight (IO-14): its size, as
    /// far as it was known when it started ([`Sizes`]).
    reserved: u64,
}

impl Job {
    /// Whether someone still waits for its bytes: metadata is always kept.
    fn wanted(&self) -> bool {
        self.parts.iter().any(|part| match &part.to {
            To::Read(delivery) => delivery.wanted(),
            To::Cache(_) => true,
        })
    }
}

/// What a request of point data reserves of the bytes that may be held
/// (IO-14): the bytes of a range, or the length of a whole object once an
/// answer gave it. Until then a whole object reserves twice the mean length of
/// those received from its host, near what arrives, so that many small
/// objects are still read at once; and nothing before any was received. Never
/// more than the most it may have. What a request receives beyond its
/// reservation counts as it arrives ([`Progress`]).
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
            .min(most)
    }

    /// A whole object of this length was received from a host.
    fn learn(&mut self, host: &Arc<str>, length: u64) {
        let (bytes, objects) = self.received.entry(Arc::clone(host)).or_default();
        *bytes = bytes.saturating_add(length);
        *objects += 1;
    }
}

/// The bytes that a request of point data in flight has received beyond what
/// it reserved, counted as they arrive in those of all requests.
struct Progress {
    received: AtomicU64,
    reserved: u64,
    beyond: Arc<AtomicU64>,
}

impl Progress {
    fn new(reserved: u64, beyond: &Arc<AtomicU64>) -> Self {
        Self {
            received: AtomicU64::new(0),
            reserved,
            beyond: Arc::clone(beyond),
        }
    }

    fn add(&self, bytes: u64) {
        let before = self.received.fetch_add(bytes, Ordering::Relaxed);
        let beyond = |received: u64| received.saturating_sub(self.reserved);
        let more = beyond(before.saturating_add(bytes)) - beyond(before);
        self.beyond.fetch_add(more, Ordering::Relaxed);
    }
}

/// The attempt ended: what it received is held for its readers from now on,
/// or dropped.
impl Drop for Progress {
    fn drop(&mut self) {
        let received = *self.received.get_mut();
        let beyond = received.saturating_sub(self.reserved);
        self.beyond.fetch_sub(beyond, Ordering::Relaxed);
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

/// What metadata is asked for by, while it is on its way. A read of a whole
/// object that takes more bytes than another does not wait for the request of
/// that one, which may be refused what this one takes.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    url: Url,
    asked: Asked,
}

/// Metadata received, kept for the run (IO-11).
struct Cached {
    /// Where its bytes start in the object: 0 for a whole object.
    start: u64,
    whole: bool,
    bytes: Vec<u8>,
}

impl Cached {
    /// Whether it holds every byte asked for: a whole object holds those of
    /// any range, also of one past its end, which has none.
    fn holds(&self, asked: &Asked) -> bool {
        match asked {
            Asked::Whole { .. } => self.whole,
            Asked::Range(range) => {
                self.whole
                    || self.start <= range.start
                        && range.end <= self.start + self.bytes.len() as u64
            }
        }
    }
}

/// The metadata of the run: what was received, and what is on its way with
/// the reads that wait for it.
#[derive(Default)]
struct Cache {
    ready: HashMap<Url, Vec<Cached>>,
    pending: HashMap<CacheKey, Vec<Delivery>>,
}

impl Cache {
    /// The bytes asked for of `url`, when metadata received holds them all.
    fn get(&self, url: &Url, asked: &Asked) -> Option<Vec<u8>> {
        let entries = self.ready.get(url)?;
        let cached = entries.iter().find(|cached| cached.holds(asked))?;
        Some(slice(&cached.bytes, cached.start, asked))
    }

    /// Makes `delivery` wait for the metadata of `key`. Returns whether a
    /// request for it is already on its way; if not, the caller makes one.
    fn wait(&mut self, key: CacheKey, delivery: Delivery) -> bool {
        match self.pending.entry(key) {
            Entry::Occupied(mut waiting) => {
                waiting.get_mut().push(delivery);
                true
            }
            Entry::Vacant(entry) => {
                entry.insert(vec![delivery]);
                false
            }
        }
    }

    /// The metadata of `key` arrived: given to the reads that wait for it, a
    /// copy each, and kept, not copied again. A whole object takes the place
    /// of what was kept of it, and nothing is kept beside one.
    fn resolve(&mut self, key: CacheKey, mut bytes: Vec<u8>) {
        for delivery in self.pending.remove(&key).unwrap_or_default() {
            delivery.send(Ok(bytes.clone()));
        }
        let entries = self.ready.entry(key.url).or_default();
        if entries.iter().any(|cached| cached.whole) {
            return;
        }
        let range = key.asked.range();
        if range.is_none() {
            entries.clear();
        }
        // A body of unknown length leaves room behind it.
        bytes.shrink_to_fit();
        entries.push(Cached {
            start: range.as_ref().map_or(0, |range| range.start),
            whole: range.is_none(),
            bytes,
        });
    }

    /// The metadata of `key` could not be read: each read that waits gets
    /// the error, and nothing is kept, so that it is asked for again.
    fn fail(&mut self, key: &CacheKey, error: &dyn Fn() -> Error) {
        for delivery in self.pending.remove(key).unwrap_or_default() {
            delivery.send(Err(error()));
        }
    }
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
    /// Bytes of bodies received since the last event, for the rate of IO-6;
    /// counted without the lock of the state.
    arrived: AtomicU64,
    /// The bytes that requests of point data in flight have received beyond
    /// what they reserved (IO-14).
    beyond: Arc<AtomicU64>,
    /// Makes the attempts of a URL whose path ends so panic: a fault for
    /// the tests of what a panic does (EN-43).
    #[cfg(test)]
    panic_on: Mutex<Option<String>>,
    /// How often an idle worker looked at the state, for the test that they
    /// sleep while nothing happens.
    #[cfg(test)]
    looks: AtomicU64,
    /// How often a worker was woken for something to do.
    #[cfg(test)]
    wakes: AtomicU64,
    /// The attempts in flight, for the rules that the comparison of P1-5c
    /// runs on this scheduler: kept only when it asks.
    #[cfg(test)]
    tracks: Mutex<Option<Tracks>>,
    /// Makes shutting the client down panic: a fault for the tests of what a
    /// panic does (EN-43).
    #[cfg(test)]
    shutdown_panics: AtomicBool,
}

/// The attempts in flight, and those that ended since the rule was last
/// shown any.
#[cfg(test)]
#[derive(Default)]
struct Tracks {
    in_flight: Vec<Arc<Track>>,
    ended: Vec<Arc<Track>>,
}

/// An attempt in flight, as the comparison of P1-5c follows it.
#[cfg(test)]
struct Track {
    id: u64,
    started: Instant,
    body: OnceLock<Instant>,
    bytes: AtomicU64,
    ok: AtomicBool,
    failed: OnceLock<Failure>,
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
    /// Point data received that readers have not taken, and what the requests
    /// of point data in flight reserve (IO-14).
    held: u64,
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
        let core = Core::new(&settings.scheduler, settings.cut_rate(), clock.now());
        Self::with_core(client, &settings.scheduler, clock, jitter, core)
    }

    /// A scheduler whose limit `rule` sets, for the tests that compare
    /// rules (OQ-37).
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
                cache: Cache::default(),
                received: HashMap::new(),
                held: 0,
                reserved: 0,
                sizes: Sizes::default(),
                links: Vec::new(),
                cancelled: false,
                panicked: None,
                closing: false,
            }),
            wake: Condvar::new(),
            arrived: AtomicU64::new(0),
            beyond: Arc::default(),
            #[cfg(test)]
            panic_on: Mutex::new(None),
            #[cfg(test)]
            looks: AtomicU64::new(0),
            #[cfg(test)]
            wakes: AtomicU64::new(0),
            #[cfg(test)]
            tracks: Mutex::new(None),
            #[cfg(test)]
            shutdown_panics: AtomicBool::new(false),
        });
        let listener: Weak<dyn Listener> = Arc::downgrade(&shared) as Weak<dyn Listener>;
        clock.listen(listener);
        Self { shared }
    }

    /// Queues `reads`, whose results go to `link`.
    fn submit(&self, reads: Vec<Read>, link: &Arc<Link>) {
        self.shared.locked(|state| self.queue(state, reads, link));
    }

    /// [`Scheduler::submit`], on the state.
    fn queue(&self, state: &mut State, reads: Vec<Read>, link: &Arc<Link>) {
        let shared = &self.shared;
        state.links.retain(|link| link.strong_count() > 0);
        state.links.push(Arc::downgrade(link));
        if state.cancelled {
            let _ = link.sender.send(Message::Cancelled);
            return;
        }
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
                    if let Some(bytes) = state.cache.get(&object.url, &asked) {
                        delivery.send(object.check_whole(bytes, &asked));
                        continue;
                    }
                    let key = CacheKey {
                        url: object.url.clone(),
                        asked: asked.clone(),
                    };
                    if state.cache.wait(key.clone(), delivery) {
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
            let host = Arc::clone(&job.object.host);
            state.core.submit(now, host, kind, job);
        }
        shared.dispatch(state);
    }

    /// Stops the remote I/O of the run, for good (EN-43, EN-45).
    pub(crate) fn cancel(&self) {
        if self.shared.locked(|state| self.shared.stop(state, None)) == Some(true) {
            self.shared.halt();
        }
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
                    (host.to_string(), *kind, bytes.load(Ordering::Relaxed))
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

    /// A reader took `bytes` of point data of `batch`: they are no longer
    /// held, and requests held back may start.
    fn release(&self, batch: &BatchState, bytes: u64) {
        self.shared.locked(|state| {
            state.held = state.held.saturating_sub(bytes);
            batch.held.fetch_sub(bytes, Ordering::Relaxed);
            self.shared.dispatch(state);
        });
    }

    /// A batch was dropped: what it held is released, and its reads that
    /// have not started are dropped as their turn comes.
    fn abandon(&self, batch: &BatchState) {
        self.shared.locked(|state| {
            batch.abandoned.store(true, Ordering::Relaxed);
            let held = batch.held.swap(0, Ordering::Relaxed);
            state.held = state.held.saturating_sub(held);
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

    /// Point data received that readers have not taken.
    fn held(&self) -> u64 {
        self.shared.lock().held
    }

    /// Reads of metadata that wait for a request on its way.
    fn metadata_waiting(&self) -> usize {
        self.shared
            .lock()
            .cache
            .pending
            .values()
            .map(Vec::len)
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
                .field("held", &state.held)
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
                    reserved: 0,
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
                    reserved: 0,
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

    /// A job starts: its batch has one more request in flight, and its size
    /// is reserved, as far as it is known.
    fn started(&mut self, job: &mut Queued<Job>) {
        let size = self.sizes.of(&job.data);
        if let Some(batch) = &job.data.batch {
            batch.in_flight.fetch_add(1, Ordering::Relaxed);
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
        if let Some(batch) = &job.data.batch {
            batch.in_flight.fetch_sub(1, Ordering::Relaxed);
            self.reserved = self.reserved.saturating_sub(job.data.reserved);
        }
    }
}

/// The most characters of a panic's message that an error repeats: each read
/// that waits gets a copy.
const MAX_PANIC_MESSAGE: usize = 300;

/// The message of a panic, from its payload, cut at [`MAX_PANIC_MESSAGE`].
fn panic_message(payload: &(dyn Any + Send)) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message");
    match message.char_indices().nth(MAX_PANIC_MESSAGE) {
        Some((end, _)) => format!("{}…", &message[..end]),
        None => message.to_string(),
    }
}

/// What decides whether a job may start once the limit leaves room for it:
/// the bytes held for readers, with those that requests in flight received
/// beyond what they reserved, and the bytes reserved (IO-14).
struct GateView<'a> {
    sizes: &'a Sizes,
    held: u64,
    reserved: u64,
    max_held: u64,
}

impl GateView<'_> {
    /// Drop a job nobody waits for; start one of metadata; start one of
    /// point data when what it reserves fits under `max_held` with what is
    /// held and reserved, or when its batch holds nothing and has nothing
    /// in flight; else hold it.
    fn gate(&self, job: &Job) -> Gate {
        if !job.wanted() {
            return Gate::Drop;
        }
        let Some(batch) = &job.batch else {
            return Gate::Start;
        };
        let fits = self
            .held
            .saturating_add(self.reserved)
            .saturating_add(self.sizes.of(job))
            <= self.max_held;
        let idle =
            batch.held.load(Ordering::Relaxed) == 0 && batch.in_flight.load(Ordering::Relaxed) == 0;
        if fits || idle {
            Gate::Start
        } else {
            Gate::Hold
        }
    }
}

impl Shared {
    /// The lock of the state, to read it; [`Shared::guarded`] changes it.
    fn lock(&self) -> Held<'_, State> {
        self.state.lock()
    }

    /// Runs `change` on the state, whose lock the caller holds. A panic in
    /// it, a defect of lasr-rs, may leave the state half changed: it cancels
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
        state.cache.pending.clear();
        for link in std::mem::take(&mut state.links) {
            if let Some(link) = link.upgrade() {
                let _ = link.sender.send(Message::Cancelled);
            }
        }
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
        self.take_arrived(state);
        let now = self.clock.now();
        let max_held = self.settings.max_held_bytes;
        while let Some(mut job) = {
            let State {
                core,
                sizes,
                held,
                reserved,
                ..
            } = &mut *state;
            let view = GateView {
                sizes,
                held: held.saturating_add(self.beyond.load(Ordering::Relaxed)),
                reserved: *reserved,
                max_held,
            };
            core.start(now, |job| view.gate(job))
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
            let spawned = thread::Builder::new()
                .name("lasr-io".into())
                .spawn(move || work(&shared));
            match spawned {
                Ok(_) => {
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

    /// Moves the bytes received since the last event into the interval of
    /// IO-6 open now.
    fn take_arrived(&self, state: &mut State) {
        let arrived = self.arrived.swap(0, Ordering::Relaxed);
        state.core.add_bytes(arrived);
        #[cfg(test)]
        self.show_attempts(state);
    }

    /// Shows the rule the attempts in flight, when they are followed.
    #[cfg(test)]
    fn show_attempts(&self, state: &mut State) {
        let mut tracks = self.tracks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tracks) = tracks.as_mut() {
            let shown = |tracks: &[Arc<Track>]| -> Vec<_> {
                let shown = tracks.iter().map(|track| self::limit::Attempt {
                    id: track.id,
                    started: track.started,
                    body: track.body.get().copied(),
                    bytes: track.bytes.load(Ordering::Relaxed),
                    ok: track.ok.load(Ordering::Relaxed),
                    failed: track.failed.get().copied(),
                });
                shown.collect()
            };
            let ended = shown(&std::mem::take(&mut tracks.ended));
            let in_flight = shown(&tracks.in_flight);
            state.core.attempts(self.clock.now(), &in_flight, &ended);
        }
    }

    /// Follows the attempt that starts now, when attempts are followed.
    #[cfg(test)]
    fn track(&self) -> Option<Arc<Track>> {
        static IDS: AtomicU64 = AtomicU64::new(0);
        let mut tracks = self.tracks.lock().unwrap_or_else(PoisonError::into_inner);
        let tracks = tracks.as_mut()?;
        let track = Arc::new(Track {
            id: IDS.fetch_add(1, Ordering::Relaxed),
            started: self.clock.now(),
            body: OnceLock::new(),
            bytes: AtomicU64::new(0),
            ok: AtomicBool::new(false),
            failed: OnceLock::new(),
        });
        tracks.in_flight.push(Arc::clone(&track));
        Some(track)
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
    /// lasr-rs, ends the request with a final error that says so (EN-43):
    /// the thread goes on, the place under the limit is given back, and
    /// every read waiting for the request, metadata included, gets the
    /// error. The location of the panic goes to standard error with its
    /// message, as the panic hook prints it.
    fn attempt_caught(&self, job: &Queued<Job>) -> Result<Answer, Error> {
        panic::catch_unwind(AssertUnwindSafe(|| self.attempt(job))).unwrap_or_else(|payload| {
            let message = panic_message(payload.as_ref());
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
            received: &job.data.received,
            progress: (job.data.batch.as_ref())
                .map(|_| Progress::new(job.data.reserved, &self.beyond)),
            #[cfg(test)]
            track: self.track(),
        };
        let data = &job.data;
        // The client reads the body to its end inside this call, on this
        // thread, and the meter that bounds the call in time (D33) is kept
        // for the thread: a body handed to another thread before it is
        // complete would no longer be bounded.
        let answer = match &data.object.s3 {
            None => self.client.get_observed(
                &data.object.url,
                &data.asked,
                &RequestOptions::default(),
                &observer,
            ),
            // Signed here, for each attempt and what the request asks for, a
            // range merged or not. It may wait for a credential endpoint,
            // some seconds at most (IO-19).
            Some(s3) => s3.attempt(&data.asked, |request| {
                let url = request.url().clone();
                let asked = request.asked().clone();
                let options = RequestOptions {
                    follow_redirects: false,
                    keep_refusals: true,
                    headers: request.into_headers(),
                    ..RequestOptions::default()
                };
                self.client.request(&url, &asked, &options, &observer)
            }),
        };
        #[cfg(test)]
        if let (Err(error), Some(track)) = (&answer, &observer.track)
            && let Some(failure) = error.failure().filter(|failure| failure.is_transient())
        {
            let _ = track.failed.set(failure);
        }
        let answer = answer?;
        data.object.learn(&answer, &data.asked.range())?;
        #[cfg(test)]
        if let Some(track) = &observer.track {
            track.ok.store(true, Ordering::Relaxed);
        }
        Ok(answer)
    }

    /// The attempt of `job` ended: `core` decides what follows, and the
    /// reads get their bytes or their error when the request is over.
    fn finish(&self, state: &mut State, job: Queued<Job>, result: Result<Answer, Error>) {
        self.take_arrived(state);
        state.ended(&job);
        let now = self.clock.now();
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
            ) => self.fail_with(state, &data, &|| s3_error(&error)),
            (Outcome::Failed { data, attempts }, Err(error)) => {
                let (failure, cause) = match error {
                    Error::Request { failure, cause, .. } => (failure, cause),
                    other => (Failure::Final, other.to_string()),
                };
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
    /// The point data given to a batch is held until its reader takes it
    /// (IO-14); that of a batch dropped is not given.
    fn deliver(&self, state: &mut State, job: Job, answer: Answer) {
        let start = job.asked.range().map_or(0, |range| range.start);
        if job.batch.is_some() && job.asked.range().is_none() {
            let length = answer.bytes.len() as u64;
            state.sizes.learn(&job.object.host, length);
        }
        let alone = job.parts.len() == 1;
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
                    state.held += size;
                    delivery.link.batch.held.fetch_add(size, Ordering::Relaxed);
                    delivery.send_held(Ok(read), size);
                }
                To::Cache(key) => state.cache.resolve(key, read),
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
                To::Cache(key) => state.cache.fail(key, error),
            }
        }
    }
}

/// The same error once more, for each read that a request serves: errors of
/// S3 access hold text alone.
fn s3_error(error: &Error) -> Error {
    match error {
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
/// job, and the bytes added to the rate of IO-6 as they arrive, without the
/// lock of the state: a body is read some 64 times a MiB over TLS.
struct Observing<'a> {
    shared: &'a Shared,
    host: &'a Arc<str>,
    kind: ReadKind,
    received: &'a AtomicU64,
    /// For point data, which is held back (IO-14).
    progress: Option<Progress>,
    #[cfg(test)]
    track: Option<Arc<Track>>,
}

/// An attempt that ends is no longer followed.
#[cfg(test)]
impl Drop for Observing<'_> {
    fn drop(&mut self) {
        let mut tracks = self
            .shared
            .tracks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let (Some(tracks), Some(track)) = (tracks.as_mut(), &self.track) {
            tracks.in_flight.retain(|other| other.id != track.id);
            tracks.ended.push(Arc::clone(track));
        }
    }
}

impl Observer for Observing<'_> {
    fn sent(&self) {
        self.shared
            .locked(|state| state.core.sent(self.host, self.kind));
    }

    fn received(&self, bytes: u64) {
        self.received.fetch_add(bytes, Ordering::Relaxed);
        self.shared.arrived.fetch_add(bytes, Ordering::Relaxed);
        #[cfg(test)]
        if let Some(track) = &self.track {
            track.bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        if let Some(progress) = &self.progress {
            progress.add(bytes);
        }
    }

    #[cfg(test)]
    fn answered(&self) {
        if let Some(track) = &self.track {
            let _ = track.body.set(self.shared.clock.now());
        }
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

    /// One read, waited for.
    fn one(&self, asked: Asked, kind: ReadKind) -> Result<Vec<u8>, Error> {
        let range = asked.range();
        let target = (Arc::clone(&self.scheduler), Arc::clone(&self.object));
        let mut pending = Pending::start(vec![(0, target, asked, kind)]);
        match pending.next() {
            Some((_, result)) => result,
            None => Err(Error::Cancelled {
                url: Box::new(self.object.url.clone()),
                range,
            }),
        }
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

/// A source that a scheduler serves, as a batch hands its reads over.
pub(crate) type Target = (Arc<Scheduler>, Arc<Object>);

/// The scheduler and the object of `source`, when a scheduler serves it.
pub(crate) fn scheduled(source: &Arc<dyn ByteSource>) -> Option<Target> {
    let any: &dyn Any = source.as_ref();
    any.downcast_ref::<ScheduledObject>()
        .map(|object| (Arc::clone(&object.scheduler), Arc::clone(&object.object)))
}

/// The remote reads of a batch, as their results arrive.
pub(crate) struct Pending {
    receiver: Receiver<Message>,
    /// Each scheduler the batch uses, with what it knows of the batch.
    groups: Vec<(Arc<Scheduler>, Arc<BatchState>)>,
    /// The reads not given yet, by index: what a cancelled one names, and
    /// its group.
    waiting: BTreeMap<usize, (Url, Option<Range<u64>>, usize)>,
    cancelled: bool,
}

impl Pending {
    /// Hands `reads` to the schedulers that serve them.
    pub(crate) fn start(reads: Vec<Handed<Target>>) -> Self {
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
            waiting.insert(index, (object.url.clone(), asked.range(), group));
            reads_of[group].push((index, object, asked, kind));
        }
        for ((scheduler, batch), reads) in groups.iter().zip(reads_of) {
            let link = Arc::new(Link {
                sender: sender.clone(),
                batch: Arc::clone(batch),
            });
            scheduler.submit(reads, &link);
        }
        Self {
            receiver,
            groups,
            waiting,
            cancelled: false,
        }
    }

    /// A read that has arrived, without waiting.
    pub(crate) fn try_next(&mut self) -> Option<(usize, Result<Vec<u8>, Error>)> {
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
    pub(crate) fn next(&mut self) -> Option<(usize, Result<Vec<u8>, Error>)> {
        loop {
            if self.waiting.is_empty() {
                return None;
            }
            if self.cancelled {
                return self.cancelled_read();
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

    /// A message taken from the channel: a read is given, and the point
    /// data it holds is no longer held by its scheduler (IO-14).
    fn take(&mut self, message: Message) -> Option<(usize, Result<Vec<u8>, Error>)> {
        match message {
            Message::Read(index, result, held) => {
                let (_, _, group) = self.waiting.remove(&index)?;
                if held > 0 {
                    let (scheduler, batch) = &self.groups[group];
                    scheduler.release(batch, held);
                }
                Some((index, result))
            }
            Message::Cancelled => {
                self.cancelled = true;
                None
            }
        }
    }

    /// A read not given of a run cancelled: its error says so, or gives the
    /// panic of the scheduler that cancelled the run (D130).
    fn cancelled_read(&mut self) -> Option<(usize, Result<Vec<u8>, Error>)> {
        let (index, (url, range, _)) = self.waiting.pop_first()?;
        let url = Box::new(url);
        let panicked = self.groups.iter().find_map(|(s, _)| s.panicked());
        let error = match panicked {
            Some(message) => Error::SchedulerPanicked {
                url,
                range,
                message,
            },
            None => Error::Cancelled { url, range },
        };
        Some((index, Err(error)))
    }
}

/// A batch dropped: its schedulers release what it held, and drop its
/// reads that have not started.
impl Drop for Pending {
    fn drop(&mut self) {
        for (scheduler, batch) in &self.groups {
            scheduler.abandon(batch);
        }
    }
}
