//! Cloud Optimized GeoTIFF files (IO-60): that they are the bytes in which GDAL found
//! what `tests/golden/cog/gdal.json` says, whatever they are made with.
//!
//! The files are not kept, but their digests. To write them again into `target/cog`,
//! then what GDAL finds in them:
//!
//! ```text
//! cargo test -p lasr-io --test geotiff -- --ignored write_the_cog_files
//! tools/reference/run.sh cog
//! ```

use std::sync::Mutex;

use lasr_core::raster::TILE_SIZE;
use lasr_io::geotiff::{CogPlan, Resampling, Scratch, Working};
use rayon::prelude::*;
use serde_json::Value;

use super::corpus::las_crs;
use super::*;
use crate::golden::sha256;

struct Made {
    /// The part before the first dot names the raster, the next the method.
    name: String,
    raster: Box<dyn ReadTiles + Send>,
    crs: Option<Crs>,
    method: Resampling,
}

impl Made {
    fn of(name: &str, raster: Raster, crs: Option<Crs>, method: Resampling) -> Self {
        Self {
            name: format!("{name}.{}.tif", method.name()),
            raster: Box::new(raster),
            crs,
            method,
        }
    }
}

/// Numbers without a pattern, rounded so that some are equal, with holes.
fn rough(ncols: u32, nrows: u32, bands: &[&str]) -> Raster {
    let mut raster = Raster::new(grid(-3.0, 9.0, ncols, nrows, 0.5), bands.to_vec()).unwrap();
    let mut seed = 0x9E37_79B9u32;
    for (b, band) in raster.bands_mut().iter_mut().enumerate() {
        for (i, v) in band.cells_mut().iter_mut().enumerate() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let (row, col) = (i as u32 / ncols, i as u32 % ncols);
            // Single cells, and a disc of some tiles' corner.
            let (y, x) = (row.abs_diff(500), col.abs_diff(480));
            if seed.is_multiple_of(9) || y * y + x * x < 60 * 60 {
                continue;
            }
            let ground = f64::from(row) * 0.31 - f64::from(col) * 0.17;
            *v = (ground + f64::from((seed >> 8) % 40) / 4.0) as f32 + b as f32;
        }
    }
    raster
}

/// Some cells that are not numbers, beside others and beside cells without data.
fn with_nan() -> Raster {
    let mut raster = rough(601, 60, &["z"]);
    for v in raster.bands_mut()[0].cells_mut().iter_mut().step_by(47) {
        *v = f32::NAN;
    }
    raster
}

/// Values around the one of no data, which many means of them are. GDAL takes those up to
/// four steps of an `f32` from it, 1/1024 each, for it too.
fn near_no_data() -> Raster {
    let mut raster = rough(601, 60, &["z"]);
    let mut i = 0usize;
    for v in raster.bands_mut()[0].cells_mut() {
        if *v != NODATA {
            i += 1;
            *v = NODATA
                + [1024, -1024, 512, -512, 4, -4, 5, -5][(*v as usize % 8) ^ (i % 2)] as f32
                    / 1024.0;
        }
    }
    raster
}

/// A raster of which one tile has data.
struct Lone(Grid, Tile);

impl ReadTiles for Lone {
    fn grid(&self) -> &Grid {
        &self.0
    }
    fn band_count(&self) -> usize {
        1
    }
    fn band_name(&self, _: usize) -> &str {
        "lone"
    }
    fn read_tile(&self, _: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        if tile == self.1 {
            for (i, v) in cells.iter_mut().enumerate() {
                *v = i as f32;
            }
        }
        Ok(tile == self.1)
    }
}

/// The rasters whose names start with one of these take long unoptimised.
const LARGE: [&str; 3] = ["deep", "wide", "big"];

