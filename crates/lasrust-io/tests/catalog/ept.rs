//! An EPT dataset as the source of a run: what the catalog says of it against
//! what the golden files record for lasR, what it opens and keeps, and which
//! datasets it leaves out or refuses.

use std::path::{Path, PathBuf};

use lasrust_io::ept::{EptQuery, MissingUnits};
use lasrust_io::las::Selection;
use lasrust_io::{
    Catalog, CatalogOptions, CatalogSource, Error, Location, SourceKind, SpatialIndex, WarningKind,
};
use serde_json::{Value, json};

use super::golden::Manifest;
use super::{Scratch, build, fixture, golden, kinds, refused, sources, told};

const SYNTHETIC: &str = "synthetic/pdrf6/ept";
const MULTI: &str = "lasr/ept-test-multi";
const TWIN: &str = "synthetic/pdrf6/dataset.las";
/// The points of `0-0-0-0.laz`, the probe tile of the synthetic dataset.
const ROOT_POINTS: u64 = 31;

/// Copies a directory.
fn copy_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let to = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_all(&path, &to);
        } else {
            std::fs::copy(&path, &to).unwrap();
        }
    }
}

/// A copy of the synthetic dataset, with members of its `ept.json` replaced,
/// or taken out by `null`.
fn dataset(changes: Value) -> (Scratch, PathBuf) {
    let dir = Scratch::new();
    copy_all(&fixture(SYNTHETIC), &dir.0);
    let path = dir.0.join("ept.json");
    let mut info = golden::json(&path);
    for (name, value) in changes.as_object().unwrap() {
        if value.is_null() {
            info.as_object_mut().unwrap().remove(name);
        } else {
            info[name] = value.clone();
        }
    }
    dir.write("ept.json", info.to_string());
    (dir, path)
}

/// Datasets beside files and other datasets are sources in the order of the inputs, with
/// what each says of itself; one that is given twice is refused, whatever its names, and a
/// file at fault has its error before a dataset.
#[test]
fn datasets_are_sources_beside_files() {
    let (dir, moved) = dataset(json!({"points": "many"}));
    let (synthetic, multi) = (
        fixture(SYNTHETIC).join("ept.json"),
        fixture(MULTI).join("ept.json"),
    );
    let twin = fixture(TWIN);
    let catalog = build(&[&multi, &twin, &moved, &synthetic]).unwrap();
    let kinds_of: Vec<_> = (catalog.sources().iter())
        .map(|source| (source.ept().is_some(), source.point_count()))
        .collect();
    assert_eq!(
        kinds_of,
        [
            (true, Some(73_403)),
            (false, Some(3002)),
            (true, None),
            (true, Some(3002))
        ]
    );
    let of = |of: fn(&lasrust_core::BoundingBox) -> f64| {
        let all = catalog.sources().iter().map(|source| of(&source.bounds()));
        (
            all.clone().fold(f64::MAX, f64::min),
            all.fold(f64::MIN, f64::max),
        )
    };
    let bounds = catalog.bounds();
    assert_eq!(
        (bounds.xmin(), bounds.xmax()),
        (of(|b| b.xmin()).0, of(|b| b.xmax()).1)
    );
    assert_eq!(
        (bounds.ymin(), bounds.ymax()),
        (of(|b| b.ymin()).0, of(|b| b.ymax()).1)
    );
    assert_eq!(catalog.point_count(), None);
    // Its places stay, however often they are asked for.
    let told = catalog.warnings();
    assert!(told.iter().any(|w| w.location == Location::local(&moved)));
    assert_eq!(catalog.warnings(), told);

    let other = dir.0.join("ept-data").join("..").join("ept.json");
    for inputs in [[&moved, &moved], [&moved, &other]] {
        let message = refused(&inputs);
        assert!(
            message.contains("its points would count twice"),
            "{message}"
        );
    }
    let bad = dir.write("bad.las", "x");
    let broken = dir.0.join("broken");
    std::fs::create_dir(&broken).unwrap();
    let broken = broken.join("ept.json");
    std::fs::write(&broken, "x").unwrap();
    for (inputs, name) in [([&broken, &bad], "bad.las"), ([&twin, &broken], "broken")] {
        let message = refused(&inputs);
        assert!(message.contains(name), "{message}");
    }
}

