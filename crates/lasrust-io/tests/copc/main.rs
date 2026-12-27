//! The COPC reader (IO-32 to IO-36), against what lasR and PDAL read from
//! the same files (`tests/golden/copc`, `tools/reference/run.sh copc`), and
//! against each file decoded whole and filtered:
//!
//! - `scales`: the same queries read into other scales, and how far a point
//!   may lie from its node;
//! - `queries`: files of PDAL, of lasR and of this repository, of point
//!   formats 6 to 8, with extra bytes, up to five depths, pages below pages,
//!   and empty nodes, under rectangles, discs and depth limits;
//! - `cases`: the corpus cases of the plan's P1-7 row at the level of the
//!   reader, against their golden files;
//! - `damaged`: hierarchies that lie, and what lasR and PDAL do with them;
//! - `hostile`: mutations, in bounded time, through the body of the fuzz
//!   target `copc_read` (`fuzz/src/copc.rs`, QR-8);
//! - `written`: files that the COPC writer wrote, of the octree of `tree`,
//!   against the assertions of `copc_check`, and read back;
//! - `remote`: the requests, bytes and pages a query costs, from the counters
//!   of the scheduler and from what the test server saw.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../golden/mod.rs"]
mod golden;

// The body of the fuzz target `copc_read`, and what it takes from those of
// the LAS and LAZ readers, whose own bodies the tests of these run
// (`tests/las`).
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/copc.rs"]
mod fuzz_copc;
#[allow(dead_code)]
#[path = "../../../../fuzz/src/las.rs"]
mod las;
#[allow(dead_code)]
#[path = "../../../../fuzz/src/laz.rs"]
mod laz;
#[cfg(feature = "remote")]
#[path = "../scratch/mod.rs"]
mod scratch;

#[cfg(feature = "remote")]
#[path = "../test_server/mod.rs"]
mod test_server;

mod cases;
#[path = "../copc_check/mod.rs"]
mod copc_check;
mod damaged;
mod hostile;
mod queries;
#[cfg(feature = "remote")]
mod remote;
mod scales;
mod tree;
mod written;

use std::sync::Arc;

use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;
use lasrust_io::copc::{CopcFile, MissingPages, Node, Query, Region};
use lasrust_io::las::Selection;
use lasrust_io::{Error, LocalFile, Location, MemorySource};

/// The synthetic COPC file, by PDAL: 3,002 points of format 6 in five nodes.
const DATASET: &str = "tests/data/synthetic/pdrf6/dataset.copc.laz";

/// The COPC files made by the step `copc` that nothing is wrong with.
const MADE: [&str; 8] = [
    "pages",
    "small",
    "clamped",
    "coarse",
    "lasr",
    "pdal-pdrf7",
    "pdal-pdrf8",
    "pdal-extra",
];

/// The path, from the root of the repository, of a file of that step.
fn made(name: &str) -> String {
    format!("tests/golden/copc/made/{name}.copc.laz")
}

