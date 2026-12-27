//! The stages that lead in a loaded run (EN-26): what a run gives, writes and tells is
//! that of one in which no stage leads, which a `nothing` that needs the whole chunk
//! before them makes of it.

use std::sync::Mutex;

use lasrust_engine::engine::{Ended, Engine, Message, StageChunk};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::platform::Signal;
use lasrust_engine::reads::Mode;
use lasrust_engine::result::to_json;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Dir, Input, data, hooked, no_files, pool, run, tiles};
use super::rasters::tiled;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n as u64) as usize
    }

    fn of(&mut self, list: &[Value]) -> Value {
        list[self.below(list.len())].clone()
    }
}

/// What a run gave: its result, the points of each stage, the warnings, the chunks that
/// failed, and its files.
#[derive(Debug, PartialEq)]
struct Gave {
    result: String,
    stages: Vec<(String, u64, u64)>,
    kept: Option<u64>,
    warnings: Vec<String>,
    failed: Vec<String>,
    files: Vec<(String, Vec<u8>)>,
    log: Vec<String>,
}

impl Gave {
    /// The first thing that is not as in another run, short enough to be read.
    fn differs(&self, of: &Self) -> Option<String> {
        let short = |text: String| text.chars().take(1000).collect::<String>();
        let names = |all: &Self| -> Vec<_> { all.files.iter().map(|f| f.0.clone()).collect() };
        if self.files != of.files {
            return Some(format!("files {:?}, {:?}", names(self), names(of)));
        }
        if self.result != of.result {
            let mut lines = self.result.lines().zip(of.result.lines());
            return Some(format!("{:?}", lines.find(|(a, b)| a != b)));
        }
        (self != of).then(|| {
            let rest = |of: &Self| {
                (
                    of.stages.clone(),
                    of.kept,
                    of.warnings.clone(),
                    of.failed.clone(),
                    of.log.clone(),
                )
            };
            short(format!("{:?}", rest(self))) + "\n" + &short(format!("{:?}", rest(of)))
        })
    }
}

/// Where the files of a run go in the pipelines of [`gave`].
const OUT: &str = "OUT";

/// Runs these stages, or tells why the plan refuses them. With `plain` no stage leads.
fn gave(
    files: &[String],
    catalog: &Value,
    reader: &Value,
    stages: &[Value],
    (plain, threads, budget): (bool, usize, u64),
) -> Result<Gave, String> {
    let mut stages = stages.to_vec();
    // For a chunk that is stopped before a stage that reads points none are read: the
    // `nothing` goes after those that read none.
    let reads_none = |s: &&Value| {
        ["stop_if", "info"]
            .map(Value::from)
            .contains(&s["algoname"])
    };
    let before = stages.iter().take_while(reads_none).count();
    if plain {
        stages.insert(before, json!({"algoname": "nothing", "loop": true}));
    }
    let dir = Dir::new();
    let mut first = json!({"algoname": "build_catalog", "files": files});
    first
        .as_object_mut()
        .unwrap()
        .extend(catalog.as_object().unwrap().clone());
    let mut all = vec![first, reader.clone()];
    all.extend(stages);
    for stage in &mut all {
        if let Some(name) = stage["output"]
            .as_str()
            .map(|n| n.replace(OUT, &dir.text("")))
        {
            stage["output"] = name.into();
        }
    }
    let input = Input::of(json!({ "pipeline": all }).to_string().as_bytes());
    let plan = input.try_plan().map_err(|error| error.to_string())?;
    assert_eq!(plan.mode(), Mode::Loaded);
    let engine = Engine::new(&plan).map_err(|error| error.to_string())?;
    let written = OutputFiles::new(false, None).unwrap();
    let log = Dir::new();
    let path = plan.claims().claim_text("a test", &log.0.join("log"));
    let path = path.unwrap();
    let warnings = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        let (Message::Text(text) | Message::Warning(text) | Message::Failed(text)) = message else {
            panic!("{message:?}")
        };
        warnings.lock().unwrap().push(text.to_owned());
    };
    let ended = run(engine, &pool(threads), &written, |settings| {
        settings.keep_going = true;
        settings.budget = budget;
        settings.tell = &tell;
        settings.log_file = Some(&path);
    });
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert!(!plain || plan.in_batches().is_empty());
    // As it is, and as JSON has it, which doubles a backslash.
    let in_json = json!(dir.text("")).to_string();
    let without_dir = |text: String| {
        text.replace(in_json.trim_matches('"'), OUT)
            .replace(&dir.text(""), OUT)
    };
    let mut stages: Vec<_> = (ended.report.stages.iter())
        .map(|stage| {
            (
                stage.stage.algoname.clone(),
                stage.points_in,
                stage.points_out,
            )
        })
        .collect();
    // What is decoded, some of it for nothing, goes by the threads and the memory.
    stages[0].1 = 0;
    if plain {
        assert_eq!(stages.remove(1 + before).0, "nothing");
    }
    // Messages come as chunks end.
    let mut warnings = warnings.into_inner().unwrap();
    warnings.sort();
    let mut lines: Vec<String> = log.read("log").lines().filter_map(of_chunk).collect();
    lines.sort();
    // "1/2 (name): 12 points, …"
    let points = lines.iter().map(|line| -> u64 {
        let (_, after) = line.split_once("): ").unwrap();
        after.split(' ').next().unwrap().parse().unwrap()
    });
    assert_eq!(Some(points.sum()), ended.report.measured.points_kept);
    Ok(Gave {
        result: without_dir(to_json(&ended.results)),
        stages,
        kept: ended.report.measured.points_kept,
        warnings: warnings.into_iter().map(without_dir).collect(),
        failed: ended.failed.iter().map(ToString::to_string).collect(),
        files: (dir.names().into_iter())
            .map(|name| (name.clone(), std::fs::read(dir.0.join(name)).unwrap()))
            .collect(),
        log: lines,
    })
}

