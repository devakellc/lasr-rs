//! The stages that change points (ST-1, ST-4 to ST-7) on the engine of the product,
//! in pipelines made at random: what is left in each chunk, in both modes and with any
//! number of threads, against the same functions called on whole files.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use lasrust_algo::Descriptors;
use lasrust_core::flags::{BUFFERED, ENGINE, Flag};
use lasrust_core::{PointCloud, Values};
use lasrust_engine::engine::{Engine, Execute, Own, Settings, Setup, StageChunk, StageRun};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{self, Operation};
use lasrust_engine::plan;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::{Error, Pool};
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::deviating::read;
use super::pipeline::{apply, plan as change, writes};
use super::pruning::{NAMES, Rng, condition, filter};
use super::{engine, golden};

/// A point: its flags and the bytes of its values, by the order of the attributes.
pub type Row = Vec<u8>;

/// The points of a cloud, those of the core and those of the buffer.
pub fn rows(cloud: &PointCloud) -> [Vec<Row>; 2] {
    let mut all: Vec<Row> = cloud.flags().iter().map(|f| vec![f & !ENGINE]).collect();
    for column in cloud.columns() {
        macro_rules! add {
            ($($variant:ident),*) => {
                match column.values() {
                    $(Values::$variant(values) => {
                        for (row, value) in all.iter_mut().zip(values) {
                            row.extend(value.to_le_bytes());
                        }
                    })*
                    Values::Bytes { width, data } => {
                        let values = data.chunks(usize::from(width.get()));
                        for (row, value) in all.iter_mut().zip(values) {
                            row.extend(value);
                        }
                    }
                }
            };
        }
        add!(U8, I8, U16, I16, U32, I32, U64, I64, F32, F64);
    }
    let mut parts = [Vec::new(), Vec::new()];
    for (row, flags) in all.into_iter().zip(cloud.flags()) {
        parts[usize::from(flags & BUFFERED != 0)].push(row);
    }
    parts
}

/// Keeps what comes to the place of a `write_las`: the clouds, in the order of the
/// chunks.
pub struct Keep<'t>(pub &'t Mutex<Vec<PointCloud>>);

