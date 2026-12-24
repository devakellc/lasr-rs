//! `rasterize` with a `.vrt` output (IO-58): the VRT and the raster files that it
//! lists, one for each chunk, are one output of the run.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use lasr_engine::engine::{Engine, Message, Needs, StageChunk};
use lasr_engine::output::OutputFiles;
use lasr_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Dir, Input, data, hooked, pool, run, text, tiles};
use super::runs::{FAR, Made, WAYS, image, made};
use super::tiff::Vrt;

fn raster(dir: &Dir, name: &str, methods: &[&str]) -> Value {
    json!({"algoname": "rasterize", "res": 5, "window": 5, "method": methods,
        "output": dir.text(name)})
}

fn document(dir: &Dir, name: &str, catalog: &Value, methods: &[&str]) -> String {
    let stages = json!([raster(dir, name, methods)]);
    String::from_utf8(text(&tiles(), catalog, &stages)).unwrap()
}

fn parsed(files: &BTreeMap<String, Vec<u8>>, name: &str) -> Vrt {
    Vrt::parse(std::str::from_utf8(&files[name]).unwrap())
}

/// The names in a VRT, after their `./`.
fn listed(vrt: &Vrt) -> Vec<String> {
    let files = vrt.bands[0].files.iter();
    files
        .map(|(name, _)| name.strip_prefix("./").unwrap().to_owned())
        .collect()
}

/// The warnings but for those of a budget that is too small.
fn warned(made: &Made) -> Vec<&String> {
    let of_vrt = |w: &&String| !w.contains(" of memory, and there ");
    made.warnings.iter().filter(of_vrt).collect()
}

fn names(made: &Made) -> Vec<&str> {
    made.files.keys().map(String::as_str).collect()
}

/// The files are those of `*_a.tif`, the VRT shows them as one, and the result names it
/// alone, for every way to run.
#[test]
fn a_vrt_shows_the_files_of_the_chunks() {
    let catalog = json!({"chunk": 70, "buffer": 3});
    let methods = ["max", "z_mean"];
    let run = |name: &str, way| {
        let dir = Dir::new();
        let made = made(
            &document(&dir, name, &catalog, &methods),
            &dir,
            way,
            &|| false,
        )
        .well();
        assert_eq!(warned(&made), [""; 0]);
        let results = made.results(&dir).concat();
        (made, results)
    };
    let (alone, tiffs) = run("*_a.tif", WAYS[0]);
    assert!(tiffs.len() > 4);
    let mut first = None;
    for (name, way) in FAR
        .iter()
        .map(|way| ("a.vrt", way))
        .chain([("a.VRT", &WAYS[0])])
    {
        let (mut made, results) = run(name, *way);
        assert_eq!(results, [name]);
        let vrt = parsed(&made.files, name);
        assert_eq!(listed(&vrt), tiffs);
        let text = made.files.remove(name).unwrap();
        assert!(made.files == alone.files);
        assert!(*first.get_or_insert_with(|| text.clone()) == text);
        // Each file in its place, with its two bands.
        let read = |name: &str| made.files[&name[2..]].clone();
        for (band, method) in methods.iter().enumerate() {
            assert_eq!(vrt.bands[band].name, *method);
            let shown = vrt.band(band, &read);
            let valid = shown.iter().filter(|&&v| v != -9999.0).count();
            let of_files = tiffs.iter().map(|name| {
                let cells = &alone.image(name).bands[band].1;
                cells.iter().filter(|&&v| v != -9999.0).count()
            });
            let of_files: Vec<_> = of_files.collect();
            assert!(valid > 0 && valid <= of_files.iter().sum());
            assert!(valid >= *of_files.iter().max().unwrap());
        }
    }
}

