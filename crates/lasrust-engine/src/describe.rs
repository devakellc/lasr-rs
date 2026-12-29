//! What a stage says of itself before a run (6.5): the attributes it reads,
//! writes, adds and removes, whether it can stream, the buffer it needs, and
//! what else the planner and the scheduler go by.
//!
//! [`Description`] is plain data, made from a [`Stage`] alone. Nothing here
//! looks at a file: what depends on the catalog or on the queries, such as
//! which of two buffers a raster needs, is given as the values to choose from.
//!
//! The traits are those of the table of 8.1, which follow `need_points`,
//! `is_streamable` and `need_buffer` of the stages of lasR at `c16f7aa9`
//! (GPL-3.0, THIRD_PARTY.md), but where the specification says otherwise.

use std::collections::BTreeSet;
use std::f64::consts::SQRT_2;
use std::fmt;
use std::path::Path;

use lasrust_algo::counts::COUNTED;
use lasrust_algo::focal::Window;
use lasrust_algo::lookup::PER_CELL;
use lasrust_algo::{Function, MetricSet, Operand};
use lasrust_algo::{csf, ipf, layers, ptd, shape, sor, spikefree, tops};
use lasrust_core::attribute::canonical;
use lasrust_core::{Attribute, BoundingBox, Grid, Schema, StorageType, TILE_CELLS};

use crate::engine::{Heights, Triangulation};
use crate::pipeline::{
    ConnectKey, Metrics, Operation, Operator, Pipeline, PixelMethod, ProductKind, Stage,
};

/// What a stage says of itself (6.5).
#[derive(Clone, Debug, PartialEq)]
pub struct Description {
    /// Its name, the `algoname` of lasR's builders.
    pub name: &'static str,
    /// Its identifier, always there for a stage of a pipeline (EN-2).
    pub uid: Option<String>,
    /// The key of its element in the result of a run (EN-9), which is bare for a
    /// matrix: `None` for that and for a
    /// stage that returns nothing, a `rasterize` without `output` included.
    pub result_key: Option<&'static str>,
    /// What it makes.
    pub product: Product,
    /// The files in which it writes the triangles that a chunk owns, or what it makes of
    /// them (ST-33, ST-34): only for these do the points keep whose they are.
    pub triangles: Files,
    /// Whether it reads points (8.1). The reader does; a pipeline of which no
    /// other stage does needs none, and reads headers alone (EN-16).
    pub reads_points: bool,
    /// The attributes it reads, writes, adds and removes (EN-11).
    pub attributes: Attributes,
    /// Why it needs the points of a chunk in memory at once; `None` when it can
    /// stream (EN-16, EN-27).
    pub loads: Option<Loads>,
    /// The buffer it needs; `None` for none (EN-15).
    pub buffer: Option<BufferNeed>,
    /// Whether it measures lengths or angles in space, so that points with geographic
    /// coordinates are refused at plan time (D343).
    pub measures_space: bool,
    /// Whether what it makes depends on the order in which it gets the
    /// points, be it by the last bit of a sum (EN-21), so that the points of a
    /// chunk must come in reading order.
    pub needs_order: bool,
    /// Why a chunk must not be cut by the automatic split; `None` when it may
    /// be (EN-12).
    pub keeps_chunks: Option<KeepsChunks>,
    /// What it has one of for each chunk, when its result depends on the extent of the
    /// chunk, whatever the buffer; `None` when a buffer that is wide enough makes up
    /// for it. The run warns when the automatic split cuts a chunk then (D333).
    pub one_per_chunk: Option<OnePerChunk>,
    /// The memory it needs beside the cloud (EN-24).
    pub memory: Memory,
}

/// The kind of what a stage makes (6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    /// Nothing but what it does to the points or the metadata.
    None,
    /// A text for each chunk, on standard error (ST-2).
    Text,
    /// One value for the run, from counts and metrics (ST-3).
    Summary,
    /// A matrix, for later stages and for the result (ST-14).
    Matrix,
    /// The triangles of the points of each chunk, for later stages (ST-11).
    Triangulation,
    /// The tops of trees of each chunk, for later stages and for the output (ST-30).
    Trees,
    /// A raster: one file for the run, or one for each chunk.
    Raster(Files),
    /// A file of vectors (DM-34): one for the run, or one for each chunk.
    Vectors(Files),
    /// A file of points: one for the run, or one for each chunk.
    Points(Files),
    /// A file that lists those of the run (ST-43).
    Catalog,
}

/// How the output of a stage is cut into files (EN-34).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Files {
    /// None: the stage has no `output`.
    None,
    /// One for the run.
    Merged,
    /// One for each chunk; those of a `.vrt` are too (IO-58).
    PerChunk,
}

impl Files {
    /// Those that this output of this stage makes.
    fn of(output: Option<&str>, raster: bool) -> Self {
        /// lasR's (`StageWriter::has_name_tag`).
        const TAGS: [&str; 8] = [
            "*",
            "{CHUNKNAME}",
            "{XCENTER}",
            "{YCENTER}",
            "{XMIN}",
            "{XMAX}",
            "{YMIN}",
            "{YMAX}",
        ];
        let Some(output) = output else {
            return Self::None;
        };
        let extension = Path::new(output).extension();
        let is_vrt = extension.is_some_and(|e| e.eq_ignore_ascii_case("vrt"));
        if TAGS.iter().any(|tag| output.contains(tag)) || (raster && is_vrt) {
            Self::PerChunk
        } else {
            Self::Merged
        }
    }
}

/// The attributes that a stage uses (EN-11), flags included, by the names of
/// a schema: aliases are resolved where they are accepted (DM-5).
///
/// Going backwards from the attributes that are used after a stage, those
/// used before it are the same, without what it removes, without what it
/// writes, and then with what it reads. What it adds stays among them: an
/// attribute that the points have already is not added, and keeps its values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attributes {
    /// Those whose values it reads: its filter's, and those whose values of
    /// some points it keeps where it writes the others'.
    pub reads: Names,
    /// Those it writes. An attribute that is written and not read here is
    /// written for every point: its values need not be decoded, but the
    /// points must have it (ST-4).
    pub writes: BTreeSet<String>,
    /// Those it adds, full of 0, to points that do not have them.
    pub adds: Vec<Attribute>,
    /// Those it removes, where the points have them.
    pub removes: Names,
}

/// Names of attributes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Names {
    /// These.
    These(BTreeSet<String>),
    /// Every one the points have at this place of the pipeline, but these.
    AllBut(BTreeSet<String>),
}

impl Default for Names {
    /// None.
    fn default() -> Self {
        Self::These(BTreeSet::new())
    }
}

impl Names {
    fn these<S: Into<String>>(names: impl IntoIterator<Item = S>) -> Self {
        Self::These(set(names))
    }

    /// Whether an attribute of the points is among them.
    pub fn contains(&self, name: &str) -> bool {
        match self {
            Self::These(names) => names.contains(name),
            Self::AllBut(names) => !names.contains(name),
        }
    }

    /// Whether they are none, whatever the points have.
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::These(names) if names.is_empty())
    }
}

fn set<S: Into<String>>(names: impl IntoIterator<Item = S>) -> BTreeSet<String> {
    names.into_iter().map(Into::into).collect()
}

