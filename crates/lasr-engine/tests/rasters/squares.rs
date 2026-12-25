//! Runs that read no point and are split by what their cells take (EN-12, D438): the files
//! are those of the run whose chunks are whole.

use lasr_engine::engine::Engine;
use lasr_engine::output::OutputFiles;
use lasr_engine::reads::{Mode, ReadPlan, ReadSettings, Squares};
use serde_json::{Value, json};

use super::gaps::{tile, written};
use super::made::{Dir, Input, pool, run, text};
use super::random::Rng;
use super::runs::{Made, WAYS, files_of, made};

fn planned(input: &Input, squares: Option<Squares>) -> ReadPlan<'_> {
    let settings = ReadSettings {
        squares,
        ..ReadSettings::default()
    };
    let Input {
        pipeline,
        catalog,
        sources,
        ..
    } = input;
    ReadPlan::new(pipeline, catalog, sources, settings, &[]).unwrap()
}

/// Cuts every chunk.
fn all(side: f64) -> Option<Squares> {
    Some(Squares { side, within: 0 })
}

/// The files of a run with so many threads and this budget, and how many chunks it had.
fn files(
    input: &Input,
    dir: &Dir,
    squares: Option<Squares>,
    (threads, budget): (usize, u64),
) -> (Made, usize) {
    let plan = planned(input, squares);
    assert_eq!(plan.mode(), Mode::NoPoints);
    let (pool, files) = (pool(threads), OutputFiles::new(false, None).unwrap());
    let ended = run(Engine::new(&plan).unwrap(), &pool, &files, |settings| {
        settings.budget = budget;
    });
    let made = Made {
        ended,
        warnings: Vec::new(),
        files: files_of(dir),
    };
    (made.well(), plan.chunks().len())
}

/// Loads both bands of a raster file and takes them through one filter and through three,
/// some with files and some for a `write_cog` alone.
fn stages(file: &str, dir: &Dir, fill: &Value) -> Value {
    let fill = |uid: &str, from: &str| {
        let mut fill = fill.clone();
        fill["uid"] = uid.into();
        fill["connect"] = from.into();
        fill["output"] = dir.text(&format!("{uid}.tif")).into();
        fill
    };
    json!([
        {"algoname": "load_raster", "uid": "one", "file": file},
        {"algoname": "load_raster", "uid": "two", "file": file, "band": 2},
        {"algoname": "write_cog", "connect": "one", "output": dir.text("one.tif")},
        {"algoname": "focal", "uid": "a", "connect": "one", "size": 5, "fun": "mean",
            "output": dir.text("a.tif")},
        fill("b", "a"),
        {"algoname": "focal", "uid": "c", "connect": "b", "size": 7, "fun": "median",
            "output": dir.text("c.tif")},
        {"algoname": "write_cog", "connect": "c", "output": dir.text("c_cog.tif")},
        fill("d", "two"),
        {"algoname": "focal", "uid": "e", "connect": "two", "size": 3, "fun": "sum"},
        {"algoname": "write_cog", "connect": "e", "output": dir.text("e.tif")},
    ])
}

/// D438, D142: whatever the squares, the threads and the budget, and wherever the files lie.
#[test]
fn squares_give_the_files_of_whole_chunks() {
    let fill = json!({"algoname": "pit_fill", "lap_size": 3, "thr_lap": 0.1, "thr_spk": -0.1,
        "med_size": 3, "dil_radius": 0});
    are_those_of_whole_chunks(
        &[&TOUCH, &APART],
        &fill,
        &[(20.0, (1, 1 << 32)), (11.3, (4, 1))],
    );
}

/// With what `pit_fill` does by default, whose cells go by others far away.
#[test]
#[ignore = "takes long unoptimised"]
fn large_fixtures_squares_give_the_files_of_whole_chunks() {
    are_those_of_whole_chunks(
        &[
            &[[100.0, 200.0, 141.0, 233.0]],
            &TOUCH,
            &OVERLAP,
            &APART,
            &WITHIN,
        ],
        &json!({"algoname": "pit_fill"}),
        &[(20.0, (1, 1 << 32)), (7.0, (16, 1)), (11.3, (4, 1 << 26))],
    );
}

const TOUCH: [[f64; 4]; 2] = [[-30.0, -20.0, 0.0, 9.5], [0.0, -20.0, 31.25, 9.5]];
const OVERLAP: [[f64; 4]; 2] = [[10.0, 0.0, 40.0, 30.0], [31.0, 11.0, 60.5, 44.0]];
const WITHIN: [[f64; 4]; 2] = [[0.0, 0.0, 50.0, 40.0], [12.0, 12.0, 25.0, 21.0]];
/// In an L.
const APART: [[f64; 4]; 3] = [
    [0.0, 0.0, 20.0, 20.0],
    [27.0, 0.0, 47.0, 20.0],
    [0.0, 33.0, 20.0, 60.0],
];

