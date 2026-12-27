//! Catalogs of remote files (IO-43 to IO-47 over HTTP), from the local test
//! server: headers read in parallel through the I/O scheduler (IO-45), what
//! each kind of file and of VPC costs in requests (IO-33, IO-13), and the
//! same catalog and the same error whatever the number of requests in flight
//! and the order of the answers. The tests assert on requests, connections
//! and outcomes, never on time.

use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use lasrust_io::copc::{CopcFile, Query};
use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{
    ByteSource, ByteSources, Catalog, Environment, Error, HttpSettings, Location, SourceKind,
    SpatialIndex, WarningKind,
};
use serde_json::{Value, json};

use super::test_server::{Fault, Seen, TestServer};
use super::{Scratch, fixture, golden, kinds, names, told};

pub(super) const KEYS: &str = "synthetic/crs/geotiff_projected.las";

pub(super) fn bytes(relative: &str) -> Vec<u8> {
    std::fs::read(fixture(relative)).unwrap()
}

/// Sources that let at most `ceiling` requests be in flight, whose retries
/// wait a millisecond or so.
pub(super) fn sources(ceiling: usize) -> ByteSources {
    let mut settings = HttpSettings::default();
    settings.scheduler.backoff = Duration::from_millis(1);
    settings.scheduler.ceiling = ceiling;
    settings.scheduler.initial_limit = settings.scheduler.initial_limit.min(ceiling);
    ByteSources::new(settings, Environment::default())
}

pub(super) fn locations(server: &TestServer, paths: &[String]) -> Vec<Location> {
    let parse = |path: &String| Location::parse(&server.url(path)).unwrap();
    paths.iter().map(parse).collect()
}

/// Runs `call` on its own thread, or fails when it has not returned within a
/// minute, so that a hang fails the test.
fn within<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(call());
    });
    receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the call returns")
}

/// `KEYS` with its points repeated until it is longer than 64 KiB, so that
/// the first request does not bring the whole file.
pub(super) fn long_las(relative: &str) -> Vec<u8> {
    let mut data = bytes(relative);
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([data[105], data[106]]));
    let points = data[start..start + 50 * length].to_vec();
    let after = data.split_off(start + 50 * length);
    let times = (70 << 10) / points.len() + 1;
    data.extend(points.repeat(times - 1));
    let count = 50 * times as u32;
    data[107..111].copy_from_slice(&count.to_le_bytes());
    if data[25] == 4 {
        data[247..255].copy_from_slice(&u64::from(count).to_le_bytes());
        let evlrs = data.len() as u64;
        data[235..243].copy_from_slice(&evlrs.to_le_bytes());
    }
    data.extend(after);
    assert!(data.len() > 64 << 10);
    data
}

/// A file with bytes after its end that belong to nothing.
fn padded(relative: &str) -> Vec<u8> {
    let mut data = bytes(relative);
    data.resize(data.len() + (70 << 10), 0);
    data
}

/// The requests for metadata and for point data that `sources` counted.
pub(super) fn requests(sources: &ByteSources) -> (u64, u64) {
    let total = sources.counts().total;
    (total.metadata.requests, total.points.requests)
}

/// The plan's P1-9 row: a thousand remote files whose records fit in 64 KiB
/// take one request each, within the limit of requests in flight, and are
/// catalogued in the order given.
#[test]
fn a_thousand_files_take_one_request_each() {
    let server = TestServer::start();
    let data = [bytes(KEYS), long_las(KEYS)];
    let paths: Vec<String> = (0..1000).map(|i| format!("/tiles/{i}.las")).collect();
    for (i, path) in paths.iter().enumerate() {
        // Every eighth is longer than what is asked for.
        server.put(path, data[usize::from(i % 8 == 0)].clone());
    }
    let inputs = locations(&server, &paths);
    let sources = sources(64);
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    let found: Vec<&Location> = catalog.sources().iter().map(|s| s.location()).collect();
    assert_eq!(found, inputs.iter().collect::<Vec<_>>());
    assert!(catalog.sources().iter().all(|s| s.is_filled()));
    assert_eq!(told(&catalog), []);

    let seen = server.seen();
    let mut asked: Vec<&str> = seen.iter().map(|s| s.path()).collect();
    asked.sort_unstable();
    let mut expected: Vec<&str> = paths.iter().map(String::as_str).collect();
    expected.sort_unstable();
    assert_eq!(asked, expected);
    let ranges = seen.iter().map(|s| s.header("range"));
    assert!(ranges.eq(std::iter::repeat_n(Some("bytes=0-65535"), 1000)));
    assert_eq!(requests(&sources), (1000, 0));
    let total = sources.counts().total;
    assert_eq!(total.metadata.bytes, server.body_bytes());
    // Each request in flight has a connection of its own.
    assert!(server.connections() <= 64, "{}", server.connections());
}

/// The first eight requests, the limit with which a run starts (IO-6), are
/// each answered only once all eight have arrived: one after the other, the
/// first would wait for ever.
#[test]
fn headers_are_read_in_parallel() {
    let server = Arc::new(TestServer::start());
    server.faults_any(vec![Fault::Hold(8); 8]);
    let paths: Vec<String> = (0..20).map(|i| format!("/{i}.las")).collect();
    for path in &paths {
        server.put(path, bytes(KEYS));
    }
    let inputs = locations(&server, &paths);
    let found = within(move || Catalog::build(&inputs, &sources(64)).map(|c| c.sources().len()));
    assert_eq!(found.unwrap(), 20);
}

/// Everything a catalog says, as text.
fn everything(catalog: &Catalog) -> String {
    format!(
        "{:#?}\n{:?}\n{:?}\n{:#?}",
        catalog.sources(),
        catalog.bounds(),
        catalog.point_count(),
        told(catalog)
    )
}

/// Files of several CRS, with defects that give warnings, more of a kind than
/// are kept, without points, that need a second request, or whose requests
/// fail and are retried, the first ones answered last: the same catalog as
/// read one at a time, and as from local files.
#[test]
fn the_catalog_is_the_same_whatever_the_order_of_the_answers() {
    let server = TestServer::start();
    let dir = Scratch::new();
    let mut empty = bytes("synthetic/formats/las1.2_pdrf1.las");
    let start = u32::from_le_bytes(empty[96..100].try_into().unwrap()) as usize;
    empty.truncate(start);
    empty[107..131].fill(0);
    let files = [
        bytes(KEYS),
        bytes("synthetic/defects/counts_legacy_smaller.las"),
        bytes("synthetic/crs/wkt_vlr.las"),
        empty,
        long_las("synthetic/crs/wkt_evlr.las"),
        bytes("synthetic/pdrf6/dataset.copc.laz"),
        bytes("lasr/malformed_extrabytes.las"),
    ];
    let n = 42;
    let paths: Vec<String> = (0..n).map(|i| format!("/d/{i:02}.las")).collect();
    for (i, path) in paths.iter().enumerate() {
        let data = &files[i % files.len()];
        server.put(path, data.clone());
        dir.write(&path[1..], data);
    }
    let inputs = locations(&server, &paths);
    let build = |ceiling: usize| {
        // Scripts last for one build.
        for (i, path) in paths.iter().enumerate() {
            let mut faults = Vec::new();
            if i % 5 == 1 {
                faults.push(Fault::Status(500));
            }
            if i % 11 == 3 {
                faults.push(Fault::Drop);
            }
            faults.push(Fault::Delay(Duration::from_millis((n - i) as u64)));
            server.faults(path, faults);
        }
        everything(&Catalog::build(&inputs, &sources(ceiling)).unwrap())
    };
    let one = build(1);
    for ceiling in [2, 7, 64] {
        assert_eq!(build(ceiling), one, "{ceiling}");
    }
    // The scripts were spent, retries and second requests included.
    let local = super::build(&[dir.0.join("d")]).unwrap();
    let remote = Catalog::build(&inputs, &sources(64)).unwrap();
    let facts = |catalog: &Catalog| {
        let of = |s: &lasrust_io::CatalogSource| {
            let crs = s.crs().cloned();
            format!("{:?} {:?} {:?} {:?}", s.kind(), s.bounds(), s.schema(), crs)
        };
        let warnings = kinds(&catalog.warnings());
        let sources: Vec<String> = catalog.sources().iter().map(of).collect();
        (names(catalog), catalog.point_count(), sources, warnings)
    };
    assert_eq!(facts(&remote), facts(&local));
}

