//! FlatGeobuf and GeoPackage files on the engine (IO-70, IO-72): they hold what the GeoJSON files hold, and their
//! end, which can take a minute, stops at a signal.

use std::io::Cursor;
use std::sync::Mutex;

use lasrust_core::vector::Polygon;
use lasrust_io::Location;
use lasrust_io::flatgeobuf::{FlatGeobufPlan, FlatGeobufWriter};
use lasrust_io::geopackage::{GeoPackagePlan, GeoPackageWriter};

use super::*;

/// The end of the file of a run, which gets a signal at one of its questions.
pub struct End {
    /// The questions so far, while it is written.
    asked: Mutex<Option<u64>>,
    /// Those that it asked, and whether it gave the error of a signal.
    ended: Mutex<Option<(u64, bool)>>,
}

impl End {
    pub fn watch(&self, end: impl FnOnce() -> Result<(), Error>) -> Result<(), Error> {
        *self.asked.lock().unwrap() = Some(0);
        let gave = end();
        let asked = self.asked.lock().unwrap().take().unwrap();
        let is_stopped = matches!(gave, Err(Error::Interrupted(Signal::Terminate)));
        *self.ended.lock().unwrap() = Some((asked, is_stopped));
        gave
    }

    /// Answers a question, with the signal from this one of the end on.
    fn answer(&self, at: u64) -> Option<Signal> {
        let mut asked = self.asked.lock().unwrap();
        let asked = asked.as_mut()?;
        *asked += 1;
        (*asked >= at).then_some(Signal::Terminate)
    }
}

/// The features that a GeoJSON file holds.
fn held(features: &[Value]) -> Vec<Feature> {
    let feature = |feature: &Value| {
        let [x, y, z] = [0, 1, 2].map(|i| feature["geometry"]["coordinates"][i].as_f64());
        Feature {
            id: feature.get("id").and_then(Value::as_u64),
            geometry: Geometry::Point(Position::with_z(x.unwrap(), y.unwrap(), z.unwrap())),
            values: vec![FieldValue::Integer(chunk_of(feature) as i64)],
        }
    };
    features.iter().map(feature).collect()
}

fn empty() -> Cursor<Vec<u8>> {
    Cursor::new(Vec::new())
}

/// Features written to a FlatGeobuf file without the engine. One without a feature has the
/// attribute for numbers when its siblings have it.
fn as_flatgeobuf(features: &[Feature], numbers: Numbers) -> Vec<u8> {
    let location = Location::local("a.fgb");
    let mut plan = FlatGeobufPlan::new(&location, layer(true)).unwrap();
    if numbers == Numbers::OfRun {
        plan = plan.with_numbers();
    }
    let mut writer = FlatGeobufWriter::create(&plan, empty(), empty()).unwrap();
    writer.write(&plan.encode(features).unwrap()).unwrap();
    let written = writer.finish(features.len() as u64).unwrap();
    written.0.into_inner()
}

/// The same of a GeoPackage file, whose features have their numbers as keys.
fn as_geopackage(features: &[Feature]) -> Vec<u8> {
    let plan = GeoPackagePlan::new(&Location::local("a.gpkg"), layer(true)).unwrap();
    let mut writer = GeoPackageWriter::create(&plan, empty(), empty()).unwrap();
    writer.write(&plan.encode(features).unwrap()).unwrap();
    let written = writer.finish(features.len() as u64).unwrap();
    written.0.into_inner()
}

/// Runs all formats, and compares each file with its siblings. Says how many there are.
fn compare(
    numbers: Numbers,
    name: &str,
    failed: usize,
    write: impl Fn(&Dir, &str) -> Ended,
) -> usize {
    let dir = Dir::new();
    let [text, binary, tables] = ["geojson", "fgb", "gpkg"].map(|extension| {
        let ended = write(&dir, &format!("{name}.{extension}"));
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert_eq!(ended.failed.len(), failed);
        listed(&ended)
    });
    // No scratch file is left.
    assert_eq!(dir.names().len(), 3 * text.len());
    assert_eq!([binary.len(), tables.len()], [text.len(); 2]);
    for ((text, binary), table) in text.iter().zip(&binary).zip(&tables) {
        let name = text.strip_suffix("geojson");
        assert_eq!(name, binary.strip_suffix("fgb"));
        assert_eq!(name, table.strip_suffix("gpkg"));
        let held = held(&features(&std::fs::read_to_string(text).unwrap()));
        let written = std::fs::read(binary).unwrap();
        assert!(written == as_flatgeobuf(&held, numbers), "{binary}");
        assert!(
            std::fs::read(table).unwrap() == as_geopackage(&held),
            "{table}"
        );
    }
    text.len()
}

