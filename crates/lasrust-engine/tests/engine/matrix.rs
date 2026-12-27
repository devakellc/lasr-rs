//! `load_matrix` and `transform_with` a matrix (ST-14), and what may follow (D251).

use std::sync::Mutex;

use lasrust_core::PointCloud;
use lasrust_engine::engine::{Ended, Engine, Own, Points, StageChunk};
use lasrust_engine::pipeline::Operation;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Input, data, no_files, pool, run, tiles};

type Numbers = [f64; 16];

const IDENTITY: Numbers = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// A turn about z, and its inverse.
fn turns(angle: f64) -> [Numbers; 2] {
    [angle, -angle].map(|angle| {
        let (s, c) = angle.sin_cos();
        [c, -s, 0., 0., s, c, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]
    })
}

/// `load_matrix` of each and a `transform_with` it, without `check`, then these.
fn stages(matrices: &[Numbers], more: &[Value]) -> Value {
    let mut all = Vec::new();
    for (index, matrix) in matrices.iter().enumerate() {
        let uid = format!("m{index}");
        all.push(json!({"algoname": "load_matrix", "matrix": matrix, "check": false, "uid": uid}));
        all.push(json!({"algoname": "transform_with", "connect": uid}));
    }
    all.extend(more.iter().cloned());
    all.into()
}

/// Where a batch belongs: the place of its chunk, and the seed that it has in every run.
/// Batches come in any order.
type At = (usize, u64);

/// The points that a `filter` at the end gets, and the end.
fn seen(input: &Input) -> (Vec<(At, PointCloud)>, Ended) {
    let plan = input.plan();
    let clouds = Mutex::new(Vec::new());
    let keep = |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let mut clouds = clouds.lock().unwrap();
        clouds.push(((chunk.plan().place(), chunk.seed()), cloud.clone()));
        Ok(())
    };
    let engine = Engine::with(&plan, |setup| {
        let is_filter = matches!(setup.stage().operation(), Operation::DeletePoints);
        is_filter.then(|| Own::new(Points(keep)))
    });
    let (pool, files) = (pool(2), no_files());
    let ended = run(engine.unwrap(), &pool, &files, |_| {});
    let mut clouds = clouds.into_inner().unwrap();
    clouds.sort_by_key(|(at, _)| *at);
    (clouds, ended)
}

/// In both modes, with the points of buffers: the identity changes nothing (V297), and a
/// turn and its inverse give each point back within a step, in the chunk that had it.
#[test]
fn the_identity_and_a_turn_with_its_inverse() {
    for (loaded, mode) in [(false, Mode::Streaming), (true, Mode::Loaded)] {
        let end = [
            json!({"algoname": "filter"}),
            json!({"algoname": "summarise", "metrics": if loaded { vec!["count"] } else { vec![] }}),
        ];
        let of = |matrices: &[Numbers]| {
            let input = Input::new(&tiles(), &json!({"buffer": 5}), &stages(matrices, &end));
            assert_eq!(input.plan().mode(), mode);
            let (clouds, ended) = seen(&input);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let results = ended.results.iter().filter_map(|result| match result {
                StageResult::Matrix(rows) => Some(rows.as_flattened().to_vec()),
                _ => None,
            });
            assert!(results.eq(matrices.iter().map(|matrix| matrix.to_vec())));
            clouds
        };
        let before = of(&[]);
        assert!(before == of(&[IDENTITY]), "{mode:?}");
        let turns = turns(0.7);
        let turned = of(&turns[..1]);
        let back = of(&turns);
        assert_eq!((before.len(), turned.len()), (back.len(), before.len()));
        for ((place, a), (of, b)) in before.iter().zip(&back) {
            assert_eq!((place, a.flags()), (of, b.flags()));
            for (a, b) in [(a.x(), b.x()), (a.y(), b.y()), (a.z(), b.z())] {
                assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1));
            }
        }
        assert_ne!(before[0].1.x(), turned[0].1.x());
    }
}

/// A coordinate without a place in 32 bits is an error that says where the point went.
#[test]
fn a_point_that_is_moved_too_far_is_an_error() {
    // Moves x by 10⁹ for each metre of z, and the offset by nothing.
    let mut far = IDENTITY;
    far[2] = 1e9;
    let input = Input::new(&tiles(), &json!({}), &stages(&[far], &[]));
    let (_, ended) = seen(&input);
    let message = ended.message.unwrap();
    assert!(
        message.contains("'transform_with': the matrix moves a point to X"),
        "{message}"
    );
}

