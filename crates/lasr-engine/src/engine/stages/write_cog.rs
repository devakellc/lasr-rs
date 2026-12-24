//! `write_cog` (IO-60): the raster of an earlier stage as one Cloud Optimized GeoTIFF.

use std::error::Error as StdError;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use lasr_core::{Cell, Crs, PointCloud, RasterView, ReadTiles};
use lasr_io::Location;
use lasr_io::geotiff::{CogPlan, Scratch};

use super::raster_files::{
    AUX, Files, Merged, memory_of_store, not_written, of_grid, of_output, while_running, write_aux,
};
use super::rasterize::moved_before;
use crate::engine::{Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputFiles, OutputPath, ScratchFile};
use crate::pipeline::Operation;
use crate::plan;
use crate::raster::{Block, ChunkCells, Layout, Merge, MergedCells, Patch};
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::Error;

type Refusal = Box<dyn StdError + Send + Sync>;

/// The stage.
pub(super) struct WriteCog<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    file: CogPlan,
    path: OutputPath,
    aux: Option<OutputPath>,
    /// Of the raster of a `load_raster`, its place in the pipeline and the cells of the
    /// run. Any other maker has the raster of the run when it has finished.
    of_file: Option<(usize, Merged)>,
    /// The memory of the store of the run.
    limit: u64,
    /// The memory for the overviews that wait to be written.
    keep: u64,
}

impl<'p, 'c> WriteCog<'p, 'c> {
    pub(super) fn new(setup: &Setup<'p, 'c>, warnings: &mut Vec<String>) -> Result<Self, Refusal> {
        let (plan, index) = (setup.plan(), setup.index());
        let pipeline = plan.pipeline();
        let missing = || Refusal::from("a stage without a raster or an output is planned");
        let Operation::WriteCog { resampling } = setup.stage().operation() else {
            return Err(missing());
        };
        let from = setup.connection().ok_or_else(missing)?.stage;
        let path = plan.outputs().of_run(index).ok_or_else(missing)?.clone();
        let names = pipeline.bands(from);
        let chunks = plan.chunks();
        let independent = pipeline.catalog().independent_files;
        // The raster of a stage lies where the points were there, that of a file where they
        // are here.
        let maker = Setup::of(plan, from);
        let (cells, crs) = match plan.raster(from) {
            Some(file) => {
                let res = file.grid().placement().width;
                let moved = moved_before(setup)?;
                let cells = MergedCells::behind(chunks, moved, res, res, independent)?;
                let own: Option<Crs> = file.whole_crs().cloned();
                (cells, own.map_or_else(|| setup.crs(), |crs| Ok(Some(crs)))?)
            }
            None => {
                let (res, window) = match maker.stage().operation() {
                    Operation::Rasterize { res, window, .. } => (*res, *window),
                    _ => return Err(missing()),
                };
                let moved = moved_before(&maker)?;
                let cells = MergedCells::behind(chunks, moved, res, window, independent)?;
                (cells, maker.crs()?)
            }
        };
        let location = Location::Local(PathBuf::from(path.name()));
        let grid = *cells.grid();
        let file = CogPlan::new(
            &location,
            &grid,
            names.iter().cloned(),
            crs.as_ref(),
            *resampling,
        )?;
        for warning in file.warnings() {
            let warning = warning.to_string();
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        let aux = file.aux_xml().map(|_| {
            let mut claims = plan.claims();
            claims.claim_beside(&setup.name().to_string(), &path, AUX)
        });
        let of_file = plan.raster(from).map(|_| -> Result<_, Refusal> {
            let layout = Layout::new(grid, names.into_iter().map(|name| (name, Merge::First)))?;
            Ok((from, Merged::new(cells, layout, path.clone())))
        });
        Ok(Self {
            plan,
            file,
            aux: aux.transpose().map_err(|error| error.of_owner())?,
            of_file: of_file.transpose()?,
            path,
            limit: 0,
            keep: 0,
        })
    }
}

/// The cells that a chunk writes, from its window of a raster file, whose cells lie on the
/// lines of those of the run (D258), but may begin and end elsewhere.
fn patch(window: &dyn RasterView, layout: &Layout, cells: &ChunkCells) -> Patch {
    let block = cells.block();
    let mut patch = Patch::of_block(layout, block.clone());
    if block.is_empty() || window.rows().is_empty() || window.cols().is_empty() {
        return patch;
    }
    let grid = cells.grid();
    let first = Cell { row: 0, col: 0 };
    let ([x, y], [x0, y0]) = (window.centre(first), grid.centre(first));
    // How many cells of the run lie before the first of the file.
    let before = |distance: f64| (distance / grid.resolution()).round() as i64;
    let (rows_before, cols_before) = (before(y0 - y), before(x - x0));
    let within = |of: &std::ops::Range<u32>, before: i64, own: &std::ops::Range<u32>| {
        let shifted = |at: u32| i64::from(at) + before;
        let start = shifted(of.start).max(i64::from(own.start));
        let end = shifted(of.end).min(i64::from(own.end)).max(start);
        // Within a range of `u32`, or empty.
        u32::try_from(start).unwrap_or(0)..u32::try_from(end).unwrap_or(0)
    };
    let shared = Block {
        rows: within(&window.rows(), rows_before, &block.rows),
        cols: within(&window.cols(), cols_before, &block.cols),
    };
    let there = |at: u32, before: i64| (i64::from(at) - before) as u32;
    let cols = there(shared.cols.start, cols_before);
    let cols = cols..cols + shared.cols.len() as u32;
    let mut line = vec![0.0; cols.len()];
    for row in shared.rows.clone() {
        let of_file = there(row, rows_before);
        window.copy_block(0, of_file..of_file + 1, cols.clone(), &mut line);
        for (col, value) in shared.cols.clone().zip(&line) {
            let cell = Cell { row, col };
            if let (Some(_), Some(slot)) = (cells.rank(cell), patch.slot(cell)) {
                patch.add(0, slot, *value);
            }
        }
    }
    patch
}

/// Where the overviews wait beyond the memory for them.
struct OnDisk(ScratchFile);

impl Scratch for OnDisk {
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.0.write_all_at(bytes, at)
    }

    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        self.0.read_exact_at(bytes, at)
    }
}