fn made() -> Vec<Made> {
    let mut out = Vec::new();
    let mut add = |name: &str, raster: Raster, crs, method: Resampling| {
        out.push(Made::of(name, raster, crs, method));
    };
    for method in Resampling::ALL {
        add("odd", rough(601, 401, &["z"]), None, method);
        add("nan", with_nan(), None, method);
        add("near", near_no_data(), None, method);
    }
    let bilinear = Resampling::Bilinear;
    let fixture = |name| las_crs(&format!("synthetic/crs/{name}.las"));
    let mut bands = rough(600, 700, &["z_max", "a<b & \"c\">", ""]);
    bands.bands_mut()[1].cells_mut().fill(NODATA);
    add("bands", bands, fixture("geotiff_projected"), bilinear);
    add("tile", rough(512, 512, &["z"]), None, bilinear);
    add("cell", rough(1, 1, &["z"]), None, bilinear);
    add(
        "empty",
        Raster::new(grid(0.0, 0.0, 600, 2, 1.0), ["a", "b"]).unwrap(),
        None,
        bilinear,
    );
    out
}

fn made_large() -> Vec<Made> {
    let mut out = Vec::new();
    for method in Resampling::ALL {
        out.push(Made::of("deep", rough(1103, 621, &["z"]), None, method));
        // Two strips of the first overview, whose three rows become one.
        out.push(Made::of("wide", rough(9001, 3, &["z"]), None, method));
    }
    let columns = 75 * TILE_SIZE;
    out.push(Made {
        name: "big.nearest.tif".into(),
        raster: Box::new(Lone(
            grid(0.0, 0.0, columns, 50 * TILE_SIZE, 1.0),
            Tile { row: 49, col: 74 },
        )),
        crs: None,
        method: Resampling::Nearest,
    });
    out
}

/// A scratch file in memory.
#[derive(Default)]
struct InMemory(Mutex<Vec<u8>>);

impl Scratch for InMemory {
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        let mut held = self.0.lock().unwrap();
        assert_eq!(held.len() as u64, at);
        held.extend(bytes);
        Ok(())
    }
    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        bytes.copy_from_slice(&self.0.lock().unwrap()[at as usize..][..bytes.len()]);
        Ok(())
    }
}

fn plan_of(made: &Made) -> CogPlan {
    let cells = &made.raster;
    let names = (0..cells.band_count()).map(|b| cells.band_name(b).to_owned());
    let location = Location::Local("out/a.tif".into());
    CogPlan::new(
        &location,
        cells.grid(),
        names,
        made.crs.as_ref(),
        made.method,
    )
    .unwrap()
}

/// The file, and how often a scratch file was made.
fn write_cog(made: &Made, pool: &ThreadPool, at_once: usize, keep: u64) -> (Vec<u8>, u32) {
    write_so(made, pool, Working::new(at_once, keep))
}

fn write_so(made: &Made, pool: &ThreadPool, working: Working) -> (Vec<u8>, u32) {
    let mut scratches = 0;
    let mut scratch = || {
        scratches += 1;
        Ok(Box::<InMemory>::default() as Box<dyn Scratch>)
    };
    let out = Cursor::new(Vec::new());
    let plan = plan_of(made);
    let written = plan.write(&*made.raster, pool, working, &mut scratch, out);
    let (out, summary) = written.unwrap();
    assert_eq!(summary.omitted, 0);
    assert_eq!(summary.bytes, out.get_ref().len() as u64);
    (out.into_inner(), scratches)
}

#[test]
#[ignore = "writes target/cog, for tools/reference/cog.py"]
fn write_the_cog_files() {
    // Beside those of runs, which a test of `lasr-engine` writes there.
    let dir = golden::path("target/cog");
    std::fs::create_dir_all(&dir).unwrap();
    for made in made().into_iter().chain(made_large()) {
        let (bytes, _) = write_cog(&made, pool(), 4, u64::MAX);
        std::fs::write(dir.join(&made.name), bytes).unwrap();
    }
}

