//! Vector files that a stage writes on the engine: one for the run or one for each chunk,
//! whatever the threads, and what is left of a run that does not end well.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../../fuzz/src/budget.rs"]
#[allow(dead_code)]
mod budget;
mod flatgeobuf;
#[path = "../../../../fuzz/src/flatgeobuf.rs"]
#[allow(dead_code)]
mod fuzz_flatgeobuf;
#[path = "../../../../fuzz/src/geopackage.rs"]
#[allow(dead_code)]
mod fuzz_geopackage;
#[path = "../../../lasrust-io/tests/golden/mod.rs"]
mod golden;
mod hulls;
#[allow(dead_code)]
#[path = "../engine/made.rs"]
mod made;
#[allow(dead_code)]
#[path = "../../src/plan/random.rs"]
mod random;
#[path = "../../../../fuzz/src/vectors.rs"]
#[allow(dead_code)]
mod vectors;

use std::sync::Arc;

use lasrust_core::PointCloud;
use lasrust_core::flags::{BUFFERED, REMOVED};
use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasrust_engine::engine::{
    Ended, Engine, Execute, Needs, Own, Settings, Setup, StageChunk, StageRun,
};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::Operation;
use lasrust_engine::plan;
use lasrust_engine::platform::Signal;
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::{Error, Ordered, WAITING_MEMORY};
use lasrust_engine::trees::TreeKey;
use lasrust_engine::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};
use serde_json::{Value, json};

use made::{Dir, Input, data, no_files, pool, run};

/// Where a stage of the tests fails, after it gave its features.
type Fails = fn(usize) -> Result<(), Error>;

/// Writes a point for each core point that its chunk keeps, in the place of the `rasterize`
/// of a pipeline.
struct Tops {
    vectors: VectorOutput,
    numbers: Numbers,
    /// Whether a chunk, by its place, has features.
    has: fn(usize) -> bool,
    fails: Fails,
    /// Loses what a chunk gave.
    forgets: bool,
    /// Gives a feature that is none of the layer first, and goes on after the error.
    spoils: bool,
    /// The chunk in the place of whose file a directory comes.
    blocked: Option<usize>,
    /// How often each feature is given.
    times: usize,
    /// Is told when the end of the file of the run begins, and what that gave.
    end: Option<&'static flatgeobuf::End>,
}

fn layer(has_z: bool) -> Layer {
    let fields = vec![Field {
        name: "chunk".into(),
        field_type: FieldType::Integer,
    }];
    Layer::new("layer", GeometryType::Point, has_z, fields, None).unwrap()
}

impl Tops {
    fn new(setup: &Setup<'_, '_>, numbers: Numbers) -> Self {
        let vectors = VectorOutput::new(setup.plan(), setup.index(), layer(true), numbers);
        Self {
            vectors: vectors.unwrap().unwrap(),
            numbers,
            has: |_| true,
            fails: |_| Ok(()),
            forgets: false,
            spoils: false,
            blocked: None,
            times: 1,
            end: None,
        }
    }
}

impl Execute for Tops {
    type State = ChunkVectors;
    type Part = Vec<(TreeKey, Feature)>;
    type Output = VectorsOfChunk;
    type Sum = VectorSum;

    fn needs(&self, threads: usize) -> Needs {
        self.vectors.needs(threads, 1)
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        self.vectors.prepare(files)
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        self.vectors.sink()
    }

