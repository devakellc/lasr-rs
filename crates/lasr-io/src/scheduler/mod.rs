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
//! bytes, or become requests that fill the cache. Each request is a job of
//! `core`, queued in the order of need, which is the order of submission;
//! the cache of read units and the read-ahead of P2a-4 (IO-12, IO-14) will
//! order jobs by chunk and hold new ones back when too many bytes wait for
//! decoding, in `Core::start`.
//!
//! Threads. Whenever something changes (a submission, the end of an
//! attempt, the end of an interval, the end of a back-off), every job that
//! the limit lets start is started at once, in the order of need, and
//! handed to the worker threads: what is in flight depends on the events
//! and their times, not on how fast the threads are. A worker makes one
//! attempt with the client, blocking, and hands its outcome to `core`,
//! which retries it later or ends it. Workers are started as jobs are
//! handed out, up to the ceiling of IO-6, and wait on a condition variable
//! for a job or for the end of a back-off. The caller of a batch waits on a
//! channel for its results.
//!
//! The rate of IO-6 is measured on the bytes of bodies as each read of a
//! body returns, which the client tells as the call runs ([`Observer`]).
//!
//! Cancelling (EN-43, EN-45). No job starts or is retried any more; every
//! batch that waits is told at once, and gives [`Error::Cancelled`] for each
//! read it has not given; the client is shut down, which ends at once every
//! request blocked on its connection and leaves those that resolve a name
//! or open a TCP connection to their timeouts (IO-8), their results
//! dropped.

mod clock;
mod core;
mod limit;
mod merge;
mod retry;
#[cfg(test)]
mod sim;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;

use self::clock::{Clock, Listener};
use self::core::{Core, Job as Queued, Outcome};
use self::merge::merge;
use self::retry::Jitter;
use crate::batch::ReadKind;
use crate::counters::{HostCounts, IoCounts};
use crate::error::{Error, Failure};
use crate::http::{Answer, HttpClient, Observer, RequestOptions};
use crate::location::{Location, Url};
use crate::settings::SchedulerSettings;
use crate::source::ByteSource;

/// A remote object: its URL, the host its requests are counted for, and its
/// length once an answer gave it (IO-1). Shared by the reads of a source.
pub(crate) struct Object {
    url: Url,
    /// `host:port`, as the counters name hosts.
    host: Arc<str>,
    length: OnceLock<u64>,
}

impl Object {
    fn new(url: Url) -> Self {
        Self {
            host: Arc::from(format!("{}:{}", url.host(), url.port())),
            url,
            length: OnceLock::new(),
        }
    }

    /// `range` clamped to the length, when it is known: nothing past the
    /// end is asked for.
    fn clamp(&self, range: Option<Range<u64>>) -> Option<Range<u64>> {
        match (range, self.length.get()) {
            (Some(range), Some(&length)) => Some(range.start.min(length)..range.end.min(length)),
            (range, _) => range,
        }
    }

    /// Learns the length an answer gives, or fails when it differs from the
    /// one learned before: the object changed while it was read (IO-1).
    fn learn(&self, answer: &Answer, range: &Option<Range<u64>>) -> Result<(), Error> {
        let Some(length) = answer.length else {
            return Ok(());
        };
        let known = *self.length.get_or_init(|| length);
        if known == length {
            return Ok(());
        }
        Err(Error::Request {
            url: Box::new(self.url.clone()),
            range: range.clone(),
            failure: Failure::Final,
            cause: format!(
                "the object changed while it was read: it was {known} bytes long and is now \
                 {length}"
            ),
        })
    }
}

/// What a batch is told.
enum Message {
    /// The bytes or the error of its read of this index.
    Read(usize, Result<Vec<u8>, Error>),
    /// The run was cancelled.
    Cancelled,
}

/// The way back to a batch, shared by its reads: its channel, and whether
/// the batch was dropped. When every read is done with it, the channel
/// closes.
struct Link {
    sender: Sender<Message>,
    abandoned: Arc<AtomicBool>,
}

/// Where the bytes of one read go.
struct Delivery {
    index: usize,
    link: Arc<Link>,
}

impl Delivery {
    fn send(&self, result: Result<Vec<u8>, Error>) {
        // A batch that was dropped no longer listens.
        let _ = self.link.sender.send(Message::Read(self.index, result));
    }

    fn wanted(&self) -> bool {
        !self.link.abandoned.load(Ordering::Relaxed)
    }
}

