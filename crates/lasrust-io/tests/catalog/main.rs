//! The catalog of the sources of a run (IO-43 to IO-47, DM-39), for local
//! files, directories and VPC files:
//!
//! - `bcts`: the plan's P1-9 row, the `bcts` tiles as files, as a directory
//!   and as `bcts.vpc`, against the golden files that record lasR;
//! - `cut`: a file that is cut short (D178);
//! - `ept`: an EPT dataset as the source of a run, against the golden files,
//!   local and behind a URL;
//! - `inputs`: what the inputs may be, their order, and what fails;
//! - `readable`: catalogs that go on past the sources that cannot be read;
//! - `remote`: files and VPC files behind URLs, from the local test server:
//!   what they cost in requests, and that the catalog and its errors are the
//!   same whatever the order of the answers;
//! - `replaced`: a remote file that another took the place of since the catalog
//!   read its header (D219);
//! - `versions`: a remote file whose servers have different versions of it, or
//!   name one version in several ways;
//! - `vpc`: what a VPC supplies, and what is filled from its files;
//! - `hostile`: VPC files that lie, are cut, mutated or made to cost memory.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../cost/mod.rs"]
mod cost;
#[path = "../golden/mod.rs"]
mod golden;

// The body of the fuzz target `vpc_parse` (QR-8), which the nightly job runs
// under libFuzzer; here on stable, over what `hostile` makes. Nothing counts
// allocations here; the tests of the fuzz package do.
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/vpc.rs"]
mod fuzz_vpc;
#[path = "../scratch/mod.rs"]
mod scratch;

#[cfg(feature = "remote")]
#[path = "../test_server/mod.rs"]
mod test_server;

mod bcts;
mod cut;
mod ept;
mod hostile;
mod inputs;
mod readable;
#[cfg(feature = "remote")]
mod remote;
#[cfg(feature = "remote")]
mod replaced;
#[cfg(feature = "remote")]
mod versions;
mod vpc;

use std::path::{Path, PathBuf};

use lasrust_io::{
    ByteSources, Catalog, Environment, Error, HttpSettings, Location, Warning, WarningKind,
};

/// Byte sources for local files.
fn sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
}

/// The catalog of these local paths.
fn build<P: AsRef<Path>>(paths: &[P]) -> Result<Catalog, Error> {
    let inputs: Vec<Location> = paths
        .iter()
        .map(|p| Location::local(p.as_ref().to_path_buf()))
        .collect();
    Catalog::build(&inputs, &sources())
}

/// The message of the error that these paths give.
fn refused<P: AsRef<Path>>(paths: &[P]) -> String {
    match build(paths) {
        Ok(catalog) => panic!("a catalog of {} sources", catalog.sources().len()),
        Err(e) => e.to_string(),
    }
}

/// The path of a fixture under `tests/data`.
fn fixture(relative: &str) -> PathBuf {
    golden::path(&format!("tests/data/{relative}"))
}

/// The file names of the sources, in catalog order.
fn names(catalog: &Catalog) -> Vec<String> {
    catalog
        .sources()
        .iter()
        .map(|s| {
            let shown = s.location().to_string();
            shown.rsplit(['/', '\\']).next().unwrap().to_owned()
        })
        .collect()
}

/// The kinds of the warnings, with the file name each is about.
fn kinds(warnings: &[Warning]) -> Vec<(String, WarningKind)> {
    warnings
        .iter()
        .map(|w| {
            let shown = w.location.to_string();
            let name = shown.rsplit(['/', '\\']).next().unwrap().to_owned();
            (name, w.kind.clone())
        })
        .collect()
}

/// What a caller reports of a catalog: its warnings, then their totals.
fn told(catalog: &Catalog) -> Vec<Warning> {
    let mut told = catalog.warnings();
    told.extend(catalog.totals());
    told
}

/// A directory of the test's own, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(scratch::fresh_dir(std::env::temp_dir(), "catalog"))
    }

    /// Writes a file, in directories made as needed, and gives its path.
    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        // By parts: a path that is shown has the separators of the system.
        let path = name.split('/').fold(self.0.clone(), |p, part| p.join(part));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Copies a fixture under another name.
    fn copy(&self, relative: &str, name: &str) -> PathBuf {
        self.write(name, std::fs::read(fixture(relative)).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
