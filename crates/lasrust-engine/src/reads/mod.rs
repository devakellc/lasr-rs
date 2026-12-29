//! The read plan of a run (6.3): what it will read, decided before it reads a
//! point, and every error that can be found without one (EN-10).
//!
//! [`ReadPlan::new`] takes a pipeline and a catalog. It fixes the mode (EN-16),
//! the buffer (EN-15), the chunks with those that are split (EN-12), the
//! attributes to decode (EN-11) and the files to write, and checks them. What it
//! needs of a source it takes from the catalog; it opens the sources that may
//! have to be split, and no other.
//!
//! What a chunk reads is listed when it is asked for ([`ReadPlan::units`]), and
//! nothing of it is kept: a run may have a million chunks over files of a million
//! units (EN-42). [`ReadPlan::window`] lists the units of some chunks that follow
//! each other, each unit once, with the chunks that need it: what the cache of
//! read units is told, and which plain files are decoded once for several
//! queries (IO-12, IO-50).
//!
//! A source is opened when its units are first asked for, and closed when the
//! last chunk that reads it is [`done`](ReadPlan::done). In between it keeps what
//! chunks have learned of it: where the points of its pieces lie (IO-49), and
//! whether its nodes hold their points (D161).

mod attributes;
mod boxes;
mod checks;
mod depths;
mod error;
mod far;
pub(crate) mod indexes;
mod moves;
mod pieces;
mod reuse;
mod share;
mod units;
mod window;

use std::collections::HashMap;
use std::f64::consts::SQRT_2;
use std::fmt;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasrust_algo::spikefree::Surface;
use lasrust_algo::{csf, ptd};
use lasrust_core::cloud::MAX_POINTS;
use lasrust_core::{BoundingBox, Crs, CrsKind, Owner, Schema, SourcePlaces};
use lasrust_io::copc::MissingPages;
use lasrust_io::ept::EptQuery;
use lasrust_io::las::{Conversion, Region};
use lasrust_io::{
    ByteSources, Catalog, CatalogSource, ChunkSchema, ChunkSource, Location, SourceKind,
};

use crate::checkpoint::Done;
use crate::describe::{
    self, Description, Files, KeepsChunks, Loads, Memory, Product, describe_with,
};
use crate::output::Claims;
use crate::pipeline::{
    ConnectKey, Operation, Pipeline, ProductKind, Queries, Query, Stage, StageName, StopCondition,
};
use crate::plan::{Buffer, Chunk, Chunks, Cutting, Need, Owners, Source, Split, add_up};
use crate::raster::MergedCells;
use crate::raster_file::{Area, RasterFile, RasterWindow, moved};
use crate::runner::{at_once, join};
use share::{Density, edges};

pub use attributes::Decoded;
pub use boxes::{PieceBoxes, StoredBox};
pub use checks::Outputs;
pub(crate) use checks::{change, rounded_up, schemas};
pub(crate) use depths::Depths;
pub use error::{GpsSources, ReadError, ReadWarning};
pub use far::{FarSource, ReadWith};
pub(crate) use moves::{Moves, crs_of_stages};
pub use pieces::{FilePiece, MAX_PIECES};
pub(crate) use share::Edges;
pub(crate) use units::Extent;
pub use units::{
    BATCH_POINTS, ChunkUnit, Estimate, OpenSource, Plain, ReadUnit, Reader, SharedSource,
    SourceUnits, UnitId,
};
pub use window::{Routed, Window, WindowLimits, WindowUnit};

/// How the points of a run go through its stages (6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// No stage needs points: none is read (EN-16).
    NoPoints,
    /// In batches: every stage can stream.
    Streaming,
    /// Each chunk in memory at once.
    Loaded,
}

/// What of a plan is a setting of the run.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadSettings {
    /// When a chunk is split (EN-12).
    pub split: Split,
    /// Whether pages of a COPC hierarchy may be missing (`--allow-missing`,
    /// IO-17). An EPT dataset was told when the catalog was built.
    pub allow_missing: bool,
    /// The threads of the pool of the run, by which it is told how many chunks can run
    /// side by side; `None` for one chunk after the other.
    pub threads: Option<NonZeroUsize>,
    /// Into what the chunks of a run that reads no point are split; `None` for none. It
    /// has no effect where the result could change
    /// ([`split_to_fit`](crate::engine::split_to_fit)).
    pub squares: Option<Squares>,
}

/// How chunks are split by what their cells take, in a run that reads no point (D438).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Squares {
    /// The lines that cut a chunk lie at the multiples of this.
    pub side: f64,
    /// A chunk that takes no more bytes than these stays whole.
    pub within: u64,
}

/// Why a chunk is whole (EN-12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whole {
    /// The run streams, and its memory does not depend on the size of a chunk, or it
    /// reads no points.
    Mode,
    /// A stage needs the chunk as it is.
    Stage(StageName, KeepsChunks),
    /// The chunks of a grid have the size that the user gave.
    Grid,
    /// It is a disc.
    Circle,
    /// It owns points of several sources, by their boxes.
    Sources,
    /// Its source has no octree, or none that can be used.
    NoOctree,
    /// It holds no more points than the target, or cannot be cut further.
    Fits,
}

/// Why the engine does not split chunks by their cells (D438).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoSquares {
    /// The result of a stage would show it.
    Stage(StageName, KeepsChunks),
    Queries,
    IndependentFiles,
    /// The user gave the size.
    Given,
    /// With no size that is tried are all chunks small enough.
    NoneFits,
}

/// What a chunk is estimated to take (EN-13, EN-24).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChunkEstimate {
    /// Its points and bytes, of all of its sources.
    pub reads: Estimate,
    /// The bytes of memory that it needs: of its cloud with the stage that needs
    /// most beside it, or of a batch when it streams; of its rasters; and of one
    /// unit, the largest, while it is decoded. Each further thread that decodes
    /// for the chunk needs [`decoding`](Self::decoding) more, and what its
    /// decompressor holds.
    pub memory: u64,
    /// The bytes that hold one unit while it is decoded, the largest: as they are
    /// in the file, and its points.
    pub decoding: u64,
    /// The bytes of [`memory`](Self::memory) that each further batch of a chunk
    /// that streams needs too: a unit, decoded, with the stage that needs most
    /// beside it. The rasters of the chunk are there once.
    pub batch: u64,
    /// The bytes that it needs for each point that a loaded chunk keeps, with the
    /// stage that needs most.
    pub per_point: f64,
    /// The bytes of [`memory`](Self::memory) that one stage has for what it lays over all
    /// points, a cloth (ST-18) or a triangulation (ST-19): of the largest of them.
    pub laid: u64,
    /// The bytes of the cells that a streaming chunk gathers for merged rasters in
    /// a run that keeps going (D269); they are no part of [`memory`](Self::memory).
    pub gathered: u64,
}

impl ChunkEstimate {
    /// That of a chunk of a run that keeps going.
    #[must_use]
    pub fn gathering(mut self) -> Self {
        self.memory = self.memory.saturating_add(self.gathered);
        self.gathered = 0;
        self
    }
}

/// What a chunk reads.
#[derive(Clone, Debug)]
pub struct ChunkReads {
    /// The units of each of [`Chunk::sources`], in the same order.
    pub sources: Vec<SourceUnits>,
    /// What they come to.
    pub estimate: ChunkEstimate,
}

/// The schema of the points of a chunk (DM-9).
#[derive(Debug)]
pub struct SchemaOfChunk {
    /// The schema and the conversions. In a run that writes a merged file, that
    /// of the source which decides for the run comes before those of the chunk
    /// (D195).
    pub schema: ChunkSchema,
    /// How many of its conversions come before that of the first source of the
    /// chunk: 0 or 1.
    pub before: usize,
    /// The source that decides the schema, by its place in the catalog: what
    /// else the points take from one source is that one's too.
    pub first: usize,
}

/// A source, open while chunks need it.
#[derive(Debug, Default)]
struct Slot<'c> {
    open: Option<SharedSource<'c>>,
    /// The chunks to come that read it.
    readers: u32,
    /// Whether it was found to have no octree that can be used.
    is_plain: bool,
    /// Why it cannot be opened, when that is of the source itself.
    failed: Option<Arc<lasrust_io::Error>>,
    /// Those of a COPC file, once it was closed.
    missing: Option<(MissingPages, u64)>,
}

impl Slot<'_> {
    fn close(&mut self) {
        let missing = self.open.take().and_then(|open| open.missing());
        self.missing = missing.or(self.missing.take());
    }
}

/// The most sources that stay open from the time the run is planned, so that
/// their hierarchies are not read twice: a run over ten thousand files opens
/// each, and closes it again.
const KEPT_OPEN: usize = 32;

/// What a run will read. See the [module](self).
#[derive(Debug)]
pub struct ReadPlan<'c> {
    pipeline: &'c Pipeline,
    catalog: &'c Catalog,
    sources: &'c ByteSources,
    settings: ReadSettings,
    descriptions: Vec<Description>,
    /// Of each stage, how far from the edge of what a chunk reads its points can be
    /// wrong (D344).
    judged: Vec<f64>,
    /// The metres in one unit of the coordinates where each stage is.
    units: Vec<f64>,
    /// The metres in one unit of the heights where each stage is.
    units_of_heights: Vec<f64>,
    /// What the stages do to the coordinates.
    moves: Moves,
    mode: Mode,
    decoded: Decoded,
    chunks: Chunks,
    /// Why no chunk of the run was split.
    whole: Option<Whole>,
    /// The cells beyond the region of a chunk that each stage writes (D356).
    beyond: Vec<u32>,
    /// The files of the `load_raster`, by the places of the stages.
    rasters: Vec<Option<RasterFile>>,
    /// The source that decides the schema of every chunk, in a run that writes a
    /// merged file of points (D195).
    of_run: Option<usize>,
    slots: Vec<Mutex<Slot<'c>>>,
    outputs: Outputs,
    claims: Mutex<Claims>,
    warnings: Vec<ReadWarning>,
    /// The chunks that an earlier run has done (EN-51).
    done: Done,
    /// Those of the sources opened since, by their place in the catalog.
    late: Mutex<Vec<(usize, ReadWarning)>>,
}

/// Which value of the option `chunk` makes chunks that are small enough.
pub(crate) enum Smaller {
    Such(f64),
    /// None that was tried does.
    None,
    /// Points count, or the option makes no chunks.
    Unknown,
}

/// The end of a warning that suggests the option.
impl fmt::Display for Smaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Such(chunk) => write!(f, ", such as {chunk}"),
            Self::None => f.write_str(", but no size was found that is small enough"),
            Self::Unknown => Ok(()),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Whatever it guards here is changed in one step.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens the raster file of each `load_raster`, by the places of the stages.
fn open_rasters(
    pipeline: &Pipeline,
    sources: &ByteSources,
) -> Result<Vec<Option<RasterFile>>, ReadError> {
    let stages = pipeline.stages().iter().enumerate();
    let all = stages.map(|(index, stage)| {
        let Operation::LoadRaster { file, band } = stage.operation() else {
            return Ok(None);
        };
        let file = RasterFile::open(sources, file, *band);
        file.map(Some).map_err(|error| ReadError::RasterFile {
            stage: checks::name(pipeline, index),
            error: Box::new(error),
        })
    });
    all.collect()
}

/// Whether the reader of a pipeline has queries.
fn has_queries(pipeline: &Pipeline) -> bool {
    queries(pipeline).is_some_and(|queries| !queries.is_empty())
}

/// The queries of a pipeline, `None` without a reader.
fn queries(pipeline: &Pipeline) -> Option<&Queries> {
    let mut stages = pipeline.stages().iter();
    stages.find_map(|stage| match stage.operation() {
        Operation::Reader(queries) => Some(queries),
        _ => None,
    })
}

/// The buffer that each stage needs, with that of the stages that it reads from, and of
/// the earlier ones that change points by what is around them: these leave the others
/// right only where they had all that they need (EN-15, ST-10). And how far from the edge
/// of what a chunk reads the points can be wrong for that that each stage gets (D344).
fn needs(
    pipeline: &Pipeline,
    moves: &Moves,
    descriptions: &[Description],
) -> (Vec<Need>, Vec<f64>) {
    let by_area = !has_queries(pipeline);
    let all = moves.crs().iter().zip(descriptions);
    let mut own = Vec::with_capacity(descriptions.len());
    for (index, (crs, description)) in all.enumerate() {
        let factor = metres_of_unit(crs.as_ref(), moves.latitude(index));
        // The buffer lies in the coordinates that are read, another CRS or not.
        let reach = moves.reach(index);
        own.push(description.buffer.map(|need| {
            let distance = match by_area {
                true => need.by_area,
                false => need.by_query,
            };
            // The buffer lies along the axes of what is read. A cell of the points that
            // a matrix turned lies across them, and its corners are farther away
            // (D323). Around a point there is no axis; whole cells reach as far as their
            // diagonal, which is what they need around a query already.
            let is_turned = need.cell > 0.0
                && description.loads != Some(Loads::Neighbours)
                && (matches!(moves.before(index), Some(motion) if motion.matrix().is_none())
                    || pipeline
                        .matrix_before(index)
                        .is_some_and(|matrix| !matrix.keeps_squares()));
            let grown = if is_turned { SQRT_2 } else { 1.0 };
            let distance = match description.loads {
                Some(Loads::Cells) if is_turned => need.by_query,
                _ => grown * distance,
            };
            Need {
                distance: reach * (distance + need.metres / factor),
                cell: reach * grown * need.cell,
            }
        }));
    }
    let changes = |stage: usize| {
        let of = &descriptions[stage];
        // A `local_maximum` can do both (ST-31).
        of.product == Product::None || !of.attributes.writes.is_empty()
    };
    let sources = |stage| pipeline.connections(stage).iter().map(|&(_, from)| from);
    let (needs, before) = add_up(&own, sources, changes);
    (needs, before.iter().map(Need::reach).collect())
}

