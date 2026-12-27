//! Files that the writer wrote, read by other programs: lasR, PDAL, and
//! LAStools' `laszip` and `lasinfo` (IO-31, plan P1-4).
//!
//! `tests/golden/written` holds them, small, with what those programs read
//! from each in the reference image (`tools/reference/run.sh written`,
//! `written.py`). Here the writer writes them again: they are the same
//! bytes, and what the programs read is what the files were made from. LAZ
//! files have chunks of variable size, of 1, 60 and 39 points in every point
//! format that is written, and of 50,000, 5 and 10,001 in formats 1, 3, 6 and
//! 7.
//!
//! When the bytes change for a good reason (another version of `laz`), write
//! them again and have them read again:
//!
//! ```sh
//! cargo test -p lasrust-io --test las -- --ignored write_the_written_files
//! tools/reference/run.sh written
//! ```

use std::collections::HashMap;
use std::io::Cursor;
use std::num::NonZeroU16;
use std::ops::Range;

use lasrust_core::attribute::{Attribute, Scaling, StorageType};
use lasrust_core::cloud::{GpsTimeType, Header, PointCloud};
use lasrust_core::column::Column;
use lasrust_core::crs::{Crs, epsg};
use lasrust_core::flags::Flag;
use lasrust_core::record::Record;
use lasrust_io::Location;
use lasrust_io::las::{LasContent, LasOptions, LasPlan, LasWriter, Piece, Selection};
use serde_json::Value;

use super::cases::{extra_bytes, is_canonical};
use super::golden::{self, Digest};
use super::writer::{Input, LAS, LAZ, reopen, schema};
use super::{open, read_all};

/// The points `range` of a cloud, as a cloud of its own.
fn part(cloud: &PointCloud, range: Range<usize>) -> PointCloud {
    use lasrust_core::column::Values;
    let columns = cloud.columns().iter().map(|c| -> Column {
        let r = range.clone();
        match c.values() {
            Values::U8(v) => v[r].to_vec().into(),
            Values::I8(v) => v[r].to_vec().into(),
            Values::U16(v) => v[r].to_vec().into(),
            Values::I16(v) => v[r].to_vec().into(),
            Values::U32(v) => v[r].to_vec().into(),
            Values::I32(v) => v[r].to_vec().into(),
            Values::U64(v) => v[r].to_vec().into(),
            Values::I64(v) => v[r].to_vec().into(),
            Values::F32(v) => v[r].to_vec().into(),
            Values::F64(v) => v[r].to_vec().into(),
            Values::Bytes { width, data } => {
                let w = usize::from(width.get());
                Column::from_bytes(width, data[r.start * w..r.end * w].to_vec()).unwrap()
            }
        }
    });
    let columns = columns.collect();
    let flags = cloud.flags()[range.clone()].to_vec();
    let mut part = PointCloud::from_columns(cloud.schema().clone(), columns, flags).unwrap();
    *part.header_mut() = cloud.header().clone();
    part
}

/// A cloud written in pieces of these numbers of points, each compressed on
/// its own (IO-31).
fn pieces(plan: &LasPlan, cloud: &PointCloud, sizes: &[usize]) -> Vec<u8> {
    let mut writer = LasWriter::create(plan, Cursor::new(Vec::new())).unwrap();
    let mut at = 0;
    for (i, n) in sizes.iter().enumerate() {
        let piece = Piece::new(0, i as u64);
        writer.write_cloud(piece, &part(cloud, at..at + n)).unwrap();
        at += n;
    }
    assert_eq!(at, cloud.len());
    writer.finish(at as u64).unwrap().0.into_inner()
}

