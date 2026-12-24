//! The cells of `rasterize` with `connect` (ST-12): the value of a triangulation at the
//! centre of each.

use std::f64::consts::FRAC_1_SQRT_2;

use lasr_algo::Matrix;
use lasr_core::{Cell, Grid, NODATA};
use rayon::prelude::*;

use super::Triangulation;
use crate::plan::{self, Boxes, Core};
use crate::raster::{Block, ChunkCells, MergedCells};
use crate::runner::Error;

/// So many cells are looked up one after the other: a millisecond or less.
const WORK: usize = 1 << 12;

/// The values of some cells, and which are sure (ST-11).
pub(super) struct Interpolated {
    /// Row by row; [`NODATA`] where there is none.
    pub(super) values: Vec<f32>,
    /// Whether the points that the chunk did not read could not change them. A cell
    /// that is not written is.
    sure: Vec<bool>,
}

impl Interpolated {
    /// Those of a block of cells of a grid, of which the chunk writes some.
    pub(super) fn new(
        made: &Triangulation,
        grid: &Grid,
        block: &Block,
        writes: impl Fn(Cell) -> bool + Sync,
        check: impl Fn() -> Result<(), Error> + Sync,
    ) -> Result<Self, Error> {
        let count = usize::try_from(block.len());
        let count = count.map_err(|_| Error::Misused("a block of cells beyond the memory"))?;
        let (mut values, mut sure) = (vec![NODATA; count], vec![true; count]);
        let parts = values.par_chunks_mut(WORK).zip(sure.par_chunks_mut(WORK));
        parts.enumerate().try_for_each(|(part, (values, sure))| {
            check()?;
            let mut lookup = made.lookup();
            for (at, (value, sure)) in (part * WORK..).zip(values.iter_mut().zip(sure)) {
                let across = block.cols.len();
                // Within the block, whose numbers are `u32`.
                let cell = Cell {
                    row: block.rows.start + (at / across) as u32,
                    col: block.cols.start + (at % across) as u32,
                };
                if !writes(cell) {
                    continue;
                }
                let [x, y] = grid.centre(cell);
                let found = lookup.find(x, y);
                *sure = found.is_sure;
                if let Some(found) = found.value.map(|v| v as f32).filter(|v| v.is_finite()) {
                    *value = found;
                }
            }
            Ok::<(), Error>(())
        })?;
        Ok(Self { values, sure })
    }

    /// How many are not sure.
    pub(super) fn unsure(&self) -> u64 {
        self.sure.par_iter().filter(|sure| !**sure).count() as u64
    }

    /// The largest block of these whose cells are all sure; of several the first by its
    /// last row and then its first column. Empty when none is.
    pub(super) fn complete(&self, of: &Block) -> Block {
        let across = of.cols.len();
        let mut best = (0, Block::default());
        // How many sure cells are above the end of each column, and the columns from
        // which a block of such a height can go on.
        let mut heights = vec![0_u32; across];
        let mut open: Vec<(u32, u32)> = Vec::new();
        if across == 0 {
            return best.1;
        }
        for (row, sure) in (0..).zip(self.sure.chunks_exact(across)) {
            for (height, sure) in heights.iter_mut().zip(sure) {
                *height = if *sure { *height + 1 } else { 0 };
            }
            for (col, height) in (0..).zip(heights.iter().copied().chain([0])) {
                let mut from = col;
                while let Some(&(start, high)) = open.last().filter(|(_, high)| *high >= height) {
                    let size = u64::from(high) * u64::from(col - start);
                    if size > best.0 {
                        let rows = row + 1 - high..row + 1;
                        let cols = start..col;
                        best = (size, Block { rows, cols });
                    }
                    from = start;
                    open.pop();
                }
                open.push((from, height));
            }
            open.clear();
        }
        let Block { rows, cols } = best.1;
        Block {
            rows: of.rows.start + rows.start..of.rows.start + rows.end,
            cols: of.cols.start + cols.start..of.cols.start + cols.end,
        }
    }
}

/// The chunks of a run that write one raster, by their core regions.
pub(super) struct Neighbours(Boxes);

impl Neighbours {
    /// `None` when there is no other chunk.
    pub(super) fn new(chunks: &plan::Chunks) -> Option<Self> {
        let core = |chunk: plan::Chunk| match chunk.core().bounds() {
            Some(b) => [b.xmin(), b.ymin(), b.xmax(), b.ymax()],
            // It touches nothing.
            None => [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ],
        };
        (chunks.len() > 1).then(|| Self(Boxes::new(chunks.iter().map(core))))
    }

