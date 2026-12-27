//! Random schemas and points written as LAS and as LAZ, read again and
//! compared (plan P1-4): the writer's equivalent of a fuzz target. Every
//! format that is written, any set of its attributes, extra bytes of every
//! type, scaled or not, opaque with a descriptor or without, any records and
//! any number of points, values drawn from the ends of their fields as often
//! as from within, clouds cut in any pieces. What the reader gives back is
//! compared with what was written, never with what the writer meant.

use std::io::Cursor;
use std::num::NonZeroU16;

use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};
use lasrust_core::cloud::{Header, PointCloud};
use lasrust_core::column::Column;
use lasrust_core::flags::{ENGINE, Flag};
use lasrust_core::record::Record;
use lasrust_core::schema::Schema;
use lasrust_io::Location;
use lasrust_io::las::{LasContent, LasOptions, LasPlan, LasWriter, Piece};

use super::writer::{all_records, reopen};
use super::{golden, read_all};

/// xorshift64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        // The high bits: the low ones of xorshift repeat.
        (self.next() >> 11) % n
    }
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
    /// A whole number of `low..=high`, one in three at an end or beside 0.
    fn within(&mut self, low: i64, high: i64) -> i64 {
        let ends = [low, high, 0, low.max(-1), high.min(1)];
        if self.chance(3) {
            ends[self.below(5) as usize].clamp(low, high)
        } else {
            let span = (i128::from(high) - i128::from(low) + 1) as u128;
            (i128::from(low) + (u128::from(self.next()) % span) as i128) as i64
        }
    }
    fn float(&mut self) -> f64 {
        match self.below(6) {
            0 => -0.0,
            1 => f64::INFINITY,
            2 => f64::MAX,
            // Any bits but a NaN, which does not compare equal.
            _ => Some(f64::from_bits(self.next()))
                .filter(|v| !v.is_nan())
                .unwrap_or(0.5),
        }
    }
    fn scaling(&mut self) -> Scaling {
        let scales = [1.0, 0.01, 0.001, 0.3048, 1e-9, -2.5, 1e12];
        let offsets = [0.0, -0.0, 0.1, 500_000.005, -9e9];
        let pick = |v: &[f64], r: u64| v[r as usize % v.len()];
        Scaling::new(pick(&scales, self.next()), pick(&offsets, self.next())).unwrap()
    }
}

/// Whole numbers of a storage type within `low..=high`, or any it holds.
fn column(r: &mut Random, storage: StorageType, n: usize, range: Option<(i64, i64)>) -> Column {
    macro_rules! whole {
        ($t:ty) => {{
            let (low, high) = range.unwrap_or((<$t>::MIN as i64, <$t>::MAX as i64));
            let v: Vec<$t> = (0..n).map(|_| r.within(low, high) as $t).collect();
            v.into()
        }};
    }
    match storage {
        StorageType::U8 => whole!(u8),
        StorageType::I8 => whole!(i8),
        StorageType::U16 => whole!(u16),
        StorageType::I16 => whole!(i16),
        StorageType::U32 => whole!(u32),
        StorageType::I32 => whole!(i32),
        StorageType::I64 => whole!(i64),
        StorageType::U64 => (0..n).map(|_| r.next()).collect::<Vec<u64>>().into(),
        StorageType::F64 => (0..n).map(|_| r.float()).collect::<Vec<f64>>().into(),
        StorageType::F32 => {
            let v: Vec<f32> = (0..n).map(|_| r.float() as f32).collect();
            v.into()
        }
        StorageType::Bytes(w) => {
            let bytes = (0..n * usize::from(w.get())).map(|_| r.next() as u8);
            Column::from_bytes(w, bytes.collect()).unwrap()
        }
    }
}

