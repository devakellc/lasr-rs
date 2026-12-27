//! The rules of the LAS and LAZ writer one by one (IO-23, IO-25 to IO-27,
//! IO-31, DM-15, DM-38), at and beyond their limits: what it chooses, what
//! it leaves out with a warning, what it refuses, and when.

use std::io::{Cursor, Seek, SeekFrom, Write};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};
use lasrust_core::cloud::{GpsTimeType, Header, PointCloud};
use lasrust_core::column::Column;
use lasrust_core::crs::{Crs, CrsKind, CrsSource, GEOKEY_DIRECTORY, LASF_PROJECTION};
use lasrust_core::flags::{self, Flag};
use lasrust_core::record::{Payload, Record};
use lasrust_core::schema::Schema;
use lasrust_io::las::{
    LasContent, LasFile, LasOptions, LasPlan, LasWriter, Piece, RUN_POINTS, Run, Selection,
    TimedSource,
};
use lasrust_io::{ByteSource, Error, Location, MemorySource, WarningKind};

use super::golden;
use super::writer::{Input, LAS, LAZ, reopen, schema, timed, words, write};
use super::writer_files::long_wkt;
use super::{open, open_bytes, read_all};

/// What a file is written from, each part replaced by the tests that need
/// another.
#[derive(Clone)]
struct Content {
    schema: Schema,
    crs: Option<Crs>,
    header: Header,
    source: Option<Arc<dyn ByteSource>>,
    extended_source: bool,
    single_source: bool,
    timed_sources: Vec<TimedSource>,
    most_points: Option<u64>,
    changed: Vec<String>,
}

impl Content {
    fn new(schema: Schema) -> Self {
        Self {
            schema,
            crs: None,
            header: Header::default(),
            source: None,
            extended_source: false,
            single_source: true,
            timed_sources: Vec::new(),
            most_points: None,
            changed: Vec::new(),
        }
    }

    fn records(mut self, records: Vec<Record>) -> Self {
        self.header.records = records.into();
        self
    }

    fn crs(mut self, crs: Crs) -> Self {
        self.crs = Some(crs);
        self
    }

    fn plan(&self, options: &LasOptions) -> Result<LasPlan, Error> {
        LasPlan::new(
            options,
            &LasContent {
                location: &Location::local("out.las"),
                schema: &self.schema,
                crs: self.crs.as_ref(),
                header: &self.header,
                source: self.source.clone(),
                extended_source: self.extended_source,
                single_source: self.single_source,
                timed_sources: &self.timed_sources,
                most_points: self.most_points,
                changed: &self.changed,
            },
        )
    }

    /// The file of points that are all 0, and the kinds of the warnings.
    fn write(&self, options: &LasOptions) -> (LasFile, Vec<WarningKind>) {
        let plan = self.plan(options).unwrap_or_else(|e| panic!("{e}"));
        let kinds = plan.warnings().iter().map(|w| w.kind.clone()).collect();
        let cloud = PointCloud::new(self.schema.clone(), 3);
        (reopen(write(&plan, &cloud)), kinds)
    }

    fn refusal(&self, options: &LasOptions) -> String {
        match self.plan(options) {
            Err(e @ Error::LasNotWritten { .. }) => e.to_string(),
            other => panic!("{other:?}"),
        }
    }
}

fn version(v: u8) -> LasOptions {
    LasOptions {
        version: Some(v),
        ..LAS
    }
}

fn pdrf(f: u8) -> LasOptions {
    LasOptions {
        pdrf: Some(f),
        ..LAS
    }
}

/// The name of the attributes a file does not hold.
fn left_out(kinds: &[WarningKind]) -> Vec<&str> {
    kinds
        .iter()
        .flat_map(|k| -> Vec<&str> {
            match k {
                WarningKind::AttributesNotWritten { attributes, .. } => {
                    attributes.iter().map(String::as_str).collect()
                }
                other => panic!("{other:?}"),
            }
        })
        .collect()
}

/// The warnings but that of names that PDAL takes for its own, which has a test
/// of its own.
fn but_of_pdal(mut kinds: Vec<WarningKind>) -> Vec<WarningKind> {
    kinds.retain(|k| !matches!(k, WarningKind::AttributesOfPdal { .. }));
    kinds
}

const RGB: [Attribute; 3] = [canonical::R, canonical::G, canonical::B];

/// The format and the version of every combination of the attributes that
/// decide them, without `version`, with `version` 4, and below, worked out
/// here from the text of IO-25 as sets of what each format holds.
#[test]
fn the_format_and_the_version_of_every_combination() {
    // What each format holds: GPS time, colours, near infrared, overlap.
    let holds = |f: u8| match f {
        0 => (false, false, false, false),
        1 => (true, false, false, false),
        2 => (false, true, false, false),
        3 => (true, true, false, false),
        6 => (true, false, false, true),
        7 => (true, true, false, true),
        8 => (true, true, true, true),
        other => panic!("{other}"),
    };
    let mut seen = std::collections::BTreeSet::new();
    for bits in 0..32u8 {
        let on = |i: u8| bits >> i & 1 == 1;
        let (gps, rgb, nir, overlap, extended_source) = (on(0), on(1), on(2), on(3), on(4));
        let mut attributes = vec![canonical::INTENSITY];
        attributes.extend(gps.then_some(canonical::GPS_TIME));
        attributes.extend(RGB.into_iter().filter(|_| rgb));
        attributes.extend(nir.then_some(canonical::NIR));
        let flags: &[Flag] = if overlap { &[Flag::Overlap] } else { &[] };
        let mut content = Content::new(schema(attributes, flags));
        content.extended_source = extended_source;
        for v in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
            let (legal, new): (&[u8], bool) = match v {
                Some(0 | 1) => (&[0, 1], false),
                Some(2 | 3) => (&[0, 1, 2, 3], false),
                _ => (&[0, 1, 2, 3, 6, 7, 8], true),
            };
            let fits = |f: &&u8| {
                let (g, c, n, o) = holds(**f);
                // Below 1.4 the GPS time and the colours alone, and in 1.0
                // and 1.1, which have no colours, the GPS time alone.
                (g || !gps)
                    && (c || !rgb || matches!(v, Some(0 | 1)))
                    && (!new || (n || !nir) && (o || !overlap) && (o || !extended_source))
            };
            let expected = *legal.iter().find(fits).unwrap();
            let options = LasOptions { version: v, ..LAS };
            let plan = content.plan(&options).unwrap();
            let what = format!("{bits:05b} {v:?}");
            assert_eq!(plan.format().id(), expected, "{what}");
            let minor = v.unwrap_or(if expected >= 6 { 4 } else { 2 });
            assert_eq!(plan.version(), minor, "{what}");
            let (g, c, n, o) = holds(expected);
            let mut lost = Vec::new();
            lost.extend((gps && !g).then_some("gpstime"));
            lost.extend(["R", "G", "B"].iter().filter(|_| rgb && !c));
            lost.extend((nir && !n).then_some("NIR"));
            lost.extend((overlap && !o).then_some("Overlap"));
            let kinds: Vec<_> = plan.warnings().iter().map(|w| w.kind.clone()).collect();
            assert_eq!(left_out(&kinds), lost, "{what}");
            seen.insert((expected, minor));
        }
    }
    assert_eq!(seen.len(), 2 * 2 + 4 * 2 + 4 + 3, "{seen:?}");
}

/// The boundary cases of IO-25 as the plan names them.
#[test]
fn colours_that_a_version_cannot_hold_are_left_out() {
    let all = schema([[canonical::GPS_TIME].as_slice(), &RGB].concat(), &[]);
    let (file, kinds) = Content::new(all).write(&version(1));
    assert_eq!(file.header().version(), (1, 1));
    assert_eq!(file.header().point_format().id(), 1);
    assert_eq!(left_out(&kinds), ["R", "G", "B"]);

    let nir = [[canonical::GPS_TIME, canonical::NIR].as_slice(), &RGB].concat();
    let (file, kinds) = Content::new(schema(nir, &[])).write(&version(2));
    assert_eq!(file.header().version(), (1, 2));
    assert_eq!(file.header().point_format().id(), 3);
    assert_eq!(left_out(&kinds), ["NIR"]);
    // One colour is enough for a format that has them: the others are 0.
    let (file, kinds) = Content::new(schema([canonical::G], &[])).write(&LAS);
    assert_eq!(file.header().point_format().id(), 2);
    assert!(kinds.is_empty());
}

/// `version` and `pdrf` together, every pair: legal as `api.cpp` has it, and
/// formats with wave packets never.
#[test]
fn versions_and_formats_that_do_not_agree_are_refused() {
    let content = Content::new(schema([canonical::GPS_TIME], &[]));
    for f in 0..=12u8 {
        for v in [None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(5)] {
            let options = LasOptions {
                version: v,
                pdrf: Some(f),
                compressed: false,
            };
            let oldest = match f {
                0 | 1 => 0,
                2 | 3 => 2,
                _ => 4,
            };
            let legal =
                ![4, 5, 9, 10, 11, 12].contains(&f) && v.is_none_or(|v| (oldest..=4).contains(&v));
            match content.plan(&options) {
                Ok(plan) => {
                    assert!(legal, "{options:?}");
                    assert_eq!(plan.format().id(), f);
                    let chosen = if f >= 6 { 4 } else { 2 };
                    assert_eq!(plan.version(), v.unwrap_or(chosen));
                }
                Err(e) => {
                    assert!(!legal, "{options:?}: {e}");
                    let e = e.to_string();
                    let wave = [4, 5, 9, 10].contains(&f) && v != Some(5);
                    assert_eq!(e.contains("holds wave packets"), wave, "{e}");
                    assert!(e.starts_with("cannot write out.las: "), "{e}");
                }
            }
        }
    }
}

/// An extended record that is passed through makes the file LAS 1.4, and is
/// refused below it.
#[test]
fn a_record_that_must_be_extended() {
    let long = Record::new("someone", 9, true, vec![7; 70_000]);
    let short = Record::new("someone", 9, true, vec![7; 3]);
    for record in [long, short] {
        let content = Content::new(schema([], &[])).records(vec![record.clone()]);
        let (file, kinds) = content.write(&LAS);
        assert_eq!(kinds, []);
        assert_eq!(file.header().version(), (1, 4));
        assert_eq!(file.header().point_format().id(), 0);
        let listed = &file.extended_records().unwrap()[0];
        assert_eq!(listed.payload.len(), record.payload.len());
        for v in 0..4 {
            let e = content.refusal(&version(v));
            assert!(e.contains("someone 9") && e.contains("version 4"), "{e}");
        }
        content.write(&version(4));
    }
    // Those that are rebuilt or dropped do not count.
    let gone = vec![
        Record::new("copc", 1000, true, vec![0; 32]),
        Record::new("LASF_Spec", 65535, true, vec![0; 100]),
        Record::new("LAStools", 30, true, vec![0; 100]),
        Record::new("LASF_Spec", 4, true, vec![0; 192]),
    ];
    let (file, _) = Content::new(schema([], &[]))
        .records(gone)
        .write(&version(2));
    assert_eq!(file.records(), []);
}

/// One point with this value of an attribute, encoded.
fn encode(attribute: Attribute, column: Column, options: &LasOptions) -> Result<Vec<u8>, Error> {
    let schema = schema([attribute], &[]);
    let content = Content::new(schema.clone());
    let zero = || Column::zeros(StorageType::I32, column.len());
    let n = column.len();
    let cloud =
        PointCloud::from_columns(schema, vec![zero(), zero(), zero(), column], vec![0; n]).unwrap();
    let plan = content.plan(options).unwrap();
    plan.encode(Piece::default(), &cloud, 0..n)
        .map(|r| r.bytes().to_vec())
}

/// The value an encoded attribute is refused for.
fn misfit(result: Result<Vec<u8>, Error>) -> (String, f64) {
    match result {
        Err(Error::PointValue {
            attribute, value, ..
        }) => (attribute, value),
        other => panic!("{other:?}"),
    }
}

