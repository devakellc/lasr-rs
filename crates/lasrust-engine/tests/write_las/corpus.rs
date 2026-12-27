//! The cases of the corpus that only write files, on the engine, against what lasR
//! wrote and returned, honouring the deviations of each case and nothing else.

use std::collections::BTreeSet;
use std::sync::Arc;

use lasrust_io::LocalFile;
use lasrust_io::las::{LasFile, Selection};
use serde_json::Value;

use super::engine::{On, on_engine};
use super::run::{Dir, data, placed};
use super::{files, golden};

/// The cases over the fixtures of the repository, and the warnings of each before a
/// point is read.
const CASES: &[(&str, &[&str])] = &[
    ("crs_wkt_and_geotiff_pdrf6", &["GeoTIFF"]),
    ("extrabytes_all_types_write", &[]),
    ("extrabytes_datatype0_write", &[]),
    ("extrabytes_deprecated_write", &[]),
    ("formats_write_las", &[]),
    ("formats_write_laz", &[]),
    ("hw_defaults_write_las", &[]),
    ("set_crs_geokeys_source", &[]),
    ("write_las_copc_query", &[]),
    ("write_las_drop_buffer", &[]),
    ("write_las_ept_query", &[]),
    ("write_las_filter", &[]),
    ("write_las_independent_files", &[]),
    ("write_las_keep_buffer", &[]),
    ("write_las_pdrf6_laz", &[]),
    ("write_las_version_pdrf", &[]),
];

/// Those over the large fixtures, or slow without optimization.
const LARGE: &[&str] = &[
    "write_las_buffer_only_chunk",
    "write_las_ept_whole",
    "write_las_megaplot_circle",
    "write_las_merged_buffer",
    "write_las_merged_chunks",
    "write_las_merged_laz",
    "write_las_per_chunk",
    "write_las_per_chunk_empty",
];

/// The cases where lasR writes some points twice, or those beside the query (V1, V2,
/// V13): their number is compared with what each point once makes.
const OTHER_POINTS: [&str; 4] = [
    "write_las_drop_buffer",
    "write_las_ept_query",
    "write_las_merged_chunks",
    "write_las_per_chunk",
];

/// The points of the four `bcts` files.
const BCTS: u64 = 2_834_350;

/// The pipeline of a case that writes to `out`.
fn document(id: &str, out: &Dir) -> Value {
    let dir = if id.starts_with("hw_") {
        "tests/corpus/handwritten"
    } else {
        "tests/corpus"
    };
    let mut document = golden::json(&golden::path(&format!("{dir}/{id}.json")));
    placed(&mut document, &out.0);
    document
}

/// What a case gave: how many points its files hold, and what was told.
struct Of {
    points: u64,
    told: Vec<String>,
}

/// Runs a case with one thread and with eight, loaded and streaming, which all write
/// the same bytes, and compares its files and its result with those of lasR.
fn check(id: &str, problems: &mut Vec<String>) -> Of {
    let case = golden::Manifest::load().case(id);
    // A deviation that names a file whole: it is not written (V35).
    let is_there = |file: &str| !case.names(file);
    let mut first: Option<Vec<(String, Vec<u8>)>> = None;
    let mut of = None;
    for (threads, loaded) in [(8, false), (1, false), (2, true)] {
        let out = Dir::new();
        let on = On {
            threads,
            loaded,
            ..On::default()
        };
        let gave = on_engine(&document(id, &out), on).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(gave.ended.message, None, "{id}");
        assert_eq!(gave.ended.failed.len(), 0, "{id}");

        let golden: Vec<Vec<String>> = (case.result().as_array().unwrap().iter())
            .map(|result| {
                let files = result["write_las"].as_array().unwrap().iter();
                let names = files.map(|f| f.as_str().unwrap().strip_prefix("@OUT@/").unwrap());
                names.filter(|f| is_there(f)).map(str::to_owned).collect()
            })
            .collect();
        let within = |file: &String| {
            let file = std::path::Path::new(file).strip_prefix(&out.0).unwrap();
            file.to_str().unwrap().to_owned()
        };
        let listed: Vec<Vec<String>> = (gave.files.iter())
            .map(|files| files.iter().map(within).collect())
            .collect();
        assert_eq!(listed, golden, "{id}: the result");

        let all: Vec<(String, Vec<u8>)> = (out.names().into_iter())
            .map(|name| (name.clone(), out.read(&name)))
            .collect();
        if let Some(first) = &first {
            assert!(*first == all, "{id}: {threads} threads, loaded: {loaded}");
            continue;
        }
        let names: BTreeSet<&str> = (case.files.iter())
            .filter_map(|f| f.strip_suffix(".json"))
            .filter(|f| *f != "result" && is_there(f))
            .collect();
        assert!(all.iter().map(|(name, _)| name).eq(names.iter()), "{id}");
        let mut points = 0;
        for (name, data) in &all {
            let source = LocalFile::open(out.0.join(name)).unwrap();
            let file = LasFile::open(Arc::new(source)).unwrap();
            file.extended_records().unwrap();
            if OTHER_POINTS.contains(&id) {
                files::compare_header(&case, name, &file, problems);
            } else {
                files::compare(&case, name, data, &file, problems);
            }
            points += file.point_count();
        }
        first = Some(all);
        of = Some(Of {
            points,
            told: gave.warnings,
        });
    }
    of.unwrap()
}

