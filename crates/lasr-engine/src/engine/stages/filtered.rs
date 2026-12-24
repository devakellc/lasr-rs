//! `focal` and `pit_fill` (ST-21, ST-22): the raster of an earlier stage of the chunk with
//! its cells filtered, of which `rasterize` writes the cells.

use std::ops::Range;

use lasr_algo::cells::Cells;
use lasr_algo::focal::{Function, Window, focal};
use lasr_algo::pit_fill::{self, pit_fill};
use lasr_core::{Cell, Crs, NODATA, RasterView};

use crate::describe::{PIT_FILL_CELL, SURFACE_BUFFER, cell, cells_around};
use crate::engine::Setup;
use crate::pipeline::{Operation, Pipeline};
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
}

enum Filter {
    Focal(Window, Function),
    PitFill(pit_fill::Parameters),
}

/// How far from a cell of the raster of a stage the points can lie by which it goes.
fn reach(pipeline: &Pipeline, stage: usize, metres_of_unit: f64) -> f64 {
    let res = cell(pipeline, stage).unwrap_or_default();
    let (mut at, mut all) = (Some(stage), 0.0);
    while let Some(stage) = at {
        let operation = pipeline.stages()[stage].operation();
        all += match operation {
            Operation::Rasterize { res, window, .. } => ((window - res) / 2.0).max(0.0),
            Operation::Spikefree { .. } => SURFACE_BUFFER / metres_of_unit,
            _ => f64::from(cells_around(operation, res).unwrap_or_default()) * res,
        };
        at = pipeline.connection(stage);
    }
    all
}

impl Filtered {
    /// `None` for a stage that filters no cells.
    pub(super) fn new(
        setup: &Setup<'_, '_>,
        crs: Option<&Crs>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error + Send + Sync>> {
        let (plan, index) = (setup.plan(), setup.index());
        let pipeline = plan.pipeline();
        let Some(res) = cell(pipeline, index) else {
            return Ok(None);
        };
        let filter = match setup.stage().operation() {
            Operation::Focal { size, function } => {
                Filter::Focal(Window::new(*size, res)?, *function)
            }
            Operation::PitFill { parameters } => Filter::PitFill(*parameters),
            _ => return Ok(None),
        };
        Ok(Some(Self {
            filter,
            names: pipeline.bands(index),
            res,
            reach: reach(pipeline, index, plan.metres_of_unit(crs)),
        }))
    }

    pub(super) fn names(&self) -> &[String] {
        &self.names
    }

    /// The size of the cells, that of the raster that it takes.
    pub(super) fn res(&self) -> f64 {
        self.res
    }

    /// How far around a cell the points count for it, all the stages before included.
    pub(super) fn reach(&self) -> f64 {
        self.reach
    }

    /// What the stage returns for these files.
    pub(super) fn result(&self, files: Vec<String>) -> StageResult {
        match self.filter {
            Filter::Focal(..) => StageResult::Focal(files),
            Filter::PitFill(_) => StageResult::PitFill(files),
        }
    }

    /// The bytes that a chunk needs, beside those that go by its area, for the cells
    /// that `pit_fill` is given around its window.
    pub(super) fn memory(
        &self,
        plan: &ReadPlan<'_>,
        windows: &MergedCells,
    ) -> Result<u64, lasr_core::Error> {
        let Filter::PitFill(parameters) = &self.filter else {
            return Ok(0);
        };
        let more = 2 * u64::from(parameters.reach());
        let mut most = 0;
        for chunk in plan.chunks().iter() {
            let window = windows.around(&chunk)?;
            let sides = [&window.block().rows, &window.block().cols].map(|r| r.len() as u64);
            let all = sides.map(|side| side.saturating_add(more));
            let all = all[0].saturating_mul(all[1]);
            most = most.max(all - sides[0] * sides[1]);
        }
        Ok(most.saturating_mul(PIT_FILL_CELL + 4))
    }

    /// The results for the cells of a window.
    pub(super) fn of(
        &self,
        raster: &dyn RasterView,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<Image, Error> {
        let block = Block {
            rows: raster.rows(),
            cols: raster.cols(),
        };
        let mut bands = Vec::with_capacity(raster.bands());
        for band in 0..raster.bands() {
            check()?;
            bands.push(match &self.filter {
                _ if block.is_empty() => Vec::new(),
                Filter::Focal(window, function) => {
                    of_focal(raster, band, &block, (window, *function), check)?
                }
                Filter::PitFill(parameters) => of_pit_fill(raster, band, &block, parameters)?,
            });
        }
        Ok(Image { block, bands })
    }
}

/// The parts of a window, each with the rows around it that it takes: more memory than a
/// few rows of the raster is needed for the results alone.
fn of_focal(
    raster: &dyn RasterView,
    band: usize,
    block: &Block,
    (window, function): (&Window, Function),
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<Vec<f32>, Error> {
    let (reach, ncols) = (window.reach(), block.cols.len());
    let mut all = Vec::with_capacity(block.rows.len() * ncols);
    let mut cells = Vec::new();
    // Few of the rows are filtered twice.
    let step = ROWS.max(reach.saturating_mul(4));
    let mut first = block.rows.start;
    while first < block.rows.end {
        check()?;
        let end = first.saturating_add(step).min(block.rows.end);
        let around = first.saturating_sub(reach).max(block.rows.start)
            ..end.saturating_add(reach).min(block.rows.end);
        cells.clear();
        cells.resize(around.len() * ncols, NODATA);
        raster.copy_block(band, around.clone(), block.cols.clone(), &mut cells);
        let part = Cells::new(&cells, ncols, around.len(), NODATA);
        let made = focal(&part.map_err(of_stage)?, window, function);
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
    let made = pit_fill(&given, parameters);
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

/// The results for a window, a band after the other.
pub(super) struct Image {
    block: Block,
    bands: Vec<Vec<f32>>,
}

impl Image {
    /// Those of the cells that a chunk writes. Its raster may be another than that of
    /// the window, over cells of the same lines, which are found by their centres.
    pub(super) fn patch(
        &self,
        raster: &dyn RasterView,
        layout: &Layout,
        cells: &ChunkCells,
    ) -> Patch {
        let block = cells.block();
        let mut patch = Patch::of_block(layout, block.clone());
        let centre = |row, col| cells.grid().centre(Cell { row, col });
        let (Some(row), Some(col)) = (block.rows.clone().next(), block.cols.clone().next()) else {
            return patch;
        };
        // A row of cells is one there, and so is a column.
        let of = |[x, y]: [f64; 2]| raster.cell(x, y);
        let rows = block
            .rows
            .clone()
            .map(|row| Some(of(centre(row, col))?.row));
        let rows: Vec<Option<u32>> = rows.collect();
        let cols = block
            .cols
            .clone()
            .map(|col| Some(of(centre(row, col))?.col));
        let cols: Vec<Option<u32>> = cols.collect();
        let own = &self.block;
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
                let at = before + (there - own.cols.start) as usize;
                for (band, values) in self.bands.iter().enumerate() {
                    patch.add(band, slot, values[at]);
                }
            }
        }
        patch
    }
}
