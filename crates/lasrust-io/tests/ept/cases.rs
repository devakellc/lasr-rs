//! The corpus cases that read EPT datasets, at the level of the reader.
//!
//! The reader gives the points of whole tiles; which of them a chunk owns is
//! the engine's (P2a). So a count of lasR's is compared with the points that
//! lie where lasR says it counted them, in `f64` coordinates: the closed box
//! of the chunk, cut at `boundsConforming` (V28).

use std::collections::BTreeMap;

use lasrust_core::cloud::PointCloud;
use lasrust_core::flags::Flag;
use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::EptQuery;
use lasrust_io::las::Selection;
use serde_json::{Value, json};

use super::golden::{self, Digest};
use super::{MULTI, SYNTHETIC, dataset, open, places, read, read_all, sources};

fn integers(clouds: &[PointCloud], name: &str) -> Vec<i64> {
    let values = |cloud| match golden::attribute_values(cloud, name) {
        Some(Ok(values)) => values,
        other => panic!("{name}: {other:?}"),
    };
    clouds.iter().flat_map(values).collect()
}

/// `[[key, count], ...]` in increasing order of key.
fn counts(values: impl Iterator<Item = i64>) -> Value {
    let mut map = BTreeMap::new();
    for value in values {
        *map.entry(value).or_insert(0u64) += 1;
    }
    map.into_iter().map(|(k, n)| json!([k, n])).collect()
}

/// What lasR's `summarise` counted in a case, against the points of `clouds`
/// that `kept` keeps.
fn compare_summary(id: &str, clouds: &[PointCloud], kept: &[bool]) {
    let summary = &golden::Manifest::load().case(id).result()[0]["summary"];
    let of = |name: &str| {
        let values = integers(clouds, name);
        assert_eq!(values.len(), kept.len());
        values
            .into_iter()
            .zip(kept)
            .filter(|(_, kept)| **kept)
            .map(|(value, _)| value)
    };
    let flag = |flag: Flag| -> u64 { of(flag.name()).sum::<i64>() as u64 };
    let count = kept.iter().filter(|k| **k).count();
    let found = json!({
        "npoints": count,
        "nsingle": of("NumberOfReturns").filter(|&n| n == 1).count(),
        "nwithheld": flag(Flag::Withheld),
        "nsynthetic": flag(Flag::Synthetic),
        "npoints_per_return": counts(of("ReturnNumber")),
        "npoints_per_class": counts(of("Classification")),
    });
    for (name, value) in found.as_object().unwrap() {
        assert_eq!(value, &summary[name], "{id} {name}");
    }
}

/// Whether each place lies in a box, edges included.
fn inside(places: &[[f64; 2]], b: [f64; 4]) -> Vec<bool> {
    places
        .iter()
        .map(|[x, y]| *x >= b[0] && *x <= b[2] && *y >= b[1] && *y <= b[3])
        .collect()
}

fn horizontal(bounds: [f64; 6]) -> [f64; 4] {
    [bounds[0], bounds[1], bounds[3], bounds[4]]
}

/// `summarise_ept`: the 73,403 points of `ept-test-multi`, of which lasR
/// counts the 73,396 in `boundsConforming` (V28), and the code of `srs`.
#[test]
fn ept_test_multi_gives_every_point() {
    let ept = open(&dataset(MULTI));
    assert_eq!(ept.info().point_count(), Some(73_403));
    let clouds = read_all(&ept);
    let places = places(&clouds);
    assert_eq!(places.len(), 73_403);
    let kept = inside(&places, horizontal(ept.info().bounds()));
    assert_eq!(kept.iter().filter(|k| !**k).count(), 7);
    compare_summary("summarise_ept", &clouds, &kept);
    assert_eq!(ept.crs().unwrap().info().code, Some(2949));
    assert!(ept.warnings().is_empty(), "{:?}", ept.warnings());
}

