//! `write_lax` (ST-37): what it writes, leaves and refuses, that the same run reads with
//! what it wrote, and that a run which ends early leaves every file whole.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasrust_engine::engine::{Ended, Engine, Message};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::platform::Signal;
use lasrust_engine::reads::{ReadPlan, Reader};
use lasrust_engine::result::to_json;
use lasrust_io::LocalFile;
use lasrust_io::las::LasFile;
use serde_json::{Value, json};

use super::made::{Dir, Input, data, no_files, pool, run, tiles};

/// Copies of these fixtures in a directory.
fn copies(dir: &Dir, files: &[(&str, &str)]) -> Vec<String> {
    let copy = |(from, to): &(&str, &str)| {
        std::fs::write(dir.0.join(to), std::fs::read(data(from)).unwrap()).unwrap();
        dir.text(to)
    };
    files.iter().map(copy).collect()
}

const LAS: &str = "synthetic/edges/tiles/west.las";
const LAZ: &str = "lasr/Example.laz";
const LAZ_14: &str = "lasr/las14_pdrf6.laz";

fn stage(embedded: bool, overwrite: bool) -> Value {
    json!({"algoname": "write_lax", "embedded": embedded, "overwrite": overwrite})
}

fn refusal(files: &[String], stages: &Value) -> String {
    let input = Input::new(files, &json!({}), stages);
    input.try_plan().map(|_| ()).unwrap_err().to_string()
}

fn go(plan: &ReadPlan<'_>) -> Ended {
    let files = no_files();
    let pool = pool(3);
    let ended = run(Engine::new(plan).unwrap(), &pool, &files, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    ended
}

fn is_indexed(path: &str) -> bool {
    let file = LasFile::open(Arc::new(LocalFile::open(Path::new(path)).unwrap())).unwrap();
    let (index, warning) = file.lax_index();
    assert!(warning.is_none(), "{warning:?}");
    index.is_some()
}

/// Every file gets one, whatever is read, and wherever the stage stands; a second run
/// writes nothing, and `overwrite` writes all.
#[test]
fn every_file_gets_an_index() {
    let dir = Dir::new();
    let files = copies(&dir, &[(LAS, "a.las"), (LAZ, "b.laz"), (LAZ_14, "c.laz")]);
    let names = ["a.las", "a.lax", "b.lax", "b.laz", "c.lax", "c.laz"];
    let input = Input::new(
        &files,
        &json!({"noprocess": [true, false, true]}),
        &json!([stage(false, false)]),
    );
    let ended = go(&input.plan());
    assert_eq!(ended.results, []);
    assert_eq!(dir.names(), names);
    assert!(files.iter().all(|file| is_indexed(file)));

    let marked = |name: &str| {
        let path = dir.0.join(name);
        std::fs::metadata(path).unwrap().modified().unwrap()
    };
    let before = ["a.lax", "b.lax", "c.lax"].map(marked);
    let again = Input::new(&files, &json!({}), &json!([stage(true, false)]));
    go(&again.plan());
    assert_eq!(["a.lax", "b.lax", "c.lax"].map(marked), before);

    std::fs::write(dir.0.join("b.lax"), b"nothing").unwrap();
    let plan = again.plan();
    let told: Vec<String> = plan.warnings().iter().map(ToString::to_string).collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("b.lax is not used") && told[0].contains("in the way"));
    go(&plan);
    assert_eq!(dir.read("b.lax"), "nothing");

    let anew = Input::new(&files, &json!({}), &json!([stage(false, true)]));
    let plan = anew.plan();
    assert!(plan.warnings().is_empty(), "{:?}", plan.warnings());
    go(&plan);
    assert!(files.iter().all(|file| is_indexed(file)));
    assert_eq!(dir.names(), names);
}

/// A LAZ file holds it, and an uncompressed one has it beside, as lasR writes them.
#[test]
fn an_index_goes_into_a_laz_file() {
    let dir = Dir::new();
    let files = copies(&dir, &[(LAS, "a.las"), (LAZ, "b.laz"), (LAZ_14, "c.laz")]);
    let original = std::fs::read(&files[1]).unwrap();
    let input = Input::new(&files, &json!({}), &json!([stage(true, false)]));
    go(&input.plan());
    assert_eq!(dir.names(), ["a.las", "a.lax", "b.laz", "c.laz"]);
    assert!(files.iter().all(|file| is_indexed(file)));
    let first = std::fs::read(&files[1]).unwrap();
    let points = |bytes: &[u8]| {
        let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        bytes[start..original.len()].to_vec()
    };
    assert!(first.len() > original.len() && points(&first) == points(&original));
    // Made anew it is the same, and not longer.
    let anew = Input::new(&files, &json!({}), &json!([stage(true, true)]));
    std::fs::remove_file(dir.0.join("a.lax")).unwrap();
    go(&anew.plan());
    assert!(std::fs::read(&files[1]).unwrap() == first);
    assert_eq!(dir.names(), ["a.las", "a.lax", "b.laz", "c.laz"]);
}

