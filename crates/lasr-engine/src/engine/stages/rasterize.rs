//! `rasterize` (ST-8): one raster for the run, or one for each chunk.

use std::error::Error as StdError;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use lasr_algo::StageFilter;
use lasr_core::{Crs, Grid, PointCloud, ReadTiles, Tile};
use lasr_io::Location;
use lasr_io::geotiff::{GeoTiffPlan, remove_beside};

use crate::engine::{Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::pipeline::Operation;
use crate::plan;
use crate::printable;
use crate::raster::{
    ChunkCells, Cloud, FileCells, Layout, MergedCells, Metrics, Patch, Store, store_memory,
};
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::{Error, Pool};

/// What a file name gets for the CRS that the raster does not hold (IO-56).
const AUX: &str = ".aux.xml";

/// The stage.
pub(super) struct Rasterize<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    filter: Option<&'c StageFilter>,
    metrics: Metrics,
    crs: Option<Crs>,
    /// Whether the CRS goes into a file beside each raster.
    has_aux: bool,
    keep_going: bool,
    /// The memory of the store of the run.
    limit: u64,
    threads: usize,
    to: To,
}

/// Where the cells go.
enum To {
    Run(Box<Merged>),
    Chunks {
        cells: FileCells,
        /// The files beside the rasters, by the places of the chunks.
        aux: Vec<Option<OutputPath>>,
        /// What the largest file takes to be written, as a plan.
        largest: Option<Box<GeoTiffPlan>>,
    },
}

/// The raster of the run.
struct Merged {
    cells: MergedCells,
    layout: Layout,
    file: GeoTiffPlan,
    path: OutputPath,
    aux: Option<OutputPath>,
    /// Once prepared.
    store: Option<Store>,
}

type Refusal = Box<dyn StdError + Send + Sync>;

