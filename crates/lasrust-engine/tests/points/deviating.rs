//! The fields that a deviation names, against the specification: each value
//! is computed here from the records of the file by other means than those of
//! the product, or is the number that section 12 gives.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use lasrust_core::PointCloud;
use lasrust_io::LocalFile;
use lasrust_io::las::{LasFile, Selection};
use serde_json::Value;

use super::golden::{self, Manifest};
use super::pipeline::Pipeline;

pub fn read(path: PathBuf) -> PointCloud {
    let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
    let selected = file.select(&Selection::all());
    file.read(0..file.point_count(), &selected).unwrap()
}

/// Whether a name is that of an attribute of the point formats.
pub fn is_built_in(name: &str) -> bool {
    name == "ScannerChannel"
        || lasrust_core::alias::ALIASES
            .iter()
            .any(|(own, _)| *own == name)
}

/// The first 100 points of `ept-test-multi` in the order of FX-16, by depth,
/// then x, y, z, its tiles read as the LAZ files they are (V61). Reading the
/// dataset as one source is P1-8's, and the order of its tiles in a run
/// P2a-4's.
#[test]
fn head_on_the_tiles_of_an_ept() {
    let dir = golden::path("tests/data/lasr/ept-test-multi/ept-data");
    let mut tiles: Vec<([u32; 4], PathBuf)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "laz"))
        .map(|path| {
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            let key: Vec<u32> = stem.split('-').map(|n| n.parse().unwrap()).collect();
            (key.try_into().unwrap(), path)
        })
        .collect();
    tiles.sort();
    assert!(tiles.len() > 1);
    let pipeline = Pipeline::load("reader_head_ept").unwrap();
    let (reader, _) = pipeline.reader();
    let mut head = reader.start_head();
    let mut kept = Vec::new();
    let mut points = 0;
    for (key, path) in &tiles {
        let cloud = read(path.clone());
        points += cloud.len();
        let mut mask = reader.evaluate(&cloud, 0);
        head.take(&mut mask);
        kept.extend(mask.iter().map(|i| (*key, i)));
    }
    // Every point of the dataset: lasR counts 73,396, without the seven that
    // lie outside its declared bounds (V28).
    assert_eq!(points, 73_403);
    assert_eq!(kept.len(), 100);
    assert!(head.is_done());
    let first = read(tiles[0].1.clone()).len();
    let expected = (0..100.min(first)).map(|i| (tiles[0].0, i));
    assert!(kept.iter().copied().take(first).eq(expected));
}

/// V46: unsigned values above 2^63 are read as they are: half of the points
/// are above the median.
#[test]
fn extra_bytes_of_64_bits_at_their_limits() {
    let results = Pipeline::load("summarise_extrabytes_conditions")
        .unwrap()
        .run();
    assert_eq!(
        (&results[12]["npoints"], &results[13]["npoints"]),
        (&50.into(), &50.into())
    );
}

/// V153: the ground points among every fifth record.
#[test]
fn every_nth_is_a_record_number_whatever_the_flags_before_it() {
    let cloud = read(golden::path("tests/data/synthetic/pdrf6/dataset.las"));
    let id = cloud.schema().find("Classification").unwrap();
    let mut class = vec![0.0; cloud.len()];
    cloud.read_f64(id, 0, &mut class).unwrap();
    let expected = class
        .iter()
        .skip(4)
        .step_by(5)
        .filter(|&&c| c == 2.0)
        .count();
    let results = Pipeline::load("flag_every_nth_after_class").unwrap().run();
    assert_eq!(results[0]["npoints"], expected);
    let golden = Manifest::load().case("flag_every_nth_after_class").result();
    assert_ne!(results[0]["npoints"], golden[0]["summary"]["npoints"]);
}

/// V150: an attribute whose name holds underscores. The largest stored value
/// is that of PDAL's reading of the file.
#[test]
fn a_metric_on_an_attribute_whose_name_holds_an_underscore() {
    let id = "summarise_extrabytes_metrics";
    let results = Pipeline::load(id).unwrap().run();
    let cloud = read(golden::path(
        "tests/data/synthetic/extrabytes/all_types.las",
    ));
    let attribute = cloud.schema().attributes();
    let at = attribute
        .iter()
        .position(|a| a.name() == "t4_scaled")
        .unwrap();
    let largest = cloud.columns()[at]
        .get::<i16>()
        .unwrap()
        .iter()
        .max()
        .unwrap();
    let expected = attribute[at].scaling().value(f64::from(*largest)) as f32;
    assert_eq!(
        results[0]["metrics"]["t4_scaled_max"],
        serde_json::json!([f64::from(expected)])
    );
}

