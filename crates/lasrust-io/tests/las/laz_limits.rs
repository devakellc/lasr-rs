//! What the LAZ reader accepts and refuses at the edge (IO-24, IO-29, IO-30),
//! one test per rule, each of which fails when the rule is taken out:
//!
//! - the pairs of item type and version that are read are those a file of
//!   LASzip's own encoder shows, and extra bytes of version 1 are refused;
//! - the wave packets that the encoder of `laz` labels version 2, and at most
//!   4,096 extra bytes a point;
//! - the layers of what is not selected are not decoded;
//! - a count above 4,096 points per compressed byte is refused;
//! - the count that a layered chunk stores, against the chunk size and
//!   against the points counted in the chunk; the first point of a chunk;
//! - a file that counts no point and whose point data hold some;
//! - chunk tables longer than one read, and sources of unknown length; the
//!   extended records as the end of the points of a file without table;
//! - the axis, scale and coordinate that an error of DM-14 names.

use std::collections::BTreeSet;
use std::sync::Arc;

use lasrust_core::attribute::Scaling;
use lasrust_io::las::{LasFile, Selection, Unit};
use lasrust_io::{ByteSource, Error, WarningKind};

use super::golden;
use super::laz_hostile::{parts, with_table};
use super::laz_reads::warnings as kinds;
use super::laz_reads::{made, made_bytes, names, set_counts, set_table_offset, table_offset};
use super::partial::{Counting, same_points};
use super::{open, open_bytes, open_unsized, read_all};

/// The LASzip item types, by their number.
const ITEMS: [(u16, &str); 10] = [
    (0, "BYTE"),
    (6, "POINT10"),
    (7, "GPSTIME11"),
    (8, "RGB12"),
    (9, "WAVEPACKET13"),
    (10, "POINT14"),
    (11, "RGB14"),
    (12, "RGBNIR14"),
    (13, "WAVEPACKET14"),
    (14, "BYTE14"),
];

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

/// The files that the encoder of `laz` wrote, under `tests/data/laz-crate`,
/// and the synthetic fixtures they were made from.
const LAZ_CRATE: [(&str, &str); 2] = [
    ("formats_las1.3_pdrf4.laz", "formats/las1.3_pdrf4.las"),
    ("formats_las1.3_pdrf5.laz", "formats/las1.3_pdrf5.las"),
];

/// A LAS file without extended records, compressed by the encoder of `laz`
/// with the items it gives a point format by default, as a program built on
/// it does, in chunks of 30 points.
fn compressed_by_laz(las: &[u8]) -> Vec<u8> {
    let start = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
    let format = las[104];
    let base = [20u16, 28, 26, 34, 57, 63, 30, 36, 38, 59, 67][usize::from(format)];
    let vlr = laz::LazVlrBuilder::default()
        .with_point_format(format, u16_at(las, 105) - base)
        .unwrap()
        .with_fixed_chunk_size(30)
        .build();
    let mut record = Vec::new();
    vlr.write_to(&mut record).unwrap();
    let mut out = las[..start].to_vec();
    out.extend([0, 0]);
    out.extend(*b"laszip encoded\0\0");
    out.extend(22204u16.to_le_bytes());
    out.extend((record.len() as u16).to_le_bytes());
    out.extend([0; 32]);
    out.extend(&record);
    let points = out.len();
    out[96..100].copy_from_slice(&(points as u32).to_le_bytes());
    let vlrs = u32::from_le_bytes(out[100..104].try_into().unwrap()) + 1;
    out[100..104].copy_from_slice(&vlrs.to_le_bytes());
    out[104] |= 0x80;
    let mut cursor = std::io::Cursor::new(out);
    cursor.set_position(points as u64);
    let mut compressor = laz::LasZipCompressor::new(&mut cursor, vlr).unwrap();
    compressor.compress_many(&las[start..]).unwrap();
    compressor.done().unwrap();
    drop(compressor);
    cursor.into_inner()
}

/// A LAS file whose records carry `extra` more bytes, which no descriptor
/// describes, each changing at its own rate.
fn widened(las: &[u8], extra: u16) -> Vec<u8> {
    let start = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
    let length = u16_at(las, 105);
    let mut out = las[..start].to_vec();
    out[105..107].copy_from_slice(&(length + extra).to_le_bytes());
    for (i, record) in las[start..].chunks_exact(usize::from(length)).enumerate() {
        out.extend(record);
        out.extend((0..usize::from(extra)).map(|k| (i * (k % 7) + k) as u8));
    }
    out
}

