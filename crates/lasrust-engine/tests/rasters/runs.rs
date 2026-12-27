//! `rasterize` on the engine: the files that it writes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use lasrust_core::{BoundingBox, Grid, NODATA, PointCloud};
use lasrust_engine::engine::{Ended, Engine, Execute, Message, Needs, Own, StageChunk, StageRun};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::plan::Split;
use lasrust_engine::platform::Signal;
use lasrust_engine::reads::{ReadPlan, ReadSettings};
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::corpus::{self, CASES, Image, LARGE_CASES, is_as_lasr};
use super::golden::{self, Cells, Manifest};
use super::made::{Dir, Input, data, hooked, pool, run};
use super::tiff::Tiff;

/// How a run goes.
#[derive(Clone, Copy, Debug)]
pub struct Way {
    pub threads: usize,
    pub budget: u64,
    pub keep_going: bool,
}

/// Of one thread and of several, with chunks that merge as they stream and at their
/// ends, and with a store that has all it needs and one that has the least.
pub const WAYS: [Way; 4] = [
    Way {
        threads: 1,
        budget: 1 << 32,
        keep_going: false,
    },
    Way {
        threads: 2,
        budget: 1,
        keep_going: false,
    },
    Way {
        threads: 8,
        budget: 1 << 30,
        keep_going: true,
    },
    Way {
        threads: 3,
        budget: 1,
        keep_going: true,
    },
];

/// What a raster file holds.
pub fn image(bytes: &[u8]) -> Image {
    let read = |at: u64, n: usize| bytes[at as usize..][..n].to_vec();
    let tiff = Tiff::open(bytes.len() as u64, &read);
    // Without names there is no such tag.
    let text = match tiff.tags.contains_key(&42112) {
        true => tiff.text(42112),
        false => "",
    };
    let names = text.split("role=\"description\">").skip(1);
    let mut names: Vec<_> = names
        .map(|t| t[..t.find('<').unwrap()].to_owned())
        .collect();
    if text.is_empty() {
        names.resize(tiff.nbands, String::new());
    }
    assert_eq!(names.len(), tiff.nbands, "{text}");
    let bands = names.into_iter().enumerate();
    Image {
        size: [tiff.ncols as u64, tiff.nrows as u64],
        origin: tiff.origin(),
        bands: bands.map(|(band, name)| (name, tiff.band(band))).collect(),
    }
}

/// How a run ended, what it warned of, and the files that it left.
pub struct Made {
    pub ended: Ended,
    pub warnings: Vec<String>,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Made {
    pub fn well(self) -> Self {
        assert_eq!(self.ended.message, None);
        assert_eq!(self.ended.failed.len(), 0);
        self
    }

    pub fn image(&self, name: &str) -> Image {
        let names: Vec<_> = self.files.keys().collect();
        image(self.files.get(name).unwrap_or_else(|| panic!("{names:?}")))
    }

    /// The names that each stage that writes rasters gives in the result.
    pub fn results(&self, dir: &Dir) -> Vec<Vec<String>> {
        let results = self.ended.results.iter().filter_map(|result| match result {
            StageResult::Rasterize(names)
            | StageResult::Spikefree(names)
            | StageResult::Focal(names)
            | StageResult::PitFill(names)
            | StageResult::WriteCog(names) => Some(names),
            _ => None,
        });
        let before = dir.0.to_str().unwrap();
        // Windows takes both between the two.
        let name = |name: &String| {
            let name = name.strip_prefix(before).unwrap();
            name.trim_start_matches(['/', '\\']).to_owned()
        };
        results
            .map(|names| names.iter().map(name).collect())
            .collect()
    }
}

pub fn files_of(dir: &Dir) -> BTreeMap<String, Vec<u8>> {
    let names = dir.names().into_iter();
    let files = names.filter(|name| dir.0.join(name).is_file());
    files
        .map(|name| (name.clone(), std::fs::read(dir.0.join(name)).unwrap()))
        .collect()
}

/// `interrupted` says whether the run got a signal. How often it is asked goes by the time:
/// [`stopped_at`] stops a run at a step.
pub fn made(text: &str, dir: &Dir, way: Way, interrupted: &(dyn Fn() -> bool + Sync)) -> Made {
    made_failing(text, dir, way, interrupted, None)
}

/// The same with a stage in the place of each `filter` that keeps all points and fails the
/// chunk of this place.
pub fn made_failing(
    text: &str,
    dir: &Dir,
    way: Way,
    interrupted: &(dyn Fn() -> bool + Sync),
    fails: Option<usize>,
) -> Made {
    let input = Input::of(text.as_bytes());
    let plan = input.plan();
    let call = |call: &'static str, chunk: Option<&StageChunk<'_>>| match (call, chunk) {
        ("commit", Some(chunk)) if Some(chunk.plan().place()) == fails => {
            Err(Error::Stage("it fails".into()))
        }
        _ => Ok(()),
    };
    let engine = match fails {
        None => Engine::new(&plan).unwrap_or_else(|e| panic!("{e}")),
        Some(_) => hooked(&plan, Needs::default(), &call),
    };
    ran(engine, dir, way, interrupted)
}

/// A stage for the pipelines of [`stopped_at`], right after the reader.
pub fn steps() -> Value {
    json!({"algoname": "filter", "filter": ["Z < 0"]})
}

/// A run that gets a signal once so many steps are behind it, and how many there were. They
/// are what has happened, and as many in every run of a document, however long it takes:
/// for each chunk the calls of [`steps`] that come once, and after the last chunk, when
/// nothing waits any more, each time that the engine and its stages ask for a signal. The
/// last of these is before the first file gets its name, so that a run ends at any step.
pub fn stopped_at(at: u32, text: &str, dir: &Dir, way: Way) -> (Made, u32) {
    let input = Input::of(text.as_bytes());
    let plan = input.plan();
    let (steps, are_joined) = (AtomicU32::new(0), AtomicBool::new(false));
    let call = |call: &'static str, _: Option<&StageChunk<'_>>| {
        if ["begin", "end", "commit", "merge", "join", "finish"].contains(&call) {
            steps.fetch_add(1, Ordering::SeqCst);
        }
        if call == "finish" {
            are_joined.store(true, Ordering::SeqCst);
        }
        Ok(())
    };
    let interrupted = || {
        let step = match are_joined.load(Ordering::SeqCst) {
            true => steps.fetch_add(1, Ordering::SeqCst),
            // The runner asks every few milliseconds while it waits.
            false => steps.load(Ordering::SeqCst),
        };
        step >= at
    };
    let made = ran(
        hooked(&plan, Needs::default(), &call),
        dir,
        way,
        &interrupted,
    );
    (made, steps.load(Ordering::SeqCst))
}

fn ran(
    engine: Engine<'_, '_>,
    dir: &Dir,
    way: Way,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Made {
    let warnings = Mutex::new(engine.warnings().to_vec());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            warnings.lock().unwrap().push(text.to_owned());
        }
    };
    let interrupted = || interrupted().then_some(Signal::Interrupt);
    let (pool, files) = (pool(way.threads), OutputFiles::new(false, None).unwrap());
    let ended = run(engine, &pool, &files, |settings| {
        settings.budget = way.budget;
        settings.keep_going = way.keep_going;
        settings.interrupted = &interrupted;
        settings.tell = &tell;
    });
    Made {
        ended,
        warnings: warnings.into_inner().unwrap(),
        files: files_of(dir),
    }
}