/// Why a stage cannot stream (8.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loads {
    /// A metric of the points of a chunk or a cell needs them all (ST-3,
    /// FX-13).
    Metrics,
    /// The `window` of a `rasterize` is larger than its cells (FX-13).
    Window,
    /// A `nothing` was not told to stream, or was told to loop.
    Asked,
    /// A cloth is laid on all points at once (ST-18).
    Cloth,
    /// What becomes of a point goes by the others of its voxel or cell, or of those
    /// around it: these lie along the axes of the points that the stage gets (FX-17 to
    /// FX-21). For a stage that needs cells or voxels whole: its `buffer` has their
    /// diagonal in `by_query`, which is the need also behind a matrix that turns.
    Cells,
    /// What becomes of a point goes by the others up to a distance around it (FX-20,
    /// FX-23, FX-24). For a stage whose need is that distance, which no matrix changes,
    /// also when it finds its neighbours by voxels.
    Neighbours,
    /// The points are put in another order (FX-22).
    Order,
    /// It makes a product of a chunk that a later stage takes, or takes one (EN-32).
    Connection,
    /// Every point of a chunk, from the highest to the lowest, is in one surface
    /// (ST-16).
    Surface,
    /// The points that are ground are found by a triangulation of all (ST-19).
    Densification,
    /// The program that has the run gets the points of a chunk at once (ST-44).
    Caller,
}

/// The buffer that a stage needs for itself, in the unit of the coordinates but for
/// [`metres`](Self::metres). That of the stage whose product it takes comes on top of
/// it (EN-15, ST-10).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BufferNeed {
    /// For chunks made by query.
    pub by_query: f64,
    /// For chunks made by file, by grid or by a split of a file: the larger
    /// one when the raster is merged and a window reaches beyond a cell (D142).
    pub by_area: f64,
    /// The size of the cells, of which the tolerance of EN-15 is a part. More than 0 says
    /// that the need is one of cells, or of voxels: it is to hold the whole cells of a
    /// point, squares along x and y, and grows by √2 where a matrix has turned the
    /// points (D323). One of a distance around a point, with 0 here, does not.
    pub cell: f64,
    /// A length in metres, whatever the unit of the coordinates, which is added
    /// (D253).
    pub metres: f64,
}

impl BufferNeed {
    /// This distance, in the unit of the coordinates.
    pub fn of(distance: f64) -> Self {
        Self {
            by_query: distance,
            by_area: distance,
            ..Self::default()
        }
    }

    /// This distance in metres (D253).
    pub fn of_metres(metres: f64) -> Self {
        Self {
            metres,
            ..Self::default()
        }
    }
}

/// Why a chunk must not be cut by the automatic split (EN-12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepsChunks {
    /// It writes one file for each chunk.
    FilePerChunk,
    /// It returns one value for each chunk.
    ValuePerChunk,
    /// It writes the points of the buffer of each chunk to one file: those of
    /// the buffers of the pieces would be written more than once.
    BufferOfChunk,
    /// It tests the index or the box of the chunk.
    StopIf,
    /// It keeps the first points of each chunk (FX-16, D208).
    Head,
    /// It comes after a matrix that moves the points, and runs over one chunk alone
    /// (D251).
    Moved,
    /// A later stage takes the numbers of its trees, in a run of one chunk alone (D387).
    Taken,
}

/// Why a stage after a matrix runs over one chunk alone (D251, ST-14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OneChunk {
    /// It makes or reads a raster: the grid of the run is not known before all points
    /// are moved.
    Raster,
    /// It needs a buffer, and the matrix does not keep distances in x and y: the
    /// neighbours of a point may be beyond it.
    Buffer,
}

/// Whether a stage asks for a run of one chunk because of a matrix before it, and the
/// stage that moves the points by it, or takes them to another CRS, of which it is one that
/// `moves` them.
pub(crate) fn needs_one_chunk(
    pipeline: &Pipeline,
    all: &[Description],
    stage: usize,
    moves: impl Fn(usize) -> bool,
) -> Option<(usize, OneChunk)> {
    let is_raster = |of: usize| {
        let makes = pipeline.stages()[of].operation().links().makes;
        makes == Some(ProductKind::Raster)
    };
    if links_at_end(pipeline, stage) {
        // Whoever makes the raster asks for it.
        return None;
    }
    let mut before = (0..stage).filter(|&at| moves(at));
    let mut taken = pipeline.connections(stage).iter();
    // The cells of a `multichm` are on a grid of the run too.
    let has_cells = matches!(
        pipeline.stages()[stage].operation(),
        Operation::Multichm { .. }
    );
    if is_raster(stage) || has_cells || taken.any(|&(_, from)| is_raster(from)) {
        return before.next().map(|at| (at, OneChunk::Raster));
    }
    all[stage].buffer?;
    // Another CRS never keeps distances.
    let keeps = |at: usize| {
        pipeline
            .moves_by(at)
            .is_some_and(crate::pipeline::Matrix::keeps_distances)
    };
    let at = before.find(|&at| !keeps(at))?;
    Some((at, OneChunk::Buffer))
}

/// Whether a stage takes the raster of a run, which was made where the points were then.
fn links_at_end(pipeline: &Pipeline, stage: usize) -> bool {
    let links = |of: usize| pipeline.stages()[of].operation().links();
    let from = pipeline.connection(stage, ConnectKey::Connect);
    links(stage).at_end && from.is_some_and(|from| !links(from).of_file)
}

/// What a stage has one of for each chunk, on which its result depends (D333).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnePerChunk {
    /// A cloth, which starts at the lowest point of the chunk (ST-18).
    Cloth,
    /// A threshold, by the distances of all its points (FX-23).
    Threshold,
    /// A triangulation, whose cells begin at the box of its points (ST-19), or in which
    /// the points beyond the buffer do not take part (ST-16).
    Triangulation,
    /// The range of the heights of its raster, between which the walkers of a
    /// `random_walker` weigh a step (ST-38).
    Heights,
    /// The density of its first returns, by which a `multichm` with rules by depth looks
    /// above a top, and the share of these in the canopy (ST-39).
    Returns,
}

impl fmt::Display for OnePerChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cloth => "a cloth",
            Self::Threshold => "a threshold",
            Self::Triangulation => "a triangulation",
            Self::Heights => "a range of heights",
            Self::Returns => "a density of first returns",
        })
    }
}

/// An estimate of the memory that a stage needs for a chunk beside its cloud
/// (EN-24), in bytes. The constants are those of the first build: OQ-7 is
/// about them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Memory {
    /// For each point, the columns that it adds included.
    /// [`for_schema`](Self::for_schema) adds what goes by the schema.
    pub per_point: f64,
    /// Whether it removes points, or puts them in another order: the columns are then
    /// written anew, one after the other (DM-10).
    pub compacts: bool,
    /// For each unit of area, in the square of the unit of the coordinates: the
    /// raster of a chunk that has a file of its own, and what a `spikefree` makes its
    /// cells in.
    pub per_area: f64,
    /// The raster of a chunk that has a file of its own. It is held in whole tiles, however
    /// few cells of them it has: what they take beyond the cells comes on top of
    /// [`working_per_area`](Self::working_per_area) where the stage has that, as the raster
    /// is let go with it, and else of [`per_area`](Self::per_area).
    pub in_tiles: Option<InTiles>,
    /// For each unit of area, what it works in and leaves before the next stage begins: of
    /// all stages the most counts.
    pub working_per_area: f64,
    /// For each unit of area of the raster that it takes from an earlier stage, which has
    /// the cells of the buffer too.
    pub taken_per_area: f64,
    /// The cloth that it lays over the core region and the buffer (ST-18).
    pub cloth: Option<csf::Parameters>,
    /// For each unit of area, that of the buffer included, the raster that it gives to
    /// later stages, which stays until the chunk ends.
    pub product_per_area: f64,
    /// For each unit of area, and for each point that the chunk keeps: the cells
    /// that a chunk holds for a merged raster until it has ended, which take the
    /// smaller of the two. A chunk that streams holds them only in a run that keeps
    /// going (D269).
    pub patch_per_area: f64,
    /// See [`patch_per_area`](Self::patch_per_area).
    pub patch_per_point: f64,
    /// For each point, the product that it gives to later stages, which stays until
    /// the chunk ends: beside what every stage after it needs.
    pub product_per_point: f64,
    /// The densification of the ground, whose memory goes by the points and by the cells
    /// of its candidates (ST-19).
    pub densification: Option<ptd::Parameters>,
    /// The surface of a `spikefree`, whose memory goes by the points and by the area that
    /// they lie in (AL-9).
    pub surface: Option<spikefree::Parameters>,
}

