//! Points that do not lie where the hierarchy says (D132), and tiles that the
//! hierarchy does not list (D133): what a query would miss without a word.

use lasr_core::attribute::Scaling;
use lasr_core::grid::BoundingBox;
use lasr_io::ept::{EptDataset, EptQuery, MissingUnits};
use lasr_io::las::Selection;
use lasr_io::{Error, Warning, WarningKind};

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
        // The place of 2-1-0-0.
        let query = near([20.0, 4.0, 21.0, 5.0]);
        let nodes = ept.nodes(&sources(), &query).unwrap();
        assert!(keys(&nodes).contains(&"2-1-0-0".to_owned()));
        assert!(nodes.iter().all(|node| node.others_left_out()));
        let error = read(&ept, &sources(), &query).unwrap_err();
        assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
        assert!(error.to_string().contains("2-1-0-0.laz"), "{error}");
        assert!(ept.skipped().is_empty());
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
            let node = read.iter().find(|(node, _)| node.key == key(tile));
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
    let error = into(&some, own, coarse).unwrap_err();
    assert!(matches!(error, Error::EptPlaces { .. }), "{error}");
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
    let location = lasr_io::Location::parse(&server.url("/ept.json")).unwrap();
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
