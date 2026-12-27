//! Why a run cannot be planned, and what is tolerated.

use std::fmt;
use std::sync::Arc;

use lasrust_algo::{AttributeError, CellError, Unread, quote};
use lasrust_core::cloud::{GpsTimeType, MAX_POINTS};
use lasrust_core::crs::{Change, CodeDisagreement};
use lasrust_io::{Error, Location, Warning};

use super::FarSource;
use crate::describe::{OneChunk, OnePerChunk};
use crate::output::OutputError;
use crate::pipeline::StageName;
use crate::plan::{PlanError, QueryMissed};
use crate::raster_file::BesideTheGrid;

/// Why a run cannot be planned or a unit not be listed: found before a point is
/// read (EN-10).
#[derive(Debug)]
#[non_exhaustive]
pub enum ReadError {
    /// It cannot be cut into chunks.
    Plan(PlanError),
    /// A source that cannot be read, or that does not fit the others of a chunk
    /// (DM-9).
    Source(Error),
    /// A source that could not be opened, which concerns that source alone
    /// ([`Error::concerns_run`]): every chunk that reads it is told so, and it
    /// is tried once.
    Unopened(Arc<Error>),
    /// A depth limit, and a source without the octree that it limits (IO-35).
    DepthLimit(String),
    /// A stage that cannot do to an attribute what it is asked.
    Attribute {
        /// The stage.
        stage: StageName,
        /// The source whose attributes the points have.
        source: String,
        /// Why.
        error: AttributeError,
    },
    /// A stage whose parameters mean nothing, such as the CRS of a `set_crs`
    /// (DM-37).
    Stage {
        /// The stage.
        stage: StageName,
        /// Why.
        error: lasrust_core::Error,
    },
    /// A `transform_crs` that cannot take the points to its CRS (ST-42).
    Transform {
        /// The stage.
        stage: StageName,
        /// Why.
        reason: String,
    },
    /// A stage whose voxels or cells are too fine for the points of a source (FX-17).
    Cells {
        /// The stage.
        stage: StageName,
        /// The source.
        source: String,
        /// Why.
        error: CellError,
    },
    /// A file that would hold GPS times of two encodings, and whose stage states
    /// none (IO-27, D137, D140).
    GpsTimes {
        /// The stage that writes it.
        stage: StageName,
        /// The chunk whose file it is, `None` for one file for the run.
        chunk: Option<String>,
        /// The sources with times of each encoding.
        sources: Box<GpsSources>,
    },
    /// A source whose points lie too far away for the coordinates that they are read
    /// into (DM-14).
    Coordinates(Box<FarSource>),
    /// A loaded chunk of more points than a cloud holds (DM-12).
    TooManyPoints {
        /// The name of the chunk.
        chunk: String,
        /// The estimate of its points.
        points: f64,
    },
    /// A stage behind a `transform_with` a matrix that asks for a run of one chunk
    /// (D251, ST-14), in a run of several.
    AfterMatrix {
        /// The stage.
        stage: StageName,
        /// The one that moves the points.
        moved: StageName,
        /// Why it asks for one chunk.
        reason: OneChunk,
        /// How many there are.
        chunks: usize,
    },
    /// A stage that takes the crowns of a `region_growing` or a `random_walker`, in a run of several chunks
    /// (D387).
    Crowns {
        /// The stage.
        stage: StageName,
        /// The one that makes the crowns.
        maker: StageName,
        /// How many chunks there are.
        chunks: usize,
    },
    /// A `stop_if` that stops a query between two stages that write triangles, where another
    /// query reads points of it (D437).
    StopBetween {
        /// The `stop_if`.
        stage: StageName,
        /// The first stage that writes triangles.
        first: StageName,
        /// The one that would miss some.
        last: StageName,
    },
    /// A stage that measures in space, and points with geographic coordinates (D343).
    Geographic {
        /// The stage.
        stage: StageName,
        /// The CRS of the points where it is, in a few words.
        crs: String,
    },
    /// The raster file of a `load_raster` that cannot be read (IO-59).
    RasterFile {
        /// The stage.
        stage: StageName,
        /// Why.
        error: Box<Error>,
    },
    /// A raster file that meets no chunk (ST-15).
    RasterBeside {
        /// The stage.
        stage: StageName,
        /// The file.
        file: String,
    },
    /// A stage that makes a raster of a file whose cells are on no grid of the run
    /// (D258).
    RasterGrid {
        /// The stage.
        stage: StageName,
        /// The file.
        file: String,
        /// Why.
        reason: BesideTheGrid,
    },
    /// A file that `write_lax` cannot index (ST-37).
    Index {
        /// The stage.
        stage: StageName,
        /// Which file, and why.
        reason: String,
    },
    /// An output that cannot be written (EN-34, EN-35).
    Output(OutputError),
}

