//! The harness of QR-1 and QR-2 (`examples/readers`), run on small fixtures:
//! what it times reads every point, whatever the mode, the threads and the
//! batches, and its checks see points that are wrong or missing. No time is
//! looked at.

#![cfg(not(miri))]

#[allow(dead_code)]
#[path = "../examples/readers/measure.rs"]
mod measure;

use std::path::{Path, PathBuf};

use measure::{Checksum, Mode, Subject, batches, median, selection};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(name)
}

/// Runs a mode over a file: what it read.
fn read(name: &str, mode: Mode, select: &str, threads: usize, batch: u64) -> Checksum {
    let subject = Subject::new(&fixture(name), mode == Mode::Memory).unwrap();
    let selection = selection(select).unwrap();
    let (times, checksum) = subject.run(mode, &selection, threads, batch).unwrap();
    assert!(times.wall > 0.0 && times.free >= 0.0 && times.cpu >= 0.0);
    checksum
}

/// What the raw records of a LAS file hold.
fn reference(name: &str) -> Checksum {
    measure::reference(&fixture(name)).unwrap().unwrap()
}

/// What the reader reads of a file, batch by batch.
fn streamed(name: &str) -> Checksum {
    let subject = Subject::new(&fixture(name), false).unwrap();
    subject.streamed(&selection("all").unwrap(), 2, 30).unwrap()
}

const LAS: &str = "synthetic/pdrf6/dataset.las";
const LAZ: &str = "synthetic/pdrf6/dataset.laz";
/// 100 points in 10 chunks.
const CHUNKS: &str = "synthetic/defects/counts_legacy_smaller.laz";

/// The reference of a LAZ file is its points decompressed by another program;
/// here the LAS file that it was made from.
#[test]
fn every_mode_reads_the_points_of_the_reference() {
    for (name, twin) in [
        (LAZ, LAS),
        (LAS, LAS),
        (CHUNKS, "synthetic/defects/counts_legacy_smaller.las"),
    ] {
        let expected = reference(twin);
        for threads in [1, 3] {
            for batch in [1, 25, 1 << 16] {
                for mode in [Mode::Load, Mode::Memory] {
                    let all = read(name, mode, "all", threads, batch);
                    assert_eq!(all, expected, "{name} {mode:?} {threads} {batch}");
                    assert!(all.is_of(&expected, "all"));
                    let zc = read(name, mode, "zc", threads, batch);
                    let columns: Vec<&String> = zc.columns.keys().collect();
                    assert_eq!(columns, ["Classification", "X", "Y", "Z"]);
                    assert!(
                        zc.is_of(&expected, "zc"),
                        "{name} {mode:?} {threads} {batch}"
                    );
                }
                let streamed = read(name, Mode::Stream, "all", threads, batch);
                assert_eq!(streamed.points, expected.points);
                let subject = Subject::new(&fixture(name), false).unwrap();
                let summed = subject.streamed(&selection("all").unwrap(), threads, batch);
                assert_eq!(summed.unwrap(), expected, "{name} {threads} {batch}");
            }
        }
    }
}

/// The reference is made from the bytes of the records, apart from the reader:
/// both give the same for every version and format it knows, whose fixtures
/// vary every field.
#[test]
fn the_reference_does_not_need_the_reader() {
    let mut compared = 0;
    for entry in std::fs::read_dir(fixture("synthetic/formats")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let name = format!("synthetic/formats/{name}");
        let known = measure::reference(&fixture(&name)).unwrap();
        assert_eq!(
            known.is_none(),
            ["pdrf4", "pdrf5", "pdrf9", "pdrf10"]
                .iter()
                .any(|f| name.contains(f))
        );
        if let Some(known) = known {
            assert_eq!(streamed(&name), known, "{name}");
            compared += 1;
        }
    }
    assert_eq!(compared, 19);
    // Compressed, or with extra bytes: refused, not taken for something else.
    for name in [LAZ, "synthetic/extrabytes/all_types.las"] {
        assert!(
            measure::reference(&fixture(name)).unwrap().is_none(),
            "{name}"
        );
    }
}

#[test]
fn the_checks_see_what_is_wrong() {
    let expected = reference(LAS);
    // Nothing read.
    let nothing = read(LAS, Mode::Noop, "all", 1, 1);
    assert!(!nothing.is_of(&expected, "all"));
    // Columns missing.
    let zc = read(LAS, Mode::Load, "zc", 1, 100);
    assert!(!zc.is_of(&expected, "all"));
    // Any column left out, or one too many.
    for name in expected.columns.keys() {
        let mut short = expected.clone();
        short.columns.remove(name);
        assert!(!short.is_of(&expected, "all"), "{name}");
    }
    assert!(expected.is_of(&expected, "all") && !expected.is_of(&expected, "zc"));
    for name in ["X", "Classification"] {
        let mut short = zc.clone();
        short.columns.remove(name);
        assert!(zc.is_of(&expected, "zc") && !short.is_of(&expected, "zc"));
    }
    // One value of one column, one point, or two points that changed places.
    let mut wrong = expected.clone();
    *wrong.columns.get_mut("Z").unwrap() ^= 1;
    assert!(!wrong.is_of(&expected, "all"));
    wrong = expected.clone();
    wrong.points -= 1;
    assert!(!wrong.is_of(&expected, "all"));
    // The points of the COPC file are those of the LAS file in another order.
    let copc = streamed("synthetic/pdrf6/dataset.copc.laz");
    assert_eq!(copc.points, expected.points);
    assert!(!copc.is_of(&expected, "all"));
}

#[test]
fn batches_cover_the_file_and_never_cut_a_chunk() {
    let open = |name: &str| {
        let file = lasrust_io::LocalFile::open(fixture(name)).unwrap();
        lasrust_io::las::LasFile::open(std::sync::Arc::new(file)).unwrap()
    };
    let sizes = |name: &str, points| -> Vec<u64> {
        let batches = batches(&open(name), points).unwrap();
        for pair in batches.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        assert_eq!(batches[0].start, 0);
        batches.iter().map(|b| b.end - b.start).collect()
    };
    assert_eq!(sizes(CHUNKS, 1), [10; 10]);
    assert_eq!(sizes(CHUNKS, 25), [30, 30, 30, 10]);
    assert_eq!(sizes(CHUNKS, 1000), [100]);
    assert_eq!(sizes(LAS, 1000), [1000, 1000, 1000, 2]);
}

#[test]
fn medians() {
    assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
    assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
}
