//! Layers of each kind, that the writers of GeoJSON and FlatGeobuf files are
//! tested with.

use lasrust_core::crs::Crs;
use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon, Position,
    shortest,
};
use serde_json::{Value, json};

pub struct Made {
    pub name: &'static str,
    pub layer: Layer,
    pub features: Vec<Feature>,
    /// The codes that GDAL finds for the whole CRS, its projected and its
    /// vertical part.
    pub codes: [Option<u32>; 3],
}

fn ring(places: &[(f64, f64)], z: Option<f64>) -> Vec<Position> {
    let place = |&(x, y): &(f64, f64)| Position { x, y, z };
    places.iter().map(place).collect()
}

/// A square of this side, counterclockwise.
fn square(x: f64, y: f64, side: f64, z: Option<f64>) -> Vec<Position> {
    let (e, n) = (x + side, y + side);
    ring(&[(x, y), (e, y), (e, n), (x, n), (x, y)], z)
}

fn hole(x: f64, y: f64, side: f64, z: Option<f64>) -> Vec<Position> {
    let mut hole = square(x, y, side, z);
    hole.reverse();
    hole
}

/// A square with two holes, which touch neither each other nor its side.
fn holed(x: f64, y: f64, z: Option<f64>) -> Polygon {
    Polygon {
        outer: square(x, y, 10.0, z),
        holes: vec![
            hole(x + 1.0, y + 1.0, 2.5, z),
            hole(x + 5.0, y + 5.0, 3.1, z),
        ],
    }
}

/// A geometry of each type, with parts.
fn geometry(of: GeometryType, z: Option<f64>) -> Geometry {
    let (x, y) = (481_260.12, 3_812_921.34);
    match of {
        GeometryType::Point => Geometry::Point(Position { x, y, z }),
        GeometryType::LineString => {
            Geometry::LineString(ring(&[(x, y), (x + 0.1, y - 0.2), (x, y)], z))
        }
        GeometryType::Polygon => Geometry::Polygon(holed(x, y, z)),
        GeometryType::MultiPolygon => {
            // The second lies in a hole of the first, the third touches the
            // first in a point.
            let whole = |outer| Polygon {
                outer,
                holes: Vec::new(),
            };
            Geometry::MultiPolygon(vec![
                holed(x, y, z),
                whole(square(x + 6.0, y + 6.0, 1.0, z)),
                whole(square(x + 10.0, y + 10.0, 1.0, z)),
            ])
        }
    }
}

pub const TYPES: [GeometryType; 4] = [
    GeometryType::Point,
    GeometryType::LineString,
    GeometryType::Polygon,
    GeometryType::MultiPolygon,
];

pub fn made() -> Vec<Made> {
    let utm = || Some(Crs::from_codes(Some(32617), None));
    let mut out = Vec::new();
    let mut add = |name, layer: Result<Layer, _>, features, codes| {
        out.push(Made {
            name,
            layer: layer.unwrap(),
            features,
            codes,
        });
    };
    let projected = [Some(32617), Some(32617), None];
    let bare = |geometry| Feature {
        id: None,
        geometry,
        values: Vec::new(),
    };
    let names = [
        ["point", "point_z"],
        ["line_string", "line_string_z"],
        ["polygon", "polygon_z"],
        ["multi_polygon", "multi_polygon_z"],
    ];
    for (of, names) in TYPES.into_iter().zip(names) {
        for (name, z) in names.into_iter().zip([None, Some(-1.5)]) {
            let layer = Layer::new("layer", of, z.is_some(), Vec::new(), utm());
            add(name, layer, vec![bare(geometry(of, z))], projected);
        }
    }

    let fields = || {
        vec![
            Field::new("Intensity", FieldType::Integer),
            Field::new("z max", FieldType::Real),
            Field::new("text \"é\\\" \u{1F332}", FieldType::Text),
        ]
    };
    let values = [
        [
            FieldValue::Integer(115),
            FieldValue::Real(16.0),
            FieldValue::Text("a \"b\" \\ / \n\t\u{1}\u{7f} é \u{2028} \u{1F332} </script>".into()),
        ],
        [
            FieldValue::Integer(-9_007_199_254_740_993),
            FieldValue::Real(shortest(27.569)),
            FieldValue::Text(String::new()),
        ],
        [
            FieldValue::Missing,
            FieldValue::Missing,
            FieldValue::Missing,
        ],
        [
            FieldValue::Integer(0),
            FieldValue::Real(f64::NAN),
            FieldValue::Text("null".into()),
        ],
    ];
    let values = values.into_iter().enumerate().map(|(i, values)| Feature {
        id: None,
        geometry: Geometry::Point(Position::with_z(i as f64, 0.1 * i as f64, 27.5)),
        values: values.to_vec(),
    });
    let layer = Layer::new("a \"b\" é", GeometryType::Point, true, fields(), utm());
    add("attributes", layer, values.collect(), projected);

    // Numbers whose shortest decimals are the hardest to give back.
    let numbers = [
        0.1 + 0.2,
        -0.0,
        5e-324,
        f64::MIN_POSITIVE,
        f64::MAX,
        -1e300,
        1e21,
        9_007_199_254_740_993.0,
        1.0 / 3.0,
        3_812_921.340_000_000_4,
        123_456_789.123_456_79,
        1e-7,
    ];
    let features = numbers.map(|v| bare(Geometry::Point(Position::with_z(v, -v, v))));
    let layer = Layer::new("layer", GeometryType::Point, true, Vec::new(), utm());
    add("numbers", layer, features.to_vec(), projected);

    let none = Layer::new("layer", GeometryType::MultiPolygon, false, fields(), utm());
    add("no_feature", none, Vec::new(), projected);

    let mut crs = |name, crs, codes| {
        let layer = Layer::new("layer", GeometryType::Point, true, Vec::new(), crs);
        let at = Position::with_z(-80.25, 40.5, 3.0);
        add(name, layer, vec![bare(Geometry::Point(at))], codes);
    };
    let codes = |h, v| Some(Crs::from_codes(Some(h), v));
    let wgs84 = [Some(4326), None, None];
    crs("crs_geographic", codes(4326, None), wgs84);
    crs("crs_nad83", codes(4269, None), [Some(4269), None, None]);
    let compound = [None, Some(32617), Some(5703)];
    crs("crs_compound", codes(32617, Some(5703)), compound);
    // Without a CRS, GDAL takes a file with Z for one of WGS 84 with heights.
    crs("crs_none", None, [Some(4979), None, None]);
    out
}

fn position(at: &Position) -> Value {
    json!(
        [Some(at.x), Some(at.y), at.z]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    )
}

/// The numbers of a geometry, nested as in GeoJSON.
pub fn coordinates(geometry: &Geometry) -> Value {
    let ring = |ring: &Vec<Position>| ring.iter().map(position).collect::<Value>();
    let polygon = |of: &Polygon| {
        std::iter::once(&of.outer)
            .chain(&of.holes)
            .map(ring)
            .collect::<Value>()
    };
    match geometry {
        Geometry::Point(at) => position(at),
        Geometry::LineString(line) => ring(line),
        Geometry::Polygon(of) => polygon(of),
        Geometry::MultiPolygon(all) => all.iter().map(polygon).collect(),
    }
}

/// The numbers of a value, in their order and by their bits: `Value` takes −0
/// and 0 for equal.
pub fn bits(value: &Value, out: &mut Vec<u64>) {
    match value {
        Value::Array(all) => all.iter().for_each(|v| bits(v, out)),
        value => out.push(value.as_f64().unwrap().to_bits()),
    }
}
