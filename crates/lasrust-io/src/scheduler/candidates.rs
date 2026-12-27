//! Rules for the limit of requests in flight that `compare` runs beside the
//! one of the product ([`super::limit::Limit`], H-4w\* in the tables of
//! `docs/benchmarks.md`), so that the comparison can be made again on a real
//! host (P2b-4b). None is compiled into the product. Those that the owner did
//! not choose and that no later run needs (A to D, F, G, G', H and its
//! variants, K and N) are in commit f2fe1ee, which printed the tables.
//!
//! - **`Fixed`**: a limit that never moves, the reference of what each case
//!   could do at best.
//! - **E, `Probe::new`**: the rule of D40, which the scheduler was merged
//!   with. The limit is capped at the rate measured in an interval in which
//!   requests waited, over twice the minimum rate of D33; and it grows by
//!   probing: raised by half, the raise is kept, and the next one tried at
//!   once, when the bytes of the next interval rose by 10 % over those of the
//!   interval before the raise; else the limit steps back and waits five
//!   intervals. A refusal, a timeout or a lost connection halves it, at most
//!   once in an interval, and holds it for 5 s.
//! - **G'w, `Probe::windowed`**: the runner-up of D81. It caps the limit only
//!   when the bodies that flowed through the whole of the last intervals
//!   received less than their share; it judges a raise only once a request
//!   started after it has had its headers, on means over a window that
//!   follows the time to the headers.
//! - **`Tolerant`**: the halving of D80 around another rule, `*` in the
//!   tables.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use super::limit::{Attempt, Rule};
use crate::error::Failure;
use crate::settings::{HttpSettings, SchedulerSettings};

/// By how much the bytes of an interval must rise for a raise to be kept.
const THRESHOLD_PERCENT: u32 = 10;

/// The intervals a probe that brought nothing waits before the next one.
const PROBE_PAUSE: u32 = 5;

/// A limit that never moves.
#[derive(Debug)]
pub(crate) struct Fixed(pub(crate) usize);

impl Rule for Fixed {
    fn get(&self) -> usize {
        self.0
    }

    fn next_end(&self) -> Option<Instant> {
        None
    }

    fn waited(&mut self) {}

    fn has_waited(&self) -> bool {
        false
    }

    fn show(&mut self, _: Instant, _: &[Attempt]) {}

    fn tick(&mut self, _: Instant) -> bool {
        false
    }

    fn ended(&mut self, _: Instant, _: &Attempt, _: Option<Failure>) {}
}

/// What the other candidates share: the intervals, what happened in the one open
/// now, the halving and its hold, and the cap.
#[derive(Debug)]
struct Common {
    value: usize,
    ceiling: usize,
    interval: Duration,
    growth_percent: u32,
    hold: Duration,
    /// The bytes a request must receive per second (D33), and the margin of
    /// the cap over it.
    min_rate: u64,
    margin: u64,
    start: Instant,
    bytes: u64,
    /// The bytes that each attempt in flight had received when last shown.
    seen: BTreeMap<u64, u64>,
    waited: bool,
    failed: bool,
    halved: Option<Instant>,
}

/// An interval that ended: its end, its bytes, whether requests waited for
/// a place in it and whether a request failed in it.
struct Ended {
    end: Instant,
    bytes: u64,
    waited: bool,
    failed: bool,
}

impl Common {
    fn new(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        let ceiling = settings.ceiling();
        Self {
            value: settings.initial_limit.clamp(1, ceiling),
            ceiling,
            interval: settings.interval,
            growth_percent: settings.growth_percent,
            hold: settings.hold_after_halving,
            min_rate,
            margin: 2,
            start: now,
            bytes: 0,
            seen: BTreeMap::new(),
            waited: false,
            failed: false,
            halved: None,
        }
    }

    /// Counts what the attempts received since they were last shown.
    fn show(&mut self, in_flight: &[Attempt]) {
        for attempt in in_flight {
            let before = self.seen.get(&attempt.id).copied().unwrap_or(0);
            self.bytes += attempt.bytes - before;
        }
        self.seen = in_flight.iter().map(|a| (a.id, a.bytes)).collect();
    }

