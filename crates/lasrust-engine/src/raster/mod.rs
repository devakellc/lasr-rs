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
//!   raster reads the store tile by tile ([`lasrust_core::ReadTiles`]).
//! - [`Cloud`] makes patches of the points of a cloud, with the metrics of a
//!   `rasterize` (FX-13 to FX-15).
//! - [`RasterWindow`] is what a stage gives to the later ones of a chunk that connect
//!   to it (EN-32).
//!
//! The windows, the mask of a circle and the grid of a run with queries are
//! those of lasR at `c16f7aa9` (GPL-3.0; see `THIRD_PARTY.md`):
//! `Raster::set_chunk` and `Raster::write` of `src/LASRcore/Raster.cpp`,
//! `Grid::get_cells` of `src/LASRcore/Grid.cpp`, `src/LASRcore/parser.cpp`,
//! with the differences V8, V21, V161, V162 and V287.

mod cells;
mod cloud;
mod complete;
mod gaps;
mod patch;
mod store;
#[cfg(test)]
mod tests;
mod window;

pub(crate) use cells::grown;
pub use cells::{Beyond, Block, ChunkCells, FileCells, MergedCells, Moved, Rank};
pub use cloud::{Cloud, Metrics};
pub use complete::Complete;
pub use gaps::Regions;
pub use patch::{Merge, Patch};
pub use store::{Layout, MIN_MEMORY, STORE_MEMORY, Store, store_memory};
pub use window::RasterWindow;
