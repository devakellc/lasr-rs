//! Files that are cut short, seen when they are opened (IO-24, D178): the LAZ
//! files of `tests/golden/laz` cut in many places, COPC files, files cut in their
//! extended records, and what is no sign of a cut.

use lasrust_io::WarningKind;
use lasrust_io::copc::{CopcFile, Query};
use lasrust_io::las::{MAX_EVLRS, Selection};

use super::laz_reads::{made, made_bytes, set_counts, set_table_offset, table_offset, warnings};
use super::{bytes, golden, open_bytes, open_unsized, read_all};

/// Point by point and layered, in several chunks of 30 points and, the last,
/// in one of variable size.
const FILES: [&str; 3] = [
    "laszip-chunk30/formats_las1.2_pdrf3.laz",
    "laszip-chunk30/formats_las1.4_pdrf10.laz",
    "laszip-variable/formats_las1.4_pdrf7.laz",
];

fn start(data: &[u8]) -> usize {
    u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize
}

/// The warning of a cut file, and nothing else, or none.
fn cut(found: &[WarningKind]) -> Option<(u64, Option<u64>, u64)> {
    match found {
        [] => None,
        [
            WarningKind::LazCutShort {
                points,
                table,
                length,
            },
        ] => Some((*points, *table, *length)),
        other => panic!("{other:?}"),
    }
}

/// The one warning of a file cut in its extended records, and nothing else, or
/// none: the record, its start, the length, and whether the points are held.
fn records_cut(found: &[WarningKind]) -> Option<(u32, u64, u64, bool)> {
    match found {
        [] => None,
        [
            WarningKind::RecordsCutShort {
                index,
                start,
                length,
                points_held,
                ..
            },
        ] => Some((*index, *start, *length, *points_held)),
        other => panic!("{other:?}"),
    }
}

/// At places from the start of the point data to the end, every byte beside
/// those that matter: the warning says where the table should be, as long as
/// less than its first 8 bytes is left of it. The points are read, or fail to
/// be, as before, and once the units are listed the warning of IO-29 says that
/// they are read as one.
#[test]
fn a_file_cut_anywhere() {
    for name in FILES {
        let data = made_bytes(name);
        let (points, table) = (start(&data), table_offset(&data));
        let expected = read_all(&made(name));
        let variable = name.contains("variable");
        let near = |at: usize, length: usize| length.abs_diff(at) <= 16;
        for length in
            (points..=data.len()).filter(|&n| n % 37 == 0 || near(points, n) || n + 16 >= table)
        {
            let what = format!("{name} cut at {length}");
            let f = open_bytes(name, data[..length].to_vec()).unwrap();
            let seen = (length < table + 8).then(|| {
                let table = (length >= points + 8).then_some(table as u64);
                (points as u64, table, length as u64)
            });
            assert_eq!(cut(&warnings(&f)), seen, "{what}");
            if variable && length < data.len() {
                assert!(f.units().is_err(), "{what}");
                assert_eq!(cut(&warnings(&f)), seen, "{what}");
                continue;
            }
            let read = f.read(0..f.point_count(), &f.select(&Selection::all()));
            if length >= table {
                assert_eq!(read.unwrap(), expected, "{what}");
            } else {
                assert!(read.is_err(), "{what}");
            }
            let found = warnings(&f);
            if length == data.len() {
                assert_eq!(found, [], "{what}");
                continue;
            }
            let Some((WarningKind::LazSequential { reason }, before)) = found.split_last() else {
                // Too little is left for a unit.
                assert!(f.units().is_err(), "{what}: {found:?}");
                assert_eq!(cut(&found), seen, "{what}");
                continue;
            };
            assert_eq!(cut(before), seen, "{what}");
            assert_eq!(
                reason.contains("ends within its chunk table"),
                seen.is_none(),
                "{what}: {reason}"
            );
        }
        // Before the point data, the file is refused as before.
        let refused = open_bytes(name, data[..points - 1].to_vec()).unwrap_err();
        assert!(refused.to_string().contains("beyond the end"), "{refused}");
    }
}

