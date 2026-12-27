//! Points that do not lie where the hierarchy says (D132), and tiles that the
//! hierarchy does not list (D133): what a query would miss without a word.

use lasrust_core::attribute::Scaling;
use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::{EptDataset, EptQuery, MissingUnits};
use lasrust_io::las::Selection;
use lasrust_io::{Error, Warning, WarningKind};

use super::missing::others;
use super::twins::{las_with, rescale};
use super::{Copy, SYNTHETIC, dataset, key, keys, open, read, read_all, rows, sources};

fn region(b: [f64; 4]) -> EptQuery {
    EptQuery {
        region: Some(BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap()),
        depth: None,
    }
}

/// A region of the synthetic dataset, from the corner of its cube, whose side
/// is 64.
fn near(b: [f64; 4]) -> EptQuery {
    region([
        500_000.0 + b[0],
        4_400_000.0 + b[1],
        500_000.0 + b[2],
        4_400_000.0 + b[3],
    ])
}

/// The warnings, but for those of coordinates that are rounded.
fn kinds(warnings: Vec<Warning>) -> Vec<WarningKind> {
    let kinds = warnings.into_iter().map(|w| w.kind);
    kinds
        .filter(|kind| !matches!(kind, WarningKind::CoordinatesRounded { .. }))
        .collect()
}

/// Two tiles in each other's place: a query of everything gives every point,
/// with a warning; one of a region that left nodes out is an error, with leave
/// to skip units too, where lasR and PDAL give what they find.
#[test]
fn tiles_in_the_place_of_others_are_seen() {
    let copy = Copy::new("swapped", SYNTHETIC);
    let [a, b] = ["ept-data/2-1-0-0.laz", "ept-data/2-2-1-0.laz"];
    let (of_a, of_b) = (copy.bytes(a), copy.bytes(b));
    copy.write(a, of_b);
    copy.write(b, of_a);
    for missing in [MissingUnits::Fail, MissingUnits::Skip] {
        let ept = EptDataset::open(&sources(), &copy.location(), missing).unwrap();
        for _ in 0..2 {
            assert_eq!(rows(&read_all(&ept)), others(&[]));
            let found = kinds(ept.warnings());
            assert!(found.contains(&WarningKind::PointsOutsideTiles { tiles: 2 }));
        }
        // A region that touches every cube leaves nothing out.
        let all = near([-10.0, -10.0, 100.0, 100.0]);
        assert_eq!(read(&ept, &sources(), &all).unwrap().len(), 10);
        // The place of 2-1-0-0, asked of a dataset of which nothing is known.
        let ept = EptDataset::open(&sources(), &copy.location(), missing).unwrap();
        let query = near([20.0, 4.0, 21.0, 5.0]);
        let nodes = ept.nodes(&sources(), &query).unwrap();
        assert!(keys(&nodes).contains(&"2-1-0-0".to_owned()));
        assert!(nodes.iter().all(|node| node.others_left_out()));
        let error = read(&ept, &sources(), &query).unwrap_err();
        assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
        assert!(error.to_string().contains("2-1-0-0.laz"), "{error}");
        // An engine that goes on after a failed chunk stops here.
        assert!(error.concerns_run() && !error.ended_run(), "{error}");
        assert!(ept.skipped().count() == 0);
        // What a depth limit leaves out is not asked for.
        let shallow = EptQuery {
            depth: Some(1),
            ..Default::default()
        };
        let nodes = ept.nodes(&sources(), &shallow).unwrap();
        assert!(nodes.iter().all(|node| !node.others_left_out()));
    }
}

/// The tiles of the fixture lie where they should: no error, no warning.
#[test]
fn points_in_their_cubes_are_no_finding() {
    let ept = open(&dataset(SYNTHETIC));
    for x in 0..8 {
        for y in 0..8 {
            let (x, y) = (f64::from(x) * 8.0, f64::from(y) * 8.0);
            read(&ept, &sources(), &near([x, y, x + 1.0, y + 1.0])).unwrap();
        }
    }
    assert!(ept.warnings().is_empty(), "{:?}", ept.warnings());
}

