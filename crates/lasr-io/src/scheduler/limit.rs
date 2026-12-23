//! The limit of requests in flight (IO-6, D80, D81), as a state that is
//! given the time of each event and never reads a clock.
//!
//! The rule looks at the attempts themselves, not at the bytes of all: how
//! long each waited for its headers, and what each body receives. The
//! measure is a **share**, the rate that each request is to keep: the
//! minimum rate of D33, under which a body is cut, times a margin. The limit
//! moves at the end of an interval in which requests waited for a place, and
//! of no other:
//!
//! - it is **raised** by half on a proof that the last raise that let
//!   requests start did no harm: a request started since then was answered in full, or its body has flowed
//!   for an interval; its headers came within half their timeout; and its
//!   body received a little more than its share ([`PROOF`]). Not while many
//!   requests fail, nor while a quarter of those the limit allows are bodies
//!   under their share, nor less than the hold after failures halved it;
//! - it is **taken down** to the sum of what the requests in flight receive,
//!   in shares, when that is clearly less than the limit: the link is then
//!   too slow for so many;
//! - a raise after which many requests fail, though not so many that the
//!   limit is halved, is **taken back**, and the limit held.
//!
//! Failures **halve** it, at most once in an interval, when they are many
//! among the requests that ended lately: one refusal among hundreds of
//! answers says nothing of the server (D80).
//!
//! An interval is closed by the first event at or after its end: an event
//! carries its own time, the limit is consulted only at events, and the
//! scheduler wakes at the end of each interval in which requests waited.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use crate::error::Failure;
use crate::settings::HttpSettings;

/// A rule that sets the limit of requests in flight: the one of IO-6
/// ([`Limit`]) in the product, others in the tests that compare them. It is
/// given the time of each event and never reads a clock. A panic in one
/// cancels the run, and its message reaches the user (D130): it holds no URL.
pub(crate) trait Rule: Send + std::fmt::Debug {
    /// The number of requests that may be in flight.
    fn get(&self) -> usize;
    /// When the interval open now ends; `None` when the limit never moves at
    /// the end of an interval.
    fn next_end(&self) -> Option<Instant>;
    /// Requests waited for a place under the limit in the interval open
    /// now.
    fn waited(&mut self);
    /// Whether they did: what makes the end of the interval matter.
    fn has_waited(&self) -> bool;
    /// The attempts in flight at `now`, in the order they started: told
    /// before each call of `tick` and of `ended`.
    fn show(&mut self, now: Instant, in_flight: &[Attempt]);
    /// Closes the intervals that ended by `now`. Returns whether the limit
    /// changed.
    fn tick(&mut self, now: Instant) -> bool;
    /// An attempt ended at `now`, after the intervals that ended by then
    /// were closed: with its bytes, or with a failure.
    fn ended(&mut self, now: Instant, attempt: &Attempt, failure: Option<Failure>);
}

/// An attempt in flight, as a rule sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attempt {
    /// Later attempts have higher numbers.
    pub(crate) id: u64,
    pub(crate) started: Instant,
    /// When the headers of the answer that gives the object had arrived: not
    /// those of a redirect on the way, nor of an error page.
    pub(crate) body: Option<Instant>,
    /// The bytes of the object received so far.
    pub(crate) bytes: u64,
}

/// What the body of a request must receive, in shares, to prove that a raise
/// did no harm: a little more than what keeps the limit where it is.
const PROOF: f64 = 1.1;

/// What less than this part of a share, or of the limit, is clearly less.
const CLEARLY: f64 = 0.95;

/// Over which time the rate of a body is measured, once it has flowed for
/// that long; over an interval, when that is longer.
const RATE_OVER: Duration = Duration::from_secs(5);

/// Among the requests that ended in how many intervals failures are counted.
const FAILURES_OVER: u32 = 3;

/// The limit of requests in flight of IO-6 and what moves it.
#[derive(Debug)]
pub(crate) struct Limit {
    value: usize,
    ceiling: usize,
    interval: Duration,
    /// [`RATE_OVER`], or the interval when it is longer: a body measured for
    /// less than an interval counts in full.
    rate_over: Duration,
    growth_percent: u32,
    failure_percent: u32,
    hold: Duration,
    /// The bytes per second of a share; 0 when no body is cut, and none is
    /// then too slow.
    share: f64,
    /// Half the timeout of the headers.
    prompt: Duration,
    /// The attempts in flight, as last shown, and when.
    now: Instant,
    in_flight: Vec<Attempt>,
    /// What the body of each had received at some times of the last seconds,
    /// the oldest first.
    samples: BTreeMap<u64, VecDeque<(Instant, u64)>>,
    /// The start of the interval open now, and what happened in it: whether
    /// requests waited for a place, whether failures halved the limit, how
    /// many requests ended and how many of them failed, and whether one that
    /// ended is a proof.
    start: Instant,
    waited: bool,
    halved: bool,
    ended: u64,
    failed: u64,
    proven: bool,
    /// The requests that ended lately, and whether each failed; how many did.
    recent: VecDeque<(Instant, bool)>,
    recent_failed: u64,
    /// From when the limit is held.
    held_from: Option<Instant>,
    /// When a raise last let requests start; and from what the limit was
    /// last raised, until that raise is taken back.
    raised: Option<Instant>,
    raised_from: Option<usize>,
}

