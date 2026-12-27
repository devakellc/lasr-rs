//! `independent_files` over files that a loaded run cuts into pieces (EN-12, D452): the
//! pieces see the points of their file, and what they give is what the file gives whole.

use std::collections::BTreeMap;

use lasrust_core::NODATA;
use lasrust_engine::plan::Split;
use lasrust_engine::reads::{ChunkEstimate, ReadPlan, ReadSettings};
use serde_json::{Value, json};

use super::alone::copc;
use super::gaps::tile;
use super::made::{Dir, Input, text};
use super::random::Rng;
use super::runs::{Made, WAYS, split_or_not};
use super::woods::features;

/// A run, the files of more points than `target` cut, and how many pieces it has.
fn cut(
    files: &[String],
    catalog: &Value,
    stages: &dyn Fn(&Dir) -> Value,
    target: Option<u64>,
) -> (Made, usize) {
    let dir = Dir::new();
    let text = String::from_utf8(text(files, catalog, &stages(&dir))).unwrap();
    split_or_not(&text, &dir, WAYS[2], target)
}

/// Two files or three, apart, side by side or one over the other, at places of both signs.
fn boxes(r: &mut Rng) -> Vec<[f64; 4]> {
    let mut at = [0, 1].map(|_| r.pick(&[50.0, 80.0, -8.0, -60.0, -90.5]));
    let mut all = Vec::new();
    for _ in 0..1 + r.below(3) {
        let side = [0, 1].map(|_| r.pick(&[18.0, 23.3, 30.0]));
        all.push([at[0], at[1], at[0] + side[0], at[1] + side[1]]);
        let axis = r.below(2) as usize;
        let by = side[axis] + r.pick(&[-7.0, 0.0, 0.01, 0.6, 30.0]);
        at[axis] += r.pick(&[by, -by]);
    }
    all
}

/// The makers of a raster: `rasterize`, a triangulation and `spikefree`.
const MAKERS: usize = 3;

/// The stages of a case, whose outputs are of the run.
fn stages(r: &mut Rng, maker: usize) -> impl Fn(&Dir) -> Value + use<> {
    let res = r.pick(&[0.5, 1.0, 2.0]);
    let mut made = match maker {
        1 => vec![
            json!({"algoname": "triangulate", "uid": "m", "max_edge": r.pick(&[6, 6, 0]), "use_attribute": "Z",
                "output": "m.geojson"}),
            json!({"algoname": "hulls", "connect": "m", "output": "h.geojson"}),
            json!({"algoname": "rasterize", "connect": "m", "res": res}),
        ],
        2 => vec![json!({"algoname": "spikefree", "res": res, "freeze_distance": 2})],
        _ => vec![json!({"algoname": "rasterize", "res": res,
            "method": r.pick(&["max", "mean", "p50", "count"]),
            "window": res * r.pick(&[1.0, 2.0, 3.3])})],
    };
    let raster = made.last_mut().unwrap();
    (raster["uid"], raster["output"]) = ("r".into(), "r.tif".into());
    let mut last = "r";
    for uid in ["f", "g"] {
        let mut filter = match r.below(3) {
            0 => continue,
            1 => json!({"algoname": "focal", "size": 3.0 * res, "fun": "mean"}),
            _ => json!({"algoname": "pit_fill", "lap_size": 3, "med_size": 3}),
        };
        filter["connect"] = last.into();
        (filter["uid"], filter["output"]) = (uid.into(), format!("{uid}.tif").into());
        made.push(filter);
        last = uid;
    }
    made.push(
        json!({"algoname": "local_maximum", "uid": "t", "ws": res * r.pick(&[3.0, 5.0]),
        "min_height": 1, "connect": last, "output": "t.geojson"}),
    );
    made.push(
        json!({"algoname": "region_growing", "connect1": last, "connect2": "t",
        "th_tree": 1, "max_cr": 4.0 * res, "output": "c.tif"}),
    );
    made.push(json!({"algoname": "transform_with", "connect": last, "operator": "-"}));
    // A radius is known before the run, and how far the nearest few lie is not.
    let (k, r) = r.pick(&[(0, 1.5), (0, 1.5), (8, 0.0)]);
    made.push(json!({"algoname": "svd", "k": k, "r": r, "features": "s"}));
    made.push(json!({"algoname": "write_las", "output": "p.las"}));
    move |dir: &Dir| {
        let mut all = made.clone();
        for stage in &mut all {
            if let Some(name) = stage.get("output").and_then(Value::as_str) {
                stage["output"] = dir.text(name).into();
            }
        }
        Value::Array(all)
    }
}

