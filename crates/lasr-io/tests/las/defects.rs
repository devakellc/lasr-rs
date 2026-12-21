//! The defects of IO-24: each tolerated one with its warning, which names
//! the file, each refused one with its error, which names the file, the byte
//! and what was expected; LAS 1.5 and the other forms that are refused.

use lasr_core::crs::Crs;
use lasr_core::schema::AttributeId;
use lasr_io::las::LasFile;
use lasr_io::{Error, WarningKind};

use super::{bytes, open, open_bytes, read_all, try_open};

/// The warnings of a file, which all name it.
fn warnings(file: &LasFile, name: &str) -> Vec<WarningKind> {
    file.warnings()
        .into_iter()
        .map(|w| {
            let text = w.to_string();
            assert!(text.contains(name), "{text}");
            w.kind
        })
        .collect()
}

fn code(file: &LasFile) -> Option<u32> {
    file.crs()
        .unwrap()
        .as_ref()
        .map(Crs::info)
        .and_then(|i| i.code)
}

#[test]
fn tolerated_defects_read_with_a_warning() {
    let f = open("synthetic/defects/counts_legacy_smaller.las");
    assert_eq!(f.point_count(), 100);
    assert_eq!(
        warnings(&f, "counts_legacy_smaller.las"),
        [WarningKind::PointCountsDisagree {
            legacy: 60,
            extended: 100,
            used: 100
        }]
    );
    let f = open("synthetic/defects/counts_legacy_larger.las");
    assert_eq!(f.point_count(), 100);
    assert_eq!(
        warnings(&f, "counts_legacy_larger.las"),
        [WarningKind::PointCountsDisagree {
            legacy: 100,
            extended: 60,
            used: 100
        }]
    );
    let f = open("synthetic/defects/count_smaller_than_file.las");
    assert_eq!(f.point_count(), 60);
    assert_eq!(read_all(&f).len(), 60);
    assert_eq!(
        warnings(&f, "count_smaller_than_file.las"),
        [WarningKind::MoreRecordsThanCounted {
            count: 60,
            held: 100
        }]
    );
    let f = open("synthetic/defects/extrabytes_unbacked.las");
    assert_eq!(
        warnings(&f, "extrabytes_unbacked.las"),
        [WarningKind::ExtraBytesUnbacked {
            described: 6,
            held: 2,
            attributes: vec!["unbacked".into()]
        }]
    );
    let cloud = read_all(&f);
    let AttributeId::Column(u) = cloud.schema().find("unbacked").unwrap() else {
        panic!("a column")
    };
    assert_eq!(cloud.columns()[u].get::<i32>(), Some(&[0; 100][..]));
    let f = open("synthetic/defects/extrabytes_bad_record_length.las");
    assert_eq!(
        warnings(&f, "extrabytes_bad_record_length.las"),
        [WarningKind::ExtraBytesLength { length: 200 }]
    );
    assert!(f.schema().find("backed").is_some());
    let f = open("synthetic/defects/vlr_count_too_large.las");
    assert_eq!(f.point_count(), 100);
    assert_eq!(f.records().len(), 1);
    assert_eq!(code(&f), Some(26917));
    assert_eq!(
        warnings(&f, "vlr_count_too_large.las"),
        [WarningKind::MissingRecords {
            declared: 3,
            present: 1
        }]
    );
    let f = open("synthetic/defects/geokeys_count_too_large.las");
    assert_eq!(code(&f), Some(26917));
    assert_eq!(
        warnings(&f, "geokeys_count_too_large.las"),
        [WarningKind::GeoKeysTruncated {
            declared: 8,
            held: 4
        }]
    );
    // lasR issue 117: the attribute the records do not hold reads as 0.
    let f = open("lasr/malformed_extrabytes.las");
    assert_eq!(
        warnings(&f, "malformed_extrabytes.las"),
        [WarningKind::ExtraBytesUnbacked {
            described: 2,
            held: 0,
            attributes: vec!["TestEB".into()]
        }]
    );
    let cloud = read_all(&f);
    let AttributeId::Column(t) = cloud.schema().find("TestEB").unwrap() else {
        panic!("a column")
    };
    assert_eq!(cloud.columns()[t].get::<u16>(), Some(&[0; 10][..]));
}

