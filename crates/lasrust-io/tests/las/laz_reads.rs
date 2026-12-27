//! Reads of LAZ files (IO-29, IO-30, IO-24, DM-14), each against a read the
//! fixture tests compared with laszip and PDAL (`laz`), or against the LAS
//! twin:
//!
//! - any range of records gives the points of the whole file, across the
//!   boundaries of chunks, fixed and variable;
//! - a unit decoded from bytes in memory gives what reading it gives, and so
//!   does a whole file in memory, as an EPT tile is read;
//! - many threads decode chunks of one file at once;
//! - a selection gives the values of the full read on its attributes, and
//!   nothing else, whatever was selected before (IO-30);
//! - a file without usable chunk table reads as one sequential unit with a
//!   warning, as LASzip reads it; one of variable-size chunks is refused;
//! - the chunk table decides between point counts that disagree, and chunks
//!   beyond the count are a warning (IO-24);
//! - coordinates read into the scale and offset of a chunk (DM-14);
//! - what a read costs in requests (IO-33).

use std::sync::Arc;

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::PointCloud;
use lasrust_io::las::{LasFile, Selection, Unit};
use lasrust_io::{ByteSource, Error, Location, MemorySource, WarningKind};

use super::golden;
use super::partial::{Counting, same_points};
use super::{open, open_bytes, read_all};

