//! `rasterize` (ST-8), and the rasters of the other stages that make their cells from
//! the points of a chunk or from another raster ([`Makes`]): one for the run, or one for each chunk, which a
//! VRT may show as one (IO-58).

use std::error::Error as StdError;
use std::io::{self, BufWriter};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use lasr_algo::StageFilter;
use lasr_algo::spikefree::{Parameters, Surface};
use lasr_core::{Crs, Grid, PointCloud, ReadTiles, Tile};
use lasr_io::Location;
use lasr_io::geotiff::{GeoTiffPlan, VrtPlan, remove_beside};

use super::filtered::Filtered;
use super::spikefree::{self, Spikefree};
use crate::describe::Description;
use crate::engine::{Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::pipeline::Operation;
use crate::plan;
use crate::printable;
use crate::raster::{
    ChunkCells, Cloud, FileCells, Layout, Merge, MergedCells, Metrics, Moved, Patch, RasterWindow,
    Store, store_memory,
};
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::{Error, Pool};

/// What a file name gets for the CRS that the raster does not hold (IO-56).
const AUX: &str = ".aux.xml";

/// The stage.
pub(super) struct Rasterize<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    makes: Makes<'c>,
    crs: Option<Crs>,
    keep_going: bool,
    /// The memory of the store of the run.
    limit: u64,
    threads: usize,
    /// Whether the cells go by the coordinates of the sources (DM-29): not behind a
    /// matrix.
    goes_by_sources: bool,
    /// The windows of the chunks, when a later stage takes the raster.
    windows: Option<MergedCells>,
    /// What a filter of cells needs for a chunk beside what goes by its area.
    working: u64,
    to: To,
}

