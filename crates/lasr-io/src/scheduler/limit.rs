//! The limit of requests in flight (IO-6), as a state that is given the time
//! of each event and never reads a clock.
//!
//! The bytes received are summed over intervals that follow each other from
//! the start of the run. An interval is closed by the first event at or
//! after its end, which then compares its bytes with those of the interval
//! before: an event carries its own time, and the limit is consulted only at
//! events, so this is the comparison at the end of the interval that IO-6
//! describes. The interval before the first one received nothing.

use std::time::{Duration, Instant};

use crate::settings::SchedulerSettings;

/// A rule that sets the limit of requests in flight: the one of IO-6
/// ([`Limit`]) in the product, others in the tests that compare them
/// (OQ-37). It is given the time of each event and never reads a clock.
pub(crate) trait Rule: Send + std::fmt::Debug {
    /// The number of requests that may be in flight.
    fn get(&self) -> usize;
    /// The highest limit.
    fn ceiling(&self) -> usize;
    /// When the interval open now ends; `None` when the limit never grows.
    fn next_end(&self) -> Option<Instant>;
    /// `bytes` received in the interval open now.
    fn add(&mut self, bytes: u64);
    /// Requests waited for a place under the limit in the interval open
    /// now. The rule of IO-6 does not look at it.
    fn waited(&mut self) {}
    /// Closes the intervals that ended by `now`. Returns whether the limit
    /// changed.
    fn tick(&mut self, now: Instant) -> bool;
    /// A throttling answer, a timeout or a lost connection at `now`.
    fn halve(&mut self, now: Instant) -> bool;
}

/// The limit of requests in flight of IO-6 and what moves it.
#[derive(Debug)]
pub(crate) struct Limit {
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
}

impl Limit {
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
        }
    }

    /// The number of requests that may be in flight.
    pub(crate) fn get(&self) -> usize {
        self.value
    }

    /// The highest limit.
    pub(crate) fn ceiling(&self) -> usize {
        self.ceiling
    }

    /// When the interval open now ends; `None` when the limit never grows.
    pub(crate) fn next_end(&self) -> Option<Instant> {
        if self.interval.is_zero() {
            return None;
        }
        self.start.checked_add(self.interval)
    }

    /// `bytes` received in the interval open now.
    pub(crate) fn add(&mut self, bytes: u64) {
        self.current = self.current.saturating_add(bytes);
    }

    /// Closes the intervals that ended by `now`. At the end of each, the
    /// limit grows when its bytes grew enough over those of the interval
    /// before, unless it was halved less than the hold before that end.
    /// Returns whether the limit changed.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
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

    /// `bytes` received at `now`. Returns whether the limit changed, which
    /// it does only when an interval ended before them.
    #[cfg(test)]
    pub(crate) fn received(&mut self, now: Instant, bytes: u64) -> bool {
        let changed = self.tick(now);
        self.add(bytes);
        changed
    }

    /// A throttling answer, a timeout or a lost connection at `now`: the
    /// limit is halved, to no less than 1, and does not grow at the end of
    /// an interval that ends less than the hold after `now`.
    pub(crate) fn halve(&mut self, now: Instant) -> bool {
        let before = self.value;
        self.tick(now);
        self.value = (self.value / 2).max(1);
        self.halved = Some(now);
        self.value != before
    }
}

impl Rule for Limit {
    fn get(&self) -> usize {
        Limit::get(self)
    }

    fn ceiling(&self) -> usize {
        Limit::ceiling(self)
    }

    fn next_end(&self) -> Option<Instant> {
        Limit::next_end(self)
    }

    fn add(&mut self, bytes: u64) {
        Limit::add(self, bytes);
    }

    fn tick(&mut self, now: Instant) -> bool {
        Limit::tick(self, now)
    }

