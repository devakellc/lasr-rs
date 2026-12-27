//! Every stage computes on the pool that its run was given (EN-18), and none on the one
//! that rayon makes for the process when nobody else has. That one has a thread for each
//! processor, whatever the user asked for and the memory was planned for, and it stays. A
//! process of its own, and one test: the pool can be made by anything in the process.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use lasrust_engine::engine::{Engine, Settings};
use lasrust_engine::prepare::{Prepared, RunOptions};
use lasrust_engine::runner::Pool;
use serde_json::{Value, json};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Runs the pipeline of a file on a pool of two threads. Gives whether it completed, which
/// some do not on another cloud than theirs.
fn completes(file: &Path) -> bool {
    let options = RunOptions {
        memory: Some(1 << 30),
        ..RunOptions::default()
    };
    let Ok(prepared) = Prepared::read(file, options) else {
        return false;
    };
    let catalog = prepared.catalog().unwrap();
    let Ok(planned) = prepared.plan(&catalog) else {
        return false;
    };
    let Ok(engine) = Engine::new(&planned.reads) else {
        return false;
    };
    let pool = Pool::separate(2.try_into().unwrap()).unwrap();
    let settings = Settings::new(&pool, 1 << 30, &prepared.files);
    engine.run(settings).error.is_none()
}

/// The threads of the process, where `/proc` lists them.
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, Iterator::count)
}

/// The pipelines of the corpus, of lasR's own stages with their variants, on a small cloud.
#[test]
fn no_stage_computes_on_the_pool_of_the_process() {
    let dir = std::env::temp_dir().join(format!("lasrust-own-pool-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let text = |path: &Path| path.to_str().unwrap().replace('\\', "/");
    // `write_lax` writes beside its inputs: each case has a copy of the cloud, which goes
    // with the directory.
    let points = std::fs::read(format!("{ROOT}/tests/data/synthetic/pdrf6/dataset.las")).unwrap();
    let copy = |name: &str| {
        let folder = dir.join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("dataset.las"), &points).unwrap();
        text(&folder.join("dataset.las"))
    };
    let cloud = copy("first");
    let file = dir.join("pipeline.json");
    let raster = text(&dir.join("raster.tif"));
    let first = json!({ "processing": {}, "pipeline": [
        { "algoname": "build_catalog", "files": [cloud] },
        { "algoname": "reader" },
        { "algoname": "rasterize", "res": 5, "window": 5, "method": ["max"], "output": raster },
    ]});
    std::fs::write(&file, first.to_string()).unwrap();
    assert!(completes(&file));

    let corpus = std::fs::read_dir(format!("{ROOT}/tests/corpus")).unwrap();
    let mut cases: Vec<_> = corpus.map(|case| case.unwrap().path()).collect();
    cases.retain(|case| case.extension().is_some_and(|e| e == "json"));
    cases.sort_unstable();
    let before = threads();
    // How often each stage was in a run that completed.
    let mut done = BTreeMap::<String, u32>::new();
    for (n, case) in cases.iter().enumerate() {
        let out = text(&dir.join(n.to_string()));
        let cloud = copy(&format!("in{n}"));
        let of_case = std::fs::read_to_string(case).unwrap();
        let mut of_case: Value = serde_json::from_str(&of_case.replace("@OUT@", &out)).unwrap();
        let Some(stages) = of_case["pipeline"].as_array_mut() else {
            continue;
        };
        if stages[0]["algoname"] != "build_catalog" {
            continue;
        }
        stages[0] = json!({ "algoname": "build_catalog", "chunk": 60, "files": [cloud] });
        for stage in &mut *stages {
            if stage["algoname"] == "load_raster" {
                stage["file"] = json!(raster);
            }
            // The queries of a case lie on its own files.
            if stage["algoname"] == "reader" {
                for key in [
                    "xmin", "ymin", "xmax", "ymax", "xcenter", "ycenter", "radius",
                ] {
                    stage.as_object_mut().unwrap().remove(key);
                }
            }
        }
        let names: Vec<_> = stages[1..]
            .iter()
            .map(|stage| stage["algoname"].as_str().unwrap().to_owned())
            .collect();
        std::fs::write(&file, of_case.to_string()).unwrap();
        let completed = completes(&file);
        // Those of the run end just after it.
        let start = Instant::now();
        while threads() > before {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{}: {} threads stay, where {before} were",
                case.display(),
                threads()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        for name in names {
            *done.entry(name).or_default() += u32::from(completed);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    // It can be made once in a process.
    let made = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build_global();
    assert!(made.is_ok(), "a stage has made the pool of the process");
    let never: Vec<_> = done.iter().filter(|(_, runs)| **runs == 0).collect();
    assert!(done.len() > 30, "{done:?}");
    assert!(never.is_empty(), "in no run that completed: {never:?}");
}
