//! The model of a pipeline (EN-1 to EN-3): an ordered list of stages, the
//! files they run over and the options of the run.
//!
//! A pipeline is made in one of two ways, which give equal pipelines (EN-3):
//!
//! - [`read`] reads the JSON document that lasR writes (EN-4 to EN-7);
//! - the functions of [`stages`] make stages with the arguments of lasR's
//!   `api.h`, and [`Pipeline::new`] puts them together.
//!
//! Every [`Stage`] and every [`Pipeline`] that exists has passed the checks
//! that need no file: what is known only from the catalog (the chunks, the
//! names of the outputs, the attributes) is checked by the planner (EN-10).
//!
//! The rules are those of `Engine::parse` (`src/LASRcore/parser.cpp`),
//! `api::execute` (`src/LASRapi/execute.cpp`), the builders of
//! `src/LASRapi/api.cpp` and the `set_parameters` of each stage, in lasR at
//! `c16f7aa9` (GPL-3.0, THIRD_PARTY.md).

mod area;
mod catalogue;
mod connect;
mod error;
mod json;
pub mod stages;
mod texts;

use std::collections::{BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lasrust_algo::shape::{Features, Near};
use lasrust_algo::{Operand, csf, focal, layers, octree, pit_fill, ptd, walker};
use lasrust_core::alias::{ALIASES, canonical_of_alias};
use lasrust_core::attribute::canonical;
use lasrust_core::cloud::GpsTimeType;
use lasrust_core::{Attribute, BoundingBox};
use lasrust_io::Location;
use lasrust_io::geotiff::Resampling;

use crate::output::has_tag;

pub use area::{Area, Queries};
pub use catalogue::Unsupported;
pub use connect::{ConnectKey, Links, ProductKind, Takes};
pub use error::{PipelineError, PipelineWarning, StageName};
pub use json::{Document, read};
pub use texts::{Filter, Metrics};

// What the filters and the metrics of a pipeline are parsed into.
pub use lasrust_algo::{Matrix, MetricSet, ReaderFilter, StageFilter};

// The parameters of `classify_with_ptd`.
pub use lasrust_algo::ptd::Parameters as Densification;
// Which point of a cell `filter_grid` keeps.
pub use lasrust_algo::sampling::Extreme;
// The parameters of the cloth of `classify_with_csf`.
pub use lasrust_algo::csf::Parameters as Cloth;
// The parameters of `random_walker`.
pub use lasrust_algo::walker::Parameters as Walk;
// Those of `multichm`, and its rules by depth.
pub use lasrust_algo::layers::{Depth, Parameters as Layers};
/// The windows of a `local_maximum` (FX-31), as `lasrust-algo` has them.
pub use lasrust_algo::tops::{Tops, Windows, WindowsError};

/// The files a pipeline runs over, and how they are cut into chunks: what
/// the stage `build_catalog` of a document holds (EN-7).
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogOptions {
    /// The inputs (IO-43), at least one.
    pub files: Vec<Location>,
    /// The buffer the user asked for, 0 or more; that of the run is at least
    /// what its stages need (EN-15).
    pub buffer: f64,
    /// The size of by-grid chunks (DM-18), 0 for none.
    pub chunk: f64,
    /// Whether each source serves as a buffer only (DM-17), one value for each
    /// source of the catalog; `None` when nothing was said. The files of a
    /// directory are sources, so only the planner can compare the numbers: a
    /// list that is there and empty is one of the wrong length, as in lasR.
    pub noprocess: Option<Vec<bool>>,
    /// Whether each file is processed alone (EN-6).
    pub independent_files: bool,
}

impl CatalogOptions {
    /// These files, one chunk each, without a buffer.
    pub fn new(files: Vec<Location>) -> Self {
        Self {
            files,
            buffer: 0.0,
            chunk: 0.0,
            noprocess: None,
            independent_files: false,
        }
    }

    /// Checks each value alone.
    fn check(&self) -> Result<(), String> {
        if self.files.is_empty() {
            return Err("it names no input file".into());
        }
        for (name, value) in [("buffer", self.buffer), ("chunk", self.chunk)] {
            if !(value >= 0.0 && value.is_finite()) {
                return Err(format!("`{name}` must be a number from 0"));
            }
        }
        Ok(())
    }
}

/// A filter given to what uses none (D112).
const UNUSED_FILTER: &str = "it takes no `filter`";

const INDEPENDENT_FILES: &str = "`independent_files` requires a `buffer` and a `chunk` of 0";

/// The options of a run: the `processing` of a document (EN-6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The number of threads asked for, `None` for all that can run at once:
    /// [`Options::threads`] gives that of the run.
    pub ncores: Option<NonZeroUsize>,
    /// Whether progress is shown.
    pub progress: bool,
    /// Whether the run says more of what it does.
    pub verbose: bool,
    /// The file that holds the percentage done (EN-48).
    pub progress_file: Option<PathBuf>,
    /// The file of the log (EN-48).
    pub log_file: Option<PathBuf>,
    /// The file of the timings of the stages (EN-48).
    pub profile_file: Option<PathBuf>,
    /// The file that says which chunks are done (EN-51).
    pub checkpoint: Option<PathBuf>,
    /// Whether the run goes on with that file.
    pub resume: bool,
}

impl Default for Options {
    /// Those of a document whose `processing` is empty.
    fn default() -> Self {
        Self {
            ncores: Some(NonZeroUsize::MIN),
            progress: true,
            verbose: false,
            progress_file: None,
            log_file: None,
            profile_file: None,
            checkpoint: None,
            resume: false,
        }
    }
}

impl Options {
    /// The number of threads of a run where `available` can run at once
    /// (EN-6).
    pub fn threads(&self, available: NonZeroUsize) -> NonZeroUsize {
        self.ncores.map_or(available, |asked| asked.min(available))
    }
}

/// One stage of a pipeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
    uid: Option<Box<str>>,
    filter: Filter,
    output: Option<Box<str>>,
    /// What its keys name, one of each at most, in their order.
    connections: Vec<(ConnectKey, Box<str>)>,
    operation: Operation,
}

