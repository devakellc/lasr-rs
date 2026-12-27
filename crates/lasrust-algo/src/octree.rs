//! The nodes of a COPC file (IO-63 to IO-69): which point goes to which octant
//! of an octree, so that the points down to any depth are an even sample of all.
//!
//! The points are records of one length, those of point formats 6 to 8 of LAS:
//! X, Y and Z come first, as 32-bit integers, the returns at byte 14, the
//! scanner channel at byte 15 and the GPS time at byte 22. A record is copied and
//! never changed.
//!
//! # The rule
//!
//! Every point enters at the root. An octant above the deepest is seen from above
//! as a square grid, and keeps one point of each cell: that whose record has the
//! largest hash, a number that has nothing to do with its place or time. The
//! others go on to the octants below. The deepest octants keep what reaches them.
//! Then, from the deepest up, an octant with fewer than [`LEAST`] points gives them
//! to its parent, if that has room for them.
//!
//! It is the rule of lasR's writer (`COPCwriter.cpp` and `COPChierarchy.cpp` at
//! `4c33c16a`, GPL-3, whose grid and depth this module takes over) with memory for
//! every point. That writer samples points as they come and closes octants
//! when its memory is spent, so that what a file holds at a depth depends on the
//! memory and on the order of the points. Here the points are all known
//! first ([`Store`]) and those that memory does not hold are sampled in several
//! passes ([`Input`]): the nodes are a function of the set of points alone, not of
//! their order, the memory or the threads (IO-67, D370). So is the order of the
//! points in a node ([`Tree::sort`]).

mod pass;
mod space;
mod write;

#[cfg(test)]
mod tests;

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

use rayon::prelude::*;

pub use pass::Pass;
pub use space::{Key, Space};
pub use write::{Input, Nodes, Sampling, Store};

/// The points below which an octant gives them to its parent (IO-69).
pub const LEAST: usize = 100;
/// The deepest octants there are, whatever is asked for.
pub const DEEPEST: u32 = 16;
/// The deepest octants that the number of points alone asks for.
const DEEPEST_ESTIMATE: u32 = 10;
/// The bytes of a record that are read here.
const FIELDS: usize = 30;

/// What the user asks of an octree (IO-64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Half the cells along a side of the grid of an octant.
    pub density: u32,
    /// The depth of the deepest octants; chosen from the points when `None`.
    pub max_depth: Option<u32>,
    /// How much deeper than the chosen depth octants may lie, when that is not 0:
    /// `None` for as deep as there are any.
    pub max_extra_depth: Option<u32>,
    /// The points that an octant holds at most, but for the deepest.
    pub max_points: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            density: 128,
            max_depth: None,
            max_extra_depth: Some(1),
            max_points: 100_000,
        }
    }
}

/// Whether the work is to go on: an error ends it. Any thread may call it, often.
pub type Check<'a, E> = dyn Fn() -> Result<(), E> + Sync + 'a;

/// The points after which a [`Check`] is called again.
const ASK: usize = if cfg!(test) { 1 << 6 } else { 1 << 16 };

/// The most points that are sorted at once, which nothing can stop.
const PIECE: usize = if cfg!(test) { 1 << 8 } else { 1 << 19 };

/// An octree and how it is filled.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    space: Space,
    record: usize,
    /// The depth of the deepest octants.
    deepest: u32,
    /// The cells along a side of the grid of an octant.
    grid: u32,
    density: u32,
    most: usize,
}

/// Where a point of an octant is in it.
#[derive(Clone, Copy, Debug)]
struct Cells {
    /// The corner of its grid.
    low: [f64; 2],
    /// The side of a cell.
    size: f64,
}

/// An octant and the points it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Which octant.
    pub key: Key,
    /// The numbers of its records, in no particular order.
    pub points: Vec<u32>,
}

impl Tree {
    /// The octree over `space` for `points` points in the box `bounds`, `[xmin,
    /// ymin, zmin, xmax, ymax, zmax]`, whose records have `record` bytes. The box
    /// serves for the depth alone, which is chosen as lasR does: each depth divides
    /// the points by 2 along every axis that is longer than the octants above.
    ///
    /// # Panics
    ///
    /// With records too short for point format 6.
    pub fn new(
        space: Space,
        bounds: [f64; 6],
        points: u64,
        record: usize,
        options: &Options,
    ) -> Self {
        assert!(record >= FIELDS, "a record of point format 6 has 30 bytes");
        let most = options.max_points.max(1);
        let deepest = match options.max_depth {
            Some(depth) => depth,
            None => match estimate(bounds, points, u64::from(most)) {
                0 => 0,
                depth => options.max_extra_depth.map_or(DEEPEST, |more| {
                    depth.min(DEEPEST_ESTIMATE).saturating_add(more)
                }),
            },
        };
        // One point of each cell has room in an octant.
        let grid = options.density.saturating_mul(2).min(most.isqrt()).max(1);
        Self {
            space,
            record,
            deepest: deepest.min(DEEPEST),
            grid,
            density: options.density.max(1),
            most: most as usize,
        }
    }

