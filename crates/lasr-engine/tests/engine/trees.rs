//! Trees as a product, a stage with two connections, and the numbers of the trees of a
//! run (ST-30, ST-32, EN-1, EN-15, EN-23): stages of the tests in the places of
//! `local_maximum` and of `region_growing`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasr_core::{PointCloud, RasterView, flags};
use lasr_engine::engine::{Connectable, Ended, Engine, Execute, Needs, Own, StageChunk, StageRun};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{ConnectKey, ProductKind};
use lasr_engine::plan;
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use lasr_engine::trees::{Finals, Tree, TreeKey, Trees};
use serde_json::{Value, json};

use super::made::{Dir, Hooked, Input, no_files, pool, run, text, tiles};

/// What went by, by the places of the chunks.
#[derive(Default)]
struct Seen {
    /// The trees that a chunk owns.
    owned: Mutex<BTreeMap<usize, Vec<TreeKey>>>,
    /// The numbers of all trees that it sees, with whether it owns them.
    numbers: Mutex<BTreeMap<(usize, TreeKey), (bool, u32)>>,
}

/// Finds "trees": some points, chosen by where they are, the first of each place.
struct Finder<'t>(&'t Seen);

/// What a stage of the test does wrong.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrong {
    Nothing,
    /// The trees are of another type.
    Type,
    /// The numbers are not asked for before.
    Unasked,
    /// They are asked for by the key of the raster.
    Raster,
    /// Nothing, but it says that it holds a lot for the run.
    Grown,
}

fn trees_of(points: &PointCloud) -> Vec<Tree> {
    let mut found: Vec<Tree> = Vec::new();
    let [x, y, z] = points.schema().coordinates();
    let mut keys = BTreeSet::new();
    let mut each = |i: usize, east: f64, north: f64| {
        let mixed = (east * 100.0).round() * 31.0 + (north * 100.0).round();
        let key = TreeKey::of_point(east, north);
        if mixed.rem_euclid(2.0) == 0.0 && keys.insert(key) {
            let height = z.coordinate(points.z()[i]);
            found.push(Tree {
                key,
                place: [east, north, height],
                height,
                is_owned: points.flags()[i] & flags::BUFFERED == 0,
            });
        }
    };
    if let Some(places) = points.source_places() {
        places.for_each(0..points.len(), each);
    } else {
        for i in 0..points.len() {
            each(i, x.coordinate(points.x()[i]), y.coordinate(points.y()[i]));
        }
    }
    found
}

