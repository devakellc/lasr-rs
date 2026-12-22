//! The limit of requests in flight (IO-6, D40), as a state that is given the
//! time of each event and never reads a clock.
//!
//! The rule looks at intervals that follow each other from the start of the
//! run, and at two things in each: the bytes received, and whether requests
//! waited for a place under the limit. At the end of an interval in which
//! requests waited, and of no other:
//!
//! - the limit is **capped** at the rate of the interval over twice the
//!   minimum rate of D33, so that each request keeps twice that rate on
//!   average and none is cut for the number of the others;
//! - unless a failure halved the limit in the interval or less than the hold
//!   before its end, the limit is **probed**: raised by half, the raise kept
//!   and the next one made at once when the bytes of the next interval in
//!   which requests waited rose by the threshold over those of the interval
//!   before the raise; else the limit steps back, and the next probe waits
//!   for five such intervals.
//!
//! A throttling answer, a timeout or a lost connection halves the limit, at
//! most once in an interval, and holds it.
//!
//! An interval is closed by the first event at or after its end: an event
//! carries its own time, the limit is consulted only at events, and the
//! scheduler wakes at the end of each interval in which requests waited.

use std::time::{Duration, Instant};

use crate::settings::SchedulerSettings;

/// A rule that sets the limit of requests in flight: the one of IO-6
/// ([`Limit`]) in the product, others in the tests that compare them (D40).
/// It is given the time of each event and never reads a clock.
pub(crate) trait Rule: Send + std::fmt::Debug {
    /// The number of requests that may be in flight.
    fn get(&self) -> usize;
    /// When the interval open now ends; `None` when the limit never moves at
    /// the end of an interval.
    fn next_end(&self) -> Option<Instant>;
    /// `bytes` received in the interval open now.
    fn add(&mut self, bytes: u64);
    /// Requests waited for a place under the limit in the interval open
    /// now.
    fn waited(&mut self);
    /// Whether they did: what makes the end of the interval matter.
    fn has_waited(&self) -> bool;
    /// Closes the intervals that ended by `now`. Returns whether the limit
    /// changed.
    fn tick(&mut self, now: Instant) -> bool;
    /// A throttling answer, a timeout or a lost connection at `now`. Returns
    /// whether the limit changed.
    fn halve(&mut self, now: Instant) -> bool;
    /// The attempts in flight at `now`, and those that ended since they were
    /// last given, before each tick, which
    /// candidates of the comparison of P1-5c look at (OQ-38) and the rule of
    /// the product does not.
    #[cfg(test)]
    fn attempts(&mut self, _now: Instant, _attempts: &[Attempt], _ended: &[Attempt]) {}
}

/// An attempt, as the comparison of P1-5c shows it to a rule.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attempt {
    pub(crate) id: u64,
    pub(crate) started: Instant,
    /// When the headers of the answer that gives the object had arrived: not
    /// those of a redirect on the way, nor of an error page.
    pub(crate) body: Option<Instant>,
    /// The bytes of its body received so far.
    pub(crate) bytes: u64,
    /// Whether it ended with the bytes asked for.
    pub(crate) ok: bool,
    /// The failure it ended with, when it is one that is retried.
    pub(crate) failed: Option<crate::error::Failure>,
}

/// The limit of requests in flight of IO-6 and what moves it.
#[derive(Debug)]
pub(crate) struct Limit {
    value: usize,
    ceiling: usize,
    interval: Duration,
    threshold_percent: u32,
    growth_percent: u32,
    pause: u32,
    hold: Duration,
    /// The bytes that each request of the limit must bring in an interval,
    /// those of the minimum rate times the margin; 0 without a cap.
    share: u128,
    /// The start of the interval open now, and what happened in it: the
    /// bytes received, whether requests waited for a place, and whether a
    /// failure halved the limit.
    start: Instant,
    bytes: u64,
    waited: bool,
    failed: bool,
    /// When the last failure that halves the limit came.
    held_from: Option<Instant>,
    probe: Probe,
}