/// A request: the range asked of an object, or the whole object, and the
/// reads it serves.
struct Job {
    object: Arc<Object>,
    range: Option<Range<u64>>,
    parts: Vec<Part>,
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

/// One read that a request serves.
struct Part {
    /// The bytes of the read, inside those of the request; `None` for a
    /// whole object.
    range: Option<Range<u64>>,
    to: To,
}

enum To {
    /// Point data, to a batch.
    Read(Delivery),
    /// Metadata, to the cache, which hands it to the reads that wait for it.
    Cache(CacheKey),
}

/// The bytes of `range` in those of an answer that start at `start`, as far
/// as the answer goes.
fn slice(bytes: &[u8], start: u64, range: &Option<Range<u64>>) -> Vec<u8> {
    let Some(range) = range else {
        return bytes.to_vec();
    };
    let len = bytes.len() as u64;
    let from = range.start.saturating_sub(start).min(len) as usize;
    let to = range.end.saturating_sub(start).min(len) as usize;
    bytes.get(from..to).map(<[u8]>::to_vec).unwrap_or_default()
}

/// What metadata is cached by: the object and the bytes asked for.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    url: Url,
    range: Option<Range<u64>>,
}

/// Metadata received, kept for the run (IO-11).
struct Cached {
    /// Where its bytes start in the object: 0 for a whole object.
    start: u64,
    whole: bool,
    bytes: Arc<[u8]>,
}

/// The metadata of the run: what was received, and what is on its way with
/// the reads that wait for it.
#[derive(Default)]
struct Cache {
    ready: HashMap<Url, Vec<Cached>>,
    pending: HashMap<CacheKey, Vec<Delivery>>,
}

