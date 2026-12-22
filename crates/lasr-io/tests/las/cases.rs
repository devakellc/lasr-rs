//! The corpus cases of the plan's P1-2 row, at the level of the reader: what
//! the reader gives for each case's inputs against the case's golden files,
//! honouring its `deviations` entries and nothing else.
//!
//! - `summarise`: `npoints`, `nsingle`, `nwithheld`, `nsynthetic`, the
//!   counts per return and per class, the metrics of the case that are a
//!   count, a minimum or a maximum per chunk (one chunk per file here), and
//!   the CRS as ST-3 reports it (`epsg`, and whether `wkt` is empty). Areas,
//!   densities and histograms are the engine's (P2a).
//! - Each point cloud lasR wrote from one input: the count, the bounds and
//!   every attribute's sums and digests in file order, the extra bytes, the
//!   header fields lasR copies from its source (scales, offsets, creation
//!   date, GUID, file source ID, GPS time type, point format read as DM-4
//!   says), and the records it passes through, byte for byte.
//! - Each raster: the codes of its GeoTIFF keys, which IO-56 writes from the
//!   CRS (DM-36) of the input.
//!
//! A case tagged V20 reads LAS 1.5 files, which lasR reads and the reader
//! refuses with the message of IO-22. The cases of the LAZ files whose
//! counts disagree wait for the LAZ reader of work package P1-3.

use lasr_core::attribute::canonical;
use lasr_core::cloud::PointCloud;
use lasr_core::crs::{Crs, LASF_PROJECTION};
use lasr_core::flags::Flag;
use lasr_io::las::LasFile;
use serde_json::Value;

use super::golden::{self, Case, Digest};
use super::{open, read_all, try_open};

/// The cases of the P1-2 row: `summarise_formats`, `formats_write_las`,
/// `summarise_las15`, the extra-bytes cases, and every `defect_*` and
/// `crs_*` case.
fn cases() -> Vec<String> {
    let mut ids: Vec<String> = golden::Manifest::load()
        .cases()
        .into_iter()
        .filter(|id| {
            id.starts_with("defect_")
                || id.starts_with("crs_")
                || id.starts_with("extrabytes_")
                || id == "summarise_formats"
                || id == "formats_write_las"
                || id == "summarise_las15"
        })
        .collect();
    // lasR's own fixtures, read by these cases.
    ids.extend(["summarise_example_las", "write_las_extra_bytes"].map(String::from));
    ids.sort();
    ids
}

