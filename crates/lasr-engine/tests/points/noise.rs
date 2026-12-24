//! `classify_with_sor` and `classify_with_ipf` (FX-23, FX-24, ST-17) on the engine of
//! the product: against loops over all pairs of points, in one chunk and in each chunk
//! of many, and against what lasR wrote.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lasr_algo::removal::compact;
use lasr_algo::{Coordinates, StageFilter};
use lasr_core::PointCloud;
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_engine::engine::{Engine, Message, Own, Points, Settings, Setup, StageChunk};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{self, Operation};
use lasr_engine::platform::Signal;
use lasr_engine::reads::{ReadPlan, ReadSettings};
use lasr_engine::runner::Pool;
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::cases::NOISE;
use super::golden::{self, Digest, Manifest};
use super::pipeline::{corpus, writes};
use super::pruning::Rng;
use super::stages::{Keep, Row, rows, sorted};

/// What a run has given.
pub struct Done {
    /// Of the plan.
    pub warnings: Vec<String>,
    /// Told by the run.
    pub told: Vec<String>,
    pub buffer: f64,
    /// The points that came to its `write_las`, by chunk, those of the buffer too.
    pub points: Vec<PointCloud>,
}

/// Runs a pipeline that ends with a `write_las`. The error is of the plan or of the run.
/// `began` hears of each `nothing` that a chunk comes to.
pub fn try_run(
    all: &[Value],
    threads: usize,
    began: &(dyn Fn() + Sync),
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Result<Done, String> {
    try_run_in(1 << 32, all, threads, began, interrupted)
}

/// [`try_run`] with a budget of so many bytes.
fn try_run_in(
    budget: u64,
    all: &[Value],
    threads: usize,
    began: &(dyn Fn() + Sync),
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Result<Done, String> {
    let text = json!({ "pipeline": all }).to_string();
    let read = pipeline::read(text.as_bytes()).map_err(|error| error.to_string())?;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]);
    let plan = plan.map_err(|error| error.to_string())?;
    let kept = Mutex::default();
    let own = |setup: &Setup<'_, '_>| match setup.stage().operation() {
        Operation::Nothing { .. } => Some(Own::new(Points(
            |_: &StageChunk<'_>, _: &mut PointCloud| {
                began();
                Ok(())
            },
        ))),
        _ => writes(setup.stage()).then(|| Own::new(Keep(&kept))),
    };
    let engine = Engine::with(&plan, own).map_err(|error| error.to_string())?;
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let mut settings = Settings::new(&pool, budget, &files);
    settings.interrupted = interrupted;
    let told = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            told.lock().unwrap().push(text.to_owned());
        }
    };
    settings.tell = &tell;
    let ended = engine.run(settings);
    if let Some(message) = ended.message {
        return Err(message);
    }
    Ok(Done {
        warnings: plan.warnings().iter().map(ToString::to_string).collect(),
        buffer: plan.chunks().buffer().width(),
        told: told.into_inner().unwrap(),
        points: kept.into_inner().unwrap(),
    })
}

/// These stages after a reader and before a `write_las`.
pub fn around(catalog: &Value, stages: &[Value]) -> Vec<Value> {
    let output = std::env::temp_dir().join("no_file_of_lasr_rs.las");
    let mut all = vec![catalog.clone(), json!({"algoname": "reader"})];
    all.extend(stages.iter().cloned());
    all.push(json!({"algoname": "write_las", "output": output}));
    all
}

pub fn run(catalog: &Value, stages: &[Value], threads: usize) -> Done {
    let done = try_run(&around(catalog, stages), threads, &|| {}, &|| None);
    done.unwrap_or_else(|error| panic!("{}: {error}", json!([catalog, stages])))
}

/// The points of the core of all chunks, in their order.
pub fn core(clouds: &[PointCloud]) -> Vec<Row> {
    clouds.iter().flat_map(|c| rows(c)[0].clone()).collect()
}

/// A catalog of fixtures, by file or by a grid of this size.
pub fn files(names: &[&str], chunk: f64) -> Value {
    let path = |name: &&str| {
        let path = golden::path(&format!("tests/data/{name}"));
        let path = path.to_str().unwrap();
        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    };
    let names: Vec<String> = names.iter().map(path).collect();
    json!({"algoname": "build_catalog", "files": names, "chunk": chunk})
}

/// One chunk, whatever the files.
pub const ONE: f64 = 1e7;

pub const FILE: [&str; 1] = ["synthetic/pdrf6/dataset.las"];
pub const TILES: [&str; 2] = [
    "synthetic/edges/tiles/west.las",
    "synthetic/edges/tiles/east.las",
];

