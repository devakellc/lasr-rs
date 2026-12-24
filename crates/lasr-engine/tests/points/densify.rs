//! `classify_with_ptd` (ST-19) on the engine of the product: against its kernel and a
//! plain rule in one chunk, with every number of threads in many, stopped in the middle,
//! and against what lasR wrote.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use lasr_algo::{Mask, ptd};
use lasr_core::{PointCloud, Values};
use lasr_engine::engine::{Ended, Engine, Own, Points, Settings, Setup, StageChunk};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{self, Densification, Operation};
use lasr_engine::platform::Signal;
use lasr_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasr_engine::runner::Pool;
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::cases::DENSIFIED;
use super::engine;
use super::golden::{self, Digest, Manifest};
use super::pipeline::writes;
use super::stages::{Keep, Row, rows};

/// 3002 points of ten classes on 32 m.
fn small() -> PathBuf {
    golden::path("tests/data/synthetic/pdrf6/dataset.las")
}

/// What a run gave: how it ended, the points that came to its `write_las`, by chunk, and
/// the memory that the plan told for its first chunk.
struct Run {
    ended: Ended,
    points: Vec<PointCloud>,
    memory: u64,
}

/// Runs these stages on a file, by a grid of this size. `began` gets the time at which
/// the points came to a `nothing`.
fn run_with(
    file: &std::path::Path,
    size: f64,
    stages: &[Value],
    threads: usize,
    began: &OnceLock<Instant>,
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Result<Run, String> {
    let path = file.to_str().unwrap();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let output = std::env::temp_dir().join("no_file_of_lasr_rs.las");
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": [path], "chunk": size}),
        json!({"algoname": "reader"}),
        json!({"algoname": "nothing", "loop": true}),
    ];
    all.extend(stages.iter().cloned());
    all.push(json!({"algoname": "write_las", "output": output}));
    let text = json!({ "pipeline": all }).to_string();
    let read = pipeline::read(text.as_bytes()).map_err(|error| error.to_string())?;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]);
    let plan = plan.map_err(|error| error.to_string())?;
    assert_eq!(plan.mode(), Mode::Loaded);
    let first = plan.chunks().get(0).unwrap();
    let memory = plan.units(&first).unwrap().estimate.memory;
    let kept = Mutex::default();
    let own = |setup: &Setup<'_, '_>| match setup.stage().operation() {
        Operation::Nothing { .. } => Some(Own::new(Points(
            |_: &StageChunk<'_>, _: &mut PointCloud| {
                began.get_or_init(Instant::now);
                Ok(())
            },
        ))),
        _ => writes(setup.stage()).then(|| Own::new(Keep(&kept))),
    };
    let engine = Engine::with(&plan, own).map_err(|error| error.to_string())?;
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let mut settings = Settings::new(&pool, 1 << 32, &files);
    settings.interrupted = interrupted;
    let ended = engine.run(settings);
    let points = kept.into_inner().unwrap();
    Ok(Run {
        ended,
        points,
        memory,
    })
}

fn run(size: f64, stages: &[Value], threads: usize) -> Vec<PointCloud> {
    let run = run_with(&small(), size, stages, threads, &OnceLock::new(), &|| None).unwrap();
    let message = run.ended.message;
    assert!(message.is_none(), "{stages:?}: {message:?}");
    run.points
}

/// One chunk.
const ONE: f64 = 1e6;

fn classes(cloud: &PointCloud) -> Vec<u8> {
    let found = cloud.schema().find("Classification").unwrap();
    let lasr_core::AttributeId::Column(place) = found else {
        panic!("a column")
    };
    match cloud.columns()[place].values() {
        Values::U8(values) => values.to_vec(),
        other => panic!("{other:?}"),
    }
}

/// The classes that a stage leaves, point by point, with what the kernel finds among the
/// points that match, for a unit of so many metres.
fn model(cloud: &PointCloud, stage: &Value, metres: f64) -> Vec<u8> {
    let document = json!({"pipeline": [{"algoname": "reader"}, stage],
                          "processing": {"files": ["a.las"]}});
    let read = pipeline::read(document.to_string().as_bytes()).unwrap();
    let stage = &read.pipeline.stages()[1];
    let Operation::ClassifyWithPtd {
        mut parameters,
        ring,
        class,
    } = *stage.operation()
    else {
        panic!()
    };
    parameters.buffer = ring.unwrap_or(30.0 / metres);
    let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
    let mask = filter.map(|filter| filter.evaluate(cloud));
    let matches = |point| mask.as_ref().is_none_or(|mask: &Mask| mask.contains(point));
    let columns = [cloud.x(), cloud.y(), cloud.z()];
    let scaling = [0, 1, 2].map(|axis| cloud.schema().attributes()[axis].scaling());
    let found = ptd::classify(columns, scaling, mask.as_ref(), &parameters, &|| false).unwrap();
    let mut all = classes(cloud);
    for (point, of) in all.iter_mut().enumerate() {
        if *of == class && matches(point) {
            *of = 1;
        }
        let point = point as u32;
        if found.ground.contains(&point) {
            *of = class;
        } else if found.outliers.contains(&point) {
            *of = 7;
        }
    }
    all
}

