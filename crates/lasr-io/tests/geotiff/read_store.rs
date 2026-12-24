//! The store of strips and tiles of a raster ([`GeoTiff::with_store`]): what is
//! read is the same with it, and each strip or tile is unpacked once.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use lasr_io::geotiff::GeoTiff;
use lasr_io::{ByteSource, Error, MemorySource};

use super::read::{Made, file, open};
use super::*;

/// Keeps where the blocks lie that are read of it, and does something first.
struct Asked<F>(MemorySource, Mutex<Vec<u64>>, F);

impl<F> std::fmt::Debug for Asked<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl<F: Fn() -> Result<(), Error> + Send + Sync + 'static> ByteSource for Asked<F> {
    fn location(&self) -> &Location {
        self.0.location()
    }
    fn length(&self) -> Option<u64> {
        self.0.length()
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        // The tables are read by each call, and are short.
        if range.end - range.start > 20_000 {
            self.1.lock().unwrap().push(range.start);
            (self.2)()?;
        }
        self.0.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.0.read_all(most)
    }
    fn read_metadata(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.0.read_metadata(range)
    }
}

/// 3 by 3 tiles of 512 by 512 cells.
fn raster() -> Vec<u8> {
    let mut random = Random(3);
    let mut raster = Raster::new(grid(0.0, 0.0, 1100, 1100, 1.0), ["a"]).unwrap();
    for v in raster.bands_mut()[0].cells_mut() {
        *v = random.below(1 << 30) as f32;
    }
    write(&raster, None)
}

fn asked<F>(bytes: Vec<u8>, then: F) -> (GeoTiff, Arc<Asked<F>>)
where
    F: Fn() -> Result<(), Error> + Send + Sync + 'static,
{
    asked_at(Location::Local("a.tif".into()), bytes, then)
}

fn asked_at<F>(location: Location, bytes: Vec<u8>, then: F) -> (GeoTiff, Arc<Asked<F>>)
where
    F: Fn() -> Result<(), Error> + Send + Sync + 'static,
{
    let memory = MemorySource::new(location, bytes);
    let source = Arc::new(Asked(memory, Mutex::default(), then));
    (GeoTiff::open(source.clone()).unwrap(), source)
}

fn window(tiff: &GeoTiff, rows: Range<u32>, cols: Range<u32>) -> Result<Vec<f32>, String> {
    let mut cells = vec![7.0; rows.len() * cols.len()];
    tiff.read(1, rows, cols, &mut cells)
        .map(|()| cells)
        .map_err(|e| e.to_string())
}

/// How often the block that was read most was read, and how many were.
fn times<F>(source: &Asked<F>) -> (usize, usize) {
    let mut asked = std::mem::take(&mut *source.1.lock().unwrap());
    asked.sort_unstable();
    let runs: Vec<usize> = asked.chunk_by(|a, b| a == b).map(<[_]>::len).collect();
    (runs.iter().copied().max().unwrap_or(0), runs.len())
}

#[test]
fn every_layout_reads_the_same_with_a_store() {
    let mut kept = 0;
    for (name, said) in super::read::gdal() {
        if !said["refused"].is_null() {
            continue;
        }
        let plain = open(file(&name)).unwrap();
        let (rows, cols) = (plain.nrows(), plain.ncols());
        let all = plain.store_for(rows, cols);
        // For all, and for one or two blocks.
        for bytes in [all, plain.store_for(1, 1)] {
            let tiff = open(file(&name)).unwrap().with_store(bytes);
            assert!(tiff.store_memory() <= bytes, "{name}");
            kept += usize::from(tiff.store_memory() > 0);
            for band in 1..=plain.band_count() {
                for (r, c) in [
                    (0..rows, 0..cols),
                    (rows / 3..rows, cols / 2..cols),
                    (0..rows, 0..cols),
                ] {
                    let get = |tiff: &GeoTiff| {
                        let mut cells = vec![7.0f32; r.len() * c.len()];
                        tiff.read(band, r.clone(), c.clone(), &mut cells).unwrap();
                        cells.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
                    };
                    assert!(get(&tiff) == get(&plain), "{name} {r:?} {c:?}");
                }
            }
        }
    }
    assert!(kept > 60, "{kept}");
}

/// Also of a remote file, of which a thread unpacks several at once.
#[test]
fn threads_unpack_each_block_once() {
    each_block_once(Location::Local("a.tif".into()));
    each_block_once(Location::parse("https://a.example/a.tif").unwrap());
}