/// The two that differ most, for the many cases of a test that has to be fast.
pub const FAR: [Way; 2] = [WAYS[0], WAYS[3]];

pub fn in_two_ways(text: &dyn Fn(&Dir) -> String) -> Made {
    in_ways(&FAR, text)
}

/// The files that a document gives in each way, which are the same bytes.
pub fn in_ways(ways: &[Way], text: &dyn Fn(&Dir) -> String) -> Made {
    let mut first: Option<Made> = None;
    for &way in ways {
        let dir = Dir::new();
        let made = made(&text(&dir), &dir, way, &|| false).well();
        if let Some(first) = &first {
            assert!(made.files == first.files, "{way:?}");
            continue;
        }
        let mut listed: Vec<_> = made.results(&dir).concat();
        listed.sort();
        let rasters = made.files.keys().filter(|name| name.ends_with(".tif"));
        assert!(rasters.eq(&listed), "{listed:?}");
        first = Some(made);
    }
    first.unwrap()
}

/// The document of a case without the stages that this engine does not run yet.
pub fn document(id: &str, dir: &Dir) -> String {
    let text = corpus::text(id, dir.0.to_str().unwrap());
    let mut document: Value = serde_json::from_str(&text).unwrap();
    let stages = document["pipeline"].as_array_mut().unwrap();
    stages.retain(|stage| stage["algoname"] != "write_las");
    document.to_string()
}

/// The files of a case, against those that lasR wrote. Gives the cells of each band
/// that were not compared.
fn is_case(id: &str, ways: &[Way]) -> (Made, BTreeMap<String, Vec<usize>>) {
    let made = in_ways(ways, &|dir| document(id, dir));
    let case = Manifest::load().case(id);
    let names = std::fs::read_dir(&case.dir).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut skipped = BTreeMap::new();
    for name in names.filter_map(|name| name.strip_suffix(".tif.json").map(str::to_owned)) {
        let file = format!("{name}.tif");
        let cells = is_as_lasr(&case, &file, &made.image(&file));
        skipped.insert(file, cells);
    }
    let rasters = made.files.keys().filter(|name| name.ends_with(".tif"));
    assert!(rasters.eq(skipped.keys()), "{id}: {:?}", skipped.keys());
    (made, skipped)
}

/// The rasters that `corpus` compares with lasR's, and where a deviation names cells
/// with those of one chunk.
fn is_as_in_corpus(cases: &[corpus::Known], ways: &[Way]) {
    for (id, file, skipped) in cases {
        let (made, cells) = is_case(id, ways);
        assert_eq!(cells[*file], *skipped, "{id}");
        let store = corpus::Run::of(id).merged();
        assert!(made.image(file) == Image::of(&store), "{id}");
    }
}

