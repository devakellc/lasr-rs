//! Whole pipelines of the terrain stages as users of lasR write them, the cases `user_*`
//! of the corpus, over two small tiles with ground, water and trees: their rasters
//! against lasR's, with the tolerances of the exit of phase 3 (`docs/plan.md`, 8).
//!
//! What `lasr run` prints for them, and the points that they write, is compared with the
//! rest of the corpus by `tests/run.rs` of `lasr-cli`.

use lasr_core::NODATA;
use lasr_engine::engine::Engine;
use lasr_engine::pipeline;
use serde_json::json;

use super::dtm;
use super::golden::{json, path};
use super::made::{Dir, Input, data, text};
use super::runs::{WAYS, document, in_ways};

/// Those with a stage that does not run yet. A package that brings the last one of a
/// case takes it out here, and gives its rasters a tolerance in `every_raster`.
const WAIT: [&str; 5] = [
    "user_csf_normalize",
    "user_normalize_chm",
    "user_normalize_write",
    "user_plots",
    "user_products",
];

fn runs(id: &str) -> bool {
    let text = document(id, &Dir::new());
    if pipeline::read(text.as_bytes()).is_err() {
        return false;
    }
    let input = Input::of(text.as_bytes());
    let plan = input.plan();
    Engine::new(&plan).is_ok()
}

#[test]
fn every_raster_of_a_users_pipeline_is_that_of_lasr() {
    let index = json(&path("tests/corpus/index.json"));
    let ids = index["cases"].as_array().unwrap().iter();
    let ids = ids.map(|case| case["id"].as_str().unwrap());
    let (now, wait): (Vec<_>, Vec<_>) = ids
        .filter(|id| id.starts_with("user_"))
        .partition(|id| runs(id));
    assert_eq!(wait, WAIT);
    assert!(!now.is_empty());
    for id in now {
        let made = in_ways(&WAYS, &|dir| document(id, dir));
        println!("{id}: {:?}", made.warnings);
        // One that writes points alone has none here.
        let makes_none = json(&path(&format!("tests/corpus/{id}.json")))["pipeline"]
            .as_array()
            .unwrap()
            .iter()
            .all(|stage| stage["algoname"] != "rasterize");
        assert_eq!(made.files.is_empty(), makes_none, "{id}");
        for file in made.files.keys() {
            let (count, most, cells) = dtm::against_lasr(id, file, &made.image(file));
            println!("{id} {file}: {count} of {cells} by {most}");
            // Of points alone, or between those of a triangulation.
            let (few, by) = match file.as_str() {
                "dsm.tif" | "smooth.tif" => (0, 0.0),
                "dtm.tif" => ((cells / 5000).max(1), 0.1),
                other => panic!("{id}: no tolerance for {other}"),
            };
            assert!(count <= few && most <= by, "{id} {file}: {count} by {most}");
        }
    }
}

/// VF-4: one dataset as LAS, LAZ, COPC and EPT has the same ground and the same surface,
/// by any number of threads.
#[test]
fn every_kind_of_source_gives_the_same_terrain() {
    let kinds = [
        "dataset.las",
        "dataset.laz",
        "dataset.copc.laz",
        "ept/ept.json",
    ];
    let made = kinds.map(|kind| {
        let file = data(&format!("synthetic/pdrf6/{kind}"));
        in_ways(&WAYS, &|dir| {
            let at = |name| dir.text(name);
            let stages = json!([
                {"algoname": "classify_with_csf", "cloth_resolution": 1},
                {"algoname": "triangulate", "uid": "ground", "max_edge": 0,
                 "use_attribute": "Z", "filter": "Classification == 2"},
                {"algoname": "rasterize", "connect": "ground", "res": 0.7,
                 "output": at("dtm.tif")},
                {"algoname": "rasterize", "res": 0.7, "method": ["max", "count"],
                 "output": at("dsm.tif")},
            ]);
            String::from_utf8(text(std::slice::from_ref(&file), &json!({}), &stages)).unwrap()
        })
    });
    for name in ["dtm.tif", "dsm.tif"] {
        let first = made[0].image(name);
        assert!(first.bands[0].1.iter().any(|&v| v != NODATA), "{name}");
        for (made, kind) in made.iter().zip(kinds) {
            assert!(made.image(name) == first, "{kind}: {name}");
        }
    }
}