/// The run reads with the indexes that it made, those of the files that it opened before
/// too, and what it reads is what a run without them reads.
#[test]
fn the_run_reads_with_them() {
    let bounds = Input::new(&[data(LAZ_14)], &json!({}), &json!([]))
        .catalog
        .bounds();
    let x = (bounds.xmin() + bounds.xmax()) / 2.0;
    let y = (bounds.ymin() + bounds.ymax()) / 2.0;
    let radius = (bounds.xmax() - bounds.xmin()) / 5.0;
    for wrong in [false, true] {
        for embedded in [false, true] {
            let dir = Dir::new();
            let files = copies(&dir, &[(LAZ_14, "a.laz")]);
            if wrong && !embedded {
                // One that another file would have.
                std::fs::write(dir.0.join("a.lax"), b"nothing").unwrap();
            }
            let of = |stages: Value| {
                let mut text = json!({"pipeline": [
                    {"algoname": "build_catalog", "files": files},
                    {"algoname": "reader", "xc": [x], "yc": [y], "r": [radius]},
                ]});
                let all = text["pipeline"].as_array_mut().unwrap();
                all.extend(stages.as_array().unwrap().iter().cloned());
                Input::of(text.to_string().as_bytes())
            };
            let summary = json!({"algoname": "summarise", "metrics": ["z_mean", "count"]});
            let without = of(json!([summary]));
            let without = to_json(&go(&without.plan()).results);
            let input = of(json!([summary, stage(embedded, true)]));
            let plan = input.plan();
            // Something of the plan opened it.
            let _held = plan.source(0).unwrap();
            let files = no_files();
            let pool = pool(2);
            let ended = run(Engine::new(&plan).unwrap(), &pool, &files, |_| {});
            assert!(ended.error.is_none(), "{:?}", ended.message);
            assert_eq!(to_json(&ended.results), without);
            let source = plan.source(0).unwrap();
            let Reader::Plain(plain) = source.reader() else {
                panic!("no plain file")
            };
            assert!(plain.lax().is_some());
        }
    }
}

/// A source that the plan opened is opened again once it has its index: here no chunk
/// reads it, so that nothing else closes it.
#[test]
fn what_the_plan_opened_is_opened_again() {
    for embedded in [false, true] {
        let dir = Dir::new();
        let files = copies(&dir, &[(LAZ_14, "a.laz")]);
        let input = Input::new(&files, &json!({}), &json!([stage(embedded, false)]));
        let plan = input.plan();
        let is_indexed = || {
            let source = plan.source(0).unwrap();
            let Reader::Plain(plain) = source.reader() else {
                panic!("no plain file")
            };
            plain.lax().is_some()
        };
        assert!(!is_indexed());
        go(&plan);
        assert!(is_indexed());
    }
}