impl ReadError {
    /// Whether it ends the run also when it comes while the units of one chunk
    /// are listed and the run keeps going after a chunk that failed (EN-44): an
    /// error of a source that says so ([`Error::concerns_run`]), and every error
    /// of the plan. A page of a hierarchy that cannot be read, and a chunk of too
    /// many points, are of the chunk.
    pub fn concerns_run(&self) -> bool {
        match self {
            Self::Source(error) => error.concerns_run(),
            Self::Unopened(error) => error.concerns_run(),
            Self::TooManyPoints { .. } => false,
            _ => true,
        }
    }
}

impl From<PlanError> for ReadError {
    fn from(error: PlanError) -> Self {
        Self::Plan(error)
    }
}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        Self::Source(error)
    }
}

impl From<OutputError> for ReadError {
    fn from(error: OutputError) -> Self {
        Self::Output(error)
    }
}

/// The sources whose GPS times are of each encoding, by their number and the
/// first of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpsSources {
    /// Those of GPS week time.
    pub week: Option<(usize, String)>,
    /// Those of adjusted standard GPS time.
    pub adjusted: Option<(usize, String)>,
}

impl fmt::Display for GpsSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let all = [
            (GpsTimeType::Week, &self.week),
            (GpsTimeType::AdjustedStandard, &self.adjusted),
        ];
        for (i, (encoding, sources)) in all.into_iter().enumerate() {
            let Some((count, first)) = sources else {
                continue;
            };
            let start = if i == 0 { "sources with" } else { "; with" };
            let which = if *count > 1 { "the first " } else { "" };
            write!(f, "{start} {encoding}: {count} ({which}{first})")?;
        }
        Ok(())
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(error) => error.fmt(f),
            Self::Source(error) => error.fmt(f),
            Self::Unopened(error) => error.fmt(f),
            Self::DepthLimit(source) => write!(
                f,
                "the filter `-depth` of the reader limits the depth of an octree, and {source} \
                 is read as a file without one"
            ),
            Self::Attribute {
                stage,
                source,
                error,
            } => write!(f, "{stage}, on the points of {source}: {error}"),
            Self::Stage { stage, error } => write!(f, "{stage}: {error}"),
            Self::Cells {
                stage,
                source,
                error,
            } => write!(f, "{stage}, on the points of {source}: {error}"),
            Self::GpsTimes {
                stage,
                chunk,
                sources,
            } => {
                write!(f, "{stage}: ")?;
                match chunk {
                    Some(name) => write!(f, "the file of the chunk {name}")?,
                    None => write!(f, "its file")?,
                }
                write!(
                    f,
                    " would hold GPS times of two encodings, which one file cannot tell apart: \
                     {sources}. Leave out those of one kind, write one file per source, remove \
                     the attribute gpstime, or, where a header gives the wrong encoding, correct \
                     it or state that of all with `gps_time_type` of `write_las`, \"week\" or \
                     \"adjusted\""
                )
            }
            Self::Coordinates(far) => far.fmt(f),
            Self::TooManyPoints { chunk, points } => write!(
                f,
                "the chunk {chunk} would hold some {points:.0} points at once, and a chunk holds \
                 at most {MAX_POINTS}: give a `chunk` size, or smaller queries"
            ),
            Self::Geographic { stage, crs } => write!(
                f,
                "{stage}: the points have geographic coordinates ({crs}), X and Y in degrees \
                 beside Z in a unit of length, in which the ground cannot be found: project them \
                 before the run; or, when they do not have this CRS, give theirs with a `set_crs` \
                 before the stage"
            ),
            Self::AfterMatrix {
                stage,
                moved,
                reason,
                chunks,
            } => {
                write!(f, "{stage}: {moved} moves the points, after which ")?;
                f.write_str(match reason {
                    OneChunk::Raster => "a stage that makes or reads a raster",
                    OneChunk::Buffer => {
                        "a stage that needs a buffer, since distances in x and y are others \
                         then,"
                    }
                })?;
                write!(f, " runs over one chunk alone, and this run has {chunks}")
            }
            Self::Crowns {
                stage,
                maker,
                chunks,
            } => write!(
                f,
                "{stage}: it takes the numbers of trees from {maker}, which are known in a run of \
                 one chunk alone, and this run has {chunks}: write the crowns to a file, and take \
                 them in a second run by `load_raster`"
            ),
            Self::StopBetween { stage, first, last } => write!(
                f,
                "{stage}: it stops a query between {first} and {last}, which both write \
                 triangles, and another query of this run reads points of it, for its buffer \
                 too: the triangles that they share would be in no file of {last}. Put it \
                 before {first}, or write them in two runs"
            ),
            Self::RasterFile { stage, error } => write!(f, "{stage}: {error}"),
            Self::RasterBeside { stage, file } => {
                write!(f, "{stage}: the raster {file} and the points do not meet")
            }
            Self::RasterGrid {
                stage,
                file,
                reason,
            } => {
                let reason = match reason {
                    BesideTheGrid::NotSquare => "are not square",
                    BesideTheGrid::Shifted => "do not lie on multiples of their size",
                };
                write!(
                    f,
                    "{stage} makes a raster out of {file}, whose cells {reason}: the rasters of \
                     a run have one grid"
                )
            }
            Self::Index { stage, reason } | Self::Transform { stage, reason } => {
                write!(f, "{stage}: {reason}")
            }
            Self::Output(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Plan(error) => Some(error),
            Self::Source(error) => Some(error),
            Self::Unopened(error) => Some(&**error),
            Self::Attribute { error, .. } => Some(error),
            Self::Stage { error, .. } => Some(error),
            Self::Cells { error, .. } => Some(error),
            Self::RasterFile { error, .. } => Some(&**error),
            Self::Output(error) => Some(error),
            _ => None,
        }
    }
}

