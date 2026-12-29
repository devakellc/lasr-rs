//! Runs that go on after a stop, by a checkpoint (EN-51).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

use serde_json::{Value, json};

/// A directory of a test, removed when it is dropped, in which the program runs.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The status, standard output and standard error of a run.
type Ran = (Option<i32>, String, String);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-checkpoint-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data");
        let from = data.join("synthetic/pdrf6/dataset.las");
        fs::write(dir.join("in.las"), fs::read(from).unwrap()).unwrap();
        Self(dir)
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        command.current_dir(&self.0).args(["run", "p.json"]);
        command.args(["--no-progress", "--memory", "256M", "--report", "r.json"]);
        command.args(arguments);
        command
    }

    fn run(&self, arguments: &[&str]) -> Ran {
        let output = self.command(arguments).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code(),
            text(output.stdout),
            text(output.stderr),
        )
    }

    /// A pipeline over the points in squares, with these keys of its catalog.
    fn pipeline(&self, catalog: &Value, stages: &Value) {
        let mut first = json!({"algoname": "build_catalog", "files": ["in.las"], "chunk": 9,
            "buffer": 2});
        let more = catalog.as_object().unwrap().clone();
        first.as_object_mut().unwrap().extend(more);
        let mut all = vec![first, json!({"algoname": "reader"})];
        all.extend(stages.as_array().unwrap().iter().cloned());
        let text = json!({"processing": {"ncores": [3]}, "pipeline": all});
        fs::write(self.0.join("p.json"), text.to_string()).unwrap();
    }

    /// The outputs, with when each was written.
    fn outputs(&self) -> BTreeMap<String, (Vec<u8>, SystemTime)> {
        let files = fs::read_dir(self.0.join("out")).unwrap().map(|file| {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            let modified = file.metadata().unwrap().modified().unwrap();
            (name, (fs::read(file.path()).unwrap(), modified))
        });
        files.collect()
    }

    fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        let files = self.outputs().into_iter();
        files.map(|(name, (bytes, _))| (name, bytes)).collect()
    }

    /// The chunks of the last run, and those of them that were done before.
    fn chunks(&self) -> [u64; 2] {
        let report = fs::read(self.0.join("r.json")).unwrap();
        let report: Value = serde_json::from_slice(&report).unwrap();
        ["chunks", "chunks_done_before"].map(|key| report["plan"][key].as_u64().unwrap())
    }

    fn noted(&self) -> Vec<String> {
        let text = fs::read_to_string(self.0.join("c")).unwrap();
        text.lines().map(str::to_owned).collect()
    }
}

/// Stages of every kind of file for each chunk, one that draws at random included.
fn stages() -> Value {
    json!([
        {"algoname": "sampling_voxel", "res": 1.5},
        {"algoname": "rasterize", "res": 1, "window": 3, "method": ["max", "count"],
            "output": "out/*_max.tif"},
        {"algoname": "hulls", "output": "out/*.geojson"},
        {"algoname": "filter", "filter": ["Z < 210"]},
        {"algoname": "write_las", "output": "out/*.laz"},
    ])
}

const NEW: &[&str] = &["--checkpoint", "c"];
const GO_ON: &[&str] = &["--checkpoint", "c", "--resume"];

