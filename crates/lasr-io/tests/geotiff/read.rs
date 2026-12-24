//! Reading GeoTIFF files (IO-59): what GDAL wrote and read
//! (`tests/golden/geotiff_read`, `tools/reference/geotiff_read.py`), what the
//! writer of lasr-rs writes, and files that lie.

use std::sync::{Arc, Mutex};

use lasr_io::geotiff::{GeoTiff, Placement};
use lasr_io::{ByteSource, Error, MemorySource};
use serde_json::Value;

use super::*;
use crate::golden::sha256;

fn source(bytes: Vec<u8>) -> Arc<dyn ByteSource> {
    Arc::new(MemorySource::new(Location::Local("a.tif".into()), bytes))
}

pub(super) fn open(bytes: Vec<u8>) -> Result<GeoTiff, Error> {
    GeoTiff::open(source(bytes))
}

pub(super) fn whole(tiff: &GeoTiff, band: u32) -> Vec<f32> {
    let mut cells = vec![7.0; tiff.ncols() as usize * tiff.nrows() as usize];
    tiff.read(band, 0..tiff.nrows(), 0..tiff.ncols(), &mut cells)
        .unwrap();
    cells
}

/// As the script makes it, with one NaN for all.
fn digest(cells: &[f32]) -> String {
    let one = |v: &f32| if v.is_nan() { f32::NAN } else { *v }.to_le_bytes();
    sha256::hex(&sha256::sha256(
        &cells.iter().flat_map(one).collect::<Vec<u8>>(),
    ))
}

pub(super) fn file(name: &str) -> Vec<u8> {
    std::fs::read(golden::path(&format!("tests/golden/geotiff_read/{name}"))).unwrap()
}

/// The files of GDAL and what it says of them.
pub(super) fn gdal() -> Vec<(String, Value)> {
    let path = golden::path("tests/golden/geotiff_read/gdal.json");
    let mut all = golden::json(&path);
    let Value::Object(files) = all["files"].take() else {
        panic!("no files");
    };
    files.into_iter().collect()
}

#[test]
fn what_gdal_writes_is_read_as_gdal_reads_it() {
    let mut read = 0;
    for (name, said) in gdal() {
        let opened = open(file(&name));
        if let Some(what) = said["refused"].as_str() {
            let error = opened.unwrap_err();
            assert!(matches!(error, Error::UnsupportedRaster { .. }), "{name}");
            let message = error.to_string();
            assert!(message.starts_with("cannot read a.tif: "), "{message}");
            assert!(message.contains(what), "{name}: {message}");
            continue;
        }
        let tiff = opened.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(said["width"], tiff.ncols(), "{name}");
        assert_eq!(said["height"], tiff.nrows(), "{name}");
        let p = tiff.placement();
        assert_eq!(
            said["geotransform"],
            serde_json::json!([p.xmin, p.width, 0.0, p.ymax, 0.0, -p.height]),
            "{name}"
        );
        let code = tiff.crs().and_then(|c| c.info().horizontal);
        assert_eq!(said["epsg"].as_u64(), code.map(u64::from), "{name}");
        let bands = said["sha256"].as_array().unwrap();
        assert_eq!(bands.len(), tiff.band_count() as usize, "{name}");
        for (band, expected) in (1..).zip(bands) {
            let mut cells = whole(&tiff, band);
            if name == "sparse_without_no_data.tif" {
                // IO-59: GDAL gives 0.
                assert!(cells.iter().all(|&v| v == NODATA));
                cells.fill(0.0);
            }
            assert_eq!(expected, &digest(&cells), "{name}: band {band}");
        }
        read += 1;
    }
    assert!(read >= 90, "{read}");
}

/// Every window of a file is the part of the whole that it says.
fn assert_windows(name: &str, tiff: &GeoTiff, random: &mut Random) {
    let (ncols, nrows) = (tiff.ncols(), tiff.nrows());
    for band in 1..=tiff.band_count() {
        let all = whole(tiff, band);
        for _ in 0..12 {
            let mut range = |n: u32| {
                let (a, b) = (random.below(n + 1), random.below(n + 1));
                a.min(b)..a.max(b)
            };
            let (rows, cols) = (range(nrows), range(ncols));
            let mut cells = vec![7.0; rows.len() * cols.len()];
            tiff.read(band, rows.clone(), cols.clone(), &mut cells)
                .unwrap();
            let expected: Vec<f32> = rows
                .clone()
                .flat_map(|r| {
                    let row = &all[(r * ncols) as usize..][..ncols as usize];
                    row[cols.start as usize..cols.end as usize].to_vec()
                })
                .collect();
            assert_cells(&cells, &expected, &format!("{name} {rows:?} {cols:?}"));
        }
    }
}