/// The error of the first file at fault, in the order given, though a later
/// one is known first; and no file is asked for once it is known.
#[test]
fn the_error_is_that_of_the_first_file_at_fault() {
    let paths: Vec<String> = (0..200).map(|i| format!("/{i}.las")).collect();
    let mut inside_out = bytes(KEYS);
    inside_out[179..187].copy_from_slice(&(-1e9f64).to_le_bytes());
    // Faulty files by their index, the first the one that is told.
    type Faulty<'a> = &'a [(usize, &'a str)];
    let cases: [(Faulty, &str); 5] = [
        (&[(5, "missing"), (9, "not LAS")], "404"),
        (&[(5, "not LAS"), (9, "missing")], "no LAS or LAZ file"),
        (&[(4, "bounds"), (6, "missing")], "invalid bounding box"),
        (&[(0, "not LAS"), (1, "bounds")], "no LAS or LAZ file"),
        (&[(199, "missing")], "404"),
    ];
    for ceiling in [1, 4, 64] {
        for (faulty, message) in &cases {
            let server = TestServer::start();
            for (i, path) in paths.iter().enumerate() {
                match faulty.iter().find(|(at, _)| *at == i) {
                    Some((_, "missing")) => {}
                    Some((_, "bounds")) => server.put(path, inside_out.clone()),
                    Some(_) => server.put(path, "not a LAS file"),
                    None => server.put(path, bytes(KEYS)),
                }
            }
            // It answers last.
            let told = faulty[0].0;
            server.faults(&paths[told], [Fault::Delay(Duration::from_millis(30))]);
            let sources = sources(ceiling);
            let error = Catalog::build(&locations(&server, &paths), &sources).unwrap_err();
            let shown = error.to_string();
            assert!(shown.contains(message), "{ceiling}: {shown}");
            assert!(
                shown.contains(&format!("/{told}.las")),
                "{ceiling}: {shown}"
            );
            if ceiling == 1 {
                assert_eq!(server.seen().len(), told + 1);
            }
        }
    }
    // Among the files that a VPC says too little of, too: the bounds of the
    // first are none, the second is not there.
    let server = TestServer::start();
    server.put("/0.las", inside_out);
    server.faults("/0.las", [Fault::Delay(Duration::from_millis(30))]);
    let no_box = json!({"proj:bbox": null});
    let features = ["0.las", "gone.las"].map(|href| feature(href, no_box.clone()));
    server.put("/a.vpc", collection(&features));
    let vpc = locations(&server, &["/a.vpc".into()]);
    let error = Catalog::build(&vpc, &sources(64)).unwrap_err().to_string();
    assert!(
        error.contains("/0.las") && error.contains("invalid bounding box"),
        "{error}"
    );
    // 200 files of which the first is at fault and the others are not answered:
    // each thread but that of the first can have asked for one, and none of
    // these is waited for.
    let server = TestServer::start();
    server.put("/0.las", "not a LAS file");
    for path in &paths[1..] {
        server.put(path, bytes(KEYS));
        server.faults(path, [Fault::Stall]);
    }
    let inputs = locations(&server, &paths);
    let error = within(move || {
        let sources = sources(4);
        let error = Catalog::build(&inputs, &sources).unwrap_err();
        sources.cancel();
        error
    });
    assert!(error.to_string().contains("/0.las"), "{error}");
    let asked = server.seen().len();
    assert!((1..=4).contains(&asked), "{asked}");
}

/// The error of file 5 waits for the files before it and for none after: file
/// 7 never answers, which its timeouts and retries end after 3 minutes.
#[test]
fn a_known_error_waits_for_no_file_after_it() {
    let server = Arc::new(TestServer::start());
    let paths: Vec<String> = (0..12).map(|i| format!("/{i}.las")).collect();
    for path in &paths {
        server.put(path, bytes(KEYS));
    }
    server.put("/5.las", "not a LAS file");
    server.faults("/3.las", [Fault::Delay(Duration::from_millis(50))]);
    server.faults("/7.las", vec![Fault::Stall; 6]);
    let inputs = locations(&server, &paths);
    let error = within(move || {
        let sources = sources(64);
        let error = Catalog::build(&inputs, &sources).unwrap_err();
        // What the engine does with the first error of a run (EN-43): the
        // read that still waits ends, and its connection is closed.
        sources.cancel();
        error
    });
    assert!(error.to_string().contains("/5.las"), "{error}");
}

/// Cancelling a run ends the reading of its headers at once (EN-43), here
/// with every request in flight and the others not started.
#[test]
fn cancelling_ends_the_reading_of_headers() {
    let server = Arc::new(TestServer::start());
    server.faults_any(vec![Fault::Stall; 100]);
    let paths: Vec<String> = (0..100).map(|i| format!("/{i}.las")).collect();
    let inputs = locations(&server, &paths);
    let seen = Arc::clone(&server);
    let error = within(move || {
        let sources = sources(64);
        thread::scope(|scope| {
            scope.spawn(|| {
                while seen.seen().len() < 8 {
                    thread::sleep(Duration::from_millis(1));
                }
                sources.cancel();
            });
            Catalog::build(&inputs, &sources).unwrap_err()
        })
    });
    assert!(matches!(error, Error::Cancelled { .. }), "{error}");
    // Those the limit let start, and nothing after.
    assert_eq!(server.seen().len(), 8);
}

/// What one source costs, by the counters of the scheduler (IO-13) and by
/// what the server saw: one request when the header and the records lie in
/// the first 64 KiB, whatever the kind of the file. A `.lax` file beside a
/// remote file is not looked for (IO-48).
#[test]
fn what_a_source_costs_in_requests() {
    let seed = |name: &str| std::fs::read(golden::path(&format!("fuzz/seeds/{name}"))).unwrap();
    let las = SourceKind::Las;
    let laz = SourceKind::Laz;
    let none = SpatialIndex::None;
    let cases: Vec<(&str, Vec<u8>, SourceKind, SpatialIndex, u64)> = vec![
        ("small.las", bytes(KEYS), las, none, 1),
        ("large.las", long_las(KEYS), las, none, 1),
        ("small.laz", bytes("lasr/Example.laz"), laz, none, 1),
        (
            "large.laz",
            padded("synthetic/pdrf6/dataset.laz"),
            laz,
            none,
            1,
        ),
        (
            "small.copc.laz",
            bytes("synthetic/pdrf6/dataset.copc.laz"),
            SourceKind::Copc,
            SpatialIndex::Copc,
            1,
        ),
        (
            "large.copc.laz",
            padded("synthetic/pdrf6/dataset.copc.laz"),
            SourceKind::Copc,
            SpatialIndex::Copc,
            1,
        ),
        ("indexed.las", long_las(KEYS), las, none, 1),
        // The WKT is in an extended record: with the whole file, or apart.
        (
            "evlr.las",
            bytes("synthetic/crs/wkt_evlr.las"),
            las,
            none,
            1,
        ),
        (
            "far_evlr.las",
            long_las("synthetic/crs/wkt_evlr.las"),
            las,
            none,
            2,
        ),
        // Variable-length records beyond the first 64 KiB.
        ("records.las", seed("records_past_64k.las"), las, none, 2),
        // Two point counts that disagree: the chunk table decides (IO-24).
        (
            "counts.laz",
            padded("synthetic/defects/counts_legacy_smaller.laz"),
            laz,
            none,
            2,
        ),
    ];
    let server = TestServer::start();
    server.put("/indexed.lax", bytes("lasr/Example.lax"));
    for (name, data, kind, index, expected) in cases {
        server.put(&format!("/{name}"), data);
        let before = server.seen().len();
        let sources = sources(64);
        let inputs = [Location::parse(&server.url(&format!("/{name}"))).unwrap()];
        let catalog = Catalog::build(&inputs, &sources).unwrap();
        let [source] = catalog.sources() else {
            panic!()
        };
        assert_eq!(source.kind(), Some(kind), "{name}");
        assert_eq!(source.index(), Some(index), "{name}");
        assert_eq!(requests(&sources), (expected, 0), "{name}");
        let seen = &server.seen()[before..];
        assert_eq!(seen.len() as u64, expected, "{name}");
        assert!(seen.iter().all(|s| s.path() == format!("/{name}")));
    }
}

/// A feature with these properties beside its count and its box, which
/// `null` removes.
fn feature(href: &str, changes: Value) -> Value {
    let mut properties = json!({"pc:count": 50, "proj:epsg": 26917, "proj:bbox":
        [499_991.08, 4_399_990.91, -41.25, 500_009.39, 4_400_009.64, 196.32]});
    for (key, value) in changes.as_object().unwrap() {
        properties[key] = value.clone();
    }
    json!({"type": "Feature", "stac_version": "1.0.0", "properties": properties,
           "assets": {"data": {"href": href}}})
}

fn collection(features: &[Value]) -> String {
    json!({"type": "FeatureCollection", "features": features}).to_string()
}

/// What a VPC of N files costs: one request for the VPC, and one for each
/// file that it says too little of to be planned; the others cost theirs
/// when they are filled (IO-47).
#[test]
fn what_a_vpc_costs_in_requests() {
    let n = 30;
    let server = TestServer::start();
    for i in 0..n {
        server.put(&format!("/v/{i}.las"), bytes(KEYS));
    }
    // What is changed in the features of odd index, the requests of building
    // the catalog, and those of filling it after.
    for (what, changes, built, filled) in [
        ("everything", json!({}), 1, n),
        ("no CRS", json!({"proj:epsg": null}), 1, n),
        ("no index, no Z", json!({"proj:bbox": [0, 0, 1, 1]}), 1, n),
        ("no box", json!({"proj:bbox": null}), 1 + n / 2, n / 2),
        ("no count", json!({"pc:count": null}), 1 + n / 2, n / 2),
        ("a count of 0", json!({"pc:count": 0}), 1 + n / 2, n / 2),
    ] {
        let odd = |i: u64| {
            if i % 2 == 1 {
                changes.clone()
            } else {
                json!({})
            }
        };
        let features: Vec<Value> = (0..n)
            .map(|i| feature(&format!("{i}.las"), odd(i)))
            .collect();
        server.put("/v/a.vpc", collection(&features));
        let sources = sources(64);
        let inputs = [Location::parse(&server.url("/v/a.vpc")).unwrap()];
        let catalog = Catalog::build(&inputs, &sources).unwrap();
        assert_eq!(catalog.sources().len() as u64, n, "{what}");
        assert_eq!(requests(&sources), (built, 0), "{what}");
        // DM-39 compares what is known: a CRS that is missing costs nothing
        // until something needs it.
        let mixed = |c: &Catalog| {
            let of = |w: &lasrust_io::Warning| matches!(w.kind, WarningKind::MixedCrs { .. });
            c.totals().iter().any(of)
        };
        assert!(!mixed(&catalog), "{what}");
        catalog.fill_all(&sources).unwrap();
        assert_eq!(requests(&sources), (built + filled, 0), "{what}");
        assert!(catalog.sources().iter().all(|s| s.is_filled()));
        // The codes of the VPC against the keys of the files: one CRS.
        assert!(!mixed(&catalog), "{what}");
        catalog.fill_all(&sources).unwrap();
        assert_eq!(requests(&sources), (built + filled, 0), "{what}");
    }
    // The same VPC on disk, with URLs: nothing at all when it says all.
    let dir = Scratch::new();
    let features: Vec<Value> = (0..n)
        .map(|i| feature(&server.url(&format!("/v/{i}.las")), json!({})))
        .collect();
    let path = dir.write("a.vpc", collection(&features));
    let sources = sources(64);
    let catalog = Catalog::build(&[Location::local(path)], &sources).unwrap();
    assert_eq!(catalog.point_count(), Some(50 * n));
    assert_eq!(requests(&sources), (0, 0));
    assert_eq!(sources.counts().total.connections, 0);
}

/// The hrefs of a remote VPC resolve against its own location, with its query
/// string (IO-3, IO-41), and never to a file of this machine.
#[test]
fn the_hrefs_of_a_remote_vpc_resolve_against_its_location() {
    let server = TestServer::start();
    let host = server.url("");
    let absolute = server.url("/other/d.las?sig=own");
    for path in ["/v/w/a.las", "/v/b.las", "/etc/c.las", "/other/d.las"] {
        server.put(path, bytes(KEYS));
    }
    let hrefs = ["./a.las", "../b.las", "/etc/c.las", &absolute];
    let features = hrefs.map(|href| feature(href, json!({"pc:count": null})));
    server.put("/v/w/v.vpc", collection(&features));
    let vpc = Location::parse(&server.url("/v/w/v.vpc?sig=secret")).unwrap();
    let catalog = Catalog::build(std::slice::from_ref(&vpc), &sources(64)).unwrap();
    let shown: Vec<String> = catalog
        .sources()
        .iter()
        .map(|s| s.location().to_string())
        .collect();
    let paths = ["/v/w/a.las", "/v/b.las", "/etc/c.las", "/other/d.las"];
    assert_eq!(shown, paths.map(|path| format!("{host}{path}")));
    assert!(catalog.sources().iter().all(|s| s.location().is_remote()));
    let mut targets: Vec<String> = server.seen().into_iter().map(|s| s.target).collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            "/etc/c.las?sig=secret",
            "/other/d.las?sig=own",
            "/v/b.las?sig=secret",
            "/v/w/a.las?sig=secret",
            "/v/w/v.vpc?sig=secret",
        ]
    );
    // A redirect does not move the base: what the user named stays it (D105).
    let moved = Location::parse(&server.url("/short/x.vpc")).unwrap();
    let redirect = || server.faults("/short/x.vpc", [Fault::Redirect(302, "/v/w/v.vpc".into())]);
    redirect();
    server.put("/short/a.las", bytes(KEYS));
    server.put("/v/w/v.vpc", collection(&[feature("a.las", json!({}))]));
    let catalog = Catalog::build(std::slice::from_ref(&moved), &sources(64)).unwrap();
    let shown = catalog.sources()[0].location().to_string();
    assert_eq!(shown, format!("{host}/short/a.las"));
    // A tile that is not there is said to be of a VPC that was redirected,
    // when the catalog is built and when it is filled; of another, it is not.
    let told = |error: Error, vpc: &str, says: bool| {
        assert!(error.is_not_found(), "{error}");
        let shown = error.to_string();
        assert!(shown.contains("/b.las"), "{shown}");
        let said = shown.contains(&format!("{vpc}, which lists it, was redirected"));
        assert_eq!(said, says, "{shown}");
    };
    for changes in [json!({}), json!({"pc:count": null})] {
        server.put("/v/w/v.vpc", collection(&[feature("b.las", changes)]));
        let error = |vpc: &Location| {
            let sources = sources(64);
            Catalog::build(std::slice::from_ref(vpc), &sources)
                .and_then(|catalog| catalog.fill_all(&sources))
                .unwrap_err()
        };
        redirect();
        told(error(&moved), &moved.to_string(), true);
        told(error(&vpc), &vpc.to_string(), false);
    }
}

