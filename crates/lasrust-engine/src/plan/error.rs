//! Why a run cannot be cut into chunks, and what is tolerated.

use std::fmt;

use super::MAX_CHUNKS;
use crate::pipeline::Query;

/// Why a run cannot be cut into chunks (4.4), found before anything is read.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum PlanError {
    /// The catalog has no source.
    NoSource,
    /// `noprocess` has not one value for each source (EN-7).
    Noprocess {
        /// The number of its values.
        given: usize,
        /// The number of sources.
        sources: usize,
    },
    /// `chunk` is given with a reader that has queries (DM-19).
    ChunkWithQueries,
    /// The `chunk` makes no grid over the catalog.
    Grid(lasrust_core::Error),
    /// The run would have more than [`MAX_CHUNKS`] chunks by grid, or pieces
    /// of chunks that are split.
    TooMany,
    /// A query is no disc: a centre that is not finite or a radius that is
    /// not above 0.
    Query {
        /// Its index, from 0.
        index: u32,
    },
    /// The buffer asked for, or the need of a stage, is negative or not
    /// finite (EN-15).
    Buffer,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSource => write!(f, "the catalog has no source"),
            Self::Noprocess { given, sources } => write!(
                f,
                "`noprocess` must have one value for each source of the catalog: it has {given}, \
                 and there are {sources} sources"
            ),
            Self::ChunkWithQueries => write!(
                f,
                "`chunk` cannot be combined with the queries of a reader, each of which makes a \
                 chunk"
            ),
            Self::Grid(error) => write!(f, "`chunk` makes no chunks: {error}"),
            Self::TooMany => write!(
                f,
                "the run would have more than {MAX_CHUNKS} chunks: `chunk` is too small for the \
                 extent of the sources, or the estimates of points are wrong"
            ),
            Self::Query { index } => write!(
                f,
                "query {} of the reader is no circle: its centre must be finite and its radius \
                 above 0",
                u64::from(*index) + 1
            ),
            Self::Buffer => write!(f, "the buffer must be a finite number from 0"),
        }
    }
}

impl std::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Grid(error) => Some(error),
            _ => None,
        }
    }
}

/// A query that meets no source: it keeps its index and makes no chunk
/// (DM-19). Its text is the warning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueryMissed {
    /// Its index, from 0.
    pub index: u32,
    /// The query.
    pub query: Query,
}

impl fmt::Display for QueryMissed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "query {} of the reader, ", u64::from(self.index) + 1)?;
        match self.query {
            Query::Circle { x, y, radius } => {
                write!(f, "the circle of radius {radius} around ({x}, {y})")?;
            }
            Query::Rectangle(b) => write!(
                f,
                "the rectangle [{}, {}, {}, {}]",
                b.xmin(),
                b.ymin(),
                b.xmax(),
                b.ymax()
            )?,
        }
        write!(f, ", meets no source: it makes no chunk")
    }
}