/// The attributes of LAS of a format and the range of each (LAS 1.4 R15).
fn fields(format: u8) -> Vec<(Attribute, Option<(i64, i64)>)> {
    let new = format >= 6;
    let mut out = vec![
        (canonical::INTENSITY, None),
        (
            canonical::RETURN_NUMBER,
            Some((0, if new { 15 } else { 7 })),
        ),
        (
            canonical::NUMBER_OF_RETURNS,
            Some((0, if new { 15 } else { 7 })),
        ),
        (
            canonical::CLASSIFICATION,
            Some((0, if new { 255 } else { 31 })),
        ),
        (canonical::USER_DATA, None),
        (canonical::POINT_SOURCE_ID, None),
        if new {
            (canonical::SCAN_ANGLE, Some((-30_000, 30_000)))
        } else {
            (canonical::SCAN_ANGLE_RANK, Some((-90, 90)))
        },
    ];
    if new {
        out.push((canonical::SCANNER_CHANNEL, Some((0, 3))));
    }
    if ![0, 2].contains(&format) {
        out.push((canonical::GPS_TIME, None));
    }
    if [2, 3, 7, 8].contains(&format) {
        out.extend([canonical::R, canonical::G, canonical::B].map(|a| (a, None)));
    }
    if format == 8 {
        out.push((canonical::NIR, None));
    }
    out
}

/// A random extra-bytes attribute.
fn extra(r: &mut Random, i: usize) -> Attribute {
    use StorageType::*;
    let name = format!("e{i}{}", "é".repeat(r.below(14) as usize));
    let types = [U8, I8, U16, I16, U32, I32, U64, I64, F32, F64];
    if !r.chance(4) {
        let storage = types[r.below(10) as usize];
        let scaling = if r.chance(2) {
            r.scaling()
        } else {
            Scaling::IDENTITY
        };
        return Attribute::new(name, storage, scaling, "é".repeat(r.below(16) as usize));
    }
    // An opaque one, of type 0 or 11 to 30, with fields that no reader reads.
    let mut d = [0u8; 192];
    for b in &mut d {
        *b = r.next() as u8;
    }
    d[4..36].fill(0);
    d[4..4 + name.len()].copy_from_slice(name.as_bytes());
    d[160..192].fill(0);
    if r.chance(2) {
        d[2] = 0;
        d[3] = 1 + r.below(255) as u8;
    } else {
        d[2] = 11 + r.below(20) as u8;
    }
    let width = NonZeroU16::new(lasrust_core::extra_bytes_size(&d) as u16).unwrap();
    Attribute::extra_bytes(name, width, Some(d), "").unwrap()
}

fn records(r: &mut Random) -> Vec<Record> {
    let n = r.below(4);
    let mut out: Vec<Record> = (0..n)
        .map(|i| {
            let payload = (0..r.below(300)).map(|_| r.next() as u8).collect();
            Record::new("someone", i as u16, r.chance(3), payload)
        })
        .collect();
    out.sort_by_key(|r| r.extended);
    out
}

