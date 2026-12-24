//! The files of `write_las` (ST-9): what [`lasr_engine::write_las`] decides and
//! writes for real pipelines, catalogs, plans and runs, with the least of a
//! reader (`run`), until the engine runs the stage (plan, P2a-7b).
//!
//! - `corpus`: the cases of the corpus that only write files, against the golden
//!   files;
//! - `random`: clouds and chunks made at random, written with 1, 2 and 8 threads
//!   and read again;
//! - `rules`: what is decided before a point is read, with every refusal;
//! - `writer`: what a chunk gives its files, cloud by cloud;
//! - `ends`: runs that fail, are interrupted, or keep going.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasr-io/tests/golden/files.rs"]
mod files;
#[path = "../../../lasr-io/tests/golden/mod.rs"]
mod golden;
#[path = "../../../lasr-io/tests/scratch/mod.rs"]
mod scratch;

mod corpus;
mod ends;
mod random;
mod rules;
mod run;
mod writer;
