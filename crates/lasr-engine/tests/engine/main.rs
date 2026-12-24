//! Pipelines on the engine: the calls that a stage gets, how a run ends, and what it
//! leaves and tells.
//!
//! - `contract`: the order of the calls, products, chunks that are stopped or empty;
//! - `ending`: the files that a run writes and leaves, its result, report, progress and
//!   logs, with everything that can fail;
//! - `made`: what the tests run.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasr-io/tests/golden/mod.rs"]
mod golden;

mod contract;
mod ending;
mod info;
mod made;
