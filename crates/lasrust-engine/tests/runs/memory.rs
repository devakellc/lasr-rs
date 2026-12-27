//! What the process takes, as the system tells it, beside the budget of a run
//! (EN-22, EN-28, D436). Each run is one of a process of its own, since the peak is
//! that of the process.

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use lasrust_core::PointCloud;
use lasrust_engine::reads::{Mode, ReadPlan};
use lasrust_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasrust_engine::runner::{Error, Runner, chunk_memory};
use serde_json::{Value, json};

use super::engine::{Input, pipeline, pool};
use super::random::stages;

const CASE: &str = "LASRUST_MEMORY_CASE";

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

/// A run of the tile.
struct Case {
    catalog: Value,
    reader: Value,
    streams: bool,
    /// In MiB.
    budget: u64,
    /// By how many metres to each side the box that the file declares is wider.
    wider: f64,
    /// What the run may take beyond its budget, a part of it.
    beyond: f64,
}

fn cases() -> [Case; 5] {
    let small = json!({"chunk": 100.0, "buffer": 10.0});
    let large = json!({"chunk": 250.0, "buffer": 10.0});
    // Overlapping discs, some of which wait for what others decode.
    let of = |f: fn(f64) -> f64| (0..40).map(|i| f(f64::from(i))).collect::<Vec<_>>();
    let circles = json!({"xcenter": of(|i| 502_400.0 + (i % 8.0) * 80.0),
        "ycenter": of(|i| 4_378_300.0 + (i / 8.0).floor() * 100.0), "radius": vec![60.0; 40]});
    // Discs of 3.6 million points each, nearly the same.
    let discs = json!({"xcenter": (0..16).map(|i| 503_000.0 + f64::from(i)).collect::<Vec<_>>(),
        "ycenter": vec![4_378_500.0; 16], "radius": vec![150.0; 16]});
    let of = |catalog: &Value, reader: Value, streams, budget| Case {
        catalog: catalog.clone(),
        reader,
        streams,
        budget,
        wider: 0.0,
        beyond: 0.15,
    };
    [
        of(&small, json!({}), false, 1024),
        of(&large, json!({}), false, 2048),
        of(&json!({}), circles, false, 1024),
        of(&small, json!({}), true, 512),
        // It took 835 to 1,166 MiB in 24 runs on a busy machine, of which what glibc
        // keeps of freed blocks is a part that differs from run to run (D436): the
        // limit is 18 % above the highest. When the chunks do not wait for the first
        // units it takes more than 2,500.
        Case {
            wider: 5000.0,
            beyond: 0.35,
            ..of(&json!({}), discs, false, 1024)
        },
    ]
}

/// A copy of a file that declares a wider box, removed at the end. It is large: it
/// lies where the build does, and not where the system keeps temporary files.
struct Wider(PathBuf);

impl Wider {
    fn of(file: &str, by: f64) -> Self {
        let name = format!("wider-{}.laz", std::process::id());
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::copy(file, &path).unwrap();
        let copy = Self(path);
        let mut header = std::fs::read(file).unwrap();
        header.truncate(211);
        // The greatest X, the least, and those of Y.
        for (at, by) in [(179, by), (187, -by), (195, by), (203, -by)] {
            let edge = f64::from_le_bytes(header[at..at + 8].try_into().unwrap());
            header[at..at + 8].copy_from_slice(&(edge + by).to_le_bytes());
        }
        let mut options = std::fs::OpenOptions::new();
        let mut open = options.write(true).open(&copy.0).unwrap();
        open.write_all(&header).unwrap();
        copy
    }
}

impl Drop for Wider {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_benchmark_a_run_stays_in_its_budget() {
    if let Ok(case) = std::env::var(CASE) {
        return one(case.parse().unwrap());
    }
    // Not every system tells the peak.
    if lasrust_engine::platform::process_memory().is_none() {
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
    let data = std::env::var("LASRUST_DATA").expect("LASRUST_DATA");
    let mut file = format!("{data}/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz");
    let Case {
        catalog,
        reader,
        streams,
        budget,
        wider,
        beyond,
    } = cases().into_iter().nth(case).unwrap();
    let wider = (wider > 0.0).then(|| Wider::of(&file, wider));
    if let Some(Wider(path)) = &wider {
        file = path.to_str().unwrap().to_owned();
    }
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
        peak as f64 <= budget as f64 * (1.0 + beyond),
        "{peak} of {budget}"
    );
}
