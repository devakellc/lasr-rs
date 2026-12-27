//! What a run leaves and tells, however it ends (EN-9, EN-37, EN-39, EN-43 to EN-49).
//! A stage of the tests writes a file for each chunk and one for the run, and fails
//! or panics in each of its calls in turn.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasrust_core::PointCloud;
use lasrust_engine::engine::{
    Ended, Engine, Execute, Message, Needs, Own, Settings, StageChunk, StageRun,
};
use lasrust_engine::output::{OutputFile, OutputFiles, OutputPath};
use lasrust_engine::pipeline::Operation;
use lasrust_engine::plan;
use lasrust_engine::platform::Signal;
use lasrust_engine::reads::Mode;
use lasrust_engine::result::{StageResult, to_json};
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Call, Dir, Hooked, Input, data, hooked, pool, run, tiles};
use super::schema;

/// How a call goes wrong.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrong {
    Fails,
    Panics,
}

/// The calls of a stage in a chunk, and those of the run.
const OF_CHUNK: [&str; 5] = ["begin", "points", "take", "end", "commit"];
const OF_RUN: [&str; 4] = ["prepare", "join", "finish", "result"];

/// Writes the number of points of each chunk to its file, in the place of `write_las`,
/// or those of all chunks to one, when the plan has one.
struct Counting<'t> {
    /// The merged file.
    all: Option<OutputPath>,
    file: Mutex<Option<OutputFile>>,
    /// The call that goes wrong, and the chunk.
    wrong: Option<(&'static str, usize, Wrong)>,
    /// Told of each call.
    told: &'t (dyn Fn(&str) + Sync),
    last: Last,
}

/// What becomes of a file that is complete.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Last {
    Committed,
    Discarded,
    Forgotten,
    /// Discarded, after another for the same output was forgotten.
    SecondForgotten,
}

impl Counting<'_> {
    fn name(&self, file: OutputFile) -> Result<(), Error> {
        match self.last {
            Last::Committed => file.commit().map_err(of_file)?,
            Last::Discarded | Last::SecondForgotten => file.discard(),
            Last::Forgotten => drop(file),
        }
        Ok(())
    }

    fn call(&self, call: &'static str, chunk: usize) -> Result<(), Error> {
        (self.told)(call);
        match self.wrong {
            Some((of, place, wrong)) if (of, place) == (call, chunk) => match wrong {
                Wrong::Fails => Err(Error::Stage("no".into())),
                Wrong::Panics => panic!("no"),
            },
            _ => Ok(()),
        }
    }
}

fn of_file(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Run(Box::new(error))
}