/// What cannot be done is refused before anything is written.
#[test]
fn what_is_refused() {
    let dir = Dir::new();
    let files = copies(&dir, &[(LAS, "a.las"), (LAZ, "a.laz"), (LAZ, "b.laz")]);
    let names = dir.names();
    let of = |files: &[String], embedded, overwrite| {
        let error = refusal(files, &json!([stage(embedded, overwrite)]));
        assert!(error.starts_with("stage 3, 'write_lax'"), "{error}");
        error
    };
    let error = of(&files, false, false);
    assert!(error.contains("a.lax would be the index of") && error.contains("a.laz, whose"));
    // Also inside: the `.lax` of the other would be read for the LAZ file too, one that
    // has its index already and one that is named in another way.
    let own = Dir::new();
    let mut two = copies(&own, &[(LAS, "a.las"), (LAZ, "a.laz")]);
    for round in 0..3 {
        for embedded in [round < 2, true] {
            let error = of(&two, embedded, false);
            assert!(error.contains("a.lax would be the index of"), "{error}");
        }
        two.reverse();
        if round == 1 {
            let laz = [own.text("a.laz")];
            go(&Input::new(&laz, &json!({}), &json!([stage(true, false)])).plan());
            std::fs::create_dir(own.0.join("d")).unwrap();
            two = vec![own.text("a.las"), own.text("d/../a.laz")];
        }
    }
    assert_eq!(own.names(), ["a.las", "a.laz", "d"]);
    let copc = copies(&dir, &[("lasr/example.copc.laz", "o.copc.laz")]);
    assert!(of(&copc, false, false).contains("has an octree"));
    let ept = [data("lasr/ept-test-multi/ept.json")];
    if Path::new(&ept[0]).exists() {
        assert!(of(&ept, false, false).contains("has an octree"));
    }
    std::fs::write(dir.0.join("b.lax"), b"nothing").unwrap();
    let error = of(&files[2..], true, true);
    assert!(
        error.contains("b.lax lies beside") && error.contains("delete it"),
        "{error}"
    );
    let twice = json!([stage(false, false), stage(true, false)]);
    let error = refusal(&files[..1], &twice);
    assert!(error.starts_with("stage 4, 'write_lax'"), "{error}");

    std::fs::create_dir(dir.0.join("d.lax")).unwrap();
    let d = copies(&dir, &[(LAS, "d.las")]);
    let input = Input::new(&d, &json!({}), &json!([stage(false, true)]));
    let error = input.try_plan().map(|_| ()).unwrap_err().to_string();
    assert!(error.contains("it is a directory"), "{error}");
    let left: Vec<String> = dir.names();
    assert_eq!(left.len(), names.len() + 4, "{left:?}");
}

/// What has the name of an index and is none stays without `overwrite`, whatever it is:
/// a warning names it, the file gets no index, beside or inside, and is read without
/// one (D444).
#[test]
fn a_file_that_is_no_index_stays() {
    let kinds = [
        "text",
        "empty",
        "directory",
        "nothing",
        "file",
        "loop",
        "protected",
    ];
    let kinds = if cfg!(unix) { &kinds[..] } else { &kinds[..3] };
    for kind in kinds {
        for (from, embedded) in [(LAS, false), (LAZ, false), (LAZ, true)] {
            let dir = Dir::new();
            let name = if from == LAS { "a.las" } else { "a.laz" };
            let files = copies(&dir, &[(from, name)]);
            let lax = dir.0.join("a.lax");
            std::fs::write(dir.0.join("other"), "mine").unwrap();
            match *kind {
                "text" => std::fs::write(&lax, "mine").unwrap(),
                "empty" => std::fs::write(&lax, "").unwrap(),
                "directory" => std::fs::create_dir(&lax).unwrap(),
                #[cfg(unix)]
                "nothing" => std::os::unix::fs::symlink("not there", &lax).unwrap(),
                #[cfg(unix)]
                "file" => std::os::unix::fs::symlink("other", &lax).unwrap(),
                #[cfg(unix)]
                "loop" => std::os::unix::fs::symlink("a.lax", &lax).unwrap(),
                #[cfg(unix)]
                "protected" => {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::write(&lax, "mine").unwrap();
                    std::fs::set_permissions(&lax, std::fs::Permissions::from_mode(0o440)).unwrap();
                }
                _ => unreachable!(),
            }
            let state = || {
                let of = std::fs::symlink_metadata(&lax).unwrap();
                let points = std::fs::read(&files[0]).unwrap();
                let link = std::fs::read_link(&lax).ok();
                (dir.names(), of.file_type(), of.len(), link, points)
            };
            let before = state();
            let stages = json!([{"algoname": "summarise"}, stage(embedded, false)]);
            let input = Input::new(&files, &json!({}), &stages);
            let plan = input.plan();
            let told: Vec<String> = plan.warnings().iter().map(ToString::to_string).collect();
            let what = format!("{kind}, {name}, {embedded}: {told:?}");
            assert_eq!(told.len(), 1, "{what}");
            assert!(told[0].contains("a.lax is not used"), "{what}");
            // It advises `overwrite` where that is not refused.
            let anew = Input::new(&files, &json!({}), &json!([stage(embedded, true)]));
            let is_refused = anew.try_plan().is_err();
            assert_eq!(told[0].contains("`overwrite`"), !is_refused, "{what}");
            assert_eq!(
                told[0].contains("in the way of a new one"),
                is_refused,
                "{what}"
            );
            let ended = go(&plan);
            assert!(plan.warnings_of_sources().is_empty(), "{what}");
            assert!(state() == before, "{what}: {:?}", dir.names());
            assert_eq!(dir.read("other"), "mine");
            let plain = Input::new(
                &[data(from)],
                &json!({}),
                &json!([{"algoname": "summarise"}]),
            );
            assert_eq!(ended.results, go(&plain.plan()).results, "{what}");
        }
    }
}