fn only(catalog: &Catalog) -> &CatalogSource {
    match catalog.sources() {
        [source] => source,
        sources => panic!("{} sources", sources.len()),
    }
}

fn bounds(source: &CatalogSource) -> Value {
    let b = source.bounds();
    let [zmin, zmax] = source.z().unwrap();
    json!([b.xmin(), b.ymin(), zmin, b.xmax(), b.ymax(), zmax])
}

/// The two datasets of the corpus: `summarise_ept`, whose count is that of
/// the points in `boundsConforming`, 7 fewer than the dataset holds (V28),
/// and `summarise_ept_synthetic`. lasR's `area` is that of the box of its
/// catalog.
#[test]
fn a_dataset_gives_what_lasr_records() {
    for (case, relative, points, outside, code) in [
        ("summarise_ept", MULTI, 73_403, 7, 2949),
        ("summarise_ept_synthetic", SYNTHETIC, 3002, 0, 26917),
    ] {
        let summary = Manifest::load().case(case).result()[0]["summary"].clone();
        let path = fixture(relative).join("ept.json");
        let catalog = build(&[&path]).unwrap();
        let source = only(&catalog);
        assert_eq!(source.location(), &Location::local(path.clone()));
        assert_eq!(source.point_count(), Some(points));
        assert!(!source.is_counted());
        assert_eq!(catalog.point_count(), Some(points));
        assert_eq!(summary["npoints"], points - outside);
        assert_eq!(bounds(source), golden::json(&path)["boundsConforming"]);
        let b = catalog.bounds();
        assert_eq!(b, source.bounds());
        let area = (b.xmax() - b.xmin()) * (b.ymax() - b.ymin());
        let expected = summary["area"].as_f64().unwrap();
        assert!((area / expected - 1.0).abs() < 1e-12, "{area} {expected}");
        let crs = catalog.crs().unwrap();
        assert_eq!(crs.info().code, Some(code));
        assert_eq!(summary["crs"]["epsg"], code);
        assert_eq!(told(&catalog), []);
    }
}

/// What a file written from the dataset has by lasR, and the records of the
/// probe tile, the root here.
#[test]
fn the_probe_tile_gives_the_format_the_scale_and_the_records() {
    let case = Manifest::load().case("write_las_ept_whole");
    let header = &case.summary("ept_whole.laz")["header"];
    let input = [Location::local(fixture(MULTI).join("ept.json"))];
    let catalog = Catalog::build_with_records(&input, &sources()).unwrap();
    let source = only(&catalog);
    let scaling = source.scaling().unwrap();
    assert_eq!(json!(scaling.map(|s| s.scale())), header["scale"]);
    assert_eq!(json!(scaling.map(|s| s.offset())), header["offset"]);
    let format = source.point_format().unwrap().id();
    assert_eq!(json!(format), header["point_format"]);

    assert_eq!(source.kind(), Some(SourceKind::Ept));
    assert_eq!(source.index(), Some(SpatialIndex::Ept));
    assert_eq!(source.is_indexed(), Some(true));
    assert_eq!(source.version(), None);
    assert!(source.is_filled() && source.is_crs_known());
    let (node, _) = source.ept().unwrap().probe();
    let tile = fixture(MULTI).join(format!("ept-data/{}.laz", node.key()));
    let tile = Catalog::build_with_records(&[Location::local(tile)], &sources()).unwrap();
    let tile = only(&tile);
    assert_eq!(source.records(), tile.records());
    assert!(!source.records().unwrap().is_empty());
    assert_eq!(source.schema(), tile.schema());
    assert_eq!(source.gps_encoding(), tile.gps_encoding());
    assert!(source.gps_encoding().is_some());
    // A file has no dataset, and a catalog built without records none.
    assert!(tile.ept().is_none());
    let without = Catalog::build(&input, &sources()).unwrap();
    assert_eq!(only(&without).records(), None);
}