/// The buffer of a run of this pipeline before its sources are known, in the unit of the
/// coordinates: these are taken for metres where a stage needs a length in metres, and
/// the cells of a raster file for points. The buffer that the pipeline asks for is in it.
pub(crate) fn buffer_before(pipeline: &Pipeline, descriptions: &[Description]) -> f64 {
    let options = pipeline.catalog();
    if options.independent_files {
        return 0.0;
    }
    let Ok(moves) = Moves::new(pipeline, None, 0.0, None, &mut Vec::new()) else {
        return options.buffer;
    };
    let (needs, _) = needs(pipeline, &moves, descriptions);
    // One that is no number is refused with the plan.
    Buffer::new(options.buffer, needs).map_or(options.buffer, |buffer| buffer.width())
}

/// How many cells around the region of each chunk a filter of cells writes into the raster
/// of a run by file or by grid (DM-30, D356): as many as the cells need that lie in the
/// region of no chunk nor in that of a `noprocess` source (D383), 0 where these leave
/// none. They do not go by the buffer, and are the same when a chunk is split. A filter in
/// whose raster `local_maximum` finds the tops of trees, or `region_growing` or
/// `random_walker` the crowns, counts as one that is written.
fn cells_beyond(
    pipeline: &Pipeline,
    catalog: &Catalog,
    descriptions: &[Description],
    cells: &[Option<f64>],
) -> Result<Vec<u32>, ReadError> {
    let mut chunks = None;
    let mut all = Vec::with_capacity(descriptions.len());
    for (index, (stage, description)) in pipeline.stages().iter().zip(descriptions).enumerate() {
        let is_filter = matches!(
            stage.operation(),
            Operation::Focal { .. } | Operation::PitFill { .. }
        );
        // So do those among whose cells tops of trees are, which one chunk owns each, and
        // those in which crowns grow, whose raster has the same cells.
        let has_trees = pipeline.stages().iter().enumerate().any(|(taker, stage)| {
            let key = match stage.operation() {
                Operation::LocalMaximum { .. } => ConnectKey::Connect,
                Operation::RegionGrowing { .. } | Operation::RandomWalker { .. } => {
                    ConnectKey::Connect1
                }
                _ => return false,
            };
            pipeline.connection(taker, key) == Some(index)
        });
        let is_merged = has_trees
            || description.product == Product::Raster(Files::Merged)
            || pipeline.taken_at_end(index).is_some();
        // Behind a matrix a run has one chunk (D251).
        let is_moved = pipeline.may_be_moved(index);
        let (true, true, false, Some(res)) = (is_filter, is_merged, is_moved, cells[index]) else {
            all.push(0);
            continue;
        };
        let options = pipeline.catalog();
        let chunks = match &mut chunks {
            Some(chunks) => &*chunks,
            none => &*none.insert(Chunks::new(
                catalog.sources().iter().map(Source::of).collect(),
                &Cutting {
                    chunk: options.chunk,
                    queries: &[],
                    noprocess: options.noprocess.as_deref(),
                    buffer: Buffer::NONE,
                },
            )?),
        };
        let (window, reach) = describe::beyond(pipeline, index, res);
        let gap =
            MergedCells::new(chunks, res, window, false).and_then(|cells| cells.gap(chunks, reach));
        all.push(gap.map_err(|error| ReadError::Stage {
            stage: checks::name(pipeline, index),
            error,
        })?);
    }
    Ok(all)
}

/// The metres in one unit of the coordinates: of a geographic CRS those of a degree of
/// longitude at this latitude, which are fewer than those of one of latitude (D309). A
/// CRS without a known unit counts as metres (D253).
fn metres_of_unit(crs: Option<&Crs>, latitude: f64) -> f64 {
    let info = crs.map(Crs::info);
    if info.is_some_and(|info| info.horizontal_kind == Some(CrsKind::Geographic)) {
        return 111_320.0 * latitude.abs().min(89.0).to_radians().cos();
    }
    let unit = info.and_then(|info| info.linear_unit.as_ref());
    unit.map_or(1.0, |unit| unit.factor)
}

/// The metres in one unit of the heights: that of the vertical CRS where it is known,
/// else that of the coordinates, else 1 (D342).
pub(crate) fn metres_of_height(crs: Option<&Crs>) -> f64 {
    let info = crs.map(Crs::info);
    let unit = info.and_then(|info| info.vertical_unit.as_ref().or(info.linear_unit.as_ref()));
    unit.map_or(1.0, |unit| unit.factor)
}

/// The [metres in one unit of the heights](metres_of_height) where each stage is. A
/// `transform_crs` leaves the heights as they are: where its CRS says nothing of them their
/// unit is the one before, not that of the new coordinates.
fn units_of_heights(pipeline: &Pipeline, crs: &[Option<Crs>]) -> Vec<f64> {
    let mut unit = metres_of_height(crs.first().and_then(Option::as_ref));
    let mut all = Vec::with_capacity(pipeline.stages().len());
    for (stage, after) in pipeline.stages().iter().zip(crs.iter().skip(1)) {
        all.push(unit);
        let info = after.as_ref().map(Crs::info);
        match stage.operation() {
            Operation::TransformCrs { .. } => {
                let of_heights = info.and_then(|info| info.vertical_unit.as_ref());
                unit = of_heights.map_or(unit, |unit| unit.factor);
            }
            Operation::SetCrs { .. } => unit = metres_of_height(after.as_ref()),
            _ => {}
        }
    }
    all
}

/// The lowest and the highest Z that the sources declare, 0 where none does.
fn heights_of(catalog: &Catalog) -> [f64; 2] {
    let all = catalog.sources().iter().filter_map(CatalogSource::z);
    all.reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
        .unwrap_or_default()
}

/// The Y farthest from 0 in the box of a run: of the sources, or of the queries where
/// they reach less far.
fn farthest_y(sources: impl Iterator<Item = BoundingBox>, queries: &[Query]) -> f64 {
    let of = |b: &BoundingBox| b.ymin().abs().max(b.ymax().abs());
    let of_sources = sources.map(|b| of(&b)).fold(0.0, f64::max);
    let of_queries = queries.iter().map(|query| match query {
        Query::Circle { y, radius, .. } => y.abs() + radius,
        Query::Rectangle(bounds) => of(bounds),
    });
    of_queries
        .reduce(f64::max)
        .map_or(of_sources, |of_queries| of_queries.min(of_sources))
}

/// Whether a need in metres takes its unit from the CRS of the catalog, or a stage is
/// checked by it: one before every `set_crs`.
fn goes_by_the_crs(pipeline: &Pipeline, descriptions: &[Description]) -> bool {
    let all = pipeline.stages().iter().zip(descriptions);
    let mut before =
        all.take_while(|(stage, _)| !matches!(stage.operation(), Operation::SetCrs { .. }));
    before.any(|(stage, d)| {
        matches!(stage.operation(), Operation::TransformCrs { .. })
            || d.measures_space
            || d.buffer.is_some_and(|need| need.metres > 0.0)
    })
}

/// The depth limit of the reader (IO-35).
fn depth(pipeline: &Pipeline) -> Option<u32> {
    let mut stages = pipeline.stages().iter();
    stages.find_map(|s| s.filter().of_reader()?.depth())
}

/// The bytes of a point in memory, its flags included.
fn width(schema: &Schema) -> f64 {
    let columns = schema.attributes().iter().map(|a| a.storage().size());
    (columns.sum::<usize>() + 1) as f64
}

/// The whole number that an estimate comes to. One that is no number is the
/// largest: nothing is let in because its size could not be told (EN-23).
fn whole_number(estimate: f64) -> u64 {
    if estimate.is_nan() {
        return u64::MAX;
    }
    // Saturates.
    estimate.max(0.0).ceil() as u64
}

/// The bytes of the unpacked strips and tiles of a raster file that a run keeps.
#[derive(Clone, Copy, Debug, Default)]
struct Blocks {
    /// With less than this, much is unpacked again.
    least: u64,
    /// More than this is of no use.
    most: u64,
}

/// Divides so many bytes: each gets what it wants or, where that is too much, an equal
/// part of what those that want less leave.
fn share(wants: &[u64], total: u64) -> Vec<u64> {
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&at| wants[at]);
    let mut given = vec![0; wants.len()];
    let mut left = total;
    for (done, at) in order.into_iter().enumerate() {
        given[at] = wants[at].min(left / (wants.len() - done) as u64);
        left -= given[at];
    }
    given
}

/// The most threads that open sources side by side.
const OPENERS: usize = 16;

impl<'c> ReadPlan<'c> {
    /// Plans a run of a pipeline over a catalog. `inputs` are files that the run
    /// reads beside those of the catalog, such as that of the pipeline, which no
    /// output may replace (EN-35).
    ///
    /// Of the sources that chunks read, the headers that the catalog lacks are
    /// read (IO-47). Those with an octree whose points are more than the target
    /// are opened when the run can split them, with the whole hierarchy of what
    /// is to be split (EN-14). On a thread of the computation pool a plan with
    /// remote sources must not be made (EN-19).
    ///
    /// # Errors
    ///
    /// Everything that is wrong with the run and shows without its points
    /// (EN-10); see [`ReadError`]. No file was written.
    pub fn new(
        pipeline: &'c Pipeline,
        catalog: &'c Catalog,
        sources: &'c ByteSources,
        settings: ReadSettings,
        inputs: &[Location],
    ) -> Result<Self, ReadError> {
        let rasters = open_rasters(pipeline, sources)?;
        let cell_of = |stage: usize| Some(rasters[stage].as_ref()?.cell());
        let descriptions = describe_with(pipeline, cell_of);
        let described = (descriptions, rasters);
        Self::of(pipeline, catalog, sources, settings, inputs, described)
    }

    /// As [`new`](Self::new), for stages described like this, with their rasters.
    fn of(
        pipeline: &'c Pipeline,
        catalog: &'c Catalog,
        sources: &'c ByteSources,
        settings: ReadSettings,
        inputs: &[Location],
        (descriptions, rasters): (Vec<Description>, Vec<Option<RasterFile>>),
    ) -> Result<Self, ReadError> {
        let mut warnings = Vec::new();
        checks::crs(pipeline, &mut warnings)?;
        warnings.extend(checks::radius(pipeline));
        let mut of_points = pipeline.stages().iter().zip(&descriptions);
        let needs_points = of_points
            .any(|(stage, d)| d.reads_points && !matches!(stage.operation(), Operation::Reader(_)));
        let mode = if !needs_points {
            Mode::NoPoints
        } else if descriptions.iter().all(Description::streams) {
            Mode::Streaming
        } else {
            Mode::Loaded
        };
        let options = pipeline.catalog();
        let asked = queries(pipeline);
        let queries = asked.map_or(&[][..], |queries| queries);
        // A VPC may leave the CRS to the file (DM-39).
        if goes_by_the_crs(pipeline, &descriptions) {
            catalog.fill_those(sources, |index| index == 0)?;
        }
        checks::measures_space(
            pipeline,
            &descriptions,
            &crs_of_stages(pipeline, catalog.crs()),
        )?;
        warnings.extend(checks::units_of_heights(pipeline, &descriptions, catalog));
        let boxes = catalog.sources().iter().map(|source| source.bounds());
        let latitude = farthest_y(boxes, queries);
        let of_run = (catalog.bounds(), heights_of(catalog));
        // Without points nothing is moved.
        let of_run = (mode != Mode::NoPoints).then_some(of_run);
        let moves = Moves::new(pipeline, catalog.crs(), latitude, of_run, &mut warnings)?;
        let units: Vec<f64> = (0..descriptions.len())
            .map(|stage| metres_of_unit(moves.crs()[stage].as_ref(), moves.latitude(stage)))
            .collect();
        let mut beyond = vec![0; descriptions.len()];
        let (buffer, judged) = {
            let (mut needs, judged) = needs(pipeline, &moves, &descriptions);
            // A file alone has no gap between files.
            if queries.is_empty() && !options.independent_files {
                let cell_of = |stage: usize| Some(rasters[stage].as_ref()?.cell());
                let cells: Vec<Option<f64>> = (0..descriptions.len())
                    .map(|stage| describe::cell(pipeline, stage, cell_of))
                    .collect();
                beyond = cells_beyond(pipeline, catalog, &descriptions, &cells)?;
                // A chunk needs as much around these cells as around its own.
                for ((need, beyond), cell) in needs.iter_mut().zip(&beyond).zip(cells) {
                    need.distance += f64::from(*beyond) * cell.unwrap_or_default();
                }
            }
            (Buffer::new(options.buffer, needs)?, judged)
        };
        let cutting = Cutting {
            chunk: options.chunk,
            queries,
            noprocess: options.noprocess.as_deref(),
            // Of files that are run alone only the pieces have one (D452).
            buffer: match options.independent_files {
                true => Buffer::NONE,
                false => buffer,
            },
        };
        let area = asked.and_then(Queries::area);
        let boxes = catalog.sources().iter().map(Source::of).collect();
        let mut chunks = Chunks::within(boxes, &cutting, area)?;
        if options.independent_files {
            chunks = chunks.with_buffer_of_pieces(buffer);
        }
        warnings.extend(chunks.missed().iter().copied().map(ReadWarning::Missed));
        let mut plan = Self {
            decoded: Decoded::of(pipeline, &descriptions),
            slots: catalog.sources().iter().map(|_| Mutex::default()).collect(),
            claims: Mutex::new(Claims::new([])?),
            outputs: Outputs::default(),
            done: Done::new(),
            late: Mutex::default(),
            warnings: Vec::new(),
            whole: None,
            beyond,
            rasters,
            of_run: None,
            pipeline,
            catalog,
            sources,
            settings,
            units,
            units_of_heights: units_of_heights(pipeline, moves.crs()),
            moves,
            descriptions,
            judged,
            mode,
            chunks,
        };
        plan.whole = plan.keeps_whole();
        plan.split_into_squares();
        if mode != Mode::NoPoints {
            plan.fill()?;
            if plan.whole.is_none() {
                let whole = plan.chunks.len();
                plan.split()?;
                if plan.chunks.len() > whole {
                    warnings.extend(plan.cut());
                }
            }
            plan.count_readers();
            if (0..pipeline.stages().len()).any(|stage| plan.writes_merged(stage)) {
                let first = plan.chunks.iter().find(|chunk| plan.reads(chunk));
                plan.of_run = first.map(|chunk| Self::first_of(&chunk));
            }
            checks::one_crs(&plan)?;
            checks::after_matrix(&plan)?;
            checks::crowns(&plan)?;
            checks::triangles(&plan)?;
            // Before what reads as 0 because of such a name.
            checks::names(&plan, &mut warnings);
            checks::chunks(&plan, &mut warnings)?;
            plan.close();
        }
        checks::rasters(&plan, &mut warnings)?;
        warnings.extend(checks::windows(&plan));
        warnings.extend(plan.store_blocks());
        let (outputs, claims) = checks::outputs(&plan, inputs, &mut warnings)?;
        plan.outputs = outputs;
        plan.claims = Mutex::new(claims);
        plan.warnings = warnings;
        Ok(plan)
    }

