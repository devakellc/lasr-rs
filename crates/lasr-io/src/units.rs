//! The read units of a run (IO-12): LAZ chunks, COPC nodes and EPT tiles, each
//! needed by one chunk of the run or by several, fetched ahead of the chunks in
//! their order (IO-14), their bytes held until they are decoded.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::batch::BatchRead;
use crate::error::Error;

/// The read units that the chunks of a run need, as the plan knows them.
///
/// Making it hands the reads of every remote unit over, in the order of the
/// first chunk that needs each, those of one chunk merged where they lie close
/// (IO-10). They are fetched ahead as far as the bounds of what is held allow
/// ([`SchedulerSettings::max_held_bytes`](crate::SchedulerSettings::max_held_bytes)).
/// A unit that several chunks need is fetched once: it is kept until the last of
/// them has decoded it, within
/// [`SchedulerSettings::max_shared_bytes`](crate::SchedulerSettings::max_shared_bytes),
/// beyond which the units needed last are dropped, fetched again when their
/// turn comes and counted as such (IO-13).
///
/// Local units are read on the thread that asks for them, by each chunk that
/// needs them: what is read twice comes from the page cache of the system.
///
/// Chunks may be read by several threads at once and in any order; they are
/// meant to start in the order of their index (EN-24), which is that in which
/// their units are fetched. Dropping this gives up the units of the chunks not
/// read; those being read go on.
pub struct Units {
    reads: Arc<Vec<BatchRead>>,
    /// The units of each chunk, taken when it is read or skipped.
    chunks: Mutex<Vec<Vec<usize>>>,
    #[cfg(feature = "remote")]
    pub(crate) remote: Option<Arc<crate::scheduler::Store>>,
}

impl Units {
    /// The units `reads`, of which the chunk `i` needs those that `chunks[i]`
    /// names by their index.
    ///
    /// # Panics
    ///
    /// When a chunk names a unit that is not there.
    pub fn new(reads: Vec<BatchRead>, chunks: Vec<Vec<usize>>) -> Self {
        let named = chunks.iter().flatten().max();
        assert!(
            named.is_none_or(|unit| *unit < reads.len()),
            "a chunk names a unit that is not there"
        );
        Self {
            #[cfg(feature = "remote")]
            remote: crate::scheduler::Store::new(&reads, &chunks),
            reads: Arc::new(reads),
            chunks: Mutex::new(chunks),
        }
    }

    fn chunks(&self) -> MutexGuard<'_, Vec<Vec<usize>>> {
        self.chunks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The units of the chunk `chunk`, as they arrive, each once. A chunk is
    /// read once: a second time, as one that is not there, it has no unit.
    pub fn chunk(&self, chunk: usize) -> ChunkUnits {
        self.chunk_with(chunk, |_, _| false)
    }

    /// As [`chunk`](Self::chunk), where `is_spared` says of a chunk and a unit that
    /// the chunk will likely do without the bytes: when they were dropped they are
    /// fetched again only once it asks for them after all.
    pub fn chunk_with(&self, chunk: usize, is_spared: impl Fn(usize, usize) -> bool) -> ChunkUnits {
        let mut chunks = self.chunks();
        let units = chunks.get_mut(chunk).map(std::mem::take);
        let units: BTreeSet<usize> = units.unwrap_or_default().into_iter().collect();
        let left = units.len();
        #[cfg(feature = "remote")]
        let (units, remote) = match &self.remote {
            Some(store) => {
                let (remote, local) = units.into_iter().partition(|unit| store.reads(*unit));
                let next = chunks.get(chunk + 1).map_or(&[][..], Vec::as_slice);
                let remote: BTreeSet<usize> = remote;
                let wanted = |chunk: usize, units: &mut dyn Iterator<Item = usize>| {
                    units.filter(|&unit| !is_spared(chunk, unit)).collect()
                };
                let now = wanted(chunk, &mut remote.iter().copied());
                let next = wanted(chunk + 1, &mut next.iter().copied());
                (local, Some(store.open(chunk, remote, now, next)))
            }
            None => (units, None),
        };
        #[cfg(not(feature = "remote"))]
        drop(is_spared);
        ChunkUnits {
            reads: Arc::clone(&self.reads),
            left,
            local: units.into_iter().collect(),
            #[cfg(feature = "remote")]
            remote,
        }
    }

    /// The chunk `chunk` will not be read: what only it needs is not fetched.
    pub fn skip(&self, chunk: usize) {
        let units = self.chunks().get_mut(chunk).map(std::mem::take);
        self.give_up(units.into_iter().map(|units| (chunk, units)));
    }

    fn give_up(&self, chunks: impl Iterator<Item = (usize, Vec<usize>)>) {
        #[cfg(feature = "remote")]
        if let Some(store) = &self.remote {
            store.skip(
                chunks.flat_map(|(chunk, units)| units.into_iter().map(move |unit| (chunk, unit))),
            );
        }
        #[cfg(not(feature = "remote"))]
        drop(chunks);
    }
}

impl Drop for Units {
    fn drop(&mut self) {
        let chunks = std::mem::take(&mut *self.chunks());
        self.give_up(chunks.into_iter().enumerate());
    }
}

impl fmt::Debug for Units {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Units")
            .field("units", &self.reads.len())
            .finish_non_exhaustive()
    }
}

/// The units of one chunk, given as they arrive, by their index in what
/// [`Units::new`] was given, each with its bytes or its own error (IO-17), as a
/// [`Batch`](crate::Batch) gives its reads. Asking for the next may wait for the
/// network: a coordinator thread does, a thread of the pool never (EN-19).
///
/// Dropped before its end, it gives up the units it was not given.
pub struct ChunkUnits {
    reads: Arc<Vec<BatchRead>>,
    left: usize,
    local: VecDeque<usize>,
    #[cfg(feature = "remote")]
    remote: Option<crate::scheduler::OpenChunk>,
}