/// D251: which stages may follow, by the matrix and the number of chunks.
#[test]
fn what_may_follow_a_matrix() {
    let raster = json!({"algoname": "rasterize", "res": 10, "method": "max", "uid": "r"});
    let metrics = json!({"algoname": "summarise", "metrics": ["z_max"]});
    let mut stretched = IDENTITY;
    stretched[0] = 2.0;
    let turn = turns(0.7)[0];
    let one = [data("synthetic/edges/tiles/west.las")];
    let plan_of = |files: &[String], stages: Value| -> Result<(), String> {
        let input = Input::new(files, &json!({}), &stages);
        let settings = ReadSettings::default();
        let plan = ReadPlan::new(
            &input.pipeline,
            &input.catalog,
            &input.sources,
            settings,
            &[],
        );
        plan.map(drop).map_err(|error| error.to_string())
    };
    let of_raster = "stage 5, 'rasterize': stage 4, 'transform_with' moves the points, \
                     after which a stage that makes or reads a raster runs over one chunk \
                     alone, and this run has 2";
    // Stages of points, and a raster of the points before they are moved.
    for matrix in [turn, stretched] {
        assert_eq!(
            plan_of(&tiles(), stages(&[matrix], std::slice::from_ref(&metrics))),
            Ok(())
        );
        let found = plan_of(&tiles(), stages(&[matrix], std::slice::from_ref(&raster)));
        assert_eq!(found, Err(of_raster.into()));
        assert_eq!(
            plan_of(&one, stages(&[matrix], std::slice::from_ref(&raster))),
            Ok(())
        );
        let mut before = vec![raster.clone()];
        before.extend(stages(&[matrix], &[]).as_array().unwrap().iter().cloned());
        assert_eq!(plan_of(&tiles(), before.into()), Ok(()));
    }
}

/// D324: the area is that of the moved points: a scale changes it, a turn does not.
#[test]
fn the_area_goes_along_with_the_points() {
    let of = |matrices: &[Numbers], metrics: Value| {
        let summarise = json!({"algoname": "summarise", "metrics": metrics});
        let input = Input::new(&tiles(), &json!({}), &stages(matrices, &[summarise]));
        let ended = seen(&input).1;
        assert!(ended.error.is_none(), "{:?}", ended.message);
        match ended.results.into_iter().last() {
            Some(StageResult::Summary(summary)) => summary,
            other => panic!("{other:?}"),
        }
    };
    let mut scaled = IDENTITY;
    (scaled[0], scaled[5]) = (2.0, -3.0);
    for metrics in [json!([]), json!(["z_max"])] {
        let before = of(&[], metrics.clone());
        let turned = of(&turns(0.7)[..1], metrics.clone());
        assert_eq!(
            (before.area, turned.area, turned.density()),
            (before.area, before.area, before.density())
        );
        let larger = of(&[turns(0.7)[0], scaled], metrics);
        assert!(before.area > 0.0 && (larger.area - 6.0 * before.area).abs() < 1e-6);
        assert!((larger.density() * 6.0 - before.density()).abs() < 1e-12);
    }
}

/// D192, D324: the area of a chunk that failed is one of the moved points too.
#[test]
fn the_area_of_a_chunk_that_fails_is_moved_too() {
    let mut scaled = IDENTITY;
    (scaled[0], scaled[5]) = (2.0, 3.0);
    let of = |matrices: &[Numbers], fails: bool| {
        let end = [
            json!({"algoname": "filter"}),
            json!({"algoname": "summarise", "metrics": []}),
        ];
        let input = Input::new(&tiles(), &json!({}), &stages(matrices, &end));
        let plan = input.plan();
        let fail = |chunk: &StageChunk<'_>, _: &mut PointCloud| match chunk.plan().place() {
            0 if fails => Err(Error::Stage("it fails".into())),
            _ => Ok(()),
        };
        let engine = Engine::with(&plan, |setup| {
            let is_filter = matches!(setup.stage().operation(), Operation::DeletePoints);
            is_filter.then(|| Own::new(Points(fail)))
        });
        let (pool, files) = (pool(2), no_files());
        let ended = run(engine.unwrap(), &pool, &files, |s| s.keep_going = true);
        assert_eq!(ended.failed.len(), usize::from(fails));
        match ended.results.into_iter().last() {
            Some(StageResult::Summary(summary)) => summary.area,
            other => panic!("{other:?}"),
        }
    };
    let before = of(&[], false);
    assert_eq!(of(&[], true), before);
    for fails in [false, true] {
        assert!((of(&[scaled], fails) - 6.0 * before).abs() < 1e-6);
    }
}

