//! The writer of GeoPackage files (IO-72), from outside of the crate:
//!
//! - `files`: the files of `tests/golden/geopackage`, and what GDAL read from
//!   them in the reference image;
//! - `hostile`: layers and features made of any bytes, through the body of the
//!   fuzz target, which reads the file back with a reader of its own.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/geopackage.rs"]
mod fuzz_geopackage;
#[path = "../golden/mod.rs"]
mod golden;
#[path = "../geojson/made.rs"]
mod made;
#[path = "../../../../fuzz/src/vectors.rs"]
mod vectors;

mod files;
mod hostile;
