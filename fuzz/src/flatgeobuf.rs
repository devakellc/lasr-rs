//! The body of the fuzz target of the FlatGeobuf writer (QR-8, IO-70): a layer
//! and features made of the bytes of an input, through the public interface of
//! `lasrust-core` and `lasrust-io`.
//!
//! The property is that the writer refuses exactly the features that the layer
//! refuses, holds little more than what it writes, and writes a file from which
//! the reader below, which shares nothing with the writer, gets what it was
//! given: every coordinate and number bit for bit, the texts and the numbers of
//! the features, whatever pieces they came in and were taken back and whatever
//! the memory at the end. And that a search through the index finds the features
//! that a search through all finds.
//!
//! This file is compiled into the tests of `lasrust-io` on stable as well
//! (`crates/lasrust-io/tests/flatgeobuf/hostile.rs`). It uses nothing but the
//! public interface of `lasrust-io` and `lasrust-core`, `budget.rs` and `vectors.rs`.

use std::io::Cursor;

use lasrust_core::vector::{
    Feature, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon, Position,
};
use lasrust_io::Location;
use lasrust_io::flatgeobuf::{FlatGeobufPlan, FlatGeobufWriter};

use super::budget::{Budget, Meter};
use super::vectors::{Bytes, MOST};

/// Of encoding features, per byte that they become: a buffer that doubles as it
/// grows holds 3 for a moment.
const ENCODED: Budget = Budget::new(3);