fn classes(cloud: &PointCloud) -> Vec<i64> {
    let values = golden::attribute_values(cloud, "Classification").unwrap();
    values.unwrap()
}

/// The points that a stage finds in a chunk with its buffer, by a loop over all pairs.
fn model(stage: &Value, cloud: &PointCloud) -> Vec<bool> {
    let conditions: Vec<&str> = stage["filter"].as_array().map_or(Vec::new(), |filter| {
        filter.iter().map(|text| text.as_str().unwrap()).collect()
    });
    let mask = StageFilter::parse(&conditions).unwrap().evaluate(cloud);
    let points: Vec<usize> = match conditions[..] {
        [] => (0..cloud.len()).collect(),
        _ => mask.iter().collect(),
    };
    let coordinates = Coordinates::of(cloud);
    let at: Vec<[f64; 3]> = (0..cloud.len()).map(|i| coordinates.at(i)).collect();
    // To the others. The scales of the fixtures are 0.01 and more, and no radius here is
    // a distance between two points.
    let distances = |point: usize| {
        let others = points.iter().filter(move |&&other| other != point);
        others.map({
            let at = &at;
            move |&other| {
                let ([a, b, c], [d, e, f]) = (at[point], at[other]);
                ((a - d) * (a - d) + (b - e) * (b - e) + (c - f) * (c - f)).sqrt()
            }
        })
    };
    let number = |key: &str| stage[key].as_f64().unwrap();
    let mut found = vec![false; cloud.len()];
    if stage["algoname"] == "classify_with_ipf" {
        let radius = number("radius");
        for &point in &points {
            let near = distances(point).filter(|&d| d < radius).count();
            found[point] = near as f64 <= number("n");
        }
        return found;
    }
    let means = points.iter().map(|&point| {
        let mut all: Vec<f64> = distances(point).collect();
        let k = number("k") as usize;
        if k < all.len() {
            all.select_nth_unstable_by(k, f64::total_cmp);
            all.truncate(k);
        }
        all.sort_unstable_by(f64::total_cmp);
        all.iter().sum::<f64>() / all.len() as f64
    });
    let means: Vec<f64> = means.collect();
    let judged: Vec<f64> = means
        .iter()
        .copied()
        .filter(|mean| !mean.is_nan())
        .collect();
    let n = judged.len() as f64;
    let mean = judged.iter().sum::<f64>() / n;
    let squares = judged.iter().map(|m| (m - mean) * (m - mean)).sum::<f64>();
    let above = mean + number("m") * (squares / (n - 1.0)).sqrt();
    for (&point, mean) in points.iter().zip(means) {
        found[point] = mean > above;
    }
    found
}

fn sor(k: usize, m: f64) -> Value {
    json!({"algoname": "classify_with_sor", "k": k, "m": m, "class": 30})
}

fn ipf(radius: f64, n: usize) -> Value {
    json!({"algoname": "classify_with_ipf", "radius": radius, "n": n, "class": 30})
}

/// Each chunk judges its points and those of its buffer by both, as a loop over all pairs
/// does; `classify_with_ipf` finds in many chunks what it finds in one.
#[test]
fn each_chunk_classifies_what_a_plain_loop_finds() {
    check(6, 11);
}

#[test]
#[ignore = "takes a minute without optimizations"]
fn many_chunks_classify_what_a_plain_loop_finds() {
    for seed in 12..15 {
        check(24, seed);
    }
}

