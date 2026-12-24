//! Reads handed over at once, whose bytes come back as they arrive: the
//! nodes of a COPC query, whose ranges of one object the I/O scheduler may
//! merge (IO-10), and the tiles of an EPT query, whole objects of one host.
//! Each read says whether it is metadata or point data (IO-11, IO-13).
//!
//! The reads of a remote source opened by [`ByteSources`] go to the I/O
//! scheduler of the run (section 5.2), which fetches them on its own
//! threads; the others, local files among them, are read on the thread that
//! asks the batch for them, one at a time, when no remote read is ready
//! (IO-5). Asking a batch for its next read may therefore wait for the
//! network: a thread of the computation pool never does (EN-19), a
//! coordinator thread may.
//!
//! [`ByteSources`]: crate::ByteSources

use std::collections::VecDeque;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use crate::error::Error;
use crate::source::ByteSource;
use crate::units::UnitBytes;

/// What a read is for: metadata, which IO-11 caches, or point data, which
/// IO-13 counts apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReadKind {
    /// Small metadata: a header and its records, a COPC hierarchy page,
    /// `ept.json`, an EPT hierarchy file. A remote object keeps it for the
    /// run (IO-11): asked for again, it is not requested again, as long as
    /// what is kept stays within its bound (D135).
    Metadata,
    /// Point data: LAZ chunks, COPC nodes, EPT tiles. Never kept by the
    /// scheduler; [`Units`](crate::Units) keeps those that several chunks need.
    Points,
}

/// What is asked of an object. A whole object cannot be asked for without
/// the most bytes that are taken of it (IO-15): how long it is may not be
/// known before it is read, and a server may send without end.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Asked {
    /// These bytes, clamped to the object as [`ByteSource::read`] clamps
    /// them.
    Range(Range<u64>),
    /// The whole object, in one request, as [`ByteSource::read_all`] reads
    /// it.
    Whole {
        /// The most bytes that it may have: a longer one is an error.
        most: u64,
    },
}

impl Asked {
    /// The bytes asked for, or `None` for the whole object, as errors name
    /// them.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn range(&self) -> Option<Range<u64>> {
        match self {
            Self::Range(range) => Some(range.clone()),
            Self::Whole { .. } => None,
        }
    }
}

/// One read of a batch.
#[derive(Clone, Debug)]
pub struct BatchRead {
    /// The source to read.
    pub source: Arc<dyn ByteSource>,
    /// The bytes to read.
    pub asked: Asked,
    /// Metadata or point data.
    pub kind: ReadKind,
}

impl BatchRead {
    /// A read of `range` of `source`.
    pub fn range(source: Arc<dyn ByteSource>, range: Range<u64>, kind: ReadKind) -> Self {
        Self {
            source,
            asked: Asked::Range(range),
            kind,
        }
    }

    /// A read of the whole of `source`, of at most `most` bytes, as an EPT
    /// tile is read (IO-40).
    pub fn whole(source: Arc<dyn ByteSource>, kind: ReadKind, most: u64) -> Self {
        Self {
            source,
            asked: Asked::Whole { most },
            kind,
        }
    }

    /// Reads it now, on this thread.
    pub(crate) fn read_now(&self) -> Result<Vec<u8>, Error> {
        match (self.kind, &self.asked) {
            (ReadKind::Metadata, Asked::Range(range)) => self.source.read_metadata(range.clone()),
            (ReadKind::Metadata, Asked::Whole { most }) => self.source.read_all_metadata(*most),
            (ReadKind::Points, Asked::Range(range)) => self.source.read(range.clone()),
            (ReadKind::Points, Asked::Whole { most }) => self.source.read_all(*most),
        }
    }
}

/// Reads handed over at once. Making a batch starts its remote reads; each
/// call of [`Batch::next`] gives one read that has completed, by its index
/// in the order given, with its bytes or its error, until every read has
/// been given once. Reads come in the order they complete, not in the order
/// given.
///
/// A read that fails does not stop the others: the error of each is its own
/// (IO-17), and the caller decides whether it fails the run or is skipped.
/// When the run is cancelled, every remote read not yet given comes back at
/// once with [`Error::Cancelled`], or with [`Error::SchedulerPanicked`] when
/// a panic cancelled it. [`Error::concerns_run`] tells both, and every error
/// that leaves open whether the unit is there, from a unit that is absent or
/// may not be read: none of them is skipped. Dropping a batch withdraws its
/// remote reads that have not started.
///
/// [`Batch::next_unit`] gives the bytes as [`UnitBytes`], which count as held
/// until they are dropped (IO-14): what decodes them keeps them until then.
/// Those of [`Iterator::next`] are plain, and count until they are taken.
pub struct Batch {
    len: usize,
    left: usize,
    /// Reads that no scheduler takes, read on the calling thread when asked
    /// for, in the order given.
    local: VecDeque<(usize, BatchRead)>,
    #[cfg(feature = "remote")]
    remote: Option<crate::scheduler::Pending>,
}

