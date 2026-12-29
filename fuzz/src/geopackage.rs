//! The body of the fuzz target of the GeoPackage writer (QR-8, IO-72): a layer
//! and features made of the bytes of an input, through the public interface of
//! `lasrust-core` and `lasrust-io`.
//!
//! The property is that the writer refuses exactly the layers and features that
//! it says it does, holds little more than what it writes, and writes a
//! database from which the reader below, which shares nothing with the writer,
//! gets what it was given: every coordinate and number bit for bit, the texts
//! and the numbers of the features, whatever pieces they came in and were taken
//! back and whatever the memory at the end. And that every page of the file is
//! used, once.
//!
//! This file is compiled into the tests of `lasrust-io` on stable as well
//! (`crates/lasrust-io/tests/geopackage/hostile.rs`). It uses nothing but the
//! public interface of `lasrust-io` and `lasrust-core`, `budget.rs` and `vectors.rs`.

use std::io::Cursor;

use lasrust_core::vector::{
    Feature, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon, Position,
};
use lasrust_io::Location;
use lasrust_io::geopackage::{GeoPackagePlan, GeoPackageWriter};

use super::budget::{Budget, Meter};
use super::vectors::{Bytes, MOST};

/// Of encoding features, per byte that they become: a buffer that doubles as it
/// grows holds 3 for a moment.
const ENCODED: Budget = Budget::new(3);

/// Whether a table can have the names of a layer.
fn is_held(layer: &Layer) -> bool {
    let name = layer.name().to_ascii_lowercase();
    let kept = ["sqlite_", "gpkg_", "rtree_"];
    let mut fields: Vec<_> = layer.fields().iter().collect();
    fields.sort_by_key(|field| field.name.to_ascii_lowercase());
    (1..=255).contains(&name.len())
        && !name.contains('\0')
        && !kept.iter().any(|kept| name.starts_with(kept))
        && !fields.iter().any(|field| field.name.contains('\0'))
        && !(fields.windows(2)).any(|two| two[0].name.eq_ignore_ascii_case(&two[1].name))
}

