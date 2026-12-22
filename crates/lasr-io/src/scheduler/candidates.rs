//! Rules for the limit of requests in flight that the simulation compares
//! with the one of the product ([`super::limit::Limit`]), so that the
//! comparison on which the owner chose it (D40, OQ-37) can be printed again,
//! and what may follow it be measured the same way (OQ-38). None is
//! compiled into the product.
//!
//! - **`Fixed`**: a limit that never moves, the reference of what each case
//!   could do at best.
//! - **A, `Grown`**: IO-6 as first specified. At the end of each interval,
//!   the limit grows by half when the bytes grew by the threshold over those
//!   of the interval before, whether or not requests waited; each throttling
//!   answer, timeout or lost connection halves it, to no less than 1, and
//!   holds it for 5 s.
//! - **B, `Probe`**: the limit is capped at the rate measured in an
//!   interval in which requests waited for a place, over twice the minimum
//!   rate of D33, so that each request keeps twice that rate on average;
//!   and it grows by probing: after the hold of a halving, when requests
//!   waited, it is raised by half, and the raise is kept, and the next one
//!   tried at once, when the bytes of the next interval rose by the
//!   threshold over those of the interval before the raise; else the limit
//!   steps back and waits five intervals before it probes again. An interval
//!   in which no request waited moves nothing and is no baseline. Halving
//!   is that of A.
//! - **C, `Grow`**: the same cap; the limit grows by half at the end of
//!   each interval in which requests waited and nothing failed, after the
//!   hold, with no comparison of rates. Halving is that of A.
//! - **D, `Grow::once`**: C, but a halving at most once per interval: the
//!   answers of requests sent together tell one state of the server, as TCP
//!   takes one decrease per round trip.
//! - **E, `Probe::once`**: B with the halving of D: the rule that the owner
//!   chose, as it was simulated then. The product's is written apart, and
//!   `sim` checks that the two take every case through the same limits.
//! - **F, `Probe::flowing`**: E, but an interval caps the limit only when a
//!   body flowed through the whole of it: the bytes of an interval spent
//!   waiting for headers, or on bodies that end within it, say nothing about
//!   the rate a long body gets (OQ-38).

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use super::limit::{Attempt, Rule};
use crate::error::Failure;
use crate::settings::SchedulerSettings;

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

    fn add(&mut self, _: u64) {}

    fn waited(&mut self) {}

    fn has_waited(&self) -> bool {
        false
    }

    fn tick(&mut self, _: Instant) -> bool {
        false
    }

    fn halve(&mut self, _: Instant) -> bool {
        false
    }
}

/// A, the rule of IO-6 as first specified (see the module).
#[derive(Debug)]
pub(crate) struct Grown {
    value: usize,
    ceiling: usize,
    interval: Duration,
    threshold_percent: u32,
    growth_percent: u32,
    hold: Duration,
    /// The start of the interval open now.
    start: Instant,
    /// Bytes received in the interval open now, and in the one before.
    current: u64,
    previous: u64,
    /// When the limit was last halved.
    halved: Option<Instant>,
    /// Whether requests waited in the interval open now: not looked at, but
    /// the scheduler then wakes at its end.
    waited: bool,
}

impl Grown {
    /// The limit at the start of a run, `now`, whose first interval starts.
    pub(crate) fn new(settings: &SchedulerSettings, now: Instant) -> Self {
        let ceiling = settings.ceiling();
        Self {
            value: settings.initial_limit.clamp(1, ceiling),
            ceiling,
            interval: settings.interval,
            threshold_percent: settings.growth_threshold_percent,
            growth_percent: settings.growth_percent,
            hold: settings.hold_after_halving,
            start: now,
            current: 0,
            previous: 0,
            halved: None,
            waited: false,
        }
    }

    /// The number of requests that may be in flight.
    fn get(&self) -> usize {
        self.value
    }

    /// When the interval open now ends; `None` when the limit never grows.
    fn next_end(&self) -> Option<Instant> {
        if self.interval.is_zero() {
            return None;
        }
        self.start.checked_add(self.interval)
    }

    /// `bytes` received in the interval open now.
    fn add(&mut self, bytes: u64) {
        self.current = self.current.saturating_add(bytes);
    }

