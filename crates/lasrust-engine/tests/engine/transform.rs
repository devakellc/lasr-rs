//! `transform_with` a raster or a triangulation (ST-13): what is stored, against lasR and
//! a plain look at every cell (`tests/golden/transform_with`) or vertex, the same in chunks
//! as in one, and what is deleted, told and refused.

use std::collections::BTreeMap;
use std::sync::Mutex;

use lasrust_core::PointCloud;
use lasrust_core::flags::BUFFERED;
use lasrust_engine::engine::{Engine, Message, Own, Points, StageChunk};
use lasrust_engine::pipeline::Operation;
use serde_json::{Value, json};

use super::golden::{self, sha256};
use super::made::{Dir, Input, data, no_files, pool, run, tiles};
use super::rasters::{BESIDE, load, planned, tiff};

/// The points of the golden files.
const POINTS: &str = "heights/topography.laz";

fn golden_raster(name: &str) -> String {
    let path = golden::path(&format!("tests/golden/transform_with/{name}.tif"));
    let path = path.to_str().unwrap();
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// The stages that store in an attribute what `raster` gives, the attribute among them.
fn stages(raster: Value, operator: &str, attribute: &str, bilinear: bool) -> Vec<Value> {
    let mut stages = Vec::new();
    let mut stage = json!({"algoname": "transform_with", "connect": "r", "operator": operator,
        "bilinear": bilinear});
    if attribute != "Z" {
        let kind = if attribute == "HAG" { "int" } else { "double" };
        stages.push(
            json!({"algoname": "add_attribute", "name": attribute, "data_type": kind,
            "description": ""}),
        );
        stage["store_in_attribute"] = attribute.into();
    }
    stages.extend([raster, stage]);
    stages
}

/// What a run left: the own points of each chunk in their order, with their coordinates
/// and the attribute, as stored and as numbers, and what was told.
#[derive(Default)]
struct Left {
    points: Vec<([f64; 3], f64)>,
    stored: Vec<u8>,
    warnings: Vec<String>,
}

impl Left {
    /// The numbers of the attribute by the place of the points.
    fn by_place(&self) -> BTreeMap<[u64; 3], Vec<u64>> {
        let mut all = BTreeMap::<_, Vec<_>>::new();
        for (place, value) in &self.points {
            all.entry(place.map(f64::to_bits))
                .or_default()
                .push(value.to_bits());
        }
        all.values_mut().for_each(|values| values.sort_unstable());
        all
    }
}

/// Runs the stages with a stage at the end that looks at the points.
fn left(input: &Input, attribute: &str, threads: usize) -> Left {
    let (plan, left) = (input.plan(), Mutex::new(Left::default()));
    let look = |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        let of = |name: &str| {
            let mut values = vec![0.0; cloud.len()];
            let id = cloud.schema().find(name).unwrap();
            cloud.read_f64(id, 0, &mut values).unwrap();
            values
        };
        let [x, y, z, value] = ["X", "Y", "Z", attribute].map(of);
        let lasrust_core::AttributeId::Column(at) = cloud.schema().find(attribute).unwrap() else {
            panic!("{attribute}")
        };
        let mut left = left.lock().unwrap();
        for i in (0..cloud.len()).filter(|&i| cloud.flags()[i] & BUFFERED == 0) {
            left.points.push(([x[i], y[i], z[i]], value[i]));
            match cloud.columns()[at].values() {
                lasrust_core::Values::I32(v) => left.stored.extend(v[i].to_le_bytes()),
                lasrust_core::Values::F64(v) => left.stored.extend(v[i].to_le_bytes()),
                _ => panic!("{attribute}"),
            }
        }
        Ok(())
    };
    let engine = Engine::with(&plan, |setup| {
        let is_last = matches!(setup.stage().operation(), Operation::Nothing { .. });
        is_last.then(|| Own::new(Points(look)))
    });
    let (pool, files, told) = (pool(threads), no_files(), Mutex::new(Vec::new()));
    let tell = |message: Message<'_>| {
        if let Message::Warning(warning) = message {
            told.lock().unwrap().push(warning.to_owned());
        }
    };
    let engine = engine.unwrap();
    let ended = run(engine, &pool, &files, |settings| settings.tell = &tell);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let mut left = left.into_inner().unwrap();
    left.warnings = told.into_inner().unwrap();
    left
}

/// The stages over some files, with the arguments of the catalog.
fn over(files: &[String], catalog: &Value, mut stages: Vec<Value>) -> Input {
    stages.push(json!({"algoname": "nothing"}));
    Input::new(files, catalog, &stages.into())
}

