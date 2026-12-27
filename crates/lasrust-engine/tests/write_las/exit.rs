//! The exit of phase 2a: `write_las` gives every point once from every kind of source,
//! a LAZ file with a spatial index among them, and what a run writes has the same bytes
//! on any number of threads (EN-40, EN-41, VF-4).

use std::collections::BTreeMap;

use lasrust_engine::result::to_json;
use serde_json::{Value, json};

use super::engine::{On, on_engine};
use super::golden;
use super::lax_index::Index;
use super::made::{Cube, KINDS, Kind, directory, write_in_chunks};
use super::random::made;
use super::run::Dir;
use super::stage::{Point, points};

/// Around the points of two files side by side, each of a square of 100 m.
const CUBE: Cube = ([100.0, 50.0, 50.0], 101.0);

/// What a run wrote: its files by their names, and its result, without their directory.
type Written = (Vec<(String, Vec<u8>)>, String);

fn run(files: &[String], catalog: &Value, reader: &Value, stages: &Value, on: On<'_>) -> Written {
    let out = Dir::new();
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": files}),
        json!({"algoname": "reader"}),
    ];
    for (stage, more) in all.iter_mut().zip([catalog, reader]) {
        let more = more.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(more);
    }
    for stage in stages.as_array().unwrap() {
        let mut stage = stage.clone();
        if let Some(name) = stage.get("output").and_then(Value::as_str) {
            stage["output"] = json!(out.text(name));
        }
        all.push(stage);
    }
    let gave = on_engine(&json!({"pipeline": all}), on).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((&gave.ended.message, gave.ended.failed.len()), (&None, 0));
    let written = out.names().into_iter().map(|name| {
        let bytes = out.read(&name);
        (name, bytes)
    });
    let written = written.collect();
    // As a string of JSON has it, on Windows too.
    let directory = json!(out.0.to_str().unwrap()).to_string();
    let result = to_json(&gave.ended.results).replace(directory.trim_matches('"'), "");
    (written, result)
}

/// The points of the LAS and LAZ files among some, sorted.
fn points_of(files: &[(String, Vec<u8>)]) -> Vec<Point> {
    let mut all: Vec<Point> = files.iter().flat_map(|(_, data)| points(data)).collect();
    all.sort_unstable();
    all
}

/// The files of a LAZ file with its index beside it and without are the same, and have the
/// points of the file in each query, which are looked for one by one, and no other.
/// `middle` is a place among the points, and `size` how far they reach from it.
fn an_index_changes_nothing(laz: &[u8], lax: &[u8], middle: [f64; 2], size: f64) {
    let dir = Dir::new();
    let names = ["with/a.laz", "without/a.laz"].map(|name| {
        let path = dir.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, laz).unwrap();
        dir.text(name)
    });
    std::fs::write(dir.0.join("with/a.lax"), lax).unwrap();
    let all = points(laz);
    // Between the steps of the coordinates.
    let [x, y] = middle.map(|v| v.round() + 0.005);
    let [xmin, xmax] = [x - (size / 5.0).round(), x + (size / 3.0).round()];
    let [ymin, ymax] = [y - (size / 4.0).round(), y + (size / 2.0).round()];
    let radius = (size / 3.0).round() + 0.001;
    let metres = |v: i64| v as f64 / 100.0;
    let in_box = |[px, py, _]: [i64; 3]| {
        let (px, py) = (metres(px), metres(py));
        px > xmin && px < xmax && py > ymin && py < ymax
    };
    let in_circle = |[px, py, _]: [i64; 3]| (metres(px) - x).hypot(metres(py) - y) < radius;
    let of = |inside: &dyn Fn([i64; 3]) -> bool| -> Vec<Point> {
        let inside = all.iter().filter(|point| inside(point.0));
        inside.copied().collect()
    };
    let side = (size / 2.5).round();
    let cases = [
        (
            json!({}),
            json!({"xmin": [xmin], "ymin": [ymin], "xmax": [xmax], "ymax": [ymax]}),
            of(&in_box),
        ),
        (
            json!({}),
            json!({"xcenter": [x], "ycenter": [y], "radius": [radius]}),
            of(&in_circle),
        ),
        (json!({"chunk": side}), json!({}), all.clone()),
        (json!({"chunk": side, "buffer": 3}), json!({}), all.clone()),
        (json!({}), json!({}), all.clone()),
    ];
    for (catalog, reader, expected) in &cases {
        assert!(expected.len() > 100, "{reader}: {}", expected.len());
        assert!(reader == &json!({}) || expected.len() * 2 < all.len());
        for output in ["all.las", "part_*.laz"] {
            let stages = json!([{"algoname": "write_las", "output": output}]);
            let mut first = None;
            for (threads, loaded) in [(1, false), (8, true)] {
                let on = On {
                    threads,
                    loaded,
                    ..On::default()
                };
                for name in &names {
                    let files = std::slice::from_ref(name);
                    let (files, _) = run(files, catalog, reader, &stages, on);
                    let what = format!("{catalog} {reader} {output} {threads} {loaded} {name}");
                    let is_many = output.contains('*') && catalog.get("chunk").is_some();
                    assert_eq!(files.len() > 3, is_many, "{what}: {}", files.len());
                    match &first {
                        Some(first) => assert!(*first == files, "{what}"),
                        None => {
                            assert!(points_of(&files) == *expected, "{what}");
                            first = Some(files);
                        }
                    }
                }
            }
        }
    }
}