fn synthetic(name: &str) -> Vec<u8> {
    super::bytes(&format!("synthetic/{name}"))
}

/// Writes the files of `tests/data/laz-crate` again, for a new version of
/// `laz`: `cargo test -p lasrust-io --test las -- --ignored write_the_files`.
#[test]
#[ignore = "writes tests/data/laz-crate"]
fn write_the_files_of_the_laz_crate() {
    for (name, source) in LAZ_CRATE {
        let path = golden::path(&format!("tests/data/laz-crate/{name}"));
        std::fs::write(path, compressed_by_laz(&synthetic(source))).unwrap();
    }
}

/// D47, V76: the wave packets of formats 4 and 5 that the encoder of `laz`
/// labels version 2 are read, and give the points of the uncompressed twin,
/// with and without extra bytes. The files of `tests/data/laz-crate`, whose
/// relabelled copies laszip decompresses to the same twins (`laz.py`), are
/// what that encoder writes.
#[test]
fn wave_packets_that_the_laz_crate_labels_version_2_are_read() {
    for (name, source) in LAZ_CRATE {
        let las = synthetic(source);
        let committed = super::bytes(&format!("laz-crate/{name}"));
        assert!(
            compressed_by_laz(&las) == committed,
            "{name} is not what laz writes: see write_the_files_of_the_laz_crate"
        );
        for extra in [0, 5] {
            let las = widened(&las, extra);
            let data = compressed_by_laz(&las);
            let record = parts(&data).record.start;
            let wave = record + 34 + 6 * if source.contains("pdrf4") { 2 } else { 3 };
            assert_eq!([u16_at(&data, wave), u16_at(&data, wave + 4)], [9, 2]);
            let laz = open_bytes(name, data).unwrap();
            let twin = open_bytes(source, las).unwrap();
            assert_eq!(laz.schema(), twin.schema());
            assert_eq!(read_all(&laz), read_all(&twin), "{name} {extra}");
            assert!(laz.warnings().is_empty());
        }
    }
}

/// D48, V77: the points of a LAZ file carry at most 4,096 extra bytes,
/// described or not; one more is refused when the file is opened. An
/// uncompressed file has no such limit.
#[test]
fn more_than_4096_extra_bytes_of_a_laz_file_are_refused() {
    for source in ["formats/las1.2_pdrf1.las", "formats/las1.4_pdrf6.las"] {
        let las = synthetic(source);
        let most = widened(&las, 4096);
        let laz = open_bytes(source, compressed_by_laz(&most)).unwrap();
        assert_eq!(
            read_all(&laz),
            read_all(&open_bytes(source, most).unwrap()),
            "{source}"
        );
        let more = widened(&las, 4097);
        match open_bytes(source, compressed_by_laz(&more)).unwrap_err() {
            e @ Error::UnsupportedLas { .. } => {
                assert!(e.to_string().contains("carry 4097 extra bytes"), "{e}")
            }
            e => panic!("{e}"),
        }
        assert_eq!(read_all(&open_bytes(source, more).unwrap()).len(), 100);
    }
}

