//! An output whose pieces are written in the order of the chunks, whatever the
//! order in which they are made (EN-30).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::error::Error;
use super::pool::caught;
use super::spill::{Extent, Space, Spill};
use super::stop::{Place, Stop};

/// A piece of an ordered output in its final encoded form: bytes, which can
/// wait in a spill file, and what is known of them, which stays in memory and
/// should be small.
pub trait Piece: Send {
    /// Takes the bytes out, and leaves none.
    fn take_bytes(&mut self) -> Vec<u8>;

    /// Gets the bytes back that were taken out.
    fn put_bytes(&mut self, bytes: Vec<u8>);

    /// The memory that the bytes hold: the capacity of their `Vec`.
    fn held(&self) -> usize;
}

impl Piece for Vec<u8> {
    fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(self)
    }

    fn put_bytes(&mut self, bytes: Vec<u8>) {
        *self = bytes;
    }

    fn held(&self) -> usize {
        self.capacity()
    }
}

/// What writes the pieces of an ordered output, one call at a time, on the
/// thread of any chunk. A panic or an error ends the run, also when it goes on
/// after failed chunks: nothing is written after it.
pub trait Commit<P>: Send {
    /// Writes the next piece of `chunk`. Pieces come in the order of the
    /// chunks, and in a chunk in the order in which it gave them.
    ///
    /// # Errors
    ///
    /// The output cannot be written.
    fn piece(&mut self, chunk: usize, piece: P) -> Result<(), Error>;

    /// Called once for each chunk, in their order, after its last piece, also
    /// for a chunk without any. `complete` is false for a chunk that failed in
    /// a run that keeps going (EN-44): the output takes back what it wrote of
    /// it.
    ///
    /// # Errors
    ///
    /// The output cannot be written.
    fn end_chunk(&mut self, chunk: usize, complete: bool) -> Result<(), Error>;

    /// What the sink calls: [`end_chunk`](Self::end_chunk), unless an output says more. One
    /// that takes long to end a chunk asks `check` now and then, which gives
    /// [`Error::Interrupted`] once a signal ended the run (EN-45), to be given back.
    ///
    /// # Errors
    ///
    /// Those of [`end_chunk`](Self::end_chunk), and of `check`.
    fn end_chunk_asking(
        &mut self,
        chunk: usize,
        complete: bool,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let _ = check;
        self.end_chunk(chunk, complete)
    }
}

impl<P, C: Commit<P> + ?Sized> Commit<P> for &mut C {
    fn piece(&mut self, chunk: usize, piece: P) -> Result<(), Error> {
        (**self).piece(chunk, piece)
    }

    fn end_chunk(&mut self, chunk: usize, complete: bool) -> Result<(), Error> {
        (**self).end_chunk(chunk, complete)
    }

    fn end_chunk_asking(
        &mut self,
        chunk: usize,
        complete: bool,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<(), Error> {
        (**self).end_chunk_asking(chunk, complete, check)
    }
}

/// The memory for the pieces of an output that wait, when nobody gives
/// another. It is reserved from the budget (EN-23).
pub const WAITING_MEMORY: u64 = 64 << 20;
/// The bytes of a spill file, when nobody gives another number.
pub const SPILL_BYTES: u64 = 16 << 30;

/// An ordered output of a run (EN-30). It is given to
/// [`Runner::run`](super::Runner::run), once, and chunks give it pieces with
/// [`Chunk::push`](super::Chunk::push). It borrows what writes, which the
/// caller has back after the run, to finish the file or to remove it.
///
/// A piece whose turn it is goes to what writes, on the thread that gave it.
/// Another waits in memory, up to a limit, then in the spill file, up to its
/// limit; when both are full the thread that gives it waits. The piece that all
/// wait for never waits itself: the chunk that it comes from is the first that
/// has not ended, which was started before the others, and gives its pieces in
/// their order.
pub struct OrderedSink<'a, P> {
    /// The most bytes in memory.
    memory: u64,
    spill: Option<Spill>,
    /// The number of the run that has it, 0 before.
    run: AtomicU64,
    state: Mutex<State<'a, P>>,
    /// The next piece is another, there is more room, or the run ends.
    changed: Condvar,
}

struct State<'a, P> {
    /// What writes: `None` while a thread writes with it, and after it failed.
    commit: Option<Box<dyn Commit<P> + 'a>>,
    /// No piece is written any more: a write failed, or the run ends before the
    /// next one.
    over: bool,
    /// The next piece to write: its chunk and its number in the chunk.
    next: (usize, u64),
    waiting: BTreeMap<(usize, u64), Waiting<P>>,
    /// The number of pieces that the chunks that run gave, and of those that
    /// ended with what else is known then.
    given: BTreeMap<usize, u64>,
    ended: BTreeMap<usize, End>,
    /// The bytes of the pieces in memory, with [`Self::ENTRY`] for each piece
    /// that waits, there or in the file.
    held: u64,
    space: Space,
    /// Whether the spill file takes no more, since it could not be written.
    closed: bool,
}

