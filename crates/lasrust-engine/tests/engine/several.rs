//! Runs over several EPT datasets, and over datasets and files (IO-37, IO-43).

use std::collections::BTreeSet;
use std::path::Path;

use lasrust_engine::engine::Engine;
use lasrust_engine::result::{StageResult, Summary};
use serde_json::{Value, json};

use super::made::{Dir, Input, data, no_files, pool, run};

const FILE: &str = "synthetic/pdrf6/dataset.las";
const DATASET: &str = "synthetic/pdrf6/ept";
/// How far the copy is moved to the east. The box that a dataset declares ends there.
const EAST: f64 = 32.0;

/// A copy of a LAS or LAZ file with all points moved to the east, by its header.
fn moved(from: &Path, to: &Path) {
    let mut bytes = std::fs::read(from).unwrap();
    // The offset of X, and its largest and its smallest value.
    for at in [155, 179, 187] {
        let place = &mut bytes[at..at + 8];
        let value = f64::from_le_bytes((&*place).try_into().unwrap()) + EAST;
        place.copy_from_slice(&value.to_le_bytes());
    }
    std::fs::write(to, bytes).unwrap();
}

/// A copy of the file, moved to the east if asked, whose header has the box that the
/// dataset of the same points declares, from which the raster takes its extent.
fn file(to: &Path, east: bool) -> String {
    let from = data(FILE);
    let from = Path::new(&from);
    if east {
        moved(from, to);
    } else {
        std::fs::copy(from, to).unwrap();
    }
    let mut bytes = std::fs::read(to).unwrap();
    let west = if east { 500_016.0 + EAST } else { 500_016.0 };
    for (at, value) in [
        (179, west + 32.0),
        (187, west),
        (195, 4_400_032.0_f64),
        (203, 4_400_000.0),
    ] {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    std::fs::write(to, bytes).unwrap();
    to.to_str().unwrap().to_owned()
}

/// Copies the dataset, moved to the east if asked, and gives its `ept.json`. The boxes of
/// the two copies share a side.
fn dataset(to: &Path, east: bool) -> String {
    let from = data(DATASET);
    for part in ["ept-data", "ept-hierarchy"] {
        std::fs::create_dir_all(to.join(part)).unwrap();
        for entry in std::fs::read_dir(Path::new(&from).join(part)).unwrap() {
            let path = entry.unwrap().path();
            let to = to.join(part).join(path.file_name().unwrap());
            if east && part == "ept-data" {
                moved(&path, &to);
            } else {
                std::fs::copy(&path, &to).unwrap();
            }
        }
    }
    let text = std::fs::read(Path::new(&from).join("ept.json")).unwrap();
    let mut info: Value = serde_json::from_slice(&text).unwrap();
    info["boundsConforming"] = json!([500016, 4400000, 200, 500048, 4400032, 219.28]);
    if east {
        for (name, at) in [
            ("bounds", 0),
            ("bounds", 3),
            ("boundsConforming", 0),
            ("boundsConforming", 3),
        ] {
            info[name][at] = json!(info[name][at].as_f64().unwrap() + EAST);
        }
    }
    let path = to.join("ept.json");
    std::fs::write(&path, info.to_string()).unwrap();
    path.to_str().unwrap().to_owned()
}

fn summary(results: &[StageResult]) -> &Summary {
    let mut all = results.iter();
    all.find_map(|result| match result {
        StageResult::Summary(summary) => Some(summary),
        _ => None,
    })
    .unwrap()
}

/// Two datasets that share a side, and a dataset beside a file in either order, give what
/// their points give in two files: each point once, and rasters and trees that see over the
/// side.
#[test]
fn datasets_and_files_give_what_files_give() {
    let dir = Dir::new();
    let west = dataset(&dir.0.join("west"), false);
    let east = dataset(&dir.0.join("east"), true);
    let near = file(&dir.0.join("near.las"), false);
    let far = file(&dir.0.join("far.las"), true);

    let ran = |files: [&String; 2], chunk: f64, threads: usize| {
        let files = files.map(String::clone);
        let input = Input::new(
            &files,
            &json!({"chunk": chunk, "buffer": 3}),
            &json!([
                {"algoname": "summarise"},
                {"algoname": "rasterize", "res": 1, "window": 5,
                    "method": ["z_mean", "count"], "output": dir.text("a.tif"), "uid": "r"},
                {"algoname": "local_maximum", "ws": 3, "connect": "r",
                    "output": dir.text("t.geojson")},
            ]),
        );
        let plan = input.plan();
        let (threads, to) = (pool(threads), no_files());
        let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let found = summary(&ended.results);
        let trees: Value = serde_json::from_str(&dir.read("t.geojson")).unwrap();
        let trees = trees["features"].as_array().unwrap().iter();
        let trees: BTreeSet<_> = trees
            .map(|tree| tree["geometry"]["coordinates"].to_string())
            .collect();
        let raster = std::fs::read(dir.0.join("a.tif")).unwrap();
        (found.npoints, found.z_histogram.clone(), raster, trees)
    };
    let expected = ran([&near, &far], 0.0, 4);
    assert_eq!(expected.0, 2 * 3002);
    assert!(expected.3.len() > 5, "{}", expected.3.len());
    for files in [[&west, &east], [&near, &east], [&west, &far]] {
        for (chunk, threads) in [(0.0, 4), (0.0, 1), (16.0, 4), (13.7, 8)] {
            let found = ran(files, chunk, threads);
            let what = format!("{files:?} {chunk}");
            assert_eq!(found.0, expected.0, "{what}");
            assert_eq!(found.1, expected.1, "{what}");
            assert!(found.2 == expected.2, "the raster of {what}");
            assert_eq!(found.3, expected.3, "{what}");
        }
    }
}
