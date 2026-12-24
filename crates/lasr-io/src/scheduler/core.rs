//! The rules of the scheduler as a state that is given the time of each
//! event and the jitter of each retry, and never reads a clock: the queue of
//! requests in their order of need, the limit of requests in flight
//! (IO-6), the retries (IO-9) and the counters (IO-13). The threads that
//! make the requests (`super`) apply what it decides; a test can drive it
//! alone.
//!
//! A job is one request: the reads it serves are the shell's business, held
//! in its data `J`. A job waits in the queue, then is in flight for each
//! attempt, then, after a transient failure, waits out its back-off and
//! queues again, before the requests that came after it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::limit::{Attempt, Limit, Rule};
use super::queue::{Need, Queue, Ticket, needs};
use super::retry::backoff;
use crate::batch::ReadKind;
use crate::counters::Counts;
use crate::error::Failure;
use crate::settings::{HttpSettings, SchedulerSettings};

/// A job of the queue, or in flight.
#[derive(Debug)]
pub(crate) struct Job<J> {
    pub(crate) data: J,
    host: Arc<str>,
    kind: ReadKind,
    /// Its place in the order of need, which its reader keeps too.
    ticket: Arc<Ticket>,
    /// Attempts made so far.
    attempts: u32,
    /// Since when it waits, when it does.
    since: Instant,
    /// Its attempt in flight.
    flight: Option<Arc<Flight>>,
    /// Nobody waits for it any more: the attempt in flight is its last.
    given_up: bool,
    /// Its last attempt was stopped: the next is no retry.
    stopped: bool,
    /// Its attempt in flight was counted as a retry.
    retried: bool,
}

/// An attempt in flight: what the rule of the limit looks at (IO-6). The
/// thread that makes it tells how it goes without the lock of the state.
#[derive(Debug)]
pub(crate) struct Flight {
    id: u64,
    started: Instant,
    body: OnceLock<Instant>,
    bytes: AtomicU64,
}

impl Flight {
    /// The headers of the answer that gives the object arrived at `now`.
    pub(crate) fn answered(&self, now: Instant) {
        let _ = self.body.set(now);
    }

    /// `bytes` of a body arrived: they count when it is that of the object.
    /// Called before the bytes are counted anywhere else, so that whoever saw
    /// them there finds them here.
    pub(crate) fn received(&self, bytes: u64) {
        if self.body.get().is_some() {
            self.bytes.fetch_add(bytes, Ordering::Release);
        }
    }

    fn shown(&self) -> Attempt {
        Attempt {
            id: self.id,
            started: self.started,
            body: self.body.get().copied(),
            bytes: self.bytes.load(Ordering::Acquire),
        }
    }
}

impl<J> Job<J> {
    /// The attempts made so far, this one included while it is in flight.
    #[cfg(test)]
    pub(crate) fn attempts(&self) -> u32 {
        self.attempts
    }

    pub(crate) fn host(&self) -> &Arc<str> {
        &self.host
    }

    pub(crate) fn kind(&self) -> ReadKind {
        self.kind
    }

    pub(crate) fn ticket(&self) -> &Arc<Ticket> {
        &self.ticket
    }

    /// Nobody waits for it any more: whatever its attempt in flight ends
    /// with, none follows.
    pub(crate) fn give_up(&mut self) {
        self.given_up = true;
    }

    /// Its attempt, while it is in flight.
    pub(crate) fn flight(&self) -> Option<&Arc<Flight>> {
        self.flight.as_ref()
    }
}

/// What the shell says of a queued job when the limit leaves room for one
/// more request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Start it.
    Start,
    /// Leave it queued, in its place, and all point data after it but what a
    /// reader waits for: the bytes not decoded yet are too many (IO-14).
    Hold,
    /// Drop it: nobody waits for its reads any more.
    Drop,
}

/// What follows the end of an attempt.
#[derive(Debug)]
pub(crate) enum Outcome<J> {
    /// The request succeeded.
    Done(J),
    /// The request failed for good: a final failure, a transient one after
    /// the last retry, or any failure once nobody waits for it or the
    /// scheduler is cancelled.
    Failed {
        data: J,
        /// The attempts made.
        attempts: u32,
    },
    /// The request is retried after this wait.
    Retry(#[cfg_attr(not(test), allow(dead_code))] Duration),
}

/// The counters of one host, metadata and point data apart.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Kinds {
    pub(crate) metadata: Counts,
    pub(crate) points: Counts,
}