impl Stage {
    /// A stage that does this operation. `filter` holds the texts of its
    /// filter, none for no condition; `output` is the name of its output
    /// (EN-34), empty for none.
    ///
    /// # Errors
    ///
    /// A parameter that has no meaning, a filter that cannot be read, a
    /// `write_las` without output or whose output is neither `.las` nor `.laz`
    /// (D204), a `write_cog` whose output is not one `.tif` for the run, or what else
    /// lasrust does not support.
    pub fn new(
        mut operation: Operation,
        filter: Vec<String>,
        output: &str,
    ) -> Result<Self, PipelineError> {
        let algoname = operation.algoname();
        let refused = |reason: String| PipelineError::Stage {
            stage: StageName::new(None, algoname),
            reason,
        };
        operation.check().map_err(refused)?;
        let on_reader = matches!(operation, Operation::Reader(_));
        // Before the texts are read: advice on how to write one would be wrong.
        if !operation.takes_filter() && filter.iter().any(|text| !text.is_empty()) {
            // Ignored, the filter would not leave the points it was meant to.
            let changes = match operation.needs_points() {
                true if !matches!(
                    operation,
                    Operation::Nothing { .. } | Operation::Callback { .. }
                ) && !operation.makes_raster() =>
                {
                    ", and would change every point"
                }
                _ => "",
            };
            return Err(refused(format!("{UNUSED_FILTER}{changes}")));
        }
        let filter = Filter::new(filter, on_reader);
        let filter = filter.map_err(|error| refused(format!("`filter`: {error}")))?;
        if let Operation::WriteLas { version, copc, .. } = &mut operation {
            if output.is_empty() {
                return Err(refused("`output`, the file to write, is missing".into()));
            }
            if !ends_with(output, ".las") && !ends_with(output, ".laz") {
                return Err(refused("`output` must end with `.las` or `.laz`".into()));
            }
            if !is_copc(output) {
                if copc.is_some() {
                    return Err(refused(
                        "the output of `write_copc` must end with `.copc.laz`".into(),
                    ));
                }
            } else if version.is_some_and(|version| version != 4) {
                return Err(refused(
                    "a `.copc.laz` file has `version` 4, and no other".into(),
                ));
            } else {
                copc.get_or_insert_default();
            }
        }
        let of_run: &[&str] = match operation {
            Operation::WriteCog { .. } => &[".tif", ".tiff"],
            Operation::WriteVpc { .. } => &[".vpc"],
            _ => &[],
        };
        if !of_run.is_empty() {
            if output.is_empty() {
                return Err(refused("`output`, the file to write, is missing".into()));
            }
            if has_tag(output) {
                let reason = "`output` can hold no * and no tag: a run writes one file";
                return Err(refused(reason.into()));
            }
            if !of_run.iter().any(|end| ends_with(output, end)) {
                let ends: Vec<_> = of_run.iter().map(|end| format!("`{end}`")).collect();
                let reason = format!("`output` must end with {}", ends.join(" or "));
                return Err(refused(reason));
            }
        }
        Ok(Self {
            uid: None,
            filter,
            output: Some(output).filter(|o| !o.is_empty()).map(Box::from),
            connections: Vec::new(),
            operation,
        })
    }

    /// The same stage with this identifier, by which later stages connect to
    /// it. Without one, the pipeline gives it one (EN-2). A stage that is used
    /// twice in a pipeline has the same one twice (D111).
    pub fn with_uid(mut self, uid: &str) -> Self {
        self.uid = Some(uid.into());
        self
    }

    /// The same stage, which takes the product of the earlier stage that has this
    /// identifier (`connect`, ST-10). [`Pipeline::new`] checks that there is one and
    /// that it makes what this one takes.
    pub fn with_connect(self, uid: &str) -> Self {
        self.with_connection(ConnectKey::Connect, uid)
    }

    /// As [`with_connect`](Self::with_connect), by any key: a `region_growing` has two.
    /// An empty identifier names none.
    pub fn with_connection(mut self, key: ConnectKey, uid: &str) -> Self {
        self.connections.retain(|(of, _)| *of != key);
        if !uid.is_empty() {
            self.connections.push((key, uid.into()));
            self.connections.sort_by_key(|(key, _)| *key);
        }
        self
    }

    /// The identifier that `connect` names; [`Pipeline::connection`] is the stage.
    pub fn connect(&self) -> Option<&str> {
        self.names(ConnectKey::Connect)
    }

    /// The identifier that a key names.
    pub fn names(&self, key: ConnectKey) -> Option<&str> {
        let found = self.connections.iter().find(|(of, _)| *of == key);
        found.map(|(_, uid)| &**uid)
    }

    /// The identifier: always there in a [`Pipeline`], where several stages
    /// may have the same (D111).
    pub fn uid(&self) -> Option<&str> {
        self.uid.as_deref()
    }

    /// The filter.
    pub fn filter(&self) -> &Filter {
        &self.filter
    }

    /// The name of the output as it was given, wildcards and all (EN-34).
    pub fn output(&self) -> Option<&str> {
        self.output.as_deref()
    }

    /// What the stage does.
    pub fn operation(&self) -> &Operation {
        &self.operation
    }
}

/// The resampling method of this name.
fn resampling(name: &str) -> Result<Resampling, String> {
    Resampling::from_name(name).ok_or_else(|| {
        let all = Resampling::ALL.map(|method| format!("`{}`", method.name()));
        let (last, others) = all.split_last().unwrap_or((&all[0], &[]));
        format!(
            "`resampling` must be {} or {last}, and is '{}'",
            others.join(", "),
            lasrust_algo::quote(name)
        )
    })
}

/// Whether an output is a COPC file: its name ends with `.copc.laz`, in any
/// case, as LASlib tells it.
fn is_copc(output: &str) -> bool {
    ends_with(output, ".copc.laz")
}

/// Whether a name ends with this extension, in any case.
fn ends_with(name: &str, extension: &str) -> bool {
    let (name, extension) = (name.as_bytes(), extension.as_bytes());
    name.len() >= extension.len()
        && name[name.len() - extension.len()..].eq_ignore_ascii_case(extension)
}

