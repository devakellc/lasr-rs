//! Hostile input, in bounded time: "a file that cannot be read safely is an
//! error, never a crash" (IO-24). Files truncated at every offset, every
//! field of the header overwritten with extremes, lengths, offsets and
//! counts that lie, and a deterministic loop of mutations. Each file goes
//! through everything a caller does with it: open, list the extended
//! records, the CRS, the header fields for a writer, the warnings, and read
//! its points.
//!
//! The mutations, and every LAS and LAZ fixture as it is, go through the
//! bodies of the fuzz targets `las_open` and `las_read` (`fuzz/src/las.rs`,
//! QR-8), which the nightly job runs under libFuzzer: the same code, on
//! stable and on the three platforms, with the checks of those bodies.

use lasrust_io::las::Selection;
use lasrust_io::{Error, WarningKind};

use super::budget::unmetered;
use super::{bytes, fuzz_las, fuzz_laz, open_bytes};

/// Everything a caller does with a file. Returns the error of `open`, if
/// any. A read of the points a header counts allocates no more than the
/// file holds: `open` checked the count against the file.
fn exercise(name: &str, data: Vec<u8>) -> Result<(), Error> {
    let file = open_bytes(name, data)?;
    let _ = file.crs();
    let _ = file.extended_records();
    let _ = file.cloud_header();
    let _ = file.warnings();
    let n = file.point_count();
    if let Ok(cloud) = file.read(0..n, &file.select(&Selection::all())) {
        assert_eq!(cloud.len() as u64, n);
    }
    let _ = file.read(
        n / 2..n,
        &file.select(&Selection::of(["Intensity", "Withheld", "gpstime"])),
    );
    Ok(())
}

/// Fixtures of every kind of record: LAS 1.0, 1.2 and 1.4, formats 1, 6
/// and 10, extra bytes of every type, GeoTIFF keys, WKT records ordinary
/// and extended.
const FILES: [&str; 8] = [
    "lasr/Example.las",
    "lasr/extra_byte.las",
    "lasr/malformed_extrabytes.las",
    "synthetic/formats/las1.4_pdrf10.las",
    "synthetic/extrabytes/all_types.las",
    "synthetic/crs/wkt_evlr_and_geotiff.las",
    "synthetic/crs/geotiff_projected_vertical.las",
    "synthetic/defects/vlr_count_too_large.las",
];

#[test]
fn truncated_at_every_offset() {
    for file in FILES {
        let data = bytes(file);
        let mut opened = 0;
        for end in 0..data.len() {
            if exercise(file, data[..end].to_vec()).is_ok() {
                opened += 1;
            }
        }
        // A file cut within its header or its records is refused; one cut
        // within its points too, its count being larger than what it holds;
        // one cut within its extended records opens, and lists them with an
        // error.
        assert!(exercise(file, data.clone()).is_ok(), "{file}");
        let evlrs = file.contains("evlr");
        assert!(opened == 0 || evlrs, "{file}: {opened} truncations opened");
    }
}

/// The fields of a LAS 1.4 header: offset and size.
const FIELDS: [(usize, usize); 33] = [
    (0, 4),
    (4, 2),
    (6, 2),
    (8, 16),
    (24, 1),
    (25, 1),
    (26, 32),
    (58, 32),
    (90, 2),
    (92, 2),
    (94, 2),
    (96, 4),
    (100, 4),
    (104, 1),
    (105, 2),
    (107, 4),
    (111, 20),
    (131, 8),
    (139, 8),
    (147, 8),
    (155, 8),
    (163, 8),
    (171, 8),
    (179, 8),
    (187, 8),
    (195, 8),
    (203, 8),
    (211, 8),
    (219, 8),
    (227, 8),
    (235, 8),
    (243, 4),
    (247, 8),
];

/// Extreme values of a field of `size` bytes, little-endian.
fn extremes(size: usize) -> Vec<Vec<u8>> {
    let mut out = vec![vec![0u8; size], vec![0xFF; size]];
    let mut min = vec![0u8; size];
    min[size - 1] = 0x80;
    out.push(min);
    let mut max = vec![0xFF; size];
    max[size - 1] = 0x7F;
    out.push(max);
    out.push(
        (0..size)
            .map(|i| (i as u8).wrapping_mul(37) ^ 0x5A)
            .collect(),
    );
    if size == 8 {
        for v in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -0.0,
            f64::MIN_POSITIVE / 2.0,
            1e308,
            1e-300,
        ] {
            out.push(v.to_le_bytes().to_vec());
        }
        out.push((1u64 << 60).to_le_bytes().to_vec());
    }
    if size == 4 {
        out.push(1u32.to_le_bytes().to_vec());
    }
    out
}