/// The part of a line of a log that tells of a chunk, without its time.
fn of_chunk(line: &str) -> Option<String> {
    let (_, of) = line.split_once("Chunk ")?;
    let is_time = |word: &&str| word.contains('.') && word.parse::<f64>().is_ok();
    let words = of.split(' ').filter(|word| !is_time(word));
    Some(words.collect::<Vec<_>>().join(" "))
}

/// A stage that leads, or `stop_if`; a matrix with the stage that takes it.
fn leads(r: &mut Rng) -> Vec<Value> {
    let filter = r.of(&[
        json!([]),
        json!(["Classification == 2"]),
        json!(["Intensity > 60000"]),
        json!(["Intensity > 200", "Z > 20"]),
        json!(["Z > -1000"]),
        json!(["ReturnNumber == 1"]),
    ]);
    vec![match r.below(14) {
        12 | 13 => {
            // By 30 degrees about the axis of z, or a move alone.
            let (cos, sin) = [(0.75f64.sqrt(), 0.5), (1.0, 0.0)][r.below(2)];
            let uid = format!("m{}", r.0);
            return vec![
                json!({"algoname": "load_matrix", "uid": uid, "matrix": [
                    cos, -sin, 0, 3.25, sin, cos, 0, -1.5, 0, 0, 1, 0.75, 0, 0, 0, 1]}),
                json!({"algoname": "transform_with", "connect": uid}),
            ];
        }
        0..=2 => json!({"algoname": "filter", "filter": filter}),
        3 | 4 => {
            let name = r.of(&[json!("Classification"), json!("Intensity"), json!("more")]);
            json!({"algoname": "edit_attribute", "attribute": name, "value": 3, "filter": filter})
        }
        5 => json!({"algoname": "add_attribute", "name": "more", "description": "x",
                    "data_type": "int", "scale": 0.5, "offset": 1.0}),
        6 | 7 => json!({"algoname": "summarise", "filter": filter}),
        8 => json!({"algoname": "remove_attributes", "names": ["UserData"]}),
        9 => json!({"algoname": "add_rgb"}),
        10 => json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2}),
        _ => json!({"algoname": "info"}),
    }]
}

/// Pipelines at random: every file, count and message of a run is that of the run in
/// which no stage leads, whatever the threads and the memory.
#[test]
fn a_run_gives_what_it_gives_without_leading_stages() {
    check(1..6);
}

#[test]
#[ignore = "takes a minute without optimizations"]
fn many_runs_give_what_they_give_without_leading_stages() {
    check(6..150);
}