impl<'p, 'c> Rasterize<'p, 'c> {
    /// `None` for a stage that writes nothing, whose raster only stages after it use.
    pub(super) fn new(
        setup: &Setup<'p, 'c>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, Refusal> {
        let (plan, index, stage) = (setup.plan(), setup.index(), setup.stage());
        let Operation::Rasterize {
            res,
            window,
            method,
            default_value,
        } = stage.operation()
        else {
            return Ok(None);
        };
        let Some(output) = stage.output() else {
            return Ok(None);
        };
        let extension = Path::new(output).extension();
        let ends = |with: &str| extension.is_some_and(|end| end.eq_ignore_ascii_case(with));
        if ends("vrt") {
            let reason = "this version of lasr-rs does not run this stage yet for a .vrt output";
            return Err(reason.into());
        }
        if !ends("tif") && !ends("tiff") {
            // GDAL takes the format from it for lasR (OQ-316).
            let output = printable(output);
            let reason = format!("a raster is a GeoTIFF, so '{output}' must end in .tif or .tiff");
            return Err(reason.into());
        }
        let streams = setup.description().streams();
        let metrics = Metrics::new(
            method.names(),
            method.set().clone(),
            streams,
            *default_value,
        );
        let crs = setup.crs()?;
        let owner = setup.name().to_string();
        let chunks = plan.chunks();
        let mut has_aux = false;
        let mut planned = |path: &OutputPath, grid: &Grid| -> Result<_, Refusal> {
            let file = file_of(path, grid, &metrics, crs.as_ref())?;
            has_aux = file.aux_xml().is_some();
            for warning in file.warnings() {
                let warning = warning.to_string();
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
            Ok(file)
        };
        let to = if let Some(path) = plan.outputs().of_run(index) {
            let independent = plan.pipeline().catalog().independent_files;
            let cells = MergedCells::new(chunks, *res, *window, independent)?;
            let layout = metrics.layout(*cells.grid())?;
            let file = planned(path, cells.grid())?;
            let aux = file.aux_xml().map(|_| {
                let mut claims = plan.claims();
                claims.claim_beside(&owner, path, AUX)
            });
            To::Run(Box::new(Merged {
                cells,
                layout,
                file,
                path: path.clone(),
                aux: aux.transpose()?,
                store: None,
            }))
        } else {
            let cells = FileCells::new(chunks.buffer(), *res, *window);
            // Whether a raster can be written goes by its sides and its tiles.
            let mut widest: Option<(u32, OutputPath, Grid)> = None;
            let mut largest: Option<(u64, OutputPath, Grid)> = None;
            let files = || {
                chunks.iter().filter_map(|chunk| {
                    let path = plan.outputs().of_chunk(index, chunk.place())?;
                    Some((chunk, path))
                })
            };
            for (chunk, path) in files() {
                let Some(grid) = cells.grid(&chunk)? else {
                    continue;
                };
                let side = grid.ncols().max(grid.nrows());
                let tiles = u64::from(grid.tile_rows()) * u64::from(grid.tile_cols());
                if widest.as_ref().is_none_or(|(most, ..)| side > *most) {
                    widest = Some((side, path.clone(), grid));
                }
                if largest.as_ref().is_none_or(|(most, ..)| tiles > *most) {
                    largest = Some((tiles, path.clone(), grid));
                }
            }
            // The files have one CRS, and one warning is enough.
            if let Some((_, path, grid)) = &widest {
                file_of(path, grid, &metrics, crs.as_ref())?;
            }
            let largest = largest.map(|(_, path, grid)| planned(&path, &grid));
            let largest = largest.transpose()?;
            let mut aux = Vec::new();
            if largest
                .as_ref()
                .is_some_and(|file| file.aux_xml().is_some())
            {
                aux.resize(chunks.len(), None);
                let mut claims = plan.claims();
                for (chunk, path) in files() {
                    aux[chunk.place()] = Some(claims.claim_beside(&owner, path, AUX)?);
                }
            }
            To::Chunks {
                cells,
                aux,
                largest: largest.map(Box::new),
            }
        };
        Ok(Some(Self {
            plan,
            filter: stage.filter().of_stage(),
            metrics,
            crs,
            has_aux,
            keep_going: false,
            limit: 0,
            threads: 1,
            to,
        }))
    }

    /// The cells of a chunk; `None` for one that has no file (EN-46).
    fn cells(&self, chunk: &plan::Chunk) -> Result<Option<ChunkCells>, Error> {
        match &self.to {
            To::Run(merged) => merged.cells.of(chunk).map(Some),
            To::Chunks { cells, .. } => cells.of(chunk),
        }
        .map_err(|error| Error::Stage(Box::new(error)))
    }

    fn layout(&self, cells: &ChunkCells) -> Result<Layout, Error> {
        let layout = self.metrics.layout(*cells.grid());
        layout.map_err(|error| Error::Stage(Box::new(error)))
    }

    /// Whether chunks add their cells to the raster of the run as they come: in a run
    /// that ends with the first chunk that fails (D269).
    fn merges_early(&self) -> bool {
        !self.keep_going && self.plan.mode() == crate::reads::Mode::Streaming
    }

    /// The tiles that are compressed at once.
    fn at_once(&self) -> usize {
        2 * self.threads
    }

    /// Writes a raster, and the file beside it, under their temporary names.
    fn write(
        &self,
        file: &GeoTiffPlan,
        cells: &dyn ReadTiles,
        to: (&OutputPath, Option<&OutputPath>),
        (files, pool): (&OutputFiles, &Pool),
        check: &(dyn Fn() -> Result<(), Error> + Sync),
    ) -> Result<(Files, u64), Error> {
        let (path, aux) = to;
        let raster = files.create(path).map_err(of_output)?;
        let cells = Checked {
            cells,
            check,
            stopped: Mutex::default(),
        };
        let written = file.write(&cells, pool.own(), self.at_once(), raster);
        let stopped = cells.stopped.into_inner();
        if let Some(stopped) = stopped.unwrap_or_else(PoisonError::into_inner) {
            return Err(stopped);
        }
        let (raster, summary) = written.map_err(|error| Error::Run(Box::new(error)))?;
        let aux = match (aux, file.aux_xml()) {
            (Some(path), Some(text)) => {
                let mut file = files.create(path).map_err(of_output)?;
                let written = io::Write::write_all(&mut file, text.as_bytes());
                written.map_err(|error| {
                    of_output(OutputError::File {
                        doing: "write",
                        name: printable(path.name()).into_owned(),
                        error,
                    })
                })?;
                Some(file)
            }
            _ => None,
        };
        Ok((Files { raster, aux }, summary.tiles))
    }

    /// Gives a raster and the file beside it their names, and removes what the old
    /// raster left there (IO-56). Gives the name, and what could not be removed.
    fn commit_files(&self, files: Files) -> Result<(String, Vec<String>), Error> {
        let path = files.raster.output().clone();
        files.raster.commit().map_err(of_output)?;
        if let Some(aux) = files.aux {
            aux.commit().map_err(of_output)?;
        }
        // GDAL looks beside the name that it is given, which may be a link.
        let mut names = vec![PathBuf::from(path.name())];
        if names[0].is_symlink() {
            names.push(path.target().to_owned());
        }
        let mut warnings = Vec::new();
        for (number, name) in names.iter().enumerate() {
            let mut claims = self.plan.claims();
            let claims = Mutex::new(&mut *claims);
            let is_of_run = |path: &Path| {
                let mut claims = claims.lock().unwrap_or_else(PoisonError::into_inner);
                claims.holds(path)
            };
            if let Err(error) = remove_beside(name, self.has_aux && number == 0, is_of_run) {
                warnings.push(format!(
                    "{error}: it is of the raster that was replaced, and GDAL takes it for a part \
                     of the new one"
                ));
            }
        }
        Ok((path.name().to_owned(), warnings))
    }
}

fn file_of(
    path: &OutputPath,
    grid: &Grid,
    metrics: &Metrics,
    crs: Option<&Crs>,
) -> Result<GeoTiffPlan, lasr_io::Error> {
    let location = Location::Local(PathBuf::from(path.name()));
    GeoTiffPlan::new(&location, grid, metrics.names().iter().cloned(), crs)
}

fn of_output(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

/// The cells of a raster that is written, as long as the run goes on.
struct Checked<'a> {
    cells: &'a dyn ReadTiles,
    check: &'a (dyn Fn() -> Result<(), Error> + Sync),
    stopped: Mutex<Option<Error>>,
}

impl ReadTiles for Checked<'_> {
    fn grid(&self) -> &Grid {
        self.cells.grid()
    }

    fn band_count(&self) -> usize {
        self.cells.band_count()
    }

    fn band_name(&self, band: usize) -> &str {
        self.cells.band_name(band)
    }

    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        if let Err(error) = (self.check)() {
            let mut stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
            *stopped = Some(error);
            return Err(io::Error::other("the run ends"));
        }
        self.cells.read_tile(band, tile, cells)
    }
}