fn check(rounds: usize, seed: u64) {
    let mut r = Rng(seed);
    let mut found = [0; 2];
    let filters = [
        json!([]),
        json!(["Classification == 2"]),
        json!(["Z > 112"]),
    ];
    for (round, (names, cut)) in [(&FILE[..], 16.0), (&TILES[..], 45.0), (&TILES[..], 0.0)]
        .into_iter()
        .cycle()
        .take(rounds)
        .enumerate()
    {
        let is_sor = round % 2 == 0;
        // Fewer of the 3,002 points for the loops.
        let thin = match names.len() {
            1 => json!({"algoname": "filter", "filter": ["ReturnNumber == 1"]}),
            _ => json!({"algoname": "nothing", "loop": true}),
        };
        let mut stage = if is_sor {
            sor(2 + r.below(12), [0.0, 0.5, 1.0, 2.7][r.below(4)])
        } else {
            ipf([0.777, 2.222, 5.55, 11.11][r.below(4)], r.below(8))
        };
        stage["filter"] = filters[r.below(3)].clone();
        for chunk in [ONE, cut] {
            // The same chunks with the same buffer, and nothing done by a stage that has the
            // points in the same order (D345).
            let done = run(&files(names, chunk), &[thin.clone(), stage.clone()], 3);
            let mut catalog = files(names, chunk);
            catalog["buffer"] = json!(done.buffer);
            let mut idle = ipf(0.1, 0);
            idle["filter"] = json!(["Z < -1000"]);
            let plain = run(&catalog, &[thin.clone(), idle], 1);
            assert_eq!(done.points.len(), plain.points.len());
            assert!(done.points.len() > 1 || chunk == ONE);
            for (cloud, before) in done.points.iter().zip(&plain.points) {
                assert_eq!(cloud.x(), before.x());
                let noise = model(&stage, before);
                let expected = classes(before).into_iter().zip(&noise);
                let expected: Vec<i64> = expected.map(|(c, &n)| if n { 30 } else { c }).collect();
                assert!(classes(cloud) == expected, "{stage} in chunks of {chunk}");
                found[usize::from(is_sor)] += noise.iter().filter(|&&noise| noise).count();
            }
        }
        if !is_sor {
            let of = |chunk| {
                let stages = [thin.clone(), stage.clone()];
                sorted(core(&run(&files(names, chunk), &stages, 2).points))
            };
            assert!(of(cut) == of(ONE), "{stage}: other classes in chunks");
        }
    }
    assert!(found.iter().all(|&found| found > 100), "{found:?}");
}

/// Without a buffer, points at the edge of a chunk lose the neighbours beyond it.
#[test]
fn files_alone_have_no_neighbours_beyond_their_edge() {
    let stage = [ipf(11.11, 5)];
    let noise = |catalog: &Value| {
        let done = run(catalog, &stage, 2);
        let classes = done.points.iter().flat_map(|cloud| {
            let core = cloud.flags().iter().map(|f| f & BUFFERED == 0);
            classes(cloud).into_iter().zip(core).collect::<Vec<_>>()
        });
        let noise = classes.filter(|&(class, is_core)| is_core && class == 30);
        (noise.count(), done.buffer)
    };
    let (one, _) = noise(&files(&TILES, ONE));
    assert_eq!(noise(&files(&TILES, 0.0)), (one, 11.11));
    let mut alone = files(&TILES, 0.0);
    alone["independent_files"] = json!(true);
    let (found, buffer) = noise(&alone);
    assert!(buffer == 0.0 && found > one, "{found} {one}");
}

#[test]
fn neither_threads_nor_a_large_k_change_a_class() {
    let all = files(&FILE, 25.0);
    for stage in [sor(8, 1.0), ipf(2.5, 3)] {
        let of = |threads| core(&run(&all, std::slice::from_ref(&stage), threads).points);
        let one = of(1);
        for threads in [2, 8, 32] {
            assert!(of(threads) == one, "{stage}: {threads} threads");
        }
    }
    // All others, for which each thread has a buffer: no more than there are points.
    let of = |k: u64| {
        let stage = json!({"algoname": "classify_with_sor", "k": k, "m": 1});
        core(&run(&files(&TILES, 45.0), &[stage], 32).points)
    };
    assert!(of(1 << 53) == of(1000));
}

/// EN-24: a chunk counts with the buffer that each thread has for the neighbours of a
/// point, 16 bytes for each.
#[test]
fn the_room_of_a_search_counts() {
    // Without any memory for chunks the run says what the first needs.
    let needed = |k: usize, threads: usize| -> f64 {
        // It counts before the run, and takes long: no point is left for it.
        let none = json!({"algoname": "filter"});
        let all = around(&files(&FILE, ONE), &[none, sor(k, 1.0)]);
        let done = try_run_in(1, &all, threads, &|| {}, &|| None).unwrap();
        let mut texts = done.told.iter();
        let needs = texts.find_map(|text| text.strip_prefix("chunk 0 needs "));
        assert!(needs.is_some(), "{:?}", done.told);
        let mut words = needs.unwrap().split(' ');
        let number: f64 = words.next().unwrap().parse().unwrap();
        match words.next().unwrap() {
            "KiB" => number / 1024.0,
            "MiB" => number,
            unit => panic!("{unit}"),
        }
    };
    let more = |threads| needed(3000, threads) - needed(8, threads);
    let of_thread = (3000 - 8) as f64 * 16.0 / f64::from(1 << 20);
    for threads in [8, 32] {
        let expected = of_thread * threads as f64;
        let found = more(threads);
        assert!((found - expected).abs() < 0.15, "{found} {expected}");
    }
}

