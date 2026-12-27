//! Pipelines on the engine: the calls that a stage gets, how a run ends, and what it
//! leaves and tells.
//!
//! - `area`: runs clipped to polygons;
//! - `contract`: the order of the calls, chunks that are stopped or empty;
//! - `copc`: `write_las` to COPC files;
//! - `ending`: the files that a run writes and leaves, its result, report, progress and
//!   logs, with everything that can fail;
//! - `leading`: the stages that get the batches of a loaded chunk while they are decoded;
//! - `late`: what is known once the last point is read: units left out, points beside
//!   boxes, a server that sends something else;
//! - `holds`: what holds chunks back: memory, a signal, an output;
//! - `indexes`: the spatial indexes that a run makes before it reads;
//! - `matrix`: points moved by a matrix, and what may follow;
//! - `neighborhood`: the metrics of the points around trees;
//! - `products`: what stages make for others, and the stages that connect to them;
//! - `rasters`: the raster files that a run reads by window;
//! - `several`: runs over several EPT datasets, and over datasets and files;
//! - `told`: warnings and errors, where they go, how often, and without what;
//! - `tops`: the tops of trees among points and among cells;
//! - `trees`: trees as a product, two connections of a stage, and the numbers of trees;
//! - `transform`: `transform_with` a raster;
//! - `triangulate`: the triangles of the chunks, for the stages that take them;
//! - `waiting`: the outputs of chunks that wait for one before them;
//! - `made`: what the tests run.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasrust-io/tests/copc_check/mod.rs"]
mod copc_check;
#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;

mod area;
mod contract;
mod copc;
mod ending;
mod holds;
mod indexes;
mod info;
mod late;
mod leading;
mod made;
mod matrix;
mod neighborhood;
mod products;
mod rasters;
#[path = "../schema/mod.rs"]
mod schema;
#[cfg(feature = "remote")]
#[allow(dead_code)]
#[path = "../requests/server.rs"]
mod server;
mod several;
mod told;
mod tops;
mod transform;
mod trees;
mod triangulate;
mod waiting;