/// What a run gives, whatever the order of its chunks and the numbers of its trees.
#[derive(Default, PartialEq)]
struct Given {
    rasters: BTreeMap<String, Vec<Option<[u64; 3]>>>,
    lines: BTreeMap<String, Vec<String>>,
    points: Vec<Vec<u8>>,
}

fn given(made: &Made) -> Given {
    let mut all = Given::default();
    let tops = made.files.get("t.geojson");
    let places: BTreeMap<_, _> = tops.map(|of| features(of)).into_iter().flatten().collect();
    for (name, bytes) in &made.files {
        if name.ends_with(".tif") {
            let cells = made.image(name).bands.remove(0).1.into_iter();
            // A tree without a feature is one of the same kind as every other.
            let of = |v: f32| match name.as_str() {
                "c.tif" => places.get(&(v as usize)).copied().unwrap_or([u64::MAX; 3]),
                _ => [v.to_bits().into(), 0, 0],
            };
            let cells = cells.map(|v| (v != NODATA).then(|| of(v))).collect();
            all.rasters.insert(name.clone(), cells);
        } else if name.ends_with(".geojson") {
            let layer: Value = serde_json::from_slice(bytes).unwrap();
            let mut lines: Vec<String> = match name.as_str() {
                // Each triangle once; a chunk has a feature of many.
                "m.geojson" => (layer["features"].as_array().unwrap().iter())
                    .flat_map(|f| f["geometry"]["coordinates"].as_array().unwrap().clone())
                    .map(|triangle| ring(&triangle[0]))
                    .collect(),
                "t.geojson" => features(bytes)
                    .iter()
                    .map(|(_, p)| format!("{p:?}"))
                    .collect(),
                // An outline for each chunk.
                _ => continue,
            };
            lines.sort_unstable();
            all.lines.insert(name.clone(), lines);
        }
    }
    let las = &made.files["p.las"];
    let first = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes(las[105..107].try_into().unwrap()));
    all.points = las[first..].chunks(length).map(<[u8]>::to_vec).collect();
    all.points.sort_unstable();
    all
}

/// The corners of a triangle, from whichever it begins with.
fn ring(ring: &Value) -> String {
    let mut corners: Vec<String> = ring.as_array().unwrap()[1..]
        .iter()
        .map(Value::to_string)
        .collect();
    corners.sort_unstable();
    corners.join(" ")
}

/// What differs between two runs.
fn unlike(a: &Given, b: &Given) -> Vec<String> {
    let mut all = Vec::new();
    for (name, cells) in &a.rasters {
        let other = &b.rasters[name];
        assert_eq!(cells.len(), other.len());
        let count = cells.iter().zip(other).filter(|(a, b)| a != b).count();
        if count > 0 {
            all.push(format!("{count} of {} cells of {name}", cells.len()));
        }
    }
    for (name, lines) in &a.lines {
        if *lines != b.lines[name] {
            all.push(format!("{name}: {} {}", lines.len(), b.lines[name].len()));
        }
    }
    if a.points != b.points {
        let count = a.points.iter().zip(&b.points).filter(|(a, b)| a != b);
        all.push(format!("{} of {} points", count.count(), a.points.len()));
    }
    all
}

/// What a run says of values that are not sure, whatever helps.
fn unsure(made: &Made) -> Vec<String> {
    let told = made.warnings.iter().filter(|w| w.contains("buffer"));
    let mut told: Vec<_> = told
        .map(|w| w.replace("without `independent_files`, ", ""))
        .collect();
    told.sort_unstable();
    told
}

