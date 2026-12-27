//! `triangulate` (ST-11) in a run, with a taker of the test in the place of
//! `transform_with`.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use lasrust_core::PointCloud;
use lasrust_engine::engine::{Ended, Engine, Execute, Own, StageChunk, StageRun, Triangulation};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::ConnectKey;
use lasrust_engine::plan;
use lasrust_engine::reads::Mode;
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Dir, Input, no_files, pool, run, tiles};

type Look<'t> = &'t (dyn Fn(&StageChunk<'_>, &Triangulation, &PointCloud) + Sync);

/// Looks at the triangulation of each chunk, and at its points.
struct Taker<'t>(Look<'t>);

impl Execute for Taker<'_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<(), Error> {
        (self.0)(chunk, chunk.connected(ConnectKey::Connect)?, points);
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
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// Runs these stages over both tiles; the last stage is the taker.
fn ran(catalog: &Value, stages: &Value, threads: usize, look: Look<'_>) -> Ended {
    ran_over(&tiles(), catalog, stages, threads, look)
}

fn ran_over(
    files: &[String],
    catalog: &Value,
    stages: &Value,
    threads: usize,
    look: Look<'_>,
) -> Ended {
    let input = Input::new(files, catalog, stages);
    let plan = input.plan();
    assert_eq!(plan.mode(), Mode::Loaded);
    let last = stages.as_array().unwrap().len();
    let engine = Engine::with(&plan, |setup| {
        (setup.index() == last).then(|| Own::new(Taker(look)))
    });
    let (pool, files) = (pool(threads), no_files());
    run(engine.unwrap(), &pool, &files, |_| {})
}

fn stages(more: &Value) -> Value {
    let mut made = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
        "uid": "t"});
    let more = more.as_object().unwrap().clone();
    made.as_object_mut().unwrap().extend(more);
    json!([made, {"algoname": "transform_with", "connect": "t"}])
}

/// Every place of a lattice over both tiles, with what the run says of it: value, sure.
type Said = Vec<([i32; 2], Option<f64>, bool)>;

fn said(catalog: &Value, more: &Value, threads: usize) -> Said {
    said_behind([0; 2], catalog, &stages(more), threads)
}

/// The same of stages that move the points by so much before they are triangulated.
fn said_behind(by: [i32; 2], catalog: &Value, stages: &Value, threads: usize) -> Said {
    let all = Mutex::new(Vec::new());
    let look = |chunk: &StageChunk<'_>, made: &Triangulation, _: &PointCloud| {
        let mut lookup = made.lookup();
        let core = chunk.plan().frame();
        for x in core.xmin().ceil() as i32..=core.xmax() as i32 {
            for y in core.ymin().ceil() as i32..=core.ymax() as i32 {
                let found = lookup.find(f64::from(x + by[0]), f64::from(y + by[1]));
                all.lock()
                    .unwrap()
                    .push(([x, y], found.value, found.is_sure));
            }
        }
    };
    let ended = ran(catalog, stages, threads, &look);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let mut all = all.into_inner().unwrap();
    all.sort_by(|a, b| a.partial_cmp(b).unwrap());
    all
}

/// In chunks, each sure place is as in one chunk over everything, which is sure
/// everywhere, whatever the number of threads.
#[test]
fn sure_places_are_those_of_one_chunk() {
    // Of one chunk.
    let whole = said(&json!({"chunk": 1e6}), &json!({}), 1);
    assert!(whole.iter().all(|place| place.2));
    let value = |at: [i32; 2]| whole.iter().find(|place| place.0 == at).unwrap().1;
    assert!(whole.iter().any(|place| place.1.is_some()));
    let mut unsure = Vec::new();
    for buffer in [1, 5, 20, 1000] {
        let catalog = json!({ "buffer": buffer });
        let of_chunks = said(&catalog, &json!({}), 1);
        assert_eq!(of_chunks, said(&catalog, &json!({}), 4));
        for (at, found, is_sure) in &of_chunks {
            assert!(!is_sure || *found == value(*at), "{buffer}: {at:?}");
        }
        unsure.push(of_chunks.iter().filter(|place| !place.2).count());
    }
    assert!(unsure[0] > 0 && unsure[3] == 0, "{unsure:?}");
    assert!(unsure.is_sorted_by(|a, b| a >= b), "{unsure:?}");
}