impl Limit {
    /// The limit at the start of a run, `now`, whose first interval starts.
    pub(crate) fn new(http: &HttpSettings, now: Instant) -> Self {
        let settings = &http.scheduler;
        let ceiling = settings.ceiling();
        Self {
            value: settings.initial_limit.clamp(1, ceiling),
            ceiling,
            interval: settings.interval,
            rate_over: settings.interval.max(RATE_OVER),
            growth_percent: settings.growth_percent.max(100),
            failure_percent: settings.failure_percent,
            hold: settings.hold_after_halving,
            share: http.cut_rate() as f64 * f64::from(settings.rate_margin_percent) / 100.0,
            prompt: http.headers_timeout / 2,
            now,
            in_flight: Vec::new(),
            samples: BTreeMap::new(),
            start: now,
            waited: false,
            halved: false,
            ended: 0,
            failed: 0,
            proven: false,
            recent: VecDeque::new(),
            recent_failed: 0,
            held_from: None,
            raised: None,
            raised_from: None,
        }
    }

    /// The end, at `end`, of an interval in which requests waited.
    fn close(&mut self, end: Instant) {
        let before = self.value;
        let held = self.halved
            || self
                .held_from
                .is_some_and(|from| end.saturating_duration_since(from) < self.hold);
        let failing = self.many(self.failed, self.ended);
        let proven = !failing && self.is_proven() && !self.is_starved();
        let most = if proven { self.most() } else { 1.0 };
        // Requests waited, so the limit was full: those that ended since then
        // leave places that count in full.
        let free = before.saturating_sub(self.in_flight.len());
        let received = self.in_flight.iter().map(|a| self.shares(a).min(most));
        let sum = received.sum::<f64>() + free as f64 * most;
        let fed = if sum >= CLEARLY * before as f64 {
            (sum.ceil() as usize).max(before)
        } else {
            sum as usize
        };
        // Without a proof too the sum may be higher than the limit: more
        // bodies than it allows are in flight after it fell.
        let highest = if proven && !held {
            self.grown()
        } else {
            before
        };
        self.value = fed.clamp(1, highest);
        if self.value > before {
            // A raise that lets no request start, as many being in flight,
            // asks for no new proof: nothing started that could give one.
            if self.in_flight.len() < self.value {
                self.raised = Some(end);
            }
            self.raised_from = Some(before);
        } else if failing
            && !held
            && let Some(from) = self.raised_from.take()
        {
            self.value = self.value.min(from);
            self.held_from = Some(end);
        }
    }

    /// What a request in flight receives, in shares, [`Limit::most`] at most:
    /// the rate of its body over the last seconds. One that waits for its
    /// headers or whose body is younger than an interval counts in full.
    fn shares(&self, attempt: &Attempt) -> f64 {
        let Some(body) = attempt.body.filter(|_| self.share > 0.0) else {
            return self.most();
        };
        let old = self.samples.get(&attempt.id).and_then(|samples| {
            let old = |at: &Instant| self.now.saturating_duration_since(*at) >= self.rate_over;
            samples.iter().rev().find(|(at, _)| old(at)).copied()
        });
        let (from, before) = old.unwrap_or((body, 0));
        let flowed = self.now.saturating_duration_since(from);
        if flowed < self.interval {
            return self.most();
        }
        let rate = attempt.bytes.saturating_sub(before) as f64 / flowed.as_secs_f64();
        (rate / self.share).min(self.most())
    }

    /// The most that a request counts for: the factor of a raise.
    fn most(&self) -> f64 {
        f64::from(self.growth_percent) / 100.0
    }

    /// Whether the rate of a body can be told: it flowed for an interval.
    fn is_measured(&self, attempt: &Attempt) -> bool {
        attempt
            .body
            .is_some_and(|body| self.now.saturating_duration_since(body) >= self.interval)
    }

    /// Whether an attempt shows that the last raise did no harm.
    fn proves(&self, attempt: &Attempt) -> bool {
        Some(attempt.started) >= self.raised
            && attempt
                .body
                .is_some_and(|body| body.saturating_duration_since(attempt.started) <= self.prompt)
            && self.shares(attempt) >= PROOF.min(self.most())
    }

    fn is_proven(&self) -> bool {
        let mut in_flight = self.in_flight.iter();
        self.proven || in_flight.any(|a| self.is_measured(a) && self.proves(a))
    }

    /// Whether a quarter of the requests that the limit allows are bodies
    /// that receive clearly less than their share.
    fn is_starved(&self) -> bool {
        let in_flight = self.in_flight.iter();
        let starved = in_flight.filter(|a| self.is_measured(a) && self.shares(a) < CLEARLY);
        4 * starved.count() >= self.value
    }

