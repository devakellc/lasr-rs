//! Units that a hierarchy lists and that cannot be read (IO-17), in a local
//! dataset.

use lasr_core::cloud::PointCloud;
use lasr_io::ept::{EptDataset, EptQuery, EptUnit, MissingUnits, SkippedUnit};
use lasr_io::{Error, Location, Warning, WarningKind};

use super::{Copy, SYNTHETIC, dataset, key, open, read, read_all, rows, sources};

/// The points of the synthetic dataset but those of the tiles `without`.
pub(super) fn others(without: &[&str]) -> Vec<super::Row> {
    let ept = open(&dataset(SYNTHETIC));
    let kept: Vec<PointCloud> = read(&ept, &sources(), &EptQuery::default())
        .unwrap()
        .into_iter()
        .filter(|(node, _)| !without.contains(&node.key.to_string().as_str()))
        .map(|(_, cloud)| cloud)
        .collect();
    rows(&kept)
}

/// The warnings of units left out: a damaged tile may give others.
fn of_skipped(ept: &EptDataset) -> Vec<Warning> {
    let mut warnings = ept.warnings();
    warnings.retain(|w| matches!(w.kind, WarningKind::UnitSkipped { .. }));
    warnings
}

/// The tiles that the page 1-1-0-0 lists.
pub(super) const BELOW: [&str; 4] = ["1-1-0-0", "2-2-0-0", "2-2-0-1", "2-2-1-0"];

/// Reads the synthetic dataset at `location`, one unit of which cannot be
/// read: the run fails with an error that names the unit; when it may be
/// missing, the others are read whole, the unit is listed, once, and warned
/// of.
pub(super) fn one_unit_missing(
    sources: &lasr_io::ByteSources,
    location: &Location,
    unit: EptUnit,
    name: &str,
    points: Option<u64>,
    without: &[&str],
) -> Vec<SkippedUnit> {
    let strict = EptDataset::open(sources, location, MissingUnits::Fail).unwrap();
    let error = read(&strict, sources, &EptQuery::default()).unwrap_err();
    assert!(error.to_string().contains(name), "{error}");
    assert!(strict.skipped().is_empty() && of_skipped(&strict).is_empty());

    let ept = EptDataset::open(sources, location, MissingUnits::Skip).unwrap();
    for _ in 0..2 {
        let clouds: Vec<_> = read(&ept, sources, &EptQuery::default())
            .unwrap()
            .into_iter()
            .map(|(_, cloud)| cloud)
            .collect();
        assert_eq!(rows(&clouds), others(without));
    }
    let skipped = ept.skipped();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].unit, unit);
    assert_eq!(skipped[0].points, points);
    assert!(skipped[0].location.to_string().ends_with(name));
    assert!(name.contains(&skipped[0].key.to_string()));
    let warnings = of_skipped(&ept);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnitSkipped {
            points,
            reason: skipped[0].reason.clone()
        }
    );
    assert!(warnings[0].to_string().contains(name));
    skipped
}

const TILE: &str = "ept-data/2-1-0-0.laz";
const PAGE: &str = "ept-hierarchy/1-1-0-0.json";

#[test]
fn a_missing_tile_fails_or_is_listed_with_its_count() {
    let copy = Copy::new("tile", SYNTHETIC);
    copy.remove(TILE);
    let skipped = one_unit_missing(
        &sources(),
        &copy.location(),
        EptUnit::Tile,
        TILE.trim_start_matches("ept-data/"),
        Some(639),
        &["2-1-0-0"],
    );
    assert_eq!(skipped[0].key, key("2-1-0-0"));
}

#[test]
fn a_missing_page_fails_or_is_listed_without_count() {
    let copy = Copy::new("page", SYNTHETIC);
    copy.remove(PAGE);
    let skipped = one_unit_missing(
        &sources(),
        &copy.location(),
        EptUnit::Page,
        PAGE.trim_start_matches("ept-hierarchy/"),
        None,
        &BELOW,
    );
    assert_eq!(skipped[0].key, key("1-1-0-0"));
}