impl Execute for Counting<'_> {
    type State = (u64, Option<OutputFile>);
    type Part = u64;
    type Output = (u64, Option<OutputFile>);
    type Sum = Vec<String>;

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        self.file = Mutex::new(match &self.all {
            Some(all) => Some(files.create(all).map_err(of_file)?),
            None => None,
        });
        self.call("prepare", 0)
    }

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<Self::State, Error> {
        let output = chunk.output().filter(|_| self.all.is_none());
        let file = output.map(|output| chunk.files().create(output));
        let file = file.transpose().map_err(of_file)?;
        self.call("begin", chunk.plan().place())?;
        Ok((0, file))
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<u64, Error> {
        self.call("points", chunk.plan().place())?;
        Ok(points.len() as u64)
    }

    fn take(&self, chunk: &StageChunk<'_>, state: &mut Self::State, n: u64) -> Result<(), Error> {
        self.call("take", chunk.plan().place())?;
        state.0 += n;
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, mut state: Self::State) -> Result<Self::Output, Error> {
        if let Some(file) = &mut state.1 {
            write!(file, "{}", state.0).map_err(of_file)?;
        }
        self.call("end", chunk.plan().place())?;
        chunk.warn(format!("{} has {} points", chunk.plan().name(), state.0));
        Ok(state)
    }

    fn commit(&self, chunk: &StageChunk<'_>, output: &mut Self::Output) -> Result<(), Error> {
        self.call("commit", chunk.plan().place())?;
        if let Some(file) = output.1.take() {
            if self.last == Last::SecondForgotten {
                drop(chunk.files().create(file.output()).map_err(of_file)?);
            }
            self.name(file)?;
        }
        Ok(())
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut Vec<String>,
        chunk: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error> {
        self.call("join", chunk.place())?;
        let Some((n, _)) = output else { return Ok(()) };
        run.print(&format!("{}: {n}", chunk.name()));
        if let Some(file) = &mut *self.file.lock().unwrap() {
            writeln!(file, "{n}").map_err(of_file)?;
        }
        sum.push(chunk.name().to_owned());
        Ok(())
    }

    fn finish(&self, _: &StageRun<'_>, _: &mut Vec<String>) -> Result<(), Error> {
        self.call("finish", 0)
    }

    fn result(&self, _: &StageRun<'_>, sum: Vec<String>) -> Result<Option<StageResult>, Error> {
        self.call("result", 0)?;
        if let Some(file) = self.file.lock().unwrap().take() {
            self.name(file)?;
        }
        Ok(Some(StageResult::WriteLas(sum)))
    }
}

/// How the tests run it.
struct Case {
    threads: usize,
    loaded: bool,
    keep_going: bool,
    /// One file for all chunks.
    merged: bool,
    wrong: Option<(&'static str, usize, Wrong)>,
    files: Vec<String>,
    catalog: Value,
    /// The call of the stage with which the signal comes, and which one of its name.
    interrupt: Option<(&'static str, u64)>,
    last: Last,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            threads: 2,
            loaded: false,
            keep_going: false,
            merged: false,
            wrong: None,
            files: tiles(),
            catalog: json!({}),
            interrupt: None,
            last: Last::Committed,
        }
    }
}

/// What a run told: texts, warnings and failed chunks.
type Told = [Vec<String>; 3];

impl Case {
    fn run(&self, dir: &Dir) -> (Ended, Told) {
        self.run_told(dir, &|_| {})
    }

    fn run_told(&self, dir: &Dir, told: &(dyn Fn(&str) + Sync)) -> (Ended, Told) {
        self.run_after(dir, told, &|| {})
    }

    /// With something that happens between the plan and the run.
    fn run_after(
        &self,
        dir: &Dir,
        told: &(dyn Fn(&str) + Sync),
        before: &dyn Fn(),
    ) -> (Ended, Told) {
        let name = if self.merged { "all.las" } else { "new/*.las" };
        let metrics = if self.loaded {
            json!(["z_max"])
        } else {
            json!([])
        };
        let stages = json!([
            {"algoname": "write_las", "output": dir.text(name)},
            {"algoname": "summarise", "metrics": metrics},
        ]);
        let input = Input::new(&self.files, &self.catalog, &stages);
        let plan = input.plan();
        let calls = AtomicU64::new(0);
        let told = |call: &str| {
            if self.interrupt.is_some_and(|(of, _)| of == call) {
                calls.fetch_add(1, Ordering::SeqCst);
            }
            told(call);
        };
        let of = |setup: &lasrust_engine::engine::Setup<'_, '_>| {
            matches!(setup.stage().operation(), Operation::WriteLas { .. }).then(|| {
                let all = plan.outputs().of(setup.index(), 0).filter(|_| self.merged);
                Own::new(Counting {
                    all: all.cloned(),
                    file: Mutex::default(),
                    wrong: self.wrong,
                    told: &told,
                    last: self.last,
                })
            })
        };
        let engine = Engine::with(&plan, of).unwrap();
        let texts = [
            "progress",
            "log.txt",
            "profile.csv",
            "result.json",
            "report.json",
        ];
        let texts = texts.map(|name| {
            let path = PathBuf::from(dir.text(name));
            plan.claims().claim_text("a test", &path).unwrap()
        });
        let messages: Mutex<Told> = Mutex::default();
        let tell = |message: Message<'_>| {
            let (list, text) = match message {
                Message::Text(text) => (0, text),
                Message::Warning(text) => (1, text),
                Message::Failed(text) => (2, text),
                _ => unreachable!(),
            };
            messages.lock().unwrap()[list].push(text.to_owned());
        };
        let interrupted = || {
            let (_, at) = self.interrupt?;
            (calls.load(Ordering::SeqCst) >= at).then_some(Signal::Interrupt)
        };
        let (pool, files) = (pool(self.threads), OutputFiles::new(false, None).unwrap());
        before();
        let ended = run(engine, &pool, &files, |settings: &mut Settings<'_>| {
            let [progress, log, profile, result, report] = &texts;
            settings.progress_file = Some(progress);
            settings.log_file = Some(log);
            settings.profile_file = Some(profile);
            settings.result_file = Some(result);
            settings.report_file = Some(report);
            settings.keep_going = self.keep_going;
            settings.tell = &tell;
            settings.interrupted = &interrupted;
            settings.warnings = vec!["said before".into()];
        });
        (ended, messages.into_inner().unwrap())
    }
}

/// The names beside the texts of the run.
fn outputs(dir: &Dir) -> Vec<String> {
    let texts = [
        "progress",
        "log.txt",
        "profile.csv",
        "result.json",
        "report.json",
    ];
    let mut names = dir.names();
    names.retain(|name| !texts.contains(&name.as_str()));
    names
}

fn report(dir: &Dir) -> Value {
    let report = serde_json::from_str(&dir.read("report.json")).unwrap();
    schema::assert_valid("report", &report);
    report
}

#[test]
fn a_run_writes_its_files_its_result_and_its_report() {
    for loaded in [false, true] {
        let dir = Dir::new();
        let case = Case {
            loaded,
            ..Case::default()
        };
        let (ended, [texts, warnings, failed]) = case.run(&dir);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert_eq!(outputs(&dir), ["new", "new/east.las", "new/west.las"]);
        let points = ["west", "east"].map(|t| dir.read(&format!("new/{t}.las")));
        assert_eq!(
            texts,
            [
                format!("west: {}", points[0]),
                format!("east: {}", points[1])
            ]
        );
        let told = [
            format!("west has {} points", points[0]),
            format!("east has {} points", points[1]),
        ];
        assert_eq!(warnings, told);
        assert!(failed.is_empty());
        assert_eq!(dir.read("result.json"), to_json(&ended.results));
        assert_eq!(dir.read("progress"), "100");
        assert_eq!(dir.read("log.txt").matches(" completed").count(), 2);
        // The header, and two stages of two chunks.
        assert_eq!(dir.read("profile.csv").lines().count(), 5);

        let report = report(&dir);
        assert_eq!(report["outcome"], "completed");
        assert_eq!(
            report["warnings"]["listed"],
            json!(["said before", told[0], told[1]])
        );
        let points: u64 = points.iter().map(|n| n.parse::<u64>().unwrap()).sum();
        let stages = report["stages"].as_array().unwrap();
        for stage in stages.iter().rev().take(2) {
            assert_eq!(stage["points_in"], points, "{stage}");
            assert_eq!(stage["points_out"], points, "{stage}");
        }
        let measured = &report["plan"]["measured"];
        assert_eq!(measured["points_kept"], points);
        assert_eq!(measured["bytes"], Value::Null);
        assert!(measured["points_decoded"].as_u64().unwrap() >= points);
        let estimated = &report["plan"]["estimated"];
        assert!(estimated["points_decoded"].as_u64().unwrap() >= points);
        assert!(estimated["chunk_memory"].as_u64().unwrap() > 0);
    }
}