#[test]
fn files_that_lasr_wrote() {
    let mut problems = Vec::new();
    for (id, expected) in CASES {
        let Of { points, told } = check(id, &mut problems);
        match *id {
            // Each point once (V13), where lasR writes 242.
            "write_las_drop_buffer" => assert_eq!(points, 225),
            // Those inside of the query (V2), where lasR writes 73,403.
            "write_las_ept_query" => assert_eq!(points, 2_102),
            _ => {}
        }
        assert_eq!(told.len(), expected.len(), "{id}: {told:?}");
        for (told, expected) in told.iter().zip(*expected) {
            assert!(told.contains(expected), "{id}: {told}");
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_files_that_lasr_wrote() {
    data().expect("LASRUST_DATA");
    let mut problems = Vec::new();
    for id in LARGE {
        let Of { points, told } = check(id, &mut problems);
        if matches!(*id, "write_las_merged_chunks" | "write_las_per_chunk") {
            // Those of the files, each once, also on the lines of the grid (V1).
            assert_eq!(points, BCTS, "{id}");
        }
        if *id == "write_las_ept_whole" {
            // Those outside of the bounds of the dataset too (V28).
            assert_eq!(points, 73_403);
        }
        assert_eq!(told, [""; 0], "{id}");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The refusal of GPS times of two encodings (V97), whichever source comes
/// first.
#[test]
fn cases_that_are_refused() {
    for (id, expected) in [
        ("write_las_gps_adjusted_first", "GPS times of two encodings"),
        ("write_las_gps_week_first", "GPS times of two encodings"),
    ] {
        let out = Dir::new();
        let error = on_engine(&document(id, &out), On::default()).unwrap_err();
        assert!(error.contains(expected), "{id}: {error}");
        assert_eq!(out.names(), [""; 0], "{id}");
    }
}

/// ST-35: the file that `svd` gives its attributes to is planned with them, and says of
/// each what lasR says. The values are compared in the tests of `points`.
#[test]
fn the_attributes_of_shapes_are_those_of_lasr() {
    let out = Dir::new();
    let on = On {
        loaded: true,
        ..On::default()
    };
    let gave = on_engine(&document("svd_few", &out), on).unwrap();
    assert_eq!(gave.ended.message, None);
    let ours = out.0.join("features.las");
    let golden = golden::path("tests/golden/svd_few/features.las");
    let [ours, lasr] = [ours, golden].map(|path| {
        let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
        let cloud = file.read(0..file.point_count(), &file.select(&Selection::all()));
        cloud.unwrap()
    });
    assert_eq!((ours.len(), lasr.len()), (30, 30));
    assert_eq!(ours.schema().attributes(), lasr.schema().attributes());
    assert!(ours.schema().find("normalZ").is_some());
}

/// ST-14: the header of a file behind a matrix has the scales, the moved offsets and
/// the bounds of the moved points. lasR's coordinates are cut off (V297), so its bounds
/// are within a step.
#[test]
fn the_header_is_that_of_the_moved_points() {
    for (id, name) in [
        ("transform_matrix_rotate", "rotated.las"),
        ("transform_matrix_translate", "translated.las"),
    ] {
        let out = Dir::new();
        let done = on_engine(&document(id, &out), On::default()).unwrap();
        assert_eq!((done.ended.message, done.warnings), (None, vec![]), "{id}");
        let golden = golden::path(&format!("tests/golden/{id}/{name}"));
        let [ours, lasr] = [out.0.join(name), golden]
            .map(|path| LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap());
        assert_eq!(ours.point_count(), lasr.point_count(), "{id}");
        let ([ours, lasr], all) = (
            [&ours, &lasr].map(|file| file.header()),
            ours.read(0..ours.point_count(), &ours.select(&Selection::all())),
        );
        assert_eq!(ours.scaling(), lasr.scaling(), "{id}");
        assert_eq!(Some(ours.bounds()), golden::bounds(&all.unwrap()), "{id}");
        for (axis, (a, b)) in ours.bounds().iter().zip(lasr.bounds()).enumerate() {
            let step = ours.scaling()[axis % 3].scale() * 1.001;
            assert!((a - b).abs() <= step, "{id}: {axis} {a} {b}");
        }
    }
}

/// `write_las_version_only` (V48): lasR fails, and LAS 1.2 of format 1 is
/// written, without what has no field there, and the CRS as GeoTIFF keys.
#[test]
fn a_version_alone_decides_the_format() {
    let out = Dir::new();
    let document = document("write_las_version_only", &out);
    let gave = on_engine(&document, On::default()).unwrap();
    assert_eq!(gave.warnings.len(), 1, "{:?}", gave.warnings);
    assert!(gave.warnings[0].ends_with("no field for ScannerChannel, Overlap, not written"));
    let file = LocalFile::open(out.0.join("dataset_v12.las")).unwrap();
    let file = LasFile::open(Arc::new(file)).unwrap();
    let header = file.header();
    assert_eq!((header.version(), header.point_format().id()), ((1, 2), 1));
    assert_eq!(file.crs().unwrap().unwrap().info().code, Some(26917));
    assert!(file.point_count() > 0);
}
