//! Every LAS fixture, synthetic and lasR's, against what PDAL 2.9.0 reads
//! from it in the reference image (`tests/golden/inputs`, written by
//! `tools/reference/run.sh inputs`): the count, the bounds, and the sums,
//! extremes and digests of every attribute of DM-2 and every typed
//! extra-bytes attribute of DM-3. lasR's reading of every point format,
//! including 4, 5, 9 and 10, which PDAL reads only through a copy relabelled
//! as DM-4 reads it, is compared in `cases` (`formats_write_las`).

use lasrust_core::column::Values;
use lasrust_core::schema::AttributeId;
use serde_json::Value;

use super::golden::{self, Digest};
use super::{bytes, open, read_all, try_open};

/// The digest of an attribute of `cloud` in the form `kind` of the
/// reference. PDAL reads class 12 of formats 0 to 5, "overlap" in LAS 1.4,
/// as class 0 with its `Overlap` flag set, which DM-2 does not: for those
/// formats `Classification` and `Overlap` are given as PDAL gives them.
fn digest(
    cloud: &lasrust_core::PointCloud,
    name: &str,
    kind: &str,
    legacy: bool,
) -> Option<Digest> {
    if legacy && (name == "Classification" || name == "Overlap") {
        let Ok(classes) = golden::attribute_values(cloud, "Classification")? else {
            return None;
        };
        let values: Vec<i64> = if name == "Overlap" {
            classes.iter().map(|&c| i64::from(c == 12)).collect()
        } else {
            classes
                .iter()
                .map(|&c| if c == 12 { 0 } else { c })
                .collect()
        };
        return Some(Digest::of_integers(&values));
    }
    if kind == "value" {
        return golden::attribute_floats(cloud, name).map(|v| Digest::of_floats(&v));
    }
    match golden::attribute_values(cloud, name)? {
        Ok(values) => Some(Digest::of_integers(&values)),
        Err(_) => None,
    }
}

fn numbers(v: &Value) -> Vec<f64> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

