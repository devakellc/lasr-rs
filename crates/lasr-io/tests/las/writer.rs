//! The LAS and LAZ writer (IO-23, IO-25 to IO-27, IO-31, DM-15) against what
//! it was given and what lasR wrote:
//!
//! - every LAS and LAZ fixture read, written as LAS and as LAZ, and read
//!   again: the same points, the same records but those IO-23 rebuilds or
//!   drops, and, from an uncompressed source without wave packets, the same
//!   bytes of point records;
//! - each corpus case of the plan's P1-4 row, at the level of the writer:
//!   given the schema, the CRS and the options that the stages of the case
//!   produce, the header, the records and the points it writes against the
//!   golden file, honouring the `deviations` of the case and nothing else,
//!   and what the specification asks for where they name a field.
//!
//! The rules of the writer one by one are in `writer_rules`, random schemas
//! and points in `writer_random`, and what the readers of COPC files and EPT
//! datasets give in `writer_sources`.

use std::io::Cursor;
use std::sync::Arc;

use lasr_core::attribute::{Attribute, Scaling, StorageType, canonical};
use lasr_core::cloud::{Header, PointCloud};
use lasr_core::column::Column;
use lasr_core::crs::{Crs, CrsSource, GEO_ASCII_PARAMS, GEOKEY_DIRECTORY, LASF_PROJECTION};
use lasr_core::flags::Flag;
use lasr_core::record::{Payload, Record};
use lasr_core::schema::Schema;
use lasr_io::las::{
    LasContent, LasFile, LasOptions, LasPlan, LasWriter, Piece, Selection, TimedSource,
};
use lasr_io::{Location, WarningKind};
use serde_json::Value;

use super::cases::extra_bytes;
use super::golden::{self, Case, Digest};
use super::{bytes, open, open_bytes, read_all, try_open};

/// LAS, chosen format and version.
pub(super) const LAS: LasOptions = LasOptions {
    version: None,
    pdrf: None,
    compressed: false,
};
/// LAZ, chosen format and version.
pub(super) const LAZ: LasOptions = LasOptions {
    version: None,
    pdrf: None,
    compressed: true,
};

/// What a stage of a by-file chunk gives the writer: points, their CRS, and
/// the header of their source.
pub(super) struct Input {
    pub(super) cloud: PointCloud,
    pub(super) crs: Option<Crs>,
    pub(super) header: Header,
    pub(super) file: LasFile,
}

impl Input {
    /// The attributes `selection` of a file.
    pub(super) fn of(file: LasFile, selection: &Selection) -> Self {
        let mut cloud = file
            .read(0..file.point_count(), &file.select(selection))
            .unwrap();
        let header = file.cloud_header().unwrap();
        *cloud.header_mut() = header.clone();
        Self {
            cloud,
            crs: file.crs().unwrap(),
            header,
            file,
        }
    }

    pub(super) fn plan(&self, options: &LasOptions) -> Result<LasPlan, lasr_io::Error> {
        LasPlan::new(
            options,
            &LasContent {
                location: &Location::Local("out.las".into()),
                schema: self.cloud.schema(),
                crs: self.crs.as_ref(),
                header: &self.header,
                source: Some(Arc::clone(self.file.source())),
                extended_source: self.file.header().point_format().is_extended(),
                single_source: true,
                timed_sources: &timed(&self.file),
                most_points: None,
                changed: &[],
            },
        )
    }

    /// The bytes of the file written, and the kinds of the warnings.
    pub(super) fn write(&self, options: &LasOptions) -> (Vec<u8>, Vec<WarningKind>) {
        let plan = self.plan(options).unwrap_or_else(|e| panic!("{e}"));
        let kinds = plan.warnings().iter().map(|w| w.kind.clone()).collect();
        (write(&plan, &self.cloud), kinds)
    }
}

/// A file as a source of GPS times, when its points have some.
pub(super) fn timed(file: &LasFile) -> Vec<TimedSource> {
    let encoding = file.cloud_header().unwrap().gps_encoding();
    let location = file.location().clone();
    Vec::from_iter(encoding.map(|encoding| TimedSource { location, encoding }))
}

/// A file of one cloud, written on this thread.
pub(super) fn write(plan: &LasPlan, cloud: &PointCloud) -> Vec<u8> {
    let mut writer = LasWriter::create(plan, Cursor::new(Vec::new())).unwrap();
    writer
        .write_cloud(Piece::default(), cloud)
        .unwrap_or_else(|e| panic!("{e}"));
    let (out, written) = writer
        .finish(cloud.len() as u64)
        .unwrap_or_else(|e| panic!("{e}"));
    let out = out.into_inner();
    assert_eq!(written.points, cloud.len() as u64);
    assert_eq!(written.bytes, out.len() as u64);
    out
}