/// A raster that a chunk holds in whole tiles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InTiles {
    /// The sides of a cell.
    pub cell: [f64; 2],
    /// Its bands.
    pub bands: usize,
}

impl InTiles {
    /// The bytes that the tiles of the file around this box take beyond the cells of an
    /// area, which are counted by it. A box that has no such file takes none.
    pub fn beyond_cells(&self, core: &BoundingBox, area: f64) -> f64 {
        let [width, height] = self.cell;
        // An edge on a line of cells has the cells beyond it too.
        let Ok(grid) = Grid::aligned(core, width) else {
            return 0.0;
        };
        let tiles = f64::from(grid.tile_rows()) * f64::from(grid.tile_cols());
        let cells = tiles * TILE_CELLS as f64 - area / (width * height);
        CELL * self.bands as f64 * cells.max(0.0)
    }
}

impl Memory {
    /// The bytes for each point of a cloud of this schema, that of the points
    /// where the stage is. To compact it takes a second copy of the widest
    /// column, and two of the flags.
    pub fn for_schema(&self, schema: &Schema) -> f64 {
        if !self.compacts {
            return self.per_point;
        }
        let widths = schema.attributes().iter().map(|a| width(a.storage()));
        self.per_point + FLAGS + widths.fold(0.0, f64::max)
    }
}

/// The descriptions of the stages of a pipeline, in order.
///
/// # Panics
///
/// When a stage takes the raster of a `load_raster`: only its file says how large the
/// cells are ([`describe_with`]).
pub fn describe(pipeline: &Pipeline) -> Vec<Description> {
    describe_with(pipeline, |_| None)
}

/// As [`describe`], for a pipeline of which `cell_of` gives the sides of the cells in the
/// file of the `load_raster` at a place.
///
/// # Panics
///
/// When it does not, for one whose raster a stage takes.
pub fn describe_with(
    pipeline: &Pipeline,
    cell_of: impl Fn(usize) -> Option<[f64; 2]>,
) -> Vec<Description> {
    let all = pipeline.stages().iter().enumerate();
    let mut all: Vec<Description> = all
        .map(|(index, stage)| {
            let of_chunk = |maker: usize| !pipeline.stages()[maker].operation().links().of_run;
            // Not what is taken once every chunk has ended.
            let at_end = stage.operation().links().at_end;
            let taken = if at_end {
                &[]
            } else {
                pipeline.connections(index)
            };
            let mut description = Description::of(stage);
            let is_connected = taken.iter().any(|&(_, from)| of_chunk(from))
                || (pipeline.is_taken(index) && of_chunk(index));
            // By its raster, not by the points around a point.
            if let (Operation::LocalMaximum { tops: of, .. }, &[(_, maker)]) =
                (stage.operation(), taken)
            {
                description.loads = None;
                description.needs_order = false;
                description.attributes.reads = Names::default();
                description.memory = Memory::default();
                if let Some(cell) = cell(pipeline, maker, &cell_of) {
                    description.buffer = Some(BufferNeed {
                        cell,
                        ..BufferNeed::of(of.windows.largest() / 2.0 + cell)
                    });
                    // Every cell may hold data.
                    let of_cell = CELL + PLACE_OF_CELL + for_each(|n| tops::bytes(n, n));
                    description.memory.per_area = of_cell / (cell * cell);
                }
            }
            if is_connected && matches!(stage.operation(), Operation::Hulls) {
                description.memory.per_point += OWN;
                description.triangles = Files::of(stage.output(), false);
            }
            if is_connected && description.loads.is_none() {
                description.loads = Some(Loads::Connection);
                // Alone, it streams, and leaves the cells at the edge to its neighbours.
                if let Operation::Rasterize { res, window, .. } = stage.operation() {
                    let files = Files::of(stage.output(), true);
                    description.buffer = Some(buffer(*res, *window, files));
                }
            }
            if let (true, Operation::Rasterize { res, method, .. }) =
                (pipeline.is_taken(index), stage.operation())
            {
                let values = CELL * method.names().len() as f64;
                description.memory.product_per_area = values / (res * res);
            }
            if let (Operation::WriteCog { .. }, Some(from)) = (
                stage.operation(),
                pipeline.connection(index, ConnectKey::Connect),
            ) && pipeline.stages()[from].operation().links().of_file
                && let Some([width, height]) = sides(pipeline, from, &cell_of)
            {
                // Its cells of the chunk, beside the window of the file.
                description.memory.per_area = CELL / (width * height);
            }
            if let (true, Operation::RasterizeTriangulation { res }) =
                (pipeline.is_taken(index), stage.operation())
            {
                description.memory.product_per_area = (CELL + SURE) / (res * res);
                description.memory.per_area += SURE / (res * res);
            }
            if pipeline.is_taken(index) && stage.operation().makes_crowns() {
                let res = cell(pipeline, index, &cell_of).unwrap_or(f64::INFINITY);
                description.memory.product_per_area = CELL / (res * res);
                description.keeps_chunks.get_or_insert(KeepsChunks::Taken);
            }
            if let (true, Operation::Spikefree { res, .. }) =
                (pipeline.is_taken(index), stage.operation())
            {
                description.memory.product_per_area = CELL / (res * res);
            }
            if let Some(res) = cell(pipeline, index, &cell_of)
                && let Some(around) = cells_around(stage.operation(), res)
            {
                let bands = pipeline.band_count(index);
                let is_merged = pipeline.taken_at_end(index).is_some();
                of_cells(&mut description, res, around, bands, is_merged);
                if matches!(stage.operation(), Operation::PitFill { .. }) {
                    description.memory.working_per_area += PIT_FILL_CELL as f64 / (res * res);
                }
                let maker = &pipeline.stages()[pipeline.maker(index)];
                let is_of_triangles =
                    matches!(maker.operation(), Operation::RasterizeTriangulation { .. });
                let sure = if is_of_triangles { SURE } else { 0.0 };
                if is_of_triangles {
                    description.memory.per_area += (SURE_AROUND + SURE) / (res * res);
                }
                if pipeline.is_taken(index) {
                    let values = CELL * bands as f64 + sure;
                    description.memory.product_per_area = values / (res * res);
                }
            }
            if pipeline.taken_at_end(index).is_some() {
                // The cells of the run are gathered whether it has a file or not.
                let files = Files::of(stage.output(), true);
                if let Operation::Rasterize {
                    res,
                    window,
                    method,
                    ..
                } = stage.operation()
                {
                    if description.loads.is_some() {
                        description.buffer = Some(buffer(*res, *window, Files::Merged));
                    }
                    gathers(&mut description.memory, *res, *window, method);
                } else if let (Files::None, Operation::RasterizeTriangulation { res }) =
                    (files, stage.operation())
                {
                    description.memory.per_area += (CELL + SURE) / (res * res);
                } else if let (Files::PerChunk, Some(res)) =
                    (files, cell(pipeline, index, &cell_of))
                {
                    // One patch for the run, and one for the file of the chunk.
                    let values = CELL * pipeline.band_count(index) as f64;
                    description.memory.per_area += values / (res * res);
                }
            }
            if let (Operation::TransformWith { .. }, &[(_, maker)]) = (stage.operation(), taken) {
                if let Operation::LoadMatrix { .. } = pipeline.stages()[maker].operation() {
                    let coordinates = [canonical::X, canonical::Y, canonical::Z];
                    description.attributes.reads = Names::these(coordinates);
                    description.attributes.writes = set(coordinates);
                }
                let makes = pipeline.stages()[maker].operation().links().makes;
                if let (
                    Some(ProductKind::Triangulation),
                    Operation::TransformWith { operator, .. },
                ) = (makes, stage.operation())
                {
                    // Where the nearest vertex is found, and the new values once that is
                    // made.
                    let beside = Heights::MAKING.max(STORED);
                    description.memory.per_point += Heights::PER_POINT + beside;
                    description.memory.compacts = *operator != Operator::Set;
                }
                let sides = sides(pipeline, maker, &cell_of);
                if let (Some([width, height]), Operation::TransformWith { operator, .. }) =
                    (sides, stage.operation())
                {
                    // The new values beside the old, and where the nearest cell is found.
                    description.memory.per_point += STORED;
                    description.memory.taken_per_area = PER_CELL / (width * height);
                    description.memory.compacts = *operator != Operator::Set;
                }
                // One cell more, of which the longer side counts.
                description.buffer = cell(pipeline, maker, &cell_of).map(|cell| BufferNeed {
                    cell,
                    ..BufferNeed::of(cell)
                });
            }
            if description.product == Product::Raster(Files::PerChunk)
                && description.memory.in_tiles.is_none()
            {
                let cell = sides(pipeline, index, &cell_of);
                let bands = pipeline.band_count(index);
                description.memory.in_tiles = cell.map(|cell| InTiles { cell, bands });
            }
            description
        })
        .collect();
    for index in 0..all.len() {
        if needs_one_chunk(pipeline, &all, index, |at| pipeline.may_move(at)).is_some() {
            all[index].keeps_chunks.get_or_insert(KeepsChunks::Moved);
        }
    }
    all
}