/// ±90 and ±91 degrees in format 1, ±30,000 and ±30,001 steps in format 6:
/// the first written, the second an error (IO-25, V55).
#[test]
fn scan_angles_at_the_ends_of_their_range() {
    for sign in [-1i8, 1] {
        let degrees = |d: i8| encode(canonical::SCAN_ANGLE_RANK, vec![d * sign].into(), &pdrf(1));
        assert_eq!(degrees(90).unwrap()[16] as i8, 90 * sign);
        let (name, value) = misfit(degrees(91));
        assert_eq!(
            (name.as_str(), value),
            ("ScanAngle", 91.0 * f64::from(sign))
        );
        let sign = i16::from(sign);
        let steps = |s: i16| encode(canonical::SCAN_ANGLE, vec![s * sign].into(), &pdrf(6));
        let record = steps(30_000).unwrap();
        assert_eq!(i16::from_le_bytes([record[18], record[19]]), 30_000 * sign);
        let (name, value) = misfit(steps(30_001));
        assert_eq!(name, "ScanAngle");
        assert!((value - 180.006 * f64::from(sign)).abs() < 1e-9, "{value}");
        // The range of format 1 holds after rounding: 90.498 and 90.504.
        let across = |s: i16| encode(canonical::SCAN_ANGLE, vec![s * sign].into(), &pdrf(1));
        assert_eq!(i16::from(across(15_083).unwrap()[16] as i8), 90 * sign);
        misfit(across(15_084));
    }
    let e = encode(canonical::SCAN_ANGLE_RANK, vec![91i8].into(), &pdrf(1)).unwrap_err();
    assert_eq!(
        e.to_string(),
        "cannot write out.las: a point has the ScanAngle 91, which a record of point format 1 \
         cannot hold"
    );
}

/// Every scan angle that one form can hold written in the other, against
/// the same rounding done on integers, halves away from zero.
#[test]
fn scan_angles_converted_between_formats() {
    let steps: Vec<i16> = (-15_083..=15_083).collect();
    let records = encode(canonical::SCAN_ANGLE, steps.clone().into(), &pdrf(1)).unwrap();
    for (r, &s) in records.as_chunks::<28>().0.iter().zip(&steps) {
        let s = i64::from(s);
        let degrees = s.signum() * ((s.abs() * 6 + 500) / 1000);
        assert_eq!(i64::from(r[16] as i8), degrees, "{s}");
    }
    let degrees: Vec<i8> = (-128..=127).collect();
    let records = encode(canonical::SCAN_ANGLE_RANK, degrees.clone().into(), &pdrf(6)).unwrap();
    for (r, &d) in records.as_chunks::<30>().0.iter().zip(&degrees) {
        let d = i64::from(d);
        // d / 0.006 = 500 d / 3, never a half.
        let steps = d.signum() * ((d.abs() * 1000 + 3) / 6);
        assert_eq!(i64::from(i16::from_le_bytes([r[18], r[19]])), steps, "{d}");
    }
}

/// The largest value of each field and the one above it, in every format,
/// from a storage type that holds both (IO-25, V39).
#[test]
fn every_field_refuses_what_it_cannot_hold() {
    for (attribute, old, new) in [
        (canonical::INTENSITY, 65_535, 65_535),
        (canonical::RETURN_NUMBER, 7, 15),
        (canonical::NUMBER_OF_RETURNS, 7, 15),
        (canonical::CLASSIFICATION, 31, 255),
        (canonical::USER_DATA, 255, 255),
        (canonical::POINT_SOURCE_ID, 65_535, 65_535),
        (canonical::SCANNER_CHANNEL, -1, 3),
        (canonical::R, 65_535, 65_535),
        (canonical::G, 65_535, 65_535),
        (canonical::B, 65_535, 65_535),
        (canonical::NIR, -1, 65_535),
    ] {
        let name = attribute.name().to_owned();
        for f in [0, 1, 2, 3, 6, 7, 8] {
            let colour = ["R", "G", "B"].contains(&name.as_str());
            let most = if f >= 6 { new } else { old };
            if most < 0 || (colour && [0, 1, 6].contains(&f)) || (name == "NIR" && f != 8) {
                continue;
            }
            let wide = Attribute::new(name.clone(), StorageType::I32, Scaling::IDENTITY, "");
            let one = |v: i32| encode(wide.clone(), vec![v].into(), &pdrf(f));
            let what = format!("{name} {f}");
            for v in [0, 1, most] {
                let record = one(v).unwrap_or_else(|e| panic!("{what} {v}: {e}"));
                // Read back by the reader of the format.
                let content = Content::new(schema([wide.clone()], &[]));
                let plan = content.plan(&pdrf(f)).unwrap();
                let mut cloud = PointCloud::new(content.schema.clone(), 1);
                if let lasrust_core::ValuesMut::I32(c) = cloud.values_mut(3) {
                    c[0] = v;
                }
                let again = read_all(&reopen(write(&plan, &cloud)));
                let read = golden::attribute_values(&again, &name).unwrap().unwrap();
                assert_eq!(read, [i64::from(v)], "{what}");
                // And no other bit of the record is set.
                let bits: u32 = record.iter().map(|b| b.count_ones()).sum();
                assert_eq!(bits, v.count_ones(), "{what} {v}");
            }
            for v in [-1, most + 1, i32::MAX, i32::MIN] {
                assert_eq!(misfit(one(v)), (name.clone(), f64::from(v)), "{what}");
            }
        }
    }
}

/// Values stored otherwise than their field: scaled, rounded halves away from
/// zero, and refused when they are no number (IO-25, DM-9).
#[test]
fn other_storage_is_written_by_value() {
    let intensity = |storage, scale: f64, offset: f64| {
        let scaling = Scaling::new(scale, offset).unwrap();
        Attribute::new("Intensity", storage, scaling, "")
    };
    let read = |record: Vec<u8>| u16::from_le_bytes([record[12], record[13]]);
    let float = |v: f64| {
        let a = intensity(StorageType::F64, 1.0, 0.0);
        encode(a, vec![v].into(), &LAS)
    };
    for (v, expected) in [
        (0.5, 1),
        (1.5, 2),
        (2.5, 3),
        (2.4999, 2),
        (-0.4999, 0),
        (65_535.25, 65_535),
    ] {
        assert_eq!(read(float(v).unwrap()), expected, "{v}");
    }
    for v in [-0.5, 65_535.5, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(misfit(float(v)), ("Intensity".into(), v));
    }
    assert!(misfit(float(f64::NAN)).1.is_nan());
    // 10 + 0.5 × stored.
    let scaled = |v: i16| encode(intensity(StorageType::I16, 0.5, 10.0), vec![v].into(), &LAS);
    assert_eq!(read(scaled(7).unwrap()), 14); // 13.5
    assert_eq!(read(scaled(-20).unwrap()), 0);
    assert_eq!(misfit(scaled(-21)).1, -0.5);
    let big = |v: u64| encode(intensity(StorageType::U64, 1.0, 0.0), vec![v].into(), &LAS);
    assert_eq!(read(big(65_535).unwrap()), 65_535);
    misfit(big(u64::MAX));
}

/// The GPS time keeps every bit: −0, infinities and the payload of a NaN.
#[test]
fn gps_times_keep_every_bit() {
    let times = [
        -0.0,
        f64::MIN_POSITIVE,
        f64::INFINITY,
        f64::from_bits(0x7FF8_0000_DEAD_BEEF),
        f64::MIN,
        0.1,
    ];
    for (f, at) in [(1, 20), (3, 20), (6, 22), (8, 22)] {
        let records = encode(canonical::GPS_TIME, times.to_vec().into(), &pdrf(f)).unwrap();
        for (r, t) in records.chunks_exact(records.len() / times.len()).zip(times) {
            assert_eq!(r[at..at + 8], t.to_le_bytes(), "{f} {t}");
        }
    }
    let float = Attribute::new("gpstime", StorageType::F32, Scaling::IDENTITY, "");
    let r = encode(float, vec![1.5f32].into(), &pdrf(1)).unwrap();
    assert_eq!(r[20..28], 1.5f64.to_le_bytes());
    // Of another scale, its value.
    let scaling = Scaling::new(0.5, 10.0).unwrap();
    let scaled = Attribute::new("gpstime", StorageType::F64, scaling, "");
    let r = encode(scaled, vec![3.0f64].into(), &pdrf(1)).unwrap();
    assert_eq!(r[20..28], 11.5f64.to_le_bytes());
}

/// Each flag alone in the bit its format gives it; those that the schema
/// lacks and the marks of the engine never; and a flag that a stage made an
/// attribute of its own.
#[test]
fn flags_and_the_marks_of_the_engine() {
    for flag in Flag::ALL {
        for f in [1, 6] {
            let content = Content::new(schema([], &[flag]));
            let plan = content.plan(&pdrf(f)).unwrap();
            let mut cloud = PointCloud::new(content.schema.clone(), 1);
            // Every bit of the column: the flag, five others that the schema
            // does not have, and the two marks.
            cloud.flags_mut()[0] = 0xFF;
            let record = plan
                .encode(Piece::default(), &cloud, 0..1)
                .unwrap()
                .bytes()
                .to_vec();
            let (byte, bit) = match (f, flag) {
                (6, _) => (15, flag.bit()),
                (_, Flag::ScanDirectionFlag) => (14, 6),
                (_, Flag::EdgeOfFlightline) => (14, 7),
                (_, Flag::Synthetic) => (15, 5),
                (_, Flag::Keypoint) => (15, 6),
                (_, Flag::Withheld) => (15, 7),
                (_, Flag::Overlap) => (0, 0),
            };
            let mut expected = vec![0u8; record.len()];
            if (f, flag) != (1, Flag::Overlap) {
                expected[byte] = 1 << bit;
            }
            assert_eq!(record, expected, "{flag:?} {f}");
            // The same flag as a column of 0 and 1.
            let attribute = Attribute::new(flag.name(), StorageType::U8, Scaling::IDENTITY, "");
            let one = encode(attribute.clone(), vec![1u8].into(), &pdrf(f)).unwrap();
            assert_eq!(one, expected, "{flag:?} {f}");
            if (f, flag) != (1, Flag::Overlap) {
                let two = encode(attribute, vec![2u8].into(), &pdrf(f));
                assert_eq!(misfit(two), (flag.name().into(), 2.0));
            }
        }
    }
    assert_eq!(flags::ENGINE, 0x30);
}

/// The stored coordinates are written as they are, at the ends of `i32` and
/// whatever the scale and offset (DM-15), and the bounds are those of the
/// points (IO-27), the right way round for a negative scale.
#[test]
fn coordinates_and_bounds() {
    let stored = vec![i32::MIN, -1, 0, 1, i32::MAX];
    for (scale, offset) in [
        (0.001, 0.0),
        (0.01, -0.0),
        (0.3048, 4_378_000.012_345),
        (1e-7, 1e9 + 0.1),
        (-0.01, 500_000.0),
        (7.0, f64::MIN_POSITIVE),
    ] {
        let s = Scaling::new(scale, offset).unwrap();
        let other = Scaling::new(0.5, 1.0).unwrap();
        let content = Content::new(Schema::new(s, other, s));
        for options in [LAS, LAZ, pdrf(6)] {
            let plan = content.plan(&options).unwrap();
            let y = vec![5, 4, 3, 2, 1];
            let columns = vec![stored.clone().into(), y.into(), stored.clone().into()];
            let cloud =
                PointCloud::from_columns(content.schema.clone(), columns, vec![0; 5]).unwrap();
            let file = reopen(write(&plan, &cloud));
            let again = read_all(&file);
            assert_eq!(again.x(), stored);
            assert_eq!(again.z(), stored);
            let bits = |s: Scaling| [s.scale().to_bits(), s.offset().to_bits()];
            assert_eq!(file.header().scaling().map(bits), [s, other, s].map(bits));
            let ends = [s.coordinate(i32::MIN), s.coordinate(i32::MAX)];
            let (low, high) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
            assert_eq!(file.header().bounds(), [low, 1.5, low, high, 3.5, high]);
        }
    }
}

/// The GUID and the file source ID of a file whose points come from several
/// sources are 0 (D16); the creation date and the GPS time type stay.
#[test]
fn the_identity_of_one_source_or_none() {
    let mut content = Content::new(schema([], &[]));
    content.header.guid = [9; 16];
    content.header.file_source_id = 77;
    content.header.creation_day = 366;
    content.header.creation_year = 65_535;
    content.header.gps_time_type = GpsTimeType::AdjustedStandard;
    for single in [true, false] {
        content.single_source = single;
        let (file, _) = content.write(&LAS);
        let h = file.header();
        assert_eq!(h.guid(), if single { [9; 16] } else { [0; 16] });
        assert_eq!(h.file_source_id(), if single { 77 } else { 0 });
        assert_eq!((h.creation_day(), h.creation_year()), (366, 65_535));
        assert_eq!(h.global_encoding(), 1);
        assert_eq!(h.start_of_waveform_data(), None);
    }
}