#[test]
fn every_header_field_overwritten_with_extremes() {
    for file in [
        "synthetic/crs/wkt_evlr_and_geotiff.las",
        "synthetic/formats/las1.4_pdrf10.las",
        "synthetic/extrabytes/all_types.las",
        "lasr/extra_byte.las",
    ] {
        let data = bytes(file);
        let header_size = usize::from(u16::from_le_bytes([data[94], data[95]]));
        for (offset, size) in FIELDS {
            if offset + size > header_size {
                continue;
            }
            for value in extremes(size) {
                let mut d = data.clone();
                d[offset..offset + size].copy_from_slice(&value);
                let _ = exercise(file, d);
            }
        }
    }
}

fn set(data: &mut [u8], offset: usize, value: &[u8]) {
    data[offset..offset + value.len()].copy_from_slice(value);
}

/// Lengths, offsets and counts that lie, with what IO-24 makes of them.
#[test]
fn lengths_offsets_and_counts_that_lie() {
    let las12 = bytes("synthetic/formats/las1.2_pdrf1.las");
    let las14 = bytes("synthetic/crs/wkt_evlr_and_geotiff.las");
    let error = |name: &str, data: Vec<u8>, expected: &str| {
        let message = match open_bytes(name, data) {
            Ok(_) => panic!("{name} opened"),
            Err(e) => e.to_string(),
        };
        assert!(message.contains(expected), "{name}: {message}");
    };
    // A header that claims 2^32 − 1 or 2^60 points allocates nothing: the
    // count is compared with the file before anything is read.
    let mut d = las12.clone();
    set(&mut d, 107, &u32::MAX.to_le_bytes());
    error(
        "legacy.las",
        d,
        "the header counts 4294967295 point records",
    );
    let mut d = las14.clone();
    set(&mut d, 107, &0u32.to_le_bytes());
    set(&mut d, 247, &(1u64 << 60).to_le_bytes());
    error(
        "count64.las",
        d,
        "the header counts 1152921504606846976 point records",
    );
    // 2^32 − 1 variable-length records: those that fit are read.
    let mut d = las12.clone();
    set(&mut d, 100, &u32::MAX.to_le_bytes());
    let f = open_bytes("vlrs.las", d).unwrap();
    assert_eq!(
        f.warnings()[0].kind,
        WarningKind::MissingRecords {
            declared: u32::MAX,
            present: 0
        }
    );
    // A record that runs past the start of the points is cut there.
    let mut d = las14.clone();
    let first = usize::from(u16::from_le_bytes([d[94], d[95]]));
    set(&mut d, first + 20, &u16::MAX.to_le_bytes());
    let f = open_bytes("record.las", d).unwrap();
    assert!(
        f.warnings()
            .iter()
            .any(|w| matches!(w.kind, WarningKind::RecordCut { index: 0, .. })),
        "{:?}",
        f.warnings()
    );
    // Extended records that start beyond the file, or that would be
    // 2^32 − 1, or whose payload runs past its end: errors when they are
    // listed, which the CRS does here.
    let start = u64::from_le_bytes(las14[235..243].try_into().unwrap());
    for (name, offset, value, expected) in [
        (
            "evlr_start.las",
            235,
            u64::MAX.to_le_bytes().to_vec(),
            "record 0 would start at byte 18446744073709551615",
        ),
        (
            "evlr_count.las",
            243,
            u32::MAX.to_le_bytes().to_vec(),
            "the header counts 4294967295 extended records; record 1",
        ),
        (
            "evlr_length.las",
            start as usize + 20,
            u64::MAX.to_le_bytes().to_vec(),
            "extended record 0 holds 18446744073709551615 bytes, which run past the end",
        ),
    ] {
        let mut d = las14.clone();
        set(&mut d, offset, &value);
        let f = open_bytes(name, d).unwrap();
        let message = f.crs().unwrap_err().to_string();
        assert!(message.contains(expected), "{name}: {message}");
        assert!(f.extended_records().is_err());
        // The points do not depend on them.
        assert_eq!(
            f.read(0..50, &f.select(&Selection::all())).unwrap().len(),
            50
        );
    }
    // An offset to the point data inside the header, or beyond the file.
    let mut d = las12.clone();
    set(&mut d, 96, &100u32.to_le_bytes());
    error("inside.las", d, "less than the header size");
}

