//! Layers and features made of the bytes of an input, for the bodies of the
//! writers of vectors, `geojson`, `flatgeobuf` and `geopackage`. They depart from their layer
//! at times.
//!
//! As the bodies, this file is compiled into the tests of `lasrust-io`.

use lasrust_core::crs::Crs;
use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon, Position,
};

/// The most features of an input, for time.
pub const MOST: usize = 2_000;

/// The bytes of an input, taken from its start; zeros after its end.
pub struct Bytes<'a>(pub &'a [u8]);

impl Bytes<'_> {
    pub fn next(&mut self) -> u8 {
        match self.0.split_first() {
            Some((&first, rest)) => {
                self.0 = rest;
                first
            }
            None => 0,
        }
    }

    pub fn below(&mut self, n: usize) -> usize {
        usize::from(self.next()) % n
    }

    pub fn word(&mut self) -> u64 {
        u64::from_le_bytes(std::array::from_fn(|_| self.next()))
    }

    /// A number: any bits, a hundredth as of a point, or a small whole one.
    pub fn real(&mut self) -> f64 {
        match self.below(4) {
            0 => f64::from_bits(self.word()),
            1 => (self.word() as i32) as f64 * 0.01 + 4e6,
            _ => f64::from(self.next()) - 100.0,
        }
    }

    pub fn text(&mut self) -> String {
        let n = self.below(24).min(self.0.len());
        let (text, rest) = self.0.split_at(n);
        self.0 = rest;
        String::from_utf8_lossy(text).into_owned()
    }

    pub fn position(&mut self, has_z: bool) -> Position {
        Position {
            x: self.real(),
            y: self.real(),
            z: has_z.then(|| self.real()),
        }
    }

    /// Any positions, or a ring that is one, in either direction.
    pub fn line(&mut self, has_z: bool) -> Vec<Position> {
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

    pub fn polygon(&mut self, has_z: bool) -> Polygon {
        Polygon {
            outer: self.line(has_z),
            holes: (0..self.below(3)).map(|_| self.line(has_z)).collect(),
        }
    }

    pub fn geometry(&mut self, of: GeometryType, has_z: bool) -> Geometry {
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

    pub fn geometry_type(&mut self) -> GeometryType {
        [
            GeometryType::Point,
            GeometryType::LineString,
            GeometryType::Polygon,
            GeometryType::MultiPolygon,
        ][self.below(4)]
    }

    pub fn value(&mut self, of: FieldType) -> FieldValue {
        if self.below(8) == 0 {
            return FieldValue::Missing;
        }
        match of {
            FieldType::Integer => FieldValue::Integer(self.word() as i64),
            FieldType::Real => FieldValue::Real(self.real()),
            FieldType::Text => FieldValue::Text(self.text()),
        }
    }

    pub fn field_type(&mut self) -> FieldType {
        [FieldType::Integer, FieldType::Real, FieldType::Text][self.below(3)]
    }

    pub fn feature(&mut self, layer: &Layer) -> Feature {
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

    pub fn layer(&mut self) -> Option<Layer> {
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
