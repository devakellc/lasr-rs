//! What is read is what was written, the bytes for every number of threads,
//! tiles left out, and what is refused.

use std::io::{Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::reader::Tag;
use super::*;

/// A value of any kind that a cell may hold.
fn value(random: &mut Random) -> f32 {
    match random.below(16) {
        0 => f32::NAN,
        // A quiet NaN with a payload and a sign.
        1 => f32::from_bits(0xFFC1_2345),
        2 => f32::INFINITY,
        3 => f32::NEG_INFINITY,
        4 => -0.0,
        5 => f32::from_bits(1),
        6 => f32::MAX,
        7..=9 => NODATA,
        _ => random.below(100_000) as f32 / 100.0,
    }
}

#[test]
fn every_value_in_every_shape_is_read_back() {
    let mut random = Random(7);
    let shapes = [
        (1, 1),
        (700, 1),
        (1, 700),
        (512, 512),
        (513, 2),
        (511, 513),
        (1025, 30),
    ];
    for (i, (ncols, nrows)) in shapes.into_iter().enumerate() {
        let names = ["z_max", "count", "i_mean"];
        let grid = grid(-3.0, 9.0, ncols, nrows, 2.0);
        let mut raster =
            Raster::new(grid, names.iter().take(if i == 4 { 3 } else { 1 }).copied()).unwrap();
        for band in raster.bands_mut() {
            band.cells_mut().fill_with(|| value(&mut random));
        }
        let bytes = write(&raster, None);
        assert_holds(&bytes, &raster, &format!("{ncols} by {nrows}"));
    }
}

#[test]
fn places_that_are_not_exact_are_kept_to_the_bit() {
    for (x, y, r) in [
        (-8_850.0, -62_900.0, 0.1),
        (1e15, -1e15, 1.0),
        (4.0, 4.0, 1.0 / 3.0),
        (2.5e8, 1.5e9, 0.003),
        (-1.0, -1.0, 1e-7),
        (0.0, 0.0, 1e9),
    ] {
        let raster = Raster::new(grid(x, y, 3, 2, r), ["a"]).unwrap();
        assert_holds(&write(&raster, None), &raster, &format!("{x} {y} {r}"));
    }
}

#[test]
fn a_tile_of_no_data_is_left_out() {
    let mut raster = Raster::new(grid(0.0, 0.0, 1025, 600, 1.0), ["a", "b"]).unwrap();
    let (bytes, summary) = write_with(&plan(&raster, None), &raster, pool(), 3);
    assert_eq!((summary.tiles, summary.omitted), (0, 12));
    assert!(bytes.len() < 1000, "{} bytes", bytes.len());
    assert_holds(&bytes, &raster, "no-data alone");
    // The last cell of the second band; NaN is a value.
    *raster.bands_mut()[1].cells_mut().last_mut().unwrap() = f32::NAN;
    let (bytes, summary) = write_with(&plan(&raster, None), &raster, pool(), 3);
    assert_eq!((summary.tiles, summary.omitted), (1, 11));
    assert_holds(&bytes, &raster, "one cell");
    read(&bytes, |tiff| {
        assert!(tiff.tile(1, 1, 2).is_some());
        assert_eq!(tiff.tile(1, 1, 1), None);
    });
}

/// A raster whose tiles take a time each to read that has no pattern.
struct Slow<'a>(&'a Raster, AtomicU64);

impl ReadTiles for Slow<'_> {
    fn grid(&self) -> &Grid {
        self.0.grid()
    }
    fn band_count(&self) -> usize {
        self.0.band_count()
    }
    fn band_name(&self, band: usize) -> &str {
        self.0.band_name(band)
    }
    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        let n = self.1.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(n * 7 % 5));
        self.0.read_tile(band, tile, cells)
    }
}

#[test]
fn the_bytes_are_the_same_for_every_number_of_threads() {
    let mut raster = Raster::new(grid(0.0, 0.0, 2100, 100, 1.0), ["a"]).unwrap();
    let mut random = Random(3);
    for (i, v) in raster.bands_mut()[0].cells_mut().iter_mut().enumerate() {
        // Some tiles compress fast and some do not, and some are left out.
        let col = i % 2100;
        *v = match col / 512 {
            0 => 1.0,
            1 => NODATA,
            _ => random.below(1000) as f32,
        };
    }
    let plan = plan(&raster, None);
    let (first, summary) = write_with(&plan, &raster, &pool_of(1), 1);
    assert_eq!((summary.tiles, summary.omitted), (4, 1));
    assert_holds(&first, &raster, "threads");
    for (threads, at_once) in [(1, 5), (2, 4), (8, 16), (8, 0)] {
        let pool = pool_of(threads);
        assert!(
            write_with(&plan, &raster, &pool, at_once).0 == first,
            "{threads} threads, {at_once} tiles"
        );
        let slow = Slow(&raster, AtomicU64::new(threads as u64));
        let out = Cursor::new(Vec::new());
        // On a thread of the pool too, which must not wait for itself.
        let (out, _) = pool
            .install(|| plan.write(&slow, &pool, at_once, out))
            .unwrap();
        assert!(out.into_inner() == first, "{threads} threads, in the pool");
    }
}