fn check(seeds: std::ops::Range<u64>) {
    let sources = [
        vec![data("synthetic/pdrf6/dataset.las")],
        vec![data("synthetic/pdrf6/dataset.copc.laz")],
        vec![data("synthetic/pdrf6/ept/ept.json")],
        tiles(),
        // With scales of their own: the points keep the places that these give.
        ["fine", "coarse"]
            .map(|t| data(&format!("synthetic/edges/scales/{t}.las")))
            .into(),
    ];
    let (mut led, mut emptied, mut refused) = (0, 0, 0);
    for seed in seeds.clone() {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let files = &sources[r.below(sources.len())];
        let catalog = r.of(&[
            json!({}),
            json!({"buffer": 4}),
            json!({"chunk": 20, "buffer": 3}),
            json!({"chunk": 15}),
        ]);
        let reader = r.of(&[
            json!({"algoname": "reader"}),
            json!({"algoname": "reader", "filter": ["head 300"]}),
            json!({"algoname": "reader", "filter": ["Classification != 1"]}),
        ]);
        let mut stages: Vec<Value> = (0..1 + r.below(5)).flat_map(|_| leads(&mut r)).collect();
        // Without one that deletes points none leads (D376).
        if r.below(4) > 0 {
            let filter = json!({"algoname": "filter", "filter": ["Intensity > 200"]});
            stages.insert(r.below(stages.len() + 1), filter);
        }
        let mut before = stages.iter().take_while(|stage| {
            let adds = ["add_attribute", "add_rgb"].map(Value::from);
            !adds.contains(&stage["algoname"])
        });
        let is_led = before.any(|stage| stage["algoname"] == "filter");
        // The first that needs the chunk, and one that comes after it all the same.
        if r.below(3) == 0 {
            stages.push(json!({"algoname": "classify_with_ipf", "radius": 2, "n": 3}));
        }
        // With a raster that gathers batches when nothing needs the chunk, and one that
        // needs it.
        for (of, method) in [("max", json!(["max", "count"])), ("mean", json!("z_mean"))] {
            if r.below(3) == 0 {
                let output = format!(
                    "{OUT}/{of}{}",
                    r.of(&[json!(".tif"), json!("_*.tif")]).as_str().unwrap()
                );
                stages.push(
                    json!({"algoname": "rasterize", "res": 3, "window": 3, "method": method,
                    "output": output}),
                );
            }
        }
        stages.push(json!({"algoname": "summarise", "metrics": ["z_mean", "i_p50", "count"]}));
        stages.extend(leads(&mut r));
        let output = r.of(&[
            json!(format!("{OUT}/all.las")),
            json!(format!("{OUT}/*.laz")),
        ]);
        stages.push(json!({"algoname": "write_las", "output": output}));
        let of = |plain, threads, budget| {
            gave(files, &catalog, &reader, &stages, (plain, threads, budget))
        };
        let plain = of(true, 1, 1 << 32);
        for (threads, budget) in [(1, 1 << 32), (8, 1 << 32), (32, 1)] {
            let mut found = of(false, threads, budget);
            if let (Ok(found), Ok(plain)) = (&mut found, &plain) {
                // That a chunk is beyond the budget is said of both, with other numbers.
                if budget == 1 {
                    found.warnings.clone_from(&plain.warnings);
                    found.log.clone_from(&plain.log);
                }
            }
            let differs = match (&found, &plain) {
                (Ok(found), Ok(plain)) => found.differs(plain),
                // The plan refuses it, whose message has the number of a stage.
                (Err(_), Err(_)) => None,
                (found, plain) => Some(format!("{:?}, {:?}", found.is_ok(), plain.is_ok())),
            };
            if let Some(what) = differs {
                panic!("{seed}, {threads} threads: {what}: {catalog} {reader} {stages:?}");
            }
        }
        match plain {
            Ok(gave) => {
                led += usize::from(is_led);
                emptied += usize::from(gave.stages.iter().any(|(_, _, left)| *left == 0));
            }
            Err(_) => refused += 1,
        }
    }
    let all = (seeds.end - seeds.start) as usize;
    assert!(
        refused * 2 < all && led > all / 3 && emptied > 0,
        "{refused}, {led}, {emptied}"
    );
}

