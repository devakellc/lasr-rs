//! The packed Hilbert R-tree of a FlatGeobuf file, and the order of the
//! features that it gives, made within a memory that does not grow with them.
//!
//! The features stand in the order of a Hilbert curve through the middles of
//! their boxes, those of one place in the order in which they were written. That
//! order decides the file, and not the timing of who wrote them. It is found by
//! sorting as many boxes as the memory holds, writing them out, and merging
//! those runs. The nodes of all levels are written side by side as the merge goes on.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{self, Read, Seek, SeekFrom, Write};

use super::join;

/// The children of a node, the number of all writers.
pub(super) const NODE: u64 = 16;
/// The bytes of a node: its box, and where its feature or first child is.
const NODE_BYTES: u64 = 40;
/// The bytes of an [`Item`] in a run.
const ITEM_BYTES: usize = 48;
/// The nodes of a level wait until they are as many bytes.
const LEVEL: usize = 64 << 10;

/// `[xmin, ymin, xmax, ymax]`.
pub(super) type Bounds = [f64; 4];

/// A feature in the scratch file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Item {
    pub(super) bounds: Bounds,
    /// Where its bytes start, which grows with the order of writing.
    pub(super) at: u64,
    pub(super) length: u32,
    /// The place of its middle on the curve.
    pub(super) hilbert: u32,
}

impl Item {
    fn key(&self) -> (Reverse<u32>, u64) {
        (Reverse(self.hilbert), self.at)
    }