/// Behind matrices a chunk is as sure of the places that they moved, and with
/// `independent_files`, where each file is a run, of every place without any buffer.
#[test]
fn chunks_know_what_the_run_says_of_them() {
    let catalog = json!({"buffer": 5});
    let here = said(&catalog, &json!({}), 2);
    assert!(here.iter().any(|place| place.2) && here.iter().any(|place| !place.2));
    let matrix = |x: i32, y: i32, uid: &str| {
        let numbers = [1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, 0, 0, 0, 0, 1];
        json!({"algoname": "load_matrix", "matrix": numbers, "uid": uid})
    };
    let mut moved = vec![
        matrix(3000, 100, "a"),
        matrix(-1000, 50, "b"),
        json!({"algoname": "transform_with", "connect": "a"}),
        json!({"algoname": "transform_with", "connect": "b"}),
    ];
    moved.extend(stages(&json!({})).as_array().unwrap().iter().cloned());
    let there = said_behind([2000, 150], &catalog, &json!(moved), 2);
    assert_eq!(here.len(), there.len());
    let mut other = 0;
    for ((at, value, is_sure), (_, other_value, other_is_sure)) in here.iter().zip(&there) {
        assert_eq!(value.is_some(), other_value.is_some(), "{at:?}");
        // The matrices leave more room for the rounding, never less.
        assert!(!other_is_sure || *is_sure, "{at:?}");
        other += usize::from(is_sure != other_is_sure);
    }
    assert!(other * 50 < here.len(), "{other} of {}", here.len());

    let alone = json!({"independent_files": true});
    assert!(said(&alone, &json!({}), 2).iter().all(|place| place.2));
}

/// The filter of the stage chooses the points, and each vertex is one of them. A filter
/// that none passes gives a triangulation that is empty, as the engine wants of every
/// chunk.
#[test]
fn the_points_are_those_of_the_filter() {
    let vertices = |more: Value| {
        let count = AtomicUsize::new(0);
        let look = |_: &StageChunk<'_>, made: &Triangulation, _: &PointCloud| {
            assert_eq!(made.is_empty(), made.vertices().len() == 0);
            assert!(!made.is_empty() || !made.has_triangles());
            count.fetch_add(made.vertices().len(), SeqCst);
        };
        let ended = ran(&json!({"chunk": 1e6}), &stages(&more), 2, &look);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        count.into_inner()
    };
    let all = vertices(json!({}));
    let ground = vertices(json!({"filter": ["Classification == 2"]}));
    let others = vertices(json!({"filter": ["Classification != 2"]}));
    assert!(ground > 0 && others > 0 && ground < all && others < all);
    assert_eq!(vertices(json!({"filter": ["Classification == 77"]})), 0);
}

/// Points that a stage before it deleted are not in it; those that one after it deletes
/// still are.
#[test]
fn deleted_points_do_not_count() {
    let count = |stages: Value| {
        let count = AtomicUsize::new(0);
        let look = |_: &StageChunk<'_>, made: &Triangulation, _: &PointCloud| {
            count.fetch_add(made.vertices().len(), SeqCst);
        };
        let ended = ran(&json!({"chunk": 1e6}), &stages, 2, &look);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        count.into_inner()
    };
    let both = stages(&json!({}));
    let [made, taken] = [0, 1].map(|k| both[k].clone());
    let delete = json!({"algoname": "filter", "filter": ["Classification == 2"]});
    let all = count(both);
    let before = count(json!([delete, made, taken]));
    let after = count(json!([made, delete, taken]));
    assert!(before < all && after == all, "{before} {after} {all}");
}

/// A stage that makes nothing, as no stage takes it, does not end the run.
#[test]
fn one_that_no_stage_takes_is_no_error() {
    let stages = json!([
        {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z"},
        {"algoname": "summarise"},
    ]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let (pool, files) = (pool(2), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &pool, &files, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
}

/// D336: two files with the same points, but for an intensity of 500 in one. The chunk of
/// each reads its own file first and the other for its buffer, so that every place comes
/// in both orders, and both have the larger value there.
#[test]
fn chunks_that_share_places_agree_on_their_values() {
    let dir = Dir::new();
    let tile = tiles().remove(0);
    let copy = dir.text("copy.las");
    let stages_of_copy = json!([
        {"algoname": "edit_attribute", "attribute": "Intensity", "value": 500},
        {"algoname": "write_las", "output": copy},
    ]);
    let input = Input::new(std::slice::from_ref(&tile), &json!({}), &stages_of_copy);
    let plan = input.plan();
    let files = OutputFiles::new(false, None).unwrap();
    let pool = pool(2);
    let ended = run(Engine::new(&plan).unwrap(), &pool, &files, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let found = Mutex::new(Vec::new());
    let look = |_: &StageChunk<'_>, made: &Triangulation, points: &PointCloud| {
        let mut all: Vec<_> = made.vertices().collect();
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        found.lock().unwrap().push((points.len(), all));
    };
    let stages = stages(&json!({"use_attribute": "Intensity"}));
    let ended = ran_over(&[tile, copy], &json!({"buffer": 5}), &stages, 1, &look);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let found = found.into_inner().unwrap();
    let [(points, one), (_, other)] = &found[..] else {
        panic!("{} chunks", found.len())
    };
    assert!(*points >= 2 * one.len() && one.len() > 50, "{points}");
    assert_eq!(one, other);
    assert!(one.iter().all(|vertex| vertex[2] >= 500.0));
}