/// A header that cannot be read stops the catalog, whatever the reason, and
/// the error says whether it is of the file or of the run (IO-17, D149, D154):
/// for files given one by one, for those of a VPC when it is built and when it
/// is filled, and beside a VPC that was redirected, which is only said of a
/// file that is not there. What failed is not kept: the catalog is filled once
/// the server answers.
#[test]
fn the_error_of_a_header_says_whether_it_is_of_the_run() {
    let server = TestServer::start();
    for path in ["/a.las", "/b.las"] {
        server.put(path, bytes(KEYS));
    }
    let listed = |changes: Value| {
        let features = ["a.las", "b.las"].map(|href| feature(href, changes.clone()));
        collection(&features)
    };
    server.put("/full.vpc", listed(json!({})));
    server.put("/partial.vpc", listed(json!({"pc:count": null})));
    let at = |path: &str, query: &str| Location::parse(&(server.url(path) + query)).unwrap();
    let signed = "?X-Amz-Expires=60&X-Amz-Signature=QZXJ";
    const SIGN_IN: &str = "<html>sign in</html>";
    let long = SIGN_IN.repeat(70_000 / SIGN_IN.len());
    let chunked = Fault::Refuse {
        status: 200,
        headers: Vec::new(),
        body: SIGN_IN.into(),
    };
    let whole = |text: &str| Fault::RefuseCut(200, text.into(), text.len());
    for (fault, attempts, query, run) in [
        (Fault::Status(404), 1, "", false),
        (Fault::Status(403), 1, "", false),
        (Fault::Status(404), 1, signed, false),
        (Fault::Status(403), 1, signed, true),
        (Fault::Status(400), 1, signed, true),
        (Fault::Status(401), 1, "", true),
        (Fault::Status(503), 6, "", true),
        (Fault::Status(500), 6, "", true),
        (Fault::Drop, 6, "", true),
        // A sign-in page with status 200, shorter than the range asked for, so
        // that it is taken for the whole file, and nothing at all: no LAS
        // file (D172). One that begins as a LAS file is damaged.
        (whole(SIGN_IN), 1, signed, true),
        (whole(""), 1, "", true),
        (whole("LASF, and no more"), 1, signed, false),
        // In any other framing it is no answer to a range, and the run ends
        // too: in chunks, without a length, and longer than what was asked for.
        (chunked, 1, signed, true),
        (
            Fault::RefuseCut(200, long.clone(), long.len()),
            1,
            signed,
            true,
        ),
        (
            Fault::Raw(format!("HTTP/1.1 200 OK\r\n\r\n{SIGN_IN}")),
            1,
            signed,
            true,
        ),
        (Fault::IgnoreRange, 1, "", true),
    ] {
        let told = |error: Error, redirected: bool| {
            assert_eq!(error.concerns_run(), run, "{fault:?}: {error}");
            assert!(!error.ended_run(), "{fault:?}: {error}");
            let shown = error.to_string();
            assert!(shown.contains("/b.las"), "{shown}");
            assert!(!format!("{shown} {error:?}").contains("QZXJ"), "{shown}");
            let said = redirected && error.is_not_found();
            assert_eq!(shown.contains("was redirected"), said, "{shown}");
        };
        // A server that ignores `Range` gives a small file whole, which is
        // then what was asked for: of one longer than that it is an error.
        if matches!(fault, Fault::IgnoreRange) {
            server.put("/b.las", long_las(KEYS));
        }
        let fail = || server.faults("/b.las", vec![fault.clone(); attempts]);
        let moved = |to: &str| {
            let to = Fault::Redirect(302, format!("{to}{query}"));
            server.faults("/moved.vpc", [to]);
        };
        fail();
        let files = [at("/a.las", query), at("/b.las", query)];
        told(Catalog::build(&files, &sources(64)).err().unwrap(), false);
        for (vpc, redirected) in [("/partial.vpc", false), ("/moved.vpc", true)] {
            if redirected {
                moved("/partial.vpc");
            }
            fail();
            let vpc = [at(vpc, query)];
            let built = Catalog::build(&vpc, &sources(64));
            told(built.err().unwrap(), redirected);
        }
        for (vpc, redirected) in [("/full.vpc", false), ("/moved.vpc", true)] {
            if redirected {
                moved("/full.vpc");
            }
            let sources = sources(64);
            let catalog = Catalog::build(&[at(vpc, query)], &sources).unwrap();
            fail();
            let error = catalog.fill_all(&sources).err();
            told(
                error.unwrap_or_else(|| panic!("{vpc} {fault:?}")),
                redirected,
            );
            assert!(!catalog.sources().iter().any(|s| s.is_filled()));
            catalog.fill_all(&sources).unwrap();
            assert!(catalog.sources().iter().all(|s| s.is_filled()));
        }
    }
}

