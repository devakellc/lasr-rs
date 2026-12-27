//! The stages on voxels and cells (FX-17 to FX-22) on the engine of the product: against
//! a plain model in one chunk, against that chunk in every way of cutting a run, and
//! against what lasR wrote.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Mutex;

use lasrust_algo::removal::{compact, mark_removed};
use lasrust_algo::sampling::{self, Choice, Order};
use lasrust_algo::{Coordinates, Descriptors, Mask, sorting};
use lasrust_core::PointCloud;
use lasrust_core::flags::BUFFERED;
use lasrust_engine::engine::{Engine, Own, Settings, Setup};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{self, Extreme, Operation, PixelMethod, Stage};
use lasrust_engine::plan::Split;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasrust_engine::runner::Pool;
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::cases::CELLS;
use super::deviating::read;
use super::golden::{self, Digest, Manifest};
use super::pipeline::{apply, plan as change, writes};
use super::pruning::Rng;
use super::stages::{Keep, Row, rows, sorted, stage};
use super::{engine, pruning};

/// What a run has given.
struct Done {
    mode: Mode,
    warnings: Vec<String>,
    /// The points that came to its `write_las`, by chunk.
    points: Vec<PointCloud>,
}

/// How a run is run.
#[derive(Clone, Copy)]
struct How {
    threads: usize,
    seed: u64,
    /// The most points of a piece of a chunk (EN-12).
    split: u64,
}

const HOW: How = How {
    threads: 2,
    seed: 0,
    split: u64::MAX,
};

/// Runs these stages after a reader and before a `write_las`. The error is of the plan or
/// of the run.
fn try_run(catalog: &Value, stages: &[Value], how: How) -> Result<Done, String> {
    try_run_of(catalog, &json!({"algoname": "reader"}), stages, how)
}