/// The most names that a warning lists.
pub(super) const NAMES_TOLD: usize = 10;

/// What is tolerated while a run is planned and its sources are opened. Its
/// text is the warning.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ReadWarning {
    /// Something in a source, or in how the sources of a chunk go together.
    Source(Warning),
    /// A local COPC file whose hierarchy cannot be used, with the reason: it is
    /// read as the LAZ file it is, every point tested (D84, D87).
    HierarchyNotUsed(String),
    /// A query that meets no source (DM-19).
    Missed(QueryMissed),
    /// An attribute that reads as 0 (DM-6).
    Unread(Unread),
    /// Names of no attribute, given to a stage that removes or keeps some (ST-6).
    NoAttributes {
        /// The stage.
        stage: StageName,
        /// Whether it keeps those that it names.
        keeps: bool,
        /// The first of them, ten at most, each with the names that the
        /// points have and that may be meant.
        names: Vec<(String, Vec<String>)>,
        /// How many there are beside these.
        others: usize,
    },
    /// A code given with a WKT that is not of it (DM-37).
    Crs {
        /// The stage.
        stage: StageName,
        /// How they differ.
        disagreement: CodeDisagreement,
    },
    /// A `transform_crs` between two datums that lie some way apart (ST-42).
    Datum {
        /// The stage.
        stage: StageName,
        /// How the datum changes.
        change: Change,
    },
    /// A `transform_crs` after which the CRS cannot say any more what the heights are.
    HeightsNotNamed {
        /// The stage.
        stage: StageName,
    },
    /// A stage that takes the unit of the heights from the first source, where another
    /// has a known one that differs (D342).
    Heights {
        /// The stage.
        stage: StageName,
        /// The first source, and the name of its unit.
        first: (Location, String),
        /// The first that differs, and the name of its unit.
        other: (Location, String),
        /// How many differ.
        count: usize,
    },
    /// A raster file whose CRS is not that of the points (ST-15).
    RasterCrs {
        /// The stage that loads it.
        stage: StageName,
        /// The file.
        file: String,
        /// Its CRS.
        of_file: String,
        /// That of the points.
        of_points: String,
    },
    /// A compressed raster file whose strips and tiles are unpacked for many chunks each,
    /// since the budget has no room to keep them (EN-23).
    RasterStore {
        /// The stage that loads it.
        stage: StageName,
        /// The file.
        file: String,
        /// The bytes of those that are used again.
        needed: u64,
        /// The bytes that are kept.
        kept: u64,
        /// The budget with room for them.
        budget: u64,
    },
    /// Chunks were cut (EN-12) on whose extent the results of stages depend (D333).
    ChunksCut {
        /// The points above which a chunk is cut.
        target: u64,
        /// The stages, in order, and what each has one of for each piece.
        stages: Vec<(StageName, OnePerChunk)>,
    },
    /// A stage that reads GPS times of two encodings (D137).
    GpsTimes {
        /// The stage.
        stage: StageName,
        /// The sources with times of each.
        sources: GpsSources,
    },
    /// A `keep_latest` by GPS times that begin anew each week (FX-36).
    WeekTimes {
        /// The stage.
        stage: StageName,
        /// How many sources have such times.
        sources: usize,
        /// The first of them.
        first: String,
    },
    /// A `sampling_poisson` that takes the points in their order in a run of several
    /// chunks, and keeps other points than in a run of one (D272).
    DependsOnChunks {
        /// The stage.
        stage: StageName,
    },
    /// A window of `local_maximum` that does not hold all cells around a cell (D458).
    Window {
        /// The stage.
        stage: StageName,
        /// The smallest window that a top can have.
        window: f64,
        /// Whether it is one of several, of `ws_lut`.
        is_of_table: bool,
        /// The width and the height of a cell.
        size: [f64; 2],
        /// A window that holds them.
        enough: f64,
    },
    /// A radius of a neighbourhood, whose square root lasR takes (D288).
    Radius {
        /// The first stage with one.
        stage: StageName,
        /// The key that has it.
        key: &'static str,
        /// Its radius.
        radius: f64,
    },
}

