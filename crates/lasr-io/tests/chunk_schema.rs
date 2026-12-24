//! The schema of a chunk of several sources and the conversion of their points
//! into it (DM-9, DM-14), against a slow version that goes value by value
//! through integers of 128 bits, `f64` and the parser of the standard library,
//! and rules written out here: every pair of the ten types with and without a
//! scale, every pair of the fixtures, and files made for the names, the places
//! and the descriptors of extra bytes.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "golden/mod.rs"]
mod golden;

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;

use lasr_core::attribute::{Attribute, Scaling, StorageType, canonical};
use lasr_core::cloud::PointCloud;
use lasr_core::column::{Column, Values};
use lasr_core::crs::Crs;
use lasr_core::flags::{BUFFERED, ENGINE, Flag};
use lasr_core::schema::Schema;
use lasr_io::chunk_schema::MAX_DROPPED_TOLD;
use lasr_io::las::{LasFile, MAX_DESCRIPTORS, Selection};
use lasr_io::{
    Carry, ChunkSchema, ChunkSource, ChunkWarnings, Error, LocalFile, Location, MemorySource,
    Warning, WarningKind,
};

const TYPES: [StorageType; 10] = [
    StorageType::U8,
    StorageType::I8,
    StorageType::U16,
    StorageType::I16,
    StorageType::U32,
    StorageType::I32,
    StorageType::U64,
    StorageType::I64,
    StorageType::F32,
    StorageType::F64,
];

/// A stored number.
#[derive(Clone, Copy, Debug)]
enum Number {
    Integer(i128),
    Float(f64),
}

use Number::{Float, Integer};

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Integer(a), Integer(b)) => a == b,
            // Every bit, but of what is not a number.
            (Float(a), Float(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
            _ => false,
        }
    }
}

/// The smallest and the largest number of an integer type, by its size.
fn range(storage: StorageType) -> Option<(i128, i128)> {
    let bits = 8 * storage.size() as u32;
    match storage {
        StorageType::U8 | StorageType::U16 | StorageType::U32 | StorageType::U64 => {
            Some((0, 2i128.pow(bits) - 1))
        }
        StorageType::I8 | StorageType::I16 | StorageType::I32 | StorageType::I64 => {
            Some((-(2i128.pow(bits - 1)), 2i128.pow(bits - 1) - 1))
        }
        _ => None,
    }
}

/// Every number up to which a floating-point type holds each integer.
fn mantissa(storage: StorageType) -> i128 {
    if storage == StorageType::F32 {
        1 << 24
    } else {
        1 << 53
    }
}

/// Whether every number of `from` is one of `to`, from their ranges.
fn holds_every(from: StorageType, to: StorageType) -> bool {
    match (range(from), range(to)) {
        (Some((a, b)), Some((c, d))) => c <= a && b <= d,
        (Some((a, b)), None) => -mantissa(to) <= a && b <= mantissa(to),
        (None, None) => to.size() >= from.size(),
        (None, Some(_)) => false,
    }
}

fn float(text: &str, to: StorageType) -> f64 {
    // The parser rounds to the nearest of the type, once.
    if to == StorageType::F32 {
        f64::from(text.parse::<f32>().unwrap())
    } else {
        text.parse().unwrap()
    }
}

/// A number stored with the scaling `s` as the nearest of another type and
/// scaling, one value, the slow way; `None` when it does not fit.
fn slow(v: Number, s: Scaling, to: StorageType, t: Scaling) -> Option<Number> {
    let as_f64 = match v {
        Integer(i) => float(&i.to_string(), StorageType::F64),
        Float(f) => f,
    };
    let exact = if s == t {
        v
    } else {
        let value = s.offset() + s.scale() * as_f64;
        let q = (value - t.offset()) / t.scale();
        if as_f64.is_finite() && !q.is_finite() {
            return None;
        }
        Float(q)
    };
    match (exact, range(to)) {
        (Integer(i), Some((min, max))) => (min <= i && i <= max).then_some(Integer(i)),
        (Integer(i), None) => Some(Float(float(&i.to_string(), to))),
        (Float(f), Some((min, max))) => {
            if !f.is_finite() {
                return None;
            }
            // Halves away from zero.
            let mut whole = f.trunc() as i128;
            if (f - f.trunc()).abs() >= 0.5 {
                whole += if f > 0.0 { 1 } else { -1 };
            }
            (min <= whole && whole <= max).then_some(Integer(whole))
        }
        (Float(f), None) => {
            if !f.is_finite() {
                return Some(Float(f));
            }
            let q = float(&format!("{f:?}"), to);
            q.is_finite().then_some(Float(q))
        }
    }
}

fn numbers(column: &Column) -> Vec<Number> {
    fn integers<T: Copy + Into<i128>>(v: &[T]) -> Vec<Number> {
        v.iter().map(|&x| Integer(x.into())).collect()
    }
    match column.values() {
        Values::U8(v) => integers(v),
        Values::I8(v) => integers(v),
        Values::U16(v) => integers(v),
        Values::I16(v) => integers(v),
        Values::U32(v) => integers(v),
        Values::I32(v) => integers(v),
        Values::U64(v) => integers(v),
        Values::I64(v) => integers(v),
        Values::F32(v) => v.iter().map(|&x| Float(x.into())).collect(),
        Values::F64(v) => v.iter().map(|&x| Float(x)).collect(),
        Values::Bytes { .. } => panic!("opaque bytes"),
    }
}

fn column(storage: StorageType, values: &[Number]) -> Column {
    macro_rules! of {
        ($t:ty) => {{
            let one = |v: &Number| match *v {
                Integer(i) => i as $t,
                Float(f) => f as $t,
            };
            values.iter().map(one).collect::<Vec<$t>>().into()
        }};
    }
    match storage {
        StorageType::U8 => of!(u8),
        StorageType::I8 => of!(i8),
        StorageType::U16 => of!(u16),
        StorageType::I16 => of!(i16),
        StorageType::U32 => of!(u32),
        StorageType::I32 => of!(i32),
        StorageType::U64 => of!(u64),
        StorageType::I64 => of!(i64),
        StorageType::F32 => of!(f32),
        StorageType::F64 => of!(f64),
        StorageType::Bytes(_) => panic!("opaque bytes"),
    }
}

/// Numbers of a type: its ends, those at the ends of the others, halves, and
/// some of every size.
fn samples(storage: StorageType) -> Vec<Number> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut integers = vec![0, 1, -1, 2, 3, 100];
    for bits in [7, 8, 15, 16, 24, 31, 32, 53, 63, 64] {
        for near in [-2, -1, 0, 1, 2] {
            integers.extend([(1i128 << bits) + near, -(1i128 << bits) + near]);
        }
    }
    for _ in 0..100 {
        let wide = i128::from(next() as i64);
        integers.push(wide >> (next() % 64));
    }
    if let Some((min, max)) = range(storage) {
        integers.retain(|i| (min..=max).contains(i));
        return integers.into_iter().map(Integer).collect();
    }
    let mut floats: Vec<f64> = integers.iter().map(|&i| i as f64).collect();
    floats.extend([
        -0.0,
        0.5,
        -0.5,
        0.49999999999999994,
        1.5,
        2.5,
        -2.5,
        127.49,
        127.5,
        -128.5,
        255.5,
        1e-300,
        1e30,
        3.5e38,
        -1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ]);
    if storage == StorageType::F32 {
        floats = floats.iter().map(|&f| f64::from(f as f32)).collect();
    }
    floats.into_iter().map(Float).collect()
}