/// The same with this reader.
fn try_run_of(catalog: &Value, reader: &Value, stages: &[Value], how: How) -> Result<Done, String> {
    let output = std::env::temp_dir().join("no_file_of_lasrust.las");
    let mut all = vec![catalog.clone(), reader.clone()];
    all.extend(stages.iter().cloned());
    all.push(json!({"algoname": "write_las", "output": output}));
    let text = json!({ "pipeline": all }).to_string();
    let read = pipeline::read(text.as_bytes()).map_err(|error| error.to_string())?;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings {
        split: Split {
            target: how.split,
            ..Split::default()
        },
        ..ReadSettings::default()
    };
    let plan = ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]);
    let plan = plan.map_err(|error| error.to_string())?;
    let kept = Mutex::default();
    let own = |setup: &Setup<'_, '_>| writes(setup.stage()).then(|| Own::new(Keep(&kept)));
    let engine = Engine::with(&plan, own).map_err(|error| error.to_string())?;
    let pool = Pool::separate(NonZeroUsize::new(how.threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let mut settings = Settings::new(&pool, 1 << 32, &files);
    settings.seed = how.seed;
    let ended = engine.run(settings);
    if let Some(message) = ended.message {
        return Err(message);
    }
    Ok(Done {
        mode: plan.mode(),
        warnings: plan.warnings().iter().map(ToString::to_string).collect(),
        points: kept.into_inner().unwrap(),
    })
}

fn run(catalog: &Value, stages: &[Value], how: How) -> Done {
    let text = || json!([catalog, stages]);
    try_run(catalog, stages, how).unwrap_or_else(|error| panic!("{}: {error}", text()))
}

/// The points of the core of all chunks, in their order.
fn core(clouds: &[PointCloud]) -> Vec<Row> {
    clouds.iter().flat_map(|c| rows(c)[0].clone()).collect()
}

/// A catalog of fixtures, by file or by a grid of this size.
fn files(names: &[&str], chunk: f64) -> Value {
    let path = |name: &&str| {
        let path = golden::path(&format!("tests/data/{name}"));
        let path = path.to_str().unwrap();
        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    };
    let names: Vec<String> = names.iter().map(path).collect();
    json!({"algoname": "build_catalog", "files": names, "chunk": chunk})
}

/// One chunk, whatever the files.
const ONE: f64 = 1e7;

const FILE: [&str; 1] = ["synthetic/pdrf6/dataset.las"];
const OCTREE: [&str; 1] = ["synthetic/pdrf6/dataset.copc.laz"];
const TILES: [&str; 2] = [
    "synthetic/edges/tiles/west.las",
    "synthetic/edges/tiles/east.las",
];

/// The number of the cell of a coordinate; one within 10⁻⁶ of a line is on it (DM-29).
fn cell(coordinate: f64, size: f64) -> i64 {
    (coordinate / size + 1e-6).floor() as i64
}

/// The voxel of a point (FX-17).
fn voxel(at: [f64; 3], size: [f64; 3]) -> [i64; 3] {
    [0, 1, 2].map(|axis| cell(at[axis], size[axis]))
}

/// Its cell: the row, from the north, and the column. A point on a line lies south of it.
fn square(at: [f64; 3], size: f64) -> [i64; 3] {
    [cell(-at[1], size), cell(at[0], size), 0]
}

/// The points that are kept when each cell keeps the first for which nothing is better.
fn best(
    points: &[usize],
    cell: impl Fn(usize) -> [i64; 3],
    is_better: impl Fn(usize, usize) -> bool,
) -> Vec<usize> {
    let mut kept: HashMap<[i64; 3], usize> = HashMap::new();
    for &point in points {
        let best = kept.entry(cell(point)).or_insert(point);
        if is_better(point, *best) {
            *best = point;
        }
    }
    kept.into_values().collect()
}

/// What a stage leaves of the points of one chunk, point by point. The random orders are
/// those of the kernels, whose own tests know what they keep.
fn model(stage: &Stage, place: u32, seed: u64, cloud: &mut PointCloud) {
    let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
    let mask = filter.map_or_else(|| Mask::all(cloud.len()), |f| f.evaluate(cloud));
    let points: Vec<usize> = mask.iter().collect();
    let coordinates = Coordinates::of(cloud);
    let at: Vec<[f64; 3]> = (0..cloud.len()).map(|i| coordinates.at(i)).collect();
    let left_by = |gone: Mask| points.iter().copied().filter(move |&p| !gone.contains(p));
    let random = Order::of_stage(seed, place);
    let first = |_, _| false;
    let mut leaves_others = true;
    let kept: Vec<usize> = match stage.operation() {
        Operation::SamplingVoxel { res, shuffle_size } => {
            if *shuffle_size > 0 {
                left_by(sampling::voxels(&coordinates, &mask, *res, random).unwrap()).collect()
            } else {
                best(&points, |p| voxel(at[p], [*res; 3]), first)
            }
        }
        Operation::SamplingPixel {
            res,
            method,
            use_attribute,
            shuffle_size,
        } => {
            let of = |p| square(at[p], *res);
            let mut values = vec![0.0; cloud.len()];
            if let Some(id) = cloud.schema().find(use_attribute) {
                cloud.read_f64(id, 0, &mut values).unwrap();
            }
            match method {
                PixelMethod::Random if *shuffle_size > 0 => {
                    let choice = Choice::First(random);
                    left_by(sampling::pixels(&coordinates, &mask, *res, choice).unwrap()).collect()
                }
                PixelMethod::Random => best(&points, of, first),
                PixelMethod::Min => best(&points, of, |a, b| values[a] < values[b]),
                PixelMethod::Max => best(&points, of, |a, b| values[a] > values[b]),
            }
        }
        Operation::SamplingPoisson {
            distance,
            shuffle_size,
        } => {
            if *shuffle_size > 0 {
                left_by(sampling::poisson(&coordinates, &mask, *distance, random).unwrap())
                    .collect()
            } else {
                let mut kept: Vec<usize> = Vec::new();
                for &p in &points {
                    let is_near = |&q: &usize| {
                        let d = [0, 1, 2].map(|axis| at[p][axis] - at[q][axis]);
                        d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < distance * distance
                    };
                    if !kept.iter().any(is_near) {
                        kept.push(p);
                    }
                }
                kept
            }
        }
        Operation::FilterGrid { res, operator } => {
            leaves_others = false;
            let of = |p| square(at[p], *res);
            match operator {
                Extreme::Lowest => best(&points, of, |a, b| at[a][2] < at[b][2]),
                Extreme::Highest => best(&points, of, |a, b| at[a][2] > at[b][2]),
            }
        }
        Operation::KeepLatest {
            res,
            window,
            use_attribute,
        } => {
            let mut times = vec![0.0; cloud.len()];
            if let Some(id) = cloud.schema().find(use_attribute) {
                cloud.read_f64(id, 0, &mut times).unwrap();
            }
            let of = |p: usize| square(at[p], *res);
            let mut last: HashMap<[i64; 3], f64> = HashMap::new();
            for &p in &points {
                let last = last.entry(of(p)).or_insert(times[p]);
                *last = last.max(times[p]);
            }
            let is_late = |&p: &usize| times[p] >= last[&of(p)] - window;
            points.iter().copied().filter(is_late).collect()
        }
        Operation::ClassifyWithIvf { res, n, class } => {
            let mut counts: HashMap<[i64; 3], u32> = HashMap::new();
            for &p in &points {
                *counts.entry(voxel(at[p], *res)).or_default() += 1;
            }
            let isolated = Mask::from_fn(cloud.len(), |p| {
                let [x, y, z] = voxel(at[p], *res);
                let mut around = 0;
                for i in 0..27 {
                    let other = [x + i % 3 - 1, y + i / 3 % 3 - 1, z + i / 9 - 1];
                    if i != 13 {
                        around += counts.get(&other).copied().unwrap_or(0);
                    }
                }
                mask.contains(p) && around < *n
            });
            let class = f64::from(*class);
            let class = pipeline::stages::edit_attribute(&[], "Classification", class).unwrap();
            let Operation::EditAttribute { attribute, value } = class.operation() else {
                unreachable!()
            };
            lasrust_algo::attributes::edit_attribute(cloud, attribute, *value, Some(&isolated))
                .unwrap();
            return;
        }
        _ => {
            change(stage, cloud.schema(), Descriptors::AllRead).unwrap();
            return apply(stage, cloud);
        }
    };
    let mut stays = vec![false; cloud.len()];
    kept.into_iter().for_each(|point| stays[point] = true);
    let gone = Mask::from_fn(cloud.len(), |p| {
        !stays[p] && (mask.contains(p) || !leaves_others)
    });
    mark_removed(cloud, &gone);
    compact(cloud).unwrap();
}

/// A `sort` by cells of this size.
fn sort(cloud: &mut PointCloud, size: f64) {
    let coordinates = Coordinates::of(cloud);
    let mut order: Vec<u32> = (0..cloud.len() as u32).collect();
    order.sort_by_key(|&point| square(coordinates.at(point as usize), size));
    sorting::reorder(cloud, &order).unwrap();
}

/// What all stages of a run leave of these points.
fn modelled(points: &PointCloud, stages: &[Value], seed: u64) -> PointCloud {
    let mut all = vec![files(&FILE, 0.0), json!({"algoname": "reader"})];
    all.extend(stages.iter().cloned());
    let text = json!({ "pipeline": all }).to_string();
    let pipeline = pipeline::read(text.as_bytes()).unwrap().pipeline;
    let mut cloud = points.clone();
    // The CRS of all fixtures here is in metres, or there is none.
    let mut size = 50.0;
    for (place, stage) in (0..).zip(pipeline.stages()) {
        match stage.operation() {
            Operation::Reader(_) | Operation::Nothing { .. } => {}
            Operation::SetCrs { epsg, .. } => {
                size = match epsg {
                    // International feet, and degrees.
                    Some(2222) => 50.0 / 0.3048,
                    Some(4326) => 0.00045,
                    _ => 50.0,
                }
            }
            Operation::Sort { spatial } => {
                if *spatial {
                    sort(&mut cloud, size);
                }
            }
            _ if cloud.is_empty() => {}
            _ => model(stage, place, seed, &mut cloud),
        }
    }
    cloud
}

/// A stage on voxels or cells.
fn on_cells(r: &mut Rng) -> Value {
    let res = [0.3, 1.0, 2.5, 4.0, 7.3, 10.0][r.below(6)];
    // More often in a random order, which every cut keeps.
    let size = [0, 10_000, i32::MAX, 1, -1, 5][r.below(6)];
    let some = r.below(2) == 0;
    let filter = match some {
        true => json!([]),
        false => pruning::filter(r),
    };
    let window = [0.5, 40.0, 3000.0][r.below(3)];
    match r.below(13) {
        0 | 1 => json!({"algoname": "sampling_voxel", "res": res, "shuffle_size": size,
                        "filter": filter}),
        2 => json!({"algoname": "sampling_pixel", "res": res, "shuffle_size": size,
                    "filter": filter}),
        3 | 4 => json!({"algoname": "sampling_pixel", "res": res, "filter": filter,
                        "method": r.of(&["min", "max"]),
                        "use_attribute": r.of(&["Z", "Intensity", "gpstime", "X", "nothing"])}),
        5 => json!({"algoname": "sampling_poisson", "distance": res, "shuffle_size": size,
                    "filter": filter}),
        6 | 7 => json!({"algoname": "filter_grid", "res": res, "filter": filter,
                        "operator": r.of(&["min", "max"])}),
        8..=10 => json!({"algoname": "classify_with_ivf", "res_x": res, "res_y": res * 0.8,
                         "res_z": 3, "n": r.below(9), "class": 30, "filter": filter}),
        11 => json!({"algoname": "keep_latest", "res": res, "filter": filter,
                     "window": window,
                     "use_attribute": r.of(&["gpstime", "Z", "Intensity", "nothing"])}),
        _ => json!({"algoname": "sort", "spatial": r.below(5) != 0}),
    }
}

fn is(stage: &Value, name: &str) -> bool {
    stage["algoname"] == name
}

fn check(seeds: std::ops::Range<u64>, threads: &[usize]) {
    let inputs: [&[&str]; 3] = [&FILE, &OCTREE, &TILES];
    let wholes = inputs.map(|names| {
        let read = json!({"algoname": "nothing", "loop": true});
        let mut done = run(&files(names, ONE), &[read], HOW);
        assert_eq!((done.points.len(), done.mode), (1, Mode::Loaded));
        done.points.pop().unwrap()
    });
    let (mut cut, mut split, mut by_file, mut in_a_row) = (0, 0, 0, 0);
    let mut had_effect: HashMap<String, usize> = HashMap::new();
    for seed in seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let input = r.below(inputs.len());
        let (names, whole) = (inputs[input], &wholes[input]);
        let mut stages = Vec::new();
        for _ in 0..1 + r.below(3) {
            if r.below(3) == 0 {
                // One that the points have, whatever came before.
                let other = stage(&mut r);
                let edits = is(&other, "edit_attribute") && other["attribute"] != "foo";
                if edits
                    && whole
                        .schema()
                        .find(other["attribute"].as_str().unwrap())
                        .is_some()
                    || is(&other, "filter")
                {
                    stages.push(other);
                }
            }
            if r.below(6) == 0 {
                let epsg = [2222, 4326, 2949][r.below(3)];
                stages.push(json!({"algoname": "set_crs", "epsg": epsg}));
            }
            stages.push(on_cells(&mut r));
        }
        // Some do nothing alone, and would let the run stream.
        stages.push(json!({"algoname": "nothing", "loop": true}));
        let run_seed = seed % 3;
        let text = json!([names, stages]);

        // What each stage leaves, and first the points that there are.
        let left = (0..=stages.len()).map(|k| core(&[modelled(whole, &stages[..k], run_seed)]));
        let mut left: Vec<_> = left.collect();
        for (stage, pair) in stages.iter().zip(left.windows(2)) {
            if pair[0] != pair[1] {
                let name = stage["algoname"].as_str().unwrap();
                *had_effect.entry(name.to_owned()).or_default() += 1;
            }
        }
        let expected = left.pop().unwrap();
        let how = How {
            seed: run_seed,
            ..HOW
        };
        for &threads in threads {
            let done = run(&files(names, ONE), &stages, How { threads, ..how });
            assert_eq!(done.mode, Mode::Loaded);
            assert!(
                core(&done.points) == expected,
                "{text}: {threads} threads: other points than the model"
            );
        }
        // Whether a point stays goes by others at any distance (FX-20).
        if stages.iter().any(|stage| is(stage, "sampling_poisson")) {
            continue;
        }
        let expected = sorted(expected);
        let on =
            |stage: &&Value| !is(stage, "sort") && on_names(stage["algoname"].as_str().unwrap());
        in_a_row += usize::from(stages.iter().filter(on).count() > 1);
        let size = [9.0, 13.7, 20.0, 31.0][r.below(4)] * if input == 2 { 3.0 } else { 1.0 };
        let done = run(&files(names, size), &stages, how);
        assert!(
            done.points.len() > 1 || expected.len() < 5,
            "{text}: {size}"
        );
        assert!(
            sorted(core(&done.points)) == expected,
            "{text}: other points in chunks of {size}"
        );
        cut += 1;
        if input == 1 {
            let done = run(&files(names, 0.0), &stages, How { split: 300, ..how });
            assert!(done.points.len() > 1 || expected.len() < 5, "{text}: split");
            assert!(
                sorted(core(&done.points)) == expected,
                "{text}: other points when the chunk is split"
            );
            split += 1;
        }
        // Each chunk loads its own file first, and takes the points as the catalog does.
        if input == 2 {
            let done = run(&files(names, 0.0), &stages, how);
            assert!(
                sorted(core(&done.points)) == expected,
                "{text}: other points by file"
            );
            by_file += 1;
        }
    }
    // Enough of each, where there are many.
    println!("{cut} {split} {by_file} {in_a_row} {had_effect:?}");
    assert!(cut > 0 && split > 0 && by_file > 0 && in_a_row > 0);
    let all = [
        "sampling_voxel",
        "sampling_pixel",
        "sampling_poisson",
        "filter_grid",
        "keep_latest",
        "classify_with_ivf",
        "sort",
    ];
    assert!(
        all.iter().all(|name| had_effect.contains_key(*name)),
        "{had_effect:?}"
    );
}