/// A file that a link names is replaced where it is, and one that may not be written to
/// is refused.
#[cfg(unix)]
#[test]
fn links_and_modes() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = Dir::new();
    std::fs::create_dir(dir.0.join("real")).unwrap();
    copies(&dir, &[(LAZ, "real/a.laz")]);
    let link = dir.text("b.laz");
    symlink(dir.0.join("real/a.laz"), &link).unwrap();
    let mode = |mode| {
        let to = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.0.join("real/a.laz"), to).unwrap();
    };
    mode(0o640);
    let input = Input::new(
        std::slice::from_ref(&link),
        &json!({}),
        &json!([stage(true, false)]),
    );
    go(&input.plan());
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(is_indexed(&link));
    let found = std::fs::metadata(&link).unwrap().permissions().mode();
    assert_eq!(found & 0o777, 0o640);
    assert_eq!(dir.names(), ["b.laz", "real", "real/a.laz"]);
    // The beside of a link is beside the link, where a reader looks.
    let input = Input::new(
        std::slice::from_ref(&link),
        &json!({}),
        &json!([stage(false, true)]),
    );
    go(&input.plan());
    assert_eq!(dir.names(), ["b.lax", "b.laz", "real", "real/a.laz"]);
    std::fs::remove_file(dir.0.join("b.lax")).unwrap();
    mode(0o440);
    // Root writes to it all the same.
    if std::fs::OpenOptions::new().write(true).open(&link).is_err() {
        let error = refusal(std::slice::from_ref(&link), &json!([stage(true, true)]));
        assert!(error.contains("cannot be replaced"), "{error}");
    }
}

/// A signal at any moment, and a file that cannot be read, leave every file as it was
/// or whole, and nothing else.
#[test]
fn a_run_that_ends_early_leaves_whole_files() {
    let mut ends = [0, 0];
    for after in 0..60 {
        let dir = Dir::new();
        let files = copies(&dir, &[(LAZ, "a.laz"), (LAZ_14, "b.laz"), (LAZ, "c.laz")]);
        let originals: Vec<_> = files.iter().map(|f| std::fs::read(f).unwrap()).collect();
        let embedded = after % 2 == 0;
        let input = Input::new(&files, &json!({}), &json!([stage(embedded, false)]));
        let plan = input.plan();
        let asked = AtomicUsize::new(0);
        let interrupted = || {
            let n = asked.fetch_add(1, Ordering::Relaxed);
            (n >= after / 2).then_some(Signal::Interrupt)
        };
        let outputs = OutputFiles::new(false, None).unwrap();
        let pool = pool(2);
        let ended = run(Engine::new(&plan).unwrap(), &pool, &outputs, |settings| {
            settings.interrupted = &interrupted;
        });
        ends[usize::from(ended.error.is_none())] += 1;
        for (file, original) in files.iter().zip(&originals) {
            assert!(is_indexed(file) || std::fs::read(file).unwrap() == *original);
        }
        let known = |name: &String| name.ends_with(".laz") || (!embedded && name.ends_with(".lax"));
        assert!(dir.names().iter().all(known), "{:?}", dir.names());
    }
    assert!(ends[0] > 0, "{ends:?}");

    for keep_going in [false, true] {
        let dir = Dir::new();
        let files = copies(&dir, &[(LAZ, "a.laz"), (LAZ, "b.laz")]);
        let input = Input::new(&files, &json!({}), &json!([stage(true, false)]));
        let plan = input.plan();
        // The points of the second are no points.
        let path: PathBuf = files[1].clone().into();
        let mut bytes = std::fs::read(&path).unwrap();
        let half = bytes.len() / 2;
        bytes[half..half + 200].fill(0x5a);
        std::fs::write(&path, &bytes).unwrap();
        let (outputs, pool) = (no_files(), pool(1));
        let said = std::sync::Mutex::new(Vec::new());
        let tell = |message: Message<'_>| said.lock().unwrap().push(format!("{message:?}"));
        let ended = run(Engine::new(&plan).unwrap(), &pool, &outputs, |settings| {
            settings.keep_going = keep_going;
            settings.tell = &tell;
        });
        let message = ended.message.expect("an error");
        assert!(message.contains("b.laz"), "{message}");
        assert!(std::fs::read(&path).unwrap() == bytes);
        assert_eq!(dir.names(), ["a.laz", "b.laz"]);
    }
}