struct Waiting<P> {
    piece: P,
    place: Place,
    /// Where the bytes are when they are not in the piece.
    spilled: Option<Extent>,
    /// What `held` counts for it.
    counted: u64,
}

struct End {
    pieces: u64,
    place: Place,
    complete: bool,
}

/// The next thing to do for a thread that writes.
enum Next<P> {
    Piece(Waiting<P>),
    End(End),
}

impl<P> State<'_, P> {
    /// What a piece that waits takes beside its bytes, and more.
    const ENTRY: u64 = 128 + size_of::<Waiting<P>>() as u64;

    fn next(&mut self) -> Option<Next<P>> {
        if let Some(waiting) = self.waiting.remove(&self.next) {
            return Some(Next::Piece(waiting));
        }
        let (chunk, piece) = self.next;
        let end = self.ended.get(&chunk).filter(|end| end.pieces == piece);
        end.is_some()
            .then(|| self.ended.remove(&chunk).map(Next::End))?
    }

    /// Ends it: drops what waits.
    fn end(&mut self) {
        self.over = true;
        self.waiting.clear();
        self.ended.clear();
        self.held = 0;
        self.space = Space::default();
    }
}

/// An output that failed, and where.
pub(super) type Failed = (Place, Error);

impl<'a, P: Piece> OrderedSink<'a, P> {
    /// An output that `commit` writes, with pieces that wait in at most
    /// `memory` bytes, beside one for each chunk that runs, then in `spill`. A
    /// quarter of the memory is for the places of the pieces in the file, when
    /// there is one.
    pub fn new(commit: &'a mut dyn Commit<P>, memory: u64, spill: Option<Spill>) -> Self {
        Self::owning(Box::new(commit), memory, spill)
    }

