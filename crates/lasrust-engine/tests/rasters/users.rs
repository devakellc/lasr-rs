//! Whole pipelines of the terrain stages as users of lasR write them, the cases `user_*`
//! of the corpus, over two small tiles with ground, water and trees: their rasters
//! against lasR's, with the tolerances of the exit of phase 3 (`docs/plan.md`, 8).
//!
//! What `lasrust run` prints for them, and the points that they write, is compared with the
//! rest of the corpus by `tests/run.rs` of `lasrust-cli`.

use lasrust_core::NODATA;
use serde_json::json;

use super::dtm;
use super::golden::{json, path};
use super::made::{data, text};
use super::runs::{WAYS, document, in_ways};

#[test]
fn every_raster_of_a_users_pipeline_is_that_of_lasr() {
    let index = json(&path("tests/corpus/index.json"));
    let ids = index["cases"].as_array().unwrap().iter();
    let ids = ids.map(|case| case["id"].as_str().unwrap());
    let mut cases = 0;
    for id in ids.filter(|id| id.starts_with("user_")) {
        cases += 1;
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
            // lasR takes the heights that the points have when the raster is made, here 0
            // everywhere; ours is its raster of the same ground as it was (V403).
            let of = match (id, file.as_str()) {
                ("user_products", "dtm.tif") => "user_dtm_ground_only",
                _ => id,
            };
            let (count, most, cells) = dtm::against_lasr(of, file, &made.image(file));
            println!("{id} {file}: {count} of {cells} by {most}");
            // Of points alone, or between those of a triangulation.
            let (few, by) = match file.as_str() {
                "dsm.tif" | "smooth.tif" | "before.tif" => (0, 0.0),
                // Of heights above a triangulation, each of which is lasR's here.
                "after.tif" | "chm.tif" => (0, 0.0),
                "dtm.tif" => ((cells / 5000).max(1), 0.1),
                other => panic!("{id}: no tolerance for {other}"),
            };
            assert!(count <= few && most <= by, "{id} {file}: {count} by {most}");
        }
    }
    assert!(cases >= 10);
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