/// The first chunk of a file cut in its points is read all the same.
#[test]
fn what_is_left_is_read() {
    let data = made_bytes(FILES[0]);
    let f = open_bytes("a.laz", data[..table_offset(&data) - 1].to_vec()).unwrap();
    let all = f.select(&Selection::all());
    let whole = made(FILES[0]);
    let first = whole.read(0..30, &whole.select(&Selection::all())).unwrap();
    assert_eq!(f.read(0..30, &all).unwrap(), first);
    assert!(f.read(0..f.point_count(), &all).is_err());
}

#[test]
fn the_text_says_what_was_seen() {
    let data = made_bytes(FILES[0]);
    let (points, table) = (start(&data), table_offset(&data));
    let text = |length: usize| {
        let f = open_bytes("a.laz", data[..length].to_vec()).unwrap();
        f.warnings()[0].to_string()
    };
    assert_eq!(
        text(table - 1),
        format!(
            "a.laz: it seems to be cut short, as by a broken download, or the offset of its chunk \
             table is damaged: the table should be at byte {table}, and the file has {} bytes; \
             reading its points may fail",
            table - 1
        )
    );
    assert_eq!(
        text(points + 7),
        format!(
            "a.laz: it seems to be cut short, as by a broken download: its point data start at \
             byte {points} with the 8 bytes that say where its chunk table is, and the file has \
             {} bytes; reading its points may fail",
            points + 7
        )
    );
}

/// A table right behind the 8 bytes that give its offset is the first that a cut
/// can take; one byte before, the offset points into them.
#[test]
fn a_table_right_behind_its_offset() {
    let data = made_bytes(FILES[0]);
    let points = start(&data);
    let with = |offset: usize, length: usize| {
        let mut d = data[..length].to_vec();
        set_table_offset(&mut d, offset as i64);
        cut(&warnings(&open_bytes("a.laz", d).unwrap()))
    };
    let at = points + 8;
    for length in [at, at + 7] {
        let seen = Some((points as u64, Some(at as u64), length as u64));
        assert_eq!(with(at, length), seen);
        assert_eq!(with(at - 1, length), None);
    }
    assert_eq!(with(at, at + 8), None);
}

/// What opening a file does not show, or what no cut makes, gives no warning.
#[test]
fn what_is_no_sign_of_a_cut() {
    let data = made_bytes(FILES[0]);
    let (points, table) = (start(&data), table_offset(&data));
    let none = |what: &str, data: Vec<u8>| {
        let f = open_bytes("a.laz", data).unwrap();
        assert_eq!(cut(&warnings(&f)), None, "{what}");
    };
    // An interrupted compressor, an offset at the end of the file, and ones
    // that point before the chunks.
    for offset in [points as i64, -1, 0, -2, i64::MIN, points as i64 + 7] {
        let mut d = data[..table].to_vec();
        set_table_offset(&mut d, offset);
        none(&format!("an offset of {offset}"), d);
    }
    // Also when the file ends right behind it.
    let mut d = data[..points + 9].to_vec();
    set_table_offset(&mut d, points as i64 + 7);
    none("within the offset", d);
    // Without points, and compressed without chunks.
    let mut d = data[..table].to_vec();
    set_counts(&mut d, 0, None);
    none("no points", d);
    let pointwise = "laszip-chunk30/formats_las1.2_pdrf3.laz";
    let mut d = made_bytes(pointwise);
    let record = d.windows(14).position(|w| w == b"laszip encoded").unwrap() - 2 + 54;
    d[record..record + 2].copy_from_slice(&1u16.to_le_bytes());
    d.truncate(table);
    if let Ok(f) = open_bytes("a.laz", d) {
        assert_eq!(cut(&warnings(&f)), None, "no chunks");
    } else {
        panic!("a file compressed without chunks is refused");
    }
    // The length of the file is not known.
    let f = open_unsized("a.laz", data[..table].to_vec()).unwrap();
    assert_eq!(cut(&warnings(&f)), None);

    // Records that put the point data beyond the first read: the offset of the
    // table is not known, unless the file ends before it.
    let extra = 70_000u32;
    let mut far = data[..points].to_vec();
    far[96..100].copy_from_slice(&(points as u32 + extra).to_le_bytes());
    far.resize(points + extra as usize, 0);
    far.extend(&data[points..table]);
    let far_table = (table as u64) + u64::from(extra);
    set_table_offset(&mut far, far_table as i64);
    let f = open_bytes("a.laz", far.clone()).unwrap();
    assert_eq!(cut(&warnings(&f)), None);
    let start = points as u64 + u64::from(extra);
    let f = open_bytes("a.laz", far[..start as usize + 7].to_vec()).unwrap();
    assert_eq!(cut(&warnings(&f)), Some((start, None, start + 7)));
}