#[test]
fn the_files_of_the_cases_are_those_of_lasr() {
    is_as_in_corpus(CASES, &FAR);
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_files_of_the_cases_are_those_of_lasr() {
    is_as_in_corpus(LARGE_CASES, &WAYS);
    is_as_in_corpus(CASES, &WAYS);
}

/// Cases whose rasters lasR's cells alone say.
fn is_lasr(ids: &[&str], ways: &[Way]) {
    for id in ids {
        let (_, skipped) = is_case(id, ways);
        // Ties of a mode, and moments that lasR rounds (V26, V44): lasrust-algo has the
        // tests of these values.
        let named: usize = match *id {
            "rasterize_metrics_sparse" => 18,
            "rasterize_all_metrics" => 1985,
            // Points on the south edge of the raster, which lasR loses (V21).
            "rasterize_rectangles_rim" => 4,
            "rasterize_rectangles_rim_streaming" => 2,
            _ => 0,
        };
        assert_eq!(skipped.values().flatten().sum::<usize>(), named, "{id}");
    }
}

#[test]
fn filters_metrics_and_files_of_chunks_are_those_of_lasr() {
    is_lasr(
        &[
            "rasterize_metrics_sparse",
            "rasterize_extrabytes_filter",
            "rasterize_cell_lines_per_chunk",
            "rasterize_ept_per_chunk",
            "independent_files_filters",
            "crs_wkt1_compound",
            "crs_none",
        ],
        &FAR,
    );
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_filters_metrics_and_files_of_chunks_are_those_of_lasr() {
    is_lasr(
        &[
            "rasterize_metrics",
            "rasterize_all_metrics",
            "rasterize_default_value",
            "rasterize_streaming_metrics",
            "rasterize_streaming_filter",
            "rasterize_circle_rim",
            "rasterize_rectangles_rim",
            "rasterize_rectangles_rim_streaming",
            "rasterize_dsm",
            "rasterize_window",
            "rasterize_per_chunk",
            "rasterize_per_chunk_empty",
            "rasterize_tags",
            "processing_nested",
        ],
        &WAYS,
    );
}

/// D457: with `independent_files` lasR cuts a loaded raster at the edge of the file (V481).
/// Ours goes on: where the two differ it has what lasR has in a run that is not told to run
/// its files alone, and elsewhere what lasR has in both.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_a_loaded_raster_is_that_of_lasr_in_a_plain_run() {
    // The cells that lasR gives a value and ours are not, by their places on its grid: that of
    // the whole file of the raster, where ours has the region of the points (D431).
    let unlike = |id: &str| -> (Made, BTreeSet<[u64; 2]>) {
        let made = in_ways(&WAYS, &|dir| document(id, dir));
        let case = Manifest::load().case(id);
        let header = case.summary("mean.tif");
        let west = header["origin"][0].as_f64().unwrap();
        let north = header["origin"][1].as_f64().unwrap();
        let ncols = header["width"].as_u64().unwrap();
        let cells = std::fs::read(case.dir.join("mean.tif.f32")).unwrap();
        let ours = made.image("mean.tif");
        let [x, y, res] = ours.origin;
        let first = [(north - y) / res, (x - west) / res].map(|by| by as u64);
        let mut unlike = BTreeSet::new();
        for (i, cell) in (0u64..).zip(cells.chunks(4)) {
            let lasr = f32::from_le_bytes(cell.try_into().unwrap());
            let at = [i / ncols, i % ncols];
            let [row, col] = [0, 1].map(|axis| at[axis].checked_sub(first[axis]));
            let inside = row
                .zip(col)
                .filter(|&(row, col)| row < ours.size[1] && col < ours.size[0]);
            let found = inside.map_or(NODATA, |(row, col)| {
                ours.bands[0].1[(row * ours.size[0] + col) as usize]
            });
            if (found == NODATA) != (lasr == NODATA) || (found - lasr).abs() > 1e-5 * lasr.abs() {
                unlike.insert(at);
            }
        }
        (made, unlike)
    };
    let (plain, cells) = unlike("focal_load_raster");
    assert_eq!(cells, BTreeSet::new());
    let id = "focal_load_raster_independent";
    let (alone, cells) = unlike(id);
    let Some(Cells::Some(named)) = Manifest::load().case(id).skipped_cells("mean.tif", "mean")
    else {
        panic!("no cells are named");
    };
    assert_eq!(named.len(), 852);
    assert!(named.into_iter().eq(cells));
    assert!(alone.files["mean.tif"] == plain.files["mean.tif"]);
}

/// A run with rasters whose chunks are split into pieces of few points, or not.
pub fn split_or_not(text: &str, dir: &Dir, way: Way, target: Option<u64>) -> (Made, usize) {
    let input = Input::of(text.as_bytes());
    let mut settings = ReadSettings::default();
    if let Some(target) = target {
        settings.split = Split {
            target,
            max_depth: 3,
        };
    }
    let plan = ReadPlan::new(
        &input.pipeline,
        &input.catalog,
        &input.sources,
        settings,
        &[],
    );
    let plan = plan.unwrap();
    let pieces = plan.chunks().iter().filter(|c| c.piece().is_some()).count();
    let made = ran(Engine::new(&plan).unwrap(), dir, way, &|| false);
    (made.well(), pieces)
}

/// DM-32: in a query with a buffer a metric that streams has the value that it has beside
/// one that does not, in a run that streams and in one that is loaded, whether the query
/// is split or not, and where queries overlap, touch or lie in one another.
#[test]
fn the_metrics_of_a_query_are_of_the_same_points() {
    metrics_of_queries(&[1, 3], &WAYS[2..3], &[Some(200)]);
}

#[test]
#[ignore = "takes a minute without optimizations"]
fn large_fixtures_the_metrics_of_many_queries_are_of_the_same_points() {
    metrics_of_queries(&[0, 1, 2, 3, 4], &WAYS, &[None, Some(200)]);
}

fn metrics_of_queries(numbers: &[usize], ways: &[Way], targets: &[Option<u64>]) {
    let file = data("synthetic/pdrf6/dataset.copc.laz");
    let document = json!({"pipeline": [{"algoname": "build_catalog", "files": [file.clone()]},
        {"algoname": "reader"}, {"algoname": "nothing"}]});
    let b = Input::of(document.to_string().as_bytes()).catalog.sources()[0].bounds();
    let at = |x: f64, y: f64| {
        [
            b.xmin() + x * (b.xmax() - b.xmin()),
            b.ymin() + y * (b.ymax() - b.ymin()),
        ]
    };
    let rectangles = |of: &[[f64; 4]]| {
        let ends = |low: usize, axis: usize| -> Vec<f64> {
            of.iter().map(|r| at(r[low], r[low + 1])[axis]).collect()
        };
        json!({"algoname": "reader", "xmin": ends(0, 0), "ymin": ends(0, 1),
            "xmax": ends(2, 0), "ymax": ends(2, 1)})
    };
    let circles = |of: &[[f64; 3]]| {
        let centre =
            |axis: usize| -> Vec<f64> { of.iter().map(|c| at(c[0], c[1])[axis]).collect() };
        let radius: Vec<f64> = of.iter().map(|c| c[2] * (b.xmax() - b.xmin())).collect();
        json!({"algoname": "reader", "xcenter": centre(0), "ycenter": centre(1),
            "radius": radius})
    };
    let mut pieces = [0; 2];
    let readers = [
        circles(&[[0.5, 0.45, 0.23]]),
        circles(&[[0.4, 0.45, 0.2], [0.6, 0.5, 0.25]]),
        rectangles(&[[0.12, 0.21, 0.83, 0.77]]),
        rectangles(&[[0.1, 0.2, 0.47, 0.8], [0.47, 0.2, 0.9, 0.8]]),
        rectangles(&[[0.3, 0.3, 0.6, 0.6], [0.1, 0.1, 0.9, 0.9]]),
    ];
    for (number, reader) in numbers.iter().map(|&number| (number, &readers[number])) {
        let filter = [json!([""]), json!(["Intensity >= 3"])][number % 2].clone();
        let raster = |dir: &Dir, method: Value, name: &str| {
            json!({"algoname": "rasterize", "res": 1, "window": 1, "method": method,
                    "filter": filter, "output": dir.text(name)})
        };
        let of = |rasters: &dyn Fn(&Dir) -> Vec<Value>, way: Way, target: Option<u64>| {
            let dir = Dir::new();
            let mut stages = vec![
                json!({"algoname": "build_catalog", "files": [file.clone()], "buffer": 2}),
                reader.clone(),
            ];
            stages.extend(rasters(&dir));
            let text = json!({ "pipeline": stages }).to_string();
            split_or_not(&text, &dir, way, target)
        };
        let streams = json!(["max", "min", "count"]);
        let alone = |dir: &Dir| vec![raster(dir, streams.clone(), "a.tif")];
        let both = |dir: &Dir| {
            let all = json!(["max", "min", "count", "z_mean"]);
            vec![
                raster(dir, streams.clone(), "a.tif"),
                raster(dir, all, "b.tif"),
            ]
        };
        let (made, _) = of(&alone, WAYS[0], None);
        let expected = made.image("a.tif");
        assert!(expected.bands[2].1.iter().any(|&count| count > 1.0));
        for &way in ways {
            assert!(
                of(&alone, way, None).0.files == made.files,
                "{reader} {way:?}"
            );
            for &target in targets {
                let (loaded, of_run) = of(&both, way, target);
                pieces[usize::from(target.is_some())] += of_run;
                assert!(
                    loaded.files["a.tif"] == made.files["a.tif"],
                    "{reader} {way:?}"
                );
                let beside = loaded.image("b.tif");
                assert!(beside.bands[..3] == expected.bands[..], "{reader} {way:?}");
            }
        }
    }
    assert!(pieces[0] == 0 && pieces[1] > 3, "{pieces:?}");
}

/// DM-32: rectangles that touch or overlap give the counts of the one that they make up
/// together, in runs of every kind; a file for each keeps all points of its own.
#[test]
fn rectangles_that_meet_count_each_point_once() {
    let file = data("synthetic/pdrf6/dataset.copc.laz");
    let of = |ends: [&[f64]; 2], name: &str, way: Way, target: Option<u64>, loads: bool| {
        let dir = Dir::new();
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": [file.clone()]},
            {"algoname": "reader", "xmin": ends[0], "xmax": ends[1],
                "ymin": vec![4_400_003.0; ends[0].len()], "ymax": vec![4_400_027.0; ends[0].len()]},
            {"algoname": "nothing", "loop": loads},
            {"algoname": "rasterize", "res": 5, "window": 5, "method": ["count", "max"],
                "output": dir.text(name)},
        ]});
        split_or_not(&text.to_string(), &dir, way, target)
    };
    let (west, east) = (500_018.0, 500_043.0);
    let one: [&[f64]; 2] = [&[west], &[east]];
    let (made, _) = of(one, "a.tif", WAYS[0], None, false);
    let expected = made.image("a.tif");
    for ends in [
        [&[west, 500_031.5][..], &[500_031.5, east][..]],
        [&[500_024.0, west], &[east, 500_037.0]],
    ] {
        let (made, _) = of(ends, "a.tif", WAYS[0], None, false);
        assert!(made.image("a.tif") == expected, "{ends:?}");
        let (made, pieces) = of(ends, "a.tif", WAYS[2], Some(200), true);
        assert!(made.image("a.tif") == expected && pieces > 3, "{ends:?}");
        let (made, _) = of(ends, "{XMIN}.tif", WAYS[2], None, false);
        for (number, name) in made.files.keys().enumerate() {
            let west: f64 = name.trim_end_matches(".tif").parse().unwrap();
            let at = ends[0]
                .iter()
                .position(|&x| (x - west).abs() < 1.0)
                .unwrap();
            let own: [&[f64]; 2] = [&ends[0][at..=at], &ends[1][at..=at]];
            let (alone, _) = of(own, "{XMIN}.tif", WAYS[0], None, false);
            assert!(alone.files[name] == made.files[name], "{number} {name}");
        }
        assert_eq!(made.files.len(), 2);
    }
}

