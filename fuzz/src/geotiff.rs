//! The body of the fuzz target of the GeoTIFF reader (QR-8, IO-59): a file
//! opened from arbitrary bytes, and windows of its bands read.
//!
//! The property is that nothing panics, hangs or allocates out of proportion:
//! opening holds a few bytes for each of the file, and reading a window what
//! [`GeoTiff::memory`] says, within what the file could unpack to; that the
//! cells lie somewhere; that a window which lies in one that was read is
//! read too, with the same cells; and that a remote file with a store
//! gives the same. The file `.aux.xml` in which its CRS may lie
//! has a body of its own, [`beside`].
//!
//! It is the body of the target `geotiff_read` of the fuzz package, and it is
//! compiled into the tests of `lasrust-io` on stable as well
//! (`crates/lasrust-io/tests/geotiff/hostile.rs`), which run it over a
//! deterministic loop of mutations of the files that GDAL wrote. It uses
//! nothing but the public interface of `lasrust-io`, and `budget.rs`.

use std::ops::Range;
use std::sync::Arc;

use lasrust_core::crs::MAX_PARSED_WKT;
use lasrust_io::geotiff::{GeoTiff, aux_xml_crs};
use lasrust_io::{Error, Location, MemorySource};

use super::budget::{Budget, Meter};

/// Of opening a file and printing why it is refused. The most measured is 5:
/// a directory of tags, each 12 bytes in the file and 24 in memory, sorted
/// with as much again.
const OPEN: Budget = Budget::new(8).with_fixed(128 << 10);

/// Files whose strips or tiles take more to unpack are not read here: they are
/// sound for all that the reader knows, and slow.
const MOST: u64 = 16 << 20;

/// The most rows and columns of a window.
const SIDE: u32 = 48;

/// Opens `data` as a GeoTIFF file and reads windows of its first and last
/// band. Returns whether a window was read.
pub fn read(data: &[u8], meter: Meter) -> bool {
    let size = data.len();
    let source = Arc::new(MemorySource::new(
        Location::local("fuzzed.tif"),
        data.to_vec(),
    ));
    let opened = OPEN.run(meter, "opening", size, || {
        GeoTiff::open(source).map_err(|e| said(&e))
    });
    let Ok(tiff) = opened else {
        return false;
    };
    let place = tiff.placement();
    assert!(
        place.width > 0.0 && place.height > 0.0 && place.xmin.is_finite() && place.ymax.is_finite(),
        "{place:?}"
    );
    if tiff.memory() > MOST {
        return false;
    }
    // The same as a remote file, whose strips and tiles are asked for together,
    // with a store for all that a window meets, or for less.
    let wanted = (tiff.store_for(SIDE, SIDE) / (1 + size as u64 % 3)).min(MOST);
    let far = GeoTiff::open(Arc::new(MemorySource::new(
        Location::parse("https://a.example/fuzzed.tif").expect("a URL"),
        data.to_vec(),
    )))
    .expect("opened before")
    .with_store(wanted);
    assert!(far.store_memory() <= wanted);
    let get = |band, rows: &Range<u32>, cols: &Range<u32>| {
        let get = |tiff: &GeoTiff| {
            let mut cells = vec![7.0f32; rows.len() * cols.len()];
            Budget::new(0)
                .with_fixed((tiff.memory() + tiff.store_memory()) as usize + (64 << 10))
                .run(meter, "reading a window", size, || {
                    tiff.read(band, rows.clone(), cols.clone(), &mut cells)
                        .map_err(|e| said(&e))
                })
                .map(|()| cells)
        };
        let (cells, together) = (get(&tiff), get(&far));
        let bits = |c: &Vec<f32>| c.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        // Of two that are damaged, either may be the one that is told.
        assert_eq!(
            cells.as_ref().map(bits).ok(),
            together.as_ref().map(bits).ok()
        );
        cells
    };
    let (ncols, nrows) = (tiff.ncols(), tiff.nrows());
    let mut any = false;
    for band in [1, tiff.band_count()] {
        // At the start, across the middle, at the end.
        for (rows, cols) in [
            (at(0, nrows), at(0, ncols)),
            (at(nrows / 2, nrows), at(ncols / 2, ncols)),
            (at(nrows - 1, nrows), at(ncols - 1, ncols)),
        ] {
            let Ok(outer) = get(band, &rows, &cols) else {
                continue;
            };
            any = true;
            let inner = |r: &Range<u32>| r.start + r.len() as u32 / 3..r.end - r.len() as u32 / 4;
            let (part_rows, part_cols) = (inner(&rows), inner(&cols));
            let part = get(band, &part_rows, &part_cols).expect("a part of what was read");
            for (i, row) in part_rows.clone().enumerate() {
                let start = (row - rows.start) as usize * cols.len()
                    + (part_cols.start - cols.start) as usize;
                let n = part_cols.len();
                let same = (outer[start..][..n].iter())
                    .zip(&part[i * n..][..n])
                    .all(|(a, b)| a.to_bits() == b.to_bits());
                assert!(same, "the row {row} of {part_rows:?}, {part_cols:?}");
            }
        }
    }
    any
}

/// Reads `data` as the start of a file `.aux.xml`, whole and not. Returns
/// whether it holds a CRS.
pub fn beside(data: &[u8], meter: Meter) -> bool {
    // The text without its references, its copy, and what parsing a WKT holds.
    const CRS: Budget = Budget::new(5).and_first(68, MAX_PARSED_WKT);
    let get = |whole| {
        CRS.run(meter, "the CRS beside it", data.len(), || {
            aux_xml_crs(data, whole)
        })
    };
    let (whole, part) = (get(true), get(false));
    // A CRS that is there does not depend on what follows.
    assert_eq!(whole.is_ok(), part.is_ok());
    let found = whole.is_ok_and(|crs| crs.is_some());
    assert_eq!(found, part.is_ok_and(|crs| crs.is_some()));
    found
}

/// Up to [`SIDE`] rows or columns around one of `n`.
fn at(middle: u32, n: u32) -> Range<u32> {
    let start = middle.saturating_sub(SIDE / 2);
    start..(start + SIDE).min(n)
}

/// An error says something, and names the file.
fn said(error: &Error) {
    assert!(error.to_string().contains("fuzzed.tif: "), "{error}");
}
