//! `classify_with_csf` (ST-18) on the engine of the product: against its kernel and a
//! plain rule in one chunk, with every number of threads in many, stopped in the middle,
//! and against what lasR wrote.

use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lasr_algo::{Coordinates, csf};
use lasr_core::flags::BUFFERED;
use lasr_core::{BoundingBox, PointCloud, Scaling, Schema, Values, ValuesMut};
use lasr_engine::engine::{Ended, Engine, Message, Own, Points, Settings, Setup, StageChunk};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{self, Cloth, Operation};
use lasr_engine::platform::Signal;
use lasr_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasr_engine::runner::{Error, Pool};
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::cases::CLOTH;
use super::golden::{self, Digest, Manifest};
use super::pipeline::writes;
use super::stages::{Keep, Row, rows};
use super::{engine, pruning::Rng};

/// 3002 points of ten classes on 32 m.
const FILE: &str = "tests/data/synthetic/pdrf6/dataset.las";

/// What a stage `nothing` or `transform_with` does here instead, by its place in the pipeline.
type Hook<'h> = &'h (dyn Fn(usize, &StageChunk<'_>, &mut PointCloud) -> Result<(), Error> + Sync);

/// Runs these stages on that file, by a grid of this size, and gives the points that
/// come to a `write_las` behind them, by chunk.
fn run_with(
    size: f64,
    stages: &[Value],
    threads: usize,
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Result<(Ended, Vec<PointCloud>), String> {
    let (ended, points, _) = run_hooked(size, stages, threads, interrupted, &|_, _, _| Ok(()))?;
    Ok((ended, points))
}

/// The same with a hook, and the warnings.
fn run_hooked(
    size: f64,
    stages: &[Value],
    threads: usize,
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
    hook: Hook<'_>,
) -> Result<(Ended, Vec<PointCloud>, Vec<String>), String> {
    let path = golden::path(FILE);
    let path = path.to_str().unwrap();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let output = std::env::temp_dir().join("no_file_of_lasr_rs.las");
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": [path], "chunk": size}),
        json!({"algoname": "reader"}),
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
    let kept = Mutex::default();
    let own = |setup: &Setup<'_, '_>| {
        let operation = setup.stage().operation();
        if matches!(
            operation,
            Operation::Nothing { .. } | Operation::TransformWith { .. }
        ) {
            let index = setup.index();
            return Some(Own::new(Points(
                move |chunk: &StageChunk<'_>, points: &mut PointCloud| hook(index, chunk, points),
            )));
        }
        writes(setup.stage()).then(|| Own::new(Keep(&kept)))
    };
    let warnings = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            warnings.lock().unwrap().push(text.to_owned());
        }
    };
    let engine = Engine::with(&plan, own).map_err(|error| error.to_string())?;
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let mut settings = Settings::new(&pool, 1 << 32, &files);
    settings.interrupted = interrupted;
    settings.tell = &tell;
    let ended = engine.run(settings);
    let warnings = warnings.lock().unwrap().clone();
    Ok((ended, kept.into_inner().unwrap(), warnings))
}

fn run(size: f64, stages: &[Value], threads: usize) -> Vec<PointCloud> {
    let (ended, points) = run_with(size, stages, threads, &|| None).unwrap();
    assert!(ended.message.is_none(), "{stages:?}: {:?}", ended.message);
    points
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

/// The classes that a stage leaves, point by point, with the ground of the kernel under
/// the points that match alone.
fn model(cloud: &PointCloud, stage: &Value) -> Vec<u8> {
    let document = json!({"pipeline": [{"algoname": "reader"}, stage],
                          "processing": {"files": ["a.las"]}});
    let read = pipeline::read(document.to_string().as_bytes()).unwrap();
    let stage = &read.pipeline.stages()[1];
    let Operation::ClassifyWithCsf { parameters, class } = *stage.operation() else {
        panic!()
    };
    let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
    let matches: Vec<bool> = match filter {
        None => vec![true; cloud.len()],
        Some(filter) => {
            let mask = filter.evaluate(cloud);
            (0..cloud.len()).map(|point| mask.contains(point)).collect()
        }
    };
    let coordinates = Coordinates::of(cloud);
    let [mut x, mut y, mut z] = [const { Vec::new() }; 3];
    for point in (0..cloud.len()).filter(|&point| matches[point]) {
        let at = coordinates.at(point);
        x.push(at[0]);
        y.push(at[1]);
        z.push(at[2]);
    }
    let mut ground = csf::classify(&x, &y, &z, &parameters, NonZeroUsize::MIN, &|| false)
        .unwrap()
        .points
        .into_iter();
    let mut found = classes(cloud);
    for (of, _) in found
        .iter_mut()
        .zip(matches)
        .filter(|(_, matches)| *matches)
    {
        let is_ground = ground.next().unwrap();
        // lasR: first every point of the class loses it, then the ground gets it,
        // unless it is water by then.
        if *of == class {
            *of = 0;
        }
        if is_ground && *of != 9 {
            *of = class;
        }
    }
    assert!(ground.next().is_none());
    found
}

fn cloth(more: Value) -> Value {
    let mut stage = json!({"algoname": "classify_with_csf"});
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

/// The classes, and nothing else, are those of the kernel, whatever the filter, the class
/// and the threads.
#[test]
fn ground_gets_the_class_and_other_points_lose_it() {
    // One that loads the points, and changes none.
    let loads = json!({"algoname": "nothing", "loop": true});
    let mut start = before();
    start.push(loads);
    let [whole] = &run(ONE, &start, 2)[..] else {
        panic!("one chunk")
    };
    let had = classes(whole);
    let count = |classes: &[u8], class| classes.iter().filter(|&&c| c == class).count();
    assert!([0, 2, 7, 9].iter().all(|&class| count(&had, class) > 50));
    for more in [
        json!({}),
        json!({"class": 9}),
        json!({"class": 0}),
        json!({"class": 200, "slope_smooth": true, "cloth_resolution": 2, "rigidness": 3}),
        json!({"filter": "ReturnNumber == 1"}),
        json!({"class": 7, "cloth_resolution": 1, "filter": ["Z > 0", "Classification != 9"]}),
        // The stage changes what its filter goes by (V328).
        json!({"filter": "Classification == 2"}),
        json!({"class": 9, "filter": "Classification %in% 2 9"}),
        // No point.
        json!({"filter": "Z < -1e9"}),
    ] {
        // Fewer steps than the default, which one case has.
        let few = more != json!({});
        let mut stage = cloth(more);
        if few {
            stage["iterations"] = json!(40);
        }
        let expected = model(whole, &stage);
        let mut stages = before();
        stages.push(stage.clone());
        let all: &[usize] = if few { &[8] } else { &[1, 2, 8, 32] };
        for &threads in all {
            let found = run(ONE, &stages, threads);
            assert_eq!(found.len(), 1);
            assert!(classes(&found[0]) == expected, "{stage}: {threads} threads");
        }
        let none = stage["filter"] == "Z < -1e9";
        assert_eq!(expected == had, none, "{stage}");
        // Back to what they had: every other value is as it was.
        let back = json!({"algoname": "edit_attribute", "attribute": "Classification",
                          "value": 0});
        let [mut found, mut plain] = [stages, before()].map(|mut stages| {
            stages.push(back.clone());
            stages.push(json!({"algoname": "nothing", "loop": true}));
            run(ONE, &stages, 2)
        });
        let [found, plain] = [&mut found, &mut plain].map(|clouds| rows(&clouds[0]));
        assert!(found == plain, "{stage}");
    }
}

/// Chunks that are loaded side by side give what they give one after the other. Each has
/// a cloth of its own (D256), over a buffer of five times its resolution.
#[test]
fn chunks_side_by_side_give_the_same_classes() {
    let mut r = Rng(7);
    for _ in 0..2 {
        let size = [7.0, 9.5, 12.0][r.below(3)];
        let resolution = [0.5, 0.8][r.below(2)];
        let smooth = r.below(2) == 0;
        let of = json!({"cloth_resolution": resolution, "slope_smooth": smooth});
        let stages = [cloth(of)];
        let of = |threads| -> Vec<Vec<Row>> {
            let clouds = run(size, &stages, threads);
            clouds.iter().map(|cloud| rows(cloud)[0].clone()).collect()
        };
        let one = of(1);
        assert!(one.len() > 8, "{}", one.len());
        assert_eq!(one.iter().map(Vec::len).sum::<usize>(), 3002);
        for threads in [2, 8, 32] {
            assert!(of(threads) == one, "{stages:?}: {threads} threads");
        }
    }
}

/// EN-45: a cloth that falls all its steps, towards points 1.5 km away, which takes longer
/// than the test allows.
#[test]
fn a_run_is_stopped_in_the_middle_of_a_cloth() {
    let stages = [
        json!({"algoname": "nothing", "loop": true}),
        cloth(json!({"cloth_resolution": 0.04, "iterations": 150})),
    ];
    let lower = |_: usize, _: &StageChunk<'_>, points: &mut PointCloud| {
        let scale = points.schema().coordinates()[2].scale();
        let ValuesMut::I32(z) = points.values_mut(2) else {
            panic!("Z is stored in 32 bits")
        };
        z[0] -= (1500.0 / scale) as i32;
        Ok(())
    };
    for threads in [1, 8] {
        let start = Instant::now();
        let is_told = AtomicBool::new(false);
        let told = Mutex::new(None);
        let interrupted = || {
            // Long after the points are read, and long before the end.
            (start.elapsed() > Duration::from_millis(400)).then(|| {
                if !is_told.swap(true, Ordering::Relaxed) {
                    *told.lock().unwrap() = Some(Instant::now());
                }
                Signal::Interrupt
            })
        };
        let (ended, points, _) = run_hooked(ONE, &stages, threads, &interrupted, &lower).unwrap();
        let ended_after = told.lock().unwrap().expect("it ended before").elapsed();
        assert!(points.is_empty());
        assert!(ended.message.is_some(), "it was not stopped");
        // A second is what the stage has; the machine of the test may have other work.
        assert!(ended_after < Duration::from_secs(5), "{ended_after:?}");
        println!("{threads} threads: {ended_after:?}");
    }
}

/// EN-24: the plan counts the cloth over the chunk and its buffer, and the largest when
/// there are two.
#[test]
fn the_estimate_of_a_chunk_has_its_cloth() {
    let path = golden::path(FILE);
    let path = path.to_str().unwrap();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let memory = |before: &[Value], resolutions: &[f64]| {
        let mut all = vec![
            // More than two cloths need together (EN-15).
            json!({"algoname": "build_catalog", "files": [path], "buffer": 6}),
            json!({"algoname": "reader"}),
            json!({"algoname": "nothing", "loop": true}),
        ];
        all.extend(before.iter().cloned());
        let cloths = resolutions.iter();
        all.extend(cloths.map(|&side| cloth(json!({"cloth_resolution": side}))));
        let text = json!({ "pipeline": all }).to_string();
        let read = pipeline::read(text.as_bytes()).unwrap();
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
        let settings = ReadSettings::default();
        let plan = ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]).unwrap();
        let bounds = plan.chunks().get(0).unwrap().core().bounds().unwrap();
        let window = plan.window(0, Default::default()).unwrap();
        (bounds, window.chunks[0].as_ref().unwrap().1.memory)
    };
    let (bounds, without) = memory(&[], &[]);
    let grown = lasr_core::BoundingBox::new(
        bounds.xmin() - 6.0,
        bounds.ymin() - 6.0,
        bounds.xmax() + 6.0,
        bounds.ymax() + 6.0,
    );
    let fine = Cloth {
        cloth_resolution: 0.1,
        ..Cloth::default()
    };
    let expected = csf::memory(&grown.unwrap(), &fine);
    // 440 particles on a side.
    assert!(expected > 5_000_000, "{expected}");
    for resolutions in [&[0.1][..], &[0.1, 1.0], &[1.0, 0.1]] {
        // And the columns and masks of 3002 points.
        let more = memory(&[], resolutions).1 - without;
        assert!(
            (expected..expected + 200_000).contains(&more),
            "{more} for {expected}"
        );
    }
    // Where a matrix has moved the points: here to twice the width.
    let matrix = json!([2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    let moved = [
        json!({"algoname": "load_matrix", "uid": "m", "matrix": matrix, "check": false}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ];
    let grown = BoundingBox::new(
        2.0 * bounds.xmin() - 6.0,
        bounds.ymin() - 6.0,
        2.0 * bounds.xmax() + 6.0,
        bounds.ymax() + 6.0,
    );
    let wide = csf::memory(&grown.unwrap(), &fine);
    let more = memory(&moved, &[0.1]).1 - memory(&moved, &[]).1;
    assert!((wide..wide + 200_000).contains(&more), "{more} for {wide}");
}

/// EN-24: a cloth over points beyond the box of the chunk counts with what it takes
/// beyond that of the estimate, on top of all else that the chunk holds, as a raster that
/// a later stage takes.
#[test]
fn a_cloth_that_is_larger_than_the_plan_says_counts_with_that() {
    let nothing = json!({"algoname": "nothing", "loop": true});
    let stage = cloth(json!({"iterations": 1}));
    let alone = vec![nothing.clone(), stage.clone(), nothing.clone()];
    let with_raster = vec![
        json!({"algoname": "rasterize", "uid": "r", "res": 0.1, "window": 0.1, "method": ["max"]}),
        json!({"algoname": "transform_with", "connect": "r"}),
        json!({"algoname": "summarise"}),
        stage,
        nothing,
    ];
    let mut held = Vec::new();
    // The buffer: 5 cells of the cloth, and the cells of the raster.
    for (stages, first, buffer) in [(alone, 1, 2.5), (with_raster, 2, 2.7)] {
        let counted = Mutex::new(Vec::new());
        let hook = |index: usize, chunk: &StageChunk<'_>, points: &mut PointCloud| {
            let mut cloth = 0;
            if index == first {
                // 2 km to the east.
                let scale = points.schema().coordinates()[0].scale();
                let ValuesMut::I32(x) = points.values_mut(0) else {
                    panic!("X is stored in 32 bits")
                };
                x[0] += (2000.0 / scale) as i32;
                let at = Coordinates::of(points);
                let ends = |axis: usize| {
                    let values = (0..points.len()).map(|point| at.at(point)[axis]);
                    values.fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), v| {
                        (min.min(v), max.max(v))
                    })
                };
                let ((xmin, xmax), (ymin, ymax)) = (ends(0), ends(1));
                let found = BoundingBox::new(xmin, ymin, xmax, ymax).unwrap();
                let core = chunk.plan().core().bounds().unwrap();
                let planned = BoundingBox::new(
                    core.xmin() - buffer,
                    core.ymin() - buffer,
                    core.xmax() + buffer,
                    core.ymax() + buffer,
                );
                let [found, planned] =
                    [found, planned.unwrap()].map(|b| csf::memory(&b, &Cloth::default()));
                assert!(found > planned);
                cloth = found - planned;
            }
            let now = chunk.runner().counted();
            counted.lock().unwrap().push((now, cloth));
            Ok(())
        };
        let (ended, _, _) = run_hooked(ONE, &stages, 2, &|| None, &hook).unwrap();
        assert!(ended.message.is_none(), "{:?}", ended.message);
        let counted = counted.into_inner().unwrap();
        let [(before, more), (after, _)] = counted[..] else {
            panic!("{counted:?}")
        };
        assert_eq!(after, before + more);
        held.push(before);
    }
    // 320 cells on a side, of 4 bytes.
    assert!(held[1] > held[0] + 400_000, "{held:?}");
}