/// Of a file whose two counts disagree the units are listed when it is opened.
#[test]
fn a_file_whose_table_is_read_at_once_is_told_once() {
    let mut data = bytes("synthetic/defects/counts_legacy_smaller.laz");
    let (points, table) = (start(&data), table_offset(&data));
    data.truncate(table);
    let f = open_bytes("a.laz", data).unwrap();
    f.units().unwrap();
    let found = warnings(&f);
    let kinds: Vec<_> = found.iter().map(WarningKind::name).collect();
    assert_eq!(
        kinds,
        ["PointCountsDisagree", "LazCutShort", "LazSequential"]
    );
    let table = table as u64;
    assert_eq!(cut(&found[1..2]), Some((points as u64, Some(table), table)));
}

/// A COPC file that is cut is told as any LAZ file is, wherever it is cut: its
/// hierarchy lies at its end. The error of its reader comes as before, but when
/// only the offset of the chunk table is wrong, which that reader does not need.
#[test]
fn a_copc_file_that_is_cut_is_told_and_refused_by_its_reader() {
    for name in [
        "tests/data/synthetic/pdrf6/dataset.copc.laz",
        "tests/golden/copc/made/pages.copc.laz",
    ] {
        let data = std::fs::read(golden::path(name)).unwrap();
        let (points, table) = (start(&data), table_offset(&data));
        let evlrs = u64::from_le_bytes(data[235..243].try_into().unwrap());
        let mut lengths: Vec<usize> = (points..data.len()).step_by(97).collect();
        lengths.extend([points + 7, points + 8, table + 7, table + 8]);
        lengths.extend([evlrs as usize, evlrs as usize + 59, data.len() - 1]);
        for length in lengths {
            let what = format!("{name} cut at {length}");
            let f = open_bytes("a.copc.laz", data[..length].to_vec()).unwrap();
            let found = warnings(&f);
            if length < table + 8 {
                let table = (length >= points + 8).then_some(table as u64);
                let seen = Some((points as u64, table, length as u64));
                assert_eq!(cut(&found), seen, "{what}");
            } else {
                let seen = Some((0, evlrs, length as u64, false));
                assert_eq!(records_cut(&found), seen, "{what}");
            }
            let read = CopcFile::new(f).and_then(|f| {
                let selected = f.las().select(&Selection::all());
                f.nodes(&Query::default(), &selected).map(|n| n.len())
            });
            assert!(read.is_err(), "{what}: {read:?}");
        }
        let mut wrong = data.clone();
        set_table_offset(&mut wrong, 1 << 40);
        let seen = Some((points as u64, Some(1 << 40), data.len() as u64));
        let f = open_bytes("a.copc.laz", wrong).unwrap();
        assert_eq!(cut(&warnings(&f)), seen);
        let count = f.point_count();
        let file = CopcFile::new(f).unwrap();
        let selected = file.las().select(&Selection::all());
        let nodes = file.nodes(&Query::default(), &selected).unwrap();
        let mut points = 0;
        for node in &nodes {
            points += file.read(node, &selected).unwrap().len() as u64;
        }
        assert_eq!(points, count);
        let f = open_bytes("a.copc.laz", data).unwrap();
        assert_eq!(warnings(&f), []);
    }
}

