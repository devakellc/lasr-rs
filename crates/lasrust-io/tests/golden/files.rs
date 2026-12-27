//! A written point cloud against the golden file of a case, for the tests of
//! the writer and of what an engine writes with it.
//!
//! A test target includes this file beside `golden` (`#[path]`), and needs
//! `lasrust-core`, `lasrust-io` and `serde_json`.

use lasrust_core::PointCloud;
use lasrust_core::attribute::canonical;
use lasrust_core::record::{Payload, Record};
use lasrust_io::las::{LasFile, Selection};
use serde_json::Value;

use super::golden::{self, Case, Digest};

/// Every record of a file, the extended ones after the others, their
/// payloads read.
pub fn all_records(file: &LasFile) -> Vec<Record> {
    let mut records = file.records().to_vec();
    records.extend_from_slice(file.extended_records().unwrap());
    for r in &mut records {
        if let Payload::Unread { offset, length } = r.payload {
            let bytes = file.source().read(offset..offset + length).unwrap();
            assert_eq!(bytes.len() as u64, length);
            r.payload = Payload::Bytes(bytes);
        }
    }
    records
}

/// The raw point records of an uncompressed file.
pub fn raw_points(data: &[u8], file: &LasFile) -> Vec<u8> {
    let start = file.header().offset_to_point_data() as usize;
    let size = file.point_count() as usize * usize::from(file.record_length());
    data[start..start + size].to_vec()
}

/// The extra bytes of each record, rebuilt from the columns of the
/// extra-bytes attributes in schema order: typed values little-endian,
/// opaque bytes as read.
pub fn extra_bytes(cloud: &PointCloud) -> Vec<Vec<u8>> {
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

/// The value of a header field as the golden summaries give it.
fn header_field(file: &LasFile, key: &str) -> Value {
    let h = file.header();
    let four = h.las14();
    match key {
        "version" => format!("{}.{}", h.version().0, h.version().1).into(),
        "file_source_id" => h.file_source_id().into(),
        "global_encoding" => h.global_encoding().into(),
        "guid" => golden::sha256::hex(&h.guid()).into(),
        "system_identifier" => {
            assert_eq!(h.system_identifier(), &[0; 32]);
            "".into()
        }
        "creation_day" => h.creation_day().into(),
        "creation_year" => h.creation_year().into(),
        "header_size" => h.header_size().into(),
        "offset_to_point_data" => h.offset_to_point_data().into(),
        "number_of_vlrs" => h.number_of_vlrs().into(),
        "point_format_byte" => h.point_format_byte().into(),
        "point_format" => h.point_format().id().into(),
        "compressed" => h.is_compressed().into(),
        "point_record_length" => h.point_record_length().into(),
        "legacy_point_count" => h.legacy_point_count().into(),
        "legacy_points_by_return" => h.legacy_points_by_return().to_vec().into(),
        "scale" => h.scaling().map(|s| s.scale()).to_vec().into(),
        "offset" => h.scaling().map(|s| s.offset()).to_vec().into(),
        "bounds" => h.bounds().to_vec().into(),
        "start_of_waveform_data" => h.start_of_waveform_data().into(),
        "start_of_first_evlr" => four.map(|f| f.start_of_first_evlr()).into(),
        "number_of_evlrs" => four.map(|f| f.number_of_evlrs()).into(),
        "point_count" => four.map(|f| f.point_count()).into(),
        "points_by_return" => four.map(|f| f.points_by_return().to_vec()).into(),
        other => panic!("{other} is not a field of a golden header"),
    }
}

/// A written file against the golden file of a case: every field of the
/// header, every record, and every attribute, but what the deviations of the
/// case name. `ours` is the file `data`, open.
pub fn compare(case: &Case, file: &str, data: &[u8], ours: &LasFile, problems: &mut Vec<String>) {
    compare_header(case, file, ours, problems);
    compare_points(case, file, data, ours, problems);
}

/// The header and the records alone.
pub fn compare_header(case: &Case, file: &str, ours: &LasFile, problems: &mut Vec<String>) {
    let summary = case.summary(file);
    let what = |field: &str| format!("{} {file} {field}", case.id);
    let extended = ours.header().point_format().is_extended();
    if extended && case.skips_header(file, "global_encoding") {
        // The WKT bit, which lasR leaves out without a CRS (D65, V95).
        assert_eq!(ours.header().global_encoding() & 0x10, 0x10, "{file}");
    }
    let h = summary["header"].as_object().unwrap();
    // The fields of LAS 1.4 are in the golden header of such a file only.
    for (key, expected) in h {
        if key == "generating_software" || case.skips_header(file, key) {
            continue;
        }
        let actual = header_field(ours, key);
        if *expected != actual {
            problems.push(format!("{} {actual} where {expected}", what(key)));
        }
    }
    let software = ours.header().generating_software();
    let name = format!("lasrust {}", lasrust_io::VERSION);
    assert!(software.starts_with(name.as_bytes()) && software[name.len()] == 0);

    if !case.skips_records(file) {
        // Names, order, lengths and payloads; not the descriptions, nor the
        // payload of the LASzip record, which names the encoder.
        let entry = |user: &str, id: u64, length: u64, sha: &str| {
            let sha = if user == "laszip encoded" { "" } else { sha };
            format!("{user} {id} {length} {sha}")
        };
        let expected: Vec<String> = summary["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                assert_eq!(r["kind"], "vlr");
                entry(
                    r["user_id"].as_str().unwrap(),
                    r["record_id"].as_u64().unwrap(),
                    r["length"].as_u64().unwrap(),
                    r["sha256"].as_str().unwrap(),
                )
            })
            .collect();
        let actual: Vec<String> = all_records(ours)
            .iter()
            .map(|r| {
                let (user, _, length, sha) = golden::record_entry(r);
                entry(&user, u64::from(r.record_id), length, &sha)
            })
            .collect();
        if expected != actual {
            problems.push(format!("{} {actual:?} where {expected:?}", what("records")));
        }
    }
}

