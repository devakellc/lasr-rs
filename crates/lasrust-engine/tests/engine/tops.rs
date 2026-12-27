//! `local_maximum` (ST-31) in a run, with a taker of the test in the place of
//! `region_growing`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use lasrust_core::PointCloud;
use lasrust_engine::engine::{Engine, Execute, Needs, Own, StageChunk, StageRun};
use lasrust_engine::pipeline::ConnectKey;
use lasrust_engine::plan;
use lasrust_engine::reads::{ReadPlan, ReadSettings};
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use lasrust_engine::trees::{Tree, Trees};
use serde_json::{Value, json};

use super::made::{Dir, Input, data, hooked, no_files, pool, run};
use super::rasters::tiff;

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
/// whole metres and at the height of others. The GPS time of each is its place, from 0.
/// Those for whose X `has` is false are left out.
fn wood(count: usize, scale: f64, has: impl Fn(f64) -> bool) -> Vec<u8> {
    let mut state = 11_u64;
    let mut next = |below: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((state >> 33) % below) as i32
    };
    let points: Vec<(usize, [i32; 5])> = (0..count)
        .map(|number| {
            let step = if next(2) == 0 { 100 } else { 1 };
            let place = [next(15_000), next(13_000)].map(|v| v / step * step);
            let of = [place[0], place[1], 25 * next(80)];
            // The nearest that the file can hold.
            let [x, y, z] = of.map(|v| (f64::from(v) * 0.01 / scale).round() as i32);
            (number, [x, y, z, next(200), next(3)])
        })
        .filter(|(_, [x, ..])| has(f64::from(*x) * scale))
        .collect();
    with_header(points, scale)
}

/// A file of points in steps of 1 cm.
fn las(points: &[[i32; 3]]) -> Vec<u8> {
    let points = points.iter().enumerate();
    let points = points.map(|(number, &[x, y, z])| (number, [x, y, z, 0, 0]));
    with_header(points.collect(), 0.01)
}