/// Without `boundsConforming`, or with one that means nothing, the box is the
/// cube of the octree (IO-42); without a cube there is no dataset (D71).
#[test]
fn the_box_is_the_conforming_one_or_the_cube() {
    let cube = json!([500000.0, 4400000.0, 196.0, 500064.0, 4400064.0, 260.0]);
    let (_dir, path) = dataset(json!({"boundsConforming": null}));
    let catalog = build(&[path]).unwrap();
    assert_eq!(bounds(only(&catalog)), cube);
    assert_eq!(told(&catalog), []);
    let inside_out = json!([500048, 4400000, 200, 500016, 4400032, 220]);
    let (_dir, path) = dataset(json!({"boundsConforming": inside_out}));
    let catalog = build(&[path]).unwrap();
    assert_eq!(bounds(only(&catalog)), cube);
    let field = "boundsConforming";
    let ignored = |field| {
        (
            "ept.json".to_owned(),
            WarningKind::EptFieldIgnored { field },
        )
    };
    assert_eq!(kinds(&told(&catalog)), [ignored(field)]);
    let (_dir, path) = dataset(json!({"bounds": inside_out}));
    let error = build(&[path]).unwrap_err();
    assert!(matches!(error, Error::InvalidEpt { .. }), "{error}");
}

/// A count that is not given is not known (D95), and one of 0 is none when a
/// tile with points is there, with a warning (D151).
#[test]
fn a_dataset_that_does_not_count_its_points() {
    let ignored = WarningKind::EptFieldIgnored { field: "points" };
    let ignored = [("ept.json".to_owned(), ignored)];
    for (points, warned) in [(json!(null), &[][..]), (json!(0), &ignored)] {
        let (_dir, path) = dataset(json!({"points": points}));
        let catalog = build(&[path]).unwrap();
        assert_eq!(only(&catalog).point_count(), None);
        assert_eq!(catalog.point_count(), None);
        assert_eq!(kinds(&told(&catalog)), warned);
    }
}