/// A written file read again, without a warning but those of a GeoTIFF key
/// record that counts more keys than it holds, of key directories that disagree
/// and of a WKT too long to be parsed, all written as they were. Its counts by
/// return are those of its points.
pub(super) fn reopen(data: Vec<u8>) -> LasFile {
    let file = open_bytes("out.las", data).unwrap_or_else(|e| panic!("{e}"));
    file.units().unwrap_or_else(|e| panic!("{e}"));
    file.extended_records().unwrap();
    let kinds: Vec<_> = file.warnings().into_iter().map(|w| w.kind).collect();
    let copied = |k: &WarningKind| {
        matches!(
            k,
            WarningKind::GeoKeysTruncated { .. }
                | WarningKind::GeoKeysDiffer { .. }
                | WarningKind::WktNotParsed { .. }
                // An attribute written under its own name (D120).
                | WarningKind::ExtraBytesAliases { .. }
        )
    };
    assert!(kinds.iter().all(copied), "{kinds:?}");

    let mut by_return = [0u64; 16];
    for r in integers(&read_all(&file), "ReturnNumber") {
        by_return[r as usize] += 1;
    }
    let h = file.header();
    let extended = h.point_format().is_extended();
    let legacy: Vec<u64> = h.legacy_points_by_return().map(u64::from).to_vec();
    assert_eq!(legacy, if extended { &[0; 5] } else { &by_return[1..6] });
    let count = file.point_count();
    let legacy = u64::from(h.legacy_point_count());
    assert_eq!(legacy, if extended { 0 } else { count });
    if let Some(four) = h.las14() {
        assert_eq!(four.points_by_return(), by_return[1..]);
        assert_eq!(four.point_count(), count);
    }
    file
}

/// The LAS and LAZ files under `tests/data`, relative to it.
pub(super) fn fixtures() -> Vec<String> {
    fn walk(dir: &std::path::Path, base: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if path.extension().is_some_and(|e| e == "las" || e == "laz") {
                let relative = path.strip_prefix(base).unwrap();
                let parts: Vec<_> = relative.iter().map(|p| p.to_str().unwrap()).collect();
                out.push(parts.join("/"));
            }
        }
    }
    let base = golden::path("tests/data");
    let mut out = Vec::new();
    walk(&base, &base, &mut out);
    out.sort();
    out
}

