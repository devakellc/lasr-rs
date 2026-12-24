//! Algorithms and spatial indexes of lasr-rs, working on columns.
//!
//! This crate depends only on lasr-core (AR-1). It performs no I/O and does
//! not depend on lasr-io (AR-2): an algorithm is a function of columns,
//! indexes and parameters.
//!
//! What is built so far is section 7 of the specification but its rasters
//! (FX-13 to FX-15), and what the point stages do to one point cloud: changes
//! of attributes ([`attributes`], ST-4 to ST-7), the removal of points
//! ([`removal`], DM-10) and the counts of `summarise` ([`counts`], ST-3). Work
//! on large clouds is cut into blocks of a fixed size, so that a result does
//! not depend on the number of threads (EN-21).
//!
//! Of section 7 there are the filters of the stages and of the reader
//! ([`filter`], FX-1 to FX-9, FX-16) and the metrics ([`metric`], FX-10 to
//! FX-12). Both are parsed once from text and evaluated on whole columns,
//! and both name attributes the same way ([`operand`], DM-5, DM-6). The
//! engine gives them the text of a pipeline, which its model carries as it
//! is.
//!
//! Of phase 3 there are the kernels on voxels and cells: [`sampling`],
//! [`isolated`] and [`sorting`] (FX-17 to FX-21).

#![forbid(unsafe_code)]

pub mod attributes;
mod cells;
pub mod counts;
mod error;
pub mod filter;
pub mod isolated;
pub mod mask;
pub mod metric;
mod number;
pub mod operand;
pub mod removal;
pub mod sampling;
pub mod sorting;

pub use attributes::{AttributeError, Change, Descriptors};
pub use cells::{CellError, Coordinates};
pub use counts::{Bins, Counts, core_points};
pub use error::{Error, acts, quote};
pub use filter::{Condition, Head, ReaderFilter, StageFilter};
pub use mask::Mask;
pub use metric::{Function, Metric, MetricSet, Sample};
pub use operand::{Operand, Unread, UnreadOnce};

/// Version of lasr-rs. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_shared_with_core() {
        assert_eq!(super::VERSION, lasr_core::VERSION);
    }
}