/// A coordinate that is not finite is told with the place of its point in the chunk,
/// those included that the filter leaves out.
#[test]
fn a_point_without_a_place_is_named_by_its_place_in_the_chunk() {
    const POINT: usize = 1700;
    let nothing = json!({"algoname": "nothing", "loop": true});
    let hook = |_: usize, _: &StageChunk<'_>, points: &mut PointCloud| {
        // A scale with which whatever is not 0 has no finite X.
        let parts = std::mem::replace(points, PointCloud::new(points.schema().clone(), 0));
        let parts = parts.into_parts();
        let [_, y, z] = parts.schema.coordinates();
        let mut schema = Schema::new(Scaling::new(1e308, 0.0).unwrap(), y, z);
        for attribute in &parts.schema.attributes()[3..] {
            schema.push(attribute.clone()).unwrap();
        }
        *points = PointCloud::from_columns(schema, parts.columns, parts.flags).unwrap();
        let all = points.parts_mut().columns.into_iter().enumerate();
        for (index, values) in all {
            match (index, values) {
                (0, ValuesMut::I32(x)) => {
                    x.fill(0);
                    x[POINT] = 1000;
                }
                (3, ValuesMut::U16(intensity)) => {
                    intensity.fill(5);
                    intensity[..100].fill(1);
                }
                _ => {}
            }
        }
        assert_eq!(points.schema().attributes()[3].name(), "Intensity");
        Ok(())
    };
    for more in [json!({}), json!({"filter": "Intensity == 5"})] {
        let stages = [nothing.clone(), cloth(more)];
        let (ended, _, _) = run_hooked(ONE, &stages, 2, &|| None, &hook).unwrap();
        let error = ended.message.unwrap();
        assert!(error.contains("a coordinate of point 1700 is"), "{error}");
    }
}