/// Every run of the golden files: what is stored is what the plain look at every cell
/// gives, and so what lasR stores but for the places as near to one cell as to another.
#[test]
#[ignore = "slow without optimization"]
fn large_fixtures_every_value_is_that_of_a_plain_look() {
    assert_eq!(golden_runs(|_, _, _| true), 20);
}

/// Two of them.
#[test]
fn values_are_those_of_a_plain_look_and_of_lasr() {
    let some = |raster: &str, attribute: &str, bilinear| match raster {
        "holes" => attribute == "HAG" && bilinear,
        _ => attribute == "height" && !bilinear,
    };
    // `HAG` with two operators.
    assert_eq!(golden_runs(some), 3);
}

/// Holds the runs of the golden files with such a raster, attribute and `bilinear` against
/// them, and gives their number.
fn golden_runs(takes: impl Fn(&str, &str, bool) -> bool) -> usize {
    let path = golden::path("tests/golden/transform_with/stored.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let mut runs = 0;
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let line: Vec<&str> = line.split(' ').collect();
        let [
            raster,
            operator,
            attribute,
            bilinear,
            count,
            of_lasr,
            plain,
            differ,
        ] = line[..]
        else {
            panic!("{line:?}")
        };
        let bilinear = bilinear == "true";
        if !takes(raster, attribute, bilinear) {
            continue;
        }
        let raster = load(&golden_raster(raster), 1);
        let stages = stages(raster, operator, attribute, bilinear);
        let left = left(&over(&[data(POINTS)], &json!({}), stages), attribute, 2);
        assert_eq!(left.points.len().to_string(), count, "{line:?}");
        assert_eq!(left.warnings, [""; 0], "{line:?}");
        let digest = sha256::hex(&sha256::sha256(&left.stored));
        assert_eq!(digest, plain, "{line:?}");
        assert_eq!(digest == of_lasr, differ == "-");
        // Of 46,779 points.
        assert!(differ.split(',').count() <= 3, "{line:?}");
        runs += 1;
    }
    runs
}

/// Runs the stages over the files in one chunk, in two circles and with these arguments of
/// the catalog, with 1 and 8 threads, and holds that a point has the same value in all.
fn alike(files: &[String], stages: &[Value], attribute: &str, circles: Value, all: &[Value]) {
    let run = |catalog: &Value, threads| {
        let found = left(&over(files, catalog, stages.to_vec()), attribute, threads);
        assert_eq!(found.warnings, [""; 0]);
        found
    };
    // The buffer reaches the nearest cell of every point.
    let whole = run(&json!({"chunk": 1_000_000}), 1).by_place();
    for threads in [1, 8] {
        for catalog in all {
            let found = run(catalog, threads).by_place();
            assert!(found == whole, "{attribute} {threads} {catalog}");
        }
        let mut pipeline = vec![
            json!({"algoname": "build_catalog", "files": files, "buffer": 120}),
            circles.clone(),
        ];
        pipeline.extend(stages.to_vec());
        pipeline.push(json!({"algoname": "nothing"}));
        let input = Input::of(json!({ "pipeline": pipeline }).to_string().as_bytes());
        assert_eq!(input.plan().chunks().len(), 2);
        let found = left(&input, attribute, threads);
        assert_eq!(found.warnings, [""; 0]);
        let found = found.by_place();
        assert!(found.len() > 20 && found.len() < whole.len());
        for (place, values) in found {
            assert_eq!(whole[&place], values, "{attribute} {place:?}");
        }
    }
}

/// Chunks by files, by a grid and by circles give what one chunk gives.
#[test]
fn chunks_give_what_one_chunk_gives() {
    let folder = Dir::new();
    let path = folder.text("cells.tif");
    let value = |at: u32| match (at * 7919) % 13 {
        0 => f32::NAN,
        of => of as f32 + 0.1,
    };
    let cells: Vec<u8> = (0..256 * 256)
        .flat_map(|at| value(at).to_le_bytes())
        .collect();
    std::fs::write(
        &path,
        tiff(
            1,
            [3.0; 2],
            [901.0, 2401.0],
            1,
            std::slice::from_ref(&cells),
        ),
    )
    .unwrap();
    let circles = json!({"algoname": "reader", "xcenter": [1030, 1100],
        "ycenter": [2040, 2050], "radius": [25, 30]});
    for (bilinear, attribute) in [(true, "height"), (false, "HAG")] {
        let stages = stages(load(&path, 1), "+", attribute, bilinear);
        let all = [json!({}), json!({"chunk": 20})];
        alike(&tiles(), &stages, attribute, circles.clone(), &all);
    }
}

