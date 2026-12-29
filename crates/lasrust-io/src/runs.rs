//! Sorting more items than the memory holds: as many as it does are sorted and
//! written out as a run of a scratch file, and the runs are merged.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::marker::PhantomData;

/// The bytes of a run that are written at once.
const PIECE: usize = 64 << 10;

/// An item of a run.
pub(crate) trait Record {
    /// Its bytes in a run.
    const BYTES: usize;
    /// What it is sorted by, which no other item has.
    type Key: Ord;

    fn key(&self) -> Self::Key;
    fn write(&self, out: &mut Vec<u8>);
    fn read(bytes: &[u8]) -> Self;
}

/// Items in their order, from memory or from runs of a scratch file.
pub(crate) enum Sorted<T: Record> {
    Held(std::vec::IntoIter<T>),
    Merged(Merge<T>),
}

impl<T: Record> Sorted<T> {
    /// The next item. `scratch` holds the runs.
    pub(crate) fn next(&mut self, scratch: &mut (impl Read + Seek)) -> io::Result<Option<T>> {
        match self {
            Self::Held(items) => Ok(items.next()),
            Self::Merged(merge) => merge.next(scratch),
        }
    }
}

/// Collects items, and writes them out in sorted runs when they are too many.
pub(crate) struct Sorter<T: Record> {
    items: Vec<T>,
    most: usize,
    /// Where each run starts, and its items.
    runs: Vec<(u64, u64)>,
    /// Where the next run goes.
    end: u64,
}

impl<T: Record> Sorter<T> {
    /// Room for `count` items in at most `memory` bytes; runs go to `end` of the
    /// scratch file.
    pub(crate) fn new(count: u64, memory: usize, end: u64) -> Self {
        let most = (memory / T::BYTES).max(1);
        Self {
            items: Vec::with_capacity(usize::try_from(count).map_or(most, |n| n.min(most))),
            most,
            runs: Vec::new(),
            end,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.items.len() == self.most
    }

    pub(crate) fn push(&mut self, item: T) {
        self.items.push(item);
    }

    /// Writes what is held as a run.
    pub(crate) fn write_run(&mut self, scratch: &mut (impl Write + Seek)) -> io::Result<()> {
        self.items.sort_unstable_by_key(T::key);
        scratch.seek(SeekFrom::Start(self.end))?;
        let mut bytes = Vec::with_capacity(PIECE);
        for items in self.items.chunks(PIECE / T::BYTES) {
            bytes.clear();
            items.iter().for_each(|item| item.write(&mut bytes));
            scratch.write_all(&bytes)?;
        }
        let count = self.items.len() as u64;
        self.runs.push((self.end, count));
        self.end += count * T::BYTES as u64;
        self.items.clear();
        Ok(())
    }

    /// The items in their order, with `memory` for reading the runs.
    pub(crate) fn sorted(
        mut self,
        memory: usize,
        scratch: &mut (impl Read + Write + Seek),
    ) -> io::Result<Sorted<T>> {
        if self.runs.is_empty() {
            self.items.sort_unstable_by_key(T::key);
            return Ok(Sorted::Held(self.items.into_iter()));
        }
        if !self.items.is_empty() {
            self.write_run(scratch)?;
        }
        drop(self.items);
        let each = (memory / self.runs.len() / T::BYTES).max(1) * T::BYTES;
        let mut merge = Merge {
            runs: Vec::with_capacity(self.runs.len()),
            first: BinaryHeap::with_capacity(self.runs.len()),
        };
        for (at, count) in self.runs {
            let mut run = Run {
                at,
                left: count,
                bytes: vec![0; each],
                next: each,
                of: PhantomData,
            };
            let item = run.next(scratch)?.expect("a run has an item");
            merge.first.push(Reverse(First(item, merge.runs.len())));
            merge.runs.push(run);
        }
        Ok(Sorted::Merged(merge))
    }
}

/// A run that is being read.
struct Run<T: Record> {
    at: u64,
    /// The items that were not read from the file.
    left: u64,
    bytes: Vec<u8>,
    /// Where in `bytes` the next item is.
    next: usize,
    of: PhantomData<T>,
}

impl<T: Record> Run<T> {
    fn next(&mut self, scratch: &mut (impl Read + Seek)) -> io::Result<Option<T>> {
        if self.next == self.bytes.len() {
            if self.left == 0 {
                return Ok(None);
            }
            let items = self.left.min((self.bytes.len() / T::BYTES) as u64);
            self.bytes.truncate(items as usize * T::BYTES);
            scratch.seek(SeekFrom::Start(self.at))?;
            scratch.read_exact(&mut self.bytes)?;
            self.at += self.bytes.len() as u64;
            self.left -= items;
            self.next = 0;
        }
        let item = T::read(&self.bytes[self.next..]);
        self.next += T::BYTES;
        Ok(Some(item))
    }
}

/// The first item that a run still has, and the run.
struct First<T>(T, usize);

impl<T: Record> Ord for First<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.key().cmp(&other.0.key())
    }
}

impl<T: Record> PartialOrd for First<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: Record> PartialEq for First<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0.key() == other.0.key()
    }
}

impl<T: Record> Eq for First<T> {}

pub(crate) struct Merge<T: Record> {
    runs: Vec<Run<T>>,
    first: BinaryHeap<Reverse<First<T>>>,
}

impl<T: Record> Merge<T> {
    fn next(&mut self, scratch: &mut (impl Read + Seek)) -> io::Result<Option<T>> {
        let Some(Reverse(First(item, run))) = self.first.pop() else {
            return Ok(None);
        };
        if let Some(next) = self.runs[run].next(scratch)? {
            self.first.push(Reverse(First(next, run)));
        }
        Ok(Some(item))
    }
}