/// One warning for the run, with the number of chunks, for cloths that did not arrive;
/// none for those that did, with few steps or with many.
#[test]
fn cloths_that_do_not_arrive_are_told_once() {
    let warnings = |size: f64, more: Value| {
        let (ended, points, warnings) =
            run_hooked(size, &[cloth(more)], 4, &|| None, &|_, _, _| Ok(())).unwrap();
        assert!(ended.message.is_none(), "{:?}", ended.message);
        (points.len(), warnings)
    };
    let (chunks, found) = warnings(12.0, json!({"iterations": 2}));
    assert!(chunks > 4);
    let [text] = &found[..] else {
        panic!("{found:?}")
    };
    let expected = format!("stage 3, 'classify_with_csf': in {chunks} chunks the cloth still fell");
    assert!(text.starts_with(&expected), "{text}");
    assert!(text.contains("by up to 0.071 in the last one"), "{text}");
    let (_, found) = warnings(ONE, json!({"iterations": 2}));
    assert!(found[0].contains("in 1 chunk the cloth"), "{found:?}");
    assert!(found[0].contains("more `iterations` let it"), "{found:?}");
    // So small that the first step counts as standing still, or moves nothing.
    for time_step in [0.3, 5e-4] {
        let (_, found) = warnings(ONE, json!({"time_step": time_step}));
        let [text] = &found[..] else {
            panic!("{found:?}")
        };
        let expected = "stage 3, 'classify_with_csf': in 1 chunk the cloth ended where it began";
        assert!(text.starts_with(expected), "{text}");
        assert!(text.contains("a `time_step` of 0.4 or more"), "{text}");
    }
    // As is said.
    assert_eq!(warnings(ONE, json!({"time_step": 0.4})).1, [""; 0]);
    for more in [json!({}), json!({"iterations": 0})] {
        assert_eq!(warnings(12.0, more).1, [""; 0]);
    }
}