#[test]
fn every_fixture_gives_what_pdal_reads() {
    let manifest = golden::json(&golden::path("tests/golden/inputs/manifest.json"));
    let files = manifest["files"].as_array().unwrap();
    assert!(files.len() >= 60, "{} files", files.len());
    let mut problems = Vec::new();
    let mut attributes = 0;
    for file in files {
        let file = file.as_str().unwrap();
        let reference = golden::json(&golden::path(&format!("tests/golden/inputs/{file}")));
        let source = reference["source"].as_str().unwrap();
        if let Some(error) = reference["error"].as_str() {
            // PDAL refuses a header that counts more records than the file
            // holds, and so does IO-24.
            match try_open(source) {
                Err(e) => assert!(e.to_string().contains("the file holds"), "{source}: {e}"),
                Ok(_) => problems.push(format!("{source}: read, where PDAL says {error}")),
            }
            continue;
        }
        let las = open(source);
        let cloud = read_all(&las);
        let count = reference["count"].as_u64().unwrap();
        if cloud.len() as u64 != count || las.point_count() != count {
            problems.push(format!("{source}: {} points, PDAL {count}", cloud.len()));
            continue;
        }
        let bounds = golden::bounds(&cloud).map(Vec::from).unwrap_or_default();
        if bounds != numbers(&reference["bounds"]) {
            problems.push(format!("{source}: bounds {bounds:?}"));
        }
        let legacy = !las.header().point_format().read_as().is_extended();
        let expected = reference["attributes"].as_object().unwrap();
        for (name, summary) in expected {
            let kind = summary["kind"].as_str().unwrap();
            match digest(&cloud, name, kind, legacy) {
                Some(d) => problems.extend(d.differences(summary, &format!("{source} {name}"))),
                None => problems.push(format!("{source}: no attribute {name}")),
            }
            attributes += 1;
        }
        // What PDAL does not read: opaque bytes (types 0 and 11 and above,
        // bytes no descriptor covers), and attributes the records do not
        // hold, which read as 0 (lasR issue 117).
        for (i, attribute) in cloud.schema().attributes().iter().enumerate() {
            if expected.contains_key(attribute.name()) {
                continue;
            }
            let zero = match cloud.columns()[i].values() {
                Values::Bytes { .. } => true,
                _ => golden::attribute_floats(&cloud, attribute.name())
                    .is_some_and(|v| v.iter().all(|&x| x == 0.0)),
            };
            if !zero {
                problems.push(format!("{source}: {} not compared", attribute.name()));
            }
        }
        for flag in cloud.schema().flags() {
            if !expected.contains_key(flag.name()) {
                problems.push(format!("{source}: flag {} not compared", flag.name()));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(attributes > 1_000, "{attributes} attributes compared");
}

/// The counts and bounds of `MANIFEST.json`, which PDAL gave when the
/// fixtures were made, or lasR for the files PDAL does not read; where
/// IO-24 chooses another count than PDAL, the one it chooses.
#[test]
fn counts_and_bounds_of_the_manifest() {
    let manifest = golden::json(&golden::path("tests/data/synthetic/MANIFEST.json"));
    let (mut checked, mut refused) = (0, 0);
    for (name, facts) in manifest["files"].as_object().unwrap() {
        if !name.ends_with(".las") {
            continue;
        }
        let source = format!("synthetic/{name}");
        if facts["las_version"] == "1.5" {
            // Refused (IO-22, D14), whatever PDAL and lasR read.
            let e = try_open(&source).unwrap_err().to_string();
            assert!(e.contains("LAS 1.5 is not supported"), "{source}: {e}");
            refused += 1;
            continue;
        }
        let expected = match (&facts["pdal"]["count"], &facts["lasr_observed"]["points"]) {
            // IO-24: the legacy count, 100, matches the records the file
            // holds; PDAL reads the 64-bit count, 60 (lasR the legacy one).
            _ if name == "defects/counts_legacy_larger.las" => Some(100),
            (Value::Number(n), _) => n.as_u64(),
            // PDAL refuses the file: formats 4, 5, 9 and 10, and the
            // header that counts more records than are present, which lasR
            // reads.
            (_, Value::Number(n)) => n.as_u64(),
            _ => None,
        };
        let Some(expected) = expected else {
            // Refused by PDAL and lasR, and by IO-24.
            assert!(try_open(&source).is_err(), "{source}");
            continue;
        };
        let las = open(&source);
        assert_eq!(las.point_count(), expected, "{source}");
        let cloud = read_all(&las);
        let bounds = Vec::from(golden::bounds(&cloud).unwrap());
        // PDAL's bounds of the points it read, which `pdal info` prints with
        // 15 significant digits; else those of all the points the file
        // holds, exact, which are those read.
        match &facts["pdal"]["bounds"] {
            Value::Array(_) if expected == facts["pdal"]["count"].as_u64().unwrap() => {
                let pdal = numbers(&facts["pdal"]["bounds"]);
                for (a, b) in bounds.iter().zip(&pdal) {
                    assert!(
                        (a - b).abs() <= 1e-12 * b.abs().max(1.0),
                        "{source}: {bounds:?}"
                    );
                }
            }
            _ => {
                assert_eq!(expected, facts["point_count"].as_u64().unwrap(), "{source}");
                assert_eq!(bounds, numbers(&facts["bounds"]), "{source}");
            }
        }
        assert_eq!(
            las.header().scaling().map(|s| s.scale()).to_vec(),
            numbers(&facts["scale"])
        );
        assert_eq!(
            las.header().scaling().map(|s| s.offset()).to_vec(),
            numbers(&facts["offset"])
        );
        assert_eq!(
            las.header().point_format().id(),
            facts["point_format"].as_u64().unwrap() as u8
        );
        checked += 1;
    }
    // The 74 LAS files of the manifest but the two that IO-24 refuses and
    // the one of LAS 1.5.
    assert_eq!((checked, refused), (71, 1));
}

/// lasR's two fixtures of issue 320: an extra-bytes attribute of type 0, or
/// of the deprecated type 13, of 4 bytes before a float `Amplitude` of 42.5.
/// The 4 bytes are kept as opaque bytes, with their descriptor (DM-3, D26).
#[test]
fn lasr_issue_320_amplitude_and_opaque_bytes() {
    for (file, opaque, data_type) in [
        ("lasr/extra_byte_datatype0.las", "RawBytes", 0u8),
        ("lasr/extra_byte_deprecated.las", "DeprecatedTuple", 13),
    ] {
        let las = open(file);
        assert!(las.warnings().is_empty(), "{:?}", las.warnings());
        let cloud = read_all(&las);
        assert_eq!(cloud.len(), 10);
        let amplitude = cloud.schema().find("Amplitude").unwrap();
        let AttributeId::Column(a) = amplitude else {
            panic!("Amplitude is a column")
        };
        assert_eq!(cloud.columns()[a].get::<f32>(), Some(&[42.5f32; 10][..]));
        let AttributeId::Column(o) = cloud.schema().find(opaque).unwrap() else {
            panic!("{opaque} is a column")
        };
        let attribute = &cloud.schema().attributes()[o];
        let descriptor = attribute.descriptor().expect("its descriptor");
        assert_eq!(descriptor[2], data_type);
        // The bytes of every record after its 20 bytes of format 0.
        let data = bytes(file);
        let start = las.header().offset_to_point_data() as usize;
        let expected: Vec<u8> = (0..10)
            .flat_map(|i| data[start + 28 * i + 20..start + 28 * i + 24].to_vec())
            .collect();
        assert_eq!(cloud.columns()[o].as_bytes(), expected, "{file}");
    }
}

/// `extrabytes/all_types.las`: the opaque bytes of type 0, of the deprecated
/// type 24 and the 5 bytes no descriptor covers are the bytes of the
/// records, and typed attributes keep the stored values of the generator.
#[test]
fn opaque_extra_bytes_are_the_bytes_of_the_records() {
    let file = "synthetic/extrabytes/all_types.las";
    let las = open(file);
    let cloud = read_all(&las);
    let data = bytes(file);
    let start = las.header().offset_to_point_data() as usize;
    let len = usize::from(las.header().point_record_length());
    assert_eq!(len, 30 + 106);
    // Offsets among the extra bytes: 20 typed descriptors of 1 to 8 bytes
    // (twice 1+1+2+2+4+4+8+8+4+8 = 84), two i16 (4), one i32 (4), 3 bytes
    // of type 0 at 92, 6 of type 24 at 95, 5 uncovered at 101.
    for (name, at, width, described) in [
        ("t0_undocumented", 92, 3, true),
        ("t24_deprecated_i16x3", 95, 6, true),
        ("extrabytes_101", 101, 5, false),
    ] {
        let AttributeId::Column(i) = cloud.schema().find(name).unwrap() else {
            panic!("{name}")
        };
        assert_eq!(
            cloud.schema().attributes()[i].descriptor().is_some(),
            described,
            "{name}"
        );
        let expected: Vec<u8> = (0..100)
            .flat_map(|p| {
                let r = start + len * p + 30 + at;
                data[r..r + width].to_vec()
            })
            .collect();
        assert_eq!(cloud.columns()[i].as_bytes(), expected, "{name}");
    }
    // The manifest's raw values of points 0 to 2 of the 64-bit types, which
    // PDAL gives only as f64.
    let manifest = golden::json(&golden::path("tests/data/synthetic/MANIFEST.json"));
    let raw = &manifest["files"]["extrabytes/all_types.las"]["extra_bytes"]["raw_values_of_points_0_to_2"];
    for name in ["t7_raw", "t7_scaled"] {
        let AttributeId::Column(i) = cloud.schema().find(name).unwrap() else {
            panic!("{name}")
        };
        let values = cloud.columns()[i].get::<u64>().unwrap();
        let expected: Vec<u64> = raw[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(&values[..3], &expected[..], "{name}");
    }
    for name in ["t8_raw", "t8_scaled"] {
        let AttributeId::Column(i) = cloud.schema().find(name).unwrap() else {
            panic!("{name}")
        };
        let values = cloud.columns()[i].get::<i64>().unwrap();
        let expected: Vec<i64> = raw[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        assert_eq!(&values[..3], &expected[..], "{name}");
    }
}

/// The fields of the header of every fixture as PDAL reports them (`pdal
/// info --metadata`, in `tests/golden/inputs`): what CL-4 and IO-47 report
/// and a writer writes back (DM-8, D16).
#[test]
fn header_fields_are_those_pdal_reports() {
    use lasrust_core::cloud::GpsTimeType;
    let manifest = golden::json(&golden::path("tests/golden/inputs/manifest.json"));
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-13 * a.abs().max(1.0);
    let text = |field: &[u8; 32]| {
        let end = field.iter().position(|&b| b == 0).unwrap_or(32);
        String::from_utf8_lossy(&field[..end]).into_owned()
    };
    let mut checked = 0;
    for file in manifest["files"].as_array().unwrap() {
        let reference = golden::json(&golden::path(&format!(
            "tests/golden/inputs/{}",
            file.as_str().unwrap()
        )));
        let Some(expected) = reference["header"].as_object() else {
            continue;
        };
        let source = reference["source"].as_str().unwrap();
        let las = open(source);
        let h = las.header();
        // PDAL prints the 16 bytes in file order, grouped 4, 2, 2, 2 and 6.
        let guid: String = h
            .guid()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let dash = if [4, 6, 8, 10].contains(&i) { "-" } else { "" };
                format!("{dash}{b:02X}")
            })
            .collect();
        let (major, minor) = h.version();
        let integer = |key: &str| expected[key].as_u64().unwrap();
        let fields: Vec<(&str, bool)> = vec![
            (
                "file_source_id",
                integer("file_source_id") == u64::from(h.file_source_id()),
            ),
            ("guid", expected["guid"] == guid.as_str()),
            (
                "version",
                expected["version"] == format!("{major}.{minor}").as_str(),
            ),
            (
                "point_record_length",
                integer("point_record_length") == u64::from(h.point_record_length()),
            ),
            (
                "header_size",
                integer("header_size") == u64::from(h.header_size()),
            ),
            (
                "offset_to_point_data",
                integer("offset_to_point_data") == u64::from(h.offset_to_point_data()),
            ),
            (
                "creation_day",
                integer("creation_day") == u64::from(h.creation_day()),
            ),
            (
                "creation_year",
                integer("creation_year") == u64::from(h.creation_year()),
            ),
            (
                "system_identifier",
                expected["system_identifier"] == text(h.system_identifier()).as_str(),
            ),
            (
                "generating_software",
                expected["generating_software"] == text(h.generating_software()).as_str(),
            ),
            (
                "scale",
                numbers(&expected["scale"])
                    .iter()
                    .zip(h.scaling())
                    .all(|(&a, s)| close(a, s.scale())),
            ),
            (
                "offset",
                numbers(&expected["offset"])
                    .iter()
                    .zip(h.scaling())
                    .all(|(&a, s)| close(a, s.offset())),
            ),
            (
                "bounds",
                numbers(&expected["bounds"])
                    .iter()
                    .zip(h.bounds())
                    .all(|(&a, b)| close(a, b)),
            ),
        ];
        for (field, same) in fields {
            assert!(same, "{source}: {field} {:?}", expected.get(field));
        }
        if let Some(format) = expected.get("point_format") {
            assert_eq!(
                format.as_u64(),
                Some(u64::from(h.point_format().id())),
                "{source}"
            );
        }
        // PDAL gives no global encoding for LAS 1.0 and 1.1.
        if let Some(encoding) = expected.get("global_encoding") {
            let encoding = encoding.as_u64().unwrap();
            assert_eq!(encoding, u64::from(h.global_encoding()), "{source}");
            let gps = las.cloud_header().unwrap().gps_time_type;
            let adjusted = encoding & 1 == 1;
            assert_eq!(gps == GpsTimeType::AdjustedStandard, adjusted, "{source}");
        }
        checked += 1;
    }
    assert_eq!(checked, 77);
}