/// Cut and uncut, and each file cut in a run of its own that is not told to be alone. Gives
/// how many runs were like the uncut one, and how many said that they were not sure.
/// The files that are not sparse have `dense` points each.
fn check(seeds: impl IntoIterator<Item = u64>, dense: usize) -> [usize; 2] {
    let mut seen = [0; 2];
    for seed in seeds {
        let mut r = Rng(seed);
        let boxes = boxes(&mut r);
        // Of few points the nearest lie, and the triangles reach, beyond the buffer.
        let is_sparse = r.below(3) == 0;
        let count = if is_sparse { 40 } else { dense };
        let points = boxes.iter().map(|&b| tile(&mut r, b, count));
        let points: Vec<_> = points.collect();
        let stages = stages(&mut r, seed as usize % MAKERS);
        let target = match is_sparse {
            true => 12,
            false => r.pick(&[60, 150, 400]).min(dense as u64 / 2),
        };
        let dir = Dir::new();
        let files = copc(&dir, &points);
        let alone = json!({"independent_files": true});
        let (made, pieces) = cut(&files, &alone, &stages, Some(target));
        assert!(pieces > files.len(), "{pieces}");
        let told = |what: &str| {
            format!(
                "seed {seed}, {pieces} pieces of {boxes:?}: {what}\n{}\n{:?}",
                stages(&dir),
                made.warnings
            )
        };
        // Whether the pieces are sure or not, they give what those of a plain run give.
        for file in &files {
            let one = std::slice::from_ref(file);
            let (a, _) = cut(one, &alone, &stages, Some(target));
            let (b, _) = cut(one, &json!({}), &stages, Some(target));
            let unlike = unlike(&given(&a), &given(&b));
            assert!(unlike.is_empty(), "{}", told(&format!("plain: {unlike:?}")));
            assert_eq!(unsure(&a), unsure(&b), "{}", told("warnings"));
            // The report has the buffer of the pieces, which is that of the plain run.
            let of =
                [&a, &b].map(|run| (run.ended.report.buffer, run.ended.report.buffer_of_pieces));
            assert_eq!(of[0], (0.0, Some(of[1].0)));
            assert!(of[1].0 > 0.0 && of[1].1.is_none(), "{of:?}");
            for warning in &a.warnings {
                let is_told =
                    !warning.contains("`buffer`") || warning.contains("independent_files");
                assert!(is_told, "{warning}");
            }
        }
        if !unsure(&made).is_empty() {
            seen[1] += 1;
            continue;
        }
        let (whole, none) = cut(&files, &alone, &stages, None);
        assert_eq!(none, 0);
        assert_eq!(whole.ended.report.buffer_of_pieces, None);
        let unlike = unlike(&given(&made), &given(&whole));
        assert!(unlike.is_empty(), "{}", told(&format!("whole: {unlike:?}")));
        seen[0] += 1;
    }
    seen
}

/// D457: a raster from a file is no neighbour of a file that is run alone: it goes on
/// beside the file, cut or not, as in a run over that file.
#[test]
fn a_loaded_raster_goes_on_beside_a_file_that_is_run_alone() {
    let mut inside = 0;
    for seed in 0..4 {
        let mut r = Rng(seed);
        let dir = Dir::new();
        let x = [0.0, -60.5][seed as usize % 2];
        let tiles = [[x, 0.0], [x + 14.0, 3.0]].map(|[x, y]| [x, y, x + 14.0, y + 14.0]);
        let files = copc(&dir, &tiles.map(|b| tile(&mut r, b, 150)));
        // Over both files, so that it goes on beside each.
        let res = [0.5, 1.0][seed as usize / 2];
        let made = |to: &Dir| {
            json!([{"algoname": "rasterize", "res": res, "window": 3, "method": "max",
                "output": to.text("a.tif")}])
        };
        let (loaded, _) = cut(&files, &json!({}), &made, None);
        std::fs::write(dir.0.join("loaded.tif"), &loaded.files["a.tif"]).unwrap();
        let stages = |to: &Dir| {
            json!([
                {"algoname": "load_raster", "uid": "l", "file": dir.text("loaded.tif")},
                {"algoname": "focal", "uid": "f", "connect": "l", "size": 7.0 * res,
                    "fun": "mean", "output": to.text("f.tif")},
                {"algoname": "pit_fill", "uid": "g", "connect": "f", "lap_size": 3,
                    "med_size": 3, "output": to.text("g.tif")},
                {"algoname": "local_maximum", "uid": "t", "connect": "g", "ws": 3.0 * res,
                    "min_height": 1, "output": to.text("t.geojson")},
                {"algoname": "region_growing", "connect1": "g", "connect2": "t",
                    "th_tree": 1, "max_cr": 4.0 * res, "output": to.text("c.tif")},
                {"algoname": "transform_with", "connect": "f", "operator": "-"},
                {"algoname": "write_las", "output": to.text("p.las")},
            ])
        };
        let alone = json!({"independent_files": true});
        for file in &files {
            let one = std::slice::from_ref(file);
            let (plain, _) = cut(one, &json!({}), &stages, None);
            for (files, target) in [(one, None), (one, Some(60))] {
                let (made, _) = cut(files, &alone, &stages, target);
                let unlike = unlike(&given(&made), &given(&plain));
                assert!(unlike.is_empty(), "seed {seed}, {target:?}: {unlike:?}");
                assert_eq!(unsure(&made), unsure(&plain));
            }
            inside += 1;
        }
    }
    assert_eq!(inside, 8);
}