impl Batch {
    /// Starts `reads`.
    pub fn new(reads: impl IntoIterator<Item = BatchRead>) -> Self {
        Self::start(reads, None)
    }

    /// Starts `reads`, at `place` in the order of need of the run (IO-14): the
    /// remote reads of point data of a lower place start first, whenever they
    /// were handed over, and those of batches without a place before them all.
    /// The place is the index of the chunk that the reads are for.
    pub fn at(place: u64, reads: impl IntoIterator<Item = BatchRead>) -> Self {
        Self::start(reads, Some(place))
    }

    fn start(reads: impl IntoIterator<Item = BatchRead>, place: Option<u64>) -> Self {
        #[cfg(not(feature = "remote"))]
        let _ = place;
        let mut local = VecDeque::new();
        #[cfg(feature = "remote")]
        let mut remote = Vec::new();
        let mut len = 0;
        for (index, read) in reads.into_iter().enumerate() {
            len += 1;
            #[cfg(feature = "remote")]
            if let Some(object) = crate::scheduler::scheduled(&read.source) {
                remote.push((index, object, read.asked, read.kind));
                continue;
            }
            local.push_back((index, read));
        }
        Self {
            len,
            left: len,
            local,
            #[cfg(feature = "remote")]
            remote: (!remote.is_empty()).then(|| crate::scheduler::Pending::start(remote, place)),
        }
    }

    /// The number of reads of the batch.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the batch has no read.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The reads not given yet.
    pub fn remaining(&self) -> usize {
        self.left
    }

    /// The next read that has completed, by its index: a remote read that
    /// has arrived, else a local one read now, else the next remote read to
    /// arrive, waited for. `None` once every read has been given.
    pub fn next_unit(&mut self) -> Option<(usize, Result<UnitBytes, Error>)> {
        if self.left == 0 {
            return None;
        }
        #[cfg(feature = "remote")]
        if let Some((index, read)) = self.remote.as_mut().and_then(|remote| remote.try_next()) {
            self.left -= 1;
            return Some((index, read.map(UnitBytes::arrived)));
        }
        if let Some((index, read)) = self.local.pop_front() {
            self.left -= 1;
            return Some((index, read.read_now().map(UnitBytes::from)));
        }
        #[cfg(feature = "remote")]
        if let Some((index, read)) = self.remote.as_mut().and_then(|remote| remote.next()) {
            self.left -= 1;
            return Some((index, read.map(UnitBytes::arrived)));
        }
        None
    }
}

impl Iterator for Batch {
    type Item = (usize, Result<Vec<u8>, Error>);

    /// [`Batch::next_unit`], its bytes counted as decoded.
    fn next(&mut self) -> Option<Self::Item> {
        let (index, read) = self.next_unit()?;
        Some((index, read.map(UnitBytes::into_vec)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl fmt::Debug for Batch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Batch")
            .field("len", &self.len)
            .field("remaining", &self.left)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::LocalFile;

    /// Local reads are read on the calling thread, in the order given, as
    /// `read`, `read_all` and `read_metadata` read them.
    #[test]
    fn local_reads_come_in_order() {
        let dir = std::env::temp_dir().join(format!("lasr-io-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.bin");
        let bytes: Vec<u8> = (0..100u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let file: Arc<dyn ByteSource> = Arc::new(LocalFile::open(&path).unwrap());
        let batch = Batch::new([
            BatchRead::range(Arc::clone(&file), 10..20, ReadKind::Points),
            BatchRead::whole(Arc::clone(&file), ReadKind::Metadata, 100),
            BatchRead::range(Arc::clone(&file), 90..200, ReadKind::Metadata),
        ]);
        assert_eq!((batch.len(), batch.remaining()), (3, 3));
        let reads: Vec<_> = batch.map(|(i, read)| (i, read.unwrap())).collect();
        assert_eq!(
            reads,
            [
                (0, bytes[10..20].to_vec()),
                (1, bytes.clone()),
                (2, bytes[90..].to_vec())
            ]
        );
        let empty = Batch::new([]);
        assert!(empty.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