impl ChunkUnits {
    /// This unit, waited for whatever others arrive; `None` when it is not one of
    /// the chunk, or was given or given up.
    pub fn unit(&mut self, unit: usize) -> Option<Result<UnitBytes, Error>> {
        if let Some(at) = self.local.iter().position(|&local| local == unit) {
            self.local.remove(at);
            self.left -= 1;
            return Some(self.reads[unit].read_now().map(UnitBytes::from));
        }
        #[cfg(feature = "remote")]
        if let Some((_, bytes)) = self.remote.as_mut().and_then(|remote| remote.unit(unit)) {
            self.left -= 1;
            return Some(bytes);
        }
        None
    }

    /// The chunk does not need this unit after all.
    pub fn give_up(&mut self, unit: usize) {
        if let Some(at) = self.local.iter().position(|&local| local == unit) {
            self.local.remove(at);
            self.left -= 1;
        }
        #[cfg(feature = "remote")]
        if self
            .remote
            .as_mut()
            .is_some_and(|remote| remote.give_up(unit))
        {
            self.left -= 1;
        }
    }
}

impl Iterator for ChunkUnits {
    type Item = (usize, Result<UnitBytes, Error>);

    /// A remote unit that is here, else a local one read now, else the next
    /// remote one to arrive, waited for.
    fn next(&mut self) -> Option<Self::Item> {
        self.left = self.left.checked_sub(1)?;
        #[cfg(feature = "remote")]
        if let Some(unit) = self.remote.as_mut().and_then(|remote| remote.try_next()) {
            return Some(unit);
        }
        if let Some(unit) = self.local.pop_front() {
            return Some((unit, self.reads[unit].read_now().map(UnitBytes::from)));
        }
        #[cfg(feature = "remote")]
        if let Some(unit) = self.remote.as_mut().and_then(|remote| remote.next()) {
            return Some(unit);
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl fmt::Debug for ChunkUnits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChunkUnits")
            .field("left", &self.left)
            .finish_non_exhaustive()
    }
}

/// The bytes of a read unit: a LAZ chunk, a COPC node, an EPT tile. Those of a
/// remote unit count as held until this is dropped, or made a plain `Vec`
/// (IO-14): what decodes them drops them when it is done.
pub struct UnitBytes {
    bytes: Arc<Vec<u8>>,
    /// Dropped with the bytes, which it lets go of.
    use_of: Option<Box<dyn Send + Sync>>,
}

impl UnitBytes {
    /// The bytes that a scheduler gave, held as long as `held` lives.
    #[cfg(feature = "remote")]
    pub(crate) fn arrived((bytes, held): (Vec<u8>, Option<crate::scheduler::HeldBytes>)) -> Self {
        Self {
            bytes: Arc::new(bytes),
            use_of: held.map(|held| Box::new(held) as Box<dyn Send + Sync>),
        }
    }

    /// Bytes that count until `use_of` is dropped.
    #[cfg(feature = "remote")]
    pub(crate) fn in_use(bytes: Arc<Vec<u8>>, use_of: impl Send + Sync + 'static) -> Self {
        Self {
            bytes,
            use_of: Some(Box::new(use_of)),
        }
    }

    /// The bytes alone: they are no longer counted as held. They are copied when
    /// another chunk still needs them.
    pub fn into_vec(self) -> Vec<u8> {
        let Self { bytes, use_of } = self;
        let bytes = Arc::try_unwrap(bytes).unwrap_or_else(|bytes| bytes.to_vec());
        drop(use_of);
        bytes
    }
}

/// Bytes that no scheduler holds: read from a local file, or made.
impl From<Vec<u8>> for UnitBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes: Arc::new(bytes),
            use_of: None,
        }
    }
}

impl Deref for UnitBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for UnitBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnitBytes")
            .field("len", &self.bytes.len())
            .field("is_held", &self.use_of.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::ReadKind;
    use crate::location::Location;
    use crate::memory::MemorySource;
    use crate::source::ByteSource;

    /// Units that no scheduler serves are read by each chunk that needs them,
    /// also in a build without network access; a chunk is read once, and one
    /// that is not there has no unit.
    #[test]
    fn local_units_are_read_by_each_chunk() {
        let bytes: Vec<u8> = (0..100).collect();
        let name = Location::Local("a.laz".into());
        let source: Arc<dyn ByteSource> = Arc::new(MemorySource::new(name, bytes.clone()));
        let read =
            |start: u64| BatchRead::range(Arc::clone(&source), start..start + 10, ReadKind::Points);
        // A unit named twice by a chunk is given once.
        let units = Units::new(
            vec![read(0), read(10), read(20)],
            vec![vec![1, 0, 1], vec![2, 1], vec![2]],
        );
        for (chunk, wanted) in [(0, vec![0, 1]), (1, vec![1, 2])] {
            let given = units.chunk(chunk);
            assert_eq!(given.size_hint(), (2, Some(2)));
            let mut of_chunk = Vec::new();
            for (index, read) in given {
                assert_eq!(read.unwrap().into_vec(), bytes[index * 10..][..10]);
                of_chunk.push(index);
            }
            assert_eq!(of_chunk, wanted);
            assert_eq!(units.chunk(chunk).count(), 0);
        }
        units.skip(2);
        assert_eq!(units.chunk(2).count() + units.chunk(3).count(), 0);
        units.skip(9);
    }
}