/// A file with extended records of these payloads at its end, and where each of
/// them starts.
fn with_records(name: &str, payloads: &[usize]) -> (Vec<u8>, Vec<usize>) {
    let mut data = bytes(name);
    let mut starts = Vec::new();
    let end = data.len() as u64;
    data[235..243].copy_from_slice(&end.to_le_bytes());
    data[243..247].copy_from_slice(&(payloads.len() as u32).to_le_bytes());
    for (i, &payload) in payloads.iter().enumerate() {
        starts.push(data.len());
        let mut header = [0; 60];
        header[2..6].copy_from_slice(b"mine");
        header[18..20].copy_from_slice(&(i as u16).to_le_bytes());
        header[20..28].copy_from_slice(&(payload as u64).to_le_bytes());
        data.extend(header);
        data.resize(data.len() + payload, 7);
    }
    (data, starts)
}

/// Cut in or before its extended records, a file has all its points and says
/// which record is the first that is not whole, exactly where listing them
/// fails: compressed or not, and also when it was not read whole, as far as
/// the bytes at hand show it.
#[test]
fn a_file_cut_in_its_extended_records() {
    for (name, whole) in [
        ("synthetic/pdrf6/dataset.laz", true),
        ("synthetic/pdrf6/dataset.las", false),
    ] {
        let (data, starts) = with_records(name, &[40, 0, 25]);
        let expected = read_all(&open_bytes(name, bytes(name)).unwrap());
        for length in starts[0]..=data.len() {
            let what = format!("{name} cut at {length}");
            let f = open_bytes(name, data[..length].to_vec()).unwrap();
            let next = |i: usize| starts.get(i + 1).copied().unwrap_or(data.len());
            // Of the longer file only the start of the first record is known.
            let first = (0..3).find(|&i| length < next(i));
            let shown = first.filter(|_| whole || length < starts[0] + 60);
            let seen = shown.map(|i| (i as u32, starts[i] as u64, length as u64, true));
            assert_eq!(records_cut(&warnings(&f)), seen, "{what}");
            assert_eq!(f.extended_records().is_err(), first.is_some(), "{what}");
            assert_eq!(read_all(&f), expected, "{what}");
            assert_eq!(records_cut(&warnings(&f)), seen, "{what}");
        }
    }
}

/// A cut in the payload of a record is told by the header of the record, however
/// far the payload goes; of one whose header lies beyond the first 64 KiB nothing
/// is said, but by the error of listing the records.
#[test]
fn a_file_cut_far_within_an_extended_record() {
    const READ: usize = 64 << 10;
    let name = "synthetic/pdrf6/dataset.laz";
    let expected = read_all(&open_bytes(name, bytes(name)).unwrap());
    // Which record is cut, in its payload, and whether that is told.
    for (payloads, record, told) in [
        (&[300_000][..], 0, true),
        (&[40, 300_000], 1, true),
        (&[70_000, 300_000], 1, false),
    ] {
        let (data, starts) = with_records(name, payloads);
        let start = starts[record];
        assert_eq!(start + 60 <= READ, told);
        for length in [start + 60, start + 200_000, data.len() - 1] {
            let what = format!("{payloads:?} cut at {length}");
            let f = open_bytes(name, data[..length].to_vec()).unwrap();
            let seen = told.then_some((record as u32, start as u64, length as u64, true));
            assert_eq!(records_cut(&warnings(&f)), seen, "{what}");
            assert_eq!(read_all(&f), expected, "{what}");
            assert_eq!(records_cut(&warnings(&f)), seen, "{what}");
            let error = f.extended_records().unwrap_err().to_string();
            assert!(
                error.contains(&format!("record {record} ")),
                "{what}: {error}"
            );
        }
    }
}

