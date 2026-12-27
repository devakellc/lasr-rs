//! What `write_las` writes (ST-9): the files of its stages, decided before a
//! point is read, and the points of chunks into them.
//!
//! 1. [`LasOutputs::new`] goes over the chunks of a [`ReadPlan`] and makes a
//!    [`LasPlan`](lasrust_io::las::LasPlan) for each kind of file that the run will
//!    write, so that every refusal that needs no point comes now (EN-10).
//! 2. [`LasOutputs::of_chunk`] or [`LasOutputs::merged`] gives the [`LasFile`]
//!    that a chunk writes to: a file of its own, or that of the run.
//! 3. [`ChunkWriter`] takes the clouds of the chunk, whole or batch by batch. It
//!    leaves out the points that are not written, gathers the others into runs
//!    of 50,000, which are encoded on the pool, and gives them in their order to
//!    the file of the chunk or to the ordered output of the run (EN-30).
//! 4. [`MergedLas`] writes the file of the run in the order of the chunks, and
//!    takes out what a chunk gave that failed (D212).
//!
//! A COPC file keeps the points that come, packed into records, until it is
//! finished ([`CopcMemory`]). It takes them from the jobs on the pool, in any order,
//! so that they do not pass through the ordered output.
//!
//! The bytes of a file follow from the points of its chunks alone: neither the
//! threads nor the batches change them (EN-40).
//!
//! Nothing here opens a chunk's sources, runs a stage or decides what comes
//! next: the engine does, whose stage makes these calls.
//!
//! [`ReadPlan`]: crate::reads::ReadPlan

mod copc;
mod gather;
mod plan;
mod write;

use std::fmt;

use lasrust_algo::octree::DEEPEST;
use lasrust_core::cloud::GpsTimeType;
use lasrust_io::{Error, Warning};

use crate::pipeline::StageName;
use crate::reads::ReadError;
use crate::runner::Bytes;

pub use copc::CopcMemory;
pub use plan::{LasFile, LasMemory, LasOutputs};
pub use write::{ChunkEnd, ChunkWriter, LasOutput, LasPiece, MergedEnd, MergedLas, ReadyFile};

/// Why the files of a `write_las` cannot be written, found before a point is
/// read (EN-10).
#[derive(Debug)]
#[non_exhaustive]
pub enum WriteError {
    /// A file that LAS or LAZ cannot hold (IO-25 to IO-27, DM-38).
    Refused {
        /// The stage that would write it.
        stage: StageName,
        /// Why, with the name of the file.
        error: Box<Error>,
    },
    /// The header of a source that cannot be read.
    Source(Error),
    /// What the plan of the run says of a chunk.
    Read(ReadError),
    /// A `set_crs` whose parameters mean nothing (DM-37), which the plan of the
    /// run refuses too.
    Crs(lasrust_core::Error),
    /// Points of a tile of an EPT dataset with GPS times of another encoding than
    /// those of the file (IO-27, D137). It is found while the points are read, since
    /// only the header of the tile says it.
    TileTimes {
        /// The file, as a message may show it.
        file: String,
        /// The encoding of its times, that of the first tile of the dataset.
        encoding: GpsTimeType,
    },
    /// Points outside of the `bbox` of a COPC file (IO-68), which is known once they
    /// have all come.
    OutsideBox {
        /// The file, as a message may show it.
        file: String,
        /// The box that was asked for.
        bbox: [f64; 6],
        /// That of the points.
        bounds: [f64; 6],
    },
}

impl From<Error> for WriteError {
    fn from(error: Error) -> Self {
        Self::Source(error)
    }
}

impl From<ReadError> for WriteError {
    fn from(error: ReadError) -> Self {
        Self::Read(error)
    }
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { stage, error } => write!(f, "{stage}: {error}"),
            Self::Source(error) => error.fmt(f),
            Self::Read(error) => error.fmt(f),
            Self::Crs(error) => error.fmt(f),
            Self::TileTimes { file, encoding } => write!(
                f,
                "{file} would hold GPS times of two encodings, which one file cannot tell \
                 apart: it is of {encoding}, and got points of a tile of an EPT dataset whose \
                 header says otherwise (a warning names the tile). Remove the attribute gpstime, \
                 or state the encoding of all with `gps_time_type` of `write_las`, \"week\" or \
                 \"adjusted\""
            ),
            Self::OutsideBox { file, bbox, bounds } => write!(
                f,
                "{file}: its `bbox` {bbox:?} does not hold every point: they lie in {bounds:?}"
            ),
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Refused { error, .. } => Some(&**error),
            Self::Source(error) => Some(error),
            Self::Read(error) => Some(error),
            Self::Crs(error) => Some(error),
            Self::TileTimes { .. } | Self::OutsideBox { .. } => None,
        }
    }
}