impl fmt::Display for ReadWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(warning) => warning.fmt(f),
            Self::HierarchyNotUsed(reason) => write!(
                f,
                "{reason}; the file is read as a LAZ file without an octree, every point tested"
            ),
            Self::Missed(missed) => missed.fmt(f),
            Self::Unread(unread) => unread.fmt(f),
            Self::NoAttributes {
                stage,
                keeps,
                names,
                others,
            } => {
                write!(f, "{stage}")?;
                // `keep_attributes` is a form of that stage, and has its name.
                if *keeps {
                    write!(f, " with `keep`, or 'keep_attributes'")?;
                }
                write!(f, ": the points that are read have no attribute")?;
                for (i, (name, meant)) in names.iter().enumerate() {
                    write!(f, "{} '{}'", if i > 0 { "," } else { "" }, quote(name))?;
                    if !meant.is_empty() {
                        let meant: Vec<_> = meant.iter().map(|m| format!("'{m}'")).collect();
                        write!(f, " (write {} if that is meant)", meant.join(" or "))?;
                    }
                }
                match others {
                    0 => {}
                    1 => write!(f, " and 1 other that it names")?,
                    _ => write!(f, " and {others} others that it names")?,
                }
                let one = names.len() + others == 1;
                write!(f, "; {} ignored", if one { "it is" } else { "they are" })
            }
            Self::Crs {
                stage,
                disagreement,
            } => write!(f, "{stage}: {disagreement}"),
            Self::Datum { stage, change } => match change {
                Change::None => write!(f, "{stage}: the datum stays"),
                Change::Ignored { from, to } => write!(
                    f,
                    "{stage}: the datums `{from}` and `{to}` are taken for the same, as PROJ \
                     does without a grid; they can lie a metre or two apart"
                ),
                Change::Parameters { from, to } => write!(
                    f,
                    "{stage}: from the datum `{from}` to `{to}` the points go by the parameters \
                     of the CRS, which are right to a metre or some; a grid would be better, and \
                     lasrust uses none"
                ),
            },
            Self::HeightsNotNamed { stage } => write!(
                f,
                "{stage}: the heights stay as they are, but the new CRS does not say what they \
                 are: they lie above an ellipsoid, or are not in metres, or its WKT is of \
                 another version than that of the points"
            ),
            Self::Heights {
                stage,
                first: (first, unit),
                other: (other, others),
                count,
            } => write!(
                f,
                "{stage} takes all heights as those of the first source, {first}, in {unit}, \
                 but {count} of the sources have another unit, {other} the first with {others}"
            ),
            Self::RasterCrs {
                stage,
                file,
                of_file,
                of_points,
            } => write!(
                f,
                "{stage}: the CRS of {file} is {of_file}, and that of the points {of_points}: \
                 nothing is converted, and a point takes the cell at its own coordinates"
            ),
            Self::RasterStore {
                stage,
                file,
                needed,
                kept,
                budget,
            } => write!(
                f,
                "{stage}: strips or tiles of {file} are read and unpacked again for one chunk \
                 after the other, which can take long: to use them again takes {} MiB, and an \
                 eighth of the memory budget has {} MiB for them; `--memory {}M` has room",
                needed.div_ceil(1 << 20),
                kept >> 20,
                budget.div_ceil(1 << 20)
            ),
            Self::ChunksCut { target, stages } => {
                write!(
                    f,
                    "chunks of more than {target} points are cut into pieces, on which results \
                     depend:"
                )?;
                for (place, (stage, one)) in stages.iter().enumerate() {
                    let comma = if place > 0 { "," } else { "" };
                    write!(f, "{comma} {stage} has {one} of its own for each piece")?;
                }
                f.write_str(
                    "; with the option `chunk` the chunks have the size that you give, and none \
                     is cut",
                )
            }
            Self::GpsTimes { stage, sources } => write!(
                f,
                "{stage} reads the attribute gpstime of points whose times are of two encodings \
                 and cannot be compared: {sources}"
            ),
            Self::WeekTimes {
                stage,
                sources,
                first,
            } => write!(
                f,
                "{stage} compares GPS week times, of {sources} sources (the first {first}), \
                 which begin anew each week: of two acquisitions the one that was flown later \
                 in its week counts as the last"
            ),
            Self::DependsOnChunks { stage } => write!(
                f,
                "{stage} takes the points in their order (`shuffle_size` 0): which ones it keeps \
                 depends on how the run is cut into chunks, and two on either side of an edge \
                 can be nearer than its distance; a random order avoids both"
            ),
            Self::Window {
                stage,
                window,
                is_of_table,
                size: [width, height],
                enough,
            } => {
                let [of, which, helps, avoid] = match is_of_table {
                    true => ["`ws_lut` has a window", ", which", "windows of", "avoid"],
                    false => ["`ws`", "", "a `ws` of", "avoids"],
                };
                write!(
                    f,
                    "{stage}: its {of} of {window}{which} compares a cell only with those nearer than {}, and in a \
                     raster with a `res` of {width}",
                    window / 2.0
                )?;
                if width != height {
                    write!(f, " by {height}")?;
                }
                write!(
                    f,
                    " not with all that touch it: neighbouring cells can both become tops; \
                     {helps} {enough} or more {avoid} that"
                )
            }
            Self::Radius { stage, key, radius } => write!(
                f,
                "{stage} looks for neighbours within its `{key}`, {radius}, where lasR looks \
                 within the square root of the number: what lasR finds with {radius} is found \
                 here with {}",
                radius.sqrt()
            ),
        }
    }
}
