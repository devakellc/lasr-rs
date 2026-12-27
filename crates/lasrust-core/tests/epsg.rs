//! The EPSG table of DM-40, `crs-definitions` 0.6.0, checked over the whole
//! table against the counts the specification states (DM-40, D19), and on
//! literal expectations for the codes of the corpus and for codes of each
//! kind.

// Thousands of WKT strings are parsed: far too slow under Miri, and not
// what Miri is for (the `cast` module).
#![cfg(not(miri))]

use lasrust_core::crs::{self, CrsKind, CrsSource, epsg};
use lasrust_core::{Crs, Error};

/// Every code of the table with its WKT, the 8 empty strings included.
fn table() -> Vec<(u16, &'static str)> {
    (0..=u16::MAX)
        .filter_map(|code| {
            let def = crs_definitions::from_code(code)?;
            assert_eq!(def.code, code);
            Some((code, def.wkt))
        })
        .collect()
}

/// The keyword of the root object of a WKT string.
fn root(wkt: &str) -> &str {
    let end = wkt
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(wkt.len());
    &wkt[..end]
}

const EMPTY: [u16; 8] = [3993, 6200, 6201, 6202, 6966, 8857, 8858, 8859];

#[test]
fn the_counts_of_dm40() {
    let table = table();
    assert_eq!(table.len(), 6_184);
    assert_eq!(table.first().map(|e| e.0), Some(2000));
    assert_eq!(table.last().map(|e| e.0), Some(32766));
    let empty: Vec<u16> = table
        .iter()
        .filter(|(_, wkt)| wkt.is_empty())
        .map(|e| e.0)
        .collect();
    assert_eq!(empty, EMPTY);

    let count = |keywords: &[&str]| {
        table
            .iter()
            .filter(|(_, wkt)| keywords.contains(&root(wkt)))
            .count()
    };
    // WKT 1 for 5,981 codes, WKT 2 for 195: 79 GEOGCRS and 116 BOUNDCRS.
    assert_eq!(count(&["PROJCS", "GEOGCS", "COMPD_CS", "GEOCCS"]), 5_981);
    assert_eq!(count(&["GEOGCRS"]), 79);
    assert_eq!(count(&["BOUNDCRS"]), 116);
    assert_eq!(count(&["PROJCS"]), 4_963);
    assert_eq!(count(&["GEOGCS"]), 545);
    assert_eq!(count(&["COMPD_CS"]), 277);
    assert_eq!(count(&["GEOCCS"]), 196);
    // No vertical CRS, nothing else.
    assert_eq!(5_981 + 195 + 8, table.len());
}

#[test]
fn every_entry_parses_and_gives_its_kind() {
    let mut kinds = [0usize; 4];
    for (code, wkt) in table() {
        let entry = epsg::lookup(u32::from(code));
        if wkt.is_empty() {
            assert_eq!(entry, None, "{code}");
            continue;
        }
        let entry = entry.unwrap_or_else(|| panic!("{code}"));
        assert_eq!(entry.code, code);
        // The text the crate holds, unchanged.
        assert!(std::ptr::eq(entry.wkt, wkt), "{code}");
        let info = crs::parse_wkt(wkt.as_bytes()).unwrap_or_else(|e| panic!("{code}: {e}"));
        assert_eq!(info.kind, Some(entry.kind), "{code}");
        // The kind is that of the root, or of the source of a BOUNDCRS.
        let expected = match root(wkt) {
            "PROJCS" => CrsKind::Projected,
            "GEOGCS" | "GEOGCRS" | "BOUNDCRS" => CrsKind::Geographic,
            "COMPD_CS" => CrsKind::Compound,
            "GEOCCS" => CrsKind::Geocentric,
            other => panic!("{code}: {other}"),
        };
        assert_eq!(entry.kind, expected, "{code}");
        kinds[match entry.kind {
            CrsKind::Projected => 0,
            CrsKind::Geographic => 1,
            CrsKind::Compound => 2,
            CrsKind::Geocentric => 3,
            other => panic!("{code}: {other:?}"),
        }] += 1;
        // A compound entry carries the codes of both its parts, so that D29
        // can take them from it.
        if entry.kind == CrsKind::Compound {
            assert!(
                info.horizontal.is_some() && info.vertical.is_some(),
                "{code}"
            );
        }
        // Every entry names a linear unit, but a geographic one.
        assert_eq!(
            info.linear_unit.is_some(),
            matches!(entry.kind, CrsKind::Projected | CrsKind::Geocentric)
                || info.horizontal_kind == Some(CrsKind::Projected),
            "{code}"
        );
    }
    assert_eq!(kinds, [4_963, 545 + 79 + 116, 277, 196]);
}