/// ST-10: the buffer of `classify_with_sor` is 10 m in the unit of the CRS where the
/// stage is, and what stages in a row need adds up: the second sees the classes of the
/// first.
#[test]
fn the_buffer_of_a_run() {
    let crs = |epsg: u32| json!({"algoname": "set_crs", "epsg": epsg});
    let raster = json!({"algoname": "rasterize", "res": 2, "method": ["z_mean"]});
    let summary = json!({"algoname": "summarise", "metrics": ["z_mean"]});
    let feet = 10.0 / 0.3048;
    // By 45 degrees: what lies around a point goes as far as before (D323).
    let half = 0.5f64.sqrt();
    let turn = json!({"algoname": "load_matrix", "uid": "turn", "matrix": [
        half, -half, 0, 0, half, half, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]});
    let turned = json!({"algoname": "transform_with", "connect": "turn"});
    // With the radii whose part is the tolerance of EN-15: they add up too.
    for (stages, width, radii) in [
        (vec![sor(8, 6.0)], 10.0, 0.0),
        (vec![crs(2222), sor(8, 6.0), crs(2949)], feet, 0.0),
        (vec![ipf(3.0, 1)], 3.0, 3.0),
        // A radius is in the unit of the coordinates.
        (vec![crs(2222), ipf(3.0, 1)], 3.0, 3.0),
        (vec![ipf(3.0, 1), sor(8, 6.0), ipf(1.5, 1)], 14.5, 4.5),
        (vec![ipf(3.0, 1), summary, raster.clone()], 5.0, 5.0),
        (vec![raster, ipf(1.0, 1)], 2.0, 2.0),
        (vec![turn, turned, ipf(3.0, 1), ipf(1.0, 1)], 4.0, 4.0),
    ] {
        let text = json!({"pipeline": around(&files(&FILE, 0.0), &stages)}).to_string();
        let read = pipeline::read(text.as_bytes()).unwrap().pipeline;
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&read.catalog().files, &sources).unwrap();
        let plan = ReadPlan::new(&read, &catalog, &sources, ReadSettings::default(), &[]);
        let buffer = plan.unwrap().chunks().buffer();
        let (found, beyond) = (buffer.width(), buffer.reach() - buffer.width());
        assert!((found - width).abs() < 1e-9, "{stages:?}: {found}");
        let tolerance = 2e-6 * radii;
        assert!((beyond - tolerance).abs() < 1e-9, "{stages:?}: {beyond}");
    }
}

/// Which points a stage sees after one that deletes what the first found: as in one
/// chunk, whose buffer the second would else see with the noise in it.
#[test]
fn noise_that_is_deleted_is_gone_from_the_buffer_too() {
    let stages = [
        ipf(2.222, 3),
        json!({"algoname": "filter", "filter": ["Classification == 30"]}),
        ipf(3.333, 7),
    ];
    let of = |chunk| sorted(core(&run(&files(&FILE, chunk), &stages, 2).points));
    let one = of(ONE);
    assert!(one.len() > 500 && one.len() < 3002, "{}", one.len());
    for chunk in [7.0, 11.0, 19.0] {
        assert!(of(chunk) == one, "chunks of {chunk}");
    }
}

/// D288: once for a run, and not for a radius that lasR takes for the same.
#[test]
fn a_radius_that_lasr_takes_for_its_square_is_told_once() {
    let told = |stages: &[Value]| {
        let mut warnings = run(&files(&TILES, 45.0), stages, 2).warnings;
        warnings.retain(|warning| warning.contains("radius"));
        warnings
    };
    let found = told(&[ipf(1.0, 2), ipf(4.0, 2), ipf(9.0, 2)]);
    assert_eq!(
        found,
        [
            "stage 4, 'classify_with_ipf' looks for neighbours within its `radius`, 4, where \
             lasR looks within the square root of the number: what lasR finds with 4 is found \
             here with 2"
        ]
    );
    let below = told(&[ipf(0.25, 2)]);
    assert!(below.len() == 1 && below[0].contains("with 0.25 is found here with 0.5"));
    assert_eq!(told(&[ipf(1.0, 2), sor(8, 1.0)]), [""; 0]);
}

#[test]
fn a_class_that_the_points_do_not_have_is_an_error() {
    let gone = json!({"algoname": "remove_attributes", "names": ["Classification"]});
    for stage in [sor(8, 1.0), ipf(4.0, 2)] {
        let all = around(&files(&FILE, ONE), &[gone.clone(), stage]);
        let began = AtomicBool::new(false);
        let error = try_run(&all, 1, &|| began.store(true, SeqCst), &|| None);
        let error = error.err().unwrap();
        assert!(error.contains("Classification"), "{error}");
        assert!(!began.load(SeqCst), "found before the run");
    }
}