/// EN-43 and EN-39: whatever call of a chunk goes wrong, the run ends with its error,
/// and nothing is there but whole files.
#[test]
fn an_error_in_any_call_of_a_chunk_ends_the_run() {
    for wrong in [Wrong::Fails, Wrong::Panics] {
        for call in OF_CHUNK {
            for (loaded, merged) in [(false, false), (true, false), (false, true)] {
                let dir = Dir::new();
                let case = Case {
                    loaded,
                    merged,
                    wrong: Some((call, 1, wrong)),
                    ..Case::default()
                };
                let (ended, _) = case.run(&dir);
                let what = format!("{wrong:?} in {call}, {loaded} {merged}");
                assert_eq!(ended.error.unwrap().chunk, Some(1), "{what}");
                let message = ended.message.unwrap();
                assert!(message.starts_with("chunk 1, east: "), "{what}: {message}");
                assert!(ended.results.is_empty(), "{what}");
                // The first chunk runs to its end.
                let left: &[&str] = if merged {
                    &[]
                } else {
                    &["new", "new/west.las"]
                };
                assert_eq!(outputs(&dir), left, "{what}");
                assert!(!dir.0.join("result.json").exists(), "{what}");
                assert_ne!(dir.read("progress"), "100", "{what}");
                assert!(dir.read("log.txt").contains("(east): "), "{what}");
                let report = report(&dir);
                assert_eq!(report["outcome"], "failed", "{what}");
                assert_eq!(report["error"], message, "{what}");
            }
        }
    }
}

/// The calls of the run as a whole: they end it also with `--keep-going`.
#[test]
fn an_error_in_any_call_of_the_run_ends_it() {
    for wrong in [Wrong::Fails, Wrong::Panics] {
        for call in OF_RUN {
            for keep_going in [false, true] {
                let dir = Dir::new();
                let case = Case {
                    merged: true,
                    keep_going,
                    wrong: Some((call, 0, wrong)),
                    ..Case::default()
                };
                let (ended, _) = case.run(&dir);
                let what = format!("{wrong:?} in {call}: {:?}", ended.message);
                assert!(ended.error.is_some() && ended.results.is_empty(), "{what}");
                assert!(outputs(&dir).is_empty(), "{what}");
                assert_ne!(dir.read("progress"), "100", "{what}");
                assert_eq!(report(&dir)["outcome"], "failed", "{what}");
            }
        }
    }
}

/// EN-44: the others run, and the failed one is told, listed and counted as done.
#[test]
fn with_keep_going_the_other_chunks_run() {
    for wrong in [Wrong::Fails, Wrong::Panics] {
        for call in OF_CHUNK {
            for loaded in [false, true] {
                let dir = Dir::new();
                let case = Case {
                    loaded,
                    keep_going: true,
                    wrong: Some((call, 0, wrong)),
                    ..Case::default()
                };
                let (ended, [_, _, failed]) = case.run(&dir);
                let what = format!("{wrong:?} in {call}, {loaded}: {:?}", ended.message);
                assert!(ended.error.is_none(), "{what}");
                assert_eq!(outputs(&dir), ["new", "new/east.las"], "{what}");
                assert_eq!(failed, [ended.failed[0].to_string()], "{what}");
                assert!(failed[0].starts_with("chunk 0, west: "), "{what}");
                let [StageResult::WriteLas(files), StageResult::Summary(summary)] =
                    &ended.results[..]
                else {
                    panic!("{what}")
                };
                assert_eq!(files, &["east"], "{what}");
                // The row and the area of the chunk are there (D192).
                let npoints: u64 = dir.read("new/east.las").parse().unwrap();
                assert_eq!(summary.npoints, npoints, "{what}");
                if loaded {
                    assert_eq!(summary.metrics["z_max"].len(), 2, "{what}");
                    assert_eq!(summary.metrics["z_max"][0], None, "{what}");
                }
                assert_eq!(dir.read("progress"), "100", "{what}");
                let report = report(&dir);
                assert_eq!(report["outcome"], "incomplete", "{what}");
                let listed = &report["failed_chunks"]["listed"];
                assert_eq!(listed[0]["name"], "west", "{what}");
                assert_eq!(listed.as_array().unwrap().len(), 1, "{what}");
            }
        }
    }
}

/// A chunk that fails when some of its files have their names: they are there, whole,
/// and the report names them, since no result does (D245).
#[test]
fn the_files_of_a_failed_chunk_are_reported() {
    let fails = |call: &str, chunk: Option<&StageChunk<'_>>| match chunk {
        Some(chunk) if call == "commit" && chunk.plan().place() == 0 => {
            Err(Error::Stage("it has no name to give".into()))
        }
        _ => Ok(()),
    };
    files_of_failed(&fails, &["west"], &["east"]);
    // The last call in which a chunk can fail alone.
    let panics = |call: &str, _: Option<&StageChunk<'_>>| {
        assert_ne!(
            call, "commit",
            "a panic of the test of what a failed chunk leaves"
        );
        Ok(())
    };
    files_of_failed(&panics, &["west", "east"], &[]);
}