    /// Closes the intervals that ended by `now`. At the end of each, the
    /// limit grows when its bytes grew enough over those of the interval
    /// before, unless it was halved less than the hold before that end.
    /// Returns whether the limit changed.
    fn tick(&mut self, now: Instant) -> bool {
        if self.interval.is_zero() {
            return false;
        }
        let before = self.value;
        while let Some(end) = self.start.checked_add(self.interval)
            && now >= end
        {
            let held = self
                .halved
                .is_some_and(|halved| end.saturating_duration_since(halved) < self.hold);
            if self.grew() && !held {
                self.value = self.grown();
            }
            self.previous = self.current;
            self.current = 0;
            self.waited = false;
            self.start = end;
            if self.previous == 0 {
                // Every interval from here to `now` received nothing, and
                // nothing grows the limit after an interval without bytes:
                // the last of them becomes the interval before.
                self.skip_empty(now);
            }
        }
        self.value != before
    }

    /// Moves the start to the last interval that started by `now`, when the
    /// intervals in between, being empty, change nothing.
    fn skip_empty(&mut self, now: Instant) {
        let behind =
            now.saturating_duration_since(self.start).as_nanos() / self.interval.as_nanos();
        if behind > 1 {
            let skip = self.interval.as_nanos() * (behind - 1);
            if let Some(start) = u64::try_from(skip)
                .ok()
                .and_then(|nanos| self.start.checked_add(Duration::from_nanos(nanos)))
            {
                self.start = start;
            }
        }
    }

    /// Whether the bytes of the interval open now grew enough over those of
    /// the interval before: by the threshold or more, and from nothing to
    /// something.
    fn grew(&self) -> bool {
        let threshold = 100 + u128::from(self.threshold_percent);
        self.current > 0 && u128::from(self.current) * 100 >= u128::from(self.previous) * threshold
    }

    /// The limit grown: its growth percentage of itself, rounded up, at most
    /// the ceiling.
    fn grown(&self) -> usize {
        let grown = (self.value as u128 * u128::from(self.growth_percent)).div_ceil(100);
        usize::try_from(grown)
            .unwrap_or(usize::MAX)
            .clamp(self.value, self.ceiling)
    }

    /// A throttling answer, a timeout or a lost connection at `now`: the
    /// limit is halved, to no less than 1, and does not grow at the end of
    /// an interval that ends less than the hold after `now`.
    fn halve(&mut self, now: Instant) -> bool {
        let before = self.value;
        self.tick(now);
        self.value = (self.value / 2).max(1);
        self.halved = Some(now);
        self.value != before
    }
}

impl Rule for Grown {
    fn get(&self) -> usize {
        Self::get(self)
    }

    fn next_end(&self) -> Option<Instant> {
        Self::next_end(self)
    }

    fn add(&mut self, bytes: u64) {
        Self::add(self, bytes);
    }

    fn waited(&mut self) {
        self.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.waited
    }

    fn tick(&mut self, now: Instant) -> bool {
        Self::tick(self, now)
    }

    fn halve(&mut self, now: Instant) -> bool {
        Self::halve(self, now)
    }
}

/// What the other candidates share: the intervals, what happened in the one open
/// now, the halving and its hold, and the cap.
#[derive(Debug)]
struct Common {
    value: usize,
    ceiling: usize,
    interval: Duration,
    threshold_percent: u32,
    growth_percent: u32,
    hold: Duration,
    /// The bytes a request must receive per second (D33), and the margin of
    /// the cap over it.
    min_rate: u64,
    margin: u64,
    start: Instant,
    bytes: u64,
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
            threshold_percent: settings.growth_threshold_percent,
            growth_percent: settings.growth_percent,
            hold: settings.hold_after_halving,
            min_rate,
            margin: 2,
            start: now,
            bytes: 0,
            waited: false,
            failed: false,
            halved: None,
        }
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

    fn rose(&self, bytes: u64, before: u64) -> bool {
        let threshold = 100 + u128::from(self.threshold_percent);
        bytes > 0 && u128::from(bytes) * 100 >= u128::from(before) * threshold
    }

    fn halve(&mut self, now: Instant) {
        self.value = (self.value / 2).max(1);
        self.halved = Some(now);
        self.failed = true;
    }
}

