//! `neighborhood_metrics` (ST-36) in a run, with a stage of the test in the place of
//! `local_maximum` that gives the trees.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasr_core::PointCloud;
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_engine::engine::{Engine, Execute, Message, Own, Settings, StageChunk, StageRun};
use lasr_engine::pipeline::Operation;
use lasr_engine::plan;
use lasr_engine::platform::Signal;
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use lasr_engine::trees::{Tree, TreeKey, Trees};
use serde_json::{Value, json};

use super::golden;
use super::made::{Dir, Input, data, no_files, pool, run, tiles};

/// Which trees a run has.
enum Woods {
    /// A fifth of the points, those of a chunk in the order in which it has them.
    Among,
    /// These, in every chunk, which there is one of.
    These(Vec<[f64; 3]>),
}

struct Planter<'t> {
    woods: &'t Woods,
    /// When it had the points of a chunk last.
    began: &'t Mutex<Option<Instant>>,
    /// The points that the chunk gets, by their places, and their intensities.
    seen: &'t Mutex<Vec<([f64; 3], f64)>>,
}

fn coordinates(points: &PointCloud, i: usize) -> [f64; 3] {
    let [x, y, z] = points.schema().coordinates();
    [
        x.coordinate(points.x()[i]),
        y.coordinate(points.y()[i]),
        z.coordinate(points.z()[i]),
    ]
}

impl Execute for Planter<'_> {
    type State = Vec<Tree>;
    type Part = Vec<Tree>;
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<Vec<Tree>, Error> {
        Ok(Vec::new())
    }

    fn points(&self, _: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Vec<Tree>, Error> {
        *self.began.lock().unwrap() = Some(Instant::now());
        // Only what a stage reads is there.
        let intensities = golden::attribute_values(points, "Intensity");
        let intensities = intensities.map(Result::unwrap);
        let intensity = |i: usize| intensities.as_ref().map_or(0.0, |all| all[i] as f64);
        let row = |i| (coordinates(points, i), intensity(i));
        *self.seen.lock().unwrap() = (0..points.len()).map(row).collect();
        let is_tree = |i: &usize| {
            let [x, y, z] = coordinates(points, *i).map(|v| (v * 100.0).round() as i64);
            points.flags()[*i] & REMOVED == 0 && (x * 7 + y * 3 + z).rem_euclid(5) == 0
        };
        let tree = |i| {
            let place = coordinates(points, i);
            Tree {
                key: TreeKey::of_point(place[0], place[1]),
                place,
                height: place[2],
                is_owned: points.flags()[i] & BUFFERED == 0,
            }
        };
        Ok((0..points.len()).filter(is_tree).map(tree).collect())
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
        let tree = |place: &[f64; 3]| Tree {
            key: TreeKey::of_point(place[0], place[1]),
            place: *place,
            height: place[2],
            is_owned: true,
        };
        chunk.give(Trees::new(match self.woods {
            Woods::Among => state,
            Woods::These(places) => places.iter().map(tree).collect(),
        }))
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

/// What a run gave.
struct Done {
    dir: Dir,
    files: Vec<String>,
    told: Vec<String>,
    warnings: Vec<String>,
    seen: Vec<([f64; 3], f64)>,
}

impl Done {
    /// The features of its files, one file after the other.
    fn features(&self) -> Vec<Value> {
        let of = |file: &String| {
            let text = std::fs::read_to_string(file).unwrap();
            let file: Value = serde_json::from_str(&text).unwrap();
            file["features"].as_array().unwrap().clone()
        };
        self.files.iter().flat_map(of).collect()
    }

    /// How many trees may have nearer neighbours, as it was told.
    fn open(&self) -> Vec<u64> {
        let told = self.told.iter().filter(|text| text.contains("may have"));
        told.map(|text| {
            let count = text.split(": ").nth(1).unwrap();
            count.split(' ').next().unwrap().parse().unwrap()
        })
        .collect()
    }
}

/// Runs the stage with these keys; `filter` is the one of the reader.
fn metrics(
    files: &[String],
    catalog: &Value,
    woods: &Woods,
    keys: &Value,
    filter: &str,
    threads: usize,
) -> Done {
    let filter = json!({"algoname": "filter", "filter": filter});
    let before = (filter["filter"] != "").then_some(filter);
    metrics_after(before.as_slice(), files, catalog, woods, keys, threads)
}

/// Runs the stage behind these.
fn metrics_after(
    before: &[Value],
    files: &[String],
    catalog: &Value,
    woods: &Woods,
    keys: &Value,
    threads: usize,
) -> Done {
    let dir = Dir::new();
    let mut stage = json!({"algoname": "neighborhood_metrics", "connect": "t",
        "output": dir.text("m.geojson")});
    let more = keys.as_object().unwrap().clone();
    stage.as_object_mut().unwrap().extend(more);
    if stage["output"] == "*" {
        stage["output"] = dir.text("*_m.geojson").into();
    }
    let mut stages = before.to_vec();
    stages.push(json!({"algoname": "local_maximum", "ws": 1e-6, "uid": "t"}));
    stages.push(stage);
    let input = Input::new(files, catalog, &json!(stages));
    let plan = input.plan();
    let warnings = plan.warnings().iter().map(ToString::to_string).collect();
    let (seen, began) = (Mutex::default(), Mutex::new(None));
    let engine = Engine::with(&plan, |setup| {
        let is_planter = matches!(setup.stage().operation(), Operation::LocalMaximum { .. });
        is_planter.then(|| {
            Own::new(Planter {
                woods,
                began: &began,
                seen: &seen,
            })
        })
    });
    let told = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            told.lock().unwrap().push(text.to_owned());
        }
    };
    let (pool, none) = (pool(threads), no_files());
    let ended = run(
        engine.unwrap(),
        &pool,
        &none,
        |settings: &mut Settings<'_>| {
            settings.tell = &tell;
        },
    );
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let files = match &ended.results[..] {
        [StageResult::Vectors { key, files }] => {
            assert_eq!(*key, "neighborhood_metrics");
            files.clone()
        }
        [] => Vec::new(),
        other => panic!("{other:?}"),
    };
    drop(ended);
    Done {
        dir,
        files,
        warnings,
        told: told.into_inner().unwrap(),
        seen: seen.into_inner().unwrap(),
    }
}

