//! The bounds of an answer's body, measured on the bytes that arrive from
//! the network (IO-8 with D33, IO-15).
//!
//! `ureq` reads inside one call for as long as the bytes it receives give no
//! body: chunk framing, trailers, a TLS record not yet complete. Each such
//! byte resets the read timeout, so a check made when the body reader
//! returns can be put off without end. The bounds are therefore checked on
//! the transport below TLS, [`Metered`], after every read from the socket,
//! which the read timeout ends at least once per read timeout:
//!
//! - the minimum rate of D33: over windows that follow each other from the
//!   end of the headers, the bytes received in a window must reach the rate
//!   times its length, or the call ends with a timeout;
//! - what an answer may send beyond its body: the bytes received less those
//!   of the body may not exceed an allowance, a setting of 1 MiB by default,
//!   plus a quarter of the body, or the call ends with a final error. The
//!   reads ahead of the body, at most two buffers of 128 KiB, are within the
//!   allowance, and so is framing that costs a quarter of what it frames or
//!   less: a TLS record of 16 KiB adds 22 bytes, a chunk of 1 KiB 7. Framing
//!   that costs a share `s` above a quarter is refused once the body passes
//!   1 MiB / (s - 0.25): chunks of fewer than about 24 bytes (8 MiB for
//!   chunks of 16 bytes), TLS records of fewer than about 88 bytes (TLS 1.3)
//!   or 116 bytes (TLS 1.2). Such answers are honest but rare; the allowance
//!   is a setting for them.
//!
//! The bytes that arrive in the read from the socket that brought the end of
//! the headers are not counted, since the meter starts with the body: up to
//! one read, 128 KiB, which arrived before the body started.
//!
//! A call blocks the thread that makes it, the body included, so the meter of
//! the call in flight is kept for its thread: [`Call`] installs it, and a
//! [`Metered`] transport finds it whatever the connection, pooled or new.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, NextTimeout, Transport,
};

/// A clock, `Instant::now` outside tests.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The bounds of a body.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The minimum rate, in bytes per second; 0 turns the check off.
    pub(crate) min_rate: u64,
    /// The window of the rate; 0 turns the check off.
    pub(crate) window: Duration,
    /// The bytes an answer may send beyond its body, besides a quarter of
    /// the body.
    pub(crate) overhead: u64,
}

/// Why a call was ended by its meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tripped {
    /// A window received fewer bytes than the minimum rate asks.
    TooSlow,
    /// The answer sent more beyond its body than allowed.
    TooMuch {
        /// The bytes beyond the body when the call ended.
        beyond: u64,
        /// The bytes of the body by then.
        body: u64,
    },
}

/// The minimum rate (D33), checked at the end of each window.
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

/// The meter of the call in flight on a thread.
struct Meter {
    clock: Clock,
    limits: Limits,
    /// Set when the body starts: the headers are bounded by `ureq`.
    body: Option<Body>,
    tripped: Option<Tripped>,
}

struct Body {
    rate: RateGuard,
    /// Bytes received from the network since the body started.
    received: u64,
    /// Bytes of the body handed to the reader.
    delivered: u64,
}

thread_local! {
    static CALL: RefCell<Option<Meter>> = const { RefCell::new(None) };
}

/// The meter of one call on this thread, from its request to the end of its
/// body; removed when dropped.
pub(crate) struct Call(());

impl Call {
    /// Installs the meter of a call. Until [`Call::body_starts`], nothing is
    /// checked: name resolution, connection and headers have their timeouts.
    pub(crate) fn start(clock: Clock, limits: Limits) -> Self {
        CALL.with(|call| {
            *call.borrow_mut() = Some(Meter {
                clock,
                limits,
                body: None,
                tripped: None,
            });
        });
        Self(())
    }

    /// The headers have arrived: the bytes received from now on are checked.
    pub(crate) fn body_starts(&self) {
        CALL.with(|call| {
            if let Some(meter) = call.borrow_mut().as_mut() {
                let now = (meter.clock)();
                meter.body = Some(Body {
                    rate: RateGuard::new(meter.limits.min_rate, meter.limits.window, now),
                    received: 0,
                    delivered: 0,
                });
            }
        });
    }

