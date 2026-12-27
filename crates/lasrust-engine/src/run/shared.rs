//! The units that several chunks of a window need, decoded once, their points routed
//! to the chunks (IO-12, IO-50): pieces of plain files, nodes and tiles. All are
//! called pieces here.
//!
//! The first chunk that comes to a piece *claims* it: it decodes the piece, picks
//! its own points and, in the same job, those of every other chunk that will need
//! it, which wait here. Another chunk that comes to the piece meanwhile waits for
//! that, on its coordinator (EN-19), and one that comes later finds its points.
//! What waits is bounded: beyond the bound the points of the chunks that come last
//! go, and such a chunk decodes the piece again when its turn comes, for itself and
//! for those after it.
//!
//! Until the box of a piece of a file is known, the first chunk may decode it for
//! nothing: none of the points is its own, and what the others would take finds no
//! room. Where that is likely it looks at X and Y alone first, and leaves a piece that
//! it does not need to the others, who then know its box (IO-49).
//!
//! No chunk waits for ever. A piece that is one unit is decoded in one job of the
//! pool, which waits for nothing once the bytes are here. A file read through a
//! cursor takes many jobs, given by the coordinator of the chunk that claimed it,
//! which may itself wait for its turn in an output: only later chunks wait for it,
//! and an earlier one, for which it may be waiting, reads the piece by itself, as
//! it does when a later chunk still waits for the network. The bytes of a remote
//! piece are asked for in the place of the first chunk that needs it, for which
//! later ones wait; they are kept for the others beside their points (IO-12).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use lasrust_core::PointCloud;

use super::strays::Found;
use crate::runner::Error;

/// How often a chunk that waits for another looks whether the run ends: nobody
/// tells it.
const LOOK: Duration = Duration::from_millis(20);

/// The points of a chunk in one batch of a unit.
#[derive(Debug)]
pub(super) struct Part {
    /// Its first record in the file.
    pub(super) first: u64,
    /// The points that the chunk keeps, as their source has them, those of its
    /// buffer marked.
    pub(super) points: PointCloud,
    /// What the chunk found beside.
    pub(super) found: Found,
}

impl Part {
    /// The memory that it takes, roughly.
    fn held(&self) -> u64 {
        let attributes = self.points.schema().attributes();
        let width: usize = attributes.iter().map(|a| a.storage().size()).sum();
        // The clouds of many small parts are mostly their schemas.
        (self.points.len() * (width + 1) + 256 * (attributes.len() + 1)) as u64
    }
}

/// A piece that several chunks need.
#[derive(Debug)]
struct Piece {
    /// The places of the chunks that have not got their points, in order.
    without: BTreeSet<usize>,
    /// The points that wait, by the place of their chunk. While the piece is
    /// decoded they are not complete.
    ready: BTreeMap<usize, Vec<Part>>,
    /// The chunk that decodes it, and those it does so for.
    claimed: Option<(usize, BTreeSet<usize>)>,
    /// Whether who claimed it may still wait: for the network, or, when it takes
    /// many jobs, for anything.
    may_wait: bool,
    /// The chunk in whose place its bytes are asked for, until that has used them or
    /// ended.
    first: Option<usize>,
    /// Whether it takes many jobs to decode.
    is_serial: bool,
    /// Whether its bytes come over the network.
    is_remote: bool,
}

#[derive(Default)]
struct State {
    /// By the index of the unit in the window.
    pieces: BTreeMap<usize, Piece>,
    /// The bytes that wait, by the place of their chunk and the piece.
    waiting: BTreeMap<(usize, usize), u64>,
    held: u64,
    /// The first chunk for which there was no room, until half of it is free again:
    /// what is decoded for this one and those after it is likely to go.
    without_room: Option<usize>,
}

impl State {
    /// Forgets what waits for a chunk of a piece.
    fn forget(&mut self, place: usize, unit: usize) {
        self.held -= self.waiting.remove(&(place, unit)).unwrap_or(0);
        if let Some(piece) = self.pieces.get_mut(&unit) {
            piece.ready.remove(&place);
        }
    }

    /// Forgets a piece that no chunk needs any more.
    fn tidy(&mut self, unit: usize) {
        let is_over = |p: &Piece| p.without.is_empty() && p.ready.is_empty() && p.claimed.is_none();
        if self.pieces.get(&unit).is_some_and(is_over) {
            self.pieces.remove(&unit);
        }
    }

    fn lacks_room(&mut self, place: usize) {
        self.without_room = Some(self.without_room.map_or(place, |first| first.min(place)));
    }

    /// Makes room for a chunk by letting go what chunks after it wait for.
    /// Whether there is enough then.
    fn room(&mut self, place: usize, bytes: u64, most: u64) -> bool {
        while self.held.saturating_add(bytes) > most {
            let last = self.waiting.last_key_value().map(|(&key, _)| key);
            let Some((of, unit)) = last.filter(|&(of, _)| of > place) else {
                self.lacks_room(place);
                return false;
            };
            self.lacks_room(of);
            self.forget(of, unit);
            if let Some(piece) = self.pieces.get_mut(&unit) {
                piece.without.insert(of);
                if let Some((_, targets)) = &mut piece.claimed {
                    targets.remove(&of);
                }
            }
        }
        true
    }
}