fn densify(more: Value) -> Value {
    let mut stage = json!({"algoname": "classify_with_ptd", "res": 5, "distance": 2});
    let more = more.as_object().unwrap().clone();
    stage.as_object_mut().unwrap().extend(more);
    stage
}

/// What each pipeline here begins with: a class 2, 7 and 9 that the points have before.
fn before() -> Vec<Value> {
    let edit = |class: u8, filter: &str| {
        json!({"algoname": "edit_attribute", "attribute": "Classification", "value": class,
               "filter": filter})
    };
    vec![
        edit(0, "Z > -1e9"),
        edit(2, "Intensity %in% 0 1 2 3"),
        edit(2, "UserData %between% 0 60"),
        edit(7, "UserData %between% 60 90"),
        edit(9, "UserData %between% 90 160"),
    ]
}

fn count(classes: &[u8], class: u8) -> usize {
    classes.iter().filter(|&&c| c == class).count()
}

/// The classes, and nothing else, are those of the kernel, whatever the filter, the class
/// and the threads.
#[test]
fn ground_and_outliers_get_their_classes_and_other_points_lose_that_of_the_ground() {
    let [whole] = &run(ONE, &before(), 2)[..] else {
        panic!("one chunk")
    };
    let had = classes(whole);
    assert!([0, 2, 7, 9].iter().all(|&class| count(&had, class) > 50));
    for more in [
        json!({}),
        // Class 9 is no exception, unlike in `classify_with_csf`.
        json!({"class": 9}),
        json!({"class": 1}),
        json!({"class": 7, "filter": "ReturnNumber == 1"}),
        json!({"class": 200, "res": 8, "angle": 80, "spacing": 1.5, "buffer_size": 4}),
        // V300: a point that does not match keeps the class.
        json!({"filter": "ReturnNumber == 1"}),
        // The stage changes what its filter goes by.
        json!({"filter": "Classification == 2"}),
        json!({"max_iter": 0, "filter": ["Z > 0", "Classification != 9"]}),
        // No point.
        json!({"filter": "Z < -1e9"}),
    ] {
        let stage = densify(more);
        let expected = model(whole, &stage, 1.0);
        let mut stages = before();
        stages.push(stage.clone());
        let threads: &[usize] = match stage["class"] == 200 {
            true => &[1, 2, 8, 32],
            false => &[4],
        };
        for &threads in threads {
            let found = run(ONE, &stages, threads);
            assert_eq!(found.len(), 1);
            assert!(classes(&found[0]) == expected, "{stage}: {threads} threads");
        }
        let none = stage["filter"] == "Z < -1e9";
        assert_eq!(expected == had, none, "{stage}");
        // Back to what they had: every other value is as it was.
        let back = json!({"algoname": "edit_attribute", "attribute": "Classification",
                          "value": 0});
        let [found, plain] = [stages, before()].map(|mut stages| {
            stages.push(back.clone());
            rows(&run(ONE, &stages, 2)[0])
        });
        assert!(found == plain, "{stage}");
    }
}

/// D253: the ring around the points is 30 m away, whatever the unit of the coordinates,
/// where `buffer_size` does not say it.
#[test]
fn the_ring_is_so_many_metres_away() {
    let [whole] = &run(ONE, &before(), 2)[..] else {
        panic!("one chunk")
    };
    let us_foot = 1200.0 / 3937.0;
    let differ = |stage: &Value| model(whole, stage, us_foot) != model(whole, stage, 1.0);
    let angles = [10, 20, 40, 60, 80].into_iter();
    let mut stages = angles.flat_map(|angle| {
        [1, 4, 16].map(|distance| densify(json!({"angle": angle, "distance": distance})))
    });
    let stage = stages.find(differ).expect("the ring makes no difference");
    println!("{stage}");
    let expected = model(whole, &stage, us_foot);
    let mut stages = before();
    stages.push(json!({"algoname": "set_crs", "epsg": 2229}));
    stages.push(stage);
    assert_eq!(classes(&run(ONE, &stages, 2)[0]), expected);
}

