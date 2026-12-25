//! The body of the fuzz target of the GeoJSON writer (QR-8, IO-62): a layer and
//! features made of the bytes of an input, through the public interface of
//! `lasr-core` and `lasr-io`.
//!
//! The property is that the writer refuses exactly the features that the layer
//! refuses, holds little more than what it writes, and writes a file that a
//! JSON parser, `serde_json`, reads as what it was given: every coordinate and
//! number bit for bit, the texts, the numbers of the features and their order,
//! whatever pieces they came in and were taken back.
//!
//! This file is compiled into the tests of `lasr-io` on stable as well
//! (`crates/lasr-io/tests/geojson/hostile.rs`). It uses nothing but the public
//! interface of `lasr-io` and `lasr-core`, `serde_json`, and `budget.rs`.

use std::io::Cursor;

use lasr_core::BoundingBox;
use lasr_core::crs::Crs;
use lasr_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon, Position,
};
use lasr_io::Location;
use lasr_io::geojson::{GeoJsonPlan, GeoJsonWriter};
use serde_json::Value;

use super::budget::{Budget, Meter};

/// Of encoding features, per byte that they become: a buffer that doubles as it
/// grows holds 3 for a moment.
const ENCODED: Budget = Budget::new(3);

/// The most features of an input, for time.
const MOST: usize = 2_000;

/// The bytes of an input, taken from its start; zeros after its end.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn next(&mut self) -> u8 {
        match self.0.split_first() {
            Some((&first, rest)) => {
                self.0 = rest;
                first
            }
            None => 0,
        }
    }

    fn below(&mut self, n: usize) -> usize {
        usize::from(self.next()) % n
    }

    fn word(&mut self) -> u64 {
        u64::from_le_bytes(std::array::from_fn(|_| self.next()))
    }

    /// A number: any bits, a hundredth as of a point, or a small whole one.
    fn real(&mut self) -> f64 {
        match self.below(4) {
            0 => f64::from_bits(self.word()),
            1 => (self.word() as i32) as f64 * 0.01 + 4e6,
            _ => f64::from(self.next()) - 100.0,
        }
    }

    fn text(&mut self) -> String {
        let n = self.below(24).min(self.0.len());
        let (text, rest) = self.0.split_at(n);
        self.0 = rest;
        String::from_utf8_lossy(text).into_owned()
    }

    fn position(&mut self, has_z: bool) -> Position {
        Position {
            x: self.real(),
            y: self.real(),
            z: has_z.then(|| self.real()),
        }
    }

    /// Any positions, or a ring that is one, in either direction.
    fn line(&mut self, has_z: bool) -> Vec<Position> {
        if self.below(4) == 0 {
            let n = self.below(8);
            return (0..n).map(|_| self.position(has_z)).collect();
        }
        let at = self.position(has_z);
        let (w, h) = (f64::from(self.next()) + 0.1, f64::from(self.next()) - 100.5);
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h), (0.0, 0.0)];
        let place = |(dx, dy)| Position {
            x: at.x + dx,
            y: at.y + dy,
            z: at.z,
        };
        corners.map(place).to_vec()
    }

    fn polygon(&mut self, has_z: bool) -> Polygon {
        Polygon {
            outer: self.line(has_z),
            holes: (0..self.below(3)).map(|_| self.line(has_z)).collect(),
        }
    }

    fn geometry(&mut self, of: GeometryType, has_z: bool) -> Geometry {
        match of {
            GeometryType::Point => Geometry::Point(self.position(has_z)),
            GeometryType::LineString => Geometry::LineString(self.line(has_z)),
            GeometryType::Polygon => Geometry::Polygon(self.polygon(has_z)),
            GeometryType::MultiPolygon => {
                let n = self.below(4);
                Geometry::MultiPolygon((0..n).map(|_| self.polygon(has_z)).collect())
            }
        }
    }

    fn geometry_type(&mut self) -> GeometryType {
        [
            GeometryType::Point,
            GeometryType::LineString,
            GeometryType::Polygon,
            GeometryType::MultiPolygon,
        ][self.below(4)]
    }

    fn value(&mut self, of: FieldType) -> FieldValue {
        if self.below(8) == 0 {
            return FieldValue::Missing;
        }
        match of {
            FieldType::Integer => FieldValue::Integer(self.word() as i64),
            FieldType::Real => FieldValue::Real(self.real()),
            FieldType::Text => FieldValue::Text(self.text()),
        }
    }

    fn field_type(&mut self) -> FieldType {
        [FieldType::Integer, FieldType::Real, FieldType::Text][self.below(3)]
    }

    fn feature(&mut self, layer: &Layer) -> Feature {
        // One in 32 departs from its layer, in one thing.
        let strange = self.below(32);
        let of = match strange {
            1 => self.geometry_type(),
            _ => layer.geometry(),
        };
        let mut values: Vec<_> = layer
            .fields()
            .iter()
            .map(|field| self.value(field.field_type))
            .collect();
        match strange {
            2 => values.push(FieldValue::Missing),
            3 if !values.is_empty() => {
                let (at, of) = (self.below(values.len()), self.field_type());
                values[at] = self.value(of);
            }
            _ => {}
        }
        Feature {
            id: None,
            geometry: self.geometry(of, layer.has_z() != (strange == 4)),
            values,
        }
    }

    fn layer(&mut self) -> Option<Layer> {
        let codes = [None, Some(4326), Some(32617), Some(7415), Some(99_999)];
        let horizontal = codes[self.below(5)];
        let vertical = [None, Some(5703), Some(5103), Some(4326)][self.below(4)];
        let crs = (self.below(8) > 0).then(|| Crs::from_codes(horizontal, vertical));
        let (name, of, has_z) = (self.text(), self.geometry_type(), self.below(2) == 0);
        let fields: Vec<_> = (0..self.below(6))
            .map(|_| Field::new(self.text(), self.field_type()))
            .collect();
        Layer::new(name, of, has_z, fields, crs).ok()
    }
}