/// What the run made.
#[derive(Default)]
pub(super) struct Sum {
    files: Option<Files>,
    /// The chunks that came to the stage, and those of them that failed.
    chunks: u64,
    failed: u64,
}

impl Execute for WriteCog<'_, '_> {
    type State = ();
    type Part = ();
    /// The cells of a chunk, until it can no longer fail.
    type Output = Option<(ChunkCells, Patch)>;
    type Sum = Sum;

    fn told(&mut self, run: RunKind) {
        self.limit = memory_of_store(self.plan, run);
        // No chunk is left when it is used.
        self.keep = run.budget / 8;
    }

    fn needs(&self, _: usize) -> Needs {
        let merged = self.of_file.as_ref();
        Needs {
            run: merged.map_or(0, |(_, merged)| merged.layout.memory(self.limit)),
            ..Needs::default()
        }
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let limit = self.limit;
        let merged = self.of_file.as_mut();
        merged.map_or(Ok(()), |(_, merged)| merged.prepare(files, limit))
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<Self::Output, Error> {
        let Some((from, merged)) = &self.of_file else {
            return Ok(None);
        };
        let going_on = || chunk.runner().check();
        let window = self.plan.read_raster(*from, chunk.plan(), going_on)?;
        let cells = merged.cells.of(chunk.plan()).map_err(of_grid)?;
        let patch = chunk
            .runner()
            .compute(|| patch(&window, &merged.layout, &cells))?;
        Ok(Some((cells, patch)))
    }

    fn merge(&self, _: &StageChunk<'_>, made: &mut Self::Output) -> Result<(), Error> {
        match (&self.of_file, made.take()) {
            (Some((_, merged)), Some((cells, patch))) => merged.add(&cells, &patch),
            _ => Ok(()),
        }
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Sum,
        _: &plan::Chunk,
        made: Option<Self::Output>,
    ) -> Result<(), Error> {
        sum.chunks += 1;
        sum.failed += u64::from(made.is_none());
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        let raster: Option<&dyn ReadTiles> = match &self.of_file {
            Some((_, merged)) => match merged.whole(self.plan, sum.chunks, sum.failed) {
                Some(store) => Some(store),
                None => None,
            },
            None => run.connected_raster(),
        };
        let Some(raster) = raster else {
            if sum.failed > 0 {
                run.warn(not_written(&self.path, sum.failed));
            }
            return Ok(());
        };
        let out = run.files().create(&self.path).map_err(of_output)?;
        let mut scratch = || -> io::Result<Box<dyn Scratch>> {
            let file = run.files().scratch(&self.path);
            Ok(Box::new(OnDisk(file.map_err(io::Error::other)?)))
        };
        let at_once = 2 * run.pool().threads().get();
        let (raster, _) = while_running(raster, &|| run.check(), |cells| {
            let pool = run.pool().own();
            self.file
                .write(cells, pool, at_once, self.keep, &mut scratch, out)
        })?;
        let aux = write_aux(run.files(), self.aux.as_ref(), self.file.aux_xml())?;
        let mut files = Files { raster, aux };
        // They wait for the disk while the run can still be stopped: `result` gives them
        // their names and writes nothing.
        files.close()?;
        sum.files = Some(files);
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, sum: Sum) -> Result<Option<StageResult>, Error> {
        let mut names = Vec::new();
        if let Some(files) = sum.files {
            let (name, warnings) = files.commit(self.plan)?;
            warnings.iter().for_each(|warning| run.warn(warning));
            names.push(name);
        }
        Ok(Some(StageResult::WriteCog(names)))
    }
}
