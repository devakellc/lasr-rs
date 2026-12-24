//! What the process takes, as the system tells it, beside the budget of a run
//! (EN-22, EN-28, D223). Each run is one of a process of its own, since the peak is
//! that of the process.

use std::process::Command;

use lasr_core::PointCloud;
use lasr_engine::reads::{Mode, ReadPlan};
use lasr_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasr_engine::runner::{Error, Runner, chunk_memory};
use serde_json::{Value, json};

use super::engine::{Input, pipeline, pool};
use super::random::stages;

const CASE: &str = "LASR_RS_MEMORY_CASE";
/// What a run may take beyond its budget, a part of it.
const BEYOND: f64 = 0.15;

struct Count;

impl Stages for Count {
    type State = u64;
    type Part = u64;
    type Output = u64;

    fn begin(&self, _: &RunningChunk<'_>) -> Result<u64, Error> {
        Ok(0)
    }

    fn points(&self, _: &RunningChunk<'_>, _: u64, points: PointCloud) -> Result<u64, Error> {
        Ok(points.len() as u64)
    }

    fn take(&self, _: &RunningChunk<'_>, state: &mut u64, part: u64) -> Result<(), Error> {
        *state += part;
        Ok(())
    }

    fn end(&self, _: &RunningChunk<'_>, state: u64) -> Result<u64, Error> {
        Ok(state)
    }
}

/// The catalog and reader options, whether the run streams, and its budget in MiB.
fn cases() -> [(Value, Value, bool, u64); 4] {
    let small = json!({"chunk": 100.0, "buffer": 10.0});
    let large = json!({"chunk": 250.0, "buffer": 10.0});
    // Overlapping discs, some of which wait for what others decode.
    let of = |f: fn(f64) -> f64| (0..40).map(|i| f(f64::from(i))).collect::<Vec<_>>();
    let circles = json!({"xcenter": of(|i| 502_400.0 + (i % 8.0) * 80.0),
        "ycenter": of(|i| 4_378_300.0 + (i / 8.0).floor() * 100.0), "radius": vec![60.0; 40]});
    [
        (small.clone(), json!({}), false, 1024),
        (large, json!({}), false, 2048),
        (json!({}), circles, false, 1024),
        (small, json!({}), true, 512),
    ]
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_benchmark_a_run_stays_in_its_budget() {
    if let Ok(case) = std::env::var(CASE) {
        return one(case.parse().unwrap());
    }
    // Not every system tells the peak.
    if lasr_engine::platform::process_memory().is_none() {
        return;
    }
    for case in 0..cases().len() {
        let name = "memory::large_fixtures_benchmark_a_run_stays_in_its_budget";
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--include-ignored", "--nocapture"])
            .env(CASE, case.to_string())
            .status();
        assert!(status.unwrap().success(), "case {case}");
    }
}

fn one(case: usize) {
    let data = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
    let file = format!("{data}/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz");
    let (catalog, reader, streams, budget) = cases()[case].clone();
    let budget = budget << 20;
    let input = Input::of(pipeline(
        &[file],
        &catalog,
        &reader,
        &stages(streams, false),
    ));
    let plan: ReadPlan<'_> = input.plan();
    let mode = if streams {
        Mode::Streaming
    } else {
        Mode::Loaded
    };
    assert_eq!(plan.mode(), mode);
    let settings = RunSettings::default().with_budget(budget);
    let pool = pool(8);
    let runner = Runner::new(
        &pool,
        chunk_memory(budget, &[settings.reserved_bytes(&plan)]),
    );
    let run = run(&plan, &runner, settings, &[], &Count);
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
    assert!(
        run.outcome.warnings.is_empty(),
        "{:?}",
        run.outcome.warnings
    );
    let points: u64 = run.outcome.results.iter().flatten().sum();
    let peak = run.outcome.peak_memory.unwrap();
    println!(
        "case {case}: {points} points of {} chunks, {} units decoded, {} MiB of {}",
        plan.chunks().len(),
        run.decoded.units,
        peak >> 20,
        budget >> 20
    );
    assert!(points > 10_000_000, "{points}");
    assert!(
        peak as f64 <= budget as f64 * (1.0 + BEYOND),
        "{peak} of {budget}"
    );
}
