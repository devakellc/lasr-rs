//! Queries whose points are read into another scale (DM-14), which rounds them
//! once more, over the edges of nodes and of regions: the nodes selected hold
//! every point that lies in the region once converted, more than DM-23 asks for
//! since points are tested on the coordinates of the file (D136). And how far
//! from the cube of its node a point may lie before the reader says so.

use lasrust_core::attribute::Scaling;
use lasrust_io::Error;
use lasrust_io::copc::{CopcFile, Query};
use lasrust_io::las::{Selected, Selection};

use super::{Listing, Points, bytes, made, open, open_bytes, rectangle, within};

/// A selection of every attribute, X, Y and Z read in steps of `scale` from
/// offsets `apart` from those of the file.
fn into(file: &CopcFile, scale: f64, apart: f64) -> Selected {
    let own = file.las().schema().coordinates();
    let to = own.map(|s| Scaling::new(scale, s.offset() + apart).unwrap());
    file.las().select_scaled(&Selection::all(), to)
}

/// The points of a query, read into the coordinates of `selected`.
fn read(file: &CopcFile, query: &Query, selected: &Selected) -> Points {
    let nodes = file.nodes(query, selected).unwrap();
    let clouds = nodes
        .iter()
        .map(|n| file.read(n, selected).unwrap_or_else(|e| panic!("{e}")))
        .collect();
    Points::of(clouds, query.region)
}

/// Strips along X and along Y beside every plane between the nodes of the
/// file of five depths, their edges on the coordinates that points round to
/// and just inside, for scales finer and coarser than the file's: what the
/// whole file, converted and then tested, gives.
#[test]
fn queries_read_into_another_scale_lose_no_point() {
    let path = made("pages");
    let mut rounded_in = 0;
    for (scale, apart) in [
        (0.01, 0.0),
        (0.01, 0.004),
        (0.001, 0.0),
        (0.1, 0.0),
        (0.25, 0.1),
        (1.0, 0.0),
        (3.0, 0.5),
    ] {
        let file = open(&path);
        let selected = into(&file, scale, apart);
        let whole = read(&file, &Query::default(), &selected);
        // What nodes selected for the file's own scale would hold of it.
        let own = file.las().select(&Selection::all());
        let [x, y, _] = selected.schema().coordinates();
        for plane in (16..=48).step_by(4) {
            for (axis, to) in [x, y].into_iter().enumerate() {
                let from = f64::from(plane) - if axis == 0 { 0.0 } else { 16.0 };
                let from = [500_000.0, 4_400_000.0][axis] + from;
                // The nearest coordinates of that scale on both sides.
                let at = to.coordinate(((from - to.offset()) / scale).floor() as i32);
                for (low, high) in [
                    (at, at + 0.4 * scale),
                    (at + scale, at + 1.5 * scale),
                    (at - 2.0, at),
                    (at + scale, at + 2.0),
                ] {
                    let (low, high) = (low.min(high), low.max(high));
                    let query = within(if axis == 0 {
                        rectangle([low, 4_399_000.0, high, 4_401_000.0])
                    } else {
                        rectangle([499_000.0, low, 501_000.0, high])
                    });
                    let points = read(&file, &query, &selected);
                    let expected = Points::of(whole.clouds.clone(), query.region);
                    assert_eq!(
                        points.sorted_records(),
                        expected.sorted_records(),
                        "scale {scale}, {low} to {high} along {axis}"
                    );
                    let narrow = file.nodes(&query, &own).unwrap();
                    rounded_in +=
                        usize::from(narrow.len() < file.nodes(&query, &selected).unwrap().len());
                }
            }
        }
    }
    assert!(
        rounded_in > 50,
        "{rounded_in} queries need the wider choice"
    );
}

/// The owners of a partition: chunks of 1 m, each point owned by the one its
/// converted X falls in (DM-21), with the nodes each asks for. No point is in
/// none.
#[test]
fn every_point_has_a_chunk_in_another_scale() {
    for scale in [0.01, 0.25, 1.0] {
        let file = open(&made("coarse"));
        let selected = into(&file, scale, 0.0);
        let mut owned = 0;
        for i in 0..20 {
            let west = 999.25 + f64::from(i);
            let query = within(rectangle([west, 1_900.0, west + 1.0, 2_100.0]));
            let points = read(&file, &query, &selected);
            let x = selected.schema().coordinates()[0];
            owned += points
                .kept
                .iter()
                .filter(|&&(c, i)| x.coordinate(points.clouds[c].x()[i]) < west + 1.0)
                .count();
        }
        assert_eq!(owned, 1502, "{scale}");
    }
}

