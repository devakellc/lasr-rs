//! The body of the fuzz target of the COPC reader (QR-8, IO-32 to IO-36): a
//! COPC file opened from arbitrary bytes, the nodes its hierarchy gives under
//! queries, and the points of some, through the public interface of `lasrust-io`
//! on bytes in memory.
//!
//! The property is that nothing panics, hangs or allocates out of proportion
//! to the input, and that what the reader gives holds together: the nodes lie
//! in the file one after the other, share no byte, and hold the points of the
//! header; a depth limit and a region select from them; a point that lies in
//! a region, in the coordinates of the file or in coarser ones (DM-14), is in
//! a node that the region selects, unless it lies outside the cube of its
//! node, which the reader says then and only then, by the arithmetic of this
//! body; once it has said so, a region that leaves nodes out is refused, and
//! every query after it, and none before; a hierarchy that is refused is
//! refused whatever is asked first; every message names the file.
//!
//! What a chunk of LAZ decodes to is for the target `laz_read` (`laz.rs`),
//! whose budget of a read this one takes: only nodes of at most [`BATCH`]
//! points are decoded, and at most [`DECODED`] of them.
//!
//! Compiled into the tests of `lasrust-io` too, as `las.rs` is, from which it
//! takes the sources of the input.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;
use lasrust_io::copc::{CopcFile, Node, Query, Region, VoxelKey};
use lasrust_io::las::{Selected, Selection};
use lasrust_io::{ByteSource, Error};

use super::budget::{Budget, Meter};
use super::las::{Discard, NAME, OPEN, check_error, opening, select, sources};
use super::laz::{BATCH, reading};

/// The most nodes of a file that are decoded, from the source whose length is
/// known: decoding is most of the time of an input.
const DECODED: usize = 4;

/// Of loading the hierarchy and listing the nodes of a query: the pages, and
/// for each node its place, its key and what the caller gets of it. The most
/// measured is 5.8 a byte, for pages of one entry each
/// (`fuzz/seeds/budget_copc_pages.laz`), and 5.1 for nodes of one byte of
/// points beside their entries of 32 (`budget_copc_nodes.laz`); of files of
/// less than 10,000 bytes, 7,696 bytes.
const NODES: Budget = Budget::new(10).with_fixed(16 << 10);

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

fn nodes(
    file: &CopcFile,
    query: Query,
    selected: &Selected,
    size: usize,
    meter: Meter,
) -> Result<Vec<Node>, Error> {
    let nodes = NODES.run(meter, "listing the nodes", size, || {
        file.nodes(&query, selected)
    });
    if let Err(e) = &nodes {
        check_error(e, size, meter);
    }
    nodes
}

/// The regions asked for, made from the cube: what lies east of its middle,
/// from just beyond the plane that cuts it, where the points that rounding
/// carried over the plane are; its west, short of that plane, which needs no
/// page of an eastern node; a box around the middle; what lies beyond the
/// cube on its west and south, and on its east and north; and a disc.
fn regions(file: &CopcFile) -> Vec<Region> {
    let ([x, y, _], h) = (file.info().center(), file.info().halfsize());
    let boxes = [
        BoundingBox::new(x + h / 1024.0, y - h, x + h, y + h),
        BoundingBox::new(x - h, y - h, x - h / 4.0, y + h),
        BoundingBox::new(x - h / 4.0, y - h / 4.0, x + h / 8.0, y),
        BoundingBox::new(x - 3.0 * h, y - 3.0 * h, x - 1.02 * h, y + h),
        BoundingBox::new(x - 3.0 * h, y - 3.0 * h, x + h, y - 1.02 * h),
        BoundingBox::new(x + 1.02 * h, y - h, x + 3.0 * h, y + 3.0 * h),
        BoundingBox::new(x - h, y + 1.02 * h, x + 3.0 * h, y + 3.0 * h),
    ];
    let mut found: Vec<Region> = boxes.into_iter().flatten().map(Region::Rectangle).collect();
    found.push(Region::Circle {
        x: x - h / 2.0,
        y,
        radius: h / 4.0,
    });
    found
}

