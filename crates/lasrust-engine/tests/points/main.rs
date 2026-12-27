//! The point stages (ST-1, ST-3 to ST-7), with their filters and metrics, on
//! the corpus: the pipeline of a case is read as the product reads it, its
//! fixtures are read with the readers of `lasrust-io`, its stages do to the points
//! what `lasrust-algo` and `lasrust-engine` have for them, and the summaries, or the
//! points that a `write_las` gets, are compared with what lasR gave
//! (`tests/golden`), honouring the deviations of the case and nothing else.
//!
//! `engine` runs them on the engine of the product. `pipeline` holds the least of
//! an engine beside it, one that shares nothing with it (chunks by file, by circle
//! and by a grid over one file, in one thread); it goes when the stages have their
//! place in the engine (P2a-5b; plan, section 6).
//!
//! - `cells`: the stages on voxels and cells (FX-17 to FX-22), against a plain model and
//!   lasR, in one chunk and in many;
//! - `cloth`: `classify_with_csf` (ST-18), against its kernel, in one chunk and in many,
//!   and against lasR;
//! - `cases`: every case of point stages: run, refused, or named with the part
//!   of the engine that it waits for;
//! - `densify`: `classify_with_ptd` (ST-19), against its kernel, in one chunk and in
//!   many, and against lasR;
//! - `noise`: `classify_with_sor` and `classify_with_ipf` (FX-23, FX-24), against loops
//!   over all pairs of points and lasR, in one chunk and in many;
//! - `shape`: `svd` (ST-35), in one chunk and in many, and against lasR;
//! - `deviating`: what the specification says of the fields that a deviation
//!   names, computed otherwise than by the product;
//! - `pruning`: pipelines made at random, with and without what is not decoded;
//! - `stages`: pipelines made at random of the stages that change points, on the engine
//!   and by the same functions on whole files.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;

mod cases;
mod cells;
mod cloth;
mod densify;
mod deviating;
mod engine;
mod noise;
mod pipeline;
mod pruning;
mod shape;
mod stages;
