//! The files of `tests/golden/geotiff`: what the writer makes of some rasters,
//! and what GDAL reads from them in the reference image, which
//! `tools/reference/geotiff.py` records in the `.json` files beside them. The
//! writer must still write the same bytes, and GDAL have read what it was
//! given.
//!
//! To write the files again, then what GDAL reads from them:
//!
//! ```text
//! cargo test -p lasrust-io --lib --test geotiff -- --ignored write_the_geotiff_files
//! tools/reference/run.sh geotiff
//! ```
//!
//! `past_4_gib` is made by a test in `src/geotiff/tests.rs`.

use lasrust_core::crs::{CrsSource, GEOKEY_DIRECTORY, VERTICAL_CS_TYPE};
use lasrust_core::record::Payload;
use lasrust_io::geotiff::beside;
use serde_json::Value;

use super::corpus::las_crs;
use super::*;
use crate::golden::sha256;

struct Made {
    name: &'static str,
    raster: Raster,
    crs: Option<Crs>,
    /// The codes that GDAL finds for the whole, its horizontal and its vertical
    /// part. It gives the parts of a compound CRS that has a code none.
    codes: [Option<u64>; 3],
    /// A part of the WKT that GDAL gives for a CRS without codes.
    wkt: &'static str,
}

fn made() -> Vec<Made> {
    let mut out = Vec::new();
    let mut add = |name, raster, crs, codes, wkt| {
        out.push(Made {
            name,
            raster,
            crs,
            codes,
            wkt,
        });
    };
    let raster = |grid, bands: &[&str]| {
        let mut raster = Raster::new(grid, bands.iter().copied()).unwrap();
        for (b, band) in raster.bands_mut().iter_mut().enumerate() {
            for (i, v) in band.cells_mut().iter_mut().enumerate() {
                *v = (i % 1000 + b) as f32 / 8.0;
            }
        }
        raster
    };
    let none = [None; 3];

    let mut values = raster(
        grid(-3.0, 9.0, 513, 3, 2.0),
        &["z_max", "a<b & \"c\">", " é\n", ""],
    );
    let cells = values.bands_mut()[1].cells_mut();
    let special = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.0,
        NODATA,
        f32::MAX,
    ];
    cells[510..516].copy_from_slice(&special);
    add("values", values, None, none, "");
    let one = |x, y, r| raster(grid(x, y, 1, 1, r), &["one"]);
    add("one_cell", one(0.0, 0.0, 1.0), None, none, "");
    add("negative", one(-8_850.0, -62_900.0, 0.1), None, none, "");
    add("huge", one(1e15, -1e15, 1.0), None, none, "");
    let empty = Raster::new(grid(0.0, 0.0, 600, 2, 1.0), ["a", "b"]).unwrap();
    add("no_data", empty.clone(), None, none, "");
    let mut omitted = empty;
    omitted.bands_mut()[1].cells_mut()[599] = 7.0;
    add("omitted", omitted, None, none, "");

    // The forms of IO-56.
    let mut crs = |name, crs, codes, wkt| {
        let raster = raster(grid(50.0, 440.0, 2, 2, 10_000.0), &["z"]);
        add(name, raster, Some(crs), codes, wkt);
    };
    let fixture = |name| las_crs(&format!("synthetic/crs/{name}.las")).unwrap();
    let wkt = |name| {
        let path = golden::path(&format!("tests/data/wkt/{name}.wkt"));
        Crs::from_wkt(std::fs::read(path).unwrap())
    };
    let projected = [Some(26917), Some(26917), None];
    crs("crs_keys", fixture("geotiff_projected"), projected, "");
    crs(
        "crs_keys_vertical",
        fixture("geotiff_projected_vertical"),
        [None, Some(26917), Some(5703)],
        "",
    );
    // The code of GeoTIFF 1.0 for NAVD88, which GDAL replaces.
    let mut records = Vec::new();
    if let CrsSource::GeoKeys(held) = fixture("geotiff_projected_vertical").source() {
        records.clone_from(held);
    }
    for record in &mut records {
        if record.record_id == GEOKEY_DIRECTORY
            && let Payload::Bytes(bytes) = &mut record.payload
        {
            for key in bytes.as_chunks_mut::<8>().0 {
                if key[..2] == VERTICAL_CS_TYPE.to_le_bytes() {
                    key[6..].copy_from_slice(&5103u16.to_le_bytes());
                }
            }
        }
    }
    crs(
        "crs_keys_old_vertical",
        Crs::from_geokeys(records),
        [None, Some(26917), Some(5703)],
        "",
    );
    crs(
        "crs_keys_user",
        fixture("geotiff_user_defined"),
        none,
        "Transverse_Mercator",
    );
    crs(
        "crs_keys_custom",
        fixture("geotiff_custom_projection"),
        none,
        "Transverse_Mercator",
    );
    crs("crs_projected", wkt("gdal_26917_wkt1"), projected, "");
    crs(
        "crs_geographic",
        Crs::from_codes(Some(4326), None),
        [Some(4326), Some(4326), None],
        "",
    );
    let compound = [Some(7415), None, None];
    crs(
        "crs_compound",
        Crs::from_codes(Some(7415), None),
        compound,
        "",
    );
    crs(
        "crs_root_code",
        fixture("wkt2_compound_root_code"),
        compound,
        "",
    );
    crs(
        "crs_aux_projected",
        wkt("gdal_esri102003_wkt1"),
        none,
        "Albers_Conic_Equal_Area",
    );
    crs(
        "crs_aux_esri",
        fixture("wkt_esri_authority"),
        none,
        "Mercator",
    );
    crs(
        "crs_aux_geocentric",
        Crs::from_codes(Some(4978), None),
        [Some(4978), Some(4978), None],
        "",
    );
    crs(
        "crs_aux_geographic",
        Crs::from_wkt(
            r#"GEOGCRS["own",DATUM["own",ELLIPSOID["own",6378137,298]],CS[ellipsoidal,2],AXIS["latitude",north],AXIS["longitude",east],UNIT["degree",0.0174532925199433]]"#,
        ),
        none,
        "GEOGCS[\"own\"",
    );
    out
}

