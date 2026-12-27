//! The files of `tests/golden/flatgeobuf`: what the writer makes of the layers
//! that the GeoJSON files are made of and of a few more, and what GDAL reads
//! from them in the reference image, which `tools/reference/flatgeobuf.py`
//! records in `gdal.json`. The writer must still write the same bytes, and GDAL
//! have read what it was given, which is what it reads from the GeoJSON file.
//!
//! To write the files again, then what GDAL reads from them:
//!
//! ```text
//! cargo test -p lasrust-io --test flatgeobuf -- --ignored write_the_flatgeobuf_files
//! tools/reference/run.sh flatgeobuf
//! ```

use std::io::Cursor;

use lasrust_core::crs::{Crs, epsg};
use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasrust_io::Location;
use lasrust_io::flatgeobuf::{FlatGeobufPlan, FlatGeobufWriter};
use serde_json::{Value, json};

use crate::made::{Made, TYPES, bits, coordinates, made};
use crate::{fuzz_flatgeobuf, golden};

fn point(x: f64, y: f64) -> Feature {
    Feature {
        id: None,
        geometry: Geometry::Point(Position::with_z(x, y, 3.0)),
        values: Vec::new(),
    }
}

/// A WKT without a code of its own: that of a table, with another name.
fn without_code(code: u32) -> String {
    let wkt = epsg::lookup(code).unwrap().wkt;
    let cut = wkt.rfind(",AUTHORITY[").unwrap();
    format!("{}]", &wkt[..cut]).replace("UTM zone 17N", "UTM zone 17N of é")
}

/// The layers that a FlatGeobuf file holds otherwise than a GeoJSON file.
fn more() -> Vec<Made> {
    let of = |name, crs, codes| Made {
        name,
        layer: Layer::new("layer", GeometryType::Point, true, Vec::new(), Some(crs)).unwrap(),
        features: vec![point(481_260.0, 3_812_921.0)],
        codes,
    };
    let compound = format!(
        "COMPD_CS[\"both\",{},VERT_CS[\"height of none\",VERT_DATUM[\"none\",2005],\
         UNIT[\"metre\",1],AXIS[\"Up\",UP]]]",
        epsg::lookup(32617).unwrap().wkt
    );
    vec![
        of(
            "crs_wkt",
            Crs::from_wkt(without_code(32617)),
            [None, None, None],
        ),
        of(
            "crs_wkt_compound",
            Crs::from_wkt(compound),
            [None, Some(32617), None],
        ),
        of(
            "crs_compound_code",
            Crs::from_codes(Some(7415), None),
            [Some(7415), Some(28992), Some(5709)],
        ),
        of(
            "crs_vertical",
            Crs::from_codes(None, Some(5703)),
            [Some(5703), None, Some(5703)],
        ),
        of(
            "crs_unknown",
            Crs::from_codes(Some(99_999), None),
            [None; 3],
        ),
        of(
            "crs_unknown_wkt",
            Crs::from_wkt(epsg::lookup(32617).unwrap().wkt.replace("32617", "99999")),
            [Some(99_999), Some(99_999), None],
        ),
        Made {
            name: "many",
            layer: Layer::new(
                "many",
                GeometryType::LineString,
                false,
                vec![Field::new("ID", FieldType::Text)],
                None,
            )
            .unwrap(),
            features: (0..700).map(line).collect(),
            codes: [None; 3],
        },
    ]
}

/// A short line, somewhere: the index of 700 has four levels.
fn line(i: u32) -> Feature {
    let mix = |by: u32| f64::from(i.wrapping_mul(by) >> 16) * 0.1;
    let (x, y) = (mix(2_654_435_761), mix(1_664_525));
    Feature {
        id: None,
        geometry: Geometry::LineString(vec![
            Position::new(x, y),
            Position::new(x + 60.0, y - 45.5),
        ]),
        values: vec![FieldValue::Text(format!("n{i}"))],
    }
}

fn all() -> Vec<Made> {
    made().into_iter().chain(more()).collect()
}