/// Where the limit is in its search for more.
#[derive(Clone, Copy, Debug)]
enum Probe {
    /// Not raised on trial: the next probe comes after `pause` more
    /// intervals in which requests waited.
    Steady { pause: u32 },
    /// Raised from `base`, after an interval that brought `bytes`.
    Raised { base: usize, bytes: u64 },
}

impl Probe {
    /// The next interval in which requests wait may raise the limit.
    const READY: Self = Self::Steady { pause: 0 };
}

impl Limit {
    /// The limit at the start of a run, `now`, whose first interval starts.
    /// `min_rate` is the rate under which a body is cut (D33), in bytes per
    /// second, 0 when none is.
    pub(crate) fn new(settings: &SchedulerSettings, min_rate: u64, now: Instant) -> Self {
        let ceiling = settings.ceiling();
        let share = u128::from(min_rate) * u128::from(settings.rate_margin_percent);
        // 2^64 × 2^32 × 2^94 does not fit: a share that large caps at 1.
        let share = share.saturating_mul(settings.interval.as_nanos()) / 100_000_000_000;
        Self {
            value: settings.initial_limit.clamp(1, ceiling),
            ceiling,
            interval: settings.interval,
            threshold_percent: settings.growth_threshold_percent,
            growth_percent: settings.growth_percent,
            pause: settings.probe_pause,
            hold: settings.hold_after_halving,
            share,
            start: now,
            bytes: 0,
            waited: false,
            failed: false,
            held_from: None,
            probe: Probe::READY,
        }
    }

    /// The end, at `end`, of an interval in which requests waited.
    fn close(&mut self, end: Instant) {
        let cap = self.cap();
        let held = self
            .held_from
            .is_some_and(|from| end.saturating_duration_since(from) < self.hold);
        self.probe = if self.failed || held {
            Probe::READY
        } else {
            match self.probe {
                Probe::Raised { base, bytes } if !self.rose(bytes) => {
                    self.value = base;
                    Probe::Steady { pause: self.pause }
                }
                Probe::Steady { pause } if pause > 0 => Probe::Steady { pause: pause - 1 },
                // Not on trial, or the raise paid: raise it, or once more.
                _ => {
                    let base = self.value;
                    self.value = self.grown().min(cap).max(base);
                    if self.value > base {
                        Probe::Raised {
                            base,
                            bytes: self.bytes,
                        }
                    } else {
                        Probe::READY
                    }
                }
            }
        };
        self.value = self.value.min(cap);
    }

    /// The highest limit under which each request has its share of the bytes
    /// of the interval open now, 1 at least.
    fn cap(&self) -> usize {
        u128::from(self.bytes)
            .checked_div(self.share)
            .map_or(self.ceiling, |cap| {
                usize::try_from(cap)
                    .unwrap_or(usize::MAX)
                    .clamp(1, self.ceiling)
            })
    }

    /// Whether the bytes of the interval open now rose by the threshold or
    /// more over `before`.
    fn rose(&self, before: u64) -> bool {
        let threshold = 100 + u128::from(self.threshold_percent);
        self.bytes > 0 && u128::from(self.bytes) * 100 >= u128::from(before) * threshold
    }