/// A LAZ file that laszip or PDAL made, under `tests/golden/laz/made`.
pub(super) fn made_bytes(name: &str) -> Vec<u8> {
    let path = golden::path(&format!("tests/golden/laz/made/{name}"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub(super) fn made(name: &str) -> LasFile {
    open_bytes(name, made_bytes(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Files of several chunks: point by point and layered, fixed and
/// variable, extra bytes, wave packets, laszip's and PDAL's encoders.
const CHUNKED: [&str; 7] = [
    "laszip-chunk30/formats_las1.2_pdrf3.laz",
    "laszip-chunk30/formats_las1.3_pdrf5.laz",
    "laszip-chunk30/formats_las1.4_pdrf10.laz",
    "laszip-chunk30/extrabytes_all_types.laz",
    "laszip-chunk25/formats_las1.4_pdrf8.laz",
    "pdal-two-chunks/las1.4_pdrf6.laz",
    "laszip-two-chunks/las1.2_pdrf1.laz",
];

/// The ranges a test reads of a file of `n` points whose units are `units`:
/// around and across each boundary, and spread over the file.
fn ranges(n: u64, units: &[Unit]) -> Vec<std::ops::Range<u64>> {
    let mut out = vec![0..0, 0..1, n - 1..n, 0..n, n / 3..2 * n / 3, n..n];
    for u in units {
        let b = u.records().start;
        for (s, e) in [
            (b, b + 1),
            (b.saturating_sub(1), b + 1),
            (b.saturating_sub(5), b + 7),
        ] {
            out.push(s.min(n)..e.min(n));
        }
        out.push(u.records());
    }
    let step = (n / 23).max(1);
    for start in (0..n).step_by(step as usize) {
        out.push(start..(start + 3 * step + 1).min(n));
    }
    out
}

#[test]
fn any_range_gives_the_points_of_the_whole_file() {
    let files: Vec<LasFile> = CHUNKED
        .iter()
        .map(|n| made(n))
        .chain(["synthetic/pdrf6/dataset.copc.laz", "lasr/Example.laz"].map(open))
        .collect();
    for f in &files {
        let whole = read_all(f);
        let n = f.point_count();
        let units = f.units().unwrap().unwrap();
        assert!(units.len() >= 2 || n == 30, "{}", f.location());
        let all = f.select(&Selection::all());
        for range in ranges(n, units) {
            let part = f.read(range.clone(), &all).unwrap();
            assert_eq!(part.schema(), whole.schema());
            same_points(&part, &whole, range.start as usize..range.end as usize);
        }
        assert!(matches!(
            f.read(0..n + 1, &all),
            Err(Error::PointRange { .. })
        ));
    }
}

/// A unit decoded from bytes the caller holds gives what reading its
/// records gives: a cached unit, a COPC node (built from what a hierarchy
/// gives), the records of an uncompressed file. A whole file in memory
/// reads as the file does, as an EPT tile is read (IO-40).
#[test]
fn a_unit_decoded_from_memory_equals_the_same_unit_read_from_the_file() {
    for name in CHUNKED {
        let data = made_bytes(name);
        let f = made(name);
        let all = f.select(&Selection::all());
        let some = f.select(&Selection::of(["Intensity", "Overlap", "gpstime"]));
        for unit in f.units().unwrap().unwrap() {
            let bytes = &data[unit.bytes().start as usize..unit.bytes().end as usize];
            for selected in [&all, &some] {
                assert_eq!(
                    f.decode(unit, bytes, selected).unwrap(),
                    f.read(unit.records(), selected).unwrap(),
                    "{name}"
                );
            }
            // Bytes of another length are refused.
            assert!(f.decode(unit, &bytes[1..], &all).is_err());
        }
    }
    // A COPC node: one chunk of the count the hierarchy gives.
    let path = golden::path("tests/data/synthetic/pdrf6/dataset.copc.laz");
    let data = std::fs::read(path).unwrap();
    let f = open("synthetic/pdrf6/dataset.copc.laz");
    let all = f.select(&Selection::all());
    for unit in f.units().unwrap().unwrap() {
        let node = Unit::chunk(0..unit.len(), unit.bytes());
        let bytes = &data[unit.bytes().start as usize..unit.bytes().end as usize];
        assert_eq!(
            f.decode(&node, bytes, &all).unwrap(),
            f.read(unit.records(), &all).unwrap()
        );
        // A count the chunk does not hold is refused: a layered chunk
        // stores its count.
        let wrong = Unit::chunk(0..unit.len() + 1, unit.bytes());
        let e = f.decode(&wrong, bytes, &all).unwrap_err().to_string();
        assert!(e.contains("stores the count"), "{e}");
    }
    // The records of an uncompressed file.
    let las = open("synthetic/pdrf6/dataset.las");
    let data = std::fs::read(golden::path("tests/data/synthetic/pdrf6/dataset.las")).unwrap();
    let start = u64::from(las.header().offset_to_point_data()) + 30 * 100;
    let unit = Unit::chunk(100..150, start..start + 30 * 50);
    let all = las.select(&Selection::all());
    assert_eq!(
        las.decode(&unit, &data[start as usize..start as usize + 1500], &all)
            .unwrap(),
        las.read(100..150, &all).unwrap()
    );
    // EPT tiles, fetched whole: read from memory as from the file.
    for tile in ["0-0-0-0", "1-0-0-0", "2-1-0-0"] {
        let name = format!("synthetic/pdrf6/ept/ept-data/{tile}.laz");
        let bytes = std::fs::read(golden::path(&format!("tests/data/{name}"))).unwrap();
        let memory = LasFile::open(Arc::new(MemorySource::new(
            Location::local(name.clone()),
            bytes,
        )))
        .unwrap();
        assert_eq!(read_all(&memory), read_all(&open(&name)), "{name}");
    }
}

#[test]
fn many_threads_decode_chunks_of_one_file_at_once() {
    for name in [CHUNKED[2], CHUNKED[5]] {
        let f = Arc::new(made(name));
        let whole = Arc::new(read_all(&f));
        let n = f.point_count();
        let threads: Vec<_> = (0..12u64)
            .map(|t| {
                let f = Arc::clone(&f);
                let whole = Arc::clone(&whole);
                std::thread::spawn(move || {
                    let units = f.units().unwrap().unwrap().to_vec();
                    for i in 0..units.len() as u64 * 3 {
                        let u = &units[((t * 7 + i * 5) % units.len() as u64) as usize];
                        let selection = if (t + i) % 2 == 0 {
                            Selection::all()
                        } else {
                            Selection::of(["Classification", "gpstime", "Withheld"])
                        };
                        let selected = f.select(&selection);
                        let part = f.read(u.records(), &selected).unwrap();
                        same_points(
                            &part,
                            &whole,
                            u.records().start as usize..u.records().end as usize,
                        );
                        let start = (t * 977 + i * 389) % n;
                        let end = (start + 1 + (i * 131 + t * 17) % 700).min(n);
                        let part = f.read(start..end, &selected).unwrap();
                        same_points(&part, &whole, start as usize..end as usize);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
    }
}

/// Every name a selection can hold for a file: its attributes and flags.
pub(super) fn names(f: &LasFile) -> Vec<String> {
    f.schema()
        .attributes()
        .iter()
        .map(|a| a.name().to_owned())
        .chain(f.schema().flags().map(|flag| flag.name().to_owned()))
        .collect()
}

/// IO-30: for formats 6 to 10 only the layers that hold the selected
/// attributes are decoded, and the decoder leaves the values of the first
/// point of a chunk in the others; a selection gives the values of the full
/// read on its attributes and flags, and holds nothing else, whatever was
/// read before, with any selection, from the same file. The full read is
/// that of the LAS twin, whose records laszip gives back from the file, so
/// that the reference does not depend on which layers the reader decodes.
#[test]
fn selected_decoding_equals_full_decoding_on_the_selected_attributes() {
    let files = [
        "laszip-chunk30/formats_las1.4_pdrf6.laz",
        "laszip-chunk30/formats_las1.4_pdrf7.laz",
        "laszip-chunk30/formats_las1.4_pdrf8.laz",
        "laszip-chunk30/formats_las1.4_pdrf9.laz",
        "laszip-chunk30/formats_las1.4_pdrf10.laz",
        "laszip-chunk30/extrabytes_all_types.laz",
        "pdal/formats_las1.4_pdrf8.laz",
        "laszip-chunk30/formats_las1.3_pdrf5.laz",
    ];
    for name in files {
        let f = made(name);
        let summary = golden::json(&golden::path(&format!("tests/golden/laz/made/{name}.json")));
        assert_eq!(summary["records_equal_source"], true, "{name}");
        let whole = read_all(&open(summary["source"].as_str().unwrap()));
        assert_eq!(whole, read_all(&f), "{name}");
        let n = whole.len();
        let names = names(&f);
        let mut selections: Vec<Vec<String>> = names.iter().map(|n| vec![n.clone()]).collect();
        selections.push(names.iter().step_by(2).cloned().collect());
        selections.push(names.iter().skip(1).step_by(3).cloned().collect());
        selections.push(vec![]);
        // Alternate selections on the same file, so that a read with fewer
        // layers follows one with more and the other way round.
        for (k, names) in selections.iter().enumerate() {
            let selected = f.select(&Selection::of(names.iter().cloned()));
            let ranges = [0..n, 0..n / 2, n / 3..n];
            let range = ranges[k % 3].clone();
            let part = f
                .read(range.start as u64..range.end as u64, &selected)
                .unwrap();
            assert_eq!(part.schema(), selected.schema());
            let got: Vec<&str> = part
                .schema()
                .attributes()
                .iter()
                .map(|a| a.name())
                .collect();
            for name in &got[3..] {
                assert!(names.iter().any(|n| n == name), "{name}");
            }
            let mask: u8 = part.schema().flags().map(|f| f.mask()).sum();
            assert!(part.flags().iter().all(|&f| f & !mask == 0), "{name}");
            same_points(&part, &whole, range);
        }
    }
}

/// The offset of the chunk table, the 8 bytes at the start of the point
/// data of a LAZ file.
pub(super) fn table_offset(data: &[u8]) -> usize {
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    i64::from_le_bytes(data[start..start + 8].try_into().unwrap()) as usize
}

pub(super) fn set_table_offset(data: &mut [u8], offset: i64) {
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    data[start..start + 8].copy_from_slice(&offset.to_le_bytes());
}

pub(super) fn warnings(f: &LasFile) -> Vec<WarningKind> {
    f.warnings().into_iter().map(|w| w.kind).collect()
}

/// The plan: a file without chunk table reads, with a warning. As LASzip
/// reads it (`read_chunk_table`): a table offset that is the start of the
/// point data (the compressor was interrupted), one outside the file, a
/// table of another version, or cut by the end of the file: the chunks one
/// after the other. An offset of -1 leaves the offset in the last 8 bytes
/// of the file, and the table is used.
#[test]
fn a_file_without_chunk_table_reads_with_a_warning() {
    for name in [CHUNKED[0], CHUNKED[2], CHUNKED[3], CHUNKED[5], CHUNKED[6]] {
        let original = made_bytes(name);
        let expected = read_all(&made(name));
        let table = table_offset(&original);
        let start = u32::from_le_bytes(original[96..100].try_into().unwrap()) as i64;
        let interrupted = {
            let mut d = original[..table].to_vec();
            set_table_offset(&mut d, start);
            d
        };
        let missing = original[..table].to_vec();
        let beyond = {
            let mut d = original.clone();
            let beyond = d.len() as i64 + 1000;
            set_table_offset(&mut d, beyond);
            d
        };
        let zero = {
            let mut d = original.clone();
            set_table_offset(&mut d, 0);
            d
        };
        let version = {
            let mut d = original.clone();
            d[table] = 1;
            d
        };
        let cut = original[..table + 9].to_vec();
        for (what, data, reason) in [
            ("interrupted", interrupted, "interrupted"),
            ("missing", missing, "LazCutShort"),
            ("beyond", beyond, "LazCutShort"),
            ("zero", zero, "lies outside"),
            ("version", version, "version is 1"),
            ("cut", cut, "ends within its chunk table"),
        ] {
            let f = open_bytes(name, data).unwrap();
            let units = f.units().unwrap().unwrap();
            assert_eq!(units.len(), 1, "{name} {what}");
            assert!(units[0].is_sequential());
            assert_eq!(read_all(&f), expected, "{name} {what}");
            let found = match &warnings(&f)[..] {
                [WarningKind::LazSequential { reason }] => reason.clone(),
                [
                    kind @ WarningKind::LazCutShort { .. },
                    WarningKind::LazSequential { .. },
                ] => kind.name().to_owned(),
                other => panic!("{name} {what}: {other:?}"),
            };
            assert!(found.contains(reason), "{name} {what}: {found}");
            // Any range: the chunks are decoded from the first.
            let all = f.select(&Selection::all());
            let n = f.point_count();
            for range in [0..1, n - 1..n, n / 2..n / 2 + 31, 29..61] {
                let part = f.read(range.clone(), &all).unwrap();
                same_points(&part, &expected, range.start as usize..range.end as usize);
            }
        }
        // -1: the offset is in the last 8 bytes of the file.
        let mut d = original.clone();
        set_table_offset(&mut d, -1);
        d.extend((table as i64).to_le_bytes());
        let f = open_bytes(name, d).unwrap();
        assert!(!f.units().unwrap().unwrap()[0].is_sequential());
        assert_eq!(read_all(&f), expected);
        assert!(f.warnings().is_empty());
    }
    // Chunks of variable size have no count without their table: LASzip
    // fails, and so does the reader.
    for (name, mut d) in [
        (
            "formats_las1.4_pdrf7.laz",
            made_bytes("laszip-variable/formats_las1.4_pdrf7.laz"),
        ),
        (
            "dataset.copc.laz",
            super::bytes("synthetic/pdrf6/dataset.copc.laz"),
        ),
    ] {
        let table = table_offset(&d);
        d[table] = 7;
        let f = open_bytes(name, d).unwrap();
        let e = f.units().unwrap_err().to_string();
        assert!(e.contains("variable size"), "{e}");
        assert!(f.read(0..1, &f.select(&Selection::all())).is_err());
    }
}

/// A file compressed without chunks (compressor 1), which LASzip reads and
/// laszip no longer writes: made here from the records of a LAS fixture
/// with laz's point-wise compressor, it gives the points of that fixture,
/// with a warning.
#[test]
fn a_file_compressed_without_chunks_reads_with_a_warning() {
    use laz::record::{RecordCompressor, SequentialPointRecordCompressor};
    let name = "synthetic/formats/las1.2_pdrf3.las";
    let las = super::bytes(name);
    let start = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([las[105], las[106]]));
    let count = u32::from_le_bytes(las[107..111].try_into().unwrap()) as usize;
    let items = laz::LazItemRecordBuilder::default_for_point_format_id(3, 0).unwrap();
    let mut compressor = SequentialPointRecordCompressor::new(Vec::new());
    compressor.set_fields_from(&items).unwrap();
    compressor
        .compress_many(&las[start..start + count * length])
        .unwrap();
    compressor.done().unwrap();
    let points = compressor.into_inner();
    // The LASzip record of compressor 1, as LASzip writes it.
    let mut record = Vec::new();
    laz::LazVlrBuilder::new(items)
        .build()
        .write_to(&mut record)
        .unwrap();
    record[..2].copy_from_slice(&1u16.to_le_bytes());
    let mut vlr = vec![0, 0];
    vlr.extend(*b"laszip encoded\0\0");
    vlr.extend(22204u16.to_le_bytes());
    vlr.extend((record.len() as u16).to_le_bytes());
    vlr.extend([0u8; 32]);
    vlr.extend(&record);
    let mut laz = las[..start].to_vec();
    laz.extend(&vlr);
    laz.extend(&points);
    let vlrs = u32::from_le_bytes(laz[100..104].try_into().unwrap()) + 1;
    laz[100..104].copy_from_slice(&vlrs.to_le_bytes());
    laz[96..100].copy_from_slice(&((start + vlr.len()) as u32).to_le_bytes());
    laz[104] |= 0x80;
    let f = open_bytes("pointwise.laz", laz).unwrap();
    assert_eq!(read_all(&f), read_all(&open(name)));
    assert!(f.units().unwrap().unwrap()[0].is_sequential());
    assert!(matches!(
        &warnings(&f)[..],
        [WarningKind::LazSequential { reason }] if reason.contains("without chunks")
    ));
}

pub(super) fn set_counts(data: &mut [u8], legacy: u32, extended: Option<u64>) {
    data[107..111].copy_from_slice(&legacy.to_le_bytes());
    if let Some(e) = extended {
        data[247..255].copy_from_slice(&e.to_le_bytes());
    }
}

/// IO-24 for a LAZ file: when the legacy and the 64-bit counts disagree,
/// the count the chunk table allows, above (n − 1) × s and at most n × s
/// for n chunks of s points, else the 64-bit one; the table is read when
/// the file is opened, only then. The two files of laszip whose counts
/// disagree are read whole in `defects`; here is what that costs, and what no
/// fixture has.
#[test]
fn the_chunk_table_decides_between_counts_that_disagree() {
    for name in ["counts_legacy_larger.laz", "counts_legacy_smaller.laz"] {
        let counting = Counting::new(name, super::bytes(&format!("synthetic/defects/{name}")));
        let f = LasFile::open(Arc::clone(&counting) as Arc<dyn ByteSource>).unwrap();
        // The header and the start of the point data, then the table.
        assert_eq!(counting.reads(), 2);
        assert_eq!(f.point_count(), 100);
        // The table was listed when the file was opened: the points only.
        read_all(&f);
        assert_eq!(counting.reads(), 3);
    }
    // LAS 1.4, format 6, 100 points in chunks of 30: the table allows 91 to
    // 120 points. Both allowed: the 64-bit count.
    let name = "laszip-chunk30/formats_las1.4_pdrf6.laz";
    let original = made_bytes(name);
    let expected = read_all(&made(name));
    let disagree = |legacy, extended, used| WarningKind::PointCountsDisagree {
        legacy,
        extended,
        used,
    };
    let mut d = original.clone();
    set_counts(&mut d, 95, Some(100));
    let f = open_bytes(name, d).unwrap();
    assert_eq!(warnings(&f), [disagree(95, 100, 100)]);
    same_points(&read_all(&f), &expected, 0..100);
    // Neither allowed: the 64-bit count, 60, and the chunks beyond it.
    let mut d = original.clone();
    set_counts(&mut d, 50, Some(60));
    let f = open_bytes(name, d).unwrap();
    assert_eq!(f.point_count(), 60);
    assert_eq!(
        warnings(&f),
        [
            disagree(50, 60, 60),
            WarningKind::ChunksBeyondCount {
                count: 60,
                chunks: 4,
                held: 91
            }
        ]
    );
    same_points(&read_all(&f), &expected, 0..60);
    // Agreeing counts cost no read of the table when the file is opened.
    let counting = Counting::new(name, original.clone());
    let f = LasFile::open(Arc::clone(&counting) as Arc<dyn ByteSource>).unwrap();
    assert_eq!(counting.reads(), 1);
    assert_eq!(f.units().unwrap().unwrap().len(), 4);
    // The 8 bytes of the offset came with the header; the table is one
    // read, the points of a read one more.
    assert_eq!(counting.reads(), 2);
    f.read(0..100, &f.select(&Selection::all())).unwrap();
    assert_eq!(counting.reads(), 3);
}

/// IO-24 for a LAZ file: chunks that hold more points than the count are a
/// warning and the count is read; a count the chunks cannot hold is an
/// error; a count that ends within the last chunk reads.
#[test]
fn counts_against_the_chunks() {
    for name in [
        "laszip-chunk30/formats_las1.2_pdrf3.laz",
        "laszip-chunk30/formats_las1.4_pdrf8.laz",
    ] {
        let original = made_bytes(name);
        let expected = read_all(&made(name));
        let version = original[25];
        let set = |count: u32| {
            let mut d = original.clone();
            if version == 4 {
                set_counts(&mut d, 0, Some(u64::from(count)));
            } else {
                set_counts(&mut d, count, None);
            }
            open_bytes(name, d).unwrap()
        };
        let f = set(40);
        assert_eq!(f.units().unwrap().unwrap().len(), 2);
        assert_eq!(
            warnings(&f),
            [WarningKind::ChunksBeyondCount {
                count: 40,
                chunks: 4,
                held: 91
            }]
        );
        same_points(&read_all(&f), &expected, 0..40);
        let f = set(95);
        assert!(f.units().is_ok() && f.warnings().is_empty());
        same_points(&read_all(&f), &expected, 0..95);
        let e = set(121).units().unwrap_err().to_string();
        assert!(e.contains("hold at most 120"), "{e}");
        // The last chunk holds 10 points, not 11: a layered chunk says so,
        // a point-wise one runs out of bytes, at its point 11.
        let f = set(101);
        let e = f
            .read(0..101, &f.select(&Selection::all()))
            .unwrap_err()
            .to_string();
        let expected_error = if name.contains("pdrf8") {
            "the chunk stores 10 points, and 11 are counted in it"
        } else {
            "cannot decode point 11 of the chunk"
        };
        assert!(e.contains(expected_error), "{name}: {e}");
        assert!(f.read(0..90, &f.select(&Selection::all())).is_ok());
    }
}

/// DM-14, for LAS and LAZ alike: coordinates read into the scale and offset
/// of a chunk. Offsets a whole number of steps apart move the stored
/// integers, exactly, without warning; other scalings are rounded, with one
/// warning that names the source; a value beyond `i32` is an error that
/// names the source; the file's own scaling leaves the stored integers as
/// they are (DM-15). The expected values are those of the formula of DM-14
/// on the stored integers that PDAL reads (`tests/golden/inputs`).
#[test]
fn coordinates_are_read_into_the_scale_and_offset_of_a_chunk() {
    for name in ["synthetic/pdrf6/dataset.las", "synthetic/pdrf6/dataset.laz"] {
        let f = open(name);
        let own = f.schema().coordinates();
        let whole = read_all(&f);
        let stored = |c: &PointCloud| [c.x().to_vec(), c.y().to_vec(), c.z().to_vec()];
        let read = |target: [Scaling; 3]| {
            let selected = f.select_scaled(&Selection::all(), target);
            (f.read(0..f.point_count(), &selected), selected)
        };
        // Its own: unchanged.
        let (cloud, selected) = read(own);
        assert_eq!(stored(&cloud.unwrap()), stored(&whole));
        assert!(selected.warning().is_none());
        // Offsets 3, −250 and 1000 steps away: exact.
        let shifted = [
            Scaling::new(own[0].scale(), own[0].offset() + 0.03).unwrap(),
            Scaling::new(own[1].scale(), own[1].offset() - 2.5).unwrap(),
            Scaling::new(own[2].scale(), own[2].offset() + 10.0).unwrap(),
        ];
        let (cloud, selected) = read(shifted);
        let cloud = cloud.unwrap();
        assert!(selected.warning().is_none(), "{name}");
        for (axis, k) in [(0, -3i32), (1, 250), (2, -1000)] {
            let expected: Vec<i32> = stored(&whole)[axis].iter().map(|v| v + k).collect();
            assert_eq!(stored(&cloud)[axis], expected, "{name} {axis}");
        }
        assert_eq!(cloud.schema().coordinates(), shifted);
        // Another scale: rounded, with a warning.
        let finer = [
            Scaling::new(0.001, own[0].offset()).unwrap(),
            Scaling::new(0.025, 4_400_000.0).unwrap(),
            own[2],
        ];
        let (cloud, selected) = read(finer);
        let cloud = cloud.unwrap();
        let warning = selected.warning().unwrap();
        assert_eq!(warning.location, *f.location());
        assert!(matches!(
            warning.kind,
            WarningKind::CoordinatesRounded { .. }
        ));
        assert!(warning.to_string().contains("0.025"), "{warning}");
        for axis in 0..3 {
            let expected: Vec<i32> = stored(&whole)[axis]
                .iter()
                .map(|&v| finer[axis].stored(own[axis].coordinate(v)).unwrap())
                .collect();
            assert_eq!(stored(&cloud)[axis], expected, "{name} {axis}");
        }
        // A scale whose stored integers cannot hold the coordinates.
        let tiny = [own[0], Scaling::new(1e-7, 0.0).unwrap(), own[2]];
        let (cloud, _) = read(tiny);
        match cloud.unwrap_err() {
            e @ Error::Coordinate { axis: "Y", .. } => {
                // As the location prints it: a native path (IO-4).
                assert!(e.to_string().contains(&f.location().to_string()), "{e}")
            }
            e => panic!("{e}"),
        }
    }
}

/// IO-33: a LAZ file opened costs one read; its table is read when a read
/// first needs it, with one more for the offset when the first read did not
/// bring it, and every read of points one for the bytes of its units.
#[test]
fn what_reads_of_a_laz_file_cost() {
    let name = "pdal-two-chunks/las1.4_pdrf6.laz";
    let counting = Counting::new(name, made_bytes(name));
    let f = LasFile::open(Arc::clone(&counting) as Arc<dyn ByteSource>).unwrap();
    assert_eq!(counting.reads(), 1);
    let all = f.select(&Selection::all());
    f.read(49_990..50_002, &all).unwrap();
    // The table, then the bytes of the two chunks the range spans.
    assert_eq!(counting.reads(), 3);
    f.read(0..10, &all).unwrap();
    assert_eq!(counting.reads(), 4);
    assert_eq!(f.units().unwrap().unwrap().len(), 2);
    assert_eq!(counting.reads(), 4);
}