/// D424: a query that is stopped before a raster owns none of its points and cells: what it
/// shares with a later one is that one's, as if the first were not there. Stopped after the
/// raster it is as if it were not stopped.
#[test]
fn a_query_that_is_stopped_owns_nothing() {
    let file = data("synthetic/pdrf6/dataset.copc.laz");
    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2});
    let count = json!([
        {"algoname": "rasterize", "res": 2, "window": 2, "method": ["count", "max"]}]);
    let triangles = json!([
        {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
        {"algoname": "rasterize", "res": 2, "connect": "t", "uid": "r"}]);
    let filtered = json!([triangles[0], triangles[1],
        {"algoname": "focal", "connect": "r", "size": 6, "fun": "mean"}]);
    let both: [&[f64]; 2] = [&[500_018.0, 500_022.0], &[500_037.0, 500_043.0]];
    let last: [&[f64]; 2] = [&both[0][1..], &both[1][1..]];
    for stages in [&count, &triangles, &filtered] {
        // The values, without their places: the grid is over all queries.
        let of = |ends: [&[f64]; 2], stop_at: Option<usize>, way: Way| {
            let dir = Dir::new();
            let mut all = vec![
                json!({"algoname": "build_catalog", "files": [file.clone()]}),
                json!({"algoname": "reader", "xmin": ends[0], "xmax": ends[1],
                    "ymin": vec![4_400_003.0; ends[0].len()],
                    "ymax": vec![4_400_027.0; ends[0].len()]}),
            ];
            all.extend(stages.as_array().unwrap().iter().cloned());
            all.last_mut().unwrap()["output"] = json!(dir.text("a.tif"));
            if let Some(at) = stop_at {
                all.insert(at.min(all.len()), stop.clone());
            }
            let text = json!({ "pipeline": all }).to_string();
            let made = made(&text, &dir, way, &|| false).well();
            let bands = made.image("a.tif").bands;
            let values = bands.into_iter().map(|(name, values)| {
                let held = values.into_iter().filter(|&v| v != lasrust_core::NODATA);
                let mut held: Vec<f32> = held.collect();
                held.sort_by(f32::total_cmp);
                (name, held)
            });
            values.collect::<Vec<_>>()
        };
        let (whole, alone) = (of(both, None, WAYS[0]), of(last, None, WAYS[0]));
        assert!(alone[0].1.len() > 50 && whole != alone, "{stages}");
        for way in FAR {
            // Before the reader, and between it and the raster.
            for at in [1, 2] {
                assert!(of(both, Some(at), way) == alone, "{at} {stages}");
            }
            assert!(of(both, Some(9), way) == whole, "{stages}");
        }
    }
}

/// D428: the default of a file that is run alone gives way to the value of another, in both
/// orders, and stands where none has one: two files, which share out the points of a third,
/// give its raster. A filter of cells behind it changes nothing in it.
#[test]
fn a_value_wins_over_the_default_of_another_file() {
    let whole = data("synthetic/pdrf6/dataset.copc.laz");
    let dir = Dir::new();
    // Between two steps of Z. No point of 156 of the 256 cells passes.
    let (high, low) = ("Z >= 201.203", "Z < 201.203");
    let parts = [("low.las", low), ("high.las", high)].map(|(name, kept)| {
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": [whole.clone()]},
            {"algoname": "reader", "filter": [kept]},
            {"algoname": "write_las", "output": dir.text(name)}]});
        made(&text.to_string(), &dir, WAYS[0], &|| false).well();
        dir.text(name)
    });
    let raster = |files: &[String], is_taken: bool, way: Way| {
        let dir = Dir::new();
        let mut stages = vec![
            json!({"algoname": "build_catalog", "files": files}),
            json!({"algoname": "reader"}),
            json!({"algoname": "rasterize", "res": 2, "method": ["z_mean"], "uid": "r",
                "default_value": -5, "filter": [high], "output": dir.text("a.tif")}),
        ];
        if is_taken {
            stages.push(json!({"algoname": "focal", "connect": "r", "size": 6,
                "fun": "mean", "output": dir.text("b.tif")}));
        }
        let text = json!({"processing": {"independent_files": true}, "pipeline": stages});
        made(&text.to_string(), &dir, way, &|| false)
            .well()
            .image("a.tif")
    };
    let expected = raster(std::slice::from_ref(&whole), false, WAYS[0]);
    let cells = &expected.bands[0].1;
    assert_eq!(cells.iter().filter(|&&v| v == -5.0).count(), 156);
    assert_eq!(cells.iter().filter(|&&v| v > 0.0).count(), 100);
    let swapped = [parts[1].clone(), parts[0].clone()];
    for files in [&parts, &swapped] {
        for way in FAR {
            for is_taken in [false, true] {
                let found = raster(files, is_taken, way);
                assert!(found == expected, "{files:?} {way:?} {is_taken}");
            }
        }
    }
}

/// D428, of queries: at the rim of a circle a cell can have points of which none passes,
/// where another circle reaches one that does.
#[test]
fn a_value_wins_over_the_default_of_another_circle() {
    const DEFAULT: f32 = -5.0;
    let file = data("synthetic/pdrf6/dataset.copc.laz");
    // The values by the places of the cells: the grid is over all queries.
    let of = |circles: &[[f64; 3]], way: Way| -> BTreeMap<[i64; 2], f32> {
        let along = |axis: usize| -> Vec<f64> { circles.iter().map(|c| c[axis]).collect() };
        let dir = Dir::new();
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": [file.clone()]},
            {"algoname": "reader", "xcenter": along(0), "ycenter": along(1), "radius": along(2)},
            {"algoname": "rasterize", "res": 2, "method": ["z_mean"], "default_value": DEFAULT,
                "filter": ["Z >= 201.203"], "output": dir.text("a.tif")}]});
        let made = made(&text.to_string(), &dir, way, &|| false).well();
        let Image {
            size,
            origin,
            bands,
        } = made.image("a.tif");
        let place = |i: usize| {
            let (row, col) = (i as i64 / size[0] as i64, i as i64 % size[0] as i64);
            [origin[0] as i64 + 2 * col, origin[1] as i64 - 2 * row]
        };
        let cells = bands[0].1.iter().enumerate().map(|(i, &v)| (place(i), v));
        cells.filter(|&(_, v)| v != lasrust_core::NODATA).collect()
    };
    let circles = [
        [500_026.77, 4_400_016.78, 7.52],
        [500_034.79, 4_400_014.0, 6.19],
    ];
    let [one, other] = [0, 1].map(|i| of(&circles[i..=i], WAYS[0]));
    let mut expected = other.clone();
    let mut gave_way = 0;
    for (&place, &value) in &one {
        let of_other = other.get(&place).copied().filter(|&v| v != DEFAULT);
        let is_beaten = value == DEFAULT && of_other.is_some();
        gave_way += usize::from(is_beaten);
        expected.insert(place, of_other.filter(|_| is_beaten).unwrap_or(value));
    }
    assert_eq!(gave_way, 2);
    for way in FAR {
        assert!(of(&circles, way) == expected, "{way:?}");
    }
}

/// The document of a pipeline over the two sources whose scales differ.
fn over_scales(catalog: Value, stages: Value) -> String {
    over(["coarse.las", "fine.las"], catalog, stages)
}

