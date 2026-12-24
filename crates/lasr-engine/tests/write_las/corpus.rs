//! The cases of the corpus that only write files, against what lasR wrote,
//! honouring the deviations of each case and nothing else.

use std::collections::BTreeSet;
use std::sync::Arc;

use lasr_io::LocalFile;
use lasr_io::las::{LasFile, Selection};
use serde_json::Value;

use super::run::{Dir, How, data, placed, run};
use super::{files, golden};

/// The cases over the fixtures of the repository, and the warnings of each.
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
    ("write_las_filter", &[]),
    ("write_las_independent_files", &[]),
    ("write_las_keep_buffer", &[]),
    ("write_las_pdrf6_laz", &[]),
    ("write_las_version_pdrf", &[]),
];

/// Those over the large fixtures.
const LARGE: &[&str] = &[
    "write_las_buffer_only_chunk",
    "write_las_megaplot_circle",
    "write_las_merged_buffer",
    "write_las_merged_chunks",
    "write_las_merged_laz",
    "write_las_per_chunk",
    "write_las_per_chunk_empty",
];

/// The cases where lasR writes some points twice (V1, V13): their number is
/// compared with what each point once makes.
const OTHER_POINTS: [&str; 3] = [
    "write_las_drop_buffer",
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

/// Runs a case and compares its files. Gives how many points they hold.
fn check(id: &str, how: How<'_>, told: &mut Vec<String>, problems: &mut Vec<String>) -> u64 {
    let out = Dir::new();
    let done = run(&document(id, &out), how).unwrap_or_else(|e| panic!("{id}: {e}"));
    assert_eq!((done.error, done.failed), (None, vec![]), "{id}");
    *told = done.warnings;

    let case = golden::Manifest::load().case(id);
    let golden: BTreeSet<&str> = (case.files.iter())
        .filter_map(|f| f.strip_suffix(".json"))
        .filter(|f| *f != "result")
        // A deviation that names a file whole: it is not written (V35).
        .filter(|f| !case.names(f))
        .collect();
    let written = out.names();
    assert!(
        written.iter().eq(golden.iter()),
        "{id}: {written:?} {golden:?}"
    );
    let mut points = 0;
    for name in golden {
        let data = out.read(name);
        let source = LocalFile::open(out.0.join(name)).unwrap();
        let file = LasFile::open(Arc::new(source)).unwrap();
        file.extended_records().unwrap();
        if OTHER_POINTS.contains(&id) {
            files::compare_header(&case, name, &file, problems);
        } else {
            files::compare(&case, name, &data, &file, problems);
        }
        points += file.point_count();
    }
    points
}

#[test]
fn files_that_lasr_wrote() {
    let mut problems = Vec::new();
    for (id, expected) in CASES {
        let mut told = Vec::new();
        let points = check(id, How::default(), &mut told, &mut problems);
        if *id == "write_las_drop_buffer" {
            // Each point once (V13), where lasR writes 242.
            assert_eq!(points, 225);
        }
        assert_eq!(told.len(), expected.len(), "{id}: {told:?}");
        for (told, expected) in told.iter().zip(*expected) {
            assert!(told.contains(expected), "{id}: {told}");
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_files_that_lasr_wrote() {
    data().expect("LASR_RS_DATA");
    let mut problems = Vec::new();
    for id in LARGE {
        let how = How {
            threads: 4,
            batch: 1_000_000,
            ..How::default()
        };
        let mut told = Vec::new();
        let points = check(id, how, &mut told, &mut problems);
        if matches!(*id, "write_las_merged_chunks" | "write_las_per_chunk") {
            // Those of the files, each once, also on the lines of the grid (V1).
            assert_eq!(points, BCTS, "{id}");
        }
        assert_eq!(told, [""; 0], "{id}");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The bytes of a merged LAZ file follow from its points and chunks alone (EN-40),
/// with a spill file and without.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_a_merged_file_is_the_same_with_any_threads() {
    data().expect("LASR_RS_DATA");
    for id in ["write_las_merged_chunks", "write_las_merged_buffer"] {
        let mut first: Option<Vec<u8>> = None;
        for (threads, batch, waiting) in [
            (1, 10_000_000, 64 << 20),
            (2, 300_007, 1 << 16),
            (8, 77_777, 1 << 20),
        ] {
            let out = Dir::new();
            let how = How {
                threads,
                batch,
                waiting,
                ..How::default()
            };
            let done = run(&document(id, &out), how).unwrap();
            assert_eq!((done.error, done.failed), (None, vec![]), "{id}");
            let data = out.read(&out.names()[0]);
            match &first {
                Some(first) => assert!(*first == data, "{id} {threads}"),
                None => first = Some(data),
            }
        }
    }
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
        let error = run(&document(id, &out), How::default()).unwrap_err();
        assert!(error.contains(expected), "{id}: {error}");
        assert_eq!(out.names(), [""; 0], "{id}");
    }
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
        let done = run(&document(id, &out), How::default()).unwrap();
        assert_eq!((done.error, done.warnings), (None, vec![]), "{id}");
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
    let done = run(&document, How::default()).unwrap();
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert!(done.warnings[0].ends_with("no field for ScannerChannel, Overlap, not written"));
    let file = LocalFile::open(out.0.join("dataset_v12.las")).unwrap();
    let file = LasFile::open(Arc::new(file)).unwrap();
    let header = file.header();
    assert_eq!((header.version(), header.point_format().id()), ((1, 2), 1));
    assert_eq!(file.crs().unwrap().unwrap().info().code, Some(26917));
    assert_eq!(done.points, [Some(vec![file.point_count()])]);
}
