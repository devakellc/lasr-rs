//! The body of the fuzz target of the CRS (QR-8, DM-35, DM-36): arbitrary
//! bytes as a WKT string, as the GeoTIFF key directory of a LAS file and as
//! EPSG codes, through the public interface of `lasrust-core`.
//!
//! The property is that nothing panics, hangs or allocates out of proportion
//! to the input, and that what is extracted holds together: what was read is
//! kept unchanged; a WKT that cannot be parsed, or is too long to be
//! (`MAX_PARSED_WKT`, D75), gives nothing; codes are codes and factors are
//! factors; a CRS known by a code gives a WKT of its own kind.
//!
//! The LAS reader reaches the same code through the records of a file
//! (`las.rs`), where most inputs that libFuzzer makes are spent on the rest
//! of the file; here every byte is text or a key.
//!
//! This file is the body of the target `crs` of the fuzz package, and it is
//! compiled into the tests of `lasrust-core` on stable as well
//! (`crates/lasrust-core/tests/crs_hostile.rs`). It uses nothing but the public
//! interface of `lasrust-core`, and `budget.rs`.

use lasrust_core::crs::{
    CrsInfo, CrsKind, CrsSource, GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOKEY_DIRECTORY,
    GeoKeyDirectory, LASF_PROJECTION, MAX_PARSED_WKT, WKT_RECORD, parse_wkt,
};
use lasrust_core::{Crs, Record};

use super::budget::{Budget, Meter};

/// Of a WKT. The most measured is 61: its tree keeps 40 bytes for a child
/// that takes 2 bytes of text, and three times that while the list of children
/// grows, 60, and the text is copied. Of a WKT too long to be parsed, only the
/// copy is made.
const WKT: Budget = Budget::new(4).and_first(68, MAX_PARSED_WKT);

/// Of key records and codes: 2.2 times, their copy and the list of the keys.
const KEYS: Budget = Budget::new(4);

/// Reads `data` as each of the forms of a CRS. Returns whether it is a WKT
/// that parses.
pub fn read(data: &[u8], meter: Meter) -> bool {
    keys(data, meter);
    codes(data, meter);
    wkt(data, meter)
}

/// `data` as a WKT string: parsed, kept, and found among the records of a
/// file.
fn wkt(data: &[u8], meter: Meter) -> bool {
    let size = data.len();
    let parsed = WKT.run(meter, "parsing a WKT", size, || parse_wkt(data));
    let crs = WKT.run(meter, "a CRS of a WKT", size, || Crs::from_wkt(data));
    assert_eq!(crs.source(), &CrsSource::Wkt(data.to_vec()), "kept");
    assert_eq!(crs.wkt(), Some(data));
    let long = (size > MAX_PARSED_WKT).then_some(size);
    assert_eq!(crs.unparsed_wkt(), long);
    match &parsed {
        Ok(info) => {
            assert!(long.is_none(), "a WKT of {size} bytes was parsed");
            assert_eq!(crs.info(), info);
            check_info(info);
        }
        Err(e) => {
            KEYS.run(meter, "the message of an error", size, || e.to_string());
            assert_eq!(crs.info(), &CrsInfo::default(), "of what does not parse");
        }
    }
    // As the payload of a record, it is the CRS of the file, up to its first
    // NUL, unless nothing but whitespace stands before it.
    let record = |extended| {
        [Record::new(
            LASF_PROJECTION,
            WKT_RECORD,
            extended,
            data.to_vec(),
        )]
    };
    let text = data.split(|&b| b == 0).next().unwrap_or_default();
    let blank = text.iter().all(u8::is_ascii_whitespace);
    for extended in [false, true] {
        let records = record(extended);
        let found = WKT.run(meter, "the CRS of a WKT record", size, || {
            Crs::from_las_records(&records)
        });
        assert_eq!(found.is_none(), blank);
        if let Some(found) = found {
            assert_eq!(found.wkt(), Some(text));
        }
    }
    parsed.is_ok()
}