/// The points of the three circles of `summarise_metrics_synthetic`, by a
/// scan of the file: stored Z and intensity.
fn circles() -> Vec<Vec<(i64, i64, i64)>> {
    let cloud = read(golden::path("tests/data/synthetic/pdrf6/dataset.las"));
    let [sx, sy, sz] = cloud.schema().coordinates();
    assert_eq!((sz.scale(), sz.offset()), (0.01, 0.0));
    let column = |name: &str| -> Vec<i64> {
        let mut values = vec![0.0; cloud.len()];
        let id = cloud.schema().find(name).unwrap();
        cloud.read_f64(id, 0, &mut values).unwrap();
        values.iter().map(|&v| v as i64).collect()
    };
    let (intensity, user) = (column("Intensity"), column("UserData"));
    [
        (500022.0, 4400016.0, 3.0),
        (500030.0, 4400016.0, 9.0),
        (500040.0, 4400020.0, 5.0),
    ]
    .iter()
    .map(|(x, y, r)| {
        (0..cloud.len())
            .filter(|&i| {
                let dx: f64 = sx.coordinate(cloud.x()[i]) - x;
                let dy: f64 = sy.coordinate(cloud.y()[i]) - y;
                dx * dx + dy * dy <= r * r
            })
            .map(|i| (i64::from(cloud.z()[i]), intensity[i], user[i]))
            .collect()
    })
    .collect()
}

/// The central moments 2, 3 and 4 of integers, from exact sums of powers of
/// their distances to a whole number next to their mean.
fn central(values: &[i64]) -> [f64; 3] {
    let n = values.len() as f64;
    let sum: i64 = values.iter().sum();
    let near = (sum as f64 / n).round() as i64;
    let power = |k: u32| -> f64 {
        let total: i128 = values.iter().map(|&v| i128::from(v - near).pow(k)).sum();
        total as f64 / n
    };
    let (d, s2, s3, s4) = (power(1), power(2), power(3), power(4));
    [
        s2 - d * d,
        s3 - 3.0 * d * s2 + 2.0 * d.powi(3),
        s4 - 4.0 * d * s3 + 6.0 * d * d * s2 - 3.0 * d.powi(4),
    ]
}

/// The smallest of the most frequent values.
fn mode(values: &[i64]) -> i64 {
    let mut counts = BTreeMap::new();
    for v in values {
        *counts.entry(*v).or_insert(0) += 1;
    }
    let most = counts.values().max().unwrap();
    *counts.iter().find(|(_, n)| *n == most).unwrap().0
}

fn floats(values: &Value) -> Vec<f64> {
    let values = values.as_array().unwrap();
    values.iter().map(|v| v.as_f64().unwrap()).collect()
}

/// Skewness and kurtosis against the moments of the stored integers
/// (V44) and lasR's within the size that V44 gives; the mode by counting.
fn check_shape(id: &str, metrics: &Value, name: &str, chunks: &[Vec<i64>], scale: f64) {
    let golden = Manifest::load().case(id).result();
    let golden = &golden[0]["summary"]["metrics"];
    let get = |function: &str| {
        let key = format!("{name}_{function}");
        (metrics.get(&key).map(floats), golden.get(&key).map(floats))
    };
    for (function, within) in [("skew", 0.0085), ("kurt", 0.017)] {
        let (Some(found), Some(lasr)) = get(function) else {
            continue;
        };
        assert_eq!(found.len(), chunks.len());
        for (c, values) in chunks.iter().enumerate() {
            let [m2, m3, m4] = central(values);
            let expected = if function == "skew" {
                m3 / m2.powf(1.5)
            } else {
                m4 / (m2 * m2)
            };
            let error = (found[c] - expected).abs() / expected.abs();
            assert!(
                error < 1e-6,
                "{id} {name}_{function} {c}: {} {expected}",
                found[c]
            );
            assert!(
                (found[c] - lasr[c]).abs() < within,
                "{id} {name}_{function} {c}"
            );
        }
    }
    let (Some(found), Some(lasr)) = get("mode") else {
        return;
    };
    for (c, values) in chunks.iter().enumerate() {
        let expected = mode(values);
        assert_eq!(
            found[c],
            f64::from((expected as f64 * scale) as f32),
            "{id} {c}"
        );
        // lasR's is one of the most frequent too.
        let times = |v: i64| values.iter().filter(|&&x| x == v).count();
        assert_eq!(
            times((lasr[c] / scale).round() as i64),
            times(expected),
            "{id} {c}"
        );
    }
}

#[test]
fn skewness_kurtosis_and_mode() {
    let id = "summarise_metrics_synthetic";
    let mut pipeline = Pipeline::load(id).unwrap();
    let results = pipeline.run();
    // DM-6: the attribute that is not there, once for three metrics and
    // three chunks.
    assert_eq!(pipeline.warned, ["Amplitude"]);
    let metrics = &results[0]["metrics"];
    let chunks = circles();
    let of = |field: fn(&(i64, i64, i64)) -> i64| -> Vec<Vec<i64>> {
        chunks
            .iter()
            .map(|c| c.iter().map(field).collect())
            .collect()
    };
    // V15: lasR holds the angles in 32 bits, and these differ in the last of
    // them.
    let golden = Manifest::load().case(id).result();
    for name in ["a_mean", "|a|_mean", "|ScanAngle|_max"] {
        let lasr = floats(&golden[0]["summary"]["metrics"][name]);
        for (found, lasr) in floats(&metrics[name]).iter().zip(lasr) {
            assert!((found / lasr - 1.0).abs() < 2e-7, "{name}: {found} {lasr}");
        }
    }
    check_shape(id, metrics, "z", &of(|p| p.0), 0.01);
    check_shape(id, metrics, "i", &of(|p| p.1), 1.0);
    check_shape(id, metrics, "u", &of(|p| p.2), 1.0);
}