impl Execute for Keep<'_> {
    type State = Vec<Arc<PointCloud>>;
    type Part = Arc<PointCloud>;
    type Output = Vec<Arc<PointCloud>>;
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<Self::State, Error> {
        Ok(Vec::new())
    }

    fn points(
        &self,
        _: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Self::Part, Error> {
        Ok(Arc::clone(points))
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut Self::State,
        part: Self::Part,
    ) -> Result<(), Error> {
        state.push(part);
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, state: Self::State) -> Result<Self::Output, Error> {
        Ok(state)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error> {
        let clouds = output.unwrap().into_iter().map(Arc::unwrap_or_clone);
        self.0.lock().unwrap().extend(clouds);
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// The mode of a pipeline, and the points that come to its `write_las` on the engine. The error is that of the plan: a run that was planned does not fail.
fn run(text: &str, threads: usize) -> Result<(Mode, Vec<PointCloud>), String> {
    let pipeline = pipeline::read(text.as_bytes()).map_err(|error| error.to_string())?;
    let pipeline = pipeline.pipeline;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, ReadSettings::default(), &[]);
    let plan = plan.map_err(|error| error.to_string())?;
    let kept = Mutex::default();
    let own = |setup: &Setup<'_, '_>| writes(setup.stage()).then(|| Own::new(Keep(&kept)));
    let engine = Engine::with(&plan, own).unwrap();
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let ended = engine.run(Settings::new(&pool, 1 << 32, &files));
    assert!(ended.message.is_none(), "{text}: {:?}", ended.message);
    Ok((plan.mode(), kept.into_inner().unwrap()))
}

fn on_the_engine(text: &str, threads: usize, loaded: bool) -> Result<Vec<PointCloud>, String> {
    let (mode, points) = run(text, threads)?;
    let expected = if loaded {
        Mode::Loaded
    } else {
        Mode::Streaming
    };
    assert_eq!(mode, expected, "{text}");
    Ok(points)
}

/// What the functions of the stages leave of the whole files, one after the other.
fn on_whole_files(text: &str, files: &[PointCloud]) -> Result<Vec<PointCloud>, String> {
    let pipeline = pipeline::read(text.as_bytes()).unwrap().pipeline;
    let mut left = Vec::new();
    for file in files {
        let mut cloud = file.clone();
        for stage in pipeline.stages() {
            match stage.operation() {
                Operation::Reader(_) | Operation::WriteLas { .. } => {}
                Operation::Nothing { .. } => {}
                _ => {
                    // As the plan refuses it.
                    change(stage, cloud.schema(), Descriptors::AllRead)
                        .map_err(|error| error.to_string())?;
                    apply(stage, &mut cloud);
                }
            }
        }
        left.push(cloud);
    }
    Ok(left)
}

/// Attributes that every file here has.
const COMMON: [&str; 10] = [
    "Intensity",
    "ReturnNumber",
    "Classification",
    "UserData",
    "PointSourceID",
    "ScanAngle",
    "Withheld",
    "Synthetic",
    "Keypoint",
    "ScanDirectionFlag",
];

pub fn stage(r: &mut Rng) -> Value {
    let of_all = r.below(8) == 0;
    let edited = r.of(if of_all { &NAMES } else { &COMMON });
    match r.below(12) {
        0..=5 => json!({"algoname": "edit_attribute", "attribute": edited,
                        "value": r.below(300) as f64 - 20.5, "filter": filter(r)}),
        6 => json!({"algoname": "edit_attribute", "attribute": "foo", "value": 7,
                    "filter": filter(r)}),
        7 => json!({"algoname": "remove_attributes", "names": [r.of(&NAMES), r.of(&NAMES)]}),
        8 => json!({"algoname": "remove_attributes",
                    "keep": (0..12).map(|_| r.of(&NAMES)).collect::<Vec<_>>()}),
        9 => json!({"algoname": r.of(&["add_rgb", "remove_rgb"])}),
        10 => json!({"algoname": "add_attribute", "name": r.of(&["foo", "bar", "t4_scaled"]),
                    "description": "x", "data_type": r.of(&["int", "double"]), "scale": 0.5,
                    "offset": 1.0}),
        _ => json!({"algoname": "filter", "filter": [condition(r)]}),
    }
}

pub fn sorted(mut rows: Vec<Row>) -> Vec<Row> {
    rows.sort_unstable();
    rows
}

#[test]
fn pipelines_at_random_leave_the_points_of_the_whole_files() {
    check(1..10);
}

/// More of them, about a minute without optimizations.
#[test]
#[ignore = "takes a minute"]
fn many_pipelines_at_random_leave_the_points_of_the_whole_files() {
    check(10..1000);
}

fn check(seeds: std::ops::Range<u64>) {
    let all = 6 * (seeds.end - seeds.start);
    // A file, one of many units, two that share an edge, and one with extra bytes.
    let inputs: [&[&str]; 5] = [
        &["synthetic/pdrf6/dataset.las"],
        &["synthetic/pdrf6/dataset.copc.laz"],
        &[
            "synthetic/edges/tiles/west.las",
            "synthetic/edges/tiles/east.las",
        ],
        &["synthetic/extrabytes/all_types.las"],
        &["lasr/Example.las"],
    ];
    let path = |name: &&str| golden::path(&format!("tests/data/{name}"));
    let clouds = inputs.map(|names| names.iter().map(|n| read(path(n))).collect::<Vec<_>>());
    let (mut refused, mut changed, mut buffered) = (0, 0, 0);
    for seed in seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let input = r.below(inputs.len());
        let names = inputs[input].iter().map(|name| {
            let path = path(name);
            let path = path.to_str().unwrap();
            path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
        });
        let names: Vec<String> = names.collect();
        // By file, or by a grid with buffers, whose points a stage changes too.
        let is_grid = r.below(2) == 0;
        let size = if is_grid { [20.0, 3.0] } else { [0.0, 0.0] };
        let mut stages: Vec<Value> = (0..1 + r.below(6)).map(|_| stage(&mut r)).collect();
        let place = r.below(stages.len() + 1);
        let output = std::env::temp_dir().join("no_file_of_lasrust.las");
        for loaded in [false, true] {
            // One that asks for the points of a chunk at once, or that streams.
            let nothing = json!({"algoname": "nothing", "read": true, "stream": !loaded});
            stages.insert(place, nothing);
            let mut all = vec![
                json!({"algoname": "build_catalog", "files": names, "chunk": size[0],
                       "buffer": size[1]}),
                json!({"algoname": "reader"}),
            ];
            all.extend(stages.iter().cloned());
            all.push(json!({"algoname": "write_las", "output": output, "keep_buffer": true}));
            stages.remove(place);
            let text = json!({ "pipeline": all }).to_string();
            let expected = on_whole_files(&text, &clouds[input]);
            for threads in [1, 2, 8] {
                let (found, expected) = match (on_the_engine(&text, threads, loaded), &expected) {
                    (Ok(found), Ok(expected)) => {
                        if loaded {
                            // The same without a stage that leads (EN-26).
                            let mut plain = all.clone();
                            plain.insert(2, json!({"algoname": "nothing", "loop": true}));
                            let text = json!({ "pipeline": plain }).to_string();
                            let plain = on_the_engine(&text, threads, true).unwrap();
                            let of = |clouds: &[PointCloud]| -> Vec<_> {
                                clouds.iter().map(rows).collect()
                            };
                            assert!(of(&plain) == of(&found), "{text}: not as without");
                        }
                        (found, expected)
                    }
                    // The plan refuses what the functions do, and nothing else.
                    (Err(_), Err(_)) => {
                        refused += 1;
                        continue;
                    }
                    (found, expected) => panic!(
                        "{text}: {:?}, {:?}",
                        found.map(|c| c.len()),
                        expected.as_ref().map(Vec::len)
                    ),
                };
                for cloud in &found {
                    assert_eq!(cloud.schema(), expected[0].schema(), "{text}");
                }
                let mut parts = [Vec::new(), Vec::new()];
                for cloud in &found {
                    let of = rows(cloud);
                    for (all, of) in parts.iter_mut().zip(of) {
                        all.extend(of);
                    }
                }
                let [core, buffer] = parts;
                let whole: Vec<Row> = expected.iter().flat_map(|c| rows(c)[0].clone()).collect();
                if core.len() < clouds[input].iter().map(PointCloud::len).sum() {
                    changed += 1;
                }
                if is_grid || input == 1 {
                    assert!(
                        sorted(core) == sorted(whole.clone()),
                        "{text}: other points"
                    );
                } else {
                    assert!(core == whole, "{text}: other points");
                }
                let mut known = BTreeMap::new();
                whole
                    .iter()
                    .for_each(|row| *known.entry(row).or_insert(0) += 1);
                assert!(
                    buffer.iter().all(|row| known.contains_key(row)),
                    "{text}: buffer"
                );
                buffered += buffer.len();
            }
        }
    }
    assert!(refused > 0 && refused < all / 2, "{refused} {all}");
    assert!(changed > 0 && buffered > 0, "{changed} {buffered}");
}

/// What a stage would refuse is refused by the plan (EN-10): no point is read for it.
#[test]
fn what_the_stages_refuse_does_not_come_to_them() {
    let cases = [
        "edit_attribute_missing",
        "add_attribute_conflict",
        "add_attribute_conflict_source",
    ];
    for id in cases {
        assert!(engine::try_run(id, 1).is_err(), "{id}");
    }
    let path = golden::path("tests/data/lasr/Example.las");
    let path = path.to_str().unwrap();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let remove = |name| json!({"algoname": "remove_attributes", "names": [name]});
    let edit = |name| json!({"algoname": "edit_attribute", "attribute": name, "value": 1});
    let refused = [
        vec![remove("Intensity"), edit("Intensity")],
        vec![remove("Withheld"), edit("Withheld")],
        vec![
            json!({"algoname": "add_rgb"}),
            json!({"algoname": "remove_rgb"}),
            edit("R"),
        ],
        vec![edit("nothing_of_this_name")],
    ];
    for stages in refused {
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": [path]}),
            json!({"algoname": "reader"}),
        ];
        all.extend(stages);
        let text = json!({ "pipeline": all }).to_string();
        assert!(run(&text, 1).is_err(), "{text}");
    }
}