/// The points of a node that was read: X and Y as the file has them and as
/// coarser coordinates do, and whether each lies farther from the cube of the
/// node than a stored step.
struct Tried {
    key: VoxelKey,
    points: Vec<([f64; 2], Option<[f64; 2]>, bool)>,
}

/// Coordinates for the points of a file in steps 16 times its own, one of them
/// a quarter of such a step beyond each plane that cuts the root cube: the
/// points up to a quarter of a step short of the plane round to it.
fn coarser(file: &CopcFile) -> Option<[Scaling; 3]> {
    let [x, y, z] = file.las().schema().coordinates();
    let [cx, cy, _] = file.info().center();
    let coarse = |s: Scaling, c: f64| {
        let step = s.scale().abs();
        Scaling::new(16.0 * step, c + 4.0 * step).ok()
    };
    Some([coarse(x, cx)?, coarse(y, cy)?, z])
}

/// What lies east of the plane from just short of that coordinate.
fn east_of_the_plane(file: &CopcFile) -> Option<Region> {
    let ([x, y, _], h) = (file.info().center(), file.info().halfsize());
    let step = file.las().schema().coordinates()[0].scale().abs();
    let west = x + 3.5 * step;
    let east = (x + h).max(west);
    let rectangle = BoundingBox::new(west, y - h, east, y + h).ok()?;
    Some(Region::Rectangle(rectangle))
}

fn tried(file: &CopcFile, node: &Node, cloud: &PointCloud) -> Tried {
    let [x, y, _] = cloud.schema().coordinates();
    let coarse = coarser(file);
    let key = node.key();
    let points = cloud.x().iter().zip(cloud.y()).map(|(&i, &j)| {
        let p = [x.coordinate(i), y.coordinate(j)];
        let converted = coarse.and_then(|[cx, cy, _]| {
            Some([
                cx.coordinate(cx.stored(p[0])?),
                cy.coordinate(cy.stored(p[1])?),
            ])
        });
        let outside = beyond(file, key, p, 1.001);
        (p, converted, outside)
    });
    Tried {
        key,
        points: points.collect(),
    }
}

