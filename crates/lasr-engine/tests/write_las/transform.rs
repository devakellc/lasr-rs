//! The cases of the corpus with `transform_with` a raster (ST-13), against the points that
//! lasR wrote.

use std::sync::Arc;

use lasr_io::LocalFile;
use lasr_io::las::LasFile;
use serde_json::Value;

use super::engine::{On, on_engine};
use super::run::{Dir, data, placed};
use super::{files, golden};

/// The cases and the files of points that they write.
const CASES: &[(&str, &str)] = &[
    ("load_raster_band", "band.laz"),
    ("load_raster_dtm", "loaded.laz"),
];

fn document(id: &str, out: &Dir) -> Value {
    let mut document = golden::json(&golden::path(&format!("tests/corpus/{id}.json")));
    placed(&mut document, &out.0);
    document
}

/// Each case with one thread and with several, which write the same bytes.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_points_as_lasr_wrote_them() {
    data().expect("LASR_RS_DATA");
    let mut problems = Vec::new();
    for (id, name) in CASES {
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
            assert_eq!(gave.warnings, [""; 0], "{id}");
            let bytes = out.read(name);
            if let Some(first) = &first {
                assert!(*first == bytes, "{id}: {threads} threads");
                continue;
            }
            let file = LocalFile::open(out.0.join(name)).unwrap();
            let file = LasFile::open(Arc::new(file)).unwrap();
            files::compare(&case, name, &bytes, &file, &mut problems);
            first = Some(bytes);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
