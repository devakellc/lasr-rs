use std::io::Cursor;

use lasrust_core::crs::Crs;
use lasrust_core::vector::{Field, FieldType, GeometryType, shortest};
use serde_json::{Value, json};

use super::*;

fn location() -> Location {
    Location::local("a.geojson")
}

fn plan(geometry: GeometryType, has_z: bool, fields: &[(&str, FieldType)]) -> GeoJsonPlan {
    let fields = fields.iter().map(|&(name, of)| Field::new(name, of));
    let crs = Some(Crs::from_codes(Some(26912), None));
    let layer = Layer::new("layer", geometry, has_z, fields.collect(), crs).unwrap();
    GeoJsonPlan::new(&location(), layer)
}

fn point(x: f64, y: f64) -> Feature {
    Feature {
        id: None,
        geometry: Geometry::Point(Position::new(x, y)),
        values: Vec::new(),
    }
}

fn writer(plan: &GeoJsonPlan) -> GeoJsonWriter<Cursor<Vec<u8>>> {
    GeoJsonWriter::create(plan, Cursor::new(Vec::new())).unwrap()
}

/// The text of a finished file.
fn finished(writer: GeoJsonWriter<Cursor<Vec<u8>>>, features: u64) -> (String, Written) {
    let (out, written) = writer.finish(features).unwrap();
    let mut bytes = out.into_inner();
    bytes.truncate(written.bytes as usize);
    assert_eq!(bytes.len() as u64, written.bytes);
    (String::from_utf8(bytes).unwrap(), written)
}

#[test]
fn a_file_is_a_line_for_each_feature() {
    let fields = [
        ("n", FieldType::Integer),
        ("Z \"max\"", FieldType::Real),
        ("t", FieldType::Text),
    ];
    let plan = plan(GeometryType::Point, true, &fields);
    assert!(plan.warnings().is_empty());
    let feature = |x, values| Feature {
        id: None,
        geometry: Geometry::Point(Position::with_z(x, 3_812_921.1, shortest(27.569))),
        values,
    };
    let features = plan
        .encode(&[
            feature(
                481_260.0,
                vec![
                    FieldValue::Integer(-3),
                    FieldValue::Real(16.0),
                    FieldValue::Text("é \"\\\n\u{1}".into()),
                ],
            ),
            feature(
                1e-7,
                vec![
                    FieldValue::Missing,
                    FieldValue::Real(f64::NEG_INFINITY),
                    FieldValue::Missing,
                ],
            ),
        ])
        .unwrap();
    let mut writer = writer(&plan);
    writer.write_numbered(&features, 9).unwrap();
    let (text, written) = finished(writer, 2);
    assert_eq!(
        text,
        r#"{
"type":"FeatureCollection",
"name":"layer",
"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::26912"}},
"features":[
{"type":"Feature","id":9,"properties":{"n":-3,"Z \"max\"":16.0,"t":"é \"\\\n\u0001","id":9},"geometry":{"type":"Point","coordinates":[481260.0,3812921.1,27.569]}},
{"type":"Feature","id":10,"properties":{"n":null,"Z \"max\"":null,"t":null,"id":10},"geometry":{"type":"Point","coordinates":[1e-7,3812921.1,27.569]}}
]
}
"#
    );
    let bounds = written.bounds.unwrap();
    assert_eq!([bounds.xmin(), bounds.xmax()], [1e-7, 481_260.0]);
    assert!(written.warnings.is_empty());
}

#[test]
fn a_run_without_a_feature_writes_a_collection_of_none() {
    let plan = plan(GeometryType::MultiPolygon, false, &[]);
    let mut writer = writer(&plan);
    writer.write(&plan.encode(&[]).unwrap()).unwrap();
    let (text, written) = finished(writer, 0);
    let read: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(read["features"], json!([]));
    assert_eq!((written.features, written.bounds), (0, None));
}