#[test]
fn the_32_entries_whose_wkt_carries_another_code() {
    let mut roots = Vec::new();
    let mut sources = Vec::new();
    for (code, wkt) in table() {
        if wkt.is_empty() {
            continue;
        }
        let read = crs::parse_wkt(wkt.as_bytes()).unwrap().code;
        assert!(read.is_some(), "{code}: no code in its WKT");
        if read != Some(u32::from(code)) {
            let pair = (code, read.unwrap());
            if root(wkt) == "BOUNDCRS" {
                sources.push(pair);
            } else {
                roots.push(pair);
            }
        }
    }
    assert_eq!(
        roots,
        [
            (4327, 4329),
            (4329, 4979),
            (4381, 4969),
            (4383, 4973),
            (6979, 7135),
            (6986, 7138),
            (8449, 8860)
        ]
    );
    assert_eq!(sources.len(), 25);
    assert_eq!(sources[0], (4339, 4931));
    let codes: Vec<u16> = sources.iter().map(|p| p.0).collect();
    assert_eq!(
        codes,
        [
            4339, 4341, 4343, 4345, 4347, 4349, 4351, 4353, 4355, 4357, 4359, 4361, 4363, 4365,
            4367, 4369, 4371, 4373, 4375, 4377, 4379, 4386, 4388, 4969, 4973
        ]
    );
}

#[test]
fn a_code_keeps_its_own_code_whatever_its_wkt_says() {
    // ST-3: the code of a CRS known by a code is that code, never one read
    // from the WKT of the table; the WKT is the table's.
    for (code, wkt) in table() {
        let crs = Crs::from_codes(Some(u32::from(code)), None);
        let info = crs.info();
        assert_eq!(info.code, Some(u32::from(code)));
        if wkt.is_empty() {
            assert_eq!(crs.wkt(), None, "{code}");
            assert_eq!(info.kind, None, "{code}");
            continue;
        }
        assert_eq!(crs.wkt(), Some(wkt.as_bytes()), "{code}");
        if info.kind != Some(CrsKind::Compound) {
            assert_eq!(info.horizontal, Some(u32::from(code)), "{code}");
        }
    }
    let crs = Crs::from_codes(Some(4327), None);
    assert_eq!(crs::parse_wkt(crs.wkt().unwrap()).unwrap().code, Some(4329));
    assert_eq!(crs.info().code, Some(4327));
    assert_eq!(crs.info().kind, Some(CrsKind::Geographic));
}

#[test]
fn the_codes_of_the_corpus() {
    // tests/corpus and tests/golden: the codes of the summaries, rasters and
    // set_crs cases, and the GeoTIFF keys of crs_wkt_and_geotiff (32617).
    // tools/reference/golden.py lists the same in EPSG_TABLE.
    let present = [
        (
            2949,
            CrsKind::Projected,
            "PROJCS[\"NAD83(CSRS) / MTM zone 7\",",
        ),
        (3005, CrsKind::Projected, "PROJCS[\"NAD83 / BC Albers\","),
        (4269, CrsKind::Geographic, "GEOGCS[\"NAD83\","),
        (
            26912,
            CrsKind::Projected,
            "PROJCS[\"NAD83 / UTM zone 12N\",",
        ),
        (
            26917,
            CrsKind::Projected,
            "PROJCS[\"NAD83 / UTM zone 17N\",",
        ),
        (
            32617,
            CrsKind::Projected,
            "PROJCS[\"WGS 84 / UTM zone 17N\",",
        ),
    ];
    for (code, kind, start) in present {
        let entry = epsg::require(code).unwrap();
        assert_eq!(entry.kind, kind, "{code}");
        assert!(entry.wkt.starts_with(start), "{code}");
        assert_eq!(
            entry.wkt,
            crs_definitions::from_code(code as u16).unwrap().wkt
        );
        let crs = Crs::from_codes(Some(code), None);
        let unit = crs
            .info()
            .linear_unit
            .as_ref()
            .map(|u| (u.name.as_str(), u.factor));
        let expected = (kind == CrsKind::Projected).then_some(("metre", 1.0));
        assert_eq!(unit, expected, "{code}");
    }
    // The vertical codes of the corpus and the user-defined value of
    // GeoTIFF keys: absent.
    for code in [5703, 5713, 32767] {
        assert_eq!(epsg::lookup(code), None, "{code}");
        assert_eq!(
            epsg::require(code),
            Err(Error::EpsgNotInTable { code }),
            "{code}"
        );
    }
}