    /// Bytes of the body handed to its reader.
    pub(crate) fn delivered(&self, bytes: u64) {
        CALL.with(|call| {
            if let Some(body) = call.borrow_mut().as_mut().and_then(|m| m.body.as_mut()) {
                body.delivered = body.delivered.saturating_add(bytes);
            }
        });
    }

    /// Why the meter ended the call, if it did.
    pub(crate) fn tripped(&self) -> Option<Tripped> {
        CALL.with(|call| call.borrow().as_ref().and_then(|meter| meter.tripped))
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        CALL.with(|call| *call.borrow_mut() = None);
    }
}

/// Records `bytes` received from the network by this thread, and ends the
/// call when a bound is passed.
fn received(bytes: u64) -> Result<(), ureq::Error> {
    CALL.with(|call| {
        let mut call = call.borrow_mut();
        let Some(meter) = call.as_mut() else {
            return Ok(());
        };
        let Some(body) = meter.body.as_mut() else {
            return Ok(());
        };
        body.received = body.received.saturating_add(bytes);
        if !body.rate.record(bytes, (meter.clock)()) {
            meter.tripped = Some(Tripped::TooSlow);
            return Err(ureq::Error::Timeout(ureq::Timeout::RecvBody));
        }
        let beyond = body.received.saturating_sub(body.delivered);
        if beyond > meter.limits.overhead.saturating_add(body.delivered / 4) {
            meter.tripped = Some(Tripped::TooMuch {
                beyond,
                body: body.delivered,
            });
            return Err(ureq::Error::Other(Box::new(std::io::Error::other(
                "the answer sent too much beyond its body",
            ))));
        }
        Ok(())
    })
}

/// A transport whose reads from the network are measured: the socket,
/// below TLS and below the tunnel of a proxy.
#[derive(Debug)]
pub(crate) struct Metered<T>(T);

impl<T: Transport> Transport for Metered<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.0.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        // Nothing consumes input during the read, so what it adds is the
        // growth of the unconsumed input.
        let before = self.0.buffers().input().len();
        let progress = self.0.await_input(timeout)?;
        let after = self.0.buffers().input().len();
        received(after.saturating_sub(before) as u64)?;
        Ok(progress)
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}

/// Wraps the socket that `ureq`'s `TcpConnector` opens, the second transport
/// of its output, in a [`Metered`] transport. The first is a connection made
/// before, the tunnel of a proxy over a socket already wrapped, and is left
/// as it is so that no byte is counted twice.
#[derive(Debug)]
pub(crate) struct MeteringConnector;

impl<A: Transport, B: Transport> Connector<Either<A, B>> for MeteringConnector {
    type Out = Either<A, Metered<B>>;

    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<Either<A, B>>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|transport| match transport {
            Either::A(made_before) => Either::A(made_before),
            Either::B(socket) => Either::B(Metered(socket)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use ureq::unversioned::transport::LazyBuffers;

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

    /// A clock the test moves.
    struct Manual {
        start: Instant,
        offset: Mutex<Duration>,
    }

    impl Manual {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                start: Instant::now(),
                offset: Mutex::new(Duration::ZERO),
            })
        }

        fn advance(&self, by: Duration) {
            *self.offset.lock().unwrap() += by;
        }

