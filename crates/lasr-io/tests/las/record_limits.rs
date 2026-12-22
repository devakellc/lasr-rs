//! The most that is read of the records of a file, whatever its header or a
//! server claims (EN-42, OQ-92): files that tell the truth just below and just
//! above each limit, and headers and servers that lie. From the local test
//! server, whose requests say what was asked for.

use std::ops::Range;

use lasr_core::crs::CrsSource;
use lasr_core::record::Payload;
use lasr_io::las::{LasFile, MAX_EVLR_BYTES, MAX_EVLRS, MAX_VLR_BYTES};
use lasr_io::{ByteSources, Environment, Error, HttpSettings, Location, WarningKind};

use super::test_server::{Fault, TestServer};
use super::{bytes, open_bytes};

/// LAS 1.4, GeoTIFF keys of EPSG:32617 in a variable-length record and a WKT
/// of EPSG:26917 in an extended one, 50 points.
const BOTH: &str = "synthetic/crs/wkt_evlr_and_geotiff.las";

fn field<const N: usize>(data: &[u8], at: usize) -> [u8; N] {
    data[at..at + N].try_into().unwrap()
}

fn set(data: &mut [u8], at: usize, value: &[u8]) {
    data[at..at + value.len()].copy_from_slice(value);
}

/// `data` served, opened with `faults`, and the ranges asked for.
fn remote(data: Vec<u8>, faults: Vec<Fault>) -> (TestServer, Result<LasFile, Error>) {
    let server = TestServer::start();
    server.put("/a.las", data);
    server.faults("/a.las", faults);
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let location = Location::parse(&server.url("/a.las")).unwrap();
    let file = sources.open(&location).and_then(LasFile::open);
    (server, file)
}

/// The ranges asked of a server, the ends exclusive.
fn asked(server: &TestServer) -> Vec<Range<u64>> {
    let seen = server.seen();
    let ranges = seen.iter().map(|s| {
        let range = s.header("range").unwrap().strip_prefix("bytes=").unwrap();
        let (first, last) = range.split_once('-').unwrap();
        first.parse().unwrap()..last.parse::<u64>().unwrap() + 1
    });
    ranges.collect()
}

/// `las1.2_pdrf1.las` with variable-length records that end at byte `end`,
/// all but the last as long as they can be, and `gap` bytes before its points.
fn records_to(end: u64, gap: usize) -> Vec<u8> {
    let source = bytes("synthetic/formats/las1.2_pdrf1.las");
    let points = u32::from_le_bytes(field(&source, 96)) as usize;
    let mut data = source[..227].to_vec();
    let mut count = 0u32;
    while (data.len() as u64) < end {
        let left = end as usize - data.len() - 54;
        // The last two share what is left, so that a header always fits.
        let length = if left > 65_535 {
            left.min(131_000) / 2
        } else {
            left
        };
        let length = if left > 200_000 { 65_535 } else { length };
        let mut head = [0u8; 54];
        head[2..6].copy_from_slice(b"test");
        head[20..22].copy_from_slice(&(length as u16).to_le_bytes());
        data.extend(head);
        data.resize(data.len() + length, 7);
        count += 1;
    }
    assert_eq!(data.len() as u64, end);
    data.resize(data.len() + gap, 0);
    let at = data.len() as u32;
    set(&mut data, 96, &at.to_le_bytes());
    set(&mut data, 100, &count.to_le_bytes());
    data.extend(&source[points..]);
    data
}

/// Records that end at the limit are read, and one byte beyond it is an error
/// that says so, before more than the limit is asked for.
#[test]
fn variable_length_records_up_to_the_limit() {
    let (server, file) = remote(records_to(MAX_VLR_BYTES, 0), vec![]);
    let file = file.unwrap();
    let held: u64 = file.records().iter().map(|r| 54 + r.payload.len()).sum();
    assert_eq!(held, MAX_VLR_BYTES - 227);
    assert_eq!(asked(&server), [0..65_536, 65_536..MAX_VLR_BYTES]);

    let over = records_to(MAX_VLR_BYTES + 1, 0);
    let (server, file) = remote(over.clone(), vec![]);
    for error in [file.unwrap_err(), open_bytes("a.las", over).unwrap_err()] {
        let shown = error.to_string();
        assert!(shown.contains("a.las: at byte 100"), "{shown}");
        assert!(
            shown.contains("do not end in the first 16777216 bytes"),
            "{shown}"
        );
    }
    assert_eq!(asked(&server), [0..65_536, 65_536..MAX_VLR_BYTES]);
}

/// What lies between the last record counted and the points is not read, be it
/// longer than the limit.
#[test]
fn the_gap_before_the_points_is_not_read() {
    let gap = MAX_VLR_BYTES as usize + 1_000;
    let (server, file) = remote(records_to(1_000, gap), vec![]);
    let file = file.unwrap();
    assert_eq!((file.records().len(), file.point_count()), (1, 100));
    assert_eq!(asked(&server), vec![0..65_536; 1]);
}

/// A server that gives the object 2^50 bytes, and a header that puts the
/// points at 4 GiB behind 2^32 - 1 records.
#[test]
fn an_offset_to_the_points_that_lies() {
    let mut data = bytes("synthetic/formats/las1.2_pdrf1.las");
    data.resize(70_000, 0xFF);
    set(&mut data, 96, &u32::MAX.to_le_bytes());
    set(&mut data, 100, &u32::MAX.to_le_bytes());
    let (server, file) = remote(data, vec![Fault::Total(1 << 50); 8]);
    assert!(file.is_err());
    let asked = asked(&server);
    assert!(asked.iter().all(|r| r.end <= MAX_VLR_BYTES), "{asked:?}");
}