    /// Where its octants lie.
    pub fn space(&self) -> &Space {
        &self.space
    }

    /// The depth of the deepest octants it may have.
    pub fn deepest(&self) -> u32 {
        self.deepest
    }

    /// The points that an octant above the deepest holds at most.
    pub fn most(&self) -> usize {
        self.most
    }

    /// The bytes of a record.
    pub fn record(&self) -> usize {
        self.record
    }

    /// The space between the points of the root that the file states: that of
    /// [`Options::density`], as lasR writes it. The root is sampled up to twice as
    /// finely.
    pub fn spacing(&self) -> f64 {
        2.0 * self.space.halfsize() / f64::from(self.density)
    }

    /// The grid of an octant.
    fn cells(&self, key: Key) -> Cells {
        let cube = self.space.cube(key);
        Cells {
            low: [cube[0], cube[1]],
            size: self.space.size(key.depth) / f64::from(self.grid),
        }
    }

    /// The cell of an octant that a point is in.
    fn cell(&self, cells: &Cells, record: &[u8]) -> u32 {
        let place = |axis: usize| {
            let at = (self.space.coordinate(record, axis) - cells.low[axis]) / cells.size;
            (at as u32).min(self.grid - 1)
        };
        place(1) * self.grid + place(0)
    }

    /// The octants at and below `base` for the points of `records`, all of which
    /// lie in it, by their keys, `base` first. Small octants are in their
    /// parents, but for `base`. In parallel on the pool of the caller, whose threads
    /// call `check` now and then.
    ///
    /// # Errors
    ///
    /// Those of `check`, which end the work.
    ///
    /// # Panics
    ///
    /// With 2³² records or more.
    pub fn sample<E: Send>(
        &self,
        base: Key,
        records: &[u8],
        check: &Check<'_, E>,
    ) -> Result<Vec<Node>, E> {
        let points = u32::try_from(records.len() / self.record).expect("fewer than 2³² points");
        if points == 0 {
            return Ok(Vec::new());
        }
        let mut hashes = vec![0; points as usize];
        let some = hashes.par_chunks_mut(ASK);
        some.zip(records.par_chunks(ASK * self.record))
            .try_for_each(|(hashes, records)| {
                check()?;
                let records = records.chunks_exact(self.record);
                hashes
                    .iter_mut()
                    .zip(records)
                    .for_each(|(to, r)| *to = hash(r));
                Ok(())
            })?;
        let all = Records {
            tree: self,
            bytes: records,
            hashes: &hashes,
            check,
        };
        let mut nodes = all.grow(base, (0..points).collect())?;
        nodes.par_sort_unstable_by_key(|node| node.key);
        Ok(nodes)
    }

    /// The most memory that [`sample`](Self::sample) takes for `points` points
    /// beside their records.
    pub fn sampling_memory(points: u64) -> u64 {
        // A hash, whether the point stays, and its number in an octant and in the
        // one below, in lists that grow.
        points.saturating_mul(8 + 1 + 4 + 8)
    }