    /// Whether so many of the requests that ended failed that it is not
    /// chance.
    fn many(&self, failed: u64, ended: u64) -> bool {
        u128::from(failed) * 100 > u128::from(self.failure_percent) * u128::from(ended)
    }

    /// The limit raised: its growth percentage of itself, rounded up, at most
    /// the ceiling.
    fn grown(&self) -> usize {
        let grown = (self.value as u128 * u128::from(self.growth_percent)).div_ceil(100);
        usize::try_from(grown)
            .unwrap_or(usize::MAX)
            .clamp(self.value, self.ceiling)
    }

    /// Forgets the requests that ended before the last intervals.
    fn forget(&mut self, now: Instant) {
        let over = self.interval.saturating_mul(FAILURES_OVER);
        while let Some((at, failed)) = self.recent.front()
            && now.saturating_duration_since(*at) > over
        {
            self.recent_failed -= u64::from(*failed);
            self.recent.pop_front();
        }
    }
}

impl Rule for Limit {
    fn get(&self) -> usize {
        self.value
    }

    fn next_end(&self) -> Option<Instant> {
        if self.interval.is_zero() {
            return None;
        }
        self.start.checked_add(self.interval)
    }

    fn waited(&mut self) {
        self.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.waited
    }

    fn show(&mut self, now: Instant, in_flight: &[Attempt]) {
        self.now = now;
        self.in_flight.clear();
        self.in_flight.extend_from_slice(in_flight);
        self.samples
            .retain(|id, _| in_flight.binary_search_by_key(id, |a| a.id).is_ok());
        for attempt in in_flight.iter().filter(|a| a.body.is_some()) {
            let samples = self.samples.entry(attempt.id).or_default();
            let age = |at: Instant| now.saturating_duration_since(at);
            if samples
                .back()
                .is_none_or(|(at, _)| age(*at) >= self.interval / 2)
            {
                samples.push_back((now, attempt.bytes));
                while samples.len() > 2 && age(samples[1].0) >= self.rate_over {
                    samples.pop_front();
                }
            }
        }
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Some(end) = self.next_end().filter(|end| now >= *end) else {
            return false;
        };
        let before = self.value;
        if self.waited {
            self.close(end);
        }
        self.waited = false;
        self.halved = false;
        self.ended = 0;
        self.failed = 0;
        self.proven = false;
        // Nothing is known of the intervals from here to the one open at
        // `now`: they saw no event, so no request waited in them as far as
        // the rule can say, and they change nothing.
        let behind = now.saturating_duration_since(end).as_nanos() / self.interval.as_nanos();
        let skipped = u64::try_from(self.interval.as_nanos() * behind).unwrap_or(0);
        self.start = end
            .checked_add(Duration::from_nanos(skipped))
            .unwrap_or(end);
        self.value != before
    }