/// That the points of `clouds` are those of a file lasR wrote, whatever their
/// order.
fn equals(clouds: &[PointCloud], summary: &Value) {
    let expected = summary["points"]["attributes"].as_object().unwrap();
    assert!(expected.len() > 15, "{}", expected.len());
    for (name, expected) in expected {
        let digest = match golden::attribute_values(&clouds[0], name).unwrap() {
            Ok(_) => Digest::of_integers(&integers(clouds, name)),
            Err(_) => {
                let values = clouds
                    .iter()
                    .flat_map(|cloud| golden::attribute_values(cloud, name).unwrap().unwrap_err());
                Digest::of_floats(&values.collect::<Vec<f64>>())
            }
        };
        // lasR reads the tiles in another order: all but the digest in file
        // order agrees.
        let mut differences = digest.differences(expected, name);
        differences.retain(|d| *d != format!("{name}: sha256 differs"));
        assert!(differences.is_empty(), "{differences:?}");
    }
}

/// `write_las_ept_whole`: the same points as the file lasR wrote, whatever
/// their order, with the scales, offsets, point format and creation date of
/// its source.
#[test]
fn ept_test_multi_equals_what_lasr_wrote() {
    let case = golden::Manifest::load().case("write_las_ept_whole");
    let summary = case.summary("ept_whole.laz");
    let ept = open(&dataset(MULTI));
    let clouds = read_all(&ept);
    equals(&clouds, &summary);
    let header = &summary["header"];
    let [x, y, z] = ept.schema().coordinates();
    assert_eq!(
        json!([x.scale(), y.scale(), z.scale()]),
        header["scale"],
        "scale"
    );
    assert_eq!(
        json!([x.offset(), y.offset(), z.offset()]),
        header["offset"]
    );
    let probe = ept.probe().1.header();
    assert_eq!(json!(probe.point_format().id()), header["point_format"]);
    // The header a writer takes, without GUID and file source ID (D16).
    let made = ept.cloud_header().unwrap();
    assert_eq!(json!(made.creation_day), header["creation_day"]);
    assert_eq!(json!(made.creation_year), header["creation_year"]);
    assert_eq!(json!(golden::sha256::hex(&made.guid)), header["guid"]);
    assert_eq!(json!(made.file_source_id), header["file_source_id"]);
}

/// `summarise_ept_chunks`: the count and the highest point of each of the 16
/// chunks of 100 m, each read from the tiles of its region alone.
#[test]
fn chunks_of_ept_test_multi_count_as_lasr() {
    let result = golden::Manifest::load()
        .case("summarise_ept_chunks")
        .result();
    let metrics = &result[0]["summary"]["metrics"];
    let ept = open(&dataset(MULTI));
    let sources = sources();
    let bounds = horizontal(ept.info().bounds());
    let (mut found_counts, mut found_z) = (Vec::new(), Vec::new());
    let mut tiles = 0;
    for row in 0..4 {
        for col in 0..4 {
            let (west, north) = (273_300.0 + 100.0 * f64::from(col), 5_274_700.0);
            let north = north - 100.0 * f64::from(row);
            let cell = [
                west.max(bounds[0]),
                (north - 100.0).max(bounds[1]),
                (west + 100.0).min(bounds[2]),
                north.min(bounds[3]),
            ];
            let region = BoundingBox::new(cell[0], cell[1], cell[2], cell[3]).unwrap();
            let query = EptQuery {
                region: Some(region),
                depth: None,
            };
            let clouds: Vec<PointCloud> = read(&ept, &sources, &query)
                .unwrap()
                .into_iter()
                .map(|(_, cloud)| cloud)
                .collect();
            tiles += clouds.len();
            let kept = inside(&places(&clouds), cell);
            let z = clouds
                .iter()
                .flat_map(|cloud| golden::attribute_floats(cloud, "Z").unwrap())
                .zip(&kept)
                .filter(|(_, kept)| **kept)
                .map(|(z, _)| z)
                .fold(f64::NEG_INFINITY, f64::max);
            found_counts.push(kept.iter().filter(|k| **k).count() as f64);
            found_z.push(f64::from(z as f32));
        }
    }
    // The cubes of the 4 tiles meet on chunk lines, at 273500 and 5274500: of
    // the 4 columns and the 4 rows of chunks, the middle two touch both sides.
    assert_eq!(tiles, 36);
    assert_eq!(json!(found_counts), metrics["count"]);
    assert_eq!(json!(found_z), metrics["z_max"]);
}