/// The same on the 150 m chunks of `Topography.las`, and the count that V42
/// gives.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_deviating_fields() {
    let id = "summarise_all_metrics";
    let results = Pipeline::load(id).unwrap().run();
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    let cloud = read(data.join("lasr").join("Topography.las"));
    let [sx, sy, sz] = cloud.schema().coordinates();
    // Squares on multiples of 150 m, row by row from the north-west, a point
    // on a line belonging to the cell east or south of it (DM-29); none is.
    let mut cells: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for i in 0..cloud.len() {
        let (x, y) = (sx.coordinate(cloud.x()[i]), sy.coordinate(cloud.y()[i]));
        let key = (-((y / 150.0).floor() as i64), (x / 150.0).floor() as i64);
        cells.entry(key).or_default().push(i);
    }
    let of = |values: &dyn Fn(usize) -> i64| -> Vec<Vec<i64>> {
        cells
            .values()
            .map(|c| c.iter().map(|&i| values(i)).collect())
            .collect()
    };
    let metrics = &results[0]["metrics"];
    assert_eq!(sz.offset(), 0.0);
    let stored = of(&|i| i64::from(cloud.z()[i]));
    check_shape(id, metrics, "z", &stored, sz.scale());
    for (name, attribute) in [("i", "Intensity"), ("c", "Classification")] {
        let mut values = vec![0.0; cloud.len()];
        let at = cloud.schema().find(attribute).unwrap();
        cloud.read_f64(at, 0, &mut values).unwrap();
        check_shape(id, metrics, name, &of(&|i| values[i] as i64), 1.0);
    }

    let results = Pipeline::load("reader_keep_every_nth_query").unwrap().run();
    assert_eq!(results[0]["npoints"], 1_745);
    assert_eq!(results[0]["metrics"]["count"], serde_json::json!([1745.0]));
}

/// V157 and V158: infinities and values that are not numbers in an attribute
/// stored as `f32`, `t9_raw` of `extrabytes/all_types.las`. The numbers of
/// lasR are those of the same file run in the reference image.
#[test]
fn infinities_and_values_that_are_not_numbers_in_32_bits() {
    use lasrust_algo::{Mask, MetricSet, Sample, StageFilter};
    use lasrust_io::{Location, MemorySource};

    // Records of 136 bytes, `t9_raw` at byte 90 of each.
    let open = |values: &[f32]| -> PointCloud {
        let path = golden::path("tests/data/synthetic/extrabytes/all_types.las");
        let mut bytes = std::fs::read(path).unwrap();
        let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        for (i, v) in values.iter().enumerate() {
            let at = start + i * 136 + 90;
            bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        let location = Location::local("changed.las");
        let file = LasFile::open(Arc::new(MemorySource::new(location, bytes))).unwrap();
        let selected = file.select(&Selection::all());
        file.read(0..file.point_count(), &selected).unwrap()
    };
    let count = |cloud: &PointCloud, condition: &str| {
        let filter = StageFilter::parse(&[condition]).unwrap();
        filter.evaluate(cloud).count()
    };

    let cloud = open(&[f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY]);
    // lasR: 0, 0, 2 and 1.
    for (condition, expected) in [
        ("t9_raw == Inf", 2),
        ("t9_raw == -Inf", 1),
        ("t9_raw > 3.4e38", 2),
        ("t9_raw < -3.4e38", 1),
    ] {
        assert_eq!(count(&cloud, condition), expected, "{condition}");
    }
    // lasR: the largest and the smallest `f32`, and their sum.
    let set = MetricSet::parse(&["t9_raw_max", "t9_raw_min", "t9_raw_sum"]).unwrap();
    let found = set.evaluate(&cloud, &Mask::all(cloud.len()), &mut Sample::new());
    assert_eq!(found[..2], [Some(f32::INFINITY), Some(f32::NEG_INFINITY)]);
    assert!(found[2].unwrap().is_nan());
    // FX-12: neither is a number of JSON.
    for value in found {
        assert!(serde_json::json!(f64::from(value.unwrap())).is_null());
    }

    let (whole, cloud) = (open(&[]), open(&[f32::NAN; 10]));
    // With the ten points, and without a number in them: lasR keeps 54, 56
    // and 100 points of the second.
    for (condition, before, after) in [
        ("t9_raw > 122426.75", 50, 44),
        ("t9_raw < 122426.75", 50, 46),
        ("t9_raw != 0", 99, 90),
        ("t9_raw %out% 1 2", 100, 90),
        ("t9_raw %between% -1e30 1e30", 100, 90),
        ("t9_raw %outside% -1e30 1e30", 0, 0),
    ] {
        assert_eq!(count(&whole, condition), before, "{condition}");
        assert_eq!(count(&cloud, condition), after, "{condition}");
    }
}
