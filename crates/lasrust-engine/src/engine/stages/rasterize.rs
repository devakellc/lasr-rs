//! `rasterize` (ST-8), and the rasters of the other stages that make their cells from
//! the points of a chunk or from another raster ([`Makes`]): one for the run, or one for each chunk, which a
//! VRT may show as one (IO-58).

use std::error::Error as StdError;
use std::fmt;
use std::io::BufWriter;
use std::path::{Component, Path};
use std::sync::Arc;

use lasrust_algo::spikefree::{Parameters, Surface};
use lasrust_algo::{Motion, StageFilter};
use lasrust_core::{Crs, Grid, PointCloud, ReadTiles};
use lasrust_io::Location;
use lasrust_io::geotiff::{GeoTiffPlan, VrtPlan};

use super::Making;
use super::Triangulation;
use super::crowns::{Crowns, Found, Numbered, Without, waiting_bytes};
use super::filtered::Filtered;
use super::interpolate::{Interpolated, Neighbours, Share, Unsure, Writer, Writes};
use super::raster_files::{
    AUX, Files, Merged, memory_of_store, not_written, of_grid, of_output, while_running, write_aux,
};
use super::spikefree::{self, Spikefree};
use super::words::{Nothing, Root};
use crate::describe::{Description, cells_around};
use crate::engine::{Ending, Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputError, OutputFiles, OutputPath};
use crate::pipeline::{ConnectKey, Operation, Pipeline};
use crate::plan;
use crate::printable;
use crate::raster::{
    Beyond, ChunkCells, Cloud, Complete, FileCells, Layout, Merge, MergedCells, Metrics, Moved,
    Patch, RasterWindow, Regions, Store,
};
use crate::reads::{self, ReadPlan};
use crate::result::StageResult;
use crate::runner::{Error, Pool};
use crate::trees::Finals;

/// The stage.
pub(super) struct Rasterize<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    index: usize,
    makes: Makes<'c>,
    crs: Option<Crs>,
    /// The buffer with which every cell without a value is sure to have none, when the
    /// `max_edge` of its triangles gives one (D359).
    enough: Option<f64>,
    /// The stage, where it says how many cells are not sure: it writes a raster of a
    /// triangulation, or one made of that, and no later stage one made of its own.
    says_unsure: Option<String>,
    keep_going: bool,
    /// The memory of the store of the run.
    limit: u64,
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
    /// What each thread of the run needs for a filter of cells or for walkers.
    of_thread: u64,
    /// The raster of the run, when it has a file or a `write_cog` takes it.
    merged: Option<Box<Merged>>,
    /// Of the values of a triangulation, which chunk writes which cell of it.
    neighbours: Option<Neighbours>,
    /// Of values of points: whether there are any in the run.
    nothing: Option<Nothing<'p>>,
    /// What the triangles were made of.
    root: Option<Root>,
    to: To,
}