/// The bits of the global encoding: the GPS time type in every version
/// (D67), synthetic return numbers of one source from LAS 1.2 on (D68), and
/// the form of the CRS, always a WKT in formats 6 to 8 (D65).
#[test]
fn the_global_encoding() {
    for (f, v) in [
        (1, 0),
        (1, 1),
        (1, 2),
        (1, 3),
        (1, 4),
        (6, 4),
        (7, 4),
        (8, 4),
    ] {
        for bits in 0..8 {
            let (gps, synthetic, single) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let mut content = Content::new(schema([], &[]));
            content.single_source = single;
            content.header.synthetic_returns = synthetic;
            if gps {
                content.header.gps_time_type = GpsTimeType::AdjustedStandard;
            }
            let options = LasOptions {
                version: Some(v),
                pdrf: Some(f),
                compressed: false,
            };
            let kept = synthetic && single && v >= 2;
            let expected = u16::from(gps) | u16::from(kept) << 3 | u16::from(f >= 6) << 4;
            let (file, _) = content.write(&options);
            assert_eq!(
                file.header().global_encoding(),
                expected,
                "{f} {v} {bits:03b}"
            );
            // And read as it was written.
            let header = file.cloud_header().unwrap();
            assert_eq!(header.synthetic_returns, kept);
            assert_eq!(header.gps_time_type == GpsTimeType::AdjustedStandard, gps);
        }
    }
    // Before LAS 1.2 the bits are reserved: the reader takes bit 3 for none.
    let mut data = super::bytes("synthetic/formats/las1.1_pdrf1.las");
    data[6] |= 0b1000;
    let old = open_bytes("old.las", data).unwrap();
    assert!(!old.cloud_header().unwrap().synthetic_returns);
}

/// What a merged file of these fixtures is planned from, `all` of their
/// attributes: the schema and the header of the first.
fn merged(files: &[&LasFile], all: &Selection) -> Content {
    let first = files[0].select(all);
    let mut content = Content::new(first.schema().clone());
    content.header = files[0].cloud_header().unwrap();
    content.single_source = files.len() == 1;
    content.timed_sources = files.iter().flat_map(|f| timed(f)).collect();
    content
}

/// The points of a source as its chunk gives them, with its header.
fn chunk(file: &LasFile, all: &Selection) -> PointCloud {
    let mut cloud = file.read(0..file.point_count(), &file.select(all)).unwrap();
    *cloud.header_mut() = file.cloud_header().unwrap();
    cloud
}

/// Sources whose GPS times are of two encodings make no file that keeps
/// them, whatever their order: refused before a point is read, with the names
/// of both (D137, V97). Without the attribute, or in a format without it, the
/// file is written.
#[test]
fn gps_times_of_two_encodings_are_refused() {
    let week = open("synthetic/gps/week.las");
    let adjusted = open("synthetic/gps/adjusted.las");
    let all = Selection::all();
    let (w, a) = ("GPS week time", "adjusted standard GPS time");
    for (files, kinds) in [([&week, &adjusted], [w, a]), ([&adjusted, &week], [a, w])] {
        let names = files.map(|f| f.location().to_string());
        for options in [LAS, LAZ, version(4), pdrf(6)] {
            let e = merged(&files, &all).refusal(&options);
            let counts = format!(
                "Sources with {}: 1 ({}); with {}: 1 ({}). ",
                kinds[0], names[0], kinds[1], names[1]
            );
            for part in [
                counts.as_str(),
                "Leave out those of one kind",
                "one file per source",
                "remove the attribute gpstime",
                "gps_time_type",
            ] {
                assert!(e.contains(part), "{part}: {e}");
            }
        }
        // Three of a kind and one of the other, wherever it is: how many of
        // each, and the first of each. One without times is not counted.
        let none = open("synthetic/formats/las1.2_pdrf0.las");
        for many in [
            [files[0], files[0], &none, files[0], files[1]],
            [files[0], files[1], files[0], &none, files[0]],
        ] {
            let e = merged(&many, &all).refusal(&LAS);
            let counts = format!(
                "Sources with {}: 3 (the first {}); with {}: 1 ({}). ",
                kinds[0], names[0], kinds[1], names[1]
            );
            assert!(e.contains(&counts), "{e}");
        }
        // One of the first kind and two of the second, which have other names.
        let kind = if kinds[1] == w { "week" } else { "adjusted" };
        let bytes = super::bytes(&format!("synthetic/gps/{kind}.las"));
        let last = open_bytes("last.las", bytes).unwrap();
        let e = merged(&[files[0], files[1], &last], &all).refusal(&LAS);
        let counts = format!(
            "Sources with {}: 1 ({}); with {}: 2 (the first {}). ",
            kinds[0], names[0], kinds[1], names[1]
        );
        assert!(e.contains(&counts), "{e}");

        let without = Selection::of(["Intensity", "ReturnNumber"]);
        // In a format that has the field too: its times are then 0.
        for (selection, options, format) in [
            (&without, LAS, 0),
            (&without, pdrf(6), 6),
            (&all, pdrf(0), 0),
        ] {
            let plan = merged(&files, selection).plan(&options).unwrap();
            assert_eq!(plan.format().id(), format);
            let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
            for (i, file) in files.iter().enumerate() {
                let cloud = chunk(file, selection);
                writer.write_cloud(Piece::new(i as u64, 0), &cloud).unwrap();
            }
            let out = writer.finish(16).unwrap().0.into_inner();
            assert_eq!(reopen(out).point_count(), 16);
        }
    }
    // Each kind alone, twice.
    for (file, bit) in [(&week, 0), (&adjusted, 1)] {
        let plan = merged(&[file, file], &all).plan(&LAS).unwrap();
        let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
        for i in 0..2 {
            writer
                .write_cloud(Piece::new(i, 0), &chunk(file, &all))
                .unwrap();
        }
        let out = reopen(writer.finish(16).unwrap().0.into_inner());
        assert_eq!(out.header().global_encoding(), bit);
    }
}

/// A source without GPS times has no encoding, whatever its bit says: its
/// times read as 0, and the file has the encoding of the others, also when
/// that source is the first.
#[test]
fn a_source_without_gps_times_has_no_encoding() {
    let all = Selection::all();
    let mut bytes = super::bytes("synthetic/formats/las1.2_pdrf0.las");
    for (name, bit) in [("week", 0), ("adjusted", 1)] {
        let source = open(&format!("synthetic/gps/{name}.las"));
        // The other bit than the source with times.
        bytes[6] = 1 - bit as u8;
        let untimed = open_bytes("untimed.las", bytes.clone()).unwrap();
        assert_eq!(timed(&untimed), []);
        let mut content = merged(&[&source, &untimed], &all);
        // The schema of the file has `gpstime`; its header may be either's.
        for header in [&source, &untimed] {
            content.header = header.cloud_header().unwrap();
            let plan = content.plan(&LAS).unwrap();
            let times = chunk(&source, &all);
            let mut none = PointCloud::new(content.schema.clone(), 5);
            *none.header_mut() = untimed.cloud_header().unwrap();
            let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
            writer.write_cloud(Piece::new(0, 0), &times).unwrap();
            writer.write_cloud(Piece::new(1, 0), &none).unwrap();
            let out = reopen(writer.finish(13).unwrap().0.into_inner());
            assert_eq!(out.header().global_encoding(), bit, "{name}");
        }
    }
}

/// The plan cannot be forgotten: a cloud whose header names another encoding,
/// or none beside times that are not 0, is refused when it is encoded; and a
/// plan whose header has times is refused without their sources.
#[test]
fn a_cloud_says_the_encoding_of_its_times() {
    let all = Selection::all();
    let week = open("synthetic/gps/week.las");
    let adjusted = open("synthetic/gps/adjusted.las");
    let refused = |plan: &LasPlan, cloud: &PointCloud, says: &str| {
        let e = plan.encode(Piece::default(), cloud, 0..cloud.len());
        let e = e.unwrap_err().to_string();
        assert!(e.contains(says), "{e}");
    };
    for (own, other) in [(&week, &adjusted), (&adjusted, &week)] {
        let content = merged(&[own], &all);
        let plan = content.plan(&LAS).unwrap();
        refused(
            &plan,
            &chunk(other, &all),
            "were given to a file planned for",
        );
        // A cloud that nobody gave a header.
        let mut bare = chunk(own, &all);
        *bare.header_mut() = Header::default();
        refused(&plan, &bare, "whose encoding is not known");
        // One time among zeros, in the run that holds it alone.
        let mut zeros = PointCloud::new(content.schema.clone(), 10);
        let at = content
            .schema
            .attributes()
            .iter()
            .position(|a| a.name() == "gpstime");
        if let lasrust_core::ValuesMut::F64(t) = zeros.values_mut(at.unwrap()) {
            t[6] = 1.0;
        }
        for (points, fits) in [(0..6, true), (0..7, false), (6..7, false), (7..10, true)] {
            let run = plan.encode(Piece::default(), &zeros, points.clone());
            assert_eq!(run.is_ok(), fits, "{points:?}");
        }
        // The sources not given to the plan.
        let mut forgotten = merged(&[own], &all);
        forgotten.timed_sources.clear();
        assert!(
            forgotten
                .refusal(&LAS)
                .contains("no source with times was named")
        );
        // Planned for a source without times.
        forgotten.header = Header::default();
        let plan = forgotten.plan(&LAS).unwrap();
        refused(
            &plan,
            &chunk(own, &all),
            "planned for sources without GPS times",
        );
        // Times that a stage made are of no encoding.
        plan.encode(Piece::default(), &zeros, 0..10).unwrap();
        plan.encode(Piece::default(), &bare, 0..8).unwrap();
    }
}

/// The CRS records of a file: their user, number and form.
fn crs_records(file: &LasFile) -> Vec<(u16, bool)> {
    let all = file
        .records()
        .iter()
        .chain(file.extended_records().unwrap());
    all.filter(|r| r.user() == LASF_PROJECTION.as_bytes())
        .map(|r| (r.record_id, r.extended))
        .collect()
}

const COMPOUND_WITHOUT_VERTICAL_CODE: &str = r#"COMPD_CS["a",PROJCS["b",GEOGCS["c",DATUM["d",SPHEROID["e",6378137,298.2]],PRIMEM["Greenwich",0],UNIT["degree",0.0174]],PROJECTION["Transverse_Mercator"],UNIT["metre",1],AUTHORITY["EPSG","26917"]],VERT_CS["f",VERT_DATUM["g",2005],UNIT["metre",1]]]"#;

/// A CRS known as a WKT in formats 0 to 5: LAS 1.4 with the WKT bit; below,
/// the keys of its codes, or a refusal (IO-25, IO-26, V59).
#[test]
fn a_wkt_in_formats_0_to_5() {
    let wkt =
        |name: &str| std::fs::read(golden::path(&format!("tests/data/wkt/{name}.wkt"))).unwrap();
    let gps = || Content::new(schema([canonical::GPS_TIME], &[]));
    let key = |pairs: &[(u16, u16)]| {
        let mut words = vec![1, 1, 0, pairs.len() as u16];
        words.extend(pairs.iter().flat_map(|&(k, v)| [k, 0, 1, v]));
        words
    };
    for (name, keys) in [
        ("gdal_26917_wkt1", Some(key(&[(1024, 1), (3072, 26917)]))),
        ("gdal_4326_wkt2_2019", Some(key(&[(1024, 2), (2048, 4326)]))),
        (
            "gdal_26917+5703_wkt1",
            Some(key(&[(1024, 1), (3072, 26917), (4096, 5703)])),
        ),
        // Without a code of EPSG, geocentric, vertical alone.
        ("gdal_esri102100_wkt1", None),
        ("gdal_4978_wkt1", None),
        ("gdal_esri102003_wkt1", None),
        ("gdal_5703_wkt1", None),
    ] {
        let wkt = wkt(name);
        let content = gps().crs(Crs::from_wkt(wkt.clone()));
        let (file, kinds) = content.write(&LAS);
        assert_eq!(kinds, [], "{name}");
        assert_eq!(file.header().version(), (1, 4), "{name}");
        assert_eq!(file.header().point_format().id(), 1, "{name}");
        assert_eq!(file.header().global_encoding(), 0x10, "{name}");
        assert_eq!(crs_records(&file), [(2112, false)], "{name}");
        // One NUL ends it.
        let mut ended = wkt.clone();
        ended.push(0);
        assert_eq!(
            file.records()[0].payload.bytes(),
            Some(&ended[..]),
            "{name}"
        );
        for v in 0..4 {
            match &keys {
                Some(keys) => {
                    let (file, kinds) = content.write(&version(v));
                    assert_eq!(kinds, [], "{name}");
                    assert_eq!(file.header().version(), (1, v));
                    assert_eq!(file.header().global_encoding(), 0);
                    assert_eq!(crs_records(&file), [(GEOKEY_DIRECTORY, false)]);
                    assert_eq!(&words(&file.records()[0]), keys, "{name}");
                }
                None => {
                    let e = content.refusal(&version(v));
                    assert!(e.contains("version 4") && e.contains("set_crs"), "{e}");
                    // The code of a geocentric CRS is known; it has no key.
                    let known = "of EPSG:4978, which has no GeoTIFF key";
                    assert_eq!(e.contains(known), name == "gdal_4978_wkt1", "{e}");
                }
            }
        }
    }
    // The vertical part has no code: the keys hold the horizontal one, and a
    // warning says so.
    let content = gps().crs(Crs::from_wkt(COMPOUND_WITHOUT_VERTICAL_CODE));
    let info = content.crs.as_ref().unwrap().info();
    assert_eq!((info.kind, info.vertical), (Some(CrsKind::Compound), None));
    let (file, kinds) = content.write(&version(2));
    assert_eq!(words(&file.records()[0]), key(&[(1024, 1), (3072, 26917)]));
    let [WarningKind::CrsNotWritten { reason }] = &kinds[..] else {
        panic!("{kinds:?}")
    };
    assert!(reason.contains("vertical part"), "{reason}");
}