/// Without their numbers, by their places.
fn sorted(mut features: Vec<Value>) -> Vec<String> {
    for feature in &mut features {
        feature.as_object_mut().unwrap().remove("id").unwrap();
    }
    let mut texts: Vec<String> = features.iter().map(Value::to_string).collect();
    texts.sort_unstable();
    texts
}

const NAMES: [&str; 5] = ["count", "z_mean", "i_max", "z_sd", "z_p50"];

/// The neighbours by a look at every point.
#[test]
fn the_metrics_are_those_of_the_points_around_a_tree() {
    let one = json!({"chunk": 1e7});
    for (k, r, first) in [
        (6, 0.0, false),
        (0, 9.0, false),
        (4, 9.0, false),
        (3, 12.0, true),
        (1000, 0.0, false),
    ] {
        let mut keys = json!({"k": k, "r": r, "metrics": NAMES});
        if first {
            keys["filter"] = json!(["Intensity > 1000"]);
        }
        let done = metrics(&tiles(), &one, &Woods::Among, &keys, "", 3);
        let features = done.features();
        assert!(features.len() > 20, "{}", features.len());
        let mut counts = std::collections::BTreeSet::new();
        for (place, feature) in features.iter().enumerate() {
            assert_eq!(feature["id"], place);
            assert_eq!(feature["geometry"]["type"], "Point");
            let at = &feature["geometry"]["coordinates"];
            let at = [0, 1, 2].map(|axis| at[axis].as_f64().unwrap());
            assert!(done.seen.iter().any(|(place, _)| *place == at));
            let mut near: Vec<(i64, usize)> = (done.seen.iter().enumerate())
                .filter(|(_, (_, intensity))| !first || *intensity > 1000.0)
                .map(|(i, (of, _))| {
                    let far = [0, 1, 2].map(|a| ((of[a] - at[a]) * 1000.0).round() as i64);
                    (far.iter().map(|v| v * v).sum(), i)
                })
                .filter(|(far, _)| r == 0.0 || *far < (r * r * 1e6) as i64)
                .collect();
            near.sort_unstable();
            near.truncate(if k == 0 { usize::MAX } else { k });
            counts.insert(near.len());
            let properties = &feature["properties"];
            assert_eq!(properties["count"], near.len() as f64);
            let heights: Vec<f64> = near.iter().map(|(_, i)| done.seen[*i].0[2]).collect();
            let count = heights.len() as f64;
            let mean = heights.iter().sum::<f64>() / count;
            let is = |name: &str, expected: f64| {
                let found = properties[name].as_f64();
                let found = found.unwrap_or_else(|| panic!("no {name}: {feature}"));
                assert!(
                    (found - expected).abs() < 1e-4,
                    "{name}: {found} {expected}"
                );
            };
            if near.is_empty() {
                assert!(NAMES[1..].iter().all(|name| properties[*name].is_null()));
                continue;
            }
            is("z_mean", mean);
            let intensities = near.iter().map(|(_, i)| done.seen[*i].1);
            is("i_max", intensities.fold(0.0, f64::max));
            if near.len() > 1 {
                let squares = heights.iter().map(|z| (z - mean).powi(2)).sum::<f64>();
                is("z_sd", (squares / (count - 1.0)).sqrt());
            }
        }
        assert_eq!(counts.len() > 1, r > 0.0, "{k} {r}: {counts:?}");
        assert_eq!(done.open(), [0; 0]);
        let of_radius = done.warnings.iter().filter(|text| text.contains("its `r`"));
        assert_eq!(of_radius.count(), usize::from(r > 0.0));
    }
}

