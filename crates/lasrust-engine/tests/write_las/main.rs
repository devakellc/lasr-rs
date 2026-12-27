//! The files of `write_las` (ST-9): what [`lasrust_engine::write_las`] decides and
//! writes for real pipelines, catalogs, plans and runs, with the least of a
//! reader (`run`), and for the stage of the engine (`engine`).
//!
//! - `corpus`: the cases of the corpus that only write files, against the golden
//!   files;
//! - `random`: clouds and chunks made at random, written with 1, 2 and 8 threads
//!   and read again;
//! - `rules`: what is decided before a point is read, with every refusal;
//! - `writer`: what a chunk gives its files, cloud by cloud;
//! - `ends`: runs that fail, are interrupted, or keep going;
//! - `stage`: what only the engine does: every kind of source, both modes, other
//!   stages, and ends in the middle;
//! - `exit`: the exit of phase 2a: files with a spatial index, and the bytes of
//!   everything that a run writes;
//! - `memory`: what a run takes beside its budget;
//! - `order`: the COPC file of a whole tile, whatever the order of its points.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasrust-io/tests/golden/files.rs"]
mod files;
#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;
#[allow(dead_code)]
#[path = "../../../lasrust-io/tests/lax/index.rs"]
mod lax_index;
#[path = "../../../lasrust-io/tests/scratch/mod.rs"]
mod scratch;

#[path = "../../../lasrust-io/tests/copc_check/mod.rs"]
mod copc_check;

mod copc;
mod corpus;
mod ends;
mod engine;
mod exit;
#[path = "../chunks/made.rs"]
#[allow(dead_code)]
mod made;
mod memory;
mod order;
mod random;
mod rules;
mod run;
mod stage;
mod transform;
mod writer;

/// The bytes of a file of the repository.
fn bytes(relative: &str) -> Vec<u8> {
    std::fs::read(golden::path(relative)).unwrap()
}
