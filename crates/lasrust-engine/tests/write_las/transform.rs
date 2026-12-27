//! The cases of the corpus with `transform_with` a raster or a triangulation (ST-13),
//! against the points that lasR wrote.

use std::collections::BTreeMap;
use std::sync::Arc;

use lasrust_io::LocalFile;
use lasrust_io::las::{LasFile, Selection};
use serde_json::{Value, json};

use super::engine::{On, on_engine};
use super::run::{Dir, data, placed};
use super::{files, golden};

/// A case, the file of points that it writes, and parts of what is told.
type Case = (&'static str, &'static str, &'static [&'static str]);

/// Those over the fixtures of the repository.
const SMALL: &[Case] = &[
    ("normalize_collinear", "line.las", &[]),
    (
        "normalize_no_ground",
        "kept.las",
        &[
            "there is no triangle in the whole run",
            "no point to triangulate",
        ],
    ),
];

const CASES: &[Case] = &[
    ("load_raster_band", "band.laz", &[]),
    ("load_raster_dtm", "loaded.laz", &[]),
    // Triangles at the edge of the query, which points beyond the buffer of 24 m could
    // change. With all points read 5 of these 10 have another height, and none of the
    // other 9,056.
    (
        "normalize_raster",
        "normalized_raster.laz",
        &[
            "cells of the raster: 41 with a value;",
            "value of 10 points is not sure",
        ],
    ),
    ("normalize_raster_chunks", "strip.laz", &[]),
    // In cells without ground, near the edge of the query: a cell beyond the buffer of
    // 10 m, of which the chunk has read nothing, has its centre no farther away than the
    // cell that the point takes. Only by reading on can one tell that none of them has a
    // ground point there: with all points read every height is the same.
    (
        "normalize_raster_nearest",
        "normalized_nearest.laz",
        &["value of 29 points is not sure"],
    ),
    ("normalize_add", "added.laz", &[]),
    ("normalize_attribute", "hag.laz", &[]),
    (
        "normalize_bcts_chunks",
        "strip.laz",
        &["the value of 1997 points is not sure"],
    ),
    (
        "normalize_max_edge",
        "normalized_max_edge.laz",
        &["1190 points without a value are deleted"],
    ),
    (
        "normalize_topography",
        "normalized.laz",
        &["the value of 1 point is not sure"],
    ),
];

/// How many values differ from lasR's, and by how much at most.
///
/// V330: near the edge of the query, beyond which lasR reads no cell. With a buffer it has
/// ours (run in the reference image): in `normalize_raster` with 24 m but one, by a step of
/// the file, and in `normalize_raster_nearest` with 5 m.
///
/// V329: lasR interpolates in `f64` on whole coordinates, and in a triangle that a point lies
/// just beside. At that point exact fractions give our height. The Z of the `bcts` tiles is
/// lasR's by them: 20.5 steps, which round to 21, and the subtraction in `f64` leaves us
/// 20.4999… (run once, outside the tests).
const DIFFER: &[(&str, &str, usize, f64)] = &[
    ("load_raster_dtm", "between", 859, f64::INFINITY),
    ("normalize_raster", "Z", 5, 0.0033),
    ("normalize_raster_nearest", "Z", 439, f64::INFINITY),
    ("normalize_bcts_chunks", "Z", 1, 0.010_001),
    ("normalize_attribute", "ground", 5081, 5e-6),
];

fn values(file: &LasFile, attribute: &str) -> Vec<f64> {
    let cloud = file.read(0..file.point_count(), &file.select(&Selection::all()));
    let cloud = cloud.unwrap();
    let mut values = vec![0.0; cloud.len()];
    let id = cloud.schema().find(attribute).unwrap();
    cloud.read_f64(id, 0, &mut values).unwrap();
    values
}

fn document(id: &str, out: &Dir) -> Value {
    let mut document = golden::json(&golden::path(&format!("tests/corpus/{id}.json")));
    placed(&mut document, &out.0);
    document
}