/// What makes the cells: one variant for each kind of stage that writes
/// its raster as `rasterize` does.
enum Makes<'c> {
    /// `rasterize`: metrics, of the points that the filter has.
    Metrics(Metrics, Option<&'c StageFilter>),
    /// `spikefree`.
    Surface(Spikefree<'c>),
    /// `focal` and `pit_fill`, from the raster that the stage takes.
    Filtered(Filtered),
}

impl Makes<'_> {
    /// The names of the bands.
    fn names(&self) -> &[String] {
        match self {
            Self::Metrics(metrics, _) => metrics.names(),
            // lasR gives its band no name.
            Self::Surface(_) => {
                static ONE: [String; 1] = [String::new()];
                &ONE
            }
            Self::Filtered(filtered) => filtered.names(),
        }
    }

    fn layout(&self, grid: Grid) -> Result<Layout, lasr_core::Error> {
        match self {
            Self::Metrics(metrics, _) => metrics.layout(grid),
            Self::Surface(_) | Self::Filtered(_) => {
                let bands = self.names().iter().cloned();
                Layout::new(grid, bands.map(|name| (name, Merge::First)))
            }
        }
    }

    /// How far around a cell its value goes by the points, beyond the window of
    /// `rasterize`.
    fn reach(&self) -> f64 {
        match self {
            Self::Metrics(..) => 0.0,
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
        let window = match stage.operation() {
            Operation::Rasterize { window, .. } => Some(*window),
            _ => None,
        };
        let filtered = Filtered::new(setup, crs.as_ref())?;
        let res = match (stage.operation(), &filtered) {
            (Operation::Rasterize { res, .. } | Operation::Spikefree { res, .. }, _) => *res,
            (_, Some(filtered)) => filtered.res(),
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
                Makes::Surface(Spikefree::new(setup, parameters, crs.as_ref(), moved)?)
            }
            _ => match filtered {
                Some(filtered) => Makes::Filtered(filtered),
                None => return Ok(None),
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
        let of_run = || MergedCells::behind(chunks, moved, res, window, independent);
        let windows = match setup.is_taken() {
            true => {
                let windows = of_run()?;
                windows.window_grid()?;
                Some(windows)
            }
            false => None,
        };
        let working = match &makes {
            Makes::Filtered(filtered) => filtered.memory(plan, &of_run()?)?,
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
            To::Run(Box::new(Merged {
                cells,
                layout,
                file,
                path: path.clone(),
                aux: aux.transpose()?,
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
                    aux[chunk.place()] = Some(claims.claim_beside(&owner, path, AUX)?);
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
                aux,
                largest: largest.map(Box::new),
                vrt: vrt.transpose()?,
            }
        };
        Ok(Some(Self {
            plan,
            makes,
            crs,
            keep_going: false,
            limit: 0,
            threads: 1,
            goes_by_sources: moved.is_none(),
            windows,
            working,
            to,
        }))
    }

    /// The cells of a chunk; `None` for one that has no file (EN-46).
    fn cells(&self, chunk: &plan::Chunk) -> Result<Option<ChunkCells>, Error> {
        match &self.to {
            To::Nothing => Ok(None),
            To::Run(merged) => merged.cells.of(chunk).map(Some),
            To::Chunks { cells, .. } => cells.of(chunk),
        }
        .map_err(of_grid)
    }

    fn layout(&self, cells: &ChunkCells) -> Result<Layout, Error> {
        let layout = self.makes.layout(*cells.grid());
        layout.map_err(|error| Error::Stage(Box::new(error)))
    }

    /// What points give to these cells. `of_core` leaves those of the buffer out where
    /// the raster streams.
    fn patches(
        &self,
        cells: &ChunkCells,
        points: &PointCloud,
        values: &Values<'_>,
        of_core: bool,
        check: &(dyn Fn() -> Result<(), Error> + Sync),
    ) -> Result<Vec<Patch>, Error> {
        let layout = &self.layout(cells)?;
        let (metrics, filter) = match values {
            Values::Metrics(metrics, filter) => (metrics, *filter),
            Values::Surface(surface) => {
                return Ok(vec![spikefree::patch(surface, layout, cells)]);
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
        Ok(vec![cloud.whole(check)?])
    }

    /// The raster of a chunk for the stages that take it.
    fn window(
        &self,
        windows: &MergedCells,
        chunk: &plan::Chunk,
        patches: Vec<Patch>,
    ) -> Result<RasterWindow, Error> {
        let cells = windows.around(chunk).map_err(of_grid)?;
        let complete = windows.complete_from(chunk, self.makes.reach());
        let complete = complete.map_err(of_grid)?;
        let layout = self.layout(&cells)?;
        Ok(RasterWindow::new(&cells, &complete, &layout, patches))
    }

    /// What a filter makes of the raster that the stage takes.
    fn filtered(
        &self,
        filtered: &Filtered,
        chunk: &StageChunk<'_>,
        cells: Option<&ChunkCells>,
    ) -> Result<Part, Error> {
        let raster = chunk.connected_raster()?;
        let image = filtered.of(raster, &|| chunk.runner().check())?;
        let patches = cells.map(|cells| -> Result<_, Error> {
            Ok(vec![image.patch(raster, &self.layout(cells)?, cells)])
        });
        let window = self.windows.as_ref().map(|windows| {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let patch = image.patch(raster, &self.layout(&cells)?, &cells);
            self.window(windows, chunk.plan(), vec![patch])
        });
        Ok(Part {
            patches: patches.transpose()?.unwrap_or_default(),
            window: window.transpose()?,
        })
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
        sum.files = Some(Files { raster, aux: None });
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
fn moved_before(setup: &Setup<'_, '_>) -> Result<Option<Moved>, Refusal> {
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
}

/// What the points of a call give.
#[derive(Default)]
pub(super) struct Part {
    patches: Vec<Patch>,
    /// For later stages: that of the whole chunk, whose points come in one call.
    window: Option<RasterWindow>,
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
    /// Those that a VRT lists, by the places of their chunks, in order.
    listed: Vec<(usize, Files)>,
    /// The chunks that came to the stage, and those of them that failed.
    chunks: u64,
    failed: u64,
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
                chunk: 0,
            },
            To::Chunks { largest, vrt, .. } => Needs {
                // The names of the files that wait for the VRT.
                run: vrt
                    .as_ref()
                    .map_or(0, |_| 1024 * self.plan.chunks().len() as u64),
                chunk: largest.as_ref().map_or(0, |file| file.memory(2 * threads)),
            },
        };
        Needs {
            // One after the other.
            chunk: needs.chunk.max(self.working),
            ..needs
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
            window: None,
        })
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Part, Error> {
        if self.goes_by_sources && chunk.keeps_places() && points.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        let check = || chunk.runner().check();
        let of_core = matches!(self.to, To::Run(_));
        let cells = self.cells(chunk.plan())?;
        if cells.is_none() && self.windows.is_none() {
            return Ok(Part::default());
        }
        let values = match &self.makes {
            Makes::Metrics(metrics, filter) => Values::Metrics(metrics, *filter),
            Makes::Surface(surface) => {
                Values::Surface(Box::new(surface.of(chunk, points, self.goes_by_sources)?))
            }
            // At the end, also of a chunk without points.
            Makes::Filtered(_) => return Ok(Part::default()),
        };
        let patches = cells.map(|cells| self.patches(&cells, points, &values, of_core, &check));
        let window = self.windows.as_ref().map(|windows| {
            let cells = windows.around(chunk.plan()).map_err(of_grid)?;
            let patches = self.patches(&cells, points, &values, false, &check)?;
            self.window(windows, chunk.plan(), patches)
        });
        Ok(Part {
            patches: patches.transpose()?.unwrap_or_default(),
            window: window.transpose()?,
        })
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut State, part: Part) -> Result<(), Error> {
        let Part { patches, window } = part;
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
        if let Makes::Filtered(filtered) = &self.makes {
            let part = self.filtered(filtered, chunk, state.cells.as_ref())?;
            self.take(chunk, &mut state, part)?;
        }
        let State {
            cells,
            store,
            gathered,
            window,
        } = state;
        if let Some(windows) = &self.windows {
            // Also of a chunk without points.
            let window = window.map_or_else(|| self.window(windows, chunk.plan(), vec![]), Ok);
            chunk.give(window?)?;
        }
        let To::Chunks { aux, vrt, .. } = &self.to else {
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
        chunk: &plan::Chunk,
        made: Option<Made>,
    ) -> Result<(), Error> {
        sum.chunks += 1;
        match made {
            Some(made) => {
                sum.names.extend(made.name);
                sum.listed
                    .extend(made.files.map(|files| (chunk.place(), files)));
            }
            None => sum.failed += 1,
        }
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        let merged = match &self.to {
            To::Nothing => return Ok(()),
            To::Run(merged) => merged,
            To::Chunks { cells, vrt, .. } => {
                return vrt
                    .as_ref()
                    .map_or(Ok(()), |vrt| self.write_vrt(vrt, cells, run, sum));
            }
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
        if matches!(self.to, To::Nothing) {
            return Ok(None);
        }
        // The VRT last: a new one never names a file that is not there.
        for (_, files) in sum.listed.drain(..) {
            let (_, warnings) = self.commit_files(files)?;
            warnings.iter().for_each(|warning| run.warn(warning));
        }
        if let Some(files) = sum.files.take() {
            let (name, warnings) = self.commit_files(files)?;
            sum.names.push(name);
            warnings.iter().for_each(|warning| run.warn(warning));
        }
        Ok(Some(match &self.makes {
            Makes::Metrics(..) => StageResult::Rasterize(sum.names),
            Makes::Surface(_) => StageResult::Spikefree(sum.names),
            Makes::Filtered(filtered) => filtered.result(sum.names),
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
}