/// What a stage does, with its parameters: the stages of phase 2 (section 8), and
/// of phase 3 those that are built.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Operation {
    /// `reader`, also written `reader_las` (ST-1): the queries, circles first
    /// (DM-19), none for the whole catalog, and the area that clips them (ST-41).
    Reader(Queries),
    /// `info` (ST-2).
    Info,
    /// `summarise` (ST-3).
    Summarise {
        /// The width of the bins of the histogram of Z.
        zwbin: f64,
        /// The width of the bins of the histogram of the intensity.
        iwbin: f64,
        /// The metrics of each chunk.
        metrics: Metrics,
    },
    /// `filter`, lasR's `delete_points()`: deletes the points that match its
    /// filter, every point without one (EN-29).
    DeletePoints,
    /// `edit_attribute` (ST-4).
    EditAttribute {
        /// The attribute, by its exact name.
        attribute: String,
        /// The value it takes.
        value: f64,
    },
    /// `add_attribute`, lasR's `add_extrabytes()` (ST-5).
    AddAttribute(Box<Attribute>),
    /// `remove_attribute` and `remove_attributes` (ST-6).
    RemoveAttributes(Vec<String>),
    /// `keep_attributes`, and `remove_attributes` with `keep` (ST-6).
    KeepAttributes(Vec<String>),
    /// `add_rgb` (ST-7).
    AddRgb,
    /// `remove_rgb`.
    RemoveRgb,
    /// `set_crs` (DM-37): a code, a WKT, or both.
    SetCrs {
        /// The EPSG code, which is not looked up here.
        epsg: Option<u32>,
        /// The WKT.
        wkt: Option<String>,
    },
    /// `transform_crs` (ST-42): the points go to the CRS of a code or of a WKT.
    TransformCrs {
        /// The EPSG code, which is not looked up here.
        epsg: Option<u32>,
        /// The WKT.
        wkt: Option<String>,
    },
    /// `stop_if` (EN-47).
    StopIf(StopCondition),
    /// `nothing`, for tests.
    Nothing {
        /// Asks for the points.
        read: bool,
        /// Asks for them by batches.
        stream: bool,
        /// Goes through them, which needs them loaded.
        r#loop: bool,
    },
    /// `rasterize` without `connect` (ST-8).
    Rasterize {
        /// The size of a cell.
        res: f64,
        /// The side of the square a point counts in; no larger than `res`, it
        /// has no effect (FX-15).
        window: f64,
        /// The metrics, one band each, at least one.
        method: Metrics,
        /// The value of a cell whose points the filter all rejects (FX-14).
        default_value: Option<f32>,
    },
    /// `rasterize` with `connect` (ST-12): the values of a triangulation at the centres
    /// of the cells.
    RasterizeTriangulation {
        /// The size of a cell.
        res: f64,
    },
    /// `triangulate` (ST-11): makes the triangles of the points.
    Triangulate {
        /// Which triangles count: all for 0, for a number above 0 those whose longest
        /// edge is shorter, and below 0 those where it is longer than its amount.
        max_edge: f64,
        /// The attribute whose values are interpolated in them, by its exact name.
        attribute: String,
    },
    /// `load_raster` (ST-15): reads a band of a GeoTIFF file.
    LoadRaster {
        /// The file.
        file: Location,
        /// The band, counted from 1.
        band: u32,
    },
    /// `hulls` (ST-33): the box of each chunk, or with `connect` the outline of its
    /// triangles.
    Hulls,
    /// `load_matrix` (ST-14): makes a matrix.
    LoadMatrix {
        /// The matrix.
        matrix: Matrix,
        /// Whether one that does not only turn and move points is refused.
        check: bool,
    },
    /// `transform_with` a raster, a triangulation or a matrix (ST-13, ST-14).
    TransformWith {
        /// What is done with the value of a raster or a triangulation. A matrix has
        /// no use for it, nor for the other two.
        operator: Operator,
        /// Whether the value of a raster is interpolated between its cells.
        bilinear: bool,
        /// The attribute that takes the value in the place of Z.
        store_in: Option<String>,
    },
    /// `spikefree` (ST-16).
    Spikefree {
        /// The size of a cell.
        res: f64,
        /// The longest side of a triangle that can freeze; 0 takes it from the density
        /// of the points.
        freeze_distance: f64,
        /// How far below its corners a point must lie to freeze it.
        height_buffer: f64,
    },
    /// `focal` (ST-21).
    Focal {
        /// The diameter of the window around a cell, in the unit of the coordinates.
        size: f64,
        /// What is made of the values in it.
        function: focal::Function,
    },
    /// `pit_fill` (ST-22).
    PitFill {
        /// What is a pit or a spike, and how it is filled.
        parameters: pit_fill::Parameters,
    },
    /// `classify_with_ptd` (ST-19): a class for the ground points that the progressive
    /// densification of a triangulation finds.
    ClassifyWithPtd {
        /// Those of the densification. The `buffer` is in metres (D253).
        parameters: ptd::Parameters,
        /// `buffer_size`, which counts in the place of that `buffer`, in the unit of the
        /// coordinates.
        ring: Option<f64>,
        /// The class.
        class: u8,
    },
    /// `write_las` to a LAS, LAZ or COPC file (ST-9).
    WriteLas {
        /// Whether the points of the buffer are written too.
        keep_buffer: bool,
        /// The minor version, 0 to 4 for LAS 1.0 to 1.4 (IO-25).
        version: Option<u8>,
        /// The point format, 0 to 10.
        pdrf: Option<u8>,
        /// Which encoding the GPS times are of, whatever the headers of the
        /// sources say (D140).
        gps_time_type: Option<GpsTimeType>,
        /// What a COPC file is: `None` for one of LAS or LAZ, and the defaults for
        /// a `.copc.laz` output that comes without ([`Stage::new`]).
        copc: Option<Box<CopcOptions>>,
    },
    /// `write_cog` (IO-60): a Cloud Optimized GeoTIFF of the raster of an earlier stage.
    WriteCog {
        /// How its overviews are made.
        resampling: Resampling,
    },
    /// `sampling_voxel` (FX-18): one point of each voxel.
    SamplingVoxel {
        /// The side of a voxel.
        res: f64,
        /// The order of the points: random above 0, else that of the cloud.
        shuffle_size: i32,
    },
    /// `sampling_pixel` (FX-18, FX-19): one point of each cell.
    SamplingPixel {
        /// The side of a cell.
        res: f64,
        /// Which point stays.
        method: PixelMethod,
        /// The attribute whose value `min` and `max` compare.
        use_attribute: String,
        /// As that of `sampling_voxel`, for `random` alone.
        shuffle_size: i32,
    },
    /// `sampling_poisson` (FX-20): no two points nearer than a distance.
    SamplingPoisson {
        /// The distance.
        distance: f64,
        /// As that of `sampling_voxel`.
        shuffle_size: i32,
    },
    /// `filter_grid`, lasR's `filter_with_grid()` (FX-19): the highest or the lowest
    /// point of each cell.
    FilterGrid {
        /// The side of a cell.
        res: f64,
        /// Which point stays.
        operator: Extreme,
    },
    /// `callback` (ST-44): the points of each chunk for the program that has the run.
    Callback {
        /// The attributes that it gets.
        exposed: Exposed,
        /// Whether it gets the points of the core region alone.
        drop_buffer: bool,
    },
    /// `keep_latest` (FX-36), of a fork of lasR: the points of the last acquisition of
    /// each cell.
    KeepLatest {
        /// The side of a cell.
        res: f64,
        /// How much older than the last of its cell a point can be, in the unit of the
        /// attribute.
        window: f64,
        /// The attribute that says when a point was measured.
        use_attribute: String,
    },
    /// `classify_with_ivf` (FX-21): a class for the points of voxels with few others
    /// around.
    ClassifyWithIvf {
        /// The sides of a voxel along X, Y and Z.
        res: [f64; 3],
        /// How many points in the 26 voxels around are enough.
        n: u32,
        /// The class.
        class: u8,
    },
    /// `sort`, lasR's `sort_points()` (FX-22): the points in the order of cells of
    /// 50 m, or as they are.
    Sort {
        /// Whether they are put in that order.
        spatial: bool,
    },
    /// `write_vpc` (ST-43): the files of the run in a virtual point cloud.
    WriteVpc {
        /// Whether the files are listed by their full paths.
        absolute_path: bool,
        /// Whether the date of a file is that of its first point.
        use_gpstime: bool,
    },
    /// `write_lax` (ST-37): the spatial indexes of the files of the run.
    WriteLax {
        /// Whether that of a LAZ file goes into the file.
        embedded: bool,
        /// Whether an index that is there is made anew.
        overwrite: bool,
    },
    /// `classify_with_csf` (ST-18): a class for the ground points that a cloth
    /// simulation finds.
    ClassifyWithCsf {
        /// Those of the simulation.
        parameters: csf::Parameters,
        /// The class.
        class: u8,
    },
    /// `classify_with_sor` (FX-23): a class for the points that are far from their
    /// neighbours.
    ClassifyWithSor {
        /// How many neighbours count.
        k: usize,
        /// How many deviations above the mean of all is far, with its decimals (D291).
        m: f64,
        /// The class.
        class: u8,
    },
    /// `svd`, lasR's `geometry_features()` (ST-35, FX-35): attributes for the shape that
    /// the neighbours of a point have.
    Svd {
        /// How many of the nearest neighbours count, the point among them; 0 for all
        /// within `r`.
        k: usize,
        /// How near they are, in the unit of the coordinates: the distance itself, where
        /// lasR looks as far as its square root (D288). 0 for any distance.
        r: f64,
        /// What is recorded.
        features: Features,
        /// Whether the normals look up.
        always_up: bool,
    },
    /// `classify_with_ipf` (FX-24): a class for the points with few others around.
    ClassifyWithIpf {
        /// How near a neighbour is, in the unit of the coordinates: the distance
        /// itself, where lasR looks as far as its square root (D288).
        radius: f64,
        /// How many neighbours are few: a point with more keeps its class.
        n: usize,
        /// The class.
        class: u8,
    },
    /// `local_maximum` (ST-31): the tops of trees among the points, or among the cells of
    /// the raster of `connect`, which has none of the attributes below.
    LocalMaximum {
        /// The windows, and the least height of a tree.
        tops: Tops,
        /// The attribute whose highest values are tops: `Z`, but for points.
        attribute: String,
        /// Whether a tree has other attributes of its point too.
        record: bool,
        /// The attribute that gets 1 at a top and 0 at every other point.
        store_in: Option<String>,
    },
    /// `region_growing` (ST-32), whose raster is that of `connect1` and whose seeds are the
    /// trees of `connect2`. Not run yet.
    RegionGrowing {
        /// The least height of a cell of a crown.
        th_tree: f64,
        /// The part of the height of the seed that a cell is above.
        th_seed: f64,
        /// The part of the mean of the crown that a cell is above.
        th_cr: f64,
        /// The largest diameter of a crown.
        max_cr: f64,
    },
    /// `random_walker` (ST-38), of a fork of lasR, which takes what a `region_growing`
    /// does.
    RandomWalker {
        /// Those of the walk.
        parameters: walker::Parameters,
    },
    /// `multichm` (ST-39), of a fork of lasR: the tops of trees in the layers of the
    /// canopy, among the points.
    Multichm {
        /// The side of a cell.
        res: f64,
        /// Those of the search.
        parameters: Box<layers::Parameters>,
    },
    /// `neighborhood_metrics` (ST-36): the metrics of the points around each tree of the
    /// stage that `connect` names.
    NeighborhoodMetrics {
        /// How many of the nearest points count; 0 for all within `r`.
        k: usize,
        /// How near they are, in the unit of the coordinates: the distance itself, where
        /// lasR looks as far as its square root (D288). 0 for any distance.
        r: f64,
        /// The metrics, an attribute each, at least one, and none twice.
        metrics: Metrics,
    },
}