    /// The intervals that ended by `now`, the open one reset after each.
    fn ended(&mut self, now: Instant) -> Vec<Ended> {
        let mut ended = Vec::new();
        if self.interval.is_zero() {
            return ended;
        }
        while let Some(end) = self.start.checked_add(self.interval)
            && now >= end
        {
            ended.push(Ended {
                end,
                bytes: self.bytes,
                waited: self.waited,
                failed: self.failed,
            });
            let idle = !self.waited && self.bytes == 0;
            self.bytes = 0;
            self.waited = false;
            self.failed = false;
            self.start = end;
            if idle {
                // Idle intervals change nothing: jump to the open one.
                let behind =
                    now.saturating_duration_since(self.start).as_nanos() / self.interval.as_nanos();
                let skip = self.interval.as_nanos() * behind;
                if let Some(start) = u64::try_from(skip)
                    .ok()
                    .and_then(|nanos| self.start.checked_add(Duration::from_nanos(nanos)))
                {
                    self.start = start;
                }
            }
        }
        ended
    }

    fn held(&self, end: Instant) -> bool {
        self.halved
            .is_some_and(|halved| end.saturating_duration_since(halved) < self.hold)
    }

    /// The highest limit that keeps each request at twice the minimum rate
    /// of the bytes of an interval in which requests waited; none without a
    /// minimum rate.
    fn cap(&self, bytes: u64) -> usize {
        if self.min_rate == 0 {
            return self.ceiling;
        }
        let per_interval =
            u128::from(self.min_rate * self.margin) * self.interval.as_nanos() / 1_000_000_000;
        let cap = u128::from(bytes) / per_interval.max(1);
        usize::try_from(cap)
            .unwrap_or(usize::MAX)
            .clamp(1, self.ceiling)
    }

    fn grown(&self, value: usize) -> usize {
        let grown = (value as u128 * u128::from(self.growth_percent)).div_ceil(100);
        usize::try_from(grown)
            .unwrap_or(usize::MAX)
            .clamp(value, self.ceiling)
    }

    fn rose(bytes: u64, before: u64) -> bool {
        let threshold = 100 + u128::from(THRESHOLD_PERCENT);
        bytes > 0 && u128::from(bytes) * 100 >= u128::from(before) * threshold
    }

    fn halve(&mut self, now: Instant) {
        self.value = (self.value / 2).max(1);
        self.halved = Some(now);
        self.failed = true;
    }
}

/// E and G'w: growth by probing.
#[derive(Debug)]
pub(crate) struct Probe {
    common: Common,
    state: ProbeState,
    /// When the limit was last raised, and when a request started since then
    /// was first answered.
    raised: Option<Instant>,
    answered: Option<Instant>,
    bodies: Bodies,
    /// The window of G'w; `None` for E.
    window: Option<Window>,
}

/// What the tuned G' looks over instead of one interval: as many as twice
/// the time to the headers takes, so that answers that come in waves weigh
/// the same in each, 6 at most.
#[derive(Debug, Default)]
struct Window {
    /// The bytes of the last intervals in which requests waited, and what
    /// the bodies that flowed through each received.
    last: VecDeque<u64>,
    /// The mean time to the headers of the answers so far, new ones weighing
    /// one part in eight.
    headers: Option<f64>,
}

impl Window {
    fn length(&self) -> usize {
        (2.0 * self.headers.unwrap_or(0.0)).ceil().clamp(1.0, 6.0) as usize
    }

    /// The mean bytes of the last intervals.
    fn mean(&self) -> u64 {
        let length = self.length().min(self.last.len()).max(1);
        self.last.iter().rev().take(length).sum::<u64>() / length as u64
    }
}

#[derive(Debug)]
enum ProbeState {
    /// Not probing; `wait` intervals with requests waiting before the next
    /// probe.
    Steady { wait: u32 },
    /// The limit was raised from `base`, whose interval brought `bytes`.
    Probing { base: usize, bytes: u64 },
}

