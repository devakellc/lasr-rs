//! Datasets over HTTP, from the local test server: requests and bytes, never
//! time.

use std::collections::BTreeMap;
use std::time::Duration;

use lasrust_io::ept::{EptDataset, EptQuery, EptUnit, MAX_INFO, MAX_PAGE, MissingUnits};
use lasrust_io::las::Selection;
use lasrust_io::{ByteSources, Environment, Error, Failure, HttpSettings, Location, Units};

use super::missing::{BELOW, one_unit_missing, others};
use super::test_server::{Fault, TestServer};
use super::{Copy, SYNTHETIC, golden, key, read, rows};

/// What a signed URL carries, which no message may show (IO-4).
const QUERY: &str = "X-Sig=S3CR3Tabc%2Fdef&token=T0K3N";

/// Byte sources whose retries wait a millisecond or so.
fn quick() -> ByteSources {
    let mut settings = HttpSettings::default();
    settings.scheduler.backoff = Duration::from_millis(1);
    ByteSources::new(settings, Environment::default())
}

/// The `ept.json` of the dataset a server serves, by a signed URL with user
/// information.
fn signed(server: &TestServer) -> Location {
    let url = server
        .url(&format!("/ept.json?{QUERY}"))
        .replace("://", "://someone:PASSW0RD@");
    Location::parse(&url).unwrap()
}

/// The same by a URL without a query string.
fn unsigned(server: &TestServer) -> Location {
    Location::parse(&server.url("/ept.json")).unwrap()
}

fn serve(copy: &Copy) -> TestServer {
    let server = TestServer::start();
    server.serve_dir(copy.path());
    server
}

/// How often each path was asked for, every request with the query string of
/// `ept.json` (IO-3) and for the whole object (IO-40).
fn requests(server: &TestServer) -> BTreeMap<String, usize> {
    let mut paths = BTreeMap::new();
    for seen in server.seen() {
        assert_eq!(seen.target.split_once('?').unwrap().1, QUERY);
        assert_eq!(seen.header("Range"), None, "{}", seen.target);
        *paths.entry(seen.path().to_owned()).or_default() += 1;
    }
    paths
}