/// Checks the choice of neighbours of ST-35.
fn neighbours(k: usize, r: f64) -> Result<(), String> {
    match Near::of(k, r) {
        Ok(Some(_)) if r.is_finite() => Ok(()),
        Ok(None) => Err(
            "it needs a number of neighbours in `k`, a radius in `r`, or both, \
                         above 0"
                .into(),
        ),
        _ => Err("`r` must be a number from 0".into()),
    }
}

/// The attributes that a `callback` gives (ST-44).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exposed {
    /// All of them.
    all: bool,
    /// All that are none of LAS.
    extra: bool,
    /// Some of these, by their places among them, from 1.
    places: BTreeSet<usize>,
    names: BTreeSet<String>,
}

impl Exposed {
    /// Those of the letters of lasR's `expose`.
    pub(super) fn letters(letters: &str) -> Result<Self, String> {
        let mut exposed = Self::none();
        for letter in letters.chars() {
            match letter {
                '*' => exposed.all = true,
                'E' | '0' => exposed.extra = true,
                '1'..='9' => {
                    exposed.places.insert(letter as usize - '0' as usize);
                }
                'C' => {
                    let channel = canonical::SCANNER_CHANNEL;
                    exposed.names.insert(channel.name().into());
                }
                'R' | 'G' | 'B' => {
                    exposed.names.insert(letter.into());
                }
                _ => match canonical_of_alias(letter.encode_utf8(&mut [0; 4])) {
                    Some(name) => {
                        exposed.names.insert(name.into());
                    }
                    None => {
                        let letter = lasrust_algo::quote(letter.encode_utf8(&mut [0; 4]));
                        return Err(format!("`expose` has '{letter}', which names no attribute"));
                    }
                },
            }
        }
        exposed.checked()
    }

    /// Those of these names, or of their aliases.
    pub(super) fn names(names: Vec<String>) -> Result<Self, String> {
        let names = names.into_iter().filter(|name| !name.is_empty());
        let names = names.map(|name| match canonical_of_alias(&name) {
            Some(canonical) => canonical.to_owned(),
            None => name,
        });
        let names = names.collect();
        Self {
            names,
            ..Self::none()
        }
        .checked()
    }

    fn none() -> Self {
        Self {
            all: false,
            extra: false,
            places: BTreeSet::new(),
            names: BTreeSet::new(),
        }
    }

    fn checked(self) -> Result<Self, String> {
        match self == Self::none() {
            true => Err("`expose` names no attribute".into()),
            false => Ok(self),
        }
    }

    /// Their names; `None` when these go by what the points have.
    pub(crate) fn known(&self) -> Option<&BTreeSet<String>> {
        let is_known = !self.all && !self.extra && self.places.is_empty();
        is_known.then_some(&self.names)
    }

    /// Whether an attribute is one of them. `extra` is its place among those that are none
    /// of LAS, from 1.
    pub(crate) fn has(&self, name: &str, extra: Option<usize>) -> bool {
        self.all
            || self.names.contains(name)
            || extra.is_some_and(|place| self.extra || self.places.contains(&place))
    }

    /// Whether an attribute is one of LAS (DM-2).
    pub(crate) fn is_canonical(name: &str) -> bool {
        name == canonical::SCANNER_CHANNEL.name() || ALIASES.iter().any(|&(of, _)| of == name)
    }
}

/// Which point of a cell `sampling_pixel` keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelMethod {
    /// Any: the first in the order of the stage.
    Random,
    /// The one with the lowest value.
    Min,
    /// The one with the highest value.
    Max,
}

/// What `transform_with` does with the value of a raster or a triangulation (ST-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    /// `-`: takes it from Z.
    Subtract,
    /// `+`: adds it to Z.
    Add,
    /// `=`: stores it in an attribute.
    Set,
}

/// The shape of one query of a reader (DM-22).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Query {
    /// A disc.
    Circle {
        /// X of its centre.
        x: f64,
        /// Y of its centre.
        y: f64,
        /// Its radius, above 0.
        radius: f64,
    },
    /// A rectangle.
    Rectangle(BoundingBox),
}

/// When a chunk skips the stages from a `stop_if` on (EN-47).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StopCondition {
    /// `outside_bbox`: its box does not meet this one.
    OutsideBox(BoundingBox),
    /// `chunk_id_below`: its index, from 0, is less than this number less 1.
    ChunkIdBelow(i32),
}

