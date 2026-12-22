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
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::limit::Limit;
use super::retry::backoff;
use crate::batch::ReadKind;
use crate::counters::Counts;
use crate::error::Failure;
use crate::settings::SchedulerSettings;

/// A job of the queue, or in flight.
#[derive(Debug)]
pub(crate) struct Job<J> {
    pub(crate) data: J,
    host: Arc<str>,
    kind: ReadKind,
    /// Its place in the order of need: the order of submission.
    seq: u64,
    /// Attempts made so far.
    attempts: u32,
    /// Since when it waits, when it does.
    since: Instant,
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
}

/// What follows the end of an attempt.
#[derive(Debug)]
pub(crate) enum Outcome<J> {
    /// The request succeeded.
    Done(J),
    /// The request failed for good: a final failure, a transient one after
    /// the last retry, or any failure once the scheduler is cancelled.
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
    limit: Limit,
    retries: u32,
    backoff: Duration,
    max_backoff: Duration,
    /// Jobs that may start, in their order of need.
    ready: BTreeMap<u64, Job<J>>,
    /// Jobs that wait out a back-off, by the end of their wait.
    backoff_queue: BTreeMap<(Instant, u64), Job<J>>,
    in_flight: usize,
    next_seq: u64,
    hosts: BTreeMap<Arc<str>, Kinds>,
    cancelled: bool,
}

impl<J> Core<J> {
    /// A scheduler whose run starts at `now`.
    pub(crate) fn new(settings: &SchedulerSettings, now: Instant) -> Self {
        Self {
            limit: Limit::new(settings, now),
            retries: settings.retries,
            backoff: settings.backoff,
            max_backoff: settings.max_backoff,
            ready: BTreeMap::new(),
            backoff_queue: BTreeMap::new(),
            in_flight: 0,
            next_seq: 0,
            hosts: BTreeMap::new(),
            cancelled: false,
        }
    }

