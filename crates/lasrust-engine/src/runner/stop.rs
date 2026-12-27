//! Where a run stops: the same place for the same input, whatever the threads
//! do (EN-43).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::error::Error;
use crate::platform::Signal;

/// A place in the order in which one thread alone would run the chunks: a
/// chunk, and a step in it. Every piece that a chunk gives to an output is a
/// step, whichever output it is, and so is what ends the chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub(super) chunk: usize,
    pub(super) step: u64,
}

/// The first error of a run, first in the order of [`Place`].
#[derive(Debug)]
pub struct Stop {
    first: Mutex<Option<(Place, Error)>>,
    /// The chunk of `first`: from it on, chunks stop.
    chunk: AtomicUsize,
    interrupted: OnceLock<Signal>,
}

impl Stop {
    pub(super) fn new() -> Self {
        Self {
            first: Mutex::new(None),
            chunk: AtomicUsize::new(usize::MAX),
            interrupted: OnceLock::new(),
        }
    }

    fn first(&self) -> MutexGuard<'_, Option<(Place, Error)>> {
        self.first.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes an error, unless one is known that comes before it.
    pub(super) fn fail(&self, place: Place, error: Error) {
        let mut first = self.first();
        if first.as_ref().is_none_or(|(known, _)| place < *known) {
            *first = Some((place, error));
            self.chunk.store(place.chunk, Ordering::SeqCst);
        }
    }

    pub(super) fn interrupt(&self, signal: Signal) {
        self.interrupted.get_or_init(|| signal);
    }

    /// The signal that interrupted the run.
    pub(super) fn signal(&self) -> Option<Signal> {
        self.interrupted.get().copied()
    }

    pub(super) fn is_interrupted(&self) -> bool {
        self.interrupted.get().is_some()
    }

    /// Whether the run ends early.
    pub(super) fn is_set(&self) -> bool {
        self.is_interrupted() || self.chunk.load(Ordering::SeqCst) != usize::MAX
    }

    /// Whether `chunk` stops: the run was interrupted, or the first error is
    /// of this chunk or of one before it. The chunks before the error go on,
    /// since one of them may fail too, and its error would then be the first.
    pub(super) fn stops(&self, chunk: usize) -> bool {
        self.is_interrupted() || chunk >= self.chunk.load(Ordering::SeqCst)
    }

    /// Whether the run stops before it reaches `place`.
    pub(super) fn is_before(&self, place: Place) -> bool {
        self.is_interrupted()
            || self
                .first()
                .as_ref()
                .is_some_and(|(first, _)| *first < place)
    }

    pub(super) fn into_first(self) -> Option<(Place, Error)> {
        self.first
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