/// Pieces of a chunk that failed go, and the file is what it is without them,
/// from the first feature and later.
#[test]
fn what_is_taken_back_leaves_nothing() {
    let plan = plan(GeometryType::Point, false, &[]);
    let of = |x: f64, n: usize| plan.encode(&vec![point(x, 1.0); n]).unwrap();
    let whole = |pieces: &[(f64, usize)]| {
        let mut writer = writer(&plan);
        for &(x, n) in pieces {
            writer.write(&of(x, n)).unwrap();
        }
        finished(writer, pieces.iter().map(|&(_, n)| n as u64).sum())
    };

    let mut first = writer(&plan);
    let start = first.mark();
    first.write(&of(9.0, 5)).unwrap();
    first.take_back(&start).unwrap();
    first.write(&of(1.0, 1)).unwrap();
    let mark = first.mark();
    first.write(&of(-9.0, 7)).unwrap();
    first.take_back(&mark).unwrap();
    first.write(&of(2.0, 2)).unwrap();
    assert_eq!(finished(first, 3), whole(&[(1.0, 1), (2.0, 2)]));

    let mut none = writer(&plan);
    let start = none.mark();
    none.write(&of(9.0, 5)).unwrap();
    none.take_back(&start).unwrap();
    assert_eq!(finished(none, 0), whole(&[]));
}

/// The number is an attribute too, the last, under a name that no other has (D456), whether
/// a feature brings it or the writer gives it, and whatever its texts look like.
#[test]
fn the_number_is_an_attribute_too() {
    let end = "},\"geometry\":{\"type\":\"";
    let text = |value: &str| FieldValue::Text(value.into());
    for (names, number) in [
        (vec![], "id"),
        (vec!["x", "Idx"], "id"),
        (vec!["ID", "x", "id_2"], "id_3"),
        (vec!["id_2", end, "},", "\\"], "id"),
    ] {
        let fields: Vec<_> = names.iter().map(|&name| (name, FieldType::Text)).collect();
        let plan = plan(GeometryType::Point, false, &fields);
        let texts = [end, "},", "}", "\\", "\"},"];
        let feature = |i: usize, id| Feature {
            id,
            geometry: Geometry::Point(Position::new(i as f64, 2.0)),
            values: (0..names.len()).map(|k| text(texts[(i + k) % 5])).collect(),
        };
        let large = u64::from(u32::MAX);
        let given: Vec<_> = (0..5).map(|i| feature(i, None)).collect();
        let own: Vec<_> = (0..5).map(|i| feature(i, Some(large + i as u64))).collect();
        let [mut one, mut two] = [(); 2].map(|()| writer(&plan));
        one.write_numbered(&plan.encode(&given).unwrap(), large)
            .unwrap();
        two.write(&plan.encode(&own).unwrap()).unwrap();
        let (found, _) = finished(one, 5);
        assert_eq!(found, finished(two, 5).0);

        let read: Value = serde_json::from_str(&found).unwrap();
        for (i, feature) in read["features"].as_array().unwrap().iter().enumerate() {
            assert_eq!(feature["id"], large + i as u64);
            let of = feature["properties"].as_object().unwrap();
            assert_eq!(of.len(), names.len() + 1);
            assert_eq!(of[number], feature["id"], "{names:?}");
            for (k, name) in names.iter().enumerate() {
                assert_eq!(of[*name], texts[(i + k) % 5]);
            }
            assert_eq!(feature["geometry"]["coordinates"], json!([i as f64, 2.0]));
        }
        assert_eq!(
            found
                .matches(&format!("\"{number}\":4294967295}},"))
                .count(),
            1
        );
        // One without a number has none there either.
        let mut none = writer(&plan);
        none.write(&plan.encode(&given).unwrap()).unwrap();
        let read: Value = serde_json::from_str(&finished(none, 5).0).unwrap();
        let of = read["features"][0]["properties"].as_object().unwrap();
        assert_eq!(of.len(), names.len());
    }
}