/// Chunks that are loaded side by side give what they give one after the other. Each has
/// a triangulation of its own, over a buffer of 30 m.
#[test]
fn chunks_side_by_side_give_the_same_classes() {
    let stages = [densify(json!({"angle": 45, "spacing": 1}))];
    let of = |threads| -> Vec<Vec<Row>> {
        let clouds = run(11.0, &stages, threads);
        clouds.iter().map(|cloud| rows(cloud)[0].clone()).collect()
    };
    let one = of(1);
    assert!(one.len() >= 9, "{}", one.len());
    assert_eq!(one.iter().map(Vec::len).sum::<usize>(), 3002);
    for threads in [2, 8, 32] {
        assert!(of(threads) == one, "{threads} threads");
    }
}

/// EN-24: a chunk is let in with the memory of its triangulation, which goes by the cells
/// of the candidates where points are dense.
#[test]
fn the_estimate_of_a_chunk_has_the_triangulation() {
    let of = |spacing: f64| {
        let stage = densify(json!({"spacing": spacing}));
        let run = run_with(&small(), ONE, &[stage], 1, &OnceLock::new(), &|| None);
        run.unwrap().memory
    };
    let bounds = lasr_core::BoundingBox::new(-1e6, -1e6, 1e6, 1e6).unwrap();
    let all = |spacing| {
        let parameters = Densification {
            spacing,
            ..Densification::default()
        };
        ptd::memory(3002, &bounds, &parameters)
    };
    assert!(all(1.0) > 3002 * 200);
    // Of cells of 5,000 there is one or a few in one chunk.
    // The room for the virtual points is in both.
    let less = of(0.001) - of(5000.0);
    let most = all(0.001) - all(1e9);
    assert!(less > most / 10 * 9 && less <= most, "{less} of {most}");
}

/// What the parameters tell is refused before anything is read, and what the points tell
/// is an error of the run that names the stage.
#[test]
fn what_cannot_be_done_is_told() {
    let refused = |stages: &[Value]| {
        let run = run_with(&small(), ONE, stages, 1, &OnceLock::new(), &|| None);
        run.err().unwrap()
    };
    let error = refused(&[densify(json!({"spacing": 0}))]);
    assert!(
        error.contains("`spacing` must be a number above 0"),
        "{error}"
    );
    let gone = json!({"algoname": "remove_attributes", "names": ["Classification"]});
    let error = refused(&[gone, densify(json!({}))]);
    assert!(error.contains("Classification"), "{error}");
    let fine = densify(json!({"spacing": 1e-30}));
    let run = run_with(&small(), ONE, &[fine], 2, &OnceLock::new(), &|| None);
    let error = run.unwrap().ended.message.unwrap();
    assert!(error.contains("classify_with_ptd"), "{error}");
    assert!(error.contains("spacing"), "{error}");
}

fn large(name: &str) -> PathBuf {
    let data = PathBuf::from(std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA"));
    data.join("lasr").join(name)
}

/// EN-45: 73,403 points whose triangulation has just begun.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_a_run_is_stopped_in_the_middle() {
    let stage = json!({"algoname": "classify_with_ptd", "res": 10, "distance": 2});
    for threads in [1, 8] {
        let began = OnceLock::new();
        let told = OnceLock::new();
        let interrupted = || {
            let began: &Instant = began.get()?;
            (began.elapsed() > Duration::from_millis(60)).then(|| {
                told.get_or_init(Instant::now);
                Signal::Interrupt
            })
        };
        let file = large("Topography.las");
        let run = run_with(
            &file,
            ONE,
            std::slice::from_ref(&stage),
            threads,
            &began,
            &interrupted,
        );
        let run = run.unwrap();
        let ended_after = told.get().expect("it ended before").elapsed();
        assert!(run.points.is_empty(), "it was not stopped");
        assert!(run.ended.message.is_some());
        assert!(ended_after < Duration::from_secs(1), "{ended_after:?}");
        println!("{threads} threads: {ended_after:?}");
    }
}

