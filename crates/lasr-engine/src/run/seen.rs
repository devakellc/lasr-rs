//! What a job saw of a piece of a plain file before its chunk took it: where its
//! points lie, and those of them that are strays.
//!
//! The box of a piece is learned (IO-49) when a chunk takes the piece, so that the
//! strays of what later chunks pass over are counted, also when chunks fail: a
//! chunk that failed takes nothing any more. Until then the chunks that wait for
//! the piece ask here, and need not look again.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::strays::Found;
use crate::reads::{StoredBox, UnitId};

/// What was seen of a piece.
#[derive(Clone)]
pub(super) struct Glance {
    /// The box of its points.
    pub(super) held: StoredBox,
    pub(super) found: Found,
}

/// What was seen of the pieces of a run that no chunk took yet.
#[derive(Default)]
pub(super) struct Seen(Mutex<HashMap<(usize, UnitId), Glance>>);

impl Seen {
    fn all(&self) -> MutexGuard<'_, HashMap<(usize, UnitId), Glance>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn of(&self, source: usize, id: UnitId) -> Option<Glance> {
        self.all().get(&(source, id)).cloned()
    }

    pub(super) fn keep(&self, source: usize, id: UnitId, glance: Glance) {
        self.all().insert((source, id), glance);
    }

    /// Its box was learned.
    pub(super) fn forget(&self, source: usize, id: UnitId) {
        self.all().remove(&(source, id));
    }
}