fn bytes(path: &str) -> Vec<u8> {
    std::fs::read(golden::path(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The COPC file at a path from the root of the repository.
fn open(path: &str) -> CopcFile {
    let source = LocalFile::open(golden::path(path)).unwrap_or_else(|e| panic!("{e}"));
    CopcFile::open(Arc::new(source)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A COPC file made of `bytes`.
fn open_bytes(bytes: Vec<u8>) -> Result<CopcFile, Error> {
    let location = Location::local("made.copc.laz");
    CopcFile::open(Arc::new(MemorySource::new(location, bytes)))
}

/// The nodes of a query and the pages it misses.
type Partial = (Vec<Node>, MissingPages);

/// The nodes of a query for reading in the file's own scale, every attribute.
trait Listing {
    fn list(&self, query: &Query) -> Result<Vec<Node>, Error>;
    fn list_but_missing(&self, query: &Query) -> Result<Partial, Error>;
}

impl Listing for CopcFile {
    fn list(&self, query: &Query) -> Result<Vec<Node>, Error> {
        self.nodes(query, &self.las().select(&Selection::all()))
    }
    fn list_but_missing(&self, query: &Query) -> Result<Partial, Error> {
        self.nodes_but_missing(query, &self.las().select(&Selection::all()))
    }
}

fn within(region: Region) -> Query {
    Query {
        region: Some(region),
        depth: None,
    }
}

fn down_to(depth: u32) -> Query {
    Query {
        region: None,
        depth: Some(depth),
    }
}

fn rectangle([xmin, ymin, xmax, ymax]: [f64; 4]) -> Region {
    Region::Rectangle(BoundingBox::new(xmin, ymin, xmax, ymax).unwrap())
}

fn keys(nodes: &[Node]) -> Vec<String> {
    nodes.iter().map(|n| n.key().to_string()).collect()
}

/// The points of some nodes, every attribute, one after the other: the clouds
/// of the nodes, and the points that `keep` keeps as (cloud, index).
struct Points {
    clouds: Vec<PointCloud>,
    kept: Vec<(usize, usize)>,
}

/// Whether a point at X and Y lies in a region, by arithmetic of the tests'
/// own.
fn inside(region: Option<Region>, x: f64, y: f64) -> bool {
    match region {
        None => true,
        Some(Region::Rectangle(b)) => {
            (b.xmin()..=b.xmax()).contains(&x) && (b.ymin()..=b.ymax()).contains(&y)
        }
        Some(Region::Circle {
            x: cx,
            y: cy,
            radius,
        }) => (x - cx) * (x - cx) + (y - cy) * (y - cy) <= radius * radius,
    }
}

impl Points {
    /// Reads nodes and keeps the points of a region.
    fn read(file: &CopcFile, nodes: &[Node], region: Option<Region>) -> Self {
        let selected = file.las().select(&Selection::all());
        let clouds = nodes
            .iter()
            .map(|n| file.read(n, &selected).unwrap_or_else(|e| panic!("{e}")))
            .collect();
        Self::of(clouds, region)
    }

    fn of(clouds: Vec<PointCloud>, region: Option<Region>) -> Self {
        let mut kept = Vec::new();
        for (c, cloud) in clouds.iter().enumerate() {
            let [x, y, _] = cloud.schema().coordinates();
            for i in 0..cloud.len() {
                if inside(
                    region,
                    x.coordinate(cloud.x()[i]),
                    y.coordinate(cloud.y()[i]),
                ) {
                    kept.push((c, i));
                }
            }
        }
        Self { clouds, kept }
    }

    fn len(&self) -> usize {
        self.kept.len()
    }

    /// The values of an attribute of the points kept, in order: integers, or
    /// floating-point values.
    fn values(&self, name: &str) -> Result<Vec<i64>, Vec<f64>> {
        let columns: Vec<_> = self
            .clouds
            .iter()
            .map(|c| golden::attribute_values(c, name).unwrap_or_else(|| panic!("no {name}")))
            .collect();
        if columns.iter().all(Result::is_ok) {
            let all: Vec<Vec<i64>> = columns.into_iter().map(Result::unwrap).collect();
            Ok(self.kept.iter().map(|&(c, i)| all[c][i]).collect())
        } else {
            let all: Vec<Vec<f64>> = columns.into_iter().map(Result::unwrap_err).collect();
            Err(self.kept.iter().map(|&(c, i)| all[c][i]).collect())
        }
    }

    fn digest(&self, name: &str) -> golden::Digest {
        match self.values(name) {
            Ok(v) => golden::Digest::of_integers(&v),
            Err(v) => golden::Digest::of_floats(&v),
        }
    }

    /// The points kept as records: the bytes of every column and the flags,
    /// sorted, to compare multisets of whole points.
    fn sorted_records(&self) -> Vec<Vec<u8>> {
        let mut records: Vec<Vec<u8>> = self
            .kept
            .iter()
            .map(|&(c, i)| {
                let cloud = &self.clouds[c];
                let mut record = vec![cloud.flags()[i]];
                for (attribute, column) in cloud.schema().attributes().iter().zip(cloud.columns()) {
                    let n = attribute.storage().size();
                    record.extend(&column.as_bytes()[i * n..(i + 1) * n]);
                }
                record
            })
            .collect();
        records.sort_unstable();
        records
    }
}
