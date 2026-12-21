//! Reading the body of an answer: bounded by what was asked for (IO-15) and
//! by the minimum rate of D33 (IO-8).
//!
//! The read timeout bounds each read, not the answer: a server that sends a
//! byte now and then would keep a request alive for ever. So a body must
//! keep up a minimum rate, measured here on the bytes as they arrive, over
//! windows that follow each other from the end of the headers: a window in
//! which fewer bytes arrive than the rate asks fails the request with a
//! timeout. The check runs when a read returns, which the read timeout
//! guarantees at least once per read timeout. The clock is given, so that a
//! test controls it.

use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::Failure;

/// A clock, `Instant::now` outside tests.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The most bytes read in one call to the body's reader.
const READ_SIZE: u64 = 256 << 10;

/// The most bytes reserved ahead of a body, whatever its headers announce;
/// a longer body grows the buffer as it arrives.
const MAX_RESERVED: u64 = 64 << 20;

/// The minimum rate of a body (D33), checked at the end of each window.
#[derive(Debug)]
pub(crate) struct RateGuard {
    window: Duration,
    /// The bytes a window must receive; 0 turns the check off.
    min_bytes: u64,
    start: Instant,
    received: u64,
}

impl RateGuard {
    /// A guard whose first window starts at `now`. A rate or a window of 0
    /// turns the check off.
    pub(crate) fn new(min_rate: u64, window: Duration, now: Instant) -> Self {
        let min_bytes = u128::from(min_rate) * window.as_nanos() / 1_000_000_000;
        let min_bytes = if window.is_zero() {
            0
        } else {
            u64::try_from(min_bytes).unwrap_or(u64::MAX)
        };
        Self {
            window,
            min_bytes,
            start: now,
            received: 0,
        }
    }

    /// Records `bytes` received at `now`. Returns false when a window has
    /// ended in which fewer bytes than the minimum arrived; the bytes of a
    /// read that returns after the end of a window count for that window.
    pub(crate) fn record(&mut self, bytes: u64, now: Instant) -> bool {
        if self.min_bytes == 0 {
            return true;
        }
        self.received = self.received.saturating_add(bytes);
        while now.saturating_duration_since(self.start) >= self.window {
            if self.received < self.min_bytes {
                return false;
            }
            self.received = 0;
            self.start += self.window;
        }
        true
    }
}

/// How the body of an answer is read.
pub(crate) struct BodyRules<'a> {
    pub(crate) clock: &'a Clock,
    pub(crate) min_rate: u64,
    pub(crate) window: Duration,
}

impl BodyRules<'_> {
    /// Reads a body to its end, or to `limit` bytes: no other limit on its
    /// size (IO-15). `expected` only sizes the buffer.
    pub(crate) fn read(
        &self,
        body: ureq::Body,
        limit: Option<u64>,
        expected: u64,
    ) -> Result<Vec<u8>, (Failure, String)> {
        let mut reader = body.into_reader();
        let mut rate = RateGuard::new(self.min_rate, self.window, (self.clock)());
        let reserved = usize::try_from(expected.min(MAX_RESERVED)).unwrap_or(0);
        let mut bytes = Vec::with_capacity(reserved);
        loop {
            let room = match limit {
                Some(limit) => limit.saturating_sub(bytes.len() as u64).min(READ_SIZE),
                None => READ_SIZE,
            };
            if room == 0 {
                return Ok(bytes);
            }
            let filled = bytes.len();
            bytes.resize(filled + room as usize, 0);
            let read = loop {
                match reader.read(&mut bytes[filled..]) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    read => break read,
                }
            };
            let read = read.map_err(|e| super::classify(ureq::Error::from(e)))?;
            bytes.truncate(filled + read);
            if read == 0 {
                return Ok(bytes);
            }
            if !rate.record(read as u64, (self.clock)()) {
                return Err((Failure::Timeout, self.too_slow()));
            }
        }
    }

    /// Reads a short unused body, such as an error page, so that its
    /// connection goes back to the pool; a longer or slower one is dropped,
    /// and its connection with it.
    pub(crate) fn drain(&self, body: ureq::Body, limit: u64) {
        let _ = self.read(body, Some(limit), 0);
    }

    fn too_slow(&self) -> String {
        format!(
            "the body came slower than {} bytes per second over {} s",
            self.min_rate,
            self.window.as_secs_f64()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn a_body_at_the_minimum_rate_passes() {
        let start = Instant::now();
        let mut guard = RateGuard::new(1024, Duration::from_secs(60), start);
        // 1 KiB every second for ten minutes.
        for second in 1..=600 {
            assert!(guard.record(1024, at(start, second)), "{second}");
        }
    }

    #[test]
    fn a_window_below_the_rate_fails_at_its_end() {
        let start = Instant::now();
        let mut guard = RateGuard::new(1024, Duration::from_secs(60), start);
        // A byte every 29 s: under any read timeout of 30 s.
        assert!(guard.record(1, at(start, 29)));
        assert!(guard.record(1, at(start, 58)));
        assert!(!guard.record(1, at(start, 87)));
    }

    #[test]
    fn windows_follow_each_other() {
        let start = Instant::now();
        let mut guard = RateGuard::new(1000, Duration::from_secs(10), start);
        // The first window gets its 10,000 bytes at once, late in it.
        assert!(guard.record(10_000, at(start, 9)));
        // The second window, from 10 s to 20 s, gets 9,999.
        assert!(guard.record(9_999, at(start, 15)));
        assert!(!guard.record(0, at(start, 20)));
    }

    #[test]
    fn a_read_after_two_windows_fails_the_empty_one() {
        let start = Instant::now();
        let mut guard = RateGuard::new(1, Duration::from_secs(10), start);
        assert!(!guard.record(1_000_000, at(start, 25)));
    }

    #[test]
    fn a_rate_or_window_of_zero_turns_the_check_off() {
        let start = Instant::now();
        let mut off = RateGuard::new(0, Duration::from_secs(60), start);
        assert!(off.record(0, at(start, 1_000_000)));
        let mut off = RateGuard::new(1024, Duration::ZERO, start);
        assert!(off.record(0, at(start, 1_000_000)));
    }
}
