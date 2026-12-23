//! LAZ files that are cut short, seen when they are opened (IO-24, D178): the
//! files of `tests/golden/laz` cut in many places, and what is no sign of a cut.

use lasr_io::WarningKind;
use lasr_io::copc::{CopcFile, Query};
use lasr_io::las::Selection;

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

/// At places from the start of the point data to the end, every byte beside
/// those that matter: the warning says where the
/// table should be, as long as less than its first 8 bytes is left of it. The
/// points are read, or fail to be, as before, and listing the units gives no
/// second warning of the same fact. Cut later within the table, the file has
/// the warning of IO-29 once they are listed.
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
            if seen.is_some() || length == data.len() {
                assert_eq!(cut(&warnings(&f)), seen, "{what}");
            } else {
                let found = warnings(&f);
                assert!(
                    matches!(&found[..], [WarningKind::LazSequential { reason }]
                        if reason.contains("ends within its chunk table")),
                    "{what}: {found:?}"
                );
            }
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
            "a.laz: it seems to be cut short, as by a broken download: its chunk table should be \
             at byte {table}, and the file has {} bytes; reading its points may fail",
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
    assert_eq!(kinds, ["PointCountsDisagree", "LazCutShort"]);
    let table = table as u64;
    assert_eq!(cut(&found[1..]), Some((points as u64, Some(table), table)));
}

/// A COPC file is no LAZ file here: its hierarchy lies at its end, and its
/// reader refuses one that is cut, wherever.
#[test]
fn a_copc_file_that_is_cut_is_refused_by_its_reader() {
    for name in [
        "tests/data/synthetic/pdrf6/dataset.copc.laz",
        "tests/golden/copc/made/pages.copc.laz",
    ] {
        let data = std::fs::read(golden::path(name)).unwrap();
        let points = start(&data);
        let mut lengths: Vec<usize> = (points..data.len()).step_by(97).collect();
        lengths.extend([points + 7, points + 8, data.len() - 1]);
        for length in lengths {
            let what = format!("{name} cut at {length}");
            if let Ok(f) = open_bytes("a.copc.laz", data[..length].to_vec()) {
                assert_eq!(cut(&warnings(&f)), None, "{what}");
                let read = CopcFile::new(f).and_then(|f| {
                    let selected = f.las().select(&Selection::all());
                    f.nodes(&Query::default(), &selected).map(|n| n.len())
                });
                assert!(read.is_err(), "{what}: {read:?}");
            }
        }
    }
}
