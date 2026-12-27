//! The writer of GeoTIFF and VRT files (IO-55, IO-56, IO-58), read back
//! without GDAL on every system by a reader of these tests (`reader`):
//!
//! - `cells`: what is read is what was written, for the shapes and the values
//!   at the edges, and the same bytes for every number of threads;
//! - `crs`: the forms of IO-56;
//! - `cog`: Cloud Optimized GeoTIFF files, which GDAL validated (IO-60), and `layout`
//!   checks;
//! - `corpus`: the rasters of the corpus of lasR, written again;
//! - `vrt`: the VRT, against those of lasR;
//! - `files`: the files of `tests/golden/geotiff`, and what GDAL read from
//!   them in the reference image;
//!
//! and the reader (IO-59):
//!
//! - `read`: the files that GDAL wrote in `tests/golden/geotiff_read`, against
//!   what it read from them, those of the writer, and files that lie;
//! - `read_beside`: the CRS in the file `.aux.xml` beside a raster;
//! - `read_remote`: what a window of a remote raster costs;
//! - `read_store`: the strips and tiles that are kept between two reads;
//! - `hostile`: damaged files, through the body of the fuzz target.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

// The body of the fuzz target of the reader, which the fuzz package runs under
// libFuzzer; here on stable, over the mutations of `hostile`. The tests of the
// fuzz package count its allocations.
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/geotiff.rs"]
mod fuzz_geotiff;
#[path = "../golden/mod.rs"]
mod golden;
mod reader;
#[path = "../scratch/mod.rs"]
mod scratch;
#[cfg(feature = "remote")]
#[path = "../test_server/mod.rs"]
mod test_server;

mod cells;
mod cog;
mod corpus;
mod crs;
mod files;
mod hostile;
mod layout;
mod read;
mod read_beside;
#[cfg(feature = "remote")]
mod read_remote;
mod read_store;
mod vrt;

use std::io::{self, Cursor};
use std::sync::OnceLock;

use lasrust_core::crs::Crs;
use lasrust_core::grid::{BoundingBox, Grid};
use lasrust_core::raster::{NODATA, Raster, ReadTiles, Tile};
use lasrust_io::Location;
use lasrust_io::geotiff::{GeoTiffPlan, GeoTiffSummary};
use rayon::ThreadPool;

use reader::Tiff;

/// A grid of cells of `r` whose first is the cell `x`, `y` of the plane,
/// counted from the origin, the row `y` from the south.
fn grid(x: f64, y: f64, ncols: u32, nrows: u32, r: f64) -> Grid {
    let end = |start: f64, n: u32| (start + f64::from(n) - 0.5) * r;
    let bbox = BoundingBox::new((x + 0.5) * r, (y + 0.5) * r, end(x, ncols), end(y, nrows));
    let grid = Grid::aligned(&bbox.unwrap(), r).unwrap();
    assert_eq!((grid.ncols(), grid.nrows()), (ncols, nrows));
    grid
}

fn pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| pool_of(2))
}

fn pool_of(threads: usize) -> ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
}

fn plan(raster: &Raster, crs: Option<&Crs>) -> GeoTiffPlan {
    let names = raster.bands().iter().map(|b| b.name());
    let location = Location::local("out/a.tif");
    GeoTiffPlan::new(&location, raster.grid(), names, crs).unwrap()
}

fn write_with(
    plan: &GeoTiffPlan,
    raster: &Raster,
    pool: &ThreadPool,
    at_once: usize,
) -> (Vec<u8>, GeoTiffSummary) {
    let (out, summary) = plan
        .write(raster, pool, at_once, Cursor::new(Vec::new()))
        .unwrap();
    assert_eq!(out.position(), summary.bytes);
    let out = out.into_inner();
    assert_eq!(out.len() as u64, summary.bytes);
    (out, summary)
}

fn write(raster: &Raster, crs: Option<&Crs>) -> Vec<u8> {
    write_with(&plan(raster, crs), raster, pool(), 4).0
}

fn read<T>(bytes: &[u8], check: impl FnOnce(&Tiff<'_>) -> T) -> T {
    let read = |at: u64, n: usize| bytes[at as usize..][..n].to_vec();
    check(&Tiff::open(bytes.len() as u64, &read))
}

/// Whether cells are the same, bit for bit.
fn assert_cells(found: &[f32], expected: &[f32], what: &str) {
    assert_eq!(found.len(), expected.len(), "{what}");
    for (i, (f, e)) in found.iter().zip(expected).enumerate() {
        assert_eq!(f.to_bits(), e.to_bits(), "{what}: cell {i}: {f} for {e}");
    }
}

/// Reads a file back and compares all that it says of the raster.
fn assert_holds(bytes: &[u8], raster: &Raster, what: &str) {
    read(bytes, |tiff| {
        let g = raster.grid();
        assert_eq!(
            (tiff.ncols, tiff.nrows, tiff.nbands),
            (g.ncols() as usize, g.nrows() as usize, raster.bands().len()),
            "{what}"
        );
        assert_eq!(tiff.origin(), [g.xmin(), g.ymax(), g.resolution()]);
        assert_eq!(tiff.text(42113), "-9999");
        for (i, band) in raster.bands().iter().enumerate() {
            assert_cells(&tiff.band(i), band.cells(), what);
        }
    });
}

/// A raster of one row and band whose tiles are all of no-data but for the
/// first cell of the last, which is 7: a large one that takes no time.
struct LastTile(Grid);

impl LastTile {
    fn new(tiles: u32) -> Self {
        Self(grid(0.0, 0.0, 512 * tiles, 1, 1.0))
    }

    fn write(&self) -> Vec<u8> {
        let location = Location::local("out/a.tif");
        let plan = GeoTiffPlan::new(&location, &self.0, ["a"], None).unwrap();
        let out = Cursor::new(Vec::new());
        plan.write(self, pool(), 4, out).unwrap().0.into_inner()
    }
}

impl ReadTiles for LastTile {
    fn grid(&self) -> &Grid {
        &self.0
    }
    fn band_count(&self) -> usize {
        1
    }
    fn band_name(&self, _: usize) -> &str {
        "a"
    }
    fn read_tile(&self, _: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        if tile.col + 1 < self.0.tile_cols() {
            return Ok(false);
        }
        cells.fill(NODATA);
        cells[0] = 7.0;
        Ok(true)
    }
}

/// Numbers without a pattern, the same for each run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        (self.0 >> 32) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
}