fn scaling(scale: f64, offset: f64) -> Scaling {
    Scaling::new(scale, offset).unwrap()
}

fn location(name: &str) -> Location {
    Location::Local(PathBuf::from(name))
}

/// A schema of coordinates in centimetres and these attributes.
fn schema(attributes: impl IntoIterator<Item = Attribute>) -> Arc<Schema> {
    let cm = scaling(0.01, 0.0);
    let mut schema = Schema::new(cm, cm, cm);
    for attribute in attributes {
        schema.push(attribute).unwrap();
    }
    Arc::new(schema)
}

/// A cloud of a schema with one more attribute than the coordinates.
fn cloud(schema: &Arc<Schema>, values: Column, flag: u8) -> PointCloud {
    let n = values.len();
    let zeros = || Column::zeros(StorageType::I32, n);
    let columns = vec![zeros(), zeros(), zeros(), values];
    PointCloud::from_columns(Schema::clone(schema), columns, vec![flag; n]).unwrap()
}

/// The chunk of a first source and another one, every attribute read.
fn chunk_of(first: &Arc<Schema>, other: &Arc<Schema>) -> Result<ChunkSchema, Error> {
    let (a, b) = (location("first.las"), location("other.las"));
    let source = |location, schema| ChunkSource {
        location,
        schema,
        only_buffer: false,
    };
    let sources = [source(&a, first), source(&b, other)];
    ChunkSchema::new(&sources, &Selection::all(), &Selection::all())
}

/// Every pair of the ten types, of the same scale or another, as an
/// extra-bytes attribute: converted when no number can change, else refused with
/// its name; and what is converted is the same number.
#[test]
fn typed_extra_bytes_of_every_pair_of_types() {
    let scalings = [Scaling::IDENTITY, scaling(0.01, 0.0), scaling(1.0, 5.0)];
    let mut converted = 0;
    for from in TYPES {
        for to in TYPES {
            for s in scalings {
                for t in scalings {
                    let what = format!("{from} {s:?} into {to} {t:?}");
                    let own = schema([Attribute::new("amp", from, s, "")]);
                    let first = schema([Attribute::new("amp", to, t, "")]);
                    let chunk = chunk_of(&first, &own);
                    if s != t || !holds_every(from, to) {
                        let error = chunk.expect_err(&what);
                        assert!(
                            matches!(&error, Error::AttributeMisfit { attribute, .. }
                                if attribute == "'amp'"),
                            "{error}"
                        );
                        let text = error.to_string();
                        assert!(text.contains("other.las"), "{text}");
                        assert!(text.contains("first.las"), "{text}");
                        continue;
                    }
                    converted += 1;
                    let chunk = chunk.unwrap_or_else(|e| panic!("{what}: {e}"));
                    let carry = chunk.sources()[1].columns().nth(3).unwrap();
                    let same = from == to;
                    let expected = if same {
                        Carry::Same(3)
                    } else {
                        Carry::Widened(3)
                    };
                    assert_eq!(carry, expected, "{what}");
                    let values = samples(from);
                    let cloud = cloud(&own, column(from, &values), 0);
                    let out = chunk.sources()[1].convert(cloud).unwrap();
                    assert_eq!(out.schema(), &**chunk.schema());
                    let slow: Vec<Number> =
                        values.iter().map(|&v| slow(v, s, to, t).unwrap()).collect();
                    assert_eq!(numbers(&out.columns()[3]), slow, "{what}");
                }
            }
        }
    }
    // Of the 100 pairs, the 10 of one type and the 29 of DM-9.
    assert_eq!(converted, 3 * 39);
}

/// Every pair of the ten types and four scales as a built-in attribute: each
/// value the nearest, or an error that names the source, the attribute and the
/// value.
#[test]
fn built_in_attributes_of_every_pair_of_types() {
    let scalings = [
        Scaling::IDENTITY,
        scaling(0.006, 0.0),
        scaling(0.5, -3.0),
        scaling(-2.0, 1e6),
        // Takes some numbers beyond every `f64`, and is beyond every `f32`.
        scaling(1e200, 0.0),
    ];
    let (mut fits, mut misfits) = (0, 0);
    for from in TYPES {
        let values = samples(from);
        for to in TYPES {
            for s in scalings {
                for t in scalings {
                    let name = canonical::SCAN_ANGLE.name().to_owned();
                    let own = schema([Attribute::new(name.clone(), from, s, "")]);
                    let first = schema([Attribute::new(name, to, t, "")]);
                    let chunk = chunk_of(&first, &own).unwrap();
                    let source = &chunk.sources()[1];
                    let (good, bad): (Vec<Number>, Vec<Number>) =
                        values.iter().partition(|&&v| slow(v, s, to, t).is_some());
                    let expected: Vec<Number> =
                        good.iter().map(|&v| slow(v, s, to, t).unwrap()).collect();
                    let out = source.convert(cloud(&own, column(from, &good), 0)).unwrap();
                    assert_eq!(
                        numbers(&out.columns()[3]),
                        expected,
                        "{from} {s:?} into {to} {t:?}"
                    );
                    fits += good.len();
                    for v in bad {
                        misfits += 1;
                        let one = cloud(&own, column(from, &[Integer(0), v]), 0);
                        let mut one = one;
                        // The first fits nowhere it should not.
                        if slow(Integer(0), s, to, t).is_none() {
                            one = cloud(&own, column(from, &[v]), 0);
                        }
                        let stored = match v {
                            Integer(i) => i as f64,
                            Float(f) => f,
                        };
                        let expected = s.value(stored);
                        match source.convert(one).unwrap_err() {
                            Error::AttributeValue {
                                location,
                                attribute,
                                value,
                                ..
                            } => {
                                assert_eq!(location, "other.las");
                                assert_eq!(attribute, "ScanAngle");
                                assert_eq!(Float(value), Float(expected));
                            }
                            other => panic!("{other}"),
                        }
                    }
                }
            }
        }
    }
    assert!(fits > 90_000 && misfits > 70_000, "{fits} {misfits}");
}

/// The scan angles of formats 6 to 10 beside those of 0 to 5, as decimals.
#[test]
fn scan_angles_of_both_kinds() {
    let rank = schema([canonical::SCAN_ANGLE_RANK]);
    let steps = schema([canonical::SCAN_ANGLE]);
    let into = |first: &Arc<Schema>, own: &Arc<Schema>, values: Column| {
        let chunk = chunk_of(first, own).unwrap();
        assert_eq!(chunk.sources()[1].columns().nth(3), Some(Carry::Rounded(3)));
        chunk.sources()[1].convert(cloud(own, values, 0))
    };
    // 0.498, 0.504, -0.504, 15 and -90 degrees.
    let out = into(&rank, &steps, vec![83i16, 84, -84, 2500, -15000].into()).unwrap();
    assert_eq!(out.columns()[3].values(), Values::I8(&[0, 1, -1, 15, -90]));
    let out = into(&steps, &rank, vec![1i8, -1, 90, -128].into()).unwrap();
    assert_eq!(
        out.columns()[3].values(),
        Values::I16(&[167, -167, 15000, -21333])
    );
    let error = into(&rank, &steps, vec![0i16, 25000].into()).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("other.las"), "{text}");
    assert!(text.contains("the ScanAngle 150, which"), "{text}");
}