/// Every tree is one chunk's and has the metrics that it has in one chunk; the file is the
/// same for every number of threads, and those of chunks hold the same features.
#[test]
fn many_chunks_give_the_metrics_of_one() {
    for (k, r) in [(8, 0.0), (0, 9.0), (5, 9.0)] {
        let keys = json!({"k": k, "r": r, "metrics": NAMES});
        let of = |catalog: &Value, keys: &Value, threads| {
            metrics(&tiles(), catalog, &Woods::Among, keys, "", threads)
        };
        let one = sorted(of(&json!({"chunk": 1e7}), &keys, 1).features());
        for chunk in [0, 40] {
            let catalog = json!({"chunk": chunk, "buffer": 45});
            let many = of(&catalog, &keys, 1);
            assert_eq!(many.open(), [0; 0]);
            let features = many.features();
            let numbers = features
                .iter()
                .map(|feature| feature["id"].as_u64().unwrap());
            assert!(numbers.eq(0..features.len() as u64));
            assert!(sorted(features.clone()) == one, "{k} {r} {chunk}");
            let text = many.dir.read("m.geojson");
            assert!(text == of(&catalog, &keys, 8).dir.read("m.geojson"));
            let mut each = keys.clone();
            each["output"] = "*".into();
            let each = of(&catalog, &each, 4);
            assert!(each.files.len() > 1 && each.features() == features);
        }
    }
}

/// Trees whose nearest neighbours may lie beyond the buffer are counted, and no other has
/// other metrics than in one chunk.
#[test]
fn neighbours_beyond_the_buffer_are_told() {
    let keys = json!({"k": 30, "metrics": NAMES});
    let of = |catalog: Value| metrics(&tiles(), &catalog, &Woods::Among, &keys, "", 2);
    let one = sorted(of(json!({"chunk": 1e7})).features());
    let mut last = u64::MAX;
    for buffer in [0, 20, 1000] {
        let many = of(json!({"chunk": 45, "buffer": buffer}));
        let is_other = |feature: &&String| one.binary_search(feature).is_err();
        let others = sorted(many.features()).iter().filter(is_other).count() as u64;
        let open = many.open().first().copied().unwrap_or(0);
        assert!(others <= open && open < last, "{buffer}: {others} {open}");
        assert!(others > 0 || buffer > 0);
        last = open;
    }
    assert_eq!(last, 0);
    let alone = of(json!({"independent_files": true}));
    assert_eq!(alone.open(), [0; 0]);
}

/// A tree that two queries own counts once (D408).
#[test]
fn a_tree_of_two_queries_is_told_once() {
    let dir = Dir::new();
    let of = |queries: usize| {
        let around = json!([
            {"algoname": "build_catalog", "files": tiles()},
            {"algoname": "reader", "xcenter": vec![1040.0; queries],
             "ycenter": vec![2020.0; queries], "radius": vec![25.0; queries]},
            {"algoname": "local_maximum", "ws": 4, "min_height": -1e3, "uid": "t"},
            {"algoname": "neighborhood_metrics", "connect": "t", "k": 500, "metrics": "count",
             "output": dir.text("m.geojson")},
        ]);
        let input = Input::of(json!({ "pipeline": around }).to_string().as_bytes());
        let (plan, told) = (input.plan(), Mutex::new(Vec::new()));
        let tell = |message: Message<'_>| {
            if let Message::Warning(text) = message {
                told.lock().unwrap().push(text.to_owned());
            }
        };
        let ended = run(
            Engine::new(&plan).unwrap(),
            &pool(2),
            &no_files(),
            |settings: &mut Settings<'_>| settings.tell = &tell,
        );
        assert!(ended.error.is_none(), "{:?}", ended.message);
        drop(ended);
        let done = Done {
            files: vec![dir.text("m.geojson")],
            told: told.into_inner().unwrap(),
            warnings: Vec::new(),
            seen: Vec::new(),
            dir: Dir::new(),
        };
        (done.features().len() as u64, done.open())
    };
    let (trees, open) = of(1);
    assert!(trees > 3 && open == [trees], "{trees} {open:?}");
    assert_eq!(of(2), (trees, open));
}

