//! Tests that the stages whose kernels take long hear of a signal in the middle of a chunk
//! (EN-45). It comes at a question of the kernel that the test names, on whatever thread, and
//! not after a time, so that the machine may be as slow or as fast as it likes. That a kernel
//! stops at each question is tested in `lasrust-algo`.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lasrust_core::PointCloud;
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use crate::engine::{Engine, Own, Points, Settings, StageChunk};
use crate::output::OutputFiles;
use crate::pipeline;
use crate::platform::Signal;
use crate::reads::{ReadPlan, ReadSettings};
use crate::runner::tests::Questions;
use crate::runner::{Error, Pool};

/// 3,002 points, and 73,403.
const FEW: &str = "synthetic/pdrf6/dataset.las";
const MANY: &str = "heights/topography.laz";

/// Runs a stage on the points of a file, in one chunk, with a signal at this question
/// after the points came to it. Gives how many were asked, whether the points came out of
/// the stage, and the error.
fn run(file: &str, stage: &Value, threads: usize, at: u64) -> (u64, bool, Option<Error>) {
    let file = format!("{}/../../tests/data/{file}", env!("CARGO_MANIFEST_DIR"));
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": [file]}),
        json!({"algoname": "reader"}),
        json!({"algoname": "nothing", "loop": true, "uid": "before"}),
        stage.clone(),
    ];
    if stage["algoname"] == "triangulate" {
        // Without a stage that takes it there is none.
        all.push(json!({"algoname": "transform_with", "connect": "t"}));
    }
    all.push(json!({"algoname": "nothing", "loop": true, "uid": "after"}));
    let text = json!({ "pipeline": all }).to_string();
    let read = pipeline::read(text.as_bytes()).unwrap();
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]).unwrap();
    assert_eq!(plan.chunks().len(), 1);
    let questions = Mutex::new(None);
    let is_through = AtomicBool::new(false);
    let engine = Engine::with(&plan, |setup| match setup.stage().uid() {
        Some("before") => Some(Own::new(Points(
            |chunk: &StageChunk<'_>, _: &mut PointCloud| {
                *questions.lock().unwrap() = Some(Questions::of(chunk.runner(), at));
                Ok(())
            },
        ))),
        Some("after") => Some(Own::new(Points(
            |_: &StageChunk<'_>, _: &mut PointCloud| {
                is_through.store(true, Ordering::SeqCst);
                Ok(())
            },
        ))),
        _ => None,
    });
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let ended = engine.unwrap().run(Settings::new(&pool, 1 << 32, &files));
    let questions: Option<Arc<Questions>> = questions.into_inner().unwrap();
    let asked = questions.unwrap().asked();
    (asked, is_through.into_inner(), ended.error.map(|e| e.error))
}

/// The stage asks so many questions at least, with the 5 or, for a triangulation, 15 that
/// are not of the kernel, and ends at any of them: at one soon after it
/// began, one in the middle and one near its end.
fn stops(file: &str, stage: &Value, least: u64) {
    // The many points take seconds without optimization, and go in on one thread.
    let threads: &[usize] = if file == MANY { &[4] } else { &[1, 4] };
    for &threads in threads {
        let (all, is_through, error) = run(file, stage, threads, u64::MAX);
        assert!(is_through && error.is_none(), "{stage}: {error:?}");
        assert!(all >= least, "{stage}: {all} questions");
        for eighth in [1, 4, 7] {
            let at = all * eighth / 8;
            let (asked, is_through, error) = run(file, stage, threads, at);
            let what = format!("{stage}, {threads} threads: {at} of {all}, {asked} asked");
            assert!(!is_through, "{what}");
            assert!(
                matches!(error, Some(Error::Interrupted(Signal::Terminate))),
                "{what}: {error:?}"
            );
            // Each thread asks once more at most, and then the engine.
            assert!(asked <= at + threads as u64 + 4, "{what}");
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "it needs the file system")]
fn a_signal_stops_the_search_for_far_points() {
    stops(
        FEW,
        &json!({"algoname": "classify_with_sor", "k": 10, "m": 6}),
        3002,
    );
}

#[test]
#[cfg_attr(miri, ignore = "it needs the file system")]
fn a_signal_stops_the_search_for_lonely_points() {
    stops(
        FEW,
        &json!({"algoname": "classify_with_ipf", "radius": 1, "n": 2}),
        3002,
    );
}

#[test]
#[cfg_attr(miri, ignore = "it needs the file system")]
fn a_signal_stops_a_cloth() {
    stops(
        FEW,
        &json!({"algoname": "classify_with_csf", "cloth_resolution": 0.25}),
        200,
    );
}

#[test]
#[cfg_attr(miri, ignore = "it needs the file system")]
fn a_signal_stops_a_densification() {
    stops(
        FEW,
        &json!({"algoname": "classify_with_ptd", "res": 10, "distance": 2}),
        20,
    );
}

#[test]
#[cfg_attr(miri, ignore = "it needs the file system")]
fn a_signal_stops_a_triangulation() {
    stops(
        MANY,
        &json!({"algoname": "triangulate", "uid": "t", "max_edge": 0, "use_attribute": "Z"}),
        25,
    );
}