/// Points with their numbers, X, Y, Z, intensity and class.
fn with_header(points: Vec<(usize, [i32; 5])>, scale: f64) -> Vec<u8> {
    let mut bytes = vec![0; 227];
    bytes[..4].copy_from_slice(b"LASF");
    bytes[24..26].copy_from_slice(&[1, 2]);
    bytes[94..96].copy_from_slice(&227_u16.to_le_bytes());
    bytes[96..100].copy_from_slice(&227_u32.to_le_bytes());
    bytes[104] = 1;
    bytes[105..107].copy_from_slice(&28_u16.to_le_bytes());
    bytes[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    for axis in 0..3 {
        let values = || points.iter().map(|(_, p)| f64::from(p[axis]) * scale);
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
    for (number, [x, y, z, intensity, class]) in points {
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
    let (_dir, files) = file(&wood(12_000, 0.01, |_| true));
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
    assert!(counts.iter().all(|count| *count > 300), "{counts:?}");
}

#[test]
fn tops_of_a_raster_are_those_of_one_chunk() {
    let (_dir, files) = file(&wood(6000, 0.01, |_| true));
    let connected = tops(&json!({"connect": "r"}));
    for more in [
        json!({}),
        json!({"method": "z_mean", "res": 1.7}),
        json!({"method": "z_max", "res": 2, "window": 7}),
    ] {
        let count = as_in_one_chunk(&files, &[raster(&more), connected.clone()]);
        assert!(count > 100, "{count} {more}");
    }
}

fn layers(more: &Value) -> Value {
    with(json!({"algoname": "multichm", "ws": 3, "res": 1.5}), more)
}

/// ST-39: a tree can exclude one that would exclude the next, and so on, further than any
/// buffer: next to no tree differs in chunks, and none with a buffer that holds the chains.
/// The rules that go by the returns of a chunk are left out.
#[test]
fn tops_of_layers_are_those_of_one_chunk() {
    let (_dir, files) = file(&wood(12_000, 0.01, |_| true));
    for more in [
        json!({}),
        json!({"use_max": true, "dist_2d": 2, "dist_3d": 4, "layer_thickness": 2}),
        json!({"ws": 0, "ws_lut": [2, 3, 6], "ws_lut_min": 5, "ws_lut_step": 7.5,
            "filter": "Intensity > 60", "min_height": 10}),
    ] {
        let stages = [raster(&json!({})), layers(&more)];
        let of = |chunk: i32, buffer: i32, threads| {
            let catalog = json!({"chunk": chunk, "buffer": buffer});
            let trees = owned(&trees(&files, &catalog, &stages, threads));
            let place = |tree: &Tree| (tree.key, tree.place, tree.height);
            trees.iter().map(place).collect::<Vec<_>>()
        };
        let expected = of(0, 0, 4);
        assert!(expected.len() > 100, "{} {more}", expected.len());
        assert!(of(0, 0, 1) == expected, "{more}");
        for (chunk, threads) in [(37, 1), (50, 8)] {
            assert!(of(chunk, 40, threads) == expected, "{chunk} {more}");
            let found = of(chunk, 0, threads);
            let others = found.iter().filter(|tree| !expected.contains(tree)).count();
            assert!(others * 100 < expected.len(), "{others} {chunk} {more}");
        }
    }
}

/// On each side of the lines between chunks a tree stands beside one, and a higher one in the
/// next chunk just within its window: only a chunk that sees as far as the window reaches
/// knows that the first is no top.
#[test]
fn a_higher_tree_just_within_the_window_is_seen_across_the_line() {
    // Half the window is 14.5: the two are 14 apart, the lines at 50 and 100.
    let pairs = [
        ([49, 20], [63, 20]),
        ([100, 20], [86, 20]),
        ([20, 49], [20, 63]),
        ([20, 100], [20, 86]),
    ];
    let height = |cell| {
        let of = |(low, high): &([i32; 2], [i32; 2])| {
            let of_high = (*high == cell).then_some(1200);
            of_high.or((*low == cell).then_some(1000))
        };
        pairs.iter().find_map(of).unwrap_or(100)
    };
    let cells = (0..150 * 150).map(|i| [i % 150, i / 150]);
    let points = cells.map(|[x, y]| [100 * x + 50, 100 * y + 50, height([x, y])]);
    let (_dir, files) = file(&las(&points.collect::<Vec<_>>()));
    let mut expected = pairs.map(|(_, [x, y])| [f64::from(x) + 0.5, f64::from(y) + 0.5, 12.0]);
    expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
    for more in [json!({"connect": "r"}), json!({})] {
        let stage = with(tops(&more), &json!({"ws": 29, "min_height": 2}));
        let stages = [raster(&json!({})), stage];
        for (chunk, count) in [(0, 1), (50, 9)] {
            let all = trees(&files, &json!({"chunk": chunk}), &stages, 2);
            assert_eq!(all.len(), count);
            let mut found: Vec<_> = owned(&all).iter().map(|tree| tree.place).collect();
            found.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(found, expected, "{chunk} {more}");
        }
    }
}

/// The cells of a file, and those of a triangulation.
#[test]
fn tops_of_other_rasters_are_those_of_one_chunk() {
    let (dir, files) = file(&wood(6000, 0.01, |_| true));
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

    let (_dir, files) = file(&wood(2000, 0.01, |_| true));
    let triangles = json!({"algoname": "triangulate", "max_edge": 12, "use_attribute": "Z",
        "uid": "d"});
    let cells = json!({"algoname": "rasterize", "connect": "d", "res": 1, "uid": "r"});
    let count = as_in_one_chunk(&files, &[triangles, cells, connected]);
    assert!(count > 100, "{count}");
}

/// D458: a window that does not hold all cells around a cell is told of before the run,
/// with one that does. Just at the limit two cells that touch are tops, and with the window
/// that is named none.
#[test]
fn a_window_smaller_than_the_cells_around_is_told() {
    let (dir, files) = file(&wood(6000, 0.01, |_| true));
    let told = |stages: &[Value]| -> Vec<String> {
        let input = Input::new(&files, &json!({}), &json!(stages));
        let plan = input.plan();
        let warnings = plan.warnings().iter().map(ToString::to_string);
        warnings.filter(|w| w.contains("become tops")).collect()
    };
    let touching = |ws: f64| {
        let stages = [
            raster(&json!({"res": 2})),
            tops(&json!({"ws": ws, "connect": "r"})),
        ];
        let tops = owned(&trees(&files, &json!({}), &stages, 2));
        let near = |a: &Tree, b: &Tree| [0, 1].map(|k| (a.place[k] - b.place[k]).abs());
        let mut pairs = [0, 0];
        for (at, a) in tops.iter().enumerate() {
            for b in &tops[..at] {
                let [x, y] = near(a, b);
                if x < 2.5 && y < 2.5 {
                    pairs[usize::from(x > 1.0 && y > 1.0)] += 1;
                }
            }
        }
        pairs
    };
    // By the side and by the corner. A cell at half the window is outside.
    let [side, corner] = touching(4.0);
    assert!(side > 0 && corner > 0, "{side} {corner}");
    let [side, corner] = touching(5.0);
    assert!(side == 0 && corner > 0, "{side} {corner}");
    assert_eq!(touching(5.66), [0, 0]);

    let one = |tops: Value| {
        told(&[
            raster(&json!({"res": 2, "output": dir.text("a.tif")})),
            tops,
        ])
    };
    let of = |more: Value| one(with(tops(&json!({"connect": "r"})), &more));
    assert_eq!(
        of(json!({"ws": 5})),
        [
            "stage 4, 'local_maximum': its `ws` of 5 compares a cell only with those nearer than \
          2.5, and in a raster with a `res` of 2 not with all that touch it: neighbouring cells \
          can both become tops; a `ws` of 5.66 or more avoids that"
        ]
    );
    assert_eq!(of(json!({"ws": 5.65})).len(), 1);
    assert_eq!(of(json!({"ws": 5.66})), [""; 0]);
    assert_eq!(one(tops(&json!({"ws": 1}))), [""; 0]);
    // The window of trees of 10 m is 4, of those of 20 m 8.
    let table = |min_height: f64| {
        of(
            json!({"ws_lut": [4, 8], "ws_lut_min": 10, "ws_lut_step": 10,
            "min_height": min_height}),
        )
    };
    assert_eq!(
        table(2.0),
        [
            "stage 4, 'local_maximum': its `ws_lut` has a window of 4, which compares a cell only \
          with those nearer than 2, and in a raster with a `res` of 2 not with all that touch \
          it: neighbouring cells can both become tops; windows of 5.66 or more avoid that"
        ]
    );
    assert_eq!(table(16.0), [""; 0]);
    // Cells of 3 by 4 m have a diagonal of 5, and at half the window one is outside.
    let path = dir.text("oblong.tif");
    let cells = [vec![0; 256 * 256 * 4]];
    std::fs::write(&path, tiff(1, [3.0, 4.0], [0.0, 1000.0], 1, &cells)).unwrap();
    let of = |ws: f64| {
        let load = json!({"algoname": "load_raster", "file": path, "uid": "r"});
        told(&[load, tops(&json!({"ws": ws, "connect": "r"}))])
    };
    let [at_limit] = &of(10.0)[..] else {
        panic!("no warning")
    };
    assert!(
        at_limit.contains("a `res` of 3 by 4 not with all")
            && at_limit.contains("a `ws` of 10.1 or more"),
        "{at_limit}"
    );
    assert_eq!(of(10.1), [""; 0]);
    // The cells of a file are known once it is open, and those of a filter are its own.
    let input = Input::new(
        &files,
        &json!({}),
        &json!([raster(&json!({"res": 2, "output": dir.text("a.tif")}))]),
    );
    let (threads, to) = (pool(2), no_files());
    let ended = run(Engine::new(&input.plan()).unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let load = json!({"algoname": "load_raster", "file": dir.text("a.tif"), "uid": "r"});
    let focal = json!({"algoname": "focal", "connect": "r", "uid": "f", "size": 6, "fun": "mean"});
    for (stages, from) in [(vec![load.clone()], "r"), (vec![load, focal], "f")] {
        let of = |ws: f64| {
            let mut stages = stages.clone();
            stages.push(tops(&json!({"ws": ws, "connect": from})));
            told(&stages)
        };
        assert!(
            of(5.0)[0].contains("with a `res` of 2 not"),
            "{:?}",
            of(5.0)
        );
        assert_eq!(of(5.66), [""; 0]);
    }
}

/// The features of a file, and its bytes.
fn features(dir: &Dir, name: &str) -> (Vec<Value>, Vec<u8>) {
    let bytes = std::fs::read(dir.0.join(name)).unwrap();
    let file: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(file["name"], "layer");
    (file["features"].as_array().unwrap().clone(), bytes)
}

/// The features are the trees that the chunks own, in their order, with their numbers and
/// what is recorded, and the bytes those of any number of threads.
#[test]
fn the_features_are_the_trees_of_the_chunks() {
    let points = wood(6000, 0.01, |_| true);
    let (dir, files) = file(&points);
    let (output, each) = (dir.text("all.geojson"), dir.text("*_t.geojson"));
    let catalog = json!({"chunk": 50});
    let recorded = json!({"record_attributes": true, "use_attribute": "Intensity"});
    for (more, is_of_cells) in [(recorded, false), (json!({"connect": "r"}), true)] {
        let mut before = None;
        for threads in [1, 8] {
            let stage = with(tops(&more), &json!({"output": output}));
            let stages = [raster(&json!({"res": 1.7, "method": "z_mean"})), stage];
            let all = trees(&files, &catalog, &stages, threads);
            let (written, bytes) = features(&dir, "all.geojson");
            assert!(before.is_none_or(|before| before == bytes), "{threads}");
            before = Some(bytes);
            let owned = all.iter().flat_map(Trees::owned);
            let owned: Vec<Tree> = owned.map(|(_, tree)| *tree).collect();
            assert_eq!(written.len(), owned.len());
            assert!(owned.len() > 300, "{}", owned.len());
            for (number, (of, tree)) in written.iter().zip(&owned).enumerate() {
                assert_eq!(of["id"], number);
                let [x, y, mut z] = tree.place;
                // The number is an attribute too (D456).
                let mut properties = json!({"id": number});
                if is_of_cells {
                    // The digits of the `f32`.
                    z = (z as f32).to_string().parse().unwrap();
                } else {
                    let place = of["properties"]["gpstime"].as_f64().unwrap() as usize;
                    let point = &points[227 + 28 * place..][..28];
                    let intensity = u16::from_le_bytes([point[12], point[13]]);
                    assert_eq!(tree.height, f64::from(intensity));
                    properties = json!({"Intensity": intensity, "gpstime": place as f64,
                        "ReturnNumber": 1, "Classification": point[15], "ScanAngle": 0.0,
                        "id": number});
                }
                let place = of["geometry"]["coordinates"].as_array().unwrap().iter();
                let place: Vec<f64> = place.map(|v| v.as_f64().unwrap()).collect();
                assert_eq!(place, [x, y, z]);
                assert_eq!(of["properties"], properties);
            }

            // The same in a file for each chunk, where nobody takes the trees.
            let stage = with(tops(&more), &json!({"output": each}));
            let input = Input::new(&files, &catalog, &json!([stages[0], stage]));
            let plan = input.plan();
            let (pool, to) = (pool(threads), no_files());
            let ended = run(Engine::new(&plan).unwrap(), &pool, &to, |_| {});
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let StageResult::Vectors { key, files } = ended.results.last().unwrap() else {
                panic!("{:?}", ended.results);
            };
            assert_eq!((*key, files.len()), ("local_maximum", all.len()));
            let of_chunks = files.iter().flat_map(|file| features(&dir, file).0);
            assert_eq!(of_chunks.collect::<Vec<_>>(), written);
        }
    }
}

/// The cells of a surface and those that filters make of others.
#[test]
fn tops_of_filtered_rasters_are_those_of_one_chunk() {
    let (_dir, files) = file(&wood(1500, 0.01, |_| true));
    let connected = tops(&json!({"connect": "r"}));
    let of = |filter: Value| with(filter, &json!({"connect": "a", "uid": "r"}));
    let triangles = json!({"algoname": "triangulate", "max_edge": 12, "use_attribute": "Z",
        "uid": "d"});
    let interpolated = json!({"algoname": "rasterize", "connect": "d", "res": 2, "uid": "a"});
    let focal = json!({"algoname": "focal", "size": 6, "fun": "median"});
    for stages in [
        vec![json!({"algoname": "spikefree", "res": 2, "uid": "r"})],
        vec![raster(&json!({"uid": "a", "res": 2})), of(focal.clone())],
        vec![
            raster(&json!({"uid": "b", "res": 2})),
            json!({"algoname": "focal", "size": 6, "connect": "b", "uid": "a"}),
            // Not every cell is a pit.
            of(json!({"algoname": "pit_fill", "thr_lap": 2, "thr_spk": -2})),
        ],
        vec![triangles, interpolated, of(focal)],
    ] {
        let what = stages.last().unwrap()["algoname"].clone();
        let count = as_in_one_chunk(&files, &[stages, vec![connected.clone()]].concat());
        assert!(count > 50, "{what}: {count}");
    }
}

/// A filter has values in the cells between files that no chunk's region holds, and each
/// top there is one chunk's, though no raster is written.
#[test]
fn tops_between_files_are_those_of_one_chunk() {
    let dir = Dir::new();
    let write = |name: &str, has: &dyn Fn(f64) -> bool| {
        std::fs::write(dir.0.join(name), wood(4000, 0.01, has)).unwrap();
        dir.text(name)
    };
    let two = [
        write("a.las", &|x| x < 70.0),
        write("b.las", &|x| x >= 74.5),
    ];
    let one = [write("c.las", &|x| !(70.0..74.5).contains(&x))];
    let stages = [
        raster(&json!({"uid": "a"})),
        json!({"algoname": "focal", "size": 7, "connect": "a", "uid": "r"}),
        tops(&json!({"connect": "r", "ws": 3})),
    ];
    let places = |files: &[String], catalog: Value| -> Vec<[f64; 3]> {
        let all = owned(&trees(files, &catalog, &stages, 4));
        all.iter().map(|tree| tree.place).collect()
    };
    let expected = places(&one, json!({}));
    let between = expected.iter().filter(|p| (70.5..74.0).contains(&p[0]));
    assert!(between.count() > 3);
    for catalog in [json!({}), json!({"chunk": 30})] {
        assert_eq!(places(&two, catalog), expected);
    }
}

/// Two files, each a chunk that reads its own file first: which of equal heights comes
/// first is said by the catalog (D345). With other scales a chunk stores the points of its
/// neighbour elsewhere, and the trees are each one chunk's all the same.
#[test]
fn chunks_by_file_have_the_tops_of_one_chunk() {
    for scale in [0.01, 0.07] {
        let dir = Dir::new();
        // The second lies in the west.
        let west = wood(8000, scale, |x| x < 80.0);
        let east = wood(8000, 0.01, |x| x >= 70.0);
        std::fs::write(dir.0.join("a.las"), &east).unwrap();
        std::fs::write(dir.0.join("b.las"), &west).unwrap();
        // Their points in one file, when both have the same scale.
        let mut both = [&east, &west[227..]].concat();
        let count = (both.len() - 227) / 28;
        both[107..111].copy_from_slice(&(count as u32).to_le_bytes());
        // The least X, and Y beyond all.
        both[187..195].copy_from_slice(&west[187..195]);
        both[195..203].copy_from_slice(&130_f64.to_le_bytes());
        both[203..211].copy_from_slice(&0_f64.to_le_bytes());
        std::fs::write(dir.0.join("c.las"), both).unwrap();
        let files = [dir.text("a.las"), dir.text("b.las")];
        for more in [json!({}), json!({"use_attribute": "Intensity"})] {
            let stages = [raster(&json!({})), tops(&more)];
            let one = match scale == 0.01 {
                true => trees(&[dir.text("c.las")], &json!({}), &stages, 4),
                false => trees(&files, &json!({"chunk": 60}), &stages, 4),
            };
            let two = trees(&files, &json!({}), &stages, 4);
            assert_eq!(two.len(), 2);
            let places = |all: &[Trees]| -> Vec<[f64; 3]> {
                owned(all).iter().map(|tree| tree.place).collect()
            };
            let (one, two) = (places(&one), places(&two));
            if scale == 0.01 {
                assert_eq!(one, two);
            }
            let xy = |place: &[f64; 3]| [place[0], place[1]];
            let is_there = |place: &&[f64; 3]| two.iter().any(|other| xy(other) == xy(place));
            let differ = one.len() - one.iter().filter(is_there).count();
            assert!(one.len() > 200 && differ * 20 < one.len(), "{differ}");
        }
    }
}

/// Every point gets 1 or 0, those of the buffer too, and later stages see it.
#[test]
fn the_tops_are_stored_with_the_points() {
    let (_dir, files) = file(&wood(6000, 0.01, |_| true));
    let add = json!({"algoname": "add_attribute", "name": "top", "data_type": "int",
        "description": ""});
    // What was there goes.
    let edit = json!({"algoname": "edit_attribute", "attribute": "top", "value": 7});
    let store = json!({"store_in_attribute": "top", "min_height": 5, "filter": "Intensity > 20"});
    let stages = [raster(&json!({})), add, edit, tops(&store)];
    for catalog in [json!({}), json!({"chunk": 50})] {
        let points = AtomicUsize::new(0);
        ran(&files, &catalog, &stages, 2, &|_, trees, cloud| {
            let Some(cloud) = cloud else { return };
            let schema = cloud.schema();
            let top = schema.find("top").unwrap();
            let mut values = vec![0.0; cloud.len()];
            cloud.read_f64(top, 0, &mut values).unwrap();
            assert!(values.iter().all(|&v| v == 0.0 || v == 1.0));
            let tops = (0..cloud.len()).filter(|&i| values[i] == 1.0);
            let z = schema.coordinates()[2];
            let tops: Vec<f64> = tops.map(|i| z.coordinate(cloud.z()[i])).collect();
            let heights: Vec<f64> = trees.all().iter().map(|tree| tree.height).collect();
            assert_eq!(tops, heights);
            assert!(!tops.is_empty());
            points.fetch_add(cloud.len(), SeqCst);
        });
        assert!(points.into_inner() >= 6000);
    }
}

/// No point passes, or none is left: no trees, and a file that says so.
#[test]
fn a_run_without_tops_writes_an_empty_file() {
    let (dir, files) = file(&wood(500, 0.01, |_| true));
    let output = dir.text("none.geojson");
    let delete = json!({"algoname": "filter", "filter": "Z > -1"});
    let filtered = json!({"filter": "Intensity > 1000", "record_attributes": true});
    for (before, more) in [
        (None, json!({"min_height": 1000})),
        (None, filtered),
        (None, json!({"min_height": 1000, "connect": "r"})),
        (Some(delete), json!({})),
    ] {
        let mut stages = vec![raster(&json!({}))];
        stages.extend(before);
        stages.push(with(tops(&more), &json!({"output": output})));
        let all = trees(&files, &json!({"chunk": 50}), &stages, 2);
        assert!(all.len() > 1 && all.iter().all(|trees| trees.all().is_empty()));
        assert_eq!(features(&dir, "none.geojson").0, [Value::Null; 0]);
        std::fs::remove_file(&output).unwrap();
    }
}

/// An attribute that the points do not have is told before the run (DM-6), and is no
/// height but 0, as anywhere.
#[test]
fn an_attribute_that_is_not_there_is_told() {
    let (dir, files) = file(&wood(500, 0.01, |_| true));
    let output = dir.text("none.geojson");
    let stage = tops(&json!({"use_attribute": "nope", "output": output, "min_height": -5}));
    let input = Input::new(&files, &json!({}), &json!([stage]));
    let plan = input.plan();
    let warnings: Vec<String> = plan.warnings().iter().map(ToString::to_string).collect();
    assert!(warnings.iter().any(|text| text.contains("nope")));
    let (threads, to) = (pool(2), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    // All are as high, and the first in each window is the top.
    assert!(!features(&dir, "none.geojson").0.is_empty());
}

/// Attributes that the points of some files have are missing at the trees of the others.
#[test]
fn recorded_attributes_that_some_files_have() {
    let dir = Dir::new();
    let points = wood(1200, 0.01, |x| x >= 80.0);
    std::fs::write(dir.0.join("b.las"), points).unwrap();
    // In the west points with colours in place of times.
    let points = wood(1200, 0.01, |x| x < 70.0);
    let mut coloured = points[..227].to_vec();
    coloured[104] = 2;
    coloured[105..107].copy_from_slice(&26_u16.to_le_bytes());
    for (i, point) in points[227..].as_chunks::<28>().0.iter().enumerate() {
        coloured.extend(&point[..20]);
        coloured.extend([(i % 100) as u8, 0, 5, 0, 6, 0]);
    }
    std::fs::write(dir.0.join("a.las"), coloured).unwrap();
    let files = [dir.text("a.las"), dir.text("b.las")];
    let stage = tops(
        &json!({"use_attribute": "R", "record_attributes": true, "min_height": 0,
        "output": dir.text("*_t.geojson")}),
    );
    trees(&files, &json!({}), &[raster(&json!({})), stage], 2);
    let [a, b] = ["a_t.geojson", "b_t.geojson"].map(|name| features(&dir, name).0);
    let is = |of: &Value, name: &str| !of["properties"][name].is_null();
    assert!(!a.is_empty() && a.iter().all(|f| is(f, "R") && !is(f, "gpstime")));
    assert!(a.iter().all(|f| f["properties"]["R"].is_u64()));
    assert!(!b.is_empty() && b.iter().all(|f| !is(f, "R") && is(f, "gpstime")));
}

/// A file in point format 1 with one more attribute, `more`, of this type of the format;
/// `value` gives its bytes for each point.
fn with_more<const N: usize>(file: &[u8], of: u8, value: impl Fn(usize) -> [u8; N]) -> Vec<u8> {
    let mut bytes = file[..227].to_vec();
    bytes[96..100].copy_from_slice(&473_u32.to_le_bytes());
    bytes[100] = 1;
    bytes[105..107].copy_from_slice(&(28 + N as u16).to_le_bytes());
    let mut record = [0; 246];
    record[2..11].copy_from_slice(b"LASF_Spec");
    record[18] = 4;
    record[20] = 192;
    record[56] = of;
    record[58..62].copy_from_slice(b"more");
    bytes.extend(record);
    for (i, point) in file[227..].as_chunks::<28>().0.iter().enumerate() {
        bytes.extend(point);
        bytes.extend(value(i));
    }
    bytes
}

/// An attribute that is whole in some files and not in others is a number that need not
/// be whole in all.
#[test]
fn a_recorded_attribute_of_two_types_keeps_its_values() {
    let dir = Dir::new();
    let whole = with_more(&wood(1200, 0.01, |x| x < 70.0), 4, |i| {
        ((i % 90) as i16).to_le_bytes()
    });
    let halves = with_more(&wood(1200, 0.01, |x| x >= 80.0), 10, |i| {
        ((i % 90) as f64 + 0.5).to_le_bytes()
    });
    for names in [["a.las", "b.las"], ["b.las", "a.las"]] {
        std::fs::write(dir.0.join(names[0]), &whole).unwrap();
        std::fs::write(dir.0.join(names[1]), &halves).unwrap();
        let files = ["a.las", "b.las"].map(|name| dir.text(name));
        let stage = tops(&json!({"use_attribute": "more", "record_attributes": true,
            "min_height": 0, "output": dir.text("*_t.geojson")}));
        trees(&files, &json!({}), &[raster(&json!({})), stage], 2);
        for (name, part) in names.iter().zip([0.0, 0.5]) {
            let trees = features(&dir, &name.replace(".las", "_t.geojson")).0;
            assert!(trees.len() > 10);
            let more = |tree: &Value| tree["properties"]["more"].as_f64().unwrap();
            assert!(
                trees.iter().all(|tree| more(tree).fract() == part),
                "{name}"
            );
        }
    }
}

/// A chunk that is stopped before the tops leaves its cells to the chunks beside it that
/// write them too (D424).
#[test]
fn a_stopped_chunk_has_no_tree_that_another_has() {
    let (dir, whole) = file(&wood(6000, 0.01, |_| true));
    let names = ["1.las", "2.las"].map(|name| dir.text(name));
    std::fs::write(&names[0], wood(6000, 0.01, |x| x < 90.0)).unwrap();
    std::fs::write(&names[1], wood(6000, 0.01, |x| x >= 60.0)).unwrap();
    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2});
    // The box of the east begins at 60, and touches the cells of a file before that line.
    for ((before, more), from) in kinds(&dir, &whole)[1..].iter().zip([60.0, 59.0]) {
        let trees = |stops: &[Value]| {
            let last = with(tops(more), &json!({"output": dir.text("t.geojson")}));
            let before = [before, stops].concat();
            let catalog = json!({"files": names});
            written(&dir, &catalog, &json!({}), &before, last).concat()
        };
        // Those in the cells that the east has too.
        let mut expected = trees(&[]);
        let x = |tree: &Value| tree["geometry"]["coordinates"][0].as_f64().unwrap();
        expected.retain(|tree| x(tree) > from);
        let shared = expected.iter().filter(|tree| x(tree) < 90.0).count();
        assert!(shared > 50, "{shared}");
        let sorted = |trees: &[Value]| {
            let mut places = places(trees);
            places.sort_unstable();
            places
        };
        let (found, expected) = (
            sorted(&trees(std::slice::from_ref(&stop))),
            sorted(&expected),
        );
        let lost: Vec<_> = expected.iter().filter(|p| !found.contains(p)).collect();
        let new: Vec<_> = found.iter().filter(|p| !expected.contains(p)).collect();
        assert!(
            lost.is_empty() && new.is_empty(),
            "{more}: {lost:?} {new:?}"
        );
    }
}

/// The features of the files that a run of these stages writes, those before the last that
/// makes the trees.
fn written(
    dir: &Dir,
    catalog: &Value,
    reader: &Value,
    before: &[Value],
    last: Value,
) -> Vec<Vec<Value>> {
    written_by(4, dir, catalog, reader, before, last)
}

/// The same on so many threads.
fn written_by(
    threads: usize,
    dir: &Dir,
    catalog: &Value,
    reader: &Value,
    before: &[Value],
    last: Value,
) -> Vec<Vec<Value>> {
    let catalog = with(json!({"algoname": "build_catalog"}), catalog);
    let reader = with(json!({"algoname": "reader"}), reader);
    let stages = [&[catalog, reader], before, &[last]].concat();
    let input = Input::of(json!({"pipeline": stages}).to_string().as_bytes());
    let plan = input.plan();
    let (threads, to) = (pool(threads), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let Some(StageResult::Vectors { files, .. }) = ended.results.last() else {
        panic!("{:?}", ended.results);
    };
    files.iter().map(|file| features(dir, file).0).collect()
}

/// The stages before `local_maximum`, and its keys, for tops among points, among the cells
/// of the run and among those of a file, which this writes.
fn kinds(dir: &Dir, files: &[String]) -> [(Vec<Value>, Value); 3] {
    let made = raster(&json!({"output": dir.text("raster.tif")}));
    let input = Input::new(files, &json!({}), &json!([made]));
    let plan = input.plan();
    let (threads, to) = (pool(2), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let load = json!({"algoname": "load_raster", "file": dir.text("raster.tif"), "uid": "r"});
    let connected = json!({"connect": "r"});
    [
        (Vec::new(), json!({})),
        (vec![raster(&json!({}))], connected.clone()),
        (vec![load], connected),
    ]
}

/// The features of a `multichm` are its trees, at the centres of cells, under the key of the
/// stage; queries that share trees number them once, and each has those that it has alone.
#[test]
fn the_features_of_layers() {
    let (dir, files) = file(&wood(6000, 0.01, |_| true));
    let catalog = json!({"files": files});
    let written = |output: &str, x: &[f64]| {
        let reader = json!({"xcenter": x, "ycenter": vec![60; x.len()],
            "radius": vec![25; x.len()]});
        let last = layers(&json!({"output": dir.text(output)}));
        written(&dir, &catalog, &reader, &[], last)
    };
    let one = written("one.geojson", &[60.0, 80.0]).concat();
    for (number, feature) in one.iter().enumerate() {
        assert_eq!(feature["id"], number);
        assert_eq!(feature["properties"], json!({"id": number}));
        let place = feature["geometry"]["coordinates"].as_array().unwrap();
        for at in &place[..2] {
            assert_eq!((at.as_f64().unwrap() / 1.5).fract(), 0.5);
        }
    }
    let each = written("*_t.geojson", &[60.0, 80.0]);
    assert_eq!(each.len(), 2);
    let mut ids = std::collections::BTreeSet::new();
    for (each, x) in each.iter().zip([60.0, 80.0]) {
        let alone = written("alone.geojson", &[x]).concat();
        assert_eq!(places(each), places(&alone), "{x}");
        ids.extend(each.iter().map(|feature| feature["id"].as_u64().unwrap()));
    }
    assert!(ids.into_iter().eq(0..one.len() as u64));
    assert!(each[0].len() + each[1].len() > one.len());

    let input = Input::new(
        &files,
        &json!({}),
        &json!([layers(&json!({"output":
        dir.text("a.geojson")}))]),
    );
    let plan = input.plan();
    let (threads, to) = (pool(2), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
    let Some(StageResult::Vectors { key, .. }) = ended.results.last() else {
        panic!("{:?}", ended.results);
    };
    assert_eq!(*key, "multichm");
}

/// The features without their numbers.
fn places(features: &[Value]) -> Vec<String> {
    let place = |feature: &Value| feature["geometry"].to_string();
    features.iter().map(place).collect()
}

/// A tree that two queries own is one tree (D408): a file of the run has it once, and
/// files for each chunk have it each, with one number. Each query has the trees that it has
/// alone.
#[test]
fn a_tree_of_two_queries_is_one() {
    let (dir, files) = file(&wood(6000, 0.01, |_| true));
    let catalog = json!({"files": files});
    for (before, more) in kinds(&dir, &files) {
        let written = |output: &str, x: &[f64]| {
            let reader = json!({"xcenter": x, "ycenter": vec![60; x.len()],
                "radius": vec![25; x.len()]});
            let last = with(tops(&more), &json!({"output": dir.text(output)}));
            written(&dir, &catalog, &reader, &before, last)
        };
        let one = written("one.geojson", &[60.0, 80.0]).concat();
        let ids: Vec<_> = one.iter().map(|f| f["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, (0..one.len() as u64).collect::<Vec<_>>());
        let each = written("*_t.geojson", &[60.0, 80.0]);
        assert_eq!(each.len(), 2);
        for (each, x) in each.iter().zip([60.0, 80.0]) {
            let alone = written("alone.geojson", &[x]).concat();
            assert_eq!(places(each), places(&alone), "{x} {more}");
        }
        let mut found = BTreeMap::new();
        for feature in each.iter().flatten() {
            let id = feature["id"].as_u64().unwrap();
            let before = found.insert(id, feature.clone());
            assert!(before.is_none_or(|before| before == *feature), "{id}");
        }
        let shared = each[0].len() + each[1].len() - found.len();
        assert!(shared > 20, "{shared}");
        assert_eq!(found.into_values().collect::<Vec<_>>(), one);
    }
}

/// Queries beside the data make no file (EN-46), and no sink that numbers trees, whether
/// all of them do or some.
#[test]
fn queries_beside_the_data_have_no_file() {
    let (dir, files) = file(&wood(500, 0.01, |_| true));
    let catalog = json!({"files": files});
    // A raster of a file beside the queries is refused.
    for (before, more) in &kinds(&dir, &files)[..2] {
        for (x, expected) in [(vec![152.0], 0), (vec![152.0, 60.0], 1)] {
            let reader = json!({"xcenter": x, "ycenter": vec![60; x.len()],
                "radius": vec![1.5; x.len()]});
            let last = with(tops(more), &json!({"output": dir.text("*_t.geojson")}));
            let made = written(&dir, &catalog, &reader, before, last);
            assert_eq!(made.len(), expected, "{more}");
        }
    }
}

/// Each file that is run alone has all of its own trees (ST-30), those too that another has.
#[test]
fn files_that_are_run_alone_have_their_own_trees() {
    let (dir, whole) = file(&wood(6000, 0.01, |_| true));
    let names = ["west.las", "east.las"].map(|name| dir.text(name));
    std::fs::write(&names[0], wood(6000, 0.01, |x| x < 90.0)).unwrap();
    std::fs::write(&names[1], wood(6000, 0.01, |x| x >= 60.0)).unwrap();
    for (before, more) in kinds(&dir, &whole) {
        let written = |output: &str, files: &[String]| {
            let catalog = json!({"files": files, "independent_files": true});
            let last = with(tops(&more), &json!({"output": dir.text(output)}));
            written(&dir, &catalog, &json!({}), &before, last)
        };
        let alone = [0, 1].map(|at| places(&written("alone.geojson", &names[at..=at]).concat()));
        let shared = alone[0].iter().filter(|place| alone[1].contains(place));
        let shared = shared.count();
        assert!(shared > 50, "{shared}");
        let each = written("*_t.geojson", &names);
        assert_eq!(
            each.iter().map(|each| places(each)).collect::<Vec<_>>(),
            alone,
            "{more}"
        );
        let all = written("all.geojson", &names).concat();
        assert_eq!(places(&all), alone.concat(), "{more}");
    }
}

/// A query on a cell line has a tree of the row beyond its edge only when a point of the
/// query gives the cell its value, and so no other than alone where another query makes the
/// raster larger. No piece of it takes a tree that another has.
#[test]
fn trees_beyond_the_edge_of_a_query_are_of_others() {
    let ground = (0..900).map(|i| [i % 30 * 100 + 50, i / 30 * 100 + 50, 100]);
    let trees = [
        [1550, 1460, 900], // beyond the edge
        [1150, 1500, 800], // on it
        [1750, 1500, 700], // on it, with a higher one beyond
        [1760, 1450, 750],
        [1950, 1460, 600], // beyond, where the ground on the edge has another value
        [1950, 1500, 100],
        [1350, 1850, 500], // inside
    ];
    let points: Vec<[i32; 3]> = ground.chain(trees).collect();
    let (dir, files) = file(&las(&points));
    let catalog = json!({"files": files});
    // A filter of single cells changes no value, and hands on whose a cell is.
    for (method, from) in [("max", "r"), ("z_max", "r"), ("z_p100", "r"), ("max", "f")] {
        let before = [
            raster(&json!({"method": method, "output": dir.text("r.tif")})),
            json!({"algoname": "focal", "uid": "f", "connect": "r", "size": 1, "fun": "max"}),
        ];
        let heights = |x: [[f64; 2]; 2], y: [[f64; 2]; 2], name: &str| {
            let reader = json!({"xmin": x[0], "ymin": y[0], "xmax": x[1], "ymax": y[1]});
            let more = json!({"connect": from, "ws": 3, "min_height": 2,
                "output": dir.text(name)});
            let files = written(&dir, &catalog, &reader, &before, tops(&more));
            let height = |f: &Value| f["geometry"]["coordinates"][2].as_f64().unwrap();
            let of = |file: &Vec<Value>| file.iter().map(height).collect::<Vec<_>>();
            files.iter().map(of).collect::<Vec<_>>()
        };
        // Both the same, or one that goes on to the south beside the first.
        let first = ([10.0, 25.0], [15.0, 25.0]);
        let with = |x: [f64; 2], y: [f64; 2], name: &str| {
            let (of_x, of_y) = first;
            heights(
                [[of_x[0], x[0]], [of_x[1], x[1]]],
                [[of_y[0], y[0]], [of_y[1], y[1]]],
                name,
            )
        };
        let alone = with(first.0, first.1, "*_a.geojson");
        assert_eq!(alone[0], alone[1]);
        // Of 6 m the raster has another value there where it streams: that of the ground.
        let of_edge = match method {
            "max" | "z_max" => [5.0, 8.0].as_slice(),
            _ => &[5.0, 8.0, 7.5, 6.0],
        };
        let beside = with([0.0, 8.0], [10.0, 20.0], "*_b.geojson");
        assert_eq!(beside[0], of_edge, "{method} {from}");
        // The last line of a query is no edge there, whatever is beside it.
        assert_eq!(alone[0], of_edge, "{method} {from}");
    }
}

/// The trees of the first of these queries, each by its cell and its height in hundredths,
/// with chunks of about so many points, and into how many pieces it was cut.
fn of_first(
    files: &[String],
    queries: &[[f64; 4]],
    raster: Value,
    target: u64,
) -> (usize, Vec<[i64; 3]>) {
    let side = |at: usize| queries.iter().map(|q| q[at]).collect::<Vec<_>>();
    let reader = json!({"algoname": "reader", "xmin": side(0), "ymin": side(1),
        "xmax": side(2), "ymax": side(3)});
    let res = raster["res"].as_f64().unwrap();
    let stages = json!({"pipeline": [{"algoname": "build_catalog", "files": files}, reader,
        raster, tops(&json!({"connect": "r", "ws": 3.0 * res, "uid": "t"})),
        {"algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": 1e-6}]});
    let input = Input::of(stages.to_string().as_bytes());
    let mut settings = ReadSettings::default();
    settings.split.target = target;
    let (pipeline, catalog) = (&input.pipeline, &input.catalog);
    let plan = ReadPlan::new(pipeline, catalog, &input.sources, settings, &[]).unwrap();
    let is_first: Vec<bool> = plan.chunks().iter().map(|c| c.index() == 0).collect();
    let found = Mutex::new(Vec::new());
    let look = |place: usize, trees: &Trees, points: Option<&PointCloud>| {
        if is_first[place] && points.is_none() {
            let cell = |at: f64| (at / res).floor() as i64;
            let of = |[x, y, z]: [f64; 3]| [cell(x), cell(y), (z * 100.0).round() as i64];
            let own = trees.owned().map(|(_, tree)| of(tree.place));
            found.lock().unwrap().extend(own);
        }
    };
    let engine = Engine::with(&plan, |setup| {
        (setup.index() == 3).then(|| Own::new(Taker(&look)))
    });
    let (threads, to) = (pool(4), no_files());
    let ended = run(engine.unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let mut found = found.into_inner().unwrap();
    found.sort_unstable();
    (is_first.iter().filter(|&&is| is).count(), found)
}

/// A query with edges on cell lines has the same trees where another makes the raster
/// larger: its points on the south line are a row lower in the window either way (DM-29).
#[test]
fn a_query_on_cell_lines_has_its_trees() {
    let (_dir, files) = file(&wood(6000, 0.01, |_| true));
    let query = [30.0, 40.0, 90.0, 80.0];
    for method in ["max", "z_p95"] {
        let of = |queries: &[[f64; 4]]| {
            of_first(
                &files,
                queries,
                raster(&json!({"method": method})),
                u64::MAX,
            )
            .1
        };
        let (alone, beside) = (of(&[query]), of(&[query, [0.0, 0.0, 150.0, 60.0]]));
        assert_eq!(alone, beside, "{method}");
        let on_line = alone.iter().filter(|tree| tree[1] == 39).count();
        assert!(alone.len() > 50 && on_line > 1, "{} {on_line}", alone.len());
        // None from beyond the line.
        assert!(beside.iter().all(|tree| tree[1] >= 39));
    }
}

/// Into however many pieces a query is cut, each tree on its line is one piece's.
#[test]
fn the_pieces_of_a_query_have_the_trees_on_its_line() {
    let files = [data("synthetic/pdrf6/dataset.copc.laz")];
    let mut on_line = 0;
    // Lines with two of the highest points each.
    for (line, method) in [(1.5, "max"), (15.25, "max"), (20.5, "max"), (20.5, "z_p95")] {
        let south = 4_400_000.0 + line;
        let query = [500_017.0, south, 500_046.0, 4_400_030.0];
        let all = [500_016.0, 4_400_000.0, 500_048.0, 4_400_032.0];
        let raster = raster(&json!({"method": method, "res": 0.25}));
        let of = |target| of_first(&files, &[query, all], raster.clone(), target);
        let ((one, whole), (pieces, cut)) = (of(u64::MAX), of(200));
        assert!(one == 1 && pieces > 3, "{pieces}");
        assert_eq!(whole, cut, "{method} {line}");
        let below = whole.iter().filter(|tree| tree[1] < (4.0 * south) as i64);
        on_line += below.count();
    }
    assert!(on_line > 5, "{on_line}");
}

/// The pieces that a query is cut into for its size share its trees out (EN-12), whatever
/// another query has.
#[test]
fn the_pieces_of_a_query_share_its_trees() {
    let files = [data("synthetic/pdrf6/dataset.copc.laz")];
    let bounds = {
        let input = Input::new(&files, &json!({}), &json!([]));
        input.catalog.bounds()
    };
    let (xmin, xmax) = (bounds.xmin(), bounds.xmax());
    let third = (xmax - xmin) / 3.0;
    let reader = json!({"algoname": "reader",
        "xmin": [xmin, xmin + third], "xmax": [xmax - third, xmax],
        "ymin": [bounds.ymin(), bounds.ymin()], "ymax": [bounds.ymax(), bounds.ymax()]});
    let stages = json!({"pipeline": [{"algoname": "build_catalog", "files": files}, reader,
        raster(&json!({})), tops(&json!({"connect": "r", "ws": 3, "uid": "t"})),
        {"algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": 1e-6}]});
    let input = Input::of(stages.to_string().as_bytes());
    let trees_of = |target: u64| {
        let mut settings = ReadSettings::default();
        settings.split.target = target;
        let (pipeline, catalog) = (&input.pipeline, &input.catalog);
        let plan = ReadPlan::new(pipeline, catalog, &input.sources, settings, &[]).unwrap();
        let of: Vec<usize> = plan.chunks().iter().map(|chunk| chunk.index()).collect();
        let all = Mutex::new([Vec::new(), Vec::new()]);
        let look = |place: usize, trees: &Trees, points: Option<&PointCloud>| {
            if points.is_none() {
                all.lock().unwrap()[of[place]].push(trees.clone());
            }
        };
        let engine = Engine::with(&plan, |setup| {
            (setup.index() == 3).then(|| Own::new(Taker(&look)))
        });
        let (threads, to) = (pool(4), no_files());
        let ended = run(engine.unwrap(), &threads, &to, |_| {});
        assert!(ended.error.is_none(), "{:?}", ended.message);
        // `owned` says that no two pieces of a query have one tree.
        let keys = |of: Vec<Trees>| owned(&of).iter().map(|tree| tree.key).collect::<Vec<_>>();
        (of.len(), all.into_inner().unwrap().map(keys))
    };
    let (whole, expected) = trees_of(u64::MAX);
    let (pieces, found) = trees_of(20);
    assert!(whole == 2 && pieces > 4, "{pieces}");
    assert!(expected[0].iter().any(|key| expected[1].contains(key)));
    assert_eq!(found, expected);
}

/// The plan cannot know how many tops there are: those that are written are counted when
/// they are found (EN-22).
#[test]
fn tops_that_are_written_are_counted() {
    let (dir, files) = file(&wood(5000, 0.01, |_| true));
    let counted = |more: Value| {
        let stage = with(
            tops(&more),
            &json!({"output": dir.text("a.geojson"), "ws": 0.001}),
        );
        let after = json!({"algoname": "filter", "filter": "Z < 0"});
        let input = Input::new(
            &files,
            &json!({}),
            &json!([raster(&json!({})), stage, after]),
        );
        let plan = input.plan();
        let counted = AtomicU64::new(0);
        let look = |name: &str, chunk: Option<&StageChunk<'_>>| {
            if let ("points", Some(chunk)) = (name, chunk) {
                counted.store(chunk.runner().counted(), SeqCst);
            }
            Ok(())
        };
        let (threads, to) = (pool(2), no_files());
        let ended = run(
            hooked(&plan, Needs::default(), &look),
            &threads,
            &to,
            |_| {},
        );
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let written = features(&dir, "a.geojson").0.len() as u64;
        (counted.load(SeqCst), written)
    };
    for (some, each) in [
        (json!({}), 56),
        (json!({"record_attributes": true}), 56 + 5 * 8),
        (json!({"connect": "r"}), 56),
    ] {
        let all = counted(some.clone());
        let none = counted(with(some, &json!({"min_height": 1000})));
        assert!(all.1 > 3000 && none.1 == 0, "{all:?} {none:?}");
        assert_eq!(all.0 - none.0, all.1 * each);
    }
}

/// Points that a matrix turned are known by the places that they had, and are where they
/// are now.
#[test]
fn turned_chunks_have_the_tops_of_one_chunk() {
    let (dir, files) = file(&wood(6000, 0.01, |_| true));
    let (sin, cos) = 0.5_f64.sin_cos();
    let matrix = json!([cos, -sin, 0, 1000, sin, cos, 0, 500, 0, 0, 1, 0, 0, 0, 0, 1]);
    let turn = [
        json!({"algoname": "load_matrix", "matrix": matrix, "uid": "m"}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ];
    let ran = |pipeline: Vec<Value>| {
        let input = Input::of(json!({"pipeline": pipeline}).to_string().as_bytes());
        let plan = input.plan();
        let (threads, to) = (pool(4), no_files());
        let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
        assert!(ended.error.is_none(), "{:?}", ended.message);
        features(&dir, "a.geojson").0
    };
    let output = json!({"output": dir.text("a.geojson")});
    let of_points = |chunk: u32| {
        let catalog = json!({"algoname": "build_catalog", "files": files, "chunk": chunk});
        let reader = json!({"algoname": "reader"});
        let stages = [&[catalog, reader], &turn[..], &[tops(&output)]].concat();
        let places = ran(stages).into_iter().map(|f| f["geometry"].to_string());
        let mut places: Vec<String> = places.collect();
        places.sort();
        places
    };
    let one = of_points(0);
    assert!(one.len() > 300, "{}", one.len());
    assert_eq!(one, of_points(37));

    // Of the cells of one chunk those are its own that its region touches.
    let query = [40.0, 30.0, 90.0, 80.0];
    let [xmin, ymin, xmax, ymax] = query.map(|edge| json!([edge]));
    let reader = json!({"algoname": "reader", "xmin": xmin, "ymin": ymin, "xmax": xmax,
        "ymax": ymax});
    let catalog = json!({"algoname": "build_catalog", "files": files});
    let stage = with(tops(&output), &json!({"connect": "r"}));
    let found = ran([&[catalog, reader], &turn[..], &[raster(&json!({})), stage]].concat());
    assert!(found.len() > 40, "{}", found.len());
    for feature in found {
        let at = |axis: usize| feature["geometry"]["coordinates"][axis].as_f64().unwrap();
        let (x, y) = (at(0) - 1000.0, at(1) - 500.0);
        let (x, y) = (cos * x + sin * y, cos * y - sin * x);
        let half = 0.5_f64.sqrt() + 1e-9;
        assert!(x > 40.0 - half && x < 90.0 + half, "{x} {y}");
        assert!(y > 30.0 - half && y < 80.0 + half, "{x} {y}");
    }
}

/// The exit of phase 4: in chunks of 50 and 100 m, with the buffer that the stage asks for
/// and on any number of threads, the features of the two clouds are those of one chunk, each
/// once, with their coordinates and all that is recorded of their points. How many there are
/// is what the plan says of the exit.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_tops_of_chunks_are_those_of_one() {
    let data = std::env::var("LASRUST_DATA").expect("LASRUST_DATA");
    for (cloud, counts) in [
        ("MixedConifer", [294, 175, 169]),
        ("Megaplot", [3708, 1002, 947]),
    ] {
        let points = |ws: u32| {
            let more = json!({"ws": ws, "min_height": 2, "record_attributes": true});
            (Vec::new(), tops(&more))
        };
        let cells = tops(&json!({"min_height": 2, "connect": "r"}));
        let cases = [points(3), points(5), (vec![raster(&json!({}))], cells)];
        for ((before, stage), count) in cases.iter().zip(counts) {
            // Without the numbers, which follow the chunks: each is there once.
            let run = |chunk: u32, threads| {
                let dir = Dir::new();
                let catalog = json!({"files": [format!("{data}/lasr/{cloud}.las")],
                    "chunk": chunk, "buffer": 0});
                let last = with(stage.clone(), &json!({"output": dir.text("tops.geojson")}));
                let files = written_by(threads, &dir, &catalog, &json!({}), before, last);
                let [features] = &files[..] else {
                    panic!("{} files", files.len())
                };
                let ids = features.iter().map(|feature| feature["id"].as_u64());
                assert!(ids.eq((0..features.len() as u64).map(Some)));
                let of = |f: &Value| {
                    let mut properties = f["properties"].clone();
                    let number = properties.as_object_mut().unwrap().remove("id");
                    assert_eq!(number.as_ref(), f.get("id"));
                    format!("{} {properties}", f["geometry"])
                };
                let mut all: Vec<String> = features.iter().map(of).collect();
                all.sort_unstable();
                all
            };
            let one = run(0, 2);
            assert_eq!(one.len(), count, "{cloud} {stage}");
            assert!(one.is_sorted_by(|a, b| a < b), "{cloud} {stage}");
            assert_eq!(one[0].contains("Intensity"), before.is_empty());
            for (chunk, threads) in [(50, 1), (50, 8), (100, 1), (100, 3), (100, 8)] {
                assert!(
                    run(chunk, threads) == one,
                    "{cloud} {stage}, {chunk} m, {threads} threads"
                );
            }
        }
    }
}
