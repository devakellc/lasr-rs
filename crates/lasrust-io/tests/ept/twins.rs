//! EPT datasets against the same points stored otherwise.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::{EptDataset, EptKey, EptNode, EptQuery, MissingUnits};
use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{Error, LocalFile, WarningKind};

use super::{
    Copy, MULTI, Row, SYNTHETIC, dataset, golden, key, keys, open, places, read, read_all, rows,
    sources,
};

const MADE: &str = "tests/golden/laz/made/laszip";

fn file(path: PathBuf) -> LasFile {
    LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap()
}

fn whole(file: &LasFile) -> PointCloud {
    file.read(0..file.point_count(), &file.select(&Selection::all()))
        .unwrap()
}

/// The LAS twin of the synthetic dataset.
fn twin() -> (LasFile, PointCloud) {
    let twin = file(golden::path("tests/data/synthetic/pdrf6/dataset.las"));
    let cloud = whole(&twin);
    (twin, cloud)
}

/// The points of clouds that lie in a box, edges included.
fn rows_in(clouds: &[PointCloud], b: &BoundingBox) -> Vec<Row> {
    let mut found = Vec::new();
    for cloud in clouds {
        let [x, y, _] = cloud.schema().coordinates();
        // Not sorted yet: the rows of one cloud, a point at a time, would be.
        for row in rows([cloud]) {
            let (px, py) = (x.coordinate(row.0[0]), y.coordinate(row.0[1]));
            if px >= b.xmin() && px <= b.xmax() && py >= b.ymin() && py <= b.ymax() {
                found.push(row);
            }
        }
    }
    found.sort_unstable();
    found
}

#[test]
fn the_synthetic_dataset_equals_its_las_twin() {
    let ept = open(&dataset(SYNTHETIC));
    let clouds = read_all(&ept);
    let (file, cloud) = twin();
    assert_eq!(rows(&clouds), rows([&cloud]));
    assert_eq!(ept.schema(), file.schema());
    let point_format = ept.probe().1.header().point_format();
    assert_eq!(point_format.id(), 6);
    // PDAL's count of the dataset, and of its bounds.
    let manifest = golden::json(&golden::path("tests/data/synthetic/MANIFEST.json"));
    let pdal = &manifest["files"]["pdrf6/ept/ept.json"]["pdal"];
    let count: usize = clouds.iter().map(PointCloud::len).sum();
    assert_eq!(pdal["count"], count);
    let bounds = golden::bounds(&cloud).unwrap();
    let of_pdal = pdal["bounds"].as_array().unwrap();
    let of_pdal: Vec<f64> = of_pdal.iter().map(|b| b.as_f64().unwrap()).collect();
    assert_eq!(of_pdal, bounds);
    assert_eq!(ept.info().bounds(), bounds);
    assert_eq!(keys(&[ept.probe().0]), ["0-0-0-0"]);
}

/// Boxes of every size and place: the tiles of the region give each point of
/// the box that the whole dataset has, once, and no tile is read whose cube
/// is away from it.
#[test]
fn a_region_loses_no_point() {
    let sources = sources();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    for (relative, rounds, whole) in [
        (SYNTHETIC, 60, vec![twin().1]),
        (MULTI, 12, read_all(&open(&dataset(MULTI)))),
    ] {
        let ept = open(&dataset(relative));
        let cube = ept.info().cube();
        let side = cube[3] - cube[0];
        let mut fewer = 0;
        for round in 0..rounds {
            // Some boxes lie on the edges of cubes, some are a point.
            let snap = |share: f64| match round % 3 {
                0 => (share * 8.0).round() / 8.0,
                _ => share,
            };
            let (x, y) = (snap(next()) * side, snap(next()) * side);
            let size = if round % 5 == 1 {
                0.0
            } else {
                next() * side / 3.0
            };
            let region = BoundingBox::new(
                cube[0] + x,
                cube[1] + y,
                cube[0] + x + size,
                cube[1] + y + size,
            )
            .unwrap();
            let query = EptQuery {
                region: Some(region),
                depth: None,
            };
            let read = read(&ept, &sources, &query).unwrap();
            fewer += usize::from(read.len() < whole.len().max(4));
            for (node, _) in &read {
                let c = node.key().cube(cube);
                assert!(c[0] <= region.xmax() + 0.0101 && c[3] >= region.xmin() - 0.0101);
                assert!(c[1] <= region.ymax() + 0.0101 && c[4] >= region.ymin() - 0.0101);
            }
            let clouds: Vec<_> = read.into_iter().map(|(_, cloud)| cloud).collect();
            assert_eq!(rows_in(&clouds, &region), rows_in(&whole, &region));
        }
        assert!(fewer > rounds / 3, "{fewer}");
    }
}