fn each_block_once(location: Location) {
    let bytes = raster();
    let (plain, _) = asked(bytes.clone(), || Ok(()));
    let (tiff, source) = asked_at(location, bytes, || {
        std::thread::sleep(std::time::Duration::from_millis(2));
        Ok(())
    });
    let tiff = tiff.with_store(plain.store_for(1100, 1100));
    let whole = window(&plain, 0..1100, 0..1100).unwrap();
    let barrier = Barrier::new(8);
    std::thread::scope(|scope| {
        for t in 0..8u32 {
            let (tiff, whole, barrier) = (&tiff, &whole, &barrier);
            scope.spawn(move || {
                barrier.wait();
                for i in 0..5 {
                    let left = (t + i) % 5 * 220;
                    let cells = window(tiff, 50..1100, left..left + 220).unwrap();
                    for (row, cells) in cells.chunks(220).enumerate() {
                        let at = (row + 50) * 1100 + left as usize;
                        assert!(*cells == whole[at..][..220]);
                    }
                }
            });
        }
    });
    assert_eq!(times(&source), (1, 9));
}

/// What `store_for` says is enough for windows side by side, wherever they lie.
#[test]
fn the_store_of_a_row_of_chunks() {
    let bytes = raster();
    for (top, rows, down) in [(0, 512, 1), (300, 512, 2)] {
        let run = |bytes_held: u64| {
            let (tiff, source) = asked(bytes.clone(), || Ok(()));
            let tiff = tiff.with_store(bytes_held);
            assert!(tiff.store_memory() <= bytes_held);
            for left in (0..1100).step_by(220) {
                window(&tiff, top..top + rows, left..left + 220).unwrap();
            }
            times(&source)
        };
        let block = 512 * 512 * 4 + 256;
        let (tiff, _) = asked(bytes.clone(), || Ok(()));
        let enough = tiff.store_for(rows, 1100);
        assert!(enough >= down * 3 * block && enough <= 3 * 3 * block);
        assert_eq!(enough % block, 0);
        let met = down as usize * 3;
        assert_eq!(run(enough), (1, met));
        // No store unpacks a block for each window that meets it.
        assert_eq!(run(0), (3, met));
        // Here the blocks of one window are enough: two columns of blocks.
        assert_eq!(run(2 * down * block), (1, met));
    }
}

/// Five threads that want the same block at once: how many got it, an error, or
/// a panic, in this order.
fn five<F>(tiff: &GeoTiff, source: &Asked<F>) -> ([usize; 3], usize) {
    let barrier = Barrier::new(5);
    let mut ends = [0; 3];
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..5)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    window(tiff, 0..10, 0..10)
                })
            })
            .collect();
        for thread in threads {
            ends[match thread.join() {
                Ok(Ok(_)) => 0,
                Ok(Err(e)) => {
                    assert!(e.contains("it is no TIFF file"), "{e}");
                    1
                }
                Err(_) => 2,
            }] += 1;
        }
    });
    (ends, times(source).0)
}

/// An error ends those who wait for the block too, and is not kept: who comes
/// later tries again.
#[test]
fn a_failure_ends_those_who_wait() {
    let first = AtomicUsize::new(0);
    let (tiff, source) = asked(raster(), move || {
        if first.fetch_add(1, Ordering::SeqCst) == 0 {
            // The others are there by then.
            std::thread::sleep(std::time::Duration::from_millis(700));
            let none = MemorySource::new(Location::Local("a.tif".into()), vec![]);
            return GeoTiff::open(Arc::new(none)).map(|_| ());
        }
        Ok(())
    });
    let tiff = tiff.with_store(1 << 30);
    assert_eq!(five(&tiff, &source), ([0, 5, 0], 1));
    assert_eq!(five(&tiff, &source), ([5, 0, 0], 1));
}

/// After a panic another one reads the block.
#[test]
fn a_panic_ends_one_read() {
    let first = AtomicUsize::new(0);
    let (tiff, source) = asked(raster(), move || {
        let n = first.fetch_add(1, Ordering::SeqCst);
        assert!(n > 0, "a panic on purpose, while a block is read");
        Ok(())
    });
    let tiff = tiff.with_store(1 << 30);
    assert_eq!(five(&tiff, &source), ([4, 0, 1], 2));
}