/// What makes the cells: one variant for each kind of stage that writes
/// its raster as `rasterize` does.
enum Makes<'c> {
    /// `rasterize`: metrics, of the points that the filter has.
    Metrics(Metrics, Option<&'c StageFilter>),
    /// `rasterize` with `connect`: the values of a triangulation (ST-12), behind this
    /// motion.
    Triangles(Option<Motion>),
    /// `spikefree`.
    Surface(Spikefree<'c>),
    /// `focal` and `pit_fill`, from the raster that the stage takes.
    Filtered(Filtered),
    /// `region_growing` and `random_walker`: the numbers of trees (ST-32, ST-38).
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

    fn layout(&self, grid: Grid) -> Result<Layout, lasrust_core::Error> {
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
    /// To the file of the [raster of the run](Rasterize::merged).
    Run(Box<OfRun>),
    Chunks {
        cells: Box<FileCells>,
        /// The chunks around a chunk that read its points.
        neighbours: Option<Neighbours>,
        /// The files beside the rasters, by the places of the chunks.
        aux: Vec<Option<OutputPath>>,
        /// What the largest file takes to be written, as a plan.
        largest: Option<Box<GeoTiffPlan>>,
        vrt: Option<Box<Mosaic>>,
    },
}

/// The VRT that lists the files of the chunks.
struct Mosaic {
    path: OutputPath,
    /// The path from its directory to that of the files, with a `/` at the end unless
    /// they are one.
    dir: String,
}

/// The stage whose cells the raster of a stage has: the crowns have those of the raster in
/// which they grow (ST-32), those included that lie in the region of no chunk (D142, D356).
fn cells_of(pipeline: &Pipeline, stage: usize) -> usize {
    match pipeline.stages()[stage].operation() {
        Operation::RegionGrowing { .. } | Operation::RandomWalker { .. } => {
            let raster = pipeline.connection(stage, ConnectKey::Connect1);
            raster.unwrap_or(stage)
        }
        _ => stage,
    }
}

/// The size of the cells of the raster that a stage makes, and the window in which points
/// count for them; `None` for a stage that makes none.
fn cell_and_window(setup: &Setup<'_, '_>) -> Option<(f64, f64)> {
    let pipeline = setup.plan().pipeline();
    let res = setup.plan().cell(setup.index())?;
    Some(
        match pipeline.stages()[cells_of(pipeline, setup.index())].operation() {
            Operation::Rasterize { window, .. } => (res, *window),
            _ => (res, res),
        },
    )
}

/// The cells of the raster of the run that a stage makes, whatever makes it: the one
/// place that knows them, for its file, for its windows and for a `write_cog`.
fn cells_of_run(
    plan: &ReadPlan<'_>,
    stage: usize,
    (res, window): (f64, f64),
    moved: Option<Moved>,
) -> Result<MergedCells, lasrust_core::Error> {
    let independent = plan.pipeline().catalog().independent_files;
    let cells = MergedCells::behind(plan.chunks(), moved, res, window, independent)?;
    let stage = cells_of(plan.pipeline(), stage);
    let operation = plan.pipeline().stages()[stage].operation();
    // By the operation and not the number: with 0 cells beyond, the region of a filter is
    // still the whole block.
    match cells_around(operation, res) {
        Some(_) => cells.reaching(plan.cells_beyond(stage), plan.chunks()),
        None => Ok(cells),
    }
}

/// The cells of the raster of the run that the stage of `setup` makes, for another that
/// takes it; `None` when it makes none.
pub(super) fn raster_of_run(setup: &Setup<'_, '_>) -> Result<Option<MergedCells>, Refusal> {
    let Some(cell) = cell_and_window(setup) else {
        return Ok(None);
    };
    let moved = moved_before(setup)?;
    Ok(Some(cells_of_run(
        setup.plan(),
        setup.index(),
        cell,
        moved,
    )?))
}

/// The file of the run.
struct OfRun {
    file: GeoTiffPlan,
    path: OutputPath,
    aux: Option<OutputPath>,
}

type Refusal = Box<dyn StdError + Send + Sync>;

impl<'p, 'c> Rasterize<'p, 'c> {
    /// `None` for a stage that writes nothing, and whose raster no later stage takes.
    pub(super) fn new(
        setup: &Setup<'p, 'c>,
        making: &mut Making<'_>,
    ) -> Result<Option<Self>, Refusal> {
        let root = Root::of(setup, making);
        let warnings = &mut making.warnings;
        let (plan, index, stage) = (setup.plan(), setup.index(), setup.stage());
        let at_end = plan.pipeline().taken_at_end(index);
        if stage.output().is_none() && !setup.is_taken() && at_end.is_none() {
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
        let filtered = Filtered::new(setup)?;
        let crowns = Crowns::new(setup, warnings)?;
        let Some((res, window)) = cell_and_window(setup) else {
            return Ok(None);
        };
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
            Operation::RasterizeTriangulation { .. } => Makes::Triangles(setup.moved().cloned()),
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
        let of_run = || cells_of_run(plan, index, (res, window), moved.clone());
        let independent = plan.pipeline().catalog().independent_files;
        let windows = match setup.is_taken() {
            true => {
                let windows = of_run()?;
                windows.window_grid()?;
                Some(windows)
            }
            false => None,
        };
        // What a surface or a triangulation has between files goes by the points that its
        // chunk has, and is not in the raster of the run either (D354, D357). The window of
        // a file that is run alone has no cell beyond its region (D442).
        let beyond = match &makes {
            Makes::Surface(_) => Some(Beyond::Points),
            Makes::Triangles(_) => Some(Beyond::Nothing),
            Makes::Metrics(..) | Makes::Filtered(_) | Makes::Crowns(_) => None,
        };
        let regions = match (&windows, beyond) {
            (Some(windows), Some(beyond))
                if !chunks.by_query() && !independent && moved.is_none() =>
            {
                Some(Regions::new(windows, chunks, beyond)?)
            }
            _ => None,
        };
        let [working, of_thread] = match &makes {
            Makes::Filtered(filtered) => filtered.memory(chunks, &of_run()?)?,
            Makes::Crowns(crowns) => crowns.memory(chunks, &of_run()?)?,
            _ => [0; 2],
        };
        let own = plan.outputs().of_run(index);
        // Without a file of its own it spills beside that of whoever takes it.
        let beside = own.or_else(|| plan.outputs().of_run(at_end?));
        let merged = beside.map(|path| -> Result<_, Refusal> {
            let cells = of_run()?;
            let layout = makes.layout(*cells.grid())?;
            let layout = layout.of_queries(cells.tells_queries());
            Ok(Box::new(Merged::new(cells, layout, path.clone())))
        });
        let merged = merged.transpose()?;
        let to = if stage.output().is_none() {
            To::Nothing
        } else if let (Some(path), Some(merged)) = (own, &merged) {
            let file = planned(path, merged.cells.grid())?;
            let aux = file.aux_xml().map(|_| {
                let mut claims = plan.claims();
                claims.claim_beside(&owner, path, AUX)
            });
            To::Run(Box::new(OfRun {
                file,
                path: path.clone(),
                aux: aux.transpose().map_err(|error| error.of_owner())?,
            }))
        } else {
            let cells = FileCells::new(chunks.buffer(), res, window).behind(moved.clone());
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
                    return Ok(Box::new(vrt));
                }
                let shown = vrt_of(path, listed.iter().map(|(g, _)| g), &makes, crs.as_ref())?;
                // GDAL would read the VRT itself so as well.
                shown.check_name(path.name())?;
                for (_, file) in &listed {
                    shown.check_name(&vrt.name_of(file)?)?;
                }
                warnings.extend(shown.warnings().iter().map(ToString::to_string));
                Ok(Box::new(vrt))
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
        // One chunk has each cell, by the regions. Behind a matrix there is one alone.
        // With `independent_files` only the pieces of a file are among each other: what a
        // file has is sure, with a value or without, and other files may have one where
        // this has none, so that the ranks decide between them (DM-32).
        let shares = match &makes {
            Makes::Triangles(_) => true,
            Makes::Filtered(filtered) => filtered.is_of_triangles(),
            _ => false,
        };
        let is_shared = shares && moved.is_none() && merged.is_some();
        let neighbours = is_shared
            .then(|| {
                let writes = |place| plan.gets_to(place, index);
                match independent {
                    true => Neighbours::of_trees(chunks, true, writes),
                    false => Neighbours::new(chunks, writes),
                }
            })
            .flatten();
        let maker = plan.pipeline().maker(index);
        let is_of_triangles = matches!(
            plan.pipeline().stages()[maker].operation(),
            Operation::RasterizeTriangulation { .. }
        );
        // A `write_cog` writes the raster as it is, and leaves the word to its maker.
        let is_written = stage.output().is_some() || at_end.is_some();
        let is_last = is_written && !plan.pipeline().is_written_later(index);
        let says = is_of_triangles && is_last;
        // The corners of a triangle over the centre of a cell lie within `max_edge` of it, and
        // the centre less than a cell from the core. A filter reaches over more cells; behind
        // stages that judge points no buffer says it, and behind a matrix no such number.
        let enough = match (&makes, plan.cell(index)) {
            (Makes::Triangles(_), Some(res)) if moved.is_none() => plan
                .pipeline()
                .connection(maker, ConnectKey::Connect)
                .and_then(|made| match plan.pipeline().stages()[made].operation() {
                    Operation::Triangulate { max_edge, .. }
                        if *max_edge > 0.0 && plan.judged(made) == 0.0 =>
                    {
                        Some(reads::rounded_up(max_edge + res.hypot(res)))
                    }
                    _ => None,
                }),
            _ => None,
        };
        let is_of_points = matches!(makes, Makes::Metrics(..) | Makes::Surface(_));
        let nothing = is_of_points.then(|| Nothing::new(setup));
        making
            .seen
            .extend(nothing.iter().map(|nothing| (index, nothing.seen())));
        Ok(Some(Self {
            plan,
            index,
            nothing,
            root,
            makes,
            enough,
            says_unsure: says.then(|| setup.name().to_string()),
            crs,
            keep_going: false,
            limit: 0,
            goes_by_sources: moved.is_none(),
            windows,
            regions,
            working,
            of_thread,
            neighbours,
            merged,
            to,
        }))
    }

    /// The cells of a chunk in the raster of the run; `None` when there is none.
    fn cells(&self, chunk: &plan::Chunk) -> Result<Option<ChunkCells>, Error> {
        let merged = self.merged.as_ref();
        let cells = merged.map(|merged| merged.cells.of(chunk)).transpose();
        let cells = cells.map_err(of_grid)?;
        Ok(cells.map(|cells| match &self.makes {
            Makes::Metrics(metrics, _) if metrics.streams() => {
                let takes = |place| self.plan.gets_to(place, self.index);
                cells.counted_once(self.plan.chunks(), chunk, takes)
            }
            _ => cells,
        }))
    }

    /// The cells of a chunk in its file; `None` for one that has none (EN-46).
    fn cells_of_file(&self, chunk: &plan::Chunk) -> Result<Option<ChunkCells>, Error> {
        match &self.to {
            To::Chunks {
                cells, neighbours, ..
            } => {
                let chunks = self.plan.chunks();
                // An aligned region is no more than a cell larger on each side.
                let by = chunks.buffer().width() + 4.0 * cells.resolution();
                let others = neighbours.as_ref().map(|all| all.around(chunk, chunks, by));
                let others = others.transpose()?.unwrap_or_default();
                cells.of(chunk, &others).map_err(of_grid)
            }
            _ => Ok(None),
        }
    }

    fn layout(&self, cells: &ChunkCells) -> Result<Layout, Error> {
        let layout = self.makes.layout(*cells.grid());
        layout.map_err(|error| Error::Stage(Box::new(error)))
    }

    /// What points give to these cells; `spare` is what a chunk of others may use besides.
    fn patches(
        &self,
        cells: &ChunkCells,
        points: &PointCloud,
        values: &Values<'_>,
        regions: Option<&Regions>,
        (spare, check): (u64, &(dyn Fn() -> Result<(), Error> + Sync)),
    ) -> Result<Vec<Patch>, Error> {
        let layout = &self.layout(cells)?;
        let (metrics, filter) = match values {
            Values::Metrics(metrics, filter) => (metrics, *filter),
            Values::Surface(surface) => {
                let (patch, has_value) = spikefree::patch(surface, layout, cells, regions);
                if let (true, Some(nothing)) = (has_value, &self.nothing) {
                    nothing.has_value();
                }
                return Ok(vec![patch]);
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
            return Ok(cloud.streamed());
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
        let (Some(all), Some(merged)) = (&self.neighbours, &self.merged) else {
            return Ok(Vec::new());
        };
        all.of(chunk, self.plan.chunks(), &merged.cells, beside)
    }

    /// What the triangulation of a chunk gives to the cells that it writes, and to the
    /// window for later stages.
    fn interpolated(&self, chunk: &StageChunk<'_>, moved: Option<&Motion>) -> Result<Part, Error> {
        let made: &Triangulation = chunk.connected(ConnectKey::Connect)?;
        let check = || chunk.runner().check();
        let mut part = Part::default();
        let of = |cells: ChunkCells, others: &[Writer]| -> Result<_, Error> {
            let writer = Writer::new(cells, chunk.plan(), false);
            let writes = Writes::new(&writer, others, moved);
            let cells = writer.cells();
            let block = cells.block();
            let of =
                Interpolated::new(made, cells.grid(), block, |cell| writes.share(cell), check)?;
            let unsure = of.unsure();
            let layout = self.layout(cells)?;
            let patch = Patch::of_values(&layout, block.clone(), of.values);
            Ok((vec![patch], unsure))
        };
        if let Some(cells) = self.cells_of_file(chunk.plan())? {
            (part.of_file, part.unsure) = of(cells, &[])?;
        }
        if let Some(cells) = self.cells(chunk.plan())? {
            let others = self.others(chunk.plan(), None)?;
            // The cells of the run count once, with files of the chunks or without.
            (part.patches, part.unsure) = of(cells, &others)?;
        }
        if let Some(windows) = &self.windows {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let block = cells.block();
            let is_in = self.regions.as_ref().map(|regions| regions.of(block));
            let across = block.cols.len();
            let is_in = |cell: lasrust_core::Cell| {
                let at = (cell.row - block.rows.start) as usize * across;
                let at = at + (cell.col - block.cols.start) as usize;
                match is_in.as_ref().is_none_or(|is_in| is_in[at]) {
                    true => Share::Writes,
                    false => Share::Nothing,
                }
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
        state: &State,
    ) -> Result<Part, Error> {
        let raster = chunk.connected_raster(ConnectKey::Connect)?;
        let image = filtered.of(raster, &|job| chunk.runner().compute(job))?;
        let sure = filtered.is_of_triangles().then(|| filtered.sure(raster));
        let mut part = Part::default();
        let of = |cells: &ChunkCells, others: &[Writer]| -> Result<_, Error> {
            let layout = self.layout(cells)?;
            let Some(sure) = &sure else {
                let patch = image.patch(raster, &layout, cells, &|_| true);
                return Ok((vec![patch], Unsure::default()));
            };
            // One chunk has each cell, and says whether it is sure. The others give what
            // they are sure of.
            let writer = Writer::new(cells.clone(), chunk.plan(), true);
            let writes = Writes::new(&writer, others, None);
            let gives = |cell| match writes.share(cell) {
                Share::Writes => true,
                Share::IfSure => {
                    let [x, y] = cells.grid().centre(cell);
                    raster.cell(x, y).is_some_and(|cell| sure.has(cell))
                }
                Share::Nothing => false,
            };
            let patch = image.patch(raster, &layout, cells, &gives);
            let unsure = match self.says_unsure {
                Some(_) => image.unsure(raster, sure, cells, &|cell| writes.has(cell)),
                None => Unsure::default(),
            };
            Ok((vec![patch], unsure))
        };
        if let Some((cells, _)) = &state.file {
            (part.of_file, part.unsure) = of(cells, &[])?;
        }
        if let Some(cells) = &state.cells {
            let others = self.others(chunk.plan(), Some(filtered.beside()))?;
            // The cells of the run count once, with files of the chunks or without.
            (part.patches, part.unsure) = of(cells, &others)?;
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

    /// Writes a raster, and the file beside it, under their temporary names.
    fn write(
        &self,
        file: &GeoTiffPlan,
        cells: &dyn ReadTiles,
        (path, aux): (&OutputPath, Option<&OutputPath>),
        (files, pool): (&OutputFiles, &Pool),
        at_once: usize,
        check: &(dyn Fn() -> Result<(), Error> + Sync),
    ) -> Result<(Files, u64), Error> {
        let raster = files.create(path).map_err(of_output)?;
        let (raster, summary) = while_running(cells, check, |cells| {
            file.write(cells, pool.own(), at_once, raster)
        })?;
        let aux = write_aux(files, aux, file.aux_xml())?;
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
            let at_once = file.within(2 * run.pool().threads().get(), run.spare());
            let (mut files, _) = self.write(&file, &cells, to, of, at_once, &|| run.check())?;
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
}

/// How stages have moved the points that come to the stage.
pub(super) fn moved_before(setup: &Setup<'_, '_>) -> Result<Option<Moved>, Refusal> {
    let Some(motion) = setup.moved() else {
        return Ok(None);
    };
    let sources = setup.plan().catalog().sources().iter();
    let heights = sources.map(|source| source.z());
    let all = heights.reduce(|a, b| {
        let ([a0, a1], [b0, b1]) = (a?, b?);
        Some([a0.min(b0), a1.max(b1)])
    });
    let heights = match all.flatten() {
        None if motion.tilts() => {
            return Err(
                "the heights of the sources are not known before the run, so nor is the \
                        place of a raster behind a matrix that tilts them"
                    .into(),
            );
        }
        heights => heights.unwrap_or_default(),
    };
    let pipeline = setup.plan().pipeline();
    let times = (0..setup.index()).filter(|&before| setup.plan().moves().by(before).is_some());
    let mut step = 0.0_f64;
    for chunk in setup.plan().chunks().iter() {
        if setup.plan().reads(&chunk) {
            let read = setup.plan().chunk_schema(&chunk)?;
            // Behind matrices alone the steps stay what they are.
            let schemas = reads::schemas(pipeline, setup.plan().moves(), read.schema.schema());
            let [x, y, _] = schemas[setup.index()].coordinates();
            step = step.max(x.scale()).max(y.scale());
        }
    }
    Ok(Some(Moved::new(
        motion.clone(),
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
) -> Result<GeoTiffPlan, lasrust_io::Error> {
    let location = Location::local(path.name());
    GeoTiffPlan::new(&location, grid, makes.names().iter().cloned(), crs)
}

fn vrt_of<'a>(
    path: &OutputPath,
    grids: impl IntoIterator<Item = &'a Grid, IntoIter: Clone>,
    makes: &Makes<'_>,
    crs: Option<&Crs>,
) -> Result<VrtPlan, lasrust_io::Error> {
    let location = Location::local(path.name());
    VrtPlan::new(&location, grids, makes.names().iter().cloned(), crs)
}

impl Mosaic {
    /// Its files are beside the name that the user gave. GDAL looks for them from where
    /// that name leads when it is a link, and any program does from the VRT itself.
    fn new(path: &OutputPath) -> Result<Self, Refusal> {
        let given = path.place();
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
    /// Those for the raster of the run.
    cells: Option<ChunkCells>,
    gathered: Gathered,
    /// The raster of the chunk, where it has a file.
    file: Option<(ChunkCells, Store)>,
    /// For later stages.
    window: Option<RasterWindow>,
    /// Whether points came.
    has_points: bool,
    unsure: Unsure,
}

/// What the points of a call give.
#[derive(Default)]
pub(super) struct Part {
    /// For the raster of the run.
    patches: Vec<Patch>,
    of_file: Vec<Patch>,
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
        self.limit = memory_of_store(self.plan, run);
        self.keep_going = run.keep_going;
    }

    fn needs(&self, threads: usize) -> Needs {
        let merged = self.merged.as_ref();
        let run = merged.map_or(0, |merged| merged.layout.memory(self.limit));
        let needs = match &self.to {
            To::Nothing | To::Run(_) => Needs {
                run,
                ..Needs::default()
            },
            To::Chunks { largest, vrt, .. } => Needs {
                // The names of the files that wait for the VRT, or for the numbers of
                // trees.
                run: run
                    + match vrt.is_some() || matches!(self.makes, Makes::Crowns(_)) {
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
            run: needs.run + self.of_thread.saturating_mul(threads as u64),
            ..needs
        }
    }

    fn numbers(&self) -> Option<ConnectKey> {
        matches!(self.makes, Makes::Crowns(_)).then_some(ConnectKey::Connect2)
    }

    fn ending(&self, threads: usize, spare: u64) -> Ending {
        let merged = self.merged.as_ref();
        Ending {
            memory: match &self.to {
                To::Run(of_run) => {
                    let at_once = of_run.file.within(2 * threads, spare);
                    of_run.file.memory(at_once)
                }
                // One after the other, those that waited for the numbers of trees.
                To::Chunks { largest, .. } if matches!(self.makes, Makes::Crowns(_)) => {
                    let largest = largest.as_ref();
                    largest.map_or(0, |file| file.memory(file.within(2 * threads, spare)))
                }
                _ => 0,
            },
            scratch: match (&self.to, &self.makes) {
                // The cells of all files wait there for the numbers of trees.
                (To::Chunks { cells, .. }, Makes::Crowns(_)) => {
                    let grids = self.plan.chunks().iter().filter_map(|chunk| {
                        self.plan.outputs().of(self.index, chunk.place())?;
                        cells.grid(&chunk).ok()?
                    });
                    grids.map(|grid| waiting_bytes(&grid)).sum()
                }
                _ => merged.map_or(0, |merged| merged.scratch(self.limit)),
            },
        }
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let limit = self.limit;
        let merged = self.merged.as_mut();
        merged.map_or(Ok(()), |merged| merged.prepare(files, limit))?;
        if let (To::Chunks { .. }, Makes::Crowns(crowns)) = (&self.to, &mut self.makes) {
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
        let file = self.cells_of_file(chunk.plan())?.map(|cells| {
            let store = Store::in_memory(self.layout(&cells)?);
            Ok::<_, Error>((cells, store))
        });
        Ok(State {
            cells,
            gathered: Gathered::default(),
            file: file.transpose()?,
            window: None,
            has_points: false,
            unsure: Unsure::default(),
        })
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Part, Error> {
        if self.goes_by_sources && chunk.keeps_places() && points.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        if let Some(nothing) = &self.nothing {
            let is_value = matches!(self.makes, Makes::Metrics(..));
            nothing.points(&self.plan.pipeline().stages()[self.index], points, is_value);
        }
        let check = || chunk.runner().check();
        let spare = chunk.spare();
        let cells = self.cells(chunk.plan())?;
        let cells_of_file = self.cells_of_file(chunk.plan())?;
        if cells.is_none() && cells_of_file.is_none() && self.windows.is_none() {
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
        let patches =
            |cells: &ChunkCells| self.patches(cells, points, &values, None, (spare, &check));
        let of_file = cells_of_file.map(|cells| patches(&cells));
        let patches = cells.map(|cells| patches(&cells));
        let window = self.windows.as_ref().map(|windows| -> Result<_, Error> {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let patches = self.patches(
                &cells,
                points,
                &values,
                self.regions.as_ref(),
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
            of_file: of_file.transpose()?.unwrap_or_default(),
            window: window.transpose()?,
            unsure: Unsure::default(),
        })
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut State, part: Part) -> Result<(), Error> {
        let Part {
            patches,
            of_file,
            window,
            unsure,
        } = part;
        state.has_points = true;
        state.unsure = state.unsure + unsure;
        // Its points came in one call: the run is loaded.
        state.window = window.or(state.window.take());
        if let (Some(merged), Some(cells)) = (&self.merged, &state.cells) {
            for patch in patches {
                match self.merges_early() {
                    true => merged.add(cells, &patch)?,
                    false => state.gathered.add(&merged.layout, cells, patch),
                }
            }
        }
        if let Some((cells, store)) = &state.file {
            for patch in of_file {
                let merged = store.merge(cells, &patch);
                merged.map_err(|error| Error::Stage(Box::new(error)))?;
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
            let part = self.filtered(filtered, chunk, &state)?;
            self.take(chunk, &mut state, part)?;
        }
        let mut found = None;
        // Those of its file, which the raster of the run has too when there are both.
        let written = state.file.as_ref().map(|(cells, _)| cells);
        let written = written.or(state.cells.as_ref()).cloned();
        if let (Makes::Crowns(crowns), true) =
            (&self.makes, written.is_some() || self.windows.is_some())
        {
            let grown = crowns.grown(chunk)?;
            let made = found.insert(grown.found());
            let mut part = Part::default();
            if let Some((cells, _)) = &state.file {
                let (patch, shown) = grown.patch(chunk, &self.layout(cells)?, cells)?;
                made.shown = shown;
                part.of_file.push(patch);
            }
            if let Some(cells) = &state.cells {
                let (patch, shown) = grown.patch(chunk, &self.layout(cells)?, cells)?;
                made.shown.extend(shown);
                part.patches.push(patch);
            }
            self.take(chunk, &mut state, part)?;
            if let Some(windows) = &self.windows {
                let written = match written {
                    Some(cells) => cells,
                    None => windows.of(chunk.plan()).map_err(of_grid)?,
                };
                let around = windows.around(chunk.plan()).map_err(of_grid)?;
                let patch = grown.window(&self.layout(&around)?, &around, &written)?;
                state.window = Some(self.window(windows, chunk.plan(), vec![patch])?);
            }
        }
        let State {
            cells,
            gathered,
            file,
            window,
            has_points: _,
            unsure,
        } = state;
        if let Some(windows) = &self.windows {
            // Also of a chunk without points.
            let window = window.map_or_else(|| self.window(windows, chunk.plan(), vec![]), Ok);
            chunk.give(window?)?;
        }
        let made = Made {
            gathered: cells.map(|cells| (cells, gathered)),
            unsure,
            ..Made::default()
        };
        let To::Chunks { aux, vrt, .. } = &self.to else {
            return Ok(Made {
                crowns: found,
                ..made
            });
        };
        // Also of a chunk without points (EN-46).
        let (Some((_, store)), Some(path)) = (file, chunk.output()) else {
            return Ok(made);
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
        let at_once = 2 * runner.pool().threads().get();
        let (mut files, _) = self.write(&file, &store, (path, aux), to, at_once, &check)?;
        if vrt.is_some() {
            files.close()?;
        }
        Ok(Made {
            files: Some(files),
            ..made
        })
    }

    fn commit(&self, chunk: &StageChunk<'_>, made: &mut Made) -> Result<(), Error> {
        if matches!(self.to, To::Chunks { vrt: Some(_), .. }) {
            // The files of a VRT get their names with it.
            return Ok(());
        }
        if let Some(files) = made.files.take() {
            let (name, warnings) = files.commit(self.plan)?;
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
        if let (Some(merged), Some((cells, gathered))) = (&self.merged, made.gathered.take()) {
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
        if let Some(nothing) = &self.nothing {
            nothing.ended(made.is_some());
        }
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
        let larger = self.plan.chunks().larger_buffer();
        // Where the whole run has nothing no buffer finds more (D455).
        let can_change = !self.root.as_ref().is_some_and(Root::is_nothing);
        let says = self.says_unsure.as_ref().filter(|_| can_change);
        let warning = says.and_then(|stage| sum.unsure.warning(stage, larger, self.enough));
        if let Some(warning) = warning {
            run.warn(warning);
        }
        if let Some(nothing) = &self.nothing {
            nothing.warn(run);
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
        let of_run = match &self.to {
            To::Nothing => return Ok(()),
            To::Run(of_run) => of_run,
            To::Chunks { cells, vrt, .. } => {
                return vrt
                    .as_ref()
                    .map_or(Ok(()), |vrt| self.write_vrt(vrt, cells, run, sum));
            }
        };
        let Some(raster) = self.raster(sum) else {
            if sum.failed > 0 {
                run.warn(not_written(&of_run.path, sum.failed));
            }
            return Ok(());
        };
        let to = (&of_run.path, of_run.aux.as_ref());
        let check = || run.check();
        let numbered;
        let cells: &dyn ReadTiles = match &numbers {
            Some(numbers) => {
                numbered = Numbered {
                    cells: raster,
                    numbers,
                };
                &numbered
            }
            None => raster,
        };
        let at_once = 2 * run.pool().threads().get();
        let at_once = of_run.file.within(at_once, run.spare());
        let by = (run.files(), run.pool());
        let (files, _) = self.write(&of_run.file, cells, to, by, at_once, &check)?;
        sum.files = Some(files);
        Ok(())
    }

    fn raster(&self, sum: &Sum) -> Option<&dyn ReadTiles> {
        let merged = self.merged.as_ref()?;
        let store = merged.whole(self.plan, sum.chunks, sum.failed)?;
        Some(store)
    }

    fn result(&self, run: &StageRun<'_>, mut sum: Sum) -> Result<Option<StageResult>, Error> {
        if matches!(self.to, To::Nothing) {
            return Ok(None);
        }
        let listed = std::mem::take(&mut sum.listed);
        let listed: Vec<_> = listed.into_iter().map(|(_, files)| files).collect();
        let commit = |files: Files| -> Result<_, Error> {
            let (name, warnings) = files.commit(self.plan)?;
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
            Makes::Crowns(crowns) => crowns.result(sum.names),
        }))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use lasrust_core::BoundingBox;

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
        let location = Location::local("a.tif");
        let plan = GeoTiffPlan::new(&location, &grid, ["max".to_owned()], None).unwrap();
        assert!(grid.tile_cols() > 3);
        let written = while_running(&store, &check, |cells| {
            plan.write(cells, None, 2, std::io::Cursor::new(Vec::new()))
        });
        assert!(matches!(written, Err(Error::Interrupted(_))));
        assert_eq!(asked.load(Ordering::Relaxed), 3);
    }

    /// Calls `check` with the plan of a pipeline over the two tiles that share an edge,
    /// with these stages behind its reader.
    pub fn planned(stages: &serde_json::Value, check: impl FnOnce(&ReadPlan<'_>)) {
        planned_by(&serde_json::json!({}), 0.0, stages, check);
    }

    /// The same with these queries of the reader and this buffer.
    fn planned_by(
        queries: &serde_json::Value,
        buffer: f64,
        stages: &serde_json::Value,
        check: impl FnOnce(&ReadPlan<'_>),
    ) {
        use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
        use serde_json::json;

        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let files = ["west", "east"].map(|name| format!("{root}/edges/tiles/{name}.las"));
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": files, "buffer": buffer}),
            queries.clone(),
        ];
        all[1]["algoname"] = json!("reader");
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
    pub struct Directory(pub std::path::PathBuf);

    impl Directory {
        pub fn new(name: &str) -> Self {
            let name = format!("lasrust-rasterize-{name}-{}", std::process::id());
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
                std::io::Write::write_all(&mut raster, b"new").unwrap();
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

    /// DM-32: the store of a raster of queries with a buffer has room for who wrote each
    /// cell, in memory and in a scratch file, and that of other rasters takes none.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn the_store_of_queries_knows_that_it_is_one() {
        let output = std::env::temp_dir().join("a.tif");
        let mut catalog = None;
        planned(&raster("max", &output), |plan| {
            catalog = Some(*plan.chunks().catalog());
        });
        let b = catalog.unwrap();
        let [x, y] = [(b.xmin() + b.xmax()) / 2.0, (b.ymin() + b.ymax()) / 2.0];
        let two = serde_json::json!({"xmin": [b.xmin(), x], "xmax": [x, b.xmax()],
            "ymin": [b.ymin(), y], "ymax": [y, b.ymax()]});
        let one = serde_json::json!({"xmin": [b.xmin()], "xmax": [x],
            "ymin": [b.ymin()], "ymax": [y]});
        for (queries, buffer, columns) in [(&two, 5.0, 2), (&two, 0.0, 1), (&one, 5.0, 1)] {
            planned_by(queries, buffer, &raster("max", &output), |plan| {
                let setup = Setup::of(plan, 1);
                let stage = Rasterize::new(&setup, &mut Making::default())
                    .unwrap()
                    .unwrap();
                let merged = stage.merged.as_ref().unwrap();
                let layout =
                    Layout::new(*merged.layout.grid(), [("max", crate::raster::Merge::Max)]);
                let plain = layout.unwrap().bytes();
                assert_eq!(merged.layout.bytes(), columns * plain, "{queries} {buffer}");
            });
        }
    }

    /// EN-17 and EN-23: a plan takes for the store of a raster what the run takes for it.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn a_plan_counts_the_store_of_a_raster_as_the_run_does() {
        let output = std::env::temp_dir().join("a.tif");
        let run = RunKind {
            budget: 1 << 30,
            keep_going: false,
        };
        let of = |res: f64| {
            let mut stages = raster("max", &output);
            stages[0]["res"] = res.into();
            stages[0]["window"] = res.into();
            let mut found = [0; 2];
            planned(&stages, |plan| {
                let setup = Setup::of(plan, 1);
                let mut stage = Rasterize::new(&setup, &mut Making::default())
                    .unwrap()
                    .unwrap();
                stage.told(run);
                let outlook = crate::engine::Outlook::new(plan, run, 4).unwrap();
                found = [stage.needs(4).run, outlook.chunk_memory];
            });
            found
        };
        let ([coarse, before], [fine, after]) = (of(5.0), of(0.02));
        assert!(fine > 8 << 20, "{fine}");
        assert_eq!(before - after, fine - coarse);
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
                let setup = Setup::of(plan, 1);
                let mut stage = Rasterize::new(&setup, &mut Making::default())
                    .unwrap()
                    .unwrap();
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
                    To::Run(_) => {
                        let merged = stage.merged.as_ref().unwrap();
                        assert_eq!(needs.run, merged.layout.bytes());
                    }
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
                    let stage = Rasterize::new(setup, &mut Making::default()).ok()??;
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

    /// EN-23: the end of a run works in the memory that the chunks leave. Without any it
    /// holds one tile at a time, and each is in the file before the next is read; a run is
    /// asked whether it goes on before each. The questions and the writes are counted, and no
    /// length of a file is looked at: a system may tell it late, and scratch files have names
    /// on Windows, beside the raster.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn a_raster_is_written_in_the_memory_that_is_left() {
        use serde_json::json;

        use crate::engine::{Engine, Settings};
        use crate::output::WRITES;

        // Of 3 by 2 tiles, fewer than four threads take at once, all with values.
        const TILES: usize = 6;
        for (budget, is_cog) in [(1, false), (1, true), (1 << 32, false), (1 << 32, true)] {
            let directory = Directory::new("memory-left");
            let output = directory.0.join("a.tif");
            let raster = |output: &Path| {
                json!({"algoname": "rasterize", "res": 0.15, "window": 2, "method": "max",
                    "uid": "r", "output": output})
            };
            let stages = match is_cog {
                true => json!([raster(Path::new("")),
                    {"algoname": "write_cog", "connect": "r", "output": output}]),
                false => json!([raster(&output)]),
            };
            planned(&stages, |plan| {
                let grid = *raster_of_run(&Setup::of(plan, 1)).unwrap().unwrap().grid();
                assert_eq!([grid.tile_cols(), grid.tile_rows()], [3, 2]);
                let pool = Pool::separate(std::num::NonZeroUsize::new(4).unwrap()).unwrap();
                let files = OutputFiles::new(false, None).unwrap();
                // The writes before each question, once the file has its beginning. This
                // thread ends the run, and asks and writes by itself then.
                let (thread, before) = (std::thread::current().id(), WRITES.get());
                let questions = Mutex::new(Vec::new());
                let look = || {
                    if std::thread::current().id() == thread && WRITES.get() > before {
                        questions.lock().unwrap().push(WRITES.get());
                    }
                    None
                };
                let mut settings = Settings::new(&pool, budget, &files);
                settings.interrupted = &look;
                let ended = Engine::new(plan).unwrap().run(settings);
                assert_eq!(ended.message, None);
                let questions = questions.into_inner().unwrap();
                let of_tiles = &questions[..TILES];
                let has_one_at_once = of_tiles.windows(2).all(|pair| pair[0] < pair[1]);
                assert_eq!(has_one_at_once, budget == 1, "cog {is_cog}: {questions:?}");
                // The last one is in the file before the run is asked again.
                if budget == 1 {
                    assert!(of_tiles[TILES - 1] < questions[TILES], "{questions:?}");
                }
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
        let beside = lasrust_core::Cell { row: 1, col: 15 };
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
        let mut tile = vec![0.0; lasrust_core::TILE_CELLS];
        assert!(
            store
                .read_tile(0, lasrust_core::Tile { row: 0, col: 0 }, &mut tile)
                .unwrap()
        );
        for cell in [inside, beside] {
            let at = cell.row * lasrust_core::TILE_SIZE + cell.col;
            assert_eq!(tile[at as usize], 199.0, "{cell:?}");
        }
    }
}