/// A raster that the run makes itself, of metrics, of triangles or of the cells of another,
/// gives the points the same in chunks as in one; those that its cells do not settle are told.
#[test]
fn a_raster_of_the_run_gives_the_same_in_chunks() {
    let metric = json!([{"algoname": "rasterize", "uid": "r", "res": 5, "method": ["min", "max"]}]);
    let mesh = json!([
        {"algoname": "triangulate", "uid": "t", "max_edge": 0, "use_attribute": "Z"},
        {"algoname": "rasterize", "uid": "r", "res": 5, "connect": "t"},
    ]);
    let of_metric = |filter: Value| {
        let first = json!({"algoname": "rasterize", "uid": "m", "res": 5, "method": "max"});
        json!([first, filter])
    };
    let mean = of_metric(json!({"algoname": "focal", "uid": "r", "connect": "m", "size": 12}));
    let surface = json!([{"algoname": "spikefree", "uid": "r", "res": 5}]);
    for (raster, bilinear) in [
        (&metric, true),
        (&metric, false),
        (&mesh, true),
        (&mean, true),
        (&surface, true),
    ] {
        let mut all = stages(json!({}), "-", "height", bilinear);
        all.splice(1..2, raster.as_array().unwrap().iter().cloned());
        let of = |catalog: Value, threads| {
            left(&over(&tiles(), &catalog, all.clone()), "height", threads)
        };
        let whole = of(json!({"chunk": 1_000_000}), 1);
        assert_eq!(whole.warnings, [""; 0]);
        let whole = whole.by_place();
        for (catalog, is_wide) in [
            (json!({"chunk": 50, "buffer": 200}), true),
            (json!({"buffer": 200}), true),
            (json!({"chunk": 50}), false),
        ] {
            let mut told = Vec::new();
            for threads in [1, 8] {
                let found = of(catalog.clone(), threads);
                let places = found.by_place();
                assert_eq!(places.len(), whole.len());
                let differ = places
                    .iter()
                    .filter(|(at, value)| whole[*at] != **value)
                    .count();
                let unsure = found.warnings.iter().find_map(|warning| {
                    let rest = warning.split("the value of ").nth(1)?;
                    rest.split(' ').next()?.parse().ok()
                });
                println!("{catalog} {bilinear}: {differ} differ, {unsure:?} not sure");
                assert!(differ <= unsure.unwrap_or(0_usize), "{:?}", found.warnings);
                assert!(
                    !is_wide || found.warnings.is_empty(),
                    "{:?}",
                    found.warnings
                );
                told.push((places, found.warnings));
            }
            assert!(told[0] == told[1], "{catalog}");
        }
    }
}

/// In circles the points have the same values too, and nothing is told: a chunk of a circle
/// knows of each cell whether it is whole, also where its buffer ends within the files.
#[test]
fn a_raster_of_the_run_in_circles() {
    let raster = json!({"algoname": "rasterize", "uid": "r", "res": 5, "method": "min"});
    let stages = stages(raster, "-", "height", true);
    let whole = left(
        &over(&tiles(), &json!({"chunk": 1_000_000}), stages.clone()),
        "height",
        1,
    );
    let whole = whole.by_place();
    // The one that the stages need by themselves ends within the files.
    for buffer in [0, 100] {
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": tiles(), "buffer": buffer}),
            json!({"algoname": "reader", "xcenter": [1030, 1100], "ycenter": [2040, 2050],
                "radius": [25, 30]}),
        ];
        all.extend(stages.clone());
        all.push(json!({"algoname": "nothing"}));
        let input = Input::of(json!({ "pipeline": all }).to_string().as_bytes());
        let found = left(&input, "height", 2);
        assert!(found.points.len() > 20);
        for (place, values) in found.by_place() {
            assert_eq!(whole[&place], values, "{place:?}");
        }
        assert_eq!(found.warnings, [""; 0], "{buffer}");
    }
}

/// The raster of a `pit_fill`, which leaves no cell of the small tiles: with the cells that
/// it reaches read around each chunk, the points have the same values as in one chunk.
#[test]
fn a_filled_raster_gives_the_same_in_chunks() {
    let mut all = stages(json!({}), "-", "height", true);
    let filled = json!([
        {"algoname": "rasterize", "uid": "m", "res": 5, "method": "max"},
        {"algoname": "pit_fill", "uid": "r", "connect": "m"},
    ]);
    all.splice(1..2, filled.as_array().unwrap().iter().cloned());
    let of = |catalog: Value, threads| {
        left(
            &over(&[data(POINTS)], &catalog, all.clone()),
            "height",
            threads,
        )
    };
    let whole = of(json!({"chunk": 1_000_000}), 2);
    assert_eq!(whole.warnings, [""; 0]);
    assert_eq!(whole.points.len(), 46_779);
    let found = of(json!({"chunk": 150}), 4);
    println!("{:?}", found.warnings);
    let (whole, found) = (whole.by_place(), found.by_place());
    assert_eq!(whole.len(), found.len());
    assert!(whole == found);
}

