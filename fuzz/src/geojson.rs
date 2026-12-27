//! The body of the fuzz target of the GeoJSON writer (QR-8, IO-62): a layer and
//! features made of the bytes of an input, through the public interface of
//! `lasrust-core` and `lasrust-io`.
//!
//! The property is that the writer refuses exactly the features that the layer
//! refuses, holds little more than what it writes, and writes a file that a
//! JSON parser, `serde_json`, reads as what it was given: every coordinate and
//! number bit for bit, the texts, the numbers of the features and their order,
//! whatever pieces they came in and were taken back.
//!
//! This file is compiled into the tests of `lasrust-io` on stable as well
//! (`crates/lasrust-io/tests/geojson/hostile.rs`). It uses nothing but the public
//! interface of `lasrust-io` and `lasrust-core`, `serde_json`, `budget.rs` and
//! `vectors.rs`.

use std::io::Cursor;

use lasrust_core::BoundingBox;
use lasrust_core::vector::{Feature, FieldValue, Geometry, Layer, Polygon, Position};
use lasrust_io::Location;
use lasrust_io::geojson::{GeoJsonPlan, GeoJsonWriter};
use serde_json::Value;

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
    let location = Location::local("a.geojson");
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
        assert_eq!(
            values.len(),
            layer.fields().len() + usize::from(feature.id.is_some())
        );
        if feature.id.is_some() {
            let number = values.get(&layer.number_name());
            assert_eq!(number.map(|id| id.as_u64()), Some(feature.id));
        }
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