impl Kinds {
    fn of(&mut self, kind: ReadKind) -> &mut Counts {
        match kind {
            ReadKind::Metadata => &mut self.metadata,
            ReadKind::Points => &mut self.points,
        }
    }
}

/// The state of a scheduler.
#[derive(Debug)]
pub(crate) struct Core<J> {
    limit: Box<dyn Rule>,
    retries: u32,
    backoff: Duration,
    max_backoff: Duration,
    /// Jobs that may start, in their order of need.
    ready: Queue<J>,
    /// Jobs that wait out a back-off, by the end of their wait.
    backoff_queue: BTreeMap<(Instant, Need), Job<J>>,
    /// The attempts in flight, in the order they started.
    in_flight: Vec<Arc<Flight>>,
    /// The same as the rule is shown them; kept for its room.
    shown: Vec<Attempt>,
    next_flight: u64,
    next_seq: u64,
    hosts: BTreeMap<Arc<str>, Kinds>,
    cancelled: bool,
}

impl<J> Core<J> {
    /// A scheduler whose run starts at `now`, with the limit of IO-6.
    pub(crate) fn new(http: &HttpSettings, now: Instant) -> Self {
        Self::with_rule(&http.scheduler, Box::new(Limit::new(http, now)))
    }

    /// A scheduler whose limit `rule` sets.
    pub(crate) fn with_rule(settings: &SchedulerSettings, rule: Box<dyn Rule>) -> Self {
        Self {
            limit: rule,
            retries: settings.retries,
            backoff: settings.backoff,
            max_backoff: settings.max_backoff,
            ready: Queue::new(),
            backoff_queue: BTreeMap::new(),
            in_flight: Vec::new(),
            shown: Vec::new(),
            next_flight: 0,
            next_seq: 0,
            hosts: BTreeMap::new(),
            cancelled: false,
        }
    }

    /// Queues a request for `host`, of `kind`, behind those queued before
    /// for the same `place`, for one before it, or for none.
    pub(crate) fn submit(
        &mut self,
        now: Instant,
        host: Arc<str>,
        kind: ReadKind,
        place: Option<u64>,
        data: J,
    ) -> Arc<Ticket> {
        let ticket = Arc::new(Ticket::new(place, self.next_seq));
        self.next_seq += 1;
        self.ready.insert(Job {
            data,
            host,
            kind,
            ticket: Arc::clone(&ticket),
            attempts: 0,
            since: now,
            flight: None,
            given_up: false,
            stopped: false,
            retried: false,
        });
        ticket
    }

