//! `focal` and `pit_fill` (ST-21, ST-22): the raster of an earlier stage of the chunk with
//! its cells filtered, of which `rasterize` writes the cells.

use std::ops::{Add, Range};

use lasrust_algo::cells::Cells;
use lasrust_algo::focal::{Function, Window, focal};
use lasrust_algo::pit_fill::{self, pit_fill};
use lasrust_core::{Cell, NODATA, RasterView};

use super::interpolate::Unsure;
use crate::describe::{PIT_FILL_CELL, SURFACE_BUFFER, cells_around};
use crate::engine::Setup;
use crate::pipeline::Operation;
use crate::plan::Chunks;
use crate::raster::{Block, ChunkCells, Layout, MergedCells, Patch};
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::Error;

/// The rows that a `focal` filters at once, but for those of its window around them:
/// between two such parts a run can be stopped.
const ROWS: u32 = 256;

/// What makes the cells.
pub(super) struct Filtered {
    filter: Filter,
    /// The names of the bands, those of the raster that it takes.
    names: Vec<String>,
    res: f64,
    reach: f64,
    is_of_triangles: bool,
    /// How many cells beside the region of a chunk it writes (D356).
    beside: u32,
}

enum Filter {
    Focal(Window, Function),
    PitFill(pit_fill::Parameters),
}

/// How far from a cell of the raster of a stage the points can lie by which it goes: 0
/// for that of a file. And whether it comes from a triangulation, whose cells say
/// themselves whether they are sure: it counts for 0.
fn reach(plan: &ReadPlan<'_>, stage: usize) -> (f64, bool) {
    let pipeline = plan.pipeline();
    let res = plan.cell(stage).unwrap_or_default();
    let (mut at, mut all, mut is_of_triangles) = (Some(stage), 0.0, false);
    while let Some(stage) = at {
        let operation = pipeline.stages()[stage].operation();
        is_of_triangles |= matches!(operation, Operation::RasterizeTriangulation { .. });
        all += match operation {
            Operation::Rasterize { res, window, .. } => ((window - res) / 2.0).max(0.0),
            Operation::RasterizeTriangulation { .. } => 0.0,
            Operation::Spikefree { .. } => SURFACE_BUFFER / plan.metres_of_unit(stage),
            _ => f64::from(cells_around(operation, res).unwrap_or_default()) * res,
        };
        at = pipeline.connection(stage, crate::pipeline::ConnectKey::Connect);
    }
    (all, is_of_triangles)
}