#[test]
fn what_a_store_holds() {
    let made = Made::new();
    let tiff = open(made.bytes()).unwrap();
    assert_eq!(tiff.store_for(1, 1), 0);
    assert_eq!(tiff.with_store(1 << 30).store_memory(), 0);
    // Nor has one in which no tile has room, and one is no larger than all.
    let tiles = raster();
    let block = 512 * 512 * 4 + 256;
    for (bytes, held) in [
        (0, 0),
        (block - 1, 0),
        (block, block),
        (u64::MAX, 9 * block),
    ] {
        let (tiff, _) = asked(tiles.clone(), || Ok(()));
        assert_eq!(tiff.with_store(bytes).store_memory(), held);
    }
}

/// Many threads, blocks that fail now and then, and room for few: every read
/// ends, with the cells or an error.
#[test]
fn threads_that_wait_for_each_other_end() {
    let bytes = raster();
    let (plain, _) = asked(bytes.clone(), || Ok(()));
    let whole = window(&plain, 0..1100, 0..1100).unwrap();
    let count = AtomicUsize::new(0);
    let far = Location::parse("https://a.example/a.tif").unwrap();
    let (tiff, _) = asked_at(far, bytes, move || {
        std::thread::yield_now();
        if count.fetch_add(1, Ordering::SeqCst) % 3 == 1 {
            let none = MemorySource::new(Location::Local("a.tif".into()), vec![]);
            return GeoTiff::open(Arc::new(none)).map(|_| ());
        }
        Ok(())
    });
    let tiff = tiff.with_store(room(2));
    let read = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for t in 0..8u32 {
            let (tiff, whole, read) = (&tiff, &whole, &read);
            scope.spawn(move || {
                for i in 0..6 {
                    // Two by two tiles, about each of the four inner corners.
                    let (top, left) = ((t + i) % 2 * 512 + 510, (t + i) / 2 % 2 * 512 + 510);
                    let Ok(cells) = window(tiff, top..top + 4, left..left + 4) else {
                        continue;
                    };
                    read.fetch_add(1, Ordering::SeqCst);
                    for (row, cells) in cells.chunks(4).enumerate() {
                        let at = (top as usize + row) * 1100 + left as usize;
                        assert!(*cells == whole[at..][..4]);
                    }
                }
            });
        }
    });
    assert!(read.load(Ordering::SeqCst) > 0);
}

/// Of three blocks, a store of two holds those that were used last.
#[test]
fn the_block_not_used_for_longest_goes() {
    let (tiff, source) = asked(raster(), || Ok(()));
    let tiff = tiff.with_store(room(2));
    let reads = |block: u32| {
        window(&tiff, 0..1, block * 512..block * 512 + 1).unwrap();
        times(&source).0
    };
    // Read for the first time, and again; then what was evicted by then.
    let asked: Vec<usize> = [0, 1, 0, 2, 0, 1, 0, 2, 2, 1, 1]
        .into_iter()
        .map(reads)
        .collect();
    assert_eq!(asked, [1, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0]);
}

/// The bytes of a store for so many tiles.
const fn room(tiles: u64) -> u64 {
    tiles * (512 * 512 * 4 + 256)
}

/// Several windows at once are what each is alone, in any order, over each other and
/// without a cell, with a store or without, in files of every layout.
#[test]
fn windows_at_once_are_what_each_is_alone() {
    for (name, said) in super::read::gdal() {
        if !said["refused"].is_null() {
            continue;
        }
        let plain = open(file(&name)).unwrap();
        let kept = open(file(&name)).unwrap().with_store(1 << 20);
        let mut random = Random(5);
        let mut part = |all: u32| {
            let start = random.below(all);
            start..start + 1 + random.below(all - start)
        };
        let mut windows: Vec<[Range<u32>; 2]> = (0..12)
            .map(|_| [part(plain.nrows()), part(plain.ncols())])
            .collect();
        windows.insert(3, [0..0, 0..1]);
        windows.push(windows[0].clone());
        let mut expected = Vec::new();
        for [rows, cols] in &windows {
            let mut own = vec![0.0; rows.len() * cols.len()];
            plain.read(1, rows.clone(), cols.clone(), &mut own).unwrap();
            expected.extend(own.iter().map(|v| v.to_bits()));
        }
        for tiff in [&plain, &kept] {
            let mut cells = vec![1.0_f32; expected.len()];
            tiff.read_parts(1, &windows, &mut cells).unwrap();
            assert!(
                cells
                    .iter()
                    .map(|v| v.to_bits())
                    .eq(expected.iter().copied()),
                "{name}"
            );
        }
        plain.read_parts(1, &[], &mut []).unwrap();
    }
}