/// What is estimated of a piece counts the points around it, as in a run over its file.
#[test]
fn the_estimates_of_pieces_count_their_buffers() {
    let dir = Dir::new();
    let files = copc(&dir, &[tile(&mut Rng(4), [0.0, 0.0, 30.0, 20.0], 700)]);
    let stages = json!([
        {"algoname": "rasterize", "uid": "r", "res": 1, "window": 3, "method": "max"},
        {"algoname": "focal", "connect": "r", "size": 5, "fun": "mean",
            "output": dir.text("f.tif")},
    ]);
    let of = |catalog: Value| -> Vec<ChunkEstimate> {
        let input = Input::of(&text(&files, &catalog, &stages));
        let settings = ReadSettings {
            split: Split {
                target: 100,
                max_depth: 3,
            },
            ..ReadSettings::default()
        };
        let plan = ReadPlan::new(
            &input.pipeline,
            &input.catalog,
            &input.sources,
            settings,
            &[],
        );
        let plan = plan.unwrap();
        let of = |chunk| plan.units(&chunk).unwrap().estimate;
        plan.chunks().iter().map(of).collect()
    };
    let alone = of(json!({"independent_files": true}));
    assert!(alone.len() > 3);
    assert_eq!(alone, of(json!({})));
    // More than the points there are, since those of the buffers count for each piece.
    let kept: f64 = alone.iter().map(|of| of.reads.kept).sum();
    assert!(kept > 1.2 * 704.0, "{kept}");
}

/// A triangle that reaches beyond the buffer of a piece may not be one of the file, and the
/// run says so. No stage here needs much of a buffer, which would hold the whole file.
#[test]
fn pieces_say_which_triangles_they_do_not_know() {
    let mut differ = 0;
    for seed in 0..4 {
        let dir = Dir::new();
        let files = copc(&dir, &[tile(&mut Rng(seed), [0.0, 0.0, 30.0, 30.0], 60)]);
        let max_edge = [0, 6][seed as usize % 2];
        let stages = |dir: &Dir| {
            json!([
                {"algoname": "triangulate", "uid": "m", "max_edge": max_edge,
                    "use_attribute": "Z"},
                {"algoname": "rasterize", "connect": "m", "uid": "r", "res": 1,
                    "output": dir.text("r.tif")},
                {"algoname": "transform_with", "connect": "r", "operator": "-"},
                {"algoname": "write_las", "output": dir.text("p.las")},
            ])
        };
        let alone = json!({"independent_files": true});
        let (made, pieces) = cut(&files, &alone, &stages, Some(12));
        assert!(pieces > 1);
        let (whole, _) = cut(&files, &alone, &stages, None);
        let unlike = unlike(&given(&made), &given(&whole));
        if !unlike.is_empty() {
            differ += 1;
            assert!(!unsure(&made).is_empty(), "seed {seed}: {unlike:?}");
        }
    }
    assert!(differ > 1, "{differ}");
}

#[test]
fn pieces_give_what_their_file_gives() {
    // Each maker, and one that is not sure of all.
    let seen = check([9, 4, 14], 120);
    assert!(seen == [2, 1], "{seen:?}");
}

/// More of them. The name is that of the tests that the nightly run takes.
#[test]
#[ignore = "takes minutes without optimizations"]
fn large_fixtures_many_pieces_give_what_their_file_gives() {
    let of = |seed: u64| std::panic::catch_unwind(|| check([seed], 700)).map_err(|_| seed);
    let seen: Vec<_> = std::thread::scope(|scope| {
        let part = |from: u64| scope.spawn(move || (from..240).step_by(4).map(of).collect());
        let parts = [0, 1, 2, 3].map(part);
        let parts = parts.map(|part| -> Vec<_> { part.join().unwrap() });
        parts.into_iter().flatten().collect()
    });
    let failed: Vec<_> = seen.iter().filter_map(|of| of.as_ref().err()).collect();
    assert!(failed.is_empty(), "{failed:?}");
    let seen = seen.iter().flatten();
    let seen = seen.fold([0; 2], |a, b| [a[0] + b[0], a[1] + b[1]]);
    println!("{seen:?}");
    assert!(seen[0] > 150 && seen[1] > 20, "{seen:?}");
}
