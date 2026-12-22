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

use std::time::{Duration, Instant};

use super::limit::Rule;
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
    /// The start of the oldest body in flight.
    oldest_body: Option<Instant>,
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
            oldest_body: None,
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

    fn end(&mut self, interval: &Ended) {
        let common = &mut self.common;
        if !interval.waited {
            // No baseline, nothing to grow for.
            return;
        }
        let start = interval.end.checked_sub(common.interval);
        let cap = if self.flowing && self.oldest_body.is_none_or(|body| Some(body) > start) {
            common.ceiling
        } else {
            common.cap(interval.bytes)
        };
        if interval.failed || common.held(interval.end) {
            self.state = ProbeState::Steady { wait: 0 };
        } else {
            self.state = match self.state {
                ProbeState::Probing { base, bytes } if !common.rose(interval.bytes, bytes) => {
                    common.value = base;
                    ProbeState::Steady { wait: PROBE_PAUSE }
                }
                ProbeState::Steady { wait } if wait > 0 => ProbeState::Steady { wait: wait - 1 },
                // Not probing, or the probe paid: probe once more.
                _ => {
                    let base = common.value;
                    common.value = common.grown(base).min(cap.max(base));
                    if common.value > base {
                        ProbeState::Probing {
                            base,
                            bytes: interval.bytes,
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

    fn oldest_body(&mut self, start: Option<Instant>) {
        self.oldest_body = start;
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
