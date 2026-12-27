//! The requests that planning a query makes of a remote source (EN-14, IO-39),
//! counted on a local server.

// Miri isolates the tests from the network.
#![cfg(all(not(miri), feature = "remote"))]

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use lasrust_engine::engine::{Engine, Outlook, RunKind, Settings};
use lasrust_engine::listing::Listing;
use lasrust_engine::pipeline::{self, Pipeline};
use lasrust_engine::plan::Split;
use lasrust_engine::prepare::{Prepared, RunOptions};
use lasrust_engine::reads::{ReadError, ReadPlan, ReadSettings, ReadUnit, WindowLimits};
use lasrust_engine::runner::Pool;
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};
use server::Server;

mod server;

fn bytes(relative: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = path.join(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn pipeline(url: &str, catalog: &Value, reader: &Value, stage: &Value) -> Pipeline {
    pipeline_of(&[url.to_owned()], catalog, reader, stage)
}

fn pipeline_of(urls: &[String], catalog: &Value, reader: &Value, stage: &Value) -> Pipeline {
    let mut all = [
        json!({"algoname": "build_catalog", "files": urls}),
        json!({"algoname": "reader"}),
        stage.clone(),
    ];
    for (stage, arguments) in all.iter_mut().zip([catalog, reader]) {
        let arguments = arguments.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(arguments);
    }
    let text = json!({"pipeline": all}).to_string();
    pipeline::read(text.as_bytes()).unwrap().pipeline
}

/// How often each path was asked for since the last call.
fn asked(server: &Server) -> BTreeMap<String, usize> {
    let mut asked = BTreeMap::new();
    for path in server.asked() {
        let name = path.trim_start_matches("/ept/").to_owned();
        *asked.entry(name).or_default() += 1;
    }
    asked
}

/// A dataset of a root, whose tile the catalog opens, and four quarters of 100 m, each with a
/// page of its own, which lists four nodes more.
fn dataset(server: &Server) {
    let info = json!({"dataType": "laszip", "hierarchyType": "json",
        "bounds": [0, 0, 0, 200, 200, 200], "points": 2100});
    server.put("/ept/ept.json", info.to_string());
    let mut root = serde_json::Map::new();
    root.insert("0-0-0-0".into(), json!(100));
    let tile = bytes("tests/data/lasr/Example.laz");
    server.put("/ept/ept-data/0-0-0-0.laz", &tile[..]);
    for (x, y) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let key = format!("1-{x}-{y}-0");
        root.insert(key.clone(), json!(-1));
        let mut page = serde_json::Map::new();
        page.insert(key.clone(), json!(100));
        for (dx, dy) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            page.insert(format!("2-{}-{}-0", 2 * x + dx, 2 * y + dy), json!(100));
        }
        let page = Value::Object(page).to_string();
        server.put(&format!("/ept/ept-hierarchy/{key}.json"), page);
        server.put(&format!("/ept/ept-data/{key}.laz"), &tile[..]);
    }
    let root = Value::Object(root).to_string();
    server.put("/ept/ept-hierarchy/0-0-0-0.json", root);
}

fn sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
}

const FILES: usize = 24;
const DELAY: u64 = 20;

const PAGES: [&str; 4] = [
    "ept-hierarchy/1-0-0-0.json",
    "ept-hierarchy/1-0-1-0.json",
    "ept-hierarchy/1-1-0-0.json",
    "ept-hierarchy/1-1-1-0.json",
];