    /// A failure that comes with many halves the limit, to no less than 1,
    /// unless one did in the interval open now: the answers of requests sent
    /// together tell one state of the server. Each holds the limit from its
    /// own time. Without intervals each failure halves it, but for those
    /// among many answers of the same instant.
    fn ended(&mut self, now: Instant, attempt: &Attempt, failure: Option<Failure>) {
        let failed = failure.is_some_and(Failure::is_transient);
        self.ended += 1;
        self.failed += u64::from(failed);
        self.proven |= failure.is_none() && self.proves(attempt);
        self.recent.push_back((now, failed));
        self.recent_failed += u64::from(failed);
        self.forget(now);
        if failed && self.many(self.recent_failed, self.recent.len() as u64) {
            if !self.halved {
                self.value = (self.value / 2).max(1);
            }
            self.halved = !self.interval.is_zero();
            self.held_from = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SchedulerSettings;

    const KIB: u64 = 1 << 10;

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    fn with(scheduler: SchedulerSettings, start: Instant) -> Limit {
        let http = HttpSettings {
            scheduler,
            ..HttpSettings::default()
        };
        Limit::new(&http, start)
    }

    /// A limit that starts at `initial`.
    fn limit_from(initial: usize, start: Instant) -> Limit {
        let settings = SchedulerSettings {
            initial_limit: initial,
            ..SchedulerSettings::default()
        };
        with(settings, start)
    }

    /// An attempt with this number that started at `started`, whose headers
    /// came at `body`, in milliseconds.
    fn attempt(start: Instant, id: u64, started: u64, body: Option<u64>, bytes: u64) -> Attempt {
        Attempt {
            id,
            started: at(start, started),
            body: body.map(|body| at(start, body)),
            bytes,
        }
    }

    /// The limit after the interval that ends at `end`, in milliseconds, in
    /// which requests waited, these being in flight.
    fn close(limit: &mut Limit, start: Instant, end: u64, in_flight: &[Attempt]) -> usize {
        limit.waited();
        limit.show(at(start, end), in_flight);
        limit.tick(at(start, end));
        limit.get()
    }

    /// An interval that ends at `end`, in which a request started at its
    /// start was answered in full: a proof.
    fn answered(limit: &mut Limit, start: Instant, end: u64) -> usize {
        let now = at(start, end - 100);
        let small = attempt(start, end, end - 1000, Some(end - 500), 375);
        limit.show(now, &[small]);
        limit.tick(now);
        limit.ended(now, &small, None);
        close(limit, start, end, &[])
    }

    /// `count` requests that ended at `millis` with `failure`.
    fn end(limit: &mut Limit, start: Instant, millis: u64, count: usize, failure: Option<Failure>) {
        let now = at(start, millis);
        for _ in 0..count {
            // Without headers, so that none is a proof.
            let ended = attempt(start, millis, millis, None, 0);
            limit.show(now, &[ended]);
            limit.tick(now);
            limit.ended(now, &ended, failure);
        }
    }

    /// The numbers of IO-6: a share of 2 KiB/s, and headers within 15 s.
    #[test]
    fn the_defaults_are_those_of_io6() {
        let limit = limit_from(8, Instant::now());
        assert_eq!((limit.get(), limit.ceiling), (8, 64));
        assert_eq!(limit.interval, Duration::from_secs(1));
        assert_eq!((limit.growth_percent, limit.failure_percent), (150, 5));
        assert_eq!(limit.hold, Duration::from_secs(5));
        assert_eq!(limit.prompt, Duration::from_secs(15));
        assert!((limit.share - 2048.0).abs() < 1e-9);
    }

    /// While each raise is proven harmless, the next one follows at once:
    /// `ceil(1.5 x limit)` at each end, up to the ceiling. How much arrives
    /// does not matter: 375 bytes for each request are enough.
    #[test]
    fn the_limit_grows_by_half_on_each_proof() {
        let start = Instant::now();
        let mut limit = limit_from(8, start);
        let seen: Vec<_> = (1..=8)
            .map(|second| answered(&mut limit, start, second * 1000))
            .collect();
        assert_eq!(seen, [12, 18, 27, 41, 62, 64, 64, 64]);
        let mut limit = limit_from(1, start);
        let seen: Vec<_> = (1..=4)
            .map(|second| answered(&mut limit, start, second * 1000))
            .collect();
        assert_eq!(seen, [2, 3, 5, 8]);
    }

    /// An interval in which no request waited changes nothing, whatever ended
    /// in it: a proof in it does not count later either.
    #[test]
    fn an_interval_without_demand_changes_nothing() {
        let start = Instant::now();
        let mut limit = limit_from(8, start);
        let small = attempt(start, 1, 0, Some(300), 375);
        limit.show(at(start, 400), &[small]);
        limit.ended(at(start, 400), &small, None);
        // Ten hours later, all places being taken by requests that wait for
        // their headers.
        limit.show(at(start, 36_000_000), &[]);
        limit.tick(at(start, 36_000_000));
        assert_eq!(limit.get(), 8);
        let waiting: Vec<_> = (2..10)
            .map(|id| attempt(start, id, 36_000_000, None, 0))
            .collect();
        assert_eq!(close(&mut limit, start, 36_001_000, &waiting), 8);
    }

    /// Nothing is raised without a proof: not while every request waits for
    /// its headers, nor for one that started before the last raise.
    #[test]
    fn a_raise_waits_for_a_request_started_after_the_last() {
        let start = Instant::now();
        let mut limit = limit_from(8, start);
        assert_eq!(answered(&mut limit, start, 1000), 12);
        let old = attempt(start, 1, 900, Some(1200), 375);
        limit.show(at(start, 1500), &[old]);
        limit.ended(at(start, 1500), &old, None);
        assert_eq!(close(&mut limit, start, 2000, &[]), 12);
        // Exactly at the raise counts as after it.
        let new = attempt(start, 2, 1000, Some(2200), 375);
        limit.show(at(start, 2500), &[new]);
        limit.ended(at(start, 2500), &new, None);
        assert_eq!(close(&mut limit, start, 3000, &[]), 18);
    }

    /// More requests than the limit are in flight after it fell: that they
    /// receive their shares raises nothing, only a proof does.
    #[test]
    fn what_is_in_flight_above_the_limit_raises_nothing() {
        let start = Instant::now();
        let mut limit = limit_from(16, start);
        assert_eq!(answered(&mut limit, start, 1000), 24);
        end(&mut limit, start, 1500, 1, Some(Failure::Throttled));
        assert_eq!(limit.get(), 12);
        let old: Vec<_> = (0..16)
            .map(|id| attempt(start, id, 0, Some(0), 1 << 20))
            .collect();
        assert_eq!(close(&mut limit, start, 9000, &old), 12);
        let mut new = old.clone();
        new.push(attempt(start, 16, 1000, Some(1100), 1 << 20));
        assert_eq!(close(&mut limit, start, 10_000, &new), 18);
    }

    /// After a link stopped, the limit is 1 with 16 bodies in flight. When they
    /// flow again one proof raises it step by step until requests start; the
    /// raise after that needs one of those.
    #[test]
    fn a_raise_that_starts_nothing_asks_for_no_new_proof() {
        let start = Instant::now();
        let mut limit = limit_from(16, start);
        let bodies = |bytes: u64| -> Vec<_> {
            (0..16)
                .map(|id| attempt(start, id, 0, Some(0), bytes))
                .collect()
        };
        let mut seen = Vec::new();
        for second in 1..=14 {
            // Nothing arrives for 6 s, then a MiB a second.
            let bytes = (second.max(6) - 6) << 20;
            seen.push(close(&mut limit, start, second * 1000, &bodies(bytes)));
        }
        assert_eq!(seen, [1, 1, 1, 1, 1, 1, 2, 3, 5, 8, 12, 18, 18, 18]);
        let mut new = bodies(9 << 20);
        new.push(attempt(start, 16, 12_000, Some(12_100), 1 << 20));
        assert_eq!(close(&mut limit, start, 15_000, &new), 27);
    }

    /// Exactly as many in flight as the new limit let none start either: the
    /// raise to 12 with 12 in flight asks for no new proof, and that to 18,
    /// which lets six start, does.
    #[test]
    fn a_raise_to_what_is_in_flight_asks_for_no_new_proof() {
        let start = Instant::now();
        let mut limit = limit_from(12, start);
        let mut seen = Vec::new();
        for second in 1..=13 {
            // Nothing arrives for 6 s, then a MiB a second.
            let bytes = (second.max(6) - 6) << 20;
            let bodies: Vec<_> = (0..12)
                .map(|id| attempt(start, id, 0, Some(0), bytes))
                .collect();
            seen.push(close(&mut limit, start, second * 1000, &bodies));
        }
        assert_eq!(seen, [1, 1, 1, 1, 1, 1, 2, 3, 5, 8, 12, 18, 18]);
    }

    /// What a proof is: a request that ended with its bytes, or whose body has
    /// flowed for an interval; its headers within 15 s; 1.1 shares or more. An
    /// error page is none, nor a missing object.
    #[test]
    fn what_proves_a_raise_harmless() {
        let start = Instant::now();
        let ends = |headers: u64, bytes: u64, failure: Option<Failure>| {
            let mut limit = limit_from(8, start);
            let took = headers + 1000;
            let ended = attempt(start, 1, 0, Some(headers), bytes);
            limit.show(at(start, took), &[ended]);
            limit.tick(at(start, took));
            limit.ended(at(start, took), &ended, failure);
            close(&mut limit, start, took.next_multiple_of(1000) + 1000, &[])
        };
        // 1.1 shares are 2252.8 bytes a second.
        assert_eq!(ends(300, 2253, None), 12);
        assert_eq!(ends(300, 2252, None), 8);
        assert_eq!(ends(15_000, 9000, None), 12);
        assert_eq!(ends(15_001, 9000, None), 8);
        assert_eq!(ends(300, 9000, Some(Failure::NotFound)), 8);
        // In flight: no proof before its body has flowed for an interval.
        for (body, bytes, limit) in [(0, 2253, 12), (0, 2252, 8), (1, 9000, 8)] {
            let flowing = attempt(start, 1, 0, Some(body), bytes);
            let seen = close(&mut limit_from(8, start), start, 1000, &[flowing]);
            assert_eq!(seen, limit, "{body} {bytes}");
        }
        assert_eq!(end_without_headers(start), 8);
    }

    /// A request that ended with its bytes and no headers of an object, as a
    /// range past the end that a 416 answers.
    fn end_without_headers(start: Instant) -> usize {
        let mut limit = limit_from(8, start);
        end(&mut limit, start, 500, 1, None);
        close(&mut limit, start, 1000, &[])
    }

    /// The limit falls to the sum of what the bodies receive in shares, when
    /// that is less than 95 % of it: 8 bodies of 0.6 shares are 4 requests of
    /// one share and more, 0.96 shares leave it. A body counts 1.5 shares at
    /// most, and only with a proof; one that waits for its headers counts in
    /// full. It is 1 at least, and falls also in a hold.
    #[test]
    fn the_limit_falls_to_what_the_link_feeds() {
        let start = Instant::now();
        let fed = |shares: &[f64], headers: usize| {
            let mut limit = limit_from(8, start);
            let mut in_flight: Vec<_> = shares
                .iter()
                .enumerate()
                .map(|(id, share)| attempt(start, id as u64, 0, Some(0), (share * 2048.0) as u64))
                .collect();
            for id in 0..headers {
                in_flight.push(attempt(start, 100 + id as u64, 0, None, 0));
            }
            close(&mut limit, start, 1000, &in_flight)
        };
        assert_eq!(fed(&[0.6; 8], 0), 4);
        assert_eq!(fed(&[0.96; 8], 0), 8);
        // 64 x 0.97 is 62.1: fed enough, and the limit does not drift down.
        let mut full = limit_from(64, start);
        let bodies: Vec<_> = (0..64)
            .map(|id| attempt(start, id, 0, Some(0), 1987))
            .collect();
        assert_eq!(close(&mut full, start, 1000, &bodies), 64);
        // A raise is to the sum too: 8 x 1.2, rounded up.
        assert_eq!(fed(&[1.2; 8], 0), 10);
        assert_eq!(fed(&[0.0; 8], 0), 1);
        // 4 of no share and 4 in full.
        assert_eq!(fed(&[0.0; 4], 4), 4);
        // A quarter of the limit starved: no proof, and what flows well counts
        // once, 6 + 2 x 0.5.
        assert_eq!(fed(&[3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 0.5, 0.5], 0), 7);
        // Fewer than a quarter: 7 x 1.5 + 0.5, and it is raised to 11.
        assert_eq!(fed(&[3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 0.5], 0), 11);
        // In a hold.
        let mut held = limit_from(16, start);
        end(&mut held, start, 500, 1, Some(Failure::Throttled));
        assert_eq!(held.get(), 8);
        let slow: Vec<_> = (0..8)
            .map(|id| attempt(start, id, 0, Some(0), 1024))
            .collect();
        assert_eq!(close(&mut held, start, 1000, &slow), 4);
    }

    /// The rate of a body is that of its last 5 s, not of its whole time: one
    /// that received much and then nothing counts for nothing 5 s later, and
    /// a gap of a second takes nothing down.
    #[test]
    fn a_rate_is_that_of_the_last_five_seconds() {
        let start = Instant::now();
        let mut limit = limit_from(4, start);
        let mut seen = Vec::new();
        for second in 1..=12 {
            // 100 KiB in the first second, then nothing. A share for 5 s is
            // 10 KiB.
            let bodies: Vec<_> = (0..4)
                .map(|id| attempt(start, id, 0, Some(0), 100 * KIB))
                .collect();
            // Between two ends too, as other events come.
            limit.show(at(start, second * 1000 - 500), &bodies);
            seen.push(close(&mut limit, start, second * 1000, &bodies));
        }
        // Raised once. From 5.5 s on the sample of 0.5 s is 5 s old, and
        // nothing came since then: only the two free places count, then none.
        assert_eq!(seen, [6, 6, 6, 6, 6, 2, 1, 1, 1, 1, 1, 1]);
    }

    /// What a body received is noted twice in an interval, so that its rate
    /// is that of the last 5 to 5.5 s: 8 bodies that received much until 3 s
    /// and nothing since then count for nothing at 8 s, and not before.
    #[test]
    fn what_a_body_received_is_noted_twice_in_an_interval() {
        let start = Instant::now();
        let mut limit = limit_from(8, start);
        let mut seen = Vec::new();
        for half in 1..=16 {
            let bytes = 100 * KIB * half.min(6);
            let bodies: Vec<_> = (0..8)
                .map(|id| attempt(start, id, 0, Some(0), bytes))
                .collect();
            if half % 2 == 1 {
                limit.show(at(start, half * 500), &bodies);
            } else {
                seen.push(close(&mut limit, start, half * 500, &bodies));
            }
        }
        // One raise, and the four places it left free at 8 s.
        assert_eq!(seen, [12, 12, 12, 12, 12, 12, 12, 4]);
    }

    /// An interval longer than 5 s: the rate is that of the interval, so that
    /// bodies which receive nothing take the limit down and never raise it.
    #[test]
    fn a_rate_is_measured_over_a_long_interval() {
        let start = Instant::now();
        for seconds in [5, 6, 8, 10, 60] {
            let settings = SchedulerSettings {
                interval: Duration::from_secs(seconds),
                ..SchedulerSettings::default()
            };
            let mut limit = with(settings, start);
            let stalled: Vec<_> = (0..8).map(|id| attempt(start, id, 0, Some(0), 0)).collect();
            let mut seen = Vec::new();
            for second in 1..=4 * seconds {
                if second % seconds == 0 {
                    seen.push(close(&mut limit, start, second * 1000, &stalled));
                } else {
                    limit.show(at(start, second * 1000), &stalled);
                }
            }
            assert_eq!(seen, [1; 4], "{seconds}");
        }
    }

    /// Without a minimum rate or a margin no body is too slow, and none falls
    /// short of a proof.
    #[test]
    fn without_a_share_no_body_is_too_slow() {
        let start = Instant::now();
        let slow: Vec<_> = (0..8).map(|id| attempt(start, id, 0, Some(0), 1)).collect();
        let no_rate = HttpSettings {
            min_body_rate: 0,
            ..HttpSettings::default()
        };
        let mut limit = Limit::new(&no_rate, start);
        assert_eq!(close(&mut limit, start, 1000, &slow), 12);
        let no_margin = SchedulerSettings {
            rate_margin_percent: 0,
            ..SchedulerSettings::default()
        };
        assert_eq!(close(&mut with(no_margin, start), start, 1000, &slow), 12);
    }

    /// One failure in twenty passes, more halve the limit (D80), whatever
    /// kind of failure that is retried they are. What ended more than three
    /// seconds before does not count, and a missing object is an answer.
    #[test]
    fn many_failures_halve_the_limit() {
        let start = Instant::now();
        for (answers, failures, expected) in
            [(0, 1, 4), (18, 1, 4), (19, 1, 8), (95, 5, 8), (95, 6, 4)]
        {
            for failure in [
                Failure::Throttled,
                Failure::Timeout,
                Failure::ConnectionLost,
                Failure::ConnectFailed,
                Failure::TransientStatus,
                Failure::Empty,
            ] {
                let mut limit = limit_from(8, start);
                end(&mut limit, start, 100, answers, None);
                end(&mut limit, start, 200, failures, Some(failure));
                assert_eq!(limit.get(), expected, "{failures} {answers} {failure:?}");
            }
        }
        for (millis, expected) in [(3100, 8), (3101, 4)] {
            let mut limit = limit_from(8, start);
            end(&mut limit, start, 100, 19, Some(Failure::NotFound));
            end(&mut limit, start, millis, 1, Some(Failure::Throttled));
            assert_eq!(limit.get(), expected, "{millis}");
        }
        let every = SchedulerSettings {
            failure_percent: 0,
            ..SchedulerSettings::default()
        };
        let mut limit = with(every, start);
        end(&mut limit, start, 100, 1000, None);
        end(&mut limit, start, 100, 1, Some(Failure::Throttled));
        assert_eq!(limit.get(), 4);
    }

    /// The failures of one interval halve the limit once, whatever their
    /// number; those of the next halve it again. 1 stays 1.
    #[test]
    fn an_interval_halves_the_limit_once() {
        let start = Instant::now();
        let mut limit = limit_from(64, start);
        for millis in [0, 1, 500, 999] {
            end(&mut limit, start, millis, 1, Some(Failure::Throttled));
            assert_eq!(limit.get(), 32);
        }
        let mut seen = Vec::new();
        for second in 1..=6 {
            end(&mut limit, start, second * 1000, 2, Some(Failure::Timeout));
            seen.push(limit.get());
        }
        assert_eq!(seen, [16, 8, 4, 2, 1, 1]);
    }

    /// The limit is not raised at an end less than 5 s after the last failure
    /// that came with many, whether it halved the limit or came after one
    /// that did; it is at the first end 5 s or more after it, exactly 5 s
    /// included. A failure that passes holds nothing.
    #[test]
    fn many_failures_hold_the_limit_for_five_seconds() {
        let start = Instant::now();
        let mut limit = limit_from(16, start);
        end(&mut limit, start, 100, 1, Some(Failure::Throttled));
        end(&mut limit, start, 500, 1, Some(Failure::Throttled));
        let seen: Vec<_> = (1..=7)
            .map(|second| answered(&mut limit, start, second * 1000))
            .collect();
        assert_eq!(seen, [8, 8, 8, 8, 8, 12, 18]);
        // The later failure of one interval holds from its own time: 5 s after
        // the first would be the end at 5 s. So does one of a later interval.
        for (failures, expected) in [
            ([0, 900], [8, 8, 8, 8, 8, 12, 18]),
            ([100, 1500], [8, 4, 4, 4, 4, 4, 6]),
        ] {
            let mut later = limit_from(16, start);
            let mut seen = Vec::new();
            for second in 1..=7 {
                for millis in failures {
                    if millis / 1000 + 1 == second {
                        end(&mut later, start, millis, 1, Some(Failure::Throttled));
                    }
                }
                seen.push(answered(&mut later, start, second * 1000));
            }
            assert_eq!(seen, expected);
        }
        let mut exact = limit_from(16, start);
        end(&mut exact, start, 1000, 1, Some(Failure::Throttled));
        let seen: Vec<_> = (2..=6)
            .map(|second| answered(&mut exact, start, second * 1000))
            .collect();
        assert_eq!(seen, [8, 8, 8, 8, 12]);
        let mut passes = limit_from(8, start);
        end(&mut passes, start, 100, 40, None);
        end(&mut passes, start, 100, 1, Some(Failure::Throttled));
        assert_eq!(answered(&mut passes, start, 1000), 12);
    }

    /// Failures that are many in their interval and not in the last three
    /// halve nothing, but they are no proof, and a raise before them is taken
    /// back, once, and the limit held.
    #[test]
    fn a_raise_after_which_requests_fail_is_taken_back() {
        let start = Instant::now();
        let mut limit = limit_from(8, start);
        end(&mut limit, start, 100, 200, None);
        assert_eq!(answered(&mut limit, start, 1000), 12);
        // 2 of 22 in this interval, 2 of 223 in three.
        end(&mut limit, start, 1100, 20, None);
        end(&mut limit, start, 1100, 2, Some(Failure::TransientStatus));
        assert_eq!(limit.get(), 12);
        assert_eq!(answered(&mut limit, start, 2000), 8);
        let seen: Vec<_> = (3..=7)
            .map(|second| answered(&mut limit, start, second * 1000))
            .collect();
        assert_eq!(seen, [8, 8, 8, 8, 12]);
        // Once: with no raise since then, failures hold nothing again.
        let mut again = limit_from(8, start);
        end(&mut again, start, 100, 500, None);
        answered(&mut again, start, 1000);
        for closed in [2000, 8000] {
            end(&mut again, start, closed - 900, 200, None);
            end(
                &mut again,
                start,
                closed - 900,
                20,
                Some(Failure::TransientStatus),
            );
            assert_eq!(close(&mut again, start, closed, &[]), 8);
            assert_eq!(again.held_from, Some(at(start, 2000)));
            end(&mut again, start, 6500, 500, None);
        }
        // Nothing was raised: nothing is taken back.
        let mut limit = limit_from(8, start);
        end(&mut limit, start, 100, 200, None);
        end(&mut limit, start, 1100, 2, Some(Failure::TransientStatus));
        assert_eq!(answered(&mut limit, start, 2000), 8);
        assert_eq!(limit.held_from, None);
    }

    /// The settings move the rule: another start, ceiling, interval, factor,
    /// margin, share of failures and hold.
    #[test]
    fn every_number_is_a_setting() {
        let settings = SchedulerSettings {
            initial_limit: 2,
            ceiling: 5,
            interval: Duration::from_millis(250),
            growth_percent: 200,
            rate_margin_percent: 400,
            failure_percent: 50,
            hold_after_halving: Duration::from_millis(500),
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let mut limit = with(settings, start);
        assert!((limit.share - 4096.0).abs() < 1e-9);
        // 1024 bytes in 0.25 s are a share: 1.1 prove, 1.05 do not.
        let bodies = |bytes| [0, 1].map(|id| attempt(start, id, 0, Some(0), bytes));
        let mut other = limit_from(2, start);
        assert_eq!(close(&mut limit, start, 250, &bodies(1127)), 3);
        assert_eq!(close(&mut other, start, 250, &bodies(1127)), 2);
        assert_eq!(close(&mut limit, start, 500, &bodies(2200)), 3);
        // Twice 3 is 6, the ceiling is 5.
        let new: Vec<_> = (2..5).map(|id| attempt(start, id, 500, None, 0)).collect();
        limit.show(at(start, 600), &new);
        let small = attempt(start, 2, 500, Some(600), 375);
        limit.ended(at(start, 700), &small, None);
        assert_eq!(close(&mut limit, start, 750, &[]), 5);
        // One of two that ended is half of them, two of three are more.
        end(&mut limit, start, 1600, 1, None);
        end(&mut limit, start, 1600, 1, Some(Failure::Throttled));
        assert_eq!(limit.get(), 5);
        end(&mut limit, start, 1600, 1, Some(Failure::Throttled));
        assert_eq!(limit.get(), 2);
        // Held to 2.1 s.
        let seen: Vec<_> = [2000, 2250]
            .map(|end| {
                let small = attempt(start, end, end - 240, Some(end - 100), 375);
                limit.show(at(start, end - 50), &[small]);
                limit.tick(at(start, end - 50));
                limit.ended(at(start, end - 50), &small, None);
                close(&mut limit, start, end, &[])
            })
            .to_vec();
        assert_eq!(seen, [2, 4]);
        // A start above the ceiling is the ceiling; zero is one; a factor
        // under 100 never raises, nor takes anything down.
        assert_eq!(limit_from(100, start).get(), 64);
        let zero = SchedulerSettings {
            initial_limit: 0,
            ceiling: 0,
            ..SchedulerSettings::default()
        };
        assert_eq!(with(zero, start).get(), 1);
        let shrinking = SchedulerSettings {
            growth_percent: 50,
            ..SchedulerSettings::default()
        };
        assert_eq!(answered(&mut with(shrinking, start), start, 1000), 8);
    }

    /// Without intervals the limit never grows, no end is waited for, and
    /// each failure halves it: there is no interval to count them in.
    #[test]
    fn without_intervals_each_failure_halves() {
        let settings = SchedulerSettings {
            interval: Duration::ZERO,
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let mut limit = with(settings, start);
        assert_eq!(limit.next_end(), None);
        assert_eq!(answered(&mut limit, start, 10_000), 8);
        end(&mut limit, start, 20_000, 2, Some(Failure::Throttled));
        assert_eq!(limit.get(), 2);
    }

    /// Numbers at the ends of their types do not overflow.
    #[test]
    fn the_largest_settings() {
        let settings = SchedulerSettings {
            initial_limit: usize::MAX,
            ceiling: usize::MAX,
            interval: Duration::MAX,
            growth_percent: u32::MAX,
            rate_margin_percent: u32::MAX,
            failure_percent: u32::MAX,
            hold_after_halving: Duration::MAX,
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let http = HttpSettings {
            min_body_rate: u64::MAX,
            headers_timeout: Duration::MAX,
            scheduler: settings.clone(),
            ..HttpSettings::default()
        };
        assert_eq!(
            answered(&mut Limit::new(&http, start), start, 1000),
            usize::MAX
        );
        let http = HttpSettings {
            scheduler: SchedulerSettings {
                interval: Duration::from_secs(1),
                ..settings
            },
            ..http
        };
        let mut limit = Limit::new(&http, start);
        let body = attempt(start, 0, 0, Some(0), u64::MAX);
        end(&mut limit, start, 10, 3, Some(Failure::Throttled));
        // Free places count for the factor, and nothing is higher than
        // the limit was.
        assert_eq!(close(&mut limit, start, 1000, &[body]), usize::MAX);
    }
}