/// D344: behind a stage that removes points by those around them, a neighbour in the strip
/// along the edge of what a chunk read, where it may be another point, is told too.
#[test]
fn neighbours_that_were_judged_are_told() {
    let mut all = 0;
    for res in [14, 18] {
        let before = [json!({"algoname": "sampling_pixel", "res": res, "method": "max"})];
        for k in [6, 8, 10] {
            let keys = json!({"k": k, "metrics": NAMES});
            let of = |catalog| metrics_after(&before, &tiles(), &catalog, &Woods::Among, &keys, 2);
            let one = sorted(of(json!({"chunk": 1e7})).features());
            let many = of(json!({"chunk": 25}));
            let is_other = |feature: &&String| one.binary_search(feature).is_err();
            let others = sorted(many.features()).iter().filter(is_other).count() as u64;
            let open = many.open().first().copied().unwrap_or(0);
            assert!(others <= open, "{res} {k}: {others} {open}");
            all += others;
        }
    }
    assert!(all > 0);
}

/// A tree without a neighbour has a count of 0 and no other metric (V395), also when its
/// chunk has no point at all.
#[test]
fn trees_without_points_around() {
    let woods = Woods::These(vec![[1001.0, 2001.0, 500.0], [1002.5, 2001.0, 1.25]]);
    let one = json!({"chunk": 1e7});
    for (keys, filter) in [
        (json!({"r": 0.5, "metrics": NAMES}), ""),
        (json!({"r": 2, "k": 3, "metrics": NAMES}), "X > -1"),
        (json!({"k": 3, "metrics": NAMES}), "X > -1"),
        (json!({"k": 3, "metrics": NAMES, "filter": "X < 0"}), ""),
    ] {
        let done = metrics(&tiles(), &one, &woods, &keys, filter, 2);
        let features = done.features();
        assert_eq!(features.len(), 2);
        for feature in &features {
            assert_eq!(feature["properties"]["count"], 0.0, "{keys} {filter}");
            for name in &NAMES[1..] {
                assert_eq!(feature["properties"][name], Value::Null);
            }
        }
        assert_eq!(
            features[1]["geometry"]["coordinates"],
            json!([1002.5, 2001.0, 1.25])
        );
        assert_eq!(done.open(), [0; 0]);
    }
    // Chunks without a point say too what may lie beyond them.
    let keys = json!({"k": 3, "metrics": "count"});
    let told = metrics(&tiles(), &json!({"chunk": 45}), &woods, &keys, "X > -1", 2);
    assert!(told.open()[0] >= 2, "{:?}", told.told);
    // One neighbour alone has no deviation.
    let done = metrics(
        &tiles(),
        &one,
        &woods,
        &json!({"k": 1, "metrics": NAMES}),
        "",
        2,
    );
    for feature in done.features() {
        assert!(feature["properties"]["z_mean"].is_number());
        assert_eq!(feature["properties"]["z_sd"], Value::Null, "{feature}");
    }
}