    /// Puts the numbers of the points of an octant in the order of the file: by
    /// GPS time, scanner channel and return number (IO-69), then by Y, X and Z,
    /// then by their bytes, so that one set of points has one order.
    /// Many are sorted in pieces, in parallel on the pool of the caller, so that
    /// `check` is called now and then.
    ///
    /// # Errors
    ///
    /// Those of `check`, which leave the numbers in any order.
    pub fn sort<E: Send>(
        &self,
        records: &[u8],
        points: &mut [u32],
        check: &Check<'_, E>,
    ) -> Result<(), E> {
        let at = |i: u32| self.at(records, i);
        // What decides nearly always lies beside the numbers of the points.
        let key = |&i: &u32| (order_key(at(i)), i);
        points.par_chunks_mut(PIECE).try_for_each(|piece| {
            check()?;
            let mut keys: Vec<((u64, u64), u32)> = piece.iter().map(key).collect();
            keys.sort_unstable_by(|a, b| {
                let whole = || order(at(a.1), at(b.1));
                a.0.cmp(&b.0).then_with(whole)
            });
            for (point, (_, i)) in piece.iter_mut().zip(keys) {
                *point = i;
            }
            Ok(())
        })?;
        if points.len() <= PIECE {
            return Ok(());
        }
        let mut merged = Vec::with_capacity(points.len());
        let mut pieces: Vec<_> = points.chunks(PIECE).map(|p| p.iter().copied()).collect();
        let next = |piece: usize, from: &mut std::iter::Copied<std::slice::Iter<'_, u32>>| {
            let point = from.next()?;
            Some(Reverse(Next {
                key: order_key(at(point)),
                record: at(point),
                point,
                piece,
            }))
        };
        let first = pieces.iter_mut().enumerate();
        let mut heads: BinaryHeap<_> = first.filter_map(|(i, from)| next(i, from)).collect();
        while let Some(Reverse(head)) = heads.pop() {
            if merged.len() % ASK == 0 {
                check()?;
            }
            merged.push(head.point);
            heads.extend(next(head.piece, &mut pieces[head.piece]));
        }
        points.copy_from_slice(&merged);
        Ok(())
    }

    /// The records of an octant in the order of the file.
    fn sorted<E: Send>(&self, records: &[u8], check: &Check<'_, E>) -> Result<Vec<u8>, E> {
        let mut points: Vec<u32> = (0..(records.len() / self.record) as u32).collect();
        self.sort(records, &mut points, check)?;
        self.gather(records, &points, check)
    }

    /// The records of these numbers.
    ///
    /// # Errors
    ///
    /// Those of `check`, which is called now and then.
    pub fn gather<E>(
        &self,
        records: &[u8],
        points: &[u32],
        check: &Check<'_, E>,
    ) -> Result<Vec<u8>, E> {
        let mut out = Vec::with_capacity(points.len() * self.record);
        for some in points.chunks(ASK) {
            check()?;
            self.copy(records, some, &mut out);
        }
        Ok(out)
    }

    /// Puts the records of these numbers behind others.
    fn copy(&self, records: &[u8], points: &[u32], to: &mut Vec<u8>) {
        to.reserve(points.len() * self.record);
        for &i in points {
            to.extend_from_slice(self.at(records, i));
        }
    }

    fn at<'r>(&self, records: &'r [u8], i: u32) -> &'r [u8] {
        &records[i as usize * self.record..][..self.record]
    }

    /// Whether an octant of `child` points gives them to its parent of `parent`.
    fn merges(&self, child: usize, parent: usize) -> bool {
        child < LEAST && parent + child <= self.most
    }
}

/// The depth at which octants hold at most `most` of `points` points that are
/// spread evenly over a box.
fn estimate(bounds: [f64; 6], mut points: u64, most: u64) -> u32 {
    let extent: [f64; 3] = std::array::from_fn(|axis| bounds[axis + 3] - bounds[axis]);
    let mut size = extent.into_iter().fold(0.0, f64::max);
    let mut depth = 0;
    while points > most {
        for along in extent {
            if along >= size {
                points /= 2;
            }
        }
        size /= 2.0;
        depth += 1;
    }
    depth
}

/// A hash of the bytes of a record, 8 at a time. lasR takes FNV-1a, a byte at a
/// time: another choice as even as its own, and several times slower.
fn hash(record: &[u8]) -> u64 {
    let (words, rest) = record.as_chunks::<8>();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    let mix = |hash: u64, word: [u8; 8]| {
        let hash = (hash ^ u64::from_le_bytes(word)).wrapping_mul(0x9fb2_1c65_1e98_df25);
        hash ^ hash >> 32
    };
    let hash = mix(words.iter().copied().fold(0, mix), last);
    // Once more, so that the last bytes reach every bit.
    mix(hash, [0; 8])
}

/// Whether a point takes the cell of another. Points of one hash are told apart
/// by their bytes; the same bytes are the same point.
fn takes(new: (u64, &[u8]), old: (u64, &[u8])) -> bool {
    new > old
}

/// The stored integer at a place of a record.
fn integer(record: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
}

fn order(a: &[u8], b: &[u8]) -> Ordering {
    let time = |r: &[u8]| {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(&r[22..30]);
        f64::from_le_bytes(bytes)
    };
    let rest = |r: &[u8]| {
        let (channel, number) = ((r[15] >> 4) & 3, r[14] & 0x0F);
        (channel, number, integer(r, 4), integer(r, 0), integer(r, 8))
    };
    time(a)
        .total_cmp(&time(b))
        .then_with(|| rest(a).cmp(&rest(b)))
        .then_with(|| a.cmp(b))
}