/// The file is that of the features that have a number.
#[test]
fn a_feature_without_a_number_is_left_out() {
    let plan = plan(GeometryType::Point, false, &[]);
    let of = |places: &[f64]| {
        let features: Vec<Feature> = places.iter().map(|&x| point(x, 1.0)).collect();
        plan.encode(&features).unwrap()
    };
    let mut some = writer(&plan);
    some.write_as(&of(&[1.0, 2.0]), &[None, None]).unwrap();
    some.write_as(&of(&[]), &[]).unwrap();
    some.write_as(&of(&[7.0, 8.0, 9.0]), &[None, Some(4), None])
        .unwrap();
    some.write_as(&of(&[8.0, 3.0]), &[None, Some(2)]).unwrap();
    some.write_as(&of(&[5.0, 8.0]), &[Some(9), None]).unwrap();
    let error = some.write_as(&of(&[1.0]), &[]).unwrap_err().to_string();
    assert!(
        error.contains("0 numbers are given for 1 features"),
        "{error}"
    );

    let mut wanted = writer(&plan);
    for (x, id) in [(8.0, 4), (3.0, 2), (5.0, 9)] {
        wanted.write_numbered(&of(&[x]), id).unwrap();
    }
    let (found, wanted) = (finished(some, 3), finished(wanted, 3));
    assert_eq!(found.0, wanted.0);
    assert_eq!(found.1.bytes, wanted.1.bytes);
}

/// A mark whose place was taken back is in the middle of what came after.
#[test]
fn a_mark_serves_once() {
    let plan = plan(GeometryType::Point, false, &[]);
    let of = |x: f64, n: usize| plan.encode(&vec![point(x, 1.0); n]).unwrap();
    let mut file = writer(&plan);
    let first = file.mark();
    file.write(&of(1.0, 1)).unwrap();
    let second = file.mark();
    file.take_back(&first).unwrap();
    file.write(&of(-22.5, 2)).unwrap();
    for void in [&second, &first] {
        let error = file.take_back(void).unwrap_err().to_string();
        assert!(error.contains("were taken back"), "{error}");
    }
    let (text, _) = finished(file, 2);
    let read: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(read["features"].as_array().unwrap().len(), 2);
}

/// Of all pieces, whichever of them reaches farthest on a side.
#[test]
fn the_box_holds_every_piece() {
    let plan = plan(GeometryType::Point, false, &[]);
    let places = [(0.0, 0.0), (-3.0, 1.0), (1.0, -4.0), (5.0, 2.0), (2.0, 6.0)];
    for turn in 0..places.len() {
        let mut file = writer(&plan);
        for i in 0..places.len() {
            let (x, y) = places[(i + turn) % places.len()];
            file.write(&plan.encode(&[point(x, y)]).unwrap()).unwrap();
        }
        let (_, written) = finished(file, 5);
        let wanted = BoundingBox::new(-3.0, -4.0, 5.0, 6.0).unwrap();
        assert_eq!(written.bounds, Some(wanted));
    }
}