/// Points beyond the root cube, in the nearest node: a region out there finds
/// them, and they are no error, on each side.
#[test]
fn points_beyond_the_edge_of_the_dataset_are_found() {
    // The nodes of depth 1 lie on two sides each.
    for (tile, points, by) in [("1-1-0-0", 53, 100.0), ("1-0-0-0", 71, -100.0)] {
        for axis in 0..2 {
            if axis == 1 && by > 0.0 {
                continue;
            }
            let copy = Copy::new("beyond", SYNTHETIC);
            let name = format!("ept-data/{tile}.laz");
            let mut bytes = copy.bytes(&name);
            let at = 155 + 8 * axis;
            let offset = f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            bytes[at..at + 8].copy_from_slice(&(offset + by).to_le_bytes());
            copy.write(&name, bytes);
            let ept = open(&copy.location());
            let mut b = [-1e4, -1e4, 1e4, 1e4];
            match (axis, by > 0.0) {
                (0, true) => b[0] = 80.0,
                (_, true) => b[1] = 80.0,
                (0, false) => b[2] = -20.0,
                (_, false) => b[3] = -20.0,
            }
            let read = read(&ept, &sources(), &near(b)).unwrap();
            let node = read.iter().find(|(node, _)| node.key() == key(tile));
            assert_eq!(node.unwrap().1.len(), points);
            assert!(node.unwrap().0.others_left_out());
            assert!(ept.warnings().is_empty(), "{:?}", ept.warnings());
        }
    }
}

/// A chunk on the outer edge of a run has a region without end on that side
/// (DM-23), given by the largest numbers: every point is found.
#[test]
fn a_region_may_have_no_end() {
    let ept = open(&dataset(SYNTHETIC));
    let far = f64::MAX;
    let (x, y) = (500_032.0, 4_400_032.0);
    assert_eq!(
        read(&ept, &sources(), &region([-far, -far, far, far]))
            .unwrap()
            .len(),
        10
    );
    let mut found = std::collections::BTreeSet::new();
    for quarter in [
        [-far, -far, x, y],
        [x, -far, far, y],
        [-far, y, x, far],
        [x, y, far, far],
    ] {
        let nodes = ept.nodes(&sources(), &region(quarter)).unwrap();
        assert!(!nodes.is_empty());
        found.extend(keys(&nodes));
        read(&ept, &sources(), &region(quarter)).unwrap();
    }
    assert_eq!(found.len(), 10);
}