/// A dataset is empty when its whole hierarchy lists no point and nothing
/// says otherwise (IO-44): a page that is left out may list some.
#[test]
fn an_empty_dataset_is_left_out() {
    let empty = json!({"0-0-0-0": 0, "1-0-0-0": 0});
    let nested = json!({"0-0-0-0": 0, "1-1-0-0": -1});
    for points in [json!(0), json!(null)] {
        let (dir, path) = dataset(json!({"points": points}));
        dir.write("ept-hierarchy/0-0-0-0.json", empty.to_string());
        let text = refused(&[&path]);
        assert!(text.contains("every source holds zero points"), "{text}");
        dir.write("ept-hierarchy/0-0-0-0.json", nested.to_string());
        dir.write("ept-hierarchy/1-1-0-0.json", r#"{"1-1-0-0": 0}"#);
        let text = refused(&[&path]);
        assert!(text.contains("every source holds zero points"), "{text}");
        // Without that page, nobody knows.
        std::fs::remove_file(dir.0.join("ept-hierarchy/1-1-0-0.json")).unwrap();
        for missing in [MissingUnits::Fail, MissingUnits::Skip] {
            let options = CatalogOptions {
                missing,
                ..CatalogOptions::default()
            };
            let input = [Location::local(path.clone())];
            let error = Catalog::build_with(&input, &sources(), options).unwrap_err();
            assert!(!matches!(error, Error::Catalog { .. }), "{error}");
            let text = error.to_string();
            assert!(text.contains("1-1-0-0.json"), "{text}");
            if missing == MissingUnits::Skip {
                let expected = "ept.json: the pages of its hierarchy that were read list no tile \
                                with points; pages of it that were left out: 1, the first \
                                because: cannot open ";
                assert!(text.contains(expected), "{text}");
            }
        }
    }
    // It counts points that its hierarchy does not list.
    let (dir, path) = dataset(json!({}));
    dir.write("ept-hierarchy/0-0-0-0.json", empty.to_string());
    let text = refused(&[&path]);
    assert!(text.contains("it counts 3002 points"), "{text}");
}

/// A dataset whose search for a tile ends at a limit of pages (D157) is not
/// known to be empty, although no tile was tried, and is refused; one whose
/// pages were all read is empty, up to the 1,000th.
#[test]
fn a_search_that_met_a_limit_shows_no_empty_dataset() {
    for (read, gone, says) in [
        (999, 0, None),
        (1000, 0, Some("was found in 1000 pages of its hierarchy")),
        (0, 16, Some("pages of it that were left out: 16")),
        (0, 17, Some("was found before 16 pages of its hierarchy")),
    ] {
        for points in [json!(0), json!(null)] {
            let (dir, path) = dataset(json!({"points": points}));
            let mut root = json!({"0-0-0-0": 0});
            for x in 0..read {
                let key = format!("12-{x}-0-0");
                root[&key] = json!(-1);
                let page = json!({key.as_str(): 0}).to_string();
                dir.write(&format!("ept-hierarchy/{key}.json"), page);
            }
            for x in 0..gone {
                root[format!("11-{x}-0-0")] = json!(-1);
            }
            dir.write("ept-hierarchy/0-0-0-0.json", root.to_string());
            let options = CatalogOptions {
                missing: MissingUnits::Skip,
                ..CatalogOptions::default()
            };
            let input = [Location::local(path)];
            let error = Catalog::build_with(&input, &sources(), options).unwrap_err();
            let text = error.to_string();
            let Some(says) = says else {
                assert!(matches!(error, Error::Catalog { .. }), "{text}");
                assert!(text.contains("every source holds zero points"), "{text}");
                continue;
            };
            assert!(matches!(error, Error::InvalidEpt { .. }), "{text}");
            assert!(text.contains(says), "{text}");
        }
    }
}

/// Pages that were left out are told beside the tiles that do not serve.
#[test]
fn pages_left_out_are_told_when_no_tile_serves() {
    let (dir, path) = dataset(json!({}));
    let page = json!({"0-0-0-0": 9, "1-1-0-0": -1, "1-1-1-0": -1});
    dir.write("ept-hierarchy/0-0-0-0.json", page.to_string());
    std::fs::remove_file(dir.0.join("ept-hierarchy/1-1-0-0.json")).unwrap();
    std::fs::remove_file(dir.0.join("ept-data/0-0-0-0.laz")).unwrap();
    let options = CatalogOptions {
        missing: MissingUnits::Skip,
        ..CatalogOptions::default()
    };
    let input = [Location::local(path)];
    let error = Catalog::build_with(&input, &sources(), options).unwrap_err();
    let text = error.to_string();
    let parts = [
        "none of the 1 tiles that its hierarchy lists with points gives the schema",
        "0-0-0-0.laz",
        "; pages of it that were left out: 2, the first because: cannot open ",
        "1-1-0-0.json",
    ];
    let found: Vec<_> = parts.iter().map(|part| text.find(part)).collect();
    assert!(
        found.iter().all(Option::is_some) && found.is_sorted(),
        "{text}"
    );
}

/// A directory gives its `.las` and `.laz` files (IO-43): an `ept.json` in it
/// is passed over, as in lasR, and named when there is nothing else.
#[test]
fn a_directory_that_holds_a_dataset_is_not_one() {
    let (dir, path) = dataset(json!({}));
    let text = refused(&[&dir.0]);
    assert!(text.contains("hold no LAS or LAZ file"), "{text}");
    assert!(text.ends_with(&path.display().to_string()), "{text}");
    dir.copy(TWIN, "twin.las");
    let catalog = build(&[&dir.0]).unwrap();
    assert_eq!(only(&catalog).kind(), Some(SourceKind::Las));
}

/// The warnings of a dataset are those of its catalog, also those that come
/// while its tiles are read, after the ones given before.
#[test]
fn the_catalog_gives_the_warnings_of_its_dataset() {
    let long = format!("PROJCS[\"{}\"]", "x".repeat(100_000));
    let (dir, path) = dataset(json!({"srs": {"wkt": long}}));
    // Each of the 10 tiles holds a point fewer than the hierarchy counts.
    for page in ["0-0-0-0", "1-1-0-0"] {
        let name = format!("ept-hierarchy/{page}.json");
        let mut nodes = golden::json(&dir.0.join(&name));
        for (_, count) in nodes.as_object_mut().unwrap() {
            if let Some(n @ 1..) = count.as_u64() {
                *count = json!(n + 1);
            }
        }
        dir.write(&name, nodes.to_string());
    }
    let sources = sources();
    let catalog = Catalog::build(&[Location::local(path)], &sources).unwrap();
    let before = catalog.warnings();
    let length = long.len() as u64;
    let unparsed = WarningKind::WktNotParsed {
        feature: None,
        length,
    };
    // The probe tile, the root, was opened: what is wrong with it is known.
    let root = WarningKind::TileCountDiffers {
        listed: ROOT_POINTS + 1,
        held: ROOT_POINTS,
    };
    assert_eq!(
        kinds(&before),
        [
            ("ept.json".to_owned(), unparsed),
            ("0-0-0-0.laz".to_owned(), root),
        ]
    );
    assert_eq!(catalog.crs().unwrap().wkt(), Some(long.as_bytes()));
    let dataset = only(&catalog).ept().unwrap();
    let nodes = dataset.nodes(&sources, &EptQuery::default()).unwrap();
    for tile in dataset.tiles(&sources, &nodes).unwrap() {
        let tile = tile.unwrap().open().unwrap().unwrap();
        tile.read_whole(&Selection::all()).unwrap();
    }
    let after = catalog.warnings();
    assert_eq!(after[..2], before);
    let mut names: Vec<_> = after[2..].iter().map(|w| w.kind.name()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names, ["EptCountDiffers", "TileCountDiffers"]);
    let omitted = WarningKind::OmittedInCatalog {
        kind: "TileCountDiffers",
        count: 6,
    };
    let totals: Vec<_> = catalog.totals().into_iter().map(|w| w.kind).collect();
    assert_eq!(totals, [omitted]);
}

/// What is wrong with the probe tile is told when the catalog is built, as it
/// is of a file (IO-47), and once: in its header, in its extended records,
/// which a CRS in an ordinary one leaves unread, and in its chunk table.
#[test]
fn the_catalog_tells_what_is_wrong_with_the_probe_tile() {
    let records = |bytes: &mut Vec<u8>| {
        let present = u32::from_le_bytes(bytes[100..104].try_into().unwrap());
        assert_eq!(present, 3);
        bytes[100..104].copy_from_slice(&6u32.to_le_bytes());
    };
    // A key directory that counts 3 keys and holds none, after the 64 KiB
    // with which a file is opened.
    let extended = |bytes: &mut Vec<u8>| {
        bytes.resize(70 << 10, 0);
        bytes[235..243].copy_from_slice(&(70u64 << 10).to_le_bytes());
        bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
        bytes.extend(b"\0\0LASF_Projection\0");
        bytes.extend(34735u16.to_le_bytes());
        bytes.extend(8u64.to_le_bytes());
        bytes.extend([0; 32]);
        bytes.extend([1u16, 1, 0, 3].iter().flat_map(|w| w.to_le_bytes()));
    };
    let table = |bytes: &mut Vec<u8>| {
        let points = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        bytes[points..points + 8].copy_from_slice(&(points as u64).to_le_bytes());
    };
    let cut = |bytes: &mut Vec<u8>| {
        let points = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        let table = i64::from_le_bytes(bytes[points..points + 8].try_into().unwrap());
        bytes.truncate(table as usize);
    };
    type Damage<'a> = &'a dyn Fn(&mut Vec<u8>);
    let cases: [(&str, Damage<'_>); 4] = [
        ("MissingRecords", &records),
        ("GeoKeysTruncated", &extended),
        ("LazSequential", &table),
        ("LazCutShort", &cut),
    ];
    for (name, damage) in cases {
        let (dir, path) = dataset(json!({}));
        let tile = dir.0.join("ept-data/0-0-0-0.laz");
        let mut bytes = std::fs::read(&tile).unwrap();
        damage(&mut bytes);
        std::fs::write(&tile, bytes).unwrap();
        let sources = sources();
        let input = [Location::local(path)];
        let catalog = Catalog::build_with_records(&input, &sources).unwrap();
        let before = kinds(&told(&catalog));
        // The units of a tile are listed with it: a table that is not there
        // is told with what it means for them (IO-29).
        let names: Vec<_> = before.iter().map(|(f, k)| (f.as_str(), k.name())).collect();
        let mut expected = vec![("0-0-0-0.laz", name)];
        if name == "LazCutShort" {
            expected.push(("0-0-0-0.laz", "LazSequential"));
        }
        assert_eq!(names, expected);
        if name != "LazSequential" {
            // Its table is read with its points.
            let alone = Catalog::build_with_records(&[Location::local(tile)], &sources).unwrap();
            assert_eq!(kinds(&told(&alone)), before[..1]);
        }
        let dataset = only(&catalog).ept().unwrap();
        let nodes = dataset.nodes(&sources, &EptQuery::default()).unwrap();
        for tile in dataset.tiles(&sources, &nodes[..1]).unwrap() {
            let tile = tile.unwrap().open().unwrap().unwrap();
            let cloud = tile.read_whole(&Selection::all()).unwrap().unwrap();
            assert_eq!(cloud.len() as u64, ROOT_POINTS);
        }
        assert_eq!(kinds(&told(&catalog)), before);
    }
}

/// What may be missing of the dataset is said when the catalog is built, and
/// holds for the search of the probe tile and for the queries after it.
#[test]
fn the_dataset_is_opened_with_the_leave_to_skip() {
    let (dir, path) = dataset(json!({}));
    std::fs::remove_file(dir.0.join("ept-hierarchy/1-1-0-0.json")).unwrap();
    let input = [Location::local(path)];
    let query = EptQuery::default();
    let catalog = Catalog::build(&input, &sources()).unwrap();
    let dataset = only(&catalog).ept().unwrap();
    assert!(
        dataset
            .nodes(&sources(), &query)
            .unwrap_err()
            .is_not_found()
    );
    let options = CatalogOptions {
        missing: MissingUnits::Skip,
        ..CatalogOptions::default()
    };
    let catalog = Catalog::build_with(&input, &sources(), options).unwrap();
    let dataset = only(&catalog).ept().unwrap();
    dataset.nodes(&sources(), &query).unwrap();
    let warnings = catalog.warnings();
    assert!(
        matches!(&warnings[..], [w] if matches!(w.kind, WarningKind::UnitSkipped { .. })),
        "{warnings:?}"
    );
}

#[cfg(feature = "remote")]
mod remote {
    use lasrust_io::{ByteSources, Environment, HttpSettings};

    use super::super::remote::{asked, s3_sources};
    use super::super::test_server::{Fault, TestServer};
    use super::*;

    fn quick() -> ByteSources {
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = std::time::Duration::from_millis(1);
        ByteSources::new(settings, Environment::default())
    }

    fn input(server: &TestServer) -> [Location; 1] {
        [Location::parse(&server.url("/d/ept.json?sig=secret")).unwrap()]
    }

    fn serve() -> TestServer {
        let server = TestServer::start();
        for name in [
            "ept.json",
            "ept-hierarchy/0-0-0-0.json",
            "ept-hierarchy/1-1-0-0.json",
            "ept-data/0-0-0-0.laz",
            "ept-data/1-0-0-0.laz",
        ] {
            let bytes = std::fs::read(fixture(SYNTHETIC).join(name)).unwrap();
            server.put(&format!("/d/{name}"), bytes.clone());
            server.put(&format!("/bucket/d/{name}"), bytes);
        }
        server
    }

    /// The first tile of the synthetic dataset, its root, serves: `ept.json`,
    /// the root page and the tile, a request each, over HTTP and on S3. What
    /// was read is not asked for again by a query, nor by the records.
    #[test]
    fn a_dataset_takes_three_requests() {
        let server = serve();
        let local = build(&[fixture(SYNTHETIC).join("ept.json")]).unwrap();
        let s3 = [Location::parse("s3://bucket/d/ept.json").unwrap()];
        for (input, sources, prefix, signed) in [
            (input(&server), quick(), "/d", false),
            (s3, s3_sources(&server), "/bucket/d", true),
        ] {
            let before = server.seen().len();
            let catalog = Catalog::build_with_records(&input, &sources).unwrap();
            let expected = [
                "ept-data/0-0-0-0.laz",
                "ept-hierarchy/0-0-0-0.json",
                "ept.json",
            ]
            .map(|name| (format!("{prefix}/{name}"), signed));
            assert_eq!(asked(&server, before), expected);
            let (source, local) = (only(&catalog), only(&local));
            assert_eq!(bounds(source), bounds(local));
            assert_eq!(source.point_count(), local.point_count());
            assert_eq!(source.schema(), local.schema());
            assert_eq!(source.crs(), local.crs());
            assert_eq!(told(&catalog), []);
            catalog.fill_all(&sources).unwrap();
            let dataset = source.ept().unwrap();
            let root = EptQuery {
                depth: Some(0),
                ..EptQuery::default()
            };
            let nodes = dataset.nodes(&sources, &root).unwrap();
            assert_eq!(dataset.tiles(&sources, &nodes).unwrap().count(), 1);
            assert_eq!(asked(&server, before).len(), 3);
        }
    }

    /// The error of the dataset is the error of the catalog: a file that is
    /// not there, the end of the search for the probe tile (D108), which
    /// takes 16 tiles and no more, and the end of the run.
    #[test]
    fn errors_pass_as_they_are() {
        let server = TestServer::start();
        let error = Catalog::build(&input(&server), &quick()).unwrap_err();
        assert!(error.is_not_found(), "{error}");
        assert!(!error.to_string().contains("secret"), "{error}");

        let server = serve();
        let nodes: serde_json::Map<String, Value> =
            (0..32).map(|x| (format!("5-{x}-0-0"), json!(9))).collect();
        server.put(
            "/d/ept-hierarchy/0-0-0-0.json",
            Value::from(nodes).to_string(),
        );
        for missing in [MissingUnits::Fail, MissingUnits::Skip] {
            let before = server.seen().len();
            let options = CatalogOptions {
                missing,
                ..CatalogOptions::default()
            };
            let error = Catalog::build_with(&input(&server), &quick(), options).unwrap_err();
            let text = error.to_string();
            assert!(text.contains("none of the first 16 tiles"), "{text}");
            assert!(!text.contains("secret"), "{text}");
            assert_eq!(asked(&server, before).len(), 2 + 16);
        }

        let sources = quick();
        sources.cancel();
        let error = Catalog::build(&input(&serve()), &sources).unwrap_err();
        assert!(error.ended_run(), "{error}");
    }

    /// A failure that passes is retried, and one that lasts longer than the
    /// retries ends the catalog: another tile must not take the place.
    #[test]
    fn a_server_that_fails_does_not_choose_the_schema() {
        let server = serve();
        server.faults("/d/ept-data/0-0-0-0.laz", [Fault::Status(503)]);
        assert_eq!(
            told(&Catalog::build(&input(&server), &quick()).unwrap()),
            []
        );
        server.faults("/d/ept-data/0-0-0-0.laz", vec![Fault::Status(503); 6]);
        let options = CatalogOptions {
            missing: MissingUnits::Skip,
            ..CatalogOptions::default()
        };
        let error = Catalog::build_with(&input(&server), &quick(), options).unwrap_err();
        assert!(error.to_string().contains("0-0-0-0.laz"), "{error}");
    }
}