impl Operation {
    /// The `algoname` that lasR's builders write for it.
    pub fn algoname(&self) -> &'static str {
        match self {
            Self::Reader(_) => "reader",
            Self::Info => "info",
            Self::Summarise { .. } => "summarise",
            Self::DeletePoints => "filter",
            Self::EditAttribute { .. } => "edit_attribute",
            Self::AddAttribute(_) => "add_attribute",
            Self::RemoveAttributes(_) | Self::KeepAttributes(_) => "remove_attributes",
            Self::AddRgb => "add_rgb",
            Self::RemoveRgb => "remove_rgb",
            Self::SetCrs { .. } => "set_crs",
            Self::TransformCrs { .. } => "transform_crs",
            Self::StopIf(_) => "stop_if",
            Self::Nothing { .. } => "nothing",
            Self::Rasterize { .. } | Self::RasterizeTriangulation { .. } => "rasterize",
            Self::Triangulate { .. } => "triangulate",
            Self::Spikefree { .. } => "spikefree",
            Self::Focal { .. } => "focal",
            Self::PitFill { .. } => "pit_fill",
            Self::LoadRaster { .. } => "load_raster",
            Self::Hulls => "hulls",
            Self::LoadMatrix { .. } => "load_matrix",
            Self::TransformWith { .. } => "transform_with",
            Self::WriteLas { .. } => "write_las",
            Self::WriteCog { .. } => "write_cog",
            Self::ClassifyWithPtd { .. } => "classify_with_ptd",
            Self::SamplingVoxel { .. } => "sampling_voxel",
            Self::SamplingPixel { .. } => "sampling_pixel",
            Self::SamplingPoisson { .. } => "sampling_poisson",
            Self::FilterGrid { .. } => "filter_grid",
            Self::KeepLatest { .. } => "keep_latest",
            Self::ClassifyWithIvf { .. } => "classify_with_ivf",
            Self::Sort { .. } => "sort",
            Self::WriteVpc { .. } => "write_vpc",
            Self::WriteLax { .. } => "write_lax",
            Self::ClassifyWithCsf { .. } => "classify_with_csf",
            Self::ClassifyWithSor { .. } => "classify_with_sor",
            Self::ClassifyWithIpf { .. } => "classify_with_ipf",
            Self::LocalMaximum { .. } => "local_maximum",
            Self::RegionGrowing { .. } => "region_growing",
            Self::RandomWalker { .. } => "random_walker",
            Self::Multichm { .. } => "multichm",
            Self::Svd { .. } => "svd",
            Self::NeighborhoodMetrics { .. } => "neighborhood_metrics",
            Self::Callback { .. } => "callback",
        }
    }

    /// The product that it makes for later stages, and those that it takes from
    /// earlier ones (ST-10).
    pub fn links(&self) -> Links {
        connect::links(self.algoname())
    }

    /// Whether the stage makes a raster, which goes to its output if it has one.
    pub(crate) fn makes_raster(&self) -> bool {
        self.links().makes == Some(ProductKind::Raster) && !self.links().of_run
    }

    /// Whether it needs the points of a chunk, and so a reader before it
    /// (8.1).
    pub fn needs_points(&self) -> bool {
        match self {
            Self::Reader(_)
            | Self::Info
            | Self::SetCrs { .. }
            | Self::StopIf(_)
            | Self::WriteLax { .. }
            | Self::WriteVpc { .. }
            | Self::Focal { .. }
            | Self::PitFill { .. }
            | Self::LoadRaster { .. }
            | Self::Hulls
            | Self::WriteCog { .. }
            | Self::LoadMatrix { .. } => false,
            Self::Nothing {
                read,
                stream,
                r#loop,
            } => *read || *stream || *r#loop,
            _ => true,
        }
    }

    /// Whether the filter of the stage has a meaning (EN-29).
    fn takes_filter(&self) -> bool {
        matches!(
            self,
            Self::Reader(_)
                | Self::Summarise { .. }
                | Self::DeletePoints
                | Self::EditAttribute { .. }
                | Self::Rasterize { .. }
                | Self::Triangulate { .. }
                | Self::Spikefree { .. }
                | Self::WriteLas { .. }
                | Self::ClassifyWithPtd { .. }
                | Self::SamplingVoxel { .. }
                | Self::SamplingPixel { .. }
                | Self::SamplingPoisson { .. }
                | Self::FilterGrid { .. }
                | Self::KeepLatest { .. }
                | Self::ClassifyWithIvf { .. }
                | Self::ClassifyWithCsf { .. }
                | Self::ClassifyWithSor { .. }
                | Self::ClassifyWithIpf { .. }
                | Self::LocalMaximum { .. }
                | Self::Multichm { .. }
                | Self::Svd { .. }
                | Self::NeighborhoodMetrics { .. }
        )
    }

    /// Whether the cells of its raster hold the numbers of trees.
    pub(crate) fn makes_crowns(&self) -> bool {
        matches!(self, Self::RegionGrowing { .. } | Self::RandomWalker { .. })
    }

    /// Whether the stage writes to its output.
    pub(crate) fn takes_output(&self) -> bool {
        self.makes_raster()
            || matches!(
                self,
                Self::WriteLas { .. }
                    | Self::WriteCog { .. }
                    | Self::WriteVpc { .. }
                    | Self::Hulls
                    | Self::Triangulate { .. }
                    | Self::LocalMaximum { .. }
                    | Self::Multichm { .. }
                    | Self::NeighborhoodMetrics { .. }
            )
    }

    /// Checks the parameters alone.
    fn check(&self) -> Result<(), String> {
        let positive = |name: &str, value: f64| {
            if value > 0.0 && value.is_finite() {
                Ok(())
            } else {
                Err(format!("`{name}` must be a number above 0"))
            }
        };
        match self {
            Self::Reader(queries) => {
                for (number, query) in (1..).zip(queries.iter()) {
                    if let Query::Circle { x, y, radius } = query {
                        if !(x.is_finite() && y.is_finite()) {
                            return Err(format!("the centre of circle {number} is not a point"));
                        }
                        if !(*radius > 0.0 && radius.is_finite()) {
                            return Err(format!("the radius of circle {number} is not above 0"));
                        }
                    }
                }
                Ok(())
            }
            Self::Summarise { zwbin, iwbin, .. } => {
                positive("zwbin", *zwbin)?;
                positive("iwbin", *iwbin)
            }
            Self::EditAttribute { attribute, value } => {
                if attribute.is_empty() {
                    Err("`attribute`, the name of the attribute to edit, is missing".into())
                } else if is_coordinate(attribute) {
                    Err("editing the coordinates of points is not allowed".into())
                } else if !value.is_finite() {
                    Err("`value` must be a number".into())
                } else {
                    Ok(())
                }
            }
            Self::AddAttribute(attribute) if attribute.name().is_empty() => {
                Err("`name`, the name of the attribute to add, is empty".into())
            }
            Self::RemoveAttributes(names) if names.iter().any(|name| is_coordinate(name)) => {
                Err("removing the coordinates of points is not allowed".into())
            }
            Self::SetCrs { epsg, wkt } | Self::TransformCrs { epsg, wkt } => {
                if epsg.is_none_or(|code| code == 0) && wkt.as_ref().is_none_or(String::is_empty) {
                    Err(
                        "it gives no CRS: neither an EPSG code above 0 in `epsg` nor a `wkt`"
                            .into(),
                    )
                } else {
                    Ok(())
                }
            }
            Self::Focal { size, .. } if !(size.is_finite() && *size >= 0.0) => {
                Err("`size` must be a number of 0 or more".into())
            }
            Self::Spikefree {
                res,
                freeze_distance,
                height_buffer,
            } => {
                positive("res", *res)?;
                if !(freeze_distance.is_finite() && *freeze_distance >= 0.0) {
                    return Err("`freeze_distance` must be a number of 0 or more".into());
                }
                positive("height_buffer", *height_buffer)?;
                if *height_buffer as f32 == 0.0 {
                    return Err("`height_buffer` is 0 as a 32-bit number".into());
                }
                Ok(())
            }
            Self::Rasterize {
                res,
                window,
                method,
                default_value,
            } => {
                positive("res", *res)?;
                if !window.is_finite() {
                    return Err("`window` must be a number".into());
                }
                if method.is_empty() {
                    return Err("`method` names no metric".into());
                }
                if default_value.is_some_and(|value| !value.is_finite()) {
                    return Err("`default_value` does not fit in a 32-bit number".into());
                }
                Ok(())
            }
            Self::RasterizeTriangulation { res } => positive("res", *res),
            Self::Triangulate {
                max_edge,
                attribute,
            } => {
                if !max_edge.is_finite() {
                    Err("`max_edge` must be a number".into())
                } else if attribute.is_empty() {
                    Err(
                        "`use_attribute`, the name of the attribute to interpolate, is \
                         empty"
                            .into(),
                    )
                } else {
                    Ok(())
                }
            }
            Self::LoadRaster { band: 0, .. } => Err("`band` counts from 1".into()),
            Self::LoadMatrix {
                matrix,
                check: true,
            } => matrix.check().map_err(|error| error.to_string()),
            Self::TransformWith {
                operator: Operator::Set,
                store_in: None,
                ..
            } => Err("the operator `=` needs `store_in_attribute`".into()),
            Self::WriteLas {
                version,
                pdrf,
                copc,
                ..
            } => {
                check_format(*version, *pdrf)?;
                copc.as_ref().map_or(Ok(()), |copc| copc.check())
            }
            Self::ClassifyWithPtd {
                parameters, ring, ..
            } => {
                let parameters = ptd::Parameters {
                    buffer: ring.unwrap_or(parameters.buffer),
                    ..*parameters
                };
                parameters.check().map_err(|error| match error {
                    ptd::Error::Parameter { name, needs, .. } => {
                        format!("`{name}` must be {needs}")
                    }
                    error => error.to_string(),
                })
            }
            Self::SamplingVoxel { res, .. } | Self::FilterGrid { res, .. } => positive("res", *res),
            Self::SamplingPixel {
                res,
                method,
                use_attribute,
                ..
            } => {
                positive("res", *res)?;
                // `random` does not read it.
                if *method != PixelMethod::Random && Operand::parse(use_attribute).is_none() {
                    return Err("`use_attribute` names no attribute".into());
                }
                Ok(())
            }
            Self::KeepLatest {
                res,
                window,
                use_attribute,
            } => {
                positive("res", *res)?;
                positive("window", *window)?;
                if Operand::parse(use_attribute).is_none() {
                    return Err("`use_attribute` names no attribute".into());
                }
                Ok(())
            }
            Self::SamplingPoisson { distance, .. } => {
                positive("distance", *distance)?;
                // Squares are compared.
                if !(distance * distance).is_normal() {
                    return Err("`distance` is too small or too large to be compared".into());
                }
                Ok(())
            }
            Self::ClassifyWithIvf { res: [x, y, z], .. } => {
                positive("res_x", *x)?;
                positive("res_y", *y)?;
                positive("res_z", *z)
            }
            Self::ClassifyWithCsf { parameters, .. } => {
                parameters.check().map_err(|error| match error {
                    csf::Error::Parameter { name, expected, .. } => {
                        format!("`{name}` must be a number {expected}")
                    }
                    error => error.to_string(),
                })
            }
            Self::ClassifyWithSor { k, m, .. } => {
                if *k < 2 {
                    Err("`k` must be a number of neighbours from 2".into())
                } else if !m.is_finite() {
                    Err("`m` must be a number".into())
                } else {
                    Ok(())
                }
            }
            Self::ClassifyWithIpf { radius, .. } => positive("radius", *radius),
            Self::NeighborhoodMetrics { k, r, metrics } => {
                let names = metrics.names();
                let mut seen = HashSet::new();
                let again = names.iter().find(|name| !seen.insert(name.as_str()));
                if names.is_empty() {
                    return Err("`metrics` must name at least one metric".into());
                } else if let Some(name) = again {
                    let name = lasrust_algo::quote(name);
                    return Err(format!(
                        "`metrics` has '{name}' twice, and a feature cannot have two attributes \
                         of one name"
                    ));
                }
                neighbours(*k, *r)
            }
            Self::LocalMaximum {
                tops,
                attribute,
                store_in,
                ..
            } => {
                if !tops.min_height.is_finite() {
                    Err("`min_height` must be a number".into())
                } else if attribute.is_empty() {
                    Err(
                        "`use_attribute`, the name of the attribute that is the highest at \
                         a top, is empty"
                            .into(),
                    )
                } else if store_in.as_deref().is_some_and(is_coordinate) {
                    Err("editing the coordinates of points is not allowed".into())
                } else {
                    Ok(())
                }
            }
            Self::RegionGrowing {
                th_tree,
                th_seed,
                th_cr,
                max_cr,
            } => {
                for (name, value) in [("th_tree", th_tree), ("th_seed", th_seed), ("th_cr", th_cr)]
                {
                    if !value.is_finite() {
                        return Err(format!("`{name}` must be a number"));
                    }
                }
                positive("max_cr", *max_cr)
            }
            Self::RandomWalker { parameters } => parameters.check().map_err(|error| match error {
                walker::Error::Parameter {
                    parameter, needs, ..
                } => format!("`{parameter}` must be {needs}"),
                error => error.to_string(),
            }),
            Self::Multichm { res, parameters } => {
                positive("res", *res)?;
                parameters.check().map_err(|error| error.to_string())
            }
            Self::Svd { k, r, .. } => match Near::of(*k, *r) {
                Ok(Some(_)) if r.is_finite() => Ok(()),
                Ok(None) => Err(
                    "it needs a number of neighbours in `k`, a radius in `r`, or \
                                 both, above 0"
                        .into(),
                ),
                _ => Err("`r` must be a number from 0".into()),
            },
            _ => Ok(()),
        }
    }
}