pub fn over(files: [&str; 2], catalog: Value, stages: Value) -> String {
    let files = files.map(|f| data(&format!("synthetic/edges/scales/{f}")));
    let text = super::made::text(&files, &catalog, &stages);
    String::from_utf8(text).unwrap()
}

/// DM-29: the cell of a point is that of the X and Y of its source also after stages
/// that take points out, in chunks that stream and in chunks that are loaded.
#[test]
fn the_places_of_the_sources_stay_with_the_points() {
    for method in [json!(["count", "max"]), json!(["count", "z_mean"])] {
        let filtered = |chunk: f64, by_stage: bool| {
            let made = in_two_ways(&|dir| {
                let mut stages = vec![
                    json!({"algoname": "filter", "filter": ["gpstime >= 9"]}),
                    json!({"algoname": "rasterize", "res": 2, "window": 2, "method": method,
                        "output": dir.text("a.tif")}),
                ];
                if by_stage {
                    stages.remove(0);
                    stages[0]["filter"] = json!(["gpstime < 9"]);
                }
                over_scales(json!({"chunk": chunk}), json!(stages))
            });
            made.image("a.tif")
        };
        let of = |files, before: &[Value]| {
            in_two_ways(&|dir| {
                let stage = json!({"algoname": "rasterize", "res": 2, "window": 2,
                    "method": method, "output": dir.text("a.tif")});
                over(
                    files,
                    json!({"chunk": 10}),
                    json!([before, &[stage]].concat()),
                )
            })
        };
        let all = of(["coarse.las", "fine.las"], &[]);
        // The same points, read by nodes, and with other attributes.
        let nodes = of(["coarse.las", "fine.copc.laz"], &[]);
        assert!(all.files == nodes.files, "{method}");
        let changes = [
            json!({"algoname": "add_rgb"}),
            json!({"algoname": "remove_attribute", "name": "Intensity"}),
            json!({"algoname": "edit_attribute", "attribute": "UserData", "value": 1}),
        ];
        let changed = of(["coarse.las", "fine.las"], &changes);
        assert!(all.files == changed.files, "{method}");
        // In another order, and with points that a stage on cells took out or classified.
        let sort = json!({"algoname": "sort"});
        assert!(all.files == of(["coarse.las", "fine.las"], std::slice::from_ref(&sort)).files);
        let thinned = [
            json!({"algoname": "sampling_voxel", "res": 1, "shuffle_size": 0}),
            json!({"algoname": "classify_with_ivf"}),
        ];
        let thin = of(["coarse.las", "fine.las"], &thinned);
        let sorted = of(
            ["coarse.las", "fine.las"],
            &[&thinned[..], &[sort]].concat(),
        );
        assert!(
            thin.files == sorted.files && thin.files != all.files,
            "{method}"
        );
        let chunks = filtered(10.0, false);
        assert!(chunks == filtered(0.0, false), "{method}");
        assert!(chunks == filtered(10.0, true), "{method}");
        let count = |image: &Image| {
            let cells = image.bands[0].1.iter();
            cells.filter(|&&n| n > 0.0).sum::<f32>()
        };
        assert!(count(&chunks) > 0.0);
        assert!(count(&chunks) < count(&all.image("a.tif")), "{method}");
    }
}

/// Several tiles of cells, with the least of memory and with enough.
#[test]
fn a_raster_that_does_not_fit_uses_a_scratch_file() {
    for (method, chunk) in [(json!(["max", "count"]), 7.0), (json!(["z_mean"]), 11.0)] {
        let made = in_two_ways(&|dir| {
            let stage = json!({"algoname": "rasterize", "res": 0.0125, "window": 0.0125,
                "method": method, "output": dir.text("a.tif")});
            over_scales(json!({"chunk": chunk}), json!([stage]))
        });
        let image = made.image("a.tif");
        assert!(
            image.size[0] > 2048 && image.size[1] > 512,
            "{:?}",
            image.size
        );
        assert!(image.bands[0].1.iter().any(|&v| v != -9999.0));
        assert_eq!(made.files.len(), 1, "a scratch file is left");
    }
}

/// Two rasters of the run and one for each chunk, in one pipeline.
#[test]
fn a_pipeline_can_have_several_rasters() {
    let made = in_two_ways(&|dir| {
        let raster = |name: &str, method: &str| {
            json!({"algoname": "rasterize", "res": 5, "window": 5, "method": [method],
                "output": dir.text(name)})
        };
        let stages = [
            raster("a.tif", "count"),
            raster("*_b.tif", "max"),
            raster("c.tif", "z_mean"),
        ];
        over_scales(json!({"chunk": 10}), json!(stages))
    });
    let total = |image: Image| {
        let cells = image.bands[0].1.iter();
        cells.filter(|&&n| n > 0.0).sum::<f32>()
    };
    assert!(total(made.image("a.tif")) > 0.0);
    assert!(made.files.keys().any(|name| name.ends_with("_b.tif")));
    assert!(made.files.contains_key("c.tif"));
}

/// D269 and OQ-212: what a failed chunk would have given is not in the raster of the
/// run, and a run of which nothing is known writes none.
#[test]
fn a_chunk_that_fails_leaves_nothing_in_the_raster() {
    let source = std::fs::read(golden::path("tests/data/synthetic/edges/tiles/east.las")).unwrap();
    for method in ["count", "z_mean"] {
        for fails in [0, 1, 2] {
            let dir = Dir::new();
            let input = Dir::new();
            // The last record is cut off: a chunk that fails late.
            let names = [("w.las", fails > 1), ("e.las", fails > 0)].map(|(name, cut)| {
                let which = if name == "w.las" { "west" } else { "east" };
                let mut bytes = if which == "east" {
                    source.clone()
                } else {
                    std::fs::read(data("synthetic/edges/tiles/west.las")).unwrap()
                };
                let path = input.text(name);
                std::fs::write(&path, &bytes).unwrap();
                if cut {
                    bytes.truncate(bytes.len() - 5);
                }
                (path, bytes)
            });
            let output = dir.text("a.tif");
            std::fs::write(&output, "before").unwrap();
            let stage = json!({"algoname": "rasterize", "res": 5, "window": 5,
                "method": [method], "output": output});
            let files: Vec<_> = names.iter().map(|(path, _)| path.clone()).collect();
            let text = super::made::text(&files, &json!({}), &json!([stage]));
            let made_input = Input::of(&text);
            let plan = made_input.plan();
            // Cut only now, so that the catalog takes them.
            for (path, bytes) in &names {
                std::fs::write(path, bytes).unwrap();
            }
            let (pool, files) = (pool(2), OutputFiles::new(false, None).unwrap());
            let warnings = Mutex::new(Vec::new());
            let tell = |message: Message<'_>| {
                if let Message::Warning(text) = message {
                    warnings.lock().unwrap().push(text.to_owned());
                }
            };
            let ended = run(Engine::new(&plan).unwrap(), &pool, &files, |settings| {
                settings.keep_going = true;
                settings.tell = &tell;
            });
            assert_eq!(ended.message, None);
            // The west chunk has a buffer for a mean, from the east tile.
            let fails = if method == "z_mean" {
                2 * fails.min(1)
            } else {
                fails
            };
            assert_eq!(ended.failed.len(), fails, "{method}");
            let written = std::fs::read(&output).unwrap();
            if fails == 2 {
                assert_eq!(written, b"before");
                let warnings = warnings.into_inner().unwrap();
                let told = |w: &String| w.contains("was not written");
                assert_eq!(
                    warnings.iter().filter(|w| told(w)).count(),
                    1,
                    "{warnings:?}"
                );
                continue;
            }
            // The west tile has points 1 cm beyond the edge, and none further east.
            let image = image(&written);
            let [west, _, res] = image.origin;
            let edge = plan
                .chunks()
                .get(1)
                .unwrap()
                .core()
                .bounds()
                .unwrap()
                .xmin();
            let cells = image.bands[0].1.iter().enumerate();
            let east = cells.filter(|&(i, &value)| {
                let col = i as u64 % image.size[0];
                value != -9999.0 && west + res * (col as f64 - 1.0) > edge
            });
            assert_eq!(east.count() == 0, fails == 1, "{method}");
        }
    }
}