fn walk(
    file: &CopcFile,
    source: &Arc<dyn ByteSource>,
    known: bool,
    data: &[u8],
    meter: Meter,
) -> bool {
    let size = data.len();
    let own = select(file.las(), None, size, meter);
    let all = match nodes(file, Query::default(), &own, size, meter) {
        Ok(all) => all,
        Err(first) => {
            // The bytes do not change, so neither does the answer.
            let again = nodes(file, Query::default(), &own, size, meter);
            let again = again.expect_err("a hierarchy refused, then read");
            assert_eq!(first.to_string(), again.to_string());
            // And whatever is asked first.
            if let Some(fresh) = open(data, source, meter) {
                let own = select(fresh.las(), None, size, meter);
                let query = Query {
                    region: regions(&fresh).pop(),
                    depth: Some(0),
                };
                let e = nodes(&fresh, query, &own, size, meter);
                let e = e.expect_err("a hierarchy refused, but for a small query");
                assert_eq!(first.to_string(), e.to_string());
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
        let some = nodes(file, query, &own, size, meter).expect("a hierarchy that was read");
        let expected = all.iter().filter(|n| n.key().depth <= depth);
        assert!(some.iter().eq(expected), "the nodes down to {depth}");
    }

    // The nodes tried: the first, the last, and others at even steps.
    let step = (all.len() / DECODED).max(1);
    let mut picked: Vec<&Node> = all.iter().step_by(step).take(DECODED - 1).collect();
    picked.extend(all.last().filter(|_| all.len() > 1));
    picked.retain(|n| known && n.point_count() <= BATCH);
    let mut whole = true;
    let mut read = Vec::new();
    for node in picked {
        let budget = reading(file.las(), node.point_count());
        match budget.run(meter, "reading a node", size, || file.read(node, &own)) {
            Ok(cloud) => {
                assert_eq!(cloud.len() as u64, node.point_count());
                read.push(tried(file, node, &cloud));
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
    let said = warnings
        .iter()
        .any(|w| w.kind.name() == "PointsOutsideNodes");
    let outside = read.iter().any(|t| t.points.iter().any(|p| p.2));
    // The arithmetic here allows a little more than the reader does.
    assert!(
        said || !outside,
        "points outside their nodes, and no warning"
    );
    if said && !outside {
        // Only at the edge of what is allowed.
        let near = read
            .iter()
            .any(|t| t.points.iter().any(|p| beyond(file, t.key, p.0, 0.999)));
        assert!(
            near,
            "a warning of points outside their nodes, which hold theirs"
        );
    }

    // A file of which nothing is known gives the nodes of every region; one
    // known to hold points outside their nodes refuses what leaves some out,
    // and every query from then on (D161).
    let fresh = if said {
        open(data, source, meter)
    } else {
        None
    };
    let known_to_be_wrong = said.then_some((file, &own));
    let file = fresh.as_ref().unwrap_or(file);
    let own = &select(file.las(), None, size, meter);
    let mut tried_last = None;
    let mut refused = false;
    let coarse = coarser(file).map(|to| file.las().select_scaled(&Selection::all(), to));
    let asked = regions(file).into_iter().chain(east_of_the_plane(file));
    for (i, region) in asked.enumerate() {
        let query = Query {
            region: Some(region),
            depth: None,
        };
        let some = nodes(file, query, own, size, meter).expect("a hierarchy that was read");
        if let Some((file, own)) = known_to_be_wrong {
            let answer = nodes(file, query, own, size, meter);
            refused |= some.len() != all.len();
            assert_eq!(
                answer.is_err(),
                refused,
                "a region of a file with points outside their nodes: {answer:?}"
            );
        }
        assert!(some.iter().all(|k| all.iter().any(|n| n.key() == k.key())));
        let holds = |chosen: &[Node], coarse: bool| {
            let chosen: BTreeSet<_> = chosen.iter().map(Node::key).collect();
            for t in read.iter().filter(|t| !chosen.contains(&t.key)) {
                for (p, converted, outside) in &t.points {
                    let p = if coarse { *converted } else { Some(*p) };
                    assert!(
                        *outside || p.is_none_or(|[x, y]| !region.contains(x, y)),
                        "a point of the node {} lies in {region:?}, which leaves it out",
                        t.key
                    );
                }
            }
        };
        holds(&some, false);
        if let Some(coarse) = &coarse {
            let wide = nodes(file, query, coarse, size, meter).expect("a hierarchy that was read");
            holds(&wide, true);
        }
        if i == 0 && known {
            tried_last = some.into_iter().find(|n| n.point_count() <= BATCH);
        }
    }
    // A node of a region gives its points, or an error; and may show that the
    // file is wrong, after which it gives no region.
    if let Some(node) = tried_last
        && let Err(e) = file.read(&node, own)
    {
        check_error(&e, size, meter);
    }
    whole
}

/// Whether a point lies more than so many stored steps outside the cube of
/// its node, on a side that is not one of the root cube.
fn beyond(file: &CopcFile, key: VoxelKey, p: [f64; 2], steps: f64) -> bool {
    let cube = file.info().cube(key);
    let own = file.las().schema().coordinates();
    let last = (1u64 << key.depth) - 1;
    [key.x, key.y].into_iter().enumerate().any(|(a, k)| {
        let step = steps * own[a].scale().abs();
        // With room for what this arithmetic and the reader's round.
        let rounding = 1e-14 * (cube[a].abs() + cube[a + 3].abs());
        let step = if steps < 1.0 {
            step - rounding
        } else {
            step + rounding
        };
        (k > 0 && p[a] < cube[a] - step) || (u64::from(k) < last && p[a] > cube[a + 3] + step)
    })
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
