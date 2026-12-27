//! The chunks of a run and the owner of a point (4.4 of the specification,
//! EN-12) on files, read with the readers of `lasrust-io`:
//!
//! - `corpus`: the cases of the plan's P2a-3 row, at the level of points: the
//!   catalog of a case is cut as its pipeline says, the core points of each
//!   chunk are counted, and the counts, the names, the order and the area are
//!   compared with what lasR gave (`tests/golden`), or with the numbers of the
//!   specification where a deviation of the case names them;
//! - `partition`: every point has one owner (VF-4), read through the region
//!   that each chunk asks for, from sources of every kind;
//! - `planned`: the same cases and the same property with the units that a read
//!   plan chooses, and how often it has them decoded;
//! - `plans`: what a read plan decides, estimates and refuses;
//! - `random`: the property of `planned` for runs made at random;
//! - `estimates`: what is estimated of files that lie, and files of millions of
//!   chunks;
//! - `made`: those sources, made of the fixtures.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;
#[allow(dead_code)]
#[path = "../../../lasrust-io/tests/lax/index.rs"]
mod lax_index;

mod corpus;
mod estimates;
mod made;
mod partition;
mod planned;
mod plans;
mod random;

/// The bytes of a file of the repository.
fn bytes(relative: &str) -> Vec<u8> {
    let path = golden::path(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