/// D433, D438: the header of a remote raster is read once, however many sizes of chunks are
/// tried for the plan and for its warning.
#[test]
fn the_sizes_that_are_tried_ask_for_nothing() {
    let server = Server::start();
    let dir = std::env::temp_dir().join(format!("lasrust-sizes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let [made, file] = ["r.tif", "p.json"].map(|name| dir.join(name));
    let las = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/synthetic/edges/tiles/west.las");
    let las = las.to_str().unwrap();
    let plan = |stages: Value, chunk: f64, budget: u64| {
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": [las], "chunk": chunk}),
            json!({"algoname": "reader"}),
        ];
        all.extend(stages.as_array().unwrap().clone());
        std::fs::write(&file, json!({"pipeline": all}).to_string()).unwrap();
        let options = RunOptions {
            memory: Some(budget),
            threads: Some(1),
            ..RunOptions::default()
        };
        Prepared::read(&file, options).unwrap()
    };
    let raster = json!([{"algoname": "rasterize", "res": 0.1, "window": 0.1, "method": "max",
        "output": made.to_str().unwrap()}]);
    let prepared = plan(raster, 0.0, 1 << 30);
    let catalog = prepared.catalog().unwrap();
    let planned = prepared.plan(&catalog).unwrap();
    let pool = Pool::separate(NonZeroUsize::new(2).unwrap()).unwrap();
    let ended =
        Engine::new(&planned.reads)
            .unwrap()
            .run(Settings::new(&pool, 1 << 30, &prepared.files));
    assert_eq!(ended.message, None);
    server.put("/r.tif", std::fs::read(&made).unwrap());

    let load = json!([{"algoname": "load_raster", "uid": "r", "file": server.url("/r.tif")},
        {"algoname": "write_cog", "connect": "r",
            "output": dir.join("never.tif").to_str().unwrap()}]);
    // The run splits its chunks, is told a size, and finds none, whichever it asks for.
    let mut each = Vec::new();
    for (chunk, budget, told) in [
        (0.0, 1 << 30, None),
        (0.0, 48 << 20, None),
        (1000.0, 48 << 20, Some(", such as ")),
        (0.0, 1 << 20, Some("no size was found")),
    ] {
        let prepared = plan(load.clone(), chunk, budget);
        let catalog = prepared.catalog().unwrap();
        let planned = prepared.plan(&catalog).unwrap();
        let run = RunKind {
            budget,
            keep_going: false,
        };
        let outlook = Outlook::new(&planned.reads, run, 1).unwrap();
        let warning = Listing::new(&planned, &outlook).unwrap().warning();
        let text = warning.unwrap_or_default();
        assert_eq!(told.is_none(), text.is_empty(), "{chunk} {budget}: {text}");
        assert!(text.contains(told.unwrap_or_default()), "{text}");
        each.push((server.asked().len(), planned.reads.squares().is_some()));
    }
    assert!(
        each[0].0 > 0 && each.iter().all(|e| e.0 == each[0].0),
        "{each:?}"
    );
    assert_eq!([each[0].1, each[1].1], [false, true], "{each:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The pages among those that were asked for, each once.
fn pages(asked: &BTreeMap<String, usize>) -> Vec<&str> {
    let pages = asked
        .iter()
        .filter(|(name, _)| PAGES.contains(&name.as_str()));
    pages
        .map(|(name, count)| {
            assert_eq!(*count, 1, "{name}");
            name.as_str()
        })
        .collect()
}

/// The hierarchy of a remote dataset is read for the chunks of a window, for no
/// others, and once; no tile is.
#[test]
fn a_window_asks_for_the_pages_of_its_regions() {
    let server = Server::start();
    dataset(&server);
    let reader = json!({"xmin": [10.0, 110.0, 20.0], "ymin": [10.0, 110.0, 20.0],
        "xmax": [40.0, 140.0, 40.0], "ymax": [40.0, 140.0, 40.0]});
    let count = json!({"algoname": "summarise", "metrics": ["count"]});
    let pipeline = pipeline(&server.url("/ept/ept.json"), &json!({}), &reader, &count);
    let sources = sources();
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    asked(&server);
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
    assert!(asked(&server).is_empty(), "planned without a request");

    let one = WindowLimits {
        chunks: 1,
        ..WindowLimits::default()
    };
    let window = plan.window(0, one).unwrap();
    assert_eq!(pages(&asked(&server)), PAGES[..1]);
    let names: Vec<String> = window
        .units
        .iter()
        .map(|u| match &u.unit {
            ReadUnit::Tile(node) => node.key().to_string(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["0-0-0-0", "1-0-0-0", "2-0-0-0"]);
    // The second query is elsewhere; the third where the first is.
    plan.window(1, one).unwrap();
    assert_eq!(pages(&asked(&server)), PAGES[3..]);
    plan.window(2, one).unwrap();
    assert!(asked(&server).is_empty());
}

/// To split a query of a remote dataset takes the hierarchy of its region, and
/// not of the whole (EN-14).
#[test]
fn a_split_asks_for_the_pages_of_the_query() {
    let server = Server::start();
    dataset(&server);
    let raster = json!({"algoname": "rasterize", "res": 1, "window": 1, "method": ["z_p50"],
        "output": "/nowhere/out.tif"});
    for (reader, expected) in [
        (
            json!({"xmin": [10.0], "ymin": [10.0], "xmax": [90.0], "ymax": [90.0]}),
            &PAGES[..1],
        ),
        (json!({}), &PAGES[..]),
    ] {
        let pipeline = pipeline(&server.url("/ept/ept.json"), &json!({}), &reader, &raster);
        let sources = sources();
        let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
        asked(&server);
        let split = Split {
            target: 80,
            max_depth: 8,
        };
        let settings = ReadSettings {
            split,
            ..ReadSettings::default()
        };
        let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
        assert!(plan.chunks().len() >= 4, "{}", plan.chunks().len());
        assert_eq!(pages(&asked(&server)), expected);
        // What the chunks then read is known.
        while plan.window(0, WindowLimits::default()).unwrap().places.end < plan.chunks().len() {}
        assert!(asked(&server).is_empty());
    }
}

/// A COPC file is opened with its hierarchy whole, whatever is asked (IO-34),
/// once for all chunks; its points are not read.
#[test]
fn a_copc_file_is_opened_once() {
    let server = Server::start();
    let file = bytes("tests/data/synthetic/pdrf6/dataset.copc.laz");
    server.put("/ept/a.copc.laz", file);
    let count = json!({"algoname": "summarise", "metrics": ["count"]});
    let url = server.url("/ept/a.copc.laz");
    let pipeline = pipeline(&url, &json!({"chunk": 20.0}), &json!({}), &count);
    let sources = sources();
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
    assert!(plan.chunks().len() > 1);
    asked(&server);
    plan.units(&plan.chunks().get(0).unwrap()).unwrap();
    let first: usize = asked(&server).values().sum();
    assert!(first <= 3, "{first}");
    let window = plan.window(0, WindowLimits::default()).unwrap();
    assert_eq!(window.places.len(), plan.chunks().len());
    assert!(asked(&server).is_empty());
    // Closed after its last chunk, and opened again for who asks all the same.
    for chunk in plan.chunks().iter() {
        plan.done(&chunk);
    }
    plan.source(0).unwrap();
    assert!(!asked(&server).is_empty());
}

/// A remote COPC file with a damaged hierarchy is not opened to refuse `-depth`
/// while the run is planned (EN-10).
#[test]
fn a_damaged_remote_hierarchy_shows_when_units_are_listed() {
    let server = Server::start();
    let file = bytes("tests/golden/copc/made/damaged/page-cycle.copc.laz");
    server.put("/ept/a.copc.laz", file);
    let count = json!({"algoname": "summarise", "metrics": ["count"]});
    let url = server.url("/ept/a.copc.laz");
    let reader = json!({"filter": ["-depth 1"]});
    let pipeline = pipeline(&url, &json!({}), &reader, &count);
    let sources = sources();
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    asked(&server);
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
    assert!(asked(&server).is_empty());
    let error = plan.units(&plan.chunks().get(0).unwrap()).unwrap_err();
    // The damage, since a remote file is not read whole instead (D84).
    assert!(!matches!(error, ReadError::DepthLimit(_)), "{error}");
    assert!(error.to_string().contains("the two overlap"), "{error}");
}

/// The files of a window are opened side by side: each takes round trips of its
/// own.
#[test]
fn a_window_opens_its_files_side_by_side() {
    let server = Server::start();
    let file = bytes("tests/data/synthetic/pdrf6/dataset.copc.laz");
    let name = |i: usize| format!("/ept/{i}.copc.laz");
    let files: Vec<String> = (0..FILES).map(|i| server.url(&name(i))).collect();
    for i in 0..FILES {
        server.put(&name(i), &file[..]);
    }
    let count = json!({"algoname": "summarise", "metrics": ["count"]});
    let pipeline = pipeline_of(&files, &json!({}), &json!({}), &count);
    let sources = sources();
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
    asked(&server);
    server.delay(Duration::from_millis(DELAY));
    server.gather(5);
    let start = std::time::Instant::now();
    let window = plan.window(0, WindowLimits::default()).unwrap();
    println!(
        "{FILES} files with {DELAY} ms an answer in {:?}",
        start.elapsed()
    );
    assert_eq!(window.places.len(), FILES);
    assert!(window.chunks.iter().all(Result::is_ok));
    let asked = asked(&server);
    println!("{} requests", asked.values().sum::<usize>());
    assert_eq!(asked.len(), FILES);
    assert!(server.at_once() > 4, "{}", server.at_once());
}

fn quick() -> ByteSources {
    let mut http = HttpSettings::default();
    http.scheduler.backoff = Duration::from_millis(1);
    ByteSources::new(http, Environment::default())
}

/// A server that fails is asked for one chunk, and the window ends with its
/// error; once it answers again so does the plan.
#[test]
fn a_window_ends_where_a_server_fails() {
    let server = Server::start();
    let file = bytes("tests/data/synthetic/pdrf6/dataset.copc.laz");
    server.put("/ept/a.copc.laz", file);
    let count = json!({"algoname": "summarise", "metrics": ["count"]});
    let url = server.url("/ept/a.copc.laz");
    let pipeline = pipeline(&url, &json!({"chunk": 5.0}), &json!({}), &count);
    let sources = quick();
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
    assert!(plan.chunks().len() > 10);
    asked(&server);
    server.fail(true);
    let window = plan.window(0, WindowLimits::default()).unwrap();
    assert_eq!((window.places.clone(), window.chunks.len()), (0..1, 1));
    let error = window.chunks[0].as_ref().unwrap_err();
    assert!(error.concerns_run(), "{error}");
    // The attempts of one request.
    assert_eq!(asked(&server).values().sum::<usize>(), 6);
}

/// The damage of a source is of the source: every chunk that reads it is told,
/// and the source is asked for once.
#[test]
fn a_damaged_file_is_asked_for_once() {
    let server = Server::start();
    let file = bytes("tests/golden/copc/made/damaged/page-cycle.copc.laz");
    server.put("/ept/a.copc.laz", file);
    let count = json!({"algoname": "summarise", "metrics": ["count"]});
    let url = server.url("/ept/a.copc.laz");
    let pipeline = pipeline(&url, &json!({"chunk": 5.0}), &json!({}), &count);
    let sources = sources();
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap();
    asked(&server);
    let window = plan.window(0, WindowLimits::default()).unwrap();
    assert!(plan.chunks().len() > 1);
    assert_eq!(window.chunks.len(), plan.chunks().len());
    let first = asked(&server).values().sum::<usize>();
    assert!((1..=3).contains(&first), "{first}");
    for (place, chunk) in window.chunks.iter().enumerate() {
        let error = chunk.as_ref().unwrap_err();
        assert!(!error.concerns_run(), "{error}");
        let again = plan.units(&plan.chunks().get(place).unwrap()).unwrap_err();
        assert_eq!(error.to_string(), again.to_string());
        assert!(error.to_string().contains("the two overlap"), "{error}");
    }
    assert!(asked(&server).is_empty());
}

/// An index is not written for a file on a server: refused with the plan, and nothing is
/// asked of the server for it but what the catalog needs.
#[test]
fn a_remote_file_gets_no_index() {
    let server = Server::start();
    server.put("/ept/a.laz", bytes("tests/data/lasr/Example.laz"));
    let url = server.url("/ept/a.laz");
    for embedded in [false, true] {
        let stage = json!({"algoname": "write_lax", "embedded": embedded, "overwrite": true});
        let pipeline = pipeline(&url, &json!({}), &json!({}), &stage);
        let sources = sources();
        let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
        asked(&server);
        let settings = ReadSettings::default();
        let error = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]).unwrap_err();
        assert!(error.to_string().contains("is remote"), "{error}");
        assert!(asked(&server).is_empty());
    }
}