/// Before and after the run: names that XML escapes, and what an older run left.
#[test]
fn what_lies_there_is_replaced_or_stays() {
    let name = if cfg!(windows) {
        "a&b é'.x.vrt"
    } else {
        "a&b <é>\"'.x.vrt"
    };
    let stem = name.strip_suffix(".vrt").unwrap();
    let dir = Dir::new();
    let files = [format!("west_{stem}.tif"), format!("east_{stem}.tif")];
    let old = [name, &files[0], &files[1]];
    let goes = old
        .iter()
        .flat_map(|n| [(*n).to_owned(), format!("{n}.ovr"), format!("{n}.msk")]);
    let goes = goes.chain([format!("{name}.aux.xml")]);
    // Of a chunk that the run does not have, and of nobody.
    let stays = [format!("north_{stem}.tif"), "other.vrt.aux.xml".to_owned()];
    for file in goes.chain(stays.clone()) {
        std::fs::write(dir.0.join(file), "old").unwrap();
    }
    let document = document(&dir, name, &json!({}), &["max"]);
    let made = made(&document, &dir, WAYS[0], &|| false).well();
    assert_eq!(warned(&made), [""; 0]);
    let mut expected: Vec<&str> = old
        .into_iter()
        .chain(stays.iter().map(|s| &s[..]))
        .collect();
    expected.sort_unstable();
    assert_eq!(names(&made), expected);
    assert_eq!(listed(&parsed(&made.files, name)), files);
    for file in &stays {
        assert_eq!(made.files[file], b"old");
    }
}

/// No file has its name before the last chunk, and all have theirs after it.
#[test]
fn a_vrt_and_its_files_get_their_names_together() {
    let dir = Dir::new();
    let stages = json!([{"algoname": "filter", "filter": ["Z < 0"]}, raster(&dir, "a.vrt", &["max"]),
        {"algoname": "filter", "filter": ["Z < 0"]}]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let seen = Mutex::new(Vec::new());
    let results = AtomicU32::new(0);
    let call = |call: &'static str, _: Option<&StageChunk<'_>>| {
        let there = dir
            .names()
            .into_iter()
            .filter(|name| !name.ends_with(".part"));
        let there = there.count();
        // The two filters stand before and after the raster.
        let after = call == "result" && results.fetch_add(1, Ordering::Relaxed) == 1;
        assert_eq!(there, if after { 3 } else { 0 }, "{call}");
        seen.lock().unwrap().push(call);
        Ok(())
    };
    let (pool, files) = (pool(2), OutputFiles::new(false, None).unwrap());
    let ended = run(
        hooked(&plan, Needs::default(), &call),
        &pool,
        &files,
        |_| {},
    );
    assert_eq!(ended.message, None);
    assert_eq!(dir.names(), ["a.vrt", "east_a.tif", "west_a.tif"]);
    let seen = seen.into_inner().unwrap();
    assert!(
        ["commit", "finish", "result"]
            .iter()
            .all(|c| seen.contains(c))
    );
}

/// How a run of the two tiles ends in which a stage after the raster fails at a call
/// for some chunks. An older VRT and its files are there.
fn failing(
    call: &'static str,
    fails: &[usize],
    keep_going: bool,
) -> (Option<String>, Vec<String>, Made) {
    let dir = Dir::new();
    for name in ["a.vrt", "west_a.tif", "east_a.tif"] {
        std::fs::write(dir.0.join(name), "old").unwrap();
    }
    let stages =
        json!([raster(&dir, "a.vrt", &["count"]), {"algoname": "filter", "filter": ["Z < 0"]}]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let hook = |now: &'static str, chunk: Option<&StageChunk<'_>>| match chunk {
        Some(chunk) if now == call && fails.contains(&chunk.plan().place()) => {
            Err(Error::Stage("it fails".into()))
        }
        None if now == call => Err(Error::Stage("it fails".into())),
        _ => Ok(()),
    };
    let warnings = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            warnings.lock().unwrap().push(text.to_owned());
        }
    };
    let (pool, files) = (pool(2), OutputFiles::new(false, None).unwrap());
    let ended = run(
        hooked(&plan, Needs::default(), &hook),
        &pool,
        &files,
        |settings| {
            settings.keep_going = keep_going;
            settings.tell = &tell;
        },
    );
    let read = dir.names().into_iter();
    let made = Made {
        files: read
            .map(|name| (name.clone(), std::fs::read(dir.0.join(name)).unwrap()))
            .collect(),
        ended,
        warnings: Vec::new(),
    };
    let result = made.results(&dir).concat();
    (
        made.ended.message.clone(),
        result,
        Made {
            warnings: warnings.into_inner().unwrap(),
            ..made
        },
    )
}

/// EN-39: a run that fails leaves the older VRT with its own files.
#[test]
fn a_run_that_fails_changes_no_file_of_a_vrt() {
    for (call, fails) in [
        ("end", &[1][..]),
        ("commit", &[0]),
        ("commit", &[1]),
        ("finish", &[]),
    ] {
        let (message, _, made) = failing(call, fails, false);
        assert!(message.is_some(), "{call}");
        assert_eq!(names(&made), ["a.vrt", "east_a.tif", "west_a.tif"]);
        assert!(made.files.values().all(|file| file == b"old"), "{call}");
    }
}