/// Writes what an input stands for, and reads it back. Returns the number of
/// features of the file, `None` for a layer that is refused.
pub fn write(data: &[u8], meter: Meter) -> Option<u64> {
    let mut bytes = Bytes(data);
    let layer = bytes.layer()?;
    let memory = [100, 3_000, 40_000, 1 << 20][bytes.below(4)];
    let location = Location::local("a.gpkg");
    let plan = match GeoPackagePlan::new(&location, layer.clone()) {
        Ok(plan) => plan,
        Err(error) => {
            assert!(!is_held(&layer), "a good layer is refused: {error}");
            return None;
        }
    };
    assert!(is_held(&layer), "a layer that is no table is written");
    let [out, scratch] = [(); 2].map(|()| Cursor::new(Vec::new()));
    let mut writer = GeoPackageWriter::create(&plan, out, scratch).expect("an empty file");
    let mut expected: Vec<Feature> = Vec::new();
    let mut made = 0;
    while !bytes.0.is_empty() && made < MOST {
        let how = bytes.next();
        let n = usize::from(how % 8);
        let mut piece: Vec<_> = (0..n).map(|_| bytes.feature(&layer)).collect();
        made += n + 1;
        // Their own numbers, or those of the writer.
        let first = (how & 8 != 0).then(|| bytes.word() >> 1);
        if how & 16 != 0 {
            for feature in &mut piece {
                feature.id = Some(bytes.word() >> 1);
            }
        }
        let mut encoded = None;
        let peak = meter(&mut || encoded = Some(plan.encode(&piece)));
        let encoded = encoded.expect("a meter runs the work it is given");
        let good = piece.iter().all(|feature| layer.check(feature).is_ok());
        let mut encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => {
                assert!(!good, "a good feature is refused: {error}");
                assert!(error.to_string().len() < 1_000, "{error}");
                continue;
            }
        };
        assert!(good, "a feature that departs from its layer is written");
        assert_eq!(encoded.count(), n as u64);
        let kept = encoded.take_bytes();
        if let Some(peak) = peak {
            ENCODED.check("encoding features", peak, kept.len());
        }
        encoded.put_bytes(kept);

        let mark = writer.mark();
        let numbered = piece.iter().any(|feature| feature.id.is_some());
        // Whether those before have numbers: a file has them all or none.
        let before = expected.first().map(|feature| feature.id.is_some());
        let other = |numbered: bool| before.is_some_and(|before| before != numbered);
        // Each its own number, or none.
        let each = (first.is_some() && how & 96 == 32).then(|| {
            let mut one = || (bytes.next() & 3 > 0).then(|| bytes.word() >> 1);
            (0..n).map(|_| one()).collect::<Vec<_>>()
        });
        if let Some(each) = each {
            if let Err(error) = writer.write_as(&encoded, &each) {
                assert!(numbered || other(true), "{error}");
                continue;
            }
            for (mut feature, id) in piece.into_iter().zip(each) {
                feature.id = id;
                if id.is_some() {
                    expected.push(feature);
                }
            }
            continue;
        }
        let result = match first {
            Some(first) => writer.write_numbered(&encoded, first),
            None => writer.write(&encoded),
        };
        if let Err(error) = result {
            let beyond = first.is_some_and(|first| first + n as u64 > 1 << 63);
            let mixed = other(first.is_some() || numbered);
            assert!(
                n > 0 && (first.is_some() && numbered || beyond || mixed),
                "{error}"
            );
            continue;
        }
        if how & 32 != 0 && how & 64 != 0 {
            writer.take_back(&mark).expect("a mark of this writer");
            continue;
        }
        for (i, feature) in piece.iter_mut().enumerate() {
            feature.id = first.map(|first| first + i as u64).or(feature.id);
        }
        expected.append(&mut piece);
    }
    let count = expected.len() as u64;
    // Features without numbers have the keys from 1 on.
    for (key, feature) in (1..).zip(&mut expected) {
        feature.id.get_or_insert(key);
    }
    expected.sort_by_key(|feature| feature.id);
    let twice = expected.windows(2).any(|two| two[0].id == two[1].id);
    let (out, written) = match writer.finish_within(count, memory) {
        Ok(ended) => ended,
        Err(error) => {
            assert!(twice, "{error}");
            return None;
        }
    };
    assert!(!twice, "two features with one number are written");
    let file = out.into_inner();
    assert_eq!(file.len() as u64, written.bytes);
    compare(&file, &layer, &expected);
    Some(written.features)
}