/// The same over many points and large holes.
#[test]
#[ignore = "slow without optimization"]
fn large_fixtures_in_chunks_give_what_one_chunk_gives() {
    let circles = json!({"algoname": "reader", "xcenter": [273_430, 273_500],
        "ycenter": [5_274_430, 5_274_520], "radius": [30, 25]});
    for (bilinear, attribute) in [(true, "HAG"), (false, "height")] {
        let stages = stages(load(&golden_raster("holes"), 1), "-", attribute, bilinear);
        let all = [json!({"chunk": 70, "buffer": 120})];
        alike(&[data(POINTS)], &stages, attribute, circles.clone(), &all);
    }
}

/// A point whose nearest cell can be beside what its chunk read is counted and told, and
/// no other point has another value than in one chunk.
#[test]
fn points_far_from_a_value_are_told_in_chunks() {
    let points = [data(POINTS)];
    let stages = stages(load(&golden_raster("holes"), 1), "=", "height", true);
    let whole = left(&over(&points, &json!({}), stages.clone()), "height", 2);
    assert_eq!(whole.warnings, [""; 0]);
    let whole: BTreeMap<_, _> = whole
        .points
        .iter()
        .map(|(place, value)| (place.map(f64::to_bits), *value))
        .collect();
    let mut before = None;
    for threads in [1, 8] {
        let chunks = json!({"chunk": 100});
        let found = left(&over(&points, &chunks, stages.clone()), "height", threads);
        assert_eq!(found.points.len(), 46_779);
        let differ = found
            .points
            .iter()
            .filter(|(place, value)| whole[&place.map(f64::to_bits)] != *value)
            .count();
        let [warning] = &found.warnings[..] else {
            panic!("{:?}", found.warnings)
        };
        let rest = warning
            .strip_prefix("stage 5, 'transform_with': the value of ")
            .unwrap_or_else(|| panic!("{warning}"));
        let unsure: usize = rest.split(' ').next().unwrap().parse().unwrap();
        assert!(rest.contains("is not sure"), "{warning}");
        assert!(
            rest.contains("; each chunk read the points up to 2.5 around it, and a `buffer` wider"),
            "{warning}"
        );
        assert!(
            differ > 0 && differ <= unsure && unsure < 30_000,
            "{differ} {unsure}"
        );
        // The same by any number of threads.
        let told = (found.by_place(), warning.clone());
        assert!(before.is_none_or(|before| before == told));
        before = Some(told);
    }
}

/// D287: without a value in the whole raster `-` and `+` delete the points, and say so,
/// and `=` leaves them as they are. An infinity is no value either, as in lasR.
#[test]
fn a_raster_without_values_deletes_the_points() {
    let folder = Dir::new();
    let path = folder.text("empty.tif");
    let write = |value: f32| {
        let cells = value.to_le_bytes().repeat(256 * 256);
        std::fs::write(
            &path,
            tiff(
                1,
                [3.0; 2],
                [901.0, 2401.0],
                1,
                std::slice::from_ref(&cells),
            ),
        )
        .unwrap();
    };
    write(f32::NAN);
    // With the whole raster in every chunk.
    let of = |operator, attribute, mut catalog: Value| {
        catalog["buffer"] = 1000.into();
        let stages = stages(load(&path, 1), operator, attribute, true);
        left(&over(&tiles(), &catalog, stages), attribute, 4)
    };
    let kept = of("=", "height", json!({}));
    assert_eq!(kept.warnings, [""; 0]);
    let count = kept.points.len();
    assert!(count > 100 && kept.points.iter().all(|(_, value)| *value == 0.0));
    for (operator, attribute) in [("-", "Z"), ("+", "Z"), ("-", "height")] {
        let gone = of(operator, attribute, json!({"chunk": 1_000_000}));
        assert!(gone.points.is_empty());
        let [warning] = &gone.warnings[..] else {
            panic!("{:?}", gone.warnings)
        };
        assert!(
            warning.contains(&format!("{count} points of chunk ")),
            "{warning}"
        );
        assert!(
            warning.contains("no cell with a value, are deleted"),
            "{warning}"
        );
    }
    let gone = of("-", "Z", json!({"chunk": 10}));
    // Those that a chunk has for its neighbours are not counted.
    let of_run = format!("'transform_with': {count} points of chunks ");
    assert!(gone.warnings[0].contains(&of_run), "{:?}", gone.warnings);
    assert!(
        gone.warnings[0].contains(" more, where there is no cell"),
        "{:?}",
        gone.warnings
    );
    write(f32::INFINITY);
    let gone = of("-", "Z", json!({}));
    assert!(gone.points.is_empty() && gone.warnings.len() == 1);
    assert!(
        gone.warnings[0].contains("no cell with a value"),
        "{:?}",
        gone.warnings
    );
    let kept = of("=", "height", json!({}));
    assert!(kept.points.len() == count && kept.points.iter().all(|(_, value)| *value == 0.0));
}

