//! The defects of IO-24: each tolerated one with its warning, which names
//! the file, each refused one with its error, which names the file, the byte
//! and what was expected; LAS 1.5 and the other forms that are refused.

use lasrust_core::crs::Crs;
use lasrust_core::schema::AttributeId;
use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{Error, WarningKind};

use super::{bytes, open, open_bytes, open_unsized, read_all, try_open};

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
            zero: vec!["unbacked".into()],
            dropped: vec![],
            dropped_count: 0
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
        [WarningKind::ExtraBytesLength {
            record: 0,
            length: 200
        }]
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
            zero: vec!["TestEB".into()],
            dropped: vec![],
            dropped_count: 0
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
    let b = f.header().bounds();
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

/// The LAS 1.5 files that LAStools writes (`las2las -set_version 1.5`), LAS
/// and LAZ, from the synthetic dataset of format 6: a header of 393 bytes,
/// and in the LAZ file the item POINT14 of version 4. Refused with the
/// message of IO-22, which names the file (D14; lasR reads them, V20).
#[test]
fn las_1_5_files_of_lastools_are_refused() {
    let manifest = super::golden::json(&super::golden::path("tests/data/synthetic/MANIFEST.json"));
    for name in ["pdrf6.las", "pdrf6.laz"] {
        let relative = format!("synthetic/las15/{name}");
        let b = bytes(&relative);
        assert_eq!((b[24], b[25]), (1, 5), "{name}");
        assert_eq!(u16::from_le_bytes([b[94], b[95]]), 393, "{name}");
        let facts = &manifest["files"][format!("las15/{name}")];
        assert_eq!(facts["made_by"], "lastools", "{name}");
        if name.ends_with(".laz") {
            assert_eq!(b[104], 0x80 | 6);
            // POINT14 (10), 30 bytes, version 4.
            assert_eq!(facts["laszip"]["items"], serde_json::json!([[10, 30, 4]]));
        }
        let e = try_open(&relative).unwrap_err();
        assert!(matches!(e, Error::UnsupportedLas { .. }), "{e:?}");
        let message = e.to_string();
        assert!(
            message.starts_with("cannot read ")
                && message.ends_with(&format!(
                    "{name}: LAS 1.5 is not supported (lasrust reads LAS 1.0 to 1.4)"
                )),
            "{message}"
        );
    }
}

/// The LAZ files whose legacy and 64-bit point counts disagree, in the two
/// directions of the LAS files (IO-24, V27), 100 points in 10 chunks of 10:
/// the chunk table allows a count above 90 and at most 100, so that both
/// read the points of their LAS twins, 100, with a warning, whichever of the
/// two counts it is. PDAL reads the 64-bit count and lasR the legacy one,
/// each the first points of the file (the manifest; the corpus cases
/// `defect_counts_legacy_*_laz` compare lasR's `summarise`).
#[test]
fn laz_files_whose_counts_disagree_read_what_the_chunk_table_allows() {
    let manifest = super::golden::json(&super::golden::path("tests/data/synthetic/MANIFEST.json"));
    for (name, legacy, extended, lasr) in [
        ("counts_legacy_smaller", 60u32, 100u64, 60u64),
        ("counts_legacy_larger", 100, 60, 100),
    ] {
        let laz = format!("{name}.laz");
        let f = open(&format!("synthetic/defects/{laz}"));
        assert!(f.is_compressed(), "{name}");
        let counts = f.header().point_counts();
        assert_eq!((counts.legacy, counts.extended), (legacy, Some(extended)));
        assert_eq!(f.point_count(), 100, "{name}");
        assert_eq!(
            warnings(&f, &laz),
            [WarningKind::PointCountsDisagree {
                legacy,
                extended,
                used: 100
            }]
        );
        let units = f.units().unwrap().unwrap();
        assert_eq!(units.len(), 10, "{name}");
        assert!(units.iter().all(|u| u.len() == 10), "{name}");
        let cloud = read_all(&f);
        assert_eq!(
            cloud,
            read_all(&open(&format!("synthetic/defects/{name}.las")))
        );
        // What PDAL reads of the same file: its 64-bit count of points.
        let facts = &manifest["files"][format!("defects/{laz}")];
        assert_eq!(facts["pdal"]["count"], extended, "{name}");
        assert_eq!(facts["lasr_observed"]["points"], lasr, "{name}");
        let first = f
            .read(0..extended, &f.select(&Selection::all()))
            .unwrap_or_else(|e| panic!("{e}"));
        let bounds: Vec<f64> = super::golden::bounds(&first).unwrap().into();
        assert_eq!(facts["pdal"]["bounds"], serde_json::json!(bounds), "{name}");
    }
}