/// Candidate B: a cap, and growth by probing; with `once`, candidate E: at
/// most one halving per interval; with `flowing` too, candidate F.
#[derive(Debug)]
pub(crate) struct Probe {
    common: Common,
    state: ProbeState,
    once: bool,
    flowing: bool,
    /// Whether an interval caps only when the bodies that flowed through it
    /// received less than their share: candidate G.
    starved: bool,
    /// Whether a raise is judged only on an interval that requests started
    /// after it had answered before.
    patient: bool,
    /// When the limit was last raised, and when a request started since then
    /// was first answered.
    raised: Option<Instant>,
    answered: Option<Instant>,
    bodies: Bodies,
    /// The window of the tuned G'; `None` for one interval.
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

/// The intervals a probe that brought nothing waits before the next one.
const PROBE_PAUSE: u32 = 5;

impl Probe {
    pub(crate) fn new(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self {
            common: Common::new(settings, min_rate, now),
            state: ProbeState::Steady { wait: 0 },
            once: false,
            flowing: false,
            starved: false,
            patient: false,
            raised: None,
            answered: None,
            bodies: Bodies::new(now),
            window: None,
        }
    }

    /// Candidate E.
    pub(crate) fn once(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self {
            once: true,
            ..Self::new(settings, min_rate, now)
        }
    }

    /// Candidate F.
    pub(crate) fn flowing(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self {
            flowing: true,
            ..Self::once(settings, min_rate, now)
        }
    }

    /// Candidate G, as its author, the second reviewer of P1-5 part 2, ran
    /// it: with 5 % of tolerance on the share.
    pub(crate) fn starved(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self {
            starved: true,
            ..Self::once(settings, min_rate, now)
        }
    }

    /// The same rule, judging a raise only once a request started after it
    /// has answered, on an interval that starts after that.
    pub(crate) fn patient(self) -> Self {
        Self {
            patient: true,
            ..self
        }
    }

    /// The same rule, tuned: a raise is judged, and bodies are found starved,
    /// over a window that follows the time to the headers.
    pub(crate) fn windowed(self) -> Self {
        let mut bodies = self.bodies;
        bodies.spans = STARVED_FOR;
        Self {
            window: Some(Window::default()),
            bodies,
            ..self
        }
    }