/// The pieces that chunks of a window share.
pub(super) struct Shared {
    state: Mutex<State>,
    /// A piece was decoded, or a chunk needs one no more.
    changed: Condvar,
    /// The most bytes that wait.
    most: u64,
}

/// What a chunk does about a piece that it shares.
pub(super) enum Turn<'s> {
    /// Another decoded it: the points of the chunk, by their batches.
    Ready(Vec<Part>),
    /// It decodes it, for others too.
    Claimed(Claim<'s>),
    /// It decodes it for itself.
    Alone,
}

impl Shared {
    pub(super) fn new(most: u64) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            most,
        }
    }

    /// Adds a piece that these chunks need, by its index in the window. `is_remote`
    /// says that its bytes come over the network, in the place of the first of them.
    pub(super) fn add(&self, unit: usize, places: BTreeSet<usize>, is_remote: bool, serial: bool) {
        let piece = Piece {
            first: places.first().copied().filter(|_| is_remote),
            without: places,
            ready: BTreeMap::new(),
            claimed: None,
            may_wait: false,
            is_serial: serial,
            is_remote,
        };
        self.state().pieces.insert(unit, piece);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for a piece, and waits while another chunk decodes it. `goes_with`
    /// says of another chunk whether the attributes that this one decodes are its
    /// own too, and `check` whether to stop.
    pub(super) fn ask(
        &self,
        unit: usize,
        place: usize,
        goes_with: impl Fn(usize) -> bool,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Turn<'_>, Error> {
        let mut state = self.state();
        loop {
            let Some(piece) = state.pieces.get_mut(&unit) else {
                // Every chunk has got its points, this one none.
                return Ok(Turn::Ready(Vec::new()));
            };
            if !piece.without.contains(&place) {
                let mut parts = piece.ready.remove(&place).unwrap_or_default();
                parts.sort_unstable_by_key(|part| part.first);
                state.forget(place, unit);
                return Ok(Turn::Ready(parts));
            }
            let is_later = |by: usize| by > place && piece.may_wait;
            if piece.claimed.as_ref().is_some_and(|&(by, _)| is_later(by)) {
                drop(state);
                self.leave(unit, place);
                return Ok(Turn::Alone);
            }
            let waits = piece.claimed.is_some() || piece.first.is_some_and(|first| first < place);
            if !waits {
                piece.without.remove(&place);
                piece.first = piece.first.filter(|&first| first != place);
                let others = piece.without.iter().copied();
                let targets = others.filter(|&other| goes_with(other)).collect();
                piece.claimed = Some((place, targets));
                piece.may_wait = piece.is_serial || piece.is_remote;
                return Ok(Turn::Claimed(Claim {
                    shared: self,
                    unit,
                    progress: Mutex::default(),
                }));
            }
            let looked = self.changed.wait_timeout(state, LOOK);
            state = looked.unwrap_or_else(PoisonError::into_inner).0;
            check()?;
        }
    }

    /// Whether the points of a chunk wait here, or are being decoded.
    pub(super) fn has_points(&self, unit: usize, place: usize) -> bool {
        let state = self.state();
        state.pieces.get(&unit).is_none_or(|piece| {
            let claimed = piece.claimed.as_ref();
            !piece.without.contains(&place)
                || claimed.is_some_and(|(_, targets)| targets.contains(&place))
        })
    }

    /// A chunk does not need a piece, or not any more.
    pub(super) fn leave(&self, unit: usize, place: usize) {
        let mut state = self.state();
        state.forget(place, unit);
        if let Some(piece) = state.pieces.get_mut(&unit) {
            piece.without.remove(&place);
            piece.first = piece.first.filter(|&first| first != place);
            if let Some((_, targets)) = &mut piece.claimed {
                targets.remove(&place);
            }
        }
        state.tidy(unit);
        drop(state);
        self.changed.notify_all();
    }

    /// Whether no chunk needs a piece any more, and nothing waits.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        let state = self.state();
        state.pieces.is_empty() && state.held == 0
    }
}

#[derive(Default)]
struct Progress {
    given: u64,
    done: u64,
    is_all: bool,
}

/// A piece that a chunk decodes for others too. It is held by the jobs that do,
/// and by the coordinator while it still gives some. When the last lets go, the
/// others have their points, or, if a batch is missing, none of them has any and
/// the next that comes claims the piece.
pub(super) struct Claim<'s> {
    shared: &'s Shared,
    unit: usize,
    progress: Mutex<Progress>,
}