/// A raster that is written, with the file beside it, until they have their names.
struct Files {
    raster: OutputFile,
    aux: Option<OutputFile>,
}

/// What a chunk holds for the raster of the run: no more than twice the smaller of its
/// block of cells and the single cells of its points.
#[derive(Default)]
struct Gathered {
    patches: Vec<Patch>,
    bytes: u64,
    /// The cells of the chunk, once the patches would take more.
    block: Option<Patch>,
}

impl Gathered {
    fn add(&mut self, layout: &Layout, cells: &ChunkCells, patch: Patch) {
        self.bytes += patch.bytes();
        self.patches.push(patch);
        let of_block = Patch::bytes_of_block(layout, cells.block());
        if self.patches.len() < 2 || (self.block.is_none() && self.bytes < of_block) {
            return;
        }
        if cells.block().is_empty() {
            return;
        }
        let block = self.block.get_or_insert_with(|| {
            let block = cells.block().clone();
            Patch::of_block(layout, block)
        });
        // What lies beside the block (DM-24) stays in patches of its own.
        let patches = std::mem::take(&mut self.patches);
        let left = patches.iter().filter_map(|p| block.absorb(layout, p));
        self.patches = left.collect();
        self.bytes = self.patches.iter().map(Patch::bytes).sum();
    }
}