/// A WKT that an ordinary record cannot hold is written whole in an extended
/// one, in every format, also when it could not be parsed (IO-26, V53); lasR
/// cuts its length to 16 bits.
#[test]
fn a_wkt_longer_than_an_ordinary_record() {
    let garbage = |n: usize| -> Vec<u8> { (0..n).map(|i| b'a' + (i % 26) as u8).collect() };
    for (wkt, extended) in [
        (long_wkt(65_534), false),
        (long_wkt(65_535), true),
        (long_wkt(65_536), true),
        (garbage(65_535), true),
        (garbage(100_000), true),
        (garbage(100_001), true),
        (garbage(300_000), true),
    ] {
        for options in [pdrf(1), pdrf(6), LAZ] {
            let content = Content::new(schema([], &[])).crs(Crs::from_wkt(wkt.clone()));
            let (file, kinds) = content.write(&options);
            // Longer than GDAL parses: written all the same, and said.
            let length = wkt.len() as u64;
            let long = (length > 100_000).then_some(WarningKind::LongWkt { length });
            assert_eq!(kinds, Vec::from_iter(long));
            assert_eq!(crs_records(&file), [(2112, extended)]);
            assert_eq!(file.header().version(), (1, 4));
            assert_eq!(file.header().global_encoding(), 0x10);
            let crs = file.crs().unwrap().unwrap();
            assert_eq!(crs.source(), &CrsSource::Wkt(wkt.clone()));
        }
    }
    // Below LAS 1.4 the code of the WKT, or a refusal.
    let content = Content::new(schema([], &[])).crs(Crs::from_wkt(long_wkt(70_000)));
    let (file, _) = content.write(&version(2));
    assert_eq!(file.crs().unwrap().unwrap().info().code, Some(26917));
    let content = Content::new(schema([], &[])).crs(Crs::from_wkt(garbage(70_000)));
    assert!(content.refusal(&version(2)).contains("version 4"));
}

/// Below LAS 1.4, a WKT that is parsed gives the keys of its code, and one
/// longer than that a refusal: at 100,000 and 100,001 bytes (D75).
#[test]
fn a_long_wkt_below_las_14() {
    let content = |n| Content::new(schema([], &[])).crs(Crs::from_wkt(long_wkt(n)));
    let (file, kinds) = content(100_000).write(&version(2));
    assert_eq!(kinds, []);
    assert_eq!(file.crs().unwrap().unwrap().info().code, Some(26917));
    let e = content(100_001).refusal(&version(2));
    assert!(
        e.contains("100001 bytes, too long") && e.contains("version 4"),
        "{e}"
    );
}

/// What is not a WKT: nothing before a NUL declares nothing, and what
/// follows a NUL is not written.
#[test]
fn a_wkt_ends_at_its_first_nul() {
    let content = Content::new(schema([], &[]));
    for blank in [&b""[..], b"  \t\n", b" \0PROJCS"] {
        for (f, bits) in [(1, 0), (6, 0x10)] {
            let (file, _) = content.clone().crs(Crs::from_wkt(blank)).write(&pdrf(f));
            assert_eq!(file.records(), []);
            assert_eq!(file.header().global_encoding(), bits);
        }
    }
    let (file, _) = content.crs(Crs::from_wkt(&b"ab\0cd"[..])).write(&LAS);
    assert_eq!(file.records()[0].payload.bytes(), Some(&b"ab\0"[..]));
}

/// The key records of a source that hold these codes.
fn key_records(pairs: &[(u16, u16)]) -> Vec<Record> {
    let mut words = vec![1u16, 1, 0, pairs.len() as u16];
    words.extend(pairs.iter().flat_map(|&(k, v)| [k, 0, 1, v]));
    let payload = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    vec![Record::new(
        LASF_PROJECTION,
        GEOKEY_DIRECTORY,
        false,
        payload,
    )]
}

/// A CRS known by GeoTIFF keys or codes (IO-26, DM-38, V25, V31).
#[test]
fn a_crs_known_by_keys_or_codes() {
    // User-defined keys are copied into formats 0 to 5, and refused for
    // formats 6 to 10, as are a vertical key and a code outside the table.
    for pairs in [
        &[(1024, 1), (3072, 32767)][..],
        &[(1024, 1), (3072, 26917), (4096, 5703)],
        &[(1024, 1), (3072, 20000)],
    ] {
        let keys = key_records(pairs);
        let content = Content::new(schema([], &[]))
            .records(keys.clone())
            .crs(Crs::from_las_records(&keys).unwrap());
        for options in [LAS, version(0), version(3), version(4), LAZ] {
            let (file, kinds) = content.write(&options);
            assert_eq!(kinds, []);
            assert_eq!(file.records()[0], keys[0]);
        }
        let e = content.refusal(&pdrf(6));
        assert!(
            e.contains("no WKT is known") && e.contains("set_crs and a WKT"),
            "{e}"
        );
        // Replaced by a CRS with a WKT, the keys are not written; there is
        // nothing to warn of.
        let (file, kinds) = content
            .crs(Crs::from_codes(Some(2949), None))
            .write(&pdrf(6));
        assert_eq!(crs_records(&file), [(2112, false)]);
        assert_eq!(file.crs().unwrap().unwrap().info().code, Some(2949));
        assert_eq!(kinds, []);
    }
    // Repeated ones, of which the CRS keeps the first, are copied too (IO-23),
    // and a reader of the copy is warned as one of the source is (D155).
    let mut twice = key_records(&[(1024, 1), (3072, 26917)]);
    twice.extend(key_records(&[(1024, 1), (3072, 32617)]));
    let content = Content::new(schema([], &[]))
        .records(twice.clone())
        .crs(Crs::from_las_records(&twice).unwrap());
    let (file, kinds) = content.write(&LAS);
    assert_eq!((file.records(), kinds), (&twice[..], vec![]));
    let [warning] = &file.warnings()[..] else {
        panic!("{:?}", file.warnings())
    };
    assert!(matches!(warning.kind, WarningKind::GeoKeysDiffer { .. }));
    assert_eq!(file.crs().unwrap().unwrap().info().code, Some(26917));
    let codes = |h, v| Content::new(schema([], &[])).crs(Crs::from_codes(h, v));
    // A compound code of the table: the codes of its parts.
    let (file, _) = codes(Some(5498), None).write(&LAS);
    let info = file.crs().unwrap().unwrap().info().clone();
    assert_eq!((info.horizontal, info.vertical), (Some(4269), Some(5703)));
    // A geocentric code has no key: the WKT of the table, in LAS 1.4.
    let (file, _) = codes(Some(4978), None).write(&LAS);
    assert_eq!(crs_records(&file), [(2112, false)]);
    assert_eq!(file.header().version(), (1, 4));
    assert!(
        codes(Some(4978), None)
            .refusal(&version(2))
            .contains("version 4")
    );
    // A vertical code that a key cannot hold, 32,767 being user-defined, is
    // not written, with a warning; the horizontal one is.
    for (v, held) in [
        (32_766, true),
        (32_767, false),
        (40_000, false),
        (70_000, false),
    ] {
        let (file, kinds) = codes(Some(26917), Some(v)).write(&LAS);
        let info = file.crs().unwrap().unwrap().info().clone();
        assert_eq!(info.horizontal, Some(26917));
        assert_eq!(info.vertical, held.then_some(v));
        assert_eq!(kinds.len(), usize::from(!held), "{kinds:?}");
    }
    // Codes whose kind is not known are not written, with a warning.
    for (h, v) in [
        (Some(20000), None),
        (Some(20000), Some(5703)),
        (None, Some(5703)),
    ] {
        let content = codes(h, v);
        let (file, kinds) = content.write(&LAS);
        assert_eq!(file.records(), []);
        assert!(
            matches!(&kinds[..], [WarningKind::CrsNotWritten { .. }]),
            "{kinds:?}"
        );
        assert!(content.refusal(&pdrf(6)).contains("no WKT is known"));
    }
}

/// The records of a source in their places, those that are rebuilt in the
/// place of what they replace, and those without one after the others in the
/// order extra bytes, CRS, LASzip (IO-23).
#[test]
fn records_keep_their_places() {
    let descriptor = |name: &str| {
        let mut d = vec![0u8; 192];
        d[2] = 1;
        d[4..4 + name.len()].copy_from_slice(name.as_bytes());
        d
    };
    let mut wkt = Record::new(
        LASF_PROJECTION,
        2112,
        false,
        b"LOCAL_CS[\"x\"]\0junk".to_vec(),
    );
    wkt.reserved = 0xAABB;
    wkt.description = [b'w'; 32];
    let mut odd = Record::new("odd", 1, false, vec![]);
    odd.reserved = 0xFFFF;
    odd.description = [0xFF; 32];
    odd.user_id = *b"odd\0after a nul!";
    let math = Record::new(LASF_PROJECTION, 2111, false, b"math".to_vec());
    let source = vec![
        Record::new("copc", 1, false, vec![0; 160]),
        Record::new("copc", 10_000, false, vec![0; 48]),
        odd.clone(),
        Record::new("laszip encoded", 22204, false, vec![1; 40]),
        Record::new("a", 1, false, vec![1]),
        Record::new("LASF_Spec", 4, false, descriptor("old")),
        Record::new("b", 2, false, vec![2; 65_535]),
        key_records(&[(1024, 1), (3072, 26917)]).remove(0),
        Record::new("between", 1, false, vec![9]),
        wkt.clone(),
        Record::new("LASF_Spec", 4, false, descriptor("second")),
        Record::new("liblas", 2112, false, vec![3]),
        Record::new("LAStools", 10, false, vec![0; 28]),
        Record::new("lastools tile", 5, false, vec![0; 28]),
        Record::new("LAStools", 2000, false, vec![4]),
        math.clone(),
        Record::new("LASF_Spec", 100, false, vec![0; 26]),
        Record::new("late", 1, true, vec![5; 5]),
        Record::new("copc", 1000, true, vec![0; 32]),
        Record::new("later", 1, true, vec![6; 6]),
    ];
    let typed = Attribute::new("mine", StorageType::U16, Scaling::IDENTITY, "");
    let content = Content::new(schema([typed], &[]))
        .crs(Crs::from_las_records(&source).unwrap())
        .records(source.clone());
    let list = |file: &LasFile| -> Vec<String> {
        let extended = file.extended_records().unwrap();
        file.records()
            .iter()
            .chain(extended)
            .map(|r| format!("{} {}", String::from_utf8_lossy(r.user()), r.record_id))
            .collect()
    };
    let (file, kinds) = content.write(&LAZ);
    assert_eq!(kinds, [WarningKind::GeoKeysNotWritten]);
    assert_eq!(
        list(&file),
        [
            "odd 1",
            "laszip encoded 22204",
            "a 1",
            "LASF_Spec 4",
            "b 2",
            "between 1",
            "LASF_Projection 2112",
            "LAStools 2000",
            "LASF_Projection 2111",
            "LASF_Spec 100",
            "late 1",
            "later 1"
        ]
    );
    assert_eq!(file.records()[0], odd);
    assert_eq!(file.records()[8], math);
    // The WKT keeps the header of its record.
    let ours = &file.records()[6];
    assert_eq!(
        (ours.reserved, ours.description),
        (wkt.reserved, wkt.description)
    );
    assert_eq!(ours.payload.bytes(), Some(&b"LOCAL_CS[\"x\"]\0"[..]));
    // Not compressed, without extra bytes and with a CRS by a code: neither
    // LASzip nor extra-bytes record, the keys in the place of the keys, and
    // the `liblas` copy, since no WKT record is written (D17).
    let mut other = content.clone().crs(Crs::from_codes(Some(2949), None));
    other.schema = schema([], &[]);
    let (file, _) = other.write(&LAS);
    assert_eq!(
        list(&file)[..6],
        [
            "odd 1",
            "a 1",
            "b 2",
            "LASF_Projection 34735",
            "between 1",
            "liblas 2112"
        ]
    );
    // A source that held both, whose CRS a stage replaced: nothing of the
    // source's was chosen over the other, and nothing is said.
    let replaced = content.clone().crs(Crs::from_wkt(long_wkt(1000)));
    assert_eq!(replaced.write(&LAS).1, []);
    // Keys that replace a WKT where there were none take its place.
    let wkt_only: Vec<Record> = source
        .iter()
        .filter(|r| r.record_id != 34735)
        .cloned()
        .collect();
    let (file, _) = other.clone().records(wkt_only).write(&LAS);
    assert_eq!(
        list(&file)[..5],
        ["odd 1", "a 1", "b 2", "between 1", "LASF_Projection 34735"]
    );
    // Without places of their own: at the end, in lasR's order.
    let bare = content.records(vec![Record::new("a", 1, false, vec![1])]);
    let (file, _) = bare.write(&LAZ);
    assert_eq!(
        list(&file),
        [
            "a 1",
            "LASF_Spec 4",
            "LASF_Projection 2112",
            "laszip encoded 22204"
        ]
    );
}