/// Every LAS and LAZ fixture.
fn fixtures() -> Vec<(String, LasFile)> {
    let mut files = BTreeMap::new();
    let mut directories = vec![golden::path("tests/data")];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            let extension = path.extension().and_then(|e| e.to_str());
            if !matches!(extension, Some("las" | "laz")) {
                continue;
            }
            let root = golden::path("tests/data");
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let name = name.replace('\\', "/");
            let file = LocalFile::open(&path).and_then(|f| LasFile::open(Arc::new(f)));
            // Some are there to be refused.
            if let Ok(file) = file {
                files.insert(name, file);
            }
        }
    }
    files.into_iter().collect()
}

/// The number of `extrabytes_<k>`.
fn place(name: &str) -> &str {
    name["extrabytes_".len()..].trim_end_matches('_')
}

fn has_name(a: &Attribute) -> bool {
    !a.name_in_file().is_empty() && (a.storage().is_numeric() || a.descriptor().is_some())
}

/// The attribute of `other` that is the attribute `index` of `first`, the slow
/// way.
fn counterpart(first: &Schema, index: usize, other: &Schema) -> Option<usize> {
    let a = &first.attributes()[index];
    let built_in = |a: &Attribute| canonical_names().contains(&a.name().to_owned());
    if built_in(a) {
        return other.attributes().iter().position(|b| b.name() == a.name());
    }
    if !has_name(a) {
        return other
            .attributes()
            .iter()
            .position(|b| !built_in(b) && !has_name(b) && place(b.name()) == place(a.name()));
    }
    let own = |s: &Schema| -> Vec<usize> {
        let all = s.attributes().iter().enumerate();
        all.filter(|(_, b)| !built_in(b) && has_name(b) && b.name_in_file() == a.name_in_file())
            .map(|(i, _)| i)
            .collect()
    };
    let before = own(first).iter().position(|&i| i == index)?;
    own(other).get(before).copied()
}

fn canonical_names() -> Vec<String> {
    [
        "X",
        "Y",
        "Z",
        "Intensity",
        "ReturnNumber",
        "NumberOfReturns",
        "Classification",
        "UserData",
        "ScanAngle",
        "PointSourceID",
        "gpstime",
        "ScannerChannel",
        "R",
        "G",
        "B",
        "NIR",
    ]
    .map(String::from)
    .to_vec()
}

/// Checks a converted cloud against the points of its source, value by value.
fn check(what: &str, source: &PointCloud, out: &PointCloud) {
    let (from, to) = (source.schema(), out.schema());
    assert_eq!(source.len(), out.len());
    for (i, a) in to.attributes().iter().enumerate() {
        let what = format!("{what}, {}", a.name());
        let Some(j) = counterpart(to, i, from) else {
            let zero = out.columns()[i].as_bytes().iter().all(|&b| b == 0);
            assert!(zero, "{what}");
            continue;
        };
        let b = &from.attributes()[j];
        if a.storage().is_numeric() {
            let slow: Vec<Number> = numbers(&source.columns()[j])
                .into_iter()
                .map(|v| slow(v, b.scaling(), a.storage(), a.scaling()).unwrap())
                .collect();
            assert_eq!(numbers(&out.columns()[i]), slow, "{what}");
        } else {
            let (own, wide) = (b.storage().size(), a.storage().size());
            let given = source.columns()[j].as_bytes().chunks(own);
            for (v, w) in given.zip(out.columns()[i].as_bytes().chunks(wide)) {
                assert_eq!(v, &w[..own], "{what}");
                assert!(w[own..].iter().all(|&b| b == 0), "{what}");
            }
        }
    }
    for (&f, &g) in source.flags().iter().zip(out.flags()) {
        for flag in Flag::ALL {
            let kept = to.has_flag(flag) && flag.is_set(f);
            assert_eq!(flag.is_set(g), kept, "{what}, {}", flag.name());
        }
    }
}

/// Every fixture read into the schema of every other: formats 0 to 5 beside 6 to
/// 10, those with extra bytes, those of other scales. The files whose extra bytes
/// do not fit are listed here, from their descriptors.
#[test]
fn every_pair_of_fixtures() {
    let files = fixtures();
    assert!(files.len() > 60, "{}", files.len());
    // One of each schema: many files have the same.
    let mut kinds: Vec<(String, LasFile, PointCloud)> = Vec::new();
    for (name, file) in files {
        if kinds.iter().any(|(_, k, _)| k.schema() == file.schema()) {
            continue;
        }
        let count = file.point_count().min(200);
        let Ok(points) = file.read(0..count, &file.select(&Selection::all())) else {
            continue;
        };
        kinds.push((name, file, points));
    }
    let mut refused = Vec::new();
    let mut converted = 0;
    for (a, first, _) in &kinds {
        for (b, file, points) in &kinds {
            let what = format!("{b} into {a}");
            let own = Arc::new(points.schema().clone());
            let to = Arc::new(first.schema().clone());
            let chunk = match chunk_of(&to, &own) {
                Ok(chunk) => chunk,
                Err(error) => {
                    assert!(matches!(error, Error::AttributeMisfit { .. }), "{error}");
                    refused.push((b.as_str(), a.as_str(), error.to_string()));
                    continue;
                }
            };
            assert_eq!(**chunk.schema(), *to);
            // A coordinate of another place can be out of reach.
            let source = &chunk.sources()[1];
            let count = points.len() as u64;
            let asked = file.read(0..count, &file.select(&source.selection()));
            match source.convert(asked.unwrap()) {
                Ok(out) => {
                    converted += 1;
                    check(&what, points, &out);
                    if a == b {
                        assert_eq!(&out, points, "{what}");
                    }
                }
                Err(Error::Coordinate { .. }) => {}
                Err(error) => panic!("{what}: {error}"),
            }
        }
    }
    assert!(converted > 600, "{converted}");
    // Bytes that no descriptor covers, which no other file has.
    let all_types = "synthetic/extrabytes/all_types.las";
    let (bare, others): (Vec<_>, Vec<_>) = refused.into_iter().partition(|(b, ..)| *b == all_types);
    assert_eq!(bare.len(), kinds.len() - 1);
    // One attribute, of a scale of 0.01 in one file and none in the others.
    let [scaled, type_0, type_24] = [
        "lasr/extra_byte.las",
        "lasr/extra_byte_datatype0.las",
        "lasr/extra_byte_deprecated.las",
    ];
    let mut others: Vec<_> = others.iter().map(|(b, a, _)| (*b, *a)).collect();
    others.sort_unstable();
    let expected = [
        (scaled, type_0),
        (scaled, type_24),
        (type_0, scaled),
        (type_24, scaled),
    ];
    assert_eq!(others, expected);
}

/// An extra-bytes descriptor.
#[derive(Clone)]
struct Descriptor([u8; 192]);

fn descriptor(name: &str, data_type: u8, options: u8) -> Descriptor {
    let mut d = [0u8; 192];
    (d[2], d[3]) = (data_type, options);
    d[4..4 + name.len()].copy_from_slice(name.as_bytes());
    Descriptor(d)
}

