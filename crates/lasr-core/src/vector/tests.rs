use super::*;

fn ring(places: &[(f64, f64)]) -> Vec<Position> {
    places.iter().map(|&(x, y)| Position::new(x, y)).collect()
}

fn square(x: f64, y: f64, side: f64) -> Vec<Position> {
    ring(&[
        (x, y),
        (x + side, y),
        (x + side, y + side),
        (x, y + side),
        (x, y),
    ])
}

fn reversed(mut ring: Vec<Position>) -> Vec<Position> {
    ring.reverse();
    ring
}

fn layer(geometry: GeometryType) -> Layer {
    Layer::new("layer", geometry, false, Vec::new(), None).unwrap()
}

fn feature(geometry: Geometry) -> Feature {
    Feature {
        id: None,
        geometry,
        values: Vec::new(),
    }
}

/// What the check says of a geometry in a layer of its type, `ok` for nothing.
fn said(geometry: Geometry) -> String {
    let of = layer(geometry.geometry_type());
    match of.check(&feature(geometry)) {
        Ok(()) => "ok".into(),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_geometry_is_one_that_every_format_holds() {
    let polygon = |outer, holes| Geometry::Polygon(Polygon { outer, holes });
    let whole = square(0.0, 0.0, 10.0);
    let hole = reversed(square(2.0, 2.0, 3.0));
    let ok = polygon(whole.clone(), vec![hole.clone()]);
    assert_eq!(said(ok.clone()), "ok");
    let Geometry::Polygon(part) = ok else {
        unreachable!()
    };
    assert_eq!(said(Geometry::MultiPolygon(vec![part.clone()])), "ok");
    assert_eq!(said(Geometry::Point(Position::new(-0.0, 1e300))), "ok");
    assert_eq!(
        said(Geometry::LineString(ring(&[(0.0, 0.0), (1.0, 1.0)]))),
        "ok"
    );

    for (geometry, reason) in [
        (
            Geometry::Point(Position::new(f64::NAN, 1.0)),
            "NaN, 1 are not all finite",
        ),
        (
            Geometry::Point(Position::new(1.0, f64::INFINITY)),
            "1, inf are not all finite",
        ),
        (
            Geometry::Point(Position::new(f64::NEG_INFINITY, 1.0)),
            "-inf, 1 are not all finite",
        ),
        (
            Geometry::Point(Position::with_z(1.0, 2.0, 3.0)),
            "a position has a Z, and its layer has none",
        ),
        (Geometry::LineString(ring(&[(0.0, 0.0)])), "has 1 positions"),
        (Geometry::LineString(Vec::new()), "has 0 positions"),
        (Geometry::MultiPolygon(Vec::new()), "no polygon"),
        (
            polygon(Vec::new(), Vec::new()),
            "an outer ring has 0 positions",
        ),
        (polygon(whole[1..4].to_vec(), Vec::new()), "has 3 positions"),
        (
            polygon(whole[..4].to_vec(), Vec::new()),
            "does not end where it starts",
        ),
        (
            polygon(reversed(whole.clone()), Vec::new()),
            "an outer ring is clockwise",
        ),
        (
            polygon(whole.clone(), vec![hole.clone(), reversed(hole)]),
            "a hole is counterclockwise",
        ),
        (
            Geometry::MultiPolygon(vec![part, Polygon::default()]),
            "an outer ring has 0 positions",
        ),
    ] {
        let said = said(geometry);
        assert!(said.contains(reason), "{said}, not {reason}");
    }
}

/// A thin triangle, counterclockwise on whole numbers, can be flat or turned
/// over in the coordinates that they stand for. It is no error of its stage.
#[test]
fn a_ring_is_refused_only_when_it_is_surely_turned_over() {
    let thin = |x: f64, y: f64, d: f64| {
        ring(&[
            (x, y),
            (x + 100.0, y + 100.0),
            (x + 50.0, y + 50.0 + d),
            (x, y),
        ])
    };
    let flat = thin(481_260.0, 3_812_921.1, 0.0);
    assert_eq!(turns(&flat), None);
    let over = thin(481_260.0, 3_812_921.1, -1e-9);
    assert_ne!(turns(&over), Some(false));
    // A millimetre is seen, far from the origin too.
    assert_eq!(turns(&thin(481_260.0, 3_812_921.1, 0.001)), Some(false));
    assert_eq!(turns(&thin(481_260.0, 3_812_921.1, -0.001)), Some(true));
    // Differences and products that overflow say nothing.
    assert_eq!(turns(&square(-1e300, -1e300, 2e300)), None);
}

#[test]
fn a_feature_has_what_its_layer_declares() {
    let fields = vec![
        Field::new("n", FieldType::Integer),
        Field::new("z", FieldType::Real),
        Field::new("t", FieldType::Text),
    ];
    let layer = Layer::new("tops", GeometryType::Point, true, fields, None).unwrap();
    let good = Feature {
        id: Some(3),
        geometry: Geometry::Point(Position::with_z(1.0, 2.0, 3.0)),
        values: vec![
            FieldValue::Integer(1),
            FieldValue::Real(f64::NAN),
            FieldValue::Text("a".into()),
        ],
    };
    layer.check(&good).unwrap();
    let missing = Feature {
        values: vec![FieldValue::Missing; 3],
        ..good.clone()
    };
    layer.check(&missing).unwrap();

    let with = |change: fn(&mut Feature)| {
        let mut feature = good.clone();
        change(&mut feature);
        layer.check(&feature).unwrap_err().to_string()
    };
    for (said, reason) in [
        (
            with(|f| f.geometry = Geometry::Point(Position::new(1.0, 2.0))),
            "a position has no Z, and its layer has one",
        ),
        (
            with(|f| {
                f.geometry = Geometry::Point(Position::with_z(1.0, 2.0, f64::NEG_INFINITY));
            }),
            "the coordinates 1, 2, -inf are not all finite",
        ),
        (
            with(|f| f.geometry = Geometry::LineString(Vec::new())),
            "it is a LineString, in a layer of Points",
        ),
        (
            with(|f| f.values.truncate(2)),
            "it has 2 values, and its layer 3 attributes",
        ),
        (
            with(|f| f.values[1] = FieldValue::Integer(1)),
            "its 'z' is an integer, and a real in its layer",
        ),
    ] {
        assert_eq!(said, format!("a feature is not one of its layer: {reason}"));
    }
}

#[test]
fn attributes_have_names_of_their_own() {
    let layer = |names: [&str; 2]| {
        let fields = names.map(|name| Field::new(name, FieldType::Real)).to_vec();
        Layer::new("layer", GeometryType::Point, false, fields, None)
    };
    layer(["a", "A"]).unwrap();
    assert!(matches!(
        layer(["a", "a"]),
        Err(Error::DuplicateAttribute { name }) if name == "a"
    ));
    assert_eq!(layer(["a", ""]), Err(Error::UnnamedAttribute));
}

/// 27.569 as `f32` is 27.569 in a file, and not its nearest `f64`.
#[test]
fn a_height_of_a_raster_keeps_its_decimals() {
    assert_eq!(shortest(27.569), 27.569);
    assert_ne!(f64::from(27.569f32), 27.569);
    let mut bits = 1u32;
    for _ in 0..20_000 {
        bits = bits.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let value = f32::from_bits(bits);
        assert_eq!(shortest(value).is_finite(), value.is_finite());
        if value.is_finite() {
            assert_eq!((shortest(value) as f32).to_bits(), bits);
        }
    }
    for value in [f32::MAX, f32::MIN_POSITIVE, 1e-45, -0.0] {
        assert_eq!((shortest(value) as f32).to_bits(), value.to_bits());
    }
    assert!(shortest(f32::NAN).is_nan());
    assert_eq!(shortest(f32::NEG_INFINITY), f64::NEG_INFINITY);
}