/// Compares a file with what it was made of, in the order of the numbers.
pub fn compare(file: &[u8], layer: &Layer, features: &[Feature]) {
    let database = Database::open(file);
    let table = |name: &str| {
        let made = database.schema.iter();
        let made: Vec<_> = made
            .filter(|made| made.0 == "table" && made.1 == name)
            .collect();
        assert_eq!(made.len(), 1, "{name}");
        (made[0].2, made[0].3.as_str())
    };
    let name = layer.name();
    let (root, sql) = table(name);
    let has_z = layer.has_z();

    let (contents, _) = table("gpkg_contents");
    let contents = database.table(contents);
    assert_eq!(contents.len(), 1);
    let text = |cell: &Cell| match cell {
        Cell::Text(text) => text.clone(),
        other => panic!("{other:?} is no text"),
    };
    let held = &contents[0].1;
    assert_eq!([0, 1, 2].map(|i| text(&held[i])), [name, "features", name]);
    let boxes = features
        .iter()
        .flat_map(|feature| feature.geometry.lines())
        .flatten();
    let extent = boxes.map(|at| [at.x, at.y, at.x, at.y]).reduce(join);
    let extent = match extent {
        Some(extent) => extent.map(Cell::Real),
        None => [Cell::Null, Cell::Null, Cell::Null, Cell::Null],
    };
    assert_eq!(held[5..9], extent);
    let srs = &held[9];
    let (systems, _) = table("gpkg_spatial_ref_sys");
    let systems = database.table(systems);
    let Cell::Integer(srs_id) = srs else {
        panic!("{srs:?}");
    };
    assert!(systems.iter().any(|(id, _)| id == srs_id));
    if layer.crs().is_none() {
        assert_eq!(*srs_id, -1);
    }

    let (columns, _) = table("gpkg_geometry_columns");
    let columns = database.table(columns);
    assert_eq!(columns.len(), 1);
    let held = &columns[0].1;
    assert_eq!(text(&held[0]), name);
    let geometry = text(&held[1]);
    let kind = layer.geometry().name().to_uppercase();
    assert_eq!(text(&held[2]), kind);
    assert_eq!(held[3], *srs);
    assert_eq!(
        held[4..],
        [Cell::Integer(i64::from(has_z)), Cell::Integer(0)]
    );

    // The statement has the names, each once, in the order of the values.
    let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let mut rest = sql
        .strip_prefix(&format!("CREATE TABLE {} (", quoted(name)))
        .expect("a name");
    let key = rest
        .split_once(" INTEGER PRIMARY KEY NOT NULL, ")
        .expect("a key");
    let key = (key.0.to_owned(), key.1);
    rest = key
        .1
        .strip_prefix(&format!("{} {kind}", quoted(&geometry)))
        .expect("a geometry");
    for field in layer.fields() {
        let of = match field.field_type {
            FieldType::Integer => "INTEGER",
            FieldType::Real => "REAL",
            FieldType::Text => "TEXT",
        };
        assert!(key.0.to_lowercase() != quoted(&field.name).to_lowercase());
        assert!(!geometry.eq_ignore_ascii_case(&field.name));
        rest = rest
            .strip_prefix(&format!(", {} {of}", quoted(&field.name)))
            .expect("a field");
    }
    assert_eq!(rest, ")");

    let rows = database.table(root);
    assert_eq!(rows.len(), features.len());
    for ((id, row), feature) in rows.iter().zip(features) {
        assert_eq!(Some(*id as u64), feature.id);
        assert_eq!(row[0], Cell::Null, "the key stands in the table");
        let Cell::Blob(blob) = &row[1] else {
            panic!("{:?} is no geometry", row[1]);
        };
        let mut wkb = Wkb::open(blob, *srs_id, &feature.geometry);
        let geometry = wkb.geometry(has_z);
        assert!(wkb.0.is_empty());
        let values = row[2..].iter().map(|cell| match cell {
            Cell::Null => FieldValue::Missing,
            Cell::Integer(value) => FieldValue::Integer(*value),
            Cell::Real(value) => FieldValue::Real(*value),
            Cell::Text(text) => FieldValue::Text(text.clone()),
            Cell::Blob(_) => panic!("an attribute of bytes"),
        });
        let found = Feature {
            id: feature.id,
            geometry,
            values: values.collect(),
        };
        let mut given = feature.clone();
        for value in &mut given.values {
            if matches!(value, FieldValue::Real(real) if !real.is_finite()) {
                *value = FieldValue::Missing;
            }
        }
        // What is printed of a number is that number and no other, and -0 is not 0.
        assert_eq!(format!("{found:?}"), format!("{given:?}"));
    }
}

fn join(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// The bytes of a geometry that were not read.
struct Wkb<'a>(&'a [u8]);

impl<'a> Wkb<'a> {
    /// Reads the head, whose box is that of the geometry.
    fn open(blob: &'a [u8], srs: i64, of: &Geometry) -> Self {
        assert_eq!(&blob[..3], b"GP\0");
        let mut wkb = Self(&blob[4..]);
        assert_eq!(i64::from(wkb.word() as i32), srs);
        match blob[3] {
            1 => assert_eq!(of.geometry_type(), GeometryType::Point),
            3 => {
                let [x0, x1, y0, y1] = std::array::from_fn(|_| wkb.real());
                let boxes = of.lines().flatten().map(|at| [at.x, at.y, at.x, at.y]);
                assert_eq!(Some([x0, y0, x1, y1]), boxes.reduce(join));
            }
            flags => panic!("{flags}"),
        }
        wkb
    }