/// The files of a VRT, each after the first over a part of the one before it,
/// with names that GDAL could mistake.
fn vrt() -> (Vec<Raster>, Vec<&'static str>) {
    let names = vec![
        "bcts_1.tif",
        " a&b <c> \"d'.tif",
        "NITF_IM:0:e.tif",
        "é\\f%20.tif",
        "g\n h.tif",
        "/i:\\j.tif",
        "<GDAL_WMS>.tif",
    ];
    let rasters = (0..names.len()).map(|i| {
        let n = i as f64;
        let mut raster = Raster::new(grid(n * 2.0 - 5.0, -n, 4, 3, 0.1), ["z", "n"]).unwrap();
        for (b, band) in raster.bands_mut().iter_mut().enumerate() {
            band.cells_mut().fill((10 * b + i) as f32);
            // Shows the file below it.
            band.cells_mut()[4] = NODATA;
        }
        raster
    });
    (rasters.collect(), names)
}

fn files() -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for made in made() {
        let name = format!("{}.tif", made.name);
        if let Some(aux) = plan(&made.raster, made.crs.as_ref()).aux_xml() {
            out.push((format!("{name}.aux.xml"), aux.as_bytes().to_vec()));
        }
        out.push((name, write(&made.raster, made.crs.as_ref())));
    }
    out.push(("big.tif".into(), LastTile::new(3724).write()));
    let (rasters, names) = vrt();
    for (i, raster) in rasters.iter().enumerate() {
        // The script gives them their names, which not every system has.
        out.push((format!("vrt_{i}.tif"), write(raster, None)));
    }
    let grids: Vec<Grid> = rasters.iter().map(|r| *r.grid()).collect();
    let crs = Crs::from_codes(Some(3005), Some(5713));
    let text = super::vrt::text(&grids, &names, &["z", "n"], Some(&crs));
    out.push(("vrt.vrt".into(), text.into_bytes()));
    out
}

fn path(name: &str) -> std::path::PathBuf {
    golden::path(&format!("tests/golden/geotiff/{name}"))
}

/// Writes the files again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/geotiff"]
fn write_the_geotiff_files() {
    std::fs::create_dir_all(path("")).unwrap();
    for (name, data) in files() {
        std::fs::write(path(&name), data).unwrap();
    }
}

#[test]
fn the_writer_writes_the_files_that_gdal_read() {
    for (name, data) in files() {
        let held = std::fs::read(path(&name)).unwrap();
        // A checkout on Windows may give a text other line ends.
        let held = if name.ends_with(".tif") {
            held
        } else {
            String::from_utf8(held)
                .unwrap()
                .replace("\r\n", "\n")
                .into()
        };
        assert!(held == data, "{name}");
    }
}

/// The digest of the cells as the script makes it, with one NaN for all.
fn digest(cells: &[f32]) -> String {
    let bytes: Vec<u8> = cells.iter().flat_map(|v| v.to_le_bytes()).collect();
    sha256::hex(&sha256::sha256(&bytes))
}

