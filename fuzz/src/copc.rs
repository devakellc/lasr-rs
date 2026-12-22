//! The body of the fuzz target of the COPC reader (QR-8, IO-32 to IO-36): a
//! COPC file opened from arbitrary bytes, the nodes its hierarchy gives under
//! queries, and the points of some, through the public interface of `lasr-io`
//! on bytes in memory.
//!
//! The property is that nothing panics, hangs or allocates out of proportion
//! to the input, and that what the reader gives holds together: the nodes lie
//! in the file one after the other, share no byte, and hold the points of the
//! header; a depth limit and a region select from them, the same ones whether
//! the pages were loaded before or not; a point that lies in a region is in a
//! node that the region selects, or the reader says that the node holds
//! points outside its cube; every message names the file.
//!
//! What a chunk of LAZ decodes to is for the target `laz_read` (`laz.rs`),
//! whose budget of a read this one takes: only nodes of at most [`BATCH`]
//! points are decoded, and at most [`DECODED`] of them.
//!
//! Compiled into the tests of `lasr-io` too, as `las.rs` is, from which it
//! takes the sources of the input.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use lasr_core::grid::BoundingBox;
use lasr_io::copc::{CopcFile, Node, Query, Region};
use lasr_io::{ByteSource, Error};

use super::budget::{Budget, Meter};
use super::las::{Discard, NAME, OPEN, check_error, opening, select, sources};
use super::laz::{BATCH, reading};

/// The most nodes of a file that are decoded.
const DECODED: usize = 12;

/// Of loading the hierarchy and listing the nodes of a query: the pages, and
/// for each node its place, its key and what the caller gets of it. The most
/// measured is 6.1 a byte, for nodes of one byte of points beside their
/// entries of 32 (`fuzz/seeds/budget_copc_nodes.laz`), and 5.8 for pages of
/// one entry; of files of less than 10,000 bytes, 7,056 bytes.
const NODES: Budget = Budget {
    per_byte: 10,
    fixed: 16 << 10,
};

/// Opens `data` as a COPC file, lists its nodes under queries, and decodes
/// some. Returns whether it opened from the source whose length is known,
/// its hierarchy was sound, and every node tried decoded.
pub fn read(data: &[u8], meter: Meter) -> bool {
    let mut read = false;
    for (known, source) in sources(data) {
        if let Some(file) = open(data, &source, meter) {
            read |= walk(&file, &source, known, data, meter) && known;
        }
    }
    read
}

fn open(data: &[u8], source: &Arc<dyn ByteSource>, meter: Meter) -> Option<CopcFile> {
    match opening(data).run(meter, "opening", data.len(), || {
        CopcFile::open(Arc::clone(source))
    }) {
        Ok(file) => Some(file),
        Err(e) => {
            check_error(&e, data.len(), meter);
            None
        }
    }
}

fn nodes(file: &CopcFile, query: Query, size: usize, meter: Meter) -> Result<Vec<Node>, Error> {
    let nodes = NODES.run(meter, "listing the nodes", size, || file.nodes(&query));
    if let Err(e) = &nodes {
        check_error(e, size, meter);
    }
    nodes
}

fn keys(nodes: &[Node]) -> Vec<String> {
    nodes.iter().map(|n| n.key().to_string()).collect()
}

/// The regions asked for, made from the cube: what lies east of its middle,
/// from just beyond the plane that cuts it, where the points that rounding
/// carried over the plane are; its west, short of that plane, which needs no
/// page of an eastern node; a box around the middle, and a disc.
fn regions(file: &CopcFile) -> Vec<Region> {
    let ([x, y, _], h) = (file.info().center(), file.info().halfsize());
    let boxes = [
        BoundingBox::new(x + h / 1024.0, y - h, x + h, y + h),
        BoundingBox::new(x - h, y - h, x - h / 4.0, y + h),
        BoundingBox::new(x - h / 4.0, y - h / 4.0, x + h / 8.0, y),
    ];
    let mut found: Vec<Region> = boxes.into_iter().flatten().map(Region::Rectangle).collect();
    found.push(Region::Circle {
        x: x - h / 2.0,
        y,
        radius: h / 4.0,
    });
    found
}