/// Nodes chosen for a scale are not read into a coarser one, whose points may
/// lie in the region from nodes that were left out; into a finer one they
/// are, and so are nodes of which none was left out.
#[test]
fn nodes_are_read_into_the_scale_they_were_chosen_for() {
    let file = open(&made("pages"));
    let own = file.las().select(&Selection::all());
    let coarse = into(&file, 0.25, 0.0);
    let query = within(rectangle([500_016.0, 4_400_000.0, 500_020.0, 4_400_004.0]));
    let nodes = file.nodes(&query, &own).unwrap();
    let e = file.read(&nodes[0], &coarse).unwrap_err();
    // Of the run: the node is no missing unit, and the region would lack points.
    assert!(matches!(e, Error::CopcPlaces { .. }), "{e:?}");
    assert!(
        e.to_string()
            .contains("selected for points read into another scale"),
        "{e}"
    );
    // Coarser along one axis alone.
    let [x, y, z] = file.las().schema().coordinates();
    let wide = |s: Scaling| Scaling::new(0.25, s.offset()).unwrap();
    for one in [[wide(x), y, z], [x, wide(y), z]] {
        let one = file.las().select_scaled(&Selection::all(), one);
        assert!(file.read(&nodes[0], &one).is_err());
    }
    // Z is no part of a region.
    let deep = file.las().select_scaled(&Selection::all(), [x, y, wide(z)]);
    assert!(file.read(&nodes[0], &deep).is_ok());
    let nodes = file.nodes(&query, &coarse).unwrap();
    assert!(file.read(&nodes[0], &own).is_ok());
    for node in file.nodes(&Query::default(), &own).unwrap() {
        assert!(file.read(&node, &coarse).is_ok());
    }
    // A selection of another file.
    let other = open(&made("pages")).las().select(&Selection::all());
    assert!(file.nodes(&query, &other).is_err());
}

/// The file of five depths with its cube moved east by some hundredths, its
/// stored step: the points that lie on the western planes of their nodes, at
/// 500,040 and 500,044 among others, lie that many steps outside.
fn moved(steps: f64) -> CopcFile {
    let mut data = bytes(&made("pages"));
    let at = 375 + 54;
    data[at..at + 8].copy_from_slice(&(500_032.0 + 0.01 * steps).to_le_bytes());
    open_bytes(data).unwrap()
}

/// A point may lie a step outside its node, which selection allows for, and
/// not two, which it does not: then a query that left nodes out is refused,
/// and one that left none out gives a warning. Reading into a finer scale
/// changes neither, and into a coarser one adds half a step of that.
#[test]
fn a_point_two_steps_from_its_node_is_seen() {
    let east = within(rectangle([500_039.0, 4_400_000.0, 500_045.0, 4_400_032.0]));
    for (steps, scale, seen) in [
        (0.9, 0.01, false),
        (2.0, 0.01, true),
        (0.9, 0.0001, false),
        (2.0, 0.0001, true),
        // Steps of 0.04 from the plane itself, which move no point on it:
        // 0.01 and 0.02 are allowed.
        (2.9, 0.04, false),
        (4.0, 0.04, true),
    ] {
        let what = format!("{steps} steps, read in steps of {scale}");
        let file = moved(steps);
        let selected = into(&file, scale, 0.0);
        for node in file.nodes(&Query::default(), &selected).unwrap() {
            file.read(&node, &selected).unwrap();
        }
        assert_eq!(
            !file.warnings().is_empty(),
            seen,
            "{what}: {:?}",
            file.warnings()
        );
        // Known now, and refused when it is asked.
        let refused = |e: &Error| matches!(e, Error::CopcPlaces { .. });
        let known = file.nodes(&east, &selected);
        assert_eq!(known.is_err_and(|e| refused(&e)), seen, "{what}");
        // Asked first, and found by the nodes of the query.
        let file = moved(steps);
        let selected = into(&file, scale, 0.0);
        let nodes = file.nodes(&east, &selected).unwrap();
        let mut errors = nodes.iter().filter_map(|n| file.read(n, &selected).err());
        assert_eq!(errors.any(|e| refused(&e)), seen, "{what}");
    }
    // Within a step, no query loses a point.
    let file = moved(0.9);
    let all = Points::read(&file, &file.list(&Query::default()).unwrap(), None);
    for i in 0..320 {
        let x = 500_016.0 + 0.1 * f64::from(i);
        let query = within(rectangle([x, 4_400_000.0, x + 0.1, 4_400_032.0]));
        let points = Points::read(&file, &file.list(&query).unwrap(), query.region);
        assert_eq!(
            points.len(),
            Points::of(all.clouds.clone(), query.region).len()
        );
    }
}