    fn end(&mut self, interval: &Ended) {
        let common = &mut self.common;
        let through = self.bodies.close();
        if !interval.waited {
            // No baseline, nothing to grow for.
            return;
        }
        let mut span = 1;
        let mut measure = interval.bytes;
        if let Some(window) = &mut self.window {
            window.last.push_back(interval.bytes);
            if window.last.len() > 6 {
                window.last.pop_front();
            }
            span = window.length() as u32;
            measure = window.mean();
        }
        let start = interval.end.checked_sub(span * common.interval);
        let uncapped = if self.starved {
            !through.starved(common.min_rate * common.margin)
        } else {
            self.flowing
                && self
                    .bodies
                    .oldest
                    .is_none_or(|body| Some(body) > interval.end.checked_sub(common.interval))
        };
        // A raise on trial that no request started after it can have shown
        // in this interval is not judged by it.
        let unseen = self.patient && self.answered.is_none_or(|at| Some(at) > start);
        let cap = if uncapped {
            common.ceiling
        } else {
            common.cap(measure)
        };
        if interval.failed || common.held(interval.end) {
            self.state = ProbeState::Steady { wait: 0 };
        } else {
            self.state = match self.state {
                ProbeState::Probing { base, bytes } if unseen => {
                    ProbeState::Probing { base, bytes }
                }
                ProbeState::Probing { base, bytes } if !common.rose(measure, bytes) => {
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
        }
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

    fn add(&mut self, bytes: u64) {
        self.common.bytes = self.common.bytes.saturating_add(bytes);
    }

    fn waited(&mut self) {
        self.common.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.common.waited
    }

    fn attempts(&mut self, now: Instant, attempts: &[Attempt], ended: &[Attempt]) {
        self.bodies.show(now, attempts);
        if let Some(window) = &mut self.window {
            for attempt in ended.iter().filter(|attempt| attempt.ok) {
                if let Some(body) = attempt.body {
                    let took = (body - attempt.started).as_secs_f64();
                    let mean = window.headers.unwrap_or(took);
                    window.headers = Some(mean + (took - mean) / 8.0);
                }
            }
        }
        if self.answered.is_none() {
            self.answered = attempts
                .iter()
                .chain(ended.iter().filter(|attempt| attempt.ok))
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

    fn halve(&mut self, now: Instant) -> bool {
        let before = self.common.value;
        self.tick(now);
        if self.once && self.common.failed {
            self.common.halved = Some(now);
        } else {
            self.common.halve(now);
        }
        self.state = ProbeState::Steady { wait: 0 };
        self.common.value != before
    }
}

/// Candidate C: a cap, and growth while requests wait and nothing fails;
/// with `once`, candidate D: at most one halving per interval.
#[derive(Debug)]
pub(crate) struct Grow {
    common: Common,
    once: bool,
}

impl Grow {
    pub(crate) fn new(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self {
            common: Common::new(settings, min_rate, now),
            once: false,
        }
    }

    /// Candidate D.
    pub(crate) fn once(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self {
            common: Common::new(settings, min_rate, now),
            once: true,
        }
    }

    fn end(&mut self, interval: &Ended) {
        let common = &mut self.common;
        if !interval.waited {
            return;
        }
        let cap = common.cap(interval.bytes);
        if !interval.failed && !common.held(interval.end) {
            common.value = common.grown(common.value);
        }
        common.value = common.value.min(cap);
    }
}

impl Rule for Grow {
    fn get(&self) -> usize {
        self.common.value
    }

    fn next_end(&self) -> Option<Instant> {
        (!self.common.interval.is_zero())
            .then(|| self.common.start.checked_add(self.common.interval))
            .flatten()
    }

    fn add(&mut self, bytes: u64) {
        self.common.bytes = self.common.bytes.saturating_add(bytes);
    }

    fn waited(&mut self) {
        self.common.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.common.waited
    }

    fn tick(&mut self, now: Instant) -> bool {
        let before = self.common.value;
        for interval in self.common.ended(now) {
            self.end(&interval);
        }
        self.common.value != before
    }

    fn halve(&mut self, now: Instant) -> bool {
        let before = self.common.value;
        self.tick(now);
        if self.once && self.common.failed {
            // Halved already in this interval: held again, not halved.
            self.common.halved = Some(now);
        } else {
            self.common.halve(now);
        }
        self.common.value != before
    }
}

/// For how many intervals bodies must have flowed for the tuned G' to find
/// them starved.
const STARVED_FOR: usize = 3;

/// The bodies in flight, and what each received since one of the last
/// intervals closed.
#[derive(Debug)]
struct Bodies {
    now: Instant,
    shown: Vec<Attempt>,
    oldest: Option<Instant>,
    /// Over how many intervals a body is looked at.
    spans: usize,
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
            oldest: None,
            spans: 1,
            closed: VecDeque::from([(now, BTreeMap::new())]),
        }
    }

    fn show(&mut self, now: Instant, attempts: &[Attempt]) {
        self.now = now;
        self.shown = attempts.to_vec();
        self.oldest = attempts.iter().filter_map(|attempt| attempt.body).min();
    }

    /// Closes the interval open now, as of the attempts last shown.
    fn close(&mut self) -> Through {
        let mut through = Through {
            bodies: 0,
            bytes: 0,
            seconds: 0.0,
        };
        if self.closed.len() >= self.spans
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
        while self.closed.len() > self.spans {
            self.closed.pop_front();
        }
        through
    }
}

/// The rules without a probe: the bytes of an interval say nothing of a
/// raise, and the limit grows by half at the end of every interval in which
/// requests waited, unless one failed in the last 5 s; a failure halves it,
/// once in an interval. They differ in what caps them.
#[derive(Debug)]
pub(crate) struct Unprobed {
    common: Common,
    cap: UnprobedCap,
    bodies: Bodies,
    /// What each body in flight had received, over the last seconds.
    history: BTreeMap<u64, VecDeque<(Instant, u64)>>,
    headers_timeout: Duration,
    /// The time over which H measures the rate of a body.
    rate_over: Duration,
    /// Whether H raises the limit only on a proof.
    proofs: bool,
    /// When the limit was last raised, and whether, in the interval open
    /// now, a request started since then ended with all its margin.
    raised: Option<Instant>,
    proven: bool,
    /// The requests that ended in the interval open now, and those of them
    /// that failed in any way that is retried: more than one in twenty, and
    /// nothing is proven.
    ended: usize,
    ill: usize,
    /// Whether H remembers the limit at which failures came again, how long,
    /// and that limit with the time until which it stays below.
    remembers: bool,
    /// Whether H raises nothing while a quarter of the requests in flight
    /// are bodies that receive less than their share, and takes a raise back
    /// after which requests fail; and what the limit was before that raise.
    wary: bool,
    raised_from: Option<usize>,
    memory: Duration,
    below: Option<(Instant, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnprobedCap {
    /// None: K.
    None,
    /// That of G: N.
    Starved,
    /// Each request counts for its margin: H.
    Margin,
}

/// The share of twice the minimum rate that proves that a raise did no harm:
/// a little more than what the limit is taken down for.
const PROOF: f64 = 1.1;

/// How long H first remembers a limit at which failures came again.
const MEMORY: Duration = Duration::from_secs(60);

impl Unprobed {
    fn new(settings: &SchedulerSettings, min_rate: u64, now: Instant, cap: UnprobedCap) -> Self {
        Self {
            common: Common::new(settings, min_rate, now),
            cap,
            bodies: Bodies::new(now),
            history: BTreeMap::new(),
            headers_timeout: Duration::from_secs(30),
            rate_over: Duration::from_secs(5),
            proofs: true,
            raised: None,
            proven: false,
            ended: 0,
            ill: 0,
            remembers: cap == UnprobedCap::Margin,
            wary: false,
            raised_from: None,
            memory: MEMORY,
            below: None,
        }
    }

    /// K: starts at the ceiling, and no cap.
    pub(crate) fn uncapped(settings: &SchedulerSettings, now: Instant) -> Self {
        let mut rule = Self::new(settings, 0, now, UnprobedCap::None);
        rule.common.value = rule.common.ceiling;
        rule
    }

    /// N: the cap of G.
    pub(crate) fn starved(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self::new(settings, min_rate, now, UnprobedCap::Starved)
    }

    /// H: the sum of the margins.
    pub(crate) fn margin(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        Self::new(settings, min_rate, now, UnprobedCap::Margin)
    }

    /// H without one of its parts, to see what each is for: without the
    /// proof before a raise (1), with a proof that does not look at how late
    /// the headers came (2), with the rate of a body over the last interval
    /// alone (3), without the memory of a limit that failed twice (4).
    pub(crate) fn without(self, part: u8) -> Self {
        let interval = self.common.interval;
        match part {
            1 => Self {
                proofs: false,
                ..self
            },
            2 => Self {
                headers_timeout: Duration::MAX,
                ..self
            },
            4 => Self {
                remembers: false,
                ..self
            },
            _ => Self {
                rate_over: interval,
                ..self
            },
        }
    }

    /// H without its memory, tuned to take more signs that a raise does harm:
    /// it raises nothing while a quarter of the requests in flight are
    /// starved bodies; and when more than one in twenty requests fail after a
    /// raise in a way that does not halve the limit, it takes the raise back
    /// and holds the limit as a halving does.
    pub(crate) fn wary(self) -> Self {
        Self {
            wary: true,
            ..self.without(4)
        }
    }

    /// What a request counts for: the rate its body received over the last
    /// seconds, as a share of twice the minimum rate, and the growth factor
    /// at most, which it is too for a request that waits for its headers and
    /// for a body younger than an interval.
    fn margin_of(&self, attempt: &Attempt, now: Instant) -> f64 {
        let most = f64::from(self.common.growth_percent) / 100.0;
        let Some(body) = attempt.body else {
            return most;
        };
        let (from, before) = self
            .history
            .get(&attempt.id)
            .and_then(|samples| {
                let old = samples
                    .iter()
                    .rev()
                    .find(|(at, _)| now.saturating_duration_since(*at) >= self.rate_over);
                old.copied()
            })
            .unwrap_or((body, 0));
        let flowed = now.saturating_duration_since(from);
        let share = (self.common.min_rate * self.common.margin) as f64;
        if flowed < self.common.interval || share == 0.0 {
            return most;
        }
        let rate = (attempt.bytes - before) as f64 / flowed.as_secs_f64();
        (rate / share).min(most)
    }

    /// Whether a request, started since the last raise, proves that the
    /// raise did no harm: its headers came within half their timeout, and
    /// its body received a little more than its share.
    fn proves(&self, attempt: &Attempt, now: Instant) -> bool {
        Some(attempt.started) >= self.raised
            && attempt
                .body
                .is_some_and(|body| body - attempt.started <= self.headers_timeout / 2)
            && self.margin_of(attempt, now) >= PROOF
    }

    fn end(&mut self, interval: &Ended) {
        let through = self.bodies.close();
        if !interval.waited {
            return;
        }
        let value = self.common.value;
        let steady = interval.failed || self.common.held(interval.end);
        let grown = if steady {
            value
        } else {
            self.common.grown(value)
        };
        let grown = match self.below {
            Some((until, limit)) if interval.end < until => grown.min(limit - 1).max(value),
            _ => grown,
        };
        self.common.value = match self.cap {
            UnprobedCap::None => grown,
            UnprobedCap::Starved => {
                if through.starved(self.common.min_rate * self.common.margin) {
                    value.min(self.common.cap(interval.bytes))
                } else {
                    grown
                }
            }
            UnprobedCap::Margin => {
                let now = self.bodies.now;
                let most = f64::from(self.common.growth_percent) / 100.0;
                // Without a proof that the last raise did no harm, no
                // request counts for more than itself.
                let proven =
                    !self.proofs
                        || self.proven
                        || self.bodies.shown.iter().any(|attempt| {
                            self.measured(attempt, now) && self.proves(attempt, now)
                        });
                let starved = self
                    .bodies
                    .shown
                    .iter()
                    .filter(|attempt| {
                        self.measured(attempt, now) && self.margin_of(attempt, now) < 0.95
                    })
                    .count();
                let proven =
                    proven && 20 * self.ill <= self.ended && !(self.wary && 4 * starved >= value);
                let most = if proven { most } else { 1.0 };
                let sum: f64 = self
                    .bodies
                    .shown
                    .iter()
                    .map(|attempt| self.margin_of(attempt, now).min(most))
                    .sum();
                // Requests waited, so that the limit was full: those started
                // and not yet shown have all their margin.
                let unshown = value.saturating_sub(self.bodies.shown.len());
                let sum = sum + unshown as f64 * most;
                // The limit is taken down only when the sum is clearly below.
                let fed = if sum >= 0.95 * value as f64 {
                    (sum.ceil() as usize).max(value)
                } else {
                    sum as usize
                };
                fed.clamp(1, grown)
            }
        };
        if self.common.value > value {
            self.raised = Some(interval.end);
            self.raised_from = Some(value);
        } else if self.wary
            && !steady
            && 20 * self.ill > self.ended
            && let Some(before) = self.raised_from.take()
        {
            self.common.value = self.common.value.min(before);
            self.common.halved = Some(interval.end);
        }
        self.proven = false;
        self.ended = 0;
        self.ill = 0;
    }

    /// Whether the rate of a body can be told: it flowed for an interval.
    fn measured(&self, attempt: &Attempt, now: Instant) -> bool {
        attempt
            .body
            .is_some_and(|body| now.saturating_duration_since(body) >= self.common.interval)
    }
}

impl Rule for Unprobed {
    fn get(&self) -> usize {
        self.common.value
    }

    fn next_end(&self) -> Option<Instant> {
        (!self.common.interval.is_zero())
            .then(|| self.common.start.checked_add(self.common.interval))
            .flatten()
    }

    fn add(&mut self, bytes: u64) {
        self.common.bytes = self.common.bytes.saturating_add(bytes);
    }

    fn waited(&mut self) {
        self.common.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.common.waited
    }

    fn attempts(&mut self, now: Instant, attempts: &[Attempt], ended: &[Attempt]) {
        self.bodies.show(now, attempts);
        if self.cap != UnprobedCap::Margin {
            return;
        }
        self.ended += ended.len();
        self.ill += ended
            .iter()
            .filter(|attempt| attempt.failed.is_some())
            .count();
        self.proven |= ended
            .iter()
            .any(|attempt| attempt.ok && self.proves(attempt, now));
        self.history
            .retain(|id, _| attempts.iter().any(|attempt| attempt.id == *id));
        for attempt in attempts.iter().filter(|attempt| attempt.body.is_some()) {
            let samples = self.history.entry(attempt.id).or_default();
            if samples.back().is_none_or(|(at, _)| {
                now.saturating_duration_since(*at) >= self.common.interval / 2
            }) {
                samples.push_back((now, attempt.bytes));
                while samples.len() > 2
                    && now.saturating_duration_since(samples[1].0) >= self.rate_over
                {
                    samples.pop_front();
                }
            }
        }
    }

    fn tick(&mut self, now: Instant) -> bool {
        let before = self.common.value;
        for interval in self.common.ended(now) {
            self.end(&interval);
        }
        self.common.value != before
    }

    fn halve(&mut self, now: Instant) -> bool {
        let before = self.common.value;
        self.tick(now);
        if self.common.failed {
            self.common.halved = Some(now);
        } else {
            // The limit was raised after a failure and failed again within
            // the time: it stays below for that time.
            if self.remembers
                && before > 1
                && self.raised > self.common.halved
                && self
                    .common
                    .halved
                    .is_some_and(|halved| now.saturating_duration_since(halved) < 2 * self.memory)
            {
                self.below = Some((now + self.memory, self.common.value.max(2)));
                // Again after that time, it is remembered twice as long.
                self.memory = (2 * self.memory).min(16 * MEMORY);
            } else if self.raised > self.common.halved {
                self.memory = MEMORY;
            }
            self.common.halve(now);
        }
        self.common.value != before
    }
}

/// A rule that does not see a failure among many answers: one that halves
/// the limit (a refusal, a timeout, a lost connection) is passed on only
/// when such failures are more than one in twenty of what ended in the
/// interval open now and the two before.
///
/// A share, not a number: 1 % of 200 answers a second is two refusals in
/// every interval, which two refusals in an interval would take for a
/// server that has enough. With fewer than 20 answers every failure is
/// passed on.
#[derive(Debug)]
pub(crate) struct Tolerant {
    rule: Box<dyn Rule>,
    interval: Duration,
    /// When each of the last answers and failures came.
    answers: VecDeque<Instant>,
    failures: VecDeque<Instant>,
    /// Whether the failures that do not halve the limit count too, a 500 or
    /// a connection that cannot be opened, and halve it when they are many.
    all: bool,
}

impl Tolerant {
    pub(crate) fn new(rule: Box<dyn Rule>, settings: &SchedulerSettings) -> Self {
        Self {
            rule,
            interval: settings.interval,
            answers: VecDeque::new(),
            failures: VecDeque::new(),
            all: false,
        }
    }

    pub(crate) fn of_all(self) -> Self {
        Self { all: true, ..self }
    }

    /// Counts a failure at `now`. Returns whether they are many.
    fn many(&mut self, now: Instant) -> bool {
        self.failures.push_back(now);
        self.forget(now);
        20 * self.failures.len() > self.answers.len() + self.failures.len()
    }

    fn forget(&mut self, now: Instant) {
        for times in [&mut self.answers, &mut self.failures] {
            while times
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) > 3 * self.interval)
            {
                times.pop_front();
            }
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

    fn add(&mut self, bytes: u64) {
        self.rule.add(bytes);
    }

    fn waited(&mut self) {
        self.rule.waited();
    }

    fn has_waited(&self) -> bool {
        self.rule.has_waited()
    }

    fn attempts(&mut self, now: Instant, attempts: &[Attempt], ended: &[Attempt]) {
        let answers = ended.iter().filter(|attempt| attempt.ok).count();
        self.answers.extend(std::iter::repeat_n(now, answers));
        self.rule.attempts(now, attempts, ended);
        // Those that halve the limit come through `halve`.
        let others = ended
            .iter()
            .filter_map(|attempt| attempt.failed)
            .filter(|failure| {
                self.all && matches!(failure, Failure::TransientStatus | Failure::ConnectFailed)
            })
            .count();
        for _ in 0..others {
            if self.many(now) {
                self.rule.halve(now);
            }
        }
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.rule.tick(now)
    }

    fn halve(&mut self, now: Instant) -> bool {
        if self.many(now) {
            self.rule.halve(now)
        } else {
            self.rule.tick(now)
        }
    }
}