    /// Lets the raster files that several chunks read keep the strips and tiles that they
    /// unpack (EN-23, D350). What a file [needs](Self::blocks) it gets while all files
    /// together stay within an eighth of the budget, the smallest needs first, and more
    /// while they stay within 256 MiB. Warns of a file whose need has no room.
    fn store_blocks(&mut self) -> Vec<ReadWarning> {
        let is_taken = |stage: &usize| self.rasters[*stage].is_some() && self.is_read(*stage);
        let taken: Vec<usize> = (0..self.rasters.len()).filter(is_taken).collect();
        let all: Vec<_> = taken.iter().map(|&stage| self.blocks(stage)).collect();
        let settings = &self.sources.settings().scheduler;
        // The longest unit is the budget (`SchedulerSettings::with_budget`).
        let eighth = settings.max_unit_bytes / 8;
        let least: Vec<u64> = all.iter().map(|blocks| blocks.least).collect();
        let mut given = share(&least, eighth);
        let more = all.iter().zip(&given);
        let more: Vec<u64> = more
            .map(|(all, own)| all.most.saturating_sub(*own))
            .collect();
        let left = (settings.reserved_bytes() / 4).min(eighth);
        let more = share(&more, left.saturating_sub(given.iter().sum()));
        given
            .iter_mut()
            .zip(more)
            .for_each(|(own, more)| *own += more);
        let budget = least
            .iter()
            .fold(0_u64, |sum, own| sum.saturating_add(*own));
        let budget = budget.saturating_mul(8);
        let mut warnings = Vec::new();
        for ((stage, least), given) in taken.into_iter().zip(least).zip(given) {
            let Some(file) = self.rasters[stage].take() else {
                continue;
            };
            let file = file.with_store(given);
            if file.store_memory() < least {
                warnings.push(ReadWarning::RasterStore {
                    stage: checks::name(self.pipeline, stage),
                    file: file.location().to_string(),
                    needed: least,
                    kept: file.store_memory(),
                    budget,
                });
            }
            self.rasters[stage] = Some(file);
        }
        warnings
    }

    /// The bytes of the strips and tiles of a raster file that chunks can use again. What
    /// they need is told by their order and by how many run at once ([`reuse::needed`]).
    /// Of a run by grid, those that a row of chunks meets are needed at least: a strip runs
    /// through all of them, and the next row meets the last ones again. With less, they
    /// are gone before they are asked for. Twice what the highest chunk and the breadth of
    /// all meet is enough for chunks of two rows at once.
    fn blocks(&self, stage: usize) -> Blocks {
        let Some(file) = &self.rasters[stage] else {
            return Blocks::default();
        };
        let chunks = self.chunks.iter().filter(|chunk| self.reads(chunk));
        let areas = chunks.filter_map(|chunk| self.raster_area(stage, &chunk));
        let windows = areas.map(|area| file.grid().window(area));
        let (mut count, mut rows, mut west, mut east) = (0, 0, u32::MAX, 0);
        let is_grid = self.pipeline.catalog().chunk > 0.0 && !has_queries(self.pipeline);
        let mut read = Vec::new();
        for window in windows.filter(|window| !window[0].is_empty()) {
            let [down, across] = &window;
            count += 1;
            rows = rows.max(down.end - down.start);
            (west, east) = (west.min(across.start), east.max(across.end));
            read.push(file.blocks_of(&window));
        }
        // One chunk reads each strip and tile once.
        if count < 2 {
            return Blocks::default();
        }
        let row = file.store_for(rows, east - west);
        let at_once = self
            .settings
            .threads
            .map_or(1, |threads| at_once(threads).get());
        let needed = (row > 0).then(|| reuse::needed(&read, at_once)).flatten();
        // One cell is in one of them.
        let needed = needed.map(|blocks| blocks.saturating_mul(file.store_for(1, 1)));
        let least = match needed {
            Some(needed) if !is_grid => needed,
            // Where they are too many to tell, a row stands for it.
            _ => row.max(needed.unwrap_or(0)),
        };
        Blocks {
            least,
            most: row.saturating_mul(2).max(least),
        }
    }

    /// The bytes of the strips and tiles that the raster files of the run keep (EN-23).
    pub(crate) fn raster_stores(&self) -> u64 {
        let files = self.rasters.iter().flatten();
        files.map(RasterFile::store_memory).sum()
    }