/// The key records of a source that hold its CRS in extended records are
/// rebuilt as ordinary ones, as a WKT is.
#[test]
fn extended_key_records_become_ordinary() {
    let mut keys = key_records(&[(1024, 1), (3072, 26917)]);
    keys[0].extended = true;
    let content = Content::new(schema([], &[]))
        .crs(Crs::from_las_records(&keys).unwrap())
        .records(keys.clone());
    let (file, _) = content.write(&version(2));
    assert_eq!(crs_records(&file), [(GEOKEY_DIRECTORY, false)]);
    assert_eq!(file.records()[0].payload, keys[0].payload);
}

/// Every key directory of a source is copied, those in extended records as
/// ordinary ones when all fit, the first still the first (IO-26).
#[test]
fn several_key_directories_are_all_copied() {
    let one = key_records(&[(1024, 1), (3072, 26917)]).remove(0);
    let two = key_records(&[(1024, 1), (3072, 32633)]).remove(0);
    let extended = |r: &Record| {
        let mut r = r.clone();
        r.extended = true;
        r
    };
    let written = |keys: &[Record], options: &LasOptions| -> Result<Vec<_>, Error> {
        let content = Content::new(schema([], &[]))
            .crs(Crs::from_las_records(keys).unwrap())
            .records(keys.to_vec());
        let plan = content.plan(options)?;
        assert_eq!(plan.warnings(), []);
        let cloud = PointCloud::new(content.schema.clone(), 1);
        let file = open_bytes("out.las", write(&plan, &cloud)).unwrap();
        let info = |crs: Option<Crs>| crs.unwrap().info().clone();
        assert_eq!(info(file.crs().unwrap()), info(content.crs));
        let mut all = file.records().to_vec();
        all.extend_from_slice(file.extended_records().unwrap());
        Ok(all.into_iter().map(|r| (r.payload, r.extended)).collect())
    };
    let of = |keys: &[(&Record, bool)]| -> Vec<(Payload, bool)> {
        let all = keys.iter();
        all.map(|(r, extended)| (r.payload.clone(), *extended))
            .collect()
    };
    for keys in [
        vec![one.clone(), extended(&two)],
        vec![extended(&one), extended(&two)],
        vec![one.clone(), two.clone()],
    ] {
        let found: Vec<_> = written(&keys, &version(2)).unwrap();
        assert_eq!(found, of(&[(&one, false), (&two, false)]));
    }
    // One that is too long to be ordinary: all stay as they are.
    let mut long = extended(&two);
    let Payload::Bytes(bytes) = &two.payload else {
        unreachable!()
    };
    let mut bytes = bytes.to_vec();
    bytes.resize(70_000, 0);
    long.payload = Payload::Bytes(bytes);
    let keys = [extended(&long), extended(&one)];
    let found: Vec<_> = written(&keys, &LAS).unwrap();
    assert_eq!(found, of(&[(&long, true), (&one, true)]));
    assert!(written(&keys, &version(2)).is_err());
}

/// The payload of an extended record that was not read is copied from its
/// source when the file is finished; without the source the plan is refused,
/// and a source that ends within it is an error of that source.
#[test]
fn payloads_left_in_their_source() {
    let length = (3 << 20) + 5;
    let payload: Vec<u8> = (0..length).map(|i| (i * 31 % 251) as u8).collect();
    let made = Content::new(schema([], &[])).records(vec![Record::new(
        "someone",
        1,
        true,
        payload.clone(),
    )]);
    let plan = made.plan(&LAS).unwrap();
    let data = write(&plan, &PointCloud::new(made.schema.clone(), 1));
    let file = open_bytes("source.las", data.clone()).unwrap();
    // Its records are listed from a source whose first read is not the whole
    // file, and the payload stays there.
    let header = file.cloud_header().unwrap();
    assert!(matches!(header.records[0].payload, Payload::Unread { .. }));
    let mut content = Content::new(schema([], &[]));
    content.header = header;
    let e = content.refusal(&LAS);
    assert!(e.contains("someone 1") && e.contains("source"), "{e}");
    content.source = Some(Arc::clone(file.source()));
    for options in [LAS, LAZ] {
        let (again, _) = content.write(&options);
        let Payload::Unread { offset, length: n } = again.extended_records().unwrap()[0].payload
        else {
            panic!()
        };
        assert_eq!(n, length as u64);
        let copied = again.source().read(offset..offset + n).unwrap();
        assert!(copied == payload);
    }
    // An offset that a hostile header gives.
    let far = Payload::Unread {
        offset: u64::MAX - 1,
        length: 10,
    };
    let mut record = Record::new("someone", 1, true, vec![]);
    record.payload = far;
    let mut hostile = Content::new(schema([], &[])).records(vec![record]);
    hostile.source.clone_from(&content.source);
    let plan = hostile.plan(&LAS).unwrap();
    let writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    let e = writer.finish(0).unwrap_err().to_string();
    assert!(e.contains("beyond any file"), "{e}");
    let cut = data[..data.len() - 1].to_vec();
    content.source = Some(Arc::new(MemorySource::new(
        Location::local("source.las"),
        cut,
    )));
    let plan = content.plan(&LAS).unwrap();
    let writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    let e = writer.finish(0).unwrap_err().to_string();
    assert!(e.starts_with("cannot read source.las: "), "{e}");
}

fn typed(name: &str, storage: StorageType) -> Attribute {
    Attribute::new(name.to_owned(), storage, Scaling::IDENTITY, "")
}

/// Bytes that no descriptor covers come last in a record whatever follows
/// them in the schema: an attribute that a stage added after them keeps its
/// values.
#[test]
fn bytes_without_descriptor_come_last() {
    let width = NonZeroU16::new(3).unwrap();
    let opaque = Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap();
    let schema = schema([opaque, typed("added", StorageType::U16)], &[]);
    let columns = vec![
        Column::zeros(StorageType::I32, 2),
        Column::zeros(StorageType::I32, 2),
        Column::zeros(StorageType::I32, 2),
        Column::from_bytes(width, vec![1, 2, 3, 4, 5, 6]).unwrap(),
        vec![0x0807u16, 0x0A09].into(),
    ];
    let content = Content::new(schema.clone());
    let cloud = PointCloud::from_columns(schema, columns, vec![0; 2]).unwrap();
    let plan = content.plan(&LAS).unwrap();
    let run = plan.encode(Piece::default(), &cloud, 0..2).unwrap();
    assert_eq!(run.bytes()[20..25], [7, 8, 1, 2, 3]);
    assert_eq!(run.bytes()[45..50], [9, 10, 4, 5, 6]);
    let again = read_all(&reopen(write(&plan, &cloud)));
    assert_eq!(
        golden::attribute_values(&again, "added").unwrap().unwrap(),
        [0x0807, 0x0A09]
    );
    assert_eq!(
        again.schema().attributes().last().unwrap().name(),
        "extrabytes_2"
    );
}

/// The names of the extra-bytes attributes of a file.
fn extra_names(file: &LasFile) -> Vec<String> {
    let names = file.schema().attributes().iter().map(|a| a.name());
    names.skip(10).map(str::to_owned).collect()
}

/// Names of 32 bytes are whole, longer ones cut at a character as lasR cuts
/// them, with a warning; two that become the same are refused. Descriptions
/// are cut.
#[test]
fn names_longer_than_their_field() {
    let full = "a_name_that_fills_all_32_bytes__";
    let long = format!("{full}+");
    let content =
        |names: &[&str]| Content::new(schema(names.iter().map(|n| typed(n, StorageType::U8)), &[]));
    let (file, kinds) = content(&[full]).write(&LAS);
    assert_eq!((extra_names(&file), kinds), (vec![full.to_owned()], vec![]));
    let (file, kinds) = content(&[&long]).write(&LAS);
    assert_eq!(extra_names(&file), [&full[..31]]);
    let cut = |name: &str, written: &str| WarningKind::AttributeNameCut {
        name: name.into(),
        written: written.into(),
    };
    assert_eq!(kinds, [cut(&long, &full[..31])]);
    // `é` takes two bytes, the 31st and the 32nd.
    let accents = format!("{}ééé", &full[..30]);
    let (file, kinds) = content(&[&accents]).write(&LAS);
    assert_eq!(extra_names(&file), [&full[..30]]);
    assert_eq!(kinds, [cut(&accents, &full[..30])]);
    for names in [
        [long.as_str(), &format!("{full}-")],
        [&full[..31], long.as_str()],
        [long.as_str(), &full[..31]],
    ] {
        let e = content(&names).refusal(&LAS);
        assert!(e.contains("would both be written under the name"), "{e}");
    }
    let described = Attribute::new("d", StorageType::U8, Scaling::IDENTITY, long.clone());
    let (file, _) = Content::new(schema([described], &[])).write(&LAS);
    assert_eq!(file.schema().attributes()[10].description(), &full[..31]);
}

/// A source of two descriptors of one name, the second carried as opaque
/// bytes with its descriptor (D34): the points of `n` = 111 and 112.
fn twins() -> Input {
    let content = Content::new(schema(
        [
            typed("foo", StorageType::U16),
            typed("bar", StorageType::U16),
        ],
        &[],
    ));
    let mut cloud = PointCloud::new(content.schema.clone(), 1);
    for (c, value) in [(3, 111), (4, 112)] {
        if let lasrust_core::ValuesMut::U16(v) = cloud.values_mut(c) {
            v[0] = value;
        }
    }
    let mut data = write(&content.plan(&LAS).unwrap(), &cloud);
    // The second is renamed as the first.
    let at = 375 + 54 + 192 + 4;
    assert_eq!(&data[at..at + 3], b"bar");
    data[at..at + 3].copy_from_slice(b"foo");
    Input::of(open_bytes("twins.las", data).unwrap(), &Selection::all())
}

/// No attribute is read back with the values of another: a name that two
/// descriptors would have is refused, cut or not, but for the copy of a
/// source that held them so.
#[test]
fn an_attribute_never_takes_the_values_of_another() {
    let input = twins();
    let opaque = &input.cloud.schema().attributes()[11];
    assert_eq!(&opaque.descriptor().unwrap()[4..7], b"foo");
    // The copy: the typed one first, as it was.
    let (data, kinds) = input.write(&LAS);
    assert_eq!(kinds, []);
    let again = open_bytes("copy.las", data).unwrap();
    assert_eq!(read_all(&again).columns(), input.cloud.columns());
    // `foo` removed and another added: it comes after the opaque bytes,
    // whose descriptor a reader would take for it.
    let new = [opaque.clone(), typed("foo", StorageType::U16)];
    let e = Content::new(schema(new, &[])).refusal(&LAS);
    assert!(
        e.contains("'foo'") && e.contains("give one another name"),
        "{e}"
    );
    // An opaque name that a cut one becomes, whichever comes first.
    let mut d = *opaque.descriptor().unwrap();
    let full = "a_name_that_fills_all_32_bytes_";
    d[4..35].copy_from_slice(full.as_bytes());
    let width = NonZeroU16::new(2).unwrap();
    let opaque = Attribute::extra_bytes("other", width, Some(d), "").unwrap();
    let long = typed(&format!("{full}++"), StorageType::U8);
    for pair in [[opaque.clone(), long.clone()], [long, opaque]] {
        let e = Content::new(schema(pair, &[])).refusal(&LAS);
        assert!(e.contains("give one another name"), "{e}");
    }
}