    /// Closes the intervals of IO-6 that ended by `now` and queues the
    /// retries whose wait is over. Returns whether a request may now start
    /// that could not before, or the limit changed.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.tick_limit(now);
        while let Some(entry) = self.backoff_queue.first_entry() {
            if entry.key().0 > now {
                break;
            }
            let job = entry.remove();
            self.ready.insert(job);
            changed = true;
        }
        changed
    }

    /// Shows the rule the attempts in flight at `now` and closes the
    /// intervals that ended by then. Returns whether the limit changed.
    fn tick_limit(&mut self, now: Instant) -> bool {
        self.shown.clear();
        let shown = self.in_flight.iter().map(|flight| flight.shown());
        self.shown.extend(shown);
        self.limit.show(now, &self.shown);
        self.limit.tick(now)
    }

    /// The attempt of `job` is no longer in flight.
    fn land<T>(&mut self, job: &mut Job<T>) -> Option<Arc<Flight>> {
        let flight = job.flight.take()?;
        self.in_flight.retain(|other| other.id != flight.id);
        Some(flight)
    }

    /// The next request to start at `now`, when the limit allows one more in
    /// flight: the first in the order of need that `gate` lets start
    /// ([`Queue::next`]). One that it holds keeps its place; one that it drops,
    /// whose reads nobody waits for any more, is removed, its wait counted.
    pub(crate) fn start(
        &mut self,
        now: Instant,
        mut gate: impl FnMut(&J) -> Gate,
    ) -> Option<Job<J>> {
        self.tick(now);
        if self.cancelled {
            return None;
        }
        let need = loop {
            let full = self.in_flight.len() >= self.limit.get();
            if full && self.limit.has_waited() {
                return None;
            }
            match self.ready.next(&mut gate)? {
                (need, Gate::Drop) => {
                    let dropped = self.ready.remove(need);
                    self.waited_until(now, dropped.into_iter().collect());
                }
                // A request held back by the bytes not decoded yet (IO-14), or
                // dropped, does not wait for a place.
                _ if full => {
                    self.limit.waited();
                    return None;
                }
                (need, _) => break need,
            }
        };
        let mut job = self.ready.remove(need)?;
        let counts = self.counts(&job.host, job.kind);
        counts.waiting += now.saturating_duration_since(job.since);
        job.retried = job.attempts > 0 && !job.stopped;
        if job.retried {
            counts.retries += 1;
        }
        job.stopped = false;
        job.attempts += 1;
        let flight = Arc::new(Flight {
            id: self.next_flight,
            started: now,
            body: OnceLock::new(),
            bytes: AtomicU64::new(0),
        });
        self.next_flight += 1;
        self.in_flight.push(Arc::clone(&flight));
        job.flight = Some(flight);
        Some(job)
    }

    /// Gives back a job started whose attempt was never made: it is no
    /// longer in flight, and a retry that was not made is not counted.
    pub(crate) fn release(&mut self, mut job: Job<J>) -> J {
        self.land(&mut job);
        if job.retried {
            self.counts(&job.host, job.kind).retries -= 1;
        }
        job.data
    }

    /// The attempt of `job` was stopped at `now`, since too many bytes had
    /// arrived (IO-14): the request queues again in its place. The rule of the
    /// limit is not told, as of one that is withdrawn: it is no answer of the
    /// server and no failure. The attempt is none of those of IO-9.
    pub(crate) fn stopped(&mut self, now: Instant, mut job: Job<J>) {
        self.land(&mut job);
        self.counts(&job.host, job.kind).stopped += 1;
        job.attempts -= 1;
        job.stopped = true;
        job.since = now;
        self.ready.insert(job);
    }

    /// A reader waits for the request of `ticket` and for nothing that would
    /// come without it ([`Queue::urge`]). Gives its data when it is queued.
    pub(crate) fn urge(&mut self, ticket: &Ticket) -> Option<&J> {
        self.ready.urge(ticket).map(|job| &job.data)
    }

    /// A request of `host` is sent: an attempt, or a redirect followed.
    pub(crate) fn sent(&mut self, host: &Arc<str>, kind: ReadKind) {
        self.counts(host, kind).requests += 1;
    }

    /// A read unit of `host` fetched again, as the reader that dropped it
    /// says (IO-12, IO-13).
    pub(crate) fn refetched(&mut self, host: &Arc<str>, kind: ReadKind) {
        self.counts(host, kind).refetched += 1;
    }

    /// The attempt of `job` ended at `now`, which the rule of the limit is
    /// told (IO-6). A transient failure is retried while retries are left
    /// (IO-9) and somebody waits for it, after a wait whose jitter `jitter`
    /// draws, and only then.
    pub(crate) fn finished(
        &mut self,
        now: Instant,
        mut job: Job<J>,
        result: Result<(), Failure>,
        jitter: impl FnOnce() -> f64,
    ) -> Outcome<J> {
        self.tick_limit(now);
        if let Some(flight) = self.land(&mut job) {
            // Servers that do not agree on a version answered well.
            let failure = result.err().filter(|&how| how != Failure::Versions);
            self.limit.ended(now, &flight.shown(), failure);
        }
        let failure = match result {
            Ok(()) => return Outcome::Done(job.data),
            Err(failure) => failure,
        };
        if failure == Failure::Throttled {
            self.counts(&job.host, job.kind).throttled += 1;
        }
        let retried = job.attempts - 1;
        let ends = self.cancelled || job.given_up || job.ticket.is_given_up();
        if ends || !failure.is_transient() || retried >= self.retries {
            return Outcome::Failed {
                attempts: job.attempts,
                data: job.data,
            };
        }
        let wait = backoff(self.backoff, self.max_backoff, retried, jitter());
        let Some(until) = now.checked_add(wait) else {
            return Outcome::Failed {
                attempts: job.attempts,
                data: job.data,
            };
        };
        job.since = now;
        self.backoff_queue.insert((until, job.ticket.need()), job);
        Outcome::Retry(wait)
    }

    /// Removes the requests that wait at `now`, those of metadata that are
    /// queued and those that wait for a retry, and that nobody waits for any
    /// more, as `unwanted` says, and returns their data, their wait counted. The
    /// rule of the limit is not told: that they waited stays true of the
    /// interval, and no request ended.
    pub(crate) fn withdraw(
        &mut self,
        now: Instant,
        mut unwanted: impl FnMut(&J) -> bool,
    ) -> Vec<J> {
        let mut jobs = self.ready.withdraw(&mut unwanted);
        let waiting = (self.backoff_queue).extract_if(.., |_, job| unwanted(&job.data));
        jobs.extend(waiting.map(|(_, job)| job));
        self.waited_until(now, jobs)
    }

    /// [`Core::withdraw`], for the requests of `tickets`, which their only
    /// reader gives up. One in flight is not retried.
    pub(crate) fn withdraw_tickets(&mut self, now: Instant, tickets: &[Arc<Ticket>]) -> Vec<J> {
        for ticket in tickets {
            ticket.give_up();
        }
        let needs = needs(tickets);
        let mut jobs: Vec<_> = (needs.iter())
            .filter_map(|need| self.ready.remove(*need))
            .collect();
        let waiting = (self.backoff_queue).extract_if(.., |(_, need), _| needs.contains(need));
        jobs.extend(waiting.map(|(_, job)| job));
        self.waited_until(now, jobs)
    }

    /// Stops the scheduler for good at `now`: no request starts or is
    /// retried any more. Returns the data of the requests that were waiting,
    /// their wait counted.
    pub(crate) fn cancel(&mut self, now: Instant) -> Vec<J> {
        self.cancelled = true;
        self.take_waiting(now)
    }

    /// Removes the requests that wait at `now`, queued or for a retry, and
    /// returns their data, their wait counted.
    pub(crate) fn take_waiting(&mut self, now: Instant) -> Vec<J> {
        let ready = self.ready.take().into_iter();
        let waiting = std::mem::take(&mut self.backoff_queue).into_values();
        let jobs = ready.chain(waiting).collect();
        self.waited_until(now, jobs)
    }

    /// The data of jobs that no longer wait at `now`, their wait counted.
    fn waited_until(&mut self, now: Instant, jobs: Vec<Job<J>>) -> Vec<J> {
        jobs.into_iter()
            .map(|job| {
                self.counts(&job.host, job.kind).waiting +=
                    now.saturating_duration_since(job.since);
                job.data
            })
            .collect()
    }

    /// When something must happen without an event to start it: the end of
    /// the first back-off, or the end of the interval of IO-6 open now when
    /// requests waited in it for a place, also at the ceiling, from
    /// which a slow link takes the limit down.
    pub(crate) fn next_wake(&self) -> Option<Instant> {
        if self.cancelled {
            return None;
        }
        let retry = self.backoff_queue.keys().next().map(|(until, _)| *until);
        let end = self
            .limit
            .has_waited()
            .then(|| self.limit.next_end())
            .flatten();
        match (retry, end) {
            (Some(retry), Some(end)) => Some(retry.min(end)),
            (retry, end) => retry.or(end),
        }
    }

    /// The attempts in flight as the rule would be shown them now.
    #[cfg(test)]
    pub(crate) fn shown_now(&self) -> Vec<Attempt> {
        self.in_flight.iter().map(|flight| flight.shown()).collect()
    }

    /// The ends of the waits of the retries, in order.
    #[cfg(test)]
    pub(crate) fn deadlines(&self) -> Vec<Instant> {
        self.backoff_queue.keys().map(|(until, _)| *until).collect()
    }

    /// How many requests may start now: as many as the limit leaves room
    /// for, and as are queued.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn startable(&self) -> usize {
        if self.cancelled {
            return 0;
        }
        self.limit
            .get()
            .saturating_sub(self.in_flight.len())
            .min(self.ready.len())
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit.get()
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight.len()
    }

    /// Requests that wait: queued, or for a retry.
    pub(crate) fn waiting(&self) -> usize {
        self.ready.len() + self.backoff_queue.len()
    }

    /// The counters of each host at `now`, the waits of the requests still
    /// waiting counted up to `now`.
    pub(crate) fn hosts_at(&self, now: Instant) -> BTreeMap<Arc<str>, Kinds> {
        let mut hosts = self.hosts.clone();
        for job in self.ready.jobs().chain(self.backoff_queue.values()) {
            hosts
                .entry(Arc::clone(&job.host))
                .or_default()
                .of(job.kind)
                .waiting += now.saturating_duration_since(job.since);
        }
        hosts
    }

    fn counts(&mut self, host: &Arc<str>, kind: ReadKind) -> &mut Counts {
        self.hosts.entry(Arc::clone(host)).or_default().of(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Arc<str> {
        Arc::from("example.com:443")
    }

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    fn core_with<J>(scheduler: SchedulerSettings, start: Instant) -> Core<J> {
        let http = HttpSettings {
            scheduler,
            ..HttpSettings::default()
        };
        Core::new(&http, start)
    }

    /// No more requests start than the limit, in the order they came.
    #[test]
    fn the_limit_bounds_the_requests_in_flight() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        for i in 0..20 {
            core.submit(start, host(), ReadKind::Points, None, i);
        }
        let started: Vec<_> = std::iter::from_fn(|| core.start(start, |_| Gate::Start))
            .map(|job| job.data)
            .collect();
        assert_eq!(started, (0..8).collect::<Vec<_>>());
        assert_eq!(core.startable(), 0);
        assert_eq!(core.waiting(), 12);
    }

    /// A transient failure is retried after the wait of IO-9, behind
    /// nothing that came after it; a final one is not.
    #[test]
    fn transient_failures_are_retried_in_their_place() {
        let start = Instant::now();
        let settings = SchedulerSettings {
            initial_limit: 1,
            ..SchedulerSettings::default()
        };
        let mut core = core_with(settings, start);
        core.submit(start, host(), ReadKind::Points, None, "a");
        core.submit(start, host(), ReadKind::Points, None, "b");
        let a = core.start(start, |_| Gate::Start).unwrap();
        let outcome = core.finished(at(start, 10), a, Err(Failure::TransientStatus), || 1.0);
        assert!(matches!(outcome, Outcome::Retry(wait) if wait == Duration::from_millis(200)));
        assert_eq!(core.deadlines(), [at(start, 210)]);
        // Before the wait ends, b starts.
        let b = core.start(at(start, 20), |_| Gate::Start).unwrap();
        assert_eq!(b.data, "b");
        assert!(matches!(
            core.finished(at(start, 30), b, Err(Failure::Final), || 1.0),
            Outcome::Failed {
                data: "b",
                attempts: 1
            }
        ));
        assert!(core.start(at(start, 209), |_| Gate::Start).is_none());
        let a = core.start(at(start, 210), |_| Gate::Start).unwrap();
        assert_eq!((a.data, a.attempts()), ("a", 2));
    }

    /// Five retries, then the failure stands, with six attempts made; each
    /// wait is that of its retry.
    #[test]
    fn the_last_retry() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        core.submit(start, host(), ReadKind::Points, None, ());
        let mut now = start;
        let mut waits = Vec::new();
        loop {
            let job = core.start(now, |_| Gate::Start).unwrap();
            match core.finished(now, job, Err(Failure::Throttled), || 1.5) {
                Outcome::Retry(wait) => {
                    waits.push(wait.as_millis());
                    now += wait;
                }
                Outcome::Failed { attempts, .. } => {
                    assert_eq!(attempts, 6);
                    break;
                }
                Outcome::Done(()) => unreachable!(),
            }
        }
        assert_eq!(waits, [300, 600, 1200, 2400, 4800]);
        let counts = core
            .hosts_at(now)
            .get(&host())
            .copied()
            .unwrap_or_default()
            .points;
        assert_eq!(counts.retries, 5);
        assert_eq!(counts.throttled, 6);
        assert_eq!(counts.waiting, Duration::from_millis(9300));
    }

    /// Which failures halve the limit (D80), here one alone: all that are
    /// retried; not a missing object or a final failure.
    #[test]
    fn which_failures_halve_the_limit() {
        let cases = [
            (Failure::Throttled, 4),
            (Failure::Timeout, 4),
            (Failure::ConnectionLost, 4),
            (Failure::ConnectFailed, 4),
            (Failure::TransientStatus, 4),
            (Failure::Empty, 4),
            (Failure::Versions, 8),
            (Failure::NotFound, 8),
            (Failure::Final, 8),
        ];
        for (failure, limit) in cases {
            let start = Instant::now();
            let mut core = core_with(SchedulerSettings::default(), start);
            core.submit(start, host(), ReadKind::Points, None, ());
            let job = core.start(start, |_| Gate::Start).unwrap();
            let _ = core.finished(start, job, Err(failure), || 1.0);
            assert_eq!(core.limit(), limit, "{failure:?}");
        }
    }

    /// Time waiting is counted for the host and kind of each request: the
    /// time queued behind the limit and the time of its back-off.
    #[test]
    fn time_waiting_is_counted_by_host_and_kind() {
        let start = Instant::now();
        let settings = SchedulerSettings {
            initial_limit: 1,
            ..SchedulerSettings::default()
        };
        let mut core = core_with(settings, start);
        let other: Arc<str> = Arc::from("other.example:80");
        core.submit(start, host(), ReadKind::Metadata, None, 0);
        core.submit(start, Arc::clone(&other), ReadKind::Points, None, 1);
        let first = core.start(start, |_| Gate::Start).unwrap();
        core.sent(first.host(), first.kind());
        assert!(matches!(
            core.finished(at(start, 300), first, Ok(()), || 1.0),
            Outcome::Done(0)
        ));
        let second = core.start(at(start, 300), |_| Gate::Start).unwrap();
        core.sent(second.host(), second.kind());
        let _ = core.finished(at(start, 400), second, Err(Failure::ConnectFailed), || 0.5);
        let retry = core.start(at(start, 500), |_| Gate::Start).unwrap();
        core.sent(retry.host(), retry.kind());
        let _ = core.finished(at(start, 600), retry, Ok(()), || 1.0);
        let hosts = core.hosts_at(at(start, 600));
        let metadata = hosts[&host()].metadata;
        assert_eq!(metadata.requests, 1);
        assert_eq!(metadata.waiting, Duration::ZERO);
        let points = hosts[&other].points;
        assert_eq!((points.requests, points.retries), (2, 1));
        // 300 ms queued behind the limit, then 100 ms of back-off.
        assert_eq!(points.waiting, Duration::from_millis(400));
        assert_eq!(hosts[&host()].points, Counts::default());
    }

    /// Requests whose reads nobody waits for are dropped, not started.
    #[test]
    fn unwanted_requests_are_dropped() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        for i in 0..4 {
            core.submit(start, host(), ReadKind::Points, None, i);
        }
        let started: Vec<_> = std::iter::from_fn(|| {
            core.start(start, |i| if i % 2 == 1 { Gate::Start } else { Gate::Drop })
        })
        .map(|job| job.data)
        .collect();
        assert_eq!(started, [1, 3]);
        assert_eq!(core.in_flight(), 2);
        assert_eq!(core.waiting(), 0);
    }

    /// Cancelling hands back every request that waits, starts none and
    /// retries none.
    #[test]
    fn cancelling_stops_everything() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        for i in 0..10 {
            core.submit(start, host(), ReadKind::Points, None, i);
        }
        let first = core.start(start, |_| Gate::Start).unwrap();
        let second = core.start(start, |_| Gate::Start).unwrap();
        let _ = core.finished(start, first, Err(Failure::Timeout), || 1.0);
        let mut dropped = core.cancel(start);
        dropped.sort_unstable();
        assert_eq!(dropped, (0..10).filter(|&i| i != 1).collect::<Vec<_>>());
        assert!(core.start(at(start, 10_000), |_| Gate::Start).is_none());
        assert!(matches!(
            core.finished(start, second, Err(Failure::Timeout), || 1.0),
            Outcome::Failed { data: 1, .. }
        ));
        assert_eq!(core.startable(), 0);
    }

    /// Every wait is counted: those of requests that start, that are
    /// dropped because nobody waits for them, that are cancelled, and, in a
    /// snapshot, those still waiting, up to the snapshot.
    #[test]
    fn every_wait_is_counted() {
        let start = Instant::now();
        let settings = SchedulerSettings {
            initial_limit: 1,
            ..SchedulerSettings::default()
        };
        let mut core = core_with(settings, start);
        for name in ["a", "b", "c", "d"] {
            core.submit(start, host(), ReadKind::Points, None, name);
        }
        let a = core.start(start, |_| Gate::Start).unwrap();
        let waiting = |core: &Core<&str>, now| core.hosts_at(now)[&host()].points.waiting;
        // Three wait for 250 ms so far.
        assert_eq!(waiting(&core, at(start, 250)), Duration::from_millis(750));
        assert!(matches!(
            core.finished(at(start, 100), a, Ok(()), || 1.0),
            Outcome::Done("a")
        ));
        // b is dropped and c starts, each after 100 ms.
        let c = core
            .start(at(start, 100), |name| {
                if *name == "b" {
                    Gate::Drop
                } else {
                    Gate::Start
                }
            })
            .unwrap();
        assert_eq!(c.data, "c");
        // d is cancelled after 400 ms.
        assert_eq!(core.cancel(at(start, 400)), ["d"]);
        assert_eq!(waiting(&core, at(start, 1000)), Duration::from_millis(600));
    }

    /// Point data that the gate holds keeps its place, and holds what comes
    /// after it: neither smaller point data nor a later place goes past it.
    /// Metadata does, and so does what a reader waits for, before its turn.
    #[test]
    fn held_point_data_keeps_its_place() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        let add =
            |core: &mut Core<i32>, kind, place, data| core.submit(start, host(), kind, place, data);
        add(&mut core, ReadKind::Points, Some(1), 10);
        add(&mut core, ReadKind::Points, Some(0), 0);
        let waited_for = add(&mut core, ReadKind::Points, Some(2), 20);
        add(&mut core, ReadKind::Points, Some(1), 11);
        add(&mut core, ReadKind::Metadata, None, 5);
        let hold = |i: &i32| if *i == 5 { Gate::Start } else { Gate::Hold };
        let first_held = |i: &i32| if *i == 0 { Gate::Hold } else { Gate::Start };
        assert_eq!(core.start(start, hold).unwrap().data, 5);
        assert!(core.start(start, first_held).is_none());
        assert_eq!(core.urge(&waited_for), Some(&20));
        assert_eq!(core.start(start, hold).unwrap().data, 20);
        assert!(core.start(start, hold).is_none());
        add(&mut core, ReadKind::Points, None, 1);
        let rest = std::iter::from_fn(|| core.start(start, |_| Gate::Start));
        let rest: Vec<_> = rest.map(|job| job.data).collect();
        assert_eq!(rest, [1, 0, 10, 11]);
    }

    /// While point data is held back, an event looks at a few requests, not at
    /// all that are queued (IO-14).
    #[test]
    fn the_queue_is_not_scanned_while_it_is_held_back() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        for i in 0..10_000 {
            core.submit(start, host(), ReadKind::Points, Some(i), i);
        }
        let mut looks = 0;
        for _ in 0..100 {
            let held = core.start(start, |_| {
                looks += 1;
                Gate::Hold
            });
            assert!(held.is_none());
        }
        assert!(looks <= 200, "{looks}");
        assert_eq!(core.waiting(), 10_000);
    }

    /// An attempt that was stopped is no answer, no failure and no retry: the
    /// request goes again in its place, the limit stays, and each attempt that
    /// is made is counted as what it is.
    #[test]
    fn a_stopped_attempt_is_made_again() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        core.submit(start, host(), ReadKind::Points, Some(3), "a");
        core.submit(start, host(), ReadKind::Points, Some(4), "b");
        let failed = core.start(start, |_| Gate::Start).unwrap();
        let _ = core.finished(start, failed, Err(Failure::Timeout), || 1.0);
        let limit = core.limit();
        let later = at(start, 200);
        for _ in 0..3 {
            let job = core.start(later, |_| Gate::Start).unwrap();
            assert_eq!((job.data, job.attempts()), ("a", 2));
            core.stopped(later, job);
            assert_eq!((core.in_flight(), core.limit()), (0, limit));
        }
        let counts = core.hosts_at(later)[&host()].points;
        assert_eq!((counts.retries, counts.stopped), (1, 3));
        // One given back unmade takes off no retry that was not counted.
        let job = core.start(later, |_| Gate::Start).unwrap();
        core.release(job);
        assert_eq!(core.hosts_at(later)[&host()].points.retries, 1);
    }

    /// The requests of a reader that goes are withdrawn, wherever they wait,
    /// and one of them in flight is not retried.
    #[test]
    fn the_requests_of_a_reader_that_goes_are_withdrawn() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        let tickets: Vec<_> = (0..5)
            .map(|i| core.submit(start, host(), ReadKind::Points, None, i))
            .collect();
        let failed = core.start(start, |_| Gate::Start).unwrap();
        let flying = core.start(start, |_| Gate::Start).unwrap();
        let _ = core.finished(start, failed, Err(Failure::Timeout), || 1.0);
        let mut gone = core.withdraw_tickets(start, &tickets[..4]);
        gone.sort_unstable();
        assert_eq!((gone, core.waiting()), (vec![0, 2, 3], 1));
        let ended = core.finished(start, flying, Err(Failure::Timeout), || 1.0);
        assert!(matches!(ended, Outcome::Failed { data: 1, .. }));
    }

    /// A retry started whose attempt was never made, the run being cancelled
    /// before a thread took it, is not counted (IO-13); one made is.
    #[test]
    fn a_retry_never_made_is_not_counted() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        core.submit(start, host(), ReadKind::Points, None, ());
        let mut now = start;
        for retries in [0, 1] {
            let job = core.start(now, |_| Gate::Start).unwrap();
            assert_eq!(core.hosts_at(now)[&host()].points.retries, retries);
            let _ = core.finished(now, job, Err(Failure::TransientStatus), || 1.0);
            now += Duration::from_secs(1);
        }
        let job = core.start(now, |_| Gate::Start).unwrap();
        core.release(job);
        assert_eq!(core.hosts_at(now)[&host()].points.retries, 1);
        assert_eq!(core.in_flight(), 0);
        // Nor is a first attempt taken for a retry.
        core.submit(now, host(), ReadKind::Points, None, ());
        let job = core.start(now, |_| Gate::Start).unwrap();
        core.release(job);
        assert_eq!(core.hosts_at(now)[&host()].points.retries, 1);
    }

    /// What makes the end of an interval matter (IO-6): a request that waits
    /// for a place, also at the ceiling, where a slow link must still lower
    /// the limit; not one held back by the bytes not decoded yet
    /// (IO-14), nor one to drop, which no place would help. The scheduler
    /// wakes at the end of such an interval, and the others change nothing.
    #[test]
    fn only_requests_that_wait_for_a_place_make_an_interval_count() {
        let start = Instant::now();
        let settings = SchedulerSettings {
            initial_limit: 4,
            ceiling: 4,
            ..SchedulerSettings::default()
        };
        for (gate, wake, limit) in [
            (Gate::Start, Some(at(start, 1000)), 1),
            (Gate::Hold, None, 4),
            (Gate::Drop, None, 4),
        ] {
            let mut core = core_with(settings.clone(), start);
            for i in 0..5 {
                core.submit(start, host(), ReadKind::Points, None, i);
            }
            // Their headers come at once, and then nothing.
            while let Some(job) = core.start(start, |i| if *i < 4 { Gate::Start } else { gate }) {
                job.flight().unwrap().answered(start);
            }
            assert_eq!((core.in_flight(), core.limit()), (4, 4));
            assert_eq!(core.next_wake(), wake, "{gate:?}");
            core.tick(at(start, 1000));
            assert_eq!(core.limit(), limit, "{gate:?}");
        }
    }

    /// What the rule is shown of an attempt: when it started, the headers of
    /// the object alone, and the bytes after them, not those of a redirect's
    /// page before; one that ended or was never made is not shown.
    #[test]
    fn what_the_rule_sees_of_an_attempt() {
        let start = Instant::now();
        let mut core = core_with(SchedulerSettings::default(), start);
        for i in 0..3 {
            core.submit(start, host(), ReadKind::Points, None, i);
        }
        let first = core.start(start, |_| Gate::Start).unwrap();
        let second = core.start(at(start, 10), |_| Gate::Start).unwrap();
        let third = core.start(at(start, 10), |_| Gate::Start).unwrap();
        let flight = first.flight().unwrap();
        flight.received(500);
        flight.answered(at(start, 20));
        flight.answered(at(start, 30));
        flight.received(7);
        core.tick(at(start, 40));
        let expected = Attempt {
            id: 0,
            started: start,
            body: Some(at(start, 20)),
            bytes: 7,
        };
        assert_eq!(core.shown[0], expected);
        assert_eq!(
            (core.shown[1].id, core.shown[1].started),
            (1, at(start, 10))
        );
        assert_eq!(core.shown.len(), 3);
        core.release(third);
        let _ = core.finished(at(start, 50), first, Ok(()), || 1.0);
        core.tick(at(start, 60));
        assert_eq!(core.shown.len(), 1);
        // A retry is another attempt.
        let failed = core.finished(at(start, 60), second, Err(Failure::Timeout), || 1.0);
        assert!(matches!(failed, Outcome::Retry(_)));
        let again = core.start(at(start, 1000), |_| Gate::Start).unwrap();
        let shown = again.flight().unwrap().shown();
        assert_eq!(
            (shown.id, shown.started, shown.bytes),
            (3, at(start, 1000), 0)
        );
    }
}
