//! The time of a scheduler: the system's, or, in tests, a clock that only the
//! test moves, so that the rules of IO-6 and IO-9 are tested on computed
//! times, never on the wall clock.

use std::sync::Weak;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What a clock tells when it moves by itself: only a test clock does.
pub(crate) trait Listener: Send + Sync {
    /// The time moved.
    #[cfg_attr(not(test), allow(dead_code))]
    fn tick(&self);
}

/// The time of a scheduler.
#[derive(Clone)]
pub(crate) enum Clock {
    /// The system's monotonic clock.
    System,
    /// A clock that a test moves.
    #[cfg(test)]
    Manual(Arc<ManualClock>),
}

impl Clock {
    pub(crate) fn now(&self) -> Instant {
        match self {
            Self::System => Instant::now(),
            #[cfg(test)]
            Self::Manual(manual) => manual.now(),
        }
    }

    /// How long a thread that waits for `deadline`, or to be woken, may
    /// block before it looks at the clock again: until the deadline on the
    /// system clock; until woken on a test clock, which wakes its listeners
    /// when it moves.
    pub(crate) fn timeout(&self, deadline: Option<Instant>) -> Option<Duration> {
        match self {
            Self::System => {
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()))
            }
            #[cfg(test)]
            Self::Manual(_) => None,
        }
    }

    /// Tells `listener` when the clock moves by itself.
    pub(crate) fn listen(&self, listener: Weak<dyn Listener>) {
        match self {
            Self::System => drop(listener),
            #[cfg(test)]
            Self::Manual(manual) => manual
                .listeners
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(listener),
        }
    }
}

/// A clock that stands still until the test moves it. Moving it ticks every
/// scheduler that listens, on the test's thread, before it returns: the
/// intervals that ended are closed and the retries that are due are queued.
#[cfg(test)]
pub(crate) struct ManualClock {
    start: Instant,
    offset: Mutex<Duration>,
    /// The next look at the clock panics: a fault for the tests of what a
    /// panic does (EN-43).
    pub(crate) panics: AtomicBool,
    listeners: Mutex<Vec<Weak<dyn Listener>>>,
}

#[cfg(test)]
impl ManualClock {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
            panics: AtomicBool::new(false),
            listeners: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn now(&self) -> Instant {
        if self.panics.swap(false, Ordering::Relaxed) {
            panic!("a panic of the clock");
        }
        self.start + *self.offset.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The time since the clock was made.
    pub(crate) fn elapsed(&self) -> Duration {
        *self.offset.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves the clock by `by` and ticks its listeners.
    pub(crate) fn advance(&self, by: Duration) {
        *self.offset.lock().unwrap_or_else(PoisonError::into_inner) += by;
        let listeners: Vec<_> = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for listener in listeners {
            listener.tick();
        }
    }
}