/// Names that writers put into hrefs as they are, beside a remote VPC: what a
/// URL cannot hold is encoded, so that the file of that name is asked for and
/// never another (D107). The same VPC on disk names the files themselves.
#[test]
fn names_in_a_remote_vpc_are_those_of_its_files() {
    let server = TestServer::start();
    let dir = Scratch::new();
    // The href, and the target asked for.
    let mut cases = vec![
        ("my tile.las", "/v/my%20tile.las?sig=1"),
        ("tile#1.las", "/v/tile%231.las?sig=1"),
        ("./é.las", "/v/%C3%A9.las?sig=1"),
        ("a@b.las", "/v/a%40b.las?sig=1"),
        ("100%.las", "/v/100%25.las?sig=1"),
        ("sub dir/{a}.las", "/v/sub%20dir/%7Ba%7D.las?sig=1"),
        ("a[1].las", "/v/a%5B1%5D.las?sig=1"),
    ];
    for (href, target) in &cases {
        dir.copy(KEYS, &format!("v/{}", href.trim_start_matches("./")));
        server.put(target.split('?').next().unwrap(), bytes(KEYS));
    }
    let listed = |cases: &[(&str, &str)]| {
        let of = |(href, _): &(&str, &str)| feature(href, json!({"pc:count": null}));
        collection(&cases.iter().map(of).collect::<Vec<_>>())
    };
    let local = super::build(&[dir.write("v/a.vpc", listed(&cases))]).unwrap();
    assert_eq!(local.sources().len(), cases.len());
    // What is a URL already stays one; a name with `?` cannot be told from it.
    let full = [server.url("/w/x y#1.las?sig=2"), server.url("/w/d%20e.las")];
    cases.extend([
        ("f%20g.las", "/v/f%20g.las?sig=1"),
        ("h.las?sig=3", "/v/h.las?sig=3"),
        (&full[0], "/w/x%20y%231.las?sig=2"),
        (&full[1], "/w/d%20e.las"),
    ]);
    for (_, target) in &cases {
        server.put(target.split('?').next().unwrap(), bytes(KEYS));
    }
    server.put("/v/a.vpc", listed(&cases));
    let vpc = Location::parse(&server.url("/v/a.vpc?sig=1")).unwrap();
    // One request at a time, in the order of the features.
    let catalog = Catalog::build(&[vpc], &sources(1)).unwrap();
    assert_eq!(catalog.sources().len(), cases.len());
    let targets: Vec<String> = server.seen().into_iter().map(|s| s.target).collect();
    let expected: Vec<&str> = cases.iter().map(|(_, target)| *target).collect();
    assert_eq!(targets[1..], expected);
    // Full URLs in a VPC on disk too.
    let before = server.seen().len();
    let vpc = dir.write("b.vpc", listed(&cases[9..]));
    Catalog::build(&[Location::local(vpc)], &sources(1)).unwrap();
    let targets: Vec<String> = server.seen()[before..]
        .iter()
        .map(|s| s.target.clone())
        .collect();
    assert_eq!(targets, expected[9..]);
    // What stands before the path is no name: user information is sent as it
    // is written, and an address of IPv6 keeps its brackets.
    server.put("/w/d%20e.las", bytes(KEYS));
    for (user, sent) in [("u:50%", "dTo1MCU="), ("u:p%23w", "dTpwJTIzdw==")] {
        let host = server
            .url("")
            .replace("http://", &format!("http://{user}@"));
        let href = format!("{host}/w/d e.las");
        let vpc = dir.write("c.vpc", listed(&[(&href, "")]));
        Catalog::build(&[Location::local(vpc)], &sources(1)).unwrap();
        let seen = server.seen();
        let last = seen.last().unwrap();
        assert_eq!(last.target, "/w/d%20e.las");
        let sent = format!("Basic {sent}");
        assert_eq!(last.header("authorization"), Some(sent.as_str()));
    }
    let v6 = listed_without_opening("http://[::1]:9/a b[1].las");
    assert_eq!(v6, "http://[::1]:9/a%20b%5B1%5D.las");
}

