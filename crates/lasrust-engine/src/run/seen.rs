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

/// So many looks at a file in vain, beyond those that spared a piece, end them ...
const IN_VAIN: u32 = 4;
/// ... but for one piece of so many: the pieces of a file lie side by side, and the
/// next ones may be beside the chunk. A look costs two fifths to seven tenths of what
/// it can spare. So looks go on only where about half of them spare a piece, and
/// where none does, a file costs those four and then a tenth more at most.
const STILL: u32 = 8;

/// The looks at a file.
#[derive(Default)]
struct Looks {
    /// Those in vain less those that spared a piece, from 0 to [`IN_VAIN`].
    in_vain: u32,
    /// The pieces that were not looked at since the last look.
    without: u32,
}

/// What was seen of the pieces of a run that no chunk took yet.
#[derive(Default)]
pub(super) struct Seen {
    pieces: Mutex<HashMap<(usize, UnitId), Glance>>,
    looks: Mutex<HashMap<usize, Looks>>,
}

impl Seen {
    fn all(&self) -> MutexGuard<'_, HashMap<(usize, UnitId), Glance>> {
        self.pieces.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn looks(&self) -> MutexGuard<'_, HashMap<usize, Looks>> {
        self.looks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether to look at the next piece of a source, by what the last looks gave.
    pub(super) fn pays(&self, source: usize) -> bool {
        let mut all = self.looks();
        let looks = all.entry(source).or_default();
        if looks.in_vain < IN_VAIN {
            return true;
        }
        looks.without = (looks.without + 1) % STILL;
        looks.without == 0
    }

    /// Whether a look spared its chunk the piece, and those that would have kept it.
    pub(super) fn has_looked(&self, source: usize, spared: bool) {
        let mut all = self.looks();
        let looks = all.entry(source).or_default();
        looks.in_vain = if spared {
            looks.in_vain.saturating_sub(1)
        } else {
            IN_VAIN.min(looks.in_vain + 1)
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A file whose pieces are needed all the same is looked at now and then, and
    /// at each piece again while about half of the looks spare one.
    #[test]
    fn looks_in_vain_become_rare() {
        let seen = Seen::default();
        let mut looked = Vec::new();
        for piece in 0..42 {
            if seen.pays(0) {
                looked.push(piece);
                seen.has_looked(0, piece == 27 || piece > 35);
            }
        }
        assert_eq!(looked, [0, 1, 2, 3, 11, 19, 27, 28, 36, 37, 38, 39, 40, 41]);
        assert!(seen.pays(1), "another file");

        // Where one of four is spared, a look costs more than it gives.
        let looks = (0..100).filter(|piece| {
            let pays = seen.pays(2);
            if pays {
                seen.has_looked(2, piece % 4 == 3);
            }
            pays
        });
        assert_eq!(looks.count(), 17);
    }
}