    /// The others that may have cells of a chunk, which writes `cells`.
    pub(super) fn of(
        &self,
        chunk: &plan::Chunk,
        chunks: &plan::Chunks,
        merged: &MergedCells,
    ) -> Result<Vec<Writer>, Error> {
        let Some(b) = chunk.core().bounds() else {
            return Ok(Vec::new());
        };
        // An aligned region is no more than two cells larger on each side.
        let by = 4.0 * merged.grid().resolution();
        let area = [b.xmin() - by, b.ymin() - by, b.xmax() + by, b.ymax() + by];
        let places = self.0.all(area).into_iter().map(|place| place as usize);
        let others = places.filter(|place| *place != chunk.place());
        let writer = |place| {
            let chunk = chunks.get(place);
            let chunk = chunk.ok_or(Error::Misused("a chunk that the plan does not have"))?;
            let cells = merged.of(&chunk);
            let cells = cells.map_err(|error| Error::Stage(Box::new(error)))?;
            Ok(Writer::new(cells, &chunk))
        };
        others.map(writer).collect()
    }
}

/// A chunk and the cells that it can write.
pub(super) struct Writer {
    cells: ChunkCells,
    core: Core,
}

impl Writer {
    pub(super) fn new(cells: ChunkCells, chunk: &plan::Chunk) -> Self {
        let core = chunk.core();
        Self { cells, core }
    }

    pub(super) fn cells(&self) -> &ChunkCells {
        &self.cells
    }

    /// Whether it can write a cell: those of its aligned core region that the mask of a
    /// circle leaves (DM-30, DM-31). The cells beside it that points on its edges bring
    /// are for points alone.
    fn can(&self, cell: Cell) -> bool {
        self.cells.is_aligned(cell) && self.cells.rank(cell).is_some()
    }

    /// How far a place is from the core region.
    fn away(&self, [x, y]: [f64; 2]) -> f64 {
        match self.core {
            Core::Rectangle(b) => {
                let away = |v: f64, low: f64, high: f64| (low - v).max(v - high).max(0.0);
                away(x, b.xmin(), b.xmax()).hypot(away(y, b.ymin(), b.ymax()))
            }
            Core::Disc {
                x: centre_x,
                y: centre_y,
                radius,
            } => ((x - centre_x).hypot(y - centre_y) - radius).max(0.0),
            Core::Empty => f64::INFINITY,
        }
    }

    /// Which of several has a cell, the lowest: one whose core region holds the centre,
    /// and of these the first.
    fn rank(&self, centre: [f64; 2]) -> (bool, usize) {
        (self.away(centre) > 0.0, self.cells.place())
    }
}

/// The cells that a chunk writes. Regions grown to whole cells overlap, and no point says
/// which chunk a cell belongs to, so that each has one that writes it: that whose core
/// region holds its centre knows most around it.
///
/// Behind a matrix a raster has one chunk (D251), and the box around its region holds
/// places far from it: of these the cells count that the region touches.
pub(super) struct Writes<'a> {
    of: &'a Writer,
    others: &'a [Writer],
    /// The way back, and from the centre of a cell to its corners.
    back: Option<(Matrix, f64)>,
}

impl<'a> Writes<'a> {
    pub(super) fn new(of: &'a Writer, others: &'a [Writer], moved: Option<&Matrix>) -> Self {
        let back = moved.filter(|moved| moved.keeps_distances());
        let half = of.cells.grid().resolution() * FRAC_1_SQRT_2;
        Self {
            of,
            others,
            back: back.and_then(Matrix::inverse).map(|back| (back, half)),
        }
    }