/// What a chunk keeps while its points come.
pub(super) struct State {
    /// `None` for a chunk that has no cells.
    cells: Option<ChunkCells>,
    /// The raster of the chunk, where it has a file.
    store: Option<Store>,
    gathered: Gathered,
}

/// What a chunk gives.
#[derive(Default)]
pub(super) struct Made {
    /// For the raster of the run.
    gathered: Option<(ChunkCells, Gathered)>,
    /// The file of the chunk, until it has its name.
    files: Option<Files>,
    name: Option<String>,
}

/// What the run made.
#[derive(Default)]
pub(super) struct Sum {
    names: Vec<String>,
    files: Option<Files>,
    /// The chunks that came to the stage, and those of them that failed.
    chunks: u64,
    failed: u64,
}

impl Execute for Rasterize<'_, '_> {
    type State = State;
    type Part = Vec<Patch>;
    type Output = Made;
    type Sum = Sum;

    fn told(&mut self, run: RunKind) {
        let outputs = self.plan.outputs();
        let stages = self.plan.pipeline().stages().iter().enumerate();
        let rasters = stages.filter(|(index, stage)| {
            matches!(stage.operation(), Operation::Rasterize { .. })
                && outputs.of_run(*index).is_some()
        });
        self.limit = store_memory(run.budget, rasters.count());
        self.keep_going = run.keep_going;
    }

