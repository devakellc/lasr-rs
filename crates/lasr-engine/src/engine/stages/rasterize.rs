//! `rasterize` (ST-8), and the rasters of the other stages that make their cells from
//! the points of a chunk or from another raster ([`Makes`]): one for the run, or one for each chunk, which a
//! VRT may show as one (IO-58).

use std::error::Error as StdError;
use std::fmt;
use std::io::{self, BufWriter};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use lasr_algo::spikefree::{Parameters, Surface};
use lasr_algo::{Matrix, StageFilter};
use lasr_core::{Crs, Grid, PointCloud, ReadTiles, Tile};
use lasr_io::Location;
use lasr_io::geotiff::{GeoTiffPlan, VrtPlan, remove_beside};

use super::Triangulation;
use super::crowns::{Crowns, Found, Numbered, Without};
use super::filtered::Filtered;
use super::interpolate::{Interpolated, Neighbours, Unsure, Writer, Writes};
use super::spikefree::{self, Spikefree};
use crate::describe::Description;
use crate::engine::{Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::pipeline::{ConnectKey, Operation};
use crate::plan;
use crate::printable;
use crate::raster::{
    Beyond, ChunkCells, Cloud, Complete, FileCells, Layout, Merge, MergedCells, Metrics, Moved,
    Patch, RasterWindow, Regions, Store, store_memory,
};
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::{Error, Pool};
use crate::trees::Finals;

/// What a file name gets for the CRS that the raster does not hold (IO-56).
const AUX: &str = ".aux.xml";

/// The stage.
pub(super) struct Rasterize<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    index: usize,
    makes: Makes<'c>,
    crs: Option<Crs>,
    /// The largest edge of the triangles that count, where it says which cells have no
    /// value: above 0, and not behind stages that judge points.
    max_edge: Option<f64>,
    /// The stage, where it says how many cells are not sure: it writes a raster of a
    /// triangulation, or one made of that, and no later stage one made of its own.
    says_unsure: Option<String>,
    keep_going: bool,
    /// The memory of the store of the run.
    limit: u64,
    threads: usize,
    /// Whether the cells go by the coordinates of the sources (DM-29): not behind a
    /// matrix.
    goes_by_sources: bool,
    /// The windows of the chunks, when a later stage takes the raster.
    windows: Option<MergedCells>,
    /// The cells of these that a surface has values in: `None` for all.
    regions: Option<Regions>,
    /// What a filter of cells or the crowns of trees need for a chunk beside what goes by
    /// its area.
    working: u64,
    to: To,
}

/// What makes the cells: one variant for each kind of stage that writes
/// its raster as `rasterize` does.
enum Makes<'c> {
    /// `rasterize`: metrics, of the points that the filter has.
    Metrics(Metrics, Option<&'c StageFilter>),
    /// `rasterize` with `connect`: the values of a triangulation (ST-12), behind these
    /// matrices.
    Triangles(Option<Matrix>),
    /// `spikefree`.
    Surface(Spikefree<'c>),
    /// `focal` and `pit_fill`, from the raster that the stage takes.
    Filtered(Filtered),
    /// `region_growing`: the numbers of trees (ST-32).
    Crowns(Box<Crowns>),
}

impl Makes<'_> {
    /// The names of the bands.
    fn names(&self) -> &[String] {
        match self {
            Self::Metrics(metrics, _) => metrics.names(),
            // lasR gives its band no name.
            Self::Triangles(_) | Self::Surface(_) => {
                static ONE: [String; 1] = [String::new()];
                &ONE
            }
            Self::Filtered(filtered) => filtered.names(),
            Self::Crowns(crowns) => crowns.names(),
        }
    }

    fn layout(&self, grid: Grid) -> Result<Layout, lasr_core::Error> {
        match self {
            Self::Metrics(metrics, _) => metrics.layout(grid),
            Self::Triangles(_) | Self::Surface(_) | Self::Filtered(_) | Self::Crowns(_) => {
                let bands = self.names().iter().cloned();
                Layout::new(grid, bands.map(|name| (name, Merge::First)))
            }
        }
    }

    /// How far around a cell its value goes by the points, beyond the window of
    /// `rasterize`.
    fn reach(&self) -> f64 {
        match self {
            // A triangulation says itself which cells are sure.
            Self::Metrics(..) | Self::Triangles(_) => 0.0,
            // A later stage takes them in a run of one chunk alone (D387).
            Self::Crowns(_) => 0.0,
            Self::Surface(surface) => surface.reach(),
            Self::Filtered(filtered) => filtered.reach(),
        }
    }
}

/// What the points of a chunk give to its cells.
enum Values<'a> {
    Metrics(&'a Metrics, Option<&'a StageFilter>),
    Surface(Box<Surface>),
}

/// Where the cells go.
enum To {
    /// Only to later stages.
    Nothing,
    Run(Box<Merged>),
    Chunks {
        cells: Box<FileCells>,
        /// The chunks around a chunk that read its points.
        neighbours: Option<Neighbours>,
        /// The files beside the rasters, by the places of the chunks.
        aux: Vec<Option<OutputPath>>,
        /// What the largest file takes to be written, as a plan.
        largest: Option<Box<GeoTiffPlan>>,
        vrt: Option<Mosaic>,
    },
}

/// The VRT that lists the files of the chunks.
struct Mosaic {
    path: OutputPath,
    /// The path from its directory to that of the files, with a `/` at the end unless
    /// they are one.
    dir: String,
}

/// The raster of the run.
struct Merged {
    cells: MergedCells,
    /// Of the values of a triangulation, which chunk writes which cell.
    neighbours: Option<Neighbours>,
    layout: Layout,
    file: GeoTiffPlan,
    path: OutputPath,
    aux: Option<OutputPath>,
    /// Once prepared.
    store: Option<Store>,
}

type Refusal = Box<dyn StdError + Send + Sync>;