#[test]
fn random_files_are_read_as_they_were_written() {
    let mut r = Random(0x1234_5678_9ABC_DEF1);
    let mut formats = [0; 9];
    for round in 0..600 {
        let format = [0, 1, 2, 3, 6, 7, 8][r.below(7) as usize];
        formats[usize::from(format)] += 1;
        let n = match r.below(10) {
            0 => 0,
            1 => 1,
            2 => 2000,
            _ => 2 + r.below(150) as usize,
        };
        let mut schema = Schema::new(r.scaling(), r.scaling(), r.scaling());
        let mut columns: Vec<Column> = (0..3)
            .map(|_| column(&mut r, StorageType::I32, n, None))
            .collect();
        for (attribute, range) in fields(format) {
            if r.chance(6) {
                continue;
            }
            columns.push(column(&mut r, attribute.storage(), n, range));
            schema.push(attribute).unwrap();
        }
        for flag in Flag::ALL {
            if (format >= 6 || flag != Flag::Overlap) && !r.chance(6) {
                schema.add_flag(flag).unwrap();
            }
        }
        let count = if r.chance(3) { 0 } else { r.below(12) as usize };
        for i in 0..count {
            let attribute = extra(&mut r, i);
            columns.push(column(&mut r, attribute.storage(), n, None));
            schema.push(attribute).unwrap();
        }
        // Bytes that nothing describes, anywhere among the attributes.
        if r.chance(3) {
            let width = NonZeroU16::new(1 + r.below(40) as u16).unwrap();
            let a = Attribute::extra_bytes("undescribed", width, None, "").unwrap();
            columns.push(column(&mut r, a.storage(), n, None));
            schema.push(a).unwrap();
            if r.chance(2) {
                let attribute = extra(&mut r, count);
                columns.push(column(&mut r, attribute.storage(), n, None));
                schema.push(attribute).unwrap();
            }
        }
        // Every bit of the flags column, the marks of the engine too.
        let flags: Vec<u8> = (0..n).map(|_| r.next() as u8).collect();
        let cloud = PointCloud::from_columns(schema, columns, flags).unwrap();
        let header = Header {
            records: records(&mut r).into(),
            ..Header::default()
        };
        for compressed in [false, true] {
            let options = LasOptions {
                version: None,
                pdrf: Some(format),
                compressed,
            };
            let plan = LasPlan::new(
                &options,
                &LasContent {
                    location: &Location::local("random.las"),
                    schema: cloud.schema(),
                    crs: None,
                    header: &header,
                    source: None,
                    extended_source: false,
                    single_source: true,
                    timed_sources: &[],
                    most_points: None,
                    changed: &[],
                },
            )
            .unwrap_or_else(|e| panic!("{round}: {e}"));
            assert_eq!(plan.warnings(), []);
            let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
            // Any pieces.
            let mut at = 0;
            while at < n {
                let end = (at + 1 + r.below(200) as usize).min(n);
                writer
                    .write(&plan.encode(Piece::default(), &cloud, at..end).unwrap())
                    .unwrap();
                at = end;
            }
            let file = reopen(writer.finish(n as u64).unwrap().0.into_inner());
            let what = format!("round {round}, format {format}, compressed {compressed}");
            assert_eq!(file.header().point_format().id(), format, "{what}");
            compare(&cloud, &read_all(&file), &what);
            let mut kept = all_records(&file);
            kept.retain(|r| r.user() == b"someone");
            assert_eq!(kept, header.records[..], "{what}");
        }
    }
    assert!(
        [0, 1, 2, 3, 6, 7, 8]
            .iter()
            .all(|&f: &usize| formats[f] > 40)
    );
}

/// Every attribute and flag written is read with its values, its scale and
/// offset and its description; what the format has and the points had not is
/// 0; and nothing else is read.
fn compare(written: &PointCloud, read: &PointCloud, what: &str) {
    let (a, b) = (written.schema(), read.schema());
    let mut found = 0;
    for (i, attribute) in a.attributes().iter().enumerate() {
        let name = attribute.name();
        // The one that nothing describes has the name of its place.
        let j = if name == "undescribed" {
            b.attributes().len() - 1
        } else {
            b.attributes()
                .iter()
                .position(|x| x.name() == name)
                .unwrap_or_else(|| panic!("{what}: {name} is not read"))
        };
        let other = &b.attributes()[j];
        assert_eq!(written.columns()[i], read.columns()[j], "{what} {name}");
        assert_eq!(attribute.scaling(), other.scaling(), "{what} {name}");
        assert_eq!(attribute.descriptor(), other.descriptor(), "{what} {name}");
        if !super::cases::is_canonical(name) && attribute.storage().is_numeric() {
            let long = attribute.description().len() > 32;
            let expected = if long {
                "é".repeat(15)
            } else {
                attribute.description().to_owned()
            };
            assert_eq!(other.description(), expected, "{what} {name}");
        }
        found += 1;
    }
    for (j, attribute) in b.attributes().iter().enumerate() {
        if a.find(attribute.name()).is_none() && !attribute.name().starts_with("extrabytes_") {
            assert!(super::cases::is_canonical(attribute.name()), "{what}");
            let bytes = read.columns()[j].as_bytes();
            assert!(bytes.iter().all(|&b| b == 0), "{what} {}", attribute.name());
        }
    }
    let mask = a.flags().fold(0, |m, f| m | f.mask());
    let expected: Vec<u8> = written.flags().iter().map(|f| f & mask & !ENGINE).collect();
    assert_eq!(read.flags(), expected, "{what}");
    assert_eq!(found, a.attributes().len());
    if !written.is_empty() {
        assert!(golden::bounds(read).is_some());
    }
}