/// D269: what a chunk has merged is there for good, so that whatever goes wrong from its
/// first `merge` on ends the run, also one that keeps going, and no merged file gets
/// its name.
#[test]
fn an_error_once_a_chunk_merges_ends_the_run() {
    for wrong in [Wrong::Fails, Wrong::Panics] {
        for at in ["merge", "held"] {
            if (wrong, at) == (Wrong::Fails, "held") {
                // It gives no error.
                continue;
            }
            for keep_going in [false, true] {
                let dir = Dir::new();
                let stages = json!([
                    {"algoname": "rasterize", "res": 5, "window": 5, "method": ["count"],
                     "output": dir.text("a.tif")},
                    {"algoname": "filter"},
                ]);
                let input = Input::new(&tiles(), &json!({}), &stages);
                let plan = input.plan();
                let call = |call: &'static str, _: Option<&StageChunk<'_>>| match wrong {
                    _ if call != at => Ok(()),
                    Wrong::Fails => Err(Error::Stage("no".into())),
                    Wrong::Panics => panic!("no"),
                };
                let files = OutputFiles::new(false, None).unwrap();
                let engine = hooked(&plan, Needs::default(), &call);
                let ended = run(engine, &pool(2), &files, |s| s.keep_going = keep_going);
                let what = format!("{wrong:?} in {at}, {keep_going}: {:?}", ended.message);
                assert!(ended.error.is_some() && ended.results.is_empty(), "{what}");
                assert!(ended.message.unwrap().contains("no"), "{what}");
                assert!(dir.names().is_empty(), "{what}");
            }
        }
    }
}

