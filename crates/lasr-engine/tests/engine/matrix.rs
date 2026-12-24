//! `load_matrix` and `transform_with` a matrix (ST-14), and what may follow (D251).

use std::sync::Mutex;

use lasr_core::PointCloud;
use lasr_engine::engine::{Ended, Engine, Own, Points, StageChunk};
use lasr_engine::pipeline::Operation;
use lasr_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasr_engine::result::StageResult;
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
    let of_raster = "stage 5, 'rasterize': stage 4, 'transform_with' moves the points by a \
                     matrix, after which a stage that makes or reads a raster runs over one chunk \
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