#[test]
fn points_as_lasr_wrote_them() {
    check(SMALL);
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_points_as_lasr_wrote_them() {
    data().expect("LASRUST_DATA");
    check(CASES);
}

/// Each case with one thread and with several, which write the same bytes.
fn check(cases: &[Case]) {
    let mut problems = Vec::new();
    for (id, name, expected) in cases {
        let case = golden::Manifest::load().case(id);
        let mut first: Option<Vec<u8>> = None;
        for threads in [8, 1] {
            let out = Dir::new();
            let on = On {
                threads,
                any_mode: true,
                ..On::default()
            };
            let gave = on_engine(&document(id, &out), on).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(gave.ended.message, None, "{id}");
            let told = &gave.warnings;
            assert_eq!(told.len(), expected.len(), "{id}: {told:?}");
            let mut pairs = told.iter().zip(*expected);
            assert!(
                pairs.all(|(told, part)| told.contains(part)),
                "{id}: {told:?}"
            );
            let bytes = out.read(name);
            if let Some(first) = &first {
                assert!(*first == bytes, "{id}: {threads} threads");
                continue;
            }
            let file = LocalFile::open(out.0.join(name)).unwrap();
            let file = LasFile::open(Arc::new(file)).unwrap();
            files::compare(&case, name, &bytes, &file, &mut problems);
            for (_, attribute, expected, most) in DIFFER.iter().filter(|(of, ..)| of == id) {
                let golden = golden::path(&format!("tests/golden/{id}/{name}"));
                let golden = LasFile::open(Arc::new(LocalFile::open(golden).unwrap())).unwrap();
                let [ours, theirs] = [&file, &golden].map(|file| values(file, attribute));
                assert_eq!(ours.len(), theirs.len());
                let differ = ours.iter().zip(&theirs).filter(|(a, b)| a != b).count();
                assert_eq!(differ, *expected, "{id}");
                let apart = ours.iter().zip(&theirs).map(|(a, b)| (a - b).abs());
                let apart = apart.fold(0.0, f64::max);
                assert!(apart <= *most, "{id}: {apart}");
            }
            first = Some(bytes);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The line of the exit of phase 3 for normalised heights (`docs/plan.md`, 8), of the
/// files that lasR wrote with heights above a triangulation: at most 1 point in 10,000
/// differs by more than a step of the file, and none by more than 0.1 m. Gives how many
/// points it compared.
fn heights_meet_the_exit(cases: &[(&str, &[&str])]) -> usize {
    let mut compared = 0;
    for (id, names) in cases {
        let out = Dir::new();
        let on = On {
            any_mode: true,
            ..On::default()
        };
        let gave = on_engine(&document(id, &out), on).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(gave.ended.message, None, "{id}");
        for name in *names {
            let golden = golden::path(&format!("tests/golden/{id}/{name}"));
            let bytes = std::fs::read(&golden).unwrap();
            // The scale of Z.
            let step = f64::from_le_bytes(bytes[147..155].try_into().unwrap());
            let of = |attribute: &str| {
                [out.0.join(name), golden.clone()].map(|path| {
                    let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
                    values(&file, attribute)
                })
            };
            for place in ["X", "Y"] {
                let [ours, theirs] = of(place);
                assert!(ours == theirs, "{id} {name}: {place}");
            }
            let [ours, theirs] = of("Z");
            let apart = ours.iter().zip(&theirs).map(|(a, b)| (a - b).abs());
            let beyond = apart.clone().filter(|by| *by > 1.5 * step).count();
            let most = apart.fold(0.0, f64::max);
            println!("{id} {name}: {beyond} of {} by up to {most}", ours.len());
            assert!(beyond * 10_000 <= ours.len() && most <= 0.1, "{id} {name}");
            compared += ours.len();
        }
    }
    compared
}

#[test]
fn normalised_heights_meet_the_exit() {
    let plots = [
        "plot_west_0_norm.las",
        "plot_west_1_norm.las",
        "plot_east_2_norm.las",
    ];
    let compared = heights_meet_the_exit(&[
        (
            "user_normalize_write",
            &["west_normalized.laz", "east_normalized.laz"],
        ),
        (
            "user_csf_normalize",
            &["west_processed.laz", "east_processed.laz"],
        ),
        ("user_plots", &plots),
        ("user_products", &["west_norm.laz", "east_norm.laz"]),
    ]);
    assert!(compared > 10_000, "{compared}");
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_normalised_heights_meet_the_exit() {
    data().expect("LASRUST_DATA");
    let compared = heights_meet_the_exit(&[
        ("normalize_topography", &["normalized.laz"]),
        ("normalize_max_edge", &["normalized_max_edge.laz"]),
        ("normalize_bcts_chunks", &["strip.laz"]),
    ]);
    assert!(compared > 10_000, "{compared}");
}

/// V330: the stage asks for the cells that it needs, so that the heights at the edges of
/// the chunks are the same without the buffer that lasR has to be given.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_heights_at_edges_need_no_buffer() {
    data().expect("LASRUST_DATA");
    let id = "normalize_raster_chunks";
    let of = |buffer: f64| {
        let out = Dir::new();
        let mut document = document(id, &out);
        for place in ["/pipeline/0/buffer", "/processing/buffer"] {
            if let Some(place) = document.pointer_mut(place) {
                *place = buffer.into();
            }
        }
        let on = On {
            threads: 4,
            any_mode: true,
            ..On::default()
        };
        let gave = on_engine(&document, on).unwrap();
        assert_eq!(gave.ended.message, None);
        assert_eq!(gave.warnings, [""; 0]);
        out.read("strip.laz")
    };
    assert!(of(5.0) == of(0.0));
}

/// A triangulation that `transform_with` takes and a `spikefree`, which makes one of its
/// own, in one pipeline: each gives what it gives alone, in chunks with buffers as well.
#[test]
fn heights_and_a_canopy_model_in_one_pipeline() {
    let of = |names: &[&str], threads: usize| {
        let out = Dir::new();
        let mut document = document("user_products", &out);
        // All points for each chunk: a canopy model of the heights asks for more of them,
        // and so would change heights that are not sure.
        for place in ["/pipeline/0/buffer", "/processing/buffer"] {
            if let Some(place) = document.pointer_mut(place) {
                *place = 1000.0.into();
            }
        }
        let stages = document["pipeline"].as_array_mut().unwrap();
        stages.truncate(2);
        assert_eq!(stages[1]["algoname"], "reader");
        let to = |name: &str| out.text(name);
        stages.extend(names.iter().map(|name| match *name {
            "triangulate" => json!({"algoname": "triangulate", "uid": "t", "max_edge": 0.0,
                "use_attribute": "Z", "filter": ["Classification == 2"]}),
            "transform_with" => json!({"algoname": "transform_with", "connect": "t",
                "operator": "-", "store_in_attribute": ""}),
            "spikefree" => json!({"algoname": "spikefree", "res": 1.0,
                "freeze_distance": 1.5, "height_buffer": 0.5, "output": to("canopy.tif")}),
            _ => json!({"algoname": "write_las", "output": to("*.las"),
                "keep_buffer": false}),
        }));
        let on = On {
            threads,
            any_mode: true,
            ..On::default()
        };
        let gave = on_engine(&document, on).unwrap();
        assert_eq!(gave.ended.message, None);
        assert_eq!(gave.warnings, [""; 0]);
        let names = out.names().into_iter();
        let files = names.map(|name| (name.clone(), out.read(&name)));
        files.collect::<BTreeMap<_, _>>()
    };
    let (ground, heights) = ("triangulate", "transform_with");
    for threads in [1, 4] {
        let points = of(&[ground, heights, "write_las"], threads);
        let canopy = of(&["spikefree"], threads);
        assert!(points.len() > 1 && canopy.len() == 1);
        let mut both = points.clone();
        both.extend(canopy.clone());
        for names in [
            [ground, "spikefree", heights, "write_las"],
            ["spikefree", ground, heights, "write_las"],
        ] {
            assert!(of(&names, threads) == both, "{names:?}");
        }
        // Behind the heights it is a model of these.
        let normal = of(&[ground, heights, "spikefree", "write_las"], threads);
        assert!(points.iter().all(|(name, bytes)| normal[name] == *bytes));
        assert!(normal["canopy.tif"] != canopy["canopy.tif"]);
    }
}