    /// As [`new`](Self::new), for one that keeps what writes: a caller that needs
    /// something of it after the run shares that with it.
    pub fn owning(commit: Box<dyn Commit<P> + 'a>, memory: u64, spill: Option<Spill>) -> Self {
        Self {
            memory,
            spill,
            run: AtomicU64::new(0),
            state: Mutex::new(State {
                commit: Some(commit),
                over: false,
                next: (0, 0),
                waiting: BTreeMap::new(),
                given: BTreeMap::new(),
                ended: BTreeMap::new(),
                held: 0,
                space: Space::default(),
                closed: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State<'a, P>> {
        // Nothing of a caller runs under the lock.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the run of this number has it.
    pub(super) fn is_of(&self, run: u64) -> bool {
        self.run.load(Ordering::SeqCst) == run
    }

    /// The bytes that wait in memory, as they are counted.
    #[cfg(test)]
    pub(super) fn held(&self) -> u64 {
        self.state().held
    }

    /// What is counted for a piece beside its bytes.
    #[cfg(test)]
    pub(super) const ENTRY: u64 = State::<P>::ENTRY;

    /// Whether pieces are in the spill file.
    #[cfg(test)]
    pub(crate) fn spilled(&self) -> bool {
        !self.state().space.is_empty()
    }

    /// Takes the next piece of `chunk`, and waits while there is no room for
    /// it, unless the chunk is stopped. The caller asks `stop` afterwards.
    pub(super) fn push(&self, stop: &Stop, place: Place, mut piece: P) -> Result<(), Failed> {
        let mut state = self.state();
        let given = state.given.entry(place.chunk).or_default();
        let key = (place.chunk, *given);
        *given += 1;
        let entry = State::<P>::ENTRY;
        loop {
            if state.over || stop.stops(place.chunk) {
                return Ok(());
            }
            let spill = self.spill.as_ref().filter(|_| !state.closed);
            let room = match spill {
                Some(_) => self.memory - self.memory / 4,
                None => self.memory,
            };
            let counted = entry.saturating_add(piece.held() as u64);
            // The piece whose turn it is needs no room: it is written next, by
            // this thread or by the one that writes now.
            if key == state.next || state.held.saturating_add(counted) <= room {
                state.held = state.held.saturating_add(counted);
                let waiting = Waiting {
                    piece,
                    place,
                    spilled: None,
                    counted,
                };
                state.waiting.insert(key, waiting);
                break;
            }
            // The places of the pieces in the file are in memory too.
            if let Some(spill) = spill
                && state.held.saturating_add(entry) <= self.memory
            {
                let bytes = piece.take_bytes();
                if let Some(extent) = state.space.take(bytes.len(), spill.most()) {
                    state.held += entry;
                    drop(state);
                    let written = spill.write(&extent, &bytes);
                    state = self.state();
                    if state.over {
                        return Ok(());
                    }
                    if written.is_ok() {
                        let waiting = Waiting {
                            piece,
                            place,
                            spilled: Some(extent),
                            counted: entry,
                        };
                        state.waiting.insert(key, waiting);
                        break;
                    }
                    // A disk that is full, or fails: the file takes no more,
                    // and nothing is lost, since the piece is still here.
                    state.held -= entry;
                    state.space.give_back(&extent);
                    state.closed = true;
                    piece.put_bytes(bytes);
                    continue;
                }
                piece.put_bytes(bytes);
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(state);
        self.write(stop)
    }

    /// Writes what is next, piece after piece, unless another thread does:
    /// that one sees what was added before it stops.
    fn write(&self, stop: &Stop) -> Result<(), Failed> {
        let mut state = self.state();
        loop {
            if state.over {
                return Ok(());
            }
            let Some(mut commit) = state.commit.take() else {
                return Ok(());
            };
            let Some(next) = state.next() else {
                state.commit = Some(commit);
                return Ok(());
            };
            let place = match &next {
                Next::Piece(waiting) => waiting.place,
                Next::End(end) => end.place,
            };
            if stop.is_before(place) {
                state.end();
                self.changed.notify_all();
                return Ok(());
            }
            drop(state);
            let (done, extent, counted, after) = match next {
                Next::Piece(waiting) => {
                    let Waiting {
                        mut piece,
                        spilled,
                        counted,
                        ..
                    } = waiting;
                    let done = match (&spilled, &self.spill) {
                        (Some(extent), Some(spill)) => {
                            spill.read(extent).map(|bytes| piece.put_bytes(bytes))
                        }
                        _ => Ok(()),
                    };
                    let done =
                        done.and_then(|()| caught(|| commit.piece(place.chunk, piece)).flatten());
                    (done, spilled, counted, None)
                }
                Next::End(end) => {
                    let check = || match stop.signal() {
                        Some(signal) => Err(Error::Interrupted(signal)),
                        None => Ok(()),
                    };
                    let ended =
                        caught(|| commit.end_chunk_asking(place.chunk, end.complete, &check));
                    let done = ended.flatten();
                    (done, None, 0, Some((place.chunk + 1, 0)))
                }
            };
            state = self.state();
            if let Err(error) = done {
                state.end();
                self.changed.notify_all();
                return Err((place, error));
            }
            state.commit = Some(commit);
            state.held -= counted;
            if let Some(extent) = extent {
                state.space.give_back(&extent);
            }
            state.next = after.unwrap_or((state.next.0, state.next.1 + 1));
            self.changed.notify_all();
        }
    }
}

/// An ordered output of any kind of piece, as a run has them: every
/// [`OrderedSink`], and nothing else.
pub trait Ordered: sealed::Ordered {}

impl<P: Piece> Ordered for OrderedSink<'_, P> {}

/// How many chunks, from the first on, all of these outputs have written to their end:
/// none of them can fail for one of these any more.
pub(crate) fn chunks_written(sinks: &[&dyn Ordered]) -> usize {
    let each = sinks.iter().map(|sink| sink.chunks_written());
    each.min().unwrap_or(usize::MAX)
}

pub(super) mod sealed {
    use super::super::stop::{Place, Stop};
    use super::Failed;

    pub trait Ordered: Sync {
        /// Marks that a run, of this number, has it: false when one had it
        /// before.
        fn use_once(&self, run: u64) -> bool;
        /// Says that a chunk gives no piece any more.
        fn end_chunk(&self, stop: &Stop, place: Place, complete: bool) -> Result<(), Failed>;
        /// Lets every thread that waits look at the stop again.
        fn wake(&self);
        /// Whether every piece of these many chunks was written.
        fn has_ended(&self, chunks: usize) -> bool;
        /// How many chunks, from the first on, were written to their end: an error of
        /// this output is that of a later one.
        fn chunks_written(&self) -> usize;
    }
}

impl<P: Piece> sealed::Ordered for OrderedSink<'_, P> {
    fn use_once(&self, run: u64) -> bool {
        self.run
            .compare_exchange(0, run, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn end_chunk(&self, stop: &Stop, place: Place, complete: bool) -> Result<(), Failed> {
        let mut state = self.state();
        let end = End {
            pieces: state.given.remove(&place.chunk).unwrap_or(0),
            place,
            complete,
        };
        if !state.over {
            state.ended.insert(place.chunk, end);
        }
        drop(state);
        self.write(stop)
    }

    fn wake(&self) {
        // The lock, so that no thread is between its look and its wait.
        drop(self.state());
        self.changed.notify_all();
    }

    fn has_ended(&self, chunks: usize) -> bool {
        let state = self.state();
        state.next == (chunks, 0) && state.waiting.is_empty()
    }

    fn chunks_written(&self) -> usize {
        self.state().next.0
    }
}

impl<P> fmt::Debug for OrderedSink<'_, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrderedSink")
            .field("memory", &self.memory)
            .field("spill", &self.spill)
            .finish_non_exhaustive()
    }
}