/// Whether a stage is one on voxels or cells.
fn on_names(name: &str) -> bool {
    name.starts_with("sampling_")
        || matches!(name, "filter_grid" | "keep_latest" | "classify_with_ivf")
}

#[test]
fn pipelines_at_random_leave_the_points_of_a_plain_model() {
    check(0..40, &[1, 8]);
}

#[test]
#[ignore = "takes minutes"]
fn many_pipelines_at_random_leave_the_points_of_a_plain_model() {
    check(40..1500, &[1, 2, 8, 32]);
}

fn sampled(name: &str, size: i32) -> Value {
    let of = if name == "sampling_poisson" {
        "distance"
    } else {
        "res"
    };
    json!({"algoname": name, of: 4, "shuffle_size": size})
}

/// The seed of the run and the place of the stage make the order of the points, and
/// neither the threads nor the chunks do (EN-41, D271).
#[test]
fn the_random_order_is_that_of_the_run_and_the_stage() {
    let all = files(&FILE, ONE);
    for name in ["sampling_voxel", "sampling_pixel", "sampling_poisson"] {
        let of = |stages: &[Value], how| core(&run(&all, stages, how).points);
        let stage = [sampled(name, 7)];
        let one = of(&stage, HOW);
        assert!(!one.is_empty() && one.len() < 3002);
        for threads in [1, 8, 32] {
            assert!(of(&stage, How { threads, ..HOW }) == one, "{name}");
        }
        assert!(of(&stage, How { seed: 1, ..HOW }) != one, "{name}: a seed");
        // Any other number above 0 is the same order.
        assert!(of(&[sampled(name, i32::MAX)], HOW) == one, "{name}");
        let later = [
            json!({"algoname": "nothing", "loop": true}),
            stage[0].clone(),
        ];
        assert!(of(&later, HOW) != one, "{name}: a place");
        // None is that of the cloud, for any seed.
        let first = of(&[sampled(name, 0)], HOW);
        assert!(first != one);
        assert!(of(&[sampled(name, -3)], How { seed: 1, ..HOW }) == first);
    }
}