/// A deterministic loop of mutations over the fixtures, through the bodies
/// of the fuzz targets: bytes of the header and the records set at random,
/// most in the first kilobyte, some anywhere.
#[test]
fn deterministic_mutations() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut opened = 0;
    let mut total = 0;
    for file in FILES {
        let data = bytes(file);
        for _ in 0..2_000 {
            let mut d = data.clone();
            let changes = 1 + next() % 6;
            for _ in 0..changes {
                let r = next();
                let at = if r % 4 == 0 {
                    (r >> 8) as usize % d.len()
                } else {
                    (r >> 8) as usize % d.len().min(1024)
                };
                d[at] = match (r >> 40) % 4 {
                    0 => 0,
                    1 => 0xFF,
                    2 => d[at] ^ (1 << ((r >> 48) % 8)),
                    _ => (r >> 52) as u8,
                };
            }
            if fuzz_las::open(&d, unmetered) {
                opened += 1;
            }
            fuzz_las::read(&d, unmetered);
            total += 1;
        }
    }
    // Most mutations leave a readable file; some do not.
    assert!(opened > total / 4 && opened < total, "{opened} of {total}");
}

/// The fixtures that IO-22 and IO-24 refuse, under `tests/data`, and the
/// two seeds that IO-29 refuses.
const REFUSED: [&str; 6] = [
    "laz_extra_60000.laz",
    "laz_items_65535.laz",
    "synthetic/defects/count_larger_than_file.las",
    "synthetic/defects/truncated_last_record.las",
    "synthetic/las15/pdrf6.las",
    "synthetic/las15/pdrf6.laz",
];

/// Every LAS and LAZ file of `tests/data` and `fuzz/seeds`, as it is, through
/// the bodies of the fuzz targets, whose seeds most are: each opens but those
/// that IO-22, IO-24 and IO-29 refuse, and the points of each that opens
/// read, by the body of its kind of file. The three COPC files among the
/// seeds have no chunk table, which the reader of their hierarchy does not
/// need: `tests/copc` reads them.
#[test]
fn fixtures_through_the_fuzz_targets() {
    let root = super::golden::path("tests/data");
    let made = super::golden::path("fuzz/seeds");
    let mut files = Vec::new();
    let mut dirs = vec![root.clone(), made.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "las" || e == "laz") {
                files.push(path);
            }
        }
    }
    let all = files.len();
    files.retain(|p| !(p.starts_with(&made) && p.to_string_lossy().contains("copc_")));
    assert_eq!(files.len(), all - 3);
    files.sort();
    let mut refused = Vec::new();
    for path in &files {
        let name = path
            .strip_prefix(&root)
            .or_else(|_| path.strip_prefix(&made))
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let data = std::fs::read(path).unwrap();
        let opened = fuzz_las::open(&data, unmetered);
        let read = [
            fuzz_las::read(&data, unmetered),
            fuzz_laz::read(&data, unmetered),
        ];
        if !opened {
            refused.push(name.clone());
        }
        let uncompressed = name.ends_with(".las");
        assert_eq!(
            read,
            [opened && uncompressed, opened && !uncompressed],
            "{name}"
        );
    }
    assert!(files.len() >= 90, "{} files", files.len());
    assert_eq!(refused, REFUSED);
}