impl<'p, 'c> Rasterize<'p, 'c> {
    /// `None` for a stage that writes nothing, and whose raster no later stage takes.
    pub(super) fn new(
        setup: &Setup<'p, 'c>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, Refusal> {
        let (plan, index, stage) = (setup.plan(), setup.index(), setup.stage());
        if stage.output().is_none() && !setup.is_taken() {
            return Ok(None);
        }
        if let Some(output) = stage.output() {
            let extension = Path::new(output).extension();
            let ends = |with: &str| extension.is_some_and(|end| end.eq_ignore_ascii_case(with));
            if !ends("tif") && !ends("tiff") && !ends("vrt") {
                // GDAL takes the format from it for lasR (OQ-316).
                let output = printable(output);
                let reason = format!(
                    "a raster is a GeoTIFF, so '{output}' must end in .tif or .tiff, or \
                     in .vrt for a VRT of one for each chunk"
                );
                return Err(reason.into());
            }
        }
        let crs = setup.crs()?;
        let moved = moved_before(setup)?;
        // The crowns have the cells of the raster in which they grow (ST-32), those included
        // that lie in the region of no chunk (D142, D356).
        let cells_of = match stage.operation() {
            Operation::RegionGrowing { .. } => {
                let raster = plan.pipeline().connection(index, ConnectKey::Connect1);
                raster.unwrap_or(index)
            }
            _ => index,
        };
        let window = match plan.pipeline().stages()[cells_of].operation() {
            Operation::Rasterize { window, .. } => Some(*window),
            _ => None,
        };
        let filtered = Filtered::new(setup)?;
        let crowns = Crowns::new(setup, warnings)?;
        let res = match (stage.operation(), &filtered, &crowns) {
            (
                Operation::Rasterize { res, .. }
                | Operation::RasterizeTriangulation { res }
                | Operation::Spikefree { res, .. },
                ..,
            ) => *res,
            (_, Some(filtered), _) => filtered.res(),
            (.., Some(crowns)) => crowns.res(),
            _ => return Ok(None),
        };
        let window = window.unwrap_or(res);
        let makes = match stage.operation() {
            Operation::Rasterize {
                method,
                default_value,
                ..
            } => {
                // Also where a connection has the points loaded: the file is the same.
                let streams = Description::of(stage).streams();
                let set = method.set().clone();
                let metrics = Metrics::new(method.names(), set, streams, *default_value);
                Makes::Metrics(metrics, stage.filter().of_stage())
            }
            Operation::Spikefree {
                freeze_distance,
                height_buffer,
                ..
            } => {
                let parameters = Parameters {
                    freeze_distance: *freeze_distance,
                    height_buffer: *height_buffer,
                };
                let moved = moved.as_ref();
                Makes::Surface(Spikefree::new(setup, parameters, moved)?)
            }
            Operation::RasterizeTriangulation { .. } => Makes::Triangles(setup.moved()),
            _ => match (filtered, crowns) {
                (Some(filtered), _) => Makes::Filtered(filtered),
                (_, Some(crowns)) => Makes::Crowns(Box::new(crowns)),
                _ => return Ok(None),
            },
        };
        let owner = setup.name().to_string();
        let chunks = plan.chunks();
        let mut planned = |path: &OutputPath, grid: &Grid| -> Result<_, Refusal> {
            let file = file_of(path, grid, &makes, crs.as_ref())?;
            for warning in file.warnings() {
                let warning = warning.to_string();
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
            Ok(file)
        };
        let independent = plan.pipeline().catalog().independent_files;
        let of_run = || {
            let cells = MergedCells::behind(chunks, moved, res, window, independent)?;
            match plan.cells_beyond(cells_of) {
                0 => Ok(cells),
                beyond => cells.reaching(beyond, chunks),
            }
        };
        let windows = match setup.is_taken() {
            true => {
                let windows = of_run()?;
                windows.window_grid()?;
                Some(windows)
            }
            false => None,
        };
        // What a surface or a triangulation has between files goes by the points that its
        // chunk has, and is not in the raster of the run either (D354, D357).
        let beyond = match &makes {
            Makes::Surface(_) => Some(Beyond::Points),
            Makes::Triangles(_) => Some(Beyond::Nothing),
            Makes::Metrics(..) | Makes::Filtered(_) | Makes::Crowns(_) => None,
        };
        let regions = match (&windows, beyond) {
            (Some(windows), Some(beyond)) if !chunks.by_query() && moved.is_none() => {
                Some(Regions::new(windows, chunks, beyond)?)
            }
            _ => None,
        };
        let working = match &makes {
            Makes::Filtered(filtered) => filtered.memory(chunks, &of_run()?)?,
            Makes::Crowns(crowns) => crowns.memory(chunks, &of_run()?)?,
            _ => 0,
        };
        let to = if stage.output().is_none() {
            To::Nothing
        } else if let Some(path) = plan.outputs().of_run(index) {
            let cells = of_run()?;
            let layout = makes.layout(*cells.grid())?;
            let file = planned(path, cells.grid())?;
            let aux = file.aux_xml().map(|_| {
                let mut claims = plan.claims();
                claims.claim_beside(&owner, path, AUX)
            });
            // Behind a matrix there is one chunk. With `independent_files` a filter leaves
            // to the ranks which chunk has a cell, and each is sure.
            let is_shared = match &makes {
                Makes::Triangles(moved) => moved.is_none(),
                Makes::Filtered(filtered) => {
                    filtered.is_of_triangles() && moved.is_none() && !independent
                }
                _ => false,
            };
            To::Run(Box::new(Merged {
                cells,
                neighbours: is_shared
                    .then(|| Neighbours::new(chunks, |place| plan.gets_to(place, index)))
                    .flatten(),
                layout,
                file,
                path: path.clone(),
                aux: aux.transpose().map_err(|error| error.of_owner())?,
                store: None,
            }))
        } else {
            let cells = FileCells::new(chunks.buffer(), res, window).behind(moved);
            // Whether a raster can be written goes by its sides and its tiles.
            let mut widest: Option<(u32, OutputPath, Grid)> = None;
            let mut largest: Option<(u64, OutputPath, Grid)> = None;
            let files = || {
                chunks.iter().filter_map(|chunk| {
                    let path = plan.outputs().of(index, chunk.place())?;
                    Some((chunk, path))
                })
            };
            let vrt = plan.outputs().vrt(index);
            let mut listed: Vec<(Grid, &OutputPath)> = Vec::new();
            for (chunk, path) in files() {
                let Some(grid) = cells.grid(&chunk)? else {
                    continue;
                };
                if vrt.is_some() {
                    listed.push((grid, path));
                }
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
                file_of(path, grid, &makes, crs.as_ref())?;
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
                    let beside = claims.claim_beside(&owner, path, AUX);
                    aux[chunk.place()] = Some(beside.map_err(|error| error.of_owner())?);
                }
            }
            let vrt = vrt.map(|path| -> Result<_, Refusal> {
                let vrt = Mosaic::new(path)?;
                if listed.is_empty() {
                    return Ok(vrt);
                }
                let shown = vrt_of(path, listed.iter().map(|(g, _)| g), &makes, crs.as_ref())?;
                // GDAL would read the VRT itself so as well.
                shown.check_name(path.name())?;
                for (_, file) in &listed {
                    shown.check_name(&vrt.name_of(file)?)?;
                }
                warnings.extend(shown.warnings().iter().map(ToString::to_string));
                Ok(vrt)
            });
            To::Chunks {
                cells: Box::new(cells),
                neighbours: Neighbours::of_trees(chunks, independent, |place| {
                    plan.gets_to(place, index)
                }),
                aux,
                largest: largest.map(Box::new),
                vrt: vrt.transpose()?,
            }
        };
        let maker = plan.pipeline().maker(index);
        let is_of_triangles = matches!(
            plan.pipeline().stages()[maker].operation(),
            Operation::RasterizeTriangulation { .. }
        );
        let is_last = stage.output().is_some() && !plan.pipeline().is_written_later(index);
        let says = is_of_triangles && is_last;
        let made = plan
            .pipeline()
            .connection(maker, ConnectKey::Connect)
            .filter(|_| is_of_triangles);
        let max_edge = made.and_then(|made| match plan.pipeline().stages()[made].operation() {
            // Behind stages that judge points a larger buffer does not say it.
            Operation::Triangulate { max_edge, .. } if plan.judged(made) == 0.0 => Some(*max_edge),
            _ => None,
        });
        Ok(Some(Self {
            plan,
            index,
            makes,
            max_edge: max_edge.filter(|&max_edge| max_edge > 0.0),
            says_unsure: says.then(|| setup.name().to_string()),
            crs,
            keep_going: false,
            limit: 0,
            threads: 1,
            goes_by_sources: moved.is_none(),
            windows,
            regions,
            working,
            to,
        }))
    }

    /// The cells of a chunk; `None` for one that has no file (EN-46).
    fn cells(&self, chunk: &plan::Chunk) -> Result<Option<ChunkCells>, Error> {
        match &self.to {
            To::Nothing => Ok(None),
            To::Run(merged) => merged.cells.of(chunk).map(Some),
            To::Chunks {
                cells, neighbours, ..
            } => {
                let chunks = self.plan.chunks();
                // An aligned region is no more than a cell larger on each side.
                let by = chunks.buffer().width() + 4.0 * cells.resolution();
                let others = neighbours.as_ref().map(|all| all.around(chunk, chunks, by));
                cells.of(chunk, &others.transpose()?.unwrap_or_default())
            }
        }
        .map_err(of_grid)
    }

    fn layout(&self, cells: &ChunkCells) -> Result<Layout, Error> {
        let layout = self.makes.layout(*cells.grid());
        layout.map_err(|error| Error::Stage(Box::new(error)))
    }

    /// What points give to these cells. `of_core` leaves those of the buffer out where
    /// the raster streams; `spare` is what a chunk of others may use besides.
    fn patches(
        &self,
        cells: &ChunkCells,
        points: &PointCloud,
        values: &Values<'_>,
        (of_core, regions): (bool, Option<&Regions>),
        (spare, check): (u64, &(dyn Fn() -> Result<(), Error> + Sync)),
    ) -> Result<Vec<Patch>, Error> {
        let layout = &self.layout(cells)?;
        let (metrics, filter) = match values {
            Values::Metrics(metrics, filter) => (metrics, *filter),
            Values::Surface(surface) => {
                return Ok(vec![spikefree::patch(surface, layout, cells, regions)]);
            }
        };
        let cloud = Cloud {
            points,
            filter,
            metrics,
            layout,
            cells,
        };
        if metrics.streams() {
            return Ok(cloud.streamed(of_core));
        }
        Ok(vec![cloud.whole(spare, check)?])
    }

    /// The raster of a chunk for the stages that take it.
    fn window(
        &self,
        windows: &MergedCells,
        chunk: &plan::Chunk,
        patches: Vec<Patch>,
    ) -> Result<RasterWindow, Error> {
        let cells = windows.around(chunk).map_err(of_grid)?;
        let complete = windows.complete(self.plan.chunks(), chunk, self.makes.reach());
        let complete = complete.map_err(of_grid)?;
        let layout = self.layout(&cells)?;
        Ok(RasterWindow::new(&cells, complete, &layout, patches))
    }

    /// The other chunks that may write cells of a chunk in the raster of the run, where
    /// one alone is to write each.
    fn others(&self, chunk: &plan::Chunk, beside: Option<u32>) -> Result<Vec<Writer>, Error> {
        let To::Run(merged) = &self.to else {
            return Ok(Vec::new());
        };
        let all = merged.neighbours.as_ref();
        let others = all.map(|all| all.of(chunk, self.plan.chunks(), &merged.cells, beside));
        Ok(others.transpose()?.unwrap_or_default())
    }

    /// What the triangulation of a chunk gives to the cells that it writes, and to the
    /// window for later stages.
    fn interpolated(&self, chunk: &StageChunk<'_>, moved: Option<&Matrix>) -> Result<Part, Error> {
        let made: &Triangulation = chunk.connected(ConnectKey::Connect)?;
        let check = || chunk.runner().check();
        let mut part = Part::default();
        if let Some(cells) = self.cells(chunk.plan())? {
            let others = self.others(chunk.plan(), None)?;
            let writer = Writer::new(cells, chunk.plan(), false);
            let writes = Writes::new(&writer, &others, moved);
            let cells = writer.cells();
            let block = cells.block();
            let of = Interpolated::new(made, cells.grid(), block, |cell| writes.has(cell), check)?;
            part.unsure = of.unsure();
            let layout = self.layout(cells)?;
            let patch = Patch::of_values(&layout, block.clone(), of.values);
            part.patches.push(patch);
        }
        if let Some(windows) = &self.windows {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let block = cells.block();
            let is_in = self.regions.as_ref().map(|regions| regions.of(block));
            let across = block.cols.len();
            let is_in = |cell: lasr_core::Cell| {
                let at = (cell.row - block.rows.start) as usize * across;
                let at = at + (cell.col - block.cols.start) as usize;
                is_in.as_ref().is_none_or(|is_in| is_in[at])
            };
            let of = Interpolated::new(made, cells.grid(), block, is_in, check)?;
            let ((values, complete), layout) = (of.into_window(block), self.layout(&cells)?);
            let patch = Patch::of_values(&layout, block.clone(), values);
            let window = RasterWindow::new(&cells, complete, &layout, vec![patch]);
            part.window = Some(window);
        }
        Ok(part)
    }

    /// What a filter makes of the raster that the stage takes.
    fn filtered(
        &self,
        filtered: &Filtered,
        chunk: &StageChunk<'_>,
        cells: Option<&ChunkCells>,
    ) -> Result<Part, Error> {
        let raster = chunk.connected_raster(ConnectKey::Connect)?;
        let image = filtered.of(raster, &|| chunk.runner().check())?;
        let sure = filtered.is_of_triangles().then(|| filtered.sure(raster));
        let mut part = Part::default();
        if let Some(cells) = cells {
            let layout = self.layout(cells)?;
            if let Some(sure) = &sure {
                // One chunk has each cell, and says whether it is sure.
                let others = self.others(chunk.plan(), Some(filtered.beside()))?;
                let writer = Writer::new(cells.clone(), chunk.plan(), true);
                let writes = Writes::new(&writer, &others, None);
                let writes = |cell| writes.has(cell);
                part.patches = vec![image.patch(raster, &layout, cells, &writes)];
                if self.says_unsure.is_some() {
                    part.unsure = image.unsure(raster, sure, cells, &writes);
                }
            } else {
                part.patches = vec![image.patch(raster, &layout, cells, &|_| true)];
            }
        }
        let window = self.windows.as_ref().map(|windows| -> Result<_, Error> {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let layout = self.layout(&cells)?;
            let patch = image.patch(raster, &layout, &cells, &|_| true);
            // A cell of the raster that it takes is whose it was there.
            let mut beyond = None;
            let of_query = chunk.plan().query().map(|_| cells.block().cells());
            for cell in of_query.into_iter().flatten() {
                let [x, y] = cells.grid().centre(cell);
                if let Some(is_own) = raster.cell(x, y).and_then(|cell| raster.beyond(cell)) {
                    let own: &mut Vec<_> = beyond.get_or_insert_default();
                    own.extend(is_own.then_some(cell));
                }
            }
            let Some(sure) = &sure else {
                let window = self.window(windows, chunk.plan(), vec![patch])?;
                return Ok(window.with_beyond(beyond));
            };
            // The cells of a triangulation go by points that no distance tells: they say
            // themselves which are sure, and so do those made of them (ST-11).
            let each = cells.block().cells().map(|cell| {
                let [x, y] = cells.grid().centre(cell);
                raster.cell(x, y).is_some_and(|cell| sure.has(cell))
            });
            let complete = Complete::each(cells.block().clone(), each.collect());
            let window = RasterWindow::new(&cells, complete, &layout, vec![patch]);
            Ok(window.with_beyond(beyond))
        });
        part.window = window.transpose()?;
        Ok(part)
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

    /// Writes the files of the chunks whose cells waited for the numbers of trees, under
    /// their temporary names.
    fn write_waiting(
        &self,
        crowns: &Crowns,
        numbers: &Finals,
        run: &StageRun<'_>,
        sum: &mut Sum,
    ) -> Result<(), Error> {
        let To::Chunks { cells, aux, .. } = &self.to else {
            return Ok(());
        };
        let missing = Error::Misused;
        let of_run = |error| Error::Run(Box::new(error));
        for (place, at) in std::mem::take(&mut sum.waiting) {
            run.check()?;
            let chunk = self.plan.chunks().get(place);
            let chunk = chunk.ok_or(missing("a chunk that the plan does not have"))?;
            let grid = cells
                .grid(&chunk)
                .map_err(|error| Error::Run(Box::new(error)))?;
            let grid = grid.ok_or(missing("a raster of a chunk without cells"))?;
            let path = self.plan.outputs().of(self.index, place);
            let path = path.ok_or(missing("a raster without a name"))?;
            let file = file_of(path, &grid, &self.makes, self.crs.as_ref()).map_err(of_run)?;
            let waited = crowns.waited(grid, at)?;
            let cells = Numbered {
                cells: &waited,
                numbers,
            };
            let to = (path, aux.get(place).and_then(Option::as_ref));
            let of = (run.files(), run.pool());
            let (mut files, _) = self.write(&file, &cells, to, of, &|| run.check())?;
            files.close()?;
            sum.listed.push((place, files));
        }
        Ok(())
    }

    /// Writes the VRT of the files that the chunks made, under its temporary name.
    fn write_vrt(
        &self,
        vrt: &Mosaic,
        cells: &FileCells,
        run: &StageRun<'_>,
        sum: &mut Sum,
    ) -> Result<(), Error> {
        let shown = printable(vrt.path.name());
        if sum.listed.is_empty() {
            if sum.failed > 0 {
                run.warn(format!(
                    "{shown} was not written: it has no raster to show, and {} chunks failed; a \
                     file that had the name before was left as it was",
                    sum.failed
                ));
            } else if self.plan.chunks().is_empty() {
                run.warn(format!(
                    "{shown} was not written: no query meets a source, and so there is no raster"
                ));
            } else if sum.chunks > 0 {
                run.warn(format!(
                    "{shown} was not written: no chunk has an area, and so none has a raster"
                ));
            }
            return Ok(());
        }
        if sum.failed > 0 {
            run.warn(format!(
                "{shown} shows no data where {} chunks failed: it lists the rasters of the others \
                 alone",
                sum.failed
            ));
        }
        let chunks = self.plan.chunks();
        let mut grids = Vec::with_capacity(sum.listed.len());
        let mut names = Vec::with_capacity(sum.listed.len());
        for (place, files) in &sum.listed {
            let chunk = chunks.get(*place);
            let chunk = chunk.ok_or(Error::Misused("a chunk that the plan does not have"))?;
            let grid = cells.grid(&chunk).map_err(|e| Error::Run(Box::new(e)))?;
            grids.push(grid.ok_or(Error::Misused("a raster of a chunk without cells"))?);
            names.push(vrt.name_of(files.raster.output())?);
        }
        let written = vrt_of(&vrt.path, &grids, &self.makes, self.crs.as_ref());
        let written = written.map_err(|error| Error::Run(Box::new(error)))?;
        let raster = run.files().create(&vrt.path).map_err(of_output)?;
        let mut raster = BufWriter::with_capacity(1 << 16, raster);
        let of_run = |error| Error::Run(Box::new(error));
        written.write(&names, &mut raster).map_err(of_run)?;
        let raster = raster.into_inner().map_err(|error| {
            of_output(OutputError::File {
                doing: "write",
                name: shown.clone().into_owned(),
                error: error.into_error(),
            })
        })?;
        let mut files = Files { raster, aux: None };
        files.close()?;
        sum.files = Some(files);
        Ok(())
    }

    /// Gives a raster and the file beside it their names, and removes what the old
    /// raster left there (IO-56). Gives the name, and what could not be removed.
    fn commit_files(&self, files: Files) -> Result<(String, Vec<String>), Error> {
        let path = files.raster.output().clone();
        files.raster.commit().map_err(of_output)?;
        let has_aux = files.aux.is_some();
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
            if let Err(error) = remove_beside(name, has_aux && number == 0, is_of_run) {
                warnings.push(format!(
                    "{error}: it is of the raster that was replaced, and GDAL takes it for a part \
                     of the new one"
                ));
            }
        }
        Ok((path.name().to_owned(), warnings))
    }
}

/// How a matrix has moved the points that come to the stage.
pub(super) fn moved_before(setup: &Setup<'_, '_>) -> Result<Option<Moved>, Refusal> {
    let Some(matrix) = setup.moved() else {
        return Ok(None);
    };
    let sources = setup.plan().catalog().sources().iter();
    let heights = sources.map(|source| source.z());
    let all = heights.reduce(|a, b| {
        let ([a0, a1], [b0, b1]) = (a?, b?);
        Some([a0.min(b0), a1.max(b1)])
    });
    let rows = matrix.rows();
    let tilts = rows[0][2] != 0.0 || rows[1][2] != 0.0;
    let heights = match all.flatten() {
        None if tilts => {
            return Err(
                "the heights of the sources are not known before the run, so nor is the \
                        place of a raster behind a matrix that tilts them"
                    .into(),
            );
        }
        heights => heights.unwrap_or_default(),
    };
    let pipeline = setup.plan().pipeline();
    let times = (0..setup.index()).filter(|&before| pipeline.moves_by(before).is_some());
    // The steps stay what they are.
    let mut step = 0.0_f64;
    for chunk in setup.plan().chunks().iter() {
        if setup.plan().reads(&chunk) {
            let [x, y, _] = setup
                .plan()
                .chunk_schema(&chunk)?
                .schema
                .schema()
                .coordinates();
            step = step.max(x.scale()).max(y.scale());
        }
    }
    Ok(Some(Moved::new(
        matrix,
        heights,
        step * times.count() as f64,
    )))
}

/// Gives the files that a last one lists their names, in their order, and then the last,
/// whose name it gives (D328). An older file with the name of the last may list those
/// that are replaced: it is taken away before the first of them is, so that it never
/// shows old and new files together, whenever the process is killed. When a name cannot
/// be given, it is put back if nothing was replaced yet.
fn commit_together(
    files: &OutputFiles,
    listed: Vec<Files>,
    last: Files,
    mut commit: impl FnMut(Files) -> Result<String, Error>,
) -> Result<String, Error> {
    let of_last = last.raster.output().clone();
    let all = listed.len();
    let (mut new, mut older) = (0, None);
    let give = || {
        let mut is_first = true;
        for one in listed {
            let path = one.raster.output().clone();
            let replaces = path.target().symlink_metadata().is_ok();
            if replaces && is_first {
                older = files.set_aside(&of_last).map_err(of_output)?;
                is_first = false;
            }
            let given = commit(one);
            // Also when the file beside it could not get its name.
            if files.is_named(&path) {
                new += 1;
                if let Some(older) = older.as_mut().filter(|_| replaces) {
                    older.is_stale = true;
                }
            }
            given?;
        }
        commit(last)
    };
    let given = give();
    given.map_err(|error| {
        let is_removed = older.as_ref().is_some_and(|older| older.is_stale);
        let not_back = older.filter(|older| !older.is_stale);
        let not_back = not_back.and_then(|older| older.put_back().err());
        if new == 0 && not_back.is_none() {
            return error;
        }
        Error::Run(Box::new(NotTogether {
            error,
            new,
            all,
            last: printable(of_last.name()).into_owned(),
            is_removed,
            not_back,
        }))
    })
}

/// A VRT and its files of which not all got their names.
#[derive(Debug)]
struct NotTogether {
    error: Error,
    /// How many of all files that it lists have their names.
    new: usize,
    all: usize,
    last: String,
    /// An older VRT was removed.
    is_removed: bool,
    /// The older VRT could not be put back.
    not_back: Option<OutputError>,
}

impl fmt::Display for NotTogether {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            error,
            new,
            all,
            last,
            ..
        } = self;
        write!(
            f,
            "{error}; {new} of the {all} rasters of '{last}' are new, and the VRT is not written"
        )?;
        if self.is_removed {
            f.write_str("; the older VRT, which may list them, was removed")?;
        }
        match &self.not_back {
            Some(error) => write!(f, "; the older VRT: {error}"),
            None => Ok(()),
        }
    }
}

