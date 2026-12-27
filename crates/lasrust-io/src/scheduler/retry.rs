//! The waits before retries (IO-9): exponential back-off with jitter, the
//! jitter coming from a source that tests replace.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;
use std::time::Duration;

/// The lowest and highest jitter factor of IO-9.
const JITTER: (f64, f64) = (0.5, 1.5);

/// The wait before retry `k`, counted from 0: `base × 2^k × u`, at most
/// `max` (IO-9). `u` is the jitter, drawn uniformly in [0.5, 1.5], and
/// clamped there.
pub(crate) fn backoff(base: Duration, max: Duration, k: u32, u: f64) -> Duration {
    let u = if u.is_nan() {
        1.0
    } else {
        u.clamp(JITTER.0, JITTER.1)
    };
    // In nanoseconds, which is exact for the waits of the defaults: 0.2 s
    // times a power of two times 0.5, 1 or 1.5 are integers.
    let wait = base.as_nanos() as f64 * 2f64.powi(k.min(1024) as i32) * u;
    let max = max.as_nanos() as f64;
    let nanos = wait.min(max).round();
    Duration::from_nanos(if nanos >= u64::MAX as f64 {
        u64::MAX
    } else {
        nanos as u64
    })
}

/// The source of the jitter of IO-9: numbers uniform in [0.5, 1.5].
pub(crate) struct Jitter(Box<dyn FnMut() -> f64 + Send>);

impl Jitter {
    /// Pseudo-random numbers (SplitMix64) from a seed that the standard
    /// library draws for each process: no dependency, and two runs do not
    /// retry in step.
    pub(crate) fn random() -> Self {
        let mut state = RandomState::new().hash_one(0x6c61_7372_u64);
        Self(Box::new(move || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            // 53 bits: a number in [0, 1), then in [0.5, 1.5).
            JITTER.0 + (z >> 11) as f64 / (1u64 << 53) as f64
        }))
    }

    /// The given factors in turn, the last one repeated.
    #[cfg(test)]
    pub(crate) fn fixed(factors: impl IntoIterator<Item = f64>) -> Self {
        let factors: Vec<f64> = factors.into_iter().collect();
        let mut next = 0;
        Self(Box::new(move || {
            let factor = factors.get(next).or(factors.last()).copied().unwrap_or(1.0);
            next += 1;
            factor
        }))
    }

    /// The next factor.
    pub(crate) fn draw(&mut self) -> f64 {
        (self.0)()
    }
}

impl fmt::Debug for Jitter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Jitter")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// Retry k waits 0.2 s × 2^k × u: the five retries of the defaults.
    #[test]
    fn the_waits_of_io9() {
        let base = ms(200);
        let max = Duration::from_secs(20);
        let middle: Vec<_> = (0..5).map(|k| backoff(base, max, k, 1.0)).collect();
        assert_eq!(middle, [ms(200), ms(400), ms(800), ms(1600), ms(3200)]);
        let low: Vec<_> = (0..5).map(|k| backoff(base, max, k, 0.5)).collect();
        assert_eq!(low, [ms(100), ms(200), ms(400), ms(800), ms(1600)]);
        let high: Vec<_> = (0..5).map(|k| backoff(base, max, k, 1.5)).collect();
        assert_eq!(high, [ms(300), ms(600), ms(1200), ms(2400), ms(4800)]);
    }

    /// No wait passes 20 s: with the defaults, from retry 7 at the highest
    /// jitter (0.2 × 128 × 1.5 = 38.4 s) and retry 7 at the middle (25.6 s).
    #[test]
    fn waits_stop_at_the_maximum() {
        let base = ms(200);
        let max = Duration::from_secs(20);
        assert_eq!(backoff(base, max, 6, 1.5), Duration::from_millis(19_200));
        assert_eq!(backoff(base, max, 7, 1.5), max);
        assert_eq!(backoff(base, max, 7, 1.0), max);
        assert_eq!(backoff(base, max, 6, 1.0), ms(12_800));
        assert_eq!(backoff(base, max, u32::MAX, 1.0), max);
        assert_eq!(
            backoff(base, Duration::MAX, u32::MAX, 1.0).as_secs(),
            u64::MAX / 1_000_000_000
        );
    }

    /// A factor outside [0.5, 1.5] is clamped; a base of zero never waits.
    #[test]
    fn factors_are_clamped() {
        let base = ms(200);
        let max = Duration::from_secs(20);
        assert_eq!(backoff(base, max, 0, 0.0), ms(100));
        assert_eq!(backoff(base, max, 0, 9.0), ms(300));
        assert_eq!(backoff(base, max, 0, f64::NAN), ms(200));
        assert_eq!(backoff(Duration::ZERO, max, 4, 1.5), Duration::ZERO);
    }

    /// The random source stays in [0.5, 1.5) and spreads over it.
    #[test]
    fn random_factors_are_in_range_and_spread() {
        let mut jitter = Jitter::random();
        let mut below = 0;
        for _ in 0..10_000 {
            let u = jitter.draw();
            assert!((0.5..1.5).contains(&u), "{u}");
            if u < 1.0 {
                below += 1;
            }
        }
        // A fair source puts about half below 1; this bound fails with a
        // probability far below 1e-20.
        assert!((4_000..6_000).contains(&below), "{below}");
    }

    #[test]
    fn fixed_factors_repeat_the_last() {
        let mut jitter = Jitter::fixed([0.5, 1.5]);
        assert_eq!(
            [jitter.draw(), jitter.draw(), jitter.draw()],
            [0.5, 1.5, 1.5]
        );
    }
}
