//! The corpus cases of the plan's P1-7 row, at the level of the reader: the
//! points it gives for the reader stage of each case against the golden
//! files, honouring the `deviations` of the case and nothing else. The areas,
//! densities and histograms of `summarise`, and the files of `write_las`, are
//! the engine's (P2a).

use std::collections::BTreeMap;

use lasrust_io::copc::{Query, Region};
use serde_json::Value;

use super::golden::{self, Case, Digest};
use super::{Listing, Points, down_to, open, rectangle, within};

/// A case and the COPC file it reads.
fn case(id: &str) -> (Case, String) {
    let pipeline = golden::json(&golden::path(&format!("tests/corpus/{id}.json")));
    let file = pipeline["pipeline"][0]["files"][0].as_str().unwrap();
    let file = file.replace("@TESTDATA@", "tests/data");
    (golden::Manifest::load().case(id), file)
}

fn counts(values: Vec<i64>) -> Value {
    let mut counts = BTreeMap::new();
    for v in values {
        *counts.entry(v).or_insert(0u64) += 1;
    }
    counts
        .into_iter()
        .map(|(k, n)| Value::Array(vec![k.into(), n.into()]))
        .collect()
}

/// What `summarise` counts, and the CRS, against `result.json`.
fn compare_summary(case: &Case, points: &Points, epsg: Option<u32>) {
    assert!(case.deviations.is_empty(), "{}", case.id);
    let summary = &case.result()[0]["summary"];
    let integers = |name: &str| points.values(name).unwrap();
    let ones = |name: &str| integers(name).iter().filter(|&&v| v == 1).count();
    for (key, value) in [
        ("npoints", points.len().into()),
        ("nsingle", ones("NumberOfReturns").into()),
        ("nwithheld", ones("Withheld").into()),
        ("nsynthetic", ones("Synthetic").into()),
        ("npoints_per_return", counts(integers("ReturnNumber"))),
        ("npoints_per_class", counts(integers("Classification"))),
    ] {
        assert_eq!(summary[key], value, "{}: {key}", case.id);
    }
    assert_eq!(summary["crs"]["epsg"].as_u64(), epsg.map(u64::from));
}

fn read(path: &str, query: Query) -> (Points, Option<u32>) {
    let file = open(path);
    let nodes = file.list(&query).unwrap();
    let crs = file.las().crs().unwrap().unwrap();
    (Points::read(&file, &nodes, query.region), crs.info().code)
}

#[test]
fn summarise_copc() {
    let (case, path) = case("summarise_copc");
    let (points, epsg) = read(&path, Query::default());
    assert_eq!(points.len(), 30);
    compare_summary(&case, &points, epsg);
}

/// `-depth 0`: the 2,914 points of the root node.
#[test]
fn reader_copc_depth() {
    let (case, path) = case("reader_copc_depth");
    let (points, epsg) = read(&path, down_to(0));
    assert_eq!(points.len(), 2914);
    compare_summary(&case, &points, epsg);
}

/// Chunks of 16 m, without a buffer and with one of 2 m: each cell asks for
/// the nodes of its box grown by the buffer, and owns the points of DM-21.
/// The counts and largest Z per chunk are lasR's, in its order (DM-18).
#[test]
fn summarise_copc_in_chunks() {
    for (id, buffer) in [
        ("summarise_copc_chunks", 0.0),
        ("summarise_copc_buffer", 2.0),
    ] {
        let (case, path) = case(id);
        assert!(case.deviations.is_empty());
        let file = open(&path);
        let [xmin, ymin, _, xmax, ymax, _] = file.las().header().bounds();
        let summary = &case.result()[0]["summary"];
        let (mut count, mut highest) = (Vec::new(), Vec::new());
        let mut total = 0;
        // Two rows from the north, two columns; the box of the file starts
        // on cell lines but for 2 cm in Y.
        for (row, col) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let west = 500_016.0 + 16.0 * f64::from(col);
            let north = 4_400_032.0 - 16.0 * f64::from(row);
            let cell = [
                west.max(xmin),
                (north - 16.0).max(ymin),
                (west + 16.0).min(xmax),
                north.min(ymax),
            ];
            let grown = [
                cell[0] - buffer,
                cell[1] - buffer,
                cell[2] + buffer,
                cell[3] + buffer,
            ];
            let nodes = file.list(&within(rectangle(grown))).unwrap();
            let points = Points::read(&file, &nodes, None);
            let mut own = (0u32, f32::NEG_INFINITY);
            for &(c, i) in &points.kept {
                let cloud = &points.clouds[c];
                let [x, y, z] = cloud.schema().coordinates();
                let (x, y) = (x.coordinate(cloud.x()[i]), y.coordinate(cloud.y()[i]));
                // [xmin, xmax) x (ymin, ymax], and what lies beyond an outer
                // edge.
                let along_x = (x >= west || col == 0) && (x < west + 16.0 || col == 1);
                let along_y = (y > north - 16.0 || row == 1) && (y <= north || row == 0);
                if along_x && along_y {
                    own.0 += 1;
                    own.1 = own.1.max(z.coordinate(cloud.z()[i]) as f32);
                }
            }
            count.push(f64::from(own.0));
            highest.push(own.1);
            total += own.0;
        }
        let expected = |name: &str| -> Vec<f64> {
            let values = summary["metrics"][name].as_array().unwrap();
            values.iter().map(|v| v.as_f64().unwrap()).collect()
        };
        assert_eq!(count, expected("count"), "{id}");
        let expected: Vec<f32> = expected("z_max").iter().map(|&v| v as f32).collect();
        assert_eq!(highest, expected, "{id}");
        assert_eq!(summary["npoints"], total);
    }
}

/// The 384 points of the disc, in the order lasR writes them, which is that
/// of the nodes in the file.
#[test]
fn write_las_copc_query() {
    let (case, path) = case("write_las_copc_query");
    let disc = Region::Circle {
        x: 500_030.0,
        y: 4_400_016.0,
        radius: 6.0,
    };
    let (points, _) = read(&path, within(disc));
    assert_eq!(points.len(), 384);
    let output = "copc_circle.las";
    let summary = case.summary(output);
    let expected = &summary["points"];
    assert_eq!(expected["count"], 384);
    let mut compared = 0;
    for (name, expected) in expected["attributes"].as_object().unwrap() {
        if case.skips_attribute(output, name) {
            continue;
        }
        let digest: Digest = points.digest(name);
        let differences = digest.differences(expected, name);
        assert!(differences.is_empty(), "{differences:?}");
        compared += 1;
    }
    assert!(compared >= 15, "{compared} attributes");
    // The header fields that come from the source (D16, V49).
    let file = open(&path);
    let header = file.las().header();
    let fields = &summary["header"];
    assert!(case.skips_header(output, "guid") && case.skips_header(output, "file_source_id"));
    for (key, value) in [
        ("creation_day", Value::from(header.creation_day())),
        ("creation_year", header.creation_year().into()),
        ("point_format", header.point_format().id().into()),
    ] {
        assert!(!case.skips_header(output, key));
        assert_eq!(fields[key], value, "{key}");
    }
    let scales: Vec<f64> = header.scaling().iter().map(|s| s.scale()).collect();
    assert_eq!(fields["scale"], Value::from(scales));
}