/// GDAL validated these files, read from them the cells that were given, and made the
/// same overviews of these cells itself.
fn assert_validated(all: &[Made], is_large: bool) {
    let known = golden::json(&golden::path("tests/golden/cog/gdal.json"));
    let files = known["files"].as_object().unwrap();
    let is_of = |name: &&String| {
        LARGE.iter().any(|n| name.starts_with(n)) == is_large && !name.starts_with("run_")
    };
    assert_eq!(files.keys().filter(is_of).count(), all.len());
    all.par_iter().for_each(|made| {
        let (name, found) = (&made.name, &files[&made.name]);
        let (bytes, _) = write_cog(made, pool(), 4, u64::MAX);
        let digest = sha256::hex(&sha256::sha256(&bytes));
        assert_eq!(found["sha256"], digest, "{name}");
        let images = layout::check(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(images.len(), 1 + plan_of(made).overviews(), "{name}");
        assert_eq!(found["messages"], serde_json::json!([]), "{name}");
        assert_eq!(found["layout"], "COG", "{name}");
        let grid = made.raster.grid();
        let size = [grid.nrows(), grid.ncols()];
        assert_eq!(found["size"], serde_json::json!(size), "{name}");
        let overviews = found["overviews"].as_array().unwrap();
        assert_eq!(overviews.len(), plan_of(made).overviews(), "{name}");
        for overview in overviews {
            let unequal: Vec<_> = overview["bands"].as_array().unwrap().iter().collect();
            assert!(
                unequal.iter().all(|b| b["unequal"] == 0),
                "{name}: {unequal:?}"
            );
        }
        let is_big = name.starts_with("big");
        assert_eq!(found["big"], Value::Bool(is_big), "{name}");
        assert_eq!(plan_of(made).is_big(), is_big);
        if is_big {
            return;
        }
        for (b, band) in found["bands"].as_array().unwrap().iter().enumerate() {
            assert_eq!(band["name"], made.raster.band_name(b), "{name}");
            assert_eq!(band["sha256"], digest_of(&*made.raster, b), "{name}");
        }
    });
}

#[test]
fn the_files_are_those_that_gdal_validated() {
    assert_validated(&made(), false);
}

#[test]
#[ignore = "takes long unoptimised"]
fn large_fixtures_the_long_files_are_those_that_gdal_validated() {
    assert_validated(&made_large(), true);
}

/// The digest of the cells of a band, row by row.
fn digest_of(raster: &dyn ReadTiles, band: usize) -> String {
    let (ncols, nrows) = (raster.grid().ncols(), raster.grid().nrows());
    let side = TILE_SIZE as usize;
    let mut all = vec![NODATA; ncols as usize * nrows as usize];
    let mut cells = vec![0.0; side * side];
    for row in 0..raster.grid().tile_rows() {
        for col in 0..raster.grid().tile_cols() {
            if !raster
                .read_tile(band, Tile { row, col }, &mut cells)
                .unwrap()
            {
                continue;
            }
            let [rows, cols] = raster.grid().tile_extent(Tile { row, col });
            for (row, line) in rows.zip(cells.chunks(side)) {
                let start = row as usize * ncols as usize + cols.start as usize;
                all[start..start + cols.len()].copy_from_slice(&line[..cols.len()]);
            }
        }
    }
    let bytes: Vec<u8> = all.iter().flat_map(|v| v.to_le_bytes()).collect();
    sha256::hex(&sha256::sha256(&bytes))
}

#[test]
fn a_cog_is_the_same_whatever_it_is_made_with() {
    let made = Made::of("a", rough(1100, 300, &["a", "b"]), None, Resampling::Cubic);
    let (bytes, scratches) = write_cog(&made, pool(), 4, u64::MAX);
    assert_eq!(scratches, 0);
    for (threads, at_once, keep) in [(1, 1, 0), (3, 7, 100_000)] {
        let (again, scratches) = write_cog(&made, &pool_of(threads), at_once, keep);
        assert_eq!(scratches, 1);
        assert!(again == bytes, "{threads} {at_once} {keep}");
    }
    let wide = Made::of("a", rough(300, 4700, &["a"]), None, Resampling::Cubic);
    let (bytes, _) = write_cog(&wide, pool(), 4, u64::MAX);
    for strip in [1, 2, 3, 8] {
        let working = Working {
            strip,
            ..Working::new(3, u64::MAX)
        };
        assert!(write_so(&wide, pool(), working).0 == bytes, "{strip}");
    }
}

/// What the checker of the layout is worth: it finds each kind of damage, in whatever band
/// and image it is.
#[test]
fn the_checker_finds_every_kind_of_damage() {
    let made = Made::of(
        "a",
        rough(1100, 300, &["a", "b"]),
        None,
        Resampling::Average,
    );
    let (good, _) = write_cog(&made, pool(), 4, u64::MAX);
    let images = layout::check(&good).unwrap();
    assert_eq!(images.len(), 3);
    let find = |text: &str| {
        let all = good.windows(text.len());
        all.into_iter().position(|w| w == text.as_bytes()).unwrap()
    };
    let refused = |change: &dyn Fn(&mut Vec<u8>), why: &str| {
        let mut bad = good.clone();
        change(&mut bad);
        assert!(bad != good, "{why}");
        let found = layout::check(&bad)
            .err()
            .unwrap_or_else(|| panic!("nothing: {why}"));
        assert!(found.contains(why), "{found}, not {why}");
    };
    refused(&|b| b[0] = b'M', "no TIFF");
    refused(&|b| b[2] = 44, "no TIFF");
    refused(&|b| b[8] = b'g', "no description");
    refused(&|b| b[4] += 2, "first directory");
    // Without the line, and the size as it is then.
    let without = |b: &mut Vec<u8>| {
        let (at, line) = (find("INTERLEAVE"), "INTERLEAVE=BAND\n".len());
        b.drain(at..at + line);
        b.splice(at + 10..at + 10, vec![b' '; line]);
    };
    refused(&without, "the description is");
    let wrong = find("LAST_4_BYTES");
    refused(&|b| b[wrong] = b'F', "the description is");
    for (index, image) in images.iter().enumerate() {
        let value = |tag: u16| image.values[&tag].0.start;
        refused(&|b| b[value(259)] = 5, "tag 259");
        refused(&|b| b[value(284)] = 1, "not separate");
        // Two rows more or fewer, in as many tiles.
        refused(&|b| b[value(257)] ^= 2, "no overview");
        if index > 0 {
            refused(&|b| b[value(254)] = 0, "no overview");
        }
        // The first and the last tile of each band.
        let of_band = image.tiles.len() / 2;
        for place in [0, of_band - 1, of_band, 2 * of_band - 1] {
            let tile = &image.tiles[place];
            let what = |why: &str| format!("tile {place} of image {index} {why}");
            refused(&|b| b[tile.start - 4] ^= 1, &what("does not stand"));
            refused(&|b| b[tile.end] ^= 1, &what("does not end"));
            refused(&|b| b[tile.start + 9] ^= 0x55, &what("cannot be unpacked"));
            refused(&|b| b[value(324) + 4 * place] ^= 1, &what("is at"));
            refused(&|b| b[value(325) + 4 * place] ^= 1, &what(""));
        }
        if of_band > 1 {
            // Two tiles in each other's place, as in another order.
            refused(
                &|b| {
                    for tag in [324, 325] {
                        let at = value(tag);
                        let (one, two) = b[at..at + 8].split_at_mut(4);
                        one.swap_with_slice(two);
                    }
                },
                &format!("tile 0 of image {index} is at"),
            );
        }
    }
    // The directory of the last overview is there, and nothing names it.
    let last = images[2].directory as u32;
    let to_last = |w: &[u8]| w == last.to_le_bytes();
    let at = good.windows(4).position(to_last).unwrap();
    refused(&|b| b[at..at + 4].fill(0), "an overview is missing");
    let first = images[0].directory as u32;
    refused(
        &|b| b[at..at + 4].copy_from_slice(&first.to_le_bytes()),
        "not in its order",
    );
    refused(&|b| b.push(0), "are used");
    refused(&|b| b.truncate(b.len() - 1), "beyond the file");
}

/// A file is a BigTIFF by the most that its tiles can take, with the bytes around each: a
/// tile that does not compress is larger than its cells.
#[test]
fn a_cog_is_big_before_it_can_be_too_long() {
    let of = |side: u32| {
        let cells = side * TILE_SIZE;
        let location = Location::Local("a.tif".into());
        let grid = grid(0.0, 0.0, cells, cells, 1.0);
        CogPlan::new(&location, &grid, ["a"], None, Resampling::Nearest).unwrap()
    };
    // 3,619 and 3,804 tiles: 4,096 of 1 MiB are 4 GiB, but 3,723 can be.
    assert!(!of(52).is_big());
    assert!(of(53).is_big());
}

/// Our own reader takes the first image, as every reader does.
#[test]
fn a_cog_reads_as_its_raster() {
    let raster = rough(600, 513, &["a", "b"]);
    let expected: Vec<Vec<f32>> = raster.bands().iter().map(|b| b.cells().to_vec()).collect();
    let made = Made::of("a", raster, None, Resampling::Mode);
    let (bytes, _) = write_cog(&made, pool(), 2, u64::MAX);
    let start = std::str::from_utf8(&bytes[8..208]).unwrap();
    assert!(start.starts_with("GDAL_STRUCTURAL_METADATA_SIZE=000156 bytes\n"));
    assert!(start.contains("\nINTERLEAVE=BAND\nKNOWN_INCOMPATIBLE_EDITION=NO\n "));
    let tiff = super::read::open(bytes).unwrap();
    for (band, expected) in (1..).zip(&expected) {
        assert_cells(&super::read::whole(&tiff, band), expected, "a COG");
    }
}

/// A disk that is full, or a scratch file that does not give back what it got.
#[test]
fn a_scratch_file_that_fails_ends_the_write() {
    struct Full;
    impl Scratch for Full {
        fn write_all_at(&self, _: &[u8], _: u64) -> io::Result<()> {
            Err(io::ErrorKind::StorageFull.into())
        }
        fn read_exact_at(&self, _: &mut [u8], _: u64) -> io::Result<()> {
            unreachable!("nothing was written")
        }
    }
    struct Zeros;
    impl Scratch for Zeros {
        fn write_all_at(&self, _: &[u8], _: u64) -> io::Result<()> {
            Ok(())
        }
        fn read_exact_at(&self, bytes: &mut [u8], _: u64) -> io::Result<()> {
            bytes.fill(0);
            Ok(())
        }
    }
    let made = Made::of("a", rough(1100, 2, &["a"]), None, Resampling::Average);
    let write = |scratch: &mut dyn FnMut() -> io::Result<Box<dyn Scratch>>| {
        let out = Cursor::new(Vec::new());
        let written = plan_of(&made).write(&*made.raster, pool(), Working::new(2, 0), scratch, out);
        written.unwrap_err().to_string()
    };
    assert!(write(&mut || Err(io::Error::other("no directory"))).contains("no directory"));
    let full = write(&mut || Ok(Box::new(Full)));
    assert!(full.contains("out/a.tif"), "{full}");
    let zeros = write(&mut || Ok(Box::new(Zeros)));
    assert!(
        zeros.contains("not in the scratch file as it was written"),
        "{zeros}"
    );
}

#[test]
fn a_cog_of_other_cells_or_too_many_tiles_is_refused() {
    let one = Made::of("a", rough(3, 3, &["a"]), None, Resampling::Nearest);
    let other = rough(3, 3, &["b"]);
    let mut none = || Err(io::Error::other("no scratch"));
    let out = Cursor::new(Vec::new());
    let written = plan_of(&one).write(&other, pool(), Working::new(1, 0), &mut none, out);
    assert!(written.is_err());
    // The raster alone has fewer tiles than GDAL counts, with its overviews more.
    let side = 40_000 * TILE_SIZE;
    let location = Location::Local("a.tif".into());
    let grid = grid(0.0, 0.0, side, side + 1000 * TILE_SIZE, 1.0);
    let names = ["a"];
    assert!(GeoTiffPlan::new(&location, &grid, names, None).is_ok());
    let refused = CogPlan::new(&location, &grid, names, None, Resampling::Mode).unwrap_err();
    assert!(refused.to_string().contains("overviews"), "{refused}");
}