/// Points outside the box of the header are kept (V28), without warning:
/// DM-24 counts them in the run report.
#[test]
fn points_outside_the_header_box_are_kept() {
    let f = open("synthetic/defects/header_bounds_stale.las");
    assert!(f.warnings().is_empty());
    let cloud = read_all(&f);
    assert_eq!(cloud.len(), 100);
    let [x, y, _] = cloud.schema().coordinates();
    let b = f.header().bounds;
    let outside = cloud
        .x()
        .iter()
        .zip(cloud.y())
        .filter(|&(&px, &py)| {
            let (px, py) = (x.coordinate(px), y.coordinate(py));
            px < b[0] || px > b[3] || py < b[1] || py > b[4]
        })
        .count();
    // lasR drops these 36 (`defect_header_bounds_stale`).
    assert_eq!(outside, 36);
}

#[test]
fn counts_larger_than_the_file_and_cut_records_are_errors() {
    for (file, expected) in [
        (
            "count_larger_than_file.las",
            "the header counts 150 point records of 28 bytes from byte 227, the file holds 100",
        ),
        (
            "truncated_last_record.las",
            "the last point record is cut: the header counts 100 records of 28 bytes from byte \
             227, the file holds 99 and 14 bytes of the next",
        ),
    ] {
        let e = try_open(&format!("synthetic/defects/{file}")).unwrap_err();
        assert!(matches!(e, Error::InvalidLas { .. }), "{e:?}");
        let message = e.to_string();
        assert!(message.contains(file), "{message}");
        assert!(message.contains(expected), "{message}");
        assert!(message.contains("at byte "), "{message}");
    }
}

/// A header of LAS 1.5, made from the synthetic file of format 6: the
/// version and the 18 bytes LAS 1.5 adds (IO-22, D14). The files that
/// LAStools writes come with part 2 of P1-2.
#[test]
fn las_1_5_is_refused_with_the_message_of_io22() {
    let mut b = bytes("synthetic/formats/las1.4_pdrf6.las");
    b[25] = 5;
    let e = open_bytes("las15.las", b.clone()).unwrap_err();
    assert!(matches!(e, Error::UnsupportedLas { .. }), "{e:?}");
    assert_eq!(
        e.to_string(),
        "cannot read las15.las: LAS 1.5 is not supported (lasr-rs reads LAS 1.0 to 1.4)"
    );
    // With a header of 393 bytes, the points moved by 18 bytes.
    let header = u16::from_le_bytes([b[94], b[95]]);
    assert_eq!(header, 375);
    let mut long = b[..375].to_vec();
    long.extend([0u8; 18]);
    long.extend(&b[375..]);
    long[94..96].copy_from_slice(&393u16.to_le_bytes());
    let offset = u32::from_le_bytes(b[96..100].try_into().unwrap()) + 18;
    long[96..100].copy_from_slice(&offset.to_le_bytes());
    let e = open_bytes("las15.laz", long).unwrap_err();
    assert!(e.to_string().contains("LAS 1.5 is not supported"), "{e}");
}

