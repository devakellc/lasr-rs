//! The automatic split of chunks that hold too many points (EN-12).

use lasrust_core::BoundingBox;

use super::boxes::{Edges, edges};
use super::owner::{Cell, boxed};
use super::{Chunk, Chunks, Core, Cut, Entry, MAX_CHUNKS, PieceOf, PlanError, chunk};
use crate::pipeline::Query;

/// When a chunk is split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    /// The most points of a cell that is not cut further.
    pub target: u64,
    /// The depth of the octree below which no cell is cut, whatever its
    /// estimate; at most 31 counts, the deepest level whose keys are `i32`.
    pub max_depth: u32,
}

impl Default for Split {
    /// 8 million points (OQ-7), and cells down to 1/4,096 of the octree, 2.4 m
    /// for one of 10 km.
    fn default() -> Self {
        Self {
            target: 8_000_000,
            max_depth: 12,
        }
    }
}

/// A cell of the octree in the plane.
#[derive(Clone, Copy)]
struct Quarter {
    depth: u32,
    column: u32,
    row: u32,
    /// What it owns of the chunk.
    cell: Cell,
}

impl Chunks {
    /// Splits the chunks by file and those of a rectangle whose points come
    /// from one octree source, when they hold more than the target, and puts
    /// their pieces in their place (EN-12). Whether a run may be split at all,
    /// which its mode and its stages say, is for the caller. Chunks by grid,
    /// discs, chunks that own points of several sources, by their declared
    /// boxes, and chunks that were split already stay whole.
    ///
    /// `octree` gives the square that the root node of a source covers in the
    /// plane, `None` for a source that has no octree. `estimate` gives the
    /// points of a source in a rectangle; it is asked first for the whole core
    /// region of a chunk, then for each cell clipped to it.
    ///
    /// # Errors
    ///
    /// Those of `estimate`, and [`PlanError::TooMany`] when the run would have
    /// more than [`MAX_CHUNKS`] pieces. The chunks are then as they were.
    pub fn split<E: From<PlanError>>(
        &mut self,
        split: &Split,
        mut octree: impl FnMut(usize) -> Option<BoundingBox>,
        mut estimate: impl FnMut(usize, &BoundingBox) -> Result<u64, E>,
    ) -> Result<(), E> {
        if matches!(self.cut, Cut::Grid { .. }) {
            return Ok(());
        }
        let mut entries = Vec::with_capacity(self.entries.len());
        let mut pieces = self.pieces.clone();
        for entry in &self.entries {
            let whole = self.may_split(entry);
            let cut = whole.and_then(|(source, core)| Some((source, core, octree(source)?)));
            let Some((source, core, root)) = cut else {
                entries.push(*entry);
                continue;
            };
            let most = MAX_CHUNKS - pieces.len();
            let cells = cut_down(split, core, edges(&root), most, |area| {
                estimate(source, area)
            })?;
            if cells.len() < 2 {
                entries.push(*entry);
                continue;
            }
            for (number, cell) in (0..).zip(cells) {
                entries.push(Entry {
                    index: entry.index,
                    // Below `MAX_CHUNKS`.
                    piece: Some(pieces.len() as u32),
                });
                pieces.push(PieceOf { number, cell });
            }
        }
        self.entries = entries;
        self.pieces = pieces;
        Ok(())
    }

    /// Splits the chunks by file that are too large along the lines whose X or Y is a
    /// multiple of `side`, and puts their pieces in their place: what is done where the
    /// cells of a chunk count and not its points (D438). Other chunks stay whole.
    ///
    /// # Errors
    ///
    /// [`PlanError::TooMany`] when the run would have more than [`MAX_CHUNKS`] pieces. The
    /// chunks are then as they were.
    pub(crate) fn split_into_squares(
        &mut self,
        side: f64,
        is_too_large: impl Fn(&Chunk) -> bool,
    ) -> Result<(), PlanError> {
        if !matches!(self.cut, Cut::File { .. }) {
            return Ok(());
        }
        let mut entries = Vec::with_capacity(self.entries.len());
        let mut pieces = self.pieces.clone();
        for (place, entry) in self.entries.iter().enumerate() {
            let whole = self.may_split(entry);
            let whole = whole.filter(|_| is_too_large(&self.describe(place, entry)));
            let Some([west, south, east, north]) = whole.map(|(_, core)| edges(&core)) else {
                entries.push(*entry);
                continue;
            };
            let most = MAX_CHUNKS - pieces.len();
            let cols = strips(side, west, east, most)?;
            let rows = strips(side, south, north, most)?;
            if rows.len().saturating_mul(cols.len()) > most {
                return Err(PlanError::TooMany);
            }
            if rows.len() * cols.len() < 2 {
                entries.push(*entry);
                continue;
            }
            // From north to south, then from west to east.
            let cells = rows.iter().rev().flat_map(|[south, north]| {
                cols.iter()
                    .map(|[west, east]| Cell([*west, *south, *east, *north]))
            });
            for (number, cell) in (0..).zip(cells) {
                entries.push(Entry {
                    index: entry.index,
                    // Below `MAX_CHUNKS`.
                    piece: Some(pieces.len() as u32),
                });
                pieces.push(PieceOf { number, cell });
            }
        }
        self.entries = entries;
        self.pieces = pieces;
        Ok(())
    }