impl Descriptor {
    /// With the scale and the offset of an element, whose option bits the
    /// caller sets.
    fn scaled(mut self, element: usize, scale: f64, offset: f64) -> Self {
        self.0[112 + 8 * element..120 + 8 * element].copy_from_slice(&scale.to_le_bytes());
        self.0[136 + 8 * element..144 + 8 * element].copy_from_slice(&offset.to_le_bytes());
        self
    }
}

/// A LAS 1.2 file of format 0 with these descriptors, and one point for each
/// value of its extra bytes.
fn las(name: &str, descriptors: &[Descriptor], points: &[&[u8]]) -> LasFile {
    let width = points[0].len();
    let mut b = vec![0u8; 227];
    b[..4].copy_from_slice(b"LASF");
    (b[24], b[25]) = (1, 2);
    b[94..96].copy_from_slice(&227u16.to_le_bytes());
    b[105..107].copy_from_slice(&(20 + width as u16).to_le_bytes());
    b[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    for axis in 0..3 {
        b[131 + 8 * axis..139 + 8 * axis].copy_from_slice(&0.01f64.to_le_bytes());
    }
    let mut records = 0u32;
    for part in descriptors.chunks(300) {
        let mut record = [0u8; 54];
        record[2..11].copy_from_slice(b"LASF_Spec");
        record[18..20].copy_from_slice(&4u16.to_le_bytes());
        record[20..22].copy_from_slice(&(192 * part.len() as u16).to_le_bytes());
        b.extend(record);
        b.extend(part.iter().flat_map(|d| d.0));
        records += 1;
    }
    b[100..104].copy_from_slice(&records.to_le_bytes());
    let start = b.len() as u32;
    b[96..100].copy_from_slice(&start.to_le_bytes());
    for (i, extra) in points.iter().enumerate() {
        let mut point = [0u8; 20];
        point[..4].copy_from_slice(&(i as i32).to_le_bytes());
        b.extend(point);
        b.extend(*extra);
    }
    LasFile::open(Arc::new(MemorySource::new(location(name), b))).unwrap()
}

/// The chunk of files, every attribute read.
fn chunk(files: &[&LasFile]) -> Result<ChunkSchema, Error> {
    let schemas: Vec<_> = files.iter().map(|f| Arc::new(f.schema().clone())).collect();
    let sources: Vec<_> = files
        .iter()
        .zip(&schemas)
        .map(|(file, schema)| ChunkSource {
            location: file.location(),
            schema,
            only_buffer: false,
        })
        .collect();
    ChunkSchema::new(&sources, &Selection::all(), &Selection::all())
}

/// The points of the source `index` of a chunk, read as the chunk asks for them.
fn read(chunk: &ChunkSchema, index: usize, file: &LasFile) -> PointCloud {
    let source = &chunk.sources()[index];
    let selected = file.select(&source.selection());
    let points = file.read(0..file.point_count(), &selected).unwrap();
    source.convert(points).unwrap()
}

fn bytes_of<'c>(cloud: &'c PointCloud, name: &str) -> &'c [u8] {
    let all = cloud.schema().attributes();
    let i = all.iter().position(|a| a.name() == name).unwrap();
    cloud.columns()[i].as_bytes()
}

fn told(chunks: &[&ChunkSchema]) -> Vec<Warning> {
    let mut warnings = ChunkWarnings::default();
    for chunk in chunks {
        warnings.add(chunk);
    }
    warnings.finish()
}

/// Attributes with generated names, at other places in each file: `z` goes to
/// `z` and `intensity` to `intensity`, under the names of the first file (D125),
/// where the generated names alone would mix them.
#[test]
fn generated_names_are_matched_by_the_name_in_the_file() {
    let (z, i) = (descriptor("z", 1, 0), descriptor("intensity", 1, 0));
    let a = las("a.las", &[z.clone(), i.clone()], &[&[1, 2]]);
    let b = las("b.las", &[i, z], &[&[3, 4], &[5, 6]]);
    let chunk = chunk(&[&a, &b]).unwrap();
    let points = read(&chunk, 1, &b);
    assert_eq!(bytes_of(&points, "extrabytes_0"), [4, 6]);
    assert_eq!(bytes_of(&points, "extrabytes_1"), [3, 5]);
    assert_eq!(told(&[&chunk]), []);
    assert_eq!(read(&chunk, 0, &a), {
        let all = a.select(&Selection::all());
        a.read(0..1, &all).unwrap()
    });
}

/// Two attributes of one name: the first is matched with the first, the second
/// with the second (D34, D127), and one more is dropped with a warning.
#[test]
fn two_attributes_of_one_name() {
    // `z` twice: both typed, under generated names.
    let (z, pad) = (descriptor("z", 1, 0), descriptor("pad", 1, 0));
    let a = las("a.las", &[z.clone(), z.clone()], &[&[1, 2]]);
    let b = las("b.las", &[pad.clone(), z.clone(), z.clone()], &[&[7, 8, 9]]);
    let ab = chunk(&[&a, &b]).unwrap();
    let points = read(&ab, 1, &b);
    assert_eq!(bytes_of(&points, "extrabytes_0"), [8]);
    assert_eq!(bytes_of(&points, "extrabytes_1"), [9]);
    let warnings = told(&[&ab]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].to_string().contains("'pad'"), "{}", warnings[0]);

    // `amp` twice: the second is opaque, with its descriptor.
    let amp = descriptor("amp", 1, 0);
    let a = las("a.las", &[amp.clone(), amp.clone()], &[&[1, 2]]);
    let b = las("b.las", &[pad, amp.clone(), amp.clone()], &[&[7, 8, 9]]);
    let ab = chunk(&[&a, &b]).unwrap();
    let points = read(&ab, 1, &b);
    assert_eq!(bytes_of(&points, "amp"), [8]);
    assert_eq!(bytes_of(&points, "extrabytes_1"), [9]);
    // One alone goes to the first; the second is 0.
    let one = las("one.las", &[amp], &[&[5]]);
    let points = read(&chunk(&[&a, &one]).unwrap(), 1, &one);
    assert_eq!(bytes_of(&points, "amp"), [5]);
    assert_eq!(bytes_of(&points, "extrabytes_1"), [0]);
    // And of two, only the first has a place.
    let chunk = chunk(&[&one, &a]).unwrap();
    assert_eq!(bytes_of(&read(&chunk, 1, &a), "amp"), [1]);
    let warnings = told(&[&chunk]);
    assert_eq!(warnings.len(), 1);
    let text = warnings[0].to_string();
    assert!(text.contains("'amp', read as 'extrabytes_1',"), "{text}");
}