/// The document of a case on the data directory.
fn case(id: &str) -> Vec<Value> {
    let data = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
    let quoted = json!(data).to_string();
    let text = std::fs::read_to_string(corpus(id)).unwrap();
    let text = text.replace("@DATA@", &quoted[1..quoted.len() - 1]);
    let output = json!(std::env::temp_dir()).to_string();
    let text = text.replace("@OUT@", &output[1..output.len() - 1]);
    let document: Value = serde_json::from_str(&text).unwrap();
    document["pipeline"].as_array().unwrap().clone()
}

/// The points and their classes are those of the files that lasR wrote, with the radius
/// that lasR looks for (V305). With a filter lasR classifies other points too (V301).
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_classes_are_those_of_lasr() {
    let mut problems = Vec::new();
    for id in NOISE {
        let golden = Manifest::load().case(id);
        let mut all = case(id);
        for stage in &mut all {
            if stage["algoname"] == "classify_with_ipf" {
                stage["radius"] = json!(stage["radius"].as_f64().unwrap().sqrt());
            }
        }
        let mut done = try_run(&all, 4, &|| {}, &|| None).unwrap();
        let [cloud] = &mut done.points[..] else {
            panic!("{id}: one chunk")
        };
        // What is written of it.
        for flags in cloud.flags_mut() {
            *flags |= if *flags & BUFFERED == 0 { 0 } else { REMOVED };
        }
        compact(cloud).unwrap();
        let cloud = &*cloud;
        let mut files = golden.files.iter().filter_map(|f| f.strip_suffix(".json"));
        let file = files.find(|file| *file != "result").unwrap();
        let points = &golden.summary(file)["points"];
        assert_eq!(points["count"].as_u64(), Some(cloud.len() as u64), "{id}");
        if id.ends_with("_filter") {
            // Of the points of class 2 alone, by the filter of the case.
            let before = try_run(&[&all[..2], &all[3..]].concat(), 4, &|| {}, &|| None);
            let before = classes(&before.unwrap().points[0]);
            let mut noise = 0;
            for (class, before) in classes(cloud).into_iter().zip(before) {
                assert!(class == before || (class, before) == (18, 2));
                noise += usize::from(class != before);
            }
            println!("{id}: {noise}");
            assert!(noise > 100, "{id}: {noise}");
            continue;
        }
        let attributes = points["attributes"].as_object().unwrap();
        assert!(attributes.len() > 10);
        for (name, expected) in attributes {
            let digest = match golden::attribute_values(cloud, name) {
                Some(Ok(values)) => Digest::of_integers(&values),
                Some(Err(values)) => Digest::of_floats(&values),
                None => panic!("{id}: no {name}"),
            };
            problems.extend(digest.differences(expected, &format!("{id}: {name}")));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// EN-45: in a chunk that would take minutes a run ends soon after a signal.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_a_run_ends_in_the_middle_of_a_chunk() {
    let mut all = case("classify_ipf");
    // Eight points in each place, by copies of the file.
    let folder = std::env::temp_dir().join(format!("lasr-rs-noise-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let copies = (0..8).map(|i| folder.join(format!("{i}.las")));
    let copies: Vec<_> = copies.collect();
    for copy in &copies {
        std::fs::copy(all[0]["files"][0].as_str().unwrap(), copy).unwrap();
    }
    all[0]["files"] = json!(copies);
    all[0]["chunk"] = json!(ONE);
    for stage in [sor(20_000, 6.0), ipf(150.0, 1 << 40)] {
        all[2] = stage.clone();
        let mut all = all.clone();
        all.insert(2, json!({"algoname": "nothing", "loop": true}));
        let (begins, began) = channel();
        let (ends, ended) = channel();
        let asked = Arc::new(AtomicBool::new(false));
        let is_asked = Arc::clone(&asked);
        // A thread of its own: a stage that does not stop fails the test, which would
        // else wait for it for hours.
        std::thread::spawn(move || {
            let begin = || begins.send(()).unwrap();
            let interrupted = || is_asked.load(SeqCst).then_some(Signal::Interrupt);
            let error = try_run(&all, 4, &begin, &interrupted).err();
            let _ = ends.send(error);
        });
        began.recv_timeout(Duration::from_secs(600)).unwrap();
        // In the middle of the stage.
        let early = ended.recv_timeout(Duration::from_secs(2));
        assert!(early.is_err(), "{stage} ended before it was asked to stop");
        asked.store(true, SeqCst);
        let error = ended.recv_timeout(Duration::from_secs(20));
        assert!(matches!(error, Ok(Some(_))), "{stage}: {error:?}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}