    fn write(&self, out: &mut Vec<u8>) {
        for value in self.bounds {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.at.to_le_bytes());
        out.extend_from_slice(&self.length.to_le_bytes());
        out.extend_from_slice(&self.hilbert.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Self {
        let word = |i: usize| bytes[8 * i..][..8].try_into().expect("eight bytes");
        let last = u64::from_le_bytes(word(5));
        Self {
            bounds: read_bounds(bytes),
            at: u64::from_le_bytes(word(4)),
            length: last as u32,
            hilbert: (last >> 32) as u32,
        }
    }
}

/// The four numbers of a box at the start of `bytes`.
pub(super) fn read_bounds(bytes: &[u8]) -> Bounds {
    std::array::from_fn(|i| {
        f64::from_le_bytes(bytes[8 * i..][..8].try_into().expect("eight bytes"))
    })
}

/// The place of a cell of a grid of 65,536 by 65,536 on the Hilbert curve, by
/// the code of <https://github.com/rawrunprotected/hilbert_curves>, in the
/// public domain, that all writers of FlatGeobuf use.
fn curve(x: u32, y: u32) -> u32 {
    let mut a = x ^ y;
    let mut b = 0xFFFF ^ a;
    let mut c = 0xFFFF ^ (x | y);
    let mut d = x & (y ^ 0xFFFF);
    let [mut aa, mut bb] = [a | (b >> 1), (a >> 1) ^ a];
    let mut cc = ((c >> 1) ^ (b & (d >> 1))) ^ c;
    let mut dd = ((a & (c >> 1)) ^ (d >> 1)) ^ d;
    for by in [2, 4] {
        [a, b, c, d] = [aa, bb, cc, dd];
        aa = (a & (a >> by)) ^ (b & (b >> by));
        bb = (a & (b >> by)) ^ (b & ((a ^ b) >> by));
        cc ^= (a & (c >> by)) ^ (b & (d >> by));
        dd ^= (b & (c >> by)) ^ ((a ^ b) & (d >> by));
    }
    [a, b, c, d] = [aa, bb, cc, dd];
    cc ^= (a & (c >> 8)) ^ (b & (d >> 8));
    dd ^= (b & (c >> 8)) ^ ((a ^ b) & (d >> 8));

    a = cc ^ (cc >> 1);
    b = dd ^ (dd >> 1);
    let i0 = x ^ y;
    let i1 = b | (0xFFFF ^ (i0 | a));
    let spread = |mut v: u32| {
        for (by, mask) in [
            (8, 0x00FF_00FF),
            (4, 0x0F0F_0F0F),
            (2, 0x3333_3333),
            (1, 0x5555_5555),
        ] {
            v = (v | (v << by)) & mask;
        }
        v
    };
    (spread(i1) << 1) | spread(i0)
}

/// The place of the middle of a box on the curve through `extent`. Any numbers
/// give one, those that overflow too: it decides how fast a search is, and not
/// what it finds.
pub(super) fn hilbert(of: &Bounds, extent: &Bounds) -> u32 {
    let [x, y] = [0, 1].map(|i| {
        let middle = (of[i] + of[i + 2]) / 2.0 - extent[i];
        // Not a number, as in an extent without a width, is 0.
        (65535.0 * middle / (extent[i + 2] - extent[i])).floor() as u32
    });
    curve(x.min(65535), y.min(65535))
}

/// Items in their order, from memory or from runs of a scratch file.
pub(super) enum Sorted {
    Held(std::vec::IntoIter<Item>),
    Merged(Merge),
}

impl Sorted {
    /// The next item. `scratch` holds the runs.
    pub(super) fn next(&mut self, scratch: &mut (impl Read + Seek)) -> io::Result<Option<Item>> {
        match self {
            Self::Held(items) => Ok(items.next()),
            Self::Merged(merge) => merge.next(scratch),
        }
    }
}

/// Collects items, and writes them out in sorted runs when they are too many.
pub(super) struct Sorter {
    items: Vec<Item>,
    most: usize,
    /// Where each run starts, and its items.
    runs: Vec<(u64, u64)>,
    /// Where the next run goes.
    end: u64,
}

impl Sorter {
    /// Room for `count` items in at most `memory` bytes; runs go to `end` of the
    /// scratch file.
    pub(super) fn new(count: u64, memory: usize, end: u64) -> Self {
        let most = (memory / ITEM_BYTES).max(1);
        Self {
            items: Vec::with_capacity(usize::try_from(count).map_or(most, |n| n.min(most))),
            most,
            runs: Vec::new(),
            end,
        }
    }

    pub(super) fn is_full(&self) -> bool {
        self.items.len() == self.most
    }

    pub(super) fn push(&mut self, item: Item) {
        self.items.push(item);
    }

    /// Writes what is held as a run.
    pub(super) fn write_run(&mut self, scratch: &mut (impl Write + Seek)) -> io::Result<()> {
        self.items.sort_unstable_by_key(Item::key);
        scratch.seek(SeekFrom::Start(self.end))?;
        let mut bytes = Vec::with_capacity(LEVEL);
        for items in self.items.chunks(LEVEL / ITEM_BYTES) {
            bytes.clear();
            items.iter().for_each(|item| item.write(&mut bytes));
            scratch.write_all(&bytes)?;
        }
        let count = self.items.len() as u64;
        self.runs.push((self.end, count));
        self.end += count * ITEM_BYTES as u64;
        self.items.clear();
        Ok(())
    }

    /// The items in their order, with `memory` for reading the runs.
    pub(super) fn sorted(
        mut self,
        memory: usize,
        scratch: &mut (impl Read + Write + Seek),
    ) -> io::Result<Sorted> {
        if self.runs.is_empty() {
            self.items.sort_unstable_by_key(Item::key);
            return Ok(Sorted::Held(self.items.into_iter()));
        }
        if !self.items.is_empty() {
            self.write_run(scratch)?;
        }
        drop(self.items);
        let each = (memory / self.runs.len() / ITEM_BYTES).max(1) * ITEM_BYTES;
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
            };
            let item = run.next(scratch)?.expect("a run has an item");
            merge.first.push(Reverse(First(item, merge.runs.len())));
            merge.runs.push(run);
        }
        Ok(Sorted::Merged(merge))
    }
}

/// A run that is being read.
struct Run {
    at: u64,
    /// The items that were not read from the file.
    left: u64,
    bytes: Vec<u8>,
    /// Where in `bytes` the next item is.
    next: usize,
}

impl Run {
    fn next(&mut self, scratch: &mut (impl Read + Seek)) -> io::Result<Option<Item>> {
        if self.next == self.bytes.len() {
            if self.left == 0 {
                return Ok(None);
            }
            let items = self.left.min((self.bytes.len() / ITEM_BYTES) as u64);
            self.bytes.truncate(items as usize * ITEM_BYTES);
            scratch.seek(SeekFrom::Start(self.at))?;
            scratch.read_exact(&mut self.bytes)?;
            self.at += self.bytes.len() as u64;
            self.left -= items;
            self.next = 0;
        }
        let item = Item::read(&self.bytes[self.next..]);
        self.next += ITEM_BYTES;
        Ok(Some(item))
    }
}

