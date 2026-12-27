//! Units that a hierarchy lists and that cannot be read (IO-17), in a local
//! dataset.

use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::{EptDataset, EptNode, EptQuery, EptUnit, MissingUnits, SkippedUnit};
use lasrust_io::{Error, Location, Warning, WarningKind};

use super::{Copy, SYNTHETIC, dataset, key, open, read, read_all, rows, sources};

/// The points of the synthetic dataset but those of the tiles `without`.
pub(super) fn others(without: &[&str]) -> Vec<super::Row> {
    let ept = open(&dataset(SYNTHETIC));
    let kept: Vec<PointCloud> = read(&ept, &sources(), &EptQuery::default())
        .unwrap()
        .into_iter()
        .filter(|(node, _)| !without.contains(&node.key().to_string().as_str()))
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
    sources: &lasrust_io::ByteSources,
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
    let skipped = ept.skipped().named;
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

/// More pages that are not there than are named, and than are asked for at
/// once (4,096, and a local hierarchy is walked twice): each is left out, and
/// the list and the warnings say how many there are.
#[test]
fn more_missing_pages_than_are_named_are_counted() {
    let copy = Copy::new("many-pages", SYNTHETIC);
    let mut page = r#"{"0-0-0-0":31"#.to_owned();
    for x in 0..9000 {
        page += &format!(r#","14-{x}-0-0":-1"#);
    }
    // The last of them is there.
    page += r#","14-9000-0-0":-1}"#;
    copy.page("0-0-0-0", &page);
    copy.page("14-9000-0-0", r#"{"14-9000-0-0":7}"#);
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    for _ in 0..2 {
        let nodes = ept.nodes(&sources(), &EptQuery::default()).unwrap();
        assert_eq!(super::keys(&nodes), ["0-0-0-0", "14-9000-0-0"]);
        let skipped = ept.skipped();
        assert_eq!((skipped.count(), skipped.other_pages), (9000, 8000));
        assert_eq!(skipped.named.len(), 1000);
        assert_eq!(skipped.named[999].key, key("14-999-0-0"));
        assert_eq!(of_skipped(&ept).len(), 4);
        assert_eq!(
            ept.warnings().last().unwrap().kind,
            WarningKind::OmittedInCatalog {
                kind: "UnitSkipped",
                count: 8996
            }
        );
    }
}

/// More tiles that are not there than are named: each is asked for and counted
/// once, however many chunks and repeated queries need it, the others with
/// their points; and a region whose only tile beside the root's is one of the
/// others is told that it lacks it.
#[test]
fn more_missing_tiles_than_are_named_are_counted() {
    let copy = Copy::new("many-tiles", SYNTHETIC);
    let mut page = r#"{"0-0-0-0":31"#.to_owned();
    for x in 0..1200 {
        page += &format!(r#","14-{x}-0-0":{x}"#);
    }
    copy.page("0-0-0-0", &(page + "}"));
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    let cube = ept.info().cube();
    let side = (cube[3] - cube[0]) / 16384.0;
    let at = |x: f64| EptQuery {
        region: Some(
            BoundingBox::new(
                cube[0] + side * (x + 0.4),
                cube[1] + side * 0.4,
                cube[0] + side * (x + 0.6),
                cube[1] + side * 0.6,
            )
            .unwrap(),
        ),
        depth: None,
    };
    let sources = sources();
    // The last cube: its tile and three that its slack touches. They come
    // first and are named, until 1,000 of lower keys are.
    let last = ept.nodes(&sources, &at(1199.0)).unwrap();
    let left_out = |nodes: &[EptNode]| -> Vec<_> {
        let out = nodes.iter().filter(|node| ept.is_left_out(node));
        out.map(|node| node.key().to_string()).collect()
    };
    assert!(left_out(&last).is_empty());
    assert_eq!(ept.tiles(&sources, &last).unwrap().count(), 1);
    let beside = ["14-1196-0-0", "14-1197-0-0", "14-1198-0-0", "14-1199-0-0"];
    let named = ept.skipped().named;
    assert_eq!(
        named.iter().map(|u| u.key.to_string()).collect::<Vec<_>>(),
        beside
    );
    for _ in 0..2 {
        let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
        // Two chunks that ask before either is given anything.
        let both = [0, 1].map(|_| ept.tiles(&sources, &nodes).unwrap());
        assert_eq!(both.into_iter().flatten().count(), 2);
        let skipped = ept.skipped();
        // The tile of no point is not asked for.
        assert_eq!((skipped.count(), skipped.other_tiles), (1199, 199));
        assert_eq!(skipped.other_tile_points, (1001..1200).sum::<u64>());
        assert_eq!(skipped.named.len(), 1000);
        assert_eq!(skipped.named[999].key, key("14-1000-0-0"));
        assert_eq!(left_out(&ept.nodes(&sources, &at(1199.0)).unwrap()), beside);
    }
}

/// Not decoded is missing too: a tile cut, a tile that is no LAZ file, one
/// whose points are damaged and whose header opens, a page that is no JSON
/// or says what has no meaning. In a local dataset that is whatever does not
/// begin as its unit does, too: no server sent something else in its place
/// (D163, D165).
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
        "<html>not here</html>",
        r#"{"1-1-0-0":53,"#,
        "[1,2]",
        r#"{"1-1-0-0":-1}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":-2}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":"706"}"#,
        r#"{"1-1-0-0":53,"2-2-0-0":706.5}"#,
        r#"{"1-1-0-0":53,"2-2-0-0x":706}"#,
        r#"{"1-1-0-0":53,"2-4-0-0":706}"#,
        r#"{"1-1-0-0":53,"32-0-0-0":706}"#,
        // Not below 1-1-0-0, or its own count left out: points that a query
        // would miss without a word.
        r#"{"1-1-0-0":53,"2-2-0-0":706,"2-1-0-0":639}"#,
        "{}",
        r#"{"error":"session expired"}"#,
        r#"{"2-2-0-0":706,"2-2-0-1":47,"2-2-1-0":548}"#,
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
    assert_eq!(ept.probe().0.key(), key("2-1-0-0"));
    assert_eq!(ept.skipped().count(), 1);
    assert_eq!(
        read_all(&ept).iter().map(PointCloud::len).sum::<usize>(),
        639
    );
    assert_eq!(ept.skipped().count(), 1);
}

/// The search for the probe tile ends after 16 tiles that do not serve
/// (D108), whatever pages lie between them: 15 are passed over; with 16, a
/// good one after them is not tried.
#[test]
fn the_search_for_the_probe_tile_ends_after_16_tiles() {
    let good = Copy::new("probes-good", SYNTHETIC).bytes("ept-data/2-1-0-1.laz");
    let empty = std::fs::read(super::golden::path(
        "tests/golden/laz/made/empty/laszip_formats_las1.4_pdrf6.laz",
    ))
    .unwrap();
    for (bad, opens) in [(15, true), (16, false), (17, false)] {
        for missing in [MissingUnits::Fail, MissingUnits::Skip] {
            // The first 4 in the root page, the others in that of 1-1-0-0.
            let tile = |i: usize| match i {
                0..4 => format!("5-0-0-{i}"),
                _ => format!("6-32-0-{i}"),
            };
            let list = |range: std::ops::Range<usize>| -> String {
                range.map(|i| format!(r#","{}":7"#, tile(i))).collect()
            };
            let root = format!(r#"{{"0-0-0-0":0,"1-1-0-0":-1{}}}"#, list(0..4));
            let below = format!(r#"{{"1-1-0-0":0{}}}"#, list(4..bad + 1));
            let copy = Copy::made(
                "probes",
                &[("0-0-0-0", &root), ("1-1-0-0", &below)],
                &[
                    (&tile(1), b"no tile".to_vec()),
                    (&tile(9), empty.clone()),
                    (&tile(bad), good.clone()),
                ],
            );
            let opened = EptDataset::open(&sources(), &copy.location(), missing);
            match opened {
                Ok(ept) => {
                    assert!(opens, "{bad}");
                    assert_eq!(ept.probe().0.key(), key(&tile(bad)));
                }
                Err(error) => {
                    assert!(!opens, "{bad}: {error}");
                    let text = error.to_string();
                    assert!(text.contains("none of the first 16 tiles"), "{text}");
                    assert!(text.contains("5-0-0-0.laz"), "{text}");
                }
            }
        }
    }
}

/// A file of the synthetic dataset.
fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(super::golden::path(SYNTHETIC).join(name)).unwrap()
}

/// The pages on the way to the probe tile: `read` of them hold no point, and
/// `gone`, whose keys come first, are not there. The last one read, or the root
/// page when there is none, lists the good tile.
pub(super) fn many_pages(name: &str, read: usize, gone: usize) -> Copy {
    let good = fixture("ept-data/2-1-0-1.laz");
    let tile = r#""13-0-0-0":7"#;
    let mut root = r#"{"0-0-0-0":0"#.to_owned();
    for x in 0..gone {
        root += &format!(r#","11-{x}-0-0":-1"#);
    }
    for x in 0..read {
        root += &format!(r#","12-{x}-0-0":-1"#);
    }
    if read == 0 {
        root += &format!(",{tile}");
    }
    let copy = Copy::made(
        name,
        &[("0-0-0-0", &format!("{root}}}"))],
        &[("13-0-0-0", good.clone())],
    );
    for x in 0..read {
        let mut page = format!(r#"{{"12-{x}-0-0":0"#);
        if x + 1 == read {
            // Below its own page.
            let key = format!("13-{}-0-0", 2 * x);
            page += &format!(r#","{key}":7"#);
            copy.write(&format!("ept-data/{key}.laz"), good.clone());
        }
        copy.page(&format!("12-{x}-0-0"), &(page + "}"));
    }
    copy
}

/// The search for the probe tile reads 1,000 pages, the root page among them,
/// and leaves out 16; it asks for none after them (D157), there or not. A tile
/// that the pages before list is still tried, and pages left out do not count
/// as read.
#[test]
fn the_search_for_the_probe_tile_ends_after_1000_pages() {
    for ((read, gone, opens), between) in [
        (999, 0, true),
        (1000, 0, false),
        (999, 15, true),
        (0, 16, true),
        (0, 17, false),
        (1, 15, true),
        (1, 16, false),
    ]
    .into_iter()
    .flat_map(|case| [(case, false), (case, true)])
    {
        let what = format!("{read} {gone} {between}");
        let copy = many_pages("probe-pages", read, gone);
        if between {
            // Two tiles that are not there, between the pages: the counts of
            // pages go on after them.
            let page = String::from_utf8(copy.bytes("ept-hierarchy/0-0-0-0.json")).unwrap();
            let page = page.replacen('{', r#"{"11-8-1-0":7,"12-500-1-0":7,"#, 1);
            copy.page("0-0-0-0", &page);
        }
        let opened = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip);
        if opens {
            let ept = opened.unwrap_or_else(|error| panic!("{what}: {error}"));
            assert_eq!(ept.probe().0.key().depth(), 13, "{what}");
            assert_eq!(ept.skipped().count(), gone as u64, "{what}");
            continue;
        }
        let error = opened.unwrap_err();
        assert!(matches!(error, Error::InvalidEpt { .. }), "{error:?}");
        assert!(!error.concerns_run(), "{error}");
        let text = error.to_string();
        assert!(text.contains("the dataset may be sound"), "{text}");
        assert_eq!(text.contains("could not be opened"), between, "{text}");
        if gone == 0 {
            assert!(text.contains("found in 1000 pages"), "{text}");
            assert!(!text.contains("left out"), "{text}");
        } else {
            assert!(text.contains("before 16 pages"), "{text}");
            assert!(
                text.contains("left out: 16, the first because: cannot open"),
                "{text}"
            );
            assert!(text.contains("11-0-0-0.json"), "{text}");
        }
    }
    // Without leave to skip, the first page that is not there ends it.
    let copy = many_pages("probe-pages", 1, 17);
    let error = EptDataset::open(&sources(), &copy.location(), MissingUnits::Fail).unwrap_err();
    assert!(error.is_not_found(), "{error}");
}

/// Short of the limits, a search that found no tile to try says so, and which
/// pages it could not look into.
#[test]
fn a_search_without_a_tile_names_the_pages_left_out() {
    let root = r#"{"0-0-0-0":0,"11-0-0-0":-1,"11-1-0-0":-1}"#;
    let copy = Copy::made("no-tile", &[("0-0-0-0", root)], &[]);
    let error = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("list no tile with points; pages"), "{text}");
    assert!(text.contains("left out: 2, the first because"), "{text}");
    assert!(text.contains("11-0-0-0.json"), "{text}");
}

/// The limits are those of the search: a query reads any number of pages.
#[test]
fn a_query_reads_more_pages_than_the_search() {
    let copy = many_pages("query-pages", 1100, 20);
    let root = String::from_utf8(copy.bytes("ept-hierarchy/0-0-0-0.json")).unwrap();
    copy.page("0-0-0-0", &root.replacen(":0", ":31", 1));
    copy.write("ept-data/0-0-0-0.laz", fixture("ept-data/0-0-0-0.laz"));
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    let nodes = ept.nodes(&sources(), &EptQuery::default()).unwrap();
    assert_eq!(super::keys(&nodes), ["0-0-0-0", "13-2198-0-0"]);
    assert_eq!(ept.skipped().count(), 20);
}

/// The longest tile that is read is a setting, for a local dataset too, the
/// probe tile included.
#[test]
fn the_longest_tile_is_a_setting() {
    let copy = Copy::new("setting", SYNTHETIC);
    let size = |tile: &str| copy.bytes(&format!("ept-data/{tile}.laz")).len() as u64;
    let longest = |max_tile_bytes| {
        let mut settings = lasrust_io::HttpSettings::default();
        settings.max_tile_bytes = max_tile_bytes;
        lasrust_io::ByteSources::new(settings, lasrust_io::Environment::default())
    };
    let (probe, tile) = (size("0-0-0-0"), size("2-1-1-0"));
    assert!(probe < tile);
    // 2-1-1-0 is the longest of all.
    let sources = longest(tile);
    let ept = EptDataset::open(&sources, &copy.location(), MissingUnits::Fail).unwrap();
    read(&ept, &sources, &EptQuery::default()).unwrap();
    let sources = longest(tile - 1);
    let ept = EptDataset::open(&sources, &copy.location(), MissingUnits::Fail).unwrap();
    let error = read(&ept, &sources, &EptQuery::default()).unwrap_err();
    assert!(error.is_too_long(), "{error}");
    let text = error.to_string();
    assert!(text.contains("2-1-1-0.laz"), "{text}");
    assert!(text.contains("max_tile_bytes"), "{text}");
    // One that is too long is passed over in the search for the probe tile.
    let copy = Copy::new("setting-probe", SYNTHETIC);
    let mut long = copy.bytes("ept-data/0-0-0-0.laz");
    long.resize(tile as usize + 1, 0);
    copy.write("ept-data/0-0-0-0.laz", long);
    let ept = EptDataset::open(&longest(tile), &copy.location(), MissingUnits::Fail).unwrap();
    assert_eq!(ept.probe().0.key(), key("1-0-0-0"));
    let sources = longest(10);
    let error = EptDataset::open(&sources, &copy.location(), MissingUnits::Skip).unwrap_err();
    assert!(error.to_string().contains("max_tile_bytes"), "{error}");
}

/// A page that is too long is not read in the search for the probe tile
/// either; and a tile that two pages list is one of the tiles tried.
#[test]
fn the_search_for_the_probe_tile_has_the_bounds_of_a_read() {
    let copy = Copy::made(
        "search",
        &[
            ("0-0-0-0", r#"{"1-0-0-0":-1,"2-0-0-0":5}"#),
            ("1-0-0-0", r#"{"1-0-0-0":5,"2-0-0-0":5}"#),
        ],
        &[],
    );
    let open = || EptDataset::open(&sources(), &copy.location(), MissingUnits::Fail).unwrap_err();
    let text = open().to_string();
    assert!(text.contains("none of the 2 tiles"), "{text}");
    // A hole, which takes no room on the disk.
    let page = std::fs::File::create(copy.path().join("ept-hierarchy/1-0-0-0.json")).unwrap();
    page.set_len(lasrust_io::ept::MAX_PAGE + 1).unwrap();
    let error = open();
    assert!(error.is_too_long(), "{error}");
}

/// D162: a page or a tile that is not there, is a directory or may not be opened
/// is of the unit: it is left out, or its error is one of a unit; as the first
/// tile that the search for the probe tile tries, it is passed over.
#[test]
fn a_unit_that_is_no_file_or_may_not_be_opened_is_missing() {
    const PROBE: &str = "ept-data/0-0-0-0.laz";
    for spoil in [
        |copy: &Copy, name: &str| copy.remove(name),
        |copy: &Copy, name: &str| {
            copy.remove(name);
            std::fs::create_dir(copy.path().join(name)).unwrap();
        },
        #[cfg(unix)]
        |copy: &Copy, name: &str| {
            use std::os::unix::fs::PermissionsExt;
            let path = copy.path().join(name);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Whoever may read everything, such as root, opens it.
            if std::fs::File::open(&path).is_ok() {
                copy.remove(name);
            }
        },
    ] {
        for (name, without) in [
            (PAGE, &BELOW[..]),
            (TILE, &["2-1-0-0"]),
            (PROBE, &["0-0-0-0"]),
        ] {
            let copy = Copy::new("no-file", SYNTHETIC);
            spoil(&copy, name);
            for missing in [MissingUnits::Fail, MissingUnits::Skip] {
                let ept = EptDataset::open(&sources(), &copy.location(), missing).unwrap();
                let probe = if name == PROBE { "1-0-0-0" } else { "0-0-0-0" };
                assert_eq!(ept.probe().0.key(), key(probe));
                match read(&ept, &sources(), &EptQuery::default()) {
                    Ok(clouds) => {
                        assert_eq!(missing, MissingUnits::Skip, "{name}");
                        assert_eq!(rows(clouds.iter().map(|(_, c)| c)), others(without));
                        assert_eq!(ept.skipped().count(), 1, "{name}");
                    }
                    Err(error) => {
                        assert_eq!(missing, MissingUnits::Fail, "{error}");
                        assert!(!error.concerns_run(), "{error}");
                    }
                }
            }
        }
    }
}

/// Every unit left out is listed, up to 1,000 of a kind; the warnings are
/// bounded sooner.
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
    assert_eq!(ept.probe().0.key(), key("1-1-0-0"));
    assert_eq!(rows(&read_all(&ept)), others(&gone));
    let listed: Vec<String> = ept
        .skipped()
        .named
        .iter()
        .map(|u| u.key.to_string())
        .collect();
    assert_eq!(listed, gone);
    let points: u64 = ept.skipped().named.iter().filter_map(|u| u.points).sum();
    assert_eq!(points, 31 + 71 + 639 + 7 + 847 + 53 + 706);
    let warnings = ept.warnings();
    assert_eq!(warnings.len(), 5, "{warnings:?}");
    assert_eq!(
        warnings[4].kind,
        WarningKind::OmittedInCatalog {
            kind: "UnitSkipped",
            count: 3
        }
    );
}

/// A tile that is left out is given to nobody afterwards, whoever asked for it
/// before (IO-17): one that can be read again later, and the probe tile, which
/// is in memory. A chunk that was given it earlier keeps it.
#[test]
fn a_tile_left_out_is_not_given_later() {
    let copy = Copy::new("given-later", SYNTHETIC);
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    let sources = sources();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let of = |name| *nodes.iter().find(|n| n.key() == key(name)).unwrap();

    let node = of("2-1-0-0");
    let path = "ept-data/2-1-0-0.laz";
    let bytes = copy.bytes(path);
    let ask = || ept.tiles(&sources, &[node]).unwrap();
    let (mut earlier, first, second) = (ask(), ask(), ask());
    let given = earlier.next().unwrap().unwrap();
    copy.remove(path);
    assert_eq!(first.count(), 0);
    assert!(ept.is_left_out(&node));
    copy.write(path, bytes);
    assert_eq!(second.count(), 0);
    assert_eq!(ask().count(), 0);
    let given = given.open().unwrap().unwrap();
    assert_eq!(given.point_count(), node.points());

    let probe = ept.probe().0;
    let ask = || ept.tiles(&sources, &[probe]).unwrap();
    let (mut first, second) = (ask(), ask());
    let tile = first.next().unwrap().unwrap().open().unwrap().unwrap();
    let error = Error::InvalidLas {
        location: "tile".to_owned(),
        offset: None,
        reason: "damaged".to_owned(),
    };
    tile.leave_out(error).unwrap();
    assert!(ept.is_left_out(&probe));
    assert_eq!(second.count(), 0);
    assert_eq!(ask().count(), 0);
    assert_eq!(ept.skipped().count(), 2);
}

/// Two chunks that asked for one bad tile before either opened it: it is
/// listed once, and warned of once.
#[test]
fn a_tile_that_two_chunks_ask_for_at_once_is_listed_once() {
    let copy = Copy::new("two-chunks", SYNTHETIC);
    copy.write(TILE, "no tile");
    let ept = EptDataset::open(&sources(), &copy.location(), MissingUnits::Skip).unwrap();
    let sources = sources();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let both = [0, 1].map(|_| ept.tiles(&sources, &nodes).unwrap());
    for tiles in both {
        let opened = tiles.filter_map(|tile| tile.unwrap().open().unwrap());
        assert_eq!(opened.count(), 9);
    }
    assert_eq!(ept.skipped().count(), 1);
    assert_eq!(of_skipped(&ept).len(), 1);
}