/// A cell with a value that no chunk read: every point is deleted, and each is counted once,
/// by its own chunk, as deleted and as not sure.
#[test]
fn points_whose_chunk_knows_no_value_are_told_once() {
    let folder = Dir::new();
    let path = folder.text("one.tif");
    let mut cells = f32::NAN.to_le_bytes().repeat(256 * 256);
    cells[..4].copy_from_slice(&5.0_f32.to_le_bytes());
    std::fs::write(
        &path,
        tiff(
            1,
            [3.0; 2],
            [901.0, 2401.0],
            1,
            std::slice::from_ref(&cells),
        ),
    )
    .unwrap();
    let of = |catalog: Value, operator| {
        let stages = stages(load(&path, 1), operator, "height", true);
        left(&over(&tiles(), &catalog, stages), "height", 4)
    };
    let whole = of(json!({"chunk": 1_000_000, "buffer": 1000}), "=");
    assert!(whole.points.iter().all(|(_, value)| *value == 5.0));
    assert_eq!(whole.warnings, [""; 0]);
    let count = whole.points.len();
    let gone = of(json!({"chunk": 50, "buffer": 20}), "-");
    assert!(gone.points.is_empty());
    let [deleted, unsure] = &gone.warnings[..] else {
        panic!("{:?}", gone.warnings)
    };
    let of_run = format!("'transform_with': {count} points of chunks ");
    assert!(deleted.contains(&of_run), "{deleted}");
    let of_run = format!("the value of {count} points is not sure");
    assert!(unsure.contains(&of_run), "{unsure}");
}

/// ST-13: a value that the scale of Z cannot hold is told, once, where the stage leaves the
/// point as it is; one that it holds stays without a word.
#[test]
fn a_value_that_the_new_scale_cannot_hold_is_told() {
    let folder = Dir::new();
    let path = folder.text("empty.tif");
    let cells = f32::NAN.to_le_bytes().repeat(256 * 256);
    std::fs::write(
        &path,
        tiff(
            1,
            [3.0; 2],
            [901.0, 2401.0],
            1,
            std::slice::from_ref(&cells),
        ),
    )
    .unwrap();
    let of = |held: f64, operator: &str| {
        let mut all = stages(load(&path, 1), operator, "HAG", true);
        all.insert(
            1,
            json!({"algoname": "edit_attribute", "attribute": "HAG", "value": held}),
        );
        let catalog = json!({"chunk": 50, "buffer": 1000});
        left(&over(&tiles(), &catalog, all), "HAG", 4)
    };
    for held in [0.0, 5.0, -70_001.0] {
        let kept = of(held, "=");
        assert_eq!(kept.warnings, [""; 0]);
        assert!(
            kept.points
                .iter()
                .all(|(_, value)| (value - held).abs() < 1e-6)
        );
    }
    let kept = of(2e9, "=");
    assert!(kept.points.iter().all(|(_, value)| *value < 1e9));
    let [warning] = &kept.warnings[..] else {
        panic!("{:?}", kept.warnings)
    };
    let expected = format!("the value that {} points without one", kept.points.len());
    assert!(warning.contains(&expected), "{warning}");
    // Those that are deleted have none to lose.
    let gone = of(2e9, "-");
    assert!(
        gone.points.is_empty() && gone.warnings.len() == 1,
        "{:?}",
        gone.warnings
    );
}

