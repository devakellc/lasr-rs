//! Vector files that a stage writes on the engine: one for the run or one for each chunk,
//! whatever the threads, and what is left of a run that does not end well.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasr-io/tests/golden/mod.rs"]
mod golden;
#[allow(dead_code)]
#[path = "../engine/made.rs"]
mod made;

use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasr_core::PointCloud;
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasr_engine::engine::{
    Ended, Engine, Execute, Needs, Own, Settings, Setup, StageChunk, StageRun,
};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::Operation;
use lasr_engine::plan;
use lasr_engine::platform::Signal;
use lasr_engine::result::StageResult;
use lasr_engine::runner::{Error, Ordered};
use lasr_engine::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};
use lasr_io::Location;
use lasr_io::flatgeobuf::{FlatGeobufPlan, FlatGeobufWriter};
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
    /// How often each feature is given.
    times: usize,
    /// Notes when the end of a file begins, that of the chunk with this place or that of
    /// the run, and how it ended.
    stops: Option<(usize, &'static Mutex<Stopped>)>,
}

/// When a file began to end, and what that gave.
#[derive(Default)]
struct Stopped {
    since: Option<Instant>,
    gave: Option<Result<(), Error>>,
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
            times: 1,
            stops: None,
        }
    }

    /// Ends a file, by its place among those of the chunks.
    fn ends<T>(&self, place: usize, end: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        let Some((_, noted)) = self.stops.filter(|(of, _)| *of == place) else {
            return end();
        };
        noted.lock().unwrap().since = Some(Instant::now());
        let gave = end();
        let mut noted = noted.lock().unwrap();
        match gave {
            Ok(gave) => {
                noted.gave = Some(Ok(()));
                Ok(gave)
            }
            Err(error) => {
                // The runner takes one of its own back.
                let same = match &error {
                    Error::Stopped => Error::Stopped,
                    Error::Interrupted(signal) => Error::Interrupted(*signal),
                    other => panic!("{other:?}"),
                };
                noted.gave = Some(Err(same));
                Err(error)
            }
        }
    }
}

impl Execute for Tops {
    type State = ChunkVectors;
    type Part = Vec<Feature>;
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

    fn begin(&self, _: &StageChunk<'_>) -> Result<ChunkVectors, Error> {
        Ok(ChunkVectors::default())
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Vec<Feature>, Error> {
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
            Feature {
                id: None,
                geometry: Geometry::Point(Position::with_z(x, y, z)),
                values: vec![FieldValue::Integer(place as i64)],
            }
        };
        let given = (0..points.len()).filter(core).map(feature);
        Ok(given
            .flat_map(|feature| vec![feature; self.times])
            .collect())
    }

    fn take(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        features: Vec<Feature>,
    ) -> Result<(), Error> {
        self.vectors.add(chunk, state, features)
    }

    fn end(&self, chunk: &StageChunk<'_>, state: ChunkVectors) -> Result<VectorsOfChunk, Error> {
        (self.fails)(chunk.plan().place())?;
        if self.forgets {
            return Ok(VectorsOfChunk::default());
        }
        // One whose numbers wait is written when it is joined.
        match self.numbers {
            Numbers::None => self.ends(chunk.plan().place(), || self.vectors.end(chunk, state)),
            Numbers::OfRun => self.vectors.end(chunk, state),
        }
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut VectorsOfChunk) -> Result<(), Error> {
        self.vectors.commit(output)
    }

