//! The EPT reader (5.7, IO-37 to IO-42), against what other programs read of
//! the same points, never against values the reader computed:
//!
//! - `cases`: the corpus cases of the plan's P1-8 row against lasR's golden
//!   files, their deviations honoured;
//! - `twins`: the synthetic dataset against its LAS twin, which PDAL reads
//!   (`tests/golden/inputs`), whole, by depth and by region; every LAZ file
//!   of the tests as the tile of a dataset; tiles of other scales; the probe
//!   tile; the CRS;
//! - `missing`: pages and tiles that are not there or cannot be read, with
//!   and without leave to skip them (IO-17), read locally;
//! - `descriptors`: a local dataset without a file descriptor left (D162);
//! - `places`: points outside the cubes of their nodes, and tiles that the
//!   hierarchy leaves out;
//! - `remote`: the same over HTTP, from the local test server, with the
//!   requests that a dataset costs and the query string of its URL;
//! - `replay`: a query cut into chunks that share tiles, from the recording of
//!   the remote benchmark query and from the synthetic dataset (QR-4);
//! - `answers`: what each answer of a server means for a page, a tile and the
//!   probe tile: a unit that is left out, or the end of the run (IO-17);
//! - `hostile`: pages that point to each other, counts that lie, and
//!   mutations through the bodies of the fuzz targets (`fuzz/src/ept.rs`).

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../golden/mod.rs"]
mod golden;

// The bodies of the fuzz targets `ept_info` and `ept_hierarchy` (QR-8).
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/ept.rs"]
mod fuzz_ept;
#[path = "../scratch/mod.rs"]
mod scratch;

#[cfg(feature = "remote")]
#[path = "../test_server/mod.rs"]
mod test_server;

#[cfg(feature = "remote")]
mod answers;
mod cases;
#[cfg(unix)]
mod descriptors;
mod hostile;
mod missing;
mod places;
#[cfg(feature = "remote")]
mod remote;
#[cfg(feature = "remote")]
mod replay;
mod twins;

use std::fs;
use std::path::{Path, PathBuf};

use lasrust_core::cloud::PointCloud;
use lasrust_core::column::Values;
use lasrust_io::ept::{EptDataset, EptKey, EptNode, EptQuery, MissingUnits};
use lasrust_io::las::Selection;
use lasrust_io::{ByteSources, Environment, Error, HttpSettings, Location};

const SYNTHETIC: &str = "tests/data/synthetic/pdrf6/ept";
const MULTI: &str = "tests/data/lasr/ept-test-multi";

fn sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
}

/// The `ept.json` of the dataset in a directory of the repository.
fn dataset(relative: &str) -> Location {
    Location::local(golden::path(relative).join("ept.json"))
}

fn open(location: &Location) -> EptDataset {
    EptDataset::open(&sources(), location, MissingUnits::Fail).unwrap_or_else(|e| panic!("{e}"))
}

fn key(text: &str) -> EptKey {
    EptKey::parse(text).unwrap_or_else(|| panic!("{text}"))
}

/// The keys of nodes, as text.
fn keys(nodes: &[EptNode]) -> Vec<String> {
    nodes.iter().map(|n| n.key().to_string()).collect()
}

/// The points of the nodes of a query, tile by tile, in the order of their
/// keys.
fn read(
    dataset: &EptDataset,
    sources: &ByteSources,
    query: &EptQuery,
) -> Result<Vec<(EptNode, PointCloud)>, Error> {
    let nodes = dataset.nodes(sources, query)?;
    let mut clouds = Vec::new();
    for fetched in dataset.tiles(sources, &nodes)? {
        let fetched = fetched?;
        let node = fetched.node();
        if let Some(tile) = fetched.open()?
            && let Some(cloud) = tile.read_whole(&Selection::all())?
        {
            clouds.push((node, cloud));
        }
    }
    clouds.sort_by_key(|(node, _)| node.key());
    Ok(clouds)
}

fn read_all(dataset: &EptDataset) -> Vec<PointCloud> {
    read(dataset, &sources(), &EptQuery::default())
        .unwrap_or_else(|e| panic!("{e}"))
        .into_iter()
        .map(|(_, cloud)| cloud)
        .collect()
}

/// A point: X, Y and Z, then every other attribute as the bits it is stored
/// as, then its flags.
type Row = (Vec<i32>, Vec<Vec<u8>>, u8);

/// The points of clouds, sorted: two sets of clouds hold the same points when
/// these are equal, whatever their order.
fn rows<'c>(clouds: impl IntoIterator<Item = &'c PointCloud>) -> Vec<Row> {
    let mut rows = Vec::new();
    for cloud in clouds {
        for i in 0..cloud.len() {
            let others = cloud.columns()[3..].iter().map(|column| {
                let width = match column.values() {
                    Values::Bytes { .. } => column.as_bytes().len() / cloud.len(),
                    _ => column.storage().size(),
                };
                column.as_bytes()[i * width..(i + 1) * width].to_vec()
            });
            rows.push((
                vec![cloud.x()[i], cloud.y()[i], cloud.z()[i]],
                others.collect(),
                cloud.flags()[i],
            ));
        }
    }
    rows.sort_unstable();
    rows
}

/// X and Y of the points of clouds.
fn places(clouds: &[PointCloud]) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    for cloud in clouds {
        let [x, y, _] = cloud.schema().coordinates();
        for (&a, &b) in cloud.x().iter().zip(cloud.y()) {
            out.push([x.coordinate(a), y.coordinate(b)]);
        }
    }
    out
}

/// A copy of a dataset that a test changes, in a directory of its own that
/// goes with it.
struct Copy(PathBuf);

impl Copy {
    fn new(name: &str, relative: &str) -> Self {
        let dir = Self::empty(name);
        for part in ["", "ept-data", "ept-hierarchy"] {
            for entry in fs::read_dir(golden::path(relative).join(part)).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    let to = dir.0.join(part).join(path.file_name().unwrap());
                    fs::copy(&path, to).unwrap();
                }
            }
        }
        dir
    }

    fn empty(name: &str) -> Self {
        let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), &format!("io-ept-{name}"));
        fs::create_dir_all(dir.join("ept-data")).unwrap();
        fs::create_dir_all(dir.join("ept-hierarchy")).unwrap();
        Self(dir)
    }

    /// A dataset whose cube holds anything, of these pages and tiles.
    fn made(name: &str, pages: &[(&str, &str)], tiles: &[(&str, Vec<u8>)]) -> Self {
        let dir = Self::empty(name);
        dir.write(
            "ept.json",
            r#"{"dataType":"laszip","hierarchyType":"json",
                "bounds":[-1e7,-1e7,-1e7,1e7,1e7,1e7]}"#,
        );
        for (key, page) in pages {
            dir.page(key, page);
        }
        for (key, tile) in tiles {
            dir.write(&format!("ept-data/{key}.laz"), tile);
        }
        dir
    }

    fn location(&self) -> Location {
        Location::local(self.0.join("ept.json"))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), bytes).unwrap();
    }

    fn page(&self, key: &str, text: &str) {
        self.write(&format!("ept-hierarchy/{key}.json"), text);
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.0.join(name)).unwrap();
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