/// The features are those of the tops that `local_maximum` wrote, with their numbers and
/// places to the bit: a tree of two queries once in a file of the run, with the neighbours
/// that it has in one chunk.
#[test]
fn the_features_are_those_of_the_tops() {
    let chm = json!({"algoname": "rasterize", "res": 3, "method": "max", "uid": "chm"});
    let points = json!({"algoname": "local_maximum", "ws": 6, "min_height": -1e3, "uid": "t"});
    let mut cells = points.clone();
    cells["connect"] = "chm".into();
    let whole = json!({"algoname": "reader"});
    // Two discs that overlap, and one that is far from them.
    let queries = json!({"algoname": "reader", "xcenter": [1008.0, 1016.0, 1060.0],
        "ycenter": [2010.0, 2012.0, 2030.0], "radius": [20.0, 22.0, 9.0]});
    let around = json!({"algoname": "neighborhood_metrics", "connect": "t", "k": 5, "r": 7,
        "metrics": NAMES});
    for before in [vec![points], vec![chm, cells]] {
        let of = |reader: &Value, catalog: &Value, name: &str, threads| {
            let dir = Dir::new();
            let mut first = json!({"algoname": "build_catalog", "files": tiles()});
            let more = catalog.as_object().unwrap().clone();
            first.as_object_mut().unwrap().extend(more);
            let mut stages = vec![first, reader.clone()];
            stages.extend(before.iter().cloned());
            stages.push(around.clone());
            let names = ["tops", "around"].map(|of| dir.text(&name.replace('?', of)));
            let last = stages.len() - 1;
            stages[last - 1]["output"] = names[0].clone().into();
            stages[last]["output"] = names[1].clone().into();
            let input = Input::of(json!({ "pipeline": stages }).to_string().as_bytes());
            let plan = input.plan();
            let (pool, none) = (pool(threads), no_files());
            let ended = run(Engine::new(&plan).unwrap(), &pool, &none, |_| ());
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let files = ended.results.iter().map(|result| match result {
                StageResult::Vectors { files, .. } => files.clone(),
                other => panic!("{other:?}"),
            });
            let features = |files: Vec<String>| -> Vec<Value> {
                let of = |file: &String| {
                    let text = std::fs::read_to_string(file).unwrap();
                    let file: Value = serde_json::from_str(&text).unwrap();
                    file["features"].as_array().unwrap().clone()
                };
                files.iter().flat_map(of).collect()
            };
            let [tops, around] = files.map(features).collect::<Vec<_>>().try_into().unwrap();
            assert_eq!(tops.len(), around.len());
            for (top, feature) in tops.iter().zip(&around) {
                assert_eq!(top["id"], feature["id"]);
                assert_eq!(top["geometry"], feature["geometry"]);
            }
            around
        };
        let one = json!({"chunk": 1e7});
        let all = sorted(of(&whole, &one, "?.geojson", 2));
        assert!(all.len() > 15, "{}", all.len());
        for catalog in [json!({}), json!({"chunk": 30})] {
            for name in ["?.geojson", "*_?.geojson"] {
                assert!(sorted(of(&whole, &catalog, name, 4)) == all, "{catalog}");
            }
        }
        let some = of(&queries, &json!({}), "?.geojson", 4);
        let ids: Vec<u64> = some.iter().map(|f| f["id"].as_u64().unwrap()).collect();
        assert!(ids.iter().copied().eq(0..ids.len() as u64), "{ids:?}");
        // A file for each query has its trees, those of both with one number.
        let each = of(&queries, &json!({}), "*_?.geojson", 4);
        assert!(each.len() > some.len());
        for feature in &each {
            let id = feature["id"].as_u64().unwrap() as usize;
            assert_eq!(*feature, some[id]);
        }
        if before.len() == 1 {
            assert!(sorted(some).iter().all(|f| all.binary_search(f).is_ok()));
        }
    }
}

/// EN-45: a run that is told to stop does not measure around the trees that are left.
#[test]
fn a_run_is_stopped_among_the_trees() {
    let (files, dir) = ([data("synthetic/pdrf6/dataset.las")], Dir::new());
    let stages = json!([{"algoname": "local_maximum", "ws": 1, "uid": "t"},
        {"algoname": "neighborhood_metrics", "connect": "t", "k": 300, "metrics": NAMES,
         "output": dir.text("m.geojson")}]);
    let input = Input::new(&files, &json!({}), &stages);
    let plan = input.plan();
    let took = |is_stopped: bool| {
        let (seen, began) = (Mutex::default(), Mutex::new(None));
        let engine = Engine::with(&plan, |setup| {
            let is_planter = matches!(setup.stage().operation(), Operation::LocalMaximum { .. });
            let planter = Planter {
                woods: &Woods::Among,
                began: &began,
                seen: &seen,
            };
            is_planter.then(|| Own::new(planter))
        });
        let interrupted = || {
            let began = began.lock().unwrap().is_some();
            (is_stopped && began).then_some(Signal::Interrupt)
        };
        let ended = run(engine.unwrap(), &pool(1), &no_files(), |settings| {
            settings.interrupted = &interrupted;
        });
        assert_eq!(ended.message.is_some(), is_stopped);
        let began: Instant = began.lock().unwrap().unwrap();
        began.elapsed()
    };
    let [whole, stopped]: [Duration; 2] = [false, true].map(took);
    println!("{stopped:?} of {whole:?}");
    assert!(stopped * 2 < whole, "{stopped:?} of {whole:?}");
}