/// The operators, by hand.
#[test]
fn what_the_operators_do() {
    let folder = Dir::new();
    let path = folder.text("flat.tif");
    let cells = 2.5_f32.to_le_bytes().repeat(256 * 256);
    std::fs::write(
        &path,
        tiff(
            1,
            [3.0; 2],
            [901.0, 2401.0],
            1,
            std::slice::from_ref(&cells),
        ),
    )
    .unwrap();
    for (operator, of) in [("+", [1.0, 2.5]), ("-", [1.0, -2.5]), ("=", [0.0, 2.5])] {
        let stages = stages(load(&path, 1), operator, "height", true);
        let left = left(&over(&tiles(), &json!({}), stages), "height", 2);
        assert!(left.points.len() > 100);
        for ([_, _, z], value) in left.points {
            assert_eq!(value, of[0] * z + of[1], "{operator}");
        }
    }
}

/// A value beyond what the attribute can hold is the nearest that it can (ST-4).
#[test]
fn values_beyond_the_type_are_clamped() {
    let folder = Dir::new();
    let path = folder.text("far.tif");
    for (value, stored) in [(3e9_f32, i32::MIN), (-3e9, i32::MAX), (f32::MAX, i32::MIN)] {
        let cells = value.to_le_bytes().repeat(256 * 256);
        std::fs::write(
            &path,
            tiff(
                1,
                [3.0; 2],
                [901.0, 2401.0],
                1,
                std::slice::from_ref(&cells),
            ),
        )
        .unwrap();
        for attribute in ["Z", "HAG"] {
            let stages = stages(load(&path, 1), "-", attribute, false);
            let left = left(&over(&tiles(), &json!({}), stages), attribute, 2);
            assert!(!left.stored.is_empty());
            let all: Vec<_> = left.stored.as_chunks::<4>().0.to_vec();
            assert!(all.iter().all(|v| i32::from_le_bytes(*v) == stored));
        }
    }
}

/// D310: the raster of a file is that of the points where a matrix put them.
#[test]
fn points_that_a_matrix_moved_take_the_cells_where_they_are() {
    let folder = Dir::new();
    let path = folder.text("cells.tif");
    let cells: Vec<u8> = (0..256 * 256_u32)
        .flat_map(|at| ((at * 7919 % 1013) as f32).to_le_bytes())
        .collect();
    let values = |east: f64, matrix: bool| {
        std::fs::write(
            &path,
            tiff(
                1,
                [2.0; 2],
                [901.0 + east, 2401.0],
                1,
                std::slice::from_ref(&cells),
            ),
        )
        .unwrap();
        let mut all = stages(load(&path, 1), "=", "height", true);
        if matrix {
            let shift = [
                1., 0., 0., east, 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
            ];
            // Behind the raster, which is of the moved points all the same.
            let at = all.len() - 1;
            all.insert(at, json!({"algoname": "transform_with", "connect": "m"}));
            all.insert(
                at,
                json!({"algoname": "load_matrix", "matrix": shift, "uid": "m"}),
            );
        }
        // One chunk (D251).
        let left = left(&over(&tiles()[..1], &json!({}), all), "height", 3);
        assert_eq!(left.warnings, [""; 0]);
        let mut values: Vec<_> = left
            .points
            .iter()
            .map(|(_, value)| value.to_bits())
            .collect();
        values.sort_unstable();
        values
    };
    let there = values(0.0, false);
    assert!(there.len() > 100 && there.first() != there.last());
    assert!(values(64.0, true) == there);
}

