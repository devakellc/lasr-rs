//! The writer of FlatGeobuf files (IO-70), from outside of the crate:
//!
//! - `files`: the files of `tests/golden/flatgeobuf`, and what GDAL read from
//!   them in the reference image;
//! - `hostile`: layers and features made of any bytes, through the body of the
//!   fuzz target, which reads the file back with a reader of its own.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/flatgeobuf.rs"]
mod fuzz_flatgeobuf;
#[path = "../golden/mod.rs"]
mod golden;
#[path = "../geojson/made.rs"]
mod made;
#[path = "../../../../fuzz/src/vectors.rs"]
mod vectors;

mod files;
mod hostile;
