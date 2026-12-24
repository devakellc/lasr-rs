//! Runs the reading of a pipeline, and tells how long it takes and what memory the
//! process holds, against its budget (EN-22, EN-28):
//!
//! ```text
//! cargo run --release -p lasr-engine --example run -- pipeline.json \
//!     [threads=8] [budget=4096] [times=1] [most=16]
//! ```
//!
//! The budget is in MiB, and `most` the most chunks that run at once. The points go to stages that count them, by class, so that
//! the time is that of the engine: `loaded` or `streaming` as the stages of the
//! pipeline ask.

use std::num::NonZeroUsize;
use std::time::Instant;

use lasr_core::PointCloud;
use lasr_core::flags::BUFFERED;
use lasr_engine::pipeline;
use lasr_engine::reads::{ReadPlan, ReadSettings};
use lasr_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasr_engine::runner::{Error, Pool, Runner, chunk_memory};
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};

struct Count;

impl Stages for Count {
    /// Core and buffer points.
    type State = [u64; 2];
    type Part = [u64; 2];
    type Output = [u64; 2];

    fn begin(&self, _: &RunningChunk<'_>) -> Result<[u64; 2], Error> {
        Ok([0; 2])
    }

    fn points(&self, _: &RunningChunk<'_>, _: u64, points: PointCloud) -> Result<[u64; 2], Error> {
        let buffer = points.flags().iter().filter(|&f| f & BUFFERED != 0).count() as u64;
        Ok([points.len() as u64 - buffer, buffer])
    }

    fn take(
        &self,
        _: &RunningChunk<'_>,
        state: &mut [u64; 2],
        part: [u64; 2],
    ) -> Result<(), Error> {
        state[0] += part[0];
        state[1] += part[1];
        Ok(())
    }

    fn end(&self, _: &RunningChunk<'_>, state: [u64; 2]) -> Result<[u64; 2], Error> {
        Ok(state)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut path, mut threads, mut budget, mut times) = (None, 8, 4096, 1);
    let mut most = None;
    for argument in std::env::args().skip(1) {
        match argument.split_once('=') {
            Some(("threads", n)) => threads = n.parse()?,
            Some(("budget", n)) => budget = n.parse::<u64>()?,
            Some(("times", n)) => times = n.parse()?,
            Some(("most", n)) => most = Some(n.parse()?),
            _ => path = Some(argument),
        }
    }
    let path = path.ok_or("the path of a pipeline is missing")?;
    let budget = budget << 20;
    let pipeline = pipeline::read(&std::fs::read(path)?)?.pipeline;
    let pool = Pool::separate(NonZeroUsize::new(threads).ok_or("no threads")?)?;
    for _ in 0..times {
        let start = Instant::now();
        let mut http = HttpSettings::default();
        http.scheduler = http.scheduler.with_budget(budget);
        let io = http.scheduler.reserved_bytes();
        let sources = ByteSources::new(http, Environment::default());
        let catalog = Catalog::build(&pipeline.catalog().files, &sources)?;
        let plan = ReadPlan::new(&pipeline, &catalog, &sources, ReadSettings::default(), &[])?;
        let planned = start.elapsed();
        let settings = RunSettings::default().with_budget(budget);
        // Local files go through none of the buffers of the network.
        let mut all = catalog.sources().iter();
        let is_remote = all.any(|source| source.location().is_remote());
        let reserved = [
            settings.reserved_bytes(&plan),
            if is_remote { io } else { 0 },
        ];
        let warn = |warning| println!("warning: {warning}");
        let mut runner = Runner::new(&pool, chunk_memory(budget, &reserved));
        runner.warn = &warn;
        runner.most = most.unwrap_or(runner.most);
        let done = run(&plan, &runner, settings, &[], &Count);
        let taken = start.elapsed();
        if let Some(failure) = done.outcome.error {
            return Err(Box::new(failure.error));
        }
        let chunks = done.outcome.results.iter().flatten();
        let [core, buffer] = chunks.fold([0, 0], |s, c| [s[0] + c[0], s[1] + c[1]]);
        let peak = done.outcome.peak_memory;
        println!(
            "{:?}, {} chunks, {threads} threads: {:.3} s, {:.3} of them planned; {core} core and \
             {buffer} buffer points, {:.1} million a second; {} units with {} points decoded; \
             peak {} MiB of {}; strays {:?}",
            plan.mode(),
            plan.chunks().len(),
            taken.as_secs_f64(),
            planned.as_secs_f64(),
            (core + buffer) as f64 / taken.as_secs_f64() / 1e6,
            done.decoded.units,
            done.decoded.points,
            peak.map_or("?".into(), |p| (p >> 20).to_string()),
            budget >> 20,
            done.strays,
        );
    }
    Ok(())
}