/// The extension says the format, and a FlatGeobuf or GeoPackage file, of the run or of a chunk, holds the
/// features of the GeoJSON file, whatever the threads; also without those of a chunk that
/// failed.
#[test]
fn other_files_hold_what_geojson_files_hold() {
    let some: fn(&mut Tops) = |stage| stage.has = |place| place != 1;
    let fails: fn(&mut Tops) = |stage| {
        stage.has = |place| place != 1;
        stage.fails = third;
    };
    for numbers in [Numbers::None, Numbers::OfRun] {
        for (change, failed) in [(some, 0), (fails, 1)] {
            for (name, threads) in [("all", 1), ("all", 8), ("*_t", 1), ("*_t", 8)] {
                let files = compare(numbers, name, failed, |dir, output| {
                    write(dir, output, threads, numbers, true, change)
                });
                assert!(name == "all" || files > 2);
            }
        }
    }
}

/// D408: a tree that several queries own has one number in all files, and is once in the
/// file of the run.
#[test]
fn a_tree_of_several_queries_has_one_number_in_all_files() {
    for name in ["all", "*_t"] {
        for threads in [1, 4] {
            let fine: Fails = |_| Ok(());
            for (fails, failed) in [(fine, 0), (third, 1)] {
                compare(Numbers::OfRun, name, failed, |dir, output| {
                    write_queries(dir, output, threads, fails)
                });
            }
        }
    }
}

/// A run that fails leaves an earlier file and no scratch file.
#[test]
fn a_run_that_fails_leaves_no_part_of_a_file() {
    for name in ["all.fgb", "all.gpkg"] {
        fails_and_leaves(name);
    }
}

fn fails_and_leaves(name: &str) {
    let dir = Dir::new();
    std::fs::write(dir.text(name), "an earlier file").unwrap();
    let fails = |stage: &mut Tops| stage.fails = third;
    let ended = write(&dir, name, 2, Numbers::OfRun, false, fails);
    assert!(ended.error.is_some());
    assert_eq!(dir.names(), [name]);
    assert_eq!(dir.read(name), "an earlier file");
}

/// EN-45: that of the run, whose end asks itself, for each feature at least. That of a chunk
/// asks the runner, and has its test in `engine::stages::vector_ends`; one that is written in
/// its turn is a test of `vectors::write`.
#[test]
fn a_signal_stops_the_end_of_a_file() {
    static ENDS: [End; 2] = [const {
        End {
            asked: Mutex::new(None),
            ended: Mutex::new(None),
        }
    }; 2];
    is_stopped("all.fgb", &ENDS[0]);
    is_stopped("all.gpkg", &ENDS[1]);
}

fn is_stopped(name: &str, end: &'static End) {
    // In the middle, by the count of the questions and not by the time.
    const QUESTION: u64 = 500;
    let dir = Dir::new();
    let stages = writer(&dir, name);
    let files = [data("synthetic/edges/tiles")];
    let input = Input::new(&files, &json!({"chunk": 40}), &stages);
    let change = |_: usize, stage: &mut Tops| {
        stage.times = 20;
        stage.end = Some(end);
    };
    let signal = || end.answer(QUESTION);
    let ended = write_until(&input, &stages, 1, Numbers::OfRun, true, change, &signal);
    // Not after the file was whole, and nothing went on after the signal.
    assert_eq!(*end.ended.lock().unwrap(), Some((QUESTION, true)));
    let error = ended.error.unwrap().error;
    assert!(
        matches!(error, Error::Interrupted(Signal::Terminate)),
        "{error:?}"
    );
    assert_eq!(dir.names(), [""; 0]);
}

fn positions(line: &Value) -> Vec<Position> {
    let of = |at: &Value| {
        let at = |k: usize| at.get(k).and_then(Value::as_f64);
        Position {
            x: at(0).unwrap(),
            y: at(1).unwrap(),
            z: at(2),
        }
    };
    line.as_array().unwrap().iter().map(of).collect()
}

/// A feature without attributes of a GeoJSON file.
fn feature(of: &Value) -> Feature {
    let (kind, at) = (&of["geometry"]["type"], &of["geometry"]["coordinates"]);
    let polygon = |rings: &Value| {
        let mut rings = rings.as_array().unwrap().iter().map(positions);
        Polygon {
            outer: rings.next().unwrap(),
            holes: rings.collect(),
        }
    };
    Feature {
        id: of.get("id").and_then(Value::as_u64),
        geometry: match kind.as_str().unwrap() {
            "Point" => Geometry::Point(positions(&json!([at]))[0]),
            "Polygon" => Geometry::Polygon(polygon(at)),
            "MultiPolygon" => {
                Geometry::MultiPolygon(at.as_array().unwrap().iter().map(polygon).collect())
            }
            other => panic!("{other}"),
        },
        values: Vec::new(),
    }
}