/// Runs with a stage of the tests behind one that writes files.
fn files_of_failed(call: Call<'_>, failed: &[&str], whole: &[&str]) {
    let dir = Dir::new();
    let stages = json!([
        {"algoname": "write_las", "output": dir.text("*.las")}, {"algoname": "filter"},
        {"algoname": "summarise"},
    ]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let engine = Engine::with(&plan, |setup| match setup.index() {
        1 => Some(Own::new(Counting {
            all: None,
            file: Mutex::default(),
            wrong: None,
            told: &|_| {},
            last: Last::Committed,
        })),
        2 => Some(Own::new(Hooked {
            needs: Needs::default(),
            call,
        })),
        _ => None,
    });
    let files = OutputFiles::new(false, None).unwrap();
    let ended = run(engine.unwrap(), &pool(2), &files, |s| s.keep_going = true);
    assert!(ended.error.is_none());
    let [StageResult::WriteLas(written), _] = &ended.results[..] else {
        panic!("a file and a summary: {:?}", ended.results)
    };
    assert_eq!(written, whole);
    assert_eq!(outputs(&dir), ["east.las", "west.las"]);
    assert_eq!(ended.failed.len(), failed.len());
    let report: Value = serde_json::from_str(&ended.report.to_json()).unwrap();
    for (k, name) in failed.iter().enumerate() {
        let file = dir.text(&format!("{name}.las"));
        let entry = &report["failed_chunks"]["listed"][k];
        assert_eq!(entry["files"], json!([file]));
        assert_eq!(ended.failed[k].files, [file]);
    }
}

/// EN-45, at every call in turn, the first and the second of its name. However late the run
/// looks for a signal, it does so once more before it calls `result`, and from then on it
/// is whole.
#[test]
fn an_interrupted_run_leaves_whole_files_alone() {
    let mut interrupted_with_files = 0;
    for merged in [false, true] {
        for call in OF_CHUNK.into_iter().chain(OF_RUN) {
            let is_once = ["prepare", "finish", "result"].contains(&call);
            for at in 1..=if is_once { 1 } else { 2 } {
                let dir = Dir::new();
                let case = Case {
                    merged,
                    interrupt: Some((call, at)),
                    ..Case::default()
                };
                let (ended, _) = case.run(&dir);
                let left = outputs(&dir);
                let what = format!("{call} {at}, merged {merged}: {left:?}");
                assert!(!left.iter().any(|name| name.ends_with(".part")), "{what}");
                if call == "result" {
                    assert!(ended.error.is_none(), "{what}: {:?}", ended.message);
                    // That of the stage, so that it was called, and that of `summarise`.
                    assert_eq!(ended.results.len(), 2, "{what}");
                    assert_eq!(left.len(), if merged { 1 } else { 3 }, "{what}");
                    continue;
                }
                // Without the call there is no signal, and no error.
                let error = ended.error.expect(&what).error;
                assert!(matches!(error, Error::Interrupted(_)), "{what}: {error:?}");
                let report = report(&dir);
                assert_eq!(report["outcome"], "interrupted", "{what}");
                // D454: what is there, and nothing else.
                let there = left.iter().filter(|name| name.ends_with(".las"));
                let mut there: Vec<String> = there.map(|name| dir.text(name)).collect();
                // Those of `west` come first.
                there.reverse();
                let new = json!({"listed": there, "others": 0});
                assert_eq!(report["new_files"], new, "{what}");
                interrupted_with_files += usize::from(!there.is_empty());
                assert_ne!(dir.read("progress"), "100", "{what}");
                assert!(!merged || left.is_empty(), "{what}");
            }
        }
    }
    assert!(interrupted_with_files > 0);
}

/// D454: a file that is written in the turn of its chunk, which here waits for the one
/// before, is named like the others, and all of them in the order of the chunks.
#[test]
fn files_written_in_turn_are_told() {
    let stages = json!([
        {"algoname": "write_las", "output": "@/*.las"},
        {"algoname": "local_maximum", "ws": 15, "output": "@/*.geojson"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b.tif"}
    ]);
    let dir = Dir::new();
    let taken = dir.0.join("b.tif").join("in");
    let east_is_written = AtomicU64::new(0);
    let disk = move |path: &std::path::Path| {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.contains(".las") && name.contains("east") {
            east_is_written.store(1, Ordering::Relaxed);
        } else if name.contains(".las") {
            // The first chunk ends after the second. Whichever does, the report is the same.
            let start = std::time::Instant::now();
            while east_is_written.load(Ordering::Relaxed) == 0 && start.elapsed().as_secs() < 5 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        std::fs::create_dir_all(&taken)
    };
    let (ended, _, report) = on_a_disk((&json!({}), &stages), &dir, false, disk);
    let message = ended.message.unwrap();
    assert!(message.contains("cannot give its name to"), "{message}");
    let names = ["west.las", "west.geojson", "east.las", "east.geojson"];
    let listed = report["new_files"]["listed"].as_array().unwrap();
    let listed = listed.iter().map(|name| name.as_str().unwrap());
    let listed = listed.map(|name| name.rsplit(['/', '\\']).next().unwrap());
    assert!(listed.eq(names), "{report}");
}

/// D454: a file that is written in its turn and cannot get its name ends the run once its
/// chunk has written others. The report names every file that is there, once.
#[test]
fn the_other_files_of_a_chunk_that_fails_in_its_turn_are_told() {
    let stages = json!([
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/*.tif"},
        {"algoname": "local_maximum", "ws": 15, "output": "@/*.geojson"},
        {"algoname": "write_las", "output": "@/*.las"}
    ]);
    for blocked in ["west", "east"] {
        for keep_going in [false, true] {
            let dir = Dir::new();
            let taken = dir.0.join(format!("{blocked}.geojson"));
            let within = taken.join("in");
            let disk = move |_: &std::path::Path| std::fs::create_dir_all(&within);
            let (ended, _, report) = on_a_disk((&json!({}), &stages), &dir, keep_going, disk);
            let what = format!("{blocked} {keep_going}: {:?}", ended.message);
            assert!(ended.error.is_some(), "{what}");
            std::fs::remove_dir_all(&taken).unwrap();
            // Names within the directory: the report writes `/` on Windows too.
            let place = dir.text("").replace('\\', "/");
            let texts = |files: &Value| -> Vec<String> {
                let files = files.as_array().unwrap().iter();
                let files = files.map(|file| file.as_str().unwrap().replace('\\', "/"));
                files
                    .map(|file| file.strip_prefix(&place).unwrap().to_owned())
                    .collect()
            };
            let mut told = texts(&report["new_files"]["listed"]);
            assert!(!told.iter().any(|name| name.contains(blocked)), "{what}");
            let chunks = report["failed_chunks"]["listed"].as_array().unwrap();
            assert_eq!(chunks.len(), 1, "{what}");
            assert_eq!(chunks[0]["name"], blocked, "{what}");
            let of_failed = texts(&chunks[0]["files"]);
            assert_eq!(of_failed, [".tif", ".las"].map(|e| format!("{blocked}{e}")));
            told.extend(of_failed);
            told.sort();
            assert_eq!(told, dir.names(), "{what}");
        }
    }
}

/// D454: of a run that failed the report names the files of the chunks that were done,
/// 1,000 at most, those of the first chunks whatever thread was the first to end one,
/// and counts the others.
#[test]
fn the_first_of_many_new_files_are_told() {
    let stages = json!([
        {"algoname": "hulls", "output": "@/a/*.geojson"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b.tif"}
    ]);
    let dir = Dir::new();
    let taken = dir.0.join("b.tif").join("in");
    let disk = move |_: &std::path::Path| std::fs::create_dir_all(&taken);
    let small = json!({"chunk": 4.5});
    let (ended, _, report) = on_a_disk((&small, &stages), &dir, false, disk);
    let message = ended.message.unwrap();
    assert!(message.contains("cannot give its name to"), "{message}");
    let there = std::fs::read_dir(dir.0.join("a")).unwrap().count();
    assert!(there > 1000, "{there}");
    let new = &report["new_files"];
    assert_eq!(new["others"], there - 1000);
    let listed = new["listed"].as_array().unwrap();
    assert_eq!(listed.len(), 1000);
    // The number of the chunk is the last thing in the name.
    let numbers = listed.iter().map(|name| {
        let name = name.as_str().unwrap().strip_suffix(".geojson").unwrap();
        name.rsplit_once('_').unwrap().1.parse::<usize>().unwrap()
    });
    assert!(numbers.eq(0..1000), "{listed:?}");
}

/// EN-45: a chunk beside another, which run at once on one thread too, gives no file its name
/// once there is a signal, however soon it is done. One that had its name before keeps it.
#[test]
fn a_chunk_beside_another_names_no_file_after_a_signal() {
    for (at, is_named) in [("end", false), ("merge", true)] {
        let dir = Dir::new();
        let stages = json!([{"algoname": "filter", "filter": ["Z < 0"]},
            {"algoname": "write_las", "output": dir.text("*_out.las")}]);
        let input = Input::new(&tiles(), &json!({"chunk": 40}), &stages);
        let plan = input.plan();
        assert!(plan.chunks().len() > 2);
        let has_signal = AtomicBool::new(false);
        let named = Mutex::new(Vec::new());
        let call = |call: &'static str, chunk: Option<&StageChunk<'_>>| {
            let Some(chunk) = chunk else { return Ok(()) };
            let place = chunk.plan().place();
            if place == 1 && call == at {
                has_signal.store(true, Ordering::SeqCst);
            } else if place != 1 && call == "begin" {
                // Only the second gets on.
                let since = Instant::now();
                while chunk.runner().check().is_ok() {
                    assert!(since.elapsed() < Duration::from_secs(60), "no signal came");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if call == "commit" {
                named.lock().unwrap().push(place);
            }
            Ok(())
        };
        let interrupted = || (has_signal.load(Ordering::SeqCst)).then_some(Signal::Interrupt);
        let engine = hooked(&plan, Needs::default(), &call);
        let files = OutputFiles::new(false, None).unwrap();
        let ended = run(engine, &pool(1), &files, |s| s.interrupted = &interrupted);
        let error = ended.error.unwrap().error;
        assert!(matches!(error, Error::Interrupted(_)), "{at}: {error:?}");
        let wanted: &[usize] = if is_named { &[1] } else { &[] };
        assert_eq!(*named.lock().unwrap(), wanted, "{at}");
        assert_eq!(outputs(&dir).len(), wanted.len(), "{at}: {:?}", dir.names());
    }
}

/// Runs the stages with an older file under each of these names, and with a disk that
/// refuses the output that it gets as the one of this number, or a signal while it writes
/// that one. Gives how the run ended, how many outputs the disk got, and the names under
/// which the older file is no longer.
fn at_the_disk(
    (catalog, stages): (&Value, &Value),
    (names, dir): (&[&str], &Dir),
    at: usize,
    is_signal: bool,
) -> (Option<Error>, String, usize, Vec<String>) {
    let input = Input::new(&tiles()[..2], catalog, stages);
    let plan = input.plan();
    for name in names {
        std::fs::write(dir.0.join(name), "old").unwrap();
    }
    let sent = Arc::new(AtomicU64::new(0));
    let has_signal = Arc::new(AtomicU64::new(0));
    let files = OutputFiles::syncing({
        let (sent, has_signal) = (Arc::clone(&sent), Arc::clone(&has_signal));
        move |_, path| {
            // The names follow, with their directories.
            if path.is_dir() {
                return Ok(());
            }
            if sent.fetch_add(1, Ordering::SeqCst) != at as u64 {
                return Ok(());
            }
            if is_signal {
                has_signal.store(1, Ordering::SeqCst);
                return Ok(());
            }
            Err(std::io::Error::other("the disk is gone"))
        }
    });
    let interrupted = || (has_signal.load(Ordering::SeqCst) > 0).then_some(Signal::Interrupt);
    let engine = Engine::new(&plan).unwrap();
    let ended = run(engine, &pool(3), &files, |settings| {
        settings.interrupted = &interrupted;
    });
    let new = dir.names().into_iter();
    let new = new.filter(|name| std::fs::read(dir.0.join(name)).unwrap() != b"old");
    let message = ended.message.unwrap_or_default();
    let error = ended.error.map(|error| error.error);
    (
        error,
        message,
        sent.load(Ordering::SeqCst) as usize,
        new.collect(),
    )
}

/// EN-45: every output of a run is on the disk before the run is asked for the last time
/// whether it stops, and only then does the first get its name. So an error of the disk
/// at any of them, and a signal while any is written, leave every older file.
#[test]
fn no_output_has_its_name_before_all_are_on_the_disk() {
    // Points, a raster, rasters that a VRT lists, and the raster as a COG.
    let of_run = json!([
        {"algoname": "write_las", "output": "@/a.las"},
        {"algoname": "rasterize", "res": 5, "method": "max", "uid": "b", "output": "@/b.tif"},
        {"algoname": "rasterize", "res": 5, "method": "min", "output": "@/c.vrt"},
        {"algoname": "write_cog", "connect": "b", "output": "@/d.tif"}
    ]);
    // The same of one chunk.
    let of_chunk = json!([
        {"algoname": "write_las", "output": "@/a_*.las"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b_*.tif"}
    ]);
    // The same of a chunk whose points come together behind a stage that leads (EN-26). One
    // that writes a file never does.
    let of_loaded = json!([
        {"algoname": "filter", "filter": "Intensity < 0"},
        {"algoname": "write_las", "output": "@/a_*.las"},
        {"algoname": "nothing", "loop": true},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b_*.tif"}
    ]);
    let input = Input::new(&tiles()[..2], &json!({}), &of_loaded);
    let plan = input.plan();
    assert_eq!((plan.mode(), plan.in_batches().len()), (Mode::Loaded, 1));
    let (many, one) = (json!({}), json!({"chunk": 1_000_000}));
    for (catalog, stages, least) in [
        (&many, of_run, 6),
        (&one, of_chunk, 2),
        (&one, of_loaded, 2),
    ] {
        let run_at = |names: &[&str], at, is_signal| {
            let dir = Dir::new();
            let place = dir.0.to_str().unwrap().replace('\\', "/");
            let text = stages.to_string().replace("@/", &format!("{place}/"));
            let stages = serde_json::from_str(&text).unwrap();
            at_the_disk((catalog, &stages), (names, &dir), at, is_signal)
        };
        let (error, message, count, names) = run_at(&[], usize::MAX, false);
        assert!(error.is_none(), "{message}");
        // Each once.
        assert_eq!(names.len(), count, "{names:?}");
        assert!(count >= least, "{names:?}");
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        for at in 0..count {
            let (error, message, _, new) = run_at(&names, at, false);
            assert!(error.is_some(), "{at}");
            assert!(message.contains("the disk is gone"), "{at}: {message}");
            assert!(message.contains("stage "), "{at}: {message}");
            assert_eq!(new, [""; 0], "{at}: {message}");
            let (error, _, _, new) = run_at(&names, at, true);
            assert!(
                matches!(error, Some(Error::Interrupted(_))),
                "{at}: {error:?}"
            );
            assert_eq!(new, [""; 0], "{at}");
        }
    }
}

/// Runs stages whose outputs are in a directory, `@`, on a disk that does this with each
/// file and directory; gives how the run ended, its warnings and its report.
fn on_a_disk(
    (catalog, stages): (&Value, &Value),
    dir: &Dir,
    keep_going: bool,
    disk: impl Fn(&std::path::Path) -> std::io::Result<()> + Send + Sync + 'static,
) -> (Ended, Vec<String>, Value) {
    let place = dir.0.to_str().unwrap().replace('\\', "/");
    let text = stages.to_string().replace("@/", &format!("{place}/"));
    let input = Input::new(
        &tiles()[..2],
        catalog,
        &serde_json::from_str(&text).unwrap(),
    );
    let plan = input.plan();
    let files = OutputFiles::syncing(move |_, path| disk(path));
    let told = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(warning) = message {
            told.lock().unwrap().push(warning.to_owned());
        }
    };
    let engine = Engine::new(&plan).unwrap();
    let ended = run(engine, &pool(2), &files, |settings| {
        settings.tell = &tell;
        settings.keep_going = keep_going;
    });
    let report = serde_json::from_str(&ended.report.to_json()).unwrap();
    (ended, told.into_inner().unwrap(), report)
}

/// D404: once a run is over, each directory in which it gave names goes to the disk, that
/// of a directory that it made too, and one that the disk refuses is a warning. The time
/// of all that is in the report, beside that of the stages.
#[test]
#[cfg(unix)]
fn the_directories_of_new_names_go_to_the_disk() {
    let stages = json!([
        {"algoname": "write_las", "output": "@/made/a_*.las"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b.tif"}
    ]);
    let wait = std::time::Duration::from_millis(20);
    for refuses in [false, true] {
        let dir = Dir::new();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let disk = {
            let sent = Arc::clone(&sent);
            move |path: &std::path::Path| {
                std::thread::sleep(wait);
                sent.lock().unwrap().push((path.to_owned(), path.is_dir()));
                match refuses && path.ends_with("made") {
                    true => Err(std::io::Error::other("the disk is gone")),
                    false => Ok(()),
                }
            }
        };
        let (ended, told, report) = on_a_disk((&json!({}), &stages), &dir, false, disk);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let sent = sent.lock().unwrap();
        // The two files of the chunks and the raster, then each directory once.
        let dirs: Vec<_> = sent.iter().map(|(_, is_dir)| *is_dir).collect();
        assert_eq!(dirs, [false, false, false, true, true], "{sent:?}");
        // The directory for temporary files is a link on macOS.
        let of_run = dir.0.canonicalize().unwrap();
        assert_eq!(sent[3].0, of_run);
        assert_eq!(sent[4].0, of_run.join("made"));
        let seconds = report["seconds_syncing"].as_f64().unwrap();
        assert!(seconds >= 5.0 * wait.as_secs_f64(), "{seconds}");
        assert_eq!(told.len(), usize::from(refuses), "{told:?}");
        assert_eq!(report["warnings"]["listed"], json!(told));
        if refuses {
            assert!(told[0].contains("/made': the disk is gone"), "{told:?}");
        }
    }
}

/// A name that cannot be given when others were: the error says how many files are new and
/// which, and the report has them all, also those of a chunk.
#[test]
fn files_that_are_new_when_a_later_name_cannot_be_given_are_told() {
    let of_run = json!([
        {"algoname": "write_las", "output": "@/a.las"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b.tif"},
        {"algoname": "write_las", "output": "@/d.las"}
    ]);
    let of_chunk = json!([
        {"algoname": "write_las", "output": "@/a_*.las"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "@/b_*.tif"},
        {"algoname": "write_las", "output": "@/d_*.las"}
    ]);
    let one = json!({"chunk": 1_000_000});
    for (stages, is_chunk) in [(of_run, false), (of_chunk, true)] {
        for keep_going in [false, true] {
            let dir = Dir::new();
            let names = ["a", "b"].map(|name| match is_chunk {
                true => format!("{name}_west_0"),
                false => name.to_owned(),
            });
            // No file can take the name of a directory that holds something.
            let taken = dir.0.join(format!("{}.tif", names[1])).join("in");
            let disk = move |_: &std::path::Path| std::fs::create_dir_all(&taken);
            let (ended, _, report) = on_a_disk((&one, &stages), &dir, keep_going, disk);
            let message = ended.message.unwrap();
            let new = format!("{}.las", names[0]);
            assert!(
                message.contains("'rasterize': cannot give its name to"),
                "{message}"
            );
            assert!(message.contains("; 1 of 3 files are new, '"), "{message}");
            let rest = format!("{new}', and the others did not get their names");
            assert!(message.ends_with(&rest), "{message}");
            assert_eq!(report["error"], message);
            let listed = |files: &Value| {
                let files = files.as_array().unwrap();
                files.len() == 1 && files[0].as_str().unwrap().ends_with(&new)
            };
            let chunks = report["failed_chunks"]["listed"].as_array().unwrap();
            if is_chunk {
                assert_eq!(chunks.len(), 1, "{report}");
                assert_eq!(chunks[0]["name"], "west_0");
                assert!(listed(&chunks[0]["files"]), "{report}");
                // In one place alone (D454).
                assert_eq!(report["new_files"], json!({"listed": [], "others": 0}));
            } else {
                assert!(
                    chunks.is_empty() && listed(&report["new_files"]["listed"]),
                    "{report}"
                );
            }
        }
    }
}

/// The same bytes for any number of threads (EN-40), but for what is measured.
#[test]
fn results_and_reports_do_not_depend_on_the_threads() {
    let files = [data("synthetic/edges/tiles")];
    for loaded in [false, true] {
        for wrong in [None, Some(("end", 3, Wrong::Fails))] {
            let mut first: Option<(String, Value, Told)> = None;
            for threads in [1, 2, 8] {
                let dir = Dir::new();
                let case = Case {
                    threads,
                    loaded,
                    keep_going: true,
                    wrong,
                    files: files.to_vec(),
                    catalog: json!({"chunk": 25, "buffer": 2}),
                    ..Case::default()
                };
                let (ended, told) = case.run(&dir);
                assert!(ended.error.is_none(), "{:?}", ended.message);
                assert_eq!(ended.failed.len(), usize::from(wrong.is_some()));
                let mut report = report(&dir);
                // Measured, or of this run.
                for pointer in ["/seconds", "/seconds_syncing", "/threads", "/memory/peak"] {
                    *report.pointer_mut(pointer).unwrap() = Value::Null;
                }
                for stage in report["stages"].as_array_mut().unwrap() {
                    stage["seconds"] = Value::Null;
                }
                let found = (dir.read("result.json"), report, told);
                match &first {
                    Some(first) => assert_eq!(&found, first, "{threads} threads"),
                    None => first = Some(found),
                }
            }
        }
    }
}

/// A file that a stage neither commits nor discards is a defect, and not a run that
/// says it wrote what is not there. One that is discarded is gone.
#[test]
fn a_file_that_is_forgotten_is_an_error() {
    for (merged, last) in [
        (false, Last::Forgotten),
        (false, Last::SecondForgotten),
        (true, Last::Forgotten),
        (false, Last::Discarded),
        (true, Last::Discarded),
    ] {
        for keep_going in [false, true] {
            let dir = Dir::new();
            let case = Case {
                merged,
                keep_going,
                last,
                ..Case::default()
            };
            let (ended, _) = case.run(&dir);
            let is_whole = ended.error.is_none() && ended.failed.is_empty();
            assert_eq!(is_whole, last == Last::Discarded, "{merged} {last:?}");
            let outcome = report(&dir)["outcome"].clone();
            assert_eq!(outcome == "completed", is_whole, "{outcome}");
            let left = outputs(&dir);
            assert!(!left.iter().any(|name| name.contains(".las")), "{left:?}");
        }
    }
}

/// EN-10: a directory in which no file can be made is found before a point is read,
/// and what was there stays.
#[test]
fn a_directory_that_cannot_be_written_to_is_found_first() {
    for merged in [false, true] {
        let dir = Dir::new();
        let case = Case {
            merged,
            ..Case::default()
        };
        // It comes between the plan and the run.
        let place = dir.0.join("new");
        let calls = Mutex::new(Vec::new());
        let before = || std::fs::write(&place, "a file").unwrap();
        let (ended, _) = case.run_after(
            &dir,
            &|call| calls.lock().unwrap().push(call.to_owned()),
            &before,
        );
        if merged {
            assert!(ended.error.is_none(), "{:?}", ended.message);
            continue;
        }
        assert!(ended.message.unwrap().contains("new"));
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(dir.read("new"), "a file");
        assert_eq!(report(&dir)["outcome"], "failed");
    }
}

/// Removes a directory in which another chunk may just make a file.
#[cfg(unix)]
fn remove_dir(place: &std::path::Path) {
    for _ in 0..1000 {
        match std::fs::remove_dir_all(place) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            _ => return,
        }
    }
    panic!("{} cannot be removed", place.display());
}

/// The directory of the outputs goes while the first chunk runs: an error, or a
/// directory that is made again, and never a run that says it wrote what is not there.
#[test]
#[cfg(unix)]
fn a_directory_that_goes_away() {
    for (call, keep_going) in [("points", false), ("end", false), ("end", true)] {
        let dir = Dir::new();
        let case = Case {
            threads: 1,
            keep_going,
            ..Case::default()
        };
        let place = dir.0.join("new");
        let gone = std::sync::Once::new();
        let (ended, _) = case.run_told(&dir, &|now| {
            if now == call {
                gone.call_once(|| remove_dir(&place));
            }
        });
        let message = ended.message.unwrap_or_default();
        assert!(!message.is_empty(), "{call}");
        assert!(message.contains(".las"), "{message}");
        assert!(!outputs(&dir).iter().any(|name| name.ends_with(".part")));
    }
}

/// A disk that is full: the log is given up with a warning, once, and a report that is
/// not written leaves the progress below 100.
#[test]
#[cfg(target_os = "linux")]
fn a_full_disk() {
    let input = Input::new(&tiles(), &json!({}), &json!([{"algoname": "summarise"}]));
    let plan = input.plan();
    let dir = Dir::new();
    let (full, progress) = {
        let mut claims = plan.claims();
        let full = claims.claim_text("a test", "/dev/full".as_ref()).unwrap();
        let progress = PathBuf::from(dir.text("progress"));
        (full, claims.claim_text("a test", &progress).unwrap())
    };
    for of_report in [false, true] {
        let warnings = Mutex::new(Vec::new());
        let tell = |message: Message<'_>| {
            warnings.lock().unwrap().push(format!("{message:?}"));
        };
        let (pool, files) = (pool(2), OutputFiles::new(false, None).unwrap());
        let engine = Engine::new(&plan).unwrap();
        let ended = run(engine, &pool, &files, |settings| {
            settings.tell = &tell;
            settings.progress_file = Some(&progress);
            let file = match of_report {
                true => &mut settings.report_file,
                false => &mut settings.progress_file,
            };
            *file = Some(&full);
        });
        if of_report {
            assert!(ended.error.is_none());
            assert_eq!(ended.unwritten.len(), 1);
            assert_ne!(dir.read("progress"), "100");
        } else {
            // It fails at its start: before anything is read (V230).
            assert!(ended.message.unwrap().contains("/dev/full"));
        }
    }
}