impl Claim<'_> {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The bytes are here: a piece that is one job waits for nothing any more.
    pub(super) fn has_bytes(&self) {
        let mut state = self.shared.state();
        if let Some(piece) = state.pieces.get_mut(&self.unit) {
            piece.may_wait = piece.is_serial;
        }
    }

    /// A batch of the piece goes to a job.
    pub(super) fn gives(&self) {
        self.progress().given += 1;
    }

    /// Every batch was given.
    pub(super) fn is_all(&self) {
        self.progress().is_all = true;
    }

    /// The job of a batch is done, and what it holds of others was put here.
    pub(super) fn is_done(&self) {
        self.progress().done += 1;
    }

    /// The chunks that the piece is decoded for beside the one that does.
    pub(super) fn others(&self) -> Vec<usize> {
        let state = self.shared.state();
        let claimed = state
            .pieces
            .get(&self.unit)
            .and_then(|p| p.claimed.as_ref());
        claimed.map_or_else(Vec::new, |(_, others)| others.iter().copied().collect())
    }

    /// Whether anything can wait for a chunk: not when what waits for chunks
    /// before it takes all the room.
    pub(super) fn has_room(&self, place: usize) -> bool {
        let mut state = self.shared.state();
        let last = state.waiting.last_key_value().map(|(&(of, _), _)| of);
        let has_room = state.held < self.shared.most || last.is_some_and(|last| last > place);
        if !has_room {
            state.lacks_room(place);
        }
        has_room
    }

    /// The chunks that would keep what is decoded for them now, as far as can be told.
    pub(super) fn keepers(&self) -> Vec<usize> {
        let first = {
            let mut state = self.shared.state();
            if state.held < self.shared.most / 2 {
                state.without_room = None;
            }
            state.without_room.unwrap_or(usize::MAX)
        };
        let mut others = self.others();
        others.retain(|&place| place < first);
        others
    }

    /// Gives a chunk nothing of the piece, which it will decode itself.
    pub(super) fn refuse(&self, place: usize) {
        let mut state = self.shared.state();
        state.forget(place, self.unit);
        if let Some(piece) = state.pieces.get_mut(&self.unit)
            && let Some((_, targets)) = &mut piece.claimed
        {
            targets.remove(&place);
        }
    }

    /// Lets points wait for a chunk.
    pub(super) fn put(&self, place: usize, part: Part) {
        let bytes = part.held();
        let mut state = self.shared.state();
        let claimed = state
            .pieces
            .get(&self.unit)
            .and_then(|p| p.claimed.as_ref());
        if !claimed.is_some_and(|(_, targets)| targets.contains(&place)) {
            return;
        }
        if !state.room(place, bytes, self.shared.most) {
            drop(state);
            self.refuse(place);
            return;
        }
        *state.waiting.entry((place, self.unit)).or_default() += bytes;
        state.held += bytes;
        if let Some(piece) = state.pieces.get_mut(&self.unit) {
            piece.ready.entry(place).or_default().push(part);
        }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let is_whole = {
            let progress = self.progress();
            progress.is_all && progress.given == progress.done
        };
        let mut state = self.shared.state();
        let claimed = state
            .pieces
            .get_mut(&self.unit)
            .and_then(|p| p.claimed.take());
        for place in claimed.into_iter().flat_map(|(_, targets)| targets) {
            if is_whole {
                if let Some(piece) = state.pieces.get_mut(&self.unit) {
                    piece.without.remove(&place);
                }
            } else {
                state.forget(place, self.unit);
            }
        }
        state.tidy(self.unit);
        drop(state);
        self.shared.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::{Scaling, Schema};

    use super::*;

    /// Those for which there was no room keep nothing until half of it is free.
    #[test]
    fn who_keeps_a_piece_follows_from_the_room() {
        let scaling = Scaling::new(0.01, 0.0).unwrap();
        let schema = Schema::new(scaling, scaling, scaling);
        let part = |points| Part {
            first: 0,
            points: PointCloud::new(schema.clone(), points),
            found: Found::None,
        };
        let bytes = part(100).held();
        let shared = Shared::new(bytes);
        for unit in 0..3 {
            shared.add(unit, (0..4).collect(), false, false);
        }
        let claimed = |unit| match shared.ask(unit, 0, |_| true, || Ok(())) {
            Ok(Turn::Claimed(claim)) => claim,
            _ => panic!("not claimed"),
        };
        let first = claimed(0);
        assert_eq!(first.keepers(), [1, 2, 3]);
        first.put(1, part(100));
        first.put(2, part(100));
        assert_eq!(first.others(), [1, 3]);
        let second = claimed(1);
        assert_eq!(second.keepers(), [1]);
        first.refuse(1);
        assert_eq!(second.keepers(), [1, 2, 3]);
        // And what makes room for an earlier one takes it from the last.
        second.put(3, part(100));
        second.put(2, part(100));
        assert_eq!(second.others(), [1, 2]);
        assert_eq!(claimed(2).keepers(), [1, 2]);
    }
}