/// The buffer of a run holds what each stage needs beyond what those before it need,
/// which changed or removed the points that it sees (OQ-325).
#[test]
fn needs_of_stages_in_a_row_add_up() {
    let voxel = json!({"algoname": "sampling_voxel", "res": 4});
    let ivf = json!({"algoname": "classify_with_ivf", "res": 3});
    let poisson = json!({"algoname": "sampling_poisson", "distance": 1});
    let grid = json!({"algoname": "filter_grid", "res": 5});
    let edit = json!({"algoname": "edit_attribute", "attribute": "UserData", "value": 1});
    let raster = json!({"algoname": "rasterize", "res": 2, "method": ["z_mean"]});
    let sort = json!({"algoname": "sort"});
    let of = |catalog: &Value, stages: &[&Value]| {
        let stages: Vec<Value> = stages.iter().map(|&stage| stage.clone()).collect();
        let mut all = vec![catalog.clone(), json!({"algoname": "reader"})];
        all.extend(stages);
        let text = json!({ "pipeline": all }).to_string();
        let read = pipeline::read(text.as_bytes()).unwrap().pipeline;
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&read.catalog().files, &sources).unwrap();
        let settings = ReadSettings::default();
        let plan = ReadPlan::new(&read, &catalog, &sources, settings, &[]).unwrap();
        plan.chunks().buffer().width()
    };
    let by_file = files(&FILE, 0.0);
    for (stages, width) in [
        (vec![&voxel], 4.0),
        (vec![&ivf], 6.0),
        (vec![&poisson], 5.0),
        (vec![&sort, &edit], 0.0),
        (vec![&voxel, &ivf], 10.0),
        (vec![&voxel, &edit, &sort, &ivf, &grid], 15.0),
        // A raster changes no point.
        (vec![&raster, &voxel], 4.0),
        (vec![&voxel, &raster], 6.0),
        (vec![&raster, &raster], 2.0),
    ] {
        assert_eq!(of(&by_file, &stages), width, "{stages:?}");
    }
    let mut asked = by_file.clone();
    asked["buffer"] = json!(12);
    assert_eq!(of(&asked, &[&voxel, &ivf]), 12.0);
    let mut alone = by_file;
    alone["independent_files"] = json!(true);
    assert_eq!(of(&alone, &[&voxel, &ivf]), 0.0);
}

