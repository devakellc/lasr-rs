//! The LAX reader (IO-48) and the partial reads it serves:
//!
//! - `selection`: the intervals of every region of `tests/golden/lax`
//!   against those LASlib selects, in the reference image;
//! - `reads`: the points read through an index against the whole file
//!   decoded and filtered by position, and the bytes they cost;
//! - `hostile`: indexes that are damaged, that lie, or that are those of
//!   other files.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../golden/mod.rs"]
mod golden;
#[path = "../scratch/mod.rs"]
mod scratch;

// The body of the fuzz target `lax` (QR-8), which the nightly job runs under
// libFuzzer; here on stable, over the mutations of `hostile`. The tests of
// the fuzz package count its allocations.
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/lax.rs"]
mod fuzz_lax;

mod hostile;
mod index;
mod reads;
mod selection;
mod writer;

/// A deterministic sequence of numbers.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number from 0 to 1.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The bytes of a file of the repository.
fn bytes(relative: &str) -> Vec<u8> {
    let path = golden::path(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