#[test]
fn other_forms_are_refused_with_what_was_expected() {
    let base = bytes("synthetic/formats/las1.2_pdrf3.las");
    let refuse = |name: &str, change: &dyn Fn(&mut Vec<u8>), expected: &str| {
        let mut b = base.clone();
        change(&mut b);
        let message = match open_bytes(name, b) {
            Ok(_) => panic!("{name} read"),
            Err(e) => e.to_string(),
        };
        assert!(
            message.starts_with(&format!("cannot read {name}: ")),
            "{message}"
        );
        assert!(message.contains(expected), "{name}: {message}");
    };
    refuse(
        "signature.las",
        &|b| b[0] = b'X',
        "this is not a LAS file: its first bytes are [88, 65, 83, 70]",
    );
    refuse("empty.las", &|b| b.clear(), "this is not a LAS file");
    refuse(
        "v2.las",
        &|b| b[24] = 2,
        "LAS 2.2 is not supported (lasr-rs reads LAS 1.0 to 1.4)",
    );
    refuse(
        "v16.las",
        &|b| b[25] = 6,
        "LAS 1.6 is not supported (lasr-rs reads LAS 1.0 to 1.4)",
    );
    refuse(
        "format11.las",
        &|b| b[104] = 11,
        "point format 11 is not supported (lasr-rs reads formats 0 to 10)",
    );
    refuse(
        "short_record.las",
        &|b| b[105..107].copy_from_slice(&33u16.to_le_bytes()),
        "at byte 105, the point record length is 33, less than the 34 bytes of point format 3",
    );
    refuse(
        "scale0.las",
        &|b| b[139..147].copy_from_slice(&0f64.to_le_bytes()),
        "at byte 139, the Y scale is 0 and the Y offset 3000010: a scale must be finite and not 0",
    );
    refuse(
        "offset_nan.las",
        &|b| b[171..179].copy_from_slice(&f64::NAN.to_le_bytes()),
        "the Z offset NaN",
    );
    refuse(
        "header_size.las",
        &|b| b[94..96].copy_from_slice(&226u16.to_le_bytes()),
        "at byte 94, the header size is 226, at least 227 expected",
    );
    refuse(
        "offset_small.las",
        &|b| b[96..100].copy_from_slice(&200u32.to_le_bytes()),
        "at byte 96, the offset to the point data is 200, less than the header size 227",
    );
    refuse(
        "offset_large.las",
        &|b| b[96..100].copy_from_slice(&u32::MAX.to_le_bytes()),
        "beyond the end of the file at 3627",
    );
    refuse(
        "cut.las",
        &|b| b.truncate(100),
        "the file ends within its header: a header of LAS 1.0 to 1.2 needs 227 bytes, the file has \
         100",
    );
}

#[test]
fn the_points_of_a_laz_file_are_refused_until_p1_3() {
    for file in ["lasr/Example.laz", "synthetic/pdrf6/dataset.laz"] {
        let f = open(file);
        assert!(f.is_compressed());
        assert!(f.point_count() > 0);
        let e = f
            .read(0..1, &lasr_io::las::Selection::all())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("reading the points of a LAZ file is not built yet"),
            "{e}"
        );
    }
    // The header, the records and the CRS of a LAZ file are read.
    let f = open("synthetic/pdrf6/dataset.laz");
    assert_eq!(f.point_count(), 3002);
    assert!(f.records().iter().any(|r| r.is("laszip encoded", 22204)));
    assert_eq!(code(&f), Some(26917));
}

/// A location prints without its query string, and so do the messages and
/// the warnings that name it (IO-4).
#[test]
fn messages_name_a_url_without_its_query_string() {
    use std::sync::Arc;
    let location =
        lasr_io::Location::parse("https://user:secret@example.com/data/a.las?X-Amz-Signature=abc")
            .unwrap();
    let mut b = bytes("synthetic/formats/las1.2_pdrf1.las");
    b[25] = 5;
    let source = Arc::new(lasr_io::MemorySource::new(location.clone(), b));
    let message = LasFile::open(source).unwrap_err().to_string();
    assert_eq!(
        message,
        "cannot read https://example.com/data/a.las: LAS 1.5 is not supported (lasr-rs reads LAS \
         1.0 to 1.4)"
    );
    let source = Arc::new(lasr_io::MemorySource::new(
        location,
        bytes("synthetic/defects/count_smaller_than_file.las"),
    ));
    let warning = LasFile::open(source).unwrap().warnings()[0].to_string();
    assert!(
        warning.starts_with("https://example.com/data/a.las: "),
        "{warning}"
    );
    assert!(!warning.contains("secret") && !warning.contains("Signature"));
}

/// The range of records asked of a file must lie in it.
#[test]
fn ranges_beyond_the_records_are_errors() {
    let f = open("synthetic/formats/las1.2_pdrf0.las");
    let all = lasr_io::las::Selection::all();
    for range in [0..101, 100..101, 101..101] {
        let e = f.read(range.clone(), &all).unwrap_err();
        assert!(matches!(e, Error::PointRange { count: 100, .. }), "{e:?}");
    }
    #[allow(clippy::reversed_empty_ranges)]
    let reversed = 50..10;
    assert!(f.read(reversed, &all).is_err());
    assert_eq!(f.read(100..100, &all).unwrap().len(), 0);
}
