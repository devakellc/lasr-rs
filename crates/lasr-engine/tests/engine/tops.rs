//! `local_maximum` (ST-31) in a run, with a taker of the test in the place of
//! `region_growing`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use lasr_core::PointCloud;
use lasr_engine::engine::{Engine, Execute, Own, StageChunk, StageRun};
use lasr_engine::pipeline::ConnectKey;
use lasr_engine::plan;
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use lasr_engine::trees::{Tree, Trees};
use serde_json::{Value, json};

use super::made::{Dir, Input, no_files, pool, run};

/// What the run gives of each chunk: its place, its trees, and its points where the taker
/// is.
type Look<'t> = &'t (dyn Fn(usize, &Trees, Option<&PointCloud>) + Sync);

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
        let trees = chunk.connected(ConnectKey::Connect2)?;
        (self.0)(chunk.plan().place(), trees, Some(points));
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        let trees = chunk.connected(ConnectKey::Connect2)?;
        (self.0)(chunk.plan().place(), trees, None);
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

/// Runs these stages, of which the first has the `uid` `r` and makes a raster and the last
/// makes the trees, and gives the trees of each chunk by its place.
fn ran(
    files: &[String],
    catalog: &Value,
    stages: &[Value],
    threads: usize,
    look: Look<'_>,
) -> BTreeMap<usize, Trees> {
    let mut stages = stages.to_vec();
    stages.last_mut().unwrap()["uid"] = "t".into();
    let last = stages.len() + 1;
    // It asks for next to no buffer of its own.
    stages.push(
        json!({"algoname": "region_growing", "connect1": "r", "connect2": "t",
        "max_cr": 1e-6}),
    );
    let input = Input::new(files, catalog, &json!(stages));
    let plan = input.plan();
    let all = Mutex::new(BTreeMap::new());
    let look = |place, trees: &Trees, points: Option<&PointCloud>| {
        look(place, trees, points);
        if points.is_none() {
            let before = all.lock().unwrap().insert(place, trees.clone());
            assert!(before.is_none());
        }
    };
    let engine = Engine::with(&plan, |setup| {
        (setup.index() == last).then(|| Own::new(Taker(&look)))
    });
    let (pool, files) = (pool(threads), no_files());
    let ended = run(engine.unwrap(), &pool, &files, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    all.into_inner().unwrap()
}

fn trees(files: &[String], catalog: &Value, stages: &[Value], threads: usize) -> Vec<Trees> {
    let all = ran(files, catalog, stages, threads, &|_, _, _| {});
    all.into_values().collect()
}

fn raster(more: &Value) -> Value {
    with(
        json!({"algoname": "rasterize", "res": 1, "method": "max", "uid": "r"}),
        more,
    )
}

fn tops(more: &Value) -> Value {
    with(json!({"algoname": "local_maximum", "ws": 5}), more)
}

fn with(mut stage: Value, more: &Value) -> Value {
    let more = more.as_object().unwrap().clone();
    stage.as_object_mut().unwrap().extend(more);
    stage
}

/// The trees that the chunks own, by their places, and that no two own one.
fn owned(all: &[Trees]) -> Vec<Tree> {
    let owned = all
        .iter()
        .flat_map(|trees| trees.owned().map(|(_, tree)| *tree));
    let mut owned: Vec<Tree> = owned.collect();
    owned.sort_by_key(|tree| tree.key);
    let twice = owned.windows(2).find(|two| two[0].key == two[1].key);
    assert!(twice.is_none(), "{twice:?}");
    owned
}

/// A LAS 1.2 file with points in format 1 at random over 150 by 130 m, many of them on
/// whole metres and at the height of others. Their numbers from 0 are in the last bytes of
/// their GPS times.
fn wood(count: usize, scale: f64) -> Vec<u8> {
    let mut state = 11_u64;
    let mut next = |below: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((state >> 33) % below) as i32
    };
    let points: Vec<[i32; 5]> = (0..count)
        .map(|_| {
            let step = if next(2) == 0 { 100 } else { 1 };
            let place = [next(15_000), next(13_000)].map(|v| v / step * step);
            [place[0], place[1], 25 * next(80), next(200), next(3)]
        })
        .collect();
    let mut bytes = vec![0; 227];
    bytes[..4].copy_from_slice(b"LASF");
    bytes[24..26].copy_from_slice(&[1, 2]);
    bytes[94..96].copy_from_slice(&227_u16.to_le_bytes());
    bytes[96..100].copy_from_slice(&227_u32.to_le_bytes());
    bytes[104] = 1;
    bytes[105..107].copy_from_slice(&28_u16.to_le_bytes());
    bytes[107..111].copy_from_slice(&(count as u32).to_le_bytes());
    for axis in 0..3 {
        let values = || points.iter().map(|p| f64::from(p[axis]) * scale);
        let of = [
            (131 + 8 * axis, scale),
            (155 + 8 * axis, 0.0),
            (179 + 16 * axis, values().fold(f64::NEG_INFINITY, f64::max)),
            (187 + 16 * axis, values().fold(f64::INFINITY, f64::min)),
        ];
        for (at, value) in of {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    for (number, [x, y, z, intensity, class]) in points.into_iter().enumerate() {
        [x, y, z].iter().for_each(|v| bytes.extend(v.to_le_bytes()));
        bytes.extend((intensity as u16).to_le_bytes());
        bytes.extend([0b1001, class as u8, 0, 0, 0, 0]);
        bytes.extend((number as f64).to_le_bytes());
    }
    bytes
}

/// A file of these points.
fn file(points: &[u8]) -> (Dir, [String; 1]) {
    let dir = Dir::new();
    std::fs::write(dir.0.join("a.las"), points).unwrap();
    let files = [dir.text("a.las")];
    (dir, files)
}

/// The trees of chunks that see all that they need are those of one chunk, each once, in
/// whatever chunks and on however many threads. Gives how many there are.
fn as_in_one_chunk(files: &[String], stages: &[Value]) -> usize {
    let one = trees(files, &json!({}), stages, 4);
    assert_eq!(one.len(), 1);
    assert!(one[0].all().iter().all(|tree| tree.is_owned), "{stages:?}");
    let expected = owned(&one);
    for (chunk, buffer, threads) in [(37, 0, 1), (50, 0, 8), (100, 13, 2)] {
        let catalog = json!({"chunk": chunk, "buffer": buffer});
        let all = trees(files, &catalog, stages, threads);
        assert!(all.len() > 1);
        let found = owned(&all);
        let place = |tree: &Tree| (tree.place, tree.height);
        assert_eq!(found.len(), expected.len(), "{chunk} {stages:?}");
        for (found, expected) in found.iter().zip(&expected) {
            assert_eq!(place(found), place(expected), "{chunk} {stages:?}");
        }
        // In the order of one chunk, which says which of two equal seeds has a crown.
        let place = |key| one[0].all().iter().position(|tree| tree.key == key);
        for trees in &all {
            let places = trees.all().iter().filter_map(|tree| place(tree.key));
            assert!(places.is_sorted(), "{chunk} {stages:?}");
        }
        // What a chunk sees of its neighbours are their trees, but at the very edge of
        // what it reads.
        let is_known = |tree: &&Tree| {
            let found = expected.binary_search_by_key(&tree.key, |tree| tree.key);
            found.is_ok_and(|at| expected[at].place == tree.place)
        };
        let seen = all.iter().flat_map(Trees::all).filter(|t| !t.is_owned);
        let (known, all) = (seen.clone().filter(is_known).count(), seen.count());
        assert!(known > 0 && known * 3 > all, "{known} of {all}");
    }
    expected.len()
}

#[test]
fn tops_of_points_are_those_of_one_chunk() {
    let (_dir, files) = file(&wood(12_000, 0.01));
    let table = json!({"ws": 0, "ws_lut": [2, 3, 6], "ws_lut_min": 5, "ws_lut_step": 7.5});
    let mut counts = Vec::new();
    for more in [
        json!({}),
        json!({"filter": "Intensity > 60", "min_height": 10}),
        json!({"use_attribute": "Intensity"}),
        table,
    ] {
        counts.push(as_in_one_chunk(&files, &[raster(&json!({})), tops(&more)]));
    }
    println!("{counts:?}");
    assert!(counts.iter().all(|count| *count > 300), "{counts:?}");
}

#[test]
fn tops_of_a_raster_are_those_of_one_chunk() {
    let (_dir, files) = file(&wood(12_000, 0.01));
    let connected = tops(&json!({"connect": "r"}));
    for more in [
        json!({}),
        json!({"method": "z_mean", "res": 1.7}),
        json!({"method": "z_max", "res": 2, "window": 7}),
    ] {
        let count = as_in_one_chunk(&files, &[raster(&more), connected.clone()]);
        println!("{count} {more}");
        assert!(count > 100, "{count} {more}");
    }
}

/// The cells of a file, and those of a triangulation.
#[test]
fn tops_of_other_rasters_are_those_of_one_chunk() {
    let (dir, files) = file(&wood(12_000, 0.01));
    let written = raster(&json!({"output": dir.text("a.tif"), "res": 1.5}));
    let input = Input::new(&files, &json!({}), &json!([written]));
    let plan = input.plan();
    let (threads, to) = (pool(2), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let connected = tops(&json!({"connect": "r"}));
    let load = json!({"algoname": "load_raster", "file": dir.text("a.tif"), "uid": "r"});
    let count = as_in_one_chunk(&files, &[load, connected.clone()]);
    // Those of the raster itself.
    let raster = raster(&json!({"res": 1.5}));
    assert_eq!(count, as_in_one_chunk(&files, &[raster, connected.clone()]));

    let (_dir, files) = file(&wood(2000, 0.01));
    let triangles = json!({"algoname": "triangulate", "max_edge": 12, "use_attribute": "Z",
        "uid": "d"});
    let cells = json!({"algoname": "rasterize", "connect": "d", "res": 1, "uid": "r"});
    let count = as_in_one_chunk(&files, &[triangles, cells, connected]);
    assert!(count > 100, "{count}");
}