/// Spaces around a URL in a VPC read over HTTP are no part of a name (IO-2):
/// they are not encoded, before a full URL or after it.
#[test]
fn spaces_around_a_url_in_a_remote_vpc_are_ignored() {
    let server = TestServer::start();
    server.put("/w/a.las", bytes(KEYS));
    let url = server.url("/w/a.las");
    for href in [
        format!(" {url}"),
        format!("{url} "),
        format!("  {url}\u{a0}"),
    ] {
        let listed = collection(&[feature(&href, json!({"pc:count": null}))]);
        server.put("/v/a.vpc", listed);
        let vpc = Location::parse(&server.url("/v/a.vpc")).unwrap();
        let catalog = Catalog::build(&[vpc], &sources(1)).unwrap();
        assert_eq!(catalog.sources()[0].location().to_string(), url);
        assert_eq!(server.seen().last().unwrap().target, "/w/a.las");
    }
}

/// The location of a file with this href in a VPC on disk, not opened.
fn listed_without_opening(href: &str) -> String {
    let dir = Scratch::new();
    let vpc = dir.write("a.vpc", collection(&[feature(href, json!({}))]));
    let catalog = super::build(&[vpc]).unwrap();
    catalog.sources()[0].location().to_string()
}

/// An S3 location is asked with the credentials of the user: a VPC that came
/// over HTTP does not choose it, whatever the spelling, also when the VPC was
/// redirected, and nothing of what it lists is asked for (D106). One on disk
/// does, and meets what the byte sources open.
#[test]
fn an_s3_location_in_a_vpc_read_over_http_is_refused() {
    let server = TestServer::start();
    let dir = Scratch::new();
    server.put("/a.las", bytes(KEYS));
    server.put("/bucket/a.las", bytes(KEYS));
    for href in [
        "s3://bucket/a.las",
        "S3://bucket/a.las",
        " s3://bucket/a.las ",
        "/vsis3/bucket/a.las",
    ] {
        // The first file would be opened when the catalog is built.
        let listed = collection(&[
            feature("a.las", json!({"pc:count": null})),
            feature(href, json!({})),
        ]);
        server.put("/a.vpc", listed.clone());
        server.faults("/r.vpc", [Fault::Redirect(302, "/a.vpc".into())]);
        for path in ["/a.vpc", "/r.vpc"] {
            let before = server.seen().len();
            let vpc = [Location::parse(&server.url(path)).unwrap()];
            let error = Catalog::build(&vpc, &sources(64)).unwrap_err().to_string();
            for part in ["feature 2", "s3://bucket/a.las", "download this one first"] {
                assert!(error.contains(part), "{error}");
            }
            let seen = &server.seen()[before..];
            assert!(seen.iter().all(|s| s.path() != "/a.las"), "{href}");
        }
        // On disk, it is followed, with the credentials of the user.
        let listed = collection(&[feature(href, json!({"pc:count": null}))]);
        let before = server.seen().len();
        let vpc = [Location::local(dir.write("a.vpc", listed))];
        let catalog = Catalog::build(&vpc, &s3_sources(&server)).unwrap();
        let shown = catalog.sources()[0].location().to_string();
        assert_eq!(shown, "s3://bucket/a.las");
        assert_eq!(asked(&server, before), [("/bucket/a.las".into(), true)]);
    }
    // S3 over HTTPS is a URL like any other, asked without credentials.
    let url = "https://bucket.s3.amazonaws.com/a.las";
    server.put("/a.vpc", collection(&[feature(url, json!({}))]));
    let vpc = [Location::parse(&server.url("/a.vpc")).unwrap()];
    assert_eq!(
        names(&Catalog::build(&vpc, &sources(64)).unwrap()),
        ["a.las"]
    );
}

/// Sources whose S3 endpoint is `server`, with keys in the environment.
pub(super) fn s3_sources(server: &TestServer) -> ByteSources {
    let endpoint = server.url("");
    let env = Environment::from_pairs([
        ("AWS_ACCESS_KEY_ID", "ID"),
        ("AWS_SECRET_ACCESS_KEY", "s"),
        ("AWS_REGION", "us-east-1"),
        ("AWS_ENDPOINT_URL", &endpoint),
    ]);
    ByteSources::new(HttpSettings::default(), env)
}

/// What was asked of `server` after its first `before` requests, sorted, and
/// whether each request was signed.
pub(super) fn asked(server: &TestServer, before: usize) -> Vec<(String, bool)> {
    let seen = server.seen();
    let signed =
        |s: &super::test_server::Seen| (s.path().into(), s.header("authorization").is_some());
    let mut asked: Vec<(String, bool)> = seen[before..].iter().map(signed).collect();
    asked.sort();
    asked
}