/// Without room for both, the second stage would see, beside the core, points that the
/// first left there only because the chunk ends, and one of them can win a cell from a
/// point of the core.
#[test]
fn stages_in_a_row_leave_what_they_leave_in_one_chunk() {
    let highest = |res: f64| json!({"algoname": "sampling_pixel", "res": res, "method": "max"});
    let mixed = [
        json!({"algoname": "sampling_voxel", "res": 3}),
        json!({"algoname": "classify_with_ivf", "res": 3, "n": 9}),
        json!({"algoname": "filter", "filter": ["Classification == 18"]}),
        highest(4.0),
    ];
    for stages in [&mixed[..], &[highest(2.0), highest(3.1), highest(4.3)]] {
        let one = sorted(core(&run(&files(&OCTREE, ONE), stages, HOW).points));
        assert!(one.len() > 20, "{}", one.len());
        for size in [5.0, 7.0, 11.0, 16.0] {
            let done = run(&files(&OCTREE, size), stages, HOW);
            assert!(done.points.len() > 3);
            assert!(sorted(core(&done.points)) == one, "chunks of {size}");
        }
    }
}

/// A cell is whole only when all of it is read, and beyond the edge of a disc its corner
/// can be farther than its sides are long. With more buffer nothing changes.
#[test]
fn a_chunk_has_the_whole_cells_of_its_points() {
    let ivf = |x: f64, y: f64, n| {
        json!({"algoname": "classify_with_ivf", "res_x": x, "res_y": y, "res_z": 40, "n": n,
               "class": 30})
    };
    let highest = json!({"algoname": "filter_grid", "res": 4.0});
    let pixel = json!({"algoname": "sampling_pixel", "res": 3.0, "method": "min"});
    let voxel = json!({"algoname": "sampling_voxel", "res": 5.0});
    let mut r = Rng(7);
    let mut circles = [Vec::new(), Vec::new(), Vec::new()];
    for _ in 0..60 {
        circles[0].push(500_016.0 + r.below(3200) as f64 / 100.0);
        circles[1].push(4_400_000.0 + r.below(3200) as f64 / 100.0);
        circles[2].push(0.5 + r.below(250) as f64 / 100.0);
    }
    let [x, y, radius] = &circles;
    let corner = |to: f64| {
        x.iter()
            .zip(radius)
            .map(|(x, r)| x + to * r)
            .collect::<Vec<_>>()
    };
    let side = |to: f64| {
        y.iter()
            .zip(radius)
            .map(|(y, r)| y + to * r)
            .collect::<Vec<_>>()
    };
    let discs = json!({"algoname": "reader", "xcenter": x, "ycenter": y, "radius": radius});
    let boxes = json!({"algoname": "reader", "xmin": corner(-1.0), "xmax": corner(1.0),
                       "ymin": side(-1.0), "ymax": side(1.0)});
    for reader in [discs, boxes] {
        for stage in [
            highest.clone(),
            pixel.clone(),
            voxel.clone(),
            ivf(3.0, 1.0, 40),
        ] {
            let of = |buffer: f64| {
                let mut catalog = files(&OCTREE, 0.0);
                catalog["buffer"] = json!(buffer);
                let done =
                    try_run_of(&catalog, &reader, std::slice::from_ref(&stage), HOW).unwrap();
                let mut chunks: Vec<Vec<Row>> = done
                    .points
                    .iter()
                    .map(|c| sorted(core(std::slice::from_ref(c))))
                    .collect();
                chunks.sort_unstable();
                chunks
            };
            let (own, more) = (of(0.0), of(9.0));
            assert!(own.len() > 40, "{}", own.len());
            let differ = own.iter().zip(&more).filter(|(a, b)| a != b).count();
            assert_eq!(
                differ,
                0,
                "of {}: {stage} {}",
                own.len(),
                reader.get("radius").is_some()
            );
        }
    }
}