/// When a stage removes the first attribute of a name that a source gives
/// twice, the second is read under it: the plan says so, not for a copy, nor for
/// a name that a reader gives to no attribute of extra bytes.
#[test]
fn an_attribute_that_comes_back() {
    let input = twins();
    let opaque = input.cloud.schema().attributes()[11].clone();
    let other = typed("bar", StorageType::U16);
    let content = Content::new(schema([opaque.clone(), other], &[]));
    let (file, kinds) = content.write(&LAS);
    let names = vec!["foo".to_owned()];
    assert_eq!(kinds, [WarningKind::AttributesReturn { names, count: 1 }]);
    assert!(file.schema().find("foo").is_some());
    let text = content.plan(&LAS).unwrap().warnings()[0].to_string();
    assert!(text.contains("removed") && text.contains("'foo'"), "{text}");

    let renamed = |name: &str, data_type: u8| {
        let mut d = *opaque.descriptor().unwrap();
        d[2] = data_type;
        // Of opaque bytes, their number.
        d[3] = if data_type == 0 { 2 } else { 0 };
        d[4..36].fill(0);
        d[4..4 + name.len()].copy_from_slice(name.as_bytes());
        let width = NonZeroU16::new(2).unwrap();
        Attribute::extra_bytes(format!("extrabytes_{name}"), width, Some(d), "").unwrap()
    };
    for (name, data_type) in [("NIR", 3), ("", 3), ("foo", 0)] {
        let content = Content::new(schema([renamed(name, data_type)], &[]));
        assert_eq!(content.plan(&version(2)).unwrap().warnings().len(), 1);
    }
    // More than are listed.
    let many = (0..11).map(|i| renamed(&format!("n{i}"), 3));
    let (_, kinds) = Content::new(schema(many, &[])).write(&LAS);
    let [WarningKind::AttributesReturn { names, count: 11 }] = &kinds[..] else {
        panic!("{kinds:?}")
    };
    assert_eq!(names.len(), 8);
}

/// The names that PDAL takes for its own dimensions, by what it was run on
/// (D141): in any case, those that the format has, in LAS 1.4 alone.
#[test]
fn names_that_pdal_takes_for_its_own() {
    let taken = |name: &str, format: u8, options: &LasOptions| {
        // Under another name in the schema, as a reader gives it.
        let attribute = typed(name, StorageType::F64).carried_as("extrabytes_0");
        let of_format: &[Attribute] = if format == 0 {
            &[]
        } else {
            &[canonical::GPS_TIME]
        };
        let all = of_format.iter().cloned().chain([attribute]);
        let content = Content::new(schema(all, &[]));
        let options = LasOptions {
            pdrf: Some(format),
            ..*options
        };
        let plan = content.plan(&options).unwrap();
        let of_pdal = |w: &lasrust_io::Warning| match &w.kind {
            WarningKind::AttributesOfPdal { names, count: 1 } => Some(names.clone()),
            WarningKind::ExtraBytesInOldVersion { .. } => None,
            other => panic!("{other:?}"),
        };
        let found = plan.warnings().iter().find_map(of_pdal);
        assert!(found.iter().all(|names| names == &[name.to_owned()]));
        found.is_some()
    };
    for name in [
        "x",
        "z",
        "Intensity",
        "numberofreturns",
        "class",
        "CLASS",
        "withheld",
        "Overlap",
        "user_data",
        "PointSourceId",
        "EdgeOfFlightLine",
        "scandirectionflag",
        "scanangle",
        "ScanAngleRank",
    ] {
        for format in [0, 3, 6, 8] {
            assert!(taken(name, format, &LAS), "{name} {format}");
            assert!(taken(name, format, &LAZ), "{name} {format}");
        }
        assert!(!taken(name, 1, &version(2)), "{name}");
    }
    for (name, formats) in [
        ("GPStime", &[1u8, 3, 6, 7, 8][..]),
        ("Red", &[3, 7, 8]),
        ("ScanChannel", &[6, 7, 8]),
        ("infrared", &[8]),
        ("time", &[]),
        ("return_number", &[]),
        ("psid", &[]),
        ("r", &[]),
        ("nir", &[]),
        ("scan_angle", &[]),
        ("height", &[]),
    ] {
        for format in [0, 1, 3, 6, 7, 8] {
            let found = taken(name, format, &LAS);
            assert_eq!(found, formats.contains(&format), "{name} {format}");
        }
    }
    // Opaque bytes are nothing that PDAL shows.
    let width = NonZeroU16::new(2).unwrap();
    let mut d = [0; 192];
    d[3] = 2;
    d[4] = b'z';
    let opaque = Attribute::extra_bytes("extrabytes_0", width, Some(d), "").unwrap();
    let plan = Content::new(schema([opaque], &[])).plan(&LAS).unwrap();
    assert_eq!(plan.warnings(), []);
}

/// A file that may receive more points than a version below 1.4 counts is LAS
/// 1.4 when nobody says a version (D61).
#[test]
fn the_version_follows_the_points_that_may_come() {
    let mut content = Content::new(schema([], &[]));
    for (points, four) in [
        (None, false),
        (Some(u64::from(u32::MAX)), false),
        (Some(1 << 32), true),
        (Some(u64::MAX), true),
    ] {
        content.most_points = points;
        let plan = content.plan(&LAS).unwrap();
        assert_eq!(plan.version(), if four { 4 } else { 2 }, "{points:?}");
        assert_eq!(plan.format().id(), 0);
        assert_eq!(content.plan(&version(2)).unwrap().version(), 2);
    }
}

/// What a writer wrote since a mark is taken back: the file is the one that
/// never had it, but for the bytes after its end.
#[test]
fn runs_that_are_taken_back() {
    let content = Content::new(schema([canonical::INTENSITY], &[]));
    let cloud = |n: usize, value: i32| {
        let mut cloud = PointCloud::new(content.schema.clone(), n);
        for axis in 0..3 {
            if let lasrust_core::ValuesMut::I32(v) = cloud.values_mut(axis) {
                v.fill(value);
            }
        }
        cloud
    };
    for options in [LAS, LAZ] {
        let plan = content.plan(&options).unwrap();
        let run = |chunk, cloud: &PointCloud| {
            let piece = Piece::new(chunk, 0);
            plan.encode(piece, cloud, 0..cloud.len()).unwrap()
        };
        let new = || LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
        let (first, lost, last) = (cloud(10, 1), cloud(3000, -900), cloud(20, 5));
        let mut plain = new();
        plain.write(&run(0, &first)).unwrap();
        plain.write(&run(2, &last)).unwrap();
        let (expected, written) = plain.finish(30).unwrap();
        let expected = expected.into_inner();

        // In the middle, then at the end, and half a cloud.
        let mut writer = new();
        writer.write(&run(0, &first)).unwrap();
        let mark = writer.mark();
        writer.write(&run(1, &lost)).unwrap();
        writer.take_back(&mark).unwrap();
        writer.take_back(&mark).unwrap();
        writer.write(&run(2, &last)).unwrap();
        let mark = writer.mark();
        let large = cloud(RUN_POINTS + 1, 7);
        let part = plan.encode(Piece::new(3, 0), &large, 0..RUN_POINTS);
        writer.write(&part.unwrap()).unwrap();
        writer.take_back(&mark).unwrap();
        let (out, found) = writer.finish(30).unwrap();
        assert_eq!(found, written);
        let mut out = out.into_inner();
        assert!(out.len() > expected.len());
        out.truncate(found.bytes as usize);
        assert!(out == expected, "compressed {}", options.compressed);

        // A mark of a longer file, and a run without its bytes.
        let mut writer = new();
        assert!(writer.take_back(&mark).is_err());
        let mut run = run(0, &first);
        let held = run.held();
        let bytes = run.take_bytes();
        assert_eq!((bytes.capacity(), run.held()), (held, 0));
        assert!(writer.write(&run).is_err());
        run.put_bytes(bytes);
        writer.write(&run).unwrap();
        assert_eq!(writer.finish(10).unwrap().1.points, 10);
    }
}