/// A LAS file on S3 or behind a URL that was cut short, whose first bytes the
/// run has kept for another reader (IO-11): the catalog refuses it as it does
/// one that it asks for itself, without another request.
#[test]
fn a_file_cut_short_is_refused_when_its_header_is_kept() {
    let server = TestServer::start();
    let dataset = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/synthetic/pdrf6/dataset.las"
    );
    let bytes = std::fs::read(dataset).unwrap();
    server.put("/bucket/cut.las", bytes[..bytes.len() - 1000].to_vec());
    for (location, signed) in [
        ("s3://bucket/cut.las".to_string(), true),
        (server.url("/bucket/cut.las"), false),
    ] {
        let input = [Location::parse(&location).unwrap()];
        let alone = Catalog::build(&input, &s3_sources(&server)).unwrap_err();
        let before = server.seen().len();
        let sources = s3_sources(&server);
        let other = sources.open(&input[0]).unwrap();
        other.read_metadata(0..64 << 10).unwrap();
        let kept = Catalog::build(&input, &sources).unwrap_err();
        assert!(kept.to_string().contains("the file holds"), "{kept}");
        assert_eq!(kept.to_string(), alone.to_string());
        let expected = [("/bucket/cut.las".to_string(), signed)];
        assert_eq!(asked(&server, before), expected);
    }
}

/// Names with a `#` or a `?` of objects of S3 in a VPC (D153), relative and
/// full: the first is part of the key, the second is refused, and what follows
/// it, a signature perhaps, is not shown.
#[test]
fn a_hash_in_a_name_on_s3_and_a_question_mark() {
    let server = TestServer::start();
    let open = |href: &str| feature(href, json!({"pc:count": null}));
    let vpc = [Location::parse("s3://bucket/v/a.vpc").unwrap()];
    let build = |hrefs: &[&str]| {
        let listed: Vec<Value> = hrefs.iter().map(|href| open(href)).collect();
        server.put("/bucket/v/a.vpc", collection(&listed));
        Catalog::build(&vpc, &s3_sources(&server))
    };
    for path in [
        "/bucket/v/a%231.las",
        "/other/b%232.las",
        "/other/c%233.las",
    ] {
        server.put(path, bytes(KEYS));
    }
    let names = ["a#1.las", "s3://other/b#2.las", "/vsis3/other/c#3.las"];
    let catalog = build(&names).unwrap();
    let found: Vec<String> = (catalog.sources().iter())
        .map(|s| s.location().to_string())
        .collect();
    let expected = ["bucket/v/a#1.las", "other/b#2.las", "other/c#3.las"];
    assert_eq!(found, expected.map(|key| format!("s3://{key}")));

    for (name, shown) in [
        ("b.las?X-Amz-Signature=SECRET", "s3://bucket/v/b.las"),
        ("../c#1.las?SECRET", "s3://bucket/c#1.las"),
        ("s3://other/b.las?SECRET", "s3://other/b.las"),
        ("S3://other/b.las?SECRET#1", "S3://other/b.las"),
        ("/vsis3/other/b.las?SECRET", "/vsis3/other/b.las"),
    ] {
        let before = server.seen().len();
        let error = build(&["a#1.las", name]).unwrap_err().to_string();
        for part in [
            "feature 2",
            shown,
            "a '?'",
            "signature",
            "https URL",
            "rename",
        ] {
            assert!(error.contains(part), "{name}: {part}: {error}");
        }
        assert!(!error.contains("SECRET"), "{error}");
        assert_eq!(server.seen().len() - before, 1, "the VPC alone");
    }
    // An @ may end a password: nothing of the name is shown (IO-4).
    for (name, shown) in [
        ("u:SECRET@other/b.las?x", "'s3://bucket/...'"),
        ("/u:SECRET@other/b.las?x", "'s3://bucket/...'"),
        ("u:SECRET?SECRET@other/b.las", "'s3://bucket/...'"),
        ("s3://u:SECRET?SECRET@other/b.las", "'s3://...'"),
        ("u:SECRET%40other/b.las?x", "'s3://bucket/...'"),
        ("/vsis3/abc/SECRET%40other/b.las?x", "'/vsis3/...'"),
    ] {
        let error = build(&[name]).unwrap_err().to_string();
        assert!(error.contains(shown), "{name}: {error}");
        assert!(!error.contains("SECRET"), "{error}");
    }
}

/// No message shows a password that stands before the `@` of an href, or before
/// a `%40`, whatever the spelling and wherever the VPC is (IO-4, IO-46): beside
/// one read over HTTP the `@` of a name is written `%40` (D107), and that of a
/// location is not.
#[test]
fn no_message_shows_the_password_of_an_href() {
    let server = TestServer::start();
    let dir = Scratch::new();
    let local = dir.0.join("a.vpc");
    let hrefs = [
        // Locations of S3, with and without what D153 refuses.
        "/vsis3/AKIA:abc/SECRET@other/b.las?x",
        "s3://AKIA:abc/SECRET@other/b.las?x",
        "s3://SECRET@other/b.las?x",
        "S3://AKIA:abc/SECRET@other/b.las?x",
        "s3://AKIA:abc/SECRET@other/b.las",
        "/vsis3/AKIA:abc/SECRET@other/b.las",
        "s3://AKIA:abc/SECRET#SECRET@other/b.las?x",
        "s3://AKIA:abc/SECRET?SECRET@other/b.las",
        " s3://AKIA:abc/SECRET@other/b.las?x",
        "s3:/AKIA:abc/SECRET@other/b.las?x",
        // The @ is written %40, or is not there.
        "/vsis3/AKIA:abc/SECRET%40other/b.las?x",
        "s3://AKIA:abc/SECRET%40other/b.las?x",
        "s3://SECRET%40other/b.las?x",
        "s3://abc/SECRET%40other/b.las?x",
        "/vsis3/AKIA:abc/SECRET?x",
        "s3://AKIA:abc/SECRET?x",
        // URLs, and what is nearly one.
        "https://AKIA:abc/SECRET@other/b.las",
        "https://AKIA:abc/SECRET@other/b.las?x",
        "https://AKIA:abc/SECRET%40other/b.las",
        " https://AKIA:abc/SECRET@other/b.las",
        "https:/AKIA:SECRET@other/b.las",
        "/vsicurl/https://AKIA:abc/SECRET@other/b.las",
        "/vsicurl/s3://AKIA:abc/SECRET@other/b.las",
        "/vsicurl/AKIA:abc/SECRET@other/b.las",
        "\"https://AKIA:abc/SECRET@other/b.las",
        "ftp://AKIA:abc/SECRET@other/b.las",
        "/vsigs/AKIA:abc/SECRET@other/b.las",
        // With something before it, or without a scheme.
        "\"https://SECRET%40other/b.las",
        "\u{feff}https://SECRET%40other/b.las",
        "\u{feff}/vsicurl/https://SECRET%40other/b.las",
        "/vsicurl/SECRET%40other/b.las",
        "https://SECRET%40other/b.las",
        "\"https://AKIA:SECRET/b.las",
        "https://jane@SECRET%40other/b.las",
        "x: https://AKIA:SECRET/b.las",
    ];
    for base in ["local", "s3", "http"] {
        for href in hrefs {
            let vpc = collection(&[feature(href, json!({"pc:count": null}))]);
            let location = match base {
                "local" => {
                    std::fs::write(&local, &vpc).unwrap();
                    Location::local(local.clone())
                }
                "s3" => Location::parse("s3://bucket/v/a.vpc").unwrap(),
                _ => Location::parse(&server.url("/bucket/v/a.vpc")).unwrap(),
            };
            server.put("/bucket/v/a.vpc", vpc);
            let before = server.seen().len();
            let error = Catalog::build(&[location], &s3_sources(&server)).unwrap_err();
            let shown = format!("{error} {error:?}");
            assert!(
                shown.contains("href cannot be used"),
                "{base}: {href}: {shown}"
            );
            // A host is printed in lower case.
            let hidden = !shown.to_uppercase().contains("SECRET");
            assert!(hidden, "{base}: {href}: {shown}");
            let asked = server.seen().len() - before;
            assert_eq!(asked, usize::from(base != "local"), "{base}: {href}");
        }
    }
}