/// The attributes and flags of a point format, `n` points in a pattern that
/// compresses well, X distinct for each point, as `laz.py` makes them.
fn pattern(format: u8, n: usize) -> PointCloud {
    let file = open(&format!(
        "synthetic/formats/las1.{}_pdrf{format}.las",
        if format >= 6 { 4 } else { 2 }
    ));
    let s = file.schema();
    let schema = schema(
        s.attributes()[3..].iter().cloned(),
        &s.flags().collect::<Vec<_>>(),
    );
    let i = 0..n;
    let columns = schema.attributes().iter().map(|a| -> Column {
        let small = |f: fn(usize) -> usize| i.clone().map(|i| f(i) as u8).collect::<Vec<u8>>();
        let wide = |f: fn(usize) -> usize| i.clone().map(|i| f(i) as u16).collect::<Vec<u16>>();
        match a.name() {
            "X" => i.clone().map(|i| i as i32).collect::<Vec<_>>().into(),
            "Y" => i
                .clone()
                .map(|i| -(i as i32 / 7))
                .collect::<Vec<_>>()
                .into(),
            "Z" => i.clone().map(|i| i as i32 / 100).collect::<Vec<_>>().into(),
            "Intensity" => wide(|i| i / 1000 % 16).into(),
            "ReturnNumber" => small(|i| 1 + i / 5000 % 5).into(),
            "NumberOfReturns" => small(|_| 5).into(),
            "Classification" => small(|i| 1 + i / 10_000).into(),
            "UserData" => small(|i| i / 5000 % 3).into(),
            "ScannerChannel" => small(|i| i / 40_000).into(),
            "PointSourceID" => wide(|i| i / 30_000).into(),
            "ScanAngle" if format >= 6 => {
                let v: Vec<i16> = i
                    .clone()
                    .map(|i| (i / 2000) as i16 * 500 - 15_000)
                    .collect();
                v.into()
            }
            "ScanAngle" => {
                let v: Vec<i8> = i.clone().map(|i| (i / 2000) as i8 - 30).collect();
                v.into()
            }
            "gpstime" => {
                let v: Vec<f64> = i.clone().map(|i| 1000.0 + (i / 64) as f64).collect();
                v.into()
            }
            "R" => wide(|i| i / 3000 * 256).into(),
            "G" => wide(|i| i / 4000).into(),
            "B" => wide(|_| 65_535).into(),
            "NIR" => wide(|i| i / 6000 + 7).into(),
            other => panic!("{other}"),
        }
    });
    let columns = columns.collect();
    let flags = i
        .clone()
        .map(|i| {
            if i % 10_000 == 0 {
                Flag::EdgeOfFlightline.mask()
            } else {
                0
            }
        })
        .collect();
    PointCloud::from_columns(schema, columns, flags).unwrap()
}

/// A file made here: what it is written from.
struct Made {
    cloud: PointCloud,
    crs: Option<Crs>,
    header: Header,
}

impl Made {
    fn new(cloud: PointCloud) -> Self {
        Self {
            cloud,
            crs: None,
            header: Header {
                gps_time_type: GpsTimeType::AdjustedStandard,
                has_gps_times: false,
                synthetic_returns: false,
                creation_day: 345,
                creation_year: 2026,
                guid: *b"lasr-rs written!",
                file_source_id: 7,
                records: Vec::new().into(),
            },
        }
    }