/// What only the points tell is an error of the run that names the stage; what the
/// parameters tell is refused before anything is read.
#[test]
fn what_a_cloth_cannot_do_is_told() {
    let refused = run_with(ONE, &[cloth(json!({"time_step": 0}))], 1, &|| None);
    let error = refused.err().unwrap();
    assert!(
        error.contains("`time_step` must be a number above 0"),
        "{error}"
    );
    let gone = json!({"algoname": "remove_attributes", "names": ["Classification"]});
    let error = run_with(ONE, &[gone, cloth(json!({}))], 1, &|| None);
    let error = error.err().unwrap();
    assert!(error.contains("Classification"), "{error}");
    // More particles than there can be.
    let fine = cloth(json!({"cloth_resolution": 1e-6}));
    let (ended, _) = run_with(ONE, &[fine], 2, &|| None).unwrap();
    let error = ended.message.unwrap();
    assert!(error.contains("classify_with_csf"), "{error}");
    assert!(error.contains("cloth"), "{error}");
}

/// A cloth that is too large to be made is no reason to speak of more memory than there
/// is in the world: a chunk counts with the largest that can be.
#[test]
fn a_cloth_that_cannot_be_has_an_estimate_that_can_be_read() {
    let fine = cloth(json!({"cloth_resolution": 1e-6}));
    let (_, _, warnings) = run_hooked(ONE, &[fine], 2, &|| None, &|_, _, _| Ok(())).unwrap();
    let [text] = &warnings[..] else {
        panic!("{warnings:?}")
    };
    // 2^31 - 1 particles of 29 bytes.
    assert!(text.contains("needs 58.0 GiB of memory"), "{text}");
}

