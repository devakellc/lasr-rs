//! Runs that read no point and are split by what their cells take (EN-12, D438): the files
//! are those of the run whose chunks are whole.

use lasrust_engine::engine::{Engine, Outlook, RunKind, split_to_fit};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings, Squares, WindowLimits};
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

/// D438: the largest side, 1, 2 or 5 with zeros, with which all chunks fit; whole chunks
/// where none does. A file of 100 m in cells of 0.1 m.
///
/// The sides are worked out by hand, in MB. Every chunk takes 5.7 to read the file and to
/// write. Each cell takes 4 bytes in the window of the file and, of each stage, 4 in the
/// patch for the raster of the run and 4 in the raster that later stages take. Beside them
/// it takes, of the stage that works in most, 4 for the results of `focal` and 18 for those
/// of `pit_fill`. `focal` works in rows of 8 bytes a cell, 264 at most, and `pit_fill` in 23
/// cells more to each side. The memory for chunks is the budget without what the run keeps.
#[test]
fn chunks_are_split_by_the_largest_side_that_fits() {
    let from = Dir::new();
    let sources = written(&from, &[tile(&mut Rng(2), [0.0, 0.0, 100.0, 100.0], 100)]);
    let raster = json!([{"algoname": "rasterize", "res": 0.1, "method": ["max"],
        "output": from.text("r.tif")}]);
    let document = String::from_utf8(text(&sources, &json!({}), &raster)).unwrap();
    made(&document, &from, WAYS[0], &|| false).well();

    let load = json!({"algoname": "load_raster", "uid": "r", "file": from.text("r.tif")});
    let stage = |name: &str, connect: &str, uid: &str| {
        json!({"algoname": name, "connect": connect, "uid": uid,
            "output": from.text(&format!("{uid}.tif"))})
    };
    let focal = |fun: &str, size: f64| {
        let mut focal = stage("focal", "r", "a");
        focal["fun"] = fun.into();
        focal["size"] = size.into();
        focal
    };
    let mean = json!([load, focal("mean", 0.3)]);
    // Each thread sorts 41 rows of 296 cells of 13 bytes: 0.16.
    let median = json!([load, focal("median", 4.1)]);
    let pits = json!([load, stage("pit_fill", "r", "a")]);
    let chain = json!([
        load,
        focal("mean", 0.3),
        stage("pit_fill", "a", "b"),
        stage("pit_fill", "b", "c")
    ]);
    for (what, stages, mebibytes, threads, side) in [
        // 8.6 for chunks: 6.5 with 20 m, 9.7 with 50.
        ("mean", &mean, 12, 1, Some(20.0)),
        // 11.5 for them.
        ("mean", &mean, 16, 1, Some(50.0)),
        // 23.0, and the whole file takes 19.7.
        ("mean", &mean, 32, 1, None),
        // 11.4: 10.2 with 50 m. And 9.5 beside 16 threads that sort.
        ("median", &median, 16, 1, Some(50.0)),
        ("median", &median, 16, 16, Some(20.0)),
        // 3.2 beside them, less than any chunk takes: no small ones for nothing.
        ("median", &median, 8, 16, None),
        // 11.5: 7.8 with 20 m and 13.8 with 50, of which 3.5 are the 14 bytes of each cell
        // that `pit_fill` works in and gives back.
        ("pits", &pits, 16, 1, Some(20.0)),
        // 24.5: 23.5 with 50 m. The two that fill pits do not work at once: 5.5 more.
        ("chain", &chain, 34, 1, Some(50.0)),
        // 59.1: 54.7 whole. With what each stage works in until the end, 62.7.
        ("chain", &chain, 82, 1, None),
    ] {
        let input = Input::new(&sources, &json!({}), stages);
        let run = RunKind {
            budget: mebibytes << 20,
            keep_going: false,
        };
        let plan = split_to_fit(planned(&input, None), run, threads, &[]).unwrap();
        let what = format!("{what}, {mebibytes} MiB, {threads} threads");
        assert_eq!(plan.squares(), side, "{what}");
        let count = side.map_or(1, |side| (100.0 / side) as usize);
        // The points at the right and at the top edge have chunks of their own.
        let chunks = plan.chunks().len();
        assert!(
            (count * count..=(count + 1) * (count + 1)).contains(&chunks),
            "{what}: {chunks}"
        );
    }
}