    fn plan(&self, options: &LasOptions) -> LasPlan {
        let content = LasContent {
            location: &Location::local("made.las"),
            schema: self.cloud.schema(),
            crs: self.crs.as_ref(),
            header: &self.header,
            source: None,
            extended_source: false,
            single_source: true,
            timed_sources: &[],
            most_points: None,
            changed: &[],
        };
        LasPlan::new(options, &content).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// The WKT of EPSG:26917 of the table, made `length` bytes long with spaces
/// between two of its members.
pub(super) fn long_wkt(length: usize) -> Vec<u8> {
    let wkt = epsg::lookup(26917).unwrap().wkt;
    let at = wkt.find(',').unwrap() + 1;
    let spaces = " ".repeat(length - wkt.len());
    format!("{}{spaces}{}", &wkt[..at], &wkt[at..]).into_bytes()
}

/// A file: its name, the points it was made from, the horizontal and vertical
/// EPSG codes of its CRS, and its bytes.
type WrittenFile = (String, PointCloud, [Option<u32>; 2], Vec<u8>);

/// The file with an extra-bytes attribute named `z`.
const ALIAS: &str = "alias.las";

/// Every file.
fn files() -> Vec<WrittenFile> {
    let mut out = Vec::new();
    let mut add = |name: &str, cloud: &PointCloud, codes: [Option<u32>; 2], data: Vec<u8>| {
        out.push((name.to_owned(), cloud.clone(), codes, data));
    };
    // Every format that is written, of values at the ends of their ranges, in
    // pieces of 1, 60 and 39 points.
    for (minor, format) in [(2, 0), (2, 1), (2, 2), (2, 3), (4, 6), (4, 7), (4, 8)] {
        let source = open(&format!("synthetic/formats/las1.{minor}_pdrf{format}.las"));
        let input = Input::of(source, &Selection::all());
        for (extension, options) in [("las", LAS), ("laz", LAZ)] {
            let data = pieces(&input.plan(&options).unwrap(), &input.cloud, &[1, 60, 39]);
            let name = format!("formats_pdrf{format}.{extension}");
            add(&name, &input.cloud, [None; 2], data);
        }
        if ![1, 3, 6, 7].contains(&format) {
            continue;
        }
        // More points than LASzip puts in a chunk, in pieces cut at 50,000.
        let made = Made::new(pattern(format, 60_006));
        let data = pieces(&made.plan(&LAZ), &made.cloud, &[50_005, 10_001]);
        add(
            &format!("runs_pdrf{format}.laz"),
            &made.cloud,
            [None; 2],
            data,
        );
    }
    // The versions that no rule chooses.
    let input = Input::of(
        open("synthetic/formats/las1.2_pdrf1.las"),
        &Selection::all(),
    );
    for version in [0, 1, 3, 4] {
        let options = LasOptions {
            version: Some(version),
            ..LAS
        };
        let data = input.write(&options).0;
        add(
            &format!("version_1.{version}.las"),
            &input.cloud,
            [None; 2],
            data,
        );
    }
    // Extra bytes of every type, described and not; 4,096 of them (D48); more
    // descriptors than a record holds.
    // Extra bytes in every version that can be written, which programs do not
    // all show below LAS 1.4 (D64), with the most a version holds beside
    // them.
    for (version, format, options) in [
        (0, 1, LAS),
        (1, 1, LAS),
        (2, 3, LAS),
        (3, 3, LAS),
        (4, 3, LAS),
        (2, 3, LAZ),
        (4, 3, LAZ),
    ] {
        let points = pattern(format, 100);
        let mut schema = points.schema().clone();
        let mut columns = points.columns().to_vec();
        let scaling = Scaling::new(0.01, -5.0).unwrap();
        schema
            .push(Attribute::new(
                "Height",
                StorageType::I32,
                scaling,
                "in metres",
            ))
            .unwrap();
        columns.push((0..100).map(|i| i * 1000 - 7).collect::<Vec<i32>>().into());
        schema
            .push(Attribute::new(
                "Ratio",
                StorageType::F32,
                Scaling::IDENTITY,
                "",
            ))
            .unwrap();
        columns.push(
            (0..100)
                .map(|i| i as f32 / 8.0)
                .collect::<Vec<f32>>()
                .into(),
        );
        let flags = points.flags().to_vec();
        let made = Made::new(PointCloud::from_columns(schema, columns, flags).unwrap());
        let options = LasOptions {
            version: Some(version),
            ..options
        };
        let extension = if options.compressed { "laz" } else { "las" };
        let data = pieces(&made.plan(&options), &made.cloud, &[100]);
        add(
            &format!("extra_version_1.{version}.{extension}"),
            &made.cloud,
            [None; 2],
            data,
        );
    }
    let input = Input::of(
        open("synthetic/extrabytes/all_types.las"),
        &Selection::all(),
    );
    add(
        "extra_all_types.las",
        &input.cloud,
        [None; 2],
        input.write(&LAS).0,
    );
    add(
        "extra_all_types.laz",
        &input.cloud,
        [None; 2],
        input.write(&LAZ).0,
    );
    for format in [1, 6] {
        let cloud = part(&pattern(format, 3), 0..3);
        let mut schema = cloud.schema().clone();
        let mut columns = cloud.columns().to_vec();
        let width = NonZeroU16::new(4096).unwrap();
        schema
            .push(Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap())
            .unwrap();
        let bytes = (0..3 * 4096).map(|i| (i % 7) as u8).collect();
        columns.push(Column::from_bytes(width, bytes).unwrap());
        let made = Made::new(PointCloud::from_columns(schema, columns, vec![0; 3]).unwrap());
        let data = pieces(&made.plan(&LAZ), &made.cloud, &[3]);
        add(
            &format!("extra_4096_pdrf{format}.laz"),
            &made.cloud,
            [None; 2],
            data,
        );
    }
    let mut schema = pattern(6, 2).schema().clone();
    let mut columns = pattern(6, 2).columns().to_vec();
    for i in 0..342u16 {
        // The first name fills its 32 bytes.
        let name = if i == 0 {
            "a_name_that_fills_all_32_bytes__".to_owned()
        } else {
            format!("a{i}")
        };
        schema
            .push(Attribute::new(
                name,
                StorageType::U16,
                Scaling::IDENTITY,
                "many",
            ))
            .unwrap();
        columns.push(vec![i, 1000 + i].into());
    }
    let made = Made::new(PointCloud::from_columns(schema, columns, vec![0; 2]).unwrap());
    let data = pieces(&made.plan(&LAS), &made.cloud, &[2]);
    add("extra_342_attributes.las", &made.cloud, [None; 2], data);
    // The forms of a CRS: a WKT that fills an ordinary record, one that
    // needs an extended one, after the points and after the chunk table; and
    // the keys of codes.
    let mut made = Made::new(pattern(6, 100));
    for (name, length, options) in [
        ("crs_wkt_65534.las", 65_534, LAS),
        ("crs_wkt_65535.las", 65_535, LAS),
        ("crs_wkt_65535.laz", 65_535, LAZ),
    ] {
        made.crs = Some(Crs::from_wkt(long_wkt(length)));
        let data = pieces(&made.plan(&options), &made.cloud, &[100]);
        add(name, &made.cloud, [Some(26917), None], data);
    }
    let mut made = Made::new(pattern(1, 100));
    for (name, codes) in [
        ("crs_codes_projected.las", [Some(26917), None]),
        ("crs_codes_geographic.las", [Some(4269), None]),
        ("crs_codes_vertical.las", [Some(26917), Some(5703)]),
    ] {
        made.crs = Some(Crs::from_codes(codes[0], codes[1]));
        let data = pieces(&made.plan(&LAS), &made.cloud, &[100]);
        add(name, &made.cloud, codes, data);
    }
    // An extended record of another user, after the points and the table.
    let mut made = Made::new(pattern(7, 100));
    made.header.records = vec![
        Record::new("lasr-rs", 1, false, b"ordinary".to_vec()),
        Record::new("lasr-rs", 2, true, vec![0xAB; 1000]),
    ]
    .into();
    add(
        "records.las",
        &made.cloud,
        [None; 2],
        pieces(&made.plan(&LAS), &made.cloud, &[100]),
    );
    add(
        "records.laz",
        &made.cloud,
        [None; 2],
        pieces(&made.plan(&LAZ), &made.cloud, &[100]),
    );
    // An attribute that is named `z` in its file, as a reader gives it back
    // (D120).
    let points = pattern(6, 100);
    let mut schema = points.schema().clone();
    let scaling = Scaling::new(0.01, -5.0).unwrap();
    let z = Attribute::new("z", StorageType::I32, scaling, "in metres");
    schema.push(z.carried_as("extrabytes_0")).unwrap();
    let mut columns = points.columns().to_vec();
    columns.push((0..100).map(|i| i * 1000 - 7).collect::<Vec<i32>>().into());
    let flags = points.flags().to_vec();
    let made = Made::new(PointCloud::from_columns(schema, columns, flags).unwrap());
    let data = pieces(&made.plan(&LAS), &made.cloud, &[100]);
    add(ALIAS, &made.cloud, [None; 2], data);
    // The densest chunks there are: identical points (D43). And no point.
    for format in [0, 6] {
        let one = part(&pattern(format, 1), 0..1);
        let made = Made::new(PointCloud::new(one.schema().clone(), 50_000));
        let data = pieces(&made.plan(&LAZ), &made.cloud, &[50_000]);
        add(
            &format!("identical_pdrf{format}.laz"),
            &made.cloud,
            [None; 2],
            data,
        );
        let made = Made::new(part(&one, 0..0));
        for (extension, options) in [("las", LAS), ("laz", LAZ)] {
            let data = pieces(&made.plan(&options), &made.cloud, &[]);
            let name = format!("empty_pdrf{format}.{extension}");
            add(&name, &made.cloud, [None; 2], data);
        }
    }
    out
}

fn path(name: &str) -> std::path::PathBuf {
    golden::path(&format!("tests/golden/written/{name}"))
}

/// Writes `tests/golden/written` again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/written"]
fn write_the_written_files() {
    std::fs::create_dir_all(path("")).unwrap();
    for (name, _, _, data) in files() {
        std::fs::write(path(&name), data).unwrap();
    }
}

/// The digests of the attributes of a cloud, each computed once.
struct Digests<'a> {
    cloud: &'a PointCloud,
    known: HashMap<(String, bool), Option<Digest>>,
}

impl Digests<'_> {
    /// The digest of the stored values of an attribute, or of its values.
    fn of(&mut self, name: &str, values: bool) -> Option<&Digest> {
        let cloud = self.cloud;
        let known = self.known.entry((name.to_owned(), values));
        let digest = known.or_insert_with(|| {
            if values {
                return golden::attribute_floats(cloud, name).map(|v| Digest::of_floats(&v));
            }
            Some(match golden::attribute_values(cloud, name)? {
                Ok(v) => Digest::of_integers(&v),
                Err(v) => Digest::of_floats(&v),
            })
        });
        digest.as_ref()
    }