/// Whether a stage leaves no point the GPS time of its source: it gives every one another,
/// or removes them.
pub(crate) fn replaces_gps_times(stage: &Stage, attributes: &Attributes) -> bool {
    let gps = canonical::GPS_TIME;
    // With `=` a point without a value keeps what it has; the others delete it (ST-13).
    let keeps_some = matches!(
        stage.operation(),
        Operation::TransformWith {
            operator: Operator::Set,
            ..
        }
    );
    let is_all = !keeps_some && stage.filter().is_empty();
    attributes.removes.contains(gps.name()) || (is_all && attributes.writes.contains(gps.name()))
}

/// The bytes that `pit_fill` needs for each cell beside its result: the cells it is
/// given and those with infinities taken out, those filled, and two marks.
pub(crate) const PIT_FILL_CELL: u64 = 14;

/// How many cells around a cell a filter of the cells of a raster takes, at most; `None`
/// for another stage.
pub(crate) fn cells_around(operation: &Operation, res: f64) -> Option<u32> {
    match operation {
        Operation::Focal { size, .. } => Window::new(*size, res).ok().map(|w| w.reach()),
        Operation::PitFill { parameters } => Some(parameters.reach()),
        _ => None,
    }
}

/// By what the raster of a filter of cells can have values beyond the region of a chunk
/// for the points in it (DM-30): the window of the `rasterize` that its cells come from,
/// and the cells that this filter and those before it reach. A `spikefree` has no values
/// there (D357), and counts as one without a window. A file has values everywhere: what is
/// made of them is written in the regions alone, and nothing beyond them.
pub(crate) fn beyond(pipeline: &Pipeline, stage: usize, res: f64) -> (f64, u32) {
    let (mut at, mut of_points, mut all) = (Some(stage), res, 0_u32);
    while let Some(stage) = at {
        let operation = pipeline.stages()[stage].operation();
        if let Operation::Rasterize { window, .. } = operation {
            of_points = *window;
        }
        if let Operation::LoadRaster { .. } = operation {
            return (res, 0);
        }
        all = all.saturating_add(cells_around(operation, res).unwrap_or_default());
        at = pipeline.connection(stage, crate::pipeline::ConnectKey::Connect);
    }
    (of_points, all)
}

/// What a filter of the cells of a raster of resolution `res` needs, which takes the
/// cells `around` each and makes these bands (ST-21, ST-22). `is_merged` says whether a later
/// stage takes its raster of the run.
fn of_cells(d: &mut Description, res: f64, around: u32, bands: usize, is_merged: bool) {
    d.buffer = (around > 0).then(|| BufferNeed {
        cell: res,
        ..BufferNeed::of(f64::from(around) * res)
    });
    // The results, the patch of the chunk, and the raster that has a file. The patch for the
    // raster of the run alone stays until the chunk ends; the one that later stages take is
    // counted as the product.
    let (stays, works) = match d.product {
        Product::Raster(Files::PerChunk) => (0.0, 3.0),
        Product::Raster(Files::Merged) => (1.0, 1.0),
        _ if is_merged => (1.0, 1.0),
        _ => (0.0, 2.0),
    };
    let values = CELL * bands as f64 / (res * res);
    d.memory.per_area = stays * values;
    d.memory.working_per_area = works * values;
}

/// The size of the cells of the raster that a stage makes, the longer side: how far beyond
/// itself a stage needs points or cells that asks for one cell more. `None` when the stage
/// makes none.
pub(crate) fn cell(
    pipeline: &Pipeline,
    stage: usize,
    cell_of: impl Fn(usize) -> Option<[f64; 2]>,
) -> Option<f64> {
    sides(pipeline, stage, cell_of).map(|[width, height]| width.max(height))
}

/// The sides of the cells of the raster that a stage makes, `None` when it makes none.
///
/// Every operation is named, so that one that is new and makes a raster cannot be
/// forgotten here: whoever takes its raster would read no buffer, without an error.
fn sides(
    pipeline: &Pipeline,
    stage: usize,
    cell_of: impl Fn(usize) -> Option<[f64; 2]>,
) -> Option<[f64; 2]> {
    let operation = pipeline.stages()[stage].operation();
    let maker = pipeline.maker(stage);
    let cell = match pipeline.stages()[maker].operation() {
        Operation::Rasterize { res, .. }
        | Operation::RasterizeTriangulation { res }
        | Operation::Spikefree { res, .. } => Some([*res; 2]),
        Operation::LoadRaster { .. } => cell_of(maker),
        // Of the raster that they take, whose stage is the one looked at.
        Operation::Focal { .. }
        | Operation::PitFill { .. }
        | Operation::RegionGrowing { .. }
        | Operation::RandomWalker { .. } => None,
        // None of these makes a raster.
        Operation::Reader(_)
        | Operation::Info
        | Operation::Summarise { .. }
        | Operation::DeletePoints
        | Operation::EditAttribute { .. }
        | Operation::AddAttribute(_)
        | Operation::RemoveAttributes(_)
        | Operation::KeepAttributes(_)
        | Operation::AddRgb
        | Operation::RemoveRgb
        | Operation::SetCrs { .. }
        | Operation::TransformCrs { .. }
        | Operation::StopIf(_)
        | Operation::Nothing { .. }
        | Operation::Triangulate { .. }
        | Operation::LoadMatrix { .. }
        | Operation::TransformWith { .. }
        | Operation::ClassifyWithPtd { .. }
        | Operation::ClassifyWithSor { .. }
        | Operation::ClassifyWithIpf { .. }
        | Operation::Svd { .. }
        | Operation::NeighborhoodMetrics { .. }
        | Operation::SamplingVoxel { .. }
        | Operation::SamplingPixel { .. }
        | Operation::SamplingPoisson { .. }
        | Operation::FilterGrid { .. }
        | Operation::KeepLatest { .. }
        | Operation::Multichm { .. }
        | Operation::ClassifyWithIvf { .. }
        | Operation::Sort { .. }
        | Operation::WriteLax { .. }
        | Operation::ClassifyWithCsf { .. }
        | Operation::Hulls
        | Operation::LocalMaximum { .. }
        | Operation::WriteCog { .. }
        | Operation::WriteVpc { .. }
        | Operation::Callback { .. }
        | Operation::WriteLas { .. } => None,
    };
    let is_raster = operation.links().makes == Some(ProductKind::Raster);
    assert_eq!(cell.is_some(), is_raster, "{}", operation.algoname());
    cell
}