/// `data` as the payload of a key directory (record 34735).
fn keys(data: &[u8], meter: Meter) {
    let size = data.len();
    let directory = KEYS.run(meter, "a key directory", size, || {
        GeoKeyDirectory::parse(data)
    });
    match &directory {
        Ok(d) => {
            let held = (size - 8) / 8;
            assert_eq!(d.keys().len(), usize::from(d.declared()).min(held));
        }
        Err(_) => assert!(size < 8, "a directory of {size} bytes is refused"),
    }
    let records = vec![Record::new(
        LASF_PROJECTION,
        GEOKEY_DIRECTORY,
        false,
        data.to_vec(),
    )];
    let crs = KEYS.run(meter, "the CRS of key records", size, || {
        Crs::from_las_records(&records)
    });
    let crs = crs.expect("the CRS of a file with a key directory");
    assert_eq!(crs.source(), &CrsSource::GeoKeys(records), "kept");
    check_info(crs.info());
    check_table(&crs);

    // Its halves as two directories, and as the parameters of both: the first
    // is the CRS, and whether the second disagrees does not depend on which
    // comes first, but for one that says nothing.
    let (a, b) = data.split_at(size / 2);
    let record = |id: u16, half: &[u8]| Record::new(LASF_PROJECTION, id, false, half.to_vec());
    let parameters = [record(GEO_DOUBLE_PARAMS, a), record(GEO_ASCII_PARAMS, b)];
    let differ = |first: &[u8], second: &[u8]| {
        let mut records = vec![
            record(GEOKEY_DIRECTORY, first),
            record(GEOKEY_DIRECTORY, second),
        ];
        records.extend(parameters.iter().cloned());
        let found = KEYS.run(meter, "comparing key directories", size, || {
            Crs::geokeys_disagreement(&records)
        });
        if let Some([used, _]) = &found {
            let crs = Crs::from_las_records(&records).expect("a key directory");
            assert_eq!(crs.info(), used);
        }
        found.is_some()
    };
    assert!(!differ(a, a) && !differ(b, b), "the same twice");
    let empty = |half: &[u8]| GeoKeyDirectory::parse(half).map_or(true, |d| d.keys().is_empty());
    if empty(a) == empty(b) {
        assert_eq!(differ(a, b), differ(b, a));
    }
}

/// The first bytes of `data` as a horizontal and a vertical code.
fn codes(data: &[u8], meter: Meter) {
    let code = |at: usize| {
        let bytes = data.get(at..at + 2)?;
        Some(u32::from(u16::from_le_bytes([bytes[0], bytes[1]])))
    };
    for (horizontal, vertical) in [(code(0), None), (code(0), code(2)), (None, code(2))] {
        let crs = KEYS.run(meter, "a CRS of codes", data.len(), || {
            Crs::from_codes(horizontal, vertical)
        });
        assert_eq!(crs.info().code, horizontal);
        check_table(&crs);
    }
}

/// What DM-36 says of every CRS read from a source.
fn check_info(info: &CrsInfo) {
    let codes = [info.code, info.horizontal, info.vertical];
    assert!(codes.iter().flatten().all(|&c| c >= 1), "{info:?}");
    if let Some(unit) = &info.linear_unit {
        assert!(unit.factor.is_finite() && unit.factor > 0.0, "{info:?}");
        assert_ne!(info.horizontal_kind, Some(CrsKind::Geographic), "{info:?}");
    }
}

/// A CRS known by a code gives the WKT of the EPSG table, which parses, and
/// is of the kind of that WKT.
fn check_table(crs: &Crs) {
    if let Some(wkt) = crs.wkt() {
        let table = parse_wkt(wkt).expect("a WKT of the EPSG table");
        assert_eq!(table.kind, crs.info().kind, "{:?}", crs.info());
    }
}
