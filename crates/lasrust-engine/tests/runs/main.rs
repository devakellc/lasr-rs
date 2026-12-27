//! Whole runs (6.4 of the specification): a read plan on the runner, with stages
//! of the tests.
//!
//! - `behave`: units decoded once, errors, cancels;
//! - `estimates`: which chunks run beside others, and what the run learns for it;
//! - `corpus`: cases of the corpus, chunk by chunk;
//! - `engine`: what the tests run, and stages that keep what they are given;
//! - `whole`: the points that each chunk is to get, made from the whole files, one
//!   point after the other;
//! - `random`: files of every kind, cut and filtered in every way, read in both
//!   modes by 1, 2 and 8 threads;
//! - `remote`: the same from a server, with an ordered output on one thread;
//! - `memory`: what the process takes, on a large file;
//! - `made`: sources of every kind, those of the tests of the chunks.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;
#[allow(dead_code)]
#[path = "../../../lasrust-io/tests/lax/index.rs"]
mod lax_index;
#[allow(dead_code)]
#[path = "../chunks/made.rs"]
mod made;

mod behave;
mod corpus;
mod engine;
mod estimates;
mod look;
mod memory;
mod random;
#[cfg(feature = "remote")]
mod remote;
#[cfg(feature = "remote")]
#[allow(dead_code)]
#[path = "../requests/server.rs"]
mod server;
mod shares;
mod whole;

/// The bytes of a file of the repository.
fn bytes(relative: &str) -> Vec<u8> {
    let path = golden::path(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