/// A number in the precision in which lasR takes the parameters of some stages, so that
/// it compares as there.
fn as_single(value: f64) -> f64 {
    f64::from(value as f32)
}

/// The parameters of a `classify_with_ptd` in that precision.
fn single(of: &ptd::Parameters) -> ptd::Parameters {
    ptd::Parameters {
        distance: as_single(of.distance),
        angle: as_single(of.angle),
        res: as_single(of.res),
        spacing: as_single(of.spacing),
        buffer: as_single(of.buffer),
        max_iter: of.max_iter,
        outlier: of.outlier,
    }
}

/// Whether this names a coordinate, which no stage edits or removes; the
/// aliases of the other attributes are not read here (DM-5).
pub(crate) fn is_coordinate(name: &str) -> bool {
    matches!(name, "x" | "X" | "y" | "Y" | "z" | "Z")
}

/// What a COPC file is (IO-64).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CopcOptions {
    /// How the octree is filled: `density`, `max_depth`, `max_extra_depth` and
    /// `max_points_per_chunk`.
    pub octree: octree::Options,
    /// The box that the cube of the octree is made for in the place of that of the
    /// points, `[xmin, ymin, zmin, xmax, ymax, zmax]`.
    pub bbox: Option<[f64; 6]>,
}

impl CopcOptions {
    fn check(&self) -> Result<(), String> {
        let octree = &self.octree;
        if ![64, 128, 256, 512].contains(&octree.density) {
            return Err("`density` must be 64, 128, 256 or 512".into());
        }
        let deepest = octree::DEEPEST;
        if octree.max_depth.is_some_and(|depth| depth > deepest) {
            return Err(format!(
                "`max_depth` must be a depth from 0 to {deepest}, or -1 for one that the points \
                 decide"
            ));
        }
        if octree.max_extra_depth.is_some_and(|depth| depth > deepest) {
            return Err(format!(
                "`max_extra_depth` must be a number of depths from 0 to {deepest}, or -1 for as \
                 many as there may be"
            ));
        }
        let least = octree::LEAST as u32;
        if !(least..=i32::MAX as u32).contains(&octree.max_points) {
            return Err(format!(
                "`max_points_per_chunk` must be a number of points from {least} to {}, or -1 for \
                 the default",
                i32::MAX
            ));
        }
        let Some(bbox) = self.bbox else {
            return Ok(());
        };
        if !bbox.iter().all(|edge| edge.is_finite()) || (0..3).any(|i| bbox[i] > bbox[i + 3]) {
            return Err(
                "`bbox` must be xmin, ymin, zmin, xmax, ymax, zmax, each minimum no larger than \
                 its maximum"
                    .into(),
            );
        }
        Ok(())
    }
}