/// Descriptors that the records do not hold, in their thousands: what a
/// read allocates stays bounded by what the file holds (at most
/// `MAX_ZERO_ATTRIBUTES` attributes read as 0), opening and reading are
/// linear in the number of descriptors, and the warnings are bounded.
#[test]
fn many_descriptors_the_records_do_not_hold() {
    use lasrust_io::las::{MAX_DESCRIPTORS, MAX_ZERO_ATTRIBUTES};
    // LAS 1.2, format 0, no extra byte; 40 records of 341 descriptors of
    // f64, all unbacked, and 1,000 points.
    let src = bytes("synthetic/formats/las1.2_pdrf0.las");
    let mut data = src[..227].to_vec();
    let mut n = 0;
    for r in 0..40 {
        let mut payload = Vec::new();
        for i in 0..341 {
            let mut d = [0u8; 192];
            d[2] = 10;
            let name = format!("r{r}d{i}");
            d[4..4 + name.len()].copy_from_slice(name.as_bytes());
            payload.extend(d);
        }
        data.extend(0u16.to_le_bytes());
        data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
        data.extend(4u16.to_le_bytes());
        data.extend((payload.len() as u16).to_le_bytes());
        data.extend([0u8; 32]);
        data.extend(payload);
        n += 1;
    }
    let at = data.len() as u32;
    data[96..100].copy_from_slice(&at.to_le_bytes());
    data[100..104].copy_from_slice(&(n as u32).to_le_bytes());
    data[107..111].copy_from_slice(&1_000u32.to_le_bytes());
    for i in 0..1_000 {
        let p = 227 + 20 * (i % 100);
        data.extend(&src[p..p + 20]);
    }
    let f = open_bytes("unbacked.las", data).unwrap();
    let canonical = 10;
    assert_eq!(
        f.schema().attributes().len(),
        canonical + MAX_ZERO_ATTRIBUTES
    );
    let warnings = f.warnings();
    // The others were not read (D166).
    let [w, not_read] = &warnings[..] else {
        panic!("{warnings:?}")
    };
    assert_eq!(
        not_read.kind,
        WarningKind::ExtraBytesNotRead {
            count: 40 * 341,
            carried_as: None
        }
    );
    let WarningKind::ExtraBytesUnbacked {
        zero,
        dropped,
        dropped_count,
        ..
    } = &w.kind
    else {
        panic!("{w:?}")
    };
    assert_eq!(zero.len(), MAX_ZERO_ATTRIBUTES);
    assert_eq!(dropped.len(), 8);
    assert_eq!(
        *dropped_count,
        (MAX_DESCRIPTORS - MAX_ZERO_ATTRIBUTES) as u64
    );
    let cloud = f.read(0..1_000, &f.select(&Selection::all())).unwrap();
    assert_eq!(cloud.columns().len(), canonical + MAX_ZERO_ATTRIBUTES);
    // Descriptors that are held, one byte each, in the tens of thousands: one
    // column for each that is read and one for the bytes of the others, and
    // the warnings of their taken names bounded.
    let mut data = src[..227].to_vec();
    let mut payload = Vec::new();
    for _ in 0..20_000 {
        let mut d = [0u8; 192];
        d[2] = 1;
        d[4..8].copy_from_slice(b"same");
        payload.extend(d);
    }
    for chunk in payload.chunks(65_472) {
        data.extend(0u16.to_le_bytes());
        data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
        data.extend(4u16.to_le_bytes());
        data.extend((chunk.len() as u16).to_le_bytes());
        data.extend([0u8; 32]);
        data.extend(chunk);
    }
    let records = payload.len().div_ceil(65_472) as u32;
    let at = data.len() as u32;
    data[96..100].copy_from_slice(&at.to_le_bytes());
    data[100..104].copy_from_slice(&records.to_le_bytes());
    data[105..107].copy_from_slice(&(20u16 + 20_000).to_le_bytes());
    data[107..111].copy_from_slice(&10u32.to_le_bytes());
    for i in 0..10 {
        data.extend(&src[227 + 20 * i..227 + 20 * (i + 1)]);
        data.extend(vec![i as u8; 20_000]);
    }
    let f = open_bytes("held.las", data).unwrap();
    assert_eq!(
        f.schema().attributes().len(),
        canonical + MAX_DESCRIPTORS + 1
    );
    let warnings = f.warnings();
    assert_eq!(warnings.len(), lasrust_io::MAX_WARNINGS_PER_KIND + 2);
    assert_eq!(
        warnings.last().unwrap().kind,
        WarningKind::Omitted {
            kind: "ExtraBytesRenamed",
            count: MAX_DESCRIPTORS as u64 - 1 - lasrust_io::MAX_WARNINGS_PER_KIND as u64
        }
    );
    let selected = f.select(&Selection::all());
    for _ in 0..3 {
        let cloud = f.read(0..10, &selected).unwrap();
        assert_eq!(cloud.columns().len(), canonical + MAX_DESCRIPTORS + 1);
    }
}