/// The nodes of a region whose edge is the edge of cubes: both sides.
#[test]
fn a_region_on_an_edge_takes_the_cubes_that_touch_it() {
    let ept = open(&dataset(SYNTHETIC));
    let nodes = |xmin: f64, xmax: f64| {
        let region = BoundingBox::new(xmin, 4_400_000.0, xmax, 4_400_001.0).unwrap();
        let query = EptQuery {
            region: Some(region),
            depth: Some(1),
        };
        keys(&ept.nodes(&sources(), &query).unwrap())
    };
    let both = ["0-0-0-0", "1-0-0-0", "1-1-0-0"];
    assert_eq!(nodes(500_032.0, 500_040.0), both);
    assert_eq!(nodes(500_000.0, 500_032.0), both);
    assert_eq!(nodes(500_000.0, 500_031.98), ["0-0-0-0", "1-0-0-0"]);
    // Within a step of the scale, 0.01: a point may have been rounded across
    // the edge after its writer chose its node, and again when it is read.
    assert_eq!(nodes(500_032.009, 500_040.0), both);
    assert_eq!(nodes(500_032.011, 500_040.0), ["0-0-0-0", "1-1-0-0"]);
}

/// The step holds on the four sides of a region, and is no more: half of it
/// for the writer, half for the reader, here of one scale and of another.
#[test]
fn a_region_is_grown_by_a_step_on_every_side() {
    let ept = open(&dataset(SYNTHETIC));
    // The cube of 2-1-1-0 is [16, 32] from these in X and Y.
    let (x, y) = (500_000.0, 4_400_000.0);
    let own = ept.schema().coordinates();
    let coarse = [Scaling::new(0.25, 0.0).unwrap(); 3];
    // Each axis by its own step.
    let mixed = [coarse[0], own[1], own[2]];
    let found = |to: [Scaling; 3], b: [f64; 4]| {
        let region = BoundingBox::new(x + b[0], y + b[1], x + b[2], y + b[3]).unwrap();
        let query = EptQuery {
            region: Some(region),
            depth: None,
        };
        let nodes = ept.nodes_scaled(&sources(), &query, to).unwrap();
        keys(&nodes).contains(&"2-1-1-0".to_owned())
    };
    for (to, out, expected) in [
        (own, 0.009, true),
        (own, 0.011, false),
        (coarse, 0.129, true),
        (coarse, 0.131, false),
    ] {
        assert_eq!(found(to, [32.0 + out, 20.0, 40.0, 21.0]), expected, "xmin");
        assert_eq!(found(to, [10.0, 20.0, 16.0 - out, 21.0]), expected, "xmax");
        assert_eq!(found(to, [20.0, 32.0 + out, 21.0, 40.0]), expected, "ymin");
        assert_eq!(found(to, [20.0, 10.0, 21.0, 16.0 - out]), expected, "ymax");
    }
    for (out, along_x, along_y) in [
        (0.009, true, true),
        (0.1, true, false),
        (0.131, false, false),
    ] {
        assert_eq!(found(mixed, [32.0 + out, 20.0, 40.0, 21.0]), along_x);
        assert_eq!(found(mixed, [20.0, 32.0 + out, 21.0, 40.0]), along_y);
    }
}

/// The points of nodes, read into the scales `to`.
fn read_into(ept: &EptDataset, nodes: &[EptNode], to: [Scaling; 3]) -> Vec<PointCloud> {
    let sources = sources();
    let tiles = ept.tiles(&sources, nodes).unwrap();
    tiles
        .map(|fetched| {
            let tile = fetched.unwrap().open().unwrap().unwrap();
            let selected = tile.select_scaled(&Selection::all(), to);
            tile.whole(&selected).unwrap().unwrap()
        })
        .collect()
}