/// The pairs of item type and version that the reader accepts, found by
/// changing the version in the LASzip record of files, are exactly those of
/// the files that the tests compare with what laszip decompresses, which
/// the encoder of LASzip, of PDAL, or, for WAVEPACKET13 2, of `laz` wrote: a
/// pair without a genuine file behind it may be decoded with the code of
/// another version (`laz` 0.14.0 does so for BYTE 1).
#[test]
fn every_item_version_that_is_read_has_a_genuine_file() {
    let manifest = golden::json(&golden::path("tests/golden/laz/manifest.json"));
    let mut genuine = BTreeSet::new();
    let mut accepted = BTreeSet::new();
    let mut files: Vec<(String, Vec<u8>)> = LAZ_CRATE
        .iter()
        .map(|(name, _)| (name.to_string(), super::bytes(&format!("laz-crate/{name}"))))
        .collect();
    for file in manifest["files"].as_array().unwrap() {
        let file = file.as_str().unwrap();
        let Some(name) = file
            .strip_prefix("made/")
            .and_then(|f| f.strip_suffix(".json"))
        else {
            continue;
        };
        // The largest are not kept.
        if golden::path(&format!("tests/golden/laz/made/{name}")).exists() {
            files.push((name.to_owned(), made_bytes(name)));
        }
    }
    for (name, data) in &files {
        let refused = name.starts_with("laszip-items-refused/");
        let record = parts(data).record.start;
        let items = usize::from(u16_at(data, record + 32));
        for i in 0..items {
            let at = record + 34 + 6 * i;
            let (kind, version) = (u16_at(data, at), u16_at(data, at + 4));
            if !refused {
                genuine.insert((kind, version));
            }
            for v in 0..=6u16 {
                let mut d = data.clone();
                d[at + 4..at + 6].copy_from_slice(&v.to_le_bytes());
                match open_bytes(name, d) {
                    Ok(_) => {
                        accepted.insert((kind, v));
                    }
                    Err(e) => assert!(matches!(e, Error::UnsupportedLas { .. }), "{e}"),
                }
            }
        }
    }
    let text = |set: &BTreeSet<(u16, u16)>| -> Vec<String> {
        let name = |k: u16| ITEMS.iter().find(|(n, _)| *n == k).unwrap().1;
        set.iter()
            .map(|&(k, v)| format!("{} {v}", name(k)))
            .collect()
    };
    assert_eq!(text(&accepted), text(&genuine));
    assert_eq!(
        text(&accepted),
        [
            "BYTE 2",
            "POINT10 1",
            "POINT10 2",
            "GPSTIME11 1",
            "GPSTIME11 2",
            "RGB12 1",
            "RGB12 2",
            "WAVEPACKET13 1",
            "WAVEPACKET13 2",
            "POINT14 3",
            "POINT14 4",
            "RGB14 3",
            "RGB14 4",
            "RGBNIR14 3",
            "RGBNIR14 4",
            "WAVEPACKET14 3",
            "WAVEPACKET14 4",
            "BYTE14 3",
            "BYTE14 4",
        ]
    );
}

/// D41, V74: files that LASzip compressed with items of version 1 and extra
/// bytes, which it decompresses to their source (`laz.py` fails otherwise)
/// and `laz` to wrong values, are refused when they are opened.
#[test]
fn extra_bytes_of_version_1_are_refused() {
    for name in ["flight3-extra.c1-v1111.laz", "flight3-extra.c2-v1111.laz"] {
        let data = made_bytes(&format!("laszip-items-refused/{name}"));
        match open_bytes(name, data).unwrap_err() {
            e @ Error::UnsupportedLas { .. } => {
                let e = e.to_string();
                assert!(e.contains("version 1 of LASzip's items"), "{e}");
                assert!(e.contains("extra bytes cannot be read"), "{e}");
            }
            e => panic!("{e}"),
        }
    }
}

/// IO-30: the layers of attributes that are not selected are not decoded.
/// Each layer of a chunk in turn is cut to 4 bytes, which decode to a few
/// points at most: a selection reads the 100 points if and only if it does
/// not need that layer.
#[test]
fn the_layers_of_what_is_not_selected_are_not_decoded() {
    let point: [(&str, &[&str]); 9] = [
        ("returns, X, Y", &["*"]),
        ("Z", &["*"]),
        ("classification", &["Classification"]),
        (
            "flags",
            &[
                "EdgeOfFlightline",
                "ScanDirectionFlag",
                "Synthetic",
                "Keypoint",
                "Withheld",
                "Overlap",
            ],
        ),
        ("intensity", &["Intensity"]),
        ("scan angle", &["ScanAngle"]),
        ("user data", &["UserData"]),
        ("point source", &["PointSourceID"]),
        ("GPS time", &["gpstime"]),
    ];
    let color: [(&str, &[&str]); 2] = [("RGB", &["R", "G", "B"]), ("NIR", &["NIR"])];
    let name = "laszip/formats_las1.4_pdrf8.laz";
    let size = 38;
    let data = made_bytes(name);
    let f = made(name);
    let whole = read_all(&f);
    let unit = &f.units().unwrap().unwrap()[0];
    let chunk = &data[unit.bytes().start as usize..unit.bytes().end as usize];
    let layers: Vec<_> = point.iter().chain(&color).collect();
    let plane = f.select_plane().unwrap();
    let sizes = size + 4;
    let mut at = sizes + 4 * layers.len();
    for (k, (layer, holds)) in layers.iter().enumerate() {
        let field = sizes + 4 * k;
        let length = u32::from_le_bytes(chunk[field..field + 4].try_into().unwrap()) as usize;
        assert!(length > 8, "{layer}: {length}");
        let mut cut = chunk.to_vec();
        cut.drain(at + 4..at + length);
        cut[field..field + 4].copy_from_slice(&4u32.to_le_bytes());
        at += length;
        let cut_unit = Unit::chunk(0..100, 0..cut.len() as u64);
        let read = |s: &Selection| f.decode(&cut_unit, &cut, &f.select(s));
        assert!(read(&Selection::all()).is_err(), "{layer}");
        // X and Y alone need the first.
        match f.decode(&cut_unit, &cut, &plane) {
            Ok(cloud) => {
                assert!(k > 0);
                assert_eq!([cloud.x(), cloud.y()], [whole.x(), whole.y()]);
            }
            Err(e) => assert_eq!(k, 0, "{layer}: {e}"),
        }
        for attribute in names(&f) {
            let needed = holds.contains(&"*") || holds.contains(&attribute.as_str());
            match read(&Selection::of([attribute.clone()])) {
                Ok(cloud) => {
                    assert!(!needed, "{layer}: {attribute} read without it");
                    same_points(&cloud, &whole, 0..100);
                }
                Err(e) => assert!(needed, "{layer}: {attribute} needs it: {e}"),
            }
        }
    }
    assert_eq!(at, chunk.len());
    // Nothing is spared where a record is stored in one piece.
    let of_one_piece = made("laszip/formats_las1.2_pdrf3.laz");
    assert!(of_one_piece.select_plane().is_none());
    let uncompressed = open("synthetic/formats/las1.4_pdrf8.las");
    assert!(uncompressed.select_plane().is_none());
}