/// A header of LAS 1.5, made from the synthetic file of format 6: the
/// version and the 18 bytes LAS 1.5 adds (IO-22, D14).
#[test]
fn las_1_5_is_refused_with_the_message_of_io22() {
    let mut b = bytes("synthetic/formats/las1.4_pdrf6.las");
    b[25] = 5;
    let e = open_bytes("las15.las", b.clone()).unwrap_err();
    assert!(matches!(e, Error::UnsupportedLas { .. }), "{e:?}");
    assert_eq!(
        e.to_string(),
        "cannot read las15.las: LAS 1.5 is not supported (lasrust reads LAS 1.0 to 1.4)"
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
        "LAS 2.2 is not supported (lasrust reads LAS 1.0 to 1.4)",
    );
    refuse(
        "v16.las",
        &|b| b[25] = 6,
        "LAS 1.6 is not supported (lasrust reads LAS 1.0 to 1.4)",
    );
    refuse(
        "format11.las",
        &|b| b[104] = 11,
        "point format 11 is not supported (lasrust reads formats 0 to 10)",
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
fn the_header_and_records_of_a_laz_file_are_read() {
    for file in ["lasr/Example.laz", "synthetic/pdrf6/dataset.laz"] {
        let f = open(file);
        assert!(f.is_compressed());
        assert!(f.point_count() > 0);
        // Its points too, which the tests of the LAZ reader compare (P1-3).
        let cloud = f
            .read(0..1, &f.select(&lasrust_io::las::Selection::all()))
            .unwrap();
        assert_eq!(cloud.len(), 1);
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
    let location = lasrust_io::Location::parse(
        "https://user:secret@example.com/data/a.las?X-Amz-Signature=abc",
    )
    .unwrap();
    let mut b = bytes("synthetic/formats/las1.2_pdrf1.las");
    b[25] = 5;
    let source = Arc::new(lasrust_io::MemorySource::new(location.clone(), b));
    let message = LasFile::open(source).unwrap_err().to_string();
    assert_eq!(
        message,
        "cannot read https://example.com/data/a.las: LAS 1.5 is not supported (lasrust reads LAS \
         1.0 to 1.4)"
    );
    let source = Arc::new(lasrust_io::MemorySource::new(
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
    let all = f.select(&lasrust_io::las::Selection::all());
    for range in [0..101, 100..101, 101..101] {
        let e = f.read(range.clone(), &all).unwrap_err();
        assert!(matches!(e, Error::PointRange { count: 100, .. }), "{e:?}");
    }
    #[allow(clippy::reversed_empty_ranges)]
    let reversed = 50..10;
    assert!(f.read(reversed, &all).is_err());
    assert_eq!(f.read(100..100, &all).unwrap().len(), 0);
}

/// A descriptor of the extra-bytes record: type, options, name, scale and
/// offset in their first slots.
fn descriptor(data_type: u8, options: u8, name: &str, scale: f64, offset: f64) -> Vec<u8> {
    let mut d = vec![0u8; 192];
    d[2] = data_type;
    d[3] = options;
    d[4..4 + name.len()].copy_from_slice(name.as_bytes());
    d[112..120].copy_from_slice(&scale.to_le_bytes());
    d[136..144].copy_from_slice(&offset.to_le_bytes());
    d
}

/// `formats/las1.2_pdrf1.las` with these extra-bytes records before its
/// points and `extra(i)` after the 28 bytes of point `i`.
fn with_extra_bytes(records: &[Vec<u8>], extra: &dyn Fn(usize) -> Vec<u8>) -> Vec<u8> {
    let src = bytes("synthetic/formats/las1.2_pdrf1.las");
    let header = 227;
    let mut vlrs = Vec::new();
    for payload in records {
        vlrs.extend(0u16.to_le_bytes());
        vlrs.extend(b"LASF_Spec\0\0\0\0\0\0\0");
        vlrs.extend(4u16.to_le_bytes());
        vlrs.extend((payload.len() as u16).to_le_bytes());
        vlrs.extend([0u8; 32]);
        vlrs.extend(payload);
    }
    let width = extra(0).len();
    let mut out = src[..header].to_vec();
    out[96..100].copy_from_slice(&(header as u32 + vlrs.len() as u32).to_le_bytes());
    out[100..104].copy_from_slice(&(records.len() as u32).to_le_bytes());
    out[105..107].copy_from_slice(&(28 + width as u16).to_le_bytes());
    out.extend(vlrs);
    for i in 0..100 {
        out.extend(&src[header + 28 * i..header + 28 * (i + 1)]);
        out.extend(extra(i));
    }
    out
}

fn column<T: lasrust_core::Element + Copy>(file: &LasFile, name: &str) -> Vec<T> {
    let cloud = read_all(file);
    let AttributeId::Column(i) = cloud.schema().find(name).unwrap() else {
        panic!("{name} is a column")
    };
    cloud.columns()[i].get::<T>().unwrap().to_vec()
}

/// The points where the specification is silent, as this reader takes them
/// (proposals of section 12). lasR's behaviour on the same files, run in the
/// reference image, is given beside each.
#[test]
fn extra_bytes_where_the_specification_is_silent() {
    let u16s = |a: u16, b: u16| [a.to_le_bytes(), b.to_le_bytes()].concat();
    // Two attributes of one name. lasR gives both columns the values of the
    // second and loses those of the first; here the first is read, the
    // second carried unread with its descriptor.
    let data = with_extra_bytes(
        &[[
            descriptor(3, 0, "v", 0.0, 0.0),
            descriptor(3, 0, "v", 0.0, 0.0),
        ]
        .concat()],
        &|i| u16s(i as u16, 1000 + i as u16),
    );
    let f = open_bytes("duplicate.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "v")[..3], [0, 1, 2]);
    let carried = read_all(&f);
    let AttributeId::Column(c) = carried.schema().find("extrabytes_2").unwrap() else {
        panic!("a column")
    };
    let attribute = &carried.schema().attributes()[c];
    assert_eq!(attribute.descriptor().unwrap()[4], b'v');
    assert_eq!(
        carried.columns()[c].as_bytes()[..4],
        [0xE8, 0x03, 0xE9, 0x03]
    );
    assert_eq!(
        f.warnings()[0].kind,
        WarningKind::ExtraBytesRenamed {
            name: "v".into(),
            carried_as: "extrabytes_2".into()
        }
    );
    // An attribute named as a canonical one: lasR writes its values into
    // the canonical attribute (Intensity 7 everywhere); here the canonical
    // one is kept and the bytes carried.
    let data = with_extra_bytes(&[descriptor(3, 0, "Intensity", 0.0, 0.0)], &|_| {
        7u16.to_le_bytes().to_vec()
    });
    let f = open_bytes("intensity.las", data).unwrap();
    let intensity = column::<u16>(&f, "Intensity");
    assert_eq!(intensity[..2], [0, 65535]);
    assert!(f.schema().find("extrabytes_0").is_some());
    // A scale of 0 with option bit 3: lasR reads every value as the offset
    // (5 here); here the bytes are carried unread, with their descriptor.
    let data = with_extra_bytes(&[descriptor(3, 0x18, "zero_scale", 0.0, 5.0)], &|i| {
        (i as u16).to_le_bytes().to_vec()
    });
    let f = open_bytes("descriptor_scale0.las", data).unwrap();
    let cloud = read_all(&f);
    let AttributeId::Column(z) = cloud.schema().find("zero_scale").unwrap() else {
        panic!("a column")
    };
    assert!(!cloud.schema().attributes()[z].storage().is_numeric());
    assert!(matches!(
        f.warnings()[0].kind,
        WarningKind::ExtraBytesScaling { .. }
    ));
    // Several extra-bytes records are read one after the other, as LASlib
    // reads them (lasR: both).
    let data = with_extra_bytes(
        &[
            descriptor(3, 0, "m", 0.0, 0.0),
            descriptor(3, 0, "q", 0.0, 0.0),
        ],
        &|i| u16s(i as u16, 500 + i as u16),
    );
    let f = open_bytes("two_records.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "q")[..2], [500, 501]);
    // Each record is cut into its own descriptors: 8 stray bytes after the
    // first do not shift the second (lasR: both).
    let mut first = descriptor(3, 0, "m", 0.0, 0.0);
    first.extend([0xEE; 8]);
    let data = with_extra_bytes(&[first, descriptor(3, 0, "q", 0.0, 0.0)], &|i| {
        u16s(i as u16, 500 + i as u16)
    });
    let f = open_bytes("stray.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "m")[..2], [0, 1]);
    assert_eq!(column::<u16>(&f, "q")[..2], [500, 501]);
    assert_eq!(
        f.warnings().into_iter().map(|w| w.kind).collect::<Vec<_>>(),
        [WarningKind::ExtraBytesLength {
            record: 0,
            length: 200
        }]
    );
    // A reserved type above 30 has LASzip's size, 4 bytes for 31, so that
    // the next attribute is where lasR reads it; a type 0 of 0 bytes
    // describes nothing (lasR: 'after' read in both).
    let data = with_extra_bytes(
        &[[
            descriptor(31, 0, "reserved", 0.0, 0.0),
            descriptor(0, 0, "empty", 0.0, 0.0),
            descriptor(3, 0, "after", 0.0, 0.0),
        ]
        .concat()],
        &|i| {
            [
                0xDEAD_BEEFu32.to_le_bytes().to_vec(),
                (i as u16).to_le_bytes().to_vec(),
            ]
            .concat()
        },
    );
    let f = open_bytes("reserved.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "after")[..3], [0, 1, 2]);
    assert!(f.schema().find("reserved").is_some());
    assert!(f.schema().find("empty").is_none());
}

/// Extra-bytes descriptors in an extended record, which no ordinary record
/// holds, are read when the file is opened, as LASlib reads them (lasR:
/// `in_evlr`).
#[test]
fn extra_bytes_descriptors_in_an_extended_record() {
    let src = bytes("synthetic/formats/las1.4_pdrf6.las");
    let at = u32::from_le_bytes(src[96..100].try_into().unwrap()) as usize;
    let mut data = src[..at].to_vec();
    data[105..107].copy_from_slice(&32u16.to_le_bytes());
    for i in 0..100 {
        data.extend(&src[at + 30 * i..at + 30 * (i + 1)]);
        data.extend((7000 + i as u16).to_le_bytes());
    }
    let start = data.len() as u64;
    data.extend(0u16.to_le_bytes());
    data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
    data.extend(4u16.to_le_bytes());
    data.extend(192u64.to_le_bytes());
    data.extend([0u8; 32]);
    data.extend(descriptor(3, 0, "in_evlr", 0.0, 0.0));
    data[235..243].copy_from_slice(&start.to_le_bytes());
    data[243..247].copy_from_slice(&1u32.to_le_bytes());
    let f = open_bytes("eb_evlr.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "in_evlr")[..2], [7000, 7001]);
    assert!(f.warnings().is_empty());
}

/// A LAS 1.3 header of 227 bytes, which LASlib reads with a warning, and a
/// header that counts more extended records than the file holds, which
/// LASlib refuses when it opens the file and this reader when it lists the
/// records.
#[test]
fn headers_where_the_specification_is_silent() {
    let src = bytes("synthetic/formats/las1.3_pdrf1.las");
    let offset = u32::from_le_bytes(src[96..100].try_into().unwrap());
    let mut data = src[..227].to_vec();
    data.extend(&src[235..]);
    data[94..96].copy_from_slice(&227u16.to_le_bytes());
    data[96..100].copy_from_slice(&(offset - 8).to_le_bytes());
    let f = open_bytes("las13_short.las", data).unwrap();
    assert_eq!(f.warnings()[0].kind, WarningKind::ShortHeader { size: 227 });
    assert_eq!(read_all(&f).len(), 100);
    let mut data = bytes("synthetic/crs/wkt_evlr.las");
    data[243..247].copy_from_slice(&5u32.to_le_bytes());
    let f = open_bytes("evlr_count.las", data).unwrap();
    let e = f.crs().unwrap_err().to_string();
    assert!(
        e.contains("the header counts 5 extended records; record 1"),
        "{e}"
    );
}

/// D75: the WKT of an extended record that is too long to be parsed is the CRS
/// of the file, as text, with a warning once the record is listed; it is
/// passed to a writer whole. A WKT of an ordinary record before it is the CRS,
/// and nothing is said of the other.
#[test]
fn a_wkt_too_long_to_be_parsed_is_kept_with_a_warning() {
    let file = "synthetic/crs/wkt_evlr_long.las";
    let f = open(file);
    let crs = f.crs().unwrap().unwrap();
    assert_eq!(crs.info(), &Default::default());
    assert_eq!(crs.unparsed_wkt(), Some(100_001));
    let wkt = crs.wkt().unwrap();
    assert!(wkt.starts_with(b"PROJCS[") && wkt.ends_with(b"\"26917\"]]"));
    let warnings = f.warnings();
    let kinds: Vec<_> = warnings.iter().map(|w| w.kind.clone()).collect();
    assert_eq!(
        kinds,
        [WarningKind::WktNotParsed {
            feature: None,
            length: 100_001
        }]
    );
    let message = warnings[0].to_string();
    assert!(
        message.contains("wkt_evlr_long.las: the WKT of the CRS is 100001 bytes long, more than")
            && message.contains("100000 that"),
        "{message}"
    );
    // The record as a writer gets it: the text and its NUL.
    let header = f.cloud_header().unwrap();
    assert_eq!(header.records.last().unwrap().payload.len(), 100_002);
    assert_eq!(read_all(&f), read_all(&open("synthetic/crs/wkt_evlr.las")));

    // The same record after a WKT in an ordinary one, that of wkt_vlr.las.
    let (long, mut both) = (bytes(file), bytes("synthetic/crs/wkt_vlr.las"));
    let start = u64::from_le_bytes(long[235..243].try_into().unwrap());
    let end = both.len() as u64;
    both[235..243].copy_from_slice(&end.to_le_bytes());
    both[243..247].copy_from_slice(&1u32.to_le_bytes());
    both.extend(&long[start as usize..]);
    let f = open_bytes("both.las", both).unwrap();
    assert_eq!(f.extended_records().unwrap()[0].payload.len(), 100_002);
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    assert!(f.warnings().is_empty(), "{:?}", f.warnings());
}

/// D36: a record length shorter than the point format needs. When the size
/// of the point data is the count times the format's length, the field is
/// taken to be wrong: the records are read at that length, with a warning,
/// and give the points of the file. Otherwise an error. The size is the only
/// evidence: short records followed by stray bytes of the same size are read
/// misaligned, as lasR reads them.
#[test]
fn a_short_record_length_is_read_when_the_size_fits() {
    let with_length = |file: &str, length: u16| {
        let mut b = bytes(file);
        b[105..107].copy_from_slice(&length.to_le_bytes());
        b
    };
    // Only the field is wrong: format 3, records of 34 bytes, field 33.
    let f = open_bytes(
        "field.las",
        with_length("synthetic/formats/las1.2_pdrf3.las", 33),
    )
    .unwrap();
    assert_eq!(f.record_length(), 34);
    assert_eq!(f.header().point_record_length(), 33);
    assert_eq!(
        f.warnings()[0].kind,
        WarningKind::RecordLengthShort {
            length: 33,
            format: 3,
            used: 34
        }
    );
    assert_eq!(
        read_all(&f),
        read_all(&open("synthetic/formats/las1.2_pdrf3.las"))
    );
    // The point data end where the extended records start (LAS 1.4).
    let f = open_bytes("evlr.las", with_length("synthetic/crs/wkt_evlr.las", 20)).unwrap();
    assert_eq!(f.record_length(), 28);
    assert_eq!(read_all(&f).len(), 50);
    // Records really of 27 bytes, and of 20: an error that names the
    // length, the format and what the point data hold.
    let src = bytes("synthetic/formats/las1.2_pdrf1.las");
    for length in [27u16, 20] {
        let mut b = src[..227].to_vec();
        b[105..107].copy_from_slice(&length.to_le_bytes());
        for i in 0..100 {
            b.extend(&src[227 + 28 * i..227 + 28 * i + usize::from(length)]);
        }
        let e = open_bytes("short.las", b).unwrap_err().to_string();
        let held = 100 * u32::from(length);
        assert!(
            e.contains(&format!(
                "at byte 105, the point record length is {length}, less than the 28 bytes of \
                 point format 1, and the point data hold {held} bytes, not the 100 records of \
                 the header times 28"
            )),
            "{e}"
        );
    }
    // Records really of 27 bytes followed by 100 stray bytes have the size
    // of 100 records of 28: they are read at 28 bytes, misaligned, with the
    // warning that the size is the only evidence (lasR misreads them too).
    let mut b = src[..227].to_vec();
    b[105..107].copy_from_slice(&27u16.to_le_bytes());
    for i in 0..100 {
        b.extend(&src[227 + 28 * i..227 + 28 * i + 27]);
    }
    b.extend([0u8; 100]);
    let f = open_bytes("stray.las", b).unwrap();
    assert_eq!(f.record_length(), 28);
    assert!(
        f.warnings()[0]
            .to_string()
            .contains("on the evidence of the size")
    );
    let x = read_all(&f).x()[1];
    assert_ne!(
        x,
        read_all(&open("synthetic/formats/las1.2_pdrf1.las")).x()[1]
    );
    // Bytes after the points: the size does not fit.
    let mut b = with_length("synthetic/formats/las1.2_pdrf3.las", 33);
    b.extend([0u8; 5]);
    let e = open_bytes("trailing.las", b).unwrap_err().to_string();
    assert!(e.contains("the point data hold 3405 bytes"), "{e}");
    // The length of the file not known: no size to go by.
    let e = open_unsized(
        "unsized.las",
        with_length("synthetic/formats/las1.2_pdrf3.las", 33),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("the length of the file is not known"), "{e}");
    // A LAZ file: the size of its compressed point data tells nothing
    // (P1-3).
    let e = open_bytes("short.laz", with_length("synthetic/pdrf6/dataset.laz", 29))
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("the point record length is 29, less than the 30 bytes"),
        "{e}"
    );
}

/// D34: an extra-bytes attribute named as any canonical attribute or flag
/// of DM-2, whether the point format has it or not, is carried as opaque
/// bytes with its descriptor (lasR shows some, hides others, and loses
/// every point to one named X).
#[test]
fn names_of_las_are_never_taken_by_extra_bytes() {
    let format1 = open("synthetic/formats/las1.2_pdrf1.las");
    for (name, format_has_it) in [
        ("gpstime", true),
        ("X", true),
        ("Withheld", true),
        ("Overlap", false),
        ("ScannerChannel", false),
        ("NIR", false),
        ("R", false),
    ] {
        let data = with_extra_bytes(&[descriptor(1, 0, name, 0.0, 0.0)], &|_| vec![9]);
        let f = open_bytes("reserved.las", data).unwrap();
        // Format 1 has gpstime, X and Withheld, which keep what DM-2 says;
        // it lacks the others, which no attribute takes.
        assert_eq!(f.schema().find(name).is_some(), format_has_it, "{name}");
        if let Some(AttributeId::Column(i)) = f.schema().find(name) {
            let AttributeId::Column(j) = format1.schema().find(name).unwrap() else {
                panic!("{name}")
            };
            assert_eq!(f.schema().attributes()[i], format1.schema().attributes()[j]);
        }
        let cloud = read_all(&f);
        let AttributeId::Column(c) = cloud.schema().find("extrabytes_0").unwrap() else {
            panic!("{name}")
        };
        assert_eq!(cloud.columns()[c].as_bytes(), [9u8; 100], "{name}");
        assert_eq!(
            f.warnings()[0].kind,
            WarningKind::ExtraBytesRenamed {
                name: name.into(),
                carried_as: "extrabytes_0".into()
            }
        );
    }
    // Overlap stays a flag that format 1 lacks, and could be added.
    let data = with_extra_bytes(&[descriptor(1, 0, "Overlap", 0.0, 0.0)], &|_| vec![9]);
    let f = open_bytes("overlap.las", data).unwrap();
    assert!(f.schema().find("Overlap").is_none());
    let mut schema = f.schema().clone();
    schema.add_flag(lasrust_core::flags::Flag::Overlap).unwrap();
}

/// D120: an extra-bytes attribute named as an alias of appendix A is read
/// under a generated name, with its type, its scaling and its values, and the
/// warning says where they went (lasR reads it under its own name, which its
/// conditions and metrics give to the canonical attribute). Every alias, on
/// a format that has its attribute and on one that lacks it.
#[test]
fn names_of_aliases_give_way_and_keep_their_values() {
    let mut seen = 0;
    for (canonical, aliases) in lasrust_core::alias::ALIASES {
        for &alias in aliases {
            let descriptors = [
                descriptor(3, 0, "first", 0.0, 0.0),
                descriptor(4, 0x18, alias, 0.5, 100.0),
            ];
            let data = with_extra_bytes(&descriptors, &|i| {
                let mut b = (i as u16).to_le_bytes().to_vec();
                b.extend((-(i as i16)).to_le_bytes());
                b
            });
            let f = open_bytes("alias.las", data).unwrap();
            assert_eq!(f.schema().find(alias), None, "{alias}");
            let cloud = read_all(&f);
            let id = cloud.schema().find("extrabytes_2").unwrap();
            let mut values = [0.0; 3];
            cloud.read_f64(id, 0, &mut values).unwrap();
            assert_eq!(values, [100.0, 99.5, 99.0], "{alias}");
            let AttributeId::Column(c) = id else {
                panic!("a column")
            };
            let attribute = &cloud.schema().attributes()[c];
            assert_eq!(attribute.name_in_file(), alias);
            assert_eq!(attribute.storage(), lasrust_core::StorageType::I16);
            let warnings = f.warnings();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert_eq!(
                warnings[0].kind,
                WarningKind::ExtraBytesAliases {
                    renamed: vec![lasrust_io::AliasRenamed {
                        name: alias.into(),
                        carried_as: "extrabytes_2".into(),
                        canonical,
                        opaque: false,
                    }],
                    count: 1,
                }
            );
            let text = warnings[0].to_string();
            assert!(text.contains(&format!("'{alias}'")), "{text}");
            assert!(text.contains(&format!("'{canonical}'")), "{text}");
            assert!(text.contains("'extrabytes_2'"), "{text}");
            seen += 1;
        }
    }
    assert_eq!(seen, 58);
}

/// D38: descriptors in both an ordinary and an extended record. The
/// ordinary record's are read, and those of the extended record only when
/// no ordinary record holds any; LASlib lets the extended record's replace
/// them, and lasR shows its attribute (V71).
#[test]
fn ordinary_descriptors_come_before_extended_ones() {
    let src = bytes("synthetic/formats/las1.4_pdrf6.las");
    let at = u32::from_le_bytes(src[96..100].try_into().unwrap()) as usize;
    // An extra-bytes record of 'ordinary' before the points.
    let mut data = src[..at].to_vec();
    data.extend(0u16.to_le_bytes());
    data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
    data.extend(4u16.to_le_bytes());
    data.extend(192u16.to_le_bytes());
    data.extend([0u8; 32]);
    data.extend(descriptor(3, 0, "ordinary", 0.0, 0.0));
    let new_at = data.len() as u32;
    data[96..100].copy_from_slice(&new_at.to_le_bytes());
    let vlrs = u32::from_le_bytes(data[100..104].try_into().unwrap());
    data[100..104].copy_from_slice(&(vlrs + 1).to_le_bytes());
    data[105..107].copy_from_slice(&32u16.to_le_bytes());
    for i in 0..100 {
        data.extend(&src[at + 30 * i..at + 30 * (i + 1)]);
        data.extend((7000 + i as u16).to_le_bytes());
    }
    // And one of 'extended' after them.
    let start = data.len() as u64;
    data.extend(0u16.to_le_bytes());
    data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
    data.extend(4u16.to_le_bytes());
    data.extend(192u64.to_le_bytes());
    data.extend([0u8; 32]);
    data.extend(descriptor(4, 0, "extended", 0.0, 0.0));
    data[235..243].copy_from_slice(&start.to_le_bytes());
    data[243..247].copy_from_slice(&1u32.to_le_bytes());
    let f = open_bytes("both.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "ordinary")[..2], [7000, 7001]);
    assert!(f.schema().find("extended").is_none());
    assert!(f.warnings().is_empty());
}

/// `formats/las1.4_pdrf6.las` with these extra-bytes payloads in
/// variable-length records before its points and in extended records after
/// them, and `extra(i)` after the 30 bytes of point `i`.
fn format6_with(
    ordinary: &[Vec<u8>],
    extended: &[Vec<u8>],
    extra: &dyn Fn(usize) -> Vec<u8>,
) -> Vec<u8> {
    let src = bytes("synthetic/formats/las1.4_pdrf6.las");
    let at = u32::from_le_bytes(src[96..100].try_into().unwrap()) as usize;
    let mut data = src[..at].to_vec();
    for payload in ordinary {
        data.extend(0u16.to_le_bytes());
        data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
        data.extend(4u16.to_le_bytes());
        data.extend((payload.len() as u16).to_le_bytes());
        data.extend([0u8; 32]);
        data.extend(payload);
    }
    let points_at = data.len() as u32;
    data[96..100].copy_from_slice(&points_at.to_le_bytes());
    let vlrs = u32::from_le_bytes(data[100..104].try_into().unwrap());
    data[100..104].copy_from_slice(&(vlrs + ordinary.len() as u32).to_le_bytes());
    let width = extra(0).len() as u16;
    data[105..107].copy_from_slice(&(30 + width).to_le_bytes());
    for i in 0..100 {
        data.extend(&src[at + 30 * i..at + 30 * (i + 1)]);
        data.extend(extra(i));
    }
    let start = data.len() as u64;
    for payload in extended {
        data.extend(0u16.to_le_bytes());
        data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
        data.extend(4u16.to_le_bytes());
        data.extend((payload.len() as u64).to_le_bytes());
        data.extend([0u8; 32]);
        data.extend(payload);
    }
    data[235..243].copy_from_slice(&start.to_le_bytes());
    data[243..247].copy_from_slice(&(extended.len() as u32).to_le_bytes());
    data
}

/// D38: the descriptors of an extended record are read when no
/// variable-length record holds a whole descriptor, also when an
/// extra-bytes record that holds none is there, empty or of 100 bytes (lasR
/// reads `p` and `q` from both files, run in the reference image).
#[test]
fn an_ordinary_record_without_a_whole_descriptor_gives_way() {
    let pq = [
        descriptor(3, 0, "m", 0.0, 0.0),
        descriptor(3, 0, "q", 0.0, 0.0),
    ]
    .concat();
    let values = |i: usize| {
        [
            (100 + i as u16).to_le_bytes(),
            (2000 + i as u16).to_le_bytes(),
        ]
        .concat()
    };
    for (name, ordinary, warning) in [
        ("empty.las", vec![], None),
        (
            "short.las",
            vec![0u8; 100],
            Some(WarningKind::ExtraBytesLength {
                record: 0,
                length: 100,
            }),
        ),
    ] {
        let data = format6_with(&[ordinary], std::slice::from_ref(&pq), &values);
        let f = open_bytes(name, data).unwrap();
        assert_eq!(column::<u16>(&f, "m")[..2], [100, 101], "{name}");
        assert_eq!(column::<u16>(&f, "q")[..2], [2000, 2001], "{name}");
        let kinds: Vec<WarningKind> = f.warnings().into_iter().map(|w| w.kind).collect();
        assert_eq!(kinds, warning.into_iter().collect::<Vec<_>>(), "{name}");
    }
}

/// Several extra-bytes records among the extended records are read one
/// after the other, as several variable-length records are (DM-3). LASlib
/// lets each replace the descriptors read before it, so that lasR shows `q`
/// alone, with the bytes of offset 0: 100 and 101 (V71, run in the
/// reference image).
#[test]
fn several_extended_records_are_read_one_after_the_other() {
    let values = |i: usize| {
        [
            (100 + i as u16).to_le_bytes(),
            (2000 + i as u16).to_le_bytes(),
        ]
        .concat()
    };
    let data = format6_with(
        &[],
        &[
            descriptor(3, 0, "m", 0.0, 0.0),
            descriptor(3, 0, "q", 0.0, 0.0),
        ],
        &values,
    );
    let f = open_bytes("two_extended.las", data).unwrap();
    assert_eq!(column::<u16>(&f, "m")[..2], [100, 101]);
    assert_eq!(column::<u16>(&f, "q")[..2], [2000, 2001]);
}

/// Every kind of warning that occurred is given, whatever the others: a
/// short record length behind 40 empty descriptors, and disagreeing counts
/// behind 40 descriptors of one name (IO-24).
#[test]
fn every_kind_of_warning_is_given() {
    use lasrust_io::MAX_WARNINGS_PER_KIND;
    let kinds =
        |f: &LasFile| -> Vec<WarningKind> { f.warnings().into_iter().map(|w| w.kind).collect() };
    let empty: Vec<u8> = (0..40)
        .flat_map(|i| descriptor(0, 0, &format!("e{i}"), 0.0, 0.0))
        .collect();
    let mut data = with_extra_bytes(&[empty], &|_| vec![]);
    data[105..107].copy_from_slice(&27u16.to_le_bytes());
    let f = open_bytes("empty.las", data).unwrap();
    let k = kinds(&f);
    assert_eq!(k.len(), MAX_WARNINGS_PER_KIND + 2, "{k:?}");
    assert!(k.contains(&WarningKind::RecordLengthShort {
        length: 27,
        format: 1,
        used: 28
    }));
    assert!(k.contains(&WarningKind::Omitted {
        kind: "ExtraBytesEmpty",
        count: 40 - MAX_WARNINGS_PER_KIND as u64
    }));
    let same: Vec<u8> = (0..40)
        .flat_map(|_| descriptor(1, 0, "same", 0.0, 0.0))
        .collect();
    let mut data = format6_with(&[same], &[], &|_| vec![7u8; 40]);
    data[107..111].copy_from_slice(&60u32.to_le_bytes());
    let f = open_bytes("same.las", data).unwrap();
    let k = kinds(&f);
    assert!(k.contains(&WarningKind::PointCountsDisagree {
        legacy: 60,
        extended: 100,
        used: 100
    }));
    assert!(k.contains(&WarningKind::Omitted {
        kind: "ExtraBytesRenamed",
        count: 39 - MAX_WARNINGS_PER_KIND as u64
    }));
}

/// The header of a record that holds `payload`, and the payload.
fn record(id: u16, payload: &[u8], extended: bool) -> Vec<u8> {
    let mut out = vec![0; 2];
    out.extend(b"LASF_Projection\0");
    out.extend(id.to_le_bytes());
    if extended {
        out.extend((payload.len() as u64).to_le_bytes());
    } else {
        out.extend((payload.len() as u16).to_le_bytes());
    }
    out.extend([0; 32]);
    out.extend(payload);
    out
}

/// The payload of a key directory whose key 3072 holds `code`.
fn directory(code: u16) -> Vec<u8> {
    let words = [1u16, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, code];
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A LAS 1.4 file with more records: variable-length ones after its own, and
/// one extended record at the end, with `gap` bytes before the points.
fn with_records(
    relative: &str,
    ordinary: &[Vec<u8>],
    extended: Option<&[u8]>,
    gap: usize,
) -> Vec<u8> {
    let mut data = bytes(relative);
    let word = |data: &[u8], at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let (points, count) = (word(&data, 96) as usize, word(&data, 100));
    let mut more = ordinary.concat();
    more.resize(more.len() + gap, 0);
    let evlrs = u64::from_le_bytes(data[235..243].try_into().unwrap());
    data[96..100].copy_from_slice(&((points + more.len()) as u32).to_le_bytes());
    data[100..104].copy_from_slice(&(count + ordinary.len() as u32).to_le_bytes());
    if evlrs > 0 {
        data[235..243].copy_from_slice(&(evlrs + more.len() as u64).to_le_bytes());
    }
    data.splice(points..points, more);
    if let Some(extended) = extended {
        assert_eq!(evlrs, 0);
        let end = data.len() as u64;
        data[235..243].copy_from_slice(&end.to_le_bytes());
        data[243..247].copy_from_slice(&1u32.to_le_bytes());
        data.extend(extended);
    }
    data
}

/// Several GeoTIFF key directories (DM-35, D155): the first is the CRS, with
/// one warning when a later one says something else, wherever it is.
#[test]
fn key_directories_that_disagree_are_a_warning() {
    let keys = |code| record(34735, &directory(code), false);
    let differ = |used: &str, other: &str| WarningKind::GeoKeysDiffer {
        used: used.into(),
        other: other.into(),
    };
    let none = "synthetic/crs/none.las";
    let check = |data: Vec<u8>, expected_code: Option<u32>, expected: &[WarningKind]| {
        let file = open_bytes("a.las", data).unwrap();
        // Asking twice does not warn twice.
        assert_eq!((code(&file), code(&file)), (expected_code, expected_code));
        assert_eq!(warnings(&file, "a.las"), expected);
    };
    for (first, second) in [(26917, 32617), (32617, 26917)] {
        let [used, other] = [first, second].map(|code| format!("EPSG:{code}"));
        let warned = [differ(&used, &other)];
        let own = keys(first);
        let first = Some(u32::from(first));
        let twice = [own.clone(), keys(second)];
        check(with_records(none, &twice, None, 0), first, &warned);
        // In an extended record, which the first read of the file brings, or
        // does not.
        let extended = record(34735, &directory(second), true);
        for gap in [0, 70 << 10] {
            let one = std::slice::from_ref(&own);
            check(
                with_records(none, one, Some(&extended), gap),
                first,
                &warned,
            );
        }
        // Thousands: one warning, of the first that differs.
        let mut many = vec![own; 2_000];
        many.extend(vec![keys(second); 2_000]);
        many.extend(vec![keys(4269); 2_000]);
        check(with_records(none, &many, None, 0), first, &warned);
    }
    // The same twice, and keys that are not the CRS, a WKT being there.
    let same = [keys(26917), keys(26917)];
    check(with_records(none, &same, None, 0), Some(26917), &[]);
    let others = [keys(4269), keys(32618)];
    for wkt in ["wkt_vlr", "wkt_evlr"] {
        let file = with_records(&format!("synthetic/crs/{wkt}.las"), &others, None, 0);
        check(file, Some(26917), &[]);
    }
    // Nor when that WKT is too long to be read, and the file has no CRS.
    let long = record(2112, &vec![b'A'; (1 << 20) + 1], true);
    let not_read = WarningKind::RecordNotRead {
        index: 0,
        length: (1 << 20) + 1,
    };
    check(
        with_records(none, &others, Some(&long), 0),
        None,
        &[not_read],
    );
    // The code is the same, and the vertical part is not, or a text alone.
    let own = "synthetic/crs/geotiff_projected.las";
    let vertical = [1u16, 1, 0, 2, 3072, 0, 1, 26917, 4096, 0, 1, 5703];
    let vertical: Vec<u8> = vertical.iter().flat_map(|w| w.to_le_bytes()).collect();
    let vertical = record(34735, &vertical, false);
    let expected = differ("EPSG:26917", "EPSG:26917 with the vertical EPSG:5703");
    check(
        with_records(own, &[vertical], None, 0),
        Some(26917),
        &[expected],
    );
    let file = with_records(own, &[keys(26917)], None, 0);
    let expected = differ("EPSG:26917", "EPSG:26917");
    let shown = open_bytes("a.las", file.clone()).unwrap().warnings()[0].to_string();
    assert_eq!(
        shown,
        "a.las: the file holds several GeoTIFF key directories that disagree: the first is the \
         CRS of the file, EPSG:26917; a later one gives the same with other keys or values"
    );
    check(file, Some(26917), &[expected]);
}