fn assert_header(found: &Value, grid: &Grid, codes: [Option<u64>; 3], what: &str) {
    assert_eq!(found["messages"], serde_json::json!([]), "{what}");
    assert_eq!(found["width"], grid.ncols(), "{what}");
    assert_eq!(found["height"], grid.nrows(), "{what}");
    let r = grid.resolution();
    let transform = [grid.xmin(), r, 0.0, grid.ymax(), 0.0, -r];
    assert_eq!(
        found["geotransform"],
        serde_json::json!(transform),
        "{what}"
    );
    for (key, code) in ["epsg", "horizontal_epsg", "vertical_epsg"]
        .into_iter()
        .zip(codes)
    {
        assert_eq!(found["crs"][key].as_u64(), code, "{what}: {key}");
    }
}

#[test]
fn gdal_read_what_was_written() {
    let all = golden::json(&path("gdal.json"));
    for made in made() {
        let name = format!("{}.tif", made.name);
        let found = &all["files"][&name];
        assert_header(found, made.raster.grid(), made.codes, &name);
        assert_eq!(found["structure"]["COMPRESSION"], "DEFLATE");
        // Without a word, a cell is an area.
        assert_ne!(found["area_or_point"], "Point", "{name}");
        let wkt = found["crs"]["wkt"].as_str().unwrap();
        assert!(wkt.contains(made.wkt), "{name}: {wkt}");
        assert_eq!(wkt.is_empty(), made.crs.is_none(), "{name}");
        let bands = found["bands"].as_array().unwrap();
        assert_eq!(bands.len(), made.raster.bands().len());
        for (found, band) in bands.iter().zip(made.raster.bands()) {
            assert_eq!(found["name"], band.name(), "{name}");
            assert_eq!(found["type"], "Float32");
            assert_eq!(found["nodata"], -9999.0);
            assert_eq!(found["block"], serde_json::json!([512, 512]));
            assert_eq!(found["sha256"], digest(band.cells()), "{name}");
        }
        let bytes = std::fs::read(path(&name)).unwrap();
        let tiles = read(&bytes, |t| {
            t.integers(325).iter().filter(|&&n| n > 0).count()
        });
        assert_eq!(found["tiles"], tiles, "{name}");
    }
}

#[test]
fn gdal_shows_a_vertical_crs_without_being_asked() {
    let all = golden::json(&path("gdal.json"));
    for made in made() {
        let name = format!("{}.tif", made.name);
        let crs = &all["files"][&name]["crs"];
        // It shows the codes of GeoTIFF 1.0 only when it is asked.
        let same = made.name != "crs_keys_old_vertical";
        assert_eq!(crs["wkt_unasked"] == crs["wkt"], same, "{name}");
    }
}

#[test]
fn gdal_finds_beside_a_raster_what_goes_with_it() {
    let found = &golden::json(&path("gdal.json"))["beside"];
    let names = beside(std::path::Path::new("a.tif")).map(|p| p.display().to_string());
    assert_eq!(found["listed"], serde_json::json!(names));
    // The cells are 2; the files are those of a raster of 1.
    let stale = serde_json::json!({"cell": 2, "overview": 1, "mask": 0, "maximum": 1});
    assert_eq!(found["read_with_those_of_an_old_raster"], stale);
    assert_eq!(found["left_by_create"], serde_json::json!([]));
}

#[test]
fn gdal_read_a_bigtiff() {
    let found = &golden::json(&path("gdal.json"))["files"]["big.tif"];
    let grid = LastTile::new(3724).0;
    assert_header(found, &grid, [None; 3], "big.tif");
    assert_eq!(found["tiles"], 1);
    let first = [0, 512 * 3723, 7];
    assert_eq!(found["bands"][0]["first"], serde_json::json!(first));
    assert_eq!(found["bands"][0]["valid"], 1);
}

#[test]
fn gdal_shows_the_files_of_a_vrt_in_their_order() {
    let found = &golden::json(&path("gdal.json"))["files"]["vrt.vrt"];
    let whole = grid(-5.0, -6.0, 16, 9, 0.1);
    let (rasters, _) = vrt();
    let mut expected = Raster::new(whole, ["z", "n"]).unwrap();
    for raster in &rasters {
        let g = raster.grid();
        let x = ((g.xmin() - whole.xmin()) / 0.1).round() as usize;
        let y = ((whole.ymax() - g.ymax()) / 0.1).round() as usize;
        for (to, from) in expected.bands_mut().iter_mut().zip(raster.bands()) {
            for (i, &v) in from
                .cells()
                .iter()
                .enumerate()
                .filter(|(_, v)| **v != NODATA)
            {
                to.cells_mut()[(y + i / 4) * 16 + x + i % 4] = v;
            }
        }
    }
    assert_header(found, &whole, [None, Some(3005), Some(5713)], "vrt.vrt");
    let bands = found["bands"].as_array().unwrap();
    for (found, band) in bands.iter().zip(expected.bands()) {
        assert_eq!(found["name"], band.name());
        assert_eq!(found["nodata"], -9999.0);
        assert_eq!(found["sha256"], digest(band.cells()));
    }
}