/// D43: 4,096 points per byte of a unit are accepted, one more refused,
/// whether the unit is a chunk of the table, a file without table, or a
/// chunk that the caller names. No read is made of such a count here: the
/// bytes do not hold it.
#[test]
fn a_count_that_no_compressed_bytes_can_hold_is_refused() {
    let name = "laszip/formats_las1.2_pdrf3.laz";
    let mut data = made_bytes(name);
    let record = parts(&data).record.start;
    // One chunk, of at most 2^31 points.
    data[record + 12..record + 16].copy_from_slice(&(1u32 << 31).to_le_bytes());
    let start = parts(&data).points;
    let chunk = table_offset(&data) - start - 8;
    let mut interrupted = data[..table_offset(&data)].to_vec();
    set_table_offset(&mut interrupted, start as i64);
    for (what, data) in [("table", data.clone()), ("no table", interrupted)] {
        let with = |count: usize| {
            let mut d = data.clone();
            set_counts(&mut d, count as u32, None);
            open_bytes(name, d).unwrap()
        };
        let f = with(4096 * chunk);
        assert_eq!(f.units().unwrap().unwrap().len(), 1, "{what}");
        let f = with(4096 * chunk + 1);
        let e = f.units().unwrap_err().to_string();
        assert!(e.contains("more than 4096 a byte"), "{what}: {e}");
        assert!(f.read(0..1, &f.select(&Selection::all())).is_err());
    }
    let f = open_bytes(name, data.clone()).unwrap();
    let bytes = &data[start + 8..start + 8 + chunk];
    let unit = Unit::chunk(0..4096 * chunk as u64 + 1, 0..chunk as u64);
    let e = f
        .decode(&unit, bytes, &f.select(&Selection::all()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("more than 4096 a byte"), "{e}");
}

/// IO-29: the last chunk of fixed-size chunks stores at most the chunk size.
#[test]
fn a_last_chunk_that_stores_more_than_the_chunk_size_is_refused() {
    let name = "laszip-chunk30/formats_las1.4_pdrf6.laz";
    let data = made_bytes(name);
    let units = made(name).units().unwrap().unwrap().to_vec();
    // The count follows the first point, 30 bytes.
    let count = units[3].bytes().start as usize + 30;
    assert_eq!(data[count..count + 4], 10u32.to_le_bytes());
    let mut d = data.clone();
    d[count] = 31;
    let f = open_bytes(name, d).unwrap();
    let all = f.select(&Selection::all());
    assert!(f.read(0..90, &all).is_ok());
    let e = f.read(90..100, &all).unwrap_err().to_string();
    assert!(
        e.contains("stores the count 31, and the chunk size is 30"),
        "{e}"
    );
}

/// IO-29: a chunk holds its first point raw.
#[test]
fn a_chunk_shorter_than_its_first_point_is_refused() {
    for (name, size) in [
        ("laszip-chunk30/formats_las1.2_pdrf3.laz", 34u64),
        ("laszip-chunk30/formats_las1.4_pdrf6.laz", 30),
    ] {
        let data = made_bytes(name);
        let f = made(name);
        let start = f.units().unwrap().unwrap()[0].bytes().start as usize;
        let short = &data[start..start + size as usize - 1];
        let unit = Unit::chunk(0..1, 0..size - 1);
        let e = f
            .decode(&unit, short, &f.select(&Selection::all()))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(&format!("less than its first point of {size} bytes")),
            "{e}"
        );
    }
}

