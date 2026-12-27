//! The cells of a merged raster that lie in the region of no chunk (DM-30): between files
//! that do not touch, and in the corner that an L leaves.

use lasrust_core::Error;

use super::cells::{Beyond, Block, MergedCells};
use crate::plan::{Boxes, Chunks};

/// By how many cells on each side the blocks have to grow so that together they hold
/// every cell of so many rows and columns; `most` when that many are not enough.
pub(super) fn gap(blocks: &[Block], size: [u32; 2], most: u32) -> u32 {
    if most == 0 || covers(blocks, size, 0) {
        return 0;
    }
    // The least that does is above `low`, and no more than `high`.
    let (mut low, mut high) = (0, most);
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if covers(blocks, size, middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// Whether the blocks, with `by` cells more on each side, hold every cell: a line goes
/// over the columns, and counts for each row the blocks that it is in.
fn covers(blocks: &[Block], [nrows, ncols]: [u32; 2], by: u32) -> bool {
    let grown = |block: &Block| {
        let around =
            |from: u32, to: u32, end: u32| from.saturating_sub(by)..to.saturating_add(by).min(end);
        Block {
            rows: around(block.rows.start, block.rows.end, nrows),
            cols: around(block.cols.start, block.cols.end, ncols),
        }
    };
    let blocks = blocks.iter().filter(|block| !block.is_empty()).map(grown);
    let blocks: Vec<Block> = blocks.filter(|block| !block.is_empty()).collect();
    // Between two of these rows all are in the same blocks.
    let mut lines = vec![0, nrows];
    lines.extend(blocks.iter().flat_map(|b| [b.rows.start, b.rows.end]));
    lines.sort_unstable();
    lines.dedup();
    if nrows == 0 || ncols == 0 {
        return true;
    }
    let mut ends: Vec<(u32, i32, usize)> = Vec::with_capacity(2 * blocks.len());
    for (at, block) in blocks.iter().enumerate() {
        ends.push((block.cols.start, 1, at));
        ends.push((block.cols.end, -1, at));
    }
    ends.sort_unstable();
    let mut counts = Counts::new(lines.len() - 1);
    let mut next = 0;
    for ends in ends.chunk_by(|a, b| a.0 == b.0) {
        // The columns up to here are as those before.
        if ends[0].0 > next && counts.least() == 0 {
            return false;
        }
        next = ends[0].0;
        for &(_, more, at) in ends {
            let place = |row| lines.partition_point(|&line| line < row);
            let rows = &blocks[at].rows;
            counts.add(place(rows.start)..place(rows.end), more);
        }
    }
    next == ncols
}

/// Numbers to which a range of them is added, and the least of all: a tree whose nodes
/// have the least of those below, with what was added to all of these.
struct Counts {
    len: usize,
    nodes: Vec<(i32, i32)>,
}

impl Counts {
    fn new(len: usize) -> Self {
        Self {
            len,
            nodes: vec![(0, 0); 2 * len.next_power_of_two()],
        }
    }

    fn least(&self) -> i32 {
        self.nodes[1].0
    }

    fn add(&mut self, range: std::ops::Range<usize>, more: i32) {
        self.add_below(1, 0..self.len, &range, more);
    }

    fn add_below(
        &mut self,
        node: usize,
        of: std::ops::Range<usize>,
        range: &std::ops::Range<usize>,
        more: i32,
    ) {
        if range.start >= of.end || range.end <= of.start {
            return;
        }
        if range.start <= of.start && range.end >= of.end {
            self.nodes[node].0 += more;
            self.nodes[node].1 += more;
            return;
        }
        let middle = of.start + of.len().div_ceil(2);
        self.add_below(2 * node, of.start..middle, range, more);
        self.add_below(2 * node + 1, middle..of.end, range, more);
        let least = self.nodes[2 * node].0.min(self.nodes[2 * node + 1].0);
        self.nodes[node].0 = least + self.nodes[node].1;
    }
}

/// The cells of a merged raster without a window that lie in the region of a chunk of the
/// run, whichever, or in that of a `noprocess` source: what a chunk makes of the points
/// there is for its later stages, and is written by none (D440).
pub struct Regions {
    blocks: Vec<Block>,
    /// The same, to look them up.
    boxes: Boxes,
}

impl Regions {
    /// Those of a run, where the raster has these beyond the aligned regions.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`](lasrust_core::Grid::aligned).
    pub fn new(merged: &MergedCells, chunks: &Chunks, beyond: Beyond) -> Result<Self, Error> {
        let blocks = merged.covered(chunks, beyond)?;
        let edges = |b: &Block| [b.cols.start, b.rows.start, b.cols.end, b.rows.end].map(f64::from);
        Ok(Self {
            boxes: Boxes::new(blocks.iter().map(edges)),
            blocks,
        })
    }

    /// Whether each cell of a block is in one, row by row.
    pub fn of(&self, block: &Block) -> Vec<bool> {
        let mut all = vec![false; block.len() as usize];
        let (rows, cols) = (&block.rows, &block.cols);
        let area = [cols.start, rows.start, cols.end, rows.end].map(f64::from);
        for number in self.boxes.all(area) {
            let shared = self.blocks[number as usize].shared(block);
            for row in shared.rows.clone() {
                let first = (row - rows.start) as usize * cols.len();
                let within = |col: u32| first + (col - cols.start) as usize;
                if !shared.cols.is_empty() {
                    all[within(shared.cols.start)..within(shared.cols.end)].fill(true);
                }
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a look at each cell.
    #[test]
    fn a_gap_is_what_the_cells_say() {
        let slow = |blocks: &[Block], [nrows, ncols]: [u32; 2], most: u32| {
            let away = |at: u32, of: &std::ops::Range<u32>| {
                of.start
                    .saturating_sub(at)
                    .max((at + 1).saturating_sub(of.end))
            };
            let cells = (0..nrows).flat_map(|row| (0..ncols).map(move |col| (row, col)));
            let nearest = cells.map(|(row, col)| {
                let blocks = blocks.iter().filter(|block| !block.is_empty());
                let to = blocks.map(|b| away(row, &b.rows).max(away(col, &b.cols)));
                to.min().unwrap_or(u32::MAX)
            });
            nearest.max().unwrap_or(0).min(most)
        };
        let mut random = 7_u64;
        let mut below = |end: u32| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((random >> 33) % u64::from(end)) as u32
        };
        let mut found = [0; 3];
        for _ in 0..3000 {
            let size = [1 + below(12), 1 + below(12)];
            let blocks: Vec<Block> = (0..below(6))
                .map(|_| {
                    let mut side = |end: u32| {
                        let first = below(end + 2);
                        first..first + below(8)
                    };
                    let (rows, cols) = (side(size[0]), side(size[1]));
                    // As those of chunks, within the grid.
                    let within =
                        |r: std::ops::Range<u32>, end: u32| r.start.min(end)..r.end.min(end);
                    Block {
                        rows: within(rows, size[0]),
                        cols: within(cols, size[1]),
                    }
                })
                .collect();
            let most = below(9);
            let expected = slow(&blocks, size, most);
            assert_eq!(
                gap(&blocks, size, most),
                expected,
                "{blocks:?} {size:?} {most}"
            );
            found[(expected > 0) as usize + (expected == most) as usize] += 1;
        }
        assert!(found.iter().all(|&n| n > 10), "{found:?}");
    }
}