        fn clock(self: &Arc<Self>) -> Clock {
            let manual = Arc::clone(self);
            Arc::new(move || manual.start + *manual.offset.lock().unwrap())
        }
    }

    /// A transport that receives, at each read, the next of the given
    /// arrivals: what a socket gives, without a socket.
    #[derive(Debug)]
    struct Script {
        buffers: LazyBuffers,
        arrivals: VecDeque<usize>,
    }

    impl Script {
        fn new(arrivals: impl IntoIterator<Item = usize>) -> Self {
            Self {
                buffers: LazyBuffers::new(1 << 20, 1024),
                arrivals: arrivals.into_iter().collect(),
            }
        }
    }

    impl Transport for Script {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(&mut self, _: usize, _: NextTimeout) -> Result<(), ureq::Error> {
            Ok(())
        }

        fn await_input(&mut self, _: NextTimeout) -> Result<bool, ureq::Error> {
            let bytes = self.arrivals.pop_front().unwrap_or(0);
            let free = self.buffers.input_append_buf();
            free[..bytes].fill(b'x');
            self.buffers.input_appended(bytes);
            Ok(bytes > 0)
        }

        fn is_open(&mut self) -> bool {
            true
        }
    }

    fn limits() -> Limits {
        Limits {
            min_rate: 1024,
            window: Duration::from_secs(60),
            overhead: 1 << 20,
        }
    }

    /// Reads one arrival through the metered transport, the clock moved by
    /// `step` first, and hands `deliver` bytes of it to the body. Consuming
    /// the input keeps the buffer free, as `ureq` does.
    fn read(
        transport: &mut Metered<Script>,
        call: &Call,
        manual: &Manual,
        step: Duration,
        deliver: u64,
    ) -> Result<bool, ureq::Error> {
        manual.advance(step);
        let read = transport.await_input(NextTimeout::default());
        let available = transport.buffers().input().len();
        transport.buffers().input_consume(available);
        call.delivered(deliver);
        read
    }

    /// A byte a second, whatever it carries for the body (framing, trailers,
    /// a TLS record not yet complete): the call ends at the end of the first
    /// window, 60 bytes having come where 60 KiB were due (D33).
    #[test]
    fn bytes_that_give_no_body_still_keep_the_rate() {
        let manual = Manual::new();
        let call = Call::start(manual.clock(), limits());
        call.body_starts();
        let mut transport = Metered(Script::new([1; 100]));
        for second in 1..60 {
            let read = read(&mut transport, &call, &manual, Duration::from_secs(1), 0);
            assert!(read.is_ok(), "{second}");
        }
        let read = read(&mut transport, &call, &manual, Duration::from_secs(1), 0);
        assert!(matches!(read, Err(ureq::Error::Timeout(_))), "{read:?}");
        assert_eq!(call.tripped(), Some(Tripped::TooSlow));
    }

    /// The same bytes at the minimum rate pass, and the reads, not the
    /// body reader, are what is counted.
    #[test]
    fn bytes_at_the_minimum_rate_pass() {
        let manual = Manual::new();
        let call = Call::start(manual.clock(), limits());
        call.body_starts();
        let mut transport = Metered(Script::new([1024; 600]));
        for second in 0..600 {
            let read = read(&mut transport, &call, &manual, Duration::from_secs(1), 1024);
            assert!(read.is_ok(), "{second}");
        }
        assert_eq!(call.tripped(), None);
    }

    /// Bytes that arrive fast and give no body, endless trailers, end the
    /// call when they pass the allowance; a body that comes with them raises
    /// it by a quarter of itself.
    #[test]
    fn what_an_answer_sends_beyond_its_body_is_bounded() {
        let manual = Manual::new();
        let call = Call::start(manual.clock(), limits());
        call.body_starts();
        let mut transport = Metered(Script::new([64 << 10; 100]));
        // 16 reads of 64 KiB reach the allowance of 1 MiB; the 17th passes it.
        for _ in 0..16 {
            assert!(read(&mut transport, &call, &manual, Duration::ZERO, 0).is_ok());
        }
        let read17 = read(&mut transport, &call, &manual, Duration::ZERO, 0);
        assert!(matches!(read17, Err(ureq::Error::Other(_))), "{read17:?}");
        assert_eq!(
            call.tripped(),
            Some(Tripped::TooMuch {
                beyond: 17 << 16,
                body: 0
            })
        );
        drop(call);

        // A body of 4 MiB raises the allowance to 2 MiB: 6 MiB received
        // with it pass, 64 KiB more do not.
        let call = Call::start(manual.clock(), limits());
        call.body_starts();
        call.delivered(4 << 20);
        let mut transport = Metered(Script::new([64 << 10; 97]));
        for _ in 0..96 {
            assert!(read(&mut transport, &call, &manual, Duration::ZERO, 0).is_ok());
        }
        assert!(read(&mut transport, &call, &manual, Duration::ZERO, 0).is_err());
    }

    /// Before the body, nothing is checked: the headers have their own
    /// timeout. Without a call, a transport is not measured at all.
    #[test]
    fn only_the_body_of_a_call_is_measured() {
        let manual = Manual::new();
        let mut transport = Metered(Script::new([1; 10]));
        assert!(transport.await_input(NextTimeout::default()).is_ok());
        let call = Call::start(manual.clock(), limits());
        let hour = Duration::from_secs(3600);
        for _ in 0..5 {
            assert!(read(&mut transport, &call, &manual, hour, 0).is_ok());
        }
        assert_eq!(call.tripped(), None);
    }
}