/// IO-24: a file whose header counts no point, as an interrupted writer
/// leaves it, reads as empty with a warning when its chunks hold points,
/// known from its chunk table, or from the size of its point data when the
/// table cannot be used, of a file of variable-size chunks too. A read of
/// the whole file, no record, is enough for the warning.
#[test]
fn a_file_that_counts_no_point_and_holds_some_gives_a_warning() {
    let beyond = |chunks, held| WarningKind::ChunksBeyondCount {
        count: 0,
        chunks,
        held,
    };
    for (name, expected) in [
        ("laszip-chunk30/formats_las1.2_pdrf3.laz", beyond(4, 91)),
        ("laszip-chunk30/formats_las1.4_pdrf8.laz", beyond(4, 91)),
        ("laszip-variable/formats_las1.4_pdrf7.laz", beyond(1, 100)),
    ] {
        let mut data = made_bytes(name);
        let extended = (data[25] == 4).then_some(0);
        set_counts(&mut data, 0, extended);
        let f = open_bytes(name, data.clone()).unwrap();
        assert!(read_all(&f).is_empty());
        assert_eq!(kinds(&f), [expected], "{name}");
        assert!(f.units().unwrap().unwrap().is_empty());
        // Interrupted: no table.
        let table = table_offset(&data);
        let start = parts(&data).points;
        let mut interrupted = data[..table].to_vec();
        set_table_offset(&mut interrupted, start as i64);
        let f = open_bytes(name, interrupted.clone()).unwrap();
        assert!(read_all(&f).is_empty());
        let found = kinds(&f);
        let [WarningKind::PointDataUncounted { bytes, reason }] = &found[..] else {
            panic!("{name}: {found:?}")
        };
        assert_eq!(*bytes as usize, table - start - 8);
        assert!(reason.contains("interrupted"), "{reason}");
        // Interrupted before the first point: nothing to say.
        interrupted.truncate(start + 8);
        let f = open_bytes(name, interrupted).unwrap();
        assert!(read_all(&f).is_empty() && f.warnings().is_empty(), "{name}");
    }
    // Compressed without chunks.
    let name = "laszip-items/formats_las1.2_pdrf3.c1-v222.laz";
    let mut data = made_bytes(name);
    set_counts(&mut data, 0, None);
    let f = open_bytes(name, data).unwrap();
    assert!(read_all(&f).is_empty());
    assert!(matches!(
        &kinds(&f)[..],
        [WarningKind::PointDataUncounted { reason, .. }] if reason.contains("without chunks")
    ));
}

/// IO-29: a chunk table longer than the first 64 KiB read of it is read
/// whole, with one more read.
#[test]
fn a_chunk_table_longer_than_one_read() {
    let name = "laszip-variable/formats_las1.4_pdrf7.laz";
    let original = made_bytes(name);
    let start = parts(&original).points;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let entries: Vec<(u64, u64)> = (0..40_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (1 + seed % 5000, 36 + (seed >> 32) % 200)
        })
        .collect();
    let points: u64 = entries.iter().map(|e| e.0).sum();
    let bytes: u64 = entries.iter().map(|e| e.1).sum();
    // Chunks of zeros, never decoded here.
    let mut data = original[..start + 8].to_vec();
    data.resize(start + 8 + bytes as usize, 0);
    let table = data.len();
    set_table_offset(&mut data, table as i64);
    set_counts(&mut data, 0, Some(points));
    let data = with_table(&data, &entries, true);
    assert!((data.len() - table) as u64 > 64 << 10);
    for unsized_source in [false, true] {
        let f = if unsized_source {
            open_unsized(name, data.clone()).unwrap()
        } else {
            let counting = Counting::new(name, data.clone());
            let f = LasFile::open(Arc::clone(&counting) as Arc<dyn ByteSource>).unwrap();
            assert_eq!(counting.reads(), 1);
            f.units().unwrap();
            assert_eq!(counting.reads(), 3);
            f
        };
        let units = f.units().unwrap().unwrap();
        let read: Vec<(u64, u64)> = units
            .iter()
            .map(|u| (u.len(), u.bytes().end - u.bytes().start))
            .collect();
        assert_eq!(read, entries);
        assert_eq!(units.last().unwrap().bytes().end, table as u64);
        assert!(f.warnings().is_empty());
    }
}