/// A run that reads with an index that has the points in other places finds that it is
/// wrong: the index is what the runs of these tests read with (D191).
fn a_wrong_index_is_found(laz: &[u8], lax: &[u8], at: [f64; 2]) {
    let dir = Dir::new();
    std::fs::write(dir.0.join("a.laz"), laz).unwrap();
    std::fs::write(dir.0.join("a.lax"), lax).unwrap();
    let [x, y] = at;
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [dir.text("a.laz")]},
        {"algoname": "reader", "xcenter": [x], "ycenter": [y], "radius": [10]},
        {"algoname": "write_las", "output": dir.text("out.las")},
    ]});
    let gave = on_engine(&document, On::default()).unwrap();
    let message = gave.ended.message.unwrap_or_default();
    assert!(message.contains("does not fit its points"), "{message}");
}

/// `n` points in the order of their places along strips, as a file is of which an index
/// leaves something out, and without extra bytes, which the COPC files of these tests do
/// not hold.
fn in_strips(n: usize, seed: u32, at: [f64; 2]) -> Vec<u8> {
    const HEADER: usize = 227;
    const RECORD: usize = 28;
    let data = made(n, seed, at);
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let width = usize::from(u16::from_le_bytes([data[105], data[106]]));
    let records = data[start..].chunks_exact(width);
    let mut records: Vec<&[u8]> = records.map(|record| &record[..RECORD]).collect();
    let stored =
        |record: &[u8], at: usize| i32::from_le_bytes(record[at..at + 4].try_into().unwrap());
    records.sort_by_key(|record| (stored(record, 0).div_euclid(1000), stored(record, 4)));
    let mut header = data[..HEADER].to_vec();
    header[96..100].copy_from_slice(&(HEADER as u32).to_le_bytes());
    header[100..104].fill(0);
    header[105..107].copy_from_slice(&(RECORD as u16).to_le_bytes());
    [&header[..], &records.concat()].concat()
}

/// The points of two such files of the same size, side by side in X, in one.
fn in_one([west, east]: &[Vec<u8>; 2]) -> Vec<u8> {
    let mut all = [&west[..], &east[227..]].concat();
    let count = u32::from_le_bytes(west[107..111].try_into().unwrap());
    all[107..111].copy_from_slice(&(2 * count).to_le_bytes());
    // The greatest of each axis and the least of Y and Z.
    for at in [179, 195, 203, 211, 219] {
        let [a, b] = [west, east].map(|f| f64::from_le_bytes(f[at..at + 8].try_into().unwrap()));
        let is_least = at == 203 || at == 219;
        let of = if is_least { a.min(b) } else { a.max(b) };
        all[at..at + 8].copy_from_slice(&of.to_le_bytes());
    }
    all
}

/// The exit of phase 2a: `write_las` from a LAZ file with a `.lax` beside it.
#[test]
fn a_laz_file_with_an_index_gives_what_it_gives_without() {
    let directory = directory();
    let data = in_strips(2_000, 3, [0.0, 0.0]);
    let kind = Kind::LazWithLax;
    let path = write_in_chunks(&directory, "a", &data, kind, CUBE, Some(50));
    let read = |ending| std::fs::read(path.with_extension(ending)).unwrap();
    an_index_changes_nothing(&read("laz"), &read("lax"), [40.0, 45.0], 50.0);

    let others = in_strips(2_000, 4, [0.0, 0.0]);
    write_in_chunks(&directory, "b", &others, kind, CUBE, Some(50));
    let wrong = std::fs::read(directory.0.join("b.lax")).unwrap();
    a_wrong_index_is_found(&read("laz"), &wrong, [40.0, 45.0]);
}

/// The same with an index that LASlib made.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_a_laz_file_with_an_index_of_laslib_gives_what_it_gives_without() {
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    let las = std::fs::read(std::path::Path::new(&data).join("lasr/MixedConifer.las")).unwrap();
    let laz = super::made::laz(las, None);
    let lax = std::fs::read(golden::path("tests/data/lasr/MixedConifer.lax")).unwrap();
    let bounds = super::random::open(&laz).header().bounds();
    let middle = [0, 1].map(|axis| f64::midpoint(bounds[axis], bounds[axis + 3]));
    an_index_changes_nothing(&laz, &lax, middle, (bounds[3] - bounds[0]) / 2.0);

    // Its cells 20 m further east.
    let mut wrong = Index::read(&lax);
    wrong.edges[0] += 20.0;
    wrong.edges[1] += 20.0;
    a_wrong_index_is_found(&laz, &wrong.write(), middle);
}