/// The version and the point format of a file to write, each alone and
/// together, as the builder of lasR checks them (IO-25).
fn check_format(version: Option<u8>, pdrf: Option<u8>) -> Result<(), String> {
    if version.is_some_and(|version| version > 4) {
        return Err("`version` must be a minor version of LAS from 0 to 4".into());
    }
    let Some(pdrf) = pdrf else {
        return Ok(());
    };
    let oldest = match pdrf {
        0 | 1 => 0,
        2 | 3 => 2,
        4 | 5 => 3,
        6..=10 => 4,
        _ => return Err("`pdrf` must be a point format from 0 to 10".into()),
    };
    match version {
        Some(version) if version < oldest => Err(format!(
            "`pdrf` {pdrf} needs a `version` of {oldest} or more, and `version` is {version}"
        )),
        _ => Ok(()),
    }
}

/// A pipeline: the files, the options and the stages of a run.
///
/// Two pipelines are equal when these are, the identifiers of the stages
/// included, wherever the first stage stood in a document.
#[derive(Clone, Debug)]
pub struct Pipeline {
    catalog: CatalogOptions,
    options: Options,
    stages: Vec<Stage>,
    /// The places of the stages that each connects to.
    connections: Vec<connect::Connections>,
    /// For each stage that makes a raster out of another, the place of the one with which
    /// they begin; its own for any other.
    makers: Vec<usize>,
    /// The place of the first stage: 2 after a `build_catalog`.
    first: usize,
    /// Where the relative names of a run start, `None` for the current directory.
    directory: Option<Arc<Path>>,
}

impl PartialEq for Pipeline {
    fn eq(&self, other: &Self) -> bool {
        // Named one by one, so that a new field is not forgotten.
        let Self {
            catalog,
            options,
            stages,
            // They follow from the stages.
            connections: _,
            makers: _,
            first: _,
            // Of a run, and not of the pipeline.
            directory: _,
        } = self;
        *catalog == other.catalog && *options == other.options && *stages == other.stages
    }
}