impl StdError for NotTogether {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&self.error)
    }
}

fn file_of(
    path: &OutputPath,
    grid: &Grid,
    makes: &Makes<'_>,
    crs: Option<&Crs>,
) -> Result<GeoTiffPlan, lasr_io::Error> {
    let location = Location::Local(PathBuf::from(path.name()));
    GeoTiffPlan::new(&location, grid, makes.names().iter().cloned(), crs)
}

fn vrt_of<'a>(
    path: &OutputPath,
    grids: impl IntoIterator<Item = &'a Grid, IntoIter: Clone>,
    makes: &Makes<'_>,
    crs: Option<&Crs>,
) -> Result<VrtPlan, lasr_io::Error> {
    let location = Location::Local(PathBuf::from(path.name()));
    VrtPlan::new(&location, grids, makes.names().iter().cloned(), crs)
}

impl Mosaic {
    /// Its files are beside the name that the user gave. GDAL looks for them from where
    /// that name leads when it is a link, and any program does from the VRT itself.
    fn new(path: &OutputPath) -> Result<Self, Refusal> {
        let given = Path::new(path.name());
        let dir = if given.is_symlink() {
            let of_files = match given.parent() {
                Some(dir) if dir != Path::new("") => dir,
                _ => Path::new("."),
            };
            let refused = |why: &str| {
                let name = printable(path.name());
                format!("the VRT '{name}' is a link, and {why}")
            };
            let of_files = of_files.canonicalize();
            let of_files = of_files.map_err(|e| refused(&format!("its directory: {e}")))?;
            let of_vrt = path.target().parent().unwrap_or(Path::new(""));
            // Of a link that leads to no file yet, the directory may be missing too.
            let of_vrt = of_vrt.canonicalize().unwrap_or_else(|_| of_vrt.to_owned());
            relative(&of_vrt, &of_files).ok_or_else(|| {
                refused("its files cannot be named from the directory that it leads to")
            })?
        } else {
            String::new()
        };
        Ok(Self {
            path: path.clone(),
            dir,
        })
    }