/// The stages themselves: the trees of `local_maximum` have the numbers of the run in the
/// attribute `id` (D411) and as the keys of a GeoPackage file, also over queries that overlap (D408); `triangulate` and `hulls` have none. A
/// query that a `stop_if` stops leaves what it shares to the others (D424), and has no file
/// of the stages behind.
#[test]
fn the_trees_and_the_hulls_of_stages_are_those_of_the_geojson_files() {
    let queries = json!({"algoname": "reader", "xcenter": [1050, 1060, 1055],
        "ycenter": [2050, 2050, 2070], "radius": [30, 30, 25]});
    let files = [data("synthetic/edges/tiles")];
    let whole = json!({"algoname": "reader"});
    let mut repeats = 0;
    // Before which stage the first chunk is stopped.
    for (reader, catalog, stops) in [
        (&whole, json!({"chunk": 40}), None),
        (&whole, json!({"chunk": 40}), Some(0)),
        (&queries, json!({}), None),
        (&queries, json!({}), Some(0)),
        (&queries, json!({}), Some(1)),
        (&queries, json!({}), Some(2)),
    ] {
        for (name, threads) in [("all", 1), ("all", 8), ("*_t", 1), ("*_t", 8)] {
            let dir = Dir::new();
            let mut results = ["geojson", "fgb", "gpkg"].map(|extension| {
                let output = |of: &str| dir.text(&format!("{name}_{of}.{extension}"));
                let mut stages = json!([
                    {"algoname": "local_maximum", "ws": 3, "output": output("trees")},
                    {"algoname": "hulls", "output": output("boxes")},
                    {"algoname": "triangulate", "uid": "t", "max_edge": 5,
                     "use_attribute": "Z", "output": output("mesh")},
                    {"algoname": "hulls", "connect": "t", "output": output("hulls")},
                ]);
                if let Some(at) = stops {
                    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below",
                        "index": 2});
                    stages.as_array_mut().unwrap().insert(at, stop);
                }
                let mut document: Value =
                    serde_json::from_slice(&made::text(&files, &catalog, &stages)).unwrap();
                document["pipeline"][1] = reader.clone();
                let input = Input::of(document.to_string().as_bytes());
                let plan = input.plan();
                let (pool, to) = (pool(threads), no_files());
                let ended = run(Engine::new(&plan).unwrap(), &pool, &to, |_| {});
                is_well(&ended);
                ended.results.into_iter()
            });
            let kinds = [
                (GeometryType::Point, true, true),
                (GeometryType::Polygon, false, false),
                (GeometryType::MultiPolygon, true, false),
                (GeometryType::MultiPolygon, false, false),
            ];
            for (stage, (geometry, has_z, is_numbered)) in kinds.into_iter().enumerate() {
                let [text, binary, tables] =
                    results.each_mut().map(|results| match results.next() {
                        Some(StageResult::Vectors { files, .. }) => files,
                        other => panic!("{other:?}"),
                    });
                assert_eq!([binary.len(), tables.len()], [text.len(); 2]);
                assert_eq!(text.len() > 1, name != "all");
                if name != "all" && reader == &queries {
                    let is_behind = stops.is_some_and(|at| at <= stage);
                    assert_eq!(text.len(), 3 - usize::from(is_behind), "{stage}: {stops:?}");
                }
                let layer = Layer::new("layer", geometry, has_z, Vec::new(), None).unwrap();
                let mut ids = Vec::new();
                for ((text, binary), table) in text.iter().zip(&binary).zip(&tables) {
                    let held = features(&std::fs::read_to_string(text).unwrap());
                    let held: Vec<Feature> = held.iter().map(feature).collect();
                    let written = std::fs::read(binary).unwrap();
                    fuzz_flatgeobuf::compare(&written, &layer, &held, is_numbered);
                    ids.extend(held.iter().filter_map(|feature| feature.id));
                    // The key of a tree is its number, and that of another feature its place.
                    let mut held = held;
                    for (place, feature) in (1..).zip(&mut held) {
                        feature.id.get_or_insert(place);
                    }
                    held.sort_by_key(|feature| feature.id);
                    fuzz_geopackage::compare(&std::fs::read(table).unwrap(), &layer, &held);
                }
                assert_eq!(!ids.is_empty(), is_numbered);
                let all = ids.len();
                ids.sort_unstable();
                ids.dedup();
                assert!(ids.iter().copied().eq(0..ids.len() as u64));
                repeats += all - ids.len();
                assert!(name != "all" || all == ids.len());
            }
        }
    }
    assert!(repeats > 0);
}
