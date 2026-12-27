//! Rasters of runs cut into chunks (4.5 of the specification): the cells of
//! each chunk are computed with the metrics of `lasrust-algo` and merged in the
//! store of the product.
//!
//! - `engine`: the least of an engine that this needs;
//! - `corpus`: the cases of the plan's P2b-1 row against the cells that lasR
//!   wrote (`tests/golden`), and, where a deviation names some, against the
//!   raster of a run in one chunk;
//! - `random`: points, chunks, resolutions and windows made at random: a run in
//!   many chunks gives the raster of a run in one;
//! - `model`: the same against the rules of 4.5 written out;
//! - `runs`: `rasterize` on the engine of the product: the files that it writes
//!   for the cases, against those cells and the rasters of `engine`, and how a
//!   run with rasters ends;
//! - `dtm`: `rasterize` with `connect`, the values of a triangulation;
//! - `crowns`: `region_growing`, whose files wait for the numbers of the trees;
//! - `users`: whole pipelines of the terrain stages, as users of lasR write them;
//! - `vrt`: a VRT and its files, which are one output (IO-58);
//! - `spikefree`: that stage against its kernel, in chunks against one, under queries
//!   and behind a matrix;
//! - `filtered`: `focal` and `pit_fill` against their kernels, in chunks, under queries
//!   and behind a matrix;
//! - `gaps`: the same over files that do not touch;
//! - `nothing`: what is said when a stage gets a raster or triangles without anything;
//! - `alone`: files that are run alone beside others (`independent_files`);
//! - `cog`: `write_cog`, which writes the raster of the run (IO-60);
//! - `squares`: runs without points that are split by their cells;
//! - `windows`: the raster of a chunk that later stages take;
//! - `woods`: trees and crowns of whole runs in many chunks and in one;
//! - `edges`: points on the edges of the files of chunks;
//! - `cuts`: what a chunk writes, in the cases of DM-30, and the grids of the
//!   files of a VRT.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;

mod alone;
mod cog;
mod corpus;
mod crowns;
mod cuts;
mod dtm;
mod edges;
mod engine;
mod filtered;
mod gaps;
#[allow(dead_code)]
#[path = "../engine/made.rs"]
mod made;
mod model;
mod nothing;
mod pieces;
mod random;
mod runs;
mod spikefree;
mod squares;
#[path = "../../../lasrust-io/tests/geotiff/reader.rs"]
mod tiff;
mod users;
mod vrt;
mod windows;
mod woods;
