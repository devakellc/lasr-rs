//! The points of each chunk of the cases of the plan's rows P2a-3 and P2a-4 whose
//! numbers are not those of lasR, or are lost in the sum over the chunks. The
//! summaries of the cases are compared by the test program `points`.

use lasrust_core::flags::BUFFERED;
use lasrust_engine::pipeline::{self, Pipeline};
use lasrust_engine::run::Strays;
use serde_json::json;

use super::engine::{Input, keep, pool};
use super::golden;

/// The document of a case, its placeholders replaced.
pub fn document(id: &str) -> Pipeline {
    let folder = if id.starts_with("hw_") {
        "handwritten/"
    } else {
        ""
    };
    let path = golden::path(&format!("tests/corpus/{folder}{id}.json"));
    let quoted = |path: std::path::PathBuf| {
        // Without what Windows puts before a canonical path, which then takes no
        // `/`, and the documents have one after the placeholder.
        let path = path.to_str().unwrap();
        let text = json!(path.strip_prefix(r"\\?\").unwrap_or(path)).to_string();
        text[1..text.len() - 1].to_owned()
    };
    let mut text = std::fs::read_to_string(path).unwrap();
    text = text.replace("@TESTDATA@", &quoted(golden::path("tests/data")));
    if text.contains("@DATA@") {
        let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
        text = text.replace("@DATA@", &quoted(data.into()));
    }
    pipeline::read(text.as_bytes()).unwrap().pipeline
}

/// The core points of each chunk of a case.
fn core_of(id: &str) -> Vec<usize> {
    let input = Input::of(document(id));
    let of = |threads| -> Vec<usize> {
        let run = keep(&input.plan(), &pool(threads), Default::default());
        assert!(run.outcome.error.is_none(), "{id}: {:?}", run.outcome.error);
        let chunks = run.outcome.results.into_iter().map(Option::unwrap);
        let core = |chunk: Vec<(u64, lasrust_core::PointCloud)>| {
            let flags = chunk.iter().flat_map(|(_, cloud)| cloud.flags());
            flags.filter(|&f| f & BUFFERED == 0).count()
        };
        chunks.map(core).collect()
    };
    let counts = of(1);
    assert_eq!(counts, of(8), "{id}");
    counts
}

#[test]
fn the_cases_of_the_small_fixtures() {
    for (id, expected) in [
        ("summarise_scales_chunks", &[13, 30, 12][..]),
        ("summarise_scales_y_chunks", &[11, 30, 14]),
        ("summarise_l_shape_chunks", &[64, 65, 1, 66]),
        ("summarise_stale_bounds_chunks", &[33, 27, 21, 19]),
        ("summarise_strays_chunks", &[16, 18]),
        ("summarise_edges_tiles", &[113, 112]),
        ("summarise_edges_vpc", &[113, 112]),
        ("summarise_overlapping_files", &[100; 11]),
    ] {
        assert_eq!(core_of(id), expected, "{id}");
    }
}

/// The points outside a stale box, by the case that the specification explains
/// (DM-24).
#[test]
fn the_strays_of_a_case_are_told() {
    let input = Input::of(document("summarise_strays_chunks"));
    for threads in [1, 8] {
        let run = keep(&input.plan(), &pool(threads), Default::default());
        let strays = Strays {
            outside: 4,
            lost: 2,
            stripped: 0,
        };
        assert_eq!(run.strays, [(0, strays)].into());
    }
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_cases() {
    assert_eq!(
        core_of("hw_reader_circles_and_rectangles"),
        [1108, 67, 317, 654]
    );
    // Of the repository, and slow without optimization.
    for id in ["summarise_ept_chunks", "summarise_ept_buffer"] {
        assert_eq!(core_of(id).iter().sum::<usize>(), 73_403, "{id}");
    }
}