/// A file whose cube has its middle at X 100, with two nodes of one point
/// each, 1-0-1-1 in the west and 1-1-1-1 in the east, and none in the south:
/// `stored` are the X of the points, in steps of 0.01 from 1244.1.
pub(super) fn two_nodes(stored: [i32; 2]) -> Vec<u8> {
    // The header of `small`, whose records end at 683, and the nodes: the
    // point raw, the count, and layers of nothing.
    let mut data = bytes(&made("small"))[..691].to_vec();
    // It has neither a chunk table nor an extended record, which the reader does
    // not need: the offset is that of a compressor that wrote no table.
    data[683..].copy_from_slice(&683i64.to_le_bytes());
    data[243..247].fill(0);
    let mut put = |at: usize, value: f64| data[at..at + 8].copy_from_slice(&value.to_le_bytes());
    put(131, 0.01);
    put(155, 1244.1);
    // The largest and smallest X; the centre of the cube, and its half size.
    put(179, 110.0);
    put(187, 99.99);
    put(375 + 54, 100.0);
    put(375 + 54 + 24, 50.0);
    let mut entries = Vec::new();
    for (place, stored) in [0i32, 1].into_iter().zip(stored) {
        let start = data.len() as u64;
        let mut point = [0u8; 30];
        point[..4].copy_from_slice(&stored.to_le_bytes());
        data.extend(point);
        data.extend(1u32.to_le_bytes());
        // Of X and Y, 8 bytes, and of the 8 other layers none.
        data.extend(8u32.to_le_bytes());
        data.extend([0; 4 * 8 + 8]);
        for v in [1i32, place, 1, 1] {
            entries.extend(v.to_le_bytes());
        }
        entries.extend(start.to_le_bytes());
        entries.extend((data.len() as i32 - start as i32).to_le_bytes());
        entries.extend(1i32.to_le_bytes());
    }
    let root = data.len() as u64;
    data.extend(entries);
    data[375 + 54 + 40..][..8].copy_from_slice(&root.to_le_bytes());
    data[375 + 54 + 48..][..8].copy_from_slice(&64u64.to_le_bytes());
    data[247..255].copy_from_slice(&2u64.to_le_bytes());
    data
}

/// Steps equal and offsets a whole number of them apart: the shift moves
/// nothing, but the two offsets round one coordinate differently. A point at
/// 99.99999999999977 in the file, west of the plane at 100, is at 100 once
/// read, in a region that starts there. (Found in the review of the LAX
/// reader, where the point was lost.)
#[test]
fn a_shift_that_rounds_over_a_plane_loses_no_point() {
    let file = open_bytes(two_nodes([-114_410, -113_410])).unwrap();
    let own = file.las().schema().coordinates();
    let to = [Scaling::new(0.01, 15844.41).unwrap(), own[1], own[2]];
    assert_eq!(own[0].coordinate(-114_410), 99.99999999999977);
    let selected = file.las().select_scaled(&Selection::all(), to);
    assert!(selected.warning().is_none(), "a shift");
    // From the plane east, which needs the western node for its point; then
    // everything, which leaves nothing out.
    let east = within(rectangle([100.0, 2_999_000.0, 120.0, 3_001_000.0]));
    for query in [east, Query::default()] {
        let nodes = file.nodes(&query, &selected).unwrap();
        assert_eq!(nodes.len(), 2);
        let points = read(&file, &query, &selected);
        assert_eq!(points.len(), 2);
        assert_eq!(to[0].coordinate(points.clouds[0].x()[0]), 100.0);
    }
    assert!(file.warnings().is_empty(), "{:?}", file.warnings());
    // And the other way, which leaves the eastern node out: read there it is
    // on the plane, inside its node as `decode` sees it.
    let west = within(rectangle([60.0, 2_999_000.0, 99.98, 3_001_000.0]));
    let nodes = file.nodes(&west, &selected).unwrap();
    assert_eq!(nodes.len(), 1);
    assert!(file.read(&nodes[0], &selected).is_ok());
}