#[test]
fn codes_of_each_kind() {
    let check = |code: u32, kind: CrsKind, start: &str| {
        let entry = epsg::lookup(code).unwrap_or_else(|| panic!("{code}"));
        assert_eq!(entry.kind, kind, "{code}");
        assert!(entry.wkt.starts_with(start), "{code}: {}", &entry.wkt[..60]);
        assert_eq!(
            entry.wkt,
            crs_definitions::from_code(code as u16).unwrap().wkt
        );
    };
    let unit = |code: u32| {
        let crs = Crs::from_codes(Some(code), None);
        crs.info()
            .linear_unit
            .as_ref()
            .map(|u| (u.name.clone(), u.factor))
    };
    // Projected, in metres and in feet.
    check(
        2000,
        CrsKind::Projected,
        "PROJCS[\"Anguilla 1957 / British West Indies Grid\"",
    );
    check(
        3857,
        CrsKind::Projected,
        "PROJCS[\"WGS 84 / Pseudo-Mercator\"",
    );
    check(
        27700,
        CrsKind::Projected,
        "PROJCS[\"OSGB 1936 / British National Grid\"",
    );
    check(32766, CrsKind::Projected, "PROJCS[\"WGS 84 / TM 36 SE\"");
    check(
        2263,
        CrsKind::Projected,
        "PROJCS[\"NAD83 / New York Long Island (ftUS)\"",
    );
    check(
        2222,
        CrsKind::Projected,
        "PROJCS[\"NAD83 / Arizona East (ft)\"",
    );
    assert_eq!(
        unit(2263),
        Some(("US survey foot".into(), 0.3048006096012192))
    );
    assert_eq!(unit(2222), Some(("foot".into(), 0.3048)));
    assert_eq!(unit(3857), Some(("metre".into(), 1.0)));
    // Geographic: WKT 1, WKT 2, and roots that carry another code.
    check(4326, CrsKind::Geographic, "GEOGCS[\"WGS 84\"");
    check(4617, CrsKind::Geographic, "GEOGCS[\"NAD83(CSRS)\"");
    check(4979, CrsKind::Geographic, "GEOGCRS[\"WGS 84\"");
    check(4329, CrsKind::Geographic, "GEOGCRS[\"WGS 84\"");
    check(8449, CrsKind::Geographic, "GEOGCS[\"NAD83(FBN)\"");
    assert_eq!(unit(4326), None);
    // BOUNDCRS: the kind of the source CRS, geographic for all 116.
    check(
        4339,
        CrsKind::Geographic,
        "BOUNDCRS[SOURCECRS[GEOGCRS[\"Australian Antarctic\"",
    );
    check(
        4969,
        CrsKind::Geographic,
        "BOUNDCRS[SOURCECRS[GEOGCRS[\"RGNC91-93\"",
    );
    check(
        3823,
        CrsKind::Geographic,
        "BOUNDCRS[SOURCECRS[GEOGCRS[\"TWD97\"",
    );
    // Compound: the codes of its parts, its own code kept.
    check(
        5498,
        CrsKind::Compound,
        "COMPD_CS[\"NAD83 + NAVD88 height\"",
    );
    check(
        7415,
        CrsKind::Compound,
        "COMPD_CS[\"Amersfoort / RD New + NAP height\"",
    );
    let parts = |code: u32| {
        let crs = Crs::from_codes(Some(code), None);
        let i = crs.info();
        (i.code, i.horizontal, i.horizontal_kind, i.vertical)
    };
    assert_eq!(
        parts(5498),
        (
            Some(5498),
            Some(4269),
            Some(CrsKind::Geographic),
            Some(5703)
        )
    );
    assert_eq!(
        parts(7415),
        (
            Some(7415),
            Some(28992),
            Some(CrsKind::Projected),
            Some(5709)
        )
    );
    assert_eq!(unit(7415), Some(("metre".into(), 1.0)));
    // Geocentric, the spec's "other".
    check(4978, CrsKind::Geocentric, "GEOCCS[\"WGS 84\"");
    check(4328, CrsKind::Geocentric, "GEOCCS[\"WGS 84 (geocentric)\"");
    check(4936, CrsKind::Geocentric, "GEOCCS[\"ETRS89\"");
    assert_eq!(unit(4978), Some(("metre".into(), 1.0)));
    // Empty strings: absent.
    for code in EMPTY {
        assert_eq!(crs_definitions::from_code(code).map(|d| d.wkt), Some(""));
        assert_eq!(epsg::lookup(u32::from(code)), None, "{code}");
    }
    // Absent codes: below the table, beyond it, beyond u16, ESRI codes.
    for code in [
        0,
        1,
        1999,
        32767,
        32768,
        65535,
        65536,
        102_100,
        900_913,
        u32::MAX,
    ] {
        assert_eq!(epsg::lookup(code), None, "{code}");
    }
    // Vertical codes: absent (DM-40).
    for code in [5703, 5713, 5714, 3855, 6360, 8228] {
        assert_eq!(epsg::lookup(code), None, "{code}");
        let crs = Crs::from_codes(None, Some(code));
        assert_eq!(crs.info().kind, Some(CrsKind::Vertical));
        assert_eq!(crs.wkt(), None);
    }
}

