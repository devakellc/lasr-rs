//! Vectors (DM-34): a layer says what its features share, and a feature that
//! departs from it is an error of the stage that made it
//! ([`Layer::check`]).
//!
//! Nothing here holds all features of a layer: a stage makes those of a chunk,
//! and a writer takes them piece by piece (EN-30).

use crate::attribute::StorageType;
use crate::crs::Crs;
use crate::error::Error;

/// A position. Whether it has a Z is the same in the whole layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    /// X, in the CRS of the layer.
    pub x: f64,
    /// Y.
    pub y: f64,
    /// Z, in a layer that has it.
    pub z: Option<f64>,
}

impl Position {
    /// A position without Z.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y, z: None }
    }

    /// A position with Z.
    pub const fn with_z(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z: Some(z) }
    }
}

/// A polygon: its outer ring, counterclockwise, and its holes, clockwise. A
/// ring ends with its first position.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Polygon {
    /// The outer ring.
    pub outer: Vec<Position>,
    /// The holes.
    pub holes: Vec<Vec<Position>>,
}

/// The geometry of a feature.
#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    /// One position.
    Point(Position),
    /// Two positions or more.
    LineString(Vec<Position>),
    /// One polygon.
    Polygon(Polygon),
    /// One polygon or more.
    MultiPolygon(Vec<Polygon>),
}

/// The type of the geometries of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GeometryType {
    /// Points.
    Point,
    /// Line strings.
    LineString,
    /// Polygons of one part.
    Polygon,
    /// Polygons, of which a feature can have several.
    MultiPolygon,
}

impl GeometryType {
    /// The name that GeoJSON and OGC give it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Point => "Point",
            Self::LineString => "LineString",
            Self::Polygon => "Polygon",
            Self::MultiPolygon => "MultiPolygon",
        }
    }
}

impl Geometry {
    /// Its type.
    pub const fn geometry_type(&self) -> GeometryType {
        match self {
            Self::Point(_) => GeometryType::Point,
            Self::LineString(_) => GeometryType::LineString,
            Self::Polygon(_) => GeometryType::Polygon,
            Self::MultiPolygon(_) => GeometryType::MultiPolygon,
        }
    }

    /// Its lines and rings, one after the other: a point is a line of one
    /// position.
    pub fn lines(&self) -> impl Iterator<Item = &[Position]> {
        let (line, polygons): (Option<&[Position]>, &[Polygon]) = match self {
            Self::Point(at) => (Some(std::slice::from_ref(at)), &[]),
            Self::LineString(line) => (Some(line), &[]),
            Self::Polygon(polygon) => (None, std::slice::from_ref(polygon)),
            Self::MultiPolygon(polygons) => (None, polygons),
        };
        let rings = polygons.iter().flat_map(|polygon| {
            std::iter::once(polygon.outer.as_slice()).chain(polygon.holes.iter().map(Vec::as_slice))
        });
        line.into_iter().chain(rings)
    }
}

/// The type of an attribute of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldType {
    /// A whole number, `i64`.
    Integer,
    /// A number, `f64`.
    Real,
    /// Text.
    Text,
}

impl FieldType {
    const fn name(self) -> &'static str {
        match self {
            Self::Integer => "an integer",
            Self::Real => "a real",
            Self::Text => "a text",
        }
    }

    /// The type that holds the numbers of a storage type (DM-1), `None` for
    /// bytes, which no layer holds.
    pub const fn of(storage: StorageType) -> Option<Self> {
        match storage {
            StorageType::F32 | StorageType::F64 => Some(Self::Real),
            StorageType::Bytes(_) => None,
            _ => Some(Self::Integer),
        }
    }
}

/// An attribute of a layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The type of its values.
    pub field_type: FieldType,
}

impl Field {
    /// An attribute.
    pub fn new(name: impl Into<String>, field_type: FieldType) -> Self {
        Self {
            name: name.into(),
            field_type,
        }
    }
}

/// The value of an attribute of a feature.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldValue {
    /// None.
    Missing,
    /// A whole number.
    Integer(i64),
    /// A number; one that is not a number, or infinite, is missing.
    Real(f64),
    /// Text.
    Text(String),
}

/// The number that a value of `f32` is written as: the shortest decimal that
/// gives the `f32` back, as `f64`. A height of 27.569 in a cell of a raster is
/// 27.569 in the vectors made of it, and not 27.569000244140625 (IO-62); and
/// what a file holds is the number of the feature, bit for bit.
pub fn shortest(value: f32) -> f64 {
    // What `f32` prints as finite, `f64` reads; and NaN and the infinities.
    value.to_string().parse().unwrap_or(f64::from(value))
}

/// A feature of a layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    /// Its number, or none.
    pub id: Option<u64>,
    /// Its geometry.
    pub geometry: Geometry,
    /// The values of its attributes, in the order of the layer.
    pub values: Vec<FieldValue>,
}

/// What all features of a vector output share, known before the first.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    name: String,
    geometry: GeometryType,
    has_z: bool,
    fields: Vec<Field>,
    crs: Option<Crs>,
}