/// A dataset read into the scales of another source (DM-14): a region is
/// tested on the points as they are read, which rounding may have moved out
/// of the cube of their node, so the nodes selected are those that hold a
/// point that lies in the region then. Regions whose edges lie near the
/// planes between cubes, for several scales and offsets, against the whole
/// dataset read into them.
#[test]
fn a_region_loses_no_point_in_other_scales() {
    let mut on_the_wrong_side = 0;
    // The planes between cubes, and the tiles of another scale than the
    // probe tile's.
    for (relative, planes, rescaled) in [
        (MULTI, vec![273_500.0], vec![]),
        (SYNTHETIC, vec![500_032.0, 500_016.0], vec![]),
        (
            SYNTHETIC,
            vec![500_032.0],
            vec!["2-1-0-0", "2-1-1-0", "2-2-1-0"],
        ),
    ] {
        let copy = Copy::new("other-scales", relative);
        for tile in rescaled {
            let name = format!("ept-data/{tile}.laz");
            let mut bytes = copy.bytes(&name);
            // The same places, a tenth of the step apart from the others.
            rescale(&mut bytes, 0.01, 500_000.001);
            copy.write(&name, bytes);
        }
        let ept = open(&copy.location());
        let own = ept.schema().coordinates();
        let all = ept.nodes(&sources(), &EptQuery::default()).unwrap();
        let at = |step: f64, offset: f64| [Scaling::new(step, offset).unwrap(); 3];
        for to in [
            own,
            // Values near a plane and not on it, on either side.
            at(0.25, 0.06),
            at(0.25, 0.19),
            at(1.0, 0.3),
            at(1.0, 0.7),
            at(0.1, 0.03),
            at(0.05, 0.0123),
            at(-0.2, 0.05),
            at(0.004, 0.001),
        ] {
            // The X of the points of each node; the regions hold every Y.
            let x_of = |cloud: &PointCloud| -> Vec<f64> {
                cloud.x().iter().map(|&x| to[0].coordinate(x)).collect()
            };
            let whole: Vec<_> = all
                .iter()
                .map(|node| (*node, x_of(&read_into(&ept, &[*node], to)[0])))
                .collect();
            let step = to[0].scale().abs();
            for plane in &planes {
                for quarter in -6..=6 {
                    let edge = plane + f64::from(quarter) * step / 4.0;
                    for (xmin, xmax) in [(edge, edge + 3.0), (edge - 3.0, edge)] {
                        let region = BoundingBox::new(xmin, 0.0, xmax, 1e7).unwrap();
                        let query = EptQuery {
                            region: Some(region),
                            depth: None,
                        };
                        let nodes = ept.nodes_scaled(&sources(), &query, to).unwrap();
                        for (node, x) in &whole {
                            let held = x.iter().filter(|&&x| x >= xmin && x <= xmax).count();
                            assert!(
                                held == 0 || nodes.iter().any(|n| n.key() == node.key()),
                                "{relative} into {to:?}: {held} points of {} in {xmin}..{xmax}",
                                node.key()
                            );
                            let cube = node.key().cube(ept.info().cube());
                            let away = cube[0] > xmax || cube[3] < xmin;
                            on_the_wrong_side += usize::from(away) * held;
                        }
                    }
                }
            }
        }
    }
    // The case is there: points that the cubes alone would lose.
    assert!(on_the_wrong_side > 100, "{on_the_wrong_side}");
}