impl Pipeline {
    /// What a stage does, whatever the identifiers of the stages are: the same for the same
    /// stage, in one version of lasrust.
    pub(crate) fn identity(&self, index: usize) -> impl std::fmt::Debug + '_ {
        let Stage {
            uid: _,
            filter,
            output,
            connections,
            operation,
        } = &self.stages[index];
        let connections = connections.iter();
        let connections = connections.map(|(key, _)| (*key, self.connection(index, *key)));
        (filter, output, connections.collect::<Vec<_>>(), operation)
    }

    /// The same with this value of the option `chunk`.
    pub(crate) fn with_chunk(&self, chunk: f64) -> Self {
        let mut pipeline = self.clone();
        pipeline.catalog.chunk = chunk;
        pipeline
    }

    /// Puts a pipeline together. A stage without identifier gets
    /// `stage-<n>`, `n` its place (EN-2), so that the same stages always have
    /// the same identifiers.
    ///
    /// # Errors
    ///
    /// No reader, or more than one; a stage that needs points before the
    /// reader (EN-1); a `connect` that names no earlier stage that makes what the stage
    /// takes, or one of several with the same identifier (ST-10, D111); a `pit_fill` of a raster
    /// of several bands (ST-10); no input file, a negative buffer or chunk, or
    /// `independent_files` with a buffer, chunks or queries (EN-6).
    pub fn new(
        catalog: CatalogOptions,
        options: Options,
        stages: Vec<Stage>,
    ) -> Result<Self, PipelineError> {
        Self::numbered(catalog, options, stages, 1)
    }

    /// As [`Pipeline::new`], the first stage having this number in messages.
    fn numbered(
        catalog: CatalogOptions,
        options: Options,
        mut stages: Vec<Stage>,
        first: usize,
    ) -> Result<Self, PipelineError> {
        catalog.check().map_err(PipelineError::Options)?;
        if catalog.independent_files && (catalog.buffer != 0.0 || catalog.chunk != 0.0) {
            return Err(PipelineError::Options(INDEPENDENT_FILES.into()));
        }
        let mut has_reader = false;
        for (number, stage) in (first..).zip(&stages) {
            let refused = |reason: &str| {
                Err(PipelineError::Stage {
                    stage: StageName::new(Some(number), stage.operation.algoname()),
                    reason: reason.into(),
                })
            };
            if catalog.independent_files && matches!(stage.operation, Operation::KeepLatest { .. })
            {
                return refused(
                    "it compares the acquisitions that overlap, and with `independent_files` \
                     no file sees the points of another",
                );
            }
            if let Operation::Reader(queries) = &stage.operation {
                if has_reader {
                    return refused("the pipeline has a reader already, and can have only one");
                }
                if catalog.independent_files && !queries.is_empty() {
                    return refused("`independent_files` cannot be combined with queries");
                }
                has_reader = true;
            } else if stage.operation.needs_points() && !has_reader {
                return refused("it needs points, and no reader comes before it");
            }
        }
        if !has_reader {
            return Err(PipelineError::Options("it has no reader".into()));
        }
        name_stages(&mut stages, first);
        let connections = connect::resolve(&stages, first)?;
        let mut makers: Vec<usize> = Vec::with_capacity(stages.len());
        for (index, from) in connections.iter().enumerate() {
            let is_raster =
                |of: &usize| stages[*of].operation.links().makes == Some(ProductKind::Raster);
            let from = from.iter().map(|&(_, from)| from).find(is_raster);
            let from = from.filter(|_| is_raster(&index));
            makers.push(from.map_or(index, |from| makers[from]));
        }
        let pipeline = Self {
            catalog,
            options,
            connections,
            makers,
            stages,
            first,
            directory: None,
        };
        for (index, stage) in pipeline.stages.iter().enumerate() {
            let bands = pipeline.band_count(index);
            if let (Operation::PitFill { .. }, true) = (&stage.operation, bands > 1) {
                let name = |of: usize| {
                    StageName::new(Some(first + of), pipeline.stages[of].operation.algoname())
                };
                let from = pipeline
                    .connection(index, ConnectKey::Connect)
                    .unwrap_or_default();
                // lasR finds it when it comes to the cells (ST-10).
                return Err(PipelineError::Stage {
                    stage: name(index),
                    reason: format!(
                        "`connect` names {}, whose raster has {bands} bands, and it fills the \
                         pits of a raster of one",
                        name(from)
                    ),
                });
            }
        }
        Ok(pipeline)
    }

    /// Names a stage for a message, given its index in
    /// [`Pipeline::stages`]: its place is that of the document it was read
    /// from, where `build_catalog` counts (EN-8).
    pub fn stage_name(&self, index: usize) -> Option<StageName> {
        let stage = self.stages.get(index)?;
        let place = Some(self.first + index);
        Some(StageName::new(place, stage.operation.algoname()))
    }

    /// The place of the earlier stage whose product the stage at a place takes by a key
    /// (ST-10).
    pub fn connection(&self, index: usize, key: ConnectKey) -> Option<usize> {
        let mut all = self.connections(index).iter();
        all.find_map(|&(of, from)| (of == key).then_some(from))
    }

    /// All the earlier stages whose products the stage at a place takes, by their
    /// places, each with its key, in the order of the keys.
    pub fn connections(&self, index: usize) -> &[(ConnectKey, usize)] {
        self.connections.get(index).map_or(&[], Vec::as_slice)
    }

    /// The matrix by which the stage at a place moves the points (ST-14); `None` for
    /// one that does not.
    pub fn moves_by(&self, index: usize) -> Option<&Matrix> {
        match self.stages[self.connection(index, ConnectKey::Connect)?].operation() {
            Operation::LoadMatrix { matrix, .. } => Some(matrix),
            _ => None,
        }
    }

    /// Whether the stage at a place may move the points: by a matrix, or to another CRS.
    pub(crate) fn may_move(&self, index: usize) -> bool {
        let to_a_crs = matches!(
            self.stages[index].operation(),
            Operation::TransformCrs { .. }
        );
        to_a_crs || self.moves_by(index).is_some()
    }

    /// Whether a stage before that at a place may move the points.
    pub(crate) fn may_be_moved(&self, index: usize) -> bool {
        (0..index).any(|before| self.may_move(before))
    }

    /// The matrix of all the stages before that at a place that move the points by one,
    /// one after the other, whatever takes them to another CRS between. `None` when none does.
    pub(crate) fn matrix_before(&self, index: usize) -> Option<Matrix> {
        let all = (0..index)
            .filter_map(|before| self.moves_by(before))
            .copied();
        all.reduce(|before, next| before.then(&next))
    }

    /// The names of the bands of the raster that the stage at a place makes, in their
    /// order, an empty one for a band without a name; none for a stage that makes no
    /// raster. The names of the metrics for a `rasterize`; for a stage that makes a raster
    /// out of another those of that one, as in lasR, and for the crowns of trees the first of
    /// them; else one band without a name.
    pub fn bands(&self, index: usize) -> Vec<String> {
        if self.band_count(index) == 0 {
            return Vec::new();
        }
        let mut bands = match self.stages[self.maker(index)].operation() {
            Operation::Rasterize { method, .. } => method.names().to_vec(),
            _ => vec![String::new()],
        };
        bands.truncate(self.band_count(index));
        bands
    }

    /// How many bands the raster has that the stage at a place makes.
    pub(crate) fn band_count(&self, index: usize) -> usize {
        let operation = self.stages[index].operation();
        if operation.links().makes != Some(ProductKind::Raster) {
            return 0;
        }
        if operation.makes_crowns() {
            return 1;
        }
        match self.stages[self.maker(index)].operation() {
            Operation::Rasterize { method, .. } => method.names().len(),
            _ => 1,
        }
    }

    /// The stage that made the raster out of which the stage at a place makes its own, be
    /// it through others; that stage itself when it takes none.
    pub(crate) fn maker(&self, index: usize) -> usize {
        self.makers[index]
    }

    /// Whether a raster made out of that of the stage at a place is written later, be it
    /// through others: by the stage that makes it or by a `write_cog`.
    pub(crate) fn is_written_later(&self, index: usize) -> bool {
        let later = self.stages.iter().enumerate().skip(index + 1);
        let mut written = later.filter(|(at, stage)| {
            let is_written = stage.output().is_some() || self.taken_at_end(*at).is_some();
            stage.operation().makes_raster() && is_written
        });
        written.any(|(at, _)| {
            let mut before = std::iter::successors(Some(at), |&at| {
                // Not the crowns of trees, which hold no value of the raster they grow in.
                self.connection(at, ConnectKey::Connect)
            });
            before.any(|at| at == index)
        })
    }

    /// The places of the later stages that take the product of the stage at a place.
    pub fn takers(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        let all = self.connections.iter().enumerate();
        all.filter(move |(_, taken)| taken.iter().any(|&(_, from)| from == index))
            .map(|(taker, _)| taker)
    }

    /// Whether a later stage takes the product of the stage at a place, in each chunk or
    /// where it is one for the run.
    pub fn is_taken(&self, index: usize) -> bool {
        let mut takers = self.takers(index);
        takers.any(|taker| !self.stages[taker].operation().links().at_end)
    }

    /// The first later stage that takes the raster of the stage at a place once every
    /// chunk has ended ([`Links::at_end`]).
    pub fn taken_at_end(&self, index: usize) -> Option<usize> {
        let mut takers = self.takers(index);
        takers.find(|&taker| self.stages[taker].operation().links().at_end)
    }

    /// The files and how they are cut into chunks.
    pub fn catalog(&self) -> &CatalogOptions {
        &self.catalog
    }

    /// Binds every relative name in it, of a source and of an output, to this directory:
    /// that in which a run is started, which the program may leave meanwhile (BN-5).
    pub(crate) fn start_in(&mut self, directory: &Arc<Path>) {
        let bind = |file: &mut Location| *file = file.clone().starting_in(directory);
        self.catalog.files.iter_mut().for_each(bind);
        for stage in &mut self.stages {
            if let Operation::LoadRaster { file, .. } = &mut stage.operation {
                bind(file);
            }
        }
        self.directory = Some(Arc::clone(directory));
    }

    /// Where the relative names of a run start, once that is known.
    pub(crate) fn directory(&self) -> Option<&Arc<Path>> {
        self.directory.as_ref()
    }

    /// The options of the run.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// The stages, in order.
    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }
}

/// Gives an identifier to the stages that have none, one that no stage was
/// given (EN-2).
fn name_stages(stages: &mut [Stage], first: usize) {
    let given: HashSet<Box<str>> = stages.iter().filter_map(|s| s.uid.clone()).collect();
    for (place, stage) in (first..).zip(stages) {
        if stage.uid.is_none() {
            let mut uid = format!("stage-{place}");
            while given.contains(uid.as_str()) {
                uid.push('_');
            }
            stage.uid = Some(uid.into());
        }
    }
}