/// What a stage does to a point goes by the filter of that stage alone, to the last bit
/// of its flags.
#[test]
fn an_edit_of_a_flag_leaves_the_other_flags() {
    let path = golden::path("tests/data/synthetic/pdrf6/dataset.las");
    let whole = read(path.clone());
    let path = path.to_str().unwrap();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let output = std::env::temp_dir().join("no_file_of_lasrust.las");
    let text = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [path]},
        {"algoname": "reader"},
        {"algoname": "edit_attribute", "attribute": "Withheld", "value": 1,
         "filter": ["Classification == 2"]},
        {"algoname": "write_las", "output": output},
    ]});
    let left = on_the_engine(&text.to_string(), 2, false).unwrap();
    let class = whole.schema().find("Classification").unwrap();
    let mut classes = vec![0.0; whole.len()];
    whole.read_f64(class, 0, &mut classes).unwrap();
    let ground = classes.iter().filter(|class| **class == 2.0).count();
    assert!(ground > 0 && ground < whole.len());
    let expected = whole.flags().iter().zip(&classes).map(|(flags, class)| {
        flags
            | if *class == 2.0 {
                Flag::Withheld.mask()
            } else {
                0
            }
    });
    let found = left.iter().flat_map(|cloud| cloud.flags().iter().copied());
    assert!(found.eq(expected));
}