impl Cache {
    /// The bytes of `range` of `url`, or of the whole object, when metadata
    /// received holds them all.
    fn get(&self, url: &Url, range: &Option<Range<u64>>) -> Option<Vec<u8>> {
        let entries = self.ready.get(url)?;
        match range {
            None => entries
                .iter()
                .find(|cached| cached.whole)
                .map(|cached| cached.bytes.to_vec()),
            Some(range) => entries
                .iter()
                .find(|cached| {
                    cached.start <= range.start
                        && range.end <= cached.start + cached.bytes.len() as u64
                })
                .map(|cached| slice(&cached.bytes, cached.start, &Some(range.clone()))),
        }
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

    /// The metadata of `key` arrived: kept, and given to the reads that
    /// wait for it.
    fn resolve(&mut self, key: CacheKey, bytes: Vec<u8>) {
        for delivery in self.pending.remove(&key).unwrap_or_default() {
            delivery.send(Ok(bytes.clone()));
        }
        self.ready.entry(key.url).or_default().push(Cached {
            start: key.range.as_ref().map_or(0, |range| range.start),
            whole: key.range.is_none(),
            bytes: Arc::from(bytes),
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
    state: Mutex<State>,
    wake: Condvar,
    /// Makes the attempts of a URL whose path ends so panic: a fault for
    /// the tests of what a panic does (EN-43).
    #[cfg(test)]
    panic_on: Mutex<Option<String>>,
}

struct State {
    core: Core<Job>,
    /// Jobs started, in flight for `core`, that no worker has taken yet.
    handoff: VecDeque<Queued<Job>>,
    jitter: Jitter,
    /// Worker threads, and those of them not making a request.
    workers: usize,
    idle: usize,
    cache: Cache,
    /// The reads of point data received so far, by a hash of their URL and
    /// range: one received again is a read unit fetched again (IO-13).
    fetched: HashSet<u64>,
    /// The batches that may wait, told when the run is cancelled.
    links: Vec<Weak<Link>>,
    cancelled: bool,
    /// The scheduler was dropped: workers stop.
    closing: bool,
}

impl Scheduler {
    /// A scheduler that sends its requests through `client`, on the system's
    /// clock, with random jitter.
    pub(crate) fn new(client: Arc<HttpClient>, settings: &SchedulerSettings) -> Self {
        Self::with_parts(client, settings, Clock::System, Jitter::random())
    }

    /// A scheduler with the clock and the jitter given.
    fn with_parts(
        client: Arc<HttpClient>,
        settings: &SchedulerSettings,
        clock: Clock,
        jitter: Jitter,
    ) -> Self {
        let now = clock.now();
        let shared = Arc::new_cyclic(|this| Shared {
            this: this.clone(),
            client,
            clock: clock.clone(),
            settings: settings.clone(),
            state: Mutex::new(State {
                core: Core::new(settings, now),
                handoff: VecDeque::new(),
                jitter,
                workers: 0,
                idle: 0,
                cache: Cache::default(),
                fetched: HashSet::new(),
                links: Vec::new(),
                cancelled: false,
                closing: false,
            }),
            wake: Condvar::new(),
            #[cfg(test)]
            panic_on: Mutex::new(None),
        });
        let listener: Weak<dyn Listener> = Arc::downgrade(&shared) as Weak<dyn Listener>;
        clock.listen(listener);
        Self { shared }
    }

    /// Queues `reads`, whose results go to `link`.
    fn submit(&self, reads: Vec<Read>, link: &Arc<Link>) {
        let shared = &self.shared;
        let mut state = shared.lock();
        state.links.retain(|link| link.strong_count() > 0);
        state.links.push(Arc::downgrade(link));
        if state.cancelled {
            let _ = link.sender.send(Message::Cancelled);
            return;
        }
        // The parts of each object and kind, in the order given.
        let mut groups: Vec<Group> = Vec::new();
        let mut group_of: HashMap<(*const Object, ReadKind), usize> = HashMap::new();
        for (index, object, range, kind) in reads {
            let delivery = Delivery {
                index,
                link: Arc::clone(link),
            };
            let range = object.clamp(range);
            if range.as_ref().is_some_and(|range| range.end <= range.start) {
                delivery.send(Ok(Vec::new()));
                continue;
            }
            let to = match kind {
                ReadKind::Points => To::Read(delivery),
                ReadKind::Metadata => {
                    if let Some(bytes) = state.cache.get(&object.url, &range) {
                        delivery.send(Ok(bytes));
                        continue;
                    }
                    let key = CacheKey {
                        url: object.url.clone(),
                        range: range.clone(),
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
            groups[group].parts.push((index, Part { range, to }));
        }
        let mut jobs: Vec<(usize, ReadKind, Job)> = Vec::new();
        for group in groups {
            jobs.extend(group.into_jobs(&shared.settings));
        }
        // The order of need: that of the first read each request serves.
        jobs.sort_by_key(|(first, _, _)| *first);
        let now = shared.clock.now();
        for (_, kind, job) in jobs {
            let host = Arc::clone(&job.object.host);
            state.core.submit(now, host, kind, job);
        }
        shared.dispatch(&mut state);
    }

    /// Stops the remote I/O of the run, for good (EN-43, EN-45).
    pub(crate) fn cancel(&self) {
        let links = {
            let mut state = self.shared.lock();
            if state.cancelled {
                return;
            }
            state.cancelled = true;
            drop(state.core.cancel());
            state.release_handoff();
            state.cache.pending.clear();
            std::mem::take(&mut state.links)
        };
        for link in links.iter().filter_map(Weak::upgrade) {
            let _ = link.sender.send(Message::Cancelled);
        }
        self.shared.client.shutdown();
        self.shared.wake.notify_all();
    }

    /// The counters of IO-13, with the connections the client opened.
    pub(crate) fn counts(&self) -> IoCounts {
        let hosts: Vec<_> = self
            .shared
            .lock()
            .core
            .hosts()
            .iter()
            .map(|(host, kinds)| (host.to_string(), *kinds))
            .collect();
        let mut counts = IoCounts::default();
        for (host, kinds) in hosts {
            let entry = counts.hosts.entry(host).or_default();
            entry.metadata = kinds.metadata;
            entry.points = kinds.points;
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
        let mut state = self.shared.lock();
        let now = self.shared.clock.now();
        state.core.tick(now);
        state.handoff.len() + state.core.startable()
    }

    /// Requests that wait: queued, or for a retry.
    fn waiting(&self) -> usize {
        self.shared.lock().core.waiting()
    }

    /// The ends of the waits of the retries, in order.
    fn deadlines(&self) -> Vec<std::time::Instant> {
        self.shared.lock().core.deadlines()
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
        let mut state = self.shared.lock();
        state.closing = true;
        drop(state.core.cancel());
        state.release_handoff();
        state.cache = Cache::default();
        drop(state);
        self.shared.wake.notify_all();
    }
}

impl fmt::Debug for Scheduler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scheduler")
            .field("settings", &self.shared.settings)
            .finish_non_exhaustive()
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
    fn into_jobs(self, settings: &SchedulerSettings) -> Vec<(usize, ReadKind, Job)> {
        let (whole, ranged): (Vec<_>, Vec<_>) = self
            .parts
            .into_iter()
            .partition(|(_, part)| part.range.is_none());
        let mut jobs = Vec::new();
        if let Some(first) = whole.first().map(|(index, _)| *index) {
            jobs.push((
                first,
                self.kind,
                Job {
                    object: Arc::clone(&self.object),
                    range: None,
                    parts: whole.into_iter().map(|(_, part)| part).collect(),
                },
            ));
        }
        let ranges: Vec<Range<u64>> = ranged
            .iter()
            .filter_map(|(_, part)| part.range.clone())
            .collect();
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
                    range: Some(merged.range),
                    parts: parts.into_iter().map(|(_, part)| part).collect(),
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
            drop(self.core.release(job));
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts every job that the limit lets start now and hands them to the
    /// workers: one per job, up to the ceiling, and one that waits for the
    /// end of a back-off when retries wait while the limit leaves room for
    /// them.
    fn dispatch(&self, state: &mut State) {
        if state.cancelled || state.closing {
            return;
        }
        let now = self.clock.now();
        while let Some(job) = state.core.start(now, Job::wanted) {
            state.handoff.push_back(job);
        }
        let mut needed = state.handoff.len();
        if needed == 0 && state.core.retries_due_later() {
            needed = 1;
        }
        if needed == 0 {
            return;
        }
        while state.idle < needed && state.workers < self.settings.ceiling() {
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
        self.wake.notify_all();
    }

    /// No worker could be started and none runs: the reads that wait fail.
    fn no_worker(&self, state: &mut State, error: &std::io::Error) {
        let cause = format!("no thread could be started for remote reads: {error}");
        let handed: Vec<Job> = std::mem::take(&mut state.handoff)
            .into_iter()
            .map(|job| state.core.release(job))
            .collect();
        for job in handed.into_iter().chain(state.core.take_waiting()) {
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
            let message = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no message".to_string());
            Err(Error::Request {
                url: Box::new(job.data.object.url.clone()),
                range: job.data.range.clone(),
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
        };
        let data = &job.data;
        // The client reads the body to its end inside this call, on this
        // thread, and the meter that bounds the call in time (D33) is kept
        // for the thread: a body handed to another thread before it is
        // complete would no longer be bounded. P1-6 computes the headers of
        // a signed request here, for each attempt.
        let answer = self.client.get_observed(
            &data.object.url,
            data.range.clone(),
            &RequestOptions::default(),
            &observer,
        )?;
        data.object.learn(&answer, &data.range)?;
        Ok(answer)
    }

    /// The attempt of `job` ended: `core` decides what follows, and the
    /// reads get their bytes or their error when the request is over.
    fn finish(&self, state: &mut State, job: Queued<Job>, result: Result<Answer, Error>) {
        let now = self.clock.now();
        let host = Arc::clone(job.host());
        let kind = job.kind();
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
            (Outcome::Done(job), Ok(answer)) => self.deliver(state, job, &host, kind, answer),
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
        self.dispatch(state);
    }

    /// Gives each read of `job` its bytes, cut from those of the answer.
    fn deliver(
        &self,
        state: &mut State,
        job: Job,
        host: &Arc<str>,
        kind: ReadKind,
        answer: Answer,
    ) {
        let start = job.range.as_ref().map_or(0, |range| range.start);
        let alone = job.parts.len() == 1;
        let mut bytes = Some(answer.bytes);
        // Reads of the same bytes served by this one request are fetched
        // once.
        let mut units = HashSet::new();
        for part in job.parts {
            let read = match bytes.take() {
                Some(all) if alone && part.range == job.range => all,
                Some(all) => {
                    let read = slice(&all, start, &part.range);
                    bytes = Some(all);
                    read
                }
                None => Vec::new(),
            };
            let key = unit(&job.object.url, &part.range);
            if kind == ReadKind::Points && units.insert(key) && !state.fetched.insert(key) {
                state.core.refetched(host, kind);
            }
            match part.to {
                To::Read(delivery) => delivery.send(Ok(read)),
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
            range: job.range.clone(),
            failure,
            cause: cause.to_string(),
        };
        for part in &job.parts {
            match &part.to {
                To::Read(delivery) => delivery.send(Err(error())),
                To::Cache(key) => state.cache.fail(key, &error),
            }
        }
    }
}

/// A key for a read of point data: a hash of its URL and range.
fn unit(url: &Url, range: &Option<Range<u64>>) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one((url, range))
}

impl Listener for Shared {
    /// The test clock moved: the intervals that ended are closed and the
    /// retries that are due are queued, and what may start starts.
    fn tick(&self) {
        let mut state = self.lock();
        self.dispatch(&mut state);
    }
}

/// The loop of a worker thread: take a job handed out, make one attempt,
/// hand over its outcome; else look at the clock for retries that are due,
/// and wait.
fn work(shared: &Arc<Shared>) {
    let mut state = shared.lock();
    loop {
        if state.cancelled || state.closing {
            break;
        }
        if let Some(job) = state.handoff.pop_front() {
            state.idle -= 1;
            drop(state);
            let result = shared.attempt_caught(&job);
            state = shared.lock();
            state.idle += 1;
            shared.finish(&mut state, job, result);
            continue;
        }
        shared.dispatch(&mut state);
        if !state.handoff.is_empty() {
            continue;
        }
        state = match shared.clock.timeout(state.core.next_deadline()) {
            Some(timeout) => {
                shared
                    .wake
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => shared
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
    state.workers -= 1;
    state.idle -= 1;
}

/// What the client tells of a call: counted for the host and kind of its
/// job, and the bytes moved into the rate of IO-6 as they arrive.
struct Observing<'a> {
    shared: &'a Shared,
    host: &'a Arc<str>,
    kind: ReadKind,
}

impl Observer for Observing<'_> {
    fn sent(&self) {
        self.shared.lock().core.sent(self.host, self.kind);
    }

    fn received(&self, bytes: u64) {
        let mut state = self.shared.lock();
        let now = self.shared.clock.now();
        if state.core.received(now, self.host, self.kind, bytes) {
            self.shared.dispatch(&mut state);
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

    /// One read, waited for.
    fn one(&self, range: Option<Range<u64>>, kind: ReadKind) -> Result<Vec<u8>, Error> {
        let target = (Arc::clone(&self.scheduler), Arc::clone(&self.object));
        let mut pending = Pending::start(vec![(0, target, range.clone(), kind)]);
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
        self.one(Some(range), ReadKind::Points)
    }

    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.one(None, ReadKind::Points)
    }

    fn read_metadata(&self, range: Option<Range<u64>>) -> Result<Vec<u8>, Error> {
        self.one(range, ReadKind::Metadata)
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

/// A read handed to a scheduler: its index in its batch, its object, its
/// range or `None` for the whole object, and its kind.
type Read = (usize, Arc<Object>, Option<Range<u64>>, ReadKind);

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
    abandoned: Arc<AtomicBool>,
    /// The reads not given yet, by index, with what a cancelled one names.
    waiting: BTreeMap<usize, (Url, Option<Range<u64>>)>,
    cancelled: bool,
    /// Keeps the schedulers alive while the batch may wait for them.
    _schedulers: Vec<Arc<Scheduler>>,
}

impl Pending {
    /// Hands `reads` to the schedulers that serve them.
    pub(crate) fn start(reads: Vec<(usize, Target, Option<Range<u64>>, ReadKind)>) -> Self {
        let (sender, receiver) = mpsc::channel();
        let abandoned = Arc::new(AtomicBool::new(false));
        let link = Arc::new(Link {
            sender,
            abandoned: Arc::clone(&abandoned),
        });
        let mut waiting = BTreeMap::new();
        let mut groups: Vec<(Arc<Scheduler>, Vec<_>)> = Vec::new();
        for (index, (scheduler, object), range, kind) in reads {
            waiting.insert(index, (object.url.clone(), range.clone()));
            let read = (index, object, range, kind);
            match groups.iter_mut().find(|(s, _)| Arc::ptr_eq(s, &scheduler)) {
                Some((_, reads)) => reads.push(read),
                None => groups.push((scheduler, vec![read])),
            }
        }
        let mut schedulers = Vec::new();
        for (scheduler, reads) in groups {
            scheduler.submit(reads, &link);
            schedulers.push(scheduler);
        }
        Self {
            receiver,
            abandoned,
            waiting,
            cancelled: false,
            _schedulers: schedulers,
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

    fn take(&mut self, message: Message) -> Option<(usize, Result<Vec<u8>, Error>)> {
        match message {
            Message::Read(index, result) => self.waiting.remove(&index).map(|_| (index, result)),
            Message::Cancelled => {
                self.cancelled = true;
                None
            }
        }
    }

    fn cancelled_read(&mut self) -> Option<(usize, Result<Vec<u8>, Error>)> {
        let (index, (url, range)) = self.waiting.pop_first()?;
        Some((
            index,
            Err(Error::Cancelled {
                url: Box::new(url),
                range,
            }),
        ))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Relaxed);
    }
}