#[test]
fn what_would_make_another_file_is_refused() {
    let plan = plan(GeometryType::Point, false, &[]);
    let error = |result: Result<(), Error>| result.unwrap_err().to_string();
    let mut own = point(1.0, 2.0);
    own.id = Some(4);
    let own = plan.encode(&[own]).unwrap();
    let mut writer = writer(&plan);
    assert!(error(writer.write_numbered(&own, 0)).contains("have a number already"));

    let last = i64::MAX as u64;
    let two = plan.encode(&vec![point(0.0, 0.0); 2]).unwrap();
    assert!(error(writer.write_numbered(&two, last)).contains("9223372036854775808"));
    assert!(error(writer.write_numbered(&two, u64::MAX)).contains("GDAL reads none above"));
    let mut beyond = point(1.0, 2.0);
    beyond.id = Some(last + 1);
    assert!(plan.encode(&[beyond]).is_err());

    let mut away = two.clone();
    let bytes = away.take_bytes();
    assert!(error(writer.write(&away)).contains("were not given back"));
    away.put_bytes(bytes);
    let other = self::plan(GeometryType::Point, false, &[]);
    assert!(error(writer.write(&other.encode(&[]).unwrap())).contains("for another file"));

    // Nothing of that changed the file.
    writer.write_numbered(&away, last - 1).unwrap();
    let bad = plan.encode(&[point(0.0, 0.0), point(f64::NAN, 0.0)]);
    let said = bad.unwrap_err().to_string();
    assert!(
        said.starts_with("cannot write a.geojson: ") && said.contains("feature 1"),
        "{said}"
    );
    let mark = writer.mark();
    assert_eq!(mark.features, 2);
    let (text, _) = finished(writer, 2);
    assert!(text.contains("\"id\":9223372036854775807,"));

    let writer = self::writer(&plan);
    assert!(
        writer
            .finish(1)
            .unwrap_err()
            .to_string()
            .contains("0 features were written")
    );
    let held = GeoJsonWriter::create(&plan, Cursor::new(vec![1]));
    assert!(held.unwrap_err().to_string().contains("must be empty"));
}

/// An output that fails once ends the file: what was half written stays wrong.
#[test]
fn a_write_that_failed_cannot_be_finished() {
    let plan = plan(GeometryType::Point, false, &[]);
    let mut room = vec![0; 200];
    struct Small<'a>(Cursor<&'a mut [u8]>);
    impl Write for Small<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Seek for Small<'_> {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            match to {
                SeekFrom::End(0) => Ok(0),
                to => self.0.seek(to),
            }
        }
    }
    let mut writer = GeoJsonWriter::create(&plan, Small(Cursor::new(&mut room))).unwrap();
    let start = writer.mark();
    let some = plan.encode(&vec![point(0.0, 0.0); 9]).unwrap();
    assert!(matches!(
        writer.write_numbered(&some, 0),
        Err(Error::Output { .. })
    ));
    assert!(writer.take_back(&start).is_err());
    assert!(writer.finish(0).is_err());
}

/// The memory of GDAL is counted as GDAL does (V432): with the most positions
/// and triangles that it reads the count is at its limit, but for the few
/// kilobytes that the rest of a feature takes.
#[test]
#[cfg(not(miri))]
fn the_limit_is_that_of_gdal() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/geojson/gdal.json"
    );
    let found: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let most = |key: &str| found["limits"][key].as_u64().unwrap() as usize;
    let [flat, high] = ["positions", "positions_with_z"].map(most);
    let triangles = most("triangles_with_z");
    for held in [
        held_by_gdal(flat, flat, false),
        held_by_gdal(high, high, true),
        held_by_gdal(6 * triangles, 4 * triangles, true),
    ] {
        assert!(
            (MOST_OF_GDAL - 8192..=MOST_OF_GDAL).contains(&held),
            "{held}"
        );
    }
}

#[test]
fn a_feature_that_gdal_does_not_read_is_told() {
    let plan = plan(GeometryType::LineString, false, &[]);
    let line = |n| Feature {
        geometry: Geometry::LineString(vec![Position::new(0.0, 0.0); n]),
        ..point(0.0, 0.0)
    };
    // Its limit is 209,715,200 bytes, 176 for each position.
    let most = 1_191_563;
    let features = plan.encode(&[line(most), line(most + 1)]).unwrap();
    let mut writer = writer(&plan);
    writer.write(&features).unwrap();
    let (_, written) = finished(writer, 2);
    let kinds: Vec<_> = written.warnings.into_iter().map(|w| w.kind).collect();
    assert_eq!(kinds, [WarningKind::LargeFeatures { count: 1 }]);
}

