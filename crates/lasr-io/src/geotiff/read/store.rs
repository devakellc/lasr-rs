//! The strips and tiles of a raster that were unpacked, kept for the next read
//! up to a number of bytes, and shared by the threads.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// What a block takes beside its bytes, at most: its places in the two tables
/// below while these grow, and the counts of its [`Arc`].
pub(super) const ENTRY: u64 = 256;

/// Blocks by their number, of which the one that was not used for longest goes
/// first when there is no room.
#[derive(Default)]
pub(super) struct Store {
    /// The most bytes, [`ENTRY`] for each block included.
    most: u64,
    state: Mutex<State>,
    /// A block that a thread was unpacking is there, or will not come.
    done: Condvar,
}

/// Those of a block, also in the hands of who takes cells from them.
type Bytes = Arc<Vec<u8>>;

#[derive(Default)]
struct State {
    /// `None` while a thread unpacks it, else when it was used and its bytes.
    blocks: HashMap<u64, Option<(u64, Bytes)>>,
    /// The blocks that are held, by when they were used.
    used: BTreeMap<u64, u64>,
    bytes: u64,
    clock: u64,
}

impl Store {
    pub(super) fn new(most: u64) -> Self {
        Self {
            most,
            ..Self::default()
        }
    }

    pub(super) const fn most(&self) -> u64 {
        self.most
    }

    /// What a read takes blocks with.
    pub(super) const fn hand(&self) -> Hand<'_> {
        Hand { store: self }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The blocks of one read. A [`Task`] borrows it, and [`wait`](Self::wait) takes
/// it whole: who has a task cannot wait, which the compiler checks, so that no
/// two reads wait for each other.
pub(super) struct Hand<'a> {
    store: &'a Store,
}

impl Hand<'_> {
    /// The block `index` when it is held, or the task to unpack it, which nobody
    /// else has then.
    pub(super) fn claim(&self, index: u64) -> Claim<'_> {
        let state = &mut *self.store.lock();
        match state.blocks.get_mut(&index) {
            Some(Some((when, bytes))) => {
                state.used.remove(when);
                state.clock += 1;
                *when = state.clock;
                state.used.insert(state.clock, index);
                Claim::Held(bytes.clone())
            }
            Some(None) => Claim::Busy,
            None => {
                state.blocks.insert(index, None);
                Claim::Mine(Task { hand: self, index })
            }
        }
    }

    /// Waits until no other thread unpacks the block `index`. It may be held
    /// then, or not, and be another's again by the next [`claim`](Self::claim).
    pub(super) fn wait(&mut self, index: u64) {
        let mut state = self.store.lock();
        while let Some(None) = state.blocks.get(&index) {
            state = self
                .store
                .done
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// What a thread that wants a block gets.
pub(super) enum Claim<'a> {
    Held(Bytes),
    /// Another thread unpacks it.
    Busy,
    Mine(Task<'a>),
}

/// A block that this thread unpacks. Whatever ends that, an error or a panic,
/// those who wait for it go on: the task is another's then.
pub(super) struct Task<'a> {
    hand: &'a Hand<'a>,
    index: u64,
}

impl Task<'_> {
    /// Holds the bytes of the block, and gives them back.
    pub(super) fn done(self, bytes: Vec<u8>) -> Bytes {
        let bytes = Arc::new(bytes);
        let size = bytes.len() as u64 + ENTRY;
        let state = &mut *self.hand.store.lock();
        while state.bytes + size > self.hand.store.most {
            let Some((_, oldest)) = state.used.pop_first() else {
                return bytes;
            };
            if let Some(Some((_, bytes))) = state.blocks.remove(&oldest) {
                state.bytes -= bytes.len() as u64 + ENTRY;
            }
        }
        state.bytes += size;
        state.clock += 1;
        state.used.insert(state.clock, self.index);
        state
            .blocks
            .insert(self.index, Some((state.clock, bytes.clone())));
        bytes
    }
}

impl Drop for Task<'_> {
    fn drop(&mut self) {
        let mut state = self.hand.store.lock();
        if let Some(None) = state.blocks.get(&self.index) {
            state.blocks.remove(&self.index);
        }
        drop(state);
        self.hand.store.done.notify_all();
    }
}