/// Writes what an input stands for, and reads it back. Returns the number of
/// features of the file, `None` for a layer that is refused.
pub fn write(data: &[u8], meter: Meter) -> Option<u64> {
    let mut bytes = Bytes(data);
    let layer = bytes.layer()?;
    let memory = [100, 3_000, 40_000, 1 << 20][bytes.below(4)];
    let location = Location::local("a.fgb");
    let plan = FlatGeobufPlan::new(&location, layer.clone()).expect("few attributes");
    let [out, scratch] = [(); 2].map(|()| Cursor::new(Vec::new()));
    let mut writer = FlatGeobufWriter::create(&plan, out, scratch).expect("an empty file");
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
        // Each its own number, or none.
        let each = (first.is_some() && how & 96 == 32).then(|| {
            let mut one = || (bytes.next() & 3 > 0).then(|| bytes.word() >> 1);
            (0..n).map(|_| one()).collect::<Vec<_>>()
        });
        if let Some(each) = each {
            if let Err(error) = writer.write_as(&encoded, &each) {
                assert!(numbered, "{error}");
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
            assert!(n > 0 && (first.is_some() && numbered || beyond), "{error}");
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
    let (out, written) = writer
        .finish_within(expected.len() as u64, memory)
        .expect("as many features as were written");
    let file = out.into_inner();
    assert_eq!(file.len() as u64, written.bytes);
    let numbered = expected.iter().any(|feature| feature.id.is_some());
    compare(&file, &layer, &expected, numbered);
    Some(written.features)
}

/// Compares a file with what it was made of. `numbered`: it has the attribute for
/// the numbers of features.
pub fn compare(file: &[u8], layer: &Layer, features: &[Feature], numbered: bool) {
    let read = Read::open(file, layer.fields().len());
    assert_eq!(read.name, layer.name());
    assert_eq!(read.geometry, layer.geometry());
    assert_eq!(read.has_z, layer.has_z());
    let fields = layer.fields();
    assert_eq!(read.columns.len(), fields.len() + usize::from(numbered));
    for (field, (name, of)) in fields.iter().zip(&read.columns) {
        assert_eq!((name, *of), (&field.name, field.field_type));
    }
    if numbered {
        let (name, of) = &read.columns[fields.len()];
        assert!(
            name.starts_with("id") && *of == FieldType::Integer,
            "{name}"
        );
        assert!(
            fields
                .iter()
                .all(|field| field.name.to_lowercase() != *name)
        );
    }

    // They are in an order of their own. What is printed of a number is that
    // number and no other, and -0 is not 0.
    let mut found: Vec<_> = read
        .features
        .iter()
        .map(|(_, feature)| format!("{feature:?}"))
        .collect();
    let mut given: Vec<_> = features
        .iter()
        .map(|feature| {
            let mut feature = feature.clone();
            for value in &mut feature.values {
                if matches!(value, FieldValue::Real(real) if !real.is_finite()) {
                    *value = FieldValue::Missing;
                }
            }
            format!("{feature:?}")
        })
        .collect();
    found.sort_unstable();
    given.sort_unstable();
    assert_eq!(found, given);

    let boxes: Vec<_> = read.features.iter().map(|(_, f)| bounds(f)).collect();
    let extent = boxes.iter().copied().reduce(join);
    assert_eq!(read.envelope, extent);
    for [a, b] in [[0, 0], [1, 3], [7, 2], [0, boxes.len() / 2]] {
        let (Some(a), Some(b)) = (boxes.get(a), boxes.get(b)) else {
            continue;
        };
        // From the corner of one to a corner of the other.
        let window = join([a[0], a[1], a[0], a[1]], [b[2], b[3], b[2], b[3]]);
        let through_all: Vec<_> = (read.features.iter().zip(&boxes))
            .filter(|(_, of)| meet(of, &window))
            .map(|((at, _), _)| *at)
            .collect();
        assert_eq!(read.search(&window), through_all);
        assert!(!through_all.is_empty());
    }
}

type Bounds = [f64; 4];

fn bounds(of: &Feature) -> Bounds {
    let points = of.geometry.lines().flatten();
    let points = points.map(|at| [at.x, at.y, at.x, at.y]);
    points.reduce(join).expect("a position")
}

fn join(a: Bounds, b: Bounds) -> Bounds {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn meet(a: &Bounds, b: &Bounds) -> bool {
    a[0] <= b[2] && a[1] <= b[3] && a[2] >= b[0] && a[3] >= b[1]
}

/// What a file holds.
struct Read<'a> {
    name: String,
    envelope: Option<Bounds>,
    geometry: GeometryType,
    has_z: bool,
    columns: Vec<(String, FieldType)>,
    /// Whether there is one more, for the numbers of the features.
    numbered: bool,
    /// The index, and the place of the first node of each level, from the root.
    index: &'a [u8],
    levels: Vec<usize>,
    /// Each feature and where it starts after the index.
    features: Vec<(u64, Feature)>,
}

impl<'a> Read<'a> {
    /// Reads a file of a layer of so many attributes.
    fn open(file: &'a [u8], fields: usize) -> Self {
        assert_eq!(&file[..8], b"fgb\x03fgb\x01");
        let header = Buffer::at(file, 8);
        let root = header.root();
        let columns: Vec<_> = header
            .tables(root, 7)
            .into_iter()
            .map(|column| {
                let of = match header.byte(column, 1) {
                    7 => FieldType::Integer,
                    10 => FieldType::Real,
                    11 => FieldType::Text,
                    other => panic!("a column of type {other}"),
                };
                (header.text(column, 0).expect("a name"), of)
            })
            .collect();
        let geometry = geometry_type(header.byte(root, 2));
        let has_z = header.byte(root, 3) == 1;
        let count = header.field(root, 8).map_or(0, |at| header.long(at)) as usize;
        let node = header.field(root, 9).map_or(16, |at| header.short(at));
        assert_eq!(node, if count > 0 { 16 } else { 0 });
        let mut levels = vec![count];
        while count > 0 && (levels.len() == 1 || levels[0] > 1) {
            levels.insert(0, levels[0].div_ceil(16));
        }
        let mut first = 0;
        let starts = levels.iter().map(|nodes| {
            first += nodes;
            first - nodes
        });
        let levels: Vec<_> = starts.collect();
        let start = 8 + header.bytes.len();
        assert_eq!(start % 8, 0, "the index stands at {start}");
        let index = &file[start..start + 40 * first];
        let start = start + index.len();
        let mut read = Self {
            name: header.text(root, 0).expect("a name"),
            envelope: header
                .reals(root, 1)
                .map(|all| all.try_into().expect("four")),
            geometry,
            has_z,
            numbered: columns.len() > fields,
            columns,
            index,
            levels,
            features: Vec::new(),
        };
        let mut at = 0;
        while start + at < file.len() {
            let feature = Buffer::at(file, start + at);
            read.features.push((at as u64, read.feature(&feature)));
            at += feature.bytes.len();
        }
        assert_eq!(read.features.len(), count);
        read
    }

    fn feature(&self, of: &Buffer) -> Feature {
        let root = of.root();
        let geometry = of.table(root, 0).expect("a geometry");
        let polygon = |table| {
            let mut rings = self.lines(of, table).into_iter();
            Polygon {
                outer: rings.next().expect("a ring"),
                holes: rings.collect(),
            }
        };
        assert_eq!(geometry_type(of.byte(geometry, 6)), self.geometry);
        let line = || self.lines(of, geometry).remove(0);
        let geometry = match self.geometry {
            GeometryType::Point => Geometry::Point(line()[0]),
            GeometryType::LineString => Geometry::LineString(line()),
            GeometryType::Polygon => Geometry::Polygon(polygon(geometry)),
            GeometryType::MultiPolygon => {
                Geometry::MultiPolygon(of.tables(geometry, 7).into_iter().map(polygon).collect())
            }
        };
        let mut values = vec![FieldValue::Missing; self.columns.len()];
        let (start, count) = of.vector(root, 1, 1).expect("attributes");
        let (attributes, after) = of.bytes[start..].split_at(count);
        assert!(after.len() < 8 && after.iter().all(|&byte| byte == 0));
        let mut rest = attributes;
        let mut take = |n: usize| {
            let (taken, after) = rest.split_at_checked(n)?;
            rest = after;
            Some(taken)
        };
        let mut last = None;
        while let Some(place) = take(2) {
            let place = u16::from_le_bytes([place[0], place[1]]);
            assert!(last < Some(place), "attributes in their order");
            last = Some(place);
            let mut eight = || take(8).and_then(|b| b.try_into().ok()).expect("a number");
            values[usize::from(place)] = match self.columns[usize::from(place)].1 {
                FieldType::Integer => FieldValue::Integer(i64::from_le_bytes(eight())),
                FieldType::Real => FieldValue::Real(f64::from_le_bytes(eight())),
                FieldType::Text => {
                    let n = take(4).and_then(|b| b.try_into().ok()).expect("a length");
                    let text = take(u32::from_le_bytes(n) as usize).expect("a text");
                    FieldValue::Text(String::from_utf8(text.to_vec()).expect("UTF-8"))
                }
            };
        }
        // The number is the last column when a feature of the file has one.
        let id = match self.numbered.then(|| values.pop()).flatten() {
            Some(FieldValue::Integer(id)) => Some(id as u64),
            _ => None,
        };
        Feature {
            id,
            geometry,
            values,
        }
    }

    fn lines(&self, of: &Buffer, table: usize) -> Vec<Vec<Position>> {
        let xy = of.reals(table, 1).expect("coordinates");
        let z = of.reals(table, 2);
        assert_eq!(z.as_ref().map(Vec::len), self.has_z.then_some(xy.len() / 2));
        let positions: Vec<_> = (xy.chunks(2).enumerate())
            .map(|(i, at)| Position {
                x: at[0],
                y: at[1],
                z: z.as_ref().map(|z| z[i]),
            })
            .collect();
        let ends = match of.vector(table, 0, 4) {
            Some((start, count)) => (0..count).map(|i| of.int(start + 4 * i) as usize).collect(),
            None => vec![positions.len()],
        };
        assert_eq!(ends.last(), Some(&positions.len()));
        let mut start = 0;
        let line = |end: &usize| {
            let line = positions[start..*end].to_vec();
            start = *end;
            line
        };
        ends.iter().map(line).collect()
    }

    fn node(&self, i: usize) -> (Bounds, u64) {
        let word = |j: usize| {
            let bytes = &self.index[40 * i + 8 * j..][..8];
            bytes.try_into().expect("eight bytes")
        };
        let bounds = std::array::from_fn(|j| f64::from_le_bytes(word(j)));
        (bounds, u64::from_le_bytes(word(4)))
    }

    /// Where the features start whose boxes meet a window, by the index.
    fn search(&self, window: &Bounds) -> Vec<u64> {
        let mut found = Vec::new();
        let nodes = self.index.len() / 40;
        let end = |level: usize| self.levels.get(level + 1).copied().unwrap_or(nodes);
        let mut next = vec![(0, 0)];
        while let Some((level, i)) = next.pop() {
            let (bounds, offset) = self.node(i);
            if level + 1 == self.levels.len() {
                if meet(&bounds, window) {
                    found.push(offset);
                }
                continue;
            }
            // The children of a node, whose box is that of them all.
            let first = offset as usize;
            assert_eq!(first, end(level) + 16 * (i - self.levels[level]));
            let children = first..(first + 16).min(end(level + 1));
            let all = children.clone().map(|child| self.node(child).0);
            assert_eq!(all.reduce(join), Some(bounds));
            if meet(&bounds, window) {
                next.extend(children.map(|child| (level + 1, child)));
            }
        }
        found.sort_unstable();
        found
    }
}

fn geometry_type(of: u8) -> GeometryType {
    match of {
        1 => GeometryType::Point,
        2 => GeometryType::LineString,
        3 => GeometryType::Polygon,
        6 => GeometryType::MultiPolygon,
        other => panic!("a geometry of type {other}"),
    }
}

/// A FlatBuffer with its size before it.
/// A FlatBuffer that begins with its size. Everything stands at a multiple of
/// what it is wide, counted from the start of the file, and the buffer at a
/// multiple of 8.
struct Buffer<'a> {
    bytes: &'a [u8],
    /// Where it starts in the file.
    start: usize,
}

impl<'a> Buffer<'a> {
    fn at(file: &'a [u8], start: usize) -> Self {
        assert_eq!(start % 8, 0, "a buffer at {start}");
        let bytes = &file[start..];
        let size = u32::from_le_bytes(bytes[..4].try_into().expect("a size"));
        let bytes = &bytes[..4 + size as usize];
        Self { bytes, start }
    }

    fn wide<const N: usize>(&self, at: usize) -> [u8; N] {
        let of_file = self.start + at;
        assert_eq!(of_file % N, 0, "a value of {N} bytes at {of_file}");
        self.bytes[at..at + N].try_into().expect("as many bytes")
    }

    fn short(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.wide(at))
    }

    fn int(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.wide(at))
    }

    fn long(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.wide(at))
    }

    fn root(&self) -> usize {
        4 + self.int(4) as usize
    }

    /// Where a field of a table stands, if it has it.
    fn field(&self, table: usize, i: usize) -> Option<usize> {
        let vtable = table - self.int(table) as usize;
        let [size, whole] = [self.short(vtable), self.short(vtable + 2)];
        if 4 + 2 * i >= usize::from(size) {
            return None;
        }
        let at = self.short(vtable + 4 + 2 * i);
        assert!(at < whole);
        (at > 0).then(|| table + usize::from(at))
    }

    fn byte(&self, table: usize, i: usize) -> u8 {
        self.field(table, i).map_or(0, |at| self.bytes[at])
    }

    fn table(&self, table: usize, i: usize) -> Option<usize> {
        let at = self.field(table, i)?;
        Some(at + self.int(at) as usize)
    }

    /// Where the elements of a vector start, and their number.
    fn vector(&self, table: usize, i: usize, wide: usize) -> Option<(usize, usize)> {
        let at = self.table(table, i)?;
        let count = self.int(at) as usize;
        assert!(at + 4 + count * wide <= self.bytes.len());
        Some((at + 4, count))
    }

    fn tables(&self, table: usize, i: usize) -> Vec<usize> {
        let (start, count) = self.vector(table, i, 4).unwrap_or_default();
        let places = (0..count).map(|i| start + 4 * i);
        places.map(|at| at + self.int(at) as usize).collect()
    }

    fn reals(&self, table: usize, i: usize) -> Option<Vec<f64>> {
        let (start, count) = self.vector(table, i, 8)?;
        let places = (0..count).map(|i| start + 8 * i);
        Some(places.map(|at| f64::from_bits(self.long(at))).collect())
    }

    fn text(&self, table: usize, i: usize) -> Option<String> {
        let (start, count) = self.vector(table, i, 1)?;
        assert_eq!(self.bytes[start + count], 0);
        Some(String::from_utf8(self.bytes[start..start + count].to_vec()).expect("UTF-8"))
    }
}