/// An output that knows what was read when the first tile was written, and
/// whether the last bytes were flushed.
struct Watched<'a> {
    out: Cursor<Vec<u8>>,
    tiles_at: u64,
    read: &'a AtomicU64,
    first: Option<u64>,
    flushed: bool,
}

impl Write for Watched<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.out.position() == self.tiles_at {
            let read = self.read.load(Ordering::Relaxed);
            self.first.get_or_insert(read);
        }
        self.flushed = false;
        self.out.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.flushed = true;
        Ok(())
    }
}

impl Seek for Watched<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.out.seek(to)
    }
}

/// While the first tile is compressed, the tiles left out behind it are not
/// all read: their places would be kept, whatever their number.
#[test]
fn few_tiles_wait_for_one_before_them() {
    let mut raster = Raster::new(grid(0.0, 0.0, 512 * 200, 1, 1.0), ["a"]).unwrap();
    raster.bands_mut()[0].cells_mut()[0] = 1.0;
    let plan = plan(&raster, None);
    let (expected, _) = write_with(&plan, &raster, pool(), 3);
    let tiles_at = read(&expected, |tiff| {
        let Some(Tag::Integers(offsets)) = tiff.tags.get(&324) else {
            panic!("no offsets");
        };
        offsets[0]
    });
    // One thread, which is at something else at first.
    let pool = pool_of(1);
    pool.spawn(|| std::thread::sleep(Duration::from_millis(200)));
    let cells = Slow(&raster, AtomicU64::new(0));
    let out = Watched {
        out: Cursor::new(vec![9; 100]),
        tiles_at,
        read: &cells.1,
        first: None,
        flushed: false,
    };
    // What the output held is written over, wherever it stands.
    let mut out = out;
    out.out.set_position(50);
    let (out, _) = plan.write(&cells, &pool, 3, out).unwrap();
    assert!(out.first.unwrap() <= 1 + 2 * 3, "{:?} tiles", out.first);
    assert!(out.flushed);
    assert!(out.out.into_inner() == expected);
}

#[test]
fn as_many_tiles_at_once_as_can_be_counted() {
    let raster = Raster::new(grid(0.0, 0.0, 1025, 1, 1.0), ["a"]).unwrap();
    let (bytes, _) = write_with(&plan(&raster, None), &raster, pool(), usize::MAX);
    assert_holds(&bytes, &raster, "at once");
}

/// Both tables are longer than what is written of them at once, 64 KiB.
#[test]
fn long_tables() {
    let bytes = LastTile::new(17_000).write();
    read(&bytes, |tiff| {
        let entries = [324, 325].map(|tag| match &tiff.tags[&tag] {
            Tag::Integers(values) => values.clone(),
            other => panic!("{other:?}"),
        });
        for values in &entries {
            assert_eq!(values.len(), 17_000);
            assert!(values[..16_999].iter().all(|&v| v == 0));
        }
        assert!(entries[0][16_999] > 12 * 17_000 && entries[1][16_999] > 0);
        assert_eq!(tiff.tile(0, 0, 16_999).unwrap()[..2], [7.0, NODATA]);
    });
}

/// An output that ends after some bytes.
struct Full(Cursor<Vec<u8>>, usize);

impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.position() as usize + bytes.len() > self.1 {
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Full {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

/// A raster whose tile `.1` cannot be read, or panics.
struct Broken<'a>(&'a Raster, u32, bool);

impl ReadTiles for Broken<'_> {
    fn grid(&self) -> &Grid {
        self.0.grid()
    }
    fn band_count(&self) -> usize {
        1
    }
    fn band_name(&self, _: usize) -> &str {
        "a"
    }
    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        if tile.col == self.1 {
            assert!(!self.2, "a defect of the store");
            return Err(io::Error::other("scratch.bin: gone"));
        }
        self.0.read_tile(band, tile, cells)
    }
}

