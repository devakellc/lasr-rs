//! The point stages (ST-1, ST-3 to ST-7), with their filters and metrics, on
//! the corpus: the pipeline of a case is read as the product reads it, its
//! fixtures are read with the readers of `lasr-io`, its stages do to the points
//! what `lasr-algo` and `lasr-engine` have for them, and the summaries, or the
//! points that a `write_las` gets, are compared with what lasR gave
//! (`tests/golden`), honouring the deviations of the case and nothing else.
//!
//! No engine runs yet: `pipeline` holds the least of one that these cases need
//! (chunks by file, by circle and by a grid over one file, in one thread). It
//! goes when the engine runs the cases (plan, section 6).
//!
//! - `cases`: every case of point stages: run, refused, or named with the part
//!   of the engine that it waits for;
//! - `deviating`: what the specification says of the fields that a deviation
//!   names, computed otherwise than by the product;
//! - `pruning`: pipelines made at random, with and without what is not decoded.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasr-io/tests/golden/mod.rs"]
mod golden;

mod cases;
mod deviating;
mod engine;
mod pipeline;
mod pruning;