    /// Reads the headers of the sources that chunks read, and that of the first of
    /// the catalog when its CRS is not known and a stage needs it (DM-39). Refuses a
    /// depth limit where a source that is read has no octree.
    fn fill(&self) -> Result<(), ReadError> {
        let mut read = vec![false; self.slots.len()];
        for chunk in self.chunks.iter().filter(|chunk| self.reads(chunk)) {
            for source in chunk.sources() {
                read[source.index] = true;
            }
        }
        let first = self.catalog.sources().first();
        let first = first.is_some_and(|source| !source.is_crs_known()) && self.uses_crs();
        let wanted = |index| read[index] || (first && index == 0);
        self.catalog.fill_those(self.sources, wanted)?;
        // The hierarchy of a local dataset is read whole before its first chunk
        // (D133): now, so that a damaged page shows before a file is written.
        for index in (0..read.len()).filter(|&index| read[index]) {
            let source = &self.catalog.sources()[index];
            if let Some(dataset) = source.ept()
                && !source.location().is_remote()
            {
                let root = EptQuery {
                    region: None,
                    depth: Some(0),
                };
                dataset.nodes(self.sources, &root)?;
            }
        }
        if depth(self.pipeline).is_some() {
            let plain = (0..read.len()).find(|&i| read[i] && !self.has_octree(i));
            if let Some(index) = plain {
                let location = self.catalog.sources()[index].location();
                return Err(ReadError::DepthLimit(location.to_string()));
            }
            // A local COPC file has none that can be used when its hierarchy is
            // damaged: opening it tells, and refuses it. A remote one costs
            // requests, and is an error of its own when it is opened.
            let mut opened = 0;
            for index in (0..read.len()).filter(|&i| read[i]) {
                let source = &self.catalog.sources()[index];
                if source.kind() == Some(SourceKind::Copc) && !source.location().is_remote() {
                    self.source(index)?;
                    opened += 1;
                    if opened > KEPT_OPEN {
                        lock(&self.slots[index]).close();
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether a stage puts the CRS of the catalog in what it gives, or depends on its
    /// unit, as the cloth of `classify_with_csf` does: one before every `set_crs`, which
    /// replaces it. `load_raster` compares it.
    fn uses_crs(&self) -> bool {
        let operations = self.pipeline.stages().iter().map(Stage::operation);
        // A `transform_crs` takes the points from it.
        let mut before = operations.take_while(|o| !matches!(o, Operation::SetCrs { .. }));
        before.any(|operation| match operation {
            Operation::Info
            | Operation::Summarise { .. }
            | Operation::WriteLas { .. }
            | Operation::RasterizeTriangulation { .. }
            | Operation::TransformCrs { .. }
            | Operation::LoadRaster { .. }
            | Operation::Rasterize { .. }
            | Operation::Hulls
            | Operation::LocalMaximum { .. }
            | Operation::RegionGrowing { .. }
            | Operation::RandomWalker { .. }
            | Operation::Multichm { .. }
            | Operation::WriteCog { .. }
            | Operation::WriteVpc { .. }
            | Operation::Spikefree { .. }
            | Operation::Focal { .. }
            | Operation::PitFill { .. }
            | Operation::ClassifyWithCsf { .. }
            // Its cells are 50 m in the unit of the CRS.
            | Operation::Sort { spatial: true } => true,
            Operation::Reader(_)
            | Operation::Nothing { .. }
            | Operation::StopIf(_)
            | Operation::SetCrs { .. }
            | Operation::DeletePoints
            | Operation::EditAttribute { .. }
            | Operation::AddAttribute(_)
            | Operation::RemoveAttributes(_)
            | Operation::KeepAttributes(_)
            | Operation::AddRgb
            | Operation::RemoveRgb
            | Operation::Triangulate { .. }
            | Operation::SamplingVoxel { .. }
            | Operation::SamplingPixel { .. }
            | Operation::SamplingPoisson { .. }
            | Operation::FilterGrid { .. }
            | Operation::KeepLatest { .. }
            | Operation::Callback { .. }
            | Operation::ClassifyWithIvf { .. }
            | Operation::Sort { spatial: false }
            | Operation::WriteLax { .. }
            | Operation::ClassifyWithSor { .. }
            | Operation::ClassifyWithIpf { .. }
            | Operation::Svd { .. }
            | Operation::NeighborhoodMetrics { .. }
            | Operation::LoadMatrix { .. }
            | Operation::TransformWith { .. }
            | Operation::ClassifyWithPtd { .. } => false,
        })
    }

    /// Whether chunks read the raster file of a stage: a later stage takes it, in each
    /// chunk or for the run.
    fn is_read(&self, stage: usize) -> bool {
        self.pipeline.takers(stage).next().is_some()
    }

    /// Where the points of a chunk, and those less than `reach` beside its core region,
    /// are when they come to the stages that take the raster of a `load_raster`, or to it
    /// when none does: a matrix may have moved them. Nothing for a chunk that has no core
    /// region.
    fn raster_areas(
        &self,
        stage: usize,
        chunk: &Chunk,
        reach: f64,
    ) -> impl Iterator<Item = Area> + '_ {
        let core = chunk.core().bounds().map(|b| edges(&b));
        let core = core.map(|[x0, y0, x1, y1]| [x0 - reach, y0 - reach, x1 + reach, y1 + reach]);
        let mut heights = Some([f64::INFINITY, f64::NEG_INFINITY]);
        for source in chunk.sources() {
            let of = self.catalog.sources()[source.index].z();
            heights = heights
                .zip(of)
                .map(|(a, b)| [a[0].min(b[0]), a[1].max(b[1])]);
        }
        let heights = heights.filter(|z| z[0] <= z[1]);
        let alone = (!self.is_read(stage)).then_some(stage);
        let all = self.pipeline.takers(stage).chain(alone);
        all.filter_map(move |at| {
            let mut place = (core?, heights);
            if let Some(motion) = self.moves.before(at) {
                place = moved(place.0, place.1, motion);
            }
            Some(place.0)
        })
    }

    /// The part of the plane that a chunk needs of the raster of a `load_raster`: its
    /// core region and its buffer, for every stage that takes it. A file that is run alone
    /// has no buffer of points, but the cells around it as a run over it has (D457).
    fn raster_area(&self, stage: usize, chunk: &Chunk) -> Option<Area> {
        let areas = self.raster_areas(stage, chunk, self.chunks.buffer_of_rasters().width());
        areas.reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
    }

    /// The bytes of the window that a chunk has of the raster of a stage; 0 for a stage
    /// that is no `load_raster`, and one whose raster no stage takes.
    pub(crate) fn window_bytes(&self, stage: usize, chunk: &Chunk) -> u64 {
        let Some(file) = self.rasters[stage].as_ref() else {
            return 0;
        };
        let area = self.raster_area(stage, chunk);
        let area = area.filter(|_| self.is_read(stage));
        area.map_or(0, |area| file.window_bytes(area))
    }

    /// The raster file of a stage; `None` for one that is no `load_raster`.
    pub fn raster(&self, stage: usize) -> Option<&RasterFile> {
        self.rasters.get(stage)?.as_ref()
    }

    /// Reads the window that a chunk needs of the raster of a `load_raster` (EN-33).
    /// It may wait for a file, and asks `check` between two parts whether to go on.
    pub(crate) fn read_raster<E: From<lasrust_io::Error>>(
        &self,
        stage: usize,
        chunk: &Chunk,
        check: impl FnMut() -> Result<(), E>,
    ) -> Result<RasterWindow, E> {
        let file = self
            .raster(stage)
            .ok_or_else(|| lasrust_io::Error::Catalog {
                reason: "a stage without a raster file reads one".into(),
            })?;
        // A chunk without a core region has none of it.
        let nowhere = [f64::INFINITY; 4];
        file.read(self.raster_area(stage, chunk).unwrap_or(nowhere), check)
    }

    /// Counts the chunks that read each source.
    fn count_readers(&self) {
        for chunk in self.chunks.iter().filter(|chunk| self.reads(chunk)) {
            for source in chunk.sources() {
                lock(&self.slots[source.index]).readers += 1;
            }
        }
    }

    /// Closes what was opened to plan the run, but for some sources that chunks
    /// read, the first of the catalog. Nothing is lost: no point was read, and
    /// what a chunk asked of a hierarchy it asks again.
    fn close(&self) {
        let mut kept = 0;
        for slot in &self.slots {
            let mut slot = lock(slot);
            if slot.readers > 0 && kept < KEPT_OPEN {
                kept += usize::from(slot.open.is_some());
            } else {
                slot.close();
            }
        }
    }

    /// Whether a source is a COPC file or an EPT dataset, by what the catalog
    /// knows.
    fn has_octree(&self, source: usize) -> bool {
        let kind = self.catalog.sources()[source].kind();
        matches!(kind, Some(SourceKind::Copc | SourceKind::Ept))
    }

    /// Why this run splits no chunk, whatever the chunk.
    fn keeps_whole(&self) -> Option<Whole> {
        if self.mode != Mode::Loaded {
            return Some(Whole::Mode);
        }
        let mut all = self.descriptions.iter().enumerate();
        let keeps = all.find_map(|(index, d)| Some((index, d.keeps_chunks?)));
        keeps.map(|(stage, why)| Whole::Stage(checks::name(self.pipeline, stage), why))
    }

    /// Splits the chunks that hold too many points (EN-12).
    fn split(&mut self) -> Result<(), ReadError> {
        let target = self.settings.split.target;
        let counts: Vec<bool> = (0..self.slots.len())
            .map(|i| {
                let points = self.catalog.sources()[i].point_count();
                self.has_octree(i) && points.is_none_or(|points| points > target)
            })
            .collect();
        if !counts.contains(&true) {
            return Ok(());
        }
        // What a chunk of a remote dataset reads, whose hierarchy is asked for
        // that and for no more (EN-14): by the source and the core region, which
        // is what the split asks for first.
        let key = |source: usize, area: &BoundingBox| (source, edges(area).map(f64::to_bits));
        let mut regions = HashMap::new();
        let is_remote = |i: usize| self.catalog.sources()[i].location().is_remote();
        if (0..counts.len()).any(|i| counts[i] && is_remote(i)) {
            for chunk in self.chunks.iter().filter(|chunk| self.reads(chunk)) {
                let own = chunk.sources().iter().find(|s| s.core);
                if let (Some(own), Some(area)) = (own, chunk.core().bounds())
                    && counts[own.index]
                    && is_remote(own.index)
                {
                    regions.insert(key(own.index, &area), chunk.region(own.index));
                }
            }
        }
        let mut opened = 0;
        // The nodes last listed.
        let mut listed: Option<(usize, Density)> = None;
        let mut chunks = self.chunks.clone();
        chunks.split(
            &self.settings.split,
            |index| {
                // One that cannot be opened gives its error with the estimate.
                counts[index].then_some(())?;
                match self.source(index) {
                    Ok(source) => source.octree(),
                    Err(_) => BoundingBox::new(0.0, 0.0, 1.0, 1.0).ok(),
                }
            },
            |index, area| -> Result<u64, ReadError> {
                let source = self.source(index)?;
                let region = regions.get(&key(index, area));
                let known = listed.as_ref().is_some_and(|(of, _)| *of == index);
                if !known {
                    // One after the other, and some of them stay open.
                    opened += 1;
                    if opened > KEPT_OPEN
                        && let Some((before, _)) = &listed
                    {
                        lock(&self.slots[*before]).close();
                    }
                }
                if !known || region.is_some() {
                    let region = region.copied().flatten();
                    listed = Some((index, self.density(&source, region)?));
                }
                let density = listed.as_ref().map(|(_, density)| density);
                let points = density.map_or(0.0, |d| source.points_within(d, area));
                Ok(whole_number(points.round()))
            },
        )?;
        self.chunks = chunks;
        Ok(())
    }

    /// Splits the chunks whose cells take more than the settings say (D438). They stay
    /// whole where there would be too many pieces: such a run warns of its memory (EN-25).
    fn split_into_squares(&mut self) {
        let squares = self.settings.squares.filter(|_| self.can_have_squares());
        let Some(Squares { side, within }) = squares else {
            return;
        };
        let mut chunks = self.chunks.clone();
        let is_too_large = |chunk: &Chunk| self.without_points(chunk).memory > within;
        if chunks.split_into_squares(side, is_too_large).is_ok() {
            self.chunks = chunks;
        }
    }

    /// Whether the run may split its chunks by their cells: it reads no point, has a chunk
    /// for each file, and writes the same with any chunks. Around its cells a filter has
    /// all that it takes, by the buffer (EN-15).
    pub(crate) fn can_have_squares(&self) -> bool {
        let keeps = self.descriptions.iter().any(|d| d.keeps_chunks.is_some());
        self.cells_decide() && !keeps && self.pipeline.catalog().chunk == 0.0
    }

    /// Why the chunks of a run that reads no point are whole though their cells take too
    /// much (D438).
    pub(crate) fn why_no_squares(&self) -> NoSquares {
        let mut all = self.descriptions.iter().enumerate();
        let keeps = all.find_map(|(index, d)| Some((index, d.keeps_chunks?)));
        let catalog = self.pipeline.catalog();
        if let Some((stage, why)) = keeps {
            NoSquares::Stage(checks::name(self.pipeline, stage), why)
        } else if has_queries(self.pipeline) {
            NoSquares::Queries
        } else if catalog.independent_files {
            NoSquares::IndependentFiles
        } else if catalog.chunk != 0.0 {
            NoSquares::Given
        } else {
            NoSquares::NoneFits
        }
    }

    /// Whether the chunks take what their cells do, and an option `chunk` would change it.
    fn cells_decide(&self) -> bool {
        let is_moved = self.pipeline.may_be_moved(self.descriptions.len());
        self.mode == Mode::NoPoints
            && !is_moved
            && !self.pipeline.catalog().independent_files
            && !has_queries(self.pipeline)
    }

    /// The same plan with its chunks split so, or whole.
    pub(crate) fn split_again(
        self,
        squares: Option<Squares>,
        inputs: &[Location],
    ) -> Result<Self, ReadError> {
        let settings = ReadSettings {
            squares,
            ..self.settings
        };
        let described = (self.descriptions, self.rasters);
        Self::of(
            self.pipeline,
            self.catalog,
            self.sources,
            settings,
            inputs,
            described,
        )
    }

    /// The side of the squares that chunks were split into for what their cells take;
    /// `None` when none was.
    pub fn squares(&self) -> Option<f64> {
        let side = self.settings.squares?.side;
        let mut chunks = self.chunks.iter();
        let is_split = self.mode == Mode::NoPoints && chunks.any(|c| c.piece().is_some());
        is_split.then_some(side)
    }

    /// The warning that chunks were cut, when a stage has one of something for each
    /// chunk (D333).
    fn cut(&self) -> Option<ReadWarning> {
        let stages = self.descriptions.iter().enumerate();
        let stages = stages.filter_map(|(index, d)| {
            let one = d.one_per_chunk?;
            Some((checks::name(self.pipeline, index), one))
        });
        let stages: Vec<_> = stages.collect();
        let target = self.settings.split.target;
        (!stages.is_empty()).then_some(ReadWarning::ChunksCut { target, stages })
    }

    /// The nodes of a source with an octree, those in a region of a remote
    /// dataset. Any other hierarchy is read whole whatever is asked for, and a
    /// query that leaves nodes out would rely on their cubes for the whole run
    /// (D132, D161), though this one only counts.
    fn density(
        &self,
        source: &OpenSource<'_>,
        region: Option<Region>,
    ) -> Result<Density, ReadError> {
        let mut density = Density::default();
        match source.reader() {
            Reader::Plain(_) => {}
            Reader::Copc(file) => {
                for node in source.nodes(file, None)? {
                    let key = node.key();
                    density.add(key.depth, key.x, key.y, node.point_count());
                }
            }
            Reader::Ept(dataset) => {
                for node in source.tiles(dataset, self.sources, region.as_ref())? {
                    let [x, y, _] = node.key().place();
                    density.add(node.key().depth(), x, y, node.points());
                }
            }
        }
        Ok(density)
    }

    /// The pipeline.
    pub fn pipeline(&self) -> &'c Pipeline {
        self.pipeline
    }

    /// The catalog, whose sources the chunks name by their places.
    pub fn catalog(&self) -> &'c Catalog {
        self.catalog
    }

    /// What opens the sources.
    pub fn sources(&self) -> &'c ByteSources {
        self.sources
    }

    /// The memory that the I/O layer takes of the budget (EN-23): none when every
    /// source is a local file, which is read without it.
    pub(crate) fn io_memory(&self) -> u64 {
        let sources = self
            .catalog
            .sources()
            .iter()
            .map(|source| source.location());
        let rasters = self.rasters.iter().flatten().map(RasterFile::location);
        if sources.chain(rasters).any(Location::is_remote) {
            self.sources.settings().scheduler.reserved_bytes()
        } else {
            0
        }
    }

    /// The mode of the run.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The chunks, in order, those that are split in their pieces, with the
    /// buffer and the queries that make none.
    pub fn chunks(&self) -> &Chunks {
        &self.chunks
    }

    /// The stages that get the points of a chunk in batches, while these are decoded, by
    /// their places: every one after the reader in a streaming run, and in a loaded run
    /// those up to the last that can delete points (EN-26), of those before the first that
    /// [cannot lead](Description::can_lead) or adds an attribute. The others of a loaded
    /// run get what these leave of the chunk, at once.
    ///
    /// Only what is deleted makes a chunk smaller. An attribute that is added to the
    /// batches makes them larger, and what they took stays with the allocator beside the
    /// chunk that is made of them (D376).
    pub fn in_batches(&self) -> Range<usize> {
        let first = self.reader().map_or(self.descriptions.len(), |r| r + 1);
        let after = &self.descriptions[first..];
        let count = match self.mode {
            Mode::NoPoints => 0,
            Mode::Streaming => after.len(),
            Mode::Loaded => {
                let stages = self.pipeline.stages()[first..].iter().zip(after);
                let leading =
                    stages.take_while(|(_, d)| d.can_lead() && d.attributes.adds.is_empty());
                let deletes = |stage: &Stage| matches!(stage.operation(), Operation::DeletePoints);
                let last = leading.enumerate().filter(|(_, (stage, _))| deletes(stage));
                last.last().map_or(0, |(at, _)| at + 1)
            }
        };
        first..first + count
    }

    /// The attributes to decode.
    pub fn decoded(&self) -> &Decoded {
        &self.decoded
    }

    /// Whether a stage goes by the points around a point (FX-17 to FX-24, ST-19), most of
    /// them of equal ones by the first.
    pub(crate) fn goes_by_neighbours(&self) -> bool {
        let mut loads = self.descriptions.iter().map(|d| d.loads);
        loads.any(|loads| {
            matches!(
                loads,
                Some(Loads::Cells | Loads::Neighbours | Loads::Densification)
            )
        })
    }

    /// What the stages say of themselves, in order.
    pub fn descriptions(&self) -> &[Description] {
        &self.descriptions
    }

    /// How far from the edge of what a chunk reads the points that a stage gets can be
    /// wrong, by the earlier stages that judged them by their neighbours (D344). It is in
    /// the coordinates that were read.
    pub(crate) fn judged(&self, stage: usize) -> f64 {
        self.judged.get(stage).copied().unwrap_or(0.0)
    }

    /// The files to write, every one claimed.
    pub fn outputs(&self) -> &Outputs {
        &self.outputs
    }

    /// The names that the run has taken, for the files that no stage writes: the
    /// log, the report ([`Claims::claim_text`]).
    pub fn claims(&self) -> MutexGuard<'_, Claims> {
        lock(&self.claims)
    }