/// Which triangles a chunk owns, a byte for each of the two triangles of a point; and
/// their numbers, for the stage that writes them.
pub(crate) const OWN: f64 = 2.0;
pub(crate) const NUMBERS: f64 = 2.0 * 4.0;

/// Counts the cells that a chunk of a `rasterize` holds for the raster of the run.
fn gathers(memory: &mut Memory, res: f64, window: f64, method: &Metrics) {
    let values = CELL * method.names().len() as f64;
    // The cells that the square around a point meets, but for those on a line.
    let met = (window.max(res) / res + 1.0).floor();
    let met = if window > res { met * met } else { 1.0 };
    memory.patch_per_area = values / (res * res);
    memory.patch_per_point = met * (CELL_OF_PATCH + values);
}

/// A mask of the points: one bit each.
const MASK: f64 = 1.0 / 8.0;

/// The masks of the points that get a class: all that match, those that lose theirs,
/// the ground.
const MASKS: f64 = 3.0;

/// The flags of a point, as they were and as they are written anew
/// (`lasrust_algo::compact`).
const FLAGS: f64 = 2.0;

/// The class of a point as a number, beside the masks of those that match and those
/// that get one.
const CLASS: f64 = 8.0 + 2.0 * MASK;

/// The values of a metric, and the sorted ones (`lasrust_algo::Sample`).
/// The values of a metric, and the sorted ones (`lasrust_algo::Sample`): the threads of a
/// raster together hold those of no more points than there are.
const SAMPLE: f64 = 16.0;

/// Where a point counts, once whatever the window, and its number among those of a cell.
const POINT_OF_CELL: f64 = 20.0;

/// The new value of a point for `transform_with`, 8 bytes at most, and 8 for the place of
/// one without a value, which goes. With `=` none goes, and an `i32` that takes the scale
/// of Z has its 4 bytes and the 4 that it had before.
const STORED: f64 = 16.0;
/// A value of a point.
const VALUE: f64 = 8.0;

/// The points put together by their voxels or cells (FX-17), or an array of the cells
/// that takes no more, and the point that each keeps.
const GROUPED: f64 = 40.0;

/// The neighbours of the voxels, when each point has one to itself (FX-17).
const AROUND: f64 = 60.0;

/// The coordinates of a point as numbers, and whether it is ground.
const CLOTHED: f64 = 25.0;

/// A value of a band.
const CELL: f64 = 4.0;

/// The row and the column of a cell as `lasrust_algo::tops` looks at it.
const PLACE_OF_CELL: f64 = 8.0;

/// The attributes that `record_attributes` of a `local_maximum` adds to a tree, where the
/// points have them, in the order of lasR (ST-31).
pub(crate) static RECORDED: [Attribute; 5] = [
    canonical::INTENSITY,
    canonical::GPS_TIME,
    canonical::RETURN_NUMBER,
    canonical::CLASSIFICATION,
    canonical::SCAN_ANGLE,
];

/// Whether the value of a cell is sure.
const SURE: f64 = 1.0;

/// What a filter of cells needs for each cell to tell which it makes of sure ones.
const SURE_AROUND: f64 = 4.0;

/// The row and the column of a cell of a `raster::Patch` that has not all cells of
/// a block.
const CELL_OF_PATCH: f64 = 8.0;

/// The cell of a point with the value that it gives to a metric that streams.
const PLACED: f64 = 12.0;

/// A stored coordinate.
const COORDINATE: f64 = 4.0;

/// How far around a chunk a `spikefree` reads points, in metres (D307).
pub(crate) const SURFACE_BUFFER: f64 = 20.0;

/// The buffer of `classify_with_sor`, that of lasR, in metres (ST-10), and of `svd` for the
/// nearest neighbours at any distance (D367).
const NEAREST_BUFFER: f64 = 10.0;