    fn halve(&mut self, now: Instant) -> bool {
        Limit::halve(self, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    /// Bytes `per_interval[i]` received in interval `i`, half a second in;
    /// the limit after each interval has closed.
    fn run(limit: &mut Limit, start: Instant, per_interval: &[u64]) -> Vec<usize> {
        let mut seen = Vec::new();
        for (i, bytes) in per_interval.iter().enumerate() {
            let i = i as u64;
            limit.received(at(start, i * 1000 + 500), *bytes);
            limit.tick(at(start, (i + 1) * 1000));
            seen.push(limit.get());
        }
        seen
    }

    #[test]
    fn the_defaults_are_those_of_io6() {
        let settings = SchedulerSettings::default();
        let start = Instant::now();
        let limit = Limit::new(&settings, start);
        assert_eq!(limit.get(), 8);
        assert_eq!(limit.ceiling, 64);
        assert_eq!(limit.interval, Duration::from_secs(1));
        assert_eq!(limit.hold, Duration::from_secs(5));
    }

    /// Each interval grows by half over the one before: the limit becomes
    /// `ceil(1.5 × limit)` at each end, up to the ceiling. The interval
    /// before the first received nothing, so the first grows.
    #[test]
    fn the_limit_grows_by_half_up_to_the_ceiling() {
        let start = Instant::now();
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        let bytes = [100, 150, 225, 338, 507, 761, 1142, 1713];
        assert_eq!(
            run(&mut limit, start, &bytes),
            [12, 18, 27, 41, 62, 64, 64, 64]
        );
        // From 1: 2, 3, 5, 8.
        let settings = SchedulerSettings {
            initial_limit: 1,
            ..SchedulerSettings::default()
        };
        let mut limit = Limit::new(&settings, start);
        assert_eq!(run(&mut limit, start, &[1, 2, 4, 8]), [2, 3, 5, 8]);
    }

    /// Growth needs 10 % or more: 110 after 100 grows, 109 does not; an
    /// interval without bytes never grows, nor one after it with as many.
    #[test]
    fn growth_needs_the_threshold() {
        let start = Instant::now();
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        // 100 grows over nothing; 110 is 10 % more; 120 is 9.09 % more.
        assert_eq!(run(&mut limit, start, &[100, 110, 120]), [12, 18, 18]);
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        assert_eq!(run(&mut limit, start, &[100, 109, 0, 0]), [12, 12, 12, 12]);
    }

    /// A halving holds the limit for 5 s: the ends of intervals less than
    /// 5 s after it do not grow it, the first end 5 s after it does.
    #[test]
    fn a_halving_holds_the_limit_for_five_seconds() {
        let start = Instant::now();
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        limit.received(at(start, 100), 1000);
        // Halved at 0.5 s: 8 becomes 4, held until 5.5 s.
        assert!(limit.halve(at(start, 500)));
        assert_eq!(limit.get(), 4);
        let mut seen = Vec::new();
        for second in 1..=8u64 {
            // Every interval brings twice the bytes of the one before.
            limit.received(at(start, second * 1000 + 1), 1000 << second);
            seen.push(limit.get());
        }
        // The ends at 1 to 5 s are held; 6 s is the first end at or after
        // 5.5 s; then 7 and 8 s grow it too.
        assert_eq!(seen, [4, 4, 4, 4, 4, 6, 9, 14]);
    }

    /// The hold counts from the halving to the end of the interval: an end
    /// exactly 5 s after it grows.
    #[test]
    fn an_end_exactly_at_the_hold_grows() {
        let start = Instant::now();
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        limit.halve(at(start, 1000));
        // Growing bytes in the intervals that end at 2 to 6 s.
        for second in 1..=5u64 {
            limit.received(at(start, second * 1000 + 999), 1000 * second);
        }
        // The ends at 2 to 5 s were held.
        assert_eq!(limit.get(), 4);
        limit.tick(at(start, 6000));
        assert_eq!(limit.get(), 6);
    }

    #[test]
    fn halving_stops_at_one() {
        let start = Instant::now();
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        let mut seen = Vec::new();
        for _ in 0..5 {
            limit.halve(start);
            seen.push(limit.get());
        }
        assert_eq!(seen, [4, 2, 1, 1, 1]);
        // From the ceiling: 64 halves to 32.
        let settings = SchedulerSettings {
            initial_limit: 64,
            ..SchedulerSettings::default()
        };
        let mut limit = Limit::new(&settings, start);
        assert_eq!(limit.get(), 64);
        limit.halve(start);
        assert_eq!(limit.get(), 32);
    }

    /// Hours without events close in one step, and the interval after them
    /// is compared with an empty one.
    #[test]
    fn long_idle_periods_are_empty_intervals() {
        let start = Instant::now();
        let mut limit = Limit::new(&SchedulerSettings::default(), start);
        limit.received(at(start, 500), 1000);
        limit.received(at(start, 1500), 1000);
        // 1000 after 1000: no growth after the first interval's 8 → 12.
        limit.tick(at(start, 2000));
        assert_eq!(limit.get(), 12);
        // Ten hours later, a few bytes: they grow over the empty interval
        // before theirs once it ends.
        let later = 36_000_000;
        limit.received(at(start, later + 10), 1);
        assert_eq!(limit.get(), 12);
        limit.tick(at(start, later + 1000));
        assert_eq!(limit.get(), 18);
    }

    /// The settings move the rule: another start, ceiling, interval,
    /// threshold, factor and hold.
    #[test]
    fn every_number_is_a_setting() {
        let settings = SchedulerSettings {
            initial_limit: 2,
            ceiling: 5,
            interval: Duration::from_millis(250),
            growth_threshold_percent: 50,
            growth_percent: 200,
            hold_after_halving: Duration::from_millis(500),
            ..SchedulerSettings::default()
        };
        let start = Instant::now();
        let mut limit = Limit::new(&settings, start);
        limit.received(at(start, 100), 100);
        limit.tick(at(start, 250));
        assert_eq!(limit.get(), 4);
        // 149 is less than 50 % more than 100.
        limit.received(at(start, 300), 149);
        limit.tick(at(start, 500));
        assert_eq!(limit.get(), 4);
        // 300 is 101 % more than 149: twice 4 is 8, the ceiling is 5.
        limit.received(at(start, 600), 300);
        limit.tick(at(start, 750));
        assert_eq!(limit.get(), 5);
        // Halved at 0.8 s: held until 1.3 s.
        limit.halve(at(start, 800));
        assert_eq!(limit.get(), 2);
        limit.received(at(start, 900), 1000);
        limit.tick(at(start, 1000));
        limit.received(at(start, 1100), 2000);
        limit.tick(at(start, 1250));
        assert_eq!(limit.get(), 2);
        limit.received(at(start, 1300), 4000);
        limit.tick(at(start, 1500));
        assert_eq!(limit.get(), 4);
        // A start above the ceiling is the ceiling; zero is one.
        let high = SchedulerSettings {
            initial_limit: 100,
            ..SchedulerSettings::default()
        };
        assert_eq!(Limit::new(&high, start).get(), 64);
        let zero = SchedulerSettings {
            initial_limit: 0,
            ceiling: 0,
            ..SchedulerSettings::default()
        };
        assert_eq!(Limit::new(&zero, start).get(), 1);
    }
}