/// The message that refuses a location of S3 beside a VPC read over HTTP
/// (D106) names it as it is written.
#[test]
fn a_refused_location_of_s3_is_named_as_written() {
    let server = TestServer::start();
    let vpc = [Location::parse(&server.url("/a.vpc")).unwrap()];
    for start in ["s3://", "/vsis3/"] {
        let href = format!("{start}bucket/a b#1.las");
        server.put("/a.vpc", collection(&[feature(&href, json!({}))]));
        let error = Catalog::build(&vpc, &s3_sources(&server)).unwrap_err();
        let error = error.to_string();
        assert!(error.contains("file is s3://bucket/a b#1.las;"), "{error}");
    }
}

/// One object listed as an object of S3 and by its URL, read at the same time:
/// each answer is that of its own request, signed for the first and not for the
/// second (IO-4), which a private bucket refuses.
#[test]
fn a_signed_answer_is_not_given_to_an_unsigned_read() {
    for url_first in [true, false] {
        let server = TestServer::start();
        server.put("/other/x.las", bytes(KEYS));
        // Both reads wait at once.
        let late = || Fault::Delay(Duration::from_millis(200));
        server.faults("/other/x.las", [late(), late()]);
        let open = |href: &str| feature(href, json!({"pc:count": null}));
        let mut listed = [open(&server.url("/other/x.las")), open("s3://other/x.las")];
        if !url_first {
            listed.reverse();
        }
        server.put("/bucket/v/a.vpc", collection(&listed));
        let vpc = [Location::parse("s3://bucket/v/a.vpc").unwrap()];
        let catalog = Catalog::build(&vpc, &s3_sources(&server)).unwrap();
        assert_eq!(catalog.sources().len(), 2);
        let expected = [
            ("/other/x.las".into(), false),
            ("/other/x.las".into(), true),
        ];
        assert_eq!(asked(&server, 1), expected);
    }
}

/// What is let go of for an object of S3 is its own answer, and not that of
/// its URL (IO-11): the first is asked for again, the second is not.
#[test]
fn the_metadata_of_an_object_of_s3_is_let_go() {
    let server = TestServer::start();
    server.put("/other/x.las", bytes(KEYS));
    let sources = s3_sources(&server);
    let [s3, url] = ["s3://other/x.las", &server.url("/other/x.las")]
        .map(|text| sources.open(&Location::parse(text).unwrap()).unwrap());
    let read = |source: &Arc<dyn ByteSource>| source.read_metadata(0..100).unwrap();
    for _ in 0..2 {
        assert_eq!(read(&s3), read(&url));
    }
    assert_eq!(server.seen().len(), 2);
    sources.forget_metadata(&s3);
    read(&url);
    assert_eq!(server.seen().len(), 2);
    read(&s3);
    assert_eq!(server.seen().len(), 3);
    let signed = asked(&server, 2);
    assert_eq!(signed, [("/other/x.las".to_owned(), true)]);
}

/// A VPC read from S3 (D106): its relative names are objects beside it, it may
/// name objects of other buckets, all asked with signed requests, and a URL in
/// it is asked without.
#[test]
fn a_vpc_on_s3_names_s3_locations() {
    let server = TestServer::start();
    for path in ["/bucket/v/b%201.las", "/other/a.las", "/plain/c.las"] {
        server.put(path, bytes(KEYS));
    }
    let open = |href: &str| feature(href, json!({"pc:count": null}));
    let plain = server.url("/plain/c.las");
    let listed = [open("b 1.las"), open("s3://other/a.las"), open(&plain)];
    server.put("/bucket/v/a.vpc", collection(&listed));
    let vpc = [Location::parse("s3://bucket/v/a.vpc").unwrap()];
    let catalog = Catalog::build(&vpc, &s3_sources(&server)).unwrap();
    let found: Vec<String> = (catalog.sources().iter())
        .map(|s| s.location().to_string())
        .collect();
    assert_eq!(found, ["s3://bucket/v/b 1.las", "s3://other/a.las", &plain]);
    let expected = [
        ("/bucket/v/a.vpc", true),
        ("/bucket/v/b%201.las", true),
        ("/other/a.las", true),
        ("/plain/c.las", false),
    ];
    assert_eq!(asked(&server, 0), expected.map(|(p, s)| (p.to_string(), s)));
}

/// A VPC without end, or longer than the setting allows, is an error that
/// names it, the most that is read and what to do (IO-15, D109), and one that
/// is just as long as that is read. A local one has a maximum of its own.
#[test]
fn a_vpc_without_end_is_refused() {
    let server = Arc::new(TestServer::start());
    let listed = collection(&[feature("a.las", json!({}))]);
    let length = listed.len() as u64;
    let dir = Scratch::new();
    let local = [Location::local(dir.write("a.vpc", listed.clone()))];
    dir.copy(KEYS, "a.las");
    server.put("/a.vpc", listed);
    server.put(
        "/endless.vpc",
        "{\"type\":\"FeatureCollection\",\"features\":[",
    );
    server.faults("/endless.vpc", vec![Fault::Endless; 6]);
    let sources = |most| {
        let mut settings = HttpSettings::default();
        settings.max_vpc_bytes = most;
        ByteSources::new(settings, Environment::default())
    };
    let vpc = |path: &str| [Location::parse(&server.url(path)).unwrap()];
    assert!(Catalog::build(&vpc("/a.vpc"), &sources(length)).is_ok());
    assert!(Catalog::build(&local, &sources(1)).is_ok());
    for (path, most) in [("/a.vpc", length - 1), ("/endless.vpc", 1 << 20)] {
        let (vpc, sources) = (vpc(path), sources(most));
        let before = server.seen().len();
        let error = within(move || Catalog::build(&vpc, &sources).unwrap_err());
        assert!(error.is_too_long(), "{error}");
        let error = error.to_string();
        for part in [path, &most.to_string(), "max_vpc_bytes", "download"] {
            assert!(error.contains(part), "{part}: {error}");
        }
        assert_eq!(server.seen().len() - before, 1, "not retried");
    }
}

