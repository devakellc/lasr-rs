//! Reads made in a given order by several threads, of which those after a
//! place may turn out to be needed by nobody: the headers of the files of a
//! catalog, once one of them failed (IO-45).

use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(feature = "remote")]
use crate::scheduler::{Waiting, give_up};

/// The end of what is still needed of an order, which only comes nearer, and
/// the remote reads that wait before it. Each belongs to a place in the order;
/// bringing the end nearer gives up those at or behind it, whose threads would
/// otherwise wait for bytes that nobody uses.
#[derive(Debug)]
pub(crate) struct Cutoff(Mutex<State>);

struct State {
    end: usize,
    #[cfg(feature = "remote")]
    waiting: Vec<(usize, Waiting)>,
}

impl Cutoff {
    /// Everything is needed.
    pub(crate) fn new() -> Self {
        Self(Mutex::new(State {
            end: usize::MAX,
            #[cfg(feature = "remote")]
            waiting: Vec::new(),
        }))
    }

    /// Whether what is at `place` is still needed.
    pub(crate) fn needs(&self, place: usize) -> bool {
        place < self.lock().end
    }

    /// Nothing at `end` or behind it is needed any more: its reads that wait
    /// end at once with [`Error::Cancelled`](crate::Error::Cancelled), and so
    /// does each that comes later. They are given up after the lock is let go.
    pub(crate) fn end_at(&self, end: usize) {
        let mut state = self.lock();
        if end >= state.end {
            return;
        }
        state.end = end;
        #[cfg(feature = "remote")]
        {
            let late = state.waiting.extract_if(.., |(place, _)| *place >= end);
            let late = late.map(|(_, reads)| reads).collect();
            drop(state);
            give_up(late);
        }
    }

    /// Reads for `place` are about to be handed to their scheduler. Returns
    /// whether they are still needed; if not, they are not to be.
    #[cfg(feature = "remote")]
    pub(crate) fn enter(&self, place: usize, reads: Waiting) -> bool {
        let mut state = self.lock();
        if place >= state.end {
            return false;
        }
        state.waiting.retain(|(_, reads)| reads.is_open());
        state.waiting.push((place, reads));
        true
    }

    /// The reads kept that may still wait.
    #[cfg(all(test, feature = "remote"))]
    pub(crate) fn kept(&self) -> usize {
        self.lock().waiting.len()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}