/// D323: whole cells and voxels lie along the axes of the points that a matrix turned,
/// across those of the buffer, and their corners are farther away than their sides; a
/// distance around a point is as long as before. Chunks see all that one chunk sees.
#[test]
fn behind_a_turn_the_needs_of_cells_grow_and_those_of_distances_do_not() {
    let turn = |degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let matrix = json!([cos, -sin, 0, 0, sin, cos, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
        let turn = json!({"algoname": "load_matrix", "uid": "turn", "matrix": matrix});
        let turned = json!({"algoname": "transform_with", "connect": "turn"});
        vec![turn, turned]
    };
    let grid = json!({"algoname": "filter_grid", "res": 4});
    let pixel = sampled("sampling_pixel", 1);
    let voxel = sampled("sampling_voxel", 1);
    let ivf = json!({"algoname": "classify_with_ivf", "res_x": 3, "res_y": 4, "res_z": 2,
                     "n": 20});
    let poisson = sampled("sampling_poisson", 1);
    let first = sampled("sampling_poisson", 0);
    let half = 2f64.sqrt();
    for (stages, straight, turned) in [
        (vec![grid.clone()], 4.0, 4.0 * half),
        (vec![pixel.clone()], 4.0, 4.0 * half),
        (vec![voxel.clone()], 4.0, 4.0 * half),
        // The diagonal of two voxels.
        (vec![ivf.clone()], 8.0, 10.0),
        (vec![poisson.clone()], 20.0, 20.0),
        (vec![first], 4.0, 4.0),
        (vec![grid.clone(), poisson], 24.0, 20.0 + 4.0 * half),
    ] {
        for (degrees, expected) in [(0.0, straight), (90.0, straight), (45.0, turned)] {
            let mut all = turn(degrees);
            all.extend(stages.iter().cloned());
            let found = width_of(&files(&FILE, 16.0), &all);
            assert!((found - expected).abs() < 1e-9, "{stages:?}: {found}");
        }
    }
    for stages in [
        vec![grid],
        vec![pixel],
        vec![voxel.clone()],
        vec![ivf.clone()],
        vec![voxel, ivf],
    ] {
        for degrees in [45.0, 20.0] {
            let mut all = turn(degrees);
            all.extend(stages.iter().cloned());
            let of = |chunk| sorted(core(&run(&files(&FILE, chunk), &all, HOW).points));
            let one = of(ONE);
            for chunk in [7.0, 11.0, 16.0] {
                assert!(of(chunk) == one, "{stages:?}, {degrees} degrees: {chunk}");
            }
        }
    }
}

/// The buffer of a run (EN-15).
fn width_of(catalog: &Value, stages: &[Value]) -> f64 {
    let mut all = vec![catalog.clone(), json!({"algoname": "reader"})];
    all.extend(stages.iter().cloned());
    let text = json!({ "pipeline": all }).to_string();
    let read = pipeline::read(text.as_bytes()).unwrap().pipeline;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&read.catalog().files, &sources).unwrap();
    let plan = ReadPlan::new(&read, &catalog, &sources, ReadSettings::default(), &[]);
    plan.unwrap().chunks().buffer().width()
}

/// D272: the points that a `sampling_poisson` keeps in their order.
#[test]
fn a_choice_that_depends_on_the_chunks_is_a_warning() {
    let told = |catalog: &Value, stage: Value| run(catalog, &[stage], HOW).warnings;
    let poisson = |size| sampled("sampling_poisson", size);
    let (grid, tiles) = (files(&FILE, 16.0), files(&TILES, 0.0));
    for catalog in [&grid, &tiles] {
        let found = told(catalog, poisson(0));
        assert_eq!(found.len(), 1, "{found:?}");
        let start = "stage 3, 'sampling_poisson' takes the points in their order";
        assert!(found[0].starts_with(start), "{found:?}");
        assert!(found[0].contains("nearer than its distance"));
        assert_eq!(told(catalog, poisson(1)), [""; 0]);
        // The others keep what one chunk keeps (D345).
        for name in ["sampling_voxel", "sampling_pixel"] {
            assert_eq!(told(catalog, sampled(name, 0)), [""; 0]);
        }
    }
    assert_eq!(told(&files(&FILE, 0.0), poisson(0)), [""; 0]);
}

