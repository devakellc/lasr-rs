//! The files of `tests/golden/geojson`: what the writer makes of a few layers,
//! and what GDAL reads from them in the reference image, which
//! `tools/reference/geojson.py` records in `gdal.json`. The writer must still
//! write the same bytes, and GDAL have read what it was given.
//!
//! To write the files again, then what GDAL reads from them:
//!
//! ```text
//! cargo test -p lasr-io --test geojson -- --ignored write_the_geojson_files
//! tools/reference/run.sh geojson
//! ```

use std::io::Cursor;

use lasr_core::vector::{FieldType, FieldValue};
use lasr_io::Location;
use lasr_io::geojson::{GeoJsonPlan, GeoJsonWriter};
use serde_json::{Value, json};

use crate::golden;
use crate::made::{Made, TYPES, bits, coordinates, made};

/// The file of a layer, whose features have the numbers from 0.
fn write(made: &Made) -> Vec<u8> {
    let location = Location::Local("a.geojson".into());
    let plan = GeoJsonPlan::new(&location, made.layer.clone());
    let mut writer = GeoJsonWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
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
    golden::path(&format!("tests/golden/geojson/{name}"))
}

/// Writes the files again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/geojson"]
fn write_the_geojson_files() {
    std::fs::create_dir_all(path("")).unwrap();
    for made in made() {
        std::fs::write(path(&format!("{}.geojson", made.name)), write(&made)).unwrap();
    }
}

#[test]
fn the_writer_writes_the_files_that_gdal_read() {
    for made in made() {
        let held = std::fs::read(path(&format!("{}.geojson", made.name))).unwrap();
        assert!(held == write(&made), "{}", made.name);
    }
}

#[test]
fn gdal_read_what_was_written() {
    let all = golden::json(&path("gdal.json"));
    let all = &all["files"];
    assert_eq!(all.as_object().unwrap().len(), made().len());
    for made in made() {
        let name = made.name;
        let found = &all[format!("{name}.geojson")];
        assert_eq!(found["messages"], json!([]), "{name}");
        assert_eq!(found["name"], made.layer.name(), "{name}");
        for (key, code) in ["epsg", "projected_epsg", "vertical_epsg"]
            .into_iter()
            .zip(made.codes)
        {
            assert_eq!(found["crs"][key], json!(code), "{name}: {key}");
        }
        // X is the longitude, the second axis of a geographic CRS.
        let swapped = made.codes[1].is_none();
        let axes = if swapped { [2, 1] } else { [1, 2] };
        assert_eq!(found["crs"]["axes"][0], axes[0], "{name}");
        assert_eq!(found["crs"]["axes"][1], axes[1], "{name}");

        let features = found["features"].as_array().unwrap();
        assert_eq!(features.len(), made.features.len(), "{name}");
        if features.is_empty() {
            // A file without a feature does not say what it would have held.
            assert_eq!(found["geometry"], "Unknown (any)");
            assert_eq!(found["fields"], json!([]));
            continue;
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
        assert_eq!(found["geometry"], of, "{name}");
        let fields = made.layer.fields().iter().map(|field| {
            let of = match field.field_type {
                FieldType::Integer => "Integer64",
                FieldType::Real => "Real",
                FieldType::Text => "String",
            };
            json!([field.name, of])
        });
        assert_eq!(found["fields"], fields.collect::<Value>(), "{name}");
        for (i, (found, feature)) in features.iter().zip(&made.features).enumerate() {
            assert_eq!(found["id"], i, "{name}");
            assert_eq!(found["valid"], true, "{name}");
            let [mut read, mut written] = [Vec::new(), Vec::new()];
            bits(&found["coordinates"], &mut read);
            bits(&coordinates(&feature.geometry), &mut written);
            assert_eq!(read, written, "{name}");
            assert_eq!(found["coordinates"], coordinates(&feature.geometry));
            let values = feature.values.iter().map(|value| match value {
                FieldValue::Integer(value) => json!(value),
                // Not a number is null.
                FieldValue::Real(value) => json!(value),
                FieldValue::Text(value) => json!(value),
                FieldValue::Missing => Value::Null,
            });
            assert_eq!(found["values"], values.collect::<Value>(), "{name}");
        }
    }
}

/// What GDAL does without a member that it understands is why a file without a
/// CRS is told, and why a code that is known to be wrong is not written (V430).
#[test]
fn gdal_takes_a_file_without_a_known_crs_for_wgs_84() {
    let found = &golden::json(&path("gdal.json"))["crs"];
    let epsg = |key: &str| {
        assert_eq!(found[key]["messages"], json!([]), "{key}");
        found[key]["crs"]["epsg"].as_u64()
    };
    for key in ["none", "null", "unknown", "unknown_vertical"] {
        assert_eq!(epsg(key), Some(4979), "{key}");
    }
    assert_eq!(epsg("projected"), Some(32617));
    assert_eq!(epsg("vertical"), Some(5703));
    assert_eq!(epsg("geographic"), Some(4269));
    for (key, codes) in [
        ("compound", [json!(32617), json!(5703)]),
        ("geographic_compound", [Value::Null, json!(5773)]),
    ] {
        let crs = &found[key]["crs"];
        assert_eq!(
            [&crs["projected_epsg"], &crs["vertical_epsg"]],
            [&codes[0], &codes[1]]
        );
    }
}