/// How far out a point may lie follows the scale of its tile: what a coarser
/// one than the probe tile's explains is a warning, since nodes are chosen for
/// the probe tile's; what it does not is an error.
#[test]
fn the_scale_of_a_tile_says_how_far_out_its_points_may_lie() {
    let one = |scale: f64, offset: f64| {
        let mut bytes = las_with("amplitude", 3, 2, 0.5);
        rescale(&mut bytes, scale, offset);
        bytes
    };
    // The cube of 1-0-1-1 ends at X 0; chosen for are 0.005 of the probe tile
    // and 0.005 of the reading.
    for (scale, out, small, whole) in [
        (0.01, 0.0, Some(None), None),
        (0.01, 0.0099, Some(None), None),
        (
            0.01,
            0.02,
            None,
            Some(WarningKind::PointsOutsideTiles { tiles: 1 }),
        ),
        // A finer tile, still within what nodes are chosen for.
        (0.001, 0.009, Some(None), None),
        (
            1.0,
            0.4,
            Some(Some(WarningKind::CoarseTiles { tiles: 1 })),
            Some(WarningKind::CoarseTiles { tiles: 1 }),
        ),
        (
            1.0,
            0.6,
            None,
            Some(WarningKind::PointsOutsideTiles { tiles: 1 }),
        ),
    ] {
        let copy = Copy::made(
            "coarse",
            &[("0-0-0-0", r#"{"0-0-0-0":1,"1-0-1-1":1,"1-1-0-1":1}"#)],
            &[
                ("0-0-0-0", one(0.01, 0.0)),
                ("1-0-1-1", one(scale, out)),
                ("1-1-0-1", one(0.01, 5.0)),
            ],
        );
        let ept = open(&copy.location());
        let query = region([-5.0, 1.0, -1.0, 2.0]);
        let found = read(&ept, &sources(), &query);
        match (found, small) {
            (Ok(read), Some(warning)) => {
                assert_eq!(read.len(), 2);
                assert_eq!(kinds(ept.warnings()), Vec::from_iter(warning));
            }
            (Err(Error::EptPlaces { reason, .. }), None) => {
                assert!(reason.contains(&format!("X {out}")), "{reason}");
            }
            other => panic!("{scale} {out}: {other:?}"),
        }
        let ept = open(&copy.location());
        assert_eq!(read_all(&ept).len(), 3);
        assert_eq!(kinds(ept.warnings()), Vec::from_iter(whole));
    }
}

/// A copy of the synthetic dataset whose tile 2-2-1-0, 32 to 48 along X and 16
/// to 32 along Y, inside on all sides, is moved by `by`.
fn moved(name: &str, by: [f64; 2]) -> Copy {
    let copy = Copy::new(name, SYNTHETIC);
    let tile = "ept-data/2-2-1-0.laz";
    let mut bytes = copy.bytes(tile);
    for (axis, by) in by.into_iter().enumerate() {
        let at = 155 + 8 * axis;
        let offset = f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        bytes[at..at + 8].copy_from_slice(&(offset + by).to_le_bytes());
    }
    copy.write(tile, bytes);
    copy
}

/// Some points of a tile, the lowest or the highest, beyond one side of its
/// cube, along X or Y: each side is looked at.
#[test]
fn every_side_of_a_cube_is_checked() {
    for (by, place) in [
        ([-2.0, 0.0], "at X 50003"),
        ([2.0, 0.0], "at X 50004"),
        ([0.0, -2.0], "at Y 440001"),
        ([0.0, 2.0], "at Y 440003"),
    ] {
        let copy = moved("sides", by);
        let ept = open(&copy.location());
        let error = read(&ept, &sources(), &near([39.0, 23.0, 40.0, 24.0])).unwrap_err();
        assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
        let text = error.to_string();
        assert!(text.contains("2-2-1-0.laz"), "{text}");
        assert!(text.contains(place), "{by:?}: {text}");
    }
}

/// The lowest point of a tile lies as far out as its coarse scale explains,
/// the highest farther: the second is not passed over for the first.
#[test]
fn a_point_that_is_explained_hides_no_other() {
    for axis in 0..2 {
        // Two records, 5,000,002 apart along the axis tested: more than the
        // 5e6 of the cube.
        let mut two = las_with("amplitude", 3, 2, 0.5);
        let record = two[473..].to_vec();
        two.extend(&record);
        two[107..111].copy_from_slice(&2u32.to_le_bytes());
        let second = 473 + record.len() + 4 * axis;
        two[second..second + 4].copy_from_slice(&5_000_002i32.to_le_bytes());
        for at in [0, 1] {
            two[131 + 8 * at..139 + 8 * at].copy_from_slice(&1.0f64.to_le_bytes());
            // Inside 2-1-1-1, from -5e6 to 0, but for the axis tested.
            let offset: f64 = if at == axis { -5_000_000.4 } else { -100.0 };
            two[155 + 8 * at..163 + 8 * at].copy_from_slice(&offset.to_le_bytes());
        }
        let copy = Copy::made(
            "hides",
            &[("0-0-0-0", r#"{"0-0-0-0":1,"2-1-1-1":2,"2-3-3-1":1}"#)],
            &[
                ("0-0-0-0", las_with("amplitude", 3, 2, 0.5)),
                ("2-1-1-1", two),
            ],
        );
        let ept = open(&copy.location());
        let query = region([-200.0, -200.0, -50.0, -50.0]);
        let error = read(&ept, &sources(), &query).unwrap_err();
        assert!(error.to_string().contains(" 1.6"), "{error}");
    }
}

/// A tile that is known to be misplaced, from a read of everything: a query of
/// a region that leaves nodes out is refused, though it would read other
/// tiles, or none, and find nothing wrong with them.
#[test]
fn a_dataset_known_to_be_misplaced_answers_no_region() {
    // The points of 2-2-1-0, all of them in the place of 2-3-1-0.
    let copy = moved("known", [16.0, 0.0]);
    let there = near([50.0, 18.0, 62.0, 30.0]);
    let ept = open(&copy.location());
    assert_eq!(read_all(&ept).len(), 10);
    for _ in 0..2 {
        let error = ept.nodes(&sources(), &there).unwrap_err();
        assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
        assert!(error.to_string().contains("2-2-1-0.laz"), "{error}");
    }
    // What leaves nothing out is still answered, with the warning.
    let ept = open(&copy.location());
    for _ in 0..2 {
        assert_eq!(read_all(&ept).len(), 10);
    }
    assert_eq!(
        kinds(ept.warnings()),
        [WarningKind::PointsOutsideTiles { tiles: 1 }]
    );

    // The region first: nothing can be known then, and the tile that shows
    // it is the error, by whatever query it is read.
    let ept = open(&copy.location());
    read(&ept, &sources(), &there).unwrap();
    let error = read(&ept, &sources(), &EptQuery::default()).unwrap_err();
    assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
}

/// A tile opened for a query that left nothing out, and kept for a chunk that
/// did, before or after it is first read.
#[test]
fn a_tile_kept_for_another_query_is_checked_for_it() {
    let copy = moved("kept", [16.0, 0.0]);
    let there = near([50.0, 18.0, 62.0, 30.0]);
    for read_first in [false, true] {
        let ept = open(&copy.location());
        let sources = sources();
        let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
        let tiles: Vec<_> = ept
            .tiles(&sources, &nodes)
            .unwrap()
            .map(|tile| tile.unwrap().open().unwrap().unwrap())
            .collect();
        let tile = tiles.iter().find(|t| t.node().key() == key("2-2-1-0"));
        let tile = tile.unwrap();
        if read_first {
            tile.read_whole(&Selection::all()).unwrap();
            ept.nodes(&sources, &there).unwrap_err();
        } else {
            ept.nodes(&sources, &there).unwrap();
        }
        let error = tile.read_whole(&Selection::all()).unwrap_err();
        assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
        // The other tiles are where they should be.
        for tile in tiles.iter().filter(|t| t.node().key() != key("2-2-1-0")) {
            tile.read_whole(&Selection::all()).unwrap();
        }
    }
}

/// A region away from every node with points gives none, and is refused too
/// once a tile is known to be misplaced.
#[test]
fn a_region_without_nodes_is_refused_too() {
    let mut tile = las_with("amplitude", 3, 2, 0.5);
    rescale(&mut tile, 0.01, 5.0);
    let copy = Copy::made(
        "empty",
        &[("0-0-0-0", r#"{"2-1-1-1":1}"#)],
        &[("2-1-1-1", tile)],
    );
    let ept = open(&copy.location());
    let query = region([1.0, -9.0, 9.0, -1.0]);
    assert!(ept.nodes(&sources(), &query).unwrap().is_empty());
    let ept = open(&copy.location());
    read_all(&ept);
    ept.nodes(&sources(), &query).unwrap_err();
}

/// Nodes serve the dataset that gave them, as it was opened.
#[test]
fn nodes_of_another_dataset_are_refused() {
    let [a, b] = [0, 1].map(|_| open(&dataset(SYNTHETIC)));
    let sources = sources();
    let nodes = a.nodes(&sources, &EptQuery::default()).unwrap();
    assert_eq!(a.tiles(&sources, &nodes).unwrap().count(), 10);
    a.tiles(&sources, &[a.probe().0]).unwrap();
    let error = b.tiles(&sources, &nodes).unwrap_err();
    assert!(error.to_string().contains("another dataset"), "{error}");
}

/// Nodes selected for the scale of the dataset are not read into a coarser
/// one, which moves points farther than they were selected for.
#[test]
fn nodes_are_read_into_the_scale_they_were_selected_for() {
    let ept = open(&dataset(SYNTHETIC));
    let coarse = [Scaling::new(0.25, 0.0).unwrap(); 3];
    let own = ept.schema().coordinates();
    let into = |query: &EptQuery, chosen: [Scaling; 3], to: [Scaling; 3]| {
        let sources = sources();
        let nodes = ept.nodes_scaled(&sources, query, chosen).unwrap();
        let tile = ept.tiles(&sources, &nodes).unwrap().next().unwrap();
        let tile = tile.unwrap().open().unwrap().unwrap();
        tile.whole(&tile.select_scaled(&Selection::all(), to))
    };
    let some = near([20.0, 4.0, 21.0, 5.0]);
    // Along one axis is enough.
    for to in [
        coarse,
        [coarse[0], own[1], own[2]],
        [own[0], coarse[1], own[2]],
    ] {
        let error = into(&some, own, to).unwrap_err();
        assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
    }
    for (query, chosen, to) in [
        (some, coarse, coarse),
        (some, coarse, own),
        (some, own, own),
        // Nothing was left out.
        (EptQuery::default(), own, coarse),
    ] {
        into(&query, chosen, to).unwrap();
    }
}

const COUNT: WarningKind = WarningKind::EptCountDiffers {
    listed: 2296,
    declared: 3002,
};

/// The synthetic dataset whose page of 1-1-0-0 leaves out the 706 points of
/// 2-2-0-0.
fn without_a_tile(name: &str) -> Copy {
    let copy = Copy::new(name, SYNTHETIC);
    copy.page("1-1-0-0", r#"{"1-1-0-0":53,"2-2-0-1":47,"2-2-1-0":548}"#);
    copy
}

/// A region that does not reach the page of 1-1-0-0.
fn elsewhere() -> EptQuery {
    near([4.0, 20.0, 5.0, 21.0])
}

/// The hierarchy of a local dataset is read whole whatever the query: a page
/// that cannot be read, and a total that is not that of `ept.json`, are seen
/// by a query elsewhere.
#[test]
fn the_hierarchy_of_a_local_dataset_is_checked_whole() {
    let copy = without_a_tile("left-out");
    let ept = open(&copy.location());
    assert!(ept.warnings().is_empty());
    for _ in 0..2 {
        ept.nodes(&sources(), &elsewhere()).unwrap();
        assert_eq!(kinds(ept.warnings()), [COUNT]);
    }
    // No count to compare with.
    let mut info = super::golden::json(&copy.path().join("ept.json"));
    info["points"] = serde_json::Value::Null;
    copy.write("ept.json", info.to_string());
    let ept = open(&copy.location());
    ept.nodes(&sources(), &elsewhere()).unwrap();
    assert!(ept.warnings().is_empty());

    let copy = Copy::new("unread", SYNTHETIC);
    copy.remove("ept-hierarchy/1-1-0-0.json");
    let error = open(&copy.location())
        .nodes(&sources(), &elsewhere())
        .unwrap_err();
    assert!(error.to_string().contains("1-1-0-0.json"), "{error}");
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    ept.nodes(&sources(), &elsewhere()).unwrap();
    // The page says why points are missing; the total would say it again.
    let names: Vec<_> = ept.warnings().iter().map(|w| w.kind.name()).collect();
    assert_eq!(names, ["UnitSkipped"]);
}

/// Of a remote dataset the pages that a query needs are read, and the total is
/// compared once they all were.
#[cfg(feature = "remote")]
#[test]
fn the_hierarchy_of_a_remote_dataset_is_read_as_needed() {
    let copy = without_a_tile("left-out-http");
    let server = super::test_server::TestServer::start();
    server.serve_dir(copy.path());
    let sources = sources();
    let location = lasrust_io::Location::parse(&server.url("/ept.json")).unwrap();
    let ept = EptDataset::open(&sources, &location, MissingUnits::Fail).unwrap();
    ept.nodes(&sources, &elsewhere()).unwrap();
    assert_eq!(sources.counts().total.metadata.requests, 2);
    assert!(ept.warnings().is_empty());
    for _ in 0..2 {
        // The region of the page, not of every node.
        ept.nodes(&sources, &near([60.0, 4.0, 61.0, 5.0])).unwrap();
        assert_eq!(sources.counts().total.metadata.requests, 3);
        assert_eq!(kinds(ept.warnings()), [COUNT]);
    }
}