fn walk(
    file: &CopcFile,
    source: &Arc<dyn ByteSource>,
    known: bool,
    data: &[u8],
    meter: Meter,
) -> bool {
    let size = data.len();
    let all = match nodes(file, Query::default(), size, meter) {
        Ok(all) => all,
        Err(first) => {
            // The bytes do not change, so neither does the answer; and a
            // query that sees the fault is refused, one that does not may
            // answer, neither may do worse.
            let again = nodes(file, Query::default(), size, meter);
            let again = again.expect_err("a hierarchy refused, then read");
            assert_eq!(first.to_string(), again.to_string());
            if let Some(fresh) = open(data, source, meter) {
                for region in regions(&fresh) {
                    let region = Some(region);
                    let _ = nodes(
                        &fresh,
                        Query {
                            region,
                            depth: Some(1),
                        },
                        size,
                        meter,
                    );
                }
            }
            return false;
        }
    };
    check(file, &all, known.then_some(size as u64));
    OPEN.run(meter, "printing the nodes", size, || {
        let _ = write!(Discard, "{:?}", file.info());
        for node in all.iter().take(100) {
            let _ = write!(Discard, "{node:?} {} {:?}", node.key(), node.unit());
        }
    });
    let deepest = all.iter().map(|n| n.key().depth).max().unwrap_or(0);
    for depth in [0, deepest / 2, deepest] {
        let query = Query {
            region: None,
            depth: Some(depth),
        };
        let some = nodes(file, query, size, meter).expect("a hierarchy that was read");
        let expected = all.iter().filter(|n| n.key().depth <= depth);
        assert!(some.iter().eq(expected), "the nodes down to {depth}");
    }

    // The nodes tried: the first, the last, and others at even steps.
    let step = (all.len() / DECODED).max(1);
    let mut tried: Vec<&Node> = all.iter().step_by(step).take(DECODED - 1).collect();
    tried.extend(all.last().filter(|_| all.len() > 1));
    tried.retain(|n| n.point_count() <= BATCH);
    let selected = select(file.las(), None, size, meter);
    let mut whole = true;
    let mut clouds = Vec::new();
    for node in tried {
        let budget = reading(file.las(), node.point_count());
        match budget.run(meter, "reading a node", size, || file.read(node, &selected)) {
            Ok(cloud) => {
                assert_eq!(cloud.len() as u64, node.point_count());
                clouds.push((node.key(), cloud));
            }
            Err(e) => {
                check_error(&e, size, meter);
                whole = false;
            }
        }
    }
    let warnings = file.warnings();
    for warning in &warnings {
        let text = warning.to_string();
        assert!(text.starts_with(NAME), "no name in the warning: {text}");
    }
    let misplaced = warnings
        .iter()
        .any(|w| w.kind.name() == "PointsOutsideNodes");

    for region in regions(file) {
        let query = Query {
            region: Some(region),
            depth: None,
        };
        let some = nodes(file, query, size, meter).expect("a hierarchy that was read");
        // From a file that loads its pages for this query first.
        let fresh = open(data, source, meter).expect("a file that opened");
        let first = nodes(&fresh, query, size, meter).expect("a hierarchy that was read");
        assert_eq!(keys(&some), keys(&first), "the nodes of a region");
        let chosen: BTreeSet<_> = some.iter().map(Node::key).collect();
        assert!(chosen.iter().all(|k| all.iter().any(|n| n.key() == *k)));
        for (key, cloud) in &clouds {
            let [x, y, _] = cloud.schema().coordinates();
            let inside = cloud
                .x()
                .iter()
                .zip(cloud.y())
                .any(|(&i, &j)| region.contains(x.coordinate(i), y.coordinate(j)));
            assert!(
                !inside || misplaced || chosen.contains(key),
                "a point of the node {key} lies in {region:?}, which leaves it out"
            );
        }
        // A node of a region gives its points, or an error.
        if let Some(node) = some.iter().find(|n| n.point_count() <= BATCH)
            && let Err(e) = file.read(node, &selected)
        {
            check_error(&e, size, meter);
        }
    }
    whole
}

/// The nodes of a whole hierarchy: in the order of the file, none sharing a
/// byte with another, of distinct keys, and holding the points of the header.
fn check(file: &CopcFile, all: &[Node], length: Option<u64>) {
    let mut at = u64::from(file.las().header().offset_to_point_data());
    let mut points = 0;
    let mut seen = BTreeSet::new();
    for node in all {
        let bytes = node.bytes();
        assert!(bytes.start >= at && bytes.end > bytes.start, "{node:?}");
        assert!(length.is_none_or(|l| bytes.end <= l), "{node:?}");
        assert!(node.point_count() > 0 && seen.insert(node.key()));
        at = bytes.end;
        points += node.point_count();
    }
    assert_eq!(points, file.las().point_count(), "the points of the nodes");
}