    /// The limit grown: its growth percentage of itself, rounded up, at most
    /// the ceiling.
    fn grown(&self) -> usize {
        let grown = (self.value as u128 * u128::from(self.growth_percent)).div_ceil(100);
        usize::try_from(grown)
            .unwrap_or(usize::MAX)
            .clamp(self.value, self.ceiling)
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

    fn add(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
    }

    fn waited(&mut self) {
        self.waited = true;
    }

    fn has_waited(&self) -> bool {
        self.waited
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Some(end) = self.next_end().filter(|end| now >= *end) else {
            return false;
        };
        let before = self.value;
        if self.waited {
            self.close(end);
        }
        self.bytes = 0;
        self.waited = false;
        self.failed = false;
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

    /// Halves the limit, to no less than 1, unless a failure did in the
    /// interval open now: the answers of requests sent together tell one
    /// state of the server. Each failure holds the limit from its own time.
    /// Without intervals each failure halves it.
    fn halve(&mut self, now: Instant) -> bool {
        let before = self.value;
        self.tick(now);
        if !self.failed {
            self.value = (self.value / 2).max(1);
        }
        self.failed = !self.interval.is_zero();
        self.held_from = Some(now);
        self.probe = Probe::READY;
        self.value != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: u64 = 1 << 10;

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    fn limit(start: Instant) -> Limit {
        Limit::new(&SchedulerSettings::default(), 1024, start)
    }

    /// A limit that starts at `initial`.
    fn limit_from(initial: usize, start: Instant) -> Limit {
        let settings = SchedulerSettings {
            initial_limit: initial,
            ..SchedulerSettings::default()
        };
        Limit::new(&settings, 1024, start)
    }

    /// Runs intervals from the one that starts `from` seconds after `start`:
    /// in each, requests wait and `per_interval[i]` KiB arrive; the limit
    /// after each has closed.
    fn run(limit: &mut Limit, start: Instant, from: u64, per_interval: &[u64]) -> Vec<usize> {
        let mut seen = Vec::new();
        for (i, kib) in per_interval.iter().enumerate() {
            let second = from + i as u64;
            limit.tick(at(start, second * 1000));
            limit.waited();
            limit.add(kib * KIB);
            limit.tick(at(start, second * 1000 + 1000));
            seen.push(limit.get());
        }
        seen
    }

    /// The numbers of IO-6, and the share of a request: twice 1 KiB/s.
    #[test]
    fn the_defaults_are_those_of_io6() {
        let limit = limit(Instant::now());
        assert_eq!((limit.get(), limit.ceiling), (8, 64));
        assert_eq!(limit.interval, Duration::from_secs(1));
        assert_eq!((limit.threshold_percent, limit.growth_percent), (10, 150));
        assert_eq!(limit.pause, 5);
        assert_eq!(limit.hold, Duration::from_secs(5));
        assert_eq!(limit.share, 2048);
    }

    /// While each raise pays, the next one follows at once: `ceil(1.5 ×
    /// limit)` at each end, up to the ceiling, where nothing is tried.
    #[test]
    fn the_limit_grows_by_half_while_raises_pay() {
        let start = Instant::now();
        let bytes = [1000, 1500, 2250, 3380, 5070, 7610, 9000, 9000];
        assert_eq!(
            run(&mut limit(start), start, 0, &bytes),
            [12, 18, 27, 41, 62, 64, 64, 64]
        );
        // From 1: 2, 3, 5, 8.
        assert_eq!(
            run(
                &mut limit_from(1, start),
                start,
                0,
                &[1000, 2000, 4000, 8000]
            ),
            [2, 3, 5, 8]
        );
    }

    /// A raise is kept when the bytes rose by 10 % or more: 1100 after 1000
    /// keeps it, 1099 does not; the limit then steps back and pauses for
    /// five intervals before the next raise, which is measured against the
    /// interval before it, not against the first.
    #[test]
    fn a_raise_that_brings_nothing_is_taken_back() {
        let start = Instant::now();
        assert_eq!(run(&mut limit(start), start, 0, &[1000, 1100]), [12, 18]);
        let mut limit = limit(start);
        let bytes = [1000, 1099, 5000, 5000, 5000, 5000, 5000, 2000, 2200, 2200];
        assert_eq!(
            run(&mut limit, start, 0, &bytes),
            [12, 8, 8, 8, 8, 8, 8, 12, 18, 12]
        );
    }

    /// An interval in which no request waited changes nothing and is no
    /// baseline, whatever it received: not for growth, not for the cap, not
    /// for the pause, and a raise on trial stays on trial.
    #[test]
    fn an_interval_without_demand_says_nothing() {
        let start = Instant::now();
        let mut limit = limit(start);
        for second in 0..4 {
            limit.tick(at(start, second * 1000));
            limit.add(second * 5000 * KIB);
        }
        limit.tick(at(start, 4000));
        assert_eq!(limit.get(), 8);
        // Raised to 12 on 1000 KiB, then idle for ten hours, a few bytes now
        // and then: the raise is judged by the next interval with demand.
        assert_eq!(run(&mut limit, start, 4, &[1000]), [12]);
        for hour in 1..=10 {
            limit.tick(at(start, hour * 3_600_000));
            limit.add(1);
        }
        assert_eq!(limit.get(), 12);
        assert_eq!(run(&mut limit, start, 36_001, &[1000]), [8]);
        // The pause of five counts intervals with demand only.
        assert_eq!(run(&mut limit, start, 40_000, &[1000; 3]), [8, 8, 8]);
        assert_eq!(
            run(&mut limit, start, 50_000, &[1000; 3]),
            [8, 8, 12],
            "the sixth interval with demand raises again"
        );
    }

    /// The cap: the KiB of an interval over 2, so that each request keeps
    /// 2 KiB/s. It lowers the limit at once, also in a pause and in a hold,
    /// bounds a raise, and is 1 at least.
    #[test]
    fn the_cap_keeps_twice_the_minimum_rate() {
        let start = Instant::now();
        // 20 KiB: 10 requests; a raise from 8 stops there.
        let mut slow = limit(start);
        assert_eq!(run(&mut slow, start, 0, &[20]), [10]);
        // 15 KiB caps at 7; then steady at 7, no raise to try.
        assert_eq!(run(&mut slow, start, 1, &[15, 15, 15]), [7, 7, 7]);
        // One byte short of a share does not count.
        let mut short = limit(start);
        short.waited();
        short.add(14 * KIB - 1);
        short.tick(at(start, 1000));
        assert_eq!(short.get(), 6);
        // Nothing received: 1.
        assert_eq!(run(&mut limit(start), start, 0, &[0]), [1]);
        // From the ceiling, while held.
        let mut held = limit_from(64, start);
        held.halve(start);
        assert_eq!(held.get(), 32);
        assert_eq!(run(&mut held, start, 0, &[40]), [20]);
        // Without a minimum rate, or without a margin, there is no cap.
        let mut free = Limit::new(&SchedulerSettings::default(), 0, start);
        assert_eq!(run(&mut free, start, 0, &[0]), [12]);
        let no_margin = SchedulerSettings {
            rate_margin_percent: 0,
            ..SchedulerSettings::default()
        };
        let mut free = Limit::new(&no_margin, 1024, start);
        assert_eq!(run(&mut free, start, 0, &[0]), [12]);
    }

    /// The failures of one interval halve the limit once, whatever their
    /// number; those of the next halve it again. 1 stays 1.
    #[test]
    fn an_interval_halves_the_limit_once() {
        let start = Instant::now();
        let mut limit = limit_from(64, start);
        for millis in [0, 1, 500, 999] {
            limit.halve(at(start, millis));
            assert_eq!(limit.get(), 32);
        }
        let mut seen = Vec::new();
        for second in 1..=6 {
            limit.halve(at(start, second * 1000));
            limit.halve(at(start, second * 1000));
            seen.push(limit.get());
        }
        assert_eq!(seen, [16, 8, 4, 2, 1, 1]);
    }

    /// The limit is not raised at an end less than 5 s after the last
    /// failure, whether it halved the limit or came after one that did; it
    /// is at the first end 5 s or more after it, exactly 5 s included. A
    /// raise on trial when the failure comes is forgotten.
    #[test]
    fn a_failure_holds_the_limit_for_five_seconds() {
        let start = Instant::now();
        let mut limit = limit(start);
        assert_eq!(run(&mut limit, start, 0, &[1000]), [12]);
        limit.halve(at(start, 1100));
        limit.halve(at(start, 1500));
        assert_eq!(limit.get(), 6);
        // The ends at 2 to 6 s are held until 6.5 s, whatever the bytes.
        assert_eq!(
            run(&mut limit, start, 1, &[1000, 2000, 4000, 8000, 9000, 9000]),
            [6, 6, 6, 6, 6, 9]
        );
        let mut exact = limit_from(8, start);
        exact.halve(at(start, 1000));
        assert_eq!(
            run(&mut exact, start, 1, &[1000, 1000, 1000, 1000, 1000]),
            [4, 4, 4, 4, 6]
        );
    }

    /// Also when no request waits in the interval of the failure and nothing
    /// holds the limit after it: the limit does not go back to what it was
    /// before the raise, above the halved one.
    #[test]
    fn a_failure_forgets_the_raise_on_trial() {
        let settings = SchedulerSettings {
            hold_after_halving: Duration::ZERO,
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let mut limit = Limit::new(&settings, 1024, start);
        assert_eq!(run(&mut limit, start, 0, &[1000]), [12]);
        limit.halve(at(start, 1500));
        assert_eq!(limit.get(), 6);
        assert_eq!(run(&mut limit, start, 2, &[500]), [9]);
    }

    /// The settings move the rule: another start, ceiling, interval,
    /// threshold, factor, pause, margin and hold.
    #[test]
    fn every_number_is_a_setting() {
        let settings = SchedulerSettings {
            initial_limit: 2,
            ceiling: 5,
            interval: Duration::from_millis(250),
            growth_threshold_percent: 50,
            growth_percent: 200,
            probe_pause: 1,
            rate_margin_percent: 400,
            hold_after_halving: Duration::from_millis(500),
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let mut limit = Limit::new(&settings, 1000, start);
        assert_eq!(limit.share, 1000);
        let mut quarter = 0;
        let mut next = |limit: &mut Limit, bytes: u64| {
            limit.tick(at(start, quarter * 250));
            limit.waited();
            limit.add(bytes);
            quarter += 1;
            limit.tick(at(start, quarter * 250));
            limit.get()
        };
        assert_eq!(next(&mut limit, 10_000), 4);
        // 14,999 is less than 50 % more: back to 2, one interval of pause.
        assert_eq!(next(&mut limit, 14_999), 2);
        assert_eq!(next(&mut limit, 10_000), 2);
        assert_eq!(next(&mut limit, 10_000), 4);
        // Twice 4 is 8, the ceiling is 5.
        assert_eq!(next(&mut limit, 15_000), 5);
        // A share is 1,000 bytes: 3,500 caps at 3.
        assert_eq!(next(&mut limit, 3_500), 3);
        // Halved at 1.5 s, held to 2 s: the ends at 1.75 s and, not less
        // than 0.5 s after it, at 2 s.
        limit.halve(at(start, 1500));
        assert_eq!(limit.get(), 1);
        assert_eq!(next(&mut limit, 10_000), 1);
        assert_eq!(next(&mut limit, 10_000), 2);
        // A start above the ceiling is the ceiling; zero is one.
        assert_eq!(limit_from(100, start).get(), 64);
        let zero = SchedulerSettings {
            initial_limit: 0,
            ceiling: 0,
            ..SchedulerSettings::default()
        };
        assert_eq!(Limit::new(&zero, 1024, start).get(), 1);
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
        let mut limit = Limit::new(&settings, 1024, start);
        assert_eq!(limit.next_end(), None);
        limit.waited();
        limit.add(1 << 30);
        assert!(!limit.tick(at(start, 10_000)));
        assert_eq!(limit.get(), 8);
        limit.halve(at(start, 10_000));
        limit.halve(at(start, 10_000));
        assert_eq!(limit.get(), 2);
    }

    /// Numbers at the ends of their types do not overflow.
    #[test]
    fn the_largest_settings() {
        let settings = SchedulerSettings {
            initial_limit: usize::MAX,
            ceiling: usize::MAX,
            interval: Duration::from_secs(1 << 40),
            growth_threshold_percent: u32::MAX,
            growth_percent: u32::MAX,
            rate_margin_percent: u32::MAX,
            hold_after_halving: Duration::MAX,
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let mut limit = Limit::new(&settings, u64::MAX, start);
        limit.waited();
        limit.add(u64::MAX);
        limit.add(u64::MAX);
        limit.halve(start);
        limit.tick(start + Duration::from_secs(1 << 41));
        assert_eq!(limit.get(), 1);
    }
}