impl Description {
    /// That of a stage.
    pub fn of(stage: &Stage) -> Self {
        let operation = stage.operation();
        let files = Files::of(stage.output(), operation.makes_raster());
        let filter = stage.filter();
        let mut description = Self {
            name: operation.algoname(),
            uid: stage.uid().map(str::to_owned),
            result_key: None,
            product: Product::None,
            triangles: Files::None,
            reads_points: operation.needs_points(),
            attributes: Attributes::default(),
            loads: None,
            buffer: None,
            measures_space: false,
            needs_order: false,
            keeps_chunks: None,
            one_per_chunk: None,
            memory: Memory::default(),
        };
        let d = &mut description;
        // What the filter of the stage reads, with what the stage does.
        let filtered = |names: &[&str]| {
            let names = names.iter().copied().map(str::to_owned);
            Names::These(names.chain(filter.attributes()).collect())
        };
        if !filter.is_empty() {
            d.memory.per_point += MASK;
        }
        match operation {
            Operation::Reader(_) => {
                d.reads_points = true;
                // Of its filter, or of its region.
                d.memory.compacts = true;
                // The owner of a point goes by X and Y (DM-23).
                d.attributes.reads = filtered(&[canonical::X, canonical::Y]);
                if let Some(filter) = filter.of_reader() {
                    d.needs_order = filter.needs_reading_order();
                    if filter.head().is_some() {
                        d.keeps_chunks = Some(KeepsChunks::Head);
                    }
                }
            }
            Operation::Info => {
                // It describes the source: one text serves the pieces of a
                // chunk (D208).
                d.product = Product::Text;
            }
            Operation::Summarise { metrics, .. } => {
                d.product = Product::Summary;
                d.result_key = Some("summary");
                d.attributes.reads = filtered(&COUNTED);
                read_metrics(d, metrics);
                if !metrics.is_empty() {
                    d.loads = Some(Loads::Metrics);
                    d.keeps_chunks = Some(KeepsChunks::ValuePerChunk);
                    d.memory.per_point += SAMPLE;
                    d.needs_order = sums(metrics.set());
                }
            }
            Operation::DeletePoints => {
                d.attributes.reads = filtered(&[]);
                d.memory.compacts = true;
            }
            Operation::TransformCrs { .. } => {
                d.attributes.reads = Names::these([canonical::X, canonical::Y]);
                d.attributes.writes = set([canonical::X, canonical::Y]);
                // A point without a place there goes.
                d.memory.compacts = true;
            }
            Operation::EditAttribute { attribute, .. } => {
                d.attributes.writes = set([attribute]);
                d.attributes.reads = if filter.is_empty() {
                    Names::default()
                } else {
                    filtered(&[attribute])
                };
            }
            Operation::AddAttribute(attribute) => {
                d.attributes.adds = vec![(**attribute).clone()];
            }
            Operation::AddRgb => {
                d.attributes.adds = vec![canonical::R, canonical::G, canonical::B];
            }
            Operation::RemoveAttributes(names) => d.attributes.removes = Names::these(names),
            Operation::RemoveRgb => d.attributes.removes = Names::these(RGB),
            Operation::KeepAttributes(names) => {
                let coordinates = [canonical::X, canonical::Y, canonical::Z];
                let kept = names.iter().map(String::as_str).chain(coordinates);
                d.attributes.removes = Names::AllBut(set(kept));
            }
            Operation::SetCrs { .. } | Operation::WriteLax { .. } => {}
            Operation::StopIf(_) => d.keeps_chunks = Some(KeepsChunks::StopIf),
            Operation::Nothing { stream, r#loop, .. } => {
                if !stream || *r#loop {
                    d.loads = Some(Loads::Asked);
                }
            }
            Operation::Rasterize {
                res,
                window,
                method,
                ..
            } => {
                d.product = Product::Raster(files);
                d.result_key = (files != Files::None).then_some("rasterize");
                d.attributes.reads = filtered(&[canonical::X, canonical::Y]);
                read_metrics(d, method);
                d.loads = if *window > *res {
                    Some(Loads::Window)
                } else if !method.names().iter().all(|name| streams(name)) {
                    Some(Loads::Metrics)
                } else {
                    None
                };
                let values = CELL * method.names().len() as f64;
                if d.loads.is_some() {
                    d.buffer = Some(buffer(*res, *window, files));
                    d.memory.per_point += POINT_OF_CELL + SAMPLE;
                    d.needs_order = sums(method.set());
                } else {
                    // The patch of the batch.
                    d.memory.per_point += PLACED + CELL_OF_PATCH + values;
                }
                let per_area = values / (res * res);
                match files {
                    // The patch of the chunk and what it is merged into.
                    Files::PerChunk if d.loads.is_some() => d.memory.per_area = 2.0 * per_area,
                    Files::PerChunk => d.memory.per_area = per_area,
                    // One that no stage takes does no work.
                    Files::None => {}
                    Files::Merged => gathers(&mut d.memory, *res, *window, method),
                }
            }
            Operation::RasterizeTriangulation { res } => {
                // On top of that of the triangulation: a cell can lie so far beyond the
                // core region.
                d.buffer = Some(buffer(*res, *res, files));
                d.product = Product::Raster(files);
                d.result_key = (files != Files::None).then_some("rasterize");
                d.loads = Some(Loads::Connection);
                d.memory.per_area = match files {
                    Files::None => 0.0,
                    Files::Merged => CELL + SURE,
                    // The patch of the chunk and what it is merged into.
                    Files::PerChunk => 2.0 * CELL + SURE,
                } / (res * res);
            }
            Operation::Triangulate { attribute, .. } => {
                let z = canonical::Z;
                // Of points at one place and one height the values decide, not the order
                // (D336).
                d.attributes.reads = filtered(&[canonical::X, canonical::Y, z, attribute]);
                d.product = Product::Triangulation;
                if stage.output().is_some() {
                    d.triangles = Files::of(stage.output(), false);
                    d.result_key = Some("triangulate");
                    // The heights of its points, unless they are its values.
                    let heights = if attribute == z { 0.0 } else { 8.0 };
                    d.memory.per_point += OWN + NUMBERS + heights;
                }
                d.loads = Some(Loads::Connection);
                d.buffer = Some(BufferNeed::of_metres(20.0));
                d.memory.product_per_point = Triangulation::PER_POINT;
                d.memory.per_point += Triangulation::MAKING;
            }
            Operation::LocalMaximum {
                tops: of,
                attribute,
                record,
                store_in,
            } => {
                // On the points; `describe` knows of a raster.
                let mut read = vec![XYZ[0], XYZ[1], XYZ[2], attribute];
                if *record {
                    read.extend(RECORDED.iter().map(Attribute::name));
                }
                d.attributes.reads = filtered(&read);
                // Every point gets one or the other value.
                d.attributes.writes = set(store_in);
                d.product = Product::Trees;
                d.result_key = (files != Files::None).then_some("local_maximum");
                d.loads = Some(Loads::Neighbours);
                let half = of.windows.largest() / 2.0;
                d.buffer = Some(BufferNeed {
                    // For the tolerance, as for `classify_with_ipf`.
                    cell: half,
                    ..BufferNeed::of(half)
                });
                // The first of equal heights is the top (FX-30).
                d.needs_order = true;
                // The tops are few, and count when they are given.
                d.memory.per_point += for_each(|n| tops::bytes(n, n));
            }
            Operation::RegionGrowing { max_cr, .. } => {
                let files = Files::of(stage.output(), true);
                d.product = Product::Raster(files);
                d.result_key = (files != Files::None).then_some("region_growing");
                d.loads = Some(Loads::Connection);
                d.buffer = Some(BufferNeed::of(*max_cr));
            }
            Operation::RandomWalker { parameters } => {
                let files = Files::of(stage.output(), true);
                d.product = Product::Raster(files);
                d.result_key = (files != Files::None).then_some("random_walker");
                d.loads = Some(Loads::Connection);
                // Whether a tree reaches a cell goes by those around the window of the tree
                // too, but hardly: half of it is for the tree, half for its walkers.
                d.buffer = Some(BufferNeed::of(parameters.max_cr));
                d.one_per_chunk = Some(OnePerChunk::Heights);
            }
            Operation::Multichm { res, parameters } => {
                let returns = canonical::RETURN_NUMBER;
                let mut read = XYZ.to_vec();
                if parameters.depth.is_used() {
                    read.push(returns.name());
                    // Which are first returns, and which are of the core.
                    d.memory.per_point += VALUE + 2.0 * MASK;
                    d.one_per_chunk = Some(OnePerChunk::Returns);
                }
                d.attributes.reads = filtered(&read);
                d.product = Product::Trees;
                d.result_key = (files != Files::None).then_some("multichm");
                d.measures_space = true;
                d.loads = Some(Loads::Neighbours);
                // Whole cells, whatever their place around a query.
                d.buffer = Some(BufferNeed {
                    cell: *res,
                    ..BufferNeed::of(parameters.reach() + SQRT_2 * res)
                });
                let depth = &parameters.depth;
                d.memory.per_point += for_each(|n| layers::bytes(n, 0, depth));
                d.memory.per_area = for_each(|n| layers::bytes(0, n, depth)) / (res * res);
            }
            Operation::Hulls => {
                let files = Files::of(stage.output(), false);
                d.product = Product::Vectors(files);
                d.result_key = (files != Files::None).then_some("hulls");
            }
            // Its window is counted by the plan, which has the file.
            Operation::LoadRaster { .. } => {
                d.product = Product::Raster(Files::None);
            }
            Operation::LoadMatrix { .. } => {
                d.product = Product::Matrix;
            }
            Operation::TransformWith { store_in, .. } => {
                // Those of a raster or a triangulation; `describe` knows of a matrix.
                let written = store_in.as_deref().unwrap_or(canonical::Z);
                // A point without a value keeps what it has (ST-13).
                let coordinates = [canonical::X, canonical::Y, canonical::Z];
                d.attributes.reads = Names::these(coordinates.into_iter().chain([written]));
                d.attributes.writes = set([written]);
            }
            Operation::Spikefree {
                res,
                freeze_distance,
                height_buffer,
            } => {
                d.product = Product::Raster(files);
                d.result_key = (files != Files::None).then_some("spikefree");
                d.attributes.reads = filtered(&[canonical::X, canonical::Y, canonical::Z]);
                d.loads = Some(Loads::Surface);
                d.one_per_chunk = Some(OnePerChunk::Triangulation);
                d.buffer = Some(BufferNeed::of_metres(SURFACE_BUFFER));
                // With the coordinates in the scale of the run.
                d.memory.per_point += 3.0 * COORDINATE;
                d.memory.surface = Some(spikefree::Parameters {
                    freeze_distance: *freeze_distance,
                    height_buffer: *height_buffer,
                });
                // The heights, the patch of the chunk and the raster that has a file.
                let copies = if files == Files::PerChunk { 3.0 } else { 2.0 };
                // And whether a cell is in the region of a chunk.
                d.memory.per_area = (copies * CELL + 1.0) / (res * res);
            }
            Operation::Focal { .. } | Operation::PitFill { .. } => {
                // `describe` knows the raster that it takes.
                d.product = Product::Raster(files);
                let key = operation.algoname();
                d.result_key = (files != Files::None).then_some(key);
                d.loads = Some(Loads::Connection);
            }
            Operation::ClassifyWithPtd { parameters, .. } => {
                let class = canonical::CLASSIFICATION;
                d.attributes.writes = set([class.name()]);
                // The points that get none keep theirs, but for one.
                let [x, y, z] = [canonical::X, canonical::Y, canonical::Z];
                d.attributes.reads = filtered(&[x, y, z, class.name()]);
                d.loads = Some(Loads::Densification);
                d.one_per_chunk = Some(OnePerChunk::Triangulation);
                // As in lasR (`LASRptd::need_buffer`), whatever its parameters.
                d.buffer = Some(BufferNeed::of_metres(30.0));
                d.measures_space = true;
                // Of the lowest points of a cell the first counts.
                d.needs_order = true;
                d.memory.per_point += CLASS;
                d.memory.densification = Some(*parameters);
            }
            Operation::WriteLas { keep_buffer, .. } => {
                d.product = Product::Points(files);
                d.result_key = Some("write_las");
                // Every attribute that is there is written.
                d.attributes.reads = Names::AllBut(BTreeSet::new());
                d.needs_order = true;
                d.keeps_chunks = keep_buffer.then_some(KeepsChunks::BufferOfChunk);
            }
            Operation::WriteCog { .. } => {
                d.product = Product::Raster(files);
                d.result_key = Some("write_cog");
            }
            Operation::WriteVpc { .. } => {
                d.product = Product::Catalog;
                d.result_key = Some("write_vpc");
            }
            Operation::SamplingVoxel { res, .. } => {
                // A random order is made of all three.
                d.attributes.reads = filtered(&XYZ);
                goes_by_cells(d, [*res; 2], *res);
                d.memory.compacts = true;
            }
            Operation::SamplingPixel {
                res,
                method,
                use_attribute,
                ..
            } => {
                d.attributes.reads = match (method, Operand::parse(use_attribute)) {
                    (PixelMethod::Min | PixelMethod::Max, Some(value)) => {
                        d.memory.per_point += VALUE;
                        filtered(&[canonical::X, canonical::Y, value.name()])
                    }
                    _ => filtered(&XYZ),
                };
                goes_by_cells(d, [*res; 2], *res);
                d.memory.compacts = true;
            }
            Operation::SamplingPoisson {
                distance,
                shuffle_size,
            } => {
                d.attributes.reads = filtered(&XYZ);
                // Whether a point stays depends on others at any distance, and in a
                // random order hardly on those beyond this (D272).
                let reach = if *shuffle_size > 0 { 5.0 } else { 1.0 };
                goes_by_neighbours(d, reach * distance, *distance);
                d.memory.per_point += AROUND;
                d.memory.compacts = true;
            }
            Operation::FilterGrid { res, .. } => {
                d.attributes.reads = filtered(&XYZ);
                goes_by_cells(d, [*res; 2], *res);
                d.memory.compacts = true;
            }
            Operation::Callback { exposed, .. } => {
                let known = exposed.known();
                d.attributes.reads = match known {
                    Some(names) => Names::These(names.clone()),
                    None => Names::AllBut(BTreeSet::new()),
                };
                d.result_key = Some("callback");
                d.loads = Some(Loads::Caller);
                d.needs_order = true;
                d.keeps_chunks = Some(KeepsChunks::ValuePerChunk);
                // The copy for the caller and the one that he makes, of values of 8 bytes at
                // most. All attributes of a point of LAS take less than 64.
                let of_point = known.map_or(64.0, |names| 8.0 * names.len() as f64);
                d.memory.per_point += 2.0 * of_point;
            }
            Operation::KeepLatest {
                res, use_attribute, ..
            } => {
                let time = Operand::parse(use_attribute);
                // Every pipeline has one.
                let time = time.as_ref().map_or(XYZ[0], |time| time.name());
                d.attributes.reads = filtered(&[XYZ[0], XYZ[1], time]);
                goes_by_cells(d, [*res; 2], *res);
                d.memory.per_point += VALUE;
                d.memory.compacts = true;
            }
            Operation::ClassifyWithIvf { res, .. } => {
                let class = canonical::CLASSIFICATION;
                d.attributes.writes = set([class.name()]);
                // The points that are not isolated keep theirs.
                d.attributes.reads = filtered(&[XYZ[0], XYZ[1], XYZ[2], class.name()]);
                // The voxels around that of a point, whole.
                goes_by_cells(d, [2.0 * res[0], 2.0 * res[1]], res[0].max(res[1]));
                d.memory.per_point += AROUND;
            }
            Operation::Sort { spatial } => {
                if *spatial {
                    d.attributes.reads = filtered(&[canonical::X, canonical::Y]);
                    d.loads = Some(Loads::Order);
                    d.needs_order = true;
                    d.memory.per_point += GROUPED;
                    d.memory.compacts = true;
                }
            }
            Operation::ClassifyWithCsf { parameters, .. } => {
                let class = canonical::CLASSIFICATION;
                d.attributes.writes = set([class.name()]);
                // The points that are not ground keep theirs, but for one.
                let [x, y, z] = [canonical::X, canonical::Y, canonical::Z];
                d.attributes.reads = filtered(&[x, y, z, class.name()]);
                d.loads = Some(Loads::Cloth);
                d.one_per_chunk = Some(OnePerChunk::Cloth);
                d.measures_space = true;
                // As in lasR (`LASRcsf::need_buffer`), and no more: with other points
                // the cloth is another one.
                let width = 5.0 * f64::from(parameters.cloth_resolution);
                d.buffer = Some(BufferNeed::of(width));
                // The first of points equally near a particle is the ground there.
                d.needs_order = true;
                d.memory.per_point += CLOTHED + MASKS * MASK;
                d.memory.cloth = Some(*parameters);
            }
            Operation::ClassifyWithSor { .. } | Operation::ClassifyWithIpf { .. } => {
                let class = canonical::CLASSIFICATION;
                d.attributes.writes = set([class.name()]);
                // The points that are not noise keep theirs.
                d.attributes.reads = filtered(&[XYZ[0], XYZ[1], XYZ[2], class.name()]);
                d.loads = Some(Loads::Neighbours);
                // The points that are found.
                d.memory.per_point += MASK;
                if let Operation::ClassifyWithIpf { radius, .. } = operation {
                    d.buffer = Some(BufferNeed {
                        // For the tolerance: a distance is found without the rounding
                        // that the region of a chunk has.
                        cell: *radius,
                        ..BufferNeed::of(*radius)
                    });
                    d.memory.per_point += for_each(|n| ipf::bytes(n, n));
                } else {
                    d.buffer = Some(BufferNeed::of_metres(NEAREST_BUFFER));
                    d.one_per_chunk = Some(OnePerChunk::Threshold);
                    // The mean of all distances (D254).
                    d.needs_order = true;
                    // The buffers of the threads are in `Execute::needs`.
                    d.memory.per_point += for_each(|n| sor::bytes(n, n, 0, 0));
                }
            }
            Operation::NeighborhoodMetrics { r, metrics, .. } => {
                let attributes = metrics.set().attributes();
                let names = attributes.iter().map(String::as_str);
                d.attributes.reads = filtered(&XYZ.into_iter().chain(names).collect::<Vec<_>>());
                let files = Files::of(stage.output(), false);
                d.product = Product::Vectors(files);
                d.result_key = (files != Files::None).then_some("neighborhood_metrics");
                d.loads = Some(Loads::Neighbours);
                d.buffer = Some(of_neighbours(*r));
                // Of equally near points the first are the neighbours, and the values are
                // added in the order of the points.
                d.needs_order = true;
                // The trees and their features count when they are known.
                d.memory.per_point += MASK + for_each(|n| shape::bytes(n, n, 0));
            }
            // Without features it does nothing.
            Operation::Svd { features, .. } if features.is_empty() => {}
            Operation::Svd { k, r, features, .. } => {
                d.attributes.adds = features.attributes();
                d.attributes.writes = features.names().map(str::to_owned).collect();
                d.attributes.reads = if filter.is_empty() {
                    Names::these(XYZ)
                } else {
                    // The points that do not match keep what they have.
                    let names: Vec<&str> = XYZ.into_iter().chain(features.names()).collect();
                    filtered(&names)
                };
                d.loads = Some(Loads::Neighbours);
                d.buffer = Some(of_neighbours(*r));
                // Of equally near points the first are the neighbours. The sums of all
                // within a radius are exact in any order.
                d.needs_order = *k > 0;
                // The buffers of the threads are in `Execute::needs`.
                let size = features.places() * size_of::<f32>();
                d.memory.per_point += for_each(|n| shape::bytes(n, n, size));
            }
        }
        let added = d.attributes.adds.iter();
        d.memory.per_point += added.map(|a| width(a.storage())).sum::<f64>();
        if files == Files::PerChunk && operation.takes_output() {
            d.keeps_chunks = Some(KeepsChunks::FilePerChunk);
        }
        if d.product == Product::Raster(Files::PerChunk) {
            let in_tiles = |res: f64, bands| InTiles {
                cell: [res; 2],
                bands,
            };
            // `describe` knows the cells of the others, those of the raster that they take.
            d.memory.in_tiles = match operation {
                Operation::Rasterize { res, method, .. } => {
                    Some(in_tiles(*res, method.names().len()))
                }
                Operation::RasterizeTriangulation { res } | Operation::Spikefree { res, .. } => {
                    Some(in_tiles(*res, 1))
                }
                _ => None,
            };
        }
        description
    }

    /// Whether it can stream (EN-16): a pipeline does when all its stages can.
    pub fn streams(&self) -> bool {
        self.loads.is_none()
    }

    /// Whether it can lead (EN-26): in a loaded run, take the batches of a chunk while
    /// they are decoded, before the points come together. Those that stream can,
    /// but for the ones that make something whose bytes go by the order or by the size
    /// of what they are given, a file or a raster: these get the chunk. So does one that
    /// keeps something for each point: a chunk may count with the points that come
    /// together alone (EN-24). A `load_raster` can too, whose raster has nothing to do with
    /// the points; what takes that raster gets the chunk.
    ///
    /// Which of them do lead is up to the plan
    /// ([`ReadPlan::in_batches`](crate::reads::ReadPlan::in_batches)).
    ///
    /// For the author of a stage: `points` of one that leads is called for each batch, so
    /// that a warning given there comes once for each. Give it at the end of the chunk.
    pub fn can_lead(&self) -> bool {
        let is_file = matches!(self.product, Product::Raster(_) | Product::Points(_));
        let keeps_points = self.memory.product_per_point > 0.0;
        // Its raster comes from a file alone, before the points.
        let is_of_file = self.name == "load_raster";
        is_of_file || self.streams() && !self.needs_order && !is_file && !keeps_points
    }
}