/// The inputs of a case: the files of its `build_catalog` stage, under
/// `tests/data`.
fn inputs(id: &str) -> Vec<String> {
    let pipeline = golden::json(&golden::path(&format!("tests/corpus/{id}.json")));
    let stages = pipeline["pipeline"].as_array().unwrap();
    let catalog = stages
        .iter()
        .find(|s| s["algoname"] == "build_catalog")
        .unwrap();
    catalog["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            f.as_str()
                .unwrap()
                .strip_prefix("@TESTDATA@/")
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// The stages of a case of an algoname.
fn stages(id: &str, algoname: &str) -> Vec<Value> {
    let pipeline = golden::json(&golden::path(&format!("tests/corpus/{id}.json")));
    pipeline["pipeline"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["algoname"] == algoname)
        .cloned()
        .collect()
}

/// An input, opened and read whole.
struct Input {
    name: String,
    file: LasFile,
    cloud: PointCloud,
    crs: Option<Crs>,
}

fn read(relative: &str) -> Input {
    let file = open(relative);
    let cloud = read_all(&file);
    let crs = file.crs().unwrap();
    Input {
        name: relative.rsplit('/').next().unwrap().to_owned(),
        file,
        cloud,
        crs,
    }
}

fn integers(cloud: &PointCloud, name: &str) -> Vec<i64> {
    match golden::attribute_values(cloud, name) {
        Some(Ok(v)) => v,
        _ => panic!("{name} is not an integer attribute"),
    }
}

/// `[[key, count], ...]` in increasing order of key.
fn counts_by(values: impl Iterator<Item = i64>) -> Value {
    let mut map = std::collections::BTreeMap::new();
    for v in values {
        *map.entry(v).or_insert(0u64) += 1;
    }
    Value::Array(
        map.into_iter()
            .map(|(k, n)| Value::Array(vec![k.into(), n.into()]))
            .collect(),
    )
}

/// The attribute a metric name of ST-3 reads: lasR's one-letter aliases
/// (appendix A) or the exact name.
fn metric_attribute(name: &str) -> &str {
    match name {
        "x" => "X",
        "y" => "Y",
        "z" => "Z",
        "i" => "Intensity",
        "r" => "ReturnNumber",
        "n" => "NumberOfReturns",
        "c" => "Classification",
        "t" => "gpstime",
        "u" => "UserData",
        "p" => "PointSourceID",
        "a" => "ScanAngle",
        other => other,
    }
}

/// The value of a metric of one chunk, as `f32` as lasR gives it: `count`,
/// or the minimum or maximum of an attribute's values.
fn metric(cloud: &PointCloud, metric: &str) -> Option<f32> {
    if metric == "count" {
        return Some(cloud.len() as f32);
    }
    let (attribute, function) = metric.rsplit_once('_')?;
    // An attribute the schema does not have reads as 0 (DM-6): the GPS time
    // of formats 0 and 2.
    let values = golden::attribute_floats(cloud, metric_attribute(attribute))
        .unwrap_or_else(|| vec![0.0; cloud.len()]);
    let pick = match function {
        "max" => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        "min" => values.iter().copied().fold(f64::INFINITY, f64::min),
        _ => return None,
    };
    Some(pick as f32)
}

/// What `summarise` reports of the points, against `result.json`.
fn compare_summary(case: &Case, inputs: &[Input], problems: &mut Vec<String>) {
    let result = case.result();
    let Some(summary) = result[0].get("summary") else {
        return;
    };
    let mut check = |pointer: &str, actual: Value| {
        if case.skips_pointer(pointer) {
            return;
        }
        let expected = result.pointer(pointer).cloned().unwrap_or(Value::Null);
        if expected != actual {
            problems.push(format!("{}: {pointer} {actual} where {expected}", case.id));
        }
    };
    let all = |name: &str| -> Vec<i64> {
        inputs
            .iter()
            .flat_map(|i| integers(&i.cloud, name))
            .collect()
    };
    let flag = |flag: Flag| -> u64 {
        inputs
            .iter()
            .flat_map(|i| golden::flag_values(&i.cloud, flag))
            .filter(|&v| v == 1)
            .count() as u64
    };
    let npoints: u64 = inputs.iter().map(|i| i.cloud.len() as u64).sum();
    check("/0/summary/npoints", npoints.into());
    let single = all("NumberOfReturns").iter().filter(|&&n| n == 1).count() as u64;
    check("/0/summary/nsingle", single.into());
    check("/0/summary/nwithheld", flag(Flag::Withheld).into());
    check("/0/summary/nsynthetic", flag(Flag::Synthetic).into());
    check(
        "/0/summary/npoints_per_return",
        counts_by(all("ReturnNumber").into_iter()),
    );
    check(
        "/0/summary/npoints_per_class",
        counts_by(all("Classification").into_iter()),
    );
    // The CRS of the first input (DM-39): the code ST-3 reports, and
    // whether a WKT is known.
    let crs = inputs[0].crs.as_ref();
    let code = crs.and_then(|c| c.info().code).unwrap_or(0);
    check("/0/summary/crs/epsg", code.into());
    if !case.skips_pointer("/0/summary/crs/wkt") {
        let empty = crs.and_then(Crs::wkt).is_none_or(<[u8]>::is_empty);
        let expected = summary["crs"]["wkt"].as_str().unwrap().is_empty();
        if empty != expected {
            problems.push(format!("{}: WKT empty {empty} where {expected}", case.id));
        }
    }
    if let Some(metrics) = summary["metrics"].as_object() {
        for (name, values) in metrics {
            let pointer = format!("/0/summary/metrics/{name}");
            if case.skips_pointer(&pointer) {
                continue;
            }
            let expected: Vec<f32> = values
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            let actual: Vec<f32> = inputs
                .iter()
                .map(|i| metric(&i.cloud, name).unwrap_or(f32::NAN))
                .collect();
            if expected != actual {
                problems.push(format!(
                    "{}: {pointer} {actual:?} where {expected:?}",
                    case.id
                ));
            }
        }
    }
}

/// The canonical attributes of DM-2: what is not one of them in a schema
/// read from a LAS file comes from its extra bytes.
pub(super) fn is_canonical(name: &str) -> bool {
    use canonical::*;
    [X, Y, Z].contains(&name)
        || [
            INTENSITY,
            RETURN_NUMBER,
            NUMBER_OF_RETURNS,
            CLASSIFICATION,
            USER_DATA,
            SCAN_ANGLE,
            POINT_SOURCE_ID,
            GPS_TIME,
            SCANNER_CHANNEL,
            R,
            G,
            B,
            NIR,
        ]
        .iter()
        .any(|a| a.name() == name)
}

/// The extra bytes of each record, rebuilt from the columns of the
/// extra-bytes attributes in schema order: typed values little-endian,
/// opaque bytes as read.
pub(super) fn extra_bytes(cloud: &PointCloud) -> Vec<Vec<u8>> {
    let mut records = vec![Vec::new(); cloud.len()];
    for (i, attribute) in cloud.schema().attributes().iter().enumerate() {
        if is_canonical(attribute.name()) {
            continue;
        }
        let column = &cloud.columns()[i];
        let width = attribute.storage().size();
        let bytes = column.as_bytes();
        for (p, record) in records.iter_mut().enumerate() {
            record.extend_from_slice(&bytes[p * width..(p + 1) * width]);
        }
    }
    records
}

/// A point cloud lasR wrote from `input`, against its summary.
fn compare_output(case: &Case, file: &str, input: &Input, problems: &mut Vec<String>) {
    let summary = case.summary(file);
    let what = |field: &str| format!("{} {file} {field}", case.id);
    let cloud = &input.cloud;
    let points = &summary["points"];
    // A file written in another point format than the input is read as
    // (`write_las` with `pdrf`) holds values the writer converted, which
    // the writer's tests compare (P1-4); its header and records are still
    // the reader's.
    let converted = summary["header"]["point_format"].as_u64()
        != Some(u64::from(input.file.header().point_format().read_as().id()));
    if !case.skips_points(file) && !converted {
        if points["count"].as_u64() != Some(cloud.len() as u64) {
            problems.push(format!("{} {} points", what("count"), cloud.len()));
        }
        let bounds = golden::bounds(cloud).map(Vec::from);
        let expected: Option<Vec<f64>> = points["bounds"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect());
        if bounds != expected {
            problems.push(format!("{} {bounds:?}", what("bounds")));
        }
    }
    for (name, expected) in points["attributes"].as_object().unwrap() {
        if converted || case.skips_attribute(file, name) {
            continue;
        }
        let digest = match golden::attribute_values(cloud, name) {
            Some(Ok(values)) => Digest::of_integers(&values),
            Some(Err(values)) => Digest::of_floats(&values),
            None => {
                problems.push(format!("{}: absent", what(name)));
                continue;
            }
        };
        problems.extend(digest.differences(expected, &what(name)));
    }
    if !converted && !case.skips_extra_bytes(file) {
        let records = extra_bytes(cloud);
        let per_record = records.first().map_or(0, Vec::len) as u64;
        if points["extra_bytes_per_record"].as_u64() != Some(per_record) {
            problems.push(format!("{} {per_record}", what("extra_bytes_per_record")));
        }
        if per_record > 0 {
            let flat: Vec<u8> = records.iter().flatten().copied().collect();
            let mut sorted = records.clone();
            sorted.sort();
            let flat_sorted: Vec<u8> = sorted.iter().flatten().copied().collect();
            for (key, bytes) in [
                ("extra_bytes_sha256", flat),
                ("extra_bytes_sha256_sorted", flat_sorted),
            ] {
                let digest = golden::sha256::hex(&golden::sha256::sha256(&bytes));
                if points[key].as_str() != Some(digest.as_str()) {
                    problems.push(format!("{} differs", what(key)));
                }
            }
        }
    }
    // The header fields lasR copies from its source.
    let header = &summary["header"];
    let h = input.file.header();
    let mut check = |key: &str, actual: Value| {
        if !case.skips_header(file, key) && header[key] != actual {
            problems.push(format!("{} {actual} where {}", what(key), header[key]));
        }
    };
    check(
        "scale",
        h.scaling().map(|s| s.scale()).iter().copied().collect(),
    );
    check(
        "offset",
        h.scaling().map(|s| s.offset()).iter().copied().collect(),
    );
    check("creation_day", h.creation_day().into());
    check("creation_year", h.creation_year().into());
    check("file_source_id", h.file_source_id().into());
    check("guid", golden::sha256::hex(&h.guid()).into());
    if !converted {
        check("point_format", h.point_format().read_as().id().into());
    }
    if let Some(bounds) = golden::bounds(cloud) {
        check("bounds", bounds.iter().copied().collect());
    }
    if !case.skips_header(file, "global_encoding") {
        let gps = header["global_encoding"].as_u64().unwrap() & 1;
        if gps != u64::from(h.global_encoding() & 1) {
            problems.push(format!("{} GPS time type", what("global_encoding")));
        }
    }
    // The records lasR passes through from its source, byte for byte: all
    // but those it rebuilds (projection, extra bytes).
    if !case.skips_records(file) {
        let mut source: Vec<_> = input.file.records().to_vec();
        source.extend_from_slice(input.file.extended_records().unwrap());
        for record in summary["records"].as_array().unwrap() {
            let user = record["user_id"].as_str().unwrap();
            let id = record["record_id"].as_u64().unwrap() as u16;
            if user == LASF_PROJECTION || (user == "LASF_Spec" && id == 4) {
                continue;
            }
            let found = source.iter().filter(|r| r.is(user, id)).any(|r| {
                let (_, _, length, sha) = golden::record_entry(r);
                Some(length) == record["length"].as_u64()
                    && Some(sha.as_str()) == record["sha256"].as_str()
            });
            if !found {
                problems.push(format!("{} {user} {id} not read", what("records")));
            }
        }
    }
}

/// The codes of the GeoTIFF keys of a raster lasR wrote from `input`
/// (IO-56: the horizontal and vertical codes of the CRS, DM-36).
fn compare_raster(case: &Case, file: &str, input: &Input, problems: &mut Vec<String>) {
    let header = case.summary(file);
    let info = input
        .crs
        .as_ref()
        .map(|c| c.info().clone())
        .unwrap_or_default();
    let horizontal = info.horizontal.or(info.code);
    for (key, actual) in [
        ("crs.horizontal_epsg", horizontal),
        ("crs.vertical_epsg", info.vertical),
    ] {
        if case.skips_header(file, key) {
            continue;
        }
        let field = key.strip_prefix("crs.").unwrap();
        let expected = header["crs"][field].as_u64().map(|c| c as u32);
        if expected != actual {
            problems.push(format!(
                "{} {file} {key}: {actual:?} where {expected:?}",
                case.id
            ));
        }
    }
}

#[test]
fn corpus_cases_at_the_level_of_the_reader() {
    let manifest = golden::Manifest::load();
    let mut problems = Vec::new();
    let mut outputs = 0;
    let ids = cases();
    assert!(ids.len() >= 36, "{} cases", ids.len());
    let mut waiting = Vec::new();
    for id in &ids {
        let case = manifest.case(id);
        let names = inputs(id);
        // LAS 1.5: every input refused, whatever lasR read (D14).
        if case
            .deviations
            .iter()
            .any(|d| d.ids.iter().any(|i| i == "V20"))
        {
            for name in &names {
                let e = try_open(name).unwrap_err().to_string();
                if !e.contains("LAS 1.5 is not supported (lasr-rs reads LAS 1.0 to 1.4)") {
                    problems.push(format!("{id}: {name}: {e}"));
                }
            }
            continue;
        }
        // The points of a LAZ file are read by work package P1-3.
        if names.iter().any(|n| n.ends_with(".laz")) {
            waiting.push(id.as_str());
            continue;
        }
        // The reader is compared where no stage filters the points.
        for stage in stages(id, "reader").iter().chain(&stages(id, "summarise")) {
            assert!(
                stage["filter"]
                    .as_array()
                    .is_none_or(|f| f.iter().all(|c| c.as_str() == Some(""))),
                "{id} filters"
            );
        }
        let inputs: Vec<Input> = names.iter().map(|n| read(n)).collect();
        compare_summary(&case, &inputs, &mut problems);
        for file in &case.files {
            let Some(output) = file
                .strip_suffix(".json")
                .filter(|o| [".las", ".laz", ".tif"].iter().any(|e| o.ends_with(e)))
            else {
                continue;
            };
            // The input an output was written from: the only one, or the one
            // of the same name (`*.las` templates).
            let input = if inputs.len() == 1 {
                &inputs[0]
            } else {
                match inputs.iter().find(|i| i.name == output) {
                    Some(input) => input,
                    None => panic!("{id}: no input for {output}"),
                }
            };
            if output.ends_with(".las") || output.ends_with(".laz") {
                compare_output(&case, output, input, &mut problems);
                outputs += 1;
            } else if output.ends_with(".tif") {
                compare_raster(&case, output, input, &mut problems);
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(outputs >= 40, "{outputs} point clouds compared");
    assert_eq!(
        waiting,
        [
            "defect_counts_legacy_larger_laz",
            "defect_counts_legacy_smaller_laz"
        ]
    );
}