/// A run that was stopped after some of its chunks, in the middle of a line too, gives the
/// files and the result of one that was not, and does nothing for the chunks that were
/// done.
#[test]
fn a_run_goes_on_where_it_was() {
    let dir = Dir::new();
    dir.pipeline(&json!({}), &stages());
    let (status, expected, told) = dir.run(&[]);
    assert_eq!((status, told.as_str()), (Some(0), ""));
    let files = dir.contents();
    fs::remove_dir_all(dir.0.join("out")).unwrap();

    assert_eq!(dir.run(NEW), (Some(0), expected.clone(), String::new()));
    assert_eq!(dir.contents(), files);
    let mut lines = dir.noted();
    let [chunks, before] = dir.chunks();
    assert_eq!((lines.len() as u64, before), (chunks + 1, 0));
    assert!(chunks >= 16, "{chunks}");

    for (kept, rest) in [
        (chunks as usize, ""),
        (7, r#"{"chunk":3,"fi"#),
        (0, ""),
        (1, "{"),
    ] {
        let begun = lines[..=kept].join("\n") + "\n" + rest;
        fs::write(dir.0.join("c"), begun).unwrap();
        let was = dir.outputs();
        // What the chunks that are not noted left, some of it.
        let noted = |name: &str| {
            let of = lines[1..=kept].iter().map(|line| {
                let line: Value = serde_json::from_str(line).unwrap();
                format!("in_{}", line["chunk"])
            });
            let stem = name.split(['.']).next().unwrap().replace("_max", "");
            of.into_iter().any(|chunk| chunk == stem)
        };
        for name in was.keys().filter(|name| !noted(name)).step_by(2) {
            fs::remove_file(dir.0.join("out").join(name)).unwrap();
        }
        assert_eq!(dir.run(GO_ON), (Some(0), expected.clone(), String::new()));
        assert_eq!(dir.contents(), files);
        assert_eq!(dir.chunks(), [chunks, kept as u64]);
        let is = dir.outputs();
        for name in was.keys().filter(|name| noted(name)) {
            assert_eq!(was[name].1, is[name].1, "{name}");
        }
        // The chunks that ran again have other times, and lines.
        lines = dir.noted();
        assert_eq!(lines.len() as u64, chunks + 1);
    }

    // A plan says how it goes on, and leaves the file as it is.
    let torn = lines[..3].join("\n") + "\n{";
    fs::write(dir.0.join("c"), &torn).unwrap();
    let mut plan = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    plan.current_dir(&dir.0).args(["plan", "p.json"]);
    let output = plan
        .args(["--memory", "256M"])
        .args(GO_ON)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(fs::read_to_string(dir.0.join("c")).unwrap(), torn);

    // Killed before the first line was whole: the run begins.
    fs::write(dir.0.join("c"), &lines[0][..40]).unwrap();
    assert_eq!(dir.run(GO_ON).0, Some(0));
    assert_eq!(dir.chunks(), [chunks, 0]);
    assert_eq!(dir.noted()[0], lines[0]);
}

/// A process that is killed, wherever it is, leaves a checkpoint that a run goes on with.
#[test]
fn a_killed_run_goes_on() {
    let dir = Dir::new();
    dir.pipeline(&json!({"chunk": 3}), &stages());
    let begin = std::time::Instant::now();
    let (status, expected, _) = dir.run(&[]);
    assert_eq!(status, Some(0));
    let time = begin.elapsed();
    let files = dir.contents();
    fs::remove_dir_all(dir.0.join("out")).unwrap();
    let mut arguments = NEW;
    for part in [2, 3, 4, 5, 6] {
        let mut run = dir.command(arguments).spawn().unwrap();
        std::thread::sleep(time / part);
        let _ = run.kill();
        run.wait().unwrap();
        if dir.0.join("c").exists() {
            arguments = GO_ON;
        }
    }
    let (status, result, told) = dir.run(arguments);
    assert_eq!((status, result), (Some(0), expected), "{told}");
    let mut found = dir.contents();
    // What was being written when it was killed has another name.
    found.retain(|name, _| !name.ends_with(".part"));
    assert_eq!(found, files);
}

/// The chunk of a file that was changed or removed runs again, with a warning, and so does
/// one that failed.
#[test]
fn a_chunk_whose_file_changed_runs_again() {
    let dir = Dir::new();
    dir.pipeline(&json!({}), &stages());
    let (_, expected, _) = dir.run(NEW);
    let files = dir.contents();
    let [chunks, _] = dir.chunks();
    fs::write(dir.0.join("out/in_5.laz"), "mine").unwrap();
    fs::remove_file(dir.0.join("out/in_6_max.tif")).unwrap();
    let (status, result, told) = dir.run(GO_ON);
    assert_eq!((status, result), (Some(0), expected.clone()));
    assert!(
        told.contains("changed or are gone: 2, the first for "),
        "{told}"
    );
    assert_eq!(dir.contents(), files);
    assert_eq!(dir.chunks(), [chunks, chunks - 2]);
    assert_eq!(dir.run(GO_ON), (Some(0), expected, String::new()));
    assert_eq!(dir.chunks(), [chunks, chunks]);
}

/// What another run began is not gone on with, and nothing is written then.
#[test]
fn another_run_does_not_go_on() {
    let dir = Dir::new();
    let refused = |arguments: &[&str], part: &str| {
        let (status, _, told) = dir.run(arguments);
        assert_eq!(status, Some(2), "{told}");
        assert!(told.contains(part), "{part}: {told}");
    };
    dir.pipeline(&json!({}), &stages());
    refused(GO_ON, "c is not there");
    refused(&["--resume"], "`resume` needs the file");
    refused(
        &["--checkpoint", "c", "--allow-missing"],
        "excludes `--allow-missing`",
    );
    assert!(!dir.0.join("c").exists());
    assert_eq!(dir.run(NEW).0, Some(0));
    let noted = dir.noted();
    refused(NEW, "c is there already");

    let mut other = stages();
    other[0]["res"] = json!(1.6);
    dir.pipeline(&json!({}), &other);
    refused(GO_ON, "the stages of the pipeline are not the same");
    dir.pipeline(&json!({"buffer": 2.5}), &stages());
    refused(GO_ON, "`buffer`, `chunk`");
    // The identifiers of the stages are no part of it, nor is the number of threads.
    let mut named = stages();
    named[1]["uid"] = json!("another");
    dir.pipeline(&json!({}), &named);
    let more = [GO_ON, &["--threads", "1"]].concat();
    assert_eq!(dir.run(&more).0, Some(0));

    let held = fs::File::open(dir.0.join("c")).unwrap();
    held.lock().unwrap();
    refused(GO_ON, "another run is using it");
    held.unlock().unwrap();
    drop(held);

    // The same points, written again later.
    let source = dir.0.join("in.las");
    let bytes = fs::read(&source).unwrap();
    fs::write(&source, bytes).unwrap();
    let later = SystemTime::now() + std::time::Duration::from_secs(60);
    let file = fs::File::options().write(true).open(&source).unwrap();
    file.set_modified(later).unwrap();
    drop(file);
    refused(GO_ON, "in.las has changed since");
    assert_eq!(dir.noted(), noted);

    for (text, part) in [
        ("no json\n", "is no checkpoint"),
        ("{}\n", "is of another run"),
    ] {
        fs::write(dir.0.join("c"), text).unwrap();
        refused(GO_ON, part);
    }
}

/// A pipeline of which something is in no file of a chunk has no checkpoint. The keys of
/// the pipeline do what the options do.
#[test]
fn a_pipeline_that_cannot_go_on_is_refused() {
    let dir = Dir::new();
    for (stage, part) in [
        (
            json!({"algoname": "summarise"}),
            "'summarise': its result is made of all chunks",
        ),
        (
            json!({"algoname": "write_las", "output": "all.las"}),
            "'write_las': it writes one file for the run",
        ),
        (
            json!({"algoname": "local_maximum", "ws": 3, "output": "*.geojson"}),
            "'local_maximum': the trees of a chunk are numbered",
        ),
        (
            json!({"algoname": "callback"}),
            "'callback': it gives the points of every chunk",
        ),
        (
            json!({"algoname": "add_rgb"}),
            "no stage writes a file for each chunk",
        ),
    ] {
        dir.pipeline(&json!({}), &json!([stage]));
        let (status, _, told) = dir.run(NEW);
        assert_eq!(status, Some(2), "{told}");
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!dir.0.join("c").exists());

    dir.pipeline(&json!({}), &stages());
    let path = dir.0.join("p.json");
    let mut text: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    text["processing"]["checkpoint"] = json!("c");
    fs::write(&path, text.to_string()).unwrap();
    assert_eq!(dir.run(&[]).0, Some(0));
    text["processing"]["resume"] = json!(true);
    fs::write(&path, text.to_string()).unwrap();
    assert_eq!(dir.run(&[]).0, Some(0));
    let [chunks, before] = dir.chunks();
    assert_eq!(chunks, before);
}