const RGB: [&str; 3] = ["R", "G", "B"];

const XYZ: [&str; 3] = [canonical::X, canonical::Y, canonical::Z];

/// The buffer of the neighbours of ST-35: those within `r`, or the nearest at any distance
/// where it is 0.
fn of_neighbours(r: f64) -> BufferNeed {
    if r > 0.0 {
        BufferNeed {
            // As that of `classify_with_ipf`.
            cell: r,
            ..BufferNeed::of(r)
        }
    } else {
        BufferNeed::of_metres(NEAREST_BUFFER)
    }
}

/// Says of a stage that what it does to a point goes by those up to `reach` around it,
/// in voxels, cells or distances of the size `cell` (FX-17 to FX-21). Of equal points
/// the first counts.
fn goes_by_neighbours(d: &mut Description, reach: f64, cell: f64) {
    d.loads = Some(Loads::Neighbours);
    d.buffer = Some(BufferNeed {
        cell,
        ..BufferNeed::of(reach)
    });
    d.needs_order = true;
    d.memory.per_point += GROUPED;
}

/// The same of a stage that goes by whole cells, which reach up to `x` and `y` from a
/// point. A disc is grown by a distance, and beyond its edge a corner of a cell can be as
/// far as the diagonal.
fn goes_by_cells(d: &mut Description, [x, y]: [f64; 2], cell: f64) {
    goes_by_neighbours(d, x.max(y), cell);
    d.loads = Some(Loads::Cells);
    if let Some(need) = &mut d.buffer {
        need.by_query = x.hypot(y);
    }
}