    /// The one source whose points a chunk owns and its core region, when it
    /// may be split.
    fn may_split(&self, entry: &Entry) -> Option<(usize, BoundingBox)> {
        if entry.piece.is_some() {
            return None;
        }
        let query = match &self.cut {
            Cut::Query { queries, .. } => Some(queries[entry.index as usize]),
            _ => None,
        };
        if matches!(query, Some(Query::Circle { .. })) {
            return None;
        }
        let Core::Rectangle(core) = self.core_of(entry.index) else {
            return None;
        };
        let source = match query {
            // Its own.
            None => entry.index as usize,
            // Of all those that the rectangle touches: the search ends at the
            // second.
            Some(query) => {
                let area = chunk::reach_of(&query, 0.0);
                let mut only = None;
                let several = self.boxes.any(area, |i| only.replace(i as usize).is_some());
                if several {
                    return None;
                }
                only?
            }
        };
        Some((source, core))
    }
}

/// The parts of a side from `low` to `high` between the multiples of `side` strictly
/// inside it, without end on the outside; no more than `most`.
pub(super) fn strips(
    side: f64,
    low: f64,
    high: f64,
    most: usize,
) -> Result<Vec<[Option<f64>; 2]>, PlanError> {
    // As many as a number of this kind tells apart.
    let farthest = low.abs().max(high.abs()) / side;
    if !(farthest < 2_f64.powi(52) && (high - low) / side < most as f64) {
        return Err(PlanError::TooMany);
    }
    let first = (low / side).floor();
    let lines = (0..).map(|n| (first + f64::from(n)) * side);
    let inside = lines
        .skip_while(|line| *line <= low)
        .take_while(|line| *line < high);
    let mut strips = Vec::new();
    let mut before = None;
    for line in inside {
        strips.push([before, Some(line)]);
        before = Some(line);
    }
    strips.push([before, None]);
    Ok(strips)
}

/// The cells that a core region is cut into along an octree whose root is
/// `root`, in the order of their numbers; one when it stays whole. They tile
/// the plane: only lines strictly inside the region cut it, and the cells are
/// without end on its outer edges (DM-21).
fn cut_down<E: From<PlanError>>(
    split: &Split,
    core: BoundingBox,
    root: Edges,
    most: usize,
    mut estimate: impl FnMut(&BoundingBox) -> Result<u64, E>,
) -> Result<Vec<Cell>, E> {
    let core = edges(&core);
    let mut done: Vec<(BoundingBox, Cell)> = Vec::new();
    let mut left = vec![Quarter {
        depth: 0,
        column: 0,
        row: 0,
        cell: Cell::ALL,
    }];
    while let Some(quarter) = left.pop() {
        // Not empty: every line lies inside the region.
        let Some(area) = boxed(quarter.cell.within(core)) else {
            continue;
        };
        let quarters = if estimate(&area)? > split.target {
            quarter.cut(root, core, split.max_depth.min(31))
        } else {
            Vec::new()
        };
        if quarters.is_empty() {
            done.push((area, quarter.cell));
        } else {
            left.extend(quarters);
        }
        // A chunk that stays whole makes no piece.
        if done.len() + left.len() > most.max(1) {
            return Err(PlanError::TooMany.into());
        }
    }
    // By their north-west corner, from north to south, then from west to east.
    done.sort_unstable_by(|(a, _), (b, _)| {
        let rows = b.ymax().total_cmp(&a.ymax());
        rows.then(a.xmin().total_cmp(&b.xmin()))
    });
    Ok(done.into_iter().map(|(_, cell)| cell).collect())
}

impl Quarter {
    /// The parts of the cell that its middle lines make of the core region,
    /// two or four; when they pass beside the region, those of the child that
    /// holds all of it, and so on. None at the depth limit.
    fn cut(mut self, root: Edges, core: Edges, max_depth: u32) -> Vec<Self> {
        while self.depth < max_depth {
            self.depth += 1;
            let [x, y] = [(0, self.column), (1, self.row)].map(|(axis, place)| {
                // As the readers compute the edges of nodes: the size is
                // exact, and one product and one sum are rounded.
                let size = (root[axis + 2] - root[axis]) / f64::from(self.depth).exp2();
                root[axis] + f64::from(2 * place + 1) * size
            });
            // Which halves hold some of the region; both when the line does.
            let halves = |line: f64, low: f64, high: f64| match line {
                _ if line > low && line < high => [true, true],
                _ if line <= low => [false, true],
                _ => [true, false],
            };
            let columns = halves(x, core[0], core[2]);
            let rows = halves(y, core[1], core[3]);
            let (cuts_x, cuts_y) = (columns == [true; 2], rows == [true; 2]);
            let mut children = Vec::with_capacity(4);
            for (row, _) in (0..).zip(rows).filter(|r| r.1) {
                for (column, _) in (0..).zip(columns).filter(|c| c.1) {
                    let mut child = Self {
                        depth: self.depth,
                        column: 2 * self.column + column,
                        row: 2 * self.row + row,
                        cell: self.cell,
                    };
                    // West, south, east, north: the line is the west side of
                    // the eastern column and the east side of the western.
                    if cuts_x {
                        child.cell.0[if column == 1 { 0 } else { 2 }] = Some(x);
                    }
                    if cuts_y {
                        child.cell.0[if row == 1 { 1 } else { 3 }] = Some(y);
                    }
                    children.push(child);
                }
            }
            match children[..] {
                [only] => self = only,
                _ => return children,
            }
        }
        Vec::new()
    }
}