/// The points alone.
fn compare_points(
    case: &Case,
    file: &str,
    data: &[u8],
    ours: &LasFile,
    problems: &mut Vec<String>,
) {
    let summary = case.summary(file);
    let what = |field: &str| format!("{} {file} {field}", case.id);
    let points = &summary["points"];
    let all = ours.select(&Selection::all());
    let cloud = ours.read(0..ours.point_count(), &all);
    let cloud = cloud.unwrap_or_else(|e| panic!("{e}"));
    if !case.skips_points(file) {
        assert_eq!(points["count"].as_u64(), Some(cloud.len() as u64));
        if !ours.is_compressed() {
            let mut raw = raw_points(data, ours);
            let mut key = "records_sha256";
            if case.skips_order(file) {
                let length = raw.len() / cloud.len().max(1);
                let mut records: Vec<&[u8]> = raw.chunks_exact(length.max(1)).collect();
                records.sort_unstable();
                raw = records.concat();
                key = "records_sha256_sorted";
            }
            let digest = golden::sha256::hex(&golden::sha256::sha256(&raw));
            if points[key].as_str() != Some(&digest) {
                problems.push(what(key));
            }
        }
    }
    for (name, expected) in points["attributes"].as_object().unwrap() {
        if case.skips_attribute(file, name) {
            continue;
        }
        let digest = match golden::attribute_values(&cloud, name) {
            Some(Ok(values)) => Digest::of_integers(&values),
            Some(Err(values)) => Digest::of_floats(&values),
            None => {
                problems.push(format!("{}: absent", what(name)));
                continue;
            }
        };
        let mut differences = digest.differences(expected, &what(name));
        if case.skips_order(file) {
            differences.retain(|d| !d.ends_with(": sha256 differs"));
        }
        problems.extend(differences);
    }
    if !case.skips_extra_bytes(file) {
        let records = extra_bytes(&cloud);
        let flat: Vec<u8> = records.iter().flatten().copied().collect();
        let per_record = records.first().map_or(0, Vec::len) as u64;
        if points["extra_bytes_per_record"].as_u64() != Some(per_record) {
            problems.push(format!("{} {per_record}", what("extra_bytes_per_record")));
        }
        let digest = golden::sha256::hex(&golden::sha256::sha256(&flat));
        if per_record > 0 && points["extra_bytes_sha256"].as_str() != Some(&digest) {
            problems.push(what("extra_bytes_sha256"));
        }
    }
}

/// The canonical attributes of DM-2: what is not one of them in a schema
/// read from a LAS file comes from its extra bytes.
pub fn is_canonical(name: &str) -> bool {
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
