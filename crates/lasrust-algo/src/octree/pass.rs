//! Sampling the upper octants of a tree in one pass over its points.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Key, Tree, hash, takes};

/// The octants from one of them to a depth, and the points that they keep of
/// those seen so far. A point that a better one drives out goes on to the octants
/// below, and those that no octant keeps are given back with the octant they go
/// on to.
///
/// Several threads give it points at once. An octant is locked while the points
/// that one thread has for it meet those it keeps. What it keeps in the end is the
/// best of all that reached it, whoever brought them and when, and so is what goes
/// on.
#[derive(Debug)]
pub struct Pass {
    tree: Tree,
    base: Key,
    /// The depths that are sampled.
    depths: u32,
    /// Those of each depth after those above it, by their numbers ([`number`]).
    octants: Vec<Mutex<Option<Box<Sampled>>>>,
}

/// What an octant of a pass keeps.
#[derive(Debug)]
struct Sampled {
    /// The place of the holder of each cell, from 1; 0 for none.
    holders: Vec<u32>,
    records: Vec<u8>,
    hashes: Vec<u64>,
}

impl Sampled {
    fn new(tree: &Tree) -> Box<Self> {
        let cells = (tree.grid * tree.grid) as usize;
        Box::new(Self {
            holders: vec![0; cells],
            // Never more, so that they do not grow. The system gives the memory
            // when it is written to.
            records: Vec::with_capacity(cells * tree.record),
            hashes: Vec::with_capacity(cells),
        })
    }

    /// Gives a point to its cell. `true` when one goes on, which is left in its
    /// place.
    fn meet(&mut self, cell: u32, record: &mut [u8], own: &mut u64) -> bool {
        let slot = &mut self.holders[cell as usize];
        let Some(holder) = slot.checked_sub(1) else {
            self.hashes.push(*own);
            self.records.extend_from_slice(record);
            // At most the cells of a grid.
            *slot = self.hashes.len() as u32;
            return false;
        };
        let holder = holder as usize;
        let held = &mut self.records[holder * record.len()..][..record.len()];
        if takes((*own, record), (self.hashes[holder], held)) {
            held.swap_with_slice(record);
            std::mem::swap(&mut self.hashes[holder], own);
        }
        true
    }
}

/// In the place of the number of an octant: the point stayed in one above.
const STAYED: u16 = u16::MAX;

/// What it guards is whole after a panic too, which ends the run.
pub(super) fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The octants above those of a depth below the base of a pass: where the numbers
/// of that depth begin.
fn number(depth: u32) -> usize {
    ((1 << (3 * depth)) - 1) / 7
}

impl Pass {
    /// The bytes that taking a point needs beside its record and a copy of that: its
    /// hash, its octant, its place twice, and its cell.
    pub const POINT: u64 = 8 + 2 + 2 * 4 + 4;

    /// A pass over the points of `base` that samples octants of this many depths,
    /// at most 4, or as many as the tree has above its deepest.
    pub fn new(tree: &Tree, base: Key, depths: u32) -> Self {
        let depths = depths.min(tree.deepest - base.depth).min(4);
        Self {
            tree: tree.clone(),
            base,
            depths,
            octants: (0..number(depths)).map(|_| Mutex::new(None)).collect(),
        }
    }

    /// The most memory that a pass over `depths` depths from the root takes for
    /// points in the box `bounds`: the octants that the box meets, each with its
    /// grid and a point for each cell.
    pub fn memory(tree: &Tree, depths: u32, bounds: [f64; 6]) -> u64 {
        let root = tree.space.cube(Key::ROOT);
        let octants = (0..depths.min(tree.deepest).min(4)).map(|depth| {
            let size = tree.space.size(depth);
            let along = |axis: usize| {
                let place = |at: f64| ((at - root[axis]) / size) as u64;
                let last = place(bounds[axis + 3]).min((1 << depth) - 1);
                last.saturating_sub(place(bounds[axis])) + 1
            };
            along(0) * along(1) * along(2)
        });
        octants.sum::<u64>() * Self::octant_memory(tree)
    }

    /// The memory of the octants that it has, as [`memory`](Self::memory) counts it.
    pub(super) fn held(&self) -> u64 {
        let octants = self.octants.iter().filter(|octant| lock(octant).is_some());
        let octants = octants.count() as u64;
        octants * Self::octant_memory(&self.tree)
    }

