//! Sampling the upper octants of a tree in one pass over its points.

use std::collections::BTreeMap;

use rayon::prelude::*;

use super::{Key, Tree, hash, takes};

/// The octants from one of them to a depth, and the points that they keep of
/// those seen so far. A point that a better one drives out goes on to the octants
/// below, and those that no octant keeps are given back with the octant they go
/// on to.
#[derive(Debug)]
pub struct Pass {
    tree: Tree,
    base: Key,
    /// The depth of the octants that points are given back for.
    to: u32,
    octants: BTreeMap<Key, Sampled>,
}

/// An octant of a pass.
#[derive(Debug)]
struct Sampled {
    /// The place of the holder of each cell, from 1; 0 for none.
    cells: Vec<u32>,
    records: Vec<u8>,
    hashes: Vec<u64>,
}

/// The most points whose hashes are computed at once.
const BATCH: usize = 1 << 16;

impl Pass {
    /// A pass over the points of `base` that samples the octants above the depth
    /// `to`.
    pub fn new(tree: &Tree, base: Key, to: u32) -> Self {
        Self {
            tree: tree.clone(),
            base,
            to: to.min(tree.deepest),
            octants: BTreeMap::new(),
        }
    }

    /// The most memory that a pass over `depths` depths takes: the grids of its
    /// octants, 8 of them to one above, and a point for each cell; no more points
    /// than there are.
    pub fn memory(tree: &Tree, depths: u32, points: u64) -> u64 {
        let octants: u64 = (0..depths).map(|depth| 8u64.saturating_pow(depth)).sum();
        let cells = octants * u64::from(tree.grid) * u64::from(tree.grid);
        // Lists that grow take up to twice what they hold.
        cells * 4 + cells.min(points) * 2 * (tree.record as u64 + 8)
    }

    /// Takes the next points, and gives those that go below to `below`.
    ///
    /// # Errors
    ///
    /// Those of `below`.
    pub fn add<E>(
        &mut self,
        records: &[u8],
        mut below: impl FnMut(Key, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let len = self.tree.record;
        let mut out = vec![0; len];
        for records in records.chunks(BATCH * len) {
            let hashes: Vec<u64> = records
                .par_chunks_exact(len)
                .with_min_len(1024)
                .map(hash)
                .collect();
            for (record, hash) in records.chunks_exact(len).zip(hashes) {
                self.point(record, hash, &mut out, &mut below)?;
            }
        }
        Ok(())
    }

    fn point<E>(
        &mut self,
        record: &[u8],
        mut hash: u64,
        out: &mut [u8],
        below: &mut impl FnMut(Key, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let tree = &self.tree;
        out.copy_from_slice(record);
        let mut key = self.base;
        while key.depth < self.to {
            let octant = self.octants.entry(key).or_insert_with(|| Sampled {
                cells: vec![0; (tree.grid * tree.grid) as usize],
                records: Vec::new(),
                hashes: Vec::new(),
            });
            let slot = &mut octant.cells[tree.cell(tree.cells(key), out) as usize];
            let Some(holder) = slot.checked_sub(1) else {
                octant.hashes.push(hash);
                octant.records.extend_from_slice(out);
                // At most the cells of a grid.
                *slot = octant.hashes.len() as u32;
                return Ok(());
            };
            let holder = holder as usize;
            let held = &mut octant.records[holder * tree.record..][..tree.record];
            if takes((hash, out), (octant.hashes[holder], held)) {
                held.swap_with_slice(out);
                std::mem::swap(&mut octant.hashes[holder], &mut hash);
            }
            key = key.child(tree.space.child(tree.space.middle(key), out));
        }
        below(key, out)
    }

    /// The octree it samples.
    pub(super) fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The octants that keep a point, with their records.
    pub fn end(self) -> BTreeMap<Key, Vec<u8>> {
        self.octants
            .into_iter()
            .map(|(key, octant)| (key, octant.records))
            .collect()
    }
}
