//! The writer of GeoJSON files (IO-62), from outside of the crate:
//!
//! - `files`: the files of `tests/golden/geojson`, and what GDAL read from them
//!   in the reference image;
//! - `made`: the layers of these files;
//! - `hostile`: layers and features made of any bytes, through the body of the
//!   fuzz target, which reads the file back with a JSON parser.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/geojson.rs"]
mod fuzz_geojson;
#[path = "../golden/mod.rs"]
mod golden;
#[path = "../../../../fuzz/src/vectors.rs"]
mod vectors;

mod files;
mod hostile;
mod made;
