//! The library interface (BN-3, BN-4), used as a program outside of the workspace would:
//! nothing but `lasrust_engine::api` is named. The first three tests are the examples of its
//! page, on real files.

mod alone;
mod items;
#[path = "../schema/mod.rs"]
mod schema;
#[cfg(feature = "remote")]
#[path = "../requests/server.rs"]
#[allow(
    dead_code,
    reason = "this program needs a server that hangs, and no more"
)]
mod server;

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use lasrust_engine::api::{
    Event, Kind, Location, Makes, Next, Options, Outcome, Pipeline, Run, Values,
};
use serde_json::Value;

const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic/");

/// A directory of a test, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lasrust-api-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    /// A file in it, as a JSON text has it.
    fn name(&self, file: &str) -> String {
        self.0.join(file).to_str().unwrap().replace('\\', "/")
    }

    fn files(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.0).unwrap();
        let name = |f: std::io::Result<std::fs::DirEntry>| f.unwrap().file_name();
        let mut names: Vec<String> = files.map(|f| name(f).into_string().unwrap()).collect();
        names.sort_unstable();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The text of a pipeline over these files; `chunk` is 0 for a chunk of each.
fn text(files: &[&str], chunk: f64, stages: &str) -> String {
    let files: Vec<String> = files.iter().map(|f| f.replace('\\', "/")).collect();
    format!(
        r#"{{"processing": {{"ncores": [2]}}, "pipeline": [
        {{"algoname": "build_catalog", "chunk": {chunk}, "files": {files:?}}}, {{"algoname": "reader"}},
        {stages}]}}"#
    )
}

fn data(file: &str) -> String {
    format!("{DATA}{file}")
}

fn options(json: &str) -> Options {
    let mut options = Options::from_json(json).unwrap();
    options.memory = options.memory.or(Some(1 << 30));
    options
}

/// The loop of a front end that can be interrupted: the second example.
fn front_end(run: Run, mut interrupted: impl FnMut() -> bool) -> (Outcome, Vec<Event>) {
    let mut events = Vec::new();
    loop {
        if interrupted() {
            run.stop();
        }
        match run.next(Duration::from_millis(100)) {
            Next::Event(event) => events.push(event),
            Next::Quiet => {}
            Next::Ended => break,
        }
    }
    (run.wait(), events)
}

#[test]
fn a_pipeline_from_text_with_its_result() {
    let scratch = Scratch::new();
    let output = scratch.name("chm.tif");
    let stage = format!(
        r#"{{"algoname": "rasterize", "res": 10, "window": 10, "method": ["max"],
            "output": "{output}"}}"#
    );
    let text = text(&[&data("edges/tiles/west.las")], 0.0, &stage);
    let run = Run::start(Pipeline::from_text(&text).unwrap(), options("{}"));
    let mut printed = Vec::new();
    let outcome = run.wait_with(|event| printed.push(event));
    assert_eq!(
        (outcome.kind(), outcome.exit_status()),
        (Kind::Completed, 0),
        "{outcome:?}"
    );
    assert_eq!((outcome.error(), outcome.plan().is_none()), (None, true));
    let result: Value = serde_json::from_str(outcome.result().unwrap()).unwrap();
    assert_eq!(result, serde_json::json!([{ "rasterize": [output] }]));
    schema::assert_valid("result", &result);
    let report: Value = serde_json::from_str(outcome.report().unwrap()).unwrap();
    schema::assert_valid("report", &report);
    assert_eq!(scratch.files(), ["chm.tif"]);
    let Some(Event::Progress(last)) = printed.last() else {
        panic!("{printed:?}");
    };
    assert_eq!(
        (last.percent, last.chunks, last.of, last.is_last),
        (100.0, 1, 1, true)
    );
    assert!(last.points > 0);
}

/// Twice as many texts of stages as wait for the caller, of some 500 chunks.
fn flood(scratch: &Scratch) -> String {
    let stages = format!(
        r#"{{"algoname": "info"}}, {{"algoname": "info"}}, {{"algoname": "info"}},
        {{"algoname": "info"}}, {{"algoname": "write_las", "output": "{}"}}"#,
        scratch.name("all.las")
    );
    text(&[&data("pdrf6/dataset.las")], 1.5, &stages)
}