    fn grown(&self) -> u64 {
        self.vectors.grown()
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<ChunkVectors, Error> {
        Ok(ChunkVectors::default())
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Vec<(TreeKey, Feature)>, Error> {
        let place = chunk.plan().place();
        if !(self.has)(place) {
            return Ok(Vec::new());
        }
        let core = |i: &usize| points.flags()[*i] & (BUFFERED | REMOVED) == 0;
        let feature = |i| {
            let [x, y, z] = points.schema().coordinates();
            let x = x.coordinate(points.x()[i]);
            let y = y.coordinate(points.y()[i]);
            let z = z.coordinate(points.z()[i]);
            let feature = Feature {
                id: None,
                geometry: Geometry::Point(Position::with_z(x, y, z)),
                values: vec![FieldValue::Integer(place as i64)],
            };
            (TreeKey::of_point(x, y), feature)
        };
        // A "tree" for each place.
        let mut seen = std::collections::HashSet::new();
        let all = (0..points.len()).filter(core).map(feature);
        let all = all.filter(|(key, _)| seen.insert(*key));
        Ok(all.flat_map(|tree| vec![tree; self.times]).collect())
    }

    fn take(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        features: Vec<(TreeKey, Feature)>,
    ) -> Result<(), Error> {
        let mut add = |trees: Vec<(TreeKey, Feature)>| match self.numbers {
            Numbers::OfRun => self.vectors.add_trees(chunk, state, trees),
            Numbers::None => {
                let features = trees.into_iter().map(|(_, feature)| feature);
                self.vectors.add(chunk, state, features.collect())
            }
        };
        if self.spoils {
            let mut spoilt = features.clone();
            spoilt.iter_mut().for_each(|(_, f)| f.values.clear());
            let _ = add(spoilt);
            let _ = add(features);
            return Ok(());
        }
        add(features)
    }

    fn end(&self, chunk: &StageChunk<'_>, state: ChunkVectors) -> Result<VectorsOfChunk, Error> {
        let place = chunk.plan().place();
        (self.fails)(place)?;
        if self.blocked == Some(place) {
            std::fs::create_dir(chunk.output().unwrap().target()).unwrap();
        }
        if self.forgets {
            return Ok(VectorsOfChunk::default());
        }
        self.vectors.end(chunk, state)
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut VectorsOfChunk) -> Result<(), Error> {
        self.vectors.commit(output)
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut VectorSum,
        _: &plan::Chunk,
        output: Option<VectorsOfChunk>,
    ) -> Result<(), Error> {
        self.vectors.join(run, sum, output)
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut VectorSum) -> Result<(), Error> {
        match self.end {
            Some(end) => end.watch(|| self.vectors.finish(run, sum)),
            None => self.vectors.finish(run, sum),
        }
    }

    fn result(&self, run: &StageRun<'_>, sum: VectorSum) -> Result<Option<StageResult>, Error> {
        let files = self.vectors.result(run, sum)?;
        Ok(Some(StageResult::Vectors { key: "tops", files }))
    }
}

/// The stage whose place that of the tests takes: one with an output of any name.
fn writer(dir: &Dir, output: &str) -> Value {
    json!([{"algoname": "rasterize", "res": 1, "method": ["max"], "output": dir.text(output)}])
}

/// Runs these stages of the tests, each changed by its place among them, in chunks of 40 m.
fn write_all(
    stages: &Value,
    threads: usize,
    numbers: Numbers,
    keep_going: bool,
    change: impl Fn(usize, &mut Tops),
) -> Ended {
    let files = [data("synthetic/edges/tiles")];
    let input = Input::new(&files, &json!({"chunk": 40}), stages);
    write_input(&input, stages, threads, numbers, keep_going, change)
}

/// The same over any input with these stages.
fn write_input(
    input: &Input,
    stages: &Value,
    threads: usize,
    numbers: Numbers,
    keep_going: bool,
    change: impl Fn(usize, &mut Tops),
) -> Ended {
    write_until(input, stages, threads, numbers, keep_going, change, &|| {
        None
    })
}

/// The same, which a signal can stop.
fn write_until(
    input: &Input,
    stages: &Value,
    threads: usize,
    numbers: Numbers,
    keep_going: bool,
    change: impl Fn(usize, &mut Tops),
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Ended {
    let plan = input.plan();
    let first = plan.pipeline().stages().len() - stages.as_array().unwrap().len();
    let engine = Engine::with(&plan, |setup| {
        let is_writer = matches!(setup.stage().operation(), Operation::Rasterize { .. });
        is_writer.then(|| {
            let mut stage = Tops::new(setup, numbers);
            change(setup.index() - first, &mut stage);
            Own::new(stage)
        })
    });
    let files = no_files();
    run(
        engine.unwrap(),
        &pool(threads),
        &files,
        |settings: &mut Settings<'_>| {
            settings.keep_going = keep_going;
            settings.interrupted = interrupted;
        },
    )
}

/// Runs one stage of the tests, which writes `output`.
fn write(
    dir: &Dir,
    output: &str,
    threads: usize,
    numbers: Numbers,
    keep_going: bool,
    change: fn(&mut Tops),
) -> Ended {
    let change = |_: usize, stage: &mut Tops| change(stage);
    write_all(&writer(dir, output), threads, numbers, keep_going, change)
}

fn unchanged(_: &mut Tops) {}

fn features(text: &str) -> Vec<Value> {
    let file: Value = serde_json::from_str(text).unwrap();
    file["features"].as_array().unwrap().clone()
}

fn chunk_of(feature: &Value) -> u64 {
    feature["properties"]["chunk"].as_u64().unwrap()
}

/// The files of an ended run, as its result lists them.
fn listed(ended: &Ended) -> Vec<String> {
    match &ended.results[..] {
        [StageResult::Vectors { files, .. }] => files.clone(),
        other => panic!("{other:?}"),
    }
}

fn is_well(ended: &Ended) {
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert!(ended.failed.is_empty(), "{:?}", ended.failed);
}

#[test]
fn the_file_of_the_run_is_the_same_for_every_thread_count() {
    for numbers in [Numbers::None, Numbers::OfRun] {
        let mut first: Option<String> = None;
        for threads in [1, 2, 8] {
            let dir = Dir::new();
            std::fs::write(dir.text("all.geojson"), "an earlier file, which is longer").unwrap();
            let ended = write(&dir, "all.geojson", threads, numbers, false, unchanged);
            is_well(&ended);
            assert_eq!(listed(&ended), [dir.text("all.geojson")]);
            assert_eq!(dir.names(), ["all.geojson"]);
            let text = dir.read("all.geojson");
            let found = features(&text);
            assert!(found.len() > 100);
            assert!(found.is_sorted_by_key(chunk_of));
            assert!(chunk_of(found.last().unwrap()) > 1);
            for (place, feature) in (0_u64..).zip(&found) {
                match numbers {
                    Numbers::None => assert_eq!(feature.get("id"), None),
                    Numbers::OfRun => assert_eq!(feature["id"], place),
                }
            }
            assert_eq!(*first.get_or_insert_with(|| text.clone()), text);
        }
    }
}

/// Together they hold the features of the file of the run, with the same numbers, and a
/// chunk without a feature has a file without one, as in lasR.
#[test]
fn files_of_chunks_hold_what_the_file_of_the_run_holds() {
    fn some(stage: &mut Tops) {
        stage.has = |place| place != 1;
    }
    for numbers in [Numbers::None, Numbers::OfRun] {
        let one = Dir::new();
        is_well(&write(&one, "all.geojson", 2, numbers, false, some));
        let all = features(&one.read("all.geojson"));
        for threads in [1, 8] {
            let dir = Dir::new();
            let ended = write(&dir, "*_t.geojson", threads, numbers, false, some);
            is_well(&ended);
            let files = listed(&ended);
            assert!(files.len() > 2);
            assert_eq!(dir.names().len(), files.len());
            let read = |file: &String| features(&std::fs::read_to_string(file).unwrap());
            let each: Vec<Vec<Value>> = files.iter().map(read).collect();
            assert_eq!(each[1], [Value::Null; 0]);
            for (place, of_chunk) in (0..).zip(&each) {
                assert!(of_chunk.iter().all(|f| chunk_of(f) == place));
            }
            assert_eq!(each.concat(), all);
        }
    }
}

#[test]
fn a_run_without_a_feature_writes_a_file_of_none() {
    let dir = Dir::new();
    std::fs::write(dir.text("all.geojson"), "an earlier file").unwrap();
    let none = |stage: &mut Tops| stage.has = |_| false;
    let ended = write(&dir, "all.geojson", 2, Numbers::OfRun, false, none);
    is_well(&ended);
    assert_eq!(listed(&ended).len(), 1);
    assert_eq!(features(&dir.read("all.geojson")), [Value::Null; 0]);
}

fn third(place: usize) -> Result<(), Error> {
    match place {
        2 => Err(Error::Stage("a stage failed".into())),
        _ => Ok(()),
    }
}

#[test]
fn a_run_that_fails_leaves_the_files_of_whole_chunks_alone() {
    let fails = |stage: &mut Tops| stage.fails = third;
    for numbers in [Numbers::None, Numbers::OfRun] {
        let dir = Dir::new();
        std::fs::write(dir.text("all.geojson"), "an earlier file").unwrap();
        let ended = write(&dir, "all.geojson", 2, numbers, false, fails);
        assert!(ended.error.is_some());
        assert_eq!(dir.names(), ["all.geojson"]);
        assert_eq!(dir.read("all.geojson"), "an earlier file");

        // One chunk after the other.
        let dir = Dir::new();
        let ended = write(&dir, "*_t.geojson", 1, numbers, false, fails);
        assert!(ended.error.is_some());
        let left = dir.names();
        // Those after the third may have ended before it on one thread too.
        let of = |place: usize| {
            let end = format!("_{place}_t.geojson");
            left.iter().find(|file| file.ends_with(&end))
        };
        assert_eq!(of(2), None);
        let mut next = 0;
        for place in 0..2 {
            for feature in features(&dir.read(of(place).unwrap())) {
                assert!(numbers == Numbers::None || feature["id"] == next);
                next += 1;
            }
        }
        assert!(next > 0);
    }
}

/// What a chunk gave that failed is taken back (D212), and the numbers go on without it.
#[test]
fn a_run_that_keeps_going_writes_the_other_chunks() {
    let fails = |stage: &mut Tops| stage.fails = third;
    for numbers in [Numbers::None, Numbers::OfRun] {
        let one = Dir::new();
        let without = |stage: &mut Tops| stage.has = |place| place != 2;
        is_well(&write(&one, "all.geojson", 1, numbers, false, without));
        let wanted = one.read("all.geojson");
        for threads in [1, 8] {
            let dir = Dir::new();
            let ended = write(&dir, "all.geojson", threads, numbers, true, fails);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            assert_eq!(ended.failed.len(), 1);
            assert_eq!(dir.read("all.geojson"), wanted);

            let dir = Dir::new();
            let ended = write(&dir, "*_t.geojson", threads, numbers, true, fails);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let files = listed(&ended);
            assert_eq!(dir.names().len(), files.len());
            assert!(files.iter().all(|file| !file.ends_with("_2_t.geojson")));
            let read = |file: &String| features(&std::fs::read_to_string(file).unwrap());
            let all: Vec<Value> = files.iter().flat_map(read).collect();
            assert_eq!(all, features(&wanted));
        }
    }
}

/// Runs a stage of the tests over three queries that overlap.
fn write_queries(dir: &Dir, output: &str, threads: usize, fails: Fails) -> Ended {
    let queries = [
        [1050.0, 2050.0, 30.0],
        [1060.0, 2050.0, 30.0],
        [1055.0, 2070.0, 25.0],
    ];
    let of = |at: usize| queries.map(|circle: [f64; 3]| circle[at]);
    let stages = writer(dir, output);
    let files = [data("synthetic/edges/tiles")];
    let mut document: Value =
        serde_json::from_slice(&made::text(&files, &json!({}), &stages)).unwrap();
    document["pipeline"][1] = json!({"algoname": "reader", "xcenter": of(0),
        "ycenter": of(1), "radius": of(2)});
    let input = Input::of(document.to_string().as_bytes());
    assert_eq!(input.plan().chunks().len(), 3);
    let change = |_: usize, stage: &mut Tops| stage.fails = fails;
    write_input(&input, &stages, threads, Numbers::OfRun, true, change)
}

/// D408: a tree that several queries own has one number, that of its first feature, and is
/// once in the file of the run. When the first chunk fails, it is a tree of the next.
#[test]
fn a_tree_of_several_queries_is_there_once() {
    let fine: Fails = |_| Ok(());
    let first: Fails = |place| match place {
        0 => Err(Error::Stage("a stage failed".into())),
        _ => Ok(()),
    };
    let place = |feature: &Value| feature["geometry"]["coordinates"].to_string();
    // Its repeats go with it.
    let second: Fails = |place| match place {
        1 => Err(Error::Stage("a stage failed".into())),
        _ => Ok(()),
    };
    for (fails, failed) in [(fine, 0), (first, 1), (second, 1)] {
        for threads in [1, 4] {
            let dir = Dir::new();
            let ended = write_queries(&dir, "*_t.geojson", threads, fails);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            assert_eq!(ended.failed.len(), failed);
            let read = |file: &String| features(&std::fs::read_to_string(file).unwrap());
            let each: Vec<Value> = listed(&ended).iter().flat_map(read).collect();
            let mut numbers = std::collections::HashMap::new();
            let mut once = Vec::new();
            for feature in &each {
                let next = numbers.len();
                let number = *numbers.entry(place(feature)).or_insert(next);
                assert_eq!(feature["id"], number);
                if number == next {
                    once.push(feature.clone());
                }
            }
            assert!(once.len() > 10 && once.len() < each.len());

            let dir = Dir::new();
            let ended = write_queries(&dir, "all.geojson", threads, fails);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            assert_eq!(features(&dir.read("all.geojson")), once);
        }
    }
}

/// The first chunk has no core region, and so no file: features wait beside the first file
/// that there is.
#[test]
fn a_first_chunk_without_a_file_leaves_the_others_theirs() {
    let dir = Dir::new();
    let stages = writer(&dir, "*_t.geojson");
    let files = [data("synthetic/edges/tiles")];
    let mut document: Value =
        serde_json::from_slice(&made::text(&files, &json!({"buffer": 20}), &stages)).unwrap();
    document["pipeline"][1] = json!({"algoname": "reader", "xcenter": [985, 1050],
        "ycenter": [2050, 2050], "radius": [10, 20]});
    let input = Input::of(document.to_string().as_bytes());
    let plan = input.plan();
    let has_file: Vec<bool> = plan
        .chunks()
        .iter()
        .map(|chunk| chunk.core().bounds().is_some())
        .collect();
    assert_eq!(has_file, [false, true]);
    let ended = write_input(&input, &stages, 2, Numbers::OfRun, false, |_, _| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let files = listed(&ended);
    assert_eq!(files.len(), 1);
    let found = features(&std::fs::read_to_string(&files[0]).unwrap());
    assert!(!found.is_empty() && found[0]["id"] == 0);
}

/// What the last chunk wrote before it failed is cut from the end of the file.
#[test]
fn nothing_is_left_of_a_last_chunk_that_fails() {
    fn last(stage: &mut Tops) {
        stage.has = |place| place < 3;
        stage.fails = third;
    }
    for numbers in [Numbers::None, Numbers::OfRun] {
        let one = Dir::new();
        let without = |stage: &mut Tops| stage.has = |place| place < 2;
        is_well(&write(&one, "all.geojson", 1, numbers, false, without));
        let dir = Dir::new();
        let ended = write(&dir, "all.geojson", 2, numbers, true, last);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert_eq!(ended.failed.len(), 1);
        assert_eq!(dir.read("all.geojson"), one.read("all.geojson"));
    }
}

/// No file of a chunk has its name before every stage of the chunk has ended (EN-37).
#[test]
fn a_chunk_that_a_later_stage_fails_has_no_file() {
    for numbers in [Numbers::None, Numbers::OfRun] {
        for threads in [1, 8] {
            let dir = Dir::new();
            let mut stages = writer(&dir, "*_a.geojson");
            let later = writer(&dir, "*_b.geojson")[0].clone();
            stages.as_array_mut().unwrap().push(later);
            let change = |place: usize, stage: &mut Tops| {
                if place == 1 {
                    stage.fails = third;
                }
            };
            let ended = write_all(&stages, threads, numbers, true, change);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            assert_eq!(ended.failed.len(), 1);
            assert_eq!(ended.failed[0].files, [""; 0]);
            let [
                StageResult::Vectors { files: a, .. },
                StageResult::Vectors { files: b, .. },
            ] = &ended.results[..]
            else {
                panic!("{:?}", ended.results)
            };
            assert_eq!(a.len(), b.len());
            assert_eq!(dir.names().len(), 2 * a.len());
            let of_failed = |file: &String| file.contains("_2_");
            assert!(a.len() > 1 && !dir.names().iter().any(of_failed));
        }
    }
}

/// The run ends where a file with numbers of the run cannot be written, also when it keeps
/// going (D393), and says what is there; and so does one without (D419).
#[test]
fn a_file_of_a_chunk_that_cannot_be_written() {
    let blocked = |stage: &mut Tops| stage.blocked = Some(2);
    for threads in [1, 8] {
        let dir = Dir::new();
        let ended = write(&dir, "*_t.geojson", threads, Numbers::OfRun, true, blocked);
        assert!(ended.error.is_some() && ended.results.is_empty());
        let message = ended.message.unwrap();
        let names = dir.names();
        assert_eq!(names.len(), 3, "{names:?}");
        for part in [
            "_2_t.geojson'",
            "the run ends, since its features are numbered: of the chunks before 2 files are \
             there, the last '",
            "_1_t.geojson'",
        ] {
            assert!(message.contains(part), "{message}");
        }

        let dir = Dir::new();
        let ended = write(&dir, "*_t.geojson", threads, Numbers::None, true, blocked);
        assert!(ended.error.is_some() && ended.results.is_empty());
        assert!(ended.failed.is_empty());
        let (message, there) = (ended.message.unwrap(), dir.names().len() - 1);
        let count = match there {
            0 => "no file of a chunk is there".to_owned(),
            1 => "one file of a chunk is there".to_owned(),
            _ => format!("{there} files of chunks are there"),
        };
        assert!(message.contains("_2_t.geojson'"), "{message}");
        assert!(message.ends_with(&count), "{message}, {there}");
    }
}

/// The features may be missing for the failures alone (OQ-199).
#[test]
fn a_file_without_a_feature_after_failures_is_not_written() {
    let dir = Dir::new();
    std::fs::write(dir.text("all.geojson"), "an earlier file").unwrap();
    let all = |stage: &mut Tops| stage.fails = |_| Err(Error::Stage("a stage failed".into()));
    let ended = write(&dir, "all.geojson", 2, Numbers::OfRun, true, all);
    assert!(ended.error.is_none());
    assert_eq!(listed(&ended), [""; 0]);
    assert_eq!(dir.names(), ["all.geojson"]);
    assert_eq!(dir.read("all.geojson"), "an earlier file");
    let warnings = format!("{:?}", ended.report);
    assert!(
        warnings.contains("no chunk gave it a feature"),
        "{warnings}"
    );
}

/// A defect of a stage is found, and no file is written that lacks features.
#[test]
fn features_that_are_lost_are_an_error() {
    let dir = Dir::new();
    let forgets = |stage: &mut Tops| stage.forgets = true;
    let ended = write(&dir, "all.geojson", 2, Numbers::None, false, forgets);
    assert!(ended.error.is_some());
    assert_eq!(dir.names(), [""; 0]);

    // The files are there by then, whole.
    let dir = Dir::new();
    let ended = write(&dir, "*_t.geojson", 2, Numbers::OfRun, false, forgets);
    assert!(ended.error.is_some());

    let spoils = |stage: &mut Tops| stage.spoils = true;
    for output in ["all.geojson", "*_t.geojson"] {
        for numbers in [Numbers::None, Numbers::OfRun] {
            let dir = Dir::new();
            let ended = write(&dir, output, 2, numbers, false, spoils);
            assert!(ended.error.is_some());
            assert_eq!(dir.names(), [""; 0]);
        }
    }
}

/// What waits at an ordered output is reserved, and what a file gathers.
#[test]
fn a_stage_says_what_writing_takes() {
    let needs = |output: &str, numbers| {
        let dir = Dir::new();
        let stages = writer(&dir, output);
        let input = Input::new(
            &[data("synthetic/edges/tiles")],
            &json!({"chunk": 40}),
            &stages,
        );
        let plan = input.plan();
        let stage = plan.pipeline().stages().len() - 1;
        let made = VectorOutput::new(&plan, stage, layer(true), numbers);
        made.unwrap().unwrap().needs(4, 1)
    };
    for (output, numbers) in [
        ("all.geojson", Numbers::None),
        ("all.geojson", Numbers::OfRun),
        ("*_t.geojson", Numbers::OfRun),
    ] {
        let needs = needs(output, numbers);
        assert!(needs.run > WAITING_MEMORY && needs.chunk == 0);
        // Four threads encode pieces of 2,000 features, and one more waits.
        assert!(needs.point > 100 && needs.at_most > 5 * 2_000 * 100);
    }
    let of_chunks = needs("*_t.geojson", Numbers::None);
    assert!(of_chunks.run == 0 && of_chunks.chunk >= 1 << 20);
    // What the end of a FlatGeobuf or GeoPackage file takes: that of the run once nothing waits any more.
    let more = |name: &str, numbers| {
        let ends = ["geojson", "fgb", "gpkg"];
        let [text, binary, tables] = ends.map(|end| needs(&format!("{name}.{end}"), numbers));
        assert_eq!([tables.run, tables.chunk], [binary.run, binary.chunk]);
        [binary.run - text.run, binary.chunk - text.chunk]
    };
    assert_eq!(more("all", Numbers::OfRun), [0, 0]);
    assert_eq!(more("*_t", Numbers::OfRun), [8 << 20, 0]);
    assert_eq!(more("*_t", Numbers::None), [0, 8 << 20]);
}

/// The plan of a run refuses it too, before any stage is set up.
#[test]
fn a_run_with_another_format_has_no_plan() {
    let dir = Dir::new();
    let trees = json!([{"algoname": "local_maximum", "ws": 5, "output": dir.text("a.shp")}]);
    let input = Input::new(&[data("synthetic/edges/tiles")], &json!({}), &trees);
    let error = input.try_plan().err().unwrap().to_string();
    assert!(error.contains(".shp is no format"), "{error}");
}

#[test]
fn another_format_is_refused_with_the_list() {
    for (name, says) in [("a.shp", ".shp is no format"), ("a", "no extension")] {
        let dir = Dir::new();
        let stages = writer(&dir, name);
        let input = Input::new(&[data("synthetic/edges/tiles")], &json!({}), &stages);
        let plan = input.plan();
        let stage = plan.pipeline().stages().len() - 1;
        let made = VectorOutput::new(&plan, stage, layer(false), Numbers::None);
        let error = made.err().unwrap().to_string();
        assert!(error.contains(says), "{error}");
        assert!(
            error.contains("write .geojson (GeoJSON), .fgb (FlatGeobuf) or .gpkg (GeoPackage)"),
            "{error}"
        );
    }
}