    /// How the VRT names one of its files.
    fn name_of(&self, file: &OutputPath) -> Result<String, Error> {
        let name = Path::new(file.name()).file_name().and_then(|n| n.to_str());
        let name = name.ok_or(Error::Misused("a raster without a name"))?;
        Ok(format!("{}{name}", self.dir))
    }
}

/// The path from a directory to another, both without links, with a `/` after each of
/// its parts; `None` where there is none or it is no text.
fn relative(from: &Path, to: &Path) -> Option<String> {
    let (mut from, mut to) = (from.components().peekable(), to.components().peekable());
    let mut shared = 0;
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
        shared += 1;
    }
    let mut path = String::new();
    for part in from {
        // Another drive, or no whole path.
        if shared == 0 || !matches!(part, Component::Normal(_)) {
            return None;
        }
        path += "../";
    }
    for part in to {
        let Component::Normal(name) = part else {
            return None;
        };
        path += name.to_str()?;
        path += "/";
    }
    Some(path)
}

fn of_grid(error: lasr_core::Error) -> Error {
    Error::Stage(Box::new(error))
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

impl Files {
    /// Leaves them to wait for their names, closed.
    fn close(&mut self) -> Result<(), Error> {
        self.raster.close().map_err(of_output)?;
        self.aux
            .as_mut()
            .map_or(Ok(()), |aux| aux.close().map_err(of_output))
    }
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
    /// For later stages.
    window: Option<RasterWindow>,
    /// Whether points came.
    has_points: bool,
    unsure: Unsure,
}

/// What the points of a call give.
#[derive(Default)]
pub(super) struct Part {
    patches: Vec<Patch>,
    /// For later stages: that of the whole chunk, whose points come in one call.
    window: Option<RasterWindow>,
    /// The cells of a triangulation that the chunk writes and that are not sure.
    unsure: Unsure,
}

/// What a chunk gives.
#[derive(Default)]
pub(super) struct Made {
    /// For the raster of the run.
    gathered: Option<(ChunkCells, Gathered)>,
    /// The file of the chunk, until it has its name.
    files: Option<Files>,
    name: Option<String>,
    unsure: Unsure,
    crowns: Option<Found>,
}

/// What the run made.
#[derive(Default)]
pub(super) struct Sum {
    names: Vec<String>,
    files: Option<Files>,
    /// Those that a VRT lists, by the places of their chunks, in order.
    listed: Vec<(usize, Files)>,
    /// The chunks that came to the stage, and those of them that failed.
    chunks: u64,
    failed: u64,
    /// The cells of a triangulation that are not sure, in the chunks that write them.
    unsure: Unsure,
    /// The trees without a crown.
    without: Without,
    /// Where the cells of each chunk wait for its file, by the places of the chunks.
    waiting: Vec<(usize, u64)>,
}

impl Execute for Rasterize<'_, '_> {
    type State = State;
    type Part = Part;
    type Output = Made;
    type Sum = Sum;

    fn told(&mut self, run: RunKind) {
        let outputs = self.plan.outputs();
        let stages = self.plan.pipeline().stages().iter().enumerate();
        let rasters = stages.filter(|(index, stage)| {
            stage.operation().makes_raster() && outputs.of_run(*index).is_some()
        });
        self.limit = store_memory(run.budget, rasters.count());
        self.keep_going = run.keep_going;
    }

    fn needs(&self, threads: usize) -> Needs {
        let needs = match &self.to {
            To::Nothing => Needs::default(),
            To::Run(merged) => Needs {
                run: merged.layout.memory(self.limit),
                ..Needs::default()
            },
            To::Chunks { largest, vrt, .. } => Needs {
                // The names of the files that wait for the VRT, or for the numbers of
                // trees.
                run: match vrt.is_some() || matches!(self.makes, Makes::Crowns(_)) {
                    true => 1024 * self.plan.chunks().len() as u64,
                    false => 0,
                },
                chunk: largest.as_ref().map_or(0, |file| file.memory(2 * threads)),
                ..Needs::default()
            },
        };
        Needs {
            // One after the other.
            chunk: needs.chunk.max(self.working),
            ..needs
        }
    }

    fn numbers(&self) -> Option<ConnectKey> {
        matches!(self.makes, Makes::Crowns(_)).then_some(ConnectKey::Connect2)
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
        } else if let Makes::Crowns(crowns) = &mut self.makes {
            let chunks = self.plan.chunks().iter();
            let mut paths = chunks.filter_map(|c| self.plan.outputs().of(self.index, c.place()));
            if let Some(path) = paths.next() {
                crowns.prepare(files, path).map_err(of_output)?;
            }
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
            window: None,
            has_points: false,
            unsure: Unsure::default(),
        })
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Part, Error> {
        if self.goes_by_sources && chunk.keeps_places() && points.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        let check = || chunk.runner().check();
        let of_core = matches!(self.to, To::Run(_));
        let spare = chunk.spare();
        let cells = self.cells(chunk.plan())?;
        if cells.is_none() && self.windows.is_none() {
            return Ok(Part::default());
        }
        let values = match &self.makes {
            Makes::Metrics(metrics, filter) => Values::Metrics(metrics, *filter),
            Makes::Surface(surface) => {
                Values::Surface(Box::new(surface.of(chunk, points, self.goes_by_sources)?))
            }
            Makes::Triangles(moved) => return self.interpolated(chunk, moved.as_ref()),
            // At the end, also of a chunk without points.
            Makes::Filtered(_) | Makes::Crowns(_) => return Ok(Part::default()),
        };
        let patches = cells
            .map(|cells| self.patches(&cells, points, &values, (of_core, None), (spare, &check)));
        let window = self.windows.as_ref().map(|windows| -> Result<_, Error> {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let patches = self.patches(
                &cells,
                points,
                &values,
                (false, self.regions.as_ref()),
                (spare, &check),
            )?;
            let beyond = match &values {
                Values::Metrics(metrics, filter) => {
                    let cloud = Cloud {
                        points,
                        filter: *filter,
                        metrics,
                        layout: &self.layout(&cells)?,
                        cells: &cells,
                    };
                    Some(cloud.beyond(&patches))
                }
                Values::Surface(_) => None,
            };
            let window = self.window(windows, chunk.plan(), patches)?;
            Ok(window.with_beyond(beyond))
        });
        Ok(Part {
            patches: patches.transpose()?.unwrap_or_default(),
            window: window.transpose()?,
            unsure: Unsure::default(),
        })
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut State, part: Part) -> Result<(), Error> {
        let Part {
            patches,
            window,
            unsure,
        } = part;
        state.has_points = true;
        state.unsure = state.unsure + unsure;
        // Its points came in one call: the run is loaded.
        state.window = window.or(state.window.take());
        let Some(cells) = &state.cells else {
            return Ok(());
        };
        for patch in patches {
            match (&self.to, &state.store) {
                (To::Nothing, _) => {}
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

    fn end(&self, chunk: &StageChunk<'_>, mut state: State) -> Result<Made, Error> {
        if let (Makes::Triangles(moved), false) = (&self.makes, state.has_points) {
            // Its cells have no value, and are not sure all the same.
            let part = self.interpolated(chunk, moved.as_ref())?;
            self.take(chunk, &mut state, part)?;
        }
        if let Makes::Filtered(filtered) = &self.makes {
            let part = self.filtered(filtered, chunk, state.cells.as_ref())?;
            self.take(chunk, &mut state, part)?;
        }
        let (mut found, is_taken) = (None, self.windows.is_some());
        if let (Makes::Crowns(crowns), true) = (&self.makes, state.cells.is_some() || is_taken) {
            let grown = crowns.grown(chunk)?;
            let made = found.insert(grown.found());
            if let Some(cells) = &state.cells {
                let (patch, shown) = grown.patch(chunk, &self.layout(cells)?, cells)?;
                made.shown = shown;
                let part = Part {
                    patches: vec![patch],
                    ..Part::default()
                };
                self.take(chunk, &mut state, part)?;
            }
            if let Some(windows) = &self.windows {
                let written = match &state.cells {
                    Some(cells) => cells.clone(),
                    None => windows.of(chunk.plan()).map_err(of_grid)?,
                };
                let around = windows.around(chunk.plan()).map_err(of_grid)?;
                let patch = grown.window(&self.layout(&around)?, &around, &written)?;
                state.window = Some(self.window(windows, chunk.plan(), vec![patch])?);
            }
        }
        let State {
            cells,
            store,
            gathered,
            window,
            has_points: _,
            unsure,
        } = state;
        if let Some(windows) = &self.windows {
            // Also of a chunk without points.
            let window = window.map_or_else(|| self.window(windows, chunk.plan(), vec![]), Ok);
            chunk.give(window?)?;
        }
        let To::Chunks { aux, vrt, .. } = &self.to else {
            return Ok(Made {
                gathered: cells.map(|cells| (cells, gathered)),
                unsure,
                crowns: found,
                ..Made::default()
            });
        };
        // Also of a chunk without points (EN-46).
        let (Some(store), Some(path)) = (store, chunk.output()) else {
            return Ok(Made::default());
        };
        if let (Makes::Crowns(crowns), Some(found)) = (&self.makes, &mut found) {
            found.waits_at = Some(crowns.wait(&store)?);
            return Ok(Made {
                crowns: Some(std::mem::take(found)),
                ..Made::default()
            });
        }
        let grid = store.layout().grid();
        let file = file_of(path, grid, &self.makes, self.crs.as_ref())?;
        let aux = aux.get(chunk.plan().place()).and_then(Option::as_ref);
        let runner = chunk.runner();
        let to = (chunk.files(), runner.pool());
        let check = || runner.check();
        let (mut files, _) = self.write(&file, &store, (path, aux), to, &check)?;
        if vrt.is_some() {
            files.close()?;
        }
        Ok(Made {
            files: Some(files),
            unsure,
            ..Made::default()
        })
    }

    fn commit(&self, chunk: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
        if matches!(self.to, To::Chunks { vrt: Some(_), .. }) {
            // The files of a VRT get their names with it.
            return Ok(());
        }
        if let Some(files) = made.files.take() {
            let (name, warnings) = self.commit_files(files)?;
            made.name = Some(name);
            warnings.iter().for_each(|warning| chunk.warn(warning));
        }
        Ok(())
    }

    fn merge(&self, chunk: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
        if let Some(found) = &mut made.crowns {
            let shown = std::mem::take(&mut found.shown);
            chunk.numbers(ConnectKey::Connect2)?.show(&shown);
        }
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
        chunk: &plan::Chunk,
        made: Option<Made>,
    ) -> Result<(), Error> {
        sum.chunks += 1;
        match made {
            Some(made) => {
                sum.names.extend(made.name);
                sum.unsure = sum.unsure + made.unsure;
                if let (Some(found), Makes::Crowns(crowns)) = (made.crowns, &self.makes) {
                    crowns.count(&mut sum.without, found.without);
                    let waits_at = found.waits_at.map(|at| (chunk.place(), at));
                    sum.waiting.extend(waits_at);
                }
                sum.listed
                    .extend(made.files.map(|files| (chunk.place(), files)));
            }
            None => sum.failed += 1,
        }
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        let width = self.plan.chunks().buffer().width();
        let says = self.says_unsure.as_ref();
        let warning = says.and_then(|stage| sum.unsure.warning(stage, width, self.max_edge));
        if let Some(warning) = warning {
            run.warn(warning);
        }
        let numbers = match &self.makes {
            Makes::Crowns(crowns) => {
                let numbers = run.numbers(ConnectKey::Connect2)?;
                if let Some(warning) = crowns.warning(&sum.without, numbers) {
                    run.warn(format!("{}: {warning}", run.name()));
                }
                let numbers = numbers.finals()?;
                self.write_waiting(crowns, &numbers, run, sum)?;
                Some(numbers)
            }
            _ => None,
        };
        let merged = match &self.to {
            To::Nothing => return Ok(()),
            To::Run(merged) => merged,
            To::Chunks { cells, vrt, .. } => {
                return vrt
                    .as_ref()
                    .map_or(Ok(()), |vrt| self.write_vrt(vrt, cells, run, sum));
            }
        };
        if sum.chunks == 0 && !self.plan.chunks().is_empty() {
            // `stop_if` stopped them all (EN-47, D317). When no query meets a source
            // there is no chunk, and the raster has no data (EN-46).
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
        let numbered;
        let cells: &dyn ReadTiles = match &numbers {
            Some(numbers) => {
                numbered = Numbered {
                    cells: store,
                    numbers,
                };
                &numbered
            }
            None => store,
        };
        let (files, _) = self.write(&merged.file, cells, to, (run.files(), run.pool()), &check)?;
        sum.files = Some(files);
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, mut sum: Sum) -> Result<Option<StageResult>, Error> {
        if matches!(self.to, To::Nothing) {
            return Ok(None);
        }
        let listed = std::mem::take(&mut sum.listed);
        let listed: Vec<_> = listed.into_iter().map(|(_, files)| files).collect();
        let commit = |files| {
            let (name, warnings) = self.commit_files(files)?;
            warnings.iter().for_each(|warning| run.warn(warning));
            Ok(name)
        };
        if let Some(files) = sum.files.take() {
            commit_together(run.files(), listed, files, commit).map(|name| sum.names.push(name))?;
        } else {
            // Those that waited for the numbers of trees alone.
            for files in listed {
                sum.names.push(commit(files)?);
            }
        }
        Ok(Some(match &self.makes {
            Makes::Metrics(..) | Makes::Triangles(_) => StageResult::Rasterize(sum.names),
            Makes::Surface(_) => StageResult::Spikefree(sum.names),
            Makes::Filtered(filtered) => filtered.result(sum.names),
            Makes::Crowns(_) => StageResult::RegionGrowing(sum.names),
        }))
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

    /// Calls `check` with the plan of a pipeline over the two tiles that share an edge,
    /// with these stages behind its reader.
    fn planned(stages: &serde_json::Value, check: impl FnOnce(&ReadPlan<'_>)) {
        use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
        use serde_json::json;

        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let files = ["west", "east"].map(|name| format!("{root}/edges/tiles/{name}.las"));
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": files}),
            json!({"algoname": "reader"}),
        ];
        all.extend(stages.as_array().unwrap().iter().cloned());
        let text = json!({ "pipeline": all }).to_string();
        let read = crate::pipeline::read(text.as_bytes()).unwrap();
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
        let settings = crate::reads::ReadSettings::default();
        check(&ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]).unwrap());
    }

    fn raster(method: &str, output: &Path) -> serde_json::Value {
        serde_json::json!([{"algoname": "rasterize", "res": 5, "window": 5,
            "method": [method], "output": output}])
    }

    /// An empty directory, removed with its value.
    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Self {
            let name = format!("lasr-rasterize-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// The files with their texts, but for temporary ones.
        fn files(&self) -> Vec<(String, String)> {
            let entries = std::fs::read_dir(&self.0).unwrap().map(Result::unwrap);
            let mut files: Vec<_> = entries
                .map(|entry| {
                    let text = std::fs::read_to_string(entry.path()).unwrap();
                    (entry.file_name().into_string().unwrap(), text)
                })
                .filter(|(name, _)| !name.ends_with(".part"))
                .collect();
            files.sort();
            files
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// D328: what lies there before and after each name is given is what a process that
    /// is killed then leaves: never an older VRT beside a new file that it may list, nor
    /// a new one before all of its files.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn a_run_that_is_killed_leaves_no_vrt_of_old_and_new_files() {
        let names = ["1.tif", "2.tif", "3.tif", "a.vrt"];
        // Which of them an older run left.
        for older in 0..1 << names.len() {
            let directory = Directory::new("killed");
            for (i, name) in names.iter().enumerate() {
                if older >> i & 1 == 1 {
                    std::fs::write(directory.0.join(name), "old").unwrap();
                }
            }
            let files = OutputFiles::new(false, None).unwrap();
            let mut claims = crate::output::Claims::new([]).unwrap();
            let mut made = names.map(|name| {
                let name = directory.0.join(name);
                let name = crate::output::OutputName::new("test", name.to_str().unwrap());
                let path = claims.claim(&name.unwrap(), None).unwrap();
                let mut raster = files.create(&path).unwrap();
                io::Write::write_all(&mut raster, b"new").unwrap();
                Some(Files { raster, aux: None })
            });
            let last = made[3].take().unwrap();
            let listed = made.into_iter().flatten().collect();
            let check = |given: usize| {
                let there = directory.files();
                let of = |name: &str| {
                    let found = there.iter().find(|(there, _)| there == name);
                    found.map(|(_, text)| &text[..])
                };
                let is_replaced = |i: usize| i < given && older >> i & 1 == 1;
                match of("a.vrt") {
                    Some("old") => assert!(!(0..3).any(is_replaced), "{older}, {given}"),
                    Some("new") => assert_eq!(given, 4, "{older}"),
                    // Only where the older could show new files, or there was none.
                    _ => assert!(
                        older >> 3 == 0 || (0..3).any(|i| i <= given && older >> i & 1 == 1)
                    ),
                }
                for (i, name) in names[..3].iter().enumerate() {
                    let expected = match (i < given, older >> i & 1) {
                        (true, _) => Some("new"),
                        (false, 1) => Some("old"),
                        _ => None,
                    };
                    assert_eq!(of(name), expected, "{older}, {given}");
                }
            };
            let mut given = 0;
            let name = commit_together(&files, listed, last, |one| {
                check(given);
                one.raster.commit().map_err(of_output)?;
                given += 1;
                check(given);
                Ok("it".to_owned())
            });
            assert_eq!(name.unwrap(), "it");
            check(4);
            assert_eq!(std::fs::read_dir(&directory.0).unwrap().count(), 4);
        }
    }

    /// D328: an error, or a panic, before any file was replaced brings the older VRT
    /// back.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn an_older_vrt_comes_back_when_nothing_was_replaced() {
        for panics in [false, true] {
            let directory = Directory::new("back");
            let files = OutputFiles::new(false, None).unwrap();
            let mut claims = crate::output::Claims::new([]).unwrap();
            let mut create = |name: &str| {
                std::fs::write(directory.0.join(name), "old").unwrap();
                let name = directory.0.join(name);
                let name = crate::output::OutputName::new("test", name.to_str().unwrap());
                let path = claims.claim(&name.unwrap(), None).unwrap();
                let raster = files.create(&path).unwrap();
                Files { raster, aux: None }
            };
            let (one, last) = (create("1.tif"), create("a.vrt"));
            let given = crate::runner::caught(|| {
                commit_together(&files, vec![one], last, |_| {
                    assert_eq!(directory.files().len(), 1);
                    assert!(!panics, "a panic of the test");
                    Err(Error::Stage("no".into()))
                })
            });
            assert!(given.flatten().is_err());
            assert_eq!(files.end().not_removed.len(), 0);
            let old = |name: &str| (name.to_owned(), "old".to_owned());
            assert_eq!(directory.files(), [old("1.tif"), old("a.vrt")]);
            assert_eq!(std::fs::read_dir(&directory.0).unwrap().count(), 2);
        }
    }

    /// EN-12 and EN-22: the store of a raster of the run, the writer of the rasters of
    /// chunks, and the names that wait for a VRT take memory.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn what_a_raster_needs_is_told() {
        for (name, of_run, of_chunk) in [
            ("a.tif", true, false),
            ("*_a.tif", false, true),
            ("a.vrt", true, true),
        ] {
            let output = std::env::temp_dir().join(name);
            planned(&raster("max", &output), |plan| {
                let setup = Setup::new(plan, 1);
                let mut stage = Rasterize::new(&setup, &mut Vec::new()).unwrap().unwrap();
                stage.told(RunKind {
                    budget: 1 << 30,
                    keep_going: false,
                });
                let needs = stage.needs(4);
                assert_eq!(
                    [needs.run > 0, needs.chunk > 0],
                    [of_run, of_chunk],
                    "{name}"
                );
                match &stage.to {
                    To::Nothing => panic!("a raster without a file"),
                    To::Run(merged) => assert_eq!(needs.run, merged.layout.bytes()),
                    To::Chunks { largest, .. } => {
                        let file = largest.as_ref().unwrap();
                        assert_eq!(needs.chunk, file.memory(8));
                    }
                }
            });
        }
    }

    /// Whether a chunk had cells in hand after some of its points.
    struct Watched<'p, 'c>(Rasterize<'p, 'c>, &'p std::sync::atomic::AtomicBool);

    impl Execute for Watched<'_, '_> {
        type State = State;
        type Part = Part;
        type Output = Made;
        type Sum = Sum;

        fn told(&mut self, run: RunKind) {
            self.0.told(run);
        }

        fn needs(&self, threads: usize) -> Needs {
            self.0.needs(threads)
        }

        fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
            self.0.prepare(files)
        }

        fn begin(&self, chunk: &StageChunk<'_>) -> Result<State, Error> {
            self.0.begin(chunk)
        }

        fn points(
            &self,
            chunk: &StageChunk<'_>,
            points: &mut Arc<PointCloud>,
        ) -> Result<Part, Error> {
            self.0.points(chunk, points)
        }

        fn take(&self, chunk: &StageChunk<'_>, state: &mut State, part: Part) -> Result<(), Error> {
            self.0.take(chunk, state, part)?;
            let gathered = &state.gathered;
            if gathered.block.is_some() || !gathered.patches.is_empty() {
                self.1.store(true, Ordering::Relaxed);
            }
            Ok(())
        }

        fn end(&self, chunk: &StageChunk<'_>, state: State) -> Result<Made, Error> {
            self.0.end(chunk, state)
        }

        fn commit(&self, chunk: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
            self.0.commit(chunk, made)
        }

        fn merge(&self, chunk: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
            self.0.merge(chunk, made)
        }

        fn join(
            &self,
            run: &StageRun<'_>,
            sum: &mut Sum,
            chunk: &plan::Chunk,
            made: Option<Made>,
        ) -> Result<(), Error> {
            self.0.join(run, sum, chunk, made)
        }

        fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
            self.0.finish(run, sum)
        }

        fn result(&self, run: &StageRun<'_>, sum: Sum) -> Result<Option<StageResult>, Error> {
            self.0.result(run, sum)
        }
    }

    /// EN-27: the cells of a batch go into the raster of the run at once, and wait for
    /// the end of the chunk only where that can still fail alone, or in a loaded run,
    /// whose chunk is one batch.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn a_streaming_chunk_holds_no_cells() {
        use crate::engine::{Engine, Own, Settings};

        for (method, keep_going, gathers) in [
            ("count", false, false),
            ("count", true, true),
            ("z_mean", false, true),
        ] {
            let directory = Directory::new("early");
            planned(&raster(method, &directory.0.join("a.tif")), |plan| {
                let gathered = std::sync::atomic::AtomicBool::new(false);
                let engine = Engine::with(plan, |setup| {
                    let stage = Rasterize::new(setup, &mut Vec::new()).ok()??;
                    Some(Own::new(Watched(stage, &gathered)))
                });
                let pool = Pool::separate(std::num::NonZeroUsize::new(2).unwrap()).unwrap();
                let files = OutputFiles::new(false, None).unwrap();
                let mut settings = Settings::new(&pool, 1 << 30, &files);
                settings.keep_going = keep_going;
                let ended = engine.unwrap().run(settings);
                assert_eq!(ended.message, None);
                assert_eq!(gathered.into_inner(), gathers, "{method}, {keep_going}");
            });
        }
    }

    /// DM-24: points beside the declared box of their file count in cells beside the
    /// block of the chunk, which stay when its patches become one of the block.
    #[test]
    fn cells_beside_the_block_stay_with_the_chunk() {
        let of = |[xmin, ymin, xmax, ymax]: [f64; 4]| plan::Source {
            stem: "f".into(),
            bounds: BoundingBox::new(xmin, ymin, xmax, ymax).unwrap(),
        };
        let boxes = [[0.5, 0.5, 3.5, 3.5], [0.5, 0.5, 19.5, 19.5]];
        let chunks = plan::Chunks::new(boxes.map(of).into(), &plan::Cutting::default()).unwrap();
        let merged = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
        let cells = merged.of(&chunks.get(0).unwrap()).unwrap();
        let max = [("max".to_owned(), crate::raster::Merge::Max)];
        let layout = Layout::new(*merged.grid(), max).unwrap();
        let inside = cells.block().cells().next().unwrap();
        let beside = lasr_core::Cell { row: 1, col: 15 };
        assert!(!cells.block().contains(beside));
        let mut gathered = Gathered::default();
        for value in 0..200u16 {
            let mut patch = Patch::of_cells(&layout, vec![inside, beside]);
            for cell in [inside, beside] {
                let slot = patch.slot(cell).unwrap();
                patch.add(0, slot, value.into());
            }
            gathered.add(&layout, &cells, patch);
        }
        assert!(gathered.block.is_some());
        let store = Store::in_memory(layout);
        for patch in gathered.block.iter().chain(&gathered.patches) {
            store.merge(&cells, patch).unwrap();
        }
        let mut tile = vec![0.0; lasr_core::TILE_CELLS];
        assert!(
            store
                .read_tile(0, Tile { row: 0, col: 0 }, &mut tile)
                .unwrap()
        );
        for cell in [inside, beside] {
            let at = cell.row * lasr_core::TILE_SIZE + cell.col;
            assert_eq!(tile[at as usize], 199.0, "{cell:?}");
        }
    }
}