#[test]
fn a_crs_known_by_codes_takes_its_wkt_and_kind_from_the_table() {
    // One code of the table: its WKT and kind (ST-3, DM-40).
    let crs = Crs::from_codes(Some(3005), None);
    assert_eq!(crs.wkt(), Some(epsg::lookup(3005).unwrap().wkt.as_bytes()));
    assert_eq!(crs.info().kind, Some(CrsKind::Projected));
    // A horizontal and a vertical code: compound, no WKT (DM-38), the kind
    // of the horizontal part from the table.
    let crs = Crs::from_codes(Some(3005), Some(5713));
    let i = crs.info();
    assert_eq!(crs.wkt(), None);
    assert_eq!(
        (i.code, i.kind, i.horizontal, i.horizontal_kind, i.vertical),
        (
            Some(3005),
            Some(CrsKind::Compound),
            Some(3005),
            Some(CrsKind::Projected),
            Some(5713)
        )
    );
    // A code the table lacks: no WKT, kind unknown (IO-26 writes nothing).
    let crs = Crs::from_codes(Some(102_100), None);
    assert_eq!(crs.wkt(), None);
    assert_eq!(crs.info().kind, None);
    assert_eq!(crs.info().code, Some(102_100));
    assert_eq!(
        crs.source(),
        &CrsSource::Codes {
            horizontal: Some(102_100),
            vertical: None
        }
    );
}

#[test]
fn the_crs_of_an_ept_source_follows_dm35() {
    let probe = Crs::from_wkt("PROJCS[\"probe\",AUTHORITY[\"EPSG\",\"32617\"]]");
    // srs.wkt first, whatever else there is.
    let crs = Crs::for_ept(Some("GEOGCS[\"x\"]"), Some(2949), None, Some(probe.clone()));
    assert_eq!(
        crs.unwrap().source(),
        &CrsSource::Wkt(b"GEOGCS[\"x\"]".to_vec())
    );
    // Else the code, when the table gives it a WKT.
    let crs = Crs::for_ept(Some("  "), Some(2949), None, Some(probe.clone())).unwrap();
    assert_eq!(crs.info().code, Some(2949));
    // Else the probe tile: a code the table lacks, or two codes.
    let crs = Crs::for_ept(None, Some(102_100), None, Some(probe.clone()));
    assert_eq!(crs, Some(probe.clone()));
    let crs = Crs::for_ept(None, Some(3005), Some(5713), Some(probe.clone()));
    assert_eq!(crs, Some(probe.clone()));
    // Else the codes.
    let crs = Crs::for_ept(None, Some(3005), Some(5713), None).unwrap();
    assert_eq!(crs.info().vertical, Some(5713));
    // A missing or empty srs: the probe tile's, or none.
    assert_eq!(
        Crs::for_ept(None, None, None, Some(probe.clone())),
        Some(probe)
    );
    assert_eq!(Crs::for_ept(Some(""), None, None, None), None);
}