impl Execute for Finder<'_> {
    type State = Vec<Tree>;
    type Part = Vec<Tree>;
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<Vec<Tree>, Error> {
        Ok(Vec::new())
    }

    fn points(&self, _: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Vec<Tree>, Error> {
        Ok(trees_of(points))
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut Vec<Tree>,
        part: Vec<Tree>,
    ) -> Result<(), Error> {
        state.extend(part);
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, state: Vec<Tree>) -> Result<(), Error> {
        let owned = state.iter().filter(|tree| tree.is_owned);
        let owned = owned.map(|tree| tree.key).collect();
        let place = chunk.plan().place();
        self.0.owned.lock().unwrap().insert(place, owned);
        chunk.give(Trees::new(state))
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

/// Trees of a type of its own.
struct Others;

impl Connectable for Others {
    fn kind(&self) -> ProductKind {
        ProductKind::Trees
    }

    fn held(&self) -> usize {
        0
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        None
    }
}

/// Does at the end and at the commit of a chunk what the test wants.
type Then<'t> = &'t (dyn Fn(&'static str, usize) -> Result<(), Error> + Sync);

/// Writes the numbers of trees into "cells".
struct Grower<'t> {
    seen: &'t Seen,
    wrong: Wrong,
    /// So many trees that no other chunk sees get a number in the first.
    more: usize,
    then: Then<'t>,
}

/// A cell: a tree, whether the chunk owns it, and its provisional number.
type Cells = Vec<(TreeKey, bool, u32)>;

impl Execute for Grower<'_> {
    type State = ();
    type Part = ();
    type Output = Cells;
    type Sum = Vec<(usize, Cells)>;

    fn grown(&self) -> u64 {
        match self.wrong {
            Wrong::Grown => 1 << 30,
            _ => 0,
        }
    }

    fn numbers(&self) -> Option<ConnectKey> {
        match self.wrong {
            Wrong::Unasked => None,
            Wrong::Raster => Some(ConnectKey::Connect1),
            _ => Some(ConnectKey::Connect2),
        }
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<Cells, Error> {
        assert_eq!(chunk.connected_raster(ConnectKey::Connect1)?.bands(), 1);
        assert!(chunk.connected_raster(ConnectKey::Connect2).is_err());
        assert!(chunk.connected::<Trees>(ConnectKey::Connect1).is_err());
        assert!(chunk.connected::<Trees>(ConnectKey::Connect).is_err());
        let trees: &Trees = chunk.connected(ConnectKey::Connect2)?;
        let place = chunk.plan().place();
        let numbers = chunk.numbers(ConnectKey::Connect2)?;
        if place == 0 {
            let more = (0..self.more).map(|i| Tree {
                key: TreeKey::of_point(-1.0, i as f64),
                place: [0.0; 3],
                height: 0.0,
                is_owned: false,
            });
            numbers.provisional(place, &more.collect::<Vec<_>>())?;
        }
        (self.then)("end", place)?;
        let all = trees.all();
        let provisional = numbers.provisional(place, all)?;
        let cells = all.iter().zip(provisional);
        Ok(cells
            .map(|(tree, number)| (tree.key, tree.is_owned, number))
            .collect())
    }

    fn commit(&self, chunk: &StageChunk<'_>, _: &mut Cells) -> Result<(), Error> {
        (self.then)("commit", chunk.plan().place())
    }

    fn merge(&self, chunk: &StageChunk<'_>, cells: &mut Cells) -> Result<(), Error> {
        let shown: Vec<u32> = cells.iter().map(|cell| cell.2).collect();
        chunk.numbers(ConnectKey::Connect2)?.show(&shown);
        Ok(())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Self::Sum,
        chunk: &plan::Chunk,
        cells: Option<Cells>,
    ) -> Result<(), Error> {
        sum.extend(cells.map(|cells| (chunk.place(), cells)));
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Self::Sum) -> Result<(), Error> {
        let finals: Finals = run.numbers(ConnectKey::Connect2)?.finals()?;
        let mut seen = self.seen.numbers.lock().unwrap();
        for (place, cells) in sum.drain(..) {
            for (key, is_owned, provisional) in cells {
                let number = finals.of(provisional).expect("a tree that is shown");
                seen.insert((place, key), (is_owned, number));
            }
        }
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, _: Self::Sum) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// The two stages, behind a raster that `rasterize` makes.
fn stages() -> Value {
    json!([
        {"algoname": "rasterize", "res": 2, "method": "max", "uid": "r"},
        {"algoname": "local_maximum", "ws": 1, "uid": "t"},
        {"algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": 10},
    ])
}

/// Runs them on, whatever chunk fails.
fn ran(input: &Input, threads: usize, seen: &Seen, wrong: Wrong, then: Then<'_>) -> Ended {
    let plan = input.plan();
    // Behind the raster, which takes one stage or two.
    let of_trees = plan.pipeline().stages().len() - 2;
    let engine = Engine::with(&plan, |setup| match setup.index() {
        at if at < of_trees => None,
        at if at == of_trees && wrong == Wrong::Type => Some(Own::new(Hooked {
            needs: Needs::default(),
            call: &|call, chunk| match call {
                "end" => chunk.unwrap().give(Others),
                _ => Ok(()),
            },
        })),
        at if at == of_trees => {
            assert!(setup.is_taken());
            Some(Own::new(Finder(seen)))
        }
        _ => {
            let from = |key| setup.connection(key).map(|from| (from.stage, from.kind));
            assert_eq!(from(ConnectKey::Connect), None);
            assert_eq!(
                from(ConnectKey::Connect1),
                Some((of_trees - 1, ProductKind::Raster))
            );
            assert_eq!(
                from(ConnectKey::Connect2),
                Some((of_trees, ProductKind::Trees))
            );
            Some(Own::new(Grower {
                seen,
                wrong,
                more: 0,
                then,
            }))
        }
    });
    let (pool, files) = (pool(threads), no_files());
    run(engine.unwrap(), &pool, &files, |s| s.keep_going = true)
}

/// The numbers that ST-30 asks for: the features of the chunks that did not fail, in their
/// order, and after them the other trees that are seen, by their keys.
fn expected(seen: &Seen, failed: Option<usize>) -> BTreeMap<TreeKey, u32> {
    let mut all = BTreeMap::new();
    for (place, owned) in &*seen.owned.lock().unwrap() {
        for key in owned.iter().filter(|_| Some(*place) != failed) {
            let next = all.len() as u32;
            assert_eq!(all.insert(*key, next), None, "a tree of two chunks");
        }
    }
    let shown = seen.numbers.lock().unwrap();
    let others: BTreeSet<TreeKey> = shown.keys().map(|(_, key)| *key).collect();
    for key in others {
        let next = all.len() as u32;
        all.entry(key).or_insert(next);
    }
    all
}

/// ST-30, EN-40: the same for every number of threads and any order in which the chunks
/// end, also when one fails.
#[test]
fn numbers_are_those_of_the_features() {
    let input = Input::new(&tiles(), &json!({"chunk": 20}), &stages());
    let count = input.plan().chunks().len();
    assert!(count > 8, "{count}");
    let mut failed = None;
    for _ in 0..2 {
        let mut first: Option<BTreeMap<_, _>> = None;
        for (threads, is_turned) in [(1, false), (2, true), (8, false), (8, true)] {
            let seen = Seen::default();
            let ended = AtomicUsize::new(0);
            let then = |call: &'static str, place: usize| {
                if call == "commit" {
                    ended.fetch_add(1, SeqCst);
                    return match Some(place) == failed {
                        true => Err(Error::Stage("it fails".into())),
                        false => Ok(()),
                    };
                }
                // Another chunk ends before each first of two, if there is one by then.
                let (start, before) = (Instant::now(), ended.load(SeqCst));
                let waits = is_turned && place.is_multiple_of(2) && place + 1 < count;
                while waits
                    && ended.load(SeqCst) == before
                    && start.elapsed() < Duration::from_millis(100)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            };
            let ended = ran(&input, threads, &seen, Wrong::Nothing, &then);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let expected = expected(&seen, failed);
            let numbers = seen.numbers.into_inner().unwrap();
            for ((place, key), (_, number)) in &numbers {
                assert_eq!(number, &expected[key], "{place} {key:?}");
                assert_ne!(Some(*place), failed);
            }
            // Crowns of trees of other chunks, those of the one that failed too.
            assert!(numbers.values().any(|(is_owned, _)| !is_owned));
            let owned = seen.owned.into_inner().unwrap();
            let last = owned.iter().filter(|(place, _)| Some(**place) != failed);
            let features: usize = last.map(|(_, keys)| keys.len()).sum();
            let is_beyond = |&(_, number): &(bool, u32)| number as usize >= features;
            assert_eq!(numbers.values().any(is_beyond), failed.is_some());
            assert_eq!(*first.get_or_insert(numbers.clone()), numbers, "{threads}");
        }
        // Then a chunk fails whose trees others see.
        let first = first.unwrap();
        let mut owned = first.iter().filter(|(_, (is_owned, _))| *is_owned);
        failed = owned.find_map(|((place, key), _)| {
            let of_others = |((other, k), _): (&(usize, TreeKey), _)| other != place && k == key;
            first.iter().any(of_others).then_some(*place)
        });
        assert!(failed.is_some());
    }
}

/// D345, D385: two files hold the same points, and each is a chunk. A tree has one key in
/// both and one owner, the chunk of the first file, and its crown one number.
#[test]
fn a_point_of_two_sources_is_one_tree() {
    let dir = Dir::new();
    let files = ["a.las", "b.las"].map(|name| dir.text(name));
    for file in &files {
        std::fs::copy(&tiles()[0], file).unwrap();
    }
    let input = Input::new(&files, &json!({}), &stages());
    assert_eq!(input.plan().chunks().len(), 2);
    for threads in [1, 2] {
        let seen = Seen::default();
        let ended = ran(&input, threads, &seen, Wrong::Nothing, &|_, _| Ok(()));
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let expected = expected(&seen, None);
        let owned = seen.owned.into_inner().unwrap();
        assert!(!owned[&0].is_empty() && owned[&1].is_empty());
        let numbers = seen.numbers.into_inner().unwrap();
        for ((_, key), (_, number)) in &numbers {
            assert_eq!(*number, expected[key]);
        }
        for key in &owned[&0] {
            assert_eq!(numbers[&(0, *key)].1, numbers[&(1, *key)].1);
        }
    }
}

/// A pipeline of the two stages over the tiles, with these circles.
fn circles(circles: &[[f64; 3]]) -> Input {
    let of = |at: usize| -> Vec<f64> { circles.iter().map(|circle| circle[at]).collect() };
    let mut document: Value =
        serde_json::from_slice(&text(&tiles(), &json!({}), &stages())).unwrap();
    document["pipeline"][1] = json!({"algoname": "reader", "xcenter": of(0), "ycenter": of(1),
        "radius": of(2)});
    Input::of(document.to_string().as_bytes())
}

/// D408: queries overlap, and a tree that two chunks own is one tree with one number, the
/// first, in each chunk that sees it. Without the first chunk it is one of the second.
#[test]
fn a_tree_of_two_queries_has_one_number() {
    let input = circles(&[
        [1050.0, 2050.0, 30.0],
        [1060.0, 2050.0, 30.0],
        [1050.0, 2090.0, 12.0],
    ]);
    for failed in [None, Some(0)] {
        let mut first = None;
        for threads in [1, 2, 8] {
            let seen = Seen::default();
            let then = |call: &'static str, place: usize| match call == "commit" {
                true if Some(place) == failed => Err(Error::Stage("it fails".into())),
                _ => Ok(()),
            };
            let ended = ran(&input, threads, &seen, Wrong::Nothing, &then);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let owned = seen.owned.into_inner().unwrap();
            let numbers = seen.numbers.into_inner().unwrap();
            let mut firsts = BTreeMap::new();
            let mut repeats = 0;
            for (place, keys) in &owned {
                for key in keys.iter().filter(|_| Some(*place) != failed) {
                    let next = firsts.len() as u32;
                    repeats += usize::from(firsts.contains_key(key));
                    let number = *firsts.entry(*key).or_insert(next);
                    assert_eq!(numbers[&(*place, *key)], (true, number));
                }
            }
            assert_eq!(repeats > 0, failed.is_none(), "none is in two circles");
            let mut others = 0;
            for ((_, key), (is_owned, number)) in &numbers {
                match firsts.get(key) {
                    Some(first) => {
                        assert_eq!(number, first);
                        others += usize::from(!is_owned);
                    }
                    None => assert!(*number as usize >= firsts.len()),
                }
            }
            assert!(others > 0 || failed.is_some(), "none is in another buffer");
            assert_eq!(*first.get_or_insert(numbers.clone()), numbers, "{threads}");
        }
    }
}

/// D408: files that are run alone have trees of their own, also of the same points.
#[test]
fn a_tree_of_two_files_alone_has_two_numbers() {
    let dir = Dir::new();
    let copy = dir.text("copy.las");
    std::fs::copy(&tiles()[0], &copy).unwrap();
    let files = [tiles()[0].clone(), copy];
    let input = Input::new(&files, &json!({"independent_files": true}), &stages());
    for threads in [1, 2] {
        let seen = Seen::default();
        let ended = ran(&input, threads, &seen, Wrong::Nothing, &|_, _| Ok(()));
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let owned = seen.owned.into_inner().unwrap();
        let numbers = seen.numbers.into_inner().unwrap();
        assert!(!owned[&0].is_empty() && owned[&0] == owned[&1]);
        let all = owned
            .iter()
            .flat_map(|(place, keys)| keys.iter().map(|key| (*place, *key)));
        for (next, of) in all.enumerate() {
            assert_eq!(numbers[&of], (true, next as u32));
        }
    }
}

/// A copy of a LAS file whose points lie so far to the east.
fn moved(dir: &Dir, from: &str, name: &str, east: f64) -> String {
    let mut bytes = std::fs::read(from).unwrap();
    // The offset of X, and its largest and smallest value.
    for at in [155, 179, 187] {
        let old = f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        bytes[at..at + 8].copy_from_slice(&(old + east).to_le_bytes());
    }
    let path = dir.text(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// D385: the keys of trees are the places in the sources, whatever makes the raster beside
/// them: a chunk whose first file has another offset rounds the points of the second, and
/// knows their trees by the same keys.
#[test]
fn keys_are_the_same_where_files_have_two_offsets() {
    let dir = Dir::new();
    let east = moved(&dir, &tiles()[1], "east.las", 0.004);
    let files = [tiles()[0].clone(), east];
    let raster = dir.text("max.tif");
    let written = Input::new(
        &files,
        &json!({}),
        &json!([{"algoname": "rasterize", "res": 2, "method": "max", "output": raster}]),
    );
    let plan = written.plan();
    let made = OutputFiles::new(false, None).unwrap();
    let ended = run(Engine::new(&plan).unwrap(), &pool(2), &made, |_| ());
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let mesh = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "m"});
    for before in [
        json!([{"algoname": "rasterize", "res": 2, "method": "max", "uid": "r"}]),
        json!([mesh, {"algoname": "rasterize", "res": 2, "connect": "m", "uid": "r"}]),
        json!([{"algoname": "load_raster", "file": raster, "uid": "r"}]),
    ] {
        for tops in [
            json!({"algoname": "local_maximum", "ws": 1, "uid": "t"}),
            json!({"algoname": "local_maximum", "ws": 1, "uid": "t", "connect": "r"}),
        ] {
            let mut stages = before.as_array().unwrap().clone();
            stages.push(tops);
            stages.push(
                json!({"algoname": "region_growing", "connect1": "r", "connect2": "t",
                "max_cr": 10}),
            );
            for catalog in [json!({}), json!({"chunk": 20})] {
                let input = Input::new(&files, &catalog, &json!(stages));
                let seen = Seen::default();
                let ended = ran(&input, 4, &seen, Wrong::Nothing, &|_, _| Ok(()));
                assert!(ended.error.is_none(), "{:?}", ended.message);
                let of_run = expected(&seen, None);
                let owned: usize = seen.owned.lock().unwrap().values().map(Vec::len).sum();
                // A ghost would be a tree that no chunk owns.
                assert_eq!(of_run.len(), owned, "{catalog} {stages:?}");
                let numbers = seen.numbers.into_inner().unwrap();
                assert!(numbers.values().any(|(is_owned, _)| !is_owned));
                for ((_, key), (_, number)) in &numbers {
                    assert_eq!(*number, of_run[key]);
                }
            }
        }
    }
}

/// EN-15: the need of a stage comes on top of the larger one of the two that it takes
/// from, the example of ST-30 among them.
#[test]
fn the_needs_of_both_connections_add_up() {
    for (res, ws, on_raster, width) in
        [(1, 5, false, 22.5), (3, 1, false, 23.0), (1, 5, true, 24.5)]
    {
        let mut tops = json!({"algoname": "local_maximum", "ws": ws, "uid": "t"});
        if on_raster {
            tops["connect"] = json!("r");
        }
        let stages = json!([
            {"algoname": "rasterize", "res": res, "method": "max", "uid": "r"},
            tops,
            {"algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": 20},
        ]);
        let input = Input::new(&tiles(), &json!({"chunk": 50}), &stages);
        assert_eq!(input.plan().chunks().buffer().width(), width, "{res} {ws}");
    }
}

/// What a stage of the program does wrong is told with its name.
#[test]
fn defects_are_told() {
    let input = Input::new(&tiles(), &json!({}), &stages());
    for (wrong, stage, reason) in [
        (Wrong::Type, "local_maximum", "trees"),
        (Wrong::Unasked, "region_growing", "did not ask for"),
        (Wrong::Raster, "region_growing", "the numbers of no trees"),
    ] {
        let ended = ran(&input, 2, &Seen::default(), wrong, &|_, _| Ok(()));
        let message = ended.message.unwrap();
        assert!(
            message.contains(stage) && message.contains(reason),
            "{message}"
        );
    }
}

/// Until the stages are there, a run that has them is refused before it reads a point.
#[test]
fn the_stage_of_crowns_is_refused_until_it_is_there() {
    let input = Input::new(&tiles(), &json!({}), &stages());
    let plan = input.plan();
    let refused = Engine::new(&plan).err().unwrap().to_string();
    let expected = "'region_growing': this version of lasr-rs does not run this stage yet";
    assert!(refused.contains(expected), "{refused}");
}

/// EN-23: the table of the numbers takes room of the chunks as it grows.
#[test]
fn the_numbers_hold_chunks_back() {
    let input = Input::new(&tiles(), &json!({"chunk": 20}), &stages());
    let plan = input.plan();
    // More than the first that start at once.
    let from = 10;
    assert!(plan.chunks().len() > 2 * from);
    // A stage can hold as much itself.
    for (more, wrong, is_alone) in [
        (0, Wrong::Nothing, false),
        (400_000, Wrong::Nothing, true),
        (0, Wrong::Grown, true),
    ] {
        let seen = Seen::default();
        let filled = AtomicBool::new(false);
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let until = |is_so: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !is_so() && start.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let then = |call: &'static str, place: usize| {
            match (call, place) {
                ("end", 0) => filled.store(true, SeqCst),
                ("end", _) if place >= from => {
                    most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                    if !is_alone && place == from {
                        until(&|| most.load(SeqCst) > 1);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                ("end", _) => until(&|| filled.load(SeqCst)),
                (_, place) if place >= from => {
                    now.fetch_sub(1, SeqCst);
                }
                _ => {}
            }
            Ok(())
        };
        let engine = Engine::with(&plan, |setup| match setup.index() {
            2 => Some(Own::new(Finder(&seen))),
            3 => Some(Own::new(Grower {
                seen: &seen,
                wrong,
                more,
                then: &then,
            })),
            _ => None,
        });
        let (pool, files) = (pool(4), no_files());
        let ended = run(engine.unwrap(), &pool, &files, |s| s.budget = 16 << 20);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert_eq!(most.load(SeqCst) == 1, is_alone, "{}", most.load(SeqCst));
    }
}