/// A signal ends the run also while the raster is written, and what had the name of
/// the file stays.
#[test]
fn an_interrupted_run_leaves_no_raster() {
    let of = |at: u32| {
        let dir = Dir::new();
        let output = dir.text("a.tif");
        std::fs::write(&output, "before").unwrap();
        let stage = json!({"algoname": "rasterize", "res": 0.02, "window": 0.02,
            "method": ["max"], "output": output});
        let text = over_scales(json!({}), json!([steps(), stage]));
        let (made, steps) = stopped_at(at, &text, &dir, WAYS[0]);
        assert_eq!(made.files.len(), 1);
        (made, steps)
    };
    let (all, steps) = of(u32::MAX);
    assert_ne!(all.well().files["a.tif"], b"before");
    // Eleven for the two chunks and the end of the first stage; the others are questions,
    // also of the writer, one for each tile.
    assert!(steps > 14, "{steps}");
    for at in [0, 3, 8, steps / 2, steps - 3, steps - 1] {
        let (made, _) = of(at);
        assert!(made.ended.message.is_some(), "{at} of {steps}");
        assert_eq!(made.files["a.tif"], b"before");
    }
}

/// D269: what a chunk that streams has merged could not be taken back, so that with
/// `--keep-going` a chunk that fails after its last point, or as it commits, has added
/// nothing yet.
#[test]
fn a_chunk_that_fails_late_leaves_nothing_in_the_raster() {
    let raster = |fails: Option<(&'static str, usize)>, method: &str| {
        let dir = Dir::new();
        let stages = json!([
            {"algoname": "rasterize", "res": 5, "window": 5, "method": [method],
             "output": dir.text("a.tif")},
            {"algoname": "filter", "filter": ["Z < 0"]}]);
        let input = Input::new(&super::made::tiles(), &json!({}), &stages);
        let plan = input.plan();
        let call = |call: &'static str, chunk: Option<&StageChunk<'_>>| match chunk {
            Some(chunk) if fails == Some((call, chunk.plan().place())) => {
                Err(Error::Stage("it fails".into()))
            }
            _ => Ok(()),
        };
        let engine = super::made::hooked(&plan, Needs::default(), &call);
        let (pool, files) = (pool(2), OutputFiles::new(false, None).unwrap());
        let ended = run(engine, &pool, &files, |settings| settings.keep_going = true);
        assert_eq!(ended.message, None);
        assert_eq!(ended.failed.len(), usize::from(fails.is_some()));
        let image = image(&std::fs::read(dir.0.join("a.tif")).unwrap());
        // By the side of the edge between the tiles, but for the cells at it.
        let mut sides = [0, 0];
        for (i, &value) in image.bands[0].1.iter().enumerate() {
            let west = image.origin[0] + 5.0 * (i as u64 % image.size[0]) as f64;
            if value != -9999.0 && !(1095.0..=1100.0).contains(&west) {
                sides[usize::from(west > 1100.0)] += 1;
            }
        }
        sides
    };
    for method in ["count", "z_mean"] {
        let [west, east] = raster(None, method);
        assert!(west > 0 && east > 0);
        for call in ["take", "end", "commit"] {
            assert_eq!(
                raster(Some((call, 0)), method),
                [0, east],
                "{method}, {call}"
            );
            assert_eq!(
                raster(Some((call, 1)), method),
                [west, 0],
                "{method}, {call}"
            );
        }
    }
}

/// FX-14, and bands of several attributes: a cell whose points the filter rejects all
/// has the default in every band, one without points none; each band is that of a
/// raster of its own.
#[test]
fn the_default_and_the_attribute_of_each_band() {
    let of = |methods: &[&str], filter: &str| {
        let made = in_two_ways(&|dir| {
            let stage = json!({"algoname": "rasterize", "res": 5, "window": 5,
                "method": methods, "filter": [filter], "default_value": -1,
                "output": dir.text("a.tif")});
            let text = super::made::text(&super::made::tiles(), &json!({}), &json!([stage]));
            String::from_utf8(text).unwrap()
        });
        made.image("a.tif").bands
    };
    let methods = ["z_mean", "gpstime_mean", "count", "z_sum"];
    let bands = of(&methods, "Z > 110");
    let every = of(&methods, "");
    for (band, method) in methods.iter().enumerate() {
        // With a mean beside it, so that a count does not stream (FX-13).
        assert!(
            bands[band] == of(&[method, "z_mean"], "Z > 110")[0],
            "{method}"
        );
        let defaults = bands[band].1.iter().zip(&every[band].1);
        let mut found = 0;
        for (&value, &whole) in defaults {
            assert_eq!(value == -9999.0, whole == -9999.0, "{method}");
            found += usize::from(value == -1.0);
        }
        assert!(found > 0, "{method}");
    }
    assert!(bands[0].1 != bands[1].1);
}

/// IO-56: the file that describes the old raster goes with it.
#[test]
fn a_new_raster_takes_the_statistics_of_the_old_one_away() {
    for name in ["a.tif", "*_b.tif"] {
        let dir = Dir::new();
        for old in ["a.tif", "west_b.tif", "east_b.tif", "other.tif"] {
            std::fs::write(dir.0.join(format!("{old}.aux.xml")), "old").unwrap();
        }
        let stage = json!({"algoname": "rasterize", "res": 5, "window": 5,
            "method": ["max"], "output": dir.text(name)});
        let text = super::made::text(&super::made::tiles(), &json!({}), &json!([stage]));
        let text = String::from_utf8(text).unwrap();
        let made = made(&text, &dir, WAYS[0], &|| false).well();
        assert_eq!(made.warnings, [""; 0]);
        let expected: &[&str] = if name == "a.tif" {
            &[
                "a.tif",
                "east_b.tif.aux.xml",
                "other.tif.aux.xml",
                "west_b.tif.aux.xml",
            ]
        } else {
            &[
                "a.tif.aux.xml",
                "east_b.tif",
                "other.tif.aux.xml",
                "west_b.tif",
            ]
        };
        assert!(made.files.keys().eq(expected), "{:?}", made.files.keys());
    }
}