/// `write_las_ept_query`: a rectangle that touches the four tiles, which lasR
/// writes whole; 2,102 of their points lie in it, which are those a chunk has
/// (V2, DM-23).
#[test]
fn a_rectangle_gives_the_tiles_that_lasr_writes() {
    let summary = golden::Manifest::load()
        .case("write_las_ept_query")
        .summary("ept_rectangle.las");
    let rectangle = [273_450.0, 5_274_450.0, 273_500.0, 5_274_500.0];
    let [xmin, ymin, xmax, ymax] = rectangle;
    let query = EptQuery {
        region: Some(BoundingBox::new(xmin, ymin, xmax, ymax).unwrap()),
        depth: None,
    };
    let ept = open(&dataset(MULTI));
    let read = read(&ept, &sources(), &query).unwrap();
    assert_eq!(read.len(), 4);
    let clouds: Vec<_> = read.into_iter().map(|(_, cloud)| cloud).collect();
    equals(&clouds, &summary);
    let kept = inside(&places(&clouds), rectangle);
    assert_eq!(kept.iter().filter(|k| **k).count(), 2102);
}

/// `summarise_ept_synthetic`: 3,002 points, and the WKT of `srs`.
#[test]
fn the_synthetic_dataset_counts_as_lasr() {
    let ept = open(&dataset(SYNTHETIC));
    let clouds = read_all(&ept);
    compare_summary("summarise_ept_synthetic", &clouds, &[true; 3002]);
    let result = golden::Manifest::load()
        .case("summarise_ept_synthetic")
        .result();
    let crs = &result[0]["summary"]["crs"];
    let found = ept.crs().unwrap();
    assert_eq!(json!(found.info().code), crs["epsg"]);
    let wkt = std::str::from_utf8(found.wkt().unwrap()).unwrap();
    assert_eq!(json!(wkt), crs["wkt"]);
}

/// `reader_ept_depth`: 155 points at depth 1, the 102 that lasR reads and the
/// 53 of node 1-1-0-0, whose page is reached through −1 at the limit (V33).
#[test]
fn a_depth_limit_reads_the_nodes_of_pages_at_the_limit() {
    let ept = open(&dataset(SYNTHETIC));
    let query = EptQuery {
        region: None,
        depth: Some(1),
    };
    let read = read(&ept, &sources(), &query).unwrap();
    let points = |of: &dyn Fn(&str) -> bool| -> Vec<PointCloud> {
        read.iter()
            .filter(|(node, _)| of(&node.key().to_string()))
            .map(|(_, cloud)| cloud.clone())
            .collect()
    };
    let all = points(&|_| true);
    assert_eq!(all.iter().map(PointCloud::len).sum::<usize>(), 155);
    let lasr = points(&|key| key != "1-1-0-0");
    compare_summary("reader_ept_depth", &lasr, &[true; 102]);
}

/// A selection of attributes gives those of each tile.
#[test]
fn a_selection_gives_its_attributes() {
    let ept = open(&dataset(MULTI));
    let sources = sources();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let mut z = Vec::new();
    for fetched in ept.tiles(&sources, &nodes).unwrap() {
        let tile = fetched.unwrap().open().unwrap().unwrap();
        let selection = Selection::of(["Classification"]);
        let cloud = tile.read_whole(&selection).unwrap().unwrap();
        assert_eq!(cloud.columns().len(), 4);
        // By ranges, as a caller with a bound to keep reads it.
        let selected = tile.select(&selection);
        let half = tile.point_count() / 2;
        let parts = [
            tile.read(0..half, &selected).unwrap(),
            tile.read(half..tile.point_count(), &selected).unwrap(),
        ];
        assert_eq!(super::rows(&parts), super::rows([&cloud]));
        z.push(cloud);
    }
    let summary = golden::Manifest::load()
        .case("write_las_ept_whole")
        .summary("ept_whole.laz");
    let expected = &summary["points"]["attributes"]["Classification"]["sum"];
    let sum: i64 = integers(&z, "Classification").iter().sum();
    assert_eq!(json!(sum), *expected);
}