impl Probe {
    /// E.
    pub(crate) fn new(http: &HttpSettings, now: Instant) -> Self {
        Self {
            common: Common::new(&http.scheduler, http.cut_rate(), now),
            state: ProbeState::Steady { wait: 0 },
            raised: None,
            answered: None,
            bodies: Bodies::new(now),
            window: None,
        }
    }

    /// G'w.
    pub(crate) fn windowed(http: &HttpSettings, now: Instant) -> Self {
        Self {
            window: Some(Window::default()),
            ..Self::new(http, now)
        }
    }

    fn end(&mut self, interval: &Ended) {
        let common = &mut self.common;
        let through = self.bodies.close();
        if !interval.waited {
            // No baseline, nothing to grow for.
            return;
        }
        let mut measure = interval.bytes;
        let mut uncapped = false;
        // A raise on trial that no request started after it can have shown
        // in this interval is not judged by it: G'w alone.
        let mut unseen = false;
        if let Some(window) = &mut self.window {
            window.last.push_back(interval.bytes);
            if window.last.len() > 6 {
                window.last.pop_front();
            }
            measure = window.mean();
            uncapped = !through.starved(common.min_rate * common.margin);
            let start = interval
                .end
                .checked_sub(window.length() as u32 * common.interval);
            unseen = self.answered.is_none_or(|at| Some(at) > start);
        }
        let cap = if uncapped {
            common.ceiling
        } else {
            common.cap(measure)
        };
        self.state = match self.state {
            _ if interval.failed || common.held(interval.end) => ProbeState::Steady { wait: 0 },
            ProbeState::Probing { base, bytes } if unseen => ProbeState::Probing { base, bytes },
            ProbeState::Probing { base, bytes } if !Common::rose(measure, bytes) => {
                common.value = base;
                ProbeState::Steady { wait: PROBE_PAUSE }
            }
            ProbeState::Steady { wait } if wait > 0 => ProbeState::Steady { wait: wait - 1 },
            // Not probing, or the probe paid: probe once more.
            _ => {
                let base = common.value;
                common.value = common.grown(base).min(cap.max(base));
                if common.value > base {
                    self.raised = Some(interval.end);
                    self.answered = None;
                    ProbeState::Probing {
                        base,
                        bytes: measure,
                    }
                } else {
                    ProbeState::Steady { wait: 0 }
                }
            }
        };
        common.value = common.value.min(cap);
    }
}

impl Rule for Probe {
    fn get(&self) -> usize {
        self.common.value
    }

    fn next_end(&self) -> Option<Instant> {
        (!self.common.interval.is_zero())
            .then(|| self.common.start.checked_add(self.common.interval))
            .flatten()
    }

    fn waited(&mut self) {
        self.common.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.common.waited
    }

    fn show(&mut self, now: Instant, in_flight: &[Attempt]) {
        self.common.show(in_flight);
        self.bodies.show(now, in_flight);
        if self.answered.is_none() {
            self.answered = in_flight
                .iter()
                .filter(|attempt| Some(attempt.started) >= self.raised)
                .filter_map(|attempt| attempt.body)
                .min();
        }
    }

    fn tick(&mut self, now: Instant) -> bool {
        let before = self.common.value;
        for interval in self.common.ended(now) {
            self.end(&interval);
        }
        self.common.value != before
    }

    fn ended(&mut self, now: Instant, attempt: &Attempt, failure: Option<Failure>) {
        if let (Some(window), Some(body), None) = (&mut self.window, attempt.body, failure) {
            let took = (body - attempt.started).as_secs_f64();
            let mean = window.headers.unwrap_or(took);
            window.headers = Some(mean + (took - mean) / 8.0);
        }
        if matches!(
            failure,
            Some(Failure::Throttled | Failure::Timeout | Failure::ConnectionLost)
        ) {
            if self.common.failed {
                self.common.halved = Some(now);
            } else {
                self.common.halve(now);
            }
            self.state = ProbeState::Steady { wait: 0 };
        }
    }
}