/// EN-24: the cells of a raster behind a matrix are those over the moved points.
#[test]
fn the_cells_behind_a_matrix_count_where_they_are() {
    let one = [data("synthetic/edges/tiles/west.las")];
    let raster = json!([
        {"algoname": "rasterize", "uid": "r", "res": 1, "method": "max"},
        {"algoname": "transform_with", "connect": "r"}
    ]);
    let raster = raster.as_array().unwrap().as_slice();
    let memory = |matrices: &[Numbers], more: &[Value]| {
        let input = Input::new(&one, &json!({}), &stages(matrices, more));
        let plan = input.plan();
        let chunk = plan.chunks().get(0).unwrap();
        let memory = plan.units(&chunk).unwrap().estimate.memory as i64;
        (memory, plan.chunks().buffer().width())
    };
    // The bytes of the cells, and the buffer that is around the core region in them.
    let cells = |matrix: Numbers| {
        let (with, buffer) = memory(&[matrix], raster);
        (with - memory(&[matrix], &[]).0, buffer)
    };
    let mut scaled = IDENTITY;
    (scaled[0], scaled[5]) = (100.0, 100.0);
    // 100 by 100.01 m and the buffer, 4 bytes a cell and 1.5 for the marks of the lookup,
    // and up to a byte of rounding. The box around a square that is turned by 45 degrees
    // is twice as large.
    // The points take the same with each.
    let eighth = turns(std::f64::consts::FRAC_PI_4)[0];
    let sides = |buffer: f64| [100.0 + 2.0 * buffer, 100.01 + 2.0 * buffer];
    let (of_points, buffer) = cells(IDENTITY);
    assert!(buffer >= 1.0);
    let [w, h] = sides(buffer);
    let still = w * h;
    let scaled_area = |[w, h]: [f64; 2]| 10_000.0 * w * h;
    let turned_area = |[w, h]: [f64; 2]| (w + h) * (w + h) / 2.0;
    for (matrix, area) in [
        (scaled, &scaled_area as &dyn Fn([f64; 2]) -> f64),
        (eighth, &turned_area),
    ] {
        let (found, buffer) = cells(matrix);
        let (found, area) = ((found - of_points) as f64, area(sides(buffer)));
        assert!(
            (found - 5.5 * (area - still)).abs() <= 1.0,
            "{found} {area}"
        );
    }
}

/// Matrices that are both loaded before the first one moves the points: neither goes by
/// the coordinates of the points, unlike a raster (D310).
#[test]
fn matrices_that_are_loaded_first() {
    let load = |uid: &str, matrix: Numbers| json!({"algoname": "load_matrix", "matrix": matrix, "uid": uid});
    let by = |uid: &str| json!({"algoname": "transform_with", "connect": uid});
    let [there, back] = turns(0.7);
    let end = json!({"algoname": "filter"});
    let all = json!([load("a", there), load("b", back), by("a"), by("b"), end]);
    let (clouds, ended) = seen(&Input::new(&tiles(), &json!({}), &all));
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let (before, _) = seen(&Input::new(&tiles(), &json!({}), &json!([end])));
    assert_eq!(clouds.len(), before.len());
    for ((_, a), (_, b)) in clouds.iter().zip(&before) {
        assert!(a.x().iter().zip(b.x()).all(|(a, b)| (a - b).abs() <= 1));
    }
}

/// EN-10: an offset that a matrix moves out of all numbers is found by the plan, at the
/// stage that moves it.
#[test]
fn an_offset_that_is_moved_too_far_is_an_error_of_the_plan() {
    let mut far = IDENTITY;
    far[0] = 1e304;
    let files = [data("lasr/Example.las")];
    let input = Input::new(
        &files,
        &json!({}),
        &stages(&[far], &[json!({"algoname": "filter"})]),
    );
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(
        &input.pipeline,
        &input.catalog,
        &input.sources,
        settings,
        &[],
    );
    let error = plan.err().unwrap().to_string();
    assert!(error.starts_with("stage 4, 'transform_with': "), "{error}");
}