impl Layer {
    /// A layer.
    ///
    /// # Errors
    ///
    /// Two attributes with the same name, or one without a name.
    pub fn new(
        name: impl Into<String>,
        geometry: GeometryType,
        has_z: bool,
        fields: Vec<Field>,
        crs: Option<Crs>,
    ) -> Result<Self, Error> {
        let mut names = std::collections::HashSet::new();
        for Field { name, .. } in &fields {
            if name.is_empty() {
                return Err(Error::UnnamedAttribute);
            }
            if !names.insert(name) {
                return Err(Error::DuplicateAttribute { name: name.clone() });
            }
        }
        Ok(Self {
            name: name.into(),
            geometry,
            has_z,
            fields,
            crs,
        })
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The type of its geometries.
    pub fn geometry(&self) -> GeometryType {
        self.geometry
    }

    /// Whether its positions have a Z.
    pub fn has_z(&self) -> bool {
        self.has_z
    }

    /// Its attributes.
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// The name of the attribute that holds the numbers of the features in a file (D411,
    /// D456): `id`, or `id_2` or the next that no attribute has, in small or capital
    /// letters.
    pub fn number_name(&self) -> String {
        let taken = |name: &str| {
            let mut fields = self.fields.iter();
            fields.any(|field| field.name.to_lowercase() == name)
        };
        std::iter::once("id".to_owned())
            .chain((2..).map(|i| format!("id_{i}")))
            .find(|name| !taken(name))
            .expect("fewer attributes than names")
    }

    /// The CRS of its coordinates.
    pub fn crs(&self) -> Option<&Crs> {
        self.crs.as_ref()
    }

    /// Checks that a feature is one of this layer (DM-34), in a time that grows
    /// with its positions. A ring that touches itself, holes that lie outside
    /// of their ring and parts that overlap are not looked for: they are for the
    /// tests of who makes polygons.
    ///
    /// # Errors
    ///
    /// What the feature has that its layer does not declare, or that no
    /// geometry may have.
    pub fn check(&self, feature: &Feature) -> Result<(), Error> {
        self.departure(feature)
            .map_or(Ok(()), |reason| Err(Error::InvalidFeature { reason }))
    }

    fn departure(&self, feature: &Feature) -> Option<String> {
        let found = feature.geometry.geometry_type();
        if found != self.geometry {
            return Some(format!(
                "it is a {}, in a layer of {}s",
                found.name(),
                self.geometry.name()
            ));
        }
        if feature.values.len() != self.fields.len() {
            return Some(format!(
                "it has {} values, and its layer {} attributes",
                feature.values.len(),
                self.fields.len()
            ));
        }
        for (value, field) in feature.values.iter().zip(&self.fields) {
            let found = match value {
                FieldValue::Missing => continue,
                FieldValue::Integer(_) => FieldType::Integer,
                FieldValue::Real(_) => FieldType::Real,
                FieldValue::Text(_) => FieldType::Text,
            };
            if found != field.field_type {
                return Some(format!(
                    "its '{}' is {}, and {} in its layer",
                    field.name,
                    found.name(),
                    field.field_type.name()
                ));
            }
        }
        for at in feature.geometry.lines().flatten() {
            if at.z.is_some() != self.has_z {
                let [found, layer] = match self.has_z {
                    true => ["no", "has one"],
                    false => ["a", "has none"],
                };
                return Some(format!("a position has {found} Z, and its layer {layer}"));
            }
            if ![at.x, at.y, at.z.unwrap_or(0.0)]
                .iter()
                .all(|v| v.is_finite())
            {
                let z = at.z.map(|z| format!(", {z}")).unwrap_or_default();
                return Some(format!(
                    "the coordinates {}, {}{z} are not all finite",
                    at.x, at.y
                ));
            }
        }
        match &feature.geometry {
            Geometry::Point(_) => None,
            Geometry::LineString(line) => (line.len() < 2)
                .then(|| format!("a line has {} positions, and needs two", line.len())),
            Geometry::Polygon(polygon) => polygon.departure(),
            Geometry::MultiPolygon(polygons) if polygons.is_empty() => {
                Some("it has no polygon".into())
            }
            Geometry::MultiPolygon(polygons) => polygons.iter().find_map(Polygon::departure),
        }
    }
}

impl Polygon {
    fn departure(&self) -> Option<String> {
        let outer = std::iter::once((&self.outer, false));
        let holes = self.holes.iter().map(|hole| (hole, true));
        outer.chain(holes).find_map(|(ring, is_hole)| {
            let name = if is_hole { "a hole" } else { "an outer ring" };
            if ring.len() < 4 {
                return Some(format!(
                    "{name} has {} positions, and needs four",
                    ring.len()
                ));
            }
            if ring.first() != ring.last() {
                return Some(format!("{name} does not end where it starts"));
            }
            let wrong = turns(ring)? != is_hole;
            wrong.then(|| {
                let way = ["clockwise", "counterclockwise"][usize::from(is_hole)];
                format!("{name} is {way}")
            })
        })
    }
}

/// Whether a closed ring is clockwise by its area, `None` when `f64` cannot
/// tell: a triangle that is thin beside its coordinates can lie on a line, or
/// be turned over, once they are rounded, and is none the worse for it.
fn turns(ring: &[Position]) -> Option<bool> {
    let origin = ring[0];
    let (mut twice, mut size) = (0.0, 0.0);
    for pair in ring.windows(2) {
        let [[ax, ay], [bx, by]] = [pair[0], pair[1]].map(|p| [p.x - origin.x, p.y - origin.y]);
        twice += ax * by - bx * ay;
        size += (ax * by).abs() + (bx * ay).abs();
    }
    // A bound of the rounding of the differences, products and sums.
    let error = (ring.len() as f64 + 4.0) * f64::EPSILON * size;
    (twice.abs() > error).then_some(twice < 0.0)
}

#[cfg(test)]
mod tests;