/// That a text shows nothing of the query string or the user information.
fn is_clean(text: &str) {
    for secret in ["S3CR3T", "T0K3N", "X-Sig", "token", "PASSW0RD", "someone"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

/// The dataset read remotely equals the local one; each of its 13 files is
/// one request, the probe tile, which stays in memory, included.
#[test]
fn a_dataset_costs_one_request_a_file() {
    let server = TestServer::start();
    server.serve_dir(golden::path(SYNTHETIC));
    let sources = quick();
    let ept = EptDataset::open(&sources, &signed(&server), MissingUnits::Fail).unwrap();
    let opened: Vec<String> = requests(&server).into_keys().collect();
    assert_eq!(
        opened,
        [
            "/ept-data/0-0-0-0.laz",
            "/ept-hierarchy/0-0-0-0.json",
            "/ept.json"
        ]
    );
    let read_rows = || {
        let read = read(&ept, &sources, &EptQuery::default()).unwrap();
        rows(read.iter().map(|(_, cloud)| cloud))
    };
    assert_eq!(read_rows(), others(&[]));
    let paths = requests(&server);
    assert_eq!(paths.len(), 13, "{paths:?}");
    assert!(paths.values().all(|&n| n == 1), "{paths:?}");
    let counts = sources.counts().total;
    assert_eq!((counts.metadata.requests, counts.points.requests), (3, 10));
    let size = |names: &[&str]| -> u64 {
        let size = |name: &&str| {
            let path = golden::path(&format!("{SYNTHETIC}/{name}"));
            std::fs::metadata(path).unwrap().len()
        };
        names.iter().map(size).sum()
    };
    let metadata = [
        "ept.json",
        "ept-hierarchy/0-0-0-0.json",
        "ept-hierarchy/1-1-0-0.json",
    ];
    assert_eq!(counts.metadata.bytes, size(&metadata));
    // Again: the tiles alone, without the probe tile.
    assert_eq!(read_rows(), others(&[]));
    let counts = sources.counts().total;
    assert_eq!((counts.metadata.requests, counts.points.requests), (3, 19));
    // The first gave its text back once it was parsed (D135): a second dataset
    // of the same URL asks for what it needs to open.
    EptDataset::open(&sources, &signed(&server), MissingUnits::Fail).unwrap();
    assert_eq!(sources.counts().total.metadata.requests, 5);
}

/// A query reads the pages it reaches and the tiles it selects, and no other.
#[test]
fn a_query_asks_for_what_it_selects() {
    let server = TestServer::start();
    server.serve_dir(golden::path(SYNTHETIC));
    let sources = quick();
    let ept = EptDataset::open(&sources, &signed(&server), MissingUnits::Fail).unwrap();
    let region =
        lasrust_core::grid::BoundingBox::new(500_016.5, 4_400_020.0, 500_020.0, 4_400_021.0);
    let query = EptQuery {
        region: Some(region.unwrap()),
        depth: None,
    };
    read(&ept, &sources, &query).unwrap();
    let paths: Vec<String> = requests(&server).into_keys().collect();
    assert_eq!(
        paths,
        [
            "/ept-data/0-0-0-0.laz",
            "/ept-data/1-0-0-0.laz",
            "/ept-data/2-1-1-0.laz",
            "/ept-data/2-1-1-1.laz",
            "/ept-hierarchy/0-0-0-0.json",
            "/ept.json"
        ]
    );
}

#[test]
fn a_missing_tile_fails_or_is_listed_with_its_count() {
    let copy = Copy::new("http-tile", SYNTHETIC);
    copy.remove("ept-data/2-1-0-0.laz");
    let server = serve(&copy);
    let skipped = one_unit_missing(
        &quick(),
        &signed(&server),
        EptUnit::Tile,
        "2-1-0-0.laz",
        Some(639),
        &["2-1-0-0"],
    );
    is_clean(&format!("{skipped:?}"));
    // The run that failed, and the one that skipped it: once each, the
    // second read of the latter leaving out what it knows is missing.
    assert_eq!(requests(&server)["/ept-data/2-1-0-0.laz"], 2);
}

#[test]
fn a_missing_page_fails_or_is_listed_without_count() {
    let copy = Copy::new("http-page", SYNTHETIC);
    copy.remove("ept-hierarchy/1-1-0-0.json");
    let server = serve(&copy);
    let skipped = one_unit_missing(
        &quick(),
        &signed(&server),
        EptUnit::Page,
        "1-1-0-0.json",
        None,
        &BELOW,
    );
    is_clean(&format!("{skipped:?}"));
    assert_eq!(requests(&server)["/ept-hierarchy/1-1-0-0.json"], 2);
}

#[test]
fn a_missing_root_page_always_fails() {
    let copy = Copy::new("http-root", SYNTHETIC);
    copy.remove("ept-hierarchy/0-0-0-0.json");
    let server = serve(&copy);
    for missing in [MissingUnits::Fail, MissingUnits::Skip] {
        let error = EptDataset::open(&quick(), &signed(&server), missing).unwrap_err();
        assert!(error.is_not_found(), "{error}");
        is_clean(&format!("{error} {error:?}"));
    }
}

/// The probe tile does not depend on what a server answers now: a failure that
/// may pass is an error, whatever may be missing, and so is a refusal of a
/// signed link, whose signature may have expired (D93, D149, D154). A tile that
/// is not there or may not be read is passed over. Nor is a page or a tile left
/// out of a query for such an error: the query ends with it, and the same
/// dataset is read whole once the server answers again.
#[test]
fn a_server_that_fails_does_not_choose_the_probe_tile() {
    const PROBE: &str = "/ept-data/0-0-0-0.laz";
    let copy = Copy::new("http-faults", SYNTHETIC);
    let down = || vec![Fault::Status(503); 6];
    for missing in [MissingUnits::Fail, MissingUnits::Skip] {
        for (faults, words) in [
            (down(), "503"),
            (vec![Fault::Status(403)], "may have expired"),
            (vec![Fault::Status(401)], "may have expired"),
        ] {
            let server = serve(&copy);
            let asked = faults.len();
            server.faults(PROBE, faults);
            let error = EptDataset::open(&quick(), &signed(&server), missing).unwrap_err();
            assert!(error.concerns_run(), "{error}");
            let text = error.to_string();
            assert!(
                text.contains("0-0-0-0.laz") && text.contains(words),
                "{text}"
            );
            is_clean(&format!("{text} {error:?}"));
            let paths = requests(&server);
            assert_eq!(paths[PROBE], asked);
            assert_eq!(paths.len(), 3, "{paths:?}");
        }
        // One that is not there, or that may not be read by a link without a
        // signature, is passed over.
        for (status, link) in [(404, signed as fn(&_) -> _), (403, unsigned)] {
            let server = serve(&copy);
            server.faults(PROBE, [Fault::Status(status)]);
            let ept = EptDataset::open(&quick(), &link(&server), missing).unwrap();
            assert_eq!(ept.probe().0.key(), key("1-0-0-0"), "{status}");
        }
    }
    let server = serve(&copy);
    let sources = quick();
    let ept = EptDataset::open(&sources, &signed(&server), MissingUnits::Skip).unwrap();
    for unit in ["/ept-hierarchy/1-1-0-0.json", "/ept-data/2-1-1-0.laz"] {
        for (faults, failure) in [
            (down(), Failure::Throttled),
            (vec![Fault::Drop; 6], Failure::ConnectionLost),
            (vec![Fault::Status(403)], Failure::Final),
        ] {
            server.faults(unit, faults);
            let error = read(&ept, &sources, &EptQuery::default()).unwrap_err();
            assert_eq!(error.failure(), Some(failure), "{error}");
            assert!(error.concerns_run(), "{error}");
            is_clean(&format!("{error} {error:?}"));
            assert_eq!(ept.skipped().count(), 0, "{error}");
        }
    }
    let clouds = read(&ept, &sources, &EptQuery::default()).unwrap();
    assert_eq!(rows(clouds.iter().map(|(_, c)| c)), others(&[]));
    assert_eq!(ept.skipped().count(), 0);
}

/// An error of the run met among units that the search for the probe tile
/// passes over ends it there with that error (D157): it is none of the 16 tiles
/// or pages that may be left out, and nothing after it is asked for.
#[test]
fn an_error_of_the_run_ends_the_search_in_the_middle() {
    for (unit, end) in [("ept-hierarchy", ".json"), ("ept-data", ".laz")] {
        let points = if unit == "ept-data" { 7 } else { -1 };
        let listed: Vec<String> = (1..=20)
            .map(|x| format!("\"9-{x}-0-0\":{points}"))
            .collect();
        let copy = Copy::new(&format!("http-middle-{unit}"), SYNTHETIC);
        copy.page("0-0-0-0", &format!("{{{}}}", listed.join(",")));
        for at in [1, 8, 16] {
            for (faults, words) in [
                (vec![Fault::Status(503); 6], "503"),
                (vec![Fault::Status(403)], "may have expired"),
            ] {
                let server = serve(&copy);
                let asked = faults.len();
                server.faults(&format!("/{unit}/9-{at}-0-0{end}"), faults);
                let location = signed(&server);
                let error = EptDataset::open(&quick(), &location, MissingUnits::Skip).unwrap_err();
                assert!(error.concerns_run(), "{error}");
                let text = error.to_string();
                let name = format!("9-{at}-0-0{end}");
                assert!(text.contains(&name) && text.contains(words), "{text}");
                // The ept.json, the root page, and those before it, which are
                // not there.
                assert_eq!(server.seen().len(), 2 + at - 1 + asked, "{text}");
            }
        }
    }
}

/// A server that sends an `ept.json` without end, or announces a page or a
/// tile longer than any that is read, does not fill the memory: the first is
/// left after the most that is read, the others before their body. None is
/// asked for again. A page or a tile is then a unit that cannot be read.
#[test]
fn files_without_end_are_refused() {
    let copy = Copy::new("http-endless", SYNTHETIC);
    let server = serve(&copy);
    let location = signed(&server);
    let sources = quick();
    server.faults("/ept.json", [Fault::Endless]);
    let error = EptDataset::open(&sources, &location, MissingUnits::Skip).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("more than the 16777216 bytes that are read of it"),
        "{text}"
    );
    assert_eq!(sources.counts().total.metadata.bytes, MAX_INFO + 1);
    assert_eq!(requests(&server)["/ept.json"], 1);

    let sources = quick();
    let ept = EptDataset::open(&sources, &location, MissingUnits::Skip).unwrap();
    server.faults(
        "/ept-hierarchy/1-1-0-0.json",
        [Fault::ContentLength(MAX_PAGE + 1)],
    );
    server.faults(
        "/ept-data/2-1-1-0.laz",
        [Fault::ContentLength((64 << 20) + 1)],
    );
    let clouds = read(&ept, &sources, &EptQuery::default()).unwrap();
    let mut without = vec!["2-1-1-0"];
    without.extend(BELOW);
    assert_eq!(rows(clouds.iter().map(|(_, c)| c)), others(&without));
    let skipped = ept.skipped().named;
    assert_eq!(skipped.len(), 2);
    assert!(
        skipped[0].reason.contains("33554433 bytes long"),
        "{skipped:?}"
    );
    assert!(
        skipped[1].reason.contains("67108865 bytes long"),
        "{skipped:?}"
    );
    // A tile has a setting, which its error names; a page has none.
    let named: Vec<_> = skipped
        .iter()
        .map(|unit| unit.reason.contains("max_tile_bytes"))
        .collect();
    assert_eq!(named, [false, true], "{skipped:?}");
    let paths = requests(&server);
    assert_eq!(paths["/ept-hierarchy/1-1-0-0.json"], 1);
    assert_eq!(paths["/ept-data/2-1-1-0.laz"], 1);
}

/// When every tile may not be read, opening sends 18 requests and no more:
/// `ept.json`, the root page, and the first 16 tiles. Behind a signature that
/// expired it ends at the first tile (D154).
#[test]
fn tiles_that_are_all_refused_end_the_opening() {
    let copy = Copy::new("http-refused", SYNTHETIC);
    let page: Vec<String> = (0..500)
        .map(|i| format!(r#""9-{}-{}-0":7"#, i / 50, i % 50))
        .collect();
    copy.page("0-0-0-0", &format!("{{{}}}", page.join(",")));
    for (link, words, run, asked) in [
        (
            unsigned as fn(&_) -> _,
            "none of the first 16 tiles",
            false,
            18,
        ),
        (signed, "may have expired", true, 3),
    ] {
        let server = serve(&copy);
        server.faults_any([Fault::Pass, Fault::Pass]);
        server.faults_any(vec![Fault::Status(403); 600]);
        let error = EptDataset::open(&quick(), &link(&server), MissingUnits::Skip).unwrap_err();
        assert_eq!(error.concerns_run(), run, "{error}");
        let text = error.to_string();
        assert!(text.contains(words) && text.contains("403"), "{text}");
        is_clean(&text);
        assert_eq!(server.seen().len(), asked, "{text}");
    }
}

/// The page after the 1,000 that the search for the probe tile reads, and after
/// the 16 that it leaves out, is not asked for (D157).
#[test]
fn no_page_is_asked_for_beyond_the_limits_of_the_search() {
    for (read, gone, asked) in [(1005, 0, 1000), (3, 20, 1 + 16)] {
        let copy = super::missing::many_pages("http-probe-pages", read, gone);
        let server = serve(&copy);
        let error = EptDataset::open(&quick(), &signed(&server), MissingUnits::Skip).unwrap_err();
        assert!(error.to_string().contains("may be sound"), "{error}");
        is_clean(&error.to_string());
        // And the ept.json.
        assert_eq!(server.seen().len(), asked + 1);
    }
}

/// The west of the synthetic dataset, which the page of 1-1-0-0 is not in.
fn west() -> EptQuery {
    let (x, y) = (500_000.0, 4_400_000.0);
    let region = lasrust_core::grid::BoundingBox::new(x, y, x + 31.0, y + 64.0);
    EptQuery {
        region: Some(region.unwrap()),
        depth: None,
    }
}

/// No query string and no user information in anything a dataset prints, its
/// debugging output included (IO-4).
#[test]
fn nothing_printed_shows_the_query_string() {
    let copy = Copy::new("http-secret", SYNTHETIC);
    copy.remove("ept-data/2-1-0-0.laz");
    copy.write("ept-data/2-1-1-0.laz", "LASF and no more");
    copy.page("1-1-0-0", "{");
    let server = serve(&copy);
    let location = signed(&server);
    let sources = quick();
    let mut shown = Vec::new();
    let ept = EptDataset::open(&sources, &location, MissingUnits::Skip).unwrap();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let tiles = ept.tiles(&sources, &nodes).unwrap();
    shown.push(format!("{tiles:?}"));
    for fetched in tiles {
        let fetched = fetched.unwrap();
        shown.push(format!("{fetched:?}"));
        shown.push(format!("{:?}", fetched.open().unwrap()));
    }
    assert_eq!(ept.skipped().count(), 3);
    shown.push(format!("{ept:?} {sources:?}"));
    for warning in ept.warnings() {
        shown.push(format!("{warning} {warning:?}"));
    }
    for unit in ept.skipped().named {
        shown.push(format!("{} {} {unit:?}", unit.location, unit.reason));
    }
    let strict = EptDataset::open(&sources, &location, MissingUnits::Fail).unwrap();
    let error = strict.nodes(&sources, &EptQuery::default()).unwrap_err();
    shown.push(format!("{error} {error:?}"));
    for node in &strict.nodes(&sources, &west()).unwrap() {
        for fetched in strict.tiles(&sources, &[*node]).unwrap() {
            if let Err(error) = fetched.and_then(|f| f.open().map(|_| ())) {
                shown.push(format!("{error} {error:?}"));
            }
        }
    }
    copy.page("0-0-0-0", "[]");
    for info in [r#"{"dataType":"binary"}"#, "{", r#"{"dataType":"laszip"}"#] {
        copy.write("ept.json", info);
        let error = EptDataset::open(&quick(), &location, MissingUnits::Skip).unwrap_err();
        shown.push(format!("{error} {error:?}"));
    }
    assert!(shown.len() > 20, "{}", shown.len());
    for text in shown {
        is_clean(&text);
    }
    // They were sent.
    assert!(!requests(&server).is_empty());
}

/// A run that was cancelled ends with that error: its units are not missing.
#[test]
fn a_cancelled_run_leaves_nothing_out() {
    let server = TestServer::start();
    server.serve_dir(golden::path(SYNTHETIC));
    let sources = quick();
    let ept = EptDataset::open(&sources, &signed(&server), MissingUnits::Skip).unwrap();
    let nodes = ept.nodes(&sources, &west()).unwrap();
    sources.cancel();
    let error = ept.nodes(&sources, &EptQuery::default()).unwrap_err();
    assert!(matches!(error, Error::Cancelled { .. }), "{error}");
    let node = *nodes.iter().find(|n| n.key() == key("2-1-0-0")).unwrap();
    let tile = ept.tiles(&sources, &[node]).unwrap().next().unwrap();
    assert!(matches!(tile, Err(Error::Cancelled { .. })), "{tile:?}");
    assert!(ept.skipped().is_empty());
}

/// Tiles that three chunks need are fetched once for all of them, the probe
/// tile from memory; one that is not there is left out for each (IO-12, IO-17).
#[test]
fn the_tiles_of_several_chunks_are_fetched_once() {
    let server = TestServer::start();
    server.serve_dir(golden::path(SYNTHETIC));
    server.faults("/ept-data/1-0-0-0.laz", vec![Fault::Status(404); 9]);
    let sources = quick();
    let ept = EptDataset::open(&sources, &signed(&server), MissingUnits::Skip).unwrap();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    // The node of each unit: every one but the probe tile.
    let (mut reads, mut node_of) = (Vec::new(), Vec::new());
    for node in &nodes {
        if let Some(read) = ept.read_of(&sources, node).unwrap() {
            reads.push(read);
            node_of.push(*node);
        }
    }
    assert_eq!((reads.len(), nodes.len()), (9, 10));
    let all: Vec<usize> = (0..reads.len()).collect();
    let units = Units::new(reads, vec![all; 3]);
    for chunk in 0..3 {
        let probe = ept.fetched(&sources, &ept.probe().0, None).unwrap();
        let tiles = units
            .chunk(chunk)
            .filter_map(|(unit, read)| ept.fetched(&sources, &node_of[unit], Some(read)).unwrap());
        let mut clouds = BTreeMap::new();
        for tile in tiles.chain(probe) {
            let key = tile.node().key();
            let tile = tile.open().unwrap().unwrap();
            if let Some(cloud) = tile.read_whole(&Selection::all()).unwrap() {
                clouds.insert(key, cloud);
            }
        }
        assert_eq!(rows(clouds.values()), others(&["1-0-0-0"]));
    }
    let paths = requests(&server);
    assert!(paths.values().all(|&n| n == 1), "{paths:?}");
    assert_eq!(ept.skipped().count(), 1);
    assert_eq!(sources.counts().total.points.refetched, 0);
}