/// Errors of a remote VPC: missing, malformed, a file of it missing. They name
/// it, never its query string (IO-4).
#[test]
fn a_remote_vpc_that_cannot_be_read() {
    let server = TestServer::start();
    let vpc = Location::parse(&server.url("/v/a.vpc?sig=secret")).unwrap();
    let error = || {
        let error = Catalog::build(std::slice::from_ref(&vpc), &sources(64)).unwrap_err();
        assert!(!error.to_string().contains("secret"), "{error}");
        error
    };
    let missing = error();
    assert!(missing.is_not_found(), "{missing}");
    assert!(missing.to_string().contains("/v/a.vpc"), "{missing}");
    server.put("/v/a.vpc", "{\"type\":");
    let malformed = error().to_string();
    assert!(malformed.contains("/v/a.vpc") && malformed.contains("not JSON"));
    // Not looked for when the VPC says all: found when it is opened.
    server.put(
        "/v/a.vpc",
        collection(&[feature("gone.las", json!({"pc:count": null}))]),
    );
    let gone = error();
    assert!(gone.is_not_found(), "{gone}");
    assert!(gone.to_string().contains("/v/gone.las"), "{gone}");
    server.put("/v/a.vpc", collection(&[feature("gone.las", json!({}))]));
    let sources = sources(64);
    let catalog = Catalog::build(&[vpc], &sources).unwrap();
    assert!(catalog.fill_all(&sources).unwrap_err().is_not_found());
    assert!(!catalog.sources()[0].is_filled());
}

/// Local and remote files, and a directory, in one list: in the order given.
#[test]
fn local_and_remote_inputs_mix() {
    let server = TestServer::start();
    let dir = Scratch::new();
    dir.copy(KEYS, "tiles/b.las");
    dir.copy(KEYS, "tiles/a.las");
    let last = dir.copy(KEYS, "last.las");
    for path in ["/z.las", "/y.laz"] {
        server.put(path, bytes(KEYS));
    }
    let remote = |path: &str| Location::parse(&server.url(path)).unwrap();
    let inputs = [
        remote("/z.las"),
        Location::local(dir.0.join("tiles")),
        remote("/y.laz"),
        // Passed over, and not asked for.
        remote("/y.lax"),
        Location::local(last),
    ];
    let sources = sources(64);
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    assert_eq!(
        names(&catalog),
        ["z.las", "a.las", "b.las", "y.laz", "last.las"]
    );
    assert_eq!(requests(&sources), (2, 0));
    // One URL twice is refused before anything is asked (D73).
    let asked = server.seen().len();
    let twice = [remote("/z.las"), remote("/y.laz"), remote("/z.las")];
    let error = Catalog::build(&twice, &sources).unwrap_err();
    assert!(matches!(error, Error::SameFile { .. }), "{error}");
    assert_eq!(server.seen().len(), asked);
}

/// The bytes of a header, and of a VPC, are not kept once the catalog has
/// what it needs (OQ-72): read again, they are asked for again.
#[test]
fn the_bytes_of_headers_are_let_go() {
    let server = TestServer::start();
    server.put("/a.las", bytes(KEYS));
    let vpc = collection(&[feature("a.las", json!({"pc:count": null}))]);
    server.put("/a.vpc", vpc.clone());
    let sources = sources(64);
    let location = |path: &str| Location::parse(&server.url(path)).unwrap();
    Catalog::build(&[location("/a.vpc")], &sources).unwrap();
    assert_eq!(requests(&sources), (2, 0));
    // As they were read: the VPC whole, the file from its start.
    let read = |path: &str, range: Option<std::ops::Range<u64>>| {
        let source = sources.open(&location(path)).unwrap();
        match range {
            Some(range) => source.read_metadata(range).unwrap(),
            None => source.read_all_metadata(1 << 20).unwrap(),
        }
    };
    assert_eq!(read("/a.vpc", None), vpc.as_bytes());
    assert_eq!(read("/a.las", Some(0..100)), bytes(KEYS)[..100]);
    assert_eq!(requests(&sources), (4, 0));
    // What someone else reads is kept as before (IO-11), also when another
    // file is read by the catalog.
    server.put("/b.las", bytes(KEYS));
    Catalog::build(&[location("/b.las")], &sources).unwrap();
    assert_eq!(requests(&sources), (5, 0));
    read("/a.las", Some(0..100));
    assert_eq!(requests(&sources), (5, 0));
}

/// D74: the points of a file whose header the catalog read cost no request
/// for its header again: one read of the points and nothing else.
#[test]
fn a_file_is_opened_from_the_header_that_the_catalog_read() {
    let server = TestServer::start();
    server.put("/a.las", long_las(KEYS));
    server.put("/b.laz", bytes("lasr/Example.laz"));
    // Records that take more than is kept of a header.
    let mut long = bytes(KEYS);
    let points = u32::from_le_bytes(long[96..100].try_into().unwrap());
    let mut record = vec![0u8; 54];
    record[2..6].copy_from_slice(b"test");
    record[20..22].copy_from_slice(&40_000u16.to_le_bytes());
    record.resize(54 + 40_000, 7);
    let at = usize::from(u16::from_le_bytes([long[94], long[95]]));
    long[96..100].copy_from_slice(&(points + 40_054).to_le_bytes());
    let count = u32::from_le_bytes(long[100..104].try_into().unwrap()) + 1;
    long[100..104].copy_from_slice(&count.to_le_bytes());
    long.splice(at..at, record);
    server.put("/c.las", long);

    let sources = sources(8);
    for (path, again) in [("/a.las", 0), ("/b.laz", 0), ("/c.las", 1)] {
        let inputs = locations(&server, &[path.into()]);
        let catalog = Catalog::build(&inputs, &sources).unwrap();
        let before = server.seen().len();
        let file = catalog.open(0, &sources).unwrap();
        assert_eq!(server.seen().len() - before, again, "{path}");
        let direct = LasFile::open(sources.open(&inputs[0]).unwrap()).unwrap();
        assert_eq!(file.header(), direct.header(), "{path}");
        assert_eq!(file.records(), direct.records(), "{path}");
        assert_eq!(file.warnings(), direct.warnings(), "{path}");
        let read = |file: &LasFile| {
            let selected = file.select(&Selection::all());
            file.read(0..file.point_count(), &selected).unwrap()
        };
        assert_eq!(read(&file), read(&direct), "{path}");
    }

    // A COPC file: its hierarchy and its nodes, and not its header.
    server.put("/d.laz", bytes("synthetic/pdrf6/dataset.copc.laz"));
    let inputs = locations(&server, &["/d.laz".into()]);
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    let before = server.seen().len();
    let copc = CopcFile::new(catalog.open(0, &sources).unwrap()).unwrap();
    assert_eq!(server.seen().len(), before);
    let selected = copc.las().select(&Selection::all());
    let nodes = copc.nodes(&Query::default(), &selected).unwrap();
    assert!(!copc.read(&nodes[0], &selected).unwrap().is_empty());
    let starts_at_0 = |seen: &Seen| seen.header("range").unwrap().contains("=0-");
    assert!(!server.seen()[before..].iter().any(starts_at_0));

    // The file is another by the time its points are read (IO-1).
    let inputs = locations(&server, &["/a.las".into()]);
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    let mut longer = long_las(KEYS);
    longer.push(0);
    server.put("/a.las", longer);
    let file = catalog.open(0, &sources).unwrap();
    let error = file.read(0..10, &file.select(&Selection::all()));
    assert!(error.unwrap_err().to_string().contains("changed"));

    // A file on disk is opened, and nothing is kept of it; an index beyond the
    // sources is an error.
    let inputs = [Location::local(fixture(KEYS))];
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    assert!(catalog.open(0, &sources).unwrap().point_count() > 0);
    assert!(matches!(
        catalog.open(1, &sources),
        Err(Error::Catalog { .. })
    ));
}