/// The first item that a run still has, and the run.
struct First(Item, usize);

impl Ord for First {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.key().cmp(&other.0.key())
    }
}

impl PartialOrd for First {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for First {
    fn eq(&self, other: &Self) -> bool {
        self.0.key() == other.0.key()
    }
}

impl Eq for First {}

pub(super) struct Merge {
    runs: Vec<Run>,
    first: BinaryHeap<Reverse<First>>,
}

impl Merge {
    fn next(&mut self, scratch: &mut (impl Read + Seek)) -> io::Result<Option<Item>> {
        let Some(Reverse(First(item, run))) = self.first.pop() else {
            return Ok(None);
        };
        if let Some(next) = self.runs[run].next(scratch)? {
            self.first.push(Reverse(First(next, run)));
        }
        Ok(Some(item))
    }
}

/// The nodes of each level of a tree, from the features up to the root.
fn levels(features: u64) -> Vec<u64> {
    let mut levels = vec![features];
    loop {
        let nodes = levels[levels.len() - 1].div_ceil(NODE);
        levels.push(nodes);
        if nodes == 1 {
            return levels;
        }
    }
}

/// The bytes of the index of `features` features, one at least.
pub(super) fn size(features: u64) -> u64 {
    levels(features).iter().sum::<u64>() * NODE_BYTES
}

struct Level {
    /// The number of the next node, counted from the root.
    next: u64,
    /// Where the nodes that wait go in the file, and their bytes.
    at: u64,
    bytes: Vec<u8>,
    /// The node of this level whose children are being written.
    bounds: Option<Bounds>,
    first: u64,
    children: u64,
}

/// Writes an index: the root first, the features last.
pub(super) struct Tree(Vec<Level>);

impl Tree {
    /// The index of `features` features, one at least, at `start` of the file.
    pub(super) fn new(features: u64, start: u64) -> Self {
        let levels = levels(features);
        let mut end: u64 = levels.iter().sum();
        let level = |nodes: &u64| {
            end -= nodes;
            Level {
                next: end,
                at: start + end * NODE_BYTES,
                bytes: Vec::new(),
                bounds: None,
                first: 0,
                children: 0,
            }
        };
        Self(levels.iter().map(level).collect())
    }

    /// Adds the next feature, whose bytes are at `offset` among those of all.
    pub(super) fn add(
        &mut self,
        bounds: &Bounds,
        offset: u64,
        out: &mut (impl Write + Seek),
    ) -> io::Result<()> {
        self.node(0, bounds, offset, out)
    }

    fn node(
        &mut self,
        level: usize,
        bounds: &Bounds,
        offset: u64,
        out: &mut (impl Write + Seek),
    ) -> io::Result<()> {
        let at = &mut self.0[level];
        for value in bounds {
            at.bytes.extend_from_slice(&value.to_le_bytes());
        }
        at.bytes.extend_from_slice(&offset.to_le_bytes());
        let number = at.next;
        at.next += 1;
        if at.bytes.len() >= LEVEL {
            at.write(out)?;
        }
        let Some(parent) = self.0.get_mut(level + 1) else {
            return Ok(());
        };
        if parent.children == 0 {
            parent.first = number;
        }
        parent.children += 1;
        parent.bounds = join(parent.bounds, Some(*bounds));
        if parent.children == NODE {
            self.close(level + 1, out)?;
        }
        Ok(())
    }

    /// Writes the node of a level whose children are written.
    fn close(&mut self, level: usize, out: &mut (impl Write + Seek)) -> io::Result<()> {
        let at = &mut self.0[level];
        at.children = 0;
        match at.bounds.take() {
            Some(bounds) => {
                let first = at.first;
                self.node(level, &bounds, first, out)
            }
            None => Ok(()),
        }
    }

    pub(super) fn end(mut self, out: &mut (impl Write + Seek)) -> io::Result<()> {
        for level in 1..self.0.len() {
            self.close(level, out)?;
        }
        self.0.iter_mut().try_for_each(|level| level.write(out))
    }
}

impl Level {
    fn write(&mut self, out: &mut (impl Write + Seek)) -> io::Result<()> {
        out.seek(SeekFrom::Start(self.at))?;
        out.write_all(&self.bytes)?;
        self.at += self.bytes.len() as u64;
        self.bytes.clear();
        Ok(())
    }
}