fn are_those_of_whole_chunks(layouts: &[&[[f64; 4]]], fill: &Value, ways: &[(f64, (usize, u64))]) {
    let mut r = Rng(438);
    for (at, layout) in layouts.iter().enumerate() {
        let from = Dir::new();
        let tiles: Vec<_> = layout.iter().map(|&of| tile(&mut r, of, 900)).collect();
        let sources = written(&from, &tiles);
        // Its cells are not whole parts of the squares.
        let res = [1.0, 0.75][at % 2];
        let raster = json!([{"algoname": "rasterize", "res": res, "window": 2.5,
            "method": ["max", "z_mean"], "output": from.text("r.tif")}]);
        let document = String::from_utf8(text(&sources, &json!({}), &raster)).unwrap();
        made(&document, &from, WAYS[0], &|| false).well();

        let dir = Dir::new();
        let stages = stages(&from.text("r.tif"), &dir, fill);
        let input = Input::new(&sources, &json!({}), &stages);
        let (whole, chunks) = files(&input, &dir, None, (1, 1 << 32));
        assert_eq!((whole.files.len(), chunks), (7, layout.len()));
        for &(side, way) in ways {
            let (split, chunks) = files(&input, &dir, all(side), way);
            assert!(chunks > layout.len(), "{chunks}");
            for (name, bytes) in &whole.files {
                assert!(
                    split.files[name] == *bytes,
                    "{layout:?} {side} {way:?}: {name}"
                );
            }
        }
    }
}

/// Only what takes too much is cut, and nothing where the user would see it or it could
/// change a value.
#[test]
fn only_large_chunks_of_runs_that_do_not_show_it_are_split() {
    let from = Dir::new();
    let mut r = Rng(1);
    let boxes = [[0.0, 0.0, 60.0, 60.0], [60.0, 0.0, 70.0, 10.0]];
    let sources = written(&from, &boxes.map(|of| tile(&mut r, of, 100)));
    let raster = json!([{"algoname": "rasterize", "res": 1, "method": ["max"], "output": from.text("r.tif")}]);
    let document = String::from_utf8(text(&sources, &json!({}), &raster)).unwrap();
    made(&document, &from, WAYS[0], &|| false).well();
    let load = json!({"algoname": "load_raster", "uid": "r", "file": from.text("r.tif")});
    let focal = |output: &str| json!({"algoname": "focal", "connect": "r", "size": 3, "output": from.text(output)});
    let of = |catalog: Value, stages: Value, reader: Value| {
        let document = text(&sources, &catalog, &stages);
        let mut document: Value = serde_json::from_slice(&document).unwrap();
        document["pipeline"][1] = reader;
        Input::of(document.to_string().as_bytes())
    };
    let reader = json!({"algoname": "reader"});
    let plain = of(json!({}), json!([load, focal("a.tif")]), reader.clone());
    let names = |squares| -> Vec<String> {
        let plan = planned(&plain, squares);
        plan.chunks()
            .iter()
            .map(|chunk| chunk.name().to_owned())
            .collect()
    };
    let whole = names(None);
    assert_eq!(whole.len(), 2);
    let split = names(all(30.0));
    // The lines at the edges of the files cut nothing.
    assert_eq!(split.len(), 5);
    assert_eq!(split[4], whole[1]);
    assert_eq!(split[..2], [0, 1].map(|n| format!("{}_{n}", whole[0])));
    let plan = planned(&plain, all(30.0));
    assert_eq!(plan.squares(), Some(30.0));
    let first = plan.chunks().get(0).unwrap().core().bounds().unwrap();
    assert_eq!([first.xmin(), first.ymax()], [0.0, 60.0]);
    // Small enough, and too many pieces.
    let within = Some(Squares {
        side: 30.0,
        within: 1 << 30,
    });
    for squares in [None, within, all(1e-3), all(1e-300), all(100.0)] {
        assert_eq!(names(squares), whole);
        assert_eq!(planned(&plain, squares).squares(), None);
    }

    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 1});
    let points =
        json!({"algoname": "rasterize", "res": 1, "method": ["max"], "output": from.text("p.tif")});
    let query = json!({"algoname": "reader", "xmin": [1], "ymin": [1], "xmax": [50],
        "ymax": [50]});
    for (catalog, stages, reader) in [
        (json!({}), json!([load, focal("*_a.tif")]), &reader),
        (json!({}), json!([load, focal("a.vrt")]), &reader),
        (json!({}), json!([stop, load, focal("a.tif")]), &reader),
        (
            json!({"independent_files": true}),
            json!([load, focal("a.tif")]),
            &reader,
        ),
        (json!({"chunk": 40}), json!([load, focal("a.tif")]), &reader),
        (json!({}), json!([load, focal("a.tif")]), &query),
        // One that reads points is split by these.
        (json!({}), json!([load, focal("a.tif"), points]), &reader),
    ] {
        let input = of(catalog.clone(), stages.clone(), reader.clone());
        let [before, after] = [None, all(30.0)].map(|s| planned(&input, s).chunks().len());
        assert_eq!(before, after, "{catalog} {stages}");
        assert_eq!(planned(&input, all(30.0)).squares(), None);
    }
}