    /// What was tolerated while the run was planned, in an order that only the
    /// run decides, but for what the catalog says of its sources
    /// ([`Catalog::warnings`]).
    pub fn warnings(&self) -> &[ReadWarning] {
        &self.warnings
    }

    /// What was tolerated in the sources opened so far, in the order of the
    /// catalog, but for what [`ReadPlan::warnings`] has. For the end of a run: it grows
    /// as chunks open theirs.
    pub fn warnings_of_sources(&self) -> Vec<ReadWarning> {
        let mut late = lock(&self.late).clone();
        late.sort_by_key(|(source, _)| *source);
        indexes::not_told(late, &self.warnings)
    }

    /// The pages of the hierarchies of COPC files that were left out so far
    /// (`--allow-missing`, IO-17), by the place of the file in the catalog, and the
    /// points of its header that no page lists. For the end of a run.
    pub fn missing_pages(&self) -> Vec<(usize, MissingPages, u64)> {
        let slots = self.slots.iter().enumerate();
        let missing = slots.filter_map(|(index, slot)| {
            let slot = lock(slot);
            let open = slot.open.as_ref().and_then(|open| open.missing());
            let (pages, points) = open.or_else(|| slot.missing.clone())?;
            Some((index, pages, points))
        });
        missing.collect()
    }

    /// The place of the reader among the stages.
    pub fn reader(&self) -> Option<usize> {
        let mut stages = self.pipeline.stages().iter();
        stages.position(|stage| matches!(stage.operation(), Operation::Reader(_)))
    }