/// Stages that make or take a raster for a chunk, and those that go by the points around
/// a point, behind stages that lead: a `load_raster` leads with them, and what takes a
/// raster comes after the chunk.
#[test]
fn rasters_and_neighbours_are_those_without_leading_stages() {
    let points = tiles();
    let folder = Dir::new();
    let path = folder.text("cells.tif");
    std::fs::write(&path, tiled(1, 10.0, [500.0, 3000.0])).unwrap();
    let filter = json!({"algoname": "filter", "filter": ["Intensity > 200"]});
    let load = json!({"algoname": "load_raster", "uid": "r", "file": path});
    let max = json!({"algoname": "rasterize", "uid": "r", "res": 5, "method": "max",
        "output": format!("{OUT}/max.tif")});
    let filled = json!({"algoname": "pit_fill", "connect": "r",
        "output": format!("{OUT}/filled.tif")});
    let sample = json!({"algoname": "sampling_pixel", "res": 2, "method": "min",
        "use_attribute": "ReturnNumber"});
    for (mut stages, leading) in [
        (vec![load.clone(), filter.clone(), filled.clone()], 2),
        (
            vec![filter.clone(), load, filled.clone(), filter.clone()],
            1,
        ),
        (vec![filter.clone(), max, filled], 1),
        (vec![filter, sample], 1),
    ] {
        stages.push(json!({"algoname": "summarise", "metrics": ["z_mean", "count"]}));
        stages.push(json!({"algoname": "write_las", "output": format!("{OUT}/all.las")}));
        let input = Input::new(&points, &json!({}), &json!(stages));
        assert_eq!(input.plan().in_batches().len(), leading, "{stages:?}");
        for catalog in [json!({}), json!({"chunk": 20, "buffer": 3})] {
            let reader = json!({"algoname": "reader"});
            let of = |plain, threads| {
                gave(
                    &points,
                    &catalog,
                    &reader,
                    &stages,
                    (plain, threads, 1 << 32),
                )
                .unwrap()
            };
            let plain = of(true, 1);
            assert!(plain.stages.last().unwrap().2 > 0);
            for threads in [1, 4] {
                if let Some(what) = of(false, threads).differs(&plain) {
                    panic!("{threads} threads: {what}: {catalog} {stages:?}");
                }
            }
        }
    }
}

/// EN-44, EN-45: an error, a panic and a signal in a stage that leads are those of its
/// chunk, and nothing of the chunk is written.
#[test]
fn a_leading_stage_that_fails_is_the_error_of_its_chunk() {
    let dir = Dir::new();
    let stages = json!([
        {"algoname": "filter"}, {"algoname": "nothing", "loop": true},
        {"algoname": "write_las", "output": dir.text("*.las")},
    ]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    assert_eq!(plan.in_batches(), 1..2);
    for at in ["begin", "points", "take", "end", "commit"] {
        for panics in [false, true] {
            let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
                if call != at || chunk.is_none_or(|chunk| chunk.plan().place() != 0) {
                    return Ok(());
                }
                assert!(!panics, "it panics");
                Err(Error::Stage("it fails".into()))
            };
            let files = OutputFiles::new(false, None).unwrap();
            let ended = run(
                hooked(&plan, Default::default(), &call),
                &pool(2),
                &files,
                |s| {
                    s.keep_going = true;
                },
            );
            assert!(ended.error.is_none());
            let [failed] = &ended.failed[..] else {
                panic!("{at}: {:?}", ended.failed)
            };
            let failed = failed.to_string();
            let why = if panics { "it panics" } else { "it fails" };
            assert!(failed.contains("west") && failed.contains(why), "{failed}");
            assert_eq!(dir.names(), ["east.las"], "{at}");
            std::fs::remove_file(dir.0.join("east.las")).unwrap();
        }
    }
    // A signal while a batch is with the stage: its next stage does not come.
    let signal = std::sync::atomic::AtomicBool::new(false);
    let called = Mutex::new(Vec::new());
    let call = |call: &'static str, chunk: Option<&StageChunk<'_>>| {
        called.lock().unwrap().push(call);
        if let ("points", Some(chunk)) = (call, chunk) {
            signal.store(true, std::sync::atomic::Ordering::SeqCst);
            while chunk.runner().check().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        Ok(())
    };
    let interrupted =
        || (signal.load(std::sync::atomic::Ordering::SeqCst)).then_some(Signal::Interrupt);
    let engine = hooked(&plan, Default::default(), &call);
    let ended: Ended = run(engine, &pool(2), &no_files(), |s| {
        s.interrupted = &interrupted
    });
    let error = ended.error.unwrap().error;
    assert!(
        matches!(error, Error::Interrupted(Signal::Interrupt)),
        "{error:?}"
    );
    assert!(!called.into_inner().unwrap().contains(&"end"));
    assert_eq!(dir.names(), [""; 0]);
}