/// The first fields of [`order`] as numbers of the same order: the GPS time, then
/// the channel, the return, Y and as much of X as there is room for. Records of
/// equal ones are left to [`order`].
fn order_key(record: &[u8]) -> (u64, u64) {
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&record[22..30]);
    let time = i64::from_le_bytes(bytes);
    // As `f64::total_cmp` turns negative numbers around.
    let time = time ^ (time >> 63) & i64::MAX;
    let unsigned = |at| u64::from(integer(record, at) as u32 ^ 1 << 31);
    let (channel, number) = (u64::from(record[15] >> 4 & 3), u64::from(record[14] & 0x0F));
    let place = unsigned(4) << 26 | unsigned(0) >> 6;
    (time as u64 ^ 1 << 63, channel << 62 | number << 58 | place)
}

/// The next point of a sorted piece of an octant, ordered as the file is.
struct Next<'a> {
    key: (u64, u64),
    record: &'a [u8],
    point: u32,
    piece: usize,
}

impl Ord for Next<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let whole = || order(self.record, other.record);
        self.key.cmp(&other.key).then_with(whole)
    }
}

impl PartialOrd for Next<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Next<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Next<'_> {}

/// The points that [`Tree::sample`] works on.
struct Records<'a, E> {
    tree: &'a Tree,
    bytes: &'a [u8],
    hashes: &'a [u64],
    check: &'a Check<'a, E>,
}

impl<E: Send> Records<'_, E> {
    /// The octants at and below `key` for these points, `key` first.
    fn grow(&self, key: Key, points: Vec<u32>) -> Result<Vec<Node>, E> {
        if key.depth >= self.tree.deepest {
            return Ok(vec![Node { key, points }]);
        }
        let (mut own, below) = self.split(key, &points)?;
        drop(points);
        let below: Vec<Vec<Node>> = below
            .into_par_iter()
            .enumerate()
            .filter(|(_, points)| !points.is_empty())
            .map(|(i, points)| self.grow(key.child(i as u32), points))
            .collect::<Result<_, _>>()?;
        let mut nodes = vec![Node {
            key,
            points: Vec::new(),
        }];
        for mut below in below {
            if self.tree.merges(below[0].points.len(), own.len()) {
                own.append(&mut below[0].points);
                below.swap_remove(0);
            }
            nodes.append(&mut below);
        }
        nodes[0].points = own;
        Ok(nodes)
    }

    /// The points that an octant keeps, and those of the octants below it.
    fn split(&self, key: Key, points: &[u32]) -> Result<(Vec<u32>, [Vec<u32>; 8]), E> {
        let tree = self.tree;
        let stays = self.stays(key, points)?;
        let middle = tree.space.middle(key);
        let mut own = Vec::new();
        let mut below: [Vec<u32>; 8] = Default::default();
        for (at, (&i, stays)) in points.iter().zip(stays).enumerate() {
            if at % ASK == 0 {
                (self.check)()?;
            }
            if stays {
                own.push(i);
            } else {
                let child = tree.space.child(middle, tree.at(self.bytes, i));
                below[child as usize].push(i);
            }
        }
        Ok((own, below))
    }

    /// Which of the points an octant keeps.
    fn stays(&self, key: Key, points: &[u32]) -> Result<Vec<bool>, E> {
        let tree = self.tree;
        let cells = tree.cells(key);
        let cell = |i: u32| tree.cell(&cells, tree.at(self.bytes, i));
        let point = |i: u32| (self.hashes[i as usize], tree.at(self.bytes, i));
        let mut stays = vec![false; points.len()];
        let mut meet = |holder: &mut Option<usize>, at: usize| match *holder {
            Some(old) if !takes(point(points[at]), point(points[old])) => {}
            old => {
                if let Some(old) = old {
                    stays[old] = false;
                }
                stays[at] = true;
                *holder = Some(at);
            }
        };
        let grid = (tree.grid * tree.grid) as usize;
        if points.len() < grid / 16 {
            // Few points in a large grid: sorted by cell.
            let mut placed: Vec<(u32, u32)> =
                (0u32..).zip(points).map(|(at, &i)| (cell(i), at)).collect();
            placed.sort_unstable();
            for same in placed.chunk_by(|a, b| a.0 == b.0) {
                let mut holder = None;
                same.iter()
                    .for_each(|&(_, at)| meet(&mut holder, at as usize));
            }
        } else {
            // The place of the holder of each cell, from 1; 0 for none.
            let mut holders = vec![0u32; grid];
            for (at, &i) in points.iter().enumerate() {
                if at % ASK == 0 {
                    (self.check)()?;
                }
                let slot = &mut holders[cell(i) as usize];
                let mut holder = slot.checked_sub(1).map(|old| old as usize);
                meet(&mut holder, at);
                *slot = holder.map_or(0, |at| at as u32 + 1);
            }
        }
        Ok(stays)
    }
}