/// Every record of a file, the extended ones after the others, their
/// payloads read.
pub(super) fn all_records(file: &LasFile) -> Vec<Record> {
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

fn is_projection(r: &Record) -> bool {
    r.user() == LASF_PROJECTION.as_bytes()
}

/// The records of a source that IO-23 passes through unchanged: all but
/// those rebuilt, LAStools' own, those of COPC, and the `liblas` copy of the
/// WKT beside a WKT record.
pub(super) fn passed_through(source: &[Record], wkt: bool) -> Vec<Record> {
    source
        .iter()
        .filter(|r| {
            !(is_projection(r)
                || r.is("LASF_Spec", 4)
                || r.user() == b"laszip encoded"
                || r.user() == b"copc"
                || r.user() == b"LAStools"
                || (wkt && r.user() == b"liblas"))
        })
        .cloned()
        .collect()
}

/// The raw point records of an uncompressed file.
fn raw_points(data: &[u8], file: &LasFile) -> Vec<u8> {
    let start = file.header().offset_to_point_data() as usize;
    let size = file.point_count() as usize * usize::from(file.record_length());
    data[start..start + size].to_vec()
}

#[test]
fn every_fixture_written_and_read_again() {
    let (mut files, mut refused, mut raw) = (0, 0, 0);
    for name in fixtures() {
        // LAS 1.5, a count larger than the file, a cut record.
        let Ok(file) = try_open(&name) else {
            refused += 1;
            continue;
        };
        let input = Input::of(file, &Selection::all());
        let source = &input.file;
        let format = source.header().point_format().read_as();
        let records = all_records(source);
        for options in [LAS, LAZ] {
            let what = format!("{name}, compressed {}", options.compressed);
            let (data, warnings) = input.write(&options);
            let both =
                name.ends_with("wkt_and_geotiff.las") || name.ends_with("wkt_evlr_and_geotiff.las");
            let expected: &[WarningKind] = if both {
                &[WarningKind::GeoKeysNotWritten]
            } else if name.ends_with("wkt_evlr_long.las") {
                &[WarningKind::LongWkt { length: 100_001 }]
            } else {
                &[]
            };
            assert_eq!(warnings, expected, "{what}");
            let written = reopen(data.clone());
            let h = written.header();
            assert_eq!(h.point_format(), format, "{what}");
            assert_eq!(written.is_compressed(), options.compressed);

            // The points: every column, every flag, the stored integers of
            // the coordinates and their scale and offset (DM-15).
            let again = read_all(&written);
            if name.ends_with("extrabytes_unbacked.las")
                || name.ends_with("malformed_extrabytes.las")
            {
                // The attribute that read as 0 has bytes now, so the bytes
                // after it that no descriptor covers start further on, which
                // their name says.
                assert_eq!(again.columns(), input.cloud.columns(), "{what}");
            } else {
                assert_eq!(again.schema(), input.cloud.schema(), "{what}");
                assert_eq!(again.columns(), input.cloud.columns(), "{what}");
            }
            assert_eq!(again.flags(), input.cloud.flags(), "{what}");

            // The header.
            let s = source.header();
            assert_eq!(h.guid(), s.guid(), "{what}");
            assert_eq!(h.file_source_id(), s.file_source_id(), "{what}");
            assert_eq!(h.creation_day(), s.creation_day(), "{what}");
            assert_eq!(h.creation_year(), s.creation_year(), "{what}");
            assert_eq!(h.global_encoding() & 1, s.global_encoding() & 1, "{what}");
            let bounds = golden::bounds(&input.cloud).unwrap_or_default();
            assert_eq!(h.bounds(), bounds, "{what}");
            assert_eq!(written.point_count(), input.cloud.len() as u64);

            // The records.
            let crs = written.crs().unwrap();
            let is_wkt = |c: &Option<Crs>| {
                c.as_ref()
                    .is_some_and(|c| matches!(c.source(), CrsSource::Wkt(_)))
            };
            let after = all_records(&written);
            assert_eq!(
                passed_through(&after, false),
                passed_through(&records, is_wkt(&crs)),
                "{what}"
            );
            // The CRS is what was read: the same WKT, the same key records.
            assert_eq!(crs, input.crs, "{what}");
            assert_eq!(
                after.iter().filter(|r| is_projection(r)).count(),
                match input.crs.as_ref().map(Crs::source) {
                    None => 0,
                    Some(CrsSource::Wkt(_)) => 1,
                    Some(CrsSource::GeoKeys(k)) => k.len(),
                    Some(other) => panic!("{other:?}"),
                },
                "{what}"
            );
            // The version, 1.4 with a WKT or extra-bytes attributes (V59,
            // D64), and the WKT bit with one and in formats 6 to 8 (D18,
            // D65).
            let described = after.iter().any(|r| r.is("LASF_Spec", 4));
            let four = format.is_extended() || is_wkt(&crs) || described;
            assert_eq!(h.version(), (1, if four { 4 } else { 2 }), "{what}");
            let bit = is_wkt(&crs) || format.is_extended();
            assert_eq!(h.global_encoding() >> 4, u16::from(bit), "{what}");
            let synthetic = |h: &lasr_io::las::LasHeader| h.global_encoding() & 0b1110;
            assert_eq!(synthetic(h), synthetic(s), "{what}");

            // Without wave packets, the bytes of the records of an
            // uncompressed source.
            let whole = source.header().point_format() == format
                && written.record_length() == source.record_length();
            if !options.compressed && !source.is_compressed() && whole {
                let a = raw_points(&data, &written);
                assert!(a == raw_points(&bytes(&name), source), "{what}");
                raw += 1;
            }
        }
        files += 1;
    }
    assert!(files >= 80, "{files} files");
    assert_eq!(refused, 4);
    assert!(raw >= 45, "{raw} files compared byte for byte");
}

/// The descriptors of every typed attribute are those lasR writes, and the
/// opaque ones those of the source (IO-23, D26).
#[test]
fn extra_bytes_descriptors_are_rebuilt_as_lasr_rebuilds_them() {
    let input = Input::of(
        open("synthetic/extrabytes/all_types.las"),
        &Selection::all(),
    );
    let ours = reopen(input.write(&LAS).0);
    let golden = golden::path("tests/golden/extrabytes_all_types_write/all_types.las");
    let lasr = open_bytes("lasr.las", std::fs::read(golden).unwrap()).unwrap();
    let descriptors = |file: &LasFile| -> Vec<Vec<u8>> {
        let r = file.records().iter().find(|r| r.is("LASF_Spec", 4));
        let payload = r.unwrap().payload.bytes().unwrap();
        payload
            .as_chunks::<192>()
            .0
            .iter()
            .map(|d| d.to_vec())
            .collect()
    };
    let is_typed = |d: &Vec<u8>| (1..=10).contains(&d[2]);
    let (ours, lasr, source) = (
        descriptors(&ours),
        descriptors(&lasr),
        descriptors(&input.file),
    );
    assert_eq!(ours.len(), source.len());
    let typed: Vec<_> = ours.iter().filter(|d| is_typed(d)).cloned().collect();
    assert_eq!(typed, lasr);
    for (a, b) in ours.iter().zip(&source).filter(|(a, _)| !is_typed(a)) {
        assert_eq!(a, b);
    }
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

/// The records of a file as `(user, id, extended)`.
fn names(file: &LasFile) -> Vec<(String, u16, bool)> {
    all_records(file)
        .iter()
        .map(|r| {
            let user = String::from_utf8(r.user().to_vec()).unwrap();
            (user, r.record_id, r.extended)
        })
        .collect()
}

/// The names of LAS records that are not extended.
fn vlrs(names: &[(&str, u16)]) -> Vec<(String, u16, bool)> {
    names
        .iter()
        .map(|(u, i)| ((*u).to_owned(), *i, false))
        .collect()
}

/// A written file against the golden file of a case: every field of the
/// header, every record, and every attribute, but what the deviations of the
/// case name. Returns the fields the deviations name.
fn compare(case: &Case, file: &str, data: &[u8], problems: &mut Vec<String>) {
    let summary = case.summary(file);
    let what = |field: &str| format!("{} {file} {field}", case.id);
    let ours = reopen(data.to_vec());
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
        let actual = header_field(&ours, key);
        if *expected != actual {
            problems.push(format!("{} {actual} where {expected}", what(key)));
        }
    }
    let software = ours.header().generating_software();
    let name = format!("lasr-rs {}", lasr_io::VERSION);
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
        let actual: Vec<String> = all_records(&ours)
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

    let points = &summary["points"];
    let cloud = read_all(&ours);
    if !case.skips_points(file) {
        assert_eq!(points["count"].as_u64(), Some(cloud.len() as u64));
        if !ours.is_compressed() {
            let raw = raw_points(data, &ours);
            let digest = golden::sha256::hex(&golden::sha256::sha256(&raw));
            if points["records_sha256"].as_str() != Some(&digest) {
                problems.push(what("records_sha256"));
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
        problems.extend(digest.differences(expected, &what(name)));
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

fn case(id: &str) -> Case {
    golden::Manifest::load().case(id)
}

/// Compares the file of `input` with the only output of a case, and gives it
/// back read again for what the deviations leave out.
fn check(id: &str, file: &str, input: &Input, options: &LasOptions) -> (LasFile, Vec<WarningKind>) {
    let (data, warnings) = input.write(options);
    let mut problems = Vec::new();
    compare(&case(id), file, &data, &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    (reopen(data), warnings)
}

/// `formats_write_las` and `formats_write_laz`, the 25 files of every
/// version and point format (V15, V29, V49, V95).
#[test]
fn formats_write_las_and_laz() {
    let mut problems = Vec::new();
    let mut count = 0;
    for (id, options) in [("formats_write_las", LAS), ("formats_write_laz", LAZ)] {
        let case = case(id);
        for file in &case.files {
            let Some(output) = file.strip_suffix(".json").filter(|f| f.contains("pdrf")) else {
                continue;
            };
            let source = output.replace(".laz", ".las");
            let input = Input::of(
                open(&format!("synthetic/formats/{source}")),
                &Selection::all(),
            );
            compare(&case, output, &input.write(&options).0, &mut problems);
            count += 1;
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert_eq!(count, 50);
}

/// Every attribute and flag of a file but some.
fn all_but(file: &LasFile, but: &[&str]) -> Selection {
    let schema = file.schema();
    let names = schema.attributes().iter().map(|a| a.name().to_owned());
    let flags = schema.flags().map(|f| f.name().to_owned());
    Selection::of(names.chain(flags).filter(|n| !but.contains(&n.as_str())))
}

/// A cloud with one more attribute, of these values.
fn with(cloud: &PointCloud, attribute: Attribute, column: Column) -> PointCloud {
    let mut schema = cloud.schema().clone();
    schema.push(attribute).unwrap();
    let mut columns = cloud.columns().to_vec();
    columns.push(column);
    let mut more = PointCloud::from_columns(schema, columns, cloud.flags().to_vec()).unwrap();
    *more.header_mut() = cloud.header().clone();
    more
}

/// `remove_rgb` (V15, V29, V49, V95): format 6 for a source of format 7.
#[test]
fn remove_rgb() {
    let file = open("synthetic/formats/las1.4_pdrf7.las");
    let selection = all_but(&file, &["R", "G", "B"]);
    let input = Input::of(file, &selection);
    let (_, warnings) = check("remove_rgb", "pdrf7_no_rgb.las", &input, &LAS);
    assert_eq!(warnings, []);
}

/// `add_rgb` (V25): format 3, and the GeoTIFF keys of the source alone.
#[test]
fn add_rgb() {
    let mut input = Input::of(open("lasr/Example.las"), &Selection::all());
    for a in [canonical::R, canonical::G, canonical::B] {
        let column = Column::zeros(a.storage(), input.cloud.len());
        input.cloud = with(&input.cloud, a, column);
    }
    let (ours, _) = check("add_rgb", "example_rgb.las", &input, &LAS);
    keys_of_example(&input, &ours);
}

/// The records of a file written from `Example.las` in formats 0 to 5: its
/// GeoTIFF key record, unchanged, and no WKT (V25, IO-26).
fn keys_of_example(input: &Input, ours: &LasFile) {
    let key = &input.file.records()[0];
    assert!(key.is(LASF_PROJECTION, GEOKEY_DIRECTORY));
    let projection: Vec<_> = ours.records().iter().filter(|r| is_projection(r)).collect();
    assert_eq!(projection, [key]);
    assert_eq!(ours.header().global_encoding(), 0);
}

/// `keep_attributes` (V25): format 0, everything removed written 0.
#[test]
fn keep_attributes() {
    let kept = Selection::of(["Intensity", "Classification"]);
    let input = Input::of(open("lasr/Example.las"), &kept);
    let (ours, warnings) = check("keep_attributes", "example_kept.las", &input, &LAS);
    keys_of_example(&input, &ours);
    assert_eq!(names(&ours), vlrs(&[(LASF_PROJECTION, GEOKEY_DIRECTORY)]));
    assert_eq!(warnings, []);
}

/// `write_las_version_pdrf` (V31): the WKT of the EPSG table for the code
/// of the keys, alone.
#[test]
fn write_las_version_pdrf() {
    let input = Input::of(open("lasr/Example.las"), &Selection::all());
    let options = LasOptions {
        version: Some(4),
        pdrf: Some(6),
        compressed: false,
    };
    let (ours, warnings) = check(
        "write_las_version_pdrf",
        "example_14_6.las",
        &input,
        &options,
    );
    assert_eq!(names(&ours), vlrs(&[(LASF_PROJECTION, 2112)]));
    let wkt = lasr_core::crs::epsg::lookup(26917).unwrap().wkt;
    assert_eq!(ours.crs().unwrap(), Some(Crs::from_wkt(wkt)));
    assert_eq!(warnings, []);
}

/// `remove_attribute_flag` (V17, V47, V29, V39, V15, V49): format 6 as its
/// source, that flag alone cleared.
#[test]
fn remove_attribute_flag() {
    let source = open("synthetic/formats/las1.4_pdrf6.las");
    let all = read_all(&source);
    let selection = all_but(&source, &["Withheld"]);
    let input = Input::of(source, &selection);
    let (ours, warnings) = check(
        "remove_attribute_flag",
        "pdrf6_no_withheld.las",
        &input,
        &LAS,
    );
    assert_eq!(warnings, []);
    assert_eq!(ours.header().version(), (1, 4));
    assert_eq!(ours.header().point_format().id(), 6);
    let again = read_all(&ours);
    assert_eq!(again.schema(), all.schema());
    assert_eq!(again.columns(), all.columns());
    let withheld = Flag::Withheld.mask();
    assert!(all.flags().iter().any(|f| f & withheld != 0));
    let cleared: Vec<u8> = all.flags().iter().map(|f| f & !withheld).collect();
    assert_eq!(again.flags(), cleared);
}

/// `write_las_version_only` (V48), which lasR fails: LAS 1.2 of format 1,
/// the attributes without a field left out with a warning, the CRS, a WKT
/// whose code is 26917, as GeoTIFF keys, and every other value of the source.
#[test]
fn write_las_version_only() {
    let input = Input::of(open("synthetic/pdrf6/dataset.las"), &Selection::all());
    let options = LasOptions {
        version: Some(2),
        ..LAS
    };
    let (data, warnings) = input.write(&options);
    assert_eq!(
        warnings,
        [WarningKind::AttributesNotWritten {
            attributes: vec!["ScannerChannel".into(), "Overlap".into()],
            format: 1
        }]
    );
    let ours = reopen(data);
    assert_eq!(ours.header().version(), (1, 2));
    assert_eq!(ours.header().point_format().id(), 1);
    assert_eq!(names(&ours), vlrs(&[(LASF_PROJECTION, GEOKEY_DIRECTORY)]));
    assert_eq!(
        words(&ours.records()[0]),
        [1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 26917]
    );
    assert_eq!(ours.crs().unwrap().unwrap().info().code, Some(26917));
    let cloud = read_all(&ours);
    for name in [
        "X",
        "Y",
        "Z",
        "Intensity",
        "ReturnNumber",
        "NumberOfReturns",
        "Classification",
        "UserData",
        "PointSourceID",
        "gpstime",
        "Withheld",
        "EdgeOfFlightline",
    ] {
        assert_eq!(
            golden::attribute_values(&cloud, name),
            golden::attribute_values(&input.cloud, name),
            "{name}"
        );
    }
    // The scan angles in whole degrees, computed on the integers.
    let degrees: Vec<i64> = integers(&input.cloud, "ScanAngle")
        .iter()
        .map(|&s| s.signum() * ((s.abs() * 6 + 500) / 1000))
        .collect();
    assert_eq!(integers(&cloud, "ScanAngle"), degrees);
}

fn integers(cloud: &PointCloud, name: &str) -> Vec<i64> {
    golden::attribute_values(cloud, name).unwrap().unwrap()
}

/// The 16-bit words of the payload of a record.
pub(super) fn words(r: &Record) -> Vec<u16> {
    let payload = r.payload.bytes().unwrap();
    payload
        .as_chunks()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect()
}

/// `add_attribute_types` (V25, V93): an attribute of each type, 7 where Z is
/// above 975; the extra-bytes record is lasR's to the byte.
#[test]
fn add_attribute_types() {
    let mut input = Input::of(open("lasr/Example.las"), &Selection::all());
    let z = golden::attribute_floats(&input.cloud, "Z").unwrap();
    let sevens: Vec<u8> = z.iter().map(|&z| if z > 975.0 { 7 } else { 0 }).collect();
    macro_rules! add {
        ($name:literal, $t:ty, $storage:ident) => {
            let attribute = Attribute::new(
                concat!("A", $name),
                StorageType::$storage,
                Scaling::IDENTITY,
                concat!("type ", $name),
            );
            let values: Vec<$t> = sevens.iter().map(|&v| <$t>::from(v)).collect();
            input.cloud = with(&input.cloud, attribute, values.into());
        };
    }
    add!("uchar", u8, U8);
    let chars: Vec<i8> = sevens.iter().map(|&v| v as i8).collect();
    let char = Attribute::new("Achar", StorageType::I8, Scaling::IDENTITY, "type char");
    input.cloud = with(&input.cloud, char, chars.into());
    add!("ushort", u16, U16);
    add!("short", i16, I16);
    add!("uint", u32, U32);
    add!("uint64", u64, U64);
    add!("int64", i64, I64);
    add!("double", f64, F64);
    let (ours, _) = check("add_attribute_types", "example_types.las", &input, &LAS);
    keys_of_example(&input, &ours);
    las14_of_extra_bytes(&ours);
    let summary = case("add_attribute_types").summary("example_types.las");
    let lasr = &summary["records"][1];
    assert_eq!(lasr["user_id"], "LASF_Spec");
    let record = ours
        .records()
        .iter()
        .find(|r| r.is("LASF_Spec", 4))
        .unwrap();
    let (_, _, length, sha) = golden::record_entry(record);
    assert_eq!(lasr["length"], length);
    assert_eq!(lasr["sha256"], sha);
}

/// `set_crs_epsg` (V25, V30): the code as GeoTIFF keys.
#[test]
fn set_crs_epsg() {
    let mut input = Input::of(open("lasr/nocrs.las"), &Selection::all());
    input.crs = Some(Crs::from_codes(Some(2949), None));
    let (ours, warnings) = check("set_crs_epsg", "example_2949.las", &input, &LAS);
    assert_eq!(names(&ours), vlrs(&[(LASF_PROJECTION, GEOKEY_DIRECTORY)]));
    assert_eq!(
        words(&ours.records()[0]),
        [1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 2949]
    );
    assert_eq!(ours.header().version(), (1, 2));
    assert_eq!(ours.header().global_encoding(), 0);
    assert_eq!(ours.crs().unwrap().unwrap().info().code, Some(2949));
    assert_eq!(warnings, []);
}

/// `crs_wkt_and_geotiff` and `crs_wkt_and_geotiff_pdrf6` (V52, V59, V49,
/// V15): the WKT record alone, with a warning, in LAS 1.4.
#[test]
fn crs_wkt_and_geotiff() {
    let input = Input::of(open("synthetic/crs/wkt_and_geotiff.las"), &Selection::all());
    let pdrf6 = LasOptions {
        pdrf: Some(6),
        ..LAS
    };
    for (id, file, options) in [
        ("crs_wkt_and_geotiff", "wkt_and_geotiff.las", LAS),
        ("crs_wkt_and_geotiff_pdrf6", "wkt_and_geotiff_6.las", pdrf6),
    ] {
        let (ours, warnings) = check(id, file, &input, &options);
        wkt_alone(&ours, 26917);
        assert_eq!(warnings, [WarningKind::GeoKeysNotWritten], "{id}");
        // The payload of the WKT record is lasR's.
        let summary = case(id).summary(file);
        let (_, _, length, sha) = golden::record_entry(&ours.records()[0]);
        assert_eq!(summary["records"][0]["length"], length);
        assert_eq!(summary["records"][0]["sha256"], sha);
    }
}

/// That a LAS 1.4 file holds one WKT record, of this code, and its bit.
fn wkt_alone(ours: &LasFile, code: u32) {
    assert_eq!(names(ours), vlrs(&[(LASF_PROJECTION, 2112)]));
    assert_eq!(ours.header().version(), (1, 4));
    assert_eq!(ours.header().global_encoding() & 0x10, 0x10);
    assert_eq!(ours.crs().unwrap().unwrap().info().code, Some(code));
}

/// `crs_wkt_empty_and_geotiff` (V64, V49, V15): the key records alone.
#[test]
fn crs_wkt_empty_and_geotiff() {
    let input = Input::of(
        open("synthetic/crs/wkt_empty_and_geotiff.las"),
        &Selection::all(),
    );
    let id = "crs_wkt_empty_and_geotiff";
    let (ours, warnings) = check(id, "wkt_empty_and_geotiff.las", &input, &LAS);
    let keys = [
        (LASF_PROJECTION, GEOKEY_DIRECTORY),
        (LASF_PROJECTION, GEO_ASCII_PARAMS),
    ];
    assert_eq!(names(&ours), vlrs(&keys));
    assert_eq!(ours.records(), &input.file.records()[1..]);
    assert_eq!(warnings, []);
}

/// `crs_wkt_evlr_and_geotiff` (V66, V59, V49, V15): the WKT of the extended
/// record, 26917, in an ordinary one, and not the keys of 32617.
#[test]
fn crs_wkt_evlr_and_geotiff() {
    let input = Input::of(
        open("synthetic/crs/wkt_evlr_and_geotiff.las"),
        &Selection::all(),
    );
    let id = "crs_wkt_evlr_and_geotiff";
    let (ours, warnings) = check(id, "wkt_evlr_and_geotiff.las", &input, &LAS);
    wkt_alone(&ours, 26917);
    assert_eq!(warnings, [WarningKind::GeoKeysNotWritten]);
}

/// `crs_wkt_evlr_long` (V53, V49, V15): a WKT of 100,001 bytes, of which lasR
/// writes the first 34,466 into an ordinary record, whole in an extended one.
#[test]
fn crs_wkt_evlr_long() {
    let input = Input::of(open("synthetic/crs/wkt_evlr_long.las"), &Selection::all());
    let (ours, warnings) = check("crs_wkt_evlr_long", "wkt_evlr_long.las", &input, &LAS);
    assert_eq!(warnings, [WarningKind::LongWkt { length: 100_001 }]);
    assert_eq!(names(&ours), [(LASF_PROJECTION.to_owned(), 2112, true)]);
    assert_eq!(ours.header().version(), (1, 4));
    assert_eq!(ours.header().global_encoding() & 0x10, 0x10);
    assert_eq!(all_records(&ours)[0].payload.len(), 100_002);
    assert_eq!(ours.crs().unwrap(), input.crs);
}

/// `extrabytes_all_types_write`, `extrabytes_datatype0_write` and
/// `extrabytes_deprecated_write` (V43, V93, D26): the opaque bytes and their
/// descriptors, which lasR drops, written back in their place.
#[test]
fn extrabytes_written_back() {
    for (id, source, output) in [
        (
            "extrabytes_all_types_write",
            "synthetic/extrabytes/all_types.las",
            "all_types.las",
        ),
        (
            "extrabytes_datatype0_write",
            "lasr/extra_byte_datatype0.las",
            "datatype0.las",
        ),
        (
            "extrabytes_deprecated_write",
            "lasr/extra_byte_deprecated.las",
            "deprecated.las",
        ),
    ] {
        let input = Input::of(open(source), &Selection::all());
        let (ours, warnings) = check(id, output, &input, &LAS);
        assert_eq!(warnings, [], "{id}");
        assert_eq!(ours.record_length(), input.file.record_length(), "{id}");
        assert_eq!(
            extra_bytes(&read_all(&ours)),
            extra_bytes(&input.cloud),
            "{id}"
        );
        assert_eq!(ours.header().guid(), input.file.header().guid(), "{id}");
        las14_of_extra_bytes(&ours);
    }
}

/// The header of a file of extra-bytes attributes as LAS 1.4 R15 has it: the
/// version and the size of its header, the points right after the records,
/// and both counts (D64, V93).
fn las14_of_extra_bytes(ours: &LasFile) {
    let h = ours.header();
    assert_eq!((h.version(), h.header_size()), ((1, 4), 375));
    let records: u64 = ours.records().iter().map(|r| 54 + r.payload.len()).sum();
    assert_eq!(u64::from(h.offset_to_point_data()), 375 + records);
    let four = h.las14().unwrap();
    assert_eq!(four.point_count(), ours.point_count());
    assert_eq!((four.start_of_first_evlr(), four.number_of_evlrs()), (0, 0));
    assert_eq!(h.start_of_waveform_data(), Some(0));
    let extended = h.point_format().is_extended();
    assert_eq!(h.global_encoding() & 0x10, if extended { 0x10 } else { 0 });
}

/// `write_las_extra_bytes` and `defect_malformed_extrabytes` (V93): every
/// record and point of lasR's file, in LAS 1.4.
#[test]
fn extra_bytes_of_lasrs_own_fixtures() {
    for (id, source, output) in [
        (
            "write_las_extra_bytes",
            "extra_byte.las",
            "extra_byte_copy.las",
        ),
        (
            "defect_malformed_extrabytes",
            "malformed_extrabytes.las",
            "malformed_copy.las",
        ),
    ] {
        let input = Input::of(open(&format!("lasr/{source}")), &Selection::all());
        let (ours, warnings) = check(id, output, &input, &LAS);
        assert_eq!(warnings, [], "{id}");
        las14_of_extra_bytes(&ours);
    }
}

/// A schema of these attributes after X, Y and Z in steps of a centimetre.
pub(super) fn schema(attributes: impl IntoIterator<Item = Attribute>, flags: &[Flag]) -> Schema {
    let s = Scaling::new(0.01, 0.0).unwrap();
    let mut schema = Schema::new(s, s, s);
    for a in attributes {
        schema.push(a).unwrap();
    }
    for &f in flags {
        schema.add_flag(f).unwrap();
    }
    schema
}

/// lasR's larger files, real data of many chunks, written and read again.
#[test]
#[ignore = "reads the data directory, LASR_RS_DATA (tools/data/fetch.py)"]
fn the_large_fixtures_written_and_read_again() {
    let data = std::env::var_os("LASR_RS_DATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| golden::path("data"));
    for name in [
        "Megaplot.las",
        "MixedConifer.las",
        "Topography.las",
        "bcts/bcts_1.laz",
        "bcts/bcts_3.laz",
    ] {
        let mut path = data.join("lasr");
        path.extend(name.split('/'));
        let source = lasr_io::LocalFile::open(path).unwrap_or_else(|e| panic!("{e}"));
        let file = LasFile::open(Arc::new(source)).unwrap();
        let input = Input::of(file, &Selection::all());
        for options in [LAS, LAZ] {
            let (data, warnings) = input.write(&options);
            assert_eq!(warnings, [], "{name}");
            let written = reopen(data);
            let again = read_all(&written);
            assert!(again.schema() == input.cloud.schema(), "{name}");
            assert!(again.columns() == input.cloud.columns(), "{name}");
            assert!(again.flags() == input.cloud.flags(), "{name}");
            assert_eq!(written.crs().unwrap(), input.crs, "{name}");
        }
    }
}