    /// What an octant takes with its grid and a point for each cell.
    fn octant_memory(tree: &Tree) -> u64 {
        u64::from(tree.grid) * u64::from(tree.grid) * (4 + 8 + tree.record as u64)
    }

    /// The octree it samples.
    pub(super) fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The octants that points go on to: one of a number below this.
    pub(super) fn below(&self) -> usize {
        1 << (3 * self.depths)
    }

    /// The key of an octant this many depths below the base, by its number: three
    /// bits for each depth ([`Key::child`]).
    fn key(&self, depth: u32, number: usize) -> Key {
        let children = (0..depth).rev().map(|up| (number >> (3 * up) & 7) as u32);
        children.fold(self.base, Key::child)
    }

    /// Takes points, and gives those that no octant of the pass keeps to `below`:
    /// those that go on to one octant together, with its number and its key. The
    /// records are left as they are then.
    ///
    /// # Errors
    ///
    /// Those of `below`.
    pub(super) fn add<E>(
        &self,
        records: &mut [u8],
        mut below: impl FnMut(usize, Key, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let (tree, len) = (&self.tree, self.tree.record);
        let mut hashes: Vec<u64> = records.chunks_exact(len).map(hash).collect();
        // The number of the octant that each has reached, and the places of the
        // points, octant after octant.
        let mut reached = vec![0; hashes.len()];
        let mut order: Vec<u32> = (0..hashes.len() as u32).collect();
        let mut cells = Vec::new();
        for depth in 0..self.depths {
            for (at, points) in groups(&order, &reached) {
                let place = tree.cells(self.key(depth, at));
                let points = &order[points];
                // Before the octant is locked.
                cells.clear();
                cells.extend(
                    points
                        .iter()
                        .map(|&i| tree.cell(&place, tree.at(records, i))),
                );
                let mut octant = lock(&self.octants[number(depth) + at]);
                let octant = octant.get_or_insert_with(|| Sampled::new(tree));
                for (&i, &cell) in points.iter().zip(&cells) {
                    let i = i as usize;
                    if !octant.meet(cell, &mut records[i * len..][..len], &mut hashes[i]) {
                        reached[i] = STAYED;
                    }
                }
            }
            order.retain(|&i| reached[i as usize] != STAYED);
            let mut starts = vec![0; 8 << (3 * depth)];
            for (at, points) in groups(&order, &reached) {
                let middle = tree.space.middle(self.key(depth, at));
                for &i in &order[points] {
                    let child = tree.space.child(middle, tree.at(records, i));
                    let at = at << 3 | child as usize;
                    // At most four depths.
                    reached[i as usize] = at as u16;
                    starts[at] += 1;
                }
            }
            let mut start = 0;
            for count in &mut starts {
                start += std::mem::replace(count, start);
            }
            let mut sorted = vec![0; order.len()];
            for i in order {
                let place = &mut starts[usize::from(reached[i as usize])];
                sorted[*place] = i;
                *place += 1;
            }
            order = sorted;
        }
        let mut some = Vec::new();
        for (at, points) in groups(&order, &reached) {
            some.clear();
            tree.copy(records, &order[points], &mut some);
            below(at, self.key(self.depths, at), &some)?;
        }
        Ok(())
    }

    /// The octants that keep a point, with their records.
    pub(super) fn end(self) -> BTreeMap<Key, Vec<u8>> {
        let of = |depth| (0..1_usize << (3 * depth)).map(move |at| (depth, at));
        let octants = (0..self.depths).flat_map(of).filter_map(|(depth, at)| {
            let octant = lock(&self.octants[number(depth) + at]).take()?;
            Some((self.key(depth, at), octant.records))
        });
        octants.collect()
    }
}

/// The octants that points reached, by their numbers, and where the points of each
/// are in `order`, where they lie together.
fn groups(order: &[u32], reached: &[u16]) -> Vec<(usize, Range<usize>)> {
    let mut start = 0;
    let same = order.chunk_by(|&a, &b| reached[a as usize] == reached[b as usize]);
    let same = same.map(|points| {
        start += points.len();
        let number = usize::from(reached[points[0] as usize]);
        (number, start - points.len()..start)
    });
    same.collect()
}