    /// The stage, by its index, from which on a chunk is stopped (EN-47); `None`
    /// for a chunk that goes through all of them.
    pub fn stopped_at(&self, chunk: &Chunk) -> Option<usize> {
        let mut stages = self.pipeline.stages().iter();
        stages.position(|stage| match stage.operation() {
            Operation::StopIf(StopCondition::OutsideBox(b)) => {
                let (a, b) = (edges(&chunk.frame()), edges(b));
                // Strictly: boxes that share an edge do not meet.
                !(a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1])
            }
            Operation::StopIf(StopCondition::ChunkIdBelow(value)) => {
                i64::try_from(chunk.index()).is_ok_and(|i| i < i64::from(*value) - 1)
            }
            _ => false,
        })
    }

    /// Takes the chunks that an earlier run has done, which do nothing in this one.
    pub(crate) fn set_done(&mut self, done: Done) {
        self.done = done;
    }

    /// The chunks that an earlier run has done.
    pub(crate) fn done_before(&self) -> &Done {
        &self.done
    }

    /// The stage up to which a chunk runs in this run: that of
    /// [`stopped_at`](Self::stopped_at), and none for one that is done.
    pub(crate) fn runs_to(&self, chunk: &Chunk) -> Option<usize> {
        match self.done.contains_key(&chunk.place()) {
            true => Some(0),
            false => self.stopped_at(chunk),
        }
    }

    /// Whether the chunk of this place gets to a stage and is not stopped before it.
    pub(crate) fn gets_to(&self, place: usize, stage: usize) -> bool {
        let chunk = self.chunks.get(place);
        chunk.is_some_and(|chunk| self.stopped_at(&chunk).is_none_or(|at| at > stage))
    }

    /// Whether points of a chunk are read: a stage needs them, before the one
    /// that stops the chunk (EN-16, EN-47).
    pub fn reads(&self, chunk: &Chunk) -> bool {
        let stages = self.pipeline.stages().iter().zip(&self.descriptions);
        let mut before = stages.take(self.runs_to(chunk).unwrap_or(usize::MAX));
        self.mode != Mode::NoPoints
            && before.any(|(stage, d)| {
                d.reads_points && !matches!(stage.operation(), Operation::Reader(_))
            })
    }

    /// Whether the points of a chunk keep the X and Y that their sources give
    /// ([`PointCloud::source_places`](lasrust_core::PointCloud::source_places)): a
    /// stage puts them in cells (DM-29) or in the scale of the run (D308), or makes trees,
    /// which are known by them (D385), and a source has another scale or offset than the
    /// chunk, whose schema this is.
    pub fn keeps_places(&self, chunk: &Chunk, of_chunk: &SchemaOfChunk) -> bool {
        let stages = self.pipeline.stages().iter();
        let mut before = stages.take(self.stopped_at(chunk).unwrap_or(usize::MAX));
        let mut sources = of_chunk.schema.sources()[of_chunk.before..].iter();
        before.any(|stage| {
            let operation = stage.operation();
            operation.makes_raster() || operation.links().makes == Some(ProductKind::Trees)
        }) && sources.any(|source| source.coordinates()[..2] != [Conversion::Same; 2])
    }

    /// The stages that write the triangles that a chunk owns (ST-33, ST-34).
    pub(crate) fn writers_of_triangles(&self) -> impl Iterator<Item = usize> + '_ {
        let all = self.descriptions.iter().enumerate();
        all.filter_map(|(index, d)| (d.triangles != Files::None).then_some(index))
    }

    /// Whether the points of a chunk keep which chunk owns them
    /// ([`PointCloud::owners`](lasrust_core::PointCloud::owners)): a stage writes the
    /// triangles that the chunk owns, and it is one of several, which files that are run
    /// alone are not, but for their pieces.
    pub fn keeps_owners(&self, chunk: &Chunk) -> bool {
        let to = self.stopped_at(chunk).unwrap_or(usize::MAX);
        let is_alone = self.pipeline.catalog().independent_files && chunk.piece().is_none();
        self.chunks().len() > 1
            && !is_alone
            && self.writers_of_triangles().any(|writer| writer < to)
    }

    /// Who owns the points that a chunk reads, when they keep it: of the chunks that get to
    /// the stages that write triangles (D424), which are the same for all of them.
    pub(crate) fn owners(&self, chunk: &Chunk) -> Option<Owners<'_>> {
        let writer = self.writers_of_triangles().next()?;
        let counts = |place| self.gets_to(place, writer);
        self.keeps_owners(chunk)
            .then(|| Owners::new(self.chunks(), chunk, counts))
    }

    /// Whether a stage writes the points of the run to one file.
    fn writes_merged(&self, stage: usize) -> bool {
        self.descriptions[stage].product == Product::Points(Files::Merged)
    }

    /// Why a chunk is whole; `None` for a piece of one that was split (EN-12).
    pub fn whole(&self, chunk: &Chunk) -> Option<Whole> {
        if chunk.piece().is_some() {
            return None;
        }
        if let Some(whole) = &self.whole {
            return Some(whole.clone());
        }
        let mut own = chunk.sources().iter().filter(|s| s.core);
        Some(if self.pipeline.catalog().chunk != 0.0 {
            Whole::Grid
        } else if matches!(chunk.query(), Some(Query::Circle { .. })) {
            Whole::Circle
        } else {
            match (own.next(), own.next()) {
                (Some(own), None) if self.has_octree(own.index) => {
                    // Known when it was opened to be split.
                    if lock(&self.slots[own.index]).is_plain {
                        Whole::NoOctree
                    } else {
                        Whole::Fits
                    }
                }
                (_, Some(_)) => Whole::Sources,
                _ => Whole::NoOctree,
            }
        })
    }

    /// The source at a place in the catalog, opened now unless it is. It stays
    /// open until the last chunk that reads it is [`done`](Self::done). Another
    /// thread that asks for it meanwhile waits.
    ///
    /// # Errors
    ///
    /// Those of [`OpenSource::open`]. One that is of this source alone, such as
    /// damage, is given again by every later call, and the source not asked
    /// for; after one that concerns the run the next call tries again.
    pub fn source(&self, index: usize) -> Result<SharedSource<'c>, ReadError> {
        let mut slot = lock(&self.slots[index]);
        if let Some(open) = &slot.open {
            return Ok(Arc::clone(open));
        }
        if let Some(error) = &slot.failed {
            return Err(ReadError::Unopened(Arc::clone(error)));
        }
        let depth = depth(self.pipeline);
        let missing = self.settings.allow_missing;
        let opened = OpenSource::open(self.catalog, index, self.sources, depth, missing);
        let (open, mut warnings) = match opened {
            Err(ReadError::Source(error)) if !error.concerns_run() => {
                let error = slot.failed.insert(Arc::new(error));
                return Err(ReadError::Unopened(Arc::clone(error)));
            }
            opened => opened?,
        };
        if indexes::makes_anew(self.pipeline) {
            // Said of an index that is replaced before the run reads.
            warnings.retain(|warning| !indexes::is_of_index(warning));
        }
        let open = Arc::new(open);
        slot.open = Some(Arc::clone(&open));
        slot.is_plain = matches!(open.reader(), Reader::Plain(_));
        drop(slot);
        let mut late = lock(&self.late);
        // Opened again after the split, it says the same.
        if !late.iter().any(|(of, _)| *of == index) {
            late.extend(warnings.into_iter().map(|warning| (index, warning)));
        }
        Ok(open)
    }

    /// Opens those of these sources that are not, side by side: a remote file
    /// takes round trips, during which the others can be asked for. After an
    /// error that concerns the run no more are asked for. Gives the errors.
    fn open(&self, sources: &[usize]) -> HashMap<usize, ReadError> {
        let is_closed = |i: &&usize| lock(&self.slots[**i]).open.is_none();
        let closed: Vec<usize> = sources.iter().filter(is_closed).copied().collect();
        let errors = Mutex::default();
        let next = AtomicUsize::new(0);
        let work = || {
            while let Some(&index) = closed.get(next.fetch_add(1, Ordering::Relaxed)) {
                if let Err(error) = self.source(index) {
                    if error.concerns_run() {
                        next.store(closed.len(), Ordering::Relaxed);
                    }
                    lock::<HashMap<_, _>>(&errors).insert(index, error);
                }
            }
        };
        std::thread::scope(|scope| {
            let mut others = Vec::new();
            for _ in 1..closed.len().min(OPENERS) {
                // One less when the system gives none: this thread opens them all.
                others.extend(std::thread::Builder::new().spawn_scoped(scope, work));
            }
            work();
            join(others);
        });
        errors.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    /// A chunk needs its sources no more: it ended, or will not run. To be told
    /// once for each chunk that [`reads`](Self::reads) points. A source that no
    /// other chunk to come reads is closed, once what holds it lets go.
    pub fn done(&self, chunk: &Chunk) {
        for source in chunk.sources() {
            let mut slot = lock(&self.slots[source.index]);
            slot.readers = slot.readers.saturating_sub(1);
            if slot.readers == 0 {
                slot.close();
            }
        }
    }

    /// Closes a source whose file or index was replaced: what opens it next finds the
    /// new one.
    pub(crate) fn replaced(&self, source: usize) {
        let mut slot = lock(&self.slots[source]);
        slot.close();
        slot.failed = None;
    }

    /// The source that decides the schema of a chunk, by its place in the catalog
    /// ([`SchemaOfChunk::first`]), without making the schema.
    pub(crate) fn decides(&self, chunk: &Chunk) -> usize {
        self.of_run.unwrap_or_else(|| Self::first_of(chunk))
    }

    /// The source that decides the schema of a chunk by itself (DM-9).
    pub(crate) fn first_of(chunk: &Chunk) -> usize {
        let sources = chunk.sources();
        let first = sources.iter().find(|s| s.core).or(sources.first());
        // A chunk reads a source at least: that of its file, square or query.
        first.map_or(0, |source| source.index)
    }

    /// The schema of the points of a chunk, and how those of each of its sources
    /// become it (DM-9, D193 to D195). It is made anew by each call, and can take
    /// megabytes for sources of thousands of attributes.
    ///
    /// # Errors
    ///
    /// Sources that do not go together, which [`new`](Self::new) found, and
    /// a run that reads no points.
    pub fn chunk_schema(&self, chunk: &Chunk) -> Result<SchemaOfChunk, ReadError> {
        let own = Self::first_of(chunk);
        let first = self.of_run.unwrap_or(own);
        let sources = self.catalog.sources();
        let of = |index: usize, only_buffer: bool| {
            let source = &sources[index];
            let location = source.location();
            let schema = source.schema().ok_or_else(|| lasrust_io::Error::Catalog {
                reason: format!("the header of {location} was not read"),
            })?;
            Ok::<_, ReadError>(ChunkSource {
                location,
                schema,
                only_buffer,
            })
        };
        let mut all = Vec::with_capacity(chunk.sources().len() + 1);
        if first != own {
            all.push(of(first, false)?);
        }
        let before = all.len();
        for source in chunk.sources() {
            all.push(of(source.index, !source.core)?);
        }
        let schema = ChunkSchema::new(&all, &self.decoded.all, &self.decoded.in_buffer)?;
        Ok(SchemaOfChunk {
            schema,
            before,
            first,
        })
    }

    /// What a chunk reads: the units of each of its sources, and what they take.
    /// Opens the sources that are not, and asks the hierarchy of an octree
    /// ([`OpenSource::units`]).
    ///
    /// # Errors
    ///
    /// Those of [`source`](Self::source), of [`OpenSource::units`] and of
    /// [`chunk_schema`](Self::chunk_schema), and [`ReadError::TooManyPoints`] for
    /// a loaded chunk of more points than a cloud holds (DM-12).
    pub fn units(&self, chunk: &Chunk) -> Result<ChunkReads, ReadError> {
        let mut sources = Vec::with_capacity(chunk.sources().len());
        for source in chunk.sources() {
            let open = self.source(source.index)?;
            sources.push(open.units(self.sources, chunk, source.index)?);
        }
        let all = sources.iter().map(|units| units.estimate);
        let reads = all.fold(Estimate::default(), Estimate::with);
        if self.mode == Mode::Loaded && reads.kept > MAX_POINTS as f64 {
            return Err(ReadError::TooManyPoints {
                chunk: chunk.name().to_owned(),
                points: reads.kept,
            });
        }
        let estimate = self.estimate(chunk, reads)?;
        Ok(ChunkReads { sources, estimate })
    }

    /// The cells around the region of a chunk that the stage at a place writes into the
    /// raster of the run, for those that lie in the region of no chunk (DM-30, D356).
    pub(crate) fn cells_beyond(&self, stage: usize) -> u32 {
        self.beyond[stage]
    }

    /// The size of the cells of the raster that a stage makes, `None` when it makes none.
    pub(crate) fn cell(&self, stage: usize) -> Option<f64> {
        describe::cell(self.pipeline, stage, |stage| {
            Some(self.raster(stage)?.cell())
        })
    }

    /// What the stages do to the coordinates of the points, and the CRS where each is.
    pub(crate) fn moves(&self) -> &Moves {
        &self.moves
    }

    /// The metres in one unit of the coordinates where a stage is: 1 without a CRS
    /// that says it (D253, D309).
    pub fn metres_of_unit(&self, stage: usize) -> f64 {
        self.units.get(stage).copied().unwrap_or(1.0)
    }

    /// The metres in one unit of the heights where a stage is: 1 without a CRS that says
    /// it (D342).
    pub fn metres_of_height(&self, stage: usize) -> f64 {
        self.units_of_heights.get(stage).copied().unwrap_or(1.0)
    }

    /// The bytes of the triangulation that a stage makes of so many points of a chunk and
    /// its buffer for itself alone: one that finds the ground (ST-19), or the surface of a
    /// `spikefree` (AL-9). Where a matrix has moved the points included.
    fn triangulated(&self, stage: usize, chunk: &Chunk, points: f64) -> u64 {
        let memory = &self.descriptions[stage].memory;
        if memory.densification.is_none() && memory.surface.is_none() {
            return 0;
        }
        let moved = self.moves.before(stage);
        let moved = moved.and_then(|_| self.box_at(stage, chunk, 0.0));
        let core = moved.unwrap_or(chunk.frame());
        let reach = self.chunks.buffer_of(chunk).reach();
        let bounds = BoundingBox::new(
            core.xmin() - reach,
            core.ymin() - reach,
            core.xmax() + reach,
            core.ymax() + reach,
        );
        let points = whole_number(points);
        let Ok(bounds) = bounds else { return u64::MAX };
        let ground = memory.densification.as_ref();
        let ground = ground.map_or(0, |of| ptd::memory(points, &bounds, of));
        let sides = [bounds.xmax() - bounds.xmin(), bounds.ymax() - bounds.ymin()];
        let surface = memory.surface.as_ref();
        ground.max(surface.map_or(0, |of| Surface::memory(points, sides, of)))
    }

    /// The bytes that the estimate of a chunk has for its cloths (ST-18): those of the
    /// largest, since each goes with its stage.
    pub(crate) fn cloth_memory(&self, chunk: &Chunk) -> u64 {
        let stopped = self.runs_to(chunk).unwrap_or(usize::MAX);
        let all = self.descriptions.iter().enumerate().take(stopped);
        let cloths = all.filter_map(|(stage, d)| Some(self.cloth(stage, chunk, &d.memory.cloth?)));
        cloths.max().unwrap_or(0)
    }

    /// The bytes of the cloth of the stage at a place over a chunk and its buffer
    /// (ST-18), where a matrix has moved the points included.
    fn cloth(&self, stage: usize, chunk: &Chunk, of: &csf::Parameters) -> u64 {
        // Nothing lies in a core region that is empty.
        let Some(core) = self.box_at(stage, chunk, 0.0) else {
            return 0;
        };
        let reach = self.chunks.buffer_of(chunk).reach();
        let bounds = BoundingBox::new(
            core.xmin() - reach,
            core.ymin() - reach,
            core.xmax() + reach,
            core.ymax() + reach,
        );
        // Of one that is too large the stage makes nothing, and says so.
        let most = csf::most_memory(of);
        bounds.map_or(most, |bounds| csf::memory(&bounds, of).min(most))
    }

    /// The area of the cells that the stage at a place has for a chunk: that of the core
    /// region, or, where a matrix has moved the points, of the box that holds it then.
    pub(crate) fn area_at(&self, stage: usize, chunk: &Chunk) -> f64 {
        if self.moves.before(stage).is_none() {
            return chunk.core().area();
        }
        let moved = self.box_at(stage, chunk, 0.0);
        moved.map_or_else(
            || chunk.core().area(),
            |b| (b.xmax() - b.xmin()) * (b.ymax() - b.ymin()),
        )
    }

    /// The area of the cells that the stage at a place gives to later ones for a chunk:
    /// that of the box around the core region and its buffer (DM-30), where a matrix has
    /// moved the points the box that holds it then.
    fn product_area(&self, stage: usize, chunk: &Chunk) -> f64 {
        let around = self.box_at(stage, chunk, self.chunks.buffer_of(chunk).width());
        around.map_or(0.0, |b| (b.xmax() - b.xmin()) * (b.ymax() - b.ymin()))
    }

    /// The box of the core region with `by` more on each side where the stage at a place
    /// is, after the matrices before it; `None` without one.
    fn box_at(&self, stage: usize, chunk: &Chunk, by: f64) -> Option<BoundingBox> {
        let core = chunk.core().bounds()?;
        let core = BoundingBox::new(
            core.xmin() - by,
            core.ymin() - by,
            core.xmax() + by,
            core.ymax() + by,
        );
        let core = core.ok()?;
        let Some(motion) = self.moves.before(stage) else {
            return Some(core);
        };
        // Heights that no header has told count as 0: they matter to a tilt alone.
        let mut heights = [f64::INFINITY, f64::NEG_INFINITY];
        for source in chunk.sources() {
            if let Some([low, high]) = self.catalog.sources()[source.index].z() {
                heights = [heights[0].min(low), heights[1].max(high)];
            }
        }
        if heights[0] > heights[1] {
            heights = [0.0; 2];
        }
        let [low, high] = motion.bounds(
            [core.xmin(), core.ymin(), heights[0]],
            [core.xmax(), core.ymax(), heights[1]],
        );
        BoundingBox::new(low[0], low[1], high[0], high[1]).ok()
    }

    /// The bytes that the product of the stage at a place may hold for a chunk of which it
    /// got so many points, by what the stage says of itself: they are in the estimate.
    pub(crate) fn product_memory(&self, stage: usize, chunk: &Chunk, points: u64) -> u64 {
        let memory = &self.descriptions[stage].memory;
        // The area of a region without end is none too.
        let area = match memory.product_per_area > 0.0 {
            true => memory.product_per_area * self.product_area(stage, chunk),
            false => 0.0,
        };
        // Saturates.
        ((memory.product_per_point * points as f64 + area) as u64)
            .saturating_add(self.window_bytes(stage, chunk))
    }

    /// So many bytes for each unit of the area of a chunk at a stage.
    fn of_area(&self, stage: usize, chunk: &Chunk, bytes: f64) -> f64 {
        // The area of a region without end is none too.
        if bytes > 0.0 {
            bytes * self.area_at(stage, chunk)
        } else {
            0.0
        }
    }

    /// The bytes of the cells that a stage has for a chunk, those for later stages among
    /// them.
    fn cells_of(&self, stage: usize, chunk: &Chunk) -> f64 {
        let memory = &self.descriptions[stage].memory;
        let of_window = memory.product_per_area + memory.taken_per_area;
        let mut cells = self.of_area(stage, chunk, memory.per_area);
        if memory.working_per_area == 0.0 {
            cells += self.beyond_cells(stage, chunk);
        }
        if of_window > 0.0 {
            cells += of_window * self.product_area(stage, chunk);
        }
        cells
    }

    /// What the tiles of the raster of a stage take beyond its cells, where a chunk has a
    /// file of its own.
    fn beyond_cells(&self, stage: usize, chunk: &Chunk) -> f64 {
        let tiles = self.descriptions[stage].memory.in_tiles;
        let of = tiles.zip(self.box_at(stage, chunk, 0.0));
        of.map_or(0.0, |(tiles, core)| {
            tiles.beyond_cells(&core, self.area_at(stage, chunk))
        })
    }

    /// The most that one of the stages before `stopped` works in for a chunk, with the
    /// tiles of a raster that it writes and lets go.
    fn working(&self, chunk: &Chunk, stopped: usize) -> f64 {
        let stages = self.descriptions.iter().enumerate().take(stopped);
        let works = stages.filter(|(_, d)| d.memory.working_per_area > 0.0);
        let each = works.map(|(at, d)| {
            self.of_area(at, chunk, d.memory.working_per_area) + self.beyond_cells(at, chunk)
        });
        each.fold(0.0, f64::max)
    }

    /// The bytes of each window of a raster file that a chunk has before it is stopped,
    /// and of one while it is read.
    fn windows(&self, chunk: &Chunk, stopped: usize) -> f64 {
        let stages = 0..self.rasters.len().min(stopped);
        let (mut windows, mut reading) = (0, 0);
        for stage in stages.filter(|stage| self.is_read(*stage)) {
            if let Some(file) = &self.rasters[stage] {
                windows += self.window_bytes(stage, chunk);
                reading = file.reading_bytes().max(reading);
            }
        }
        windows as f64 + reading as f64
    }

    /// What a chunk takes that reads no point: its cells (D433).
    pub(crate) fn without_points(&self, chunk: &Chunk) -> ChunkEstimate {
        let stopped = self.runs_to(chunk).unwrap_or(usize::MAX);
        let stages = 0..self.descriptions.len().min(stopped);
        let cells: f64 = stages.map(|stage| self.cells_of(stage, chunk)).sum();
        ChunkEstimate {
            memory: whole_number(
                cells + self.working(chunk, stopped) + self.windows(chunk, stopped),
            ),
            ..ChunkEstimate::default()
        }
    }

    /// Whether a chunk that reads no point takes memory: that of its cells.
    pub(crate) fn has_cells(&self) -> bool {
        let mut chunks = self.chunks.iter();
        chunks.any(|chunk| self.without_points(&chunk).memory > 0)
    }

    /// The largest value of the option `chunk`, 1, 2 or 5 with zeros, with which a plan of
    /// this run `fits`. Each is planned as a run plans it, so that it holds wherever the
    /// rasters lie and the chunks begin (D433).
    pub(crate) fn chunk_that_fits(&self, fits: impl Fn(&ReadPlan<'_>) -> bool) -> Smaller {
        if !self.cells_decide() {
            return Smaller::Unknown;
        }
        for size in self.sizes() {
            let pipeline = self.pipeline.with_chunk(size);
            let rasters = self.rasters.iter();
            let rasters: Vec<_> = rasters
                .map(|r| r.as_ref().map(RasterFile::to_plan))
                .collect();
            let cell_of = |stage: usize| Some(rasters[stage].as_ref()?.cell());
            let described = (describe_with(&pipeline, cell_of), rasters);
            let (catalog, sources) = (self.catalog, self.sources);
            let plan = ReadPlan::of(&pipeline, catalog, sources, self.settings, &[], described);
            // A run may be refused with such chunks, as one with more files than it may have.
            let Ok(plan) = plan else { continue };
            if fits(&plan) {
                return Smaller::Such(size);
            }
        }
        Smaller::None
    }

    /// The sides of chunks that are worth a try where cells decide, the largest first: 1, 2
    /// or 5 with zeros.
    pub(crate) fn sizes(&self) -> Vec<f64> {
        /// With more chunks than so many a value is not tried: planning takes long.
        const MOST: f64 = 200_000.0;
        let sides = |of: &BoundingBox| [of.xmax() - of.xmin(), of.ymax() - of.ymin()];
        let chunks = self.chunks.iter().filter_map(|c| c.core().bounds());
        let longest = chunks.flat_map(|b| sides(&b)).fold(0.0, f64::max);
        let power = longest.log10().ceil();
        let sizes = (0..=9).flat_map(|less| {
            let unit = 10f64.powi(power as i32 - less);
            [5.0, 2.0, 1.0].map(|size| size * unit)
        });
        // Much less than what is read around a chunk, or less than a cell, helps little.
        let cells = self.rasters.iter().flatten().flat_map(RasterFile::cell);
        let least = cells.fold(f64::INFINITY, f64::min);
        let least = least.max(self.chunks.buffer().reach() / 10.0);
        let is_few = |size: &f64| {
            let sources = self.catalog.sources().iter().map(|source| source.bounds());
            let count = sources.map(|b| sides(&b).map(|side| side / size + 1.0));
            count.map(|[x, y]| x * y).sum::<f64>() <= MOST
        };
        let sizes = sizes.filter(|size| (least..longest).contains(size));
        sizes.take_while(is_few).collect()
    }

    /// The memory of a chunk that reads this.
    fn estimate(&self, chunk: &Chunk, reads: Estimate) -> Result<ChunkEstimate, ReadError> {
        let of_chunk = self.chunk_schema(chunk)?;
        let places = if self.keeps_places(chunk, &of_chunk) {
            SourcePlaces::BYTES as f64
        } else {
            0.0
        };
        let owners = if self.keeps_owners(chunk) {
            Owner::BYTES as f64
        } else {
            0.0
        };
        let beside = places + owners;
        let schema = of_chunk.schema;
        let schemas = checks::schemas(self.pipeline, &self.moves, schema.schema());
        let stopped = self.runs_to(chunk).unwrap_or(usize::MAX);
        let stages = schemas.iter().zip(&self.descriptions).take(stopped);
        let with_stage =
            |(schema, d): (&Schema, &Description)| width(schema) + d.memory.for_schema(schema);
        // Points are decoded into the attributes of their source that the chunk
        // reads, which are no wider than those of the chunk but where a number
        // is converted.
        let mut in_unit = width(schema.schema());
        let mut per_point = in_unit;
        let leading = self.in_batches();
        let leading = leading.start..leading.end.min(stopped);
        if self.mode == Mode::Loaded && !leading.is_empty() {
            // The stages that lead hold a unit beside what they left of the others: the
            // points come together, a batch after the other, as they leave them. How many
            // they delete is not known before. A column more is there where the points of
            // the sources are put in another order (D345), and is counted for all, as it is
            // for the reader where no stage leads.
            let of_units = stages.clone().take(leading.end).skip(leading.start);
            in_unit = of_units.map(with_stage).fold(in_unit, f64::max) + beside;
            let left = schemas.get(leading.end).unwrap_or(schema.schema());
            let joining = Memory {
                compacts: true,
                ..Memory::default()
            };
            let of_chunk = stages.skip(leading.end).map(with_stage);
            per_point = of_chunk.fold(width(left) + joining.for_schema(left), f64::max);
        } else {
            per_point = stages.map(with_stage).fold(per_point, f64::max);
        }
        let (mut cells, mut gathered, mut held) = (0.0, 0.0, 0.0);
        let mut products = 0.0;
        let mut triangulated = 0;
        for (index, d) in self.descriptions.iter().enumerate().take(stopped) {
            cells += self.cells_of(index, chunk);
            // A patch has the cells of the chunk or those of its points alone.
            let all = self.of_area(index, chunk, d.memory.patch_per_area);
            let of_point = d.memory.patch_per_point;
            let of_points = of_point * reads.kept;
            if self.mode == Mode::Streaming {
                // Twice when it goes from one form to the other.
                gathered += of_points.min(2.0 * all);
            } else if of_points < all {
                held += of_point;
            } else {
                cells += all;
            }
            products += d.memory.product_per_point;
            triangulated = triangulated.max(self.triangulated(index, chunk, reads.kept));
        }
        // Products stay, whichever stage needs most.
        per_point += held + products + beside;
        let decoding = reads.largest_bytes as f64 + reads.largest_points as f64 * in_unit;
        let points = match self.mode {
            Mode::NoPoints => 0.0,
            Mode::Streaming => reads.largest_points as f64,
            Mode::Loaded => reads.kept,
        };
        let batch = points * per_point + decoding;
        // Each goes with its stage: two are never there together.
        let laid = self.cloth_memory(chunk).max(triangulated);
        let cells = cells + self.working(chunk, stopped);
        let memory = batch + cells + self.windows(chunk, stopped) + laid as f64;
        Ok(ChunkEstimate {
            reads,
            memory: whole_number(memory),
            decoding: whole_number(decoding),
            batch: whole_number(batch),
            per_point,
            laid,
            gathered: whole_number(gathered),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::SQRT_2;

    use super::{
        Moves, RasterFile, ReadPlan, ReadSettings, farthest_y, metres_of_height, needs,
        open_rasters, rounded_up, whole_number,
    };
    use crate::describe::{BufferNeed, Description, describe};
    use crate::pipeline::{self, Pipeline, Query};
    use crate::runner::tests::Directory;
    use lasrust_core::{BoundingBox, Crs};
    use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};

    #[test]
    fn a_size_is_rounded_up() {
        for (number, size) in [
            (14.21, "14.3"),
            (14.2, "14.3"),
            (0.000_123_4, "0.000124"),
            (1234.0, "1240"),
            (999.6, "1000"),
            (1.0, "1.01"),
        ] {
            assert_eq!(rounded_up(number).to_string(), size);
        }
    }

    /// EN-24: the products of all stages stay until the chunk ends, whichever stage
    /// needs most beside the points.
    #[test]
    #[cfg_attr(miri, ignore = "reads a file")]
    fn the_products_of_a_chunk_count_in_its_estimate() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/lasr/Example.las"
        );
        let text = serde_json::json!({"pipeline": [
            {"algoname": "build_catalog", "files": [file]}, {"algoname": "reader"},
            {"algoname": "summarise", "metrics": ["z_max"]}, {"algoname": "filter"},
        ]});
        let pipeline = pipeline::read(text.to_string().as_bytes())
            .unwrap()
            .pipeline;
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
        let settings = ReadSettings::default();
        let mut plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
        let of = |plan: &ReadPlan<'_>| {
            let estimate = plan.units(&plan.chunks().get(0).unwrap()).unwrap().estimate;
            (estimate.memory, estimate.reads.kept as u64)
        };
        let (before, points) = of(&plan);
        plan.descriptions[1].memory.product_per_point = 100.0;
        plan.descriptions[2].memory.product_per_point = 10.0;
        assert!(points > 0);
        assert_eq!(of(&plan).0, before + 110 * points);
    }

    /// D253: a fixed need is a length in metres, in the unit of the CRS where the stage
    /// is. D309: of degrees, those of longitude at the latitude farthest from the equator.
    #[test]
    fn a_need_in_metres_is_converted_to_the_unit_of_the_points() {
        let text = br#"{"pipeline":[{"algoname":"build_catalog","files":["a.las"]},
            {"algoname":"reader"},{"algoname":"info"},{"algoname":"set_crs","epsg":2949},
            {"algoname":"info"}]}"#;
        let pipeline = pipeline::read(text).unwrap().pipeline;
        let mut descriptions = describe(&pipeline);
        for at in [1, 3] {
            descriptions[at].buffer = Some(BufferNeed {
                by_area: 1.0,
                ..BufferNeed::of_metres(20.0)
            });
        }
        // Geographic, at 60 degrees and beyond the pole; without a CRS; US survey feet.
        let feet = 20.0 * 3937.0 / 1200.0;
        let pole = 20.0 / (111_320.0 * 89.0_f64.to_radians().cos());
        for (epsg, latitude, first) in [
            (Some(4326), 0.0, 20.0 / 111_320.0),
            (Some(4326), 60.0, 40.0 / 111_320.0),
            (Some(4326), -60.0, 40.0 / 111_320.0),
            (Some(4326), 5e6, pole),
            (None, 60.0, 20.0),
            (Some(2229), 60.0, feet),
        ] {
            let crs = epsg.map(|code| Crs::given(Some(code), None).unwrap().unwrap().crs);
            let (needs, judged) = needs(
                &pipeline,
                &moves(&pipeline, crs.as_ref(), latitude),
                &descriptions,
            );
            assert!(judged.iter().all(|&distance| distance == 0.0));
            assert!(
                (needs[1].distance - first - 1.0).abs() < 1e-9,
                "{epsg:?} {needs:?}"
            );
            assert_eq!(needs[3].distance, 21.0);
            assert_eq!(needs[2].distance, 0.0);
        }
        // When the first of them changes points, those that come later are wrong as far
        // from the edge as it needs (D344).
        descriptions[1].product = crate::describe::Product::None;
        let (needs, judged) = super::needs(&pipeline, &moves(&pipeline, None, 0.0), &descriptions);
        assert_eq!(judged[..2], [0.0; 2]);
        // With the tolerance of a cell, if it has one.
        assert_eq!(judged[2..], [needs[1].reach(); 2]);
        assert_eq!([needs[1].distance, needs[3].distance], [21.0, 42.0]);
    }

    /// D342: of heights that a vertical CRS has, those of the coordinates beside it, or
    /// metres.
    #[test]
    fn the_unit_of_the_heights_is_that_of_the_vertical_crs() {
        let foot = 1200.0 / 3937.0;
        for (horizontal, vertical, metres) in [
            (None, None, 1.0),
            (Some(26917), None, 1.0),
            (Some(2229), None, foot),
            (Some(2229), Some(5703), 1.0),
            (Some(2229), Some(6360), foot),
            (Some(26917), Some(8228), 0.3048),
            // A vertical code that is not known.
            (Some(2229), Some(5030), foot),
        ] {
            let crs = Crs::from_codes(horizontal, vertical);
            assert_eq!(
                metres_of_height(Some(&crs)),
                metres,
                "{horizontal:?} {vertical:?}"
            );
        }
        assert_eq!(metres_of_height(None), 1.0);
    }

    /// A turn about z by degrees that scales x, and moves.
    fn turn((degrees, scale): (f64, f64)) -> [f64; 16] {
        let (s, c) = degrees.to_radians().sin_cos();
        [
            c * scale,
            -s,
            0.,
            5.,
            s * scale,
            c,
            0.,
            9.,
            0.,
            0.,
            1.,
            0.,
            0.,
            0.,
            0.,
            1.,
        ]
    }

    /// The pipeline with a `filter` behind these matrices, each a [`turn`], over these
    /// files, and its descriptions with a need of the filter.
    fn behind(
        files: &[String],
        turns: &[(f64, f64)],
        need: BufferNeed,
    ) -> (Pipeline, Vec<Description>) {
        let matrices: Vec<_> = turns.iter().copied().map(turn).collect();
        behind_all(files, &matrices, need)
    }

    fn behind_all(
        files: &[String],
        matrices: &[[f64; 16]],
        need: BufferNeed,
    ) -> (Pipeline, Vec<Description>) {
        let mut all = vec![
            serde_json::json!({"algoname": "build_catalog", "files": files}),
            serde_json::json!({"algoname": "reader"}),
        ];
        for (index, matrix) in matrices.iter().enumerate() {
            let uid = index.to_string();
            all.push(
                serde_json::json!({"algoname": "load_matrix", "matrix": matrix,
                "check": false, "uid": uid}),
            );
            all.push(serde_json::json!({"algoname": "transform_with", "connect": uid}));
        }
        all.push(serde_json::json!({"algoname": "filter"}));
        let text = serde_json::json!({ "pipeline": all }).to_string();
        let pipeline = pipeline::read(text.as_bytes()).unwrap().pipeline;
        let mut descriptions = describe(&pipeline);
        descriptions.last_mut().unwrap().buffer = Some(need);
        (pipeline, descriptions)
    }

    /// What is known before the sources are.
    fn moves(pipeline: &Pipeline, crs: Option<&Crs>, latitude: f64) -> Moves {
        Moves::new(pipeline, crs, latitude, None, &mut Vec::new()).unwrap()
    }

    /// Of a pipeline without a `load_raster`.
    fn no_rasters(pipeline: &Pipeline) -> Vec<Option<RasterFile>> {
        pipeline.stages().iter().map(|_| None).collect()
    }

    /// The matrices before a stage, the first of them first: a scale and then a turn is
    /// not a turn and then a scale.
    #[test]
    fn matrices_move_in_the_order_of_their_stages() {
        let both = [(0.0, 3.0), (90.0, 1.0)];
        let (pipeline, _) = behind(&["a.las".into()], &both, BufferNeed::default());
        let moved = |stage: usize| {
            let matrix = pipeline.matrix_before(stage)?;
            Some(matrix.point([1.0, 2.0, 7.0]).map(f64::round))
        };
        // To x 3 + 5 and y 2 + 9; and that turned to -11 + 5 and 8 + 9.
        let expected = [None, None, None, Some([8., 11., 7.]), Some([8., 11., 7.])];
        assert_eq!([0, 1, 2, 3, 4].map(moved), expected);
        assert_eq!(moved(5), Some([-6., 17., 7.]));
    }

    /// EN-24: what the plan has counted for a product behind a matrix: the cells over the
    /// box of the moved points, by their heights where it tilts, and what goes by point.
    #[test]
    #[cfg_attr(miri, ignore = "reads files")]
    fn what_a_product_may_hold_behind_a_matrix() {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let file = [format!("{data}/edges/tiles/west.las")];
        // x becomes z and z becomes -x.
        let mut tilt = [0.0; 16];
        (tilt[2], tilt[5], tilt[8], tilt[15]) = (1.0, 1.0, -1.0, 1.0);
        let of = |matrices: &[[f64; 16]]| {
            let (pipeline, mut descriptions) = behind_all(&file, matrices, BufferNeed::default());
            let last = descriptions.last_mut().unwrap();
            last.buffer = None;
            (last.memory.product_per_area, last.memory.product_per_point) = (2.0, 8.0);
            let sources = ByteSources::new(HttpSettings::default(), Environment::default());
            let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
            let settings = ReadSettings::default();
            let described = (descriptions, no_rasters(&pipeline));
            let plan =
                ReadPlan::of(&pipeline, &catalog, &sources, settings, &[], described).unwrap();
            let chunk = plan.chunks().get(0).unwrap();
            let core = chunk.core().bounds().unwrap();
            let heights = catalog.sources()[0].z().unwrap();
            let size = [
                core.xmax() - core.xmin(),
                core.ymax() - core.ymin(),
                heights[1] - heights[0],
            ];
            let stage = pipeline.stages().len() - 1;
            let held = [0, 1000].map(|points| plan.product_memory(stage, &chunk, points));
            // The reader makes none.
            assert_eq!(plan.product_memory(0, &chunk, 1000), 0);
            (held, size)
        };
        let near = |found: u64, expected: f64| {
            assert!((found as f64 - expected).abs() <= 1.0, "{found} {expected}");
        };
        let ([cells, all], [width, height, _]) = of(&[]);
        near(cells, 2.0 * width * height);
        assert_eq!(all, cells + 8000);
        let ([cells, all], _) = of(&[turn((0.0, 100.0))]);
        near(cells, 200.0 * width * height);
        assert_eq!(all, cells + 8000);
        let ([cells, _], [_, height, depth]) = of(&[tilt]);
        assert!(depth > 1.0);
        near(cells, 2.0 * depth * height);
    }

    /// EN-24, DM-30: the raster that a stage gives to later ones has the cells of the
    /// buffer too, which can be many more than those of the core region.
    #[test]
    #[cfg_attr(miri, ignore = "reads a file")]
    fn a_raster_for_later_stages_counts_with_its_buffer() {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let file = format!("{data}/edges/tiles/west.las");
        let estimate = |buffer: f64, is_taken: bool| {
            let mut stages = vec![
                serde_json::json!({"algoname": "build_catalog", "files": [file], "chunk": 20,
                    "buffer": buffer}),
                serde_json::json!({"algoname": "reader"}),
                serde_json::json!({"algoname": "rasterize", "uid": "r", "res": 0.1,
                    "method": ["max", "count"]}),
            ];
            if is_taken {
                stages.push(serde_json::json!({"algoname": "transform_with", "connect": "r"}));
            }
            let text = serde_json::json!({ "pipeline": stages }).to_string();
            let pipeline = pipeline::read(text.as_bytes()).unwrap().pipeline;
            let sources = ByteSources::new(HttpSettings::default(), Environment::default());
            let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
            let settings = ReadSettings::default();
            let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
            let chunk = plan.chunks().get(0).unwrap();
            let core = chunk.core().bounds().unwrap();
            let sides = [core.xmax() - core.xmin(), core.ymax() - core.ymin()];
            let cells = sides.map(|side| (side + 2.0 * buffer) / 0.1);
            let bytes = 8.0 * cells[0] * cells[1];
            let product = plan.product_memory(1, &chunk, 0);
            (plan.units(&chunk).unwrap().estimate.memory, product, bytes)
        };
        let (memory, product, bytes) = estimate(100.0, true);
        assert!(bytes > 3e7);
        assert!((product as f64 - bytes).abs() <= 1.0, "{product} {bytes}");
        assert!(memory > product, "{memory} {product}");
        assert_eq!(estimate(100.0, false).1, 0);
    }

    /// D309: south of the equator too, with the radius of a circle, and of the sources
    /// and the queries what reaches less far.
    #[test]
    fn the_latitude_farthest_from_the_equator() {
        let to = |south, north| BoundingBox::new(10.0, south, 20.0, north).unwrap();
        let circle = |y| Query::Circle {
            x: 15.0,
            y,
            radius: 5.0,
        };
        let of = |sources: &[BoundingBox], queries: &[Query]| {
            farthest_y(sources.iter().copied(), queries)
        };
        assert_eq!(of(&[to(-60.0, -10.0), to(20.0, 50.0)], &[]), 60.0);
        assert_eq!(of(&[to(-10.0, 50.0)], &[]), 50.0);
        let far = [to(-80.0, 80.0)];
        assert_eq!(of(&far, &[circle(-40.0)]), 45.0);
        assert_eq!(of(&far, &[circle(40.0), circle(-10.0)]), 45.0);
        assert_eq!(
            of(&far, &[circle(4.0), Query::Rectangle(to(-30.0, 20.0))]),
            30.0
        );
        // A query that reaches beyond the files.
        assert_eq!(of(&[to(-30.0, 10.0)], &[circle(-40.0)]), 30.0);
    }

    /// D323: a need of cells grows where the cells lie across the axes of what is read,
    /// and then holds every point that shares a cell with one of the core region.
    #[test]
    fn a_need_of_cells_grows_behind_a_turn() {
        let cells = BufferNeed {
            cell: 5.0,
            ..BufferNeed::of(5.0)
        };
        let far = BufferNeed {
            metres: 2.0,
            ..BufferNeed::of(5.0)
        };
        let of = |matrices: &[(f64, f64)], need| {
            let (pipeline, descriptions) = behind(&["a.las".into()], matrices, need);
            *needs(&pipeline, &moves(&pipeline, None, 0.0), &descriptions)
                .0
                .last()
                .unwrap()
        };
        let both = BufferNeed {
            metres: 2.0,
            ..cells
        };
        assert_eq!(of(&[(30.0, 1.0)], both).distance, 5.0 * SQRT_2 + 2.0);
        assert_eq!(of(&[(30.0, 1.0)], cells).cell, 5.0 * SQRT_2);
        for matrices in [
            &[][..],
            &[(0.0, 1.0)],
            &[(90.0, 1.0)],
            &[(180.0, 1.0)],
            &[(-90.0, 1.0)],
            &[(30.0, 1.0), (60.0, 1.0)],
            &[(30.0, 1.0), (-30.0, 1.0)],
        ] {
            assert_eq!(of(matrices, cells).distance, 5.0, "{matrices:?}");
        }
        // A distance is one in every direction.
        assert_eq!(of(&[(30.0, 1.0)], far).distance, 7.0);

        // The corners of the cell of each point on the edge of a core region of 100 m.
        for degrees in [10.0, 45.0, 100.0, 200.0] {
            let (pipeline, _) = behind(&["a.las".into()], &[(degrees, 1.0)], cells);
            let there = pipeline.matrix_before(4).unwrap();
            let back = there.inverse().unwrap();
            let mut farthest = 0.0_f64;
            for step in 0..4000 {
                let at = f64::from(step % 1000) / 10.0;
                let [x, y] = [[at, 0.0], [at, 100.0], [0.0, at], [100.0, at]][step as usize / 1000];
                let [x, y, _] = there.point([x, y, 0.0]);
                for corner in 0..4 {
                    let line = |v: f64, up: i32| 5.0 * ((v / 5.0).floor() + f64::from(up));
                    let [x, y, _] = back.point([line(x, corner & 1), line(y, corner >> 1), 0.0]);
                    let beyond = (-x).max(-y).max(x - 100.0).max(y - 100.0);
                    farthest = farthest.max(beyond);
                }
            }
            assert!(
                farthest > 5.0 && farthest <= 5.0 * SQRT_2 + 1e-9,
                "{degrees}: {farthest}"
            );
        }
    }

    /// D251: a stage with a buffer runs over one chunk alone behind a matrix that does not
    /// keep distances, and over many behind one that does; one without a buffer always.
    #[test]
    #[cfg_attr(miri, ignore = "reads files")]
    fn a_buffer_behind_a_matrix_that_scales() {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let tiles = ["west", "east"].map(|tile| format!("{data}/edges/tiles/{tile}.las"));
        let planned = |files: &[String], scale: f64, need: Option<BufferNeed>| {
            let (pipeline, mut descriptions) =
                behind(files, &[(30.0, 1.0), (0.0, scale)], BufferNeed::default());
            descriptions.last_mut().unwrap().buffer = need;
            let sources = ByteSources::new(HttpSettings::default(), Environment::default());
            let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
            let settings = ReadSettings::default();
            let plan = ReadPlan::of(
                &pipeline,
                &catalog,
                &sources,
                settings,
                &[],
                (descriptions, no_rasters(&pipeline)),
            );
            plan.map(drop).map_err(|error| error.to_string())
        };
        let need = Some(BufferNeed::of(5.0));
        assert_eq!(planned(&tiles, 1.0, need), Ok(()));
        assert_eq!(planned(&tiles, 2.0, None), Ok(()));
        assert_eq!(planned(&tiles[..1], 2.0, need), Ok(()));
        let error = planned(&tiles, 2.0, need).unwrap_err();
        assert!(
            error.starts_with("stage 7, 'filter': stage 6, 'transform_with' "),
            "{error}"
        );
        assert!(error.ends_with("and this run has 2"), "{error}");
    }

    /// A VPC that declares no CRS has its first file opened for the unit of a need in
    /// metres, though no chunk reads it (DM-39), and for no other need.
    #[test]
    #[cfg_attr(miri, ignore = "reads files")]
    fn the_unit_of_a_vpc_is_that_of_its_first_file() {
        let folder = Directory::new("unit-of-a-vpc");
        let broken = folder.0.join("broken.las");
        std::fs::write(&broken, "no LAS file").unwrap();
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let geographic = format!("{data}/crs/geotiff_geographic.las");
        let text = std::fs::read_to_string(format!("{data}/edges/tiles.vpc")).unwrap();
        // The buffer of a run over the second file, or its error.
        let buffer = |first: &str, metres: f64, stages: &[&str]| {
            let mut vpc: serde_json::Value = serde_json::from_str(&text).unwrap();
            let files = [
                (first.to_owned(), [150.0, 59.0, 151.0, 60.0]),
                (format!("{data}/crs/none.las"), [20.0, 40.0, 21.0, 45.0]),
            ];
            for (k, (file, [x0, y0, x1, y1])) in files.into_iter().enumerate() {
                let feature = &mut vpc["features"][k];
                feature["assets"]["data"]["href"] = file.into();
                feature["properties"]["proj:bbox"] = [x0, y0, 0.0, x1, y1, 1000.0].into();
            }
            let path = folder.0.join("two.vpc");
            std::fs::write(&path, vpc.to_string()).unwrap();
            let mut all = vec![
                serde_json::json!({"algoname": "build_catalog", "files": [path]}),
                serde_json::json!({"algoname": "reader", "xmin": [20], "ymin": [40],
                    "xmax": [21], "ymax": [45]}),
            ];
            all.extend(stages.iter().map(|name| match *name {
                "set_crs" => serde_json::json!({"algoname": "set_crs", "epsg": 2229}),
                // With no need in metres.
                "classify_with_ptd" => serde_json::json!({"algoname": name, "buffer_size": 5}),
                name => serde_json::json!({"algoname": name}),
            }));
            let text = serde_json::json!({ "pipeline": all }).to_string();
            let pipeline = pipeline::read(text.as_bytes()).unwrap().pipeline;
            let mut descriptions = describe(&pipeline);
            let at = stages.iter().position(|name| *name == "filter").unwrap() + 1;
            descriptions[at].buffer = Some(BufferNeed {
                by_query: 0.5,
                ..BufferNeed::of_metres(metres)
            });
            let sources = ByteSources::new(HttpSettings::default(), Environment::default());
            let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
            let settings = ReadSettings::default();
            let rasters = open_rasters(&pipeline, &sources).unwrap();
            let plan = ReadPlan::of(
                &pipeline,
                &catalog,
                &sources,
                settings,
                &[],
                (descriptions, rasters),
            );
            plan.map(|plan| plan.chunks().buffer().width())
                .map_err(|error| error.to_string())
        };
        let near = |found: Result<f64, String>, expected: f64| {
            let found = found.unwrap();
            assert!((found - expected).abs() < 1e-9, "{found} {expected}");
        };
        // The query ends at 45 degrees, the files at 60.
        let degrees = 20.0 / (111_320.0 * 45.0_f64.to_radians().cos());
        near(buffer(&geographic, 20.0, &["filter"]), 0.5 + degrees);
        let feet = 20.0 * 3937.0 / 1200.0;
        let broken = broken.to_str().unwrap();
        near(buffer(broken, 20.0, &["set_crs", "filter"]), 0.5 + feet);
        near(buffer(broken, 0.0, &["filter"]), 0.5);
        let error = buffer(broken, 20.0, &["filter", "set_crs"]).unwrap_err();
        assert!(error.contains("broken.las"), "{error}");
        // D343: so for a stage that measures in space.
        for name in ["classify_with_ptd", "classify_with_csf"] {
            let stages = ["filter", name];
            let error = buffer(&geographic, 0.0, &stages).unwrap_err();
            assert!(error.contains("geographic coordinates"), "{error}");
            let error = buffer(broken, 0.0, &stages).unwrap_err();
            assert!(error.contains("broken.las"), "{error}");
        }
    }

    #[test]
    fn what_is_no_number_is_the_largest() {
        assert_eq!(whole_number(f64::NAN), u64::MAX);
        assert_eq!(whole_number(f64::INFINITY), u64::MAX);
        assert_eq!(whole_number(f64::NEG_INFINITY), 0);
        assert_eq!(whole_number(1.5), 2);
    }
}