/// The defaults of the stage are those of lasR.
#[test]
fn the_defaults_are_those_of_the_builder_of_lasr() {
    let of = Cloth::default();
    assert_eq!((of.cloth_resolution, of.class_threshold), (0.5, 0.5));
    assert_eq!((of.rigidness, of.iterations, of.time_step), (1, 500, 0.65));
    assert!(!of.slope_smooth);
}

fn left<T>(values: Vec<T>, written: &[bool]) -> impl Iterator<Item = T> {
    let values = values.into_iter().zip(written);
    values.filter_map(|(value, is)| is.then_some(value))
}

/// Every attribute of every point is that of the file that lasR wrote, in its order.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_classes_are_those_of_lasr() {
    let mut problems = Vec::new();
    for id in CLOTH {
        let case = Manifest::load().case(id);
        assert!(case.deviations.is_empty(), "{id}");
        let mut files = case.files.iter().filter_map(|f| f.strip_suffix(".json"));
        let file = files.find(|file| *file != "result").unwrap();
        let points = &case.summary(file)["points"];
        let done = engine::try_run(id, 4).unwrap_or_else(|e| panic!("{id}: {e}"));
        // Of the buffer nothing is written.
        let written: Vec<Vec<bool>> = done
            .written
            .iter()
            .map(|cloud| cloud.flags().iter().map(|f| f & BUFFERED == 0).collect())
            .collect();
        let count = written.iter().flatten().filter(|&&is| is).count();
        println!("{id}: {} chunks, {count} points", done.written.len());
        assert_eq!(points["count"].as_u64(), Some(count as u64), "{id}");
        let attributes = points["attributes"].as_object().unwrap();
        assert!(attributes.len() > 10);
        for (name, expected) in attributes {
            let (mut integers, mut floats) = (Vec::new(), Vec::new());
            for (cloud, written) in done.written.iter().zip(&written) {
                match golden::attribute_values(cloud, name) {
                    Some(Ok(values)) => integers.extend(left(values, written)),
                    Some(Err(values)) => floats.extend(left(values, written)),
                    None => panic!("{id}: no {name}"),
                }
            }
            let digest = if floats.is_empty() {
                Digest::of_integers(&integers)
            } else {
                Digest::of_floats(&floats)
            };
            problems.extend(digest.differences(expected, &format!("{id}: {name}")));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