/// The bytes for each point of what `bytes` says of many points.
fn for_each(bytes: impl Fn(usize) -> u64) -> f64 {
    // The largest there are: a tree of just more points than a power of 2 has the most
    // nodes for each.
    let points = (1 << 20) + 1;
    bytes(points) as f64 / points as f64
}

/// Adds what these metrics read.
fn read_metrics(description: &mut Description, metrics: &Metrics) {
    if let Names::These(names) = &mut description.attributes.reads {
        names.extend(metrics.set().attributes());
    }
}

/// Whether a `rasterize` of this metric alone can stream (FX-13). It goes by
/// the name as written, as in lasR: `Z_max` is not `z_max`, and takes the
/// `default_value` (FX-14).
fn streams(name: &str) -> bool {
    matches!(name, "max" | "min" | "count" | "z_max" | "z_min")
}

/// Whether one of these is made of a sum, whose last bit depends on the
/// order of the values (EN-21).
fn sums(metrics: &MetricSet) -> bool {
    metrics.metrics().iter().any(|metric| {
        matches!(
            metric.function(),
            Function::Mean
                | Function::Sd
                | Function::Cv
                | Function::Sum
                | Function::Skew
                | Function::Kurt
        )
    })
}

/// The need of a `rasterize` that cannot stream (FX-15).
fn buffer(res: f64, window: f64, files: Files) -> BufferNeed {
    let half = ((window - res) / 2.0).max(0.0);
    let aligned = half + res;
    BufferNeed {
        by_query: aligned,
        by_area: if files == Files::PerChunk {
            aligned
        } else {
            half + aligned
        },
        cell: res,
        metres: 0.0,
    }
}

fn width(storage: StorageType) -> f64 {
    storage.size() as f64
}
