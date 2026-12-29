//! The files of `tests/golden/geopackage`: what the writer makes of the layers
//! that the GeoJSON files are made of and of a few more, and what GDAL reads
//! from them in the reference image, which `tools/reference/geopackage.py`
//! records in `gdal.json`. The writer must still write the same bytes, and GDAL
//! have read what it was given, which is what it reads from the GeoJSON file.
//!
//! To write the files again, then what GDAL reads from them:
//!
//! ```text
//! cargo test -p lasrust-io --test geopackage -- --ignored write_the_geopackage_files
//! tools/reference/run.sh geopackage
//! ```

use std::io::Cursor;

use lasrust_core::crs::{Crs, epsg};
use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasrust_io::Location;
use lasrust_io::geopackage::{GeoPackagePlan, GeoPackageWriter};
use serde_json::{Value, json};

use crate::made::{Made, TYPES, bits, coordinates, made};
use crate::{fuzz_geopackage, golden};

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

/// The layers that a GeoPackage file holds otherwise than a GeoJSON file.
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
    let location = Location::local("a.gpkg");
    let plan = GeoPackagePlan::new(&location, made.layer.clone()).unwrap();
    let [out, scratch] = [(); 2].map(|()| Cursor::new(Vec::new()));
    let mut writer = GeoPackageWriter::create(&plan, out, scratch).unwrap();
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
    golden::path(&format!("tests/golden/geopackage/{name}"))
}

/// Writes the files again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/geopackage"]
fn write_the_geopackage_files() {
    std::fs::create_dir_all(path("")).unwrap();
    for made in all() {
        std::fs::write(path(&format!("{}.gpkg", made.name)), write(&made)).unwrap();
    }
}

#[test]
fn the_writer_writes_the_files_that_gdal_read() {
    for made in all() {
        let held = std::fs::read(path(&format!("{}.gpkg", made.name))).unwrap();
        assert!(held == write(&made), "{}", made.name);
    }
}

/// What `fuzz/src/geopackage.rs` asks of every page.
#[test]
fn every_page_of_a_file_is_sound() {
    for made in all() {
        let held = std::fs::read(path(&format!("{}.gpkg", made.name))).unwrap();
        let features = (0..).zip(made.features).map(|(id, feature)| Feature {
            id: Some(id),
            ..feature
        });
        let features: Vec<_> = features.collect();
        fuzz_geopackage::compare(&held, &made.layer, &features);
    }
}

fn gdal() -> Value {
    golden::json(&path("gdal.json"))
}

/// The values that GDAL gives of a feature.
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
        let found = &files[&format!("{name}.gpkg")];
        assert_eq!(found["faults"], json!([]), "{name}");
        // GDAL says that it does not know a CRS, and reads the rest.
        let messages = found["messages"].as_array().unwrap().len();
        assert_eq!(messages, usize::from(name == "crs_unknown"), "{name}");
        assert_eq!(found["name"], made.layer.name(), "{name}");
        let codes = match name {
            // The codes of a horizontal and of a vertical CRS have no form.
            "crs_compound" => [Some(32617), Some(32617), None],
            "crs_none" => [None; 3],
            _ => made.codes,
        };
        let is_known = name != "crs_unknown";
        assert_eq!(!found["crs"].is_null(), is_known, "{name}");
        if made.layer.crs().is_none() {
            assert_eq!(found["crs"]["name"], "Undefined Cartesian SRS", "{name}");
        }
        for (key, code) in ["epsg", "projected_epsg", "vertical_epsg"]
            .into_iter()
            .zip(codes)
        {
            if is_known {
                assert_eq!(found["crs"][key], json!(code), "{name}: {key}");
            }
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
        // Of a file without a feature too, and none for the number.
        assert_eq!(found["fields"], fields.collect::<Value>(), "{name}");

        let features = found["features"].as_array().unwrap();
        assert_eq!(features.len(), made.features.len(), "{name}");
        for (id, (found, feature)) in features.iter().zip(&made.features).enumerate() {
            assert_eq!(found["id"], id, "{name}");
            assert_eq!(found["valid"], true, "{name}");
            let [mut read, mut written] = [Vec::new(), Vec::new()];
            bits(&found["coordinates"], &mut read);
            bits(&coordinates(&feature.geometry), &mut written);
            assert_eq!(read, written, "{name}");
            assert_eq!(found["coordinates"], coordinates(&feature.geometry));
            assert_eq!(found["values"], values(feature), "{name}");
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
            &gdal()["files"][format!("{name}.gpkg")],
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
        // A GeoJSON file has the number among the attributes too.
        let mut others = there["fields"].as_array().unwrap().clone();
        assert_eq!(others.pop().unwrap()[0], "id", "{name}");
        assert_eq!(here["fields"], json!(others), "{name}");
        let features = here["features"].as_array().unwrap();
        for (feature, other) in features.iter().zip(there["features"].as_array().unwrap()) {
            let mut values = other["values"].as_array().unwrap().clone();
            assert_eq!(values.pop().as_ref(), Some(&feature["id"]), "{name}");
            assert_eq!(feature["values"], json!(values), "{name}");
            assert_eq!(feature["id"], other["id"], "{name}");
            assert_eq!(feature["coordinates"], other["coordinates"], "{name}");
        }
    }
}

