//! Runs a pipeline with its stages and another target of the automatic split of chunks
//! (EN-12, OQ-7), which `lasrust` has no option for:
//!
//! ```text
//! cargo run --release -p lasrust-engine --example split -- pipeline.json \
//!     [target=8000000] [threads=8] [budget=4096] [warm=small.json]
//! ```
//!
//! The budget is in MiB. `warm` names a pipeline that runs once before, of which nothing
//! is told. The last line, `RESULT`, is for `tools/bench/engine.py`.

use std::num::NonZeroUsize;
use std::path::Path;
use std::time::Instant;

use lasrust_engine::engine::{Engine, Settings};
use lasrust_engine::prepare::{Prepared, RunOptions};
use lasrust_engine::report::Outcome;
use lasrust_engine::runner::Pool;

type Failed = Box<dyn std::error::Error>;

/// The seconds that the CPUs worked for the process, as in the example `run`.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(") ").map_or("", |(_, after)| after);
    let times = after.split(' ').skip(11).take(2);
    times.filter_map(|t| t.parse::<f64>().ok()).sum::<f64>() / 100.0
}

/// Runs a pipeline, and gives the line for the script.
fn run(pool: &Pool, path: &str, target: Option<u64>, budget: u64) -> Result<String, Failed> {
    let (start, worked) = (Instant::now(), cpu_seconds());
    let options = RunOptions {
        threads: Some(pool.threads().get()),
        memory: Some(budget),
        ..RunOptions::default()
    };
    let mut prepared = Prepared::read(Path::new(path), options)?;
    let split = &mut prepared.settings.reads.split;
    split.target = target.unwrap_or(split.target);
    let target = split.target;
    let catalog = prepared.catalog()?;
    let planned = prepared.plan(&catalog)?;
    let engine = Engine::new(&planned.reads)?;
    let ended = engine.run(Settings::new(pool, budget, &prepared.files));
    let (taken, worked) = (start.elapsed(), cpu_seconds() - worked);
    if let Some(message) = ended.message {
        return Err(message.into());
    }
    let report = ended.report;
    if !matches!(report.outcome, Outcome::Completed) || !ended.failed.is_empty() {
        return Err("the run is not complete".into());
    }
    Ok(format!(
        "RESULT wall_s={:.4} cpu_s={worked:.2} target={target} chunks={} peak_mib={} budget_mib={}",
        taken.as_secs_f64(),
        report.chunks,
        report.peak_memory.unwrap_or(0) >> 20,
        budget >> 20,
    ))
}

fn main() -> Result<(), Failed> {
    let (mut path, mut target, mut warm) = (None, None, None);
    let (mut threads, mut budget) = (8, 4096);
    for argument in std::env::args().skip(1) {
        match argument.split_once('=') {
            Some(("target", n)) => target = Some(n.parse()?),
            Some(("threads", n)) => threads = n.parse()?,
            Some(("budget", n)) => budget = n.parse::<u64>()?,
            Some(("warm", small)) => warm = Some(small.to_owned()),
            _ => path = Some(argument),
        }
    }
    let path = path.ok_or("the path of a pipeline is missing")?;
    let pool = Pool::separate(NonZeroUsize::new(threads).ok_or("no threads")?)?;
    if let Some(small) = warm {
        run(&pool, &small, None, budget << 20)?;
    }
    println!("{}", run(&pool, &path, target, budget << 20)?);
    Ok(())
}