/// Attributes that a stage used are there until another removes them: those that none
/// uses are not read at all, and hide a stage that does nothing.
#[test]
fn attributes_that_were_used_are_removed() {
    let path = golden::path("tests/data/synthetic/pdrf6/dataset.las");
    let whole = [read(path.clone())];
    let path = path.to_str().unwrap();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let output = std::env::temp_dir().join("no_file_of_lasrust.las");
    let edit = |name| json!({"algoname": "edit_attribute", "attribute": name, "value": 1});
    let names = |cloud: &PointCloud| -> Vec<String> {
        let schema = cloud.schema();
        let attributes = schema.attributes().iter().map(|a| a.name().to_owned());
        let flags = schema.flags().map(|flag| flag.name().to_owned());
        attributes.chain(flags).collect()
    };
    let all = names(&whole[0]);
    let rgb = json!({"algoname": "add_rgb"});
    let cases = [
        (
            vec![
                edit("UserData"),
                edit("Withheld"),
                json!({"algoname": "remove_attributes", "keep": ["gpstime", "Keypoint"]}),
            ],
            ["X", "Y", "Z", "gpstime", "Keypoint"]
                .map(String::from)
                .to_vec(),
        ),
        (
            vec![
                edit("UserData"),
                edit("Withheld"),
                json!({"algoname": "remove_attributes", "names": ["UserData", "Withheld"]}),
            ],
            all.iter()
                .filter(|n| *n != "UserData" && *n != "Withheld")
                .cloned()
                .collect(),
        ),
        (
            vec![rgb.clone(), edit("G"), json!({"algoname": "remove_rgb"})],
            all.clone(),
        ),
        (vec![rgb, edit("G")], {
            let flags = whole[0].schema().attributes().len();
            let mut all = all.clone();
            all.splice(flags..flags, ["R", "G", "B"].map(String::from));
            all
        }),
    ];
    for (stages, expected) in cases {
        for loaded in [false, true] {
            let mut pipeline = vec![
                json!({"algoname": "build_catalog", "files": [path]}),
                json!({"algoname": "reader"}),
                json!({"algoname": "nothing", "read": true, "stream": !loaded}),
            ];
            pipeline.extend(stages.iter().cloned());
            pipeline.push(json!({"algoname": "write_las", "output": output}));
            let text = json!({ "pipeline": pipeline }).to_string();
            let found = on_the_engine(&text, 2, loaded).unwrap();
            let model = on_whole_files(&text, &whole).unwrap();
            assert!(!found.is_empty());
            for cloud in &found {
                assert_eq!(names(cloud), expected, "{text}");
            }
            let points: Vec<Row> = found.iter().flat_map(|c| rows(c)[0].clone()).collect();
            assert!(points == rows(&model[0])[0], "{text}: other points");
        }
    }
}