#[test]
fn an_error_ends_the_write_and_names_the_file() {
    let mut raster = Raster::new(grid(0.0, 0.0, 2560, 1, 1.0), ["a"]).unwrap();
    let mut random = Random(5);
    raster.bands_mut()[0]
        .cells_mut()
        .fill_with(|| random.next() as f32);
    let plan = plan(&raster, None);
    let whole = write(&raster, None).len();
    for room in [0, 100, 5000, whole - 1] {
        let out = Full(Cursor::new(Vec::new()), room);
        let error = plan.write(&raster, pool(), 4, out).err().unwrap();
        let text = error.to_string();
        assert!(text.starts_with("cannot write out/a.tif: "), "{text}");
    }
    for col in [0, 2, 4] {
        let out = Cursor::new(Vec::new());
        let error = plan.write(&Broken(&raster, col, false), pool(), 4, out);
        let text = error.err().unwrap().to_string();
        assert_eq!(text, "cannot write out/a.tif: scratch.bin: gone");
        let panic = std::panic::catch_unwind(|| {
            let broken = Broken(&raster, col, true);
            let _ = plan.write(&broken, pool(), 4, Cursor::new(Vec::new()));
        });
        assert!(panic.is_err());
    }
    // Cells of another raster than the one planned.
    for other in [
        Raster::new(grid(1.0, 0.0, 2560, 1, 1.0), ["a"]).unwrap(),
        Raster::new(*raster.grid(), ["b"]).unwrap(),
        Raster::new(*raster.grid(), ["a", "a"]).unwrap(),
    ] {
        let error = plan.write(&other, pool(), 4, Cursor::new(Vec::new()));
        assert!(error.err().unwrap().to_string().contains("planned for"));
    }
}

#[test]
fn a_raster_that_gdal_cannot_open_is_refused_before_it_is_made() {
    let location = Location::Local("a.tif".into());
    let new = |grid: &Grid, bands: usize| {
        GeoTiffPlan::new(&location, grid, vec!["a"; bands], None).map_err(|e| e.to_string())
    };
    let small = grid(0.0, 0.0, 1, 1, 1.0);
    assert!(new(&small, 0).unwrap_err().contains("0 bands"));
    assert!(new(&small, 65_536).unwrap_err().contains("65536 bands"));
    assert!(new(&small, 65_535).is_ok());
    let most = i32::MAX as u32;
    assert!(new(&grid(0.0, 0.0, most, 1, 1.0), 1).is_ok());
    let error = new(&grid(0.0, 0.0, 1, most + 1, 1.0), 1).unwrap_err();
    assert!(error.contains("2147483648 rows"), "{error}");
    // 2^22 tiles by 2^9 is one too many.
    let wide = grid(0.0, 0.0, most, 512 * 511, 1.0);
    assert!(new(&wide, 1).is_ok());
    let error = new(&grid(0.0, 0.0, most, 512 * 512, 1.0), 1).unwrap_err();
    assert!(error.contains("2147483648 tiles"), "{error}");
}

#[test]
fn a_file_that_may_pass_4_gib_is_a_bigtiff() {
    // At most 1,153,561 bytes a tile and one that evens it: 3,724 of them pass
    // 4 GiB.
    let wide = |tiles: u32| grid(0.0, 0.0, 512 * tiles, 1, 1.0);
    for (tiles, bands, big) in [
        (3723, 1, false),
        (3724, 1, true),
        (37, 100, false),
        (38, 100, true),
    ] {
        let location = Location::Local("a.tif".into());
        let plan = GeoTiffPlan::new(&location, &wide(tiles), vec!["a"; bands], None).unwrap();
        assert_eq!(plan.is_big(), big, "{tiles} tiles, {bands} bands");
        let tables = 12 * u64::from(tiles) * bands as u64;
        assert!(plan.memory(4) > 4 * (3 << 20) + tables);
        assert!(plan.memory(4) < 4 * (4 << 20) + 3 * tables + 100_000);
    }
    let bytes = LastTile::new(3800).write();
    read(&bytes, |tiff| {
        assert!(tiff.big);
        assert_eq!((tiff.ncols, tiff.nrows), (512 * 3800, 1));
        assert_eq!(tiff.tile(0, 0, 3798), None);
        let cells = tiff.tile(0, 0, 3799).unwrap();
        assert_eq!(cells[..2], [7.0, NODATA]);
    });
}

#[test]
fn names_of_bands_are_those_that_gdal_reads() {
    let names = ["z_max", "", "a<b & \"c\">d", " é\u{1}\n", "x\0y"];
    let raster = Raster::new(grid(0.0, 0.0, 1, 1, 1.0), names).unwrap();
    read(&write(&raster, None), |tiff| {
        let item = |i, text: &str| {
            format!(
                "  <Item name=\"DESCRIPTION\" sample=\"{i}\" role=\"description\">{text}</Item>\n"
            )
        };
        assert_eq!(
            tiff.text(42112),
            [
                "<GDALMetadata>\n",
                &item(0, "z_max"),
                // Escaped twice, as GDAL does.
                &item(2, "a&amp;lt;b &amp;amp; &amp;quot;c&amp;quot;&amp;gt;d"),
                &item(3, "&amp;#32;é \n"),
                &item(4, "x y"),
                "</GDALMetadata>\n"
            ]
            .concat()
        );
    });
    let raster = Raster::new(grid(0.0, 0.0, 1, 1, 1.0), [""]).unwrap();
    read(&write(&raster, None), |tiff| {
        assert!(!tiff.tags.contains_key(&42112));
    });
}