/// Every case of opaque bytes in DM-9: what fits, and what is refused with the
/// file and the attribute.
#[test]
fn opaque_bytes() {
    let pair = |t, options| descriptor("pair", t, options);
    let fits = |a: &LasFile, b: &LasFile, name: &str, expected: &[u8]| {
        let chunk = chunk(&[a, b]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(bytes_of(&read(&chunk, 1, b), name), expected);
        assert_eq!(told(&[&chunk]), []);
    };
    let refused = |a: &LasFile, b: &LasFile, expected: &str| {
        let text = chunk(&[a, b]).unwrap_err().to_string();
        assert!(text.contains(expected), "{text}");
        assert!(text.contains(&b.location().to_string()), "{text}");
    };
    let file = |name, d: &[Descriptor], width: u8| {
        let bytes: Vec<u8> = (1..=width).collect();
        las(name, d, &[&bytes])
    };

    // Two `u16`: the same; two `i16`; a scale; the scale of the second element
    // alone; a scale that no option sets, or that is set to 1.
    let a = file("a.las", &[pair(13, 0)], 4);
    fits(&a, &file("b.las", &[pair(13, 0)], 4), "pair", &[1, 2, 3, 4]);
    refused(
        &a,
        &file("b.las", &[pair(14, 0)], 4),
        "the extra-bytes type 14",
    );
    let unset = pair(13, 0).scaled(0, 0.5, 3.0);
    fits(&a, &file("b.las", &[unset], 4), "pair", &[1, 2, 3, 4]);
    let one = pair(13, 0x18).scaled(0, 1.0, 0.0).scaled(1, 1.0, 0.0);
    fits(
        &a,
        &file("b.las", std::slice::from_ref(&one), 4),
        "pair",
        &[1, 2, 3, 4],
    );
    let scaled = one.clone().scaled(1, 0.5, 0.0);
    refused(&a, &file("b.las", &[scaled], 4), "the scale 0.5");
    let moved = one.clone().scaled(0, 1.0, 7.0);
    refused(&a, &file("b.las", &[moved], 4), "the offset 7");
    // A third element that a pair does not have; extremes and no-data values.
    let mut other = one.scaled(2, 9.0, 9.0);
    other.0[3] |= 0x07;
    other.0[40..112].fill(3);
    fits(&a, &file("b.las", &[other], 4), "pair", &[1, 2, 3, 4]);
    // The same bytes and more of them.
    refused(
        &a,
        &file("b.las", &[pair(23, 0)], 6),
        "the extra-bytes type 23",
    );
    let third = pair(23, 0x08).scaled(0, 1.0, 0.0).scaled(1, 1.0, 0.0);
    let triple = file("t.las", &[pair(23, 0)], 6);
    refused(
        &triple,
        &file("b.las", &[third.scaled(2, 0.5, 0.0)], 6),
        "the scale 0.5",
    );
    let floats = file("f.las", &[pair(19, 0)], 8);
    refused(
        &floats,
        &file("b.las", &[pair(15, 0)], 8),
        "extra-bytes type 15",
    );

    // A scale that makes no value (D35) makes a typed attribute opaque: the same
    // scale is the same, also one that is not a number.
    let nan = descriptor("amp", 3, 0x08).scaled(0, f64::NAN, 0.0);
    let zero = descriptor("amp", 3, 0x08).scaled(0, 0.0, 0.0);
    let bad = file("a.las", std::slice::from_ref(&nan), 2);
    fits(&bad, &file("b.las", &[nan], 2), "amp", &[1, 2]);
    refused(
        &bad,
        &file("b.las", std::slice::from_ref(&zero), 2),
        "the scale 0 ",
    );
    // Typed in one, opaque in the other.
    let typed = file("t.las", &[descriptor("amp", 3, 0)], 2);
    refused(
        &typed,
        &file("b.las", std::slice::from_ref(&zero), 2),
        "where that has u16",
    );
    refused(&file("b.las", &[zero], 2), &typed, "stored as u16");

    // Undocumented bytes, type 0, whose options are their number: zeros follow
    // fewer, more are refused.
    let raw = |n| descriptor("raw", 0, n);
    let wide = file("a.las", &[raw(24)], 24);
    let mut expected = (1..=4).collect::<Vec<u8>>();
    let few = file("b.las", &[raw(4)], 4);
    expected.resize(24, 0);
    fits(&wide, &few, "raw", &expected);
    refused(&few, &wide, "holds 24 opaque bytes, where that has 4");

    // Bytes without descriptor: by place.
    let amp = descriptor("amp", 1, 0);
    let bare = |name, n| file(name, std::slice::from_ref(&amp), n);
    fits(
        &bare("a.las", 5),
        &bare("b.las", 3),
        "extrabytes_1",
        &[2, 3, 0, 0],
    );
    refused(&bare("a.las", 3), &bare("b.las", 5), "holds 4 opaque bytes");
    refused(
        &bare("a.las", 1),
        &bare("b.las", 2),
        "'extrabytes_1' is extra bytes without a name",
    );
    // The same number of them behind an attribute of another width.
    let wider = file("b.las", &[descriptor("amp", 1, 0), raw(1)], 3);
    refused(&bare("a.las", 3), &wider, "'extrabytes_2'");

    // A descriptor for one alone, at one place: one without a name, and one
    // whose name is that of the bytes.
    for name in ["", "extrabytes_1"] {
        let named = file("b.las", &[amp.clone(), descriptor(name, 13, 0)], 5);
        refused(
            &bare("a.las", 5),
            &named,
            "where that has bytes without one",
        );
        let error = chunk(&[&named, &bare("a.las", 5)]).unwrap_err();
        assert!(matches!(error, Error::AttributeMisfit { .. }), "{error}");
    }
    // Two without a name at one place are held to their descriptors.
    let nameless = |t| file("n.las", &[amp.clone(), descriptor("", t, 0)], 5);
    fits(&nameless(13), &nameless(13), "extrabytes_1", &[2, 3, 4, 5]);
    refused(
        &nameless(13),
        &nameless(14),
        "which has no name in its file,",
    );
}

/// Bytes whose descriptors were not read (D166) are bytes without a descriptor:
/// files that differ only in those descriptors go together, their values kept
/// under no name (D174); one that has them does not fit one that has not.
#[test]
fn descriptors_that_were_not_read() {
    let file = |name, last: &str, count: usize| {
        let mut all: Vec<_> = (0..MAX_DESCRIPTORS)
            .map(|i| descriptor(&format!("a{i}"), 1, 0))
            .collect();
        all.extend((0..count).map(|i| descriptor(&format!("{last}{i}"), 1, 0)));
        let bytes: Vec<u8> = (0..all.len()).map(|i| i as u8).collect();
        las(name, &all, &[&bytes])
    };
    let (a, b) = (file("a.las", "one", 3), file("b.las", "two", 2));
    let ab = chunk(&[&a, &b]).unwrap();
    let points = read(&ab, 1, &b);
    let name = format!("extrabytes_{MAX_DESCRIPTORS}");
    let first = MAX_DESCRIPTORS as u8;
    assert_eq!(bytes_of(&points, &name), [first, first + 1, 0]);
    assert_eq!(bytes_of(&points, "a5460"), [5460u32 as u8]);
    assert_eq!(told(&[&ab]), []);
    let error = chunk(&[&b, &a]).unwrap_err().to_string();
    assert!(error.contains(&name) && error.contains("a.las"), "{error}");
    let error = chunk(&[&file("none.las", "", 0), &a]).unwrap_err();
    assert!(matches!(error, Error::AttributeMisfit { .. }), "{error}");
    // Thousands of attributes that the first source lacks: some are told of,
    // the others counted.
    let small = las("small.las", &[], &[&[]]);
    let many = chunk(&[&small, &file("none.las", "", 0)]).unwrap();
    let warnings = told(&[&many, &many]);
    assert_eq!(warnings.len(), MAX_DROPPED_TOLD + 1);
    let last = &warnings[MAX_DROPPED_TOLD].kind;
    let count = (MAX_DESCRIPTORS - MAX_DROPPED_TOLD) as u64;
    assert!(
        matches!(last, WarningKind::OmittedInCatalog { count: c, .. } if *c == count),
        "{last:?}"
    );
}

/// What only later sources have is dropped with one warning for each attribute
/// and run, flags included, and what they lack reads as 0.
#[test]
fn dropped_attributes_are_told_of_once() {
    let open = |name: &str| {
        let path = golden::path(&format!("tests/data/synthetic/formats/{name}.las"));
        LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap()
    };
    let (old, new) = (open("las1.2_pdrf0"), open("las1.4_pdrf8"));
    let down = chunk(&[&old, &new, &new]).unwrap();
    let up = chunk(&[&new, &old]).unwrap();
    let names: Vec<String> = told(&[&up, &down, &down])
        .into_iter()
        .filter_map(|w| match w.kind {
            WarningKind::AttributeDropped {
                attribute, misfit, ..
            } => {
                assert_eq!(misfit, None);
                assert_eq!(&w.location, new.location());
                Some(attribute)
            }
            _ => None,
        })
        .collect();
    let expected = [
        "'ScannerChannel'",
        "'gpstime'",
        "'R'",
        "'G'",
        "'B'",
        "'NIR'",
        "'Overlap'",
    ];
    assert_eq!(names, expected);
    let carries: Vec<Carry> = up.sources()[1].columns().collect();
    let of = |name| {
        let all = up.schema().attributes();
        carries[all.iter().position(|a| a.name() == name).unwrap()]
    };
    assert_eq!(of("gpstime"), Carry::Zeros);
    assert!(matches!(of("ScanAngle"), Carry::Rounded(_)));
    assert!(matches!(of("Intensity"), Carry::Same(_)));
}

/// The coordinates of a source of another scale are converted, whole steps
/// exactly and others with one warning for each source (DM-14); one that does
/// not fit names the source and the axis.
#[test]
fn coordinates() {
    let of = |s: Scaling| Arc::new(Schema::new(s, s, s));
    let points = |schema: &Arc<Schema>, x: Vec<i32>| {
        let zeros = Column::zeros(StorageType::I32, x.len());
        let flags = vec![0; x.len()];
        let columns = vec![x.into(), zeros.clone(), zeros];
        PointCloud::from_columns(Schema::clone(schema), columns, flags).unwrap()
    };
    let (cm, shifted, quarter) = (
        of(scaling(0.01, 0.0)),
        of(scaling(0.01, 0.03)),
        of(scaling(0.25, 0.0)),
    );
    let chunk = chunk_of(&cm, &shifted).unwrap();
    let out = chunk.sources()[1].convert(points(&shifted, vec![0, -3]));
    assert_eq!(out.unwrap().x(), [3, 0]);
    assert_eq!(told(&[&chunk]), []);
    let coarse = chunk_of(&quarter, &cm).unwrap();
    let out = coarse.sources()[1].convert(points(&cm, vec![96, 12, 13, -13]));
    assert_eq!(out.unwrap().x(), [4, 0, 1, -1]);
    // One for the source, whatever the chunks and what they convert to.
    let other = chunk_of(&of(scaling(0.5, 0.0)), &cm).unwrap();
    let warnings = told(&[&coarse, &coarse, &other]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].kind.name(), "CoordinatesRounded");
    let fine = chunk_of(&cm, &quarter).unwrap();
    let error = fine.sources()[1].convert(points(&quarter, vec![0, i32::MAX]));
    let text = error.unwrap_err().to_string();
    assert!(
        text.contains("other.las: the X coordinate 536870911.75"),
        "{text}"
    );
}