#[test]
fn without_an_output_it_gives_nothing() {
    let keys = json!({"k": 3, "metrics": "count", "output": ""});
    let done = metrics(&tiles(), &json!({}), &Woods::Among, &keys, "", 2);
    assert!(done.files.is_empty() && done.dir.names().is_empty());
}

/// Around the trees that lasR found the metrics are those that it gave: of the golden
/// files, whose features `golden.py` puts in the order of their places. Its radius is the
/// root of what it is given, which is 1 where the metrics are compared.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_metrics_are_those_of_lasr() {
    let folder = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
    let files = [format!("{folder}/lasr/MixedConifer.las")];
    for case in ["nearest", "none", "sphere"] {
        let id = format!("neighborhood_{case}");
        let json = |path: &str| golden::json(&golden::path(path));
        let document = json(&format!("tests/corpus/{id}.json"));
        let of = |name| json(&format!("tests/golden/{id}/{name}.geojson.json"));
        let expected = of("metrics")["features"].as_array().unwrap().clone();
        let place = |feature: &Value| {
            let at = &feature["geometry"]["coordinates"];
            [0, 1, 2].map(|axis| at[axis].as_f64().unwrap())
        };
        let mut tops = of("tops")["features"].as_array().unwrap().clone();
        tops.sort_by_key(|top| top["id"].as_u64().unwrap());
        let woods = Woods::These(tops.iter().map(place).collect());
        let stages = document["pipeline"].as_array().unwrap();
        let stage = stages.last().unwrap();
        let keys = json!({"k": stage["k"], "r": stage["r"], "metrics": stage["metrics"]});
        let done = metrics(&files, &json!({}), &woods, &keys, "", 4);
        let mut found = done.features();
        assert!(
            found
                .iter()
                .enumerate()
                .all(|(id, feature)| feature["id"] == id)
        );
        found.sort_by(|a, b| place(a).partial_cmp(&place(b)).unwrap());
        assert_eq!(found.len(), expected.len());
        let (mut without, mut tied) = (0, 0);
        // Whether the last neighbour and the next are equally far: lasR takes either.
        let is_tied = |at: [f64; 3]| {
            let far = done.seen.iter().map(|(of, _)| {
                let far = [0, 1, 2].map(|a| ((of[a] - at[a]) * 1000.0).round() as i64);
                far.iter().map(|v| v * v).sum::<i64>()
            });
            let mut far: Vec<i64> = far.collect();
            far.sort_unstable();
            case == "nearest" && far[9] == far[10]
        };
        for (a, b) in found.iter().zip(&expected) {
            assert_eq!(place(a), place(b), "{id}");
            if is_tied(place(a)) {
                tied += 1;
                continue;
            }
            let (a, b) = (&a["properties"], &b["properties"]);
            if case == "none" {
                // Within 1 cm here and 10 cm there; V395.
                assert!(a["count"].as_f64().unwrap() <= b["count"].as_f64().unwrap().max(0.0));
                assert_eq!(a["count"] == 0.0, a["z_mean"].is_null());
                without += usize::from(a["count"] == 0.0);
                continue;
            }
            for name in b.as_object().unwrap().keys() {
                let [a, b] = [a, b].map(|of| of[name].as_f64().unwrap());
                assert!((a - b).abs() <= 1e-6 * b.abs(), "{id}, {name}: {a} {b}");
            }
        }
        assert_eq!(without > 0, case == "none");
        assert!(tied * 20 < found.len());
        println!("{id}: {} trees, {without} alone, {tied} tied", found.len());
    }
}

/// Trees and metrics of a whole file in chunks of 50 m, and a tie decided alike.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_many_chunks_give_the_metrics_of_one() {
    let folder = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
    let files = [format!("{folder}/lasr/MixedConifer.las")];
    let keys = json!({"k": 10, "metrics": NAMES});
    let of = |chunk: f64, threads| {
        let catalog = json!({ "chunk": chunk });
        metrics(&files, &catalog, &Woods::Among, &keys, "", threads)
    };
    let (one, many) = (of(0.0, 1), of(50.0, 4));
    let [a, b] = [&one, &many].map(|done| sorted(done.features()));
    println!("{} trees, {:?} told", a.len(), many.open());
    assert!(a.len() > 5000 && a == b);
}