/// D345: files that hold the same points, or points with the same value, keep in chunks by
/// file the one that comes first in the catalog, as one chunk does, also behind a `sort`;
/// and the file of the points says which file that is.
#[test]
fn of_points_with_one_value_the_first_in_the_catalog_stays_in_chunks_by_file() {
    let by = |attribute: &str, method: &str| {
        json!({"algoname": "sampling_pixel", "res": 7, "method": method,
               "use_attribute": attribute})
    };
    let grid = json!({"algoname": "filter_grid", "res": 7, "operator": "min"});
    let sort = json!({"algoname": "sort"});
    let mut had_ties = 0;
    for names in [TILES, [TILES[1], TILES[0]]] {
        for stages in [
            vec![by("ReturnNumber", "min")],
            vec![by("Classification", "max")],
            vec![by("foo", "max")],
            vec![sort.clone(), by("ReturnNumber", "min")],
            vec![grid.clone()],
            vec![sampled("sampling_voxel", 0)],
            vec![sampled("sampling_pixel", 0), grid.clone()],
        ] {
            let of = |chunk| sorted(core(&run(&files(&names, chunk), &stages, HOW).points));
            let (one, by_file) = (of(ONE), of(0.0));
            assert!(!one.is_empty() && one == by_file, "{names:?} {stages:?}");
            let turned = files(&[names[1], names[0]], ONE);
            had_ties += usize::from(sorted(core(&run(&turned, &stages, HOW).points)) != one);
        }
    }
    assert!(had_ties >= 6, "{had_ties}");
}

/// `sort` without `spatial` lets a run stream and leaves the points as they are; with it
/// the cells are 50 m in the unit of the CRS (ST-20, FX-22).
#[test]
fn a_sort_has_cells_in_the_unit_of_the_crs() {
    let all = files(&TILES, ONE);
    let of = |stages: &[Value]| run(&all, stages, HOW);
    let as_read = of(&[]);
    let nothing = of(&[json!({"algoname": "sort", "spatial": false})]);
    assert_eq!(nothing.mode, Mode::Streaming);
    assert!(core(&nothing.points) == core(&as_read.points));
    let whole = of(&[json!({"algoname": "nothing", "loop": true})]);
    let mut orders = Vec::new();
    for (epsg, size) in [
        (None, 50.0),
        (Some(2222), 50.0 / 0.3048),
        (Some(4326), 0.00045),
    ] {
        let mut stages = vec![json!({"algoname": "sort"})];
        if let Some(epsg) = epsg {
            stages.insert(0, json!({"algoname": "set_crs", "epsg": epsg}));
        }
        // One behind it changes nothing.
        stages.push(json!({"algoname": "set_crs", "epsg": 4326}));
        let mut expected = whole.points[0].clone();
        sort(&mut expected, size);
        let found = core(&of(&stages).points);
        assert!(found == core(&[expected]), "{epsg:?}");
        orders.push(found);
    }
    assert!(orders[0] != orders[1] && orders[0] != orders[2] && orders[1] != orders[2]);
}

#[test]
fn what_a_stage_on_cells_cannot_do_is_told() {
    let all = files(&FILE, ONE);
    let class = json!({"algoname": "classify_with_ivf"});
    let gone = json!({"algoname": "remove_attributes", "names": ["Classification"]});
    let error = try_run(&all, &[gone, class], HOW).err().unwrap();
    assert!(error.contains("Classification"), "{error}");
    // The box of the file tells before the run (EN-10); that of a cell by X and Y.
    for name in [
        "sampling_voxel",
        "sampling_pixel",
        "filter_grid",
        "keep_latest",
        "classify_with_ivf",
    ] {
        let fine = json!({"algoname": name, "res": 1e-7});
        let error = try_run(&all, &[fine], HOW).err().unwrap();
        assert!(
            error.starts_with(&format!("stage 3, '{name}', on the points of "))
                && error.contains("dataset.las: the resolution 0.0000001 is too fine"),
            "{error}"
        );
    }
    let fine = json!({"algoname": "sampling_poisson", "distance": 1e-7});
    assert!(try_run(&all, &[fine], HOW).is_ok());
    // An attribute that is not there is 0 (DM-6): the first point of each cell stays.
    let of = |method, attribute| {
        json!({"algoname": "sampling_pixel", "res": 4, "method": method,
               "use_attribute": attribute, "shuffle_size": 0})
    };
    let done = run(&all, &[of("max", "foo")], HOW);
    assert!(
        done.warnings[0].contains("no attribute 'foo'"),
        "{:?}",
        done.warnings
    );
    let first = run(&all, &[of("random", "foo")], HOW);
    assert_eq!(first.warnings, [""; 0]);
    assert!(core(&done.points) == core(&first.points));
    // Aliases and absolute values, as in a metric.
    let by = |attribute| core(&run(&all, &[of("min", attribute)], HOW).points);
    assert!(by("i") == by("Intensity") && by("i") != by("Z"));
    assert!(by("|angle|") != by("angle"));
}