/// Only what is read is asked of a source, in the names of that source, and
/// what is not read is not checked.
#[test]
fn a_selection_reads_and_checks_what_it_names() {
    let d = |name| descriptor(name, 1, 0);
    let a = las("a.las", &[d("z"), descriptor("amp", 3, 0)], &[&[1, 2, 0]]);
    let b = las(
        "b.las",
        // And one that the first file lacks, and a byte without a descriptor.
        &[descriptor("amp", 9, 0), d("z"), d("other")],
        &[&[0, 0, 0, 0, 6, 7, 8]],
    );
    let (sa, sb) = (Arc::new(a.schema().clone()), Arc::new(b.schema().clone()));
    let sources = [(&a, &sa), (&b, &sb)].map(|(file, schema)| ChunkSource {
        location: file.location(),
        schema,
        only_buffer: false,
    });
    let of = |names: &[&str]| {
        let names = Selection::of(names.iter().copied());
        ChunkSchema::new(&sources, &names, &Selection::all())
    };
    let chunk = of(&["extrabytes_0", "Withheld"]).unwrap();
    let selection = chunk.sources()[1].selection();
    assert_eq!(
        selection,
        Selection::of(["X", "Y", "Z", "extrabytes_4", "Withheld"])
    );
    let points = read(&chunk, 1, &b);
    let names: Vec<_> = points
        .schema()
        .attributes()
        .iter()
        .map(Attribute::name)
        .collect();
    assert_eq!(names, ["X", "Y", "Z", "extrabytes_0"]);
    assert_eq!(bytes_of(&points, "extrabytes_0"), [6]);
    assert_eq!(told(&[&chunk]), []);
    of(&["amp"]).unwrap_err();

    // Points read otherwise are refused, not taken for others.
    let whole = b.read(0..1, &b.select(&Selection::all())).unwrap();
    let error = chunk.sources()[1].convert(whole).unwrap_err();
    assert!(matches!(error, Error::OtherPoints { .. }), "{error}");
    let half = scaling(0.5, 0.0);
    let scaled = b.select_scaled(&selection, [half; 3]);
    let error = chunk.sources()[1].convert(b.read(0..1, &scaled).unwrap());
    let text = error.unwrap_err().to_string();
    assert!(text.contains("'X' as i32 of scale 0.5"), "{text}");
}