/// The descriptors of a file: type, options, name and description.
fn descriptors(file: &LasFile) -> Vec<(u8, u8, String, String)> {
    let text = |b: &[u8]| {
        let end = b.iter().position(|&b| b == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    let records = file.records().iter().filter(|r| r.is("LASF_Spec", 4));
    records
        .flat_map(|r| r.payload.bytes().unwrap().as_chunks::<192>().0)
        .map(|d| (d[2], d[3], text(&d[4..36]), text(&d[160..192])))
        .collect()
}

/// A source whose extra-bytes descriptors have these types and names, and
/// descriptions `0`, `1` and so on, of two points whose extra bytes count up.
fn named(made: &[(u8, &str)]) -> Input {
    let sizes: Vec<u16> = made
        .iter()
        .map(|&(t, _)| [3, 1, 1, 2, 2, 4][t as usize])
        .collect();
    let mut all = Vec::new();
    for (i, &(data_type, name)) in made.iter().enumerate() {
        let mut d = [0u8; 192];
        // Three bytes of type 0, which are opaque.
        (d[2], d[3]) = (data_type, if data_type == 0 { 3 } else { 0 });
        d[4..4 + name.len()].copy_from_slice(name.as_bytes());
        d[160] = b'0' + i as u8;
        all.extend(d);
    }
    let width = NonZeroU16::new(sizes.iter().sum()).unwrap();
    let bare = Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap();
    let content = Content::new(schema([bare], &[]));
    // The writer makes no record for bytes without descriptor: it is put
    // into the file.
    let mut cloud = PointCloud::new(content.schema.clone(), 2);
    if let lasrust_core::ValuesMut::Bytes { data, .. } = cloud.values_mut(3) {
        data.iter_mut().zip(1..).for_each(|(b, i)| *b = i);
    }
    let bytes = write(&content.plan(&version(4)).unwrap(), &cloud);
    let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
    let mut data = bytes[..start].to_vec();
    data.extend(0u16.to_le_bytes());
    data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
    data.extend(4u16.to_le_bytes());
    data.extend((all.len() as u16).to_le_bytes());
    data.extend([0; 32]);
    data.extend(all);
    let end = data.len() as u32;
    data[96..100].copy_from_slice(&end.to_le_bytes());
    let records = u32::from_le_bytes(data[100..104].try_into().unwrap()) + 1;
    data[100..104].copy_from_slice(&records.to_le_bytes());
    data.extend(&bytes[start..]);
    Input::of(open_bytes("named.las", data).unwrap(), &Selection::all())
}

/// The plain copy of a source gives every attribute its own name back,
/// whatever a reader calls it (D120): one named as an alias, typed or
/// opaque, two of one alias (D127), beside a canonical name and a generated
/// one that are the file's own; and the copy reads as the source.
#[test]
fn a_copy_gives_attributes_their_own_names_back() {
    /// Types and names in the file.
    type Made<'a> = &'a [(u8, &'a str)];
    let sources: [(Made<'_>, &[&str]); 7] = [
        (&[(3, "z")], &["extrabytes_0"]),
        (&[(3, "z"), (5, "z")], &["extrabytes_0", "extrabytes_2"]),
        (
            &[(1, "i"), (3, "intensity"), (3, "Intensity")],
            &["extrabytes_0", "extrabytes_1", "extrabytes_3"],
        ),
        (
            &[(3, "z"), (3, "extrabytes_0"), (3, "Z"), (3, "")],
            &[
                "extrabytes_0_",
                "extrabytes_0",
                "extrabytes_4",
                "extrabytes_6",
            ],
        ),
        // Opaque bytes of an alias, before and after a typed one.
        (
            &[(0, "z"), (3, "z"), (0, "z")],
            &["extrabytes_0", "extrabytes_3", "extrabytes_5"],
        ),
        (
            &[(3, "a_b"), (3, "a_b"), (3, "class")],
            &["a_b", "extrabytes_2", "extrabytes_4"],
        ),
        // The second of a name is opaque and was named as an alias first.
        (
            &[(0, "nir"), (3, "v"), (3, "nir")],
            &["extrabytes_0", "v", "extrabytes_5"],
        ),
    ];
    for (made, read) in sources {
        let input = named(made);
        let names: Vec<&str> = input.cloud.schema().attributes()[10..]
            .iter()
            .map(|a| a.name())
            .collect();
        assert_eq!(names, read, "{made:?}");
        for options in [LAS, LAZ] {
            let (data, kinds) = input.write(&options);
            assert_eq!(but_of_pdal(kinds), [], "{made:?}");
            let again = open_bytes("copy.las", data).unwrap();
            let written = descriptors(&again);
            let expected: Vec<_> = (0..)
                .zip(made)
                .map(|(i, &(t, name))| (t, if t == 0 { 3 } else { 0 }, name.into(), format!("{i}")))
                .collect();
            assert_eq!(written, expected);
            let cloud = read_all(&again);
            assert_eq!(cloud.schema(), input.cloud.schema());
            assert_eq!(cloud.columns(), input.cloud.columns());
        }
    }
}

/// A description that is not UTF-8 is written back as its bytes for the
/// second attribute of an alias too, not only for the first of its name.
#[test]
fn the_second_of_an_alias_keeps_the_bytes_of_its_description() {
    let (mut data, _) = named(&[(3, "z"), (3, "z")]).write(&LAS);
    // The second descriptor of the record that follows the header.
    let at = 375 + 54 + 192;
    assert_eq!((data[at + 4], data[at + 160]), (b'z', b'1'));
    data[at + 160..at + 163].copy_from_slice(b"\xE9t\xE9");
    let input = Input::of(
        open_bytes("latin.las", data.clone()).unwrap(),
        &Selection::all(),
    );
    let (out, kinds) = input.write(&LAS);
    assert_eq!(but_of_pdal(kinds), []);
    assert_eq!(out[at..at + 192], data[at..at + 192]);
}

/// What stages make of attributes that have another name in their file.
#[test]
fn stages_and_attributes_that_have_another_name_in_their_file() {
    let input = named(&[(3, "z"), (3, "v"), (3, "z")]);
    let [first, v, second] = &input.cloud.schema().attributes()[10..] else {
        panic!("three attributes")
    };
    assert_eq!(
        (first.name(), second.name()),
        ("extrabytes_0", "extrabytes_4")
    );
    let records = input.header.records.to_vec();
    let content = |all: Vec<Attribute>| Content::new(schema(all, &[])).records(records.clone());
    let names = |all: Vec<Attribute>| -> Vec<(String, String)> {
        let (file, kinds) = content(all).write(&LAS);
        assert_eq!(but_of_pdal(kinds), []);
        descriptors(&file).into_iter().map(|d| (d.2, d.3)).collect()
    };
    let pair = |name: &str, description: &str| (name.to_owned(), description.to_owned());
    // The first removed: the second keeps its name and its description, and
    // is read with its values, unlike the second of another name.
    assert_eq!(
        names(vec![v.clone(), second.clone()]),
        [pair("v", "1"), pair("z", "2")]
    );
    // `extrabytes_0` removed and another added under that name: it is not `z`.
    let added = typed("extrabytes_0", StorageType::F32);
    assert_eq!(
        names(vec![v.clone(), second.clone(), added.clone()]),
        [pair("v", "1"), pair("z", "2"), pair("extrabytes_0", "")]
    );
    let (file, _) = content(vec![second.clone(), added]).write(&LAS);
    assert_eq!(extra_names(&file), ["extrabytes_0_", "extrabytes_0"]);
    // In another order, and with a description that a stage changed.
    let changed = Attribute::new("z", first.storage(), first.scaling(), "new");
    let changed = changed.carried_as(first.name().to_owned());
    assert_eq!(
        names(vec![second.clone(), changed]),
        [pair("z", "2"), pair("z", "new")]
    );
    // One that is `z` in the schema too is no attribute of the source: only
    // the caller could tell it from the others. Alone it is written.
    let own = typed("z", StorageType::U16);
    assert_eq!(
        names(vec![v.clone(), own.clone()]),
        [pair("v", "1"), pair("z", "")]
    );
    for all in [[first.clone(), own.clone()], [own, first.clone()]] {
        let e = content(all.to_vec()).refusal(&LAS);
        assert!(e.contains("under the name 'z'"), "{e}");
        assert!(
            e.contains("'extrabytes_0'") && e.contains("give one another name"),
            "{e}"
        );
    }
    // A name of a file that is not that of an alias has one typed attribute.
    let twice = |name: &str| typed("v", StorageType::U16).carried_as(name.to_owned());
    let e = content(vec![twice("extrabytes_7"), twice("extrabytes_9")]).refusal(&LAS);
    assert!(e.contains("under the name 'v'"), "{e}");
    // The rules of names are for the one that is written.
    let long = "a_name_that_fills_all_32_bytes__+";
    let (_, kinds) = content(vec![typed(long, StorageType::U8).carried_as("w")]).write(&LAS);
    let cut = WarningKind::AttributeNameCut {
        name: long.into(),
        written: long[..31].into(),
    };
    assert_eq!(kinds, [cut]);
    let e = content(vec![typed("", StorageType::U8).carried_as("w")]).refusal(&LAS);
    assert!(e.contains("empty or holds a NUL"), "{e}");
}

/// A name that a file cannot hold: empty, or with a NUL, which ends it.
#[test]
fn names_that_no_file_holds() {
    for name in ["", "a\0b", "\0", "Intensity\0"] {
        for others in [vec![], vec![typed("a", StorageType::U8)]] {
            let mut all = others;
            all.push(typed(name, StorageType::U8));
            let e = Content::new(schema(all, &[])).refusal(&LAS);
            assert!(e.contains("empty or holds a NUL"), "{e}");
        }
    }
    let a = Attribute::new("a", StorageType::U8, Scaling::IDENTITY, "one\0two");
    let (file, _) = Content::new(schema([a], &[])).write(&LAS);
    assert_eq!(file.schema().attributes()[10].description(), "one");
}

/// The descriptors of a source that holds them in an extended record are
/// written in an ordinary one, before the points; and a description that a
/// stage changed is the one written.
#[test]
fn descriptors_from_an_extended_record() {
    let input = Input::of(
        open("synthetic/extrabytes/all_types.las"),
        &Selection::all(),
    );
    let mut records = input.header.records.to_vec();
    let own = records.iter_mut().find(|r| r.is("LASF_Spec", 4)).unwrap();
    own.extended = true;
    let first = &input.cloud.schema().attributes()[13];
    let changed = Attribute::new(
        first.name().to_owned(),
        first.storage(),
        first.scaling(),
        "of a stage",
    );
    assert!(first.storage().is_numeric() && first.description() != "of a stage");
    for attribute in [first.clone(), changed] {
        let content = Content::new(schema([attribute.clone()], &[])).records(records.clone());
        let (file, _) = content.write(&LAS);
        assert_eq!(file.header().number_of_evlrs(), 0);
        assert!(file.records()[0].is("LASF_Spec", 4));
        let read = file.schema().attributes().last().unwrap();
        assert_eq!(read, &attribute);
    }
}

/// Extra-bytes attributes make a file LAS 1.4, which defines them; a version
/// below it that is asked for is written with a warning (D64, V93).
#[test]
fn extra_bytes_attributes_in_every_version() {
    let width = NonZeroU16::new(2).unwrap();
    let bare = Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap();
    let mut d = [0u8; 192];
    (d[3], d[4]) = (2, b'r');
    let raw = Attribute::extra_bytes("r", width, Some(d), "").unwrap();
    for attribute in [typed("a", StorageType::U16), raw] {
        for options in [LAS, LAZ, pdrf(0), pdrf(3)] {
            let content = Content::new(schema([attribute.clone()], &[]));
            let (file, kinds) = content.write(&options);
            assert_eq!((file.header().version(), kinds), ((1, 4), vec![]));
        }
        for v in 0..=4 {
            let content = Content::new(schema([attribute.clone()], &[]));
            let (file, kinds) = content.write(&version(v));
            assert_eq!(file.header().version(), (1, v));
            let warning = WarningKind::ExtraBytesInOldVersion { version: v };
            assert_eq!(kinds, Vec::from_iter((v < 4).then_some(warning)));
            assert_eq!(file.schema().attributes().len(), 11);
        }
    }
    // Bytes that no descriptor describes are no attribute that a program
    // could show, in any version.
    let bare = Content::new(schema([bare], &[]));
    for (options, v) in [(LAS, 2), (version(0), 0), (version(2), 2), (version(4), 4)] {
        let (file, kinds) = bare.write(&options);
        assert_eq!((file.header().version(), kinds), ((1, v), vec![]));
    }
}

/// A name of a source that is not UTF-8 is written back as its bytes, for
/// which the schema holds replacement characters.
#[test]
fn names_that_are_not_utf8_keep_their_bytes() {
    let mut data = super::bytes("synthetic/extrabytes/all_types.las");
    // The first descriptor, typed: a name and a description in Latin-1.
    let at = 375 + 54;
    data[at + 4..at + 36].fill(0);
    data[at + 4..at + 9].copy_from_slice(b"H\xF6he\xE9");
    data[at + 160..at + 192].fill(0);
    data[at + 160..at + 163].copy_from_slice(b"\xE9t\xE9");
    let input = Input::of(
        open_bytes("latin.las", data.clone()).unwrap(),
        &Selection::all(),
    );
    assert_eq!(
        input.cloud.schema().attributes()[12].name(),
        "H\u{FFFD}he\u{FFFD}"
    );
    let (out, kinds) = input.write(&LAS);
    assert_eq!(kinds, []);
    assert_eq!(out[at + 4..at + 36], data[at + 4..at + 36]);
    assert_eq!(out[at + 160..at + 192], data[at + 160..at + 192]);
}

/// More descriptors than a record holds go into several, which are read one
/// after the other.
#[test]
fn more_descriptors_than_a_record_holds() {
    let names: Vec<String> = (0..700).map(|i| format!("v{i}")).collect();
    let attributes = names.iter().map(|n| typed(n, StorageType::U8));
    let (file, _) = Content::new(schema(attributes, &[])).write(&LAS);
    let lengths: Vec<u64> = file.records().iter().map(|r| r.payload.len()).collect();
    assert_eq!(lengths, [341 * 192, 341 * 192, 18 * 192]);
    assert_eq!(extra_names(&file), names);
}

/// What a file cannot describe, or lasrust would not read again.
#[test]
fn records_that_are_too_long() {
    let extra = |n: u16| {
        let width = NonZeroU16::new(n).unwrap();
        let a = Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap();
        Content::new(schema([a], &[]))
    };
    assert_eq!(extra(65_515).write(&LAS).0.record_length(), 65_535);
    assert!(extra(65_516).refusal(&LAS).contains("65,535 bytes"));
    // D48.
    assert_eq!(extra(4096).write(&LAZ).0.record_length(), 4116);
    assert!(extra(4097).refusal(&LAZ).contains("write a LAS file"));
    // An attribute of LAS that is no number.
    let width = NonZeroU16::new(2).unwrap();
    let a = Attribute::extra_bytes("Intensity", width, None, "").unwrap();
    let e = Content::new(schema([a], &[])).refusal(&LAS);
    assert!(e.contains("'Intensity'"), "{e}");
    // An ordinary record that a caller made too long.
    let long = Record::new("a", 1, false, vec![0; 65_536]);
    let e = Content::new(schema([], &[]))
        .records(vec![long])
        .refusal(&LAS);
    assert!(e.contains("a 1") && e.contains("65535"), "{e}");
}

/// Runs encoded by `threads` threads, each taking the next one, and written
/// in their order.
fn on_threads(plan: &LasPlan, clouds: &[PointCloud], threads: usize) -> Vec<u8> {
    let runs: Vec<(Piece, &PointCloud, std::ops::Range<usize>)> = clouds
        .iter()
        .enumerate()
        .flat_map(|(i, c)| {
            plan.runs(c.len())
                .map(move |r| (Piece::new(i as u64, 0), c, r))
        })
        .collect();
    let next = AtomicUsize::new(0);
    let mut encoded: Vec<(usize, Run)> = std::thread::scope(|s| {
        let work = || {
            let mut mine = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((piece, cloud, run)) = runs.get(i) else {
                    return mine;
                };
                mine.push((i, plan.encode(*piece, cloud, run.clone()).unwrap()));
            }
        };
        let threads: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    encoded.sort_by_key(|(i, _)| *i);
    let mut writer = LasWriter::create(plan, Cursor::new(Vec::new())).unwrap();
    for (_, run) in &encoded {
        writer.write(run).unwrap();
    }
    let points: usize = clouds.iter().map(PointCloud::len).sum();
    writer.finish(points as u64).unwrap().0.into_inner()
}

/// The same bytes with 1 and 8 threads, and as written one cloud after the
/// other on one (IO-31, EN-40); chunks of at most 50,000 points, each cloud
/// cut on its own.
#[test]
fn the_same_bytes_whatever_the_number_of_threads() {
    let file = open("synthetic/formats/las1.4_pdrf7.las");
    let all = read_all(&file);
    for sizes in [&[120_001, 0, 1, 50_000][..], &[7]] {
        // Points that no two chunks have alike.
        let clouds: Vec<PointCloud> = sizes
            .iter()
            .enumerate()
            .map(|(k, &n)| {
                let mut cloud = PointCloud::new(all.schema().clone(), n);
                for c in 0..3 {
                    if let lasrust_core::ValuesMut::I32(v) = cloud.values_mut(c) {
                        for (i, v) in v.iter_mut().enumerate() {
                            *v = ((i * (c + 3) + k * 1000) % 65_521) as i32 - 30_000;
                        }
                    }
                }
                cloud
            })
            .collect();
        let mut content = Content::new(all.schema().clone());
        content.extended_source = true;
        for options in [LAS, LAZ] {
            let plan = content.plan(&options).unwrap();
            let one = on_threads(&plan, &clouds, 1);
            assert!(one == on_threads(&plan, &clouds, 8));
            let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
            for (i, cloud) in clouds.iter().enumerate() {
                writer.write_cloud(Piece::new(0, i as u64), cloud).unwrap();
            }
            let total: usize = sizes.iter().sum();
            assert!(one == writer.finish(total as u64).unwrap().0.into_inner());
            let written = reopen(one);
            assert_eq!(written.point_count(), total as u64);
            let x: Vec<i32> = clouds.iter().flat_map(|c| c.x().to_vec()).collect();
            assert!(read_all(&written).x() == x);
            if let Some(units) = written.units().unwrap() {
                let counts: Vec<u64> = units.iter().map(|u| u.len()).collect();
                let expected: &[u64] = if sizes.len() > 1 {
                    &[50_000, 50_000, 20_001, 1, 50_000]
                } else {
                    &[7]
                };
                assert_eq!(counts, expected);
            }
        }
    }
}

/// Runs are of 50,000 points, and of fewer when their records take more than
/// 16 MiB.
#[test]
fn runs_follow_the_points_and_the_record_length() {
    let plan = Content::new(schema([], &[])).plan(&LAS).unwrap();
    assert_eq!(plan.runs(0).count(), 0);
    let runs: Vec<_> = plan.runs(RUN_POINTS * 2 + 1).collect();
    assert_eq!(runs, [0..50_000, 50_000..100_000, 100_000..100_001]);
    let width = NonZeroU16::new(65_515).unwrap();
    let wide = Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap();
    let content = Content::new(schema([wide], &[]));
    let plan = content.plan(&LAS).unwrap();
    assert_eq!(plan.runs(1000).next(), Some(0..256));
    let cloud = PointCloud::new(content.schema.clone(), 257);
    assert_eq!(
        plan.encode(Piece::default(), &cloud, 0..256)
            .unwrap()
            .points(),
        256
    );
    assert!(plan.encode(Piece::default(), &cloud, 0..257).is_err());
}

/// An output that fails after some bytes.
struct Full {
    left: usize,
    at: Cursor<Vec<u8>>,
}

impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Err(std::io::Error::other("no space left"));
        }
        let n = bytes.len().min(self.left);
        self.left -= n;
        self.at.write(&bytes[..n])
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Full {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.at.seek(to)
    }
}

/// An output that fails the first time it is given these bytes.
struct FailsOnce {
    at: Cursor<Vec<u8>>,
    on: Option<Vec<u8>>,
}

impl Write for FailsOnce {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.on.as_deref() == Some(bytes) {
            self.on = None;
            return Err(std::io::Error::other("a moment"));
        }
        self.at.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for FailsOnce {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.at.seek(to)
    }
}

/// An output that fails at any byte is an error, never a finished file; and
/// a file with a value that could not be written is not finished.
#[test]
fn a_file_that_failed_is_not_finished() {
    let content = Content::new(schema([canonical::INTENSITY], &[])).records(vec![Record::new(
        "late",
        1,
        true,
        vec![5; 50],
    )]);
    let cloud = PointCloud::new(content.schema.clone(), 3);
    for options in [LAS, LAZ] {
        let plan = content.plan(&options).unwrap();
        let attempt = |left: usize| -> Result<Vec<u8>, Error> {
            let at = Cursor::new(Vec::new());
            let mut writer = LasWriter::create(&plan, Full { left, at })?;
            // A caller that goes on after an error.
            let _ = writer.write_cloud(Piece::default(), &cloud);
            Ok(writer.finish(3)?.0.at.into_inner())
        };
        let whole = write(&plan, &cloud);
        // The header is written twice, and the offset of the chunk table.
        let needed = whole.len() + 375 + if options.compressed { 8 } else { 0 };
        for left in 0..needed {
            let e = attempt(left).expect_err("a file that is not whole");
            assert!(e.to_string().starts_with("cannot write out.las: "), "{e}");
        }
        assert_eq!(attempt(needed).unwrap(), whole);
    }
    // An output that fails once, on the points, and then takes everything:
    // the hole it left is not forgotten, whatever the caller does next.
    let plan = content.plan(&LAS).unwrap();
    let run = plan.encode(Piece::default(), &cloud, 0..3).unwrap();
    let points = run.bytes().to_vec();
    let out = FailsOnce {
        at: Cursor::new(Vec::new()),
        on: Some(points),
    };
    let mut writer = LasWriter::create(&plan, out).unwrap();
    assert!(writer.write(&run).is_err());
    assert!(writer.finish(3).is_err());

    let wide = typed("Intensity", StorageType::I32);
    let content = Content::new(schema([wide], &[]));
    let mut cloud = PointCloud::new(content.schema.clone(), 1);
    if let lasrust_core::ValuesMut::I32(v) = cloud.values_mut(3) {
        v[0] = -1;
    }
    let plan = content.plan(&LAS).unwrap();
    let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    assert!(writer.write_cloud(Piece::default(), &cloud).is_err());
    assert!(writer.finish(1).is_err());
}

/// Until it is finished, a file counts no point: one that was interrupted
/// reads as one without points.
#[test]
fn an_interrupted_file_reads_as_empty() {
    #[derive(Clone, Default)]
    struct Shared(Arc<std::sync::Mutex<Cursor<Vec<u8>>>>);
    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Seek for Shared {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.0.lock().unwrap().seek(to)
        }
    }
    let content = Content::new(schema([], &[]));
    for options in [LAS, LAZ] {
        let out = Shared::default();
        let plan = content.plan(&options).unwrap();
        let mut writer = LasWriter::create(&plan, out.clone()).unwrap();
        writer
            .write_cloud(
                Piece::default(),
                &PointCloud::new(content.schema.clone(), 10),
            )
            .unwrap();
        drop(writer);
        let data = out.0.lock().unwrap().get_ref().clone();
        if options.compressed {
            // The offset of the chunk table is LASzip's for one that is not
            // written yet.
            let at = u32::from_le_bytes([data[96], data[97], data[98], data[99]]) as usize;
            assert_eq!(data[at..at + 8], (-1i64).to_le_bytes());
        }
        let file = open_bytes("cut.las", data).unwrap();
        assert_eq!(file.point_count(), 0);
        file.units().unwrap();
        assert_eq!(file.warnings().len(), 1);
    }
}

/// Runs that are lost, out of place or written twice are noticed: by their
/// order within a cloud and that of the clouds when they are written, and by
/// the number of points when the file is finished.
#[test]
fn a_lost_or_misplaced_run_is_noticed() {
    let content = Content::new(schema([], &[]));
    let plan = content.plan(&LAS).unwrap();
    let long = PointCloud::new(content.schema.clone(), 120_000);
    let short = PointCloud::new(content.schema.clone(), 10);
    let of = |piece, cloud: &PointCloud| -> Vec<Run> {
        let runs = plan.runs(cloud.len());
        runs.map(|r| plan.encode(piece, cloud, r).unwrap())
            .collect()
    };
    let a = of(Piece::new(0, 5), &long);
    let b = of(Piece::new(3, 0), &short);
    let c = of(Piece::new(3, 1), &long);
    let attempt = |runs: &[&Run], points: u64| -> Result<u64, Error> {
        let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
        for run in runs {
            writer.write(run)?;
        }
        writer.finish(points).map(|(_, w)| w.points)
    };
    let all = [&a[0], &a[1], &a[2], &b[0], &c[0], &c[1], &c[2]];
    assert_eq!(attempt(&all, 240_010).unwrap(), 240_010);
    // Any two changed over, any one left out or written twice.
    for i in 0..all.len() {
        for j in 0..i {
            let mut runs = all;
            runs.swap(i, j);
            assert!(attempt(&runs, 240_010).is_err(), "{i} {j}");
        }
        let mut runs = all.to_vec();
        runs.remove(i);
        assert!(attempt(&runs, 240_010).is_err(), "{i}");
        let mut runs = all.to_vec();
        runs.insert(i, all[i]);
        assert!(attempt(&runs, 240_010).is_err(), "{i}");
    }
    // The case of the review, and a cloud that is not whole at the end,
    // whatever number the caller gives.
    assert!(attempt(&[&a[2], &a[0]], 70_000).is_err());
    let e = attempt(&[&a[0], &a[1]], 100_000).unwrap_err().to_string();
    assert!(
        e.contains("not written whole: 100000 of its 120000 points"),
        "{e}"
    );
    // The next points, and the last, of another cloud under the same place.
    let other = PointCloud::new(content.schema.clone(), 100_000);
    let end = &of(Piece::new(0, 5), &other)[1];
    assert!(attempt(&[&a[0], end], 100_000).is_err());
    // After such an error the file is not finished.
    let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    writer.write(&a[1]).unwrap_err();
    assert!(writer.finish(0).is_err());
    // Whole clouds changed over, of two chunks and of two batches.
    for (first, second) in [
        (Piece::new(1, 0), Piece::new(2, 0)),
        (Piece::new(1, 0), Piece::new(1, 1)),
        (Piece::new(1, 9), Piece::new(2, 0)),
    ] {
        let (first, second) = (of(first, &short), of(second, &short));
        assert_eq!(attempt(&[&first[0], &second[0]], 20).unwrap(), 20);
        assert!(attempt(&[&second[0], &first[0]], 20).is_err());
    }
    // One cloud twice.
    let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    writer.write_cloud(Piece::new(1, 0), &short).unwrap();
    writer.write_cloud(Piece::new(1, 0), &short).unwrap_err();
}

/// An output that holds bytes already is refused: a shorter file would leave
/// them after its end. One that is empty is written from its start, and
/// flushed when it is finished.
#[test]
fn an_output_must_be_empty() {
    struct Flushed(Cursor<Vec<u8>>, bool);
    impl Write for Flushed {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.1 = false;
            self.0.write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.1 = true;
            Ok(())
        }
    }
    impl Seek for Flushed {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.0.seek(to)
        }
    }
    let content = Content::new(schema([], &[]));
    let plan = content.plan(&LAS).unwrap();
    for (length, position) in [(5000, 0), (5000, 5000), (1, 0)] {
        let mut held = Cursor::new(vec![7u8; length]);
        held.set_position(position);
        let e = LasWriter::create(&plan, held)
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(e.contains(&format!("already holds {length} bytes")), "{e}");
    }
    // A position beyond an empty output.
    let mut out = Cursor::new(Vec::new());
    out.set_position(100);
    let writer = LasWriter::create(&plan, Flushed(out, false)).unwrap();
    let (out, written) = writer.finish(0).unwrap();
    assert!(out.1);
    assert_eq!(out.0.get_ref().len() as u64, written.bytes);
    assert_eq!(&out.0.get_ref()[..4], b"LASF");
}

/// What only a mistake of the caller gives: points of another schema, a range
/// beyond the cloud, a run encoded for another file.
#[test]
fn mistakes_of_the_caller() {
    let content = Content::new(schema([], &[]));
    let plan = content.plan(&LAS).unwrap();
    let cloud = PointCloud::new(content.schema.clone(), 2);
    let other = PointCloud::new(schema([canonical::INTENSITY], &[]), 2);
    assert!(plan.encode(Piece::default(), &other, 0..2).is_err());
    assert!(plan.encode(Piece::default(), &cloud, 0..3).is_err());
    #[allow(clippy::reversed_empty_ranges)]
    let reversed = 2..1;
    assert!(plan.encode(Piece::default(), &cloud, reversed).is_err());
    let twin = content.plan(&LAS).unwrap();
    let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    let e = writer
        .write(&twin.encode(Piece::default(), &cloud, 0..2).unwrap())
        .unwrap_err();
    assert!(e.to_string().contains("another file"), "{e}");
    writer
        .write(&plan.encode(Piece::default(), &cloud, 0..2).unwrap())
        .unwrap();
    assert_eq!(writer.finish(2).unwrap().1.points, 2);
}