    pub(super) fn has(&self, cell: Cell) -> bool {
        if !self.of.can(cell) {
            return false;
        }
        let centre = self.of.cells.grid().centre(cell);
        if let Some((back, half)) = &self.back {
            let [x, y, _] = back.point([centre[0], centre[1], 0.0]);
            return self.of.away([x, y]) <= *half;
        }
        let rank = self.of.rank(centre);
        let is_before = |other: &Writer| other.rank(centre) < rank && other.can(cell);
        !self.others.iter().any(is_before)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lasr_core::BoundingBox;

    use super::*;
    use crate::pipeline::Query;
    use crate::plan::random::Random;
    use crate::plan::{Buffer, Chunks, Cutting, Source};

    /// However a run is cut, by files with gaps, by a grid or by queries: each cell that a
    /// chunk can write is written by one, and where the core region of one holds its
    /// centre, by such a one.
    #[test]
    fn each_cell_has_one_writer() {
        let mut r = Random::new(8);
        let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
        let mut seen = [0; 4];
        for round in 0..if cfg!(miri) { 8 } else { 400 } {
            let area = |r: &mut Random| {
                let [x, y, w, h] = [40.0, 40.0, 25.0, 25.0].map(|most| most * r.unit());
                [x, y, x + w, y + h]
            };
            let sources = (0..1 + r.below(4)).map(|_| Source {
                stem: "s".into(),
                bounds: bounds(area(&mut r)),
            });
            let sources = sources.collect();
            let queries: Vec<Query> = match round % 4 {
                0 => (0..3)
                    .map(|_| Query::Circle {
                        x: 60.0 * r.unit(),
                        y: 60.0 * r.unit(),
                        radius: 15.0 * r.unit(),
                    })
                    .collect(),
                1 => (0..3)
                    .map(|_| Query::Rectangle(bounds(area(&mut r))))
                    .collect(),
                _ => Vec::new(),
            };
            let cutting = Cutting {
                chunk: if round % 4 == 2 { 7.3 } else { 0.0 },
                queries: &queries,
                noprocess: None,
                buffer: Buffer::new(2.0, []).unwrap(),
            };
            let Ok(chunks) = Chunks::new(sources, &cutting) else {
                continue;
            };
            let res = [1.0, 2.5][round / 4 % 2];
            let merged = MergedCells::new(&chunks, res, res, round % 8 == 7).unwrap();
            let neighbours = Neighbours::new(&chunks);
            let mut can = BTreeMap::new();
            let mut writes = Vec::new();
            for chunk in chunks.iter() {
                let of = Writer::new(merged.of(&chunk).unwrap(), &chunk);
                let others = neighbours.as_ref();
                let others = others.map(|all| all.of(&chunk, &chunks, &merged).unwrap());
                let others = others.unwrap_or_default();
                let has = Writes::new(&of, &others, None);
                for cell in of.cells().block().cells() {
                    let is_inside = of.away(merged.grid().centre(cell)) == 0.0;
                    if of.can(cell) {
                        *can.entry((cell.row, cell.col)).or_insert(false) |= is_inside;
                    }
                    let is_blank = of.cells().is_blank(cell);
                    seen[3] += usize::from(is_blank);
                    if has.has(cell) {
                        assert!(!is_blank, "{round}: beside the circle");
                        writes.push(((cell.row, cell.col), is_inside));
                    }
                }
            }
            writes.sort_unstable();
            seen[0] += usize::from(chunks.len() > 1);
            seen[1] += writes.iter().filter(|(_, is_inside)| !is_inside).count();
            seen[2] += writes.len();
            assert!(writes.into_iter().eq(can), "{round}");
        }
        let least = if cfg!(miri) { 0 } else { 200 };
        assert!(seen.iter().all(|&n| n > least), "{seen:?}");
    }

    /// Against all blocks, on small patterns.
    #[test]
    fn the_complete_cells_are_the_largest_sure_block() {
        let mut state = 5_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            state >> 40
        };
        for round in 0..if cfg!(miri) { 20 } else { 2000 } {
            let of = Block {
                rows: 7..7 + (next() % 7) as u32,
                cols: 3..3 + (next() % 7) as u32,
            };
            let count = of.len() as usize;
            let sure: Vec<bool> = (0..count).map(|_| next() % 10 < round % 11).collect();
            let is_sure = |row: u32, col: u32| {
                let row = (row - of.rows.start) as usize;
                sure[row * of.cols.len() + (col - of.cols.start) as usize]
            };
            let mut most = 0;
            for top in of.rows.clone() {
                for end in top..=of.rows.end {
                    for left in of.cols.clone() {
                        for right in left..=of.cols.end {
                            let all = (top..end).all(|r| (left..right).all(|c| is_sure(r, c)));
                            if all {
                                most = most.max((end - top) * (right - left));
                            }
                        }
                    }
                }
            }
            let values = vec![NODATA; count];
            let made = Interpolated {
                values,
                sure: sure.clone(),
            };
            let found = made.complete(&of);
            assert_eq!(found.len(), u64::from(most), "{found:?}");
            assert!(found.cells().all(|cell| is_sure(cell.row, cell.col)));
            assert_eq!(made.unsure(), sure.iter().filter(|s| !**s).count() as u64);
        }
    }
}
