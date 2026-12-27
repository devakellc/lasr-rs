//! What writing a raster makes the process hold (EN-42): the tiles that are
//! compressed at once and 12 bytes for each tile, as `GeoTiffPlan::memory`
//! says, not what the raster holds. As `writer_memory`, one test in its own
//! process that reads the most memory it had resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

use std::io::{self, Seek, SeekFrom, Write};

use lasrust_core::raster::{ReadTiles, Tile};
use lasrust_core::{BoundingBox, Grid};
use lasrust_io::Location;
use lasrust_io::geotiff::GeoTiffPlan;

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
        let mut seed = 0x9E37_79B9 ^ tile.col;
        for v in cells {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *v = f32::from_bits(seed);
        }
        Ok(true)
    }
}

#[test]
fn a_writer_holds_the_tiles_at_work_and_not_the_raster() {
    let location = Location::local("nowhere");
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    for (at_once, tiles) in [(1, 8u32), (3, 20)] {
        let end = 512.0 * f64::from(tiles) - 0.5;
        let bbox = BoundingBox::new(0.5, 0.5, end, 511.5).unwrap();
        let cells = Noise(Grid::aligned(&bbox, 1.0).unwrap());
        let plan = GeoTiffPlan::new(&location, &cells.0, ["a"], None).unwrap();
        let before = peak();
        let written = plan.write(&cells, &pool, at_once, Nowhere(0)).unwrap().1;
        let grown = peak() - before;
        assert_eq!(written.tiles, u64::from(tiles));
        assert!(written.bytes > u64::from(tiles) << 20);
        // The stacks of the threads and the allocator take a little more.
        let most = plan.memory(at_once) + (1 << 20);
        assert!(most < written.bytes);
        assert!(grown < most, "{grown} bytes for {at_once} tiles: {most}");
    }
}