/// `BOTH` with its extended WKT followed by zeros up to `length` bytes, or
/// claiming that many.
fn wkt_of(length: u64, held: bool) -> Vec<u8> {
    let mut data = bytes(BOTH);
    let start = u64::from_le_bytes(field(&data, 235)) as usize;
    set(&mut data, start + 20, &length.to_le_bytes());
    if held {
        data.resize(start + 60 + length as usize, 0);
    }
    data
}

/// A WKT at the limit is read. One beyond it is listed and left in the file:
/// the points are read, and the file has no CRS, not that of its keys.
#[test]
fn an_extended_wkt_up_to_the_limit() {
    let (_server, file) = remote(wkt_of(MAX_EVLR_BYTES, true), vec![]);
    let file = file.unwrap();
    let crs = file.crs().unwrap().unwrap();
    assert!(matches!(crs.source(), CrsSource::Wkt(_)));
    assert_eq!(crs.info().code, Some(26917));
    assert_eq!(file.warnings(), []);

    let over = MAX_EVLR_BYTES + 1;
    let check = |file: &LasFile, length: u64| {
        assert_eq!(file.crs().unwrap(), None);
        let kinds: Vec<_> = file.warnings().into_iter().map(|w| w.kind).collect();
        assert_eq!(kinds, [WarningKind::RecordNotRead { index: 0, length }]);
        let [record] = file.extended_records().unwrap() else {
            panic!()
        };
        assert!(matches!(record.payload, Payload::Unread { length: l, .. } if l == length));
        assert_eq!(file.point_count(), 50);
    };
    let (server, file) = remote(wkt_of(over, true), vec![]);
    check(&file.unwrap(), over);
    assert!(server.body_bytes() < 200_000, "{}", server.body_bytes());
    check(&open_bytes("a.las", wkt_of(over, true)).unwrap(), over);

    // A record of 2^40 bytes, in an object that the server gives 2^50.
    let mut data = wkt_of(1 << 40, false);
    data.resize(data.len() + 70_000, 0);
    let (server, file) = remote(data, vec![Fault::Total(1 << 50); 8]);
    check(&file.unwrap(), 1 << 40);
    let asked = asked(&server);
    assert!(asked.iter().all(|r| r.end - r.start <= 65_536), "{asked:?}");
}

/// `n` extended records of no payload but for the last `eager`, which hold
/// extra-bytes descriptors, in a file whose points have 2 extra bytes.
fn extended(n: u32, eager: &[u64]) -> Vec<u8> {
    let source = bytes("synthetic/formats/las1.4_pdrf6.las");
    let points = u32::from_le_bytes(field(&source, 96)) as usize;
    let mut data = source[..points].to_vec();
    for i in 0..100 {
        data.extend(&source[points + 30 * i..points + 30 * (i + 1)]);
        data.extend([1, 0]);
    }
    set(&mut data, 105, &32u16.to_le_bytes());
    let start = data.len() as u64;
    let mut record = |user: &[u8], id: u16, length: u64| {
        let mut head = [0u8; 60];
        head[2..2 + user.len()].copy_from_slice(user);
        head[18..20].copy_from_slice(&id.to_le_bytes());
        head[20..28].copy_from_slice(&length.to_le_bytes());
        data.extend(head);
        if length > 0 {
            let mut descriptor = [0u8; 192];
            descriptor[2] = 3;
            descriptor[4..8].copy_from_slice(b"mine");
            data.extend(descriptor);
            data.resize(data.len() + length as usize - 192, 0);
        }
    };
    for _ in eager.len() as u32..n {
        record(b"test", 1, 0);
    }
    for length in eager {
        record(b"LASF_Spec", 4, *length);
    }
    set(&mut data, 235, &start.to_le_bytes());
    set(&mut data, 243, &n.to_le_bytes());
    data
}

/// Extra-bytes descriptors beyond the limit are not read, and the bytes they
/// describe are carried unread: no value is lost. The limit is that of all of
/// them together.
#[test]
fn extended_descriptors_up_to_the_limit() {
    let (_server, file) = remote(extended(1, &[MAX_EVLR_BYTES]), vec![]);
    let file = file.unwrap();
    assert!(file.schema().find("mine").is_some());
    let not_read = |file: &LasFile| -> Vec<u32> {
        let of = |w: lasr_io::Warning| match w.kind {
            WarningKind::RecordNotRead { index, .. } => Some(index),
            _ => None,
        };
        file.warnings().into_iter().filter_map(of).collect()
    };
    assert_eq!(not_read(&file), [0u32; 0]);

    let (_server, file) = remote(extended(1, &[MAX_EVLR_BYTES + 1]), vec![]);
    let file = file.unwrap();
    assert_eq!(not_read(&file), [0]);
    assert!(file.schema().find("mine").is_none());
    assert_eq!(file.record_length(), 32);
    let names: Vec<_> = file
        .schema()
        .attributes()
        .iter()
        .map(|a| a.name())
        .collect();
    assert_eq!(names.last(), Some(&"extrabytes_0"), "{names:?}");

    let half = MAX_EVLR_BYTES / 2;
    let (_server, file) = remote(extended(4, &[half, half + 1, 192]), vec![]);
    assert_eq!(not_read(&file.unwrap()), [2]);
}

/// The number of extended records that are listed.
#[test]
fn extended_records_up_to_the_limit() {
    let (_server, file) = remote(extended(MAX_EVLRS, &[]), vec![]);
    let file = file.unwrap();
    assert_eq!(file.extended_records().unwrap().len(), MAX_EVLRS as usize);
    let error = remote(extended(MAX_EVLRS + 1, &[]), vec![]).1.unwrap_err();
    let shown = error.to_string();
    assert!(shown.contains("a.las"), "{shown}");
    assert!(
        shown.contains("10001 extended records, more than the 10000"),
        "{shown}"
    );
}