/// D346: far beside the window of its chunk, which a header that declares too small a box
/// makes too small, a point has its own cell and those around it, and where these have no
/// data the nearest value that the chunk knows, which is told.
#[test]
fn points_far_beside_the_window_are_told_next_to_a_hole() {
    let folder = Dir::new();
    let mut bytes = std::fs::read(&tiles()[0]).unwrap();
    let number =
        |bytes: &[u8], at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    // The highest X and Y of the header, which lose three quarters of the box.
    let [ends_x, ends_y] = [179, 195].map(|at| {
        let (high, low) = (number(&bytes, at), number(&bytes, at + 8));
        let declared = low + (high - low) / 4.0;
        bytes[at..at + 8].copy_from_slice(&declared.to_le_bytes());
        [low, declared, high]
    });
    let points = folder.text("small.las");
    std::fs::write(&points, bytes).unwrap();
    let path = folder.text("cells.tif");
    let size = 0.5;
    let [west, north] = [ends_x[0].floor() - 1.0, ends_y[2].ceil() + 1.0];
    assert!(ends_x[2] - west < 256.0 * size && north - ends_y[0] < 256.0 * size);
    // A hole of 6 by 6 m in the corner that the box lacks, whose values differ from cell to
    // cell elsewhere.
    let hole = [ends_x[2] - 7.0, ends_y[2] - 7.0];
    let value = |at: u32| {
        let x = west + (f64::from(at % 256) + 0.5) * size;
        let y = north - (f64::from(at / 256) + 0.5) * size;
        let is_in = |place: f64, low: f64| (low..low + 6.0).contains(&place);
        if is_in(x, hole[0]) && is_in(y, hole[1]) {
            f32::NAN
        } else {
            at as f32
        }
    };
    let cells: Vec<u8> = (0..256 * 256)
        .flat_map(|at| value(at).to_le_bytes())
        .collect();
    std::fs::write(
        &path,
        tiff(1, [size; 2], [west, north], 1, std::slice::from_ref(&cells)),
    )
    .unwrap();
    let values = |catalog: Value, bilinear| {
        let stages = stages(load(&path, 1), "=", "height", bilinear);
        left(
            &over(std::slice::from_ref(&points), &catalog, stages),
            "height",
            2,
        )
    };
    for bilinear in [true, false] {
        // A buffer that brings the whole raster gives the values that are right.
        let whole = values(json!({"buffer": 500}), bilinear);
        assert_eq!(whole.warnings, [""; 0]);
        let part = values(json!({}), bilinear);
        let (mut beside, mut differ) = (0, 0);
        for ((place, found), (of_whole, right)) in part.points.iter().zip(&whole.points) {
            assert_eq!(place, of_whole);
            beside += usize::from(place[0] > ends_x[1] + 5.0 || place[1] > ends_y[1] + 5.0);
            // Only in the hole.
            let near = |at: f64, low: f64| (low - size..low + 6.0 + size).contains(&at);
            if found != right {
                assert!(
                    near(place[0], hole[0]) && near(place[1], hole[1]),
                    "{place:?}"
                );
                differ += 1;
            }
        }
        assert!(beside > 50 && differ > 0, "{beside} {differ}");
        let [warning] = &part.warnings[..] else {
            panic!("{:?}", part.warnings)
        };
        let rest = warning.split("the value of ").nth(1).unwrap();
        let unsure: usize = rest.split(' ').next().unwrap().parse().unwrap();
        assert!(
            differ <= unsure && unsure < part.points.len() / 4,
            "{warning}"
        );
    }
}

/// What cannot work is refused before a point is read, by its stage.
#[test]
fn what_cannot_be_stored_is_refused() {
    let points = [data(POINTS)];
    let raster = || load(&data(BESIDE), 1);
    let store = |operator: &str, name: &str| {
        json!({"algoname": "transform_with", "connect": "r", "operator": operator,
            "store_in_attribute": name})
    };
    for (name, expected) in [
        ("X", "X"),
        ("Y", "coordinate Y"),
        // Names are compared exactly, as in lasR.
        ("z", "no attribute 'z'"),
        ("nowhere", "nowhere"),
        ("Intensity", "Intensity"),
        ("Classification", "Classification"),
    ] {
        let error = planned(&points, json!([raster(), store("-", name)])).unwrap_err();
        assert!(error.starts_with("stage 4, 'transform_with'"), "{error}");
        assert!(error.contains(expected), "{error}");
    }
    assert_eq!(
        planned(&points, json!([raster(), store("=", "Z")])),
        Ok(vec![])
    );
}

/// A triangulation of the points that match, as the maker for [`stages`].
fn mesh(filter: &[&str], max_edge: f64) -> Value {
    json!({"algoname": "triangulate", "uid": "r", "max_edge": max_edge, "use_attribute": "Z",
        "filter": filter})
}