#[test]
fn a_window_is_a_part_of_the_whole() {
    let mut random = Random(1);
    for (name, said) in gdal() {
        if said["refused"].is_null() {
            assert_windows(&name, &open(file(&name)).unwrap(), &mut random);
        }
    }
}

#[test]
fn what_is_written_is_read() {
    let mut random = Random(5);
    for (ncols, nrows, bands) in [(1, 1, 1), (513, 2, 2), (3, 1030, 1), (600, 520, 2)] {
        let g = grid(-7.0, 12.0, ncols, nrows, 0.3);
        let names = ["a", "b"].into_iter().take(bands);
        let mut raster = Raster::new(g, names).unwrap();
        for band in raster.bands_mut() {
            for v in band.cells_mut() {
                *v = f32::from_bits(random.next());
                if v.is_nan() {
                    *v = NODATA;
                }
            }
        }
        let crs = Crs::from_codes(Some(3005), Some(5713));
        let tiff = open(write(&raster, Some(&crs))).unwrap();
        assert_eq!((tiff.ncols(), tiff.nrows()), (ncols, nrows));
        assert_eq!(
            tiff.placement(),
            Placement {
                xmin: g.xmin(),
                ymax: g.ymax(),
                width: 0.3,
                height: 0.3
            }
        );
        let info = tiff.crs().unwrap().info();
        assert_eq!((info.horizontal, info.vertical), (Some(3005), Some(5713)));
        for (band, i) in raster.bands().iter().zip(1..) {
            assert_cells(&whole(&tiff, i), band.cells(), "whole");
        }
        assert_windows("written", &tiff, &mut random);
    }
    // A BigTIFF, whose tables have more than a page.
    let last = LastTile::new(9000);
    let tiff = open(last.write()).unwrap();
    let end = tiff.ncols();
    let mut cells = [0.0; 6];
    tiff.read(1, 0..1, end - 514..end - 508, &mut cells)
        .unwrap();
    assert_eq!(cells, [NODATA, NODATA, 7.0, NODATA, NODATA, NODATA]);
    assert!(whole(&tiff, 1).iter().filter(|&&v| v != NODATA).eq(&[7.0]));
}

#[test]
fn a_band_that_is_not_there_is_refused() {
    let tiff = open(file("f32_none_tiles_band.tif")).unwrap();
    for band in [0, 4, u32::MAX] {
        let error = tiff.read(band, 0..1, 0..1, &mut [0.0]).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("cannot read a.tif: it has 3 bands, and band {band} is asked for")
        );
    }
}

/// A file made here, tag by tag: little-endian, classic.
#[derive(Clone)]
pub(super) struct Made {
    /// Number, type, values as bytes.
    tags: Vec<(u16, u16, Vec<u8>)>,
    pub(super) data: Vec<u8>,
}

