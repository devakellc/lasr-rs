//! The points of each cell of a raster, or of any other key.

use lasrust_core::{Cell, Grid};
use rayon::prelude::*;

use super::Points;

/// Points in groups, each with a key: the cell of a raster, a voxel, a number
/// that a stage gave. In place of `Grouper` and `GridPartition` of lasR
/// (`src/LASRcore/`). Its memory grows with the points and not with the cells,
/// of which most may be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Groups {
    /// The keys that have a point, in increasing order.
    keys: Vec<u64>,
    /// Where the points of each start in `points`, and their number.
    starts: Vec<u32>,
    /// The points, those of a group in the order of their numbers.
    points: Vec<u32>,
}

impl Groups {
    /// Groups the points `0..len` by the key that `key` gives each; one without
    /// is in no group.
    ///
    /// # Panics
    ///
    /// When there are more points than a cloud may have (DM-12).
    pub fn new(len: usize, key: impl Fn(usize) -> Option<u64> + Sync) -> Self {
        let len = u32::try_from(len).expect("the points of a cloud");
        // In a vector of just as many as there are points, which has no second one
        // beside it: those without a key are taken out of it.
        const NO_KEY: (u64, u32) = (0, u32::MAX);
        let mut pairs: Vec<(u64, u32)> = (0..len)
            .into_par_iter()
            .map(|point| key(point as usize).map_or(NO_KEY, |key| (key, point)))
            .collect();
        pairs.retain(|&(_, point)| point != NO_KEY.1);
        // No two are equal: their order depends on nothing else.
        pairs.par_sort_unstable();
        let groups = pairs.chunk_by(|a, b| a.0 == b.0).count();
        let (mut keys, mut starts) = (Vec::with_capacity(groups), Vec::with_capacity(groups + 1));
        for (i, &(key, _)) in pairs.iter().enumerate() {
            if keys.last() != Some(&key) {
                keys.push(key);
                starts.push(i as u32);
            }
        }
        starts.push(pairs.len() as u32);
        Self {
            keys,
            starts,
            points: pairs.into_par_iter().map(|(_, point)| point).collect(),
        }
    }

    /// Groups points by the cell of a grid (DM-29) in which their coordinates
    /// are. Those outside the grid are in no group. The groups are in the order of
    /// the cells, from the north-west by rows.
    pub fn of_cells(points: &Points<'_, 2>, grid: &Grid) -> Self {
        let [x, y] = points.columns;
        let [sx, sy] = points.space.scalings;
        Self::new(x.len(), |i| {
            if points.mask.is_some_and(|mask| !mask.contains(i)) {
                return None;
            }
            let cell = grid.cell(sx.coordinate(x[i]), sy.coordinate(y[i]))?;
            Some(key_of(cell))
        })
    }

    /// The number of groups. None is empty.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether there is no group.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The key and the points of group `index`, the groups being in the order of
    /// their keys and the points in that of their numbers: for a loop over the
    /// groups in parallel.
    ///
    /// # Panics
    ///
    /// When there are no more than `index` groups.
    pub fn group(&self, index: usize) -> (u64, &[u32]) {
        let (start, end) = (self.starts[index], self.starts[index + 1]);
        (self.keys[index], &self.points[start as usize..end as usize])
    }

    /// The points with a key, in the order of their numbers.
    pub fn get(&self, key: u64) -> &[u32] {
        let index = self.keys.binary_search(&key);
        index.map_or(&[], |index| self.group(index).1)
    }

    /// The points of a cell, of groups made by [`of_cells`](Self::of_cells).
    pub fn cell(&self, cell: Cell) -> &[u32] {
        self.get(key_of(cell))
    }

    /// The cell of a key, of groups made by [`of_cells`](Self::of_cells).
    pub fn cell_of(key: u64) -> Cell {
        Cell {
            row: (key >> 32) as u32,
            col: key as u32,
        }
    }

    /// The most memory that groups of `points` points take while they are made,
    /// in bytes, and an estimate for [`new`](Self::new) with keys for a part.
    pub const fn bytes_to_build(points: usize) -> u64 {
        // The pairs, and beside them the result, at most a key for each point.
        points as u64 * (16 + 8 + 4 + 4) + 4
    }
}

/// The row, then the column.
fn key_of(cell: Cell) -> u64 {
    u64::from(cell.row) << 32 | u64::from(cell.col)
}