    fn needs(&self, threads: usize) -> Needs {
        match &self.to {
            To::Run(merged) => Needs {
                run: merged.layout.memory(self.limit),
                chunk: 0,
            },
            To::Chunks { largest, .. } => Needs {
                run: 0,
                chunk: largest.as_ref().map_or(0, |file| file.memory(2 * threads)),
            },
        }
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        if let To::Run(merged) = &mut self.to {
            let layout = merged.layout.clone();
            merged.store = Some(if layout.spills(self.limit) {
                let scratch = files.scratch(&merged.path).map_err(of_output)?;
                Store::with_scratch(layout, self.limit, scratch)
            } else {
                Store::in_memory(layout)
            });
        }
        Ok(())
    }

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<State, Error> {
        let cells = self.cells(chunk.plan())?;
        let store = match (&self.to, &cells) {
            (To::Chunks { .. }, Some(cells)) => Some(Store::in_memory(self.layout(cells)?)),
            _ => None,
        };
        Ok(State {
            cells,
            store,
            gathered: Gathered::default(),
        })
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Vec<Patch>, Error> {
        if chunk.keeps_places() && points.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        let Some(cells) = self.cells(chunk.plan())? else {
            return Ok(Vec::new());
        };
        let cloud = Cloud {
            points,
            filter: self.filter,
            metrics: &self.metrics,
            layout: &self.layout(&cells)?,
            cells: &cells,
        };
        if self.metrics.streams() {
            return Ok(cloud.streamed(matches!(self.to, To::Run(_))));
        }
        let runner = chunk.runner();
        Ok(vec![cloud.whole(|| runner.check())?])
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut State,
        patches: Vec<Patch>,
    ) -> Result<(), Error> {
        let Some(cells) = &state.cells else {
            return Ok(());
        };
        for patch in patches {
            match (&self.to, &state.store) {
                (To::Run(merged), _) if self.merges_early() => merged.add(cells, &patch)?,
                (To::Run(merged), _) => state.gathered.add(&merged.layout, cells, patch),
                (To::Chunks { .. }, store) => {
                    if let Some(store) = store {
                        let merged = store.merge(cells, &patch);
                        merged.map_err(|error| Error::Stage(Box::new(error)))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, state: State) -> Result<Made, Error> {
        let State {
            cells,
            store,
            gathered,
        } = state;
        let To::Chunks { aux, .. } = &self.to else {
            return Ok(Made {
                gathered: cells.map(|cells| (cells, gathered)),
                ..Made::default()
            });
        };
        // Also of a chunk without points (EN-46).
        let (Some(store), Some(path)) = (store, chunk.output()) else {
            return Ok(Made::default());
        };
        let grid = store.layout().grid();
        let file = file_of(path, grid, &self.metrics, self.crs.as_ref())?;
        let aux = aux.get(chunk.plan().place()).and_then(Option::as_ref);
        let runner = chunk.runner();
        let to = (chunk.files(), runner.pool());
        let check = || runner.check();
        let (files, _) = self.write(&file, &store, (path, aux), to, &check)?;
        Ok(Made {
            files: Some(files),
            ..Made::default()
        })
    }

    fn commit(&self, chunk: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
        if let Some(files) = made.files.take() {
            let (name, warnings) = self.commit_files(files)?;
            made.name = Some(name);
            warnings.iter().for_each(|warning| chunk.warn(warning));
        }
        Ok(())
    }

    fn merge(&self, _: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
        if let (To::Run(merged), Some((cells, gathered))) = (&self.to, made.gathered.take()) {
            for patch in gathered.block.iter().chain(&gathered.patches) {
                merged.add(&cells, patch)?;
            }
        }
        Ok(())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Sum,
        _: &plan::Chunk,
        made: Option<Made>,
    ) -> Result<(), Error> {
        sum.chunks += 1;
        match made {
            Some(made) => sum.names.extend(made.name),
            None => sum.failed += 1,
        }
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        let To::Run(merged) = &self.to else {
            return Ok(());
        };
        if sum.chunks == 0 {
            // `stop_if` stopped them all (EN-47, OQ-315).
            return Ok(());
        }
        let store = merged.store()?;
        if sum.failed > 0 && store.is_empty() {
            run.warn(format!(
                "{} was not written: no chunk gave it a value, and {} failed; a file that had the \
                 name before was left as it was",
                printable(merged.path.name()),
                sum.failed
            ));
            return Ok(());
        }
        let to = (&merged.path, merged.aux.as_ref());
        let check = || run.check();
        let (files, _) = self.write(&merged.file, store, to, (run.files(), run.pool()), &check)?;
        sum.files = Some(files);
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, mut sum: Sum) -> Result<Option<StageResult>, Error> {
        if let Some(files) = sum.files.take() {
            let (name, warnings) = self.commit_files(files)?;
            sum.names.push(name);
            warnings.iter().for_each(|warning| run.warn(warning));
        }
        Ok(Some(StageResult::Rasterize(sum.names)))
    }
}

impl Merged {
    fn store(&self) -> Result<&Store, Error> {
        let store = self.store.as_ref();
        store.ok_or(Error::Misused("a raster before the run is prepared"))
    }

    fn add(&self, cells: &ChunkCells, patch: &Patch) -> Result<(), Error> {
        let merged = self.store()?.merge(cells, patch);
        merged.map_err(|error| Error::Run(Box::new(error)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use lasr_core::BoundingBox;

    use super::*;
    use crate::platform::Signal;

    /// A signal ends a write at the next tile, with the error of the signal and not
    /// that of a file.
    #[test]
    fn a_raster_is_written_while_the_run_goes_on() {
        let bounds = BoundingBox::new(0.0, 0.0, 2000.0, 100.0).unwrap();
        let grid = Grid::aligned(&bounds, 1.0).unwrap();
        let layout = Layout::new(grid, [("max".to_owned(), crate::raster::Merge::Max)]);
        let store = Store::in_memory(layout.unwrap());
        let asked = AtomicU32::new(0);
        let check = || match asked.fetch_add(1, Ordering::Relaxed) {
            0 | 1 => Ok(()),
            _ => Err(Error::Interrupted(Signal::Interrupt)),
        };
        let cells = Checked {
            cells: &store,
            check: &check,
            stopped: Mutex::default(),
        };
        let location = Location::Local("a.tif".into());
        let plan = GeoTiffPlan::new(&location, &grid, ["max".to_owned()], None).unwrap();
        assert!(grid.tile_cols() > 3);
        let written = plan.write(&cells, None, 2, io::Cursor::new(Vec::new()));
        assert!(written.is_err());
        assert_eq!(asked.load(Ordering::Relaxed), 3);
        let stopped = cells.stopped.into_inner().unwrap();
        assert!(matches!(stopped, Some(Error::Interrupted(_))));
    }
}