/// A writer that rounded a point after it chose its node, in a tile of a
/// finer scale than the probe tile's: half a step of the tile, and then half
/// a step of the dataset when it is read, on the same side.
#[test]
fn a_point_rounded_by_its_writer_and_by_the_reader_is_found() {
    let one = |scale: f64, offset: f64| {
        let mut bytes = las_with("amplitude", 3, 2, 0.5);
        rescale(&mut bytes, scale, offset);
        bytes
    };
    // The plane between 1-0-1-1 and 1-1-1-1 is 0. The point is 0.0005 beyond
    // it, and 0.0054 once it is read.
    let copy = Copy::made(
        "rounded-twice",
        &[("0-0-0-0", r#"{"0-0-0-0":1,"1-0-1-1":1}"#)],
        &[
            ("0-0-0-0", one(0.01, 0.0054)),
            ("1-0-1-1", one(0.001, 0.0005)),
        ],
    );
    let ept = open(&copy.location());
    let region = BoundingBox::new(0.0053, -1.0, 1.0, 1.0).unwrap();
    let query = EptQuery {
        region: Some(region),
        depth: None,
    };
    let read = read(&ept, &sources(), &query).unwrap();
    let clouds: Vec<_> = read.into_iter().map(|(_, cloud)| cloud).collect();
    assert_eq!(rows_in(&clouds, &region).len(), 2);
}

/// Nodes come by depth, then X, Y and Z as numbers, with the counts of the
/// hierarchy.
#[test]
fn nodes_come_in_the_order_of_their_keys() {
    let ept = open(&dataset(SYNTHETIC));
    let nodes = ept.nodes(&sources(), &EptQuery::default()).unwrap();
    assert_eq!(
        keys(&nodes),
        [
            "0-0-0-0", "1-0-0-0", "1-1-0-0", "2-1-0-0", "2-1-0-1", "2-1-1-0", "2-1-1-1", "2-2-0-0",
            "2-2-0-1", "2-2-1-0"
        ]
    );
    let counts: Vec<u64> = nodes.iter().map(|n| n.points()).collect();
    assert_eq!(counts, [31, 71, 53, 639, 7, 847, 53, 706, 47, 548]);
    assert!(key("2-0-0-0") < key("10-0-0-0"));
}

/// Every LAZ file of the tests, of every point format, with and without
/// extra bytes and wave packets, from LAStools, PDAL and lasR, as the only
/// tile of a dataset: the points, schema and CRS of the file.
#[test]
fn every_laz_file_reads_as_a_tile() {
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in ["laszip", "laszip-chunk30", "laszip-variable", "pdal"] {
        let dir = golden::path(&format!("tests/golden/laz/made/{dir}"));
        let made = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
        files.extend(made.filter(|p| p.extension().is_some_and(|e| e == "laz")));
    }
    files.push(golden::path("tests/data/lasr/example.copc.laz"));
    assert!(files.len() > 60, "{}", files.len());
    let mut formats = std::collections::BTreeSet::new();
    for path in files {
        let name = path.display();
        let file = file(path.clone());
        let expected = whole(&file);
        let page = format!(r#"{{"0-0-0-0":{}}}"#, expected.len());
        let copy = Copy::made(
            "every-laz",
            &[("0-0-0-0", &page)],
            &[("0-0-0-0", fs::read(&path).unwrap())],
        );
        let ept = open(&copy.location());
        assert_eq!(ept.schema(), file.schema(), "{name}");
        assert_eq!(ept.crs(), file.crs().unwrap().as_ref(), "{name}");
        assert_eq!(rows(&read_all(&ept)), rows([&expected]), "{name}");
        formats.insert(file.header().point_format().id());
    }
    assert_eq!(formats.len(), 11, "{formats:?}");
}

/// Sets the scale and offset of X of a LAS or LAZ file.
pub(super) fn rescale(bytes: &mut [u8], scale: f64, offset: f64) {
    bytes[131..139].copy_from_slice(&scale.to_le_bytes());
    bytes[155..163].copy_from_slice(&offset.to_le_bytes());
}

/// Tiles of other scales and offsets than the probe tile's are read into
/// its, where lasR gives their stored integers the probe tile's scale (V124):
/// moved by whole steps without a warning, else rounded, with one.
#[test]
fn tiles_of_other_scales_keep_their_coordinates() {
    let tiles = ["2-1-0-0", "2-1-1-0", "2-2-0-0"];
    for (scale, offset, warns) in [(0.01, 499_000.0, false), (0.003, 500_000.004, true)] {
        let copy = Copy::new("scales", SYNTHETIC);
        for tile in tiles {
            let name = format!("ept-data/{tile}.laz");
            let mut bytes = copy.bytes(&name);
            rescale(&mut bytes, scale, offset);
            copy.write(&name, bytes);
        }
        let ept = open(&copy.location());
        let read = read(&ept, &sources(), &EptQuery::default()).unwrap();
        let mut seen = 0;
        for (node, cloud) in &read {
            assert_eq!(cloud.schema(), ept.schema());
            let own = whole(&file(
                copy.path().join(format!("ept-data/{}.laz", node.key())),
            ));
            let (own_places, found) = (
                places(std::slice::from_ref(&own)),
                places(std::slice::from_ref(cloud)),
            );
            for (a, b) in own_places.iter().zip(&found) {
                assert!((a[0] - b[0]).abs() < 0.005_001, "{a:?} {b:?}");
                assert_eq!(a[1], b[1]);
            }
            assert_eq!(own_places.len(), found.len());
            seen += usize::from(tiles.contains(&node.key().to_string().as_str()));
        }
        assert_eq!(seen, tiles.len());
        // The stored integers mean other places now, away from the cubes.
        let names: Vec<_> = ept.warnings().iter().map(|w| w.kind.name()).collect();
        let expected = ["CoordinatesRounded", "PointsOutsideTiles"];
        assert_eq!(names, expected[usize::from(!warns)..]);
    }
}

/// A coordinate that the scale of the dataset cannot hold fails the run even
/// when units may be missing: the tile was read (DM-14).
#[test]
fn a_coordinate_that_does_not_fit_is_never_left_out() {
    let copy = Copy::new("unfit", SYNTHETIC);
    let name = "ept-data/2-1-0-0.laz";
    let mut bytes = copy.bytes(name);
    rescale(&mut bytes, 1e6, 0.0);
    copy.write(name, bytes);
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    match read(&ept, &sources(), &EptQuery::default()) {
        Err(Error::Coordinate { location, axis, .. }) => {
            assert!(location.ends_with("2-1-0-0.laz"), "{location}");
            assert_eq!(axis, "X");
        }
        other => panic!("{other:?}"),
    }
    assert!(ept.skipped().count() == 0);
}

/// A tile whose points do not have the attributes of the probe tile is an
/// error that names both, not points with zeros in their place.
#[test]
fn a_tile_of_other_attributes_is_refused() {
    let made = |name: &str| {
        let path = format!("tests/golden/laz/made/laszip/{name}.laz");
        fs::read(golden::path(&path)).unwrap()
    };
    let with_time = made("formats_las1.2_pdrf1");
    for (other, what) in [
        ("formats_las1.2_pdrf0", "attributes"),
        ("formats_las1.2_pdrf3", "attributes"),
        ("formats_las1.4_pdrf6", "'ScanAngle'"),
    ] {
        let copy = Copy::made(
            "other-format",
            &[("0-0-0-0", r#"{"0-0-0-0":50,"1-0-0-0":50}"#)],
            &[("0-0-0-0", with_time.clone()), ("1-0-0-0", made(other))],
        );
        let ept = open(&copy.location());
        let error = read(&ept, &sources(), &EptQuery::default()).unwrap_err();
        assert!(matches!(error, Error::UnsupportedLas { .. }), "{error}");
        let text = error.to_string();
        assert!(text.contains("1-0-0-0.laz"), "{text}");
        assert!(text.contains(what), "{text}");
    }
}

/// A LAS file of one point with a typed attribute in its extra bytes.
pub(super) fn las_with(name: &str, data_type: u8, width: u16, scale: f64) -> Vec<u8> {
    let mut b = vec![0u8; 227 + 54 + 192 + 20 + usize::from(width)];
    b[..4].copy_from_slice(b"LASF");
    (b[24], b[25]) = (1, 2);
    b[94..96].copy_from_slice(&227u16.to_le_bytes());
    b[96..100].copy_from_slice(&473u32.to_le_bytes());
    b[100..104].copy_from_slice(&1u32.to_le_bytes());
    b[105..107].copy_from_slice(&(20 + width).to_le_bytes());
    b[107..111].copy_from_slice(&1u32.to_le_bytes());
    for axis in 0..3 {
        b[131 + 8 * axis..139 + 8 * axis].copy_from_slice(&0.01f64.to_le_bytes());
    }
    b[229..238].copy_from_slice(b"LASF_Spec");
    b[245..247].copy_from_slice(&4u16.to_le_bytes());
    b[247..249].copy_from_slice(&192u16.to_le_bytes());
    let d = &mut b[281..473];
    // Bit 3: the scale is given.
    (d[2], d[3]) = (data_type, 8);
    d[4..4 + name.len()].copy_from_slice(name.as_bytes());
    d[112..120].copy_from_slice(&scale.to_le_bytes());
    b
}

/// Each thing that makes a tile unlike the probe tile, alone: the name, the
/// storage or the scale of an attribute, or their number. The error says
/// which.
#[test]
fn a_tile_is_refused_for_each_difference_and_says_which() {
    let read = |tile: Vec<u8>| {
        let copy = Copy::made(
            "difference",
            &[("0-0-0-0", r#"{"0-0-0-0":1,"1-0-0-0":1}"#)],
            &[
                ("0-0-0-0", las_with("amplitude", 3, 2, 0.5)),
                ("1-0-0-0", tile),
            ],
        );
        read(&open(&copy.location()), &sources(), &EptQuery::default())
    };
    assert_eq!(read(las_with("amplitude", 3, 2, 0.5)).unwrap().len(), 2);
    for (tile, expected) in [
        (
            las_with("width", 3, 2, 0.5),
            "is 'width', where that has 'amplitude'",
        ),
        (
            las_with("amplitude", 4, 2, 0.5),
            "stored as i16, where that has u16",
        ),
        (
            las_with("amplitude", 3, 2, 0.25),
            "the scale 0.25 and the offset 0, where that has 0.5",
        ),
    ] {
        let error = read(tile).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
    let mut none = las_with("amplitude", 3, 2, 0.5);
    // Its record is another's: the two bytes are not described.
    none[229..238].copy_from_slice(b"SomeOther");
    let error = read(none).unwrap_err().to_string();
    assert!(error.contains("where that has 'amplitude'"), "{error}");
}

/// What the storage and the name in the schema do not show, for attributes
/// that are carried as opaque bytes or under a generated name: two `u32` where
/// the probe tile has two `f32`, and one named `z` where it has `intensity`.
/// The extremes of a tile are its own.
#[test]
fn a_tile_of_other_opaque_bytes_or_aliases_is_refused() {
    let read = |probe: Vec<u8>, tile: Vec<u8>| {
        let copy = Copy::made(
            "opaque",
            &[("0-0-0-0", r#"{"0-0-0-0":1,"1-0-0-0":1}"#)],
            &[("0-0-0-0", probe), ("1-0-0-0", tile)],
        );
        read(&open(&copy.location()), &sources(), &EptQuery::default())
    };
    let floats = || las_with("pair", 19, 8, 1.0);
    let mut extremes = floats();
    // The minimum and its option bit.
    extremes[281 + 3] |= 2;
    extremes[281 + 64..281 + 88].fill(7);
    assert_eq!(read(floats(), extremes).unwrap().len(), 2);
    let error = read(floats(), las_with("pair", 15, 8, 1.0)).unwrap_err();
    let expected = "'pair' has the extra-bytes type 15, where that has 19";
    assert!(error.to_string().contains(expected), "{error}");

    // Another scale, that of the first element or of the second (D185).
    let error = read(floats(), las_with("pair", 19, 8, 0.5)).unwrap_err();
    let expected = "'pair' has the scale 0.5 and the offset 0 in its extra-bytes descriptor, \
                    where that has 1 and 0";
    assert!(error.to_string().contains(expected), "{error}");
    let mut second = floats();
    second[281 + 120..281 + 128].copy_from_slice(&0.25f64.to_le_bytes());
    assert!(read(floats(), second).is_err());
    // A descriptor for one alone: its name is that of bytes without one.
    let described = || las_with("extrabytes_0", 19, 8, 1.0);
    let mut bare = described();
    bare[229..238].copy_from_slice(b"SomeOther");
    assert_eq!(read(bare.clone(), bare.clone()).unwrap().len(), 2);
    for (probe, tile, expected) in [
        (bare.clone(), described(), "has an extra-bytes descriptor"),
        (described(), bare, "has no extra-bytes descriptor"),
    ] {
        let error = read(probe, tile).unwrap_err().to_string();
        assert!(error.contains("1-0-0-0.laz"), "{error}");
        assert!(error.contains(expected), "{error}");
    }

    let intensity = || las_with("intensity", 3, 2, 0.5);
    assert_eq!(read(intensity(), intensity()).unwrap().len(), 2);
    let error = read(intensity(), las_with("z", 3, 2, 0.5)).unwrap_err();
    let expected = "'extrabytes_0' is 'z' in its file, where that has 'intensity'";
    assert!(error.to_string().contains(expected), "{error}");
}

/// GPS times of the other type are read as they are, with a warning.
#[test]
fn a_tile_of_the_other_gps_time_type_is_a_warning() {
    let copy = Copy::new("gps", SYNTHETIC);
    let name = "ept-data/2-1-0-0.laz";
    let mut bytes = copy.bytes(name);
    bytes[6] ^= 1;
    copy.write(name, bytes);
    let ept = open(&copy.location());
    assert_eq!(rows(&read_all(&ept)), rows([&twin().1]));
    let warnings = ept.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].kind.name(), "GpsTimeTypeDiffers");
    assert!(warnings[0].to_string().contains("2-1-0-0.laz"));
}

/// The bit that says the type of GPS times says nothing in a format without
/// them.
#[test]
fn a_format_without_gps_time_has_no_type_of_it() {
    let bytes = |name| fs::read(golden::path(&format!("{MADE}/{name}.laz"))).unwrap();
    for (name, warns) in [
        ("formats_las1.2_pdrf0", false),
        ("formats_las1.2_pdrf1", true),
    ] {
        let mut other = bytes(name);
        other[6] ^= 1;
        let copy = Copy::made(
            "no-gps",
            &[("0-0-0-0", r#"{"0-0-0-0":50,"1-0-0-0":50}"#)],
            &[("0-0-0-0", bytes(name)), ("1-0-0-0", other)],
        );
        let ept = open(&copy.location());
        read_all(&ept);
        let mut kinds = ept.warnings().into_iter().map(|w| w.kind.name());
        assert_eq!(kinds.any(|kind| kind == "GpsTimeTypeDiffers"), warns);
    }
}

/// What `ept.json` holds and cannot be used is a warning of the dataset.
#[test]
fn what_is_passed_over_in_ept_json_is_a_warning() {
    let copy = Copy::new("passed-over", SYNTHETIC);
    let mut info = golden::json(&copy.path().join("ept.json"));
    info["points"] = "3002".into();
    // Away from the cube that holds every point.
    info["boundsConforming"] = serde_json::json!([0, 0, 0, 1, 1, 1]);
    info["srs"] = serde_json::json!({"authority": "ESRI", "horizontal": "102100"});
    copy.write("ept.json", info.to_string());
    let ept = open(&copy.location());
    assert_eq!(ept.info().bounds(), ept.info().cube());
    let fields: Vec<_> = ept.warnings().into_iter().map(|w| w.kind).collect();
    assert_eq!(
        fields,
        ["boundsConforming", "points", "srs.horizontal"]
            .map(|field| WarningKind::EptFieldIgnored { field })
    );
    assert_eq!(ept.crs(), ept.probe().1.crs().unwrap().as_ref());
}

/// Six tiles whose counts differ: four warnings and a count of two others,
/// however often they are read.
#[test]
fn warnings_not_given_are_counted_once() {
    let copy = Copy::new("omitted", SYNTHETIC);
    copy.page(
        "0-0-0-0",
        r#"{"0-0-0-0":1,"1-0-0-0":1,"1-1-0-0":-1,"2-1-0-0":1,"2-1-0-1":1,"2-1-1-0":1,"2-1-1-1":1}"#,
    );
    let ept = open(&copy.location());
    for _ in 0..3 {
        read_all(&ept);
        // The first says that the hierarchy counts other points.
        let warnings = ept.warnings();
        assert_eq!(warnings.len(), 6, "{warnings:?}");
        assert_eq!(
            warnings[5].kind,
            WarningKind::OmittedInCatalog {
                kind: "TileCountDiffers",
                count: 2
            }
        );
    }
}

/// The probe tile (D21): the lowest key by depth, then X, Y, Z as numbers,
/// among the tiles that hold points and can be opened, whichever page lists
/// it, reading no page of higher keys.
#[test]
fn the_probe_tile_is_the_lowest_that_can_be_opened() {
    let tile = |scale: f64| {
        let path = format!("{SYNTHETIC}/ept-data/2-1-0-1.laz");
        let mut bytes = fs::read(golden::path(&path)).unwrap();
        rescale(&mut bytes, scale, 0.0);
        bytes
    };
    let bad = b"LASF, but not much of it".to_vec();
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a [(&'a str, Vec<u8>)], &'a str);
    let cases: &[Case<'_>] = &[
        // Numbers, not text: lasR takes 10-0-0-0 (V60).
        (
            &[("0-0-0-0", r#"{"10-0-0-0":7,"2-0-0-0":7}"#)],
            &[("10-0-0-0", tile(1.0)), ("2-0-0-0", tile(2.0))],
            "2-0-0-0",
        ),
        // Empty, absent and damaged tiles are passed over.
        (
            &[(
                "0-0-0-0",
                r#"{"0-0-0-0":0,"1-0-0-0":7,"1-0-0-1":7,"1-0-1-0":7}"#,
            )],
            &[
                ("0-0-0-0", tile(1.0)),
                ("1-0-0-1", bad.clone()),
                ("1-0-1-0", tile(3.0)),
            ],
            "1-0-1-0",
        ),
        // Below a page, when its node comes first.
        (
            &[
                ("0-0-0-0", r#"{"1-0-0-0":-1,"2-3-3-3":7}"#),
                ("1-0-0-0", r#"{"1-0-0-0":7,"2-0-0-0":7}"#),
            ],
            &[("1-0-0-0", tile(4.0)), ("2-3-3-3", tile(5.0))],
            "1-0-0-0",
        ),
        // The page of 2-0-0-0 is not there: it is not needed.
        (
            &[("0-0-0-0", r#"{"1-1-1-1":7,"2-0-0-0":-1}"#)],
            &[("1-1-1-1", tile(6.0))],
            "1-1-1-1",
        ),
    ];
    for (pages, tiles, expected) in cases {
        let copy = Copy::made("probe", pages, tiles);
        let ept = open(&copy.location());
        let (node, file) = ept.probe();
        assert_eq!(node.key(), key(expected));
        let (_, bytes) = tiles.iter().find(|(k, _)| k == expected).unwrap();
        let scale = f64::from_le_bytes(bytes[131..139].try_into().unwrap());
        assert_eq!(ept.schema().coordinates()[0].scale(), scale);
        assert_eq!(file.header().scaling()[0].scale(), scale);
    }
    // None: the error counts them and gives the first reason.
    let copy = Copy::made(
        "no-probe",
        &[("0-0-0-0", r#"{"0-0-0-0":7,"1-0-0-0":7}"#)],
        &[("0-0-0-0", bad)],
    );
    let error = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("none of the 2 tiles"), "{text}");
    assert!(text.contains("0-0-0-0.laz"), "{text}");
}

/// The CRS of a dataset without `srs` is that of its probe tile (DM-35).
#[test]
fn the_crs_falls_back_to_the_probe_tile() {
    let copy = Copy::new("crs", SYNTHETIC);
    let mut info = golden::json(&copy.path().join("ept.json"));
    for srs in [serde_json::json!({}), serde_json::Value::Null] {
        info["srs"] = srs;
        copy.write("ept.json", info.to_string());
        let ept = open(&copy.location());
        assert_eq!(ept.crs(), ept.probe().1.crs().unwrap().as_ref());
        assert_eq!(ept.crs().unwrap().info().code, Some(26917));
    }
}

/// The hierarchy counts other points than a tile holds: those it holds are
/// read, with a warning. lasR reads them too, PDAL as many as are counted.
#[test]
fn a_count_that_differs_is_a_warning() {
    let copy = Copy::new("count", SYNTHETIC);
    copy.page(
        "1-1-0-0",
        r#"{"1-1-0-0":53,"2-2-0-0":5,"2-2-0-1":47,"2-2-1-0":900}"#,
    );
    let ept = open(&copy.location());
    assert_eq!(rows(&read_all(&ept)), rows([&twin().1]));
    // Reading again does not warn again.
    read_all(&ept);
    let mut found: Vec<_> = ept.warnings().into_iter().map(|w| w.kind).collect();
    found.sort_by_key(|kind| format!("{kind:?}"));
    assert_eq!(
        found,
        [
            WarningKind::EptCountDiffers {
                listed: 2653,
                declared: 3002
            },
            WarningKind::TileCountDiffers {
                listed: 5,
                held: 706
            },
            WarningKind::TileCountDiffers {
                listed: 900,
                held: 548
            },
        ]
    );
}

/// The bytes of a tile are estimated from those opened (IO-42).
#[test]
fn bytes_are_estimated_from_the_tiles_opened() {
    let ept = open(&dataset(SYNTHETIC));
    let sources = sources();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let size = |key: EptKey| {
        let path = golden::path(&format!("{SYNTHETIC}/ept-data/{key}.laz"));
        fs::metadata(path).unwrap().len()
    };
    // Only the root tile was opened.
    let (root, deep) = (nodes[0], nodes[3]);
    assert_eq!(ept.estimated_bytes(&root), size(root.key()));
    let by_root = (size(root.key()) * deep.points()).div_ceil(root.points());
    assert_eq!(ept.estimated_bytes(&deep), by_root);
    for tile in ept.tiles(&sources, &nodes[3..4]).unwrap() {
        tile.unwrap().open().unwrap().unwrap();
    }
    assert_eq!(ept.estimated_bytes(&deep), size(deep.key()));
}

/// One coordinator, and threads that open and read what it fetched (EN-19).
#[test]
fn tiles_are_read_by_other_threads_than_fetch_them() {
    let ept = open(&dataset(SYNTHETIC));
    let sources = sources();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let clouds: Vec<PointCloud> = std::thread::scope(|scope| {
        let tiles = ept.tiles(&sources, &nodes).unwrap();
        let readers: Vec<_> = tiles
            .map(|fetched| {
                scope.spawn(move || {
                    let tile = fetched.unwrap().open().unwrap().unwrap();
                    tile.read_whole(&Selection::all()).unwrap().unwrap()
                })
            })
            .collect();
        readers.into_iter().map(|r| r.join().unwrap()).collect()
    });
    assert_eq!(rows(&clouds), rows([&twin().1]));
}

/// What the LAZ reader tolerates in a tile is a warning of the dataset.
#[test]
fn a_tile_without_chunk_table_reads_with_a_warning() {
    let copy = Copy::new("no-table", SYNTHETIC);
    let name = "ept-data/2-1-0-0.laz";
    let mut bytes = copy.bytes(name);
    let data = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
    // The offset of the table is the start of the point data, as a
    // compressor that was interrupted leaves it.
    bytes[data..data + 8].copy_from_slice(&(data as u64).to_le_bytes());
    copy.write(name, bytes);
    let ept = open(&copy.location());
    assert_eq!(rows(&read_all(&ept)), rows([&twin().1]));
    let warnings = ept.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].kind.name(), "LazSequential");
    assert!(warnings[0].to_string().contains("2-1-0-0.laz"));
}

/// A tile that holds no point, whatever the hierarchy counts in it, gives no
/// schema and no scale.
#[test]
fn an_empty_tile_is_no_probe_tile() {
    let empty = "tests/golden/laz/made/empty/laszip_formats_las1.2_pdrf1.laz";
    let full = "tests/golden/laz/made/laszip/formats_las1.2_pdrf1.laz";
    let bytes = |path| fs::read(golden::path(path)).unwrap();
    let copy = Copy::made(
        "empty-probe",
        &[("0-0-0-0", r#"{"0-0-0-0":9,"1-0-0-0":9}"#)],
        &[("0-0-0-0", bytes(empty)), ("1-0-0-0", bytes(full))],
    );
    let ept = open(&copy.location());
    assert_eq!(ept.probe().0.key(), key("1-0-0-0"));
    let expected = whole(&file(golden::path(full)));
    assert_eq!(rows(&read_all(&ept)), rows([&expected]));
}

/// The header for a writer has no GUID and no file source ID (D16), and the
/// records of the probe tile.
#[test]
fn the_header_for_a_writer_names_no_file() {
    let copy = Copy::new("guid", SYNTHETIC);
    let name = "ept-data/0-0-0-0.laz";
    let mut bytes = copy.bytes(name);
    bytes[4..6].copy_from_slice(&77u16.to_le_bytes());
    bytes[8..24].copy_from_slice(&[0xAB; 16]);
    copy.write(name, bytes);
    let ept = open(&copy.location());
    let probe = ept.probe().1;
    assert_eq!(probe.header().guid(), [0xAB; 16]);
    assert_eq!(probe.header().file_source_id(), 77);
    let header = ept.cloud_header().unwrap();
    assert_eq!((header.guid, header.file_source_id), ([0; 16], 0));
    assert_eq!(header.records.len(), probe.records().len());
}