/// A file that another program puts in the place of one, or writes to, while the copy of
/// it goes to the disk stays as that program left it.
#[cfg(unix)]
#[test]
fn a_file_that_changes_meanwhile_stays() {
    let other = std::fs::read(data(LAZ_14)).unwrap();
    for (embedded, replaced) in [(true, true), (true, false), (false, true)] {
        let dir = Dir::new();
        let files = copies(&dir, &[(LAZ, "a.laz")]);
        let input = Input::new(&files, &json!({}), &json!([stage(embedded, false)]));
        let plan = input.plan();
        std::fs::write(dir.0.join("new"), &other).unwrap();
        let (new, path) = (dir.0.join("new"), PathBuf::from(&files[0]));
        let outputs = OutputFiles::syncing(move |_, _| {
            if replaced {
                std::fs::rename(&new, &path)
            } else {
                std::fs::copy(&new, &path).map(|_| ())
            }
        });
        let pool = pool(1);
        let ended = run(Engine::new(&plan).unwrap(), &pool, &outputs, |_| {});
        let message = ended.message.expect("an error");
        assert!(message.contains("the file changed while"), "{message}");
        assert!(std::fs::read(&files[0]).unwrap() == other);
        let _ = std::fs::remove_file(dir.0.join("new"));
        assert_eq!(dir.names(), ["a.laz"]);
    }
}

/// The copy is looked at before it takes the place of the file.
#[cfg(unix)]
#[test]
fn a_copy_without_the_index_replaces_nothing() {
    let dir = Dir::new();
    let files = copies(&dir, &[(LAZ, "a.laz")]);
    let original = std::fs::read(&files[0]).unwrap();
    let input = Input::new(&files, &json!({}), &json!([stage(true, false)]));
    let plan = input.plan();
    // On the disk the copy loses a byte of its index, the last one.
    let (at, spoilt) = (dir.0.clone(), Arc::new(AtomicUsize::new(0)));
    let count = Arc::clone(&spoilt);
    let outputs = OutputFiles::syncing(move |_, _| {
        for entry in std::fs::read_dir(&at)? {
            let path = entry?.path();
            if path.file_name() != Some("a.laz".as_ref()) {
                let mut bytes = std::fs::read(&path)?;
                *bytes.last_mut().unwrap() ^= 1;
                std::fs::write(&path, bytes)?;
                count.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    });
    let pool = pool(1);
    let ended = run(Engine::new(&plan).unwrap(), &pool, &outputs, |_| {});
    let message = ended.message.expect("an error");
    assert!(message.contains("does not hold the index"), "{message}");
    assert_eq!(spoilt.load(Ordering::Relaxed), 1);
    assert!(std::fs::read(&files[0]).unwrap() == original);
    assert_eq!(dir.names(), ["a.laz"]);
}

/// A signal ends the copying of a large file, not only what follows it.
#[cfg(unix)]
#[test]
fn a_signal_ends_a_copy() {
    let dir = Dir::new();
    let files = copies(&dir, &[(LAZ, "a.laz")]);
    // A hole at its end, which takes no room; the copy would take seconds.
    let long = 2 << 30;
    let file = std::fs::OpenOptions::new().write(true).open(&files[0]);
    file.unwrap().set_len(long).unwrap();
    let input = Input::new(&files, &json!({}), &json!([stage(true, false)]));
    let plan = input.plan();
    let sent = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&sent);
    let outputs = OutputFiles::syncing(move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    });
    let interrupted = || (dir.names().len() > 1).then_some(Signal::Interrupt);
    let pool = pool(1);
    let ended = run(Engine::new(&plan).unwrap(), &pool, &outputs, |settings| {
        settings.interrupted = &interrupted;
    });
    assert!(ended.error.is_some());
    assert_eq!(sent.load(Ordering::Relaxed), 0, "the copy was whole");
    assert_eq!(std::fs::metadata(&files[0]).unwrap().len(), long);
    assert_eq!(dir.names(), ["a.laz"]);
}

/// One that an index cannot help, and one whose points lie outside of its box.
#[test]
fn files_that_are_odd() {
    let dir = Dir::new();
    let files = copies(
        &dir,
        &[("synthetic/defects/header_bounds_stale.las", "a.las")],
    );
    let input = Input::new(&files, &json!({}), &json!([stage(false, false)]));
    go(&input.plan());
    assert!(is_indexed(&files[0]));
    let all = Input::new(&tiles(), &json!({}), &json!([{"algoname": "info"}]));
    assert!(all.plan().outputs().iter().next().is_none());
}