/// Everything but what a run removes before it is used (EN-11): what is left out
/// neither stops the run nor is told of, and what only a later source has under a
/// generated name, which nobody could name, is.
#[test]
fn a_selection_of_all_but_some() {
    let d = |name| descriptor(name, 1, 0);
    let a = las(
        "a.las",
        &[d("keep"), descriptor("amp", 5, 0)],
        &[&[1, 2, 0, 0, 0]],
    );
    let b = las(
        "b.las",
        // One of another type, one that the first file lacks, and a byte
        // without a descriptor, which it lacks too.
        &[d("keep"), descriptor("amp", 9, 0), d("other")],
        &[&[5, 0, 0, 0, 0, 6, 7]],
    );
    let schemas = [&a, &b].map(|f| Arc::new(f.schema().clone()));
    let of = |selection: &Selection, chunk: &[usize]| {
        let files = [&a, &b];
        let sources: Vec<_> = chunk
            .iter()
            .map(|&i| ChunkSource {
                location: files[i].location(),
                schema: &schemas[i],
                only_buffer: false,
            })
            .collect();
        ChunkSchema::new(&sources, selection, selection)
    };
    // The byte without a descriptor fits nothing there.
    of(&Selection::all_but(["amp", "other"]), &[0, 1]).unwrap_err();
    of(&Selection::all(), &[1, 0]).unwrap_err();
    let without_amp = Selection::all_but(["amp"]);
    let chunk = of(&without_amp, &[1, 0]).unwrap();
    assert_eq!(told(&[&chunk]), []);
    assert_eq!(bytes_of(&read(&chunk, 1, &a), "keep"), [1]);
    assert!(chunk.schema().find("amp").is_none());
    assert!(chunk.schema().find("other").is_some());

    // One that only a later source has: told of unless it is left out.
    let c = las("c.las", &[d("keep")], &[&[1]]);
    let e = las("e.las", &[d("keep"), d("other"), d("z")], &[&[1, 2, 3]]);
    let schemas = [&c, &e].map(|f| Arc::new(f.schema().clone()));
    let sources = [(&c, &schemas[0]), (&e, &schemas[1])].map(|(file, schema)| ChunkSource {
        location: file.location(),
        schema,
        only_buffer: false,
    });
    let count = |names: &[&str]| {
        let selection = Selection::all_but(names.iter().copied());
        told(&[&ChunkSchema::new(&sources, &selection, &selection).unwrap()]).len()
    };
    assert_eq!(count(&[]), 2);
    assert_eq!(count(&["other"]), 1);
    // `z` is read as `extrabytes_2`, which means nothing in the first file.
    assert_eq!(count(&["other", "extrabytes_2"]), 1);
    assert_eq!(Selection::all_but(["X"; 0]), Selection::all());
}

/// A source that only fills the buffer: it does not decide the schema, it is
/// held to the rules for what is used there alone, and the rest reads as 0. Not
/// so when it turns out to hold a point of the chunk.
#[test]
fn a_neighbour_that_only_fills_the_buffer() {
    let own = schema([
        canonical::SCAN_ANGLE_RANK,
        Attribute::new("amp", StorageType::U16, Scaling::IDENTITY, ""),
    ]);
    let near = schema([
        canonical::SCAN_ANGLE,
        Attribute::new("amp", StorageType::F32, Scaling::IDENTITY, ""),
        Attribute::new("extra", StorageType::U8, Scaling::IDENTITY, ""),
    ]);
    let (a, b) = (location("own.las"), location("near.las"));
    // The neighbour comes first in the catalog.
    let make = |used: &Selection, only_buffer| {
        let near = ChunkSource {
            location: &b,
            schema: &near,
            only_buffer,
        };
        let own = ChunkSource {
            location: &a,
            schema: &own,
            only_buffer: false,
        };
        ChunkSchema::new(&[near, own], &Selection::all(), used)
    };
    let points = |angles: Vec<i16>, flags: Vec<u8>| {
        let n = flags.len();
        let mut columns = vec![Column::zeros(StorageType::I32, n); 3];
        columns.push(angles.into());
        // The other two are not asked for.
        let read = schema([canonical::SCAN_ANGLE]);
        PointCloud::from_columns(Schema::clone(&read), columns, flags).unwrap()
    };

    let chunk = make(&Selection::of(["Z"]), true).unwrap();
    assert_eq!(chunk.first(), 1);
    assert!(Arc::ptr_eq(chunk.schema(), &own));
    // 150 degrees do not fit where nothing uses them.
    let out = chunk.sources()[0].convert(points(vec![2500, 25000], vec![BUFFERED; 2]));
    let out = out.unwrap();
    assert_eq!(out.columns()[3].values(), Values::I8(&[15, 0]));
    assert_eq!(out.columns()[4].values(), Values::U16(&[0, 0]));
    assert_eq!(out.flags(), [BUFFERED; 2]);
    let warnings: Vec<_> = told(&[&chunk, &chunk])
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings[0].contains("'amp' reads as 0 in the buffer"),
        "{warnings:?}"
    );
    assert!(warnings[1].contains("'extra' is dropped"), "{warnings:?}");
    // A point that the chunk owns, outside the box of its file.
    let error = chunk.sources()[0].convert(points(vec![0, 0], vec![BUFFERED, 0]));
    let error = error.unwrap_err();
    assert!(matches!(error, Error::AttributeMisfit { .. }), "{error}");

    // What is used there is checked, and all of it when it is written.
    let error = make(&Selection::of(["amp"]), true).unwrap_err().to_string();
    assert!(error.contains("near.las together with own.las"), "{error}");
    make(&Selection::all(), true).unwrap_err();
    // A source that gives points decides when it is the first.
    let chunk = make(&Selection::of(["Z"]), false).unwrap();
    assert_eq!((chunk.first(), &**chunk.schema()), (0, &*near));

    // One that gives points of the chunk is held to every rule, whatever is used
    // of the buffer.
    let sources = [(&a, &own), (&b, &near)].map(|(location, schema)| ChunkSource {
        location,
        schema,
        only_buffer: false,
    });
    ChunkSchema::new(&sources, &Selection::all(), &Selection::of(["Z"])).unwrap_err();

    // An angle that is used does not fit, in the buffer or not.
    let ranks = schema([canonical::SCAN_ANGLE_RANK]);
    let steps = schema([canonical::SCAN_ANGLE]);
    let sources = [(&a, &ranks, false), (&b, &steps, true)];
    let sources = sources.map(|(location, schema, only_buffer)| ChunkSource {
        location,
        schema,
        only_buffer,
    });
    let convert = |used: &Selection, flags: u8| {
        let chunk = ChunkSchema::new(&sources, &Selection::all(), used).unwrap();
        chunk.sources()[1].convert(cloud(&steps, vec![25000i16].into(), flags))
    };
    convert(&Selection::of(["ScanAngle"]), BUFFERED).unwrap_err();
    convert(&Selection::of(["Z"]), 0).unwrap_err();
    convert(&Selection::of(["Z"]), BUFFERED).unwrap();
}

/// The warning of values that only buffer points lose does not hide that of
/// points of a chunk, in either order, and two attributes of one name are two.
#[test]
fn a_loss_in_the_buffer_does_not_hide_another() {
    let foo = |storage| schema([Attribute::new("foo", storage, Scaling::IDENTITY, "")]);
    let (a, b, c) = (foo(StorageType::U8), foo(StorageType::F32), schema([]));
    let names = ["a.las", "b.las", "c.las"].map(location);
    let chunk = |first: usize, only_buffer| {
        let schemas = [&a, &b, &c];
        let source = |i: usize, only_buffer| ChunkSource {
            location: &names[i],
            schema: schemas[i],
            only_buffer,
        };
        let sources = [source(first, false), source(1, only_buffer)];
        ChunkSchema::new(&sources, &Selection::all(), &Selection::of(["Z"])).unwrap()
    };
    // `foo` does not fit in the buffer of a.las; c.las has none.
    let (misfit, buffer, owned) = (chunk(0, true), chunk(2, true), chunk(2, false));
    for chunks in [[&misfit, &buffer, &owned], [&owned, &misfit, &buffer]] {
        let warnings = told(&[chunks[0], chunks[1], chunks[2], chunks[0]]);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let lost = warnings.iter().filter(|w| {
            matches!(
                w.kind,
                WarningKind::AttributeDropped {
                    only_buffer: false,
                    misfit: None,
                    ..
                }
            )
        });
        assert_eq!(lost.count(), 1, "{warnings:?}");
    }
    let text = told(&[&buffer])[0].to_string();
    assert!(
        text.contains("only fill the buffer of those of c.las"),
        "{text}"
    );

    let z = descriptor("z", 1, 0);
    let none = las("none.las", &[], &[&[]]);
    let two = las("two.las", &[z.clone(), z], &[&[1, 2]]);
    let warnings = told(&[&self::chunk(&[&none, &two]).unwrap()]);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
}