/// The records beyond the first [`MAX_EVLRS`] are not looked at: a file cut in
/// one of them has the warning that they are not listed, and no other.
#[test]
fn a_file_cut_in_a_record_that_is_not_listed() {
    let count = MAX_EVLRS as usize + 2;
    let (mut data, starts) = with_records("synthetic/formats/las1.4_pdrf6.las", &vec![0; count]);
    data.truncate(starts[count - 1]);
    let f = open_bytes("a.las", data).unwrap();
    let expected = WarningKind::RecordsNotListed {
        declared: MAX_EVLRS + 2,
        listed: MAX_EVLRS,
    };
    for _ in 0..2 {
        assert_eq!(warnings(&f), std::slice::from_ref(&expected));
        assert_eq!(f.extended_records().unwrap().len(), MAX_EVLRS as usize);
    }
}

/// A cut in the points takes the extended records with it: one warning. Without
/// points it is that of the records; and none when the length is not known, or
/// the records are as they should be.
#[test]
fn one_warning_of_a_file_cut_before_its_records() {
    let name = "synthetic/pdrf6/dataset.laz";
    let (data, starts) = with_records(name, &[40]);
    let (points, table) = (start(&data), table_offset(&data));
    let open = |data: &[u8]| warnings(&open_bytes("a.laz", data.to_vec()).unwrap());
    for length in [points + 7, points + 8, table, table + 7] {
        let at = (length >= points + 8).then_some(table as u64);
        let seen = Some((points as u64, at, length as u64));
        assert_eq!(cut(&open(&data[..length])), seen);
    }
    // Within the table: the points are there, in chunks of a fixed size.
    let seen = |length: usize, held| Some((0, starts[0] as u64, length as u64, held));
    assert_eq!(
        records_cut(&open(&data[..table + 8])),
        seen(table + 8, true)
    );
    let mut empty = data[..table].to_vec();
    set_counts(&mut empty, 0, Some(0));
    assert_eq!(records_cut(&open(&empty)), seen(table, true));
    // The offset of the table says nothing of the points.
    let mut interrupted = data[..starts[0]].to_vec();
    set_table_offset(&mut interrupted, points as i64);
    assert_eq!(records_cut(&open(&interrupted)), seen(starts[0], false));
    let f = open_unsized("a.laz", data[..starts[0]].to_vec()).unwrap();
    assert_eq!(warnings(&f), []);
    assert_eq!(open(&data), []);
}

/// Chunks of variable size need their table whole, which it is when the records
/// behind it start in the file.
#[test]
fn chunks_of_variable_size_cut_behind_their_table() {
    let mut data = made_bytes(FILES[2]);
    let (table, end) = (table_offset(&data), data.len());
    data[235..243].copy_from_slice(&(end as u64).to_le_bytes());
    data[243..247].copy_from_slice(&1u32.to_le_bytes());
    data.extend([0; 60]);
    for (length, held) in [
        (end + 59, true),
        (end, true),
        (end - 1, false),
        (table + 8, false),
    ] {
        let f = open_bytes("a.laz", data[..length].to_vec()).unwrap();
        let seen = Some((0, end as u64, length as u64, held));
        assert_eq!(records_cut(&warnings(&f)), seen);
        assert_eq!(f.units().is_ok(), held);
    }
}

#[test]
fn the_text_says_which_record_is_missing() {
    let (data, starts) = with_records("synthetic/pdrf6/dataset.laz", &[40, 9]);
    let told = |data: &[u8]| {
        let f = open_bytes("a.laz", data.to_vec()).unwrap();
        f.warnings()[0].to_string()
    };
    let length = starts[1] + 3;
    let expected = |last: &str| {
        format!(
            "a.laz: it seems to be cut short, as by a broken download, or what says where its \
             extended records are is damaged: the header counts 2 of them, record 1 should start \
             at byte {}, and the file has {length} bytes; its extended records cannot be read{last}",
            starts[1]
        )
    };
    let mut cut = data[..length].to_vec();
    assert_eq!(told(&cut), expected(", its points can"));
    let points = start(&data) as i64;
    set_table_offset(&mut cut, points);
    assert_eq!(told(&cut), expected(", and reading its points may fail"));
}