    fn take(&mut self, n: usize) -> &'a [u8] {
        let (now, rest) = self.0.split_at(n);
        self.0 = rest;
        now
    }

    fn word(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().expect("four bytes"))
    }

    fn real(&mut self) -> f64 {
        f64::from_le_bytes(self.take(8).try_into().expect("eight bytes"))
    }

    fn position(&mut self, has_z: bool) -> Position {
        Position {
            x: self.real(),
            y: self.real(),
            z: has_z.then(|| self.real()),
        }
    }

    fn line(&mut self, has_z: bool) -> Vec<Position> {
        (0..self.word()).map(|_| self.position(has_z)).collect()
    }

    fn geometry(&mut self, has_z: bool) -> Geometry {
        assert_eq!(self.take(1), [1]);
        let kind = self.word();
        assert_eq!(kind / 1000, u32::from(has_z));
        match kind % 1000 {
            1 => Geometry::Point(self.position(has_z)),
            2 => Geometry::LineString(self.line(has_z)),
            3 => {
                let mut rings: Vec<_> = (0..self.word()).map(|_| self.line(has_z)).collect();
                let outer = rings.remove(0);
                Geometry::Polygon(Polygon {
                    outer,
                    holes: rings,
                })
            }
            6 => {
                let parts = (0..self.word()).map(|_| match self.geometry(has_z) {
                    Geometry::Polygon(polygon) => polygon,
                    other => panic!("{other:?} in polygons"),
                });
                Geometry::MultiPolygon(parts.collect())
            }
            kind => panic!("geometry {kind}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

/// The type, the name, the root and the statement of what a database has.
type Made = (String, String, u32, String);

struct Database<'a> {
    file: &'a [u8],
    schema: Vec<Made>,
}

fn big(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |value, byte| value << 8 | u64::from(*byte))
}

/// A number, and what is left after it.
fn varint(bytes: &[u8]) -> (u64, &[u8]) {
    let mut value = 0;
    for (i, &byte) in bytes[..9.min(bytes.len())].iter().enumerate() {
        if i == 8 {
            return (value << 8 | u64::from(byte), &bytes[9..]);
        }
        value = value << 7 | u64::from(byte & 0x7F);
        if byte < 0x80 {
            return (value, &bytes[i + 1..]);
        }
    }
    panic!("a number that does not end")
}

const PAGE: usize = 4096;

impl<'a> Database<'a> {
    /// Reads the head and the schema, and finds every page once.
    fn open(file: &'a [u8]) -> Self {
        assert_eq!(&file[..16], b"SQLite format 3\0");
        assert_eq!(big(&file[16..18]) as usize, PAGE);
        assert_eq!(file[18..24], [1, 1, 0, 64, 32, 32]);
        assert_eq!(big(&file[28..32]) as usize * PAGE, file.len());
        assert_eq!(file[24..28], file[92..96]);
        assert_eq!(&file[68..72], b"GPKG");
        assert_eq!(big(&file[60..64]), 10_200);
        let mut database = Self {
            file,
            schema: Vec::new(),
        };
        let mut used = Vec::new();
        for (_, row) in database.walk(1, &mut used) {
            let [
                Cell::Text(of),
                Cell::Text(name),
                Cell::Text(_),
                Cell::Integer(root),
                sql,
            ] = &row[..]
            else {
                panic!("{row:?}");
            };
            let sql = match sql {
                Cell::Text(sql) => sql.clone(),
                _ => String::new(),
            };
            let root = *root as u32;
            match of.as_str() {
                "table" => drop(database.walk(root, &mut used)),
                "index" => {
                    let page = database.page(root);
                    assert_eq!((page[0], big(&page[3..5])), (10, 1));
                    used.push(root);
                }
                of => panic!("{of}"),
            }
            database.schema.push((of.clone(), name.clone(), root, sql));
        }
        used.sort_unstable();
        assert!(used.into_iter().eq(1..=(file.len() / PAGE) as u32));
        database
    }

    fn page(&self, number: u32) -> &'a [u8] {
        &self.file[(number as usize - 1) * PAGE..][..PAGE]
    }

    fn table(&self, root: u32) -> Vec<(i64, Vec<Cell>)> {
        self.walk(root, &mut Vec::new())
    }

    /// The rows of a table, and the pages that it uses.
    fn walk(&self, root: u32, used: &mut Vec<u32>) -> Vec<(i64, Vec<Cell>)> {
        let mut rows = Vec::new();
        self.node(root, None, &mut rows, used);
        assert!(rows.windows(2).all(|two| two[0].0 < two[1].0));
        rows
    }

    /// Returns how many levels are below.
    fn node(
        &self,
        number: u32,
        most: Option<i64>,
        rows: &mut Vec<(i64, Vec<Cell>)>,
        used: &mut Vec<u32>,
    ) -> usize {
        used.push(number);
        let page = self.page(number);
        let head = &page[if number == 1 { 100 } else { 0 }..];
        let cells = big(&head[3..5]) as usize;
        let start = big(&head[5..7]) as usize;
        let size = if head[0] == 5 { 12 } else { 8 };
        assert!(page.len() - head.len() + size + 2 * cells <= start);
        let places: Vec<_> = head[size..][..2 * cells]
            .chunks(2)
            .map(|at| big(at) as usize)
            .collect();
        assert!(places.iter().all(|at| *at >= start));
        let levels = match head[0] {
            5 => {
                assert!(cells > 0, "a node of one child");
                let mut levels = Vec::new();
                for at in places {
                    let key = varint(&page[at + 4..]).0 as i64;
                    levels.push(self.node(big(&page[at..][..4]) as u32, Some(key), rows, used));
                    assert_eq!(rows.last().expect("a row").0, key);
                }
                levels.push(self.node(big(&head[8..12]) as u32, most, rows, used));
                assert!(levels.iter().all(|level| *level == levels[0]));
                levels[0] + 1
            }
            13 => {
                for at in places {
                    let (length, rest) = varint(&page[at..]);
                    let (id, rest) = varint(rest);
                    rows.push((
                        id as i64,
                        record(&self.payload(length as usize, rest, used)),
                    ));
                }
                0
            }
            kind => panic!("a page of kind {kind}"),
        };
        assert!(most.is_none_or(|most| rows.last().is_some_and(|row| row.0 <= most)));
        levels
    }

    fn payload(&self, length: usize, rest: &[u8], used: &mut Vec<u32>) -> Vec<u8> {
        if length <= PAGE - 35 {
            return rest[..length].to_vec();
        }
        let least = (PAGE - 12) * 32 / 255 - 23;
        let local = least + (length - least) % (PAGE - 4);
        let local = if local <= PAGE - 35 { local } else { least };
        let mut out = rest[..local].to_vec();
        let mut next = big(&rest[local..][..4]) as u32;
        while next != 0 {
            used.push(next);
            let page = self.page(next);
            next = big(&page[..4]) as u32;
            out.extend_from_slice(&page[4..][..(length - out.len()).min(PAGE - 4)]);
        }
        assert_eq!(out.len(), length);
        out
    }
}

fn record(bytes: &[u8]) -> Vec<Cell> {
    let (size, _) = varint(bytes);
    let (mut head, mut body) = bytes.split_at(size as usize);
    head = varint(head).1;
    let mut cells = Vec::new();
    while !head.is_empty() {
        let (kind, rest) = varint(head);
        head = rest;
        let length = match kind {
            0 | 8 | 9 => 0,
            1..=4 => kind as usize,
            5 => 6,
            6 | 7 => 8,
            12.. => (kind as usize - 12) / 2,
            _ => panic!("a value of kind {kind}"),
        };
        let (value, rest) = body.split_at(length);
        body = rest;
        cells.push(match kind {
            0 => Cell::Null,
            1..=6 => {
                let shift = 64 - 8 * length;
                Cell::Integer((big(value) << shift) as i64 >> shift)
            }
            7 => Cell::Real(f64::from_bits(big(value))),
            8 | 9 => Cell::Integer(kind as i64 - 8),
            _ if kind % 2 == 0 => Cell::Blob(value.to_vec()),
            _ => Cell::Text(String::from_utf8(value.to_vec()).expect("UTF-8")),
        });
    }
    assert!(body.is_empty());
    cells
}
