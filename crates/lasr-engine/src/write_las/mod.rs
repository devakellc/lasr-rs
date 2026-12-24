//! What `write_las` writes (ST-9): the files of its stages, decided before a
//! point is read, and the points of chunks into them.
//!
//! 1. [`LasOutputs::new`] goes over the chunks of a [`ReadPlan`] and makes a
//!    [`LasPlan`](lasr_io::las::LasPlan) for each kind of file that the run will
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
//! The bytes of a file follow from the points of its chunks alone: neither the
//! threads nor the batches change them (EN-40).
//!
//! Nothing here opens a chunk's sources, runs a stage or decides what comes
//! next: the engine does (plan, P2a-7b).
//!
//! [`ReadPlan`]: crate::reads::ReadPlan

mod gather;
mod plan;
mod write;

use std::fmt;

use lasr_io::{Error, Warning};

use crate::pipeline::StageName;
use crate::reads::ReadError;

pub use plan::{LasFile, LasOutputs};
pub use write::{ChunkEnd, ChunkWriter, LasPiece, MergedLas, ReadyFile};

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
    Crs(lasr_core::Error),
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
        }
    }
}