/// OQ-318: with `--keep-going` a VRT lists the files of the chunks that did not fail.
#[test]
fn a_vrt_lists_no_file_of_a_chunk_that_failed() {
    let files = ["west_a.tif", "east_a.tif"];
    for call in ["take", "end", "commit"] {
        for lost in [0, 1] {
            let (message, result, made) = failing(call, &[lost], true);
            assert_eq!((message, result), (None, vec!["a.vrt".to_owned()]));
            assert_eq!(made.ended.failed.len(), 1);
            assert_eq!(made.ended.failed[0].files, [""; 0]);
            let told = made
                .warnings
                .iter()
                .filter(|w| w.contains("shows no data where"));
            assert_eq!(told.count(), 1, "{:?}", made.warnings);
            let vrt = parsed(&made.files, "a.vrt");
            assert_eq!(listed(&vrt), [files[1 - lost]], "{call}");
            let kept = image(&made.files[files[1 - lost]]);
            assert_eq!([vrt.ncols, vrt.nrows].map(|n| n as u64), kept.size);
            // The old file of the chunk that failed stays, and nothing names it.
            assert_eq!(made.files[files[lost]], b"old");
            assert_eq!(made.files.len(), 3);
        }
        let (message, result, made) = failing(call, &[0, 1], true);
        assert_eq!((message, result), (None, vec![]));
        assert!(made.files.values().all(|file| file == b"old") && made.files.len() == 3);
        let told = made
            .warnings
            .iter()
            .filter(|w| w.contains("was not written"));
        assert_eq!(told.count(), 1, "{:?}", made.warnings);
    }
}

/// EN-45: a signal ends the run without a new file, whenever it comes before the first
/// has its name.
#[test]
fn an_interrupted_run_leaves_the_older_vrt() {
    let calls = AtomicU32::new(0);
    let of = |most: u32| {
        let dir = Dir::new();
        std::fs::write(dir.0.join("a.vrt"), "before").unwrap();
        calls.store(0, Ordering::Relaxed);
        let stop = || calls.fetch_add(1, Ordering::Relaxed) >= most;
        let made = made(
            &document(&dir, "a.vrt", &json!({}), &["max"]),
            &dir,
            WAYS[0],
            &stop,
        );
        (made, calls.load(Ordering::Relaxed))
    };
    let (all, asked) = of(u32::MAX);
    assert_eq!(all.well().files.len(), 3);
    let mut stopped = 0;
    for most in 0..asked {
        let (made, _) = of(most);
        if made.ended.message.is_none() {
            // Asked later than the first file got its name, or not at all: the number
            // of questions goes by the time too.
            assert_eq!(made.files.len(), 3, "{most} of {asked}");
            assert_ne!(made.files["a.vrt"], b"before");
            continue;
        }
        stopped += 1;
        assert_eq!(names(&made), ["a.vrt"], "{most} of {asked}");
        assert_eq!(made.files["a.vrt"], b"before");
    }
    assert!(stopped > 3, "{stopped} of {asked}");
}

/// EN-46 and EN-47: a chunk without points has a file in the VRT, a stopped one none,
/// and without any file there is no VRT.
#[test]
fn a_vrt_lists_no_chunk_that_was_stopped() {
    let of = |west: f64, east: f64, way| {
        let dir = Dir::new();
        let stages = json!([
            {"algoname": "stop_if", "condition": "outside_bbox", "xmin": west, "ymin": 2000,
             "xmax": east, "ymax": 2100},
            {"algoname": "filter", "filter": ["Z > 0"]},
            raster(&dir, "a.vrt", &["max"])]);
        let text = String::from_utf8(text(&tiles(), &json!({}), &stages)).unwrap();
        let made = made(&text, &dir, way, &|| false).well();
        let results = made.results(&dir);
        assert_eq!(warned(&made), [""; 0]);
        (made, results)
    };
    for way in FAR {
        let (made, results) = of(1010.0, 1190.0, way);
        assert_eq!(results, [["a.vrt"]]);
        assert_eq!(names(&made), ["a.vrt", "east_a.tif", "west_a.tif"]);
        let (made, results) = of(1010.0, 1020.0, way);
        assert_eq!(results, [["a.vrt"]]);
        assert_eq!(names(&made), ["a.vrt", "west_a.tif"]);
        assert_eq!(listed(&parsed(&made.files, "a.vrt")), ["west_a.tif"]);
        let (made, results) = of(0.0, 1.0, way);
        assert_eq!(results, [[""; 0]]);
        assert!(made.files.is_empty());
    }
}