/// ST-40: acquisitions cannot be told apart within one file alone, nor by times that begin
/// again each week.
#[test]
fn what_the_last_acquisition_needs_is_told() {
    let latest = |more: Value| {
        let mut stage = json!({"algoname": "keep_latest", "res": 5});
        let more = more.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(more);
        stage
    };
    let mut alone = files(&TILES, 0.0);
    alone["independent_files"] = true.into();
    let error = try_run(&alone, &[latest(json!({}))], HOW).err().unwrap();
    assert!(
        error.contains("no file sees the points of another"),
        "{error}"
    );

    // The tiles with their times as those of a week: bit 0 of the global encoding.
    let dir = std::env::temp_dir().join(format!("lasrust_weeks_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut weeks = Vec::new();
    for (number, name) in TILES.iter().enumerate() {
        let mut bytes = std::fs::read(golden::path(&format!("tests/data/{name}"))).unwrap();
        bytes[6] &= !1;
        let file = dir.join(format!("{number}.las"));
        std::fs::write(&file, bytes).unwrap();
        weeks.push(file.to_str().unwrap().to_owned());
    }
    let of = |names: &[String], more: Value| {
        let catalog = json!({"algoname": "build_catalog", "files": names});
        run(&catalog, &[latest(more)], HOW).warnings
    };
    let told = of(&weeks, json!({}));
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("begin anew each week"), "{told:?}");
    // One file, another attribute, or times of the standard.
    assert_eq!(of(&weeks[..1], json!({})), [""; 0]);
    assert_eq!(of(&weeks, json!({"use_attribute": "Z"})), [""; 0]);
    assert_eq!(
        run(&files(&TILES, 0.0), &[latest(json!({}))], HOW).warnings,
        [""; 0]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// No point left, by a filter that no point matches: `filter_grid` deletes all of them,
/// the other stages none (FX-19).
#[test]
fn a_filter_that_no_point_matches() {
    let all = files(&FILE, 16.0);
    let none = json!(["Z < 0"]);
    for name in ["sampling_voxel", "sampling_pixel", "sampling_poisson"] {
        let mut stage = sampled(name, 0);
        stage["filter"] = none.clone();
        assert_eq!(core(&run(&all, &[stage], HOW).points).len(), 3002, "{name}");
    }
    let grid = json!({"algoname": "filter_grid", "res": 4, "filter": none});
    let after = json!({"algoname": "classify_with_ivf"});
    assert!(core(&run(&all, &[grid, after], HOW).points).is_empty());
}

/// FX-18 to FX-22: the points are those of the files that lasR wrote, in its order; of
/// its random order their number, for `sampling_poisson` nearly, and one in each voxel.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_points_are_those_of_lasr() {
    let mut problems = Vec::new();
    for id in CELLS {
        let case = Manifest::load().case(id);
        let done = engine::try_run(id, 4).unwrap_or_else(|e| panic!("{id}: {e}"));
        let [cloud] = &done.written[..] else {
            panic!("{id}: one chunk")
        };
        let mut core = cloud.clone();
        let buffer = Mask::from_fn(cloud.len(), |i| cloud.flags()[i] & BUFFERED != 0);
        mark_removed(&mut core, &buffer);
        compact(&mut core).unwrap();
        let cloud = &core;
        let mut files = case
            .files
            .iter()
            .filter_map(|file| file.strip_suffix(".json"));
        let file = files.find(|file| *file != "result").unwrap();
        if id == "sampling_voxel_random" {
            let golden = read(case.dir.join(file));
            let voxels = |cloud: &PointCloud| {
                let all = Coordinates::of(cloud);
                let voxels = (0..all.len()).map(|i| voxel(all.at(i), [5.0; 3]));
                let mut voxels: Vec<_> = voxels.collect();
                voxels.sort_unstable();
                voxels
            };
            let (mut found, lasr) = (voxels(cloud), voxels(&golden));
            assert!(found == lasr, "{id}: {} {}", found.len(), lasr.len());
            found.dedup();
            assert_eq!(found.len(), cloud.len(), "{id}: one in each voxel");
            continue;
        }
        if id == "sampling_poisson_random" {
            // FX-20: some tenths of a percent.
            let lasr = read(case.dir.join(file)).len() as f64;
            let off = cloud.len() as f64 / lasr - 1.0;
            assert!(off.abs() < 0.01, "{id}: {} {lasr}", cloud.len());
            continue;
        }
        assert!(case.deviations.is_empty(), "{id}");
        let points = &case.summary(file)["points"];
        assert_eq!(points["count"].as_u64(), Some(cloud.len() as u64), "{id}");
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