pub(super) fn shorts(v: &[u16]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}
pub(super) fn longs(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn doubles(v: &[f64]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Where the data of a [`Made`] starts.
pub(super) const DATA: u32 = 4096;

impl Made {
    /// 4 by 3 cells of a byte, in two strips.
    pub(super) fn new() -> Self {
        Self {
            tags: vec![
                (256, 3, shorts(&[4])),
                (257, 3, shorts(&[3])),
                (258, 3, shorts(&[8])),
                (259, 3, shorts(&[1])),
                (273, 4, longs(&[DATA, DATA + 8])),
                (278, 3, shorts(&[2])),
                (279, 4, longs(&[8, 4])),
                (33550, 12, doubles(&[2.0, 2.0, 0.0])),
                (33922, 12, doubles(&[0.0, 0.0, 0.0, 10.0, 20.0, 0.0])),
            ],
            data: (0..12).collect(),
        }
    }

    pub(super) fn with(mut self, id: u16, kind: u16, value: Vec<u8>) -> Self {
        self.tags.retain(|t| t.0 != id);
        self.tags.push((id, kind, value));
        self
    }

    fn without(mut self, id: u16) -> Self {
        self.tags.retain(|t| t.0 != id);
        self
    }

    /// One compressed strip in place of two.
    fn packed(self, compression: u16, data: Vec<u8>) -> Self {
        let mut made = self
            .with(259, 3, shorts(&[compression]))
            .with(273, 4, longs(&[DATA]))
            .with(278, 3, shorts(&[3]))
            .with(279, 4, longs(&[data.len() as u32]));
        made.data = data;
        made
    }

    pub(super) fn bytes(&self) -> Vec<u8> {
        let size = |kind| match kind {
            1 | 2 | 7 => 1,
            3 => 2,
            4 | 11 | 13 => 4,
            _ => 8,
        };
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        out.extend((self.tags.len() as u16).to_le_bytes());
        let mut values: Vec<u8> = Vec::new();
        let start = 8 + 2 + 12 * self.tags.len() + 4;
        for (id, kind, value) in &self.tags {
            out.extend(shorts(&[*id, *kind]));
            out.extend(((value.len() / size(*kind)) as u32).to_le_bytes());
            if value.len() <= 4 {
                let mut word = value.clone();
                word.resize(4, 0);
                out.extend(word);
            } else {
                out.extend(((start + values.len()) as u32).to_le_bytes());
                values.extend(value);
            }
        }
        out.extend([0; 4]);
        out.extend(values);
        out.resize(DATA as usize, 0);
        out.extend(&self.data);
        out
    }

    fn open(&self) -> Result<GeoTiff, Error> {
        open(self.bytes())
    }

    fn cells(&self) -> Result<Vec<f32>, String> {
        let tiff = self.open().map_err(|e| e.to_string())?;
        let mut cells = vec![7.0; tiff.ncols() as usize * tiff.nrows() as usize];
        tiff.read(1, 0..tiff.nrows(), 0..tiff.ncols(), &mut cells)
            .map_err(|e| e.to_string())?;
        Ok(cells)
    }
}

fn counted() -> Vec<f32> {
    (0..12u8).map(f32::from).collect()
}

/// What is not said has the value that TIFF gives it.
#[test]
fn a_file_made_by_hand() {
    let made = Made::new();
    assert_eq!(made.cells().unwrap(), counted());
    let p = made.open().unwrap().placement();
    assert_eq!([p.xmin, p.ymax, p.width, p.height], [10.0, 20.0, 2.0, 2.0]);
    // One strip without the number of its rows.
    let one = made
        .clone()
        .without(278)
        .with(273, 4, longs(&[DATA]))
        .with(279, 4, longs(&[12]));
    assert_eq!(one.cells().unwrap(), counted());
    // GDAL takes the rows to run south, whatever the sign says.
    let south = made.clone().with(33550, 12, doubles(&[2.0, -2.0]));
    assert_eq!(south.open().unwrap().placement(), p);
    // Of a tag that is there twice, the first counts; unknown ones do not.
    let mut twice = made.clone();
    twice.tags.push((256, 3, shorts(&[9])));
    twice.tags.push((60000, 99, vec![1; 8]));
    assert_eq!(twice.cells().unwrap(), counted());
    // By a matrix, and by a corner that is not the first cell's.
    let matrix = |b: f64, d: f64, e: f64| {
        let m = [
            2.0, b, 0.0, 10.0, d, e, 0.0, 20.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        made.clone()
            .without(33550)
            .without(33922)
            .with(34264, 12, doubles(&m))
            .open()
            .map(|t| t.placement())
    };
    assert_eq!(matrix(0.0, 0.0, -3.0).unwrap().height, 3.0);
    for (b, d, e, what) in [
        (0.1, 0.0, -2.0, "rotated or sheared"),
        (0.0, -0.1, -2.0, "rotated or sheared"),
        (0.0, 0.0, 2.0, "rows do not run from the north"),
        (0.0, 0.0, f64::NAN, "its first cell"),
        (0.0, 0.0, 0.0, "its first cell"),
    ] {
        assert!(matrix(b, d, e).unwrap_err().to_string().contains(what));
    }
    let corner = made
        .clone()
        .with(33922, 12, doubles(&[4.0, 3.0, 0.0, 10.0, 20.0, 0.0]));
    let p = corner.open().unwrap().placement();
    assert_eq!([p.xmin, p.ymax], [2.0, 26.0]);
    // An empty strip is no data.
    let mut empty = made.with(279, 4, longs(&[8, 0]));
    empty.data.truncate(8);
    let mut expected = counted();
    expected[8..].fill(NODATA);
    assert_eq!(empty.cells().unwrap(), expected);
}

#[test]
fn no_data_values() {
    let text = |text: &str| {
        let made = Made::new().with(42113, 2, format!("{text}\0").into_bytes());
        made.cells()
    };
    let mut without_3 = counted();
    without_3[3] = NODATA;
    for three in ["3", "3.0", " 3 ", "+3e0"] {
        assert_eq!(text(three).unwrap(), without_3, "{three}");
    }
    for none in ["nan", "-inf", "3.5", "-3", "259", "1e300", "NaN"] {
        assert_eq!(text(none).unwrap(), counted(), "{none}");
    }
    // What is empty is none, as in GDAL.
    for none in ["", " ", "\0 3"] {
        assert_eq!(text(none).unwrap(), counted(), "{none:?}");
    }
    for bad in ["three", "3 4", "3,5", "-9999,0", "1.#IND", "1.#J"] {
        let message = text(bad).unwrap_err();
        assert!(message.contains("which is no number"), "{message}");
    }
    assert!(
        text(&"9".repeat(300))
            .unwrap_err()
            .contains("its tag 42113")
    );
}

#[test]
fn files_that_lie_are_refused() {
    let short = |id, v: &[u16]| Made::new().with(id, 3, shorts(v));
    let long = |id, v: &[u32]| Made::new().with(id, 4, longs(v));
    for (made, what) in [
        (
            Made::new().without(256),
            "does not say its number of columns",
        ),
        (long(256, &[0]), "its number of columns is 0"),
        (long(257, &[1 << 31]), "its number of rows is 2147483648"),
        (long(256, &[5]), "it is 8 bytes long, and its cells take 10"),
        (short(277, &[0]), "it has 0 bands"),
        (short(258, &[]), "its tag 258 is empty"),
        (short(258, &[24]), "integers of 24 bits"),
        (short(339, &[7]), "of the sample format 7"),
        (short(262, &[6]), "YCbCr"),
        (short(266, &[2]), "FillOrder"),
        (short(284, &[3]), "its planar configuration is 3"),
        (short(278, &[0]), "its strips have 0 rows"),
        (
            short(278, &[1]),
            "it lists the places of 2 strips, and its cells take 3",
        ),
        (
            Made::new().without(279),
            "it has no list of the lengths of its strips",
        ),
        (short(322, &[16]), "does not say the height of its tiles"),
        (
            // As long as the rows that are in the raster.
            short(322, &[16])
                .with(323, 3, shorts(&[16]))
                .with(324, 4, longs(&[DATA]))
                .with(325, 4, longs(&[48])),
            "it is 48 bytes long, and its cells take 256",
        ),
        (
            Made::new().with(273, 12, doubles(&[1.0, 2.0])),
            "the places of its strips are of the type 12",
        ),
        (
            Made::new().with(256, 2, b"4\0".to_vec()),
            "its tag 256 is of the type 2",
        ),
        (
            long(273, &[DATA, 1 << 30]),
            "it ends at byte 4108 within a strip or tile",
        ),
        (
            short(277, &[2]).with(258, 3, shorts(&[8, 16])),
            "different numbers of bits, 8 and 16",
        ),
        (
            short(34735, &[1, 1, 0, 0]).with(34736, 3, shorts(&[1])),
            "its tag 34736",
        ),
        (
            Made::new().packed(8, vec![1; 4]).with(317, 3, shorts(&[4])),
            "its predictor is 4",
        ),
        (
            Made::new().packed(8, vec![1; 4]).with(317, 3, shorts(&[3])),
            "its samples are integers without a sign of 8 bits",
        ),
        (
            Made::new().packed(7, vec![1; 4]),
            "its compression is JPEG (7)",
        ),
        (Made::new().packed(999, vec![1; 4]), "of the number 999"),
    ] {
        let message = made.cells().expect_err(what);
        assert!(message.contains(what), "{message} for {what}");
    }
    for (bytes, what) in [
        (b"".to_vec(), "it is no TIFF file: it starts with ''"),
        (b"PK\x03\x04".to_vec(), "it starts with 'PK\\x03\\x04'"),
        (b"II*\0".to_vec(), "it ends at byte 4 within its header"),
        (b"II*\0\0\0\0\0".to_vec(), "it has no directory"),
        (b"II*\0\x09\0\0\0".to_vec(), "within its directory"),
        (b"II*\0\xFF\xFF\xFF\xFF".to_vec(), "within its directory"),
        (b"MM\0+\0\x04\0\0".to_vec(), "an offset is 4 bytes long"),
        (
            [&b"II+\0\x08\0\0\0"[..], &[0xFF; 8]].concat(),
            "would lie at byte 18446744073709551615",
        ),
        (
            [&b"II+\0\x08\0\0\0\x10\0\0\0\0\0\0\0"[..], &[0xFF; 8]].concat(),
            "has 18446744073709551615 tags, more than 65535",
        ),
    ] {
        let message = open(bytes).unwrap_err().to_string();
        assert!(message.contains(what), "{message}");
    }
}

/// What GDAL 3.8 marks as no data in the mask of a band, for texts that programs
/// write of numbers at the ends of `f32` and of what is no number.
#[test]
fn no_data_of_floating_point_numbers() {
    let below = f32::from_bits(f32::MIN.to_bits() - 1);
    let values = [
        f32::MIN,
        below,
        -3.402823e38,
        -3.4028e38,
        -3.4e38,
        f32::MAX,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::NAN,
        0.0,
        -9999.5,
        -9999.501,
    ];
    // Which are no data in a file of f32, and in one of f64.
    for (text, single, double) in [
        ("-3.402823e+38", "NNNNN.......", "NNN........."),
        ("-3.4028235e+38", "NNNNN.......", "NNN........."),
        ("-3.4028234663852886e+38", "NNNNN.......", "NNN........."),
        ("-3.4e38", "NNNNN.......", "....N......."),
        ("3.402823e+38", ".....N......", ".....N......"),
        ("1.#QNAN", "........N...", "........N..."),
        ("-1.#QNAN", "........N...", "........N..."),
        ("1.#SNAN", "........N...", "........N..."),
        ("-1.#IND", "........N...", "........N..."),
        ("nan", "........N...", "........N..."),
        ("1.#INF", ".......N....", ".......N...."),
        ("-1.#INF", "......N.....", "......N....."),
        ("-1.7976931348623157e+308", "......N.....", "............"),
        ("1e39", ".......N....", "............"),
        // Others are compared as they are, which GDAL does not: -9999.501 is
        // no data there too.
        ("-9999.5", "..........N.", "..........N."),
    ] {
        for (bits, expected) in [(32, single), (64, double)] {
            let made = Made::new()
                .with(258, 3, shorts(&[bits]))
                .with(339, 3, shorts(&[3]))
                .with(42113, 2, format!("{text}\0").into_bytes());
            let mut made = made
                .with(273, 4, longs(&[DATA]))
                .with(278, 3, shorts(&[3]))
                .with(279, 4, longs(&[u32::from(bits) / 8 * 12]));
            made.data = match bits {
                32 => values.iter().flat_map(|v| v.to_le_bytes()).collect(),
                _ => doubles(&values.map(f64::from)),
            };
            let cells = made.cells().unwrap();
            let marked: String = cells
                .iter()
                .map(|&v| if v == NODATA { 'N' } else { '.' })
                .collect();
            assert_eq!(marked, expected, "{text} in f{bits}");
        }
    }
}

/// A predictor is that of a compression, and none without one.
#[test]
fn a_predictor_of_nothing() {
    for predictor in [2, 3, 9] {
        let made = Made::new().with(317, 3, shorts(&[predictor]));
        assert_eq!(made.cells().unwrap(), counted());
    }
}

/// Blocks that are not compressed of 2^63 bytes, 2^64 and one more row.
#[test]
fn a_tile_that_no_file_holds() {
    for (bands, high) in [
        (8, 1 << 30),
        (16, 1 << 30),
        (16, (1 << 30) + 1),
        (65535, 1 << 30),
    ] {
        let made = Made::new()
            .with(256, 4, longs(&[1 << 30]))
            .with(257, 4, longs(&[1 << 30]))
            .with(277, 3, shorts(&[bands]))
            .with(322, 4, longs(&[1 << 30]))
            .with(323, 4, longs(&[high]))
            .with(324, 4, longs(&[8]))
            .with(325, 4, longs(&[100]));
        let message = made.open().unwrap_err().to_string();
        assert!(
            message.contains("tiles would be longer than 2^63"),
            "{message}"
        );
    }
}

/// The 12 cells of [`Made`], compressed in each way.
fn packed() -> [(u16, Vec<u8>); 3] {
    let cells: Vec<u8> = (0..12).collect();
    // A Deflate block that is not compressed, and its checksum.
    let mut deflate = vec![0x78, 0x01, 1, 12, 0, 243, 255];
    deflate.extend(&cells);
    deflate.extend([0x01, 0x2A, 0x00, 0x43]);
    // Codes of 9 bits: clear, the cells, end.
    let codes = [256].into_iter().chain(0..12).chain([257]);
    let mut lzw = vec![0u8; 16];
    for (i, code) in codes.enumerate() {
        for bit in 0..9 {
            if code >> (8 - bit) & 1 == 1 {
                let at = 9 * i + bit;
                lzw[at / 8] |= 0x80 >> (at % 8);
            }
        }
    }
    // A frame whose window is 128 MiB, and a raw block, the last.
    let mut zstd = vec![0x28, 0xB5, 0x2F, 0xFD, 0, 17 << 3, 12 << 3 | 1, 0, 0];
    zstd.extend(&cells);
    [(8, deflate), (5, lzw), (50000, zstd)]
}

#[test]
fn compressed_strips_that_are_damaged() {
    for (compression, data) in packed() {
        let made = Made::new().packed(compression, data.clone());
        assert_eq!(made.cells().unwrap(), counted(), "{compression}");
        // More than the cells take is not looked at.
        let mut longer = data.clone();
        longer.extend([1; 9]);
        let made = Made::new().packed(compression, longer);
        assert_eq!(made.cells().unwrap(), counted(), "{compression}");
        // Without its end.
        for end in 1..data.len() {
            let made = Made::new().packed(compression, data[..end].to_vec());
            match made.cells() {
                // All cells are there, and what ends them is not: only LZW is
                // read without it.
                Ok(cells) => assert_eq!((cells, compression), (counted(), 5)),
                Err(e) => assert!(e.contains("its strip 0, at byte 4096: "), "{e}"),
            }
            assert!(
                made.cells().is_err() || end + 6 > data.len(),
                "{compression} {end}"
            );
        }
    }
    // Each byte in turn: a checksum finds it, and the strip is named.
    let [(_, mut deflate), ..] = packed();
    for at in 0..deflate.len() {
        let mut other = deflate.clone();
        other[at] ^= 0xFF;
        let error = Made::new().packed(8, other).cells().unwrap_err();
        assert!(error.contains("its strip 0, at byte 4096: "), "{error}");
    }
    deflate[10] ^= 1;
    let message = Made::new().packed(8, deflate).cells().unwrap_err();
    assert!(message.contains("its checksum is wrong"), "{message}");
    // Before TIFF 6.
    let message = Made::new().packed(5, vec![0, 1, 2, 3]).cells();
    assert!(message.unwrap_err().contains("before TIFF 6"));
}

/// Nothing is held on the word of a file: a strip that cannot hold its cells,
/// one that is too long for them, and one beyond what the source allows.
#[test]
fn sizes_are_checked_before_anything_is_unpacked() {
    for (compression, data) in packed() {
        let made = Made::new()
            .packed(compression, data)
            .with(256, 4, longs(&[1 << 20]))
            .with(257, 4, longs(&[1 << 11]))
            .with(278, 4, longs(&[1 << 11]));
        let tiff = made.open().unwrap();
        let error = tiff.read(1, 0..1, 0..1, &mut [0.0]).unwrap_err();
        assert!(error.to_string().contains("which unpack to"), "{error}");
        let made = made.with(279, 4, longs(&[u32::MAX])).open().unwrap();
        let error = made.read(1, 0..1, 0..1, &mut [0.0]).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("within a strip or tile"), "{message}");
        // A strip of 2 PiB.
        let huge = Made::new()
            .packed(compression, vec![0; 9])
            .with(256, 4, longs(&[1 << 30]))
            .with(257, 4, longs(&[1 << 21]))
            .with(278, 4, longs(&[1 << 21]));
        let message = huge.open().unwrap_err().to_string();
        assert!(message.contains("more than the 4294967296"), "{message}");
    }
    let mut long = Made::new().packed(8, vec![0; 70_000]);
    let message = long.cells().unwrap_err();
    assert!(message.contains("it is 70000 bytes long"), "{message}");
    // One that is not compressed is read in pieces, however long.
    long = Made::new()
        .with(257, 4, longs(&[1 << 29]))
        .with(278, 4, longs(&[1 << 29]))
        .with(273, 4, longs(&[DATA]))
        .with(279, 4, longs(&[u32::MAX]));
    let tiff = long.open().unwrap();
    let mut cells = [0.0; 4];
    tiff.read(1, 1..2, 0..4, &mut cells).unwrap();
    assert_eq!(cells, [4.0, 5.0, 6.0, 7.0]);
}

/// An uncompressed strip is read in pieces of 1 MiB: rows that are longer than
/// one, rows of which a few cells are asked for, and many short ones.
#[test]
fn long_uncompressed_rows() {
    let value = |i: usize| (i % 251) as u8;
    for (ncols, nrows, bands) in [(700_001, 3, 2), (200_000, 7, 1), (100, 30_000, 1)] {
        let size = ncols * nrows * bands;
        let mut made = Made::new()
            .with(256, 4, longs(&[ncols as u32]))
            .with(257, 4, longs(&[nrows as u32]))
            .with(277, 3, shorts(&[bands as u16]))
            .with(258, 3, shorts(&vec![8; bands]))
            .with(273, 4, longs(&[DATA]))
            .with(278, 4, longs(&[nrows as u32]))
            .with(279, 4, longs(&[size as u32]));
        made.data = (0..size).map(value).collect();
        let tiff = made.open().unwrap();
        for band in 1..=bands {
            let expected =
                |row: usize, col: usize| f32::from(value((row * ncols + col) * bands + band - 1));
            for (rows, cols) in [
                (0..nrows, 0..ncols),
                (1..nrows, 7..12.min(ncols)),
                (nrows - 1..nrows, ncols - 9..ncols),
                (0..nrows, 1..ncols - 1),
            ] {
                let mut cells = vec![-1.0; rows.len() * cols.len()];
                let range = |r: &std::ops::Range<usize>| r.start as u32..r.end as u32;
                tiff.read(band as u32, range(&rows), range(&cols), &mut cells)
                    .unwrap();
                let all = rows.clone().flat_map(|r| cols.clone().map(move |c| (r, c)));
                for ((row, col), &cell) in all.zip(&cells) {
                    assert!(cell == expected(row, col), "{row} {col} of {ncols}");
                }
            }
        }
    }
}

/// A source that knows how long the reads of cells were.
#[derive(Debug)]
struct Watched(MemorySource, Mutex<Vec<u64>>);

impl ByteSource for Watched {
    fn location(&self) -> &Location {
        self.0.location()
    }
    fn length(&self) -> Option<u64> {
        self.0.length()
    }
    fn read(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>, Error> {
        self.1.lock().unwrap().push(range.end - range.start);
        self.0.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.0.read_all(most)
    }
    fn read_metadata(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>, Error> {
        self.0.read_metadata(range)
    }
}

/// A window cut at the edges of blocks has the same cells, and no block is read
/// twice.
#[test]
fn a_window_is_read_by_blocks() {
    let mut random = Random(9);
    let mut raster = Raster::new(grid(0.0, 0.0, 1100, 700, 1.0), ["a"]).unwrap();
    for v in raster.bands_mut()[0].cells_mut() {
        *v = random.below(1 << 30) as f32;
    }
    let memory = MemorySource::new(Location::Local("a.tif".into()), write(&raster, None));
    let source = Arc::new(Watched(memory, Mutex::new(Vec::new())));
    let tiff = GeoTiff::open(source.clone()).unwrap();
    let (rows, cols) = (100..690, 500..1090);
    let mut whole = vec![0.0; 590 * 590];
    source.1.lock().unwrap().clear();
    tiff.read(1, rows.clone(), cols.clone(), &mut whole)
        .unwrap();
    // The blocks; the tables are read by each call.
    let blocks = || {
        let mut read = std::mem::take(&mut *source.1.lock().unwrap());
        read.retain(|&n| n > 20_000);
        read.sort_unstable();
        read
    };
    let at_once = blocks();
    let (high, wide) = tiff.block_shape();
    let cuts = |range: &std::ops::Range<u32>, by: u32| {
        let blocks = range.start / by..range.end.div_ceil(by);
        let range = range.clone();
        let cut = move |i| range.start.max(i * by)..range.end.min((i + 1) * by);
        blocks.map(cut).collect::<Vec<_>>()
    };
    let mut parts = 0;
    for r in cuts(&rows, high) {
        for c in cuts(&cols, wide) {
            let mut cells = vec![0.0; r.len() * c.len()];
            tiff.read(1, r.clone(), c.clone(), &mut cells).unwrap();
            for (row, cells) in r.clone().zip(cells.chunks(c.len())) {
                let at = ((row - rows.start) * 590 + c.start - cols.start) as usize;
                assert_eq!(whole[at..][..c.len()], *cells);
            }
            parts += 1;
        }
    }
    assert!(parts >= 4, "{parts}");
    assert_eq!(at_once.len(), parts);
    assert_eq!(blocks(), at_once);
}

/// Of the strips and tiles, those that the window meets are read, and of one
/// that is not compressed the rows of the window, in pieces.
#[test]
fn only_what_a_window_needs_is_read() {
    let watch = |bytes: Vec<u8>| {
        let memory = MemorySource::new(Location::Local("a.tif".into()), bytes);
        let source = Arc::new(Watched(memory, Mutex::new(Vec::new())));
        (GeoTiff::open(source.clone()).unwrap(), source)
    };
    let reads = |tiff: &GeoTiff, source: &Watched, rows: [u32; 2], cols: [u32; 2]| {
        source.1.lock().unwrap().clear();
        let mut cells = vec![0.0; ((rows[1] - rows[0]) * (cols[1] - cols[0])) as usize];
        tiff.read(1, rows[0]..rows[1], cols[0]..cols[1], &mut cells)
            .unwrap();
        source.1.lock().unwrap().clone()
    };
    let mut made = Made::new()
        .with(256, 4, longs(&[1_500_000]))
        .with(273, 4, longs(&[DATA]))
        .with(278, 3, shorts(&[3]))
        .with(279, 4, longs(&[4_500_000]));
    made.data = vec![1; 4_500_000];
    let (tiff, source) = watch(made.bytes());
    assert_eq!(
        reads(&tiff, &source, [1, 2], [0, 1_500_000]),
        [1 << 20, 1_500_000 - (1 << 20)]
    );
    // Strips of three rows, of which none fits in a piece: one at a time.
    assert_eq!(tiff.block_shape(), (1, 1_500_000));
    // Two rows fit in a piece, and what lies between their cells is not read.
    made = made
        .with(256, 4, longs(&[400_000]))
        .with(257, 4, longs(&[11]))
        .with(278, 3, shorts(&[11]));
    let (tiff, source) = watch(made.bytes());
    assert_eq!(
        reads(&tiff, &source, [0, 3], [20_005, 20_025]),
        [20, 20, 20]
    );
    // Short rows go together.
    made = made
        .with(256, 4, longs(&[1000]))
        .with(257, 4, longs(&[4500]))
        .with(278, 3, shorts(&[4500]));
    let (tiff, source) = watch(made.bytes());
    let lens = reads(&tiff, &source, [0, 4500], [0, 10]);
    assert_eq!(lens.len(), 5, "{lens:?}");
    assert!(lens.iter().all(|&n| n <= 1 << 20));
    // One tile of twelve.
    let mut raster = Raster::new(grid(0.0, 0.0, 2000, 1500, 1.0), ["a"]).unwrap();
    let mut random = Random(9);
    raster.bands_mut()[0]
        .cells_mut()
        .fill_with(|| random.next() as f32);
    let (tiff, source) = watch(write(&raster, None));
    assert_eq!(reads(&tiff, &source, [600, 700], [600, 1000]).len(), 1);
    assert_eq!(reads(&tiff, &source, [500, 700], [600, 1000]).len(), 2);
}