/// EN-35: the files of a VRT are claimed as the VRT is.
#[test]
fn the_files_of_a_vrt_are_nobody_elses() {
    for (one, other, is_refused) in [
        ("a.vrt", "*_a.tif", true),
        ("west_a.tif", "a.vrt", true),
        ("a.vrt", "a.vrt", true),
        ("a.vrt", "a.tif", false),
        ("a.vrt", "b.vrt", false),
    ] {
        let dir = Dir::new();
        let stages = json!([raster(&dir, one, &["max"]), raster(&dir, other, &["max"])]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        assert_eq!(input.try_plan().is_err(), is_refused, "{one} {other}");
    }
}

/// EN-36: a VRT whose name is a link is written where the link leads, from where GDAL
/// (3.8.4, run) and all others look for its files, which are beside the link.
#[cfg(unix)]
#[test]
fn a_vrt_behind_a_link_finds_its_files() {
    use std::os::unix::fs::symlink;

    for (link, target, before) in [
        ("out/a.vrt", "../real/deep/b.vrt", "../../out/"),
        ("out/a.vrt", "b.vrt", ""),
        ("out/a.vrt", "../b.vrt", "out/"),
        ("a.vrt", "real/b.vrt", "../"),
        // The directory is a link and the VRT is none.
        ("dir/a.vrt", "", ""),
    ] {
        let dir = Dir::new();
        for name in ["out", "real/deep"] {
            std::fs::create_dir_all(dir.0.join(name)).unwrap();
        }
        symlink("real/deep", dir.0.join("dir")).unwrap();
        let of_link = dir.0.join(link);
        if !target.is_empty() {
            symlink(target, &of_link).unwrap();
        }
        let made = made(
            &document(&dir, link, &json!({}), &["max"]),
            &dir,
            WAYS[0],
            &|| false,
        );
        assert_eq!(made.well().ended.failed.len(), 0);
        assert_eq!(of_link.is_symlink(), !target.is_empty());
        let vrt = Vrt::parse(&std::fs::read_to_string(&of_link).unwrap());
        let expected = ["west", "east"].map(|c| format!("{before}{c}_a.tif"));
        assert_eq!(listed(&vrt), expected);
        let real = of_link.canonicalize().unwrap();
        for file in listed(&vrt) {
            let file = real.parent().unwrap().join(file);
            assert_eq!(image(&std::fs::read(file).unwrap()).origin[2], 5.0);
        }
        assert!(of_link.with_file_name("west_a.tif").is_file());
    }
}

/// D328: a file that cannot get its name, as a directory has it by then. An older VRT
/// goes with the first of the files that it may list, and is there when none of them was
/// replaced; the error says how many files are new.
#[test]
fn a_name_that_cannot_be_given_leaves_no_vrt_of_old_and_new_files() {
    struct Case {
        there: &'static [&'static str],
        /// What a directory has the name of when the run ends.
        blocked: &'static str,
        new: &'static [&'static str],
        /// Whether the older VRT is there.
        stays: bool,
        /// What the error says of the others.
        told: &'static [&'static str],
    }
    let all = &["a.vrt", "west_a.tif", "east_a.tif"][..];
    for case in [
        Case {
            there: all,
            blocked: "west_a.tif",
            new: &[],
            stays: true,
            told: &[],
        },
        Case {
            there: all,
            blocked: "east_a.tif",
            new: &["west_a.tif"],
            stays: false,
            told: &["1 of the 2 rasters", "was removed"],
        },
        Case {
            there: &["a.vrt"],
            blocked: "east_a.tif",
            new: &["west_a.tif"],
            stays: true,
            told: &["1 of the 2 rasters"],
        },
        Case {
            there: &["west_a.tif", "east_a.tif"],
            blocked: "a.vrt",
            new: &["west_a.tif", "east_a.tif"],
            stays: false,
            told: &["2 of the 2 rasters"],
        },
    ] {
        let dir = Dir::new();
        for name in case.there {
            std::fs::write(dir.0.join(name), "old").unwrap();
        }
        let stages = json!([raster(&dir, "a.vrt", &["count"]),
            {"algoname": "filter", "filter": ["Z < 0"]}]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let plan = input.plan();
        let blocked = dir.0.join(case.blocked);
        let call = |call: &'static str, _: Option<&StageChunk<'_>>| {
            if call == "finish" {
                let _ = std::fs::remove_file(&blocked);
                std::fs::create_dir(&blocked).unwrap();
            }
            Ok(())
        };
        let (pool, files) = (pool(2), OutputFiles::new(false, None).unwrap());
        let ended = run(
            hooked(&plan, Needs::default(), &call),
            &pool,
            &files,
            |_| {},
        );
        let message = ended.message.unwrap();
        assert!(message.contains(case.blocked), "{message}");
        assert_eq!(message.contains("rasters"), !case.told.is_empty());
        assert_eq!(message.contains("was removed"), case.told.len() == 2);
        assert!(case.told.iter().all(|t| message.contains(t)), "{message}");
        std::fs::remove_dir(&blocked).unwrap();
        for name in dir.names() {
            let is_old = std::fs::read(dir.0.join(&name)).unwrap() == b"old";
            assert_eq!(is_old, !case.new.contains(&&name[..]), "{name}: {message}");
        }
        let mut left: Vec<&str> = case.there.iter().chain(case.new).copied().collect();
        left.retain(|name| *name != case.blocked && (*name != "a.vrt" || case.stays));
        left.sort_unstable();
        left.dedup();
        assert_eq!(dir.names(), left, "{message}");
    }
}

