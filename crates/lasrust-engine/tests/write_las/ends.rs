//! Runs that do not end well (EN-39, EN-43 to EN-45): nothing is left under the
//! name of an output but what is whole.

use std::sync::atomic::{AtomicBool, Ordering};

use lasrust_engine::platform::Signal;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::engine::{On, on_engine};
use super::random::{made, records};
use super::run::{Before, Dir, Done, How, run};

/// Four files of 5,000 points, and a pipeline over them.
fn four(dir: &Dir, output: &str) -> Value {
    let files: Vec<String> = (0..4)
        .map(|i| {
            let name = dir.text(&format!("{i}.las"));
            std::fs::write(&name, made(5_000, i, [f64::from(i) * 100.0, 0.0])).unwrap();
            name
        })
        .collect();
    std::fs::create_dir(dir.0.join("out")).unwrap();
    json!({"pipeline": [
        {"algoname": "build_catalog", "files": files},
        {"algoname": "reader"},
        {"algoname": "write_las", "output": dir.0.join("out").join(output)},
    ]})
}

fn left(dir: &Dir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.0.join("out"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

const BATCH: u64 = 1_000;

/// Runs with an error, or worse, at the third batch of the third chunk, and
/// chunks one after the other.
fn broken(output: &str, how: How<'_>, breaks: fn() -> Result<(), Error>) -> (Dir, Done) {
    let dir = Dir::new();
    let document = four(&dir, output);
    let done = run(
        &document,
        How {
            threads: 1,
            batch: Some(BATCH),
            before: &|chunk, batch| {
                if (chunk, batch) == (2, 2) {
                    return breaks();
                }
                Ok(())
            },
            ..how
        },
    );
    (dir, done.unwrap())
}

fn an_error() -> Result<(), Error> {
    Err(Error::Stage("a stage failed".into()))
}

fn a_panic() -> Result<(), Error> {
    panic!("a defect")
}

#[test]
fn a_run_that_fails_leaves_no_merged_file() {
    for breaks in [an_error, a_panic] {
        for output in ["all.las", "all.laz", "all.copc.laz"] {
            let (dir, done) = broken(output, How::default(), breaks);
            assert!(done.error.is_some());
            assert_eq!(left(&dir), [""; 0]);
        }
    }
}

#[test]
fn a_run_that_fails_keeps_the_files_of_whole_chunks() {
    for breaks in [an_error, a_panic] {
        let (dir, done) = broken("*_out.laz", How::default(), breaks);
        assert!(done.error.is_some());
        let names = left(&dir);
        assert!(
            names.starts_with(&["0_out.laz".into(), "1_out.laz".into()]),
            "{names:?}"
        );
        assert!(!names.contains(&"2_out.laz".into()), "{names:?}");
        assert!(
            names.iter().all(|name| name.ends_with("_out.laz")),
            "{names:?}"
        );
        for name in names {
            let data = std::fs::read(dir.0.join("out").join(&name)).unwrap();
            assert_eq!(records(&data).len(), 5_000, "{name}");
        }
    }
}

/// What a chunk gave that failed is taken out of the merged file (D212), which
/// is then that of the other chunks to the last byte.
#[test]
fn a_run_that_keeps_going_writes_the_other_chunks() {
    let how = How {
        keep_going: true,
        ..How::default()
    };
    for breaks in [an_error, a_panic] {
        for output in ["all.las", "all.laz", "all.copc.laz"] {
            let (dir, done) = broken(output, how, breaks);
            assert_eq!(done.error, None);
            assert_eq!(done.failed.len(), 1);
            assert_eq!(done.failed[0].0, 2);
            assert_eq!(left(&dir), [output]);
            let with = std::fs::read(dir.0.join("out").join(output)).unwrap();

            let mut without: Value = json!({"pipeline": [
                {"algoname": "build_catalog"},
                {"algoname": "reader"},
                {"algoname": "write_las", "output": dir.0.join("out").join(output)},
            ]});
            let files = [0, 1, 3].map(|i| dir.text(&format!("{i}.las")));
            without["pipeline"][0]["files"] = json!(files);
            run(&without, How::default()).unwrap();
            let other = std::fs::read(dir.0.join("out").join(output)).unwrap();
            assert!(with == other, "{output}");
        }
        let (dir, done) = broken("*.las", how, breaks);
        assert_eq!((done.error, done.failed.len()), (None, 1));
        assert_eq!(left(&dir), ["0.las", "1.las", "3.las"]);
    }
}

/// A run in which no chunk gives a point and some fail writes no merged file, and
/// says so: what had its name stays (OQ-199). One without a failure does, and so
/// does one in which another chunk gave points.
#[test]
fn a_merged_file_without_points_after_failures() {
    let all: Before<'_> = &|_, _| an_error();
    let one: Before<'_> = &|chunk, _| if chunk == 1 { an_error() } else { Ok(()) };
    for (before, filter, failed, kept) in [
        (all, "PointSourceID >= 0", 4, true),
        (one, "PointSourceID == 1", 1, true),
        (one, "PointSourceID == 2", 1, false),
    ] {
        for output in ["all.las", "all.laz", "all.copc.laz"] {
            let dir = Dir::new();
            let mut document = four(&dir, output);
            document["pipeline"][2]["filter"] = json!([filter]);
            let path = dir.0.join("out").join(output);
            std::fs::write(&path, "an earlier file").unwrap();
            let how = How {
                batch: Some(BATCH),
                keep_going: true,
                before,
                ..How::default()
            };
            let done = run(&document, how).unwrap();
            assert_eq!((done.error, done.failed.len()), (None, failed));
            assert_eq!(left(&dir), [output]);
            let found = std::fs::read(&path).unwrap();
            if kept {
                assert!(found == b"an earlier file");
                assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
                let told =
                    format!("was not written: no chunk gave it a point, and {failed} failed");
                assert!(done.warnings[0].contains(&told), "{:?}", done.warnings);
            } else {
                if !output.ends_with(".copc.laz") {
                    assert_eq!(records(&found).len(), 5_000);
                }
                assert_eq!(done.warnings, [""; 0]);
            }
        }
    }
}

/// A chunk whose points were already written when it failed, more than wait to be
/// encoded.
#[test]
fn a_failed_chunk_that_had_written_much_is_taken_back() {
    let dir = Dir::new();
    let files = [1_000, 151_000, 10].map(|n: u32| {
        let name = dir.text(&format!("{n}.las"));
        let at = [f64::from(n), 0.0];
        std::fs::write(&name, made(n as usize, n, at)).unwrap();
        name
    });
    for output in ["all.las", "all.laz", "all.copc.laz"] {
        let document = |files: Value| {
            json!({"pipeline": [
                {"algoname": "build_catalog", "files": files},
                {"algoname": "reader"},
                {"algoname": "write_las", "output": dir.text(output)},
            ]})
        };
        let how = How {
            threads: 1,
            batch: Some(50_000),
            keep_going: true,
            before: &|chunk, batch| match (chunk, batch) {
                (1, 3) => an_error(),
                _ => Ok(()),
            },
            ..How::default()
        };
        let done = run(&document(json!(files)), how).unwrap();
        assert_eq!((done.error, done.failed.len()), (None, 1));
        let with = dir.read(output);
        run(&document(json!([files[0], files[2]])), How::default()).unwrap();
        assert!(with == dir.read(output), "{output}");
    }
}

#[test]
fn an_interrupted_run_leaves_no_merged_file() {
    let dir = Dir::new();
    let document = four(&dir, "all.laz");
    let asked = AtomicBool::new(false);
    let how = How {
        before: &|chunk, batch| {
            if (chunk, batch) == (1, 1) {
                asked.store(true, Ordering::SeqCst);
            }
            Ok(())
        },
        until_stopped: Some((1, 1)),
        interrupted: &|| asked.load(Ordering::SeqCst).then_some(Signal::Interrupt),
        threads: 1,
        batch: Some(BATCH),
        ..How::default()
    };
    let done = run(&document, how).unwrap();
    assert_eq!(done.error.unwrap(), "the run was interrupted");
    assert_eq!(left(&dir), [""; 0]);
}

/// A value that the format cannot hold is found when it is met (IO-25): the error
/// names the file, the attribute and the value.
#[test]
fn a_value_that_does_not_fit_ends_the_run() {
    let dir = Dir::new();
    let mut document = four(&dir, "all.las");
    let edit = json!({"algoname": "edit_attribute", "attribute": "Classification",
        "value": 100, "filter": ["PointSourceID == 2"]});
    document["pipeline"].as_array_mut().unwrap().insert(2, edit);
    let done = run(&document, How::default()).unwrap();
    let error = done.error.unwrap();
    for part in ["all.las", "Classification", "100"] {
        assert!(error.contains(part), "{error}");
    }
    assert_eq!(left(&dir), [""; 0]);
}

/// The variable that tells the test below that it is the child, and where it
/// writes.
#[cfg(unix)]
const CHILD: &str = "LASRUST_TEST_WRITE_LAS_FULL";

/// A disk that takes no more: a limit on the size of a file, which a shell sets
/// for a process of its own. What the system says is told with the name of the
/// file, and nothing is left.
#[cfg(unix)]
#[test]
fn a_full_disk_leaves_nothing() {
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = std::path::PathBuf::from(dir);
        let document = std::fs::read(dir.join("pipeline.json")).unwrap();
        let document = serde_json::from_slice(&document).unwrap();
        let error = match run(&document, How::default()) {
            Ok(done) => done.error.unwrap_or_default(),
            Err(error) => error,
        };
        std::fs::write(dir.join("error"), error).unwrap();
        return;
    }
    // The files of 5,000 points fit in the buffer, and are refused at their end;
    // that of 45,000 is while it is written.
    for (output, large) in [("all.las", false), ("*.las", false), ("all.las", true)] {
        let dir = Dir::new();
        let mut document = four(&dir, output);
        if large {
            let name = dir.text("large.las");
            std::fs::write(&name, made(45_000, 9, [0.0, 0.0])).unwrap();
            document["pipeline"][0]["files"] = json!([name]);
        }
        std::fs::write(dir.0.join("pipeline.json"), document.to_string()).unwrap();
        // 64 blocks of 512 or 1,024 bytes: less than one of the files.
        let child = std::process::Command::new("sh")
            .args(["-c", "trap '' XFSZ; ulimit -f 64; exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "ends::a_full_disk_leaves_nothing"])
            .env(CHILD, &dir.0)
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        let error = String::from_utf8(dir.read("error")).unwrap();
        assert!(
            error.contains(".las") && error.contains("os error"),
            "{error}"
        );
        assert_eq!(left(&dir), [""; 0], "{output}");
    }
}

/// Beyond the memory for them the pieces of a merged file wait in a file (EN-30): the
/// first chunk ends after all others came, which have more than that.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_later_chunks_do_not_wait_for_the_first() {
    let source = super::run::data().expect("LASRUST_DATA is not set");
    let source = source.join("lasr").join("bcts");
    let out = Dir::new();
    let wide = |name: &str| {
        json!({"algoname": "add_attribute", "name": name, "description": "",
            "data_type": "double", "scale": 1.0, "offset": 0.0})
    };
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [source.to_str().unwrap()], "chunk": 50},
        {"algoname": "reader"},
        wide("one"),
        wide("two"),
        wide("three"),
        {"algoname": "nothing", "stream": true},
        {"algoname": "write_las", "output": out.text("a.las")},
    ]});
    let others = std::sync::Mutex::new(std::collections::BTreeSet::new());
    let on = On {
        threads: 4,
        hook: &|chunk, points| {
            let place = chunk.plan().place();
            if place != 0 {
                let mut others = others.lock().unwrap();
                others.insert((place, points.len()));
                return Ok(());
            }
            // Of 2,834,350 points of more than 44 bytes, more than may wait in memory.
            let begun = std::time::Instant::now();
            let came = || others.lock().unwrap().iter().map(|(_, n)| n).sum::<usize>();
            while came() < 2_400_000 {
                if begun.elapsed().as_secs() > 120 {
                    return Err(Error::Stage("the others wait for the first".into()));
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(())
        },
        ..On::default()
    };
    let gave = on_engine(&document, on).unwrap();
    assert_eq!(gave.ended.message, None);
}