/// EN-46 and EN-47: a chunk without points has a raster of no-data, one that was
/// stopped has none, and a run of which every chunk was stopped has none either.
#[test]
fn chunks_that_are_stopped_give_no_raster() {
    let of = |name: &str, west: f64, east: f64| {
        let made = in_two_ways(&|dir| {
            let stages = json!([
                {"algoname": "stop_if", "condition": "outside_bbox", "xmin": west,
                 "ymin": 2000, "xmax": east, "ymax": 2100},
                {"algoname": "filter", "filter": ["Z > 0"]},
                {"algoname": "rasterize", "res": 5, "window": 5, "method": ["max"],
                 "output": dir.text(name)}]);
            let text = super::made::text(&super::made::tiles(), &json!({}), &stages);
            String::from_utf8(text).unwrap()
        });
        let empty = |name: &String| {
            let image = made.image(name);
            image.bands[0].1.iter().all(|&v| v == -9999.0)
        };
        let files = made.files.keys();
        files
            .map(|name| (name.clone(), empty(name)))
            .collect::<Vec<_>>()
    };
    let empty = |name: &str| vec![(name.to_owned(), true)];
    assert_eq!(of("*_a.tif", 1010.0, 1020.0), empty("west_a.tif"));
    assert_eq!(of("a.tif", 1010.0, 1020.0), empty("a.tif"));
    assert_eq!(of("*_a.tif", 0.0, 1.0), []);
    assert_eq!(of("a.tif", 0.0, 1.0), []);
}

/// A name that GDAL would read as the text of a VRT (IO-58).
#[cfg(unix)]
#[test]
fn a_vrt_whose_files_gdal_would_not_find_is_refused_before_the_run() {
    for name in ["a<VRTDataset.vrt", "a<VRTDataset/a.vrt"] {
        let dir = Dir::new();
        let stage = json!({"algoname": "rasterize", "res": 5, "window": 5,
            "method": ["max"], "output": dir.text(name)});
        let input = Input::new(&super::made::tiles(), &json!({}), &json!([stage]));
        let refused = Engine::new(&input.plan()).err().unwrap().to_string();
        assert!(refused.contains("needs another name"), "{refused}");
        assert!(dir.names().is_empty());
    }
}

/// What can be known before the run is refused before it.
#[test]
fn a_raster_that_cannot_be_written_is_refused_before_the_run() {
    for (name, res, why) in [
        ("a.tif", 1e-7, "cells"),
        ("*_a.tif", 1e-7, "cells"),
        ("a.vrt", 1e-7, "cells"),
        ("*_a.vrt", 5.0, "no tag"),
        ("{XMIN}.VRT", 5.0, "no tag"),
        ("a.asc", 5.0, ".tif"),
        ("a", 5.0, ".tif"),
    ] {
        let dir = Dir::new();
        let stage = json!({"algoname": "rasterize", "res": res, "window": res,
            "method": ["max"], "output": dir.text(name)});
        let input = Input::new(&super::made::tiles(), &json!({}), &json!([stage]));
        // The names of files are looked at with the plan, the rest with the stages.
        let refused = match input.try_plan() {
            Ok(plan) => Engine::new(&plan).err().unwrap().to_string(),
            Err(error) => error.to_string(),
        };
        assert!(
            refused.contains("rasterize") && refused.contains(why),
            "{refused}"
        );
        assert!(dir.names().is_empty());
    }
}

/// A WKT that no GeoTIFF key holds (form 3 of IO-56).
pub fn odd_crs() -> Value {
    let wkt = golden::path("tests/data/wkt/gdal_esri102003_wkt1.wkt");
    json!({"algoname": "set_crs", "wkt": std::fs::read_to_string(wkt).unwrap()})
}

/// IO-56: what lies beside a raster goes with the one that it was of, but no file that
/// the run reads, whatever its name.
#[test]
fn an_input_beside_a_raster_stays() {
    for name in ["a.tif", "*_a.tif"] {
        let dir = Dir::new();
        let raster = if name == "a.tif" {
            "a.tif"
        } else {
            "west_a.tif"
        };
        let west = std::fs::read(&super::made::tiles()[0]).unwrap();
        // One is an input by its name, one by where it leads.
        std::fs::write(dir.0.join("west.las"), &west).unwrap();
        let mut stays = vec!["west.las".to_owned()];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("west.las", dir.0.join(format!("{raster}.msk"))).unwrap();
            stays.push(format!("{raster}.msk"));
        }
        std::fs::hard_link(dir.0.join("west.las"), dir.0.join(format!("{raster}.ovr"))).unwrap();
        stays.push(format!("{raster}.ovr"));
        std::fs::write(dir.0.join(format!("{raster}.aux.xml")), "old").unwrap();
        let stage = json!({"algoname": "rasterize", "res": 5, "window": 5,
            "method": ["max"], "output": dir.text(name)});
        let text = super::made::text(&[dir.text("west.las")], &json!({}), &json!([stage]));
        let made = made(&String::from_utf8(text).unwrap(), &dir, WAYS[0], &|| false).well();
        assert_eq!(made.warnings, [""; 0]);
        stays.push(raster.to_owned());
        stays.sort();
        assert!(made.files.keys().eq(&stays), "{:?}", made.files.keys());
        for file in stays.iter().filter(|file| *file != raster) {
            assert!(made.files[file] == west, "{file}");
        }
    }
}

/// IO-56: GDAL looks beside the name that it is given, and beside where a link leads.
#[cfg(unix)]
#[test]
fn what_lies_beside_a_link_and_its_target_goes() {
    let dir = Dir::new();
    std::fs::create_dir(dir.0.join("real")).unwrap();
    std::fs::write(dir.0.join("real/b.tif"), "old").unwrap();
    std::os::unix::fs::symlink("real/b.tif", dir.0.join("a.tif")).unwrap();
    for beside in ["a.tif.aux.xml", "real/b.tif.aux.xml", "real/b.tif.ovr"] {
        std::fs::write(dir.0.join(beside), "old").unwrap();
    }
    let stage = json!({"algoname": "rasterize", "res": 5, "window": 5,
        "method": ["max"], "output": dir.text("a.tif")});
    let text = super::made::text(&super::made::tiles(), &json!({}), &json!([stage]));
    let made = made(&String::from_utf8(text).unwrap(), &dir, WAYS[0], &|| false).well();
    assert_eq!(made.warnings, [""; 0]);
    assert!(made.files.keys().eq(["a.tif", "real/b.tif"]));
    assert!(dir.0.join("a.tif").is_symlink());
    assert_ne!(made.files["real/b.tif"], b"old");
}

/// IO-56: the CRS that a raster does not hold is in the file beside it, which gets its
/// name with the raster, for one of the run, of each chunk, and of a VRT.
#[test]
fn the_crs_beside_a_raster_is_written_with_it() {
    for (name, rasters) in [
        ("a.tif", &["a.tif"][..]),
        ("*_a.tif", &["east_a.tif", "west_a.tif"]),
        ("a.vrt", &["east_a.tif", "west_a.tif"]),
    ] {
        let made = |odd: bool| {
            let dir = Dir::new();
            std::fs::write(dir.0.join(format!("{}.aux.xml", rasters[0])), "old").unwrap();
            let raster = json!({"algoname": "rasterize", "res": 5, "window": 5,
                "method": ["max"], "output": dir.text(name)});
            let stages = if odd {
                json!([odd_crs(), raster])
            } else {
                json!([raster])
            };
            let text = super::made::text(&super::made::tiles(), &json!({}), &stages);
            made(&String::from_utf8(text).unwrap(), &dir, WAYS[1], &|| false).well()
        };
        let odd = made(true);
        let mut expected: Vec<String> = rasters.iter().map(ToString::to_string).collect();
        expected.extend(rasters.iter().map(|name| format!("{name}.aux.xml")));
        if name == "a.vrt" {
            expected.push(name.to_owned());
        }
        expected.sort();
        assert!(odd.files.keys().eq(&expected), "{:?}", odd.files.keys());
        for raster in rasters {
            let beside = &odd.files[&format!("{raster}.aux.xml")];
            let text = std::str::from_utf8(beside).unwrap();
            assert!(text.contains("<SRS"), "{text}");
        }
        let none = made(false).files;
        assert!(!none.keys().any(|name| name.ends_with(".aux.xml")));
    }
}