    /// Against those another program gave for the file: the number compared.
    fn compare(
        &mut self,
        expected: &Value,
        skip: impl Fn(&str) -> bool,
        what: &str,
        problems: &mut Vec<String>,
    ) -> usize {
        let mut n = 0;
        for (name, expected) in expected.as_object().unwrap() {
            if skip(name) {
                continue;
            }
            match self.of(name, expected["kind"] == "value") {
                Some(d) => problems.extend(d.differences(expected, &format!("{what} {name}"))),
                None => problems.push(format!("{what} {name}: absent")),
            }
            n += 1;
        }
        n
    }
}

/// Whether a line of lasinfo is about the points the file was made from: the
/// return numbers of the fixtures and a deprecated type.
fn is_of_the_points(complaint: &Value) -> bool {
    let c = complaint.as_str().unwrap();
    ["return number", "number of returns", "is deprecated"]
        .iter()
        .any(|w| c.contains(w))
}

#[test]
fn other_programs_read_what_the_writer_wrote() {
    let manifest = golden::json(&path("manifest.json"));
    let mut problems = Vec::new();
    let files = files();
    let names: Vec<Value> = files.iter().map(|f| f.0.clone().into()).collect();
    // The COPC files there are those of `tests/copc/written.rs`.
    let listed: Vec<&Value> = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| !n.as_str().unwrap().ends_with(".copc.laz"))
        .collect();
    assert!(names.iter().all(|n| listed.contains(&n)) && names.len() == listed.len());
    let mut compared = [0; 3];
    for (name, cloud, codes, data) in &files {
        // The bytes, but the version of lasrust in the header.
        let committed = std::fs::read(path(name)).unwrap();
        let same = committed.len() == data.len()
            && committed[..58] == data[..58]
            && committed[90..] == data[90..];
        if !same {
            problems.push(format!("{name}: the writer writes other bytes"));
            continue;
        }
        // What lasrust reads.
        let file = reopen(data.clone());
        let again = read_all(&file);
        assert_eq!(again.columns(), cloud.columns(), "{name}");
        assert_eq!(again.flags(), cloud.flags(), "{name}");
        let info = file
            .crs()
            .unwrap()
            .map(|c| c.info().clone())
            .unwrap_or_default();
        assert_eq!([info.horizontal, info.vertical], *codes, "{name}");

        let read = golden::json(&path(&format!("{name}.json")));
        let count = cloud.len() as u64;
        assert_eq!(
            read["sha256"],
            golden::sha256::hex(&golden::sha256::sha256(&committed))
        );
        // LASlib's checks of the header and its records against the points.
        let complaints = read["lasinfo"]["complaints"].as_array().unwrap();
        for c in complaints.iter().filter(|c| !is_of_the_points(c)) {
            problems.push(format!("{name}: lasinfo: {c}"));
        }
        let mut digests = Digests {
            cloud,
            known: HashMap::new(),
        };
        // The records, which laszip decompresses from a LAZ file.
        let bounds = golden::bounds(cloud).map(Vec::from);
        let records = extra_bytes(cloud);
        let flat: Vec<u8> = records.iter().flatten().copied().collect();
        let digest = golden::sha256::hex(&golden::sha256::sha256(&flat));
        let numbers = |v: &Value| -> Option<Vec<f64>> {
            v.as_array()
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
        };
        let points = &read["laszip"]["points"];
        assert_eq!(points["count"], count, "{name}");
        assert_eq!(numbers(&points["bounds"]), bounds, "{name}");
        let what = format!("{name}: laszip");
        compared[0] += digests.compare(&points["attributes"], |_| false, &what, &mut problems);
        if !flat.is_empty() && points["extra_bytes_sha256"] != digest {
            problems.push(format!("{name}: laszip reads other extra bytes"));
        }
        // PDAL.
        let pdal = &read["pdal"];
        assert_eq!(pdal["count"], count, "{name}: {pdal}");
        let mut expected = bounds.clone();
        // PDAL takes an extra-bytes attribute `z` for its dimension Z.
        if name == ALIAS {
            let z = golden::attribute_floats(cloud, "extrabytes_0").unwrap();
            let b = expected.as_mut().unwrap();
            (b[2], b[5]) = (z[0], z[z.len() - 1]);
        }
        assert_eq!(numbers(&pdal["bounds"]), expected, "{name}");
        let legacy = !file.header().point_format().is_extended();
        // Class 12 of formats 0 to 5 is PDAL's flag `Overlap` (`fixtures`).
        // PDAL shows the values of `z` as Z, here in steps of the scale of Z,
        // and those of Z nowhere.
        if name == ALIAS {
            let z = golden::attribute_floats(cloud, "extrabytes_0").unwrap();
            let steps: Vec<i64> = z.iter().map(|v| (v * 100.0).round() as i64).collect();
            let shown = &pdal["attributes"]["Z"];
            let differences = Digest::of_integers(&steps).differences(shown, "PDAL's Z");
            assert_eq!(differences, [""; 0]);
            assert_eq!(pdal["extra_dimensions"], serde_json::json!([]));
        }
        let skip = |n: &str| {
            (legacy && (n == "Classification" || n == "Overlap")) || (name == ALIAS && n == "Z")
        };
        let what = format!("{name}: pdal");
        compared[1] += digests.compare(&pdal["attributes"], skip, &what, &mut problems);
        // The extra bytes it shows by itself: every attribute with a type,
        // in LAS 1.4 only.
        let shown = pdal["extra_dimensions"].as_array().unwrap();
        for a in cloud.schema().attributes() {
            let extra =
                !is_canonical(a.name()) && a.storage().is_numeric() && a.name_in_file() == a.name();
            let expected = extra && file.header().version().1 == 4;
            assert_eq!(
                shown.contains(&a.name().into()),
                expected,
                "{name} {}",
                a.name()
            );
        }
        // lasR, which clamps some values (V15, V29) and leaves opaque bytes
        // out (V43).
        let lasr = &read["lasr"];
        if cloud.is_empty() {
            // It leaves a file without points out, and finds no other.
            let error = lasr["error"].as_str().unwrap();
            assert!(error.contains("There is no file to read"), "{error}");
            continue;
        }
        assert_eq!(lasr["points"]["count"], count, "{name}: {lasr}");
        let largest = |n: &str| {
            let values = golden::attribute_values(cloud, n).unwrap().unwrap();
            values.into_iter().max().unwrap_or(0)
        };
        let clamped = |n: &str| match n {
            "ReturnNumber" | "NumberOfReturns" => largest(n) > 7,
            "PointSourceID" => largest(n) > 32_767,
            _ => false,
        };
        let what = format!("{name}: lasR");
        let expected = &lasr["points"]["attributes"];
        compared[2] += digests.compare(expected, clamped, &what, &mut problems);
        let opaque = |a: &Attribute| !a.storage().is_numeric();
        if !flat.is_empty()
            && !cloud.schema().attributes().iter().any(opaque)
            && lasr["points"]["extra_bytes_sha256"] != digest
        {
            problems.push(format!("{name}: lasR reads other extra bytes"));
        }
        // The codes of the CRS: PDAL's reading, and what lasR reports.
        let code = codes[0].map_or(Value::Null, Value::from);
        let vertical = codes[1].map_or(Value::Null, Value::from);
        if pdal["epsg"] != code || pdal["vertical_epsg"] != vertical {
            problems.push(format!("{name}: pdal reads EPSG:{}", pdal["epsg"]));
        }
        // It does not read key 2048 (V22).
        let geographic = name == "crs_codes_geographic.las";
        if lasr["epsg"] != codes[0].filter(|_| !geographic).unwrap_or(0) {
            problems.push(format!("{name}: lasR reads EPSG:{}", lasr["epsg"]));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(compared.iter().all(|&n| n > 300), "{compared:?}");
}
