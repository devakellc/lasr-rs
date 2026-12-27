//! Runs clipped to polygons, the `aoi` of the reader (ST-41).

use std::collections::BTreeSet;

use lasrust_engine::engine::Engine;
use lasrust_engine::result::{StageResult, Summary};
use serde_json::{Value, json};

use super::made::{Dir, Input, data, no_files, pool, run};

const COPC: &str = "synthetic/pdrf6/dataset.copc.laz";

/// A star with a hole in the middle, a triangle over the edge of the points, and a square
/// beside all of them.
const AOI: &str = "MULTIPOLYGON (((500032 4400029, 500029 4400020, 500019 4400019, \
    500027 4400013, 500024 4400003, 500032 4400009, 500040 4400003, 500037 4400013, \
    500045 4400019, 500035 4400020, 500032 4400029), (500030 4400012, 500034 4400012, \
    500034 4400016, 500030 4400016, 500030 4400012)), ((500042 4400020, 500062 4400020, \
    500042 4400040, 500042 4400020)), ((500100 4400100, 500110 4400100, 500110 4400110, \
    500100 4400110, 500100 4400100)))";

/// Runs these stages over a file, and gives their results.
fn ran(
    file: &str,
    reader: Value,
    catalog: Value,
    stages: &[Value],
    threads: usize,
) -> Vec<StageResult> {
    let with = |first: Value, more: Value| {
        let mut all = first;
        all.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        all
    };
    let mut all = vec![
        with(
            json!({"algoname": "build_catalog", "files": data(file)}),
            catalog,
        ),
        with(json!({"algoname": "reader"}), reader),
    ];
    all.extend(stages.iter().cloned());
    let input = Input::of(json!({"pipeline": all}).to_string().as_bytes());
    let plan = input.plan();
    let (threads, to) = (pool(threads), no_files());
    let ended = run(Engine::new(&plan).unwrap(), &threads, &to, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    ended.results
}

fn summary(results: &[StageResult]) -> &Summary {
    let mut all = results.iter();
    all.find_map(|result| match result {
        StageResult::Summary(summary) => Some(summary),
        _ => None,
    })
    .unwrap()
}

/// Whether a place is in the polygons, by the lines above.
fn is_in(x: f64, y: f64) -> bool {
    let rings = AOI.split(['(', ')']).filter(|ring| ring.contains("500"));
    let crossed = rings.map(|ring| {
        let places: Vec<[f64; 2]> = ring
            .split(',')
            .map(|place| {
                let mut of = place.split_whitespace().map(|v| v.parse().unwrap());
                [of.next().unwrap(), of.next().unwrap()]
            })
            .collect();
        let sides = places.windows(2).filter(|two| {
            let [a, b] = [two[0], two[1]];
            (a[1] > y) != (b[1] > y) && x < a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
        });
        sides.count()
    });
    crossed.sum::<usize>() % 2 == 1
}

/// The trees of a file, by their places.
fn trees(dir: &Dir, name: &str) -> BTreeSet<String> {
    let all: Value = serde_json::from_str(&dir.read(name)).unwrap();
    let all = all["features"].as_array().unwrap().iter();
    let place = |feature: &Value| {
        let at = &feature["geometry"]["coordinates"];
        assert!(
            is_in(at[0].as_f64().unwrap(), at[1].as_f64().unwrap()),
            "{at}"
        );
        at.to_string()
    };
    all.map(place).collect()
}

/// The points, the raster and the trees do not depend on the chunks, the kind of the source
/// or the threads. No tree and no cell of a raster with a buffer lies beside the area.
#[test]
fn an_area_gives_the_same_in_all_chunks() {
    let dir = Dir::new();
    let made = |file: &str, chunk: f64, threads: usize| {
        let results = ran(
            file,
            json!({"aoi": AOI}),
            json!({"chunk": chunk}),
            &[
                json!({"algoname": "summarise"}),
                json!({"algoname": "rasterize", "res": 1, "window": 3,
                    "method": ["z_mean", "count"], "output": dir.text("a.tif")}),
                json!({"algoname": "rasterize", "res": 1, "method": ["z_mean"], "uid": "r"}),
                json!({"algoname": "local_maximum", "ws": 2, "output": dir.text("p.geojson")}),
                json!({"algoname": "local_maximum", "ws": 3, "connect": "r",
                    "output": dir.text("c.geojson")}),
            ],
            threads,
        );
        let found = summary(&results).clone();
        let raster = std::fs::read(dir.0.join("a.tif")).unwrap();
        (
            found.npoints,
            found.z_histogram,
            found.area,
            raster,
            trees(&dir, "p.geojson"),
            trees(&dir, "c.geojson"),
        )
    };
    let expected = made(COPC, 0.0, 4);
    assert!(expected.0 > 500 && expected.0 < 2000, "{}", expected.0);
    assert!(
        expected.4.len() > 5 && expected.5.len() > 5,
        "{} {}",
        expected.4.len(),
        expected.5.len()
    );
    for file in [
        COPC,
        "synthetic/pdrf6/dataset.las",
        "synthetic/pdrf6/ept/ept.json",
    ] {
        // Which of equal heights is a top goes by their order in the file (D360).
        let of_points = made(file, 0.0, 4).4;
        for (chunk, threads) in [(0.0, 1), (7.0, 8), (12.3, 2)] {
            let found = made(file, chunk, threads);
            let what = format!("{file} {chunk}");
            assert_eq!(found.0, expected.0, "{what}");
            assert_eq!(found.1, expected.1, "{what}");
            assert!((found.2 - expected.2).abs() < 1e-3 * expected.2, "{what}");
            assert!(found.3 == expected.3, "the raster of {what}");
            assert_eq!(found.4, of_points, "{what}");
            assert_eq!(found.5, expected.5, "{what}");
        }
    }
}

/// The area that `summarise` counts is that of the polygons, a point is one of the run where
/// the polygons have it, and those of rectangles beside the polygons are left out too.
#[test]
fn an_area_clips_what_the_queries_ask_for() {
    let whole = json!({"xmin": [500016], "ymin": [4400000], "xmax": [500048], "ymax": [4400032]});
    let of = |more: &[(&str, Value)]| {
        let mut reader = whole.clone();
        for (key, value) in more {
            reader[*key] = value.clone();
        }
        summary(&ran(
            COPC,
            reader,
            json!({}),
            &[json!({"algoname": "summarise"})],
            2,
        ))
        .clone()
    };
    let half = json!("POLYGON ((500016 4400000, 500046 4400000, 500016 4400030, 500016 4400000))");
    let (all, clipped) = (of(&[]), of(&[("aoi", half.clone())]));
    assert_eq!(all.npoints, 3002);
    assert!((clipped.area - 450.0).abs() < 2.0, "{}", clipped.area);
    // The points lie about evenly.
    let share = clipped.npoints as f64 / all.npoints as f64;
    assert!((share - clipped.area / all.area).abs() < 0.05, "{share}");
    let narrow = of(&[("aoi", half), ("xmax", json!([500026]))]);
    assert!(narrow.npoints < clipped.npoints);
    // None at all is no error, and an empty text is no area.
    let far = "POLYGON ((0 0, 1 0, 1 1, 0 0))";
    assert_eq!(of(&[("aoi", json!(far))]).npoints, 0);
    assert_eq!(of(&[("aoi", json!(""))]), all);
}

/// Of a dataset with an octree the nodes that touch no polygon are not read.
#[test]
fn only_the_nodes_of_an_area_are_read() {
    let units = |reader: Value| {
        let reader = {
            let mut all = json!({"algoname": "reader"});
            all.as_object_mut()
                .unwrap()
                .extend(reader.as_object().unwrap().clone());
            all
        };
        let document = json!({"pipeline": [
            {"algoname": "build_catalog", "files": data(COPC)}, reader,
            {"algoname": "summarise"}]});
        let input = Input::of(document.to_string().as_bytes());
        let plan = input.plan();
        let count = |chunk| plan.units(&chunk).unwrap().estimate.reads.decoded;
        plan.chunks().iter().map(count).sum::<u64>()
    };
    let corner = [500_016.0, 4_400_000.0, 500_047.0, 4_400_031.0];
    let [west, south, east, north] = corner;
    let all = units(json!({"xmin": [west], "ymin": [south], "xmax": [east], "ymax": [north]}));
    // Along two sides of the same box.
    let thin = format!(
        "POLYGON (({west} {south}, {east} {south}, {east} {}, {} {}, {} {north}, {west} {north}, \
         {west} {south}))",
        south + 0.1,
        west + 0.1,
        south + 0.1,
        west + 0.1
    );
    let some = units(json!({"aoi": thin}));
    assert!(some > 0 && some < all, "{some} of {all}");
}