    fn held(&self, output: &VectorsOfChunk) -> usize {
        let held = self.vectors.held(output);
        // Only features that wait for their numbers wait in memory, and they are counted.
        let waits = self.numbers == Numbers::OfRun && self.vectors.sink().is_none();
        let least = if waits {
            80 * output.features() as usize
        } else {
            0
        };
        assert!(held >= least && (waits || held == 0), "{held}");
        held
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut VectorSum,
        chunk: &plan::Chunk,
        output: Option<VectorsOfChunk>,
    ) -> Result<(), Error> {
        match self.numbers {
            Numbers::None => self.vectors.join(run, sum, output),
            Numbers::OfRun => self.ends(chunk.place(), || self.vectors.join(run, sum, output)),
        }
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut VectorSum) -> Result<(), Error> {
        self.ends(usize::MAX, || self.vectors.finish(run, sum))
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

/// Runs a stage of the tests that writes `output`, in chunks of 40 m.
fn write(
    dir: &Dir,
    output: &str,
    threads: usize,
    numbers: Numbers,
    keep_going: bool,
    change: fn(&mut Tops),
) -> Ended {
    write_until(dir, output, threads, numbers, keep_going, change, &|| None)
}

/// [`write`], which a signal can stop.
fn write_until(
    dir: &Dir,
    output: &str,
    threads: usize,
    numbers: Numbers,
    keep_going: bool,
    change: fn(&mut Tops),
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
) -> Ended {
    let stages = writer(dir, output);
    let files = [data("synthetic/edges/tiles")];
    let input = Input::new(&files, &json!({"chunk": 40}), &stages);
    let plan = input.plan();
    let engine = Engine::with(&plan, |setup| {
        let is_writer = matches!(setup.stage().operation(), Operation::Rasterize { .. });
        is_writer.then(|| {
            let mut stage = Tops::new(setup, numbers);
            change(&mut stage);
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

/// EN-45: the end of a FlatGeobuf file, which can take a minute, stops at a signal, and
/// leaves nothing: that of the run, and that of a chunk on its own thread or in its turn.
#[test]
fn a_signal_stops_the_end_of_a_flatgeobuf_file() {
    static OF_RUN: Mutex<Stopped> = Mutex::new(EMPTY);
    static OF_CHUNK: Mutex<Stopped> = Mutex::new(EMPTY);
    static IN_TURN: Mutex<Stopped> = Mutex::new(EMPTY);
    const EMPTY: Stopped = Stopped {
        since: None,
        gave: None,
    };
    let of_run: fn(&mut Tops) = |stage| {
        stage.times = 200;
        stage.stops = Some((usize::MAX, &OF_RUN));
    };
    let of_chunk: fn(&mut Tops) = |stage| {
        stage.times = 1_000;
        stage.stops = Some((0, &OF_CHUNK));
    };
    let in_turn: fn(&mut Tops) = |stage| {
        stage.times = 1_000;
        stage.stops = Some((0, &IN_TURN));
    };
    for (output, numbers, change, noted) in [
        ("all.fgb", Numbers::OfRun, of_run, &OF_RUN),
        ("*_t.fgb", Numbers::None, of_chunk, &OF_CHUNK),
        ("*_t.fgb", Numbers::OfRun, in_turn, &IN_TURN),
    ] {
        let dir = Dir::new();
        let signal = || {
            let since = noted.lock().unwrap().since;
            since.map(|_| Signal::Terminate)
        };
        let ended = write_until(&dir, output, 1, numbers, true, change, &signal);
        let Stopped { since, gave } = &*noted.lock().unwrap();
        // Not after it was whole.
        assert!(
            matches!(gave, Some(Err(Error::Interrupted(_) | Error::Stopped))),
            "{output}: {gave:?}"
        );
        let took = since.unwrap().elapsed();
        assert!(took < Duration::from_secs(1), "{output}: {took:?}");
        let error = ended.error.unwrap().error;
        assert!(
            matches!(error, Error::Interrupted(Signal::Terminate)),
            "{error:?}"
        );
        assert_eq!(dir.names(), [""; 0], "{output}");
    }
}

/// The features that a GeoJSON file holds, written to a FlatGeobuf file without the engine.
/// One without a feature has the attribute for numbers when its siblings have it.
fn as_flatgeobuf(features: &[Value], numbers: Numbers) -> Vec<u8> {
    let location = Location::Local("a.fgb".into());
    let mut plan = FlatGeobufPlan::new(&location, layer(true)).unwrap();
    if numbers == Numbers::OfRun {
        plan = plan.with_numbers();
    }
    let features: Vec<Feature> = features
        .iter()
        .map(|feature| {
            let [x, y, z] = [0, 1, 2].map(|i| feature["geometry"]["coordinates"][i].as_f64());
            Feature {
                id: feature.get("id").and_then(Value::as_u64),
                geometry: Geometry::Point(Position::with_z(x.unwrap(), y.unwrap(), z.unwrap())),
                values: vec![FieldValue::Integer(chunk_of(feature) as i64)],
            }
        })
        .collect();
    let empty = || Cursor::new(Vec::new());
    let mut writer = FlatGeobufWriter::create(&plan, empty(), empty()).unwrap();
    writer.write(&plan.encode(&features).unwrap()).unwrap();
    let written = writer.finish(features.len() as u64).unwrap();
    written.0.into_inner()
}

/// IO-70: the extension says the format, and a FlatGeobuf file, of the run or of a chunk,
/// holds the features of the GeoJSON file, whatever the threads; also without those of a
/// chunk that failed.
#[test]
fn flatgeobuf_files_hold_what_geojson_files_hold() {
    let some: fn(&mut Tops) = |stage| stage.has = |place| place != 1;
    let fails: fn(&mut Tops) = |stage| {
        stage.has = |place| place != 1;
        stage.fails = third;
    };
    for numbers in [Numbers::None, Numbers::OfRun] {
        for (change, failed) in [(some, 0), (fails, 1)] {
            for (name, threads) in [("all", 1), ("all", 8), ("*_t", 1), ("*_t", 8)] {
                let dir = Dir::new();
                let [text, binary] = ["geojson", "fgb"].map(|extension| {
                    let output = format!("{name}.{extension}");
                    let ended = write(&dir, &output, threads, numbers, true, change);
                    assert!(ended.error.is_none(), "{:?}", ended.message);
                    assert_eq!(ended.failed.len(), failed);
                    listed(&ended)
                });
                assert!(name == "all" || text.len() > 2);
                // No scratch file is left.
                assert_eq!(dir.names().len(), text.len() + binary.len());
                assert_eq!(text.len(), binary.len());
                for (text, binary) in text.iter().zip(&binary) {
                    assert_eq!(text.strip_suffix("geojson"), binary.strip_suffix("fgb"));
                    let held = features(&std::fs::read_to_string(text).unwrap());
                    let written = std::fs::read(binary).unwrap();
                    assert!(written == as_flatgeobuf(&held, numbers), "{binary}");
                }
            }
        }
    }
}

/// A run that fails leaves an earlier FlatGeobuf file and no scratch file.
#[test]
fn a_run_that_fails_leaves_no_part_of_a_flatgeobuf_file() {
    let dir = Dir::new();
    std::fs::write(dir.text("all.fgb"), "an earlier file").unwrap();
    let fails = |stage: &mut Tops| stage.fails = third;
    let ended = write(&dir, "all.fgb", 2, Numbers::OfRun, false, fails);
    assert!(ended.error.is_some());
    assert_eq!(dir.names(), ["all.fgb"]);
    assert_eq!(dir.read("all.fgb"), "an earlier file");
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
}

#[test]
fn another_format_is_refused_with_the_list() {
    for (name, says) in [("a.gpkg", ".gpkg is no format"), ("a", "no extension")] {
        let dir = Dir::new();
        let stages = writer(&dir, name);
        let input = Input::new(&[data("synthetic/edges/tiles")], &json!({}), &stages);
        let plan = input.plan();
        let stage = plan.pipeline().stages().len() - 1;
        let made = VectorOutput::new(&plan, stage, layer(false), Numbers::None);
        let error = made.err().unwrap().to_string();
        assert!(error.contains(says), "{error}");
        assert!(
            error.contains("write .geojson (GeoJSON) or .fgb (FlatGeobuf)"),
            "{error}"
        );
    }
}