/// The least budget that leaves the chunks of a plan what the largest of them needs.
fn least_budget(plan: &ReadPlan<'_>) -> u64 {
    let outlook = |budget| {
        let run = RunKind {
            budget,
            keep_going: false,
        };
        Outlook::new(plan, run, 1).unwrap()
    };
    let window = plan.window(0, WindowLimits::default()).unwrap();
    let each = window.chunks.into_iter().map(|c| c.unwrap().1.memory);
    let need = each.max().unwrap() + outlook(1 << 30).beside.of(0);
    // What a run keeps may go by its budget.
    let (mut low, mut high) = (0, 1 << 30);
    while low < high {
        let middle = (low + high) / 2;
        match outlook(middle).chunk_memory < need {
            true => low = middle + 1,
            false => high = middle,
        }
    }
    low
}

/// A side is taken when its largest chunk needs all that there is, and not with a byte less.
#[test]
fn a_chunk_may_take_all_that_there_is() {
    let from = Dir::new();
    let sources = written(&from, &[tile(&mut Rng(5), [0.0, 0.0, 100.0, 100.0], 100)]);
    let raster = json!([{"algoname": "rasterize", "res": 0.1, "method": ["max"],
        "output": from.text("r.tif")}]);
    let document = String::from_utf8(text(&sources, &json!({}), &raster)).unwrap();
    made(&document, &from, WAYS[0], &|| false).well();
    let stages = json!([
        {"algoname": "load_raster", "uid": "r", "file": from.text("r.tif")},
        {"algoname": "focal", "connect": "r", "size": 0.3, "fun": "mean",
            "output": from.text("a.tif")},
    ]);
    let input = Input::new(&sources, &json!({}), &stages);
    let side = |budget| {
        let run = RunKind {
            budget,
            keep_going: false,
        };
        let plan = split_to_fit(planned(&input, None), run, 1, &[]).unwrap();
        plan.squares()
    };
    let whole = least_budget(&planned(&input, None));
    assert_eq!([whole, whole - 1].map(side), [None, Some(50.0)]);
    let squares = least_budget(&planned(&input, all(50.0)));
    assert_eq!([squares, squares - 1].map(side), [Some(50.0), Some(20.0)]);
}

/// A filter lets go the raster that it writes for a chunk before the next one works, so its
/// whole tiles count once in a chain. The file is 52 m wide in cells of 0.1 m: 270,400 of
/// them, in four tiles of 262,144.
#[test]
fn the_tiles_of_a_chain_count_once() {
    let from = Dir::new();
    let sources = written(&from, &[tile(&mut Rng(3), [0.0, 0.0, 52.0, 52.0], 100)]);
    let raster = json!([{"algoname": "rasterize", "res": 0.1, "method": ["max"],
        "output": from.text("r.tif")}]);
    let document = String::from_utf8(text(&sources, &json!({}), &raster)).unwrap();
    made(&document, &from, WAYS[0], &|| false).well();
    let estimate = |stages: usize, name: &str| {
        let mut all = vec![json!({"algoname": "load_raster", "uid": "0",
            "file": from.text("r.tif")})];
        all.extend((1..=stages).map(|at| {
            json!({"algoname": "focal", "connect": (at - 1).to_string(),
                "uid": at.to_string(), "size": 0.3, "fun": "mean",
                "output": from.text(&format!("{at}{name}.tif"))})
        }));
        let input = Input::new(&sources, &json!({}), &Value::from(all));
        let plan = planned(&input, None);
        let mut window = plan.window(0, WindowLimits::default()).unwrap();
        window.chunks.remove(0).unwrap().1.memory
    };
    let more = |stages| estimate(stages, "_*") - estimate(stages, "");
    let (cells, tiles) = (270_400, 4 * 262_144);
    // With a file for each chunk a filter works in three rasters, one of them in tiles, and
    // keeps none. For the raster of the run it works in one, and keeps one until the end.
    assert_eq!(more(1), 4 * (2 * cells + tiles - 2 * cells));
    assert_eq!(more(2), 4 * (2 * cells + tiles - 3 * cells));
    assert_eq!(more(3), 4 * (2 * cells + tiles - 4 * cells));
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
