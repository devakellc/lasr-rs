//! What an index makes its reader reserve (EN-42), in a process of its own:
//! the counts and the levels of a `.lax` file bound nothing, only its bytes
//! do. Linux tells how much address space a process ever had, which counts
//! what is reserved and never touched.

#![cfg(target_os = "linux")]
#![cfg(not(miri))]

use lasrust_core::grid::BoundingBox;
use lasrust_io::las::{LaxIndex, Region};

/// The most address space this process ever had, in bytes.
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmPeak:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib << 10
}

/// An index of one cell and one interval, with these counts and this many
/// levels.
fn index(levels: u32, version: u32, cells: u32, cell: u32, intervals: u32) -> Vec<u8> {
    let mut out = b"LASX\0\0\0\0LASS\0\0\0\0LASQ\0\0\0\0".to_vec();
    for v in [levels, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    for v in [0.0f32, 64.0, 0.0, 64.0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(b"LASV");
    for v in [version, cells, cell, intervals] {
        out.extend(v.to_le_bytes());
    }
    for v in [10u64, 0, 9] {
        let width = if version == 0 { 4 } else { 8 };
        out.extend(&v.to_le_bytes()[..width]);
    }
    out
}

#[test]
fn an_index_reserves_no_more_than_its_bytes_explain() {
    let last = (4u32.pow(15) - 1) / 3 * 4;
    let everywhere = Region::Rectangle(BoundingBox::new(-1.0, -1.0, 65.0, 65.0).unwrap());
    // What the test itself needs is reserved first.
    let warm = LaxIndex::parse(&index(0, 0, 1, 0, 1)).unwrap();
    assert_eq!(warm.candidates(&everywhere).records(), 10);
    let before = peak();
    for version in [0, 1] {
        // 2^32 - 1 cells, and a cell of 2^32 - 1 intervals.
        for data in [
            index(15, version, u32::MAX, 0, 1),
            index(15, version, 1, last, u32::MAX),
        ] {
            assert!(LaxIndex::parse(&data).is_err());
        }
        // The last of the 1,431,655,765 cells of the deepest tree, for which
        // LASlib allocates 45 MB; and that tree without a cell, of which
        // LASlib lists the 2^30 cells of its last level.
        let one = LaxIndex::parse(&index(15, version, 1, last, 1)).unwrap();
        assert_eq!(one.candidates(&everywhere).records(), 10);
        let none = LaxIndex::parse(&index(15, version, 0, 0, 0)).unwrap();
        assert_eq!(none.candidates(&everywhere).records(), 0);
    }
    let grown = peak() - before;
    assert!(grown < 16 << 20, "{grown} bytes");
}