    /// Queues a request for `host`, of `kind`, behind those queued before.
    pub(crate) fn submit(&mut self, now: Instant, host: Arc<str>, kind: ReadKind, data: J) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.ready.insert(
            seq,
            Job {
                data,
                host,
                kind,
                seq,
                attempts: 0,
                since: now,
            },
        );
    }

    /// Closes the intervals of IO-6 that ended by `now` and queues the
    /// retries whose wait is over. Returns whether a request may now start
    /// that could not before, or the limit changed.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.limit.tick(now);
        while let Some(entry) = self.backoff_queue.first_entry() {
            if entry.key().0 > now {
                break;
            }
            let job = entry.remove();
            self.ready.insert(job.seq, job);
            changed = true;
        }
        changed
    }

    /// The next request to start at `now`, when the limit allows one more in
    /// flight: the first in the order of need that `wanted` keeps. Those it
    /// does not keep, whose reads nobody waits for any more, are dropped.
    pub(crate) fn start(&mut self, now: Instant, wanted: impl Fn(&J) -> bool) -> Option<Job<J>> {
        self.tick(now);
        while !self.cancelled && self.in_flight < self.limit.get() {
            let mut job = self.ready.pop_first()?.1;
            if !wanted(&job.data) {
                continue;
            }
            let counts = self.counts(&job.host, job.kind);
            counts.waiting += now.saturating_duration_since(job.since);
            if job.attempts > 0 {
                counts.retries += 1;
            }
            job.attempts += 1;
            self.in_flight += 1;
            return Some(job);
        }
        None
    }

    /// Gives back a job started whose attempt was never made: it is no
    /// longer in flight, and is not counted again.
    pub(crate) fn release(&mut self, job: Job<J>) -> J {
        self.in_flight -= 1;
        job.data
    }

    /// A request of `host` is sent: an attempt, or a redirect followed.
    pub(crate) fn sent(&mut self, host: &Arc<str>, kind: ReadKind) {
        self.counts(host, kind).requests += 1;
    }

    /// `bytes` of a body of `host` arrived at `now`. Returns whether the
    /// limit changed.
    pub(crate) fn received(
        &mut self,
        now: Instant,
        host: &Arc<str>,
        kind: ReadKind,
        bytes: u64,
    ) -> bool {
        self.counts(host, kind).bytes += bytes;
        self.limit.received(now, bytes)
    }

    /// A read of point data of `host` whose bytes the run had received
    /// before.
    pub(crate) fn refetched(&mut self, host: &Arc<str>, kind: ReadKind) {
        self.counts(host, kind).refetched += 1;
    }

    /// The attempt of `job` ended at `now`. A throttling answer, a timeout
    /// or a lost connection halves the limit (IO-6); a transient failure is
    /// retried while retries are left (IO-9), after a wait whose jitter
    /// `jitter` draws, and only then.
    pub(crate) fn finished(
        &mut self,
        now: Instant,
        mut job: Job<J>,
        result: Result<(), Failure>,
        jitter: impl FnOnce() -> f64,
    ) -> Outcome<J> {
        self.in_flight -= 1;
        let failure = match result {
            Ok(()) => return Outcome::Done(job.data),
            Err(failure) => failure,
        };
        if failure == Failure::Throttled {
            self.counts(&job.host, job.kind).throttled += 1;
        }
        if matches!(
            failure,
            Failure::Throttled | Failure::Timeout | Failure::ConnectionLost
        ) {
            self.limit.halve(now);
        }
        let retried = job.attempts - 1;
        if self.cancelled || !failure.is_transient() || retried >= self.retries {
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
        self.backoff_queue.insert((until, job.seq), job);
        Outcome::Retry(wait)
    }

    /// Stops the scheduler for good: no request starts or is retried any
    /// more. Returns the data of the requests that were waiting.
    pub(crate) fn cancel(&mut self) -> Vec<J> {
        self.cancelled = true;
        self.take_waiting()
    }

    /// Removes the requests that wait, queued or for a retry, and returns
    /// their data.
    pub(crate) fn take_waiting(&mut self) -> Vec<J> {
        let ready = std::mem::take(&mut self.ready).into_values();
        let waiting = std::mem::take(&mut self.backoff_queue).into_values();
        ready.chain(waiting).map(|job| job.data).collect()
    }

    /// When the first retry that waits is due.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.backoff_queue.keys().next().map(|(until, _)| *until)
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
            .saturating_sub(self.in_flight)
            .min(self.ready.len())
    }

    /// Whether retries wait out a back-off while the limit leaves room for
    /// them: something must look at the clock when they are due.
    pub(crate) fn retries_due_later(&self) -> bool {
        !self.cancelled && !self.backoff_queue.is_empty() && self.in_flight < self.limit.get()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn limit(&self) -> usize {
        self.limit.get()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Requests that wait: queued, or for a retry.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn waiting(&self) -> usize {
        self.ready.len() + self.backoff_queue.len()
    }

    /// The counters of each host.
    pub(crate) fn hosts(&self) -> &BTreeMap<Arc<str>, Kinds> {
        &self.hosts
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

    /// No more requests start than the limit, in the order they came.
    #[test]
    fn the_limit_bounds_the_requests_in_flight() {
        let start = Instant::now();
        let mut core = Core::new(&SchedulerSettings::default(), start);
        for i in 0..20 {
            core.submit(start, host(), ReadKind::Points, i);
        }
        let started: Vec<_> = std::iter::from_fn(|| core.start(start, |_| true))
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
        let mut core = Core::new(&settings, start);
        core.submit(start, host(), ReadKind::Points, "a");
        core.submit(start, host(), ReadKind::Points, "b");
        let a = core.start(start, |_| true).unwrap();
        let outcome = core.finished(at(start, 10), a, Err(Failure::TransientStatus), || 1.0);
        assert!(matches!(outcome, Outcome::Retry(wait) if wait == Duration::from_millis(200)));
        assert_eq!(core.deadlines(), [at(start, 210)]);
        // Before the wait ends, b starts.
        let b = core.start(at(start, 20), |_| true).unwrap();
        assert_eq!(b.data, "b");
        assert!(matches!(
            core.finished(at(start, 30), b, Err(Failure::Final), || 1.0),
            Outcome::Failed {
                data: "b",
                attempts: 1
            }
        ));
        assert!(core.start(at(start, 209), |_| true).is_none());
        let a = core.start(at(start, 210), |_| true).unwrap();
        assert_eq!((a.data, a.attempts()), ("a", 2));
    }

    /// Five retries, then the failure stands, with six attempts made; each
    /// wait is that of its retry.
    #[test]
    fn the_last_retry() {
        let start = Instant::now();
        let mut core = Core::new(&SchedulerSettings::default(), start);
        core.submit(start, host(), ReadKind::Points, ());
        let mut now = start;
        let mut waits = Vec::new();
        loop {
            let job = core.start(now, |_| true).unwrap();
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
        let counts = core.hosts()[&host()].points;
        assert_eq!(counts.retries, 5);
        assert_eq!(counts.throttled, 6);
        assert_eq!(counts.waiting, Duration::from_millis(9300));
    }

    /// Which failures halve the limit: throttling, timeouts and lost
    /// connections; not a failed connection, another transient status, a
    /// missing object or a final failure.
    #[test]
    fn which_failures_halve_the_limit() {
        let cases = [
            (Failure::Throttled, 4),
            (Failure::Timeout, 4),
            (Failure::ConnectionLost, 4),
            (Failure::ConnectFailed, 8),
            (Failure::TransientStatus, 8),
            (Failure::NotFound, 8),
            (Failure::Final, 8),
        ];
        for (failure, limit) in cases {
            let start = Instant::now();
            let mut core = Core::new(&SchedulerSettings::default(), start);
            core.submit(start, host(), ReadKind::Points, ());
            let job = core.start(start, |_| true).unwrap();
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
        let mut core = Core::new(&settings, start);
        let other: Arc<str> = Arc::from("other.example:80");
        core.submit(start, host(), ReadKind::Metadata, 0);
        core.submit(start, Arc::clone(&other), ReadKind::Points, 1);
        let first = core.start(start, |_| true).unwrap();
        core.sent(first.host(), first.kind());
        core.received(at(start, 100), first.host(), first.kind(), 50);
        assert!(matches!(
            core.finished(at(start, 300), first, Ok(()), || 1.0),
            Outcome::Done(0)
        ));
        let second = core.start(at(start, 300), |_| true).unwrap();
        core.sent(second.host(), second.kind());
        let _ = core.finished(at(start, 400), second, Err(Failure::ConnectFailed), || 0.5);
        let retry = core.start(at(start, 500), |_| true).unwrap();
        core.sent(retry.host(), retry.kind());
        let _ = core.finished(at(start, 600), retry, Ok(()), || 1.0);
        let hosts = core.hosts();
        let metadata = hosts[&host()].metadata;
        assert_eq!((metadata.requests, metadata.bytes), (1, 50));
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
        let mut core = Core::new(&SchedulerSettings::default(), start);
        for i in 0..4 {
            core.submit(start, host(), ReadKind::Points, i);
        }
        let started: Vec<_> = std::iter::from_fn(|| core.start(start, |i| i % 2 == 1))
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
        let mut core = Core::new(&SchedulerSettings::default(), start);
        for i in 0..10 {
            core.submit(start, host(), ReadKind::Points, i);
        }
        let first = core.start(start, |_| true).unwrap();
        let second = core.start(start, |_| true).unwrap();
        let _ = core.finished(start, first, Err(Failure::Timeout), || 1.0);
        let mut dropped = core.cancel();
        dropped.sort_unstable();
        assert_eq!(dropped, (0..10).filter(|&i| i != 1).collect::<Vec<_>>());
        assert!(core.start(at(start, 10_000), |_| true).is_none());
        assert!(matches!(
            core.finished(start, second, Err(Failure::Timeout), || 1.0),
            Outcome::Failed { data: 1, .. }
        ));
        assert_eq!(core.startable(), 0);
    }
}