/// A generated name in a selection is that of the first source: what a later one
/// carries under the same name is not read, and neither refused nor told of.
#[test]
fn a_generated_name_is_that_of_the_first_source() {
    let z = descriptor("z", 1, 0);
    let a = las("a.las", std::slice::from_ref(&z), &[&[1]]);
    let nameless = las("b.las", &[descriptor("", 1, 0), z.clone()], &[&[8, 9]]);
    let other = las(
        "b.las",
        &[descriptor("intensity", 1, 0), z.clone()],
        &[&[8, 9]],
    );
    // A descriptor that has the name itself.
    let own = las("b.las", &[descriptor("extrabytes_0", 1, 0), z], &[&[8, 9]]);
    for b in [&nameless, &other, &own] {
        for only_buffer in [false, true] {
            let schemas = [a.schema(), b.schema()].map(|s| Arc::new(s.clone()));
            let sources = [
                ChunkSource {
                    location: a.location(),
                    schema: &schemas[0],
                    only_buffer: false,
                },
                ChunkSource {
                    location: b.location(),
                    schema: &schemas[1],
                    only_buffer,
                },
            ];
            let names = Selection::of(["extrabytes_0"]);
            let chunk = ChunkSchema::new(&sources, &names, &names).unwrap();
            assert_eq!(told(&[&chunk]), []);
            assert_eq!(bytes_of(&read(&chunk, 1, b), "extrabytes_0"), [9]);
        }
    }
    // Nor when the first source has nothing of that name; and in the buffer of a
    // run that writes every attribute, what the name means there is not the bytes.
    let (b, empty) = (Arc::new(nameless.schema().clone()), schema([]));
    let with_z = Arc::new(a.schema().clone());
    let names = Selection::of(["extrabytes_0"]);
    for (first, only_buffer, read, count) in [
        (&empty, false, &names, 0),
        (&with_z, true, &Selection::all(), 1),
    ] {
        let sources = [
            (a.location(), first, false),
            (nameless.location(), &b, only_buffer),
        ];
        let sources = sources.map(|(location, schema, only_buffer)| ChunkSource {
            location,
            schema,
            only_buffer,
        });
        let chunk = ChunkSchema::new(&sources, read, &names).unwrap();
        assert_eq!(told(&[&chunk]).len(), count);
    }
    // Written, the bytes without a name are lost, which is refused; named in the
    // selection by a name of their own, what the first source lacks is told of.
    chunk(&[&a, &nameless]).unwrap_err();
    let sources = [&a, &own].map(|f| (f.location(), Arc::new(f.schema().clone())));
    let empty = schema([]);
    let sources = [(sources[0].0, &empty), (sources[1].0, &sources[1].1)];
    let sources = sources.map(|(location, schema)| ChunkSource {
        location,
        schema,
        only_buffer: false,
    });
    let names = Selection::of(["extrabytes_0"]);
    let chunk = ChunkSchema::new(&sources, &names, &names).unwrap();
    assert_eq!(told(&[&chunk]).len(), 1);
}

/// Points that lack what was asked for are refused, and flags that were not
/// asked for do not get into the chunk.
#[test]
fn points_are_those_asked_for() {
    let path = golden::path("tests/data/synthetic/formats/las1.4_pdrf6.las");
    let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
    let own = Arc::new(file.schema().clone());
    let source = ChunkSource {
        location: file.location(),
        schema: &own,
        only_buffer: false,
    };
    let names = Selection::of(["Withheld", "UserData"]);
    let chunk = ChunkSchema::new(&[source], &names, &names).unwrap();
    let convert = |names: &[&str]| {
        let selected = file.select(&Selection::of(names.iter().copied()));
        let mut cloud = file.read(0..5, &selected).unwrap();
        let bits = cloud.schema().flags().fold(0, |bits, f| bits | f.mask());
        cloud.flags_mut().fill(bits);
        chunk.sources()[0].convert(cloud)
    };
    let out = convert(&["Withheld", "Synthetic", "Overlap", "UserData"]).unwrap();
    assert_eq!(out.flags(), [Flag::Withheld.mask(); 5]);
    // Every attribute and one flag: the schema is not that of the source, whose
    // other flags were not asked for.
    let mut every = own
        .attributes()
        .iter()
        .map(|a| a.name())
        .collect::<Vec<_>>();
    every.push("Withheld");
    let every = Selection::of(every);
    let cut = ChunkSchema::new(&[source], &every, &every).unwrap();
    assert_eq!(cut.schema().attributes(), own.attributes());
    assert_eq!(cut.schema().flags().collect::<Vec<_>>(), [Flag::Withheld]);
    for (given, what) in [
        (["UserData", "Overlap"], "a flag is missing"),
        // Stored as `u8` too.
        (["Classification", "Withheld"], "'Classification' as u8"),
    ] {
        let text = convert(&given).unwrap_err().to_string();
        assert!(text.contains(what), "{text}");
    }
}

/// Batches give what the whole gives, the marks of the engine stay, and so do
/// the header fields and the CRS of the cloud.
#[test]
fn batches_marks_and_header() {
    let path = golden::path("tests/data/synthetic/formats/las1.4_pdrf6.las");
    let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
    let path = golden::path("tests/data/synthetic/formats/las1.2_pdrf1.las");
    let first = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
    let chunk = chunk(&[&first, &file]).unwrap();
    let source = &chunk.sources()[1];
    let selected = file.select(&source.selection());
    let crs = Crs::from_codes(Some(26917), None);
    let read = |range| {
        let mut cloud = file.read(range, &selected).unwrap();
        cloud.flags_mut().iter_mut().for_each(|f| *f |= ENGINE);
        *cloud.header_mut() = file.cloud_header().unwrap();
        cloud.set_crs(Some(crs.clone()));
        source.convert(cloud).unwrap()
    };
    let n = file.point_count();
    let whole = read(0..n);
    assert!(whole.flags().iter().all(|f| f & ENGINE == ENGINE));
    assert!(whole.flags().iter().all(|&f| !Flag::Overlap.is_set(f)));
    assert_eq!(whole.header(), &file.cloud_header().unwrap());
    assert_eq!(whole.crs(), Some(&crs));
    let parts = [read(0..7), read(7..n)];
    for (i, column) in whole.columns().iter().enumerate() {
        let joined = parts.iter().flat_map(|p| p.columns()[i].as_bytes());
        assert!(joined.eq(column.as_bytes()));
    }
    assert_eq!(read(0..0).len(), 0);
    // Opaque bytes of no point.
    let width = NonZeroU16::new(3).unwrap();
    assert!(Column::zeros(StorageType::Bytes(width), 0).is_empty());
}
