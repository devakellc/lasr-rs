//! What a read of a LAZ file makes the process hold (EN-42, IO-29): the most
//! memory it had resident at once, which Linux counts for each process
//! (`VmHWM` in `/proc/self/status`), since a counting allocator needs
//! `unsafe`, which this crate does not allow. One test in its own process,
//! so that nothing else adds to it: the peak only grows, and each read may
//! make it grow by a bound far below what its header claims.

#![cfg(all(target_os = "linux", not(miri)))]

use std::sync::Arc;

use lasr_io::las::{LasFile, Selection};
use lasr_io::{Location, MemorySource};

/// The most memory the process had resident, in MiB.
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib >> 10
}

/// A LAZ file of format 0 with `extra` extra bytes per record, whose header
/// counts `count` points in chunks of `chunk`, and whose compressed points
/// are `points`: one chunk with its chunk table, or no table.
fn file(extra: u16, chunk: u32, count: u32, points: &[u8], table: bool) -> LasFile {
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/synthetic/formats/las1.2_pdrf0.las"
    );
    let mut data = std::fs::read(source).unwrap()[..227].to_vec();
    let vlr = laz::LazVlrBuilder::default()
        .with_point_format(0, extra)
        .unwrap()
        .with_fixed_chunk_size(chunk)
        .build();
    let mut record = Vec::new();
    vlr.write_to(&mut record).unwrap();
    let start = 227 + 54 + record.len();
    data[96..100].copy_from_slice(&(start as u32).to_le_bytes());
    data[100..104].copy_from_slice(&1u32.to_le_bytes());
    data[104] |= 0x80;
    data[105..107].copy_from_slice(&(20 + extra).to_le_bytes());
    data[107..111].copy_from_slice(&count.to_le_bytes());
    data.extend([0, 0]);
    data.extend(*b"laszip encoded\0\0");
    data.extend(22204u16.to_le_bytes());
    data.extend((record.len() as u16).to_le_bytes());
    data.extend([0u8; 32]);
    data.extend(&record);
    // The offset of the start of the points: an interrupted compressor.
    let end = start + 8 + points.len();
    let offset = if table { end } else { start };
    data.extend((offset as i64).to_le_bytes());
    data.extend(points);
    if table {
        let mut entries = laz::laszip::ChunkTable::default();
        entries.push(laz::laszip::ChunkTableEntry {
            point_count: 0,
            byte_count: points.len() as u64,
        });
        entries.write_to(&mut data, &vlr).unwrap();
    }
    let location = Location::Local("made.laz".into());
    LasFile::open(Arc::new(MemorySource::new(location, data))).unwrap()
}

#[test]
fn a_read_holds_what_it_asks_for_not_what_the_header_claims() {
    // Zeros decode to identical points, some hundred a byte. The last 10 of
    // 10 million points, 200 MB of records, in one chunk, then in chunks of
    // 50,000 without table: the records before the range are not kept.
    let zeros = vec![0u8; 256 << 10];
    let count = 10_000_000u32;
    for (chunk, table) in [(count, true), (50_000, false)] {
        let f = file(0, chunk, count, &zeros, table);
        let all = f.select(&Selection::all());
        let before = peak();
        let n = u64::from(count);
        let cloud = f.read(n - 10..n, &all).unwrap();
        let grown = peak() - before;
        assert_eq!(cloud.x(), [0; 10]);
        assert_eq!(f.units().unwrap().unwrap()[0].is_sequential(), !table);
        assert!(grown < 40, "{grown} MiB, table {table}");
    }
    // 65,536 points counted of records of 60,020 bytes, 3.9 GB, in 66 KB
    // that hold a few: the records grow as they are decoded. The models of
    // the decoder take 2.4 KB for each extra byte, 141 MB.
    let mut points = vec![0u8; 60_020];
    points.extend((0..6000u32).map(|i| (i * 7919 % 251) as u8));
    let f = file(60_000, 65_536, 65_536, &points, true);
    let all = f.select(&Selection::all());
    let before = peak();
    assert!(f.read(0..65_536, &all).is_err());
    let grown = peak() - before;
    assert!(grown < 400, "{grown} MiB");
}