/// For how many intervals bodies must have flowed for G'w to find
/// them starved.
const STARVED_FOR: usize = 3;

/// The bodies in flight, and what each received since one of the last
/// intervals closed.
#[derive(Debug)]
struct Bodies {
    now: Instant,
    shown: Vec<Attempt>,
    /// When each of the last intervals closed, and the bytes that each body
    /// in flight then had received.
    closed: VecDeque<(Instant, BTreeMap<u64, u64>)>,
}

/// The bodies that flowed through the whole of an interval, or of as many as
/// are looked at.
struct Through {
    bodies: u64,
    bytes: u64,
    seconds: f64,
}

impl Through {
    /// Whether they received less than `share` bytes per second each, on
    /// average, with 5 % of tolerance.
    fn starved(&self, share: u64) -> bool {
        self.bodies > 0 && (self.bytes as f64) < 0.95 * (self.bodies * share) as f64 * self.seconds
    }
}

impl Bodies {
    fn new(now: Instant) -> Self {
        Self {
            now,
            shown: Vec::new(),
            closed: VecDeque::from([(now, BTreeMap::new())]),
        }
    }

    fn show(&mut self, now: Instant, attempts: &[Attempt]) {
        self.now = now;
        self.shown = attempts.to_vec();
    }

    /// Closes the interval open now, as of the attempts last shown.
    fn close(&mut self) -> Through {
        let mut through = Through {
            bodies: 0,
            bytes: 0,
            seconds: 0.0,
        };
        if self.closed.len() >= STARVED_FOR
            && let Some((opened, before)) = self.closed.front()
        {
            through.seconds = self.now.saturating_duration_since(*opened).as_secs_f64();
            for attempt in &self.shown {
                if attempt.body.is_some_and(|body| body <= *opened)
                    && let Some(before) = before.get(&attempt.id)
                {
                    through.bodies += 1;
                    through.bytes += attempt.bytes - before;
                }
            }
        }
        let received = self
            .shown
            .iter()
            .filter(|attempt| attempt.body.is_some())
            .map(|attempt| (attempt.id, attempt.bytes))
            .collect();
        self.closed.push_back((self.now, received));
        while self.closed.len() > STARVED_FOR {
            self.closed.pop_front();
        }
        through
    }
}

/// The halving of D80 around another rule: a failure that is retried, of
/// any kind, reaches it, as a refusal, only when such failures are more than
/// one in twenty of what ended in the last three intervals; else the rule is
/// not told of it.
#[derive(Debug)]
pub(crate) struct Tolerant {
    rule: Box<dyn Rule>,
    interval: Duration,
    /// When each of the last requests ended, and whether it failed.
    recent: VecDeque<(Instant, bool)>,
}

impl Tolerant {
    pub(crate) fn new(rule: Box<dyn Rule>, settings: &SchedulerSettings) -> Self {
        Self {
            rule,
            interval: settings.interval,
            recent: VecDeque::new(),
        }
    }
}

impl Rule for Tolerant {
    fn get(&self) -> usize {
        self.rule.get()
    }

    fn next_end(&self) -> Option<Instant> {
        self.rule.next_end()
    }

    fn waited(&mut self) {
        self.rule.waited();
    }

    fn has_waited(&self) -> bool {
        self.rule.has_waited()
    }

    fn show(&mut self, now: Instant, in_flight: &[Attempt]) {
        self.rule.show(now, in_flight);
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.rule.tick(now)
    }

    fn ended(&mut self, now: Instant, attempt: &Attempt, failure: Option<Failure>) {
        let failed = failure.is_some_and(Failure::is_transient);
        self.recent.push_back((now, failed));
        self.recent
            .retain(|(at, _)| now.saturating_duration_since(*at) <= 3 * self.interval);
        if !failed {
            self.rule.ended(now, attempt, failure);
            return;
        }
        let failures = self.recent.iter().filter(|(_, failed)| *failed).count();
        if 20 * failures > self.recent.len() {
            self.rule.ended(now, attempt, Some(Failure::Throttled));
        }
    }
}