impl Filtered {
    /// `None` for a stage that filters no cells.
    pub(super) fn new(
        setup: &Setup<'_, '_>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error + Send + Sync>> {
        let (plan, index) = (setup.plan(), setup.index());
        let pipeline = plan.pipeline();
        let Some(res) = plan.cell(index) else {
            return Ok(None);
        };
        let filter = match setup.stage().operation() {
            Operation::Focal { size, function } => {
                Filter::Focal(Window::new(*size, res)?, *function)
            }
            Operation::PitFill { parameters } => Filter::PitFill(*parameters),
            _ => return Ok(None),
        };
        let (reach, is_of_triangles) = reach(plan, index);
        Ok(Some(Self {
            filter,
            names: pipeline.bands(index),
            res,
            reach,
            is_of_triangles,
            beside: plan.cells_beyond(index),
        }))
    }

    pub(super) fn names(&self) -> &[String] {
        &self.names
    }

    /// How far around a cell the points count for it, all the stages before included.
    pub(super) fn reach(&self) -> f64 {
        self.reach
    }

    /// Whether its cells come from a triangulation.
    pub(super) fn is_of_triangles(&self) -> bool {
        self.is_of_triangles
    }

    pub(super) fn beside(&self) -> u32 {
        self.beside
    }

    /// Which cells it makes of complete cells of this raster alone.
    pub(super) fn sure(&self, raster: &dyn RasterView) -> Sure {
        let around = match &self.filter {
            Filter::Focal(window, _) => window.reach(),
            Filter::PitFill(parameters) => parameters.reach(),
        };
        Sure::new(raster, around)
    }

    /// What the stage returns for these files.
    pub(super) fn result(&self, files: Vec<String>) -> StageResult {
        match self.filter {
            Filter::Focal(..) => StageResult::Focal(files),
            Filter::PitFill(_) => StageResult::PitFill(files),
        }
    }

    /// The bytes that a chunk needs, beside those that go by its area: for the cells of its
    /// window around its region, for those that `pit_fill` is given around that, and for the
    /// rows that `focal` works in. And those that each thread of the run needs, whichever
    /// chunk it works for.
    pub(super) fn memory(
        &self,
        chunks: &Chunks,
        windows: &MergedCells,
    ) -> Result<[u64; 2], lasrust_core::Error> {
        const CELL: u64 = size_of::<f32>() as u64;
        // The results, the patch of the chunk and what later stages take.
        let mut of_window = 3 * CELL * self.names.len() as u64;
        if self.is_of_triangles {
            // What says which cells are sure, and the sums for it.
            of_window += CELL + 2;
        }
        let (of_window, of_margin, more) = match &self.filter {
            Filter::Focal(..) => (of_window, 0, 0),
            Filter::PitFill(parameters) => {
                let more = 2 * u64::from(parameters.reach());
                (of_window + PIT_FILL_CELL, PIT_FILL_CELL + CELL, more)
            }
        };
        let mut most = [0; 2];
        for chunk in chunks.iter() {
            let window = windows.around(&chunk)?;
            let sides = [&window.block().rows, &window.block().cols].map(|r| r.len() as u64);
            let all = sides.map(|side| side.saturating_add(more));
            let all = all[0].saturating_mul(all[1]);
            let window = sides[0] * sides[1];
            // By the area, as the rest of what the chunk needs is counted.
            let own = (chunk.core().area() / (self.res * self.res)) as u64;
            let around = window.saturating_sub(own).saturating_mul(of_window);
            let margin = (all - window).saturating_mul(of_margin);
            let [rows, thread] = match &self.filter {
                Filter::Focal(window, function) => of_rows(window, *function, sides),
                Filter::PitFill(_) => [0; 2],
            };
            let all = around.saturating_add(margin).saturating_add(rows);
            most = [most[0].max(all), most[1].max(thread)];
        }
        Ok(most)
    }

    /// The results for the cells of a window. Whatever has loops of rayon runs by
    /// `compute`.
    pub(super) fn of(
        &self,
        raster: &dyn RasterView,
        compute: &Compute<'_>,
    ) -> Result<Image, Error> {
        let block = Block {
            rows: raster.rows(),
            cols: raster.cols(),
        };
        let mut bands = Vec::with_capacity(raster.bands());
        for band in 0..raster.bands() {
            bands.push(match &self.filter {
                _ if block.is_empty() => Vec::new(),
                Filter::Focal(window, function) => {
                    of_focal(raster, band, &block, (window, *function), compute)?
                }
                Filter::PitFill(parameters) => {
                    of_pit_fill(raster, band, &block, parameters, compute)?
                }
            });
        }
        Ok(Image { block, bands })
    }
}

/// How many rows of a window a `focal` of this reach filters at once. Few are filtered
/// twice.
fn step(reach: u32) -> u32 {
    ROWS.max(reach.saturating_mul(4))
}

/// The bytes of the rows that a `focal` works in at once over a window of these sides, those
/// that it takes and those that it makes, and of what each thread sorts for medians.
fn of_rows(window: &Window, function: Function, [rows, cols]: [u64; 2]) -> [u64; 2] {
    let reach = u64::from(window.reach());
    let part = (u64::from(step(window.reach())) + 2 * reach).min(rows);
    let around = (2 * reach + 1).min(rows);
    let thread = match function {
        // A value with its place, its rank and a bit for each cell of the block and around.
        Function::Median => around * (256.max(8 * reach) + 2 * reach).min(cols) * 13,
        // A value and a count for each cell of a block.
        _ => 2048.min(cols) * 8,
    };
    [part * cols * 2 * size_of::<f32>() as u64, thread]
}

/// Does a job on the pool of the run, unless the run is to stop
/// ([`runner::Chunk::compute`](crate::runner::Chunk::compute)).
pub(super) type Compute<'a> =
    dyn Fn(&(dyn Fn() -> Vec<f32> + Sync)) -> Result<Vec<f32>, Error> + 'a;

/// The parts of a window, each with the rows around it that it takes: more memory than a
/// few rows of the raster is needed for the results alone.
fn of_focal(
    raster: &dyn RasterView,
    band: usize,
    block: &Block,
    (window, function): (&Window, Function),
    compute: &Compute<'_>,
) -> Result<Vec<f32>, Error> {
    let (reach, ncols) = (window.reach(), block.cols.len());
    let mut all = Vec::with_capacity(block.rows.len() * ncols);
    let mut cells = Vec::new();
    let step = step(reach);
    let mut first = block.rows.start;
    while first < block.rows.end {
        let end = first.saturating_add(step).min(block.rows.end);
        let around = first.saturating_sub(reach).max(block.rows.start)
            ..end.saturating_add(reach).min(block.rows.end);
        cells.clear();
        cells.resize(around.len() * ncols, NODATA);
        raster.copy_block(band, around.clone(), block.cols.clone(), &mut cells);
        let part = Cells::new(&cells, ncols, around.len(), NODATA).map_err(of_stage)?;
        let made = compute(&|| focal(&part, window, function))?;
        let own = (first - around.start) as usize * ncols..(end - around.start) as usize * ncols;
        all.extend_from_slice(&made[own]);
        first = end;
    }
    Ok(all)
}

/// With as many cells without data around the window as a result can depend on, so that
/// a chunk gives what the whole raster does (V311).
fn of_pit_fill(
    raster: &dyn RasterView,
    band: usize,
    block: &Block,
    parameters: &pit_fill::Parameters,
    compute: &Compute<'_>,
) -> Result<Vec<f32>, Error> {
    let too_large = || {
        Error::Stage(
            format!(
                "{} rows and {} columns, with {} cells more on each side that `pit_fill` looks \
                 at, do not fit in memory",
                block.rows.len(),
                block.cols.len(),
                parameters.reach()
            )
            .into(),
        )
    };
    let reach = parameters.reach() as usize;
    let side = |r: &Range<u32>| (2 * reach).checked_add(r.len());
    let (rows, cols) = (side(&block.rows), side(&block.cols));
    let (rows, cols) = rows.zip(cols).ok_or_else(too_large)?;
    let count = rows.checked_mul(cols).ok_or_else(too_large)?;
    // Asked for at once with what the filter needs besides, which would end the program.
    let all = count.checked_mul((PIT_FILL_CELL + 4) as usize / size_of::<f32>() + 1);
    let mut cells: Vec<f32> = Vec::new();
    let room = all.map(|all| cells.try_reserve_exact(all));
    if !matches!(room, Some(Ok(()))) {
        return Err(too_large());
    }
    cells.shrink_to(count);
    cells.resize(count, NODATA);
    let mut row = vec![NODATA; block.cols.len()];
    for (at, to) in (block.rows.clone()).zip(cells.chunks_mut(cols).skip(reach)) {
        raster.copy_block(band, at..at + 1, block.cols.clone(), &mut row);
        to[reach..][..row.len()].copy_from_slice(&row);
    }
    let given = Cells::new(&cells, cols, rows, NODATA).map_err(of_stage)?;
    let made = compute(&|| pit_fill(&given, parameters))?;
    drop(cells);
    let made = made.chunks(cols).skip(reach).take(block.rows.len());
    Ok(made
        .flat_map(|row| &row[reach..][..block.cols.len()])
        .copied()
        .collect())
}

fn of_stage(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// Which cells of a raster have only complete ones as far around them as a filter goes.
pub(super) struct Sure {
    block: Block,
    /// The rows and the columns of the raster: beyond them no run has a value.
    size: [u32; 2],
    around: u32,
    /// How many cells that are not complete lie above and to the left of each corner of
    /// the cells of the window, row by row. The sums wrap, and their differences do not.
    lacking: Vec<u32>,
}

impl Sure {
    fn new(raster: &dyn RasterView, around: u32) -> Self {
        let block = Block {
            rows: raster.rows(),
            cols: raster.cols(),
        };
        let across = block.cols.len() + 1;
        let mut lacking = vec![0; across * (block.rows.len() + 1)];
        for (at, row) in block.rows.clone().enumerate() {
            let mut of_row = 0;
            for (left, col) in block.cols.clone().enumerate() {
                of_row += u32::from(!raster.is_complete(Cell { row, col }));
                let above: u32 = lacking[at * across + left + 1];
                lacking[(at + 1) * across + left + 1] = above.wrapping_add(of_row);
            }
        }
        Self {
            block,
            size: raster.raster_size(),
            around,
            lacking,
        }
    }

    pub(super) fn has(&self, cell: Cell) -> bool {
        let side = |at: u32, size: u32, of: &Range<u32>| {
            let first = at.saturating_sub(self.around);
            let end = at.saturating_add(self.around).saturating_add(1).min(size);
            let is_in = of.start <= first && first < end && end <= of.end;
            is_in.then(|| [(first - of.start) as usize, (end - of.start) as usize])
        };
        let rows = side(cell.row, self.size[0], &self.block.rows);
        let cols = side(cell.col, self.size[1], &self.block.cols);
        let Some(([top, bottom], [left, right])) = rows.zip(cols) else {
            return false;
        };
        let across = self.block.cols.len() + 1;
        let to = |row: usize, col: usize| self.lacking[row * across + col];
        let within = to(bottom, right).wrapping_add(to(top, left));
        within == to(top, right).wrapping_add(to(bottom, left))
    }
}

/// The results for a window, a band after the other.
pub(super) struct Image {
    block: Block,
    bands: Vec<Vec<f32>>,
}

impl Image {
    /// How many of the cells that the chunk writes were made of cells that are not
    /// complete.
    pub(super) fn unsure(
        &self,
        raster: &dyn RasterView,
        sure: &Sure,
        cells: &ChunkCells,
        writes: &dyn Fn(Cell) -> bool,
    ) -> Unsure {
        let written =
            (cells.block().cells()).filter(|&cell| cells.rank(cell).is_some() && writes(cell));
        let unsure = written.filter_map(|cell| {
            let [x, y] = cells.grid().centre(cell);
            let there = raster.cell(x, y);
            if there.is_some_and(|there| sure.has(there)) {
                return None;
            }
            let own = there.filter(|there| self.block.contains(*there));
            let value = own.map_or(NODATA, |there| {
                let row = (there.row - self.block.rows.start) as usize;
                let col = (there.col - self.block.cols.start) as usize;
                self.bands[0][row * self.block.cols.len() + col]
            });
            Some(Unsure::of(value))
        });
        unsure.fold(Unsure::default(), Unsure::add)
    }

    /// Those of the cells that a chunk writes, by its place and by `writes`. Its raster
    /// may be another than that of the window, over cells of the same lines, which are
    /// found by their centres.
    pub(super) fn patch(
        &self,
        raster: &dyn RasterView,
        layout: &Layout,
        cells: &ChunkCells,
        writes: &dyn Fn(Cell) -> bool,
    ) -> Patch {
        let block = cells.block();
        let mut patch = Patch::of_block(layout, block.clone());
        let own = &self.block;
        if own.is_empty() || block.is_empty() {
            return patch;
        }
        // A row of cells is one there, and so is a column: each is looked up with the
        // other coordinate in the window, which may begin or end within the block.
        let [x, y] = raster.centre(Cell {
            row: own.rows.start,
            col: own.cols.start,
        });
        let centre = |row, col| cells.grid().centre(Cell { row, col });
        let (first_row, first_col) = (block.rows.start, block.cols.start);
        let rows = block.rows.clone().map(|row| {
            let [_, y] = centre(row, first_col);
            Some(raster.cell(x, y)?.row)
        });
        let cols = block.cols.clone().map(|col| {
            let [x, _] = centre(first_row, col);
            Some(raster.cell(x, y)?.col)
        });
        let cols: Vec<Option<u32>> = cols.collect();
        for (row, there) in block.rows.clone().zip(rows) {
            let Some(there) = there.filter(|row| own.rows.contains(row)) else {
                continue;
            };
            let before = (there - own.rows.start) as usize * own.cols.len();
            for (col, there) in block.cols.clone().zip(&cols) {
                let Some(there) = there.filter(|col| own.cols.contains(col)) else {
                    continue;
                };
                let cell = Cell { row, col };
                let (Some(_), Some(slot)) = (cells.rank(cell), patch.slot(cell)) else {
                    continue;
                };
                if !writes(cell) {
                    continue;
                }
                let at = before + (there - own.cols.start) as usize;
                for (band, values) in self.bands.iter().enumerate() {
                    patch.add(band, slot, values[at]);
                }
            }
        }
        patch
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::{BoundingBox, Grid};

    use super::*;
    use crate::plan::{Buffer, Cutting, Source};
    use crate::raster::Merge;

    /// A raster of which each cell tells its place, but for a few without data, and the
    /// part of it that is the window.
    struct File {
        grid: Grid,
        rows: Range<u32>,
        cols: Range<u32>,
    }

    fn bounds([xmin, ymin, xmax, ymax]: [f64; 4]) -> BoundingBox {
        BoundingBox::new(xmin, ymin, xmax, ymax).unwrap()
    }

    impl File {
        /// All cells of 1 m of this box.
        fn new(of: [f64; 4]) -> Self {
            let grid = Grid::aligned(&bounds(of), 1.0).unwrap();
            let (rows, cols) = (0..grid.nrows(), 0..grid.ncols());
            Self { grid, rows, cols }
        }
    }

    fn value_at([x, y]: [f64; 2]) -> Option<f32> {
        let value = (x * 37.0 + y * 101.0).rem_euclid(89.0);
        (value > 5.0).then_some(value as f32)
    }

    impl RasterView for File {
        fn bands(&self) -> usize {
            1
        }

        fn cell(&self, x: f64, y: f64) -> Option<Cell> {
            self.grid.cell(x, y)
        }

        fn value(&self, _: usize, cell: Cell) -> Option<f32> {
            let has = self.rows.contains(&cell.row) && self.cols.contains(&cell.col);
            has.then(|| value_at(self.centre(cell)))?
        }

        fn centre(&self, cell: Cell) -> [f64; 2] {
            self.grid.centre(cell)
        }

        fn raster_size(&self) -> [u32; 2] {
            [self.grid.nrows(), self.grid.ncols()]
        }

        fn rows(&self) -> Range<u32> {
            self.rows.clone()
        }

        fn cols(&self) -> Range<u32> {
            self.cols.clone()
        }

        fn complete(&self) -> [Range<u32>; 2] {
            [self.rows(), self.cols()]
        }
    }

    fn of(filter: Filter) -> Filtered {
        Filtered {
            filter,
            names: vec![String::new()],
            res: 1.0,
            reach: 0.0,
            is_of_triangles: false,
            beside: 0,
        }
    }

    fn focal_of(size: f64) -> Filtered {
        let window = Window::new(size, 1.0).unwrap();
        of(Filter::Focal(window, Function::from_name("sum").unwrap()))
    }

    /// The cells that the window has around the region of its chunk count, and those that
    /// `pit_fill` gets around the window, 23 on each side with its defaults.
    #[test]
    fn the_memory_counts_the_cells_around_a_chunk() {
        let source = Source {
            stem: "f".into(),
            bounds: bounds([0.0, 0.0, 100.0, 100.0]),
        };
        let cutting = Cutting {
            chunk: 50.0,
            buffer: Buffer::new(20.0, []).unwrap(),
            ..Cutting::default()
        };
        let chunks = Chunks::new(vec![source], &cutting).unwrap();
        let windows = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
        let sides = chunks.iter().map(|chunk| {
            let window = windows.around(&chunk).unwrap();
            [&window.block().rows, &window.block().cols].map(|r| r.len() as u64)
        });
        let most = sides.max_by_key(|[a, b]| a * b).unwrap();
        assert!(most[0] >= 70 && most[1] >= 70, "{most:?}");
        let (window, own) = (most[0] * most[1], 50 * 50);
        let of_focal = focal_of(5.0).memory(&chunks, &windows).unwrap();
        // Fewer rows than it would work in at once.
        let rows = window * 8;
        assert_eq!(of_focal, [(window - own) * 12 + rows, most[1] * 8]);
        let pits = of(Filter::PitFill(pit_fill::Parameters::default()));
        let all = (most[0] + 46) * (most[1] + 46);
        let more = (window - own) * (12 + PIT_FILL_CELL) + (all - window) * (PIT_FILL_CELL + 4);
        assert_eq!(pits.memory(&chunks, &windows).unwrap(), [more, 0]);
    }

    /// The rows are those of a part and of the window around it, and only a median sorts.
    #[test]
    fn a_focal_works_in_a_few_rows() {
        let median = Function::from_name("median").unwrap();
        let sum = Function::from_name("sum").unwrap();
        let of =
            |size: f64, function, sides| of_rows(&Window::new(size, 1.0).unwrap(), function, sides);
        assert_eq!(of(5.0, sum, [9000, 5000]), [260 * 5000 * 8, 2048 * 8]);
        assert_eq!(
            of(5.0, median, [9000, 5000]),
            [260 * 5000 * 8, 5 * 260 * 13]
        );
        // As many rows as four times the reach, and no more than there are.
        assert_eq!(
            of(201.0, median, [9000, 5000]),
            [600 * 5000 * 8, 201 * 1000 * 13]
        );
        assert_eq!(of(201.0, median, [50, 60]), [50 * 60 * 8, 50 * 60 * 13]);
    }

    /// Wherever the raster that is taken begins and ends, a chunk writes the cells that
    /// both have.
    #[test]
    fn a_raster_that_does_not_cover_the_chunk_gives_the_cells_it_has() {
        let source = Source {
            stem: "f".into(),
            bounds: bounds([0.0, 0.0, 10.0, 12.0]),
        };
        let chunks = Chunks::new(vec![source], &Cutting::default()).unwrap();
        let merged = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
        let cells = merged.of(&chunks.get(0).unwrap()).unwrap();
        let layout = Layout::new(*merged.grid(), [("a".to_owned(), Merge::First)]).unwrap();
        let mut part = File::new([-5.0, -5.0, 15.0, 17.0]);
        (part.rows, part.cols) = (8..14, 7..11);
        let mut none = File::new([0.0, 0.0, 10.0, 12.0]);
        none.cols = 4..4;
        let all = cells.block().len() as usize;
        for (file, has) in [
            (File::new([-3.0, -3.0, 13.0, 15.0]), all..=all),
            // East of the first column and south of the first row, and the other way.
            (File::new([3.0, 2.0, 8.0, 6.0]), 20..=all / 2),
            (File::new([-4.0, 7.0, 5.0, 20.0]), 20..=all / 2),
            (File::new([4.0, -4.0, 30.0, 3.0]), 20..=all / 2),
            (part, 20..=24),
            (File::new([20.0, 20.0, 24.0, 23.0]), 0..=0),
            (none, 0..=0),
        ] {
            let image = focal_of(1.0).of(&file, &|job| Ok(job())).unwrap();
            let patch = image.patch(&file, &layout, &cells, &|_| true);
            let mut found = 0;
            let mut expected = Vec::new();
            for cell in cells.block().cells() {
                let [x, y] = cells.grid().centre(cell);
                let there = file.cell(x, y);
                let there =
                    there.filter(|c| file.rows.contains(&c.row) && file.cols.contains(&c.col));
                found += usize::from(there.is_some());
                let value = there.and_then(|_| value_at([x, y]));
                expected.push(value.unwrap_or(NODATA));
            }
            assert!(has.contains(&found), "{found} {has:?}");
            assert_eq!(patch.into_values().next().unwrap(), expected, "{has:?}");
        }
    }

    /// The parts in which a `focal` goes over a window do not show, whether they are
    /// the least ones or those of a window of many rows.
    #[test]
    fn a_focal_in_parts_is_that_of_the_whole() {
        for (size, sides) in [(7.0, [3.0, 600.0]), (141.0, [2.0, 700.0])] {
            let file = File::new([0.0, 0.0, sides[0], sides[1]]);
            let filtered = focal_of(size);
            let Filter::Focal(window, function) = &filtered.filter else {
                panic!()
            };
            let mut all = vec![0.0; file.rows.len() * file.cols.len()];
            file.copy_block(0, file.rows(), file.cols(), &mut all);
            let all = Cells::new(&all, file.cols.len(), file.rows.len(), NODATA).unwrap();
            let expected = focal(&all, window, *function);
            let asked = std::cell::Cell::new(0);
            let compute = |job: &(dyn Fn() -> Vec<f32> + Sync)| {
                asked.set(asked.get() + 1);
                Ok(job())
            };
            let image = filtered.of(&file, &compute).unwrap();
            assert!(image.bands == [expected], "{size}");
            // Once for each part.
            assert_eq!(asked.get(), 3, "{size}");
        }
    }
}