/// The file of a layer, whose features have the numbers from 0.
fn write(made: &Made) -> Vec<u8> {
    let location = Location::local("a.fgb");
    let plan = FlatGeobufPlan::new(&location, made.layer.clone()).unwrap();
    let plan = plan.with_numbers();
    let [out, scratch] = [(); 2].map(|()| Cursor::new(Vec::new()));
    let mut writer = FlatGeobufWriter::create(&plan, out, scratch).unwrap();
    // In two pieces.
    let (first, second) = made.features.split_at(made.features.len() / 2);
    writer
        .write_numbered(&plan.encode(first).unwrap(), 0)
        .unwrap();
    writer
        .write_numbered(&plan.encode(second).unwrap(), first.len() as u64)
        .unwrap();
    let (out, written) = writer.finish(made.features.len() as u64).unwrap();
    assert_eq!(out.get_ref().len() as u64, written.bytes);
    out.into_inner()
}

fn path(name: &str) -> std::path::PathBuf {
    golden::path(&format!("tests/golden/flatgeobuf/{name}"))
}

/// Writes the files again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/flatgeobuf"]
fn write_the_flatgeobuf_files() {
    std::fs::create_dir_all(path("")).unwrap();
    for made in all() {
        std::fs::write(path(&format!("{}.fgb", made.name)), write(&made)).unwrap();
    }
}

#[test]
fn the_writer_writes_the_files_that_gdal_read() {
    for made in all() {
        let held = std::fs::read(path(&format!("{}.fgb", made.name))).unwrap();
        assert!(held == write(&made), "{}", made.name);
    }
}

/// The header, the index, each feature and every number in them stand at a
/// multiple of what they are wide, from the start of the file, as version 3.0.1
/// of the format asks for: the JavaScript library reads no others.
#[test]
fn everything_in_a_file_is_aligned() {
    for made in all() {
        let held = std::fs::read(path(&format!("{}.fgb", made.name))).unwrap();
        let features = (0..).zip(made.features).map(|(id, feature)| Feature {
            id: Some(id),
            ..feature
        });
        let features: Vec<_> = features.collect();
        // Its reader asks at every step.
        fuzz_flatgeobuf::compare(&held, &made.layer, &features, true);
    }
}

fn gdal() -> Value {
    golden::json(&path("gdal.json"))
}

/// The values that GDAL gives of a feature, without its number, the last.
fn values(of: &Feature) -> Value {
    let values = of.values.iter().map(|value| match value {
        FieldValue::Integer(value) => json!(value),
        // Not a number is null.
        FieldValue::Real(value) => json!(value),
        FieldValue::Text(value) => json!(value),
        FieldValue::Missing => Value::Null,
    });
    values.collect()
}

