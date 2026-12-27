//! The LAS reader (IO-22 to IO-24, DM-2 to DM-4), against what PDAL and
//! lasR read from the same files, never against values the reader computed:
//!
//! - `fixtures`: every LAS fixture against `tests/golden/inputs` (PDAL, in
//!   the reference image), the manifest of the synthetic fixtures, and
//!   lasR's reading of the formats PDAL does not read;
//! - `cases`: the corpus cases of the plan's P1-2 row at the level of the
//!   reader, against their golden files and deviations;
//! - `cursor`: one pass over a LAZ file in batches, with and without its
//!   chunk table, the requests it costs, and files made from their header;
//! - `cut`: files that are cut short, and what is told of them (D178);
//! - `defects`: the tolerated and refused defects of IO-24 and LAS 1.5;
//! - `descriptor_limit`: the most extra-bytes descriptors that are read, and
//!   copies of files that hold more;
//! - `hostile`: truncations, extreme header fields and mutations, in bounded
//!   time, the mutations through the bodies of the fuzz targets of the
//!   reader (`fuzz/src/las.rs`, QR-8);
//! - `record_limits`: the most that is read of the records, whatever a header
//!   or a server claims;
//! - `partial`: ranges of records, selections of attributes, threads, and
//!   the requests a header costs;
//! - `laz`: LAZ files against what LAStools and PDAL read from them, and
//!   against their LAS twins;
//! - `laz_reads`: ranges, units in memory, threads, selections, files
//!   without chunk table, counts, and coordinates read into a chunk's scale;
//! - `laz_hostile`: LAZ files whose tables, records and chunks lie, in
//!   bounded time, the mutations through the bodies of the fuzz targets;
//! - `laz_limits`: the item versions, layers, counts and tables at the edge
//!   of what the LAZ reader accepts, one test per rule.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../golden/files.rs"]
mod files;
#[path = "../golden/mod.rs"]
mod golden;

// The bodies of the fuzz targets `las_open`, `las_read` and `laz_read`
// (QR-8), which the nightly job runs under libFuzzer; here on stable, over the
// mutations of `hostile` and `laz_hostile`, every LAS and LAZ fixture and the
// files of `fuzz/seeds`.
// Nothing counts allocations here (`budget::unmetered`); the tests of the
// fuzz package have the allocator that does.
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/las.rs"]
mod fuzz_las;
#[path = "../../../../fuzz/src/laz.rs"]
mod fuzz_laz;
// The name `laz.rs` knows it by.
use fuzz_las as las;
#[path = "../scratch/mod.rs"]
mod scratch;

#[cfg(feature = "remote")]
#[path = "../test_server/mod.rs"]
mod test_server;

mod cases;
mod cursor;
mod cut;
mod defects;
mod descriptor_limit;
mod fixtures;
mod hostile;
mod laz;
mod laz_hostile;
mod laz_limits;
mod laz_reads;
mod partial;
#[cfg(feature = "remote")]
mod record_limits;
mod writer;
mod writer_files;
mod writer_random;
mod writer_rules;
mod writer_sources;

use std::sync::Arc;

use lasrust_core::cloud::PointCloud;
use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{ByteSource, Error, LocalFile, Location, MemorySource};

/// The file at `relative` under `tests/data`, opened.
fn open(relative: &str) -> LasFile {
    try_open(relative).unwrap_or_else(|e| panic!("{relative}: {e}"))
}

/// The file at `relative` under `tests/data`, opened or refused.
fn try_open(relative: &str) -> Result<LasFile, Error> {
    let path = golden::path(&format!("tests/data/{relative}"));
    LasFile::open(Arc::new(LocalFile::open(path)?))
}

/// The bytes of the file at `relative` under `tests/data`.
fn bytes(relative: &str) -> Vec<u8> {
    let path = golden::path(&format!("tests/data/{relative}"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A file made of `bytes`, opened from memory under the name `name`.
fn open_bytes(name: &str, bytes: Vec<u8>) -> Result<LasFile, Error> {
    let source: Arc<dyn ByteSource> = Arc::new(MemorySource::new(
        Location::local(std::path::PathBuf::from(name)),
        bytes,
    ));
    LasFile::open(source)
}

/// A source whose length is not known: a remote object served without a
/// length (IO-15), over bytes in memory.
#[derive(Debug)]
struct Unsized(MemorySource);

impl ByteSource for Unsized {
    fn location(&self) -> &Location {
        self.0.location()
    }
    fn length(&self) -> Option<u64> {
        None
    }
    fn read(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>, Error> {
        self.0.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.0.read_all(most)
    }
}

/// A file made of `bytes`, opened from a source whose length is not known.
fn open_unsized(name: &str, bytes: Vec<u8>) -> Result<LasFile, Error> {
    let memory = MemorySource::new(Location::local(std::path::PathBuf::from(name)), bytes);
    LasFile::open(Arc::new(Unsized(memory)))
}

/// Every point of a file, every attribute.
fn read_all(file: &LasFile) -> PointCloud {
    file.read(0..file.point_count(), &file.select(&Selection::all()))
        .unwrap_or_else(|e| panic!("{e}"))
}