/// Rows that do not fit a leaf, more of them than a node has children, and
/// numbers in any order and with any memory give the file of those in order.
#[test]
fn long_rows_and_numbers_in_any_order() {
    let fields = vec![Field::new("text", FieldType::Text)];
    let layer = Layer::new("layer", GeometryType::Point, false, fields, None).unwrap();
    let plan = GeoPackagePlan::new(&Location::local("a.gpkg"), layer.clone()).unwrap();
    let count = 3_000u64;
    let mut features: Vec<_> = (0..count)
        .map(|i| Feature {
            id: Some(i * i),
            geometry: Geometry::Point(Position::new(i as f64, 1.0)),
            // About the lengths at which a row leaves its page.
            values: vec![FieldValue::Text("é".repeat(match i % 500 {
                0 => 60_000,
                1..90 => 1_970 + i as usize % 500,
                _ => 300,
            }))],
        })
        .collect();
    let write = |features: &[Feature], memory| {
        let [out, scratch] = [(); 2].map(|()| Cursor::new(Vec::new()));
        let mut writer = GeoPackageWriter::create(&plan, out, scratch).unwrap();
        for piece in features.chunks(700) {
            writer.write(&plan.encode(piece).unwrap()).unwrap();
        }
        let ended = writer.finish_within(features.len() as u64, memory);
        ended.map(|(out, _)| out.into_inner())
    };
    let expected = write(&features, 1 << 20).unwrap();
    fuzz_geopackage::compare(&expected, &layer, &features);
    // 1,117 has no divisor with 3,000.
    features = (0..count)
        .map(|i| features[(i * 1_117 % count) as usize].clone())
        .collect();
    for memory in [500, 20_000, 1 << 20] {
        assert!(write(&features, memory).unwrap() == expected, "{memory}");
    }
    features[7].id = features[2_000].id;
    let error = write(&features, 20_000).unwrap_err().to_string();
    assert!(
        error.contains("two of its features have the number"),
        "{error}"
    );
}

#[test]
fn names_that_sqlite_does_not_take_are_errors() {
    let plan = |name: &str, fields: &[&str]| {
        let fields = fields.iter().map(|name| Field::new(*name, FieldType::Real));
        let layer = Layer::new(name, GeometryType::Point, true, fields.collect(), None);
        let plan = GeoPackagePlan::new(&Location::local("a.gpkg"), layer.unwrap());
        plan.map(|_| ()).map_err(|error| error.to_string())
    };
    assert_eq!(plan("layer", &["fid", "geom", "FID_2"]), Ok(()));
    for (name, fields, expected) in [
        ("", &[][..], "needs one of 1 to 255"),
        ("Gpkg_a", &[], "start with gpkg_"),
        ("a", &["Height", "height"], "'Height' and 'height' differ"),
        ("a", &["a\0"], "has a byte 0"),
        (
            "a",
            &[&"n".repeat(1_000_000)],
            "1000000 bytes that SQLite reads",
        ),
    ] {
        let error = plan(name, fields).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    let names: Vec<_> = (0..1_999).map(|i| format!("a{i}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    assert_eq!(plan("a", &names[..1_998]), Ok(()));
    let error = plan("a", &names).unwrap_err();
    assert!(error.contains("holds 1998 at most"), "{error}");
}
