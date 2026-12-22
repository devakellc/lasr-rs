//! Hostile LAZ files, in bounded time: "a file that cannot be read safely is
//! an error, never a crash" (IO-24, QR-8). Chunk tables that lie, truncated
//! chunks, LASzip records that lie, chunk bytes replaced by noise, and a
//! deterministic loop of mutations of every part of LAZ files of every kind
//! that stands in for the fuzz target of chunk tables. Each file goes
//! through what a caller does with it: open, list its units, read ranges of
//! points with selections, decode each unit from memory, read the warnings.

use lasr_io::las::Selection;
use lasr_io::{Error, WarningKind};

use super::{open_bytes, read_all};

fn made_bytes(name: &str) -> Vec<u8> {
    let path = super::golden::path(&format!("tests/golden/laz/made/{name}"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The most points a test reads at once: a mutated count or chunk size can
/// make a unit claim billions of points, which a caller reads by batches.
const BATCH: u64 = 70_000;

/// Everything a caller does with a file; the error of `open`, if any. Reads
/// are bounded by `BATCH`, as the engine bounds its batches (EN-27).
fn exercise(name: &str, data: Vec<u8>) -> Result<(), Error> {
    let file = open_bytes(name, data.clone())?;
    let n = file.point_count();
    let all = file.select(&Selection::all());
    let some = file.select(&Selection::of(["Intensity", "Withheld", "gpstime", "R"]));
    if let Ok(Some(units)) = file.units() {
        for unit in units.iter().take(3) {
            let range = unit.records().start..unit.records().end.min(unit.records().start + BATCH);
            let _ = file.read(range, &some);
            if let Some(bytes) = usize::try_from(unit.bytes().start)
                .ok()
                .zip(usize::try_from(unit.bytes().end).ok())
                .and_then(|(s, e)| data.get(s..e))
                && unit.len() <= BATCH
            {
                let _ = file.decode(unit, bytes, &all);
            }
        }
    }
    if let Ok(cloud) = file.read(0..n.min(BATCH), &all) {
        assert_eq!(cloud.len() as u64, n.min(BATCH));
    }
    let _ = file.read(n / 2..n.min(n / 2 + 100), &all);
    let _ = file.warnings();
    Ok(())
}

/// LAZ files of every kind: point by point and layered, fixed and variable
/// chunks, RGB, NIR, wave packets, extra bytes, both encoders, one chunk and
/// several.
const FILES: [&str; 9] = [
    "laszip-chunk30/formats_las1.2_pdrf3.laz",
    "laszip-chunk30/formats_las1.3_pdrf5.laz",
    "laszip-chunk30/formats_las1.4_pdrf10.laz",
    "laszip-chunk30/extrabytes_all_types.laz",
    "laszip-variable/formats_las1.4_pdrf7.laz",
    "laszip/formats_las1.4_pdrf9.laz",
    "pdal/formats_las1.4_pdrf8.laz",
    "pdal/formats_las1.2_pdrf1.laz",
    "empty/pdal_formats_las1.4_pdrf6.laz",
];

/// Where the parts of a LAZ file are: the LASzip record's payload, the
/// start of the point data, the chunk table.
pub(super) struct Parts {
    pub(super) record: std::ops::Range<usize>,
    pub(super) points: usize,
    pub(super) table: usize,
}

pub(super) fn parts(data: &[u8]) -> Parts {
    let header = usize::from(u16::from_le_bytes([data[94], data[95]]));
    let points = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let mut at = header;
    let mut record = 0..0;
    while at + 54 <= points {
        let length = usize::from(u16::from_le_bytes([data[at + 20], data[at + 21]]));
        if data[at + 2..at + 16] == *b"laszip encoded" {
            record = at + 54..at + 54 + length;
        }
        at += 54 + length;
    }
    let table = i64::from_le_bytes(data[points..points + 8].try_into().unwrap()) as usize;
    Parts {
        record,
        points,
        table,
    }
}

/// Cut at every offset: refused when cut within the header or the
/// records, opened when cut within the points or the table, whose points
/// are then refused: the table is outside the file, the chunks are read one
/// after the other, and the last one is cut. A file cut within its table
/// only reads, one chunk after the other.
#[test]
fn truncated_at_every_offset() {
    for name in [
        FILES[0],
        "laszip-chunk30/formats_las1.4_pdrf6.laz",
        FILES[4],
    ] {
        let data = made_bytes(name);
        let p = parts(&data);
        let mut opened = 0;
        let mut read = 0;
        for end in 0..data.len() {
            let cut = data[..end].to_vec();
            if let Ok(f) = open_bytes(name, cut) {
                opened += 1;
                if f.read(0..f.point_count(), &f.select(&Selection::all()))
                    .is_ok()
                {
                    read += 1;
                }
            }
        }
        assert_eq!(opened, data.len() - p.points, "{name}");
        let variable = name.contains("variable");
        assert_eq!(
            read,
            if variable { 0 } else { data.len() - p.table },
            "{name}"
        );
    }
}

/// The chunk table of a file, rewritten by laz's own writer from entries of
/// points and bytes.
pub(super) fn with_table(data: &[u8], entries: &[(u64, u64)], variable: bool) -> Vec<u8> {
    let p = parts(data);
    let mut table = laz::laszip::ChunkTable::default();
    for &(point_count, byte_count) in entries {
        table.push(laz::laszip::ChunkTableEntry {
            point_count,
            byte_count,
        });
    }
    let builder = laz::LazVlrBuilder::default()
        .with_point_format(6, 0)
        .unwrap();
    let vlr = if variable {
        builder.with_variable_chunk_size().build()
    } else {
        builder.build()
    };
    let mut out = data[..p.table].to_vec();
    table.write_to(&mut out, &vlr).unwrap();
    out
}

/// The entries of the chunk table of a file, from its units.
fn entries(data: &[u8]) -> Vec<(u64, u64)> {
    let f = open_bytes("x", data.to_vec()).unwrap();
    f.units()
        .unwrap()
        .unwrap()
        .iter()
        .map(|u| (u.len(), u.bytes().end - u.bytes().start))
        .collect()
}

/// Chunk tables that lie: offsets and counts, each refused or read one
/// chunk after the other, never decoded from the wrong bytes into points.
#[test]
fn chunk_tables_that_lie() {
    // Fixed chunks of 30: 4 chunks.
    let fixed = made_bytes(FILES[0]);
    let real = entries(&fixed);
    let expected = read_all(&open_bytes("fixed", fixed.clone()).unwrap());
    // Byte counts that move a chunk boundary, the sum unchanged: a chunk
    // decoded from bytes that do not end where it does.
    let mut moved = real.clone();
    moved[1].1 += 7;
    moved[2].1 -= 7;
    let f = open_bytes("moved", with_table(&fixed, &moved, false)).unwrap();
    let e = f
        .read(0..100, &f.select(&Selection::all()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("corrupt") || e.contains("decode"), "{e}");
    // Chunks that run into the table, or smaller than a record.
    for (what, lie) in [
        (
            "into the table",
            vec![real[0], real[1], real[2], (0, real[3].1 + 1)],
        ),
        (
            "smaller than a record",
            vec![real[0], (0, 5), real[2], real[3]],
        ),
        ("too many", [real.clone(), real.clone()].concat()),
    ] {
        let f = open_bytes(what, with_table(&fixed, &lie, false)).unwrap();
        // Not usable: read one chunk after the other.
        assert_eq!(read_all(&f), expected, "{what}");
        assert!(
            matches!(&f.warnings()[0].kind, WarningKind::LazSequential { .. }),
            "{what}"
        );
    }
    // Variable chunks whose counts do not add up to the header's count, or
    // hold no point, or lie about the count a layered chunk stores.
    let variable = made_bytes(FILES[4]);
    let real = entries(&variable);
    assert_eq!(real.len(), 1);
    let (points, bytes) = real[0];
    for (what, lie, error) in [
        ("fewer", vec![(points - 1, bytes)], "hold 99"),
        ("more", vec![(points + 1, bytes)], "stores the count"),
        ("none", vec![(0, bytes)], "holds no point"),
        (
            "split",
            vec![(50, bytes / 2), (50, bytes - bytes / 2)],
            "stores the count",
        ),
    ] {
        let f = open_bytes(what, with_table(&variable, &lie, true)).unwrap();
        let e = match f.units() {
            Err(e) => e.to_string(),
            Ok(_) => f
                .read(0..f.point_count(), &f.select(&Selection::all()))
                .unwrap_err()
                .to_string(),
        };
        assert!(e.contains(error), "{what}: {e}");
    }
    // A table that counts 2^32 − 1 chunks is refused before any entry is
    // decoded: the point data cannot hold them.
    let mut many = fixed.clone();
    let table = parts(&fixed).table;
    many[table + 4..table + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    let f = open_bytes("many", many).unwrap();
    assert_eq!(read_all(&f), expected);
    assert!(f.warnings()[0].to_string().contains("4294967295 chunks"));
}

/// LASzip records that lie: items of another size or type, an unknown
/// compressor, coder or item version, a record cut short; and a compressed
/// file without LASzip record.
#[test]
fn laszip_records_that_lie() {
    let data = made_bytes(FILES[0]);
    let p = parts(&data);
    let r = p.record.start;
    let item = |i: usize| r + 34 + 6 * i;
    let mut cases: Vec<(&str, Vec<u8>, &str)> = Vec::new();
    let mut change = |what: &'static str, at: usize, value: u16, expected: &'static str| {
        let mut d = data.clone();
        d[at..at + 2].copy_from_slice(&value.to_le_bytes());
        cases.push((what, d, expected));
    };
    change("item size", item(0) + 2, 21, "does not match its type");
    change("item type", item(1), 12, "lists the items");
    change("unknown item", item(1), 99, "cannot be read");
    change("item version", item(0) + 4, 5, "versions 1 and 2");
    change("mixed versions", item(1) + 4, 3, "versions 1 and 2");
    change("compressor 3", r, 3, "names the compressor 3");
    change("compressor 0", r, 0, "compressor 0");
    change("compressor 9", r, 9, "compressor 9");
    change("coder", r + 2, 1, "coder 1");
    change("items", r + 32, 7, "cannot be read");
    change("record length", 105, 35, "lists the items");
    let mut d = data.clone();
    d[p.record.start - 54 + 2..p.record.start - 54 + 16].copy_from_slice(b"laszip encodex");
    cases.push(("no record", d, "none of its variable-length records"));
    for (what, d, expected) in cases {
        let e = open_bytes(what, d).unwrap_err().to_string();
        assert!(e.contains(expected), "{what}: {e}");
    }
}

/// Chunk bytes replaced by noise, zeros or ones, and chunks cut: an error
/// or points, never a crash, and a chunk whose points do not end where the
/// table says it ends is refused.
#[test]
fn chunks_replaced_by_noise() {
    let mut refused = 0;
    let mut cases = 0;
    for name in FILES {
        let data = made_bytes(name);
        let f = open_bytes(name, data.clone()).unwrap();
        let units = f.units().unwrap().unwrap().to_vec();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for unit in &units {
            let (s, e) = (unit.bytes().start as usize, unit.bytes().end as usize);
            for fill in 0..4u8 {
                let mut d = data.clone();
                for (i, b) in d[s..e].iter_mut().enumerate() {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    *b = match fill {
                        0 => seed as u8,
                        1 => 0,
                        2 => 0xFF,
                        // Noise after the first point raw.
                        _ if i < 40 => *b,
                        _ => seed as u8,
                    };
                }
                cases += 1;
                let f = open_bytes(name, d).unwrap();
                if f.read(unit.records(), &f.select(&Selection::all()))
                    .is_err()
                {
                    refused += 1;
                }
            }
        }
    }
    // Noise decodes to points now and then, where the chunk happens to end
    // where the table says; most of it is refused.
    assert!(
        cases >= 40 && refused * 10 >= cases * 9,
        "{refused} of {cases}"
    );
}

/// A deterministic loop of mutations of every part of LAZ files of every
/// kind, which stands in for the fuzz target of chunk tables (QR-8): bits
/// and bytes of the LASzip record, the table offset, the table, the chunks
/// and the counts of the header, and cuts. Each mutated file is exercised.
#[test]
fn mutations_of_every_part() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut opened = 0;
    let mut total = 0;
    for name in FILES {
        let data = made_bytes(name);
        let p = parts(&data);
        for i in 0..200 {
            let mut d = data.clone();
            let pick = |r: u64, range: std::ops::Range<usize>| {
                range.start + (r as usize) % (range.end - range.start).max(1)
            };
            match i % 8 {
                0 => {
                    let at = pick(next(), p.record.clone());
                    d[at] ^= 1 << (next() % 8);
                }
                1 => {
                    let at = pick(next(), p.points..p.points + 8);
                    d[at] = next() as u8;
                }
                2 => {
                    let offset = [0, -1, p.points as i64, d.len() as i64, i64::MAX, -2]
                        [(next() % 6) as usize];
                    d[p.points..p.points + 8].copy_from_slice(&offset.to_le_bytes());
                }
                3 if p.table < d.len() => {
                    let at = pick(next(), p.table..d.len());
                    d[at] = next() as u8;
                }
                4 => {
                    for _ in 0..1 + next() % 4 {
                        let at = pick(next(), p.points + 8..p.table.max(p.points + 9));
                        if at < d.len() {
                            d[at] ^= next() as u8;
                        }
                    }
                }
                5 => {
                    let field = [(107, 4), (247, 8), (105, 2), (104, 1)][(next() % 4) as usize];
                    for b in &mut d[field.0..field.0 + field.1] {
                        *b = next() as u8;
                    }
                }
                6 => {
                    let at = pick(next(), p.points..d.len());
                    d.truncate(at);
                }
                _ => {
                    let at = pick(next(), p.record.start..d.len());
                    let len = (next() % 64) as usize;
                    for b in d.iter_mut().skip(at).take(len) {
                        *b = next() as u8;
                    }
                }
            }
            total += 1;
            if exercise(name, d).is_ok() {
                opened += 1;
            }
        }
    }
    assert_eq!(total, 1800);
    assert!(opened > 500, "{opened} of {total} opened");
}