/// The exit of phase 2a: all that a run writes, point clouds, rasters, vectors and its
/// result, has the same bytes on 1, 2 and 8 threads, whatever the memory, from each of
/// the five kinds of source; and from each kind it has the same points, rasters and
/// tops.
#[test]
fn the_files_of_a_run_have_the_same_bytes_from_every_kind_of_source() {
    let data = [
        in_strips(1_200, 1, [0.0, 0.0]),
        in_strips(1_200, 2, [100.0, 0.0]),
    ];
    let all = points_of(&data.clone().map(|data| (String::new(), data)));
    let whole = json!([
        {"algoname": "write_las", "output": "all.las"},
        {"algoname": "write_las", "output": "all.copc.laz"},
        {"algoname": "write_las", "output": "part_*.laz"},
        {"algoname": "rasterize", "res": 5, "method": ["max", "count"],
            "output": "cells.tif", "uid": "r"},
        {"algoname": "rasterize", "res": 5, "method": "max", "output": "part_*.tif"},
        {"algoname": "summarise"},
    ]);
    let mut of_kinds = BTreeMap::new();
    for kind in KINDS {
        let directory = directory();
        // The chunks of datasets have one name, which two files cannot share.
        let joined = [in_one(&data)];
        let data = if kind == Kind::Ept {
            &joined[..]
        } else {
            &data[..]
        };
        let files: Vec<String> = (data.iter().enumerate())
            .map(|(i, data)| {
                let name = format!("f{i}");
                let path = write_in_chunks(&directory, &name, data, kind, CUBE, Some(200));
                if kind == Kind::Ept {
                    // The box of the points, as the header has it; without it the box of
                    // the dataset is its cube (IO-42).
                    let at = |i: usize| f64::from_le_bytes(data[i..i + 8].try_into().unwrap());
                    let mut info: Value =
                        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    info["boundsConforming"] = json!([187, 203, 219, 179, 195, 211].map(at));
                    std::fs::write(&path, info.to_string()).unwrap();
                }
                path.to_str().unwrap().to_owned()
            })
            .collect();
        for loaded in [false, true] {
            let mut stages = whole.clone();
            if loaded {
                let stages = stages.as_array_mut().unwrap();
                stages.push(
                    json!({"algoname": "local_maximum", "connect": "r", "ws": 15,
                    "output": "tops.geojson"}),
                );
                stages.push(json!({"algoname": "hulls", "output": "hulls.geojson"}));
            }
            let mut first: Option<Written> = None;
            for (threads, budget) in [(1, 1 << 32), (2, 1), (8, 1 << 30)] {
                let on = On {
                    threads,
                    budget,
                    loaded,
                    ..On::default()
                };
                let catalog = json!({"chunk": 60, "buffer": 4});
                let written = run(&files, &catalog, &json!({}), &stages, on);
                let what = format!("{kind:?}, loaded {loaded}, {threads} threads, {budget}");
                if let Some(first) = &first {
                    for (a, b) in written.0.iter().zip(&first.0) {
                        assert!(a == b, "{what}: {} and {}", a.0, b.0);
                    }
                    assert_eq!(written.0.len(), first.0.len(), "{what}");
                    assert_eq!(written.1, first.1, "{what}");
                    continue;
                }
                let of = |start: &str, end: &str| {
                    let names = written.0.iter();
                    let is_of = |(name, _): &&(String, Vec<u8>)| {
                        name.starts_with(start) && name.ends_with(end)
                    };
                    names.filter(is_of).cloned().collect::<Vec<_>>()
                };
                for (start, end, count) in [
                    ("all.", ".las", 1..2),
                    ("all.", ".copc.laz", 1..2),
                    ("part_", ".laz", 6..20),
                ] {
                    let files = of(start, end);
                    assert!(count.contains(&files.len()), "{what}: {}", files.len());
                    assert!(points_of(&files) == all, "{what}: {start}*{end}");
                }
                assert!(of("part_", ".tif").len() > 5, "{what}");
                assert!(written.1.contains("summary"), "{what}: {}", written.1);
                for name in ["cells.tif", "tops.geojson"] {
                    let Some((_, bytes)) = of(name, "").pop() else {
                        assert!(!loaded, "{what}: no {name}");
                        continue;
                    };
                    let before = of_kinds.entry(name).or_insert_with(|| bytes.clone());
                    assert!(*before == bytes, "{what}: another {name}");
                }
                assert_eq!(of("hulls", "").len(), usize::from(loaded), "{what}");
                first = Some(written);
            }
        }
    }
}