fn count(events: &[Event], of: fn(&Event) -> bool) -> usize {
    events.iter().filter(|event| of(event)).count()
}

const IS_TEXT: fn(&Event) -> bool = |event| matches!(event, Event::Text(_));

#[test]
fn an_interrupt_while_events_pour_in() {
    let scratch = Scratch::new();
    let file = scratch.0.join("pipeline.json");
    std::fs::write(&file, flood(&scratch)).unwrap();
    let begin = || {
        let pipeline = Pipeline::from_file(&file).unwrap();
        Run::start(pipeline, options(r#"{"threads": 2, "keep-going": true}"#))
    };
    // Without an interrupt every text comes, though the run is faster than its caller.
    let run = begin();
    thread::sleep(Duration::from_secs(1));
    let (outcome, events) = front_end(run, || false);
    assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
    let report: Value = serde_json::from_str(outcome.report().unwrap()).unwrap();
    let all = count(&events, IS_TEXT);
    assert_eq!(report["plan"]["chunks"], all / 4);
    assert!(all > 1500, "{all}");
    std::fs::remove_file(scratch.0.join("all.las")).unwrap();

    // The user presses Ctrl-C after the hundredth event, when the next is there already.
    let seen = Cell::new(0);
    let (outcome, events) = front_end(begin(), || {
        seen.set(seen.get() + 1);
        seen.get() == 100
    });
    assert_eq!(
        (outcome.kind(), outcome.exit_status()),
        (Kind::Stopped, 130)
    );
    assert_eq!(outcome.error(), Some("the run was interrupted"));
    assert_eq!(
        events.last().unwrap().to_string(),
        "error: the run was interrupted"
    );
    assert!(outcome.result().is_none());
    // No signal came: the program stopped it.
    let report: Value = serde_json::from_str(outcome.report().unwrap()).unwrap();
    schema::assert_valid("report", &report);
    assert_eq!(report["outcome"], "interrupted");
    assert_eq!(report["signal"], Value::Null);
    assert!(count(&events, IS_TEXT) < all, "{all}");
    assert_eq!(scratch.files(), ["pipeline.json"]);
}

/// A caller that is gone, while the run waits for it.
#[test]
fn a_run_that_is_dropped_ends_and_removes_its_files() {
    let scratch = Scratch::new();
    let run = Run::start(
        Pipeline::from_text(&flood(&scratch)).unwrap(),
        options("{}"),
    );
    // Longer than the whole run takes, which stands still at the thousandth text.
    thread::sleep(Duration::from_secs(4));
    assert!(!run.has_ended());
    drop(run);
    assert_eq!(scratch.files(), [""; 0]);
}

/// The points that a `callback` gave, by the place of their chunk.
type Given = std::collections::BTreeMap<usize, Vec<(String, Values)>>;

/// Runs a pipeline of the two tiles in squares of 40, with this many threads.
fn given(callback: &str, threads: usize) -> Given {
    let tiles = [
        &data("edges/tiles/west.las")[..],
        &data("edges/tiles/east.las"),
    ];
    let stages = format!(
        r#"{{"algoname": "add_attribute", "data_type": "int", "name": "whole", "description": ""}},
        {{"algoname": "add_attribute", "data_type": "short", "name": "scaled", "description": "",
          "scale": 0.5, "offset": 1}},
        {{"algoname": "edit_attribute", "attribute": "scaled", "value": 3, "filter": "Z > 0"}},
        {callback}"#
    );
    let pipeline = Pipeline::from_text(&text(&tiles, 40.0, &stages)).unwrap();
    let run = Run::start(pipeline, options(&format!(r#"{{"threads": {threads}}}"#)));
    let mut found = Given::new();
    let outcome = run.wait_with(|event| {
        let json: Value = serde_json::from_str(&event.to_json()).unwrap();
        schema::assert_valid("event", &json);
        let Event::Points(points) = event else {
            return;
        };
        assert_eq!(json["points"], points.len());
        let columns = points.columns().iter().map(|column| {
            assert_eq!(column.values().len(), points.len());
            (column.name().to_owned(), column.values().clone())
        });
        let before = found.insert(points.chunk(), columns.collect());
        assert!(before.is_none(), "{points:?} came twice");
    });
    assert_eq!(outcome.kind(), Kind::Completed, "{outcome:?}");
    let result: Value = serde_json::from_str(outcome.result().unwrap()).unwrap();
    assert_eq!(result, serde_json::json!([{ "callback": null }]));
    schema::assert_valid("result", &result);
    let report: Value = serde_json::from_str(outcome.report().unwrap()).unwrap();
    assert_eq!(report["plan"]["chunks"], found.len(), "{report}");
    found
}

/// Each point once, whatever the number of threads, with values as ST-44 has them.
#[test]
fn a_callback_gives_the_points_of_each_chunk() {
    let all = r#"{"algoname": "callback", "expose": "*", "drop_buffer": true}"#;
    let found = given(all, 1);
    assert_eq!(found, given(all, 4));
    assert!(found.len() > 4);
    let points = |found: &Given| found.values().map(|of| of[0].1.len()).sum::<usize>();
    assert_eq!(points(&found), 225);
    let types: Vec<Vec<(&str, &str)>> = (found.values())
        .map(|of| {
            of.iter()
                .map(|(name, v)| (&name[..], v.type_name()))
                .collect()
        })
        .collect();
    // Those of a chunk without points are the same.
    assert!(types.iter().all(|of| *of == types[0]), "{types:?}");
    assert!(found.values().any(|of| of[0].1.is_empty()));
    for of in [
        ("X", "f64"),
        ("Z", "f64"),
        ("Intensity", "u16"),
        ("ReturnNumber", "u8"),
        ("gpstime", "f64"),
        ("Withheld", "u8"),
        ("whole", "i32"),
        ("scaled", "f64"),
    ] {
        assert!(types[0].contains(&of), "{of:?} of {types:?}");
    }
    for of in found.values() {
        let scaled = of.iter().find(|(name, _)| name == "scaled").unwrap();
        assert_eq!(scaled.1, Values::F64(vec![3.0; of[0].1.len()]));
        let flag = of.iter().find(|(name, _)| name == "Withheld").unwrap();
        assert!(matches!(&flag.1, Values::U8(v) if v.iter().all(|&v| v < 2)));
    }

    // Extra attributes by their places, letters that name what is not there, and names.
    let names = |callback: &str| -> Vec<String> {
        let found = given(callback, 2).into_values().next().unwrap();
        found.into_iter().map(|(name, _)| name).collect()
    };
    assert_eq!(names(r#"{"algoname": "callback"}"#), ["X", "Y", "Z"]);
    let of = |expose: &str| {
        names(&format!(
            r#"{{"algoname": "callback", "expose": {expose}}}"#
        ))
    };
    assert_eq!(of(r#""E""#), ["whole", "scaled"]);
    assert_eq!(of(r#""29""#), ["scaled"]);
    assert_eq!(of(r#""tRw""#), ["gpstime", "Withheld"]);
    assert_eq!(of(r#"["none", "scaled", "z"]"#), ["Z", "scaled"]);
    assert_eq!(of(r#""R""#), [""; 0]);
}

/// Without `drop_buffer` the points around a chunk come too.
#[test]
fn a_callback_with_the_buffer() {
    let count = |more: &str| {
        let tiles = [
            &data("edges/tiles/west.las")[..],
            &data("edges/tiles/east.las"),
        ];
        let stage = format!(r#"{{"algoname": "callback"{more}}}"#);
        let text = text(&tiles, 40.0, &stage).replace(r#""chunk""#, r#""buffer": 20, "chunk""#);
        let mut count = 0;
        Run::start(Pipeline::from_text(&text).unwrap(), options("{}")).wait_with(|event| {
            if let Event::Points(points) = event {
                count += points.len();
            }
        });
        count
    };
    assert_eq!(count(r#", "drop_buffer": true"#), 225);
    assert!(count("") > 300);
}

/// A chunk waits until its points are let go of, while the caller does other things, and
/// a run that is to stop does not wait for them.
#[test]
fn a_chunk_waits_for_whoever_has_its_points() {
    let west = data("edges/tiles/west.las");
    let text = text(&[&west], 0.0, r#"{"algoname": "callback"}"#);
    let begin = || {
        let run = Run::start(Pipeline::from_text(&text).unwrap(), options("{}"));
        loop {
            match run.next(Duration::from_secs(10)) {
                Next::Event(Event::Points(points)) => return (run, points),
                Next::Event(_) => {}
                other => panic!("{other:?}"),
            }
        }
    };
    let (run, points) = begin();
    assert_eq!((points.chunk(), points.is_empty()), (0, false));
    assert!(points.name().contains("west"));
    thread::sleep(Duration::from_millis(300));
    assert!(!run.has_ended());
    // They stay as they are, also when the run is over.
    points.release();
    assert_eq!(run.outcome().kind(), Kind::Completed);
    assert_eq!(points.columns()[0].values().len(), points.len());

    let (run, points) = begin();
    run.stop();
    assert_eq!(run.outcome().kind(), Kind::Stopped);
    let (run, held) = begin();
    drop(run);
    assert!(points != held && points == points.clone());
}

/// What `wait` alone does not fetch keeps no run from its end.
#[test]
fn wait_alone_goes_on() {
    let scratch = Scratch::new();
    let run = Run::start(
        Pipeline::from_text(&flood(&scratch)).unwrap(),
        options("{}"),
    );
    assert_eq!(run.outcome().kind(), Kind::Completed);
    assert!(run.has_ended());
}

#[cfg(feature = "remote")]
mod remote {
    use std::time::Instant;

    use super::*;

    /// A server that answers nothing for a minute.
    fn hanging() -> (server::Server, String) {
        let server = server::Server::start();
        server.put(
            "/a.las",
            std::fs::read(data("edges/tiles/west.las")).unwrap(),
        );
        server.delay(Duration::from_secs(60));
        let text = text(
            &[&server.url("/a.las")],
            0.0,
            r#"{"algoname": "summarise"}"#,
        );
        (server, text)
    }

    fn asked(server: &server::Server) {
        let start = Instant::now();
        while server.asked().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(30));
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn an_interrupt_while_a_server_hangs() {
        for job in [Run::start, Run::plan] {
            let (server, text) = hanging();
            let run = job(Pipeline::from_text(&text).unwrap(), options("{}"));
            asked(&server);
            let (start, mut turns) = (Instant::now(), 0);
            let (outcome, events) = front_end(run, || {
                turns += 1;
                turns == 3
            });
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{:?}",
                start.elapsed()
            );
            assert_eq!(
                (outcome.kind(), outcome.exit_status()),
                (Kind::Stopped, 130)
            );
            assert!(outcome.report().is_none() && outcome.plan().is_none());
            assert_eq!(events, [Event::Error("the run was interrupted".into())]);
        }
    }

    /// Two threads wait for the outcome, and a third stops what they wait for.
    #[test]
    fn several_wait_while_another_stops() {
        for job in ["run", "info"] {
            let (server, text) = hanging();
            let start = Instant::now();
            let run = match job {
                "run" => Run::start(Pipeline::from_text(&text).unwrap(), options("{}")),
                _ => Run::info(&[Location::parse(server.url("/a.las")).unwrap()]),
            };
            let kinds = thread::scope(|scope| {
                let waits = [0, 1].map(|_| scope.spawn(|| run.outcome().kind()));
                asked(&server);
                run.stop();
                waits.map(|wait| wait.join().unwrap())
            });
            assert_eq!(kinds, [Kind::Stopped; 2]);
            assert_eq!(run.outcome().error(), Some("the run was interrupted"));
            assert_eq!(run.next(Duration::ZERO), Next::Ended);
            assert!(start.elapsed() < Duration::from_secs(30));
        }
    }

    /// One thread waits for the next event, and another stops the run.
    #[test]
    fn stop_from_another_thread() {
        let (server, text) = hanging();
        let run = Run::start(Pipeline::from_text(&text).unwrap(), options("{}"));
        let start = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                asked(&server);
                run.stop();
            });
            let next = run.next(Duration::from_secs(50));
            assert_eq!(
                next,
                Next::Event(Event::Error("the run was interrupted".into()))
            );
        });
        assert_eq!(run.next(Duration::MAX), Next::Ended);
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(run.wait().kind(), Kind::Stopped);
    }
}

#[test]
fn stages_needs_and_a_plan_without_a_run() {
    let scratch = Scratch::new();
    let stages = format!(
        r#"{{"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"}},
        {{"algoname": "rasterize", "connect": "t", "res": 5}},
        {{"algoname": "info"}}, {{"algoname": "summarise", "uid": "s"}},
        {{"algoname": "write_las", "output": "{}"}}"#,
        scratch.name("a.las")
    );
    let pipeline = Pipeline::from_text(&text(&[&data("edges/tiles/west.las")], 0.0, &stages));
    let pipeline = pipeline.unwrap();
    let all = pipeline.stages();
    let of: Vec<_> = all
        .iter()
        .map(|s| (s.number, s.name, s.makes, s.output))
        .collect();
    let expected = [
        (2, "reader", Makes::Nothing, false),
        (3, "triangulate", Makes::Triangulation, false),
        (4, "rasterize", Makes::Raster, false),
        (5, "info", Makes::Text, false),
        (6, "summarise", Makes::Summary, false),
        (7, "write_las", Makes::Points, true),
    ];
    assert_eq!(of, expected);
    assert_eq!((all[1].uid.as_str(), all[4].uid.as_str()), ("t", "s"));
    assert_eq!(
        (all[2].result_key, all[4].result_key),
        (None, Some("summary"))
    );
    let needs = pipeline.needs();
    assert!(
        needs.reads_points && !needs.streams && needs.buffer > 0.0,
        "{needs:?}"
    );

    // The same as JSON.
    let json: Value = serde_json::from_str(&pipeline.to_json()).unwrap();
    schema::assert_valid("pipeline", &json);
    assert_eq!(json["stages"].as_array().unwrap().len(), all.len());
    assert_eq!(
        json["stages"][5],
        serde_json::json!({
            "number": 7, "stage": "write_las", "uid": all[5].uid, "makes": "points",
            "output": true, "result_key": all[5].result_key,
        })
    );
    assert_eq!(json["needs"]["buffer"], needs.buffer);
    for (asks, option) in [
        (true, ""),
        (true, r#""progress": true"#),
        (false, r#""progress": false"#),
    ] {
        let text = format!(
            r#"{{"processing": {{{option}}}, "pipeline": [
                {{"algoname": "build_catalog", "files": ["a.las"]}}, {{"algoname": "reader"}}]}}"#
        );
        let pipeline = Pipeline::from_text(&text).unwrap();
        let json: Value = serde_json::from_str(&pipeline.to_json()).unwrap();
        assert_eq!(
            (pipeline.asks_for_progress(), &json["progress"]),
            (asks, &asks.into())
        );
    }
    assert_eq!(json["warnings"], serde_json::json!([]));

    let outcome = Run::plan(pipeline, options("{}")).wait();
    assert_eq!((outcome.kind(), outcome.error()), (Kind::Completed, None));
    assert!(outcome.result().is_none() && outcome.report().is_none());
    let plan = outcome.plan().unwrap();
    assert!(plan.to_string().contains("chunks       1\n"), "{plan}");
    let json: Value = serde_json::from_str(plan.to_json()).unwrap();
    assert_eq!(json["buffer"], needs.buffer);
    assert_eq!(scratch.files(), [""; 0]);

    // What a stage has in metres, and what streams.
    let of = |stages| {
        Pipeline::from_text(&text(&["a.las"], 0.0, stages))
            .unwrap()
            .needs()
    };
    let summary = of(r#"{"algoname": "summarise"}"#);
    assert!(summary.streams && summary.buffer == 0.0, "{summary:?}");
    let nothing = Pipeline::from_text(&text(&["a.las"], 0.0, r#"{"algoname": "nothing"}"#));
    assert!(!nothing.unwrap().needs().buffer.is_nan());
}

/// Of every stage that there is a pipeline of, the JSON is by its schema.
#[test]
fn every_pipeline_of_the_corpus_as_json() {
    let corpus = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/corpus");
    let mut made = std::collections::BTreeSet::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Ok(pipeline) = Pipeline::from_file(&file) else {
            continue;
        };
        let json: Value = serde_json::from_str(&pipeline.to_json()).unwrap();
        schema::assert_valid("pipeline", &json);
        for stage in json["stages"].as_array().unwrap() {
            // What is in files is in the result.
            let is_listed = !stage["result_key"].is_null() && stage["makes"] != "summary";
            assert_eq!(stage["output"], is_listed, "{}: {stage}", file.display());
            made.insert(stage["makes"].as_str().unwrap().to_owned());
        }
    }
    let every = [
        "features",
        "matrix",
        "nothing",
        "points",
        "raster",
        "summary",
        "text",
        "trees",
        "triangulation",
    ];
    assert!(made.iter().eq(every), "{made:?}");

    let odd = text(&["a.las"], 0.0, r#"{"algoname": "summarise", "colour": 1}"#);
    let odd = Pipeline::from_text(&odd).unwrap();
    let json: Value = serde_json::from_str(&odd.to_json()).unwrap();
    schema::assert_valid("pipeline", &json);
    let warnings: Vec<_> = odd.warnings().collect();
    assert_eq!((&json["warnings"], warnings.len()), (&warnings.into(), 1));
}

/// A raster file whose cells nobody has looked at: neither a panic nor a buffer that is
/// no number.
#[test]
fn needs_with_a_raster_file() {
    let stages = r#"{"algoname": "load_raster", "file": "a.tif", "band": 1, "uid": "r"},
        {"algoname": "transform_with", "connect": "r", "operator": "-"},
        {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean", "output": "b.tif"}"#;
    let needs = match Pipeline::from_text(&text(&["a.las"], 0.0, stages)) {
        Ok(pipeline) => pipeline.needs(),
        Err(error) => panic!("{error}"),
    };
    assert!(needs.buffer.is_finite() && !needs.streams, "{needs:?}");
}

#[test]
fn what_is_wrong_with_a_text_and_where() {
    let error = Pipeline::from_text("{\"pipeline\": [\n  {]}").unwrap_err();
    assert_eq!(
        (error.line(), error.column(), error.stage()),
        (Some(2), Some(4), None)
    );
    let text = text(&["a.las"], 0.0, r#"{"algoname": "rasterize", "res": -1}"#);
    let error = Pipeline::from_text(&text).unwrap_err();
    assert_eq!((error.line(), error.stage()), (None, Some(3)));
    assert!(
        error.to_string().starts_with("stage 3, 'rasterize': "),
        "{error}"
    );
    let error = Pipeline::from_file("no such file.json").unwrap_err();
    assert!(error.to_string().contains("no such file.json"), "{error}");
}

/// Everything after the text of the pipeline is an outcome.
#[test]
fn refusals_and_failures_are_outcomes() {
    let summary = r#"{"algoname": "summarise"}"#;
    let missing = Pipeline::from_text(&text(&["no such file.las"], 0.0, summary)).unwrap();
    let good = text(&[&data("edges/tiles/west.las")], 0.0, summary);
    let good = Pipeline::from_text(&good).unwrap();
    let mut small = Options::default();
    small.memory = Some(5);
    let mut no_dir = options("{}");
    no_dir.temp_dir = Some(data("edges/tiles/west.las").into());
    let cases = [
        (missing, options("{}")),
        (good.clone(), small),
        (good.clone(), no_dir),
    ];
    for (pipeline, options) in cases {
        for job in [Run::start, Run::plan] {
            let mut events = Vec::new();
            let run = job(pipeline.clone(), options.clone());
            let outcome = run.wait_with(|event| events.push(event));
            assert_eq!((outcome.kind(), outcome.exit_status()), (Kind::Refused, 2));
            let error = outcome.error().unwrap();
            assert_eq!(events, [Event::Error(error.to_owned())]);
            assert!(outcome.report().is_none());
        }
    }
    // A directory where the result is to be.
    let scratch = Scratch::new();
    let mut into = options("{}");
    into.result = Some(scratch.0.join("no/such/result.json"));
    let outcome = Run::start(good, into).wait();
    assert_ne!(outcome.kind(), Kind::Failed, "{:?}", outcome.error());
}

#[test]
fn a_run_with_a_chunk_that_failed_is_incomplete() {
    let scratch = Scratch::new();
    let mut bytes = std::fs::read(data("pdrf6/dataset.laz")).unwrap();
    // In the middle of the compressed points.
    let middle = bytes.len() / 2;
    bytes[middle..middle + 2000].fill(0xff);
    std::fs::write(scratch.0.join("bad.laz"), bytes).unwrap();
    let files = [&*scratch.name("bad.laz"), &data("edges/tiles/west.las")];
    let pipeline = text(&files, 0.0, r#"{"algoname": "summarise"}"#);
    let pipeline = Pipeline::from_text(&pipeline).unwrap();
    let outcome = Run::start(pipeline.clone(), options(r#"{"keep-going": true}"#)).wait();
    assert_eq!(
        (outcome.kind(), outcome.exit_status()),
        (Kind::Incomplete, 1)
    );
    assert_eq!(outcome.error(), Some("1 of 2 chunks failed"));
    assert!(outcome.result().is_some());
    let outcome = Run::start(pipeline, options("{}")).wait();
    assert_eq!((outcome.kind(), outcome.exit_status()), (Kind::Failed, 1));
    assert!(outcome.result().is_none() && outcome.report().is_some());
}

#[test]
fn events_and_options_as_their_schemas_say() {
    let scratch = Scratch::new();
    let pipeline = Pipeline::from_text(&flood(&scratch)).unwrap();
    let mut events = Vec::new();
    Run::start(pipeline, options("{}")).wait_with(|event| events.push(event));
    events.push(Event::Warning("a\u{1b}b".into()));
    events.push(Event::Error("no".into()));
    let mut kinds: Vec<String> = Vec::new();
    for event in &events {
        let json: Value = serde_json::from_str(&event.to_json()).unwrap();
        schema::assert_valid("event", &json);
        kinds.push(json["kind"].as_str().unwrap().to_owned());
    }
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds, ["error", "progress", "text", "warning"]);
    assert_eq!(
        Event::Warning("a\u{1b}b".into()).to_string(),
        r"warning: a\u{1b}b"
    );

    let of = schema::schema("options");
    for (json, is_valid) in [
        ("{}", true),
        (
            r#"{"threads": 0, "memory": "16G", "io-concurrency": 1024}"#,
            true,
        ),
        (
            r#"{"memory": 1048576, "keep-going": false, "keep-partial": true}"#,
            true,
        ),
        (
            r#"{"allow-missing": null, "temp-dir": "a", "report": "b", "result": null}"#,
            true,
        ),
        (r#"{"threads": "8"}"#, false),
        (r#"{"threads": -1}"#, false),
        (r#"{"memory": true}"#, false),
        (r#"{"memory": 5}"#, false),
        (r#"{"io-concurrency": 1025}"#, false),
        (r#"{"keep-going": 1}"#, false),
        (r#"{"keep_going": true}"#, false),
    ] {
        let value = serde_json::from_str(json).unwrap();
        assert_eq!(schema::errors(&of, &value).is_empty(), is_valid, "{json}");
        assert_eq!(Options::from_json(json).is_ok(), is_valid, "{json}");
    }
}

#[test]
fn info_and_locations() {
    let good = Location::parse(data("edges/tiles/west.las")).unwrap();
    let missing = Location::parse("no such file.las").unwrap();
    let mut events = Vec::new();
    let outcome = Run::info(&[good.clone(), missing]).wait_with(|event| events.push(event));
    assert_eq!(
        (outcome.kind(), outcome.exit_status()),
        (Kind::Incomplete, 1)
    );
    assert_eq!(outcome.error(), Some("1 of 2 sources could not be read"));
    let info = outcome.info().unwrap();
    assert_eq!((info.unreadable().len(), info.warnings().len()), (1, 0));
    assert_eq!(events, [Event::Error(info.unreadable().next().unwrap())]);
    assert_eq!(Run::info(&[good]).wait().kind(), Kind::Completed);
    let json: Value = serde_json::from_str(&info.to_json()).unwrap();
    assert_eq!(json["sources"].as_array().unwrap().len(), 1);
    let url = Location::parse("https://h/a.laz?sig=secret").unwrap();
    assert!(url.as_path().is_none());
    assert!(!format!("{url} {url:?}").contains("secret"), "{url:?}");
    assert!(Location::parse("gs://b/a.laz").is_err());
}
