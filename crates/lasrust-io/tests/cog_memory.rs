//! What writing a Cloud Optimized GeoTIFF makes the process hold (EN-42): the tiles at
//! work and some rows of tiles, as `CogPlan::memory` says, not what the raster holds.
//! As `geotiff_memory`, one test in its own process that reads the most memory it had
//! resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;

use lasrust_core::raster::{ReadTiles, Tile};
use lasrust_core::{BoundingBox, Grid};
use lasrust_io::Location;
use lasrust_io::geotiff::{CogPlan, Resampling, Scratch, Working};

fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib << 10
}

/// An output that keeps nothing.
struct Nowhere(u64);

impl Write for Nowhere {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Nowhere {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        if let SeekFrom::Start(at) = to {
            self.0 = at;
        }
        Ok(self.0)
    }
}

/// Tiles that do not compress.
struct Noise(Grid);

impl ReadTiles for Noise {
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
        let mut seed = 0x9E37_79B9 ^ tile.row;
        for v in cells {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            // From 1 to 2.
            *v = f32::from_bits(seed >> 9 | 0x3F80_0000);
        }
        Ok(true)
    }
}

struct Disk(File);

impl Scratch for Disk {
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.0.write_all_at(bytes, at)
    }
    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        self.0.read_exact_at(bytes, at)
    }
}

#[test]
fn a_cog_holds_rows_of_tiles_and_not_the_raster() {
    let location = Location::local("nowhere");
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build();
    let bbox = BoundingBox::new(0.5, 0.5, 1023.5, 512.0 * 30.0 - 0.5).unwrap();
    let cells = Noise(Grid::aligned(&bbox, 1.0).unwrap());
    let method = Resampling::Nearest;
    let plan = CogPlan::new(&location, &cells.0, ["a"], None, method).unwrap();
    let path = std::env::temp_dir().join(format!("lasrust-cog-memory-{}", std::process::id()));
    let mut scratch = || {
        let mut options = File::options();
        let file = options
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        std::fs::remove_file(&path)?;
        Ok(Box::new(Disk(file)) as Box<dyn Scratch>)
    };
    let before = peak();
    let pool = pool.unwrap();

    // Files of one and of two tiles, whose slots are most of what is held. They are the
    // first, since the peak never falls.
    for (cols, rows) in [(512.0, 512.0), (1023.0, 1.0)] {
        let bbox = BoundingBox::new(0.5, 0.5, cols - 0.5, rows - 0.5).unwrap();
        let small = Noise(Grid::aligned(&bbox, 1.0).unwrap());
        let plan = CogPlan::new(&location, &small.0, ["a"], None, method).unwrap();
        let working = Working::new(2, u64::MAX);
        let mut none = || panic!("a scratch file");
        plan.write(&small, &pool, working, &mut none, Nowhere(0))
            .unwrap();
        let grown = peak() - before;
        let said = plan.memory(working);
        println!("{cols} x {rows}: {grown} of {said}");
        assert!(grown < said + (1 << 20), "{grown} bytes: {said}");
    }

    // Two tiles of an overview at once.
    let working = Working::new(2, 0);
    let written = plan.write(&cells, &pool, working, &mut scratch, Nowhere(0));
    let grown = peak() - before;
    let written = written.unwrap().1;
    // 60 of the raster, 15, 8, 4, 2 and 1 of the overviews.
    assert_eq!(written.tiles, 60 + 15 + 8 + 4 + 2 + 1);
    // The stacks of the threads and the allocator take a little more.
    let most = plan.memory(working) + (1 << 20);
    assert!(most < written.bytes * 3 / 4);
    assert!(grown < most, "{grown} bytes: {most}");

    // With room for all overviews none goes to the disk: they wait compressed.
    let working = Working::new(2, u64::MAX);
    let mut none = || panic!("a scratch file");
    let written = plan.write(&cells, &pool, working, &mut none, Nowhere(0));
    assert_eq!(written.unwrap().1.tiles, 60 + 15 + 8 + 4 + 2 + 1);
    let grown = peak() - before;
    let said = plan.memory(working);
    println!("{grown} of {said}");
    assert!(grown < said + (1 << 20), "{grown} bytes: {said}");
    // Nor is much more said than that.
    assert!(grown > said / 3, "{grown} bytes: {said}");
}
