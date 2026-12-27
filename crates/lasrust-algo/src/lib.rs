//! Algorithms and spatial indexes of lasrust, working on columns.
//!
//! This crate depends only on lasrust-core (AR-1). It performs no I/O and does
//! not depend on lasrust-io (AR-2): an algorithm is a function of columns,
//! indexes and parameters.
//!
//! What is built so far is section 7 of the specification but its rasters
//! (FX-13 to FX-15), and what the point stages do to one point cloud: changes
//! of attributes ([`attributes`], ST-4 to ST-7), the removal of points
//! ([`removal`], DM-10), the counts of `summarise` ([`counts`], ST-3) and points moved
//! by a matrix ([`matrix`], ST-14). Work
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
//! What a stage makes of one band of a raster ([`cells`]) are the function of a
//! window ([`focal`], ST-21) and the filling of cavities ([`mod@pit_fill`],
//! ST-22). The kernels on voxels and cells of points are [`sampling`],
//! [`isolated`] and [`sorting`] (FX-17 to FX-22). The spatial indexes of phase 3
//! are in [`index`]: a k-d tree, a partition of the plane and the points of each
//! cell (SX-1 to SX-6). The points of noise are found by [`sor`] and [`ipf`]
//! (FX-23, FX-24), those of the ground by [`mod@csf`], a cloth simulation (ST-18), and
//! the shape that the neighbours of a point have by [`shape`] (FX-35).
//! The crowns of trees grow in [`crowns`] (FX-33), or random walkers find them
//! ([`walker`], FX-37).
//! The tops of trees, on points and on cells, are those of [`tops`] (FX-30 to
//! FX-32), and those in the layers of a canopy those of [`layers`] (FX-38).
//!
//! What a COPC file holds at each depth of its octree is decided in [`octree`]
//! (IO-63 to IO-69).

#![forbid(unsafe_code)]

pub mod attributes;
pub mod cells;
pub mod counts;
pub mod crowns;
pub mod csf;
pub mod delaunay;
mod error;
pub mod filter;
pub mod focal;
pub mod index;
pub mod ipf;
pub mod isolated;
pub mod layers;
pub mod lookup;
pub mod mask;
pub mod matrix;
pub mod metric;
pub mod motion;
mod number;
pub mod octree;
pub mod operand;
pub mod pit_fill;
pub mod plane;
pub mod ptd;
pub mod removal;
pub mod sampling;
pub mod shape;
pub mod sor;
pub mod sorting;
pub mod spikefree;
pub mod tops;
mod voxels;
pub mod walker;

pub use attributes::{AttributeError, Change, Descriptors};
pub use counts::{Bins, Counts, core_points};
pub use error::{Error, acts, quote};
pub use filter::{Condition, Head, ReaderFilter, StageFilter};
pub use mask::Mask;
pub use matrix::{Matrix, MatrixError};
pub use metric::{Function, Metric, MetricSet, Sample};
pub use motion::{Dropped, Motion, Reprojection, Step};
pub use operand::{Operand, Unread, UnreadOnce};
pub use voxels::{CellError, Coordinates, check_between};

/// Version of lasrust. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_shared_with_core() {
        assert_eq!(super::VERSION, lasrust_core::VERSION);
    }
}