#[test]
fn gdal_read_what_was_written() {
    let gdal = gdal();
    let files = gdal["files"].as_object().unwrap();
    assert_eq!(files.len(), all().len());
    for made in all() {
        let name = made.name;
        let found = &files[&format!("{name}.fgb")];
        assert_eq!(found["messages"], json!([]), "{name}");
        assert_eq!(found["name"], made.layer.name(), "{name}");
        // The codes of a horizontal and of a vertical CRS have no form.
        let codes = match name {
            "crs_none" => [None; 3],
            "crs_compound" => [Some(32617), Some(32617), None],
            _ => made.codes,
        };
        assert_eq!(found["crs"].is_null(), made.layer.crs().is_none(), "{name}");
        for (key, code) in ["epsg", "projected_epsg", "vertical_epsg"]
            .into_iter()
            .zip(codes)
        {
            assert_eq!(found["crs"][key], json!(code), "{name}: {key}");
        }
        let of = ["Point", "Line String", "Polygon", "Multi Polygon"];
        let of = of[TYPES
            .iter()
            .position(|&t| t == made.layer.geometry())
            .unwrap()];
        let of = match made.layer.has_z() {
            true => format!("3D {of}"),
            false => of.into(),
        };
        // Of a file without a feature too.
        assert_eq!(found["geometry"], of, "{name}");
        let fields = made.layer.fields().iter().map(|field| {
            let of = match field.field_type {
                FieldType::Integer => "Integer64",
                FieldType::Real => "Real",
                FieldType::Text => "String",
            };
            json!([field.name, of])
        });
        let number = match name {
            "many" => "id_2",
            _ => "id",
        };
        // Of a file without a feature too.
        let number = json!([number, "Integer64"]);
        assert_eq!(
            found["fields"],
            fields.chain([number]).collect::<Value>(),
            "{name}"
        );
        assert_eq!(found["indexed"], !made.features.is_empty(), "{name}");

        let features = found["features"].as_array().unwrap();
        assert_eq!(features.len(), made.features.len(), "{name}");
        let mut seen = vec![false; features.len()];
        for (place, found) in features.iter().enumerate() {
            // What GDAL calls the number of a feature is its place.
            assert_eq!(found["id"], place, "{name}");
            assert_eq!(found["valid"], true, "{name}");
            let held = found["values"].as_array().unwrap();
            let (id, held) = held.split_last().unwrap();
            let id = id.as_u64().unwrap() as usize;
            assert!(!std::mem::replace(&mut seen[id], true), "{name}");
            let feature = &made.features[id];
            let [mut read, mut written] = [Vec::new(), Vec::new()];
            bits(&found["coordinates"], &mut read);
            bits(&coordinates(&feature.geometry), &mut written);
            assert_eq!(read, written, "{name}");
            assert_eq!(found["coordinates"], coordinates(&feature.geometry));
            assert_eq!(json!(held), values(feature), "{name}");
        }
    }
}

/// GDAL reads the same layer from both files, but for what GeoJSON cannot say.
#[test]
fn gdal_reads_the_same_from_the_geojson_file() {
    let others = golden::json(&golden::path("tests/golden/geojson/gdal.json"));
    for made in made() {
        let name = made.name;
        let [here, there] = [
            &gdal()["files"][format!("{name}.fgb")],
            &others["files"][format!("{name}.geojson")],
        ];
        assert!(there.is_object(), "{name}");
        assert_eq!(here["name"], there["name"], "{name}");
        if !["crs_none", "crs_compound"].contains(&name) {
            assert_eq!(here["crs"], there["crs"], "{name}");
        }
        if made.features.is_empty() {
            continue;
        }
        assert_eq!(here["geometry"], there["geometry"], "{name}");
        let mut fields = here["fields"].clone();
        // The type of the numbers is that of the values in a GeoJSON file, which are small.
        let last = fields.as_array_mut().unwrap().last_mut().unwrap();
        assert_eq!(*last, json!(["id", "Integer64"]), "{name}");
        last[1] = "Integer".into();
        assert_eq!(fields, there["fields"], "{name}");
        for feature in here["features"].as_array().unwrap() {
            let held = feature["values"].as_array().unwrap();
            let id = held.last().unwrap().as_u64().unwrap() as usize;
            let other = &there["features"][id];
            assert_eq!(feature["values"], other["values"], "{name}");
            assert_eq!(feature["coordinates"], other["coordinates"], "{name}");
        }
    }
}

/// A window of GDAL goes through the index, and finds what it finds in a copy
/// in memory that has none.
#[test]
fn gdal_finds_through_the_index_what_it_finds_without() {
    let windows = gdal()["windows"].as_array().unwrap().clone();
    let counts: Vec<_> = windows
        .iter()
        .map(|window| {
            assert_eq!(window["indexed"], window["searched"]);
            window["indexed"].as_array().unwrap().len()
        })
        .collect();
    assert!(counts.contains(&700) && counts.contains(&0), "{counts:?}");
    assert!(counts.iter().any(|n| (1..100).contains(n)), "{counts:?}");
}

/// Why a file has an index.
#[test]
fn gdal_seeks_nothing_in_a_file_without_an_index() {
    let gdal = gdal();
    assert_eq!(gdal["without_index"], json!([false, false]));
    assert_eq!(gdal["with_index"], json!([true, true]));
}