/// What is tolerated of a file that is written. Its text is the warning.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum WriteWarning {
    /// What a file does not hold, or what other programs make of it. The file
    /// that it names is the first of which it is true.
    File {
        /// The stage that writes it.
        stage: StageName,
        /// What there is to say.
        warning: Box<Warning>,
    },
    /// `gps_time_type` was given for files without GPS times (D140).
    NoGpsTimes {
        /// The stage.
        stage: StageName,
    },
    /// A `.lax` index beside a file that was written, which is of other points
    /// (D206).
    IndexLeft {
        /// The file, as a message may show it.
        file: String,
        /// The index.
        index: String,
    },
    /// A COPC file whose nodes needed more memory than there was (IO-66).
    Memory {
        /// The file, as a message may show it.
        file: String,
        /// How many bytes more.
        more: u64,
    },
    /// A COPC file with nodes of more points than `max_points_per_chunk`, at the
    /// deepest level of its octree (IO-63).
    Crowded {
        /// The file, as a message may show it.
        file: String,
        /// How many nodes.
        nodes: u64,
        /// The points of the largest.
        largest: u64,
        /// The points that were asked for at most.
        most: u64,
        /// The deepest level.
        deepest: u32,
    },
    /// More such files than are told one by one.
    CrowdedFiles {
        /// How many more.
        count: usize,
    },
    /// More of the indexes than are told one by one.
    IndexesLeft {
        /// How many more.
        count: usize,
    },
    /// The file of the run will not be written, since no chunk comes to the stage:
    /// `stop_if` stops each, or the query meets no source (D237).
    NoChunk {
        /// The stage.
        stage: StageName,
        /// The file, as the pipeline names it.
        file: String,
    },
    /// The file of the run was not written: it had no point, and chunks failed,
    /// which might have given some (EN-44, OQ-199).
    NotWritten {
        /// The file, as a message may show it.
        file: String,
        /// The chunks that failed.
        failed: u64,
    },
}

impl fmt::Display for WriteWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File { stage, warning } => write!(f, "{stage}: {warning}"),
            Self::NoGpsTimes { stage } => write!(
                f,
                "{stage}: `gps_time_type` has no effect, since the points are written without \
                 the attribute gpstime"
            ),
            Self::IndexLeft { file, index } => write!(
                f,
                "the spatial index {index} was there before {file} was written, and describes \
                 other points: delete it, or write it again"
            ),
            Self::Memory { file, more } => write!(
                f,
                "with what the process held by then, the nodes of {file} needed up to {} of memory \
                 more than there was: the run may have exceeded the budget",
                Bytes(*more)
            ),
            Self::Crowded {
                file,
                nodes,
                largest,
                most,
                deepest,
            } => {
                let nodes = match nodes {
                    1 => "1 node has".into(),
                    _ => format!("{nodes} nodes have"),
                };
                write!(
                    f,
                    "in {file}, {nodes} more points than `max_points_per_chunk` ({most}), up to \
                     {largest}: the file is valid, but a reader loads such a node whole; "
                )?;
                if *deepest < DEEPEST {
                    write!(
                        f,
                        "a `max_depth` above {deepest} divides them, unless their points lie in \
                         one place"
                    )
                } else {
                    write!(f, "they are at level {DEEPEST}, below which there is none")
                }
            }
            Self::CrowdedFiles { count } => write!(
                f,
                "{count} more COPC files have nodes of more points than `max_points_per_chunk`"
            ),
            Self::IndexesLeft { count } => write!(
                f,
                "{count} more spatial indexes (`.lax`) describe other points than the files that \
                 were written beside them"
            ),
            Self::NoChunk { stage, file } => write!(
                f,
                "{stage}: {file} is not written, since no chunk comes to the stage; a file that \
                 has the name already is left as it is"
            ),
            Self::NotWritten { file, failed } => write!(
                f,
                "{file} was not written: no chunk gave it a point, and {failed} failed; a file \
                 that had the name before was left as it was"
            ),
        }
    }
}