/// The places in a cloud of the points that the case writes.
fn written(id: &str, cloud: &PointCloud) -> Vec<usize> {
    let text = std::fs::read(golden::path(&format!("tests/corpus/{id}.json"))).unwrap();
    let read = pipeline::read(&text).unwrap();
    let write = read.pipeline.stages().last().unwrap();
    assert!(writes(write), "{id}");
    let mask = write.filter().of_stage().unwrap().evaluate(cloud);
    (0..cloud.len()).filter(|&p| mask.contains(p)).collect()
}

/// Whether the points that lasR wrote are those here, in every attribute but the class;
/// and the class of each, here.
fn of_lasr(id: &str, threads: usize) -> (PointCloud, Vec<u8>, String) {
    let case = Manifest::load().case(id);
    let mut files = case.files.iter().filter_map(|f| f.strip_suffix(".json"));
    let file = files.find(|file| *file != "result").unwrap();
    let points = &case.summary(file)["points"];
    let run = engine::try_run(id, threads).unwrap_or_else(|e| panic!("{id}: {e}"));
    let mut clouds = run.written;
    assert_eq!(clouds.len(), 1, "{id}");
    let cloud = clouds.remove(0);
    let places = written(id, &cloud);
    let attributes = points["attributes"].as_object().unwrap();
    assert!(attributes.len() > 10);
    for (name, expected) in attributes {
        if name == "Classification" {
            continue;
        }
        let digest = match golden::attribute_values(&cloud, name) {
            Some(Ok(all)) => {
                Digest::of_integers(&places.iter().map(|&p| all[p]).collect::<Vec<_>>())
            }
            Some(Err(all)) => {
                Digest::of_floats(&places.iter().map(|&p| all[p]).collect::<Vec<_>>())
            }
            None => panic!("{id}: no {name}"),
        };
        let differences = digest.differences(expected, &format!("{id}: {name}"));
        assert_eq!(differences, Vec::<String>::new());
    }
    let all = classes(&cloud);
    let classes = places.iter().map(|&p| all[p]).collect();
    (cloud, classes, file.to_owned())
}

/// D320: at most one point in 1,000 is ground or an outlier in one only; which of the two
/// it is, is not compared. All other points have the class of lasR but for V300 and V335.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_ground_is_that_of_lasr() {
    // The class of the ground, and the point of the file that is the first seed.
    for (id, (class, seed)) in DENSIFIED.iter().zip([(2, 2), (2, 25), (8, 16)]) {
        let (cloud, found, file) = of_lasr(id, 4);
        let places = written(id, &cloud);
        let golden = Manifest::load().case(id).classes(&file);
        assert_eq!(found.len(), golden.len(), "{id}");
        assert!(of_lasr(id, 1).1 == found, "{id}: 1 thread");
        let of_attribute = |name: &str| -> Vec<i64> {
            let all = golden::attribute_values(&cloud, name).unwrap().unwrap();
            places.iter().map(|&p| all[p]).collect()
        };
        let returns = of_attribute("ReturnNumber");
        let xs = of_attribute("X");
        let is_vertex = |c: u8| c == class || c == 7;
        let (mut vertices, mut outliers, mut kept, mut first) = (0, 0, 0, Vec::new());
        for (point, (&ours, &theirs)) in found.iter().zip(&golden).enumerate() {
            if ours == theirs {
                continue;
            }
            if *id == "classify_ptd_filter" && returns[point] != 1 {
                // V300: it kept its class here.
                assert_eq!((ours, theirs), (2, 1), "{id}: {point}");
                kept += 1;
            } else if is_vertex(ours) && !is_vertex(theirs) && places[point] == seed {
                first.push(point);
            } else if is_vertex(ours) != is_vertex(theirs) {
                vertices += 1;
            } else {
                assert!(is_vertex(ours), "{id}: {point}: {ours} and {theirs}");
                outliers += 1;
            }
        }
        let of = |classes: &[u8]| (count(classes, class), count(classes, 7));
        println!(
            "{id}: {} points, ground and class 7 {:?}, of lasR {:?}; in one only \
             {vertices} vertices, {outliers} outliers; kept {kept}, first seed {first:?}, \
             X {:?}",
            found.len(),
            of(&found),
            of(&golden),
            first.iter().map(|&p| xs[p]).collect::<Vec<_>>(),
        );
        assert!(vertices <= found.len() / 1000, "{id}: {vertices}");
        assert_eq!(first.len(), 1, "{id}");
        assert_eq!(kept > 100, *id == "classify_ptd_filter", "{id}: {kept}");
        assert!(count(&found, class) > 1000, "{id}");
    }
}
