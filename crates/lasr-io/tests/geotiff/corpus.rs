//! The rasters that lasR wrote for the corpus, written again: the same grid,
//! cells, band names and no-data value, and the CRS of the source.

use std::sync::Arc;

use lasr_io::LocalFile;
use lasr_io::las::LasFile;
use serde_json::Value;

use super::*;
use crate::golden::{Case, Manifest};

/// A raster of a case, from its header and its cells.
pub fn raster(case: &Case, file: &str) -> Raster {
    let header = case.summary(file);
    let of = |v: &Value| v.as_f64().unwrap();
    let r = of(&header["resolution"][0]);
    let [west, south] = [0, 1].map(|i| of(&header["extent"][i]) / r);
    let [ncols, nrows] = ["width", "height"].map(|k| header[k].as_u64().unwrap() as u32);
    let grid = grid(west.round(), south.round(), ncols, nrows, r);
    assert_eq!(grid.xmin(), of(&header["origin"][0]));
    assert_eq!(grid.ymax(), of(&header["origin"][1]));
    let bands = header["bands"].as_array().unwrap();
    let names = bands.iter().map(|b| b["name"].as_str().unwrap());
    let mut raster = Raster::new(grid, names).unwrap();
    let cells = std::fs::read(case.dir.join(format!("{file}.f32"))).unwrap();
    let of_band = grid.ncells() as usize * 4;
    for (band, cells) in raster.bands_mut().iter_mut().zip(cells.chunks(of_band)) {
        for (to, from) in band.cells_mut().iter_mut().zip(cells.as_chunks().0) {
            *to = f32::from_le_bytes(*from);
        }
    }
    raster
}

pub fn las_crs(relative: &str) -> Option<Crs> {
    let path = golden::path(&format!("tests/data/{relative}"));
    let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
    file.crs().unwrap()
}

#[test]
fn the_rasters_of_some_cases_are_written_alike() {
    let ids = [
        "rasterize_vrt",
        "rasterize_per_chunk_empty",
        "rasterize_metrics",
    ];
    assert_eq!(written_alike(&ids.map(String::from)), 9);
}

/// By name with the tests of the large fixtures, for the time it takes.
#[test]
#[ignore = "takes long unoptimised"]
fn large_fixtures_all_the_rasters_of_the_corpus_are_written_alike() {
    let count = written_alike(&Manifest::load().cases());
    assert!(count >= 84, "{count} rasters");
}

fn written_alike(ids: &[String]) -> usize {
    let manifest = Manifest::load();
    let mut count = 0;
    for id in ids {
        let case = manifest.case(id);
        let files = case.files.clone();
        for file in files.iter().filter_map(|f| f.strip_suffix(".tif.json")) {
            let file = format!("{file}.tif");
            // The cells of a large raster are not kept, and its summary says so.
            if case.summary(&file)["cells"].is_null() {
                continue;
            }
            let raster = raster(&case, &file);
            let bytes = write(&raster, None);
            assert_holds(&bytes, &raster, &format!("{id}/{file}"));
            let names = raster.bands().iter().map(|b| b.name());
            read(&bytes, |tiff| {
                for name in names {
                    // That of a triangulation has no name.
                    if name.is_empty() {
                        assert!(!tiff.tags.contains_key(&42112), "{id}/{file}");
                    } else {
                        assert!(tiff.text(42112).contains(&format!(">{name}</Item>")));
                    }
                }
            });
            count += 1;
        }
    }
    count
}

/// The code of a part of the CRS of a raster: what a deviation says that IO-56
/// gives, else lasR's.
fn expected(case: &Case, file: &str, key: &str) -> Option<u64> {
    let field = format!("{file}#header:crs.{key}");
    let deviation = case.deviations.iter().find(|d| d.fields.contains(&field));
    match deviation {
        // "..., 5703 by IO-56"
        Some(d) => {
            let (before, _) = d.touches.split_once(" by IO-56").unwrap();
            before.rsplit(' ').next().unwrap().parse().ok()
        }
        None => case.summary(file)["crs"][key].as_u64(),
    }
}

#[test]
fn the_crs_of_a_raster_is_that_of_its_source() {
    let manifest = Manifest::load();
    let mut count = 0;
    for id in manifest.cases() {
        let Some(name) = id.strip_prefix("crs_") else {
            continue;
        };
        let name = name.trim_end_matches("_pdrf6");
        let case = manifest.case(&id);
        let Some(file) = case.files.iter().find(|f| f.ends_with(".tif.json")) else {
            continue;
        };
        let file = file.trim_end_matches(".json");
        let crs = las_crs(&format!("synthetic/crs/{name}.las"));
        let raster = raster(&case, file);
        let found = read(&write(&raster, crs.as_ref()), |tiff| tiff.keys());
        let found = found.map(|bytes| lasr_core::crs::GeoKeyDirectory::parse(&bytes).unwrap());
        let code = |keys: &[u16]| {
            let found = found.as_ref()?;
            keys.iter().find_map(|&k| found.code(k)).map(u64::from)
        };
        // A user-defined projection has no code, whatever its base has.
        let projected = found.as_ref().and_then(|k| k.short(3072));
        let horizontal = code(&[3072, 2048]).filter(|_| projected != Some(32767));
        for (key, found) in [
            ("horizontal_epsg", horizontal),
            ("vertical_epsg", code(&[4096])),
        ] {
            assert_eq!(found, expected(&case, file, key), "{id}: {key}");
        }
        count += 1;
    }
    assert_eq!(count, 17);
}