/// EN-10: the directory of a VRT, which a link can make another than that of its files,
/// is looked at before a point is read.
#[cfg(unix)]
#[test]
fn a_vrt_that_cannot_be_written_is_found_first() {
    let dir = Dir::new();
    std::fs::create_dir(dir.0.join("real")).unwrap();
    std::os::unix::fs::symlink("real/b.vrt", dir.0.join("a.vrt")).unwrap();
    let stages = json!([raster(&dir, "a.vrt", &["max"]),
        {"algoname": "filter", "filter": ["Z < 0"]}]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let engine_call = |call: &'static str, _: Option<&StageChunk<'_>>| -> Result<(), Error> {
        panic!("{call} is called")
    };
    let engine = hooked(&plan, Needs::default(), &engine_call);
    std::fs::remove_dir(dir.0.join("real")).unwrap();
    std::fs::write(dir.0.join("real"), "a file").unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let ended = run(engine, &pool(1), &files, |_| {});
    let message = ended.message.unwrap();
    assert!(
        message.contains("a.vrt") || message.contains("real"),
        "{message}"
    );
    assert!(!message.contains("is called"), "{message}");
    assert_eq!(dir.names(), ["a.vrt", "real"]);
}

/// IO-58: the names of the files, which are those of the sources, are checked before
/// the run as that of the VRT is.
#[cfg(unix)]
#[test]
fn the_names_of_the_files_of_a_vrt_are_checked() {
    let dir = Dir::new();
    std::fs::copy(&tiles()[0], dir.0.join("x<VRTDataset.las")).unwrap();
    let files = [dir.text("x<VRTDataset.las")];
    for (name, is_refused) in [("a.vrt", true), ("*_a.tif", false)] {
        let input = Input::new(&files, &json!({}), &json!([raster(&dir, name, &["max"])]));
        let plan = input.plan();
        let refused = Engine::new(&plan).err().map(|error| error.to_string());
        assert_eq!(refused.is_some(), is_refused, "{refused:?}");
        assert!(refused.is_none_or(|text| text.contains("needs another name")));
    }
}

/// IO-58: what the VRT does not hold of the CRS is told before the run, beside what its
/// files do not.
#[test]
fn a_vrt_tells_what_it_loses_of_the_crs() {
    let dir = Dir::new();
    let files = [data("synthetic/crs/geotiff_user_defined.las")];
    let warnings = |name: &str| {
        let input = Input::new(&files, &json!({}), &json!([raster(&dir, name, &["max"])]));
        let plan = input.plan();
        Engine::new(&plan).unwrap().warnings().to_vec()
    };
    let (vrt, alone) = (warnings("a.vrt"), warnings("*_a.tif"));
    let of_vrt = |w: &&String| w.contains("a.vrt");
    assert_eq!(vrt.iter().filter(of_vrt).count(), 1, "{vrt:?}");
    assert_eq!(alone.iter().filter(of_vrt).count(), 0, "{alone:?}");
    assert_eq!(vrt.len(), alone.len() + 1);
}