/// EN-46 and DM-27: when no query meets a source there is no chunk, and the raster of
/// the run has no data on the grid that the queries give: that of the catalog when their
/// boxes do not meet it either. A VRT and the rasters of chunks are not written, and a
/// warning says so of the VRT, whose older file stays.
#[test]
fn queries_that_meet_no_source_give_a_raster_without_data() {
    // Two tiles of 100 m whose corners are 200 m apart.
    let source = Dir::new();
    let mut east = std::fs::read(&super::made::tiles()[0]).unwrap();
    for at in [155, 163, 179, 187, 195, 203] {
        // The offsets of X and Y, and their bounds.
        let old = f64::from_le_bytes(east[at..at + 8].try_into().unwrap());
        east[at..at + 8].copy_from_slice(&(old + 300.0).to_le_bytes());
    }
    std::fs::write(source.0.join("east.las"), east).unwrap();
    let files = [super::made::tiles()[0].clone(), source.text("east.las")];
    let input = Input::new(&files, &json!({}), &json!([]));
    let all = input.plan().chunks().bounds();
    let gap = [1200.0, 2200.0];
    let circle =
        |[x, y]: [f64; 2]| BoundingBox::new(x - 10.0, y - 10.0, x + 10.0, y + 10.0).unwrap();
    let far = [all.xmax() + 5000.0, all.ymax()];
    for (at, expected) in [(far, all), (gap, circle(gap))] {
        let grid = Grid::aligned(&expected, 5.0).unwrap();
        for (name, written) in [("a.tif", true), ("a.vrt", false), ("*_a.tif", false)] {
            let dir = Dir::new();
            if name != "*_a.tif" {
                std::fs::write(dir.0.join(name), "old").unwrap();
            }
            let query = json!({"algoname": "reader",
                "xcenter": [at[0]], "ycenter": [at[1]], "radius": [10.0]});
            let document = json!({"pipeline": [
                {"algoname": "build_catalog", "files": files}, query,
                {"algoname": "rasterize", "res": 5, "window": 5, "method": ["count"],
                 "output": dir.text(name)}]});
            assert!(
                Input::of(document.to_string().as_bytes())
                    .plan()
                    .chunks()
                    .is_empty()
            );
            let made = made(&document.to_string(), &dir, WAYS[0], &|| false).well();
            let told = made
                .warnings
                .iter()
                .filter(|w| w.contains("was not written"));
            assert_eq!(told.count(), usize::from(name == "a.vrt"));
            let results = made.results(&dir);
            if !written {
                assert_eq!(results, [[""; 0]]);
                assert!(made.files.values().all(|file| file == b"old"));
                continue;
            }
            assert_eq!(results, [[name]]);
            let image = made.image(name);
            assert_eq!(image.size, [grid.ncols(), grid.nrows()].map(u64::from));
            assert_eq!(image.origin[..2], [grid.xmin(), grid.ymax()]);
            assert!(image.bands[0].1.iter().all(|&value| value == -9999.0));
        }
    }
}

/// A stage that changes the points before the raster.
struct Changing(fn(&mut PointCloud));

impl Execute for Changing {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<(), Error> {
        (self.0)(Arc::make_mut(points));
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &lasrust_engine::plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// DM-29: the cells go by the places of the sources, so a stage that loses them ends
/// the run instead of moving points between cells.
#[test]
fn a_stage_that_loses_the_places_ends_the_run() {
    type Change = fn(&mut PointCloud);
    let changes: [(Change, bool); 3] = [
        (|_| {}, true),
        (|points| points.set_source_places(None), false),
        (|points| _ = points.parts_mut(), false),
    ];
    for method in ["count", "z_mean"] {
        for (change, is_well) in changes {
            let dir = Dir::new();
            let stages = json!([{"algoname": "filter", "filter": ["Z < 0"]},
                {"algoname": "rasterize", "res": 5, "window": 5, "method": [method],
                 "output": dir.text("a.tif")}]);
            let input = Input::of(over_scales(json!({"chunk": 50}), stages).as_bytes());
            let plan = input.plan();
            let engine = Engine::with(&plan, |setup| {
                (setup.index() == 1).then(|| Own::new(Changing(change)))
            });
            let files = OutputFiles::new(false, None).unwrap();
            let ended = run(engine.unwrap(), &pool(2), &files, |_| {});
            assert_eq!(ended.message.is_none(), is_well, "{:?}", ended.message);
            if let Some(message) = ended.message {
                assert!(message.contains("places of their sources"), "{message}");
            }
            assert_eq!(dir.names().len(), usize::from(is_well));
        }
    }
}

/// EN-12: a chunk gathers its cells only in a run that keeps going, and only there its
/// estimate counts them.
#[test]
fn the_estimate_counts_the_cells_that_a_chunk_gathers() {
    let told = |keep_going: bool| {
        let dir = Dir::new();
        let stage = json!({"algoname": "rasterize", "res": 0.5, "window": 0.5,
            "method": ["max", "min", "count"], "output": dir.text("a.tif")});
        let text = super::made::text(
            &[data("lasr/ept-test-multi/ept.json")],
            &json!({}),
            &json!([stage]),
        );
        let way = Way {
            threads: 1,
            budget: 1,
            keep_going,
        };
        let made = made(&String::from_utf8(text).unwrap(), &dir, way, &|| false).well();
        let of = made
            .warnings
            .iter()
            .find(|w| w.contains(" of memory, and there "));
        let of = of.unwrap_or_else(|| panic!("{:?}", made.warnings)).clone();
        let (before, _) = of.split_once(" of memory").unwrap();
        let words: Vec<_> = before.split(' ').collect();
        let [.., number, unit] = words[..] else {
            panic!("{of}")
        };
        let unit = match unit {
            "KiB" => 1.0 / 1024.0,
            "MiB" => 1.0,
            "GiB" => 1024.0,
            _ => panic!("{of}"),
        };
        number.parse::<f64>().unwrap() * unit
    };
    let [without, with] = [false, true].map(told);
    assert!(with > without + 0.5, "{with} {without}");
}

/// IO-56: a file beside a raster that another output has is refused, and the message
/// names the stage once.
#[test]
fn a_clash_beside_a_raster_is_told_once() {
    for name in ["a.tif", "*_a.tif"] {
        let dir = Dir::new();
        let file = if name == "a.tif" {
            "a.tif"
        } else {
            "west_a.tif"
        };
        let raster = |name: &str| {
            json!({"algoname": "rasterize", "res": 5, "window": 5, "method": ["max"],
                "output": dir.text(name)})
        };
        // An input of the run by another name.
        let input = dir.0.join("west.las");
        std::fs::copy(&super::made::tiles()[0], &input).unwrap();
        std::fs::hard_link(&input, dir.0.join(format!("{file}.aux.xml"))).unwrap();
        let files = [dir.text("west.las")];
        let input = Input::new(&files, &json!({}), &json!([odd_crs(), raster(name)]));
        let refused = Engine::new(&input.plan()).err().unwrap().to_string();
        assert_eq!(refused.matches("rasterize").count(), 1, "{refused}");
        assert!(refused.contains(".aux.xml"), "{refused}");
    }
}