/// ST-13 for a triangulation: a point has the value of one chunk over everything, for any
/// chunks and threads, or it is counted as not sure; and all have it with a buffer that
/// brings all points.
#[test]
fn a_triangulation_gives_in_chunks_what_one_chunk_gives() {
    for (max_edge, attribute) in [(0.0, "height"), (8.0, "HAG"), (-4.0, "height")] {
        // Without `-` no point goes, so that those without a value can be compared too.
        let stages = stages(
            mesh(&["Classification == 2"], max_edge),
            "=",
            attribute,
            true,
        );
        let whole = over(&tiles(), &json!({"chunk": 1_000_000}), stages.clone());
        let mut whole = left(&whole, attribute, 1);
        // With a `max_edge` of 8 no triangle counts, which the run says (D455).
        let is_of_nothing = |w: &String| w.contains("there is no triangle in the whole run");
        assert_eq!(whole.warnings.iter().any(is_of_nothing), max_edge == 8.0);
        whole.warnings.retain(|w| !is_of_nothing(w));
        assert_eq!(whole.warnings, [""; 0]);
        let right: BTreeMap<_, _> = (whole.points.iter())
            .map(|(place, value)| (place.map(f64::to_bits), *value))
            .collect();
        assert!(right.len() > 100);
        let mut told = 0;
        for catalog in [
            json!({}),
            json!({"chunk": 20}),
            json!({"chunk": 30, "buffer": 45}),
            json!({"buffer": 1000}),
        ] {
            let [mut one, more] = [1, 8].map(|threads| {
                left(
                    &over(&tiles(), &catalog, stages.clone()),
                    attribute,
                    threads,
                )
            });
            assert_eq!(one.warnings, more.warnings);
            one.warnings.retain(|w| !is_of_nothing(w));
            assert!(one.by_place() == more.by_place(), "{catalog}");
            assert_eq!(one.points.len(), whole.points.len());
            let differ = (one.points.iter())
                .filter(|(place, value)| right[&place.map(f64::to_bits)] != *value)
                .count();
            let unsure = one.warnings.first().map_or(0, |warning| {
                let words =
                    "points that their chunks did not read could change it; each chunk read ";
                assert!(warning.contains(words), "{warning}");
                let count = warning.split("the value of ").nth(1).unwrap();
                count.split(' ').next().unwrap().parse().unwrap()
            });
            assert!(
                one.warnings.len() < 2 && differ <= unsure,
                "{differ} {unsure}"
            );
            if catalog["buffer"] == 1000 {
                assert_eq!(unsure, 0);
            }
            told += usize::from(unsure > 0);
        }
        // Where no triangle counts in the whole run every point is sure to have none.
        assert_eq!(told > 0, max_edge != 8.0);
    }
}

/// V336: without any point to triangulate `-` and `+` delete the points and say so, and `=`
/// leaves them; one or those on a line are enough for a value.
#[test]
fn a_chunk_with_few_points_to_triangulate() {
    let of = |filter: &[&str], operator, attribute| {
        let stages = stages(mesh(filter, 0.0), operator, attribute, true);
        let window = [data("synthetic/edges/window.las")];
        left(&over(&window, &json!({}), stages), attribute, 3)
    };
    let nothing = &["Classification == 77"][..];
    let all = of(nothing, "=", "height");
    assert!(all.points.len() == 240 && all.points.iter().all(|(_, value)| *value == 0.0));
    // That the run had no triangle is told once (D455).
    let [told] = &all.warnings[..] else {
        panic!("{:?}", all.warnings)
    };
    assert!(told.contains("there is no triangle in the whole run"));
    for operator in ["-", "+"] {
        let gone = of(nothing, operator, "Z");
        assert!(gone.points.is_empty());
        let [warning] = &gone.warnings[..] else {
            panic!("{:?}", gone.warnings)
        };
        let words = "240 points of chunk window, where there is no point to triangulate, are \
                     deleted";
        assert!(warning.ends_with(words), "{warning}");
    }
    // The points on the lowest line, and of these the first.
    let line = |(place, _): &&([f64; 3], f64)| place[1] < 2001.0;
    let ground: Vec<[f64; 3]> = all.points.iter().filter(line).map(|p| p.0).collect();
    assert_eq!(ground.len(), 30);
    for (filter, count) in [(&["Y < 2001"][..], 30), (&["X < 1001", "Y < 2001"], 1)] {
        let found = of(filter, "=", "height");
        assert_eq!((found.points.len(), found.warnings.len()), (240, 0));
        for ([x, y, _], value) in &found.points {
            let matches = |p: &&[f64; 3]| count == 30 || p[0] < 1001.0;
            let away = |p: &[f64; 3]| (p[0] - x).hypot(p[1] - y);
            let nearest = ground
                .iter()
                .filter(matches)
                .min_by(|a, b| (away(a).total_cmp(&away(b))).then(a[0].total_cmp(&b[0])));
            assert_eq!(*value, nearest.unwrap()[2], "{x} {y}");
        }
    }
}

/// A point in a hole that `max_edge` leaves has no value and goes, one outside the
/// triangles stays.
#[test]
fn points_in_holes_go() {
    let of = |max_edge| {
        let stages = stages(mesh(&["Classification == 2"], max_edge), "-", "Z", true);
        left(
            &over(&tiles(), &json!({"chunk": 1_000_000}), stages),
            "Z",
            2,
        )
    };
    let (all, some) = (of(0.0), of(8.0));
    assert_eq!(all.warnings, [""; 0]);
    let gone = all.points.len() - some.points.len();
    assert!(gone > 0 && !some.points.is_empty());
    let expected = format!(
        "{gone} point{} without a value",
        if gone == 1 { "" } else { "s" }
    );
    assert!(
        some.warnings.len() == 1 && some.warnings[0].contains(&expected),
        "{:?}",
        some.warnings
    );
}