/// Not decoded is missing too: a tile cut, a tile that is no LAZ file, one
/// whose points are damaged and whose header opens, a page that is no JSON
/// or says what has no meaning.
#[test]
fn units_that_cannot_be_decoded_are_missing_too() {
    let copy = Copy::new("tile-bytes", SYNTHETIC);
    let bytes = copy.bytes(TILE);
    let mut cut = bytes[..bytes.len() * 2 / 3].to_vec();
    for made in [
        bytes[..bytes.len() * 2 / 3].to_vec(),
        b"<html>not here</html>".to_vec(),
        Vec::new(),
        {
            // As long as the whole, the last third zeros.
            cut.resize(bytes.len(), 0);
            cut
        },
    ] {
        copy.write(TILE, made);
        one_unit_missing(
            &sources(),
            &copy.location(),
            EptUnit::Tile,
            "2-1-0-0.laz",
            Some(639),
            &["2-1-0-0"],
        );
    }
    let copy = Copy::new("page-bytes", SYNTHETIC);
    for made in [
        "",
        r#"{"1-1-0-0":53,"#,
        "[1,2]",
        r#"{"1-1-0-0":-1}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":-2}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":"706"}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":706.5}"#,
        r#"{"1-1-0-0":53,"2-2-0-0x":706}"#,
        r#"{"1-1-0-0":53,"2-4-0-0":706}"#,
        r#"{"1-1-0-0":53,"32-0-0-0":706}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":706,"2-2-0-0":0}"#,
    ] {
        copy.page("1-1-0-0", made);
        one_unit_missing(
            &sources(),
            &copy.location(),
            EptUnit::Page,
            "1-1-0-0.json",
            None,
            &BELOW,
        );
    }
}

/// A root page that cannot be read fails, with leave to skip units or
/// without it, and so does an `ept.json`.
#[test]
fn a_missing_root_page_always_fails() {
    for missing in [MissingUnits::Fail, MissingUnits::Skip] {
        let copy = Copy::new("root", SYNTHETIC);
        copy.remove("ept-hierarchy/0-0-0-0.json");
        let error = EptDataset::open(&sources(), &copy.location(), missing).unwrap_err();
        assert!(error.is_not_found(), "{error}");
        assert!(error.to_string().contains("0-0-0-0.json"), "{error}");
        copy.page("0-0-0-0", "{");
        let error = EptDataset::open(&sources(), &copy.location(), missing).unwrap_err();
        assert!(matches!(error, Error::InvalidEpt { .. }), "{error}");
        copy.remove("ept.json");
        let error = EptDataset::open(&sources(), &copy.location(), missing).unwrap_err();
        assert!(error.to_string().contains("ept.json"), "{error}");
    }
}

/// A page on the way to the probe tile: as any other page.
#[test]
fn a_page_missing_on_the_way_to_the_probe_tile() {
    let copy = Copy::new("probe-page", SYNTHETIC);
    copy.page("0-0-0-0", r#"{"1-1-0-0":-1,"2-1-0-0":639}"#);
    copy.remove(PAGE);
    let error = EptDataset::open(&sources(), &copy.location(), MissingUnits::Fail).unwrap_err();
    assert!(error.to_string().contains("1-1-0-0.json"), "{error}");
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    assert_eq!(ept.probe().0.key, key("2-1-0-0"));
    assert_eq!(ept.skipped().len(), 1);
    assert_eq!(
        read_all(&ept).iter().map(PointCloud::len).sum::<usize>(),
        639
    );
    assert_eq!(ept.skipped().len(), 1);
}

/// Every unit left out is listed, however many; the warnings are bounded.
#[test]
fn every_unit_left_out_is_listed() {
    let copy = Copy::new("many", SYNTHETIC);
    let gone = [
        "0-0-0-0", "1-0-0-0", "2-1-0-0", "2-1-0-1", "2-1-1-0", "2-1-1-1", "2-2-0-0",
    ];
    for tile in gone {
        copy.remove(&format!("ept-data/{tile}.laz"));
    }
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    assert_eq!(ept.probe().0.key, key("1-1-0-0"));
    assert_eq!(rows(&read_all(&ept)), others(&gone));
    let listed: Vec<String> = ept.skipped().iter().map(|u| u.key.to_string()).collect();
    assert_eq!(listed, gone);
    let points: u64 = ept.skipped().iter().filter_map(|u| u.points).sum();
    assert_eq!(points, 31 + 71 + 639 + 7 + 847 + 53 + 706);
    let warnings = ept.warnings();
    assert_eq!(warnings.len(), 5, "{warnings:?}");
    assert_eq!(
        warnings[4].kind,
        WarningKind::Omitted {
            kind: "UnitSkipped",
            count: 3
        }
    );
}