/// `data` with one extended record after its last byte.
fn with_extended_record(mut data: Vec<u8>) -> Vec<u8> {
    let at = data.len() as u64;
    data[235..243].copy_from_slice(&at.to_le_bytes());
    data[243..247].copy_from_slice(&1u32.to_le_bytes());
    let mut record = vec![0u8; 60 + 40];
    record[2..6].copy_from_slice(b"test");
    record[20..28].copy_from_slice(&40u64.to_le_bytes());
    data.extend(record);
    data
}

/// IO-29: a source whose length is not known gives the units of its chunk
/// table; the points of a file without usable table end at the extended
/// records, else at the end of the source, without which it is refused.
#[test]
fn sources_of_unknown_length_and_the_end_of_the_points() {
    for name in [
        "laszip-chunk30/formats_las1.4_pdrf6.laz",
        "laszip-chunk30/formats_las1.4_pdrf3.laz",
    ] {
        let data = made_bytes(name);
        let expected = read_all(&made(name));
        let table = table_offset(&data);
        let f = open_unsized(name, data.clone()).unwrap();
        assert_eq!(f.units().unwrap(), made(name).units().unwrap());
        assert_eq!(read_all(&f), expected);
        assert!(f.warnings().is_empty());
        let mut interrupted = data[..table].to_vec();
        let start = parts(&data).points as i64;
        set_table_offset(&mut interrupted, start);
        let extended = with_extended_record(interrupted.clone());
        for f in [
            open_bytes(name, extended.clone()).unwrap(),
            open_unsized(name, extended).unwrap(),
        ] {
            let units = f.units().unwrap().unwrap();
            assert!(units[0].is_sequential());
            assert_eq!(units[0].bytes(), start as u64 + 8..table as u64);
            assert_eq!(read_all(&f), expected);
            assert_eq!(f.extended_records().unwrap().len(), 1);
        }
        // Neither: the end of the points is not known.
        let f = open_unsized(name, interrupted).unwrap();
        let e = f.units().unwrap_err().to_string();
        assert!(e.contains("the end of its point data is not known"), "{e}");
        // An offset of -1 needs the end of the file.
        let mut last = data.clone();
        set_table_offset(&mut last, -1);
        last.extend((table as i64).to_le_bytes());
        let f = open_unsized(name, last).unwrap();
        let e = f.units().unwrap_err().to_string();
        assert!(e.contains("length not known"), "{e}");
    }
}

/// DM-14: the error of a value that does not fit names the axis, the
/// coordinate, as the source gives it, and the scale and offset of that axis,
/// moved by whole steps or computed.
#[test]
fn the_error_of_a_coordinate_names_its_axis_and_scale() {
    let f = open("synthetic/formats/las1.2_pdrf1.las");
    let own = f.schema().coordinates();
    let cloud = read_all(&f);
    let stored = [cloud.x(), cloud.y(), cloud.z()];
    // Another scale for each axis, all of which hold the coordinates.
    let fits = [0.02, 0.03, 0.04]
        .iter()
        .zip(own)
        .map(|(&s, o)| Scaling::new(s, o.offset()).unwrap())
        .collect::<Vec<_>>();
    for axis in 0..3 {
        let (scale, offset) = (own[axis].scale(), own[axis].offset());
        for target in [
            // Whole steps away, beyond i32.
            Scaling::new(scale, offset - scale * 4_294_967_296.0).unwrap(),
            // Another scale.
            Scaling::new(scale / 1024.0, offset - 1e6).unwrap(),
        ] {
            let mut to = [fits[0], fits[1], fits[2]];
            to[axis] = target;
            let selected = f.select_scaled(&Selection::all(), to);
            match f.read(0..f.point_count(), &selected).unwrap_err() {
                Error::Coordinate {
                    axis: name,
                    coordinate,
                    scale,
                    offset,
                    ..
                } => {
                    assert_eq!(name, ["X", "Y", "Z"][axis]);
                    assert_eq!([scale, offset], [target.scale(), target.offset()]);
                    assert_eq!(coordinate, own[axis].coordinate(stored[axis][0]));
                }
                e => panic!("{e}"),
            }
        }
    }
}