#[test]
fn the_extension_says_the_format() {
    let of = |name: &str| VectorFormat::of(&Location::local(name));
    for name in ["a.geojson", "/b.c/a.x.GeoJSON", "*.geojson"] {
        assert_eq!(of(name).unwrap(), VectorFormat::GeoJson, "{name}");
    }
    assert_eq!(of("a.b/c.FGB").unwrap(), VectorFormat::FlatGeobuf);
    assert_eq!(of("*_a.Gpkg").unwrap(), VectorFormat::GeoPackage);
    for (name, reason) in [
        ("a.shp", ".shp is no format of vector outputs"),
        ("a.json", ".json is no format"),
        ("a.geojson.gz", ".gz is no format"),
        ("a", "no extension"),
        (".geojson", "no extension"),
    ] {
        let said = of(name).unwrap_err().to_string();
        assert!(said.contains(reason), "{said}");
        let known = "write .geojson (GeoJSON), .fgb (FlatGeobuf) or .gpkg (GeoPackage)";
        assert!(said.ends_with(known), "{said}");
    }
}

#[test]
fn a_crs_is_named_as_gdal_names_it() {
    let codes = |h, v| Some(Crs::from_codes(h, v));
    let wkt = |text: &str| Some(Crs::from_wkt(text.as_bytes().to_vec()));
    let none = "for longitude and latitude of WGS 84";
    for (crs, name, lost) in [
        (codes(Some(32617), None), "EPSG::32617", ""),
        (codes(Some(4269), None), "EPSG::4269", ""),
        (codes(Some(4326), None), "OGC:1.3:CRS84", ""),
        (
            codes(Some(32617), Some(5703)),
            ",crs:EPSG::32617,crs:EPSG::5703",
            "",
        ),
        (
            codes(Some(4326), Some(5773)),
            ",crs:EPSG::4326,crs:EPSG::5773",
            "",
        ),
        // A code of GeoTIFF 1.0, whose meaning EPSG has under another.
        (
            codes(Some(32617), Some(5103)),
            ",crs:EPSG::32617,crs:EPSG::5703",
            "",
        ),
        // A vertical code that GDAL does not know would cost the whole CRS.
        (
            codes(Some(32617), Some(4326)),
            "EPSG::32617",
            "EPSG:4326 is not known to be",
        ),
        (
            codes(Some(99_999), Some(5703)),
            ",crs:EPSG::99999,crs:EPSG::5703",
            "has no EPSG:99999",
        ),
        (
            codes(None, Some(5703)),
            "EPSG::5703",
            "nothing says what X and Y are",
        ),
        (
            codes(Some(99_999), None),
            "EPSG::99999",
            "has no EPSG:99999",
        ),
        (codes(None, None), "", none),
        (None, "", none),
        (wkt("LOCAL_CS[\"mine\",UNIT[\"metre\",1]]"), "", none),
        (
            wkt(
                "COMPD_CS[\"both\",PROJCS[\"p\",GEOGCS[\"g\",DATUM[\"d\",SPHEROID[\"s\",1,1]],\
                 PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]],UNIT[\"metre\",1],\
                 AUTHORITY[\"EPSG\",\"32617\"]],VERT_CS[\"v\",VERT_DATUM[\"d\",2005],\
                 UNIT[\"metre\",1]]]",
            ),
            "EPSG::32617",
            "it has no EPSG code",
        ),
    ] {
        let (found, said) = crs::name(crs.as_ref());
        let whole = (!name.is_empty()).then(|| match name.starts_with(',') {
            true => format!("urn:ogc:def:crs{name}"),
            false => format!("urn:ogc:def:crs:{name}"),
        });
        assert_eq!(found, whole);
        assert_eq!(said.is_none(), lost.is_empty(), "{name}: {said:?}");
        assert!(said.unwrap_or_default().contains(lost), "{name}");
    }
}