/// Writes what an input stands for, and reads it back. Returns the number of
/// features of the file, `None` for a layer that is refused.
pub fn write(data: &[u8], meter: Meter) -> Option<u64> {
    let mut bytes = Bytes(data);
    let layer = bytes.layer()?;
    let location = Location::Local("a.geojson".into());
    let plan = GeoJsonPlan::new(&location, layer.clone());
    let mut writer = GeoJsonWriter::create(&plan, Cursor::new(Vec::new())).expect("an empty file");
    let mut expected: Vec<Feature> = Vec::new();
    let mut made = 0;
    let mut is_partial = false;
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
        // The check of the layer is the judge of what is refused: its own tests say what
        // that is.
        let good = piece.iter().all(|feature| layer.check(feature).is_ok());
        let mut encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => {
                assert!(!good, "a good feature is refused: {error}");
                // A name or a text of the input is in quotes, and short.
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
            is_partial = true;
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
        .finish(expected.len() as u64)
        .expect("as many features as were written");
    let mut file = out.into_inner();
    file.truncate(usize::try_from(written.bytes).expect("a small file"));
    assert_eq!(file.len() as u64, written.bytes);
    compare(&file, &layer, &expected);
    let places = expected
        .iter()
        .flat_map(|feature| feature.geometry.lines().flatten());
    let sides = places.fold(None, |sides: Option<[f64; 4]>, at| {
        let [xmin, ymin, xmax, ymax] = sides.unwrap_or([at.x, at.y, at.x, at.y]);
        Some([
            xmin.min(at.x),
            ymin.min(at.y),
            xmax.max(at.x),
            ymax.max(at.y),
        ])
    });
    let sides = sides.and_then(|[a, b, c, d]| BoundingBox::new(a, b, c, d).ok());
    // Features that are left out lie in the box too.
    assert!(is_partial || written.bounds == sides);
    Some(written.features)
}

/// Compares a file with what it was made of.
fn compare(file: &[u8], layer: &Layer, features: &[Feature]) {
    let read: Value = serde_json::from_slice(file).expect("a file that is JSON");
    assert_eq!(read["type"], "FeatureCollection");
    assert_eq!(read["name"], layer.name());
    if let Some(code) = layer.crs().and_then(|crs| crs.info().horizontal) {
        let name = read["crs"]["properties"]["name"].as_str().expect("the CRS");
        let is_it = name.contains(&format!("EPSG::{code}")) || name.ends_with("CRS84");
        assert!(is_it, "{name} for {code}");
    }
    let found = read["features"].as_array().expect("a list of features");
    assert_eq!(found.len(), features.len());
    for (found, feature) in found.iter().zip(features) {
        assert_eq!(found["type"], "Feature");
        assert_eq!(found.get("id").map(|id| id.as_u64()), feature.id.map(Some));
        let values = found["properties"].as_object().expect("attributes");
        assert_eq!(values.len(), layer.fields().len());
        for (field, value) in layer.fields().iter().zip(&feature.values) {
            let found = &values[&field.name];
            match value {
                FieldValue::Integer(value) => assert_eq!(found.as_i64(), Some(*value)),
                FieldValue::Text(value) => assert_eq!(found, value),
                FieldValue::Real(value) if value.is_finite() => {
                    // A whole number too is one with a point.
                    assert!(found.is_f64(), "{found}");
                    same(found, *value);
                }
                _ => assert!(found.is_null(), "{found}"),
            }
        }
        let geometry = &found["geometry"];
        assert_eq!(geometry["type"], feature.geometry.geometry_type().name());
        let at = &geometry["coordinates"];
        match &feature.geometry {
            Geometry::Point(place) => position(at, place),
            Geometry::LineString(places) => line(at, places),
            Geometry::Polygon(of) => polygon(at, of),
            Geometry::MultiPolygon(polygons) => {
                assert_eq!(at.as_array().map(Vec::len), Some(polygons.len()));
                polygons
                    .iter()
                    .enumerate()
                    .for_each(|(i, of)| polygon(&at[i], of));
            }
        }
    }
}

fn same(found: &Value, value: f64) {
    assert_eq!(
        found.as_f64().map(f64::to_bits),
        Some(value.to_bits()),
        "{found}, not {value}"
    );
}

fn position(found: &Value, at: &Position) {
    let numbers = found.as_array().expect("a position");
    assert_eq!(numbers.len(), 2 + usize::from(at.z.is_some()));
    for (found, value) in numbers
        .iter()
        .zip([Some(at.x), Some(at.y), at.z].into_iter().flatten())
    {
        same(found, value);
    }
}

fn line(found: &Value, places: &[Position]) {
    let found = found.as_array().expect("a line");
    assert_eq!(found.len(), places.len());
    found
        .iter()
        .zip(places)
        .for_each(|(found, at)| position(found, at));
}

fn polygon(found: &Value, of: &Polygon) {
    let found = found.as_array().expect("a polygon");
    assert_eq!(found.len(), 1 + of.holes.len());
    line(&found[0], &of.outer);
    found[1..]
        .iter()
        .zip(&of.holes)
        .for_each(|(found, hole)| line(found, hole));
}
