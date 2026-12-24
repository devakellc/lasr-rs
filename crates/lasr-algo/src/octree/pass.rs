//! Sampling the upper octants of a tree in one pass over its points.

use std::collections::BTreeMap;

use super::{Cells, Key, Tree, hash, takes};

/// The octants from one of them to a depth, and the points that they keep of
/// those seen so far. A point that a better one drives out goes on to the octants
/// below, and those that no octant keeps are given back with the octant they go
/// on to.
#[derive(Debug)]
pub struct Pass {
    tree: Tree,
    base: Key,
    /// The depths that are sampled.
    depths: u32,
    /// Those of each depth after those above it, by their numbers ([`number`]).
    octants: Vec<Option<Box<Sampled>>>,
}

/// An octant of a pass.
#[derive(Debug)]
struct Sampled {
    key: Key,
    cells: Cells,
    /// The place of the holder of each cell, from 1; 0 for none.
    holders: Vec<u32>,
    records: Vec<u8>,
    hashes: Vec<u64>,
}

impl Sampled {
    fn new(tree: &Tree, key: Key) -> Box<Self> {
        let cells = (tree.grid * tree.grid) as usize;
        Box::new(Self {
            key,
            cells: tree.cells(key),
            holders: vec![0; cells],
            // Never more, so that they do not grow. The system gives the memory
            // when it is written to.
            records: Vec::with_capacity(cells * tree.record),
            hashes: Vec::with_capacity(cells),
        })
    }
}

/// The octants above those of a depth below the base of a pass: where the numbers
/// of that depth begin.
fn number(depth: u32) -> usize {
    ((1 << (3 * depth)) - 1) / 7
}

impl Pass {
    /// A pass over the points of `base` that samples octants of this many depths,
    /// at most 4, or as many as the tree has above its deepest.
    pub fn new(tree: &Tree, base: Key, depths: u32) -> Self {
        let depths = depths.min(tree.deepest - base.depth).min(4);
        Self {
            tree: tree.clone(),
            base,
            depths,
            octants: (0..number(depths)).map(|_| None).collect(),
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
        octants.sum::<u64>() * Self::octant(tree)
    }

    /// The memory of the octants that it has, as [`memory`](Self::memory) counts it.
    pub(super) fn held(&self) -> u64 {
        let octants = self.octants.iter().flatten().count() as u64;
        octants * Self::octant(&self.tree)
    }

    /// What an octant takes with its grid and a point for each cell.
    fn octant(tree: &Tree) -> u64 {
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

    /// Takes the next points, and gives those that no octant of the pass keeps to
    /// `below`, with the octant they go on to and its number.
    ///
    /// # Errors
    ///
    /// Those of `below`.
    pub(super) fn add<E>(
        &mut self,
        records: &[u8],
        mut below: impl FnMut(usize, Key, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let len = self.tree.record;
        let mut out = vec![0; len];
        for record in records.chunks_exact(len) {
            out.copy_from_slice(record);
            if let Some((number, key)) = self.point(&mut out) {
                below(number, key, &out)?;
            }
        }
        Ok(())
    }

    /// Takes a point, in the place of which it leaves the one that goes on, if one
    /// does.
    fn point(&mut self, out: &mut [u8]) -> Option<(usize, Key)> {
        let tree = &self.tree;
        let mut own = hash(out);
        let (mut key, mut at) = (self.base, 0);
        for depth in 0..self.depths {
            let octant =
                self.octants[number(depth) + at].get_or_insert_with(|| Sampled::new(tree, key));
            let slot = &mut octant.holders[tree.cell(&octant.cells, out) as usize];
            let Some(holder) = slot.checked_sub(1) else {
                octant.hashes.push(own);
                octant.records.extend_from_slice(out);
                // At most the cells of a grid.
                *slot = octant.hashes.len() as u32;
                return None;
            };
            let holder = holder as usize;
            let held = &mut octant.records[holder * tree.record..][..tree.record];
            if takes((own, out), (octant.hashes[holder], held)) {
                held.swap_with_slice(out);
                std::mem::swap(&mut octant.hashes[holder], &mut own);
            }
            let child = tree.space.child(octant.cells.middle, out);
            key = octant.key.child(child);
            at = at << 3 | child as usize;
        }
        Some((at, key))
    }

    /// The octants that keep a point, with their records.
    pub(super) fn end(self) -> BTreeMap<Key, Vec<u8>> {
        let octants = self.octants.into_iter().flatten();
        octants.map(|octant| (octant.key, octant.records)).collect()
    }
}
