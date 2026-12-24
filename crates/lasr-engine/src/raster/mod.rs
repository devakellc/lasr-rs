//! Rasters of a run (4.5 of the specification): the one grid of a merged
//! raster, the cells that a chunk puts its points in and those that it writes,
//! and the store in which the cells of the chunks meet.
//!
//! - [`MergedCells`] gives the grid of a merged raster (DM-27) and, for each
//!   chunk, its [`ChunkCells`]; [`FileCells`] does so for rasters written one
//!   file per chunk (DM-33), with the grids of these files for a VRT.
//! - [`ChunkCells`] says in which cell a point counts (DM-29), or in which
//!   cells with a window (FX-15), and which cells the chunk writes (DM-30,
//!   DM-31).
//! - [`Patch`] holds what a chunk, or a batch of it, gives to the cells, and
//!   [`Store`] merges the patches in any order (DM-32, IO-57). What writes the
//!   raster reads the store tile by tile ([`lasr_core::ReadTiles`]).
//! - [`SourcePlaces`] keeps the coordinates that the sources give, which decide
//!   on a cell, once the points are converted (DM-14, D136).
//!
//! Nothing here reads a point or evaluates a metric.
//!
//! The windows, the mask of a circle and the grid of a run with queries are
//! those of lasR at `c16f7aa9` (GPL-3.0; see `THIRD_PARTY.md`):
//! `Raster::set_chunk` and `Raster::write` of `src/LASRcore/Raster.cpp`,
//! `Grid::get_cells` of `src/LASRcore/Grid.cpp`, `src/LASRcore/parser.cpp`,
//! with the differences V8, V21, V161, V162 and V287.

mod cells;
mod patch;
mod places;
mod store;
#[cfg(test)]
mod tests;

pub use cells::{Block, ChunkCells, FileCells, MergedCells, Rank};
pub use patch::{Merge, Patch};
pub use places::SourcePlaces;
pub use store::{Layout, MIN_MEMORY, STORE_MEMORY, Store, store_memory};
