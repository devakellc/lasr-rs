//! `classify_with_ptd` (ST-19) on the engine of the product: against its kernel and a
//! plain rule in one chunk, with every number of threads in many, stopped in the middle,
//! and against what lasR wrote.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use lasr_algo::{Mask, ptd, spikefree as surface};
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
    /// The memory that a chunk counted with before these stages and after them, the most.
    counted: [u64; 2],
    /// What the plan warned of.
    warnings: Vec<String>,
}

/// Runs these stages on files, by a grid of this size or for 0 by file. `began` gets the
/// time at which the points came to a `nothing`.
fn run_with(
    files: &[&std::path::Path],
    size: f64,
    stages: &[Value],
    threads: usize,
    began: &OnceLock<Instant>,
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Result<Run, String> {
    let paths = files.iter().map(|file| file.to_str().unwrap());
    let paths = paths.map(|path| path.strip_prefix(r"\\?\").unwrap_or(path));
    let paths: Vec<&str> = paths.collect();
    let output = std::env::temp_dir().join("no_file_of_lasr_rs.las");
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": paths, "chunk": size}),
        json!({"algoname": "reader"}),
        json!({"algoname": "nothing", "loop": true}),
    ];
    all.extend(stages.iter().cloned());
    all.push(json!({"algoname": "nothing", "loop": true, "uid": "after"}));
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
    let counted = [const { AtomicU64::new(0) }; 2];
    let own = |setup: &Setup<'_, '_>| match setup.stage().operation() {
        Operation::Nothing { .. } if setup.stage().uid() == Some("after") => Some(Own::new(
            Points(|chunk: &StageChunk<'_>, _: &mut PointCloud| {
                counted[1].fetch_max(chunk.runner().counted(), Relaxed);
                Ok(())
            }),
        )),
        Operation::Nothing { .. } => Some(Own::new(Points(
            |chunk: &StageChunk<'_>, _: &mut PointCloud| {
                counted[0].fetch_max(chunk.runner().counted(), Relaxed);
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
        counted: counted.map(AtomicU64::into_inner),
        warnings: plan.warnings().iter().map(ToString::to_string).collect(),
    })
}

fn run(size: f64, stages: &[Value], threads: usize) -> Vec<PointCloud> {
    run_of(&[&small()], size, stages, threads).points
}

fn run_of(files: &[&Path], size: f64, stages: &[Value], threads: usize) -> Run {
    let run = run_with(files, size, stages, threads, &OnceLock::new(), &|| None).unwrap();
    let message = &run.ended.message;
    assert!(message.is_none(), "{stages:?}: {message:?}");
    run
}

/// A copy of [`small`] or of another file with changes to its bytes, by name.
struct Copy(PathBuf);

impl Copy {
    fn of(file: &Path, name: &str, change: impl FnOnce(&mut Vec<u8>)) -> Self {
        let mut bytes = std::fs::read(file).unwrap();
        change(&mut bytes);
        let name = format!("lasr-rs-densify-{}-{name}.las", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Multiplies numbers of a header, by their places.
fn multiply(bytes: &mut [u8], places: std::ops::Range<usize>, by: f64) {
    for number in bytes[places].as_chunks_mut::<8>().0 {
        *number = (f64::from_le_bytes(*number) * by).to_le_bytes();
    }
}

/// The scales, the offsets and the box of a header.
const PLACES: std::ops::Range<usize> = 131..227;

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
/// points that match, for units of the coordinates and the heights of so many metres.
fn model(cloud: &PointCloud, stage: &Value, [metres, of_heights]: [f64; 2]) -> Vec<u8> {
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
    parameters.outlier = 0.75 / of_heights;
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
        let expected = model(whole, &stage, [1.0; 2]);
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
    let [of, bare] = [[us_foot; 2], [1.0, us_foot]];
    let differ = |stage: &Value| model(whole, stage, of) != model(whole, stage, bare);
    let angles = [10, 20, 40, 60, 80].into_iter();
    let mut stages = angles.flat_map(|angle| {
        [1, 4, 16].map(|distance| densify(json!({"angle": angle, "distance": distance})))
    });
    let stage = stages.find(differ).expect("the ring makes no difference");
    println!("{stage}");
    let expected = model(whole, &stage, of);
    let mut stages = before();
    stages.push(json!({"algoname": "set_crs", "epsg": 2229}));
    stages.push(stage);
    assert_eq!(classes(&run(ONE, &stages, 2)[0]), expected);
}

/// D342: a vertex is an outlier from 0.75 m on, by the unit of the vertical CRS, and
/// without one by that of the coordinates.
#[test]
fn outliers_stand_out_by_so_many_metres() {
    // Almost level, but for a point in 20 that is up to 5 higher; none has a class.
    let rough = Copy::of(&small(), "rough", |bytes| {
        let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        let points = bytes[start..].as_chunks_mut::<30>().0;
        for (i, point) in points.iter_mut().take(3002).enumerate() {
            let above = if i % 20 == 0 { i % 500 } else { i % 7 };
            point[8..12].copy_from_slice(&(20_000 + above as i32).to_le_bytes());
            point[16] = 1;
        }
    });
    let run = |stages: &[Value]| run_of(&[&rough.0], ONE, stages, 2).points;
    let [whole] = &run(&before())[..] else {
        panic!("one chunk")
    };
    let us_foot = 1200.0 / 3937.0;
    let stage = densify(json!({"angle": 60, "distance": 8, "buffer_size": 30}));
    let compound = |unit: &str| {
        let wkt = format!(
            r#"COMPD_CS["both",PROJCS["a",GEOGCS["b"],UNIT["US survey foot",0.3048006096012192]],VERT_CS["c",{unit}]]"#
        );
        json!({"algoname": "set_crs", "wkt": wkt})
    };
    let mut found = Vec::new();
    for (crs, of_heights) in [
        (json!({"algoname": "set_crs", "epsg": 26917}), 1.0),
        (json!({"algoname": "set_crs", "epsg": 2229}), us_foot),
        (compound(r#"UNIT["metre",1]"#), 1.0),
        (compound(r#"UNIT["foot",0.3048]"#), 0.3048),
        // It says none.
        (compound(r#"AXIS["Up",UP]"#), us_foot),
    ] {
        let mut stages = before();
        stages.extend([crs.clone(), stage.clone()]);
        let got = classes(&run(&stages)[0]);
        assert!(got == model(whole, &stage, [us_foot, of_heights]), "{crs}");
        found.push(count(&got, 7));
    }
    assert!(found[0] > found[1] && found[1] > 0, "{found:?}");
}

/// D342: files whose heights are in units that are known and differ are told of, once;
/// one that does not say its unit is no reason, nor is it one after a `set_crs`.
#[test]
fn heights_of_two_units_are_told_of() {
    let with = |name: &str, unit: u16| {
        let file = golden::path("tests/data/synthetic/crs/geotiff_projected_vertical.las");
        // The keys 4096 and 4099, of the vertical CRS and its unit.
        let keys = |crs: u16, unit: u16| {
            [4096, 0, 1, crs, 4099, 0, 1, unit]
                .map(u16::to_le_bytes)
                .concat()
        };
        Copy::of(&file, name, |bytes| {
            let old = keys(5703, 9001);
            let at = bytes.windows(16).position(|w| w == old).unwrap();
            bytes[at..at + 16].copy_from_slice(&keys(0, unit));
        })
    };
    let files = [
        ("metres", 9001),
        ("feet", 9003),
        ("more", 9003),
        ("none", 0),
    ];
    let [metres, feet, more, none] = files.map(|(name, unit)| with(name, unit));
    let told = |files: &[&Copy], stages: &[Value]| {
        let files: Vec<&Path> = files.iter().map(|file| &*file.0).collect();
        run_of(&files, ONE, stages, 1).warnings
    };
    let stage = densify(json!({}));
    let [warning] = &told(
        &[&metres, &none, &feet, &more],
        &[stage.clone(), stage.clone()],
    )[..] else {
        panic!("one warning")
    };
    assert!(warning.starts_with("stage 4, 'classify_with_ptd' takes all heights"));
    assert!(
        warning.contains("in metre, but 2 of the sources"),
        "{warning}"
    );
    let set = json!({"algoname": "set_crs", "epsg": 26917});
    for (files, stages) in [
        ([&metres, &none], vec![stage.clone()]),
        ([&none, &feet], vec![stage.clone()]),
        ([&feet, &more], vec![stage.clone()]),
        ([&metres, &feet], vec![]),
        ([&metres, &feet], vec![set, stage]),
    ] {
        assert_eq!(told(&files, &stages), [""; 0], "{stages:?}");
    }
}

/// D343: refused where the CRS of the points is geographic when they come to the stage,
/// whatever the sources say.
#[test]
fn geographic_coordinates_are_refused() {
    let data = golden::path("tests/data/synthetic/crs");
    let geographic = data.join("geotiff_geographic.las");
    let set = |epsg: u32| json!({"algoname": "set_crs", "epsg": epsg});
    let fine = |file: &Path, stages: &[Value]| {
        let run = run_with(&[file], ONE, stages, 1, &OnceLock::new(), &|| None);
        run.map(drop)
    };
    for name in ["classify_with_ptd", "classify_with_csf"] {
        let stage = json!({"algoname": name});
        for (file, stages) in [
            (&geographic, vec![stage.clone()]),
            (&small(), vec![set(4326), stage.clone()]),
            (&geographic, vec![set(26917), set(4326), stage.clone()]),
        ] {
            let error = fine(file, &stages).unwrap_err();
            let place = stages.len() + 3;
            let start = format!("stage {place}, '{name}': ");
            assert!(error.starts_with(&start), "{error}");
            assert!(error.contains("geographic coordinates (EPSG:4"), "{error}");
            assert!(error.contains("project them") && error.contains("`set_crs`"));
        }
        for (file, stages) in [
            (&geographic, vec![set(26917), stage.clone()]),
            (&data.join("none.las"), vec![stage.clone()]),
            // Behind the stage it does not matter.
            (&small(), vec![stage.clone(), set(4326)]),
            (&geographic, vec![]),
        ] {
            assert_eq!(fine(file, &stages), Ok(()), "{stages:?}");
        }
    }
}

/// D345: of points at one height in a cell of `spacing` that lie in two files, the one
/// that comes first in the catalog counts, whichever file a chunk reads first. Every
/// chunk by file here has all points, so that it finds what one chunk finds.
#[test]
fn of_two_files_every_chunk_takes_the_same_point() {
    // Every other point, with heights in steps of 2 m.
    let half = |odd: usize| {
        Copy::of(&small(), &format!("half-{odd}"), |bytes| {
            let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
            let points = bytes.split_off(start);
            let points = &points.as_chunks::<30>().0[..3002];
            for point in points.iter().skip(odd).step_by(2) {
                let mut point = point.to_vec();
                let z = i32::from_le_bytes(point[8..12].try_into().unwrap());
                point[8..12].copy_from_slice(&(z / 200 * 200).to_le_bytes());
                bytes.extend(point);
            }
            bytes[247..255].copy_from_slice(&1501_u64.to_le_bytes());
        })
    };
    let [a, b] = [half(0), half(1)];
    let stages = [densify(json!({"spacing": 2}))];
    let mut ground = Vec::new();
    for files in [[&*a.0, &*b.0], [&*b.0, &*a.0]] {
        let of = |size| {
            let clouds = run_of(&files, size, &stages, 4).points;
            let cores = clouds.iter().flat_map(|cloud| rows(cloud)[0].clone());
            let mut cores: Vec<Row> = cores.collect();
            cores.sort_unstable();
            (clouds.len(), cores)
        };
        let ((one, whole), (two, by_file)) = (of(ONE), of(0.0));
        assert_eq!((one, two, whole.len()), (1, 2, 3002));
        assert!(whole == by_file);
        ground.push(whole);
    }
    // Which point it is matters here.
    assert!(ground[0] != ground[1]);
}

/// EN-24: a chunk whose points lie beyond the box that their file declares counts with
/// the memory of the triangulation that they need in place of that of its estimate, and
/// with all that it counted with beside it.
#[test]
fn points_beyond_the_declared_box_count_in_the_memory_of_the_chunk() {
    // Ten times the points side by side, on 1280 m, and a box of 1 m, which is the chunk.
    let file = Copy::of(&small(), "box", |bytes| {
        let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        let points = bytes[start..].as_chunks::<30>().0[..3002].to_vec();
        for part in 1..10 {
            for point in &points {
                let mut point = *point;
                let x = i32::from_le_bytes(point[..4].try_into().unwrap());
                point[..4].copy_from_slice(&(x + part * 3200).to_le_bytes());
                bytes.extend(point);
            }
        }
        bytes[247..255].copy_from_slice(&30_020_u64.to_le_bytes());
        multiply(bytes, 131..147, 4.0);
        for (place, at) in [(179, 500_000.0), (195, 4_400_000.0)] {
            bytes[place..place + 8].copy_from_slice(&f64::to_le_bytes(at + 1.0));
            bytes[place + 8..place + 16].copy_from_slice(&f64::to_le_bytes(at));
        }
    });
    // The chunk is the box, with a buffer of 30 m around it.
    let parameters = Densification {
        spacing: 1.0,
        ..Densification::default()
    };
    let memory = |[x0, y0, x1, y1]: [f64; 4]| {
        let [x, y] = [500_000.0, 4_400_000.0];
        let bounds = lasr_core::BoundingBox::new(x + x0, y + y0, x + x1, y + y1);
        ptd::memory(30_020, &bounds.unwrap(), &parameters)
    };
    let planned = memory([-30.0, -30.0, 31.0, 31.0]);
    let stage = densify(json!({"spacing": 1}));
    let summary = json!({"algoname": "summarise", "metrics": ["z_max"]});
    for stages in [vec![stage.clone()], vec![summary, stage]] {
        let run = run_of(&[&file.0], 0.0, &stages, 1);
        let [cloud] = &run.points[..] else {
            panic!("one chunk")
        };
        assert_eq!(cloud.len(), 30_020);
        let ends = |column: &[i32]| {
            let (low, high) = (column.iter().min().unwrap(), column.iter().max().unwrap());
            [low, high].map(|&v| f64::from(v) * 0.04)
        };
        let ([x0, x1], [y0, y1]) = (ends(cloud.x()), ends(cloud.y()));
        let more = memory([x0, y0, x1, y1]) - planned;
        assert!(more > 1 << 20, "{more}");
        assert_eq!(run.counted[1], run.counted[0] + more);

        // The surface of a `spikefree`, whose buffer is 20 m, and a cell more for the
        // `focal`. It is made since that takes its raster.
        let of = surface::Parameters {
            freeze_distance: 0.0,
            height_buffer: 0.5,
        };
        let memory = |sides| surface::Surface::memory(30_020, sides, &of);
        let stages = [
            json!({"algoname": "spikefree", "uid": "s", "freeze_distance": 0}),
            json!({"algoname": "focal", "connect": "s", "size": 3, "fun": "mean"}),
        ];
        let run = run_of(&[&file.0], 0.0, &stages, 1);
        let more = memory([x1 - x0, y1 - y0]) - memory([43.0, 43.0]);
        assert!(more > 1 << 20, "{more}");
        // But for the last bits of the box of the chunk.
        let counted = run.counted[1] - run.counted[0];
        assert!(counted.abs_diff(more) < 100, "{counted}, not {more}");
    }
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
        let run = run_with(&[&small()], ONE, &[stage], 1, &OnceLock::new(), &|| None);
        run.unwrap().memory
    };
    // The points and the buffer.
    let bounds = lasr_core::BoundingBox::new(0.0, 0.0, 92.0, 92.0).unwrap();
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
    assert!(
        less > most / 10 * 9 && less < most / 10 * 11,
        "{less} of {most}"
    );
}

/// A cloth and a triangulation are never there together: the larger of them counts.
#[test]
fn a_cloth_and_a_triangulation_count_once() {
    let of = |spacing: f64, resolution: f64| {
        let cloth = json!({"algoname": "classify_with_csf", "cloth_resolution": resolution,
                           "iterations": 1});
        let stages = [cloth, densify(json!({"spacing": spacing}))];
        let run = run_with(&[&small()], ONE, &stages, 1, &OnceLock::new(), &|| None);
        run.unwrap().memory
    };
    let (none, cloth) = (of(5000.0, 5.0), of(5000.0, 0.2));
    let (triangulation, both) = (of(0.001, 5.0), of(0.001, 0.2));
    assert!(
        none < cloth && none < triangulation,
        "{none} {cloth} {triangulation}"
    );
    assert_eq!(both, cloth.max(triangulation));
}

/// What the parameters tell is refused before anything is read, and what the points tell
/// is an error of the run that names the stage.
#[test]
fn what_cannot_be_done_is_told() {
    let refused = |stages: &[Value]| {
        let run = run_with(&[&small()], ONE, stages, 1, &OnceLock::new(), &|| None);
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
    let run = run_with(&[&small()], ONE, &[fine], 2, &OnceLock::new(), &|| None);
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
            &[&file],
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

/// D342: a file in feet with every parameter converted has the outliers of the file in
/// metres, but for rounding: the cells begin at whole units.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_outliers_in_feet_are_those_in_metres() {
    let stage = |metres: f64| {
        json!({"algoname": "classify_with_ptd", "res": 10.0 / metres,
               "distance": 2.0 / metres, "spacing": 0.25 / metres})
    };
    let us_foot = 1200.0 / 3937.0;
    for name in ["Topography", "MixedConifer", "Megaplot"] {
        let file = large(&format!("{name}.las"));
        let feet = Copy::of(&file, name, |bytes| multiply(bytes, PLACES, 1.0 / us_foot));
        let of = |file: &Path, epsg: u32, metres: f64| {
            let set = json!({"algoname": "set_crs", "epsg": epsg});
            let run = run_of(&[file], ONE, &[set, stage(metres)], 4);
            let classes = classes(&run.points[0]);
            [2, 7].map(|class| count(&classes, class))
        };
        let (metres, feet) = (of(&file, 26917, 1.0), of(&feet.0, 2229, us_foot));
        println!("{name}: ground and class 7 {metres:?} in metres, {feet:?} in feet");
        for (metres, feet) in metres.into_iter().zip(feet) {
            let off = metres.abs_diff(feet);
            assert!(off <= metres / 5 + 20, "{name}: {metres} {feet}");
        }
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
