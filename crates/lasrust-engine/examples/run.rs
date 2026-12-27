//! Runs the reading of a pipeline, and tells how long it takes and what memory the
//! process holds, against its budget (EN-22, EN-28):
//!
//! ```text
//! cargo run --release -p lasrust-engine --example run -- pipeline.json \
//!     [threads=8] [budget=4096] [times=1] [most=16] [shared=256] [look=0.4] \
//!     [sources=128] [check=no] [warm=small.json]
//! ```
//!
//! The budget is in MiB, `most` the most chunks that run at once, and `shared` the
//! MiB for points that wait for chunks which have not come to them; `look` is
//! `RunSettings::look_below`, and `sources` the most sources of a window. The points go
//! to a stage that counts them, so that the time is that of the engine: `loaded` or
//! `streaming` as the stages of the pipeline ask. With `check=yes` it also sums
//! every attribute of every point by its place in the reading order: the number
//! is the same for any threads, or the points are not. `warm` names a pipeline that
//! runs once before, of which nothing is told: what a process does for its first run
//! alone is then not in the time.
//!
//! The last line of a run, `RESULT`, is for `tools/bench/engine.py`. The time of the
//! CPUs in it is that of the process, on Linux alone.

use std::num::NonZeroUsize;
use std::time::Instant;

use lasrust_core::flags::BUFFERED;
use lasrust_core::{AttributeId, PointCloud, Values};
use lasrust_engine::pipeline;
use lasrust_engine::reads::{ReadPlan, ReadSettings};
use lasrust_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasrust_engine::runner::{Error, Pool, Runner, chunk_memory};
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};

/// Counts the points, and sums them when it is told to.
struct Count {
    checks: bool,
}

/// What it knows of the points of a batch, or of those of a chunk so far.
#[derive(Clone, Copy, Default)]
struct Seen {
    core: u64,
    buffer: u64,
    /// The sum of the hashes of the values, each times the place of its point.
    sum: u64,
    /// The sum of the hashes alone: what moves the batch to another place.
    plain: u64,
    /// The sums of the stored coordinates of the core points, and how many of them
    /// are of class 2: what lasR can be asked for.
    stored: [i64; 3],
    ground: u64,
}

impl Seen {
    fn points(&self) -> u64 {
        self.core + self.buffer
    }

    /// The points of `next` come after those of `self`.
    fn then(self, next: Self) -> Self {
        let moved = self.points().wrapping_mul(next.plain);
        let mut stored = self.stored;
        stored
            .iter_mut()
            .zip(next.stored)
            .for_each(|(a, b)| *a += b);
        Self {
            core: self.core + next.core,
            buffer: self.buffer + next.buffer,
            sum: self.sum.wrapping_add(next.sum).wrapping_add(moved),
            plain: self.plain.wrapping_add(next.plain),
            ground: self.ground + next.ground,
            stored,
        }
    }
}

fn mixed(value: u64) -> u64 {
    let value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// A number for each point that depends on all of its values.
fn hashes(points: &PointCloud) -> Vec<u64> {
    let mut all: Vec<u64> = points.flags().iter().map(|&f| u64::from(f)).collect();
    macro_rules! add {
        ($values:expr, $bits:expr) => {
            for (hash, value) in all.iter_mut().zip($values) {
                *hash = mixed(*hash ^ $bits(value));
            }
        };
    }
    for column in points.columns() {
        match column.values() {
            Values::U8(v) => add!(v, |&v| u64::from(v)),
            Values::I8(v) => add!(v, |&v| v as u64),
            Values::U16(v) => add!(v, |&v| u64::from(v)),
            Values::I16(v) => add!(v, |&v| v as u64),
            Values::U32(v) => add!(v, |&v| u64::from(v)),
            Values::I32(v) => add!(v, |&v| v as u64),
            Values::U64(v) => add!(v, |&v| v),
            Values::I64(v) => add!(v, |&v| v as u64),
            Values::F32(v) => add!(v, |v: &f32| u64::from(v.to_bits())),
            Values::F64(v) => add!(v, |v: &f64| v.to_bits()),
            Values::Bytes { width, data } => {
                let of = |v: &[u8]| v.iter().fold(0, |sum, &b| mixed(sum ^ u64::from(b)));
                add!(data.chunks_exact(width.get().into()), of);
            }
        }
    }
    all
}

impl Stages for Count {
    type State = Seen;
    type Part = Seen;
    type Output = Seen;

    fn begin(&self, _: &RunningChunk<'_>) -> Result<Seen, Error> {
        Ok(Seen::default())
    }

    fn points(&self, _: &RunningChunk<'_>, _: u64, points: PointCloud) -> Result<Seen, Error> {
        let buffer = points.flags().iter().filter(|&f| f & BUFFERED != 0).count() as u64;
        let mut seen = Seen {
            core: points.len() as u64 - buffer,
            buffer,
            ..Seen::default()
        };
        if self.checks {
            let is_core = |at: usize| points.flags()[at] & BUFFERED == 0;
            for (sum, axis) in seen
                .stored
                .iter_mut()
                .zip([points.x(), points.y(), points.z()])
            {
                let core = axis.iter().enumerate().filter(|&(at, _)| is_core(at));
                *sum = core.map(|(_, &v)| i64::from(v)).sum();
            }
            let class = points.schema().find("Classification");
            if let Some(AttributeId::Column(column)) = class
                && let Values::U8(class) = points.columns()[column].values()
            {
                let ground = |&(at, &class): &(usize, &u8)| class == 2 && is_core(at);
                seen.ground = class.iter().enumerate().filter(ground).count() as u64;
            }
            for (at, hash) in (1..).zip(hashes(&points)) {
                seen.plain = seen.plain.wrapping_add(hash);
                seen.sum = seen.sum.wrapping_add(hash.wrapping_mul(at));
            }
        }
        Ok(seen)
    }

    fn take(&self, _: &RunningChunk<'_>, state: &mut Seen, part: Seen) -> Result<(), Error> {
        *state = state.then(part);
        Ok(())
    }

    fn end(&self, _: &RunningChunk<'_>, state: Seen) -> Result<Seen, Error> {
        Ok(state)
    }
}

/// The seconds that the CPUs worked for the process; 0 when the system does not
/// tell it as Linux does, in hundredths.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(") ").map_or("", |(_, after)| after);
    let times = after.split(' ').skip(11).take(2);
    times.filter_map(|t| t.parse::<f64>().ok()).sum::<f64>() / 100.0
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut path, mut threads, mut budget, mut times) = (None, 8, 4096, 1);
    let (mut most, mut shared, mut checks) = (None, None, false);
    let (mut look, mut open, mut warm) = (None, None, None);
    for argument in std::env::args().skip(1) {
        match argument.split_once('=') {
            Some(("threads", n)) => threads = n.parse()?,
            Some(("budget", n)) => budget = n.parse::<u64>()?,
            Some(("times", n)) => times = n.parse()?,
            Some(("most", n)) => most = Some(n.parse()?),
            Some(("shared", n)) => shared = Some(n.parse::<u64>()?),
            Some(("look", share)) => look = Some(share.parse()?),
            Some(("sources", n)) => open = Some(n.parse()?),
            Some(("warm", small)) => warm = Some(small.to_owned()),
            Some(("check", answer)) => checks = answer == "yes",
            _ => path = Some(argument),
        }
    }
    let path = path.ok_or("the path of a pipeline is missing")?;
    let budget = budget << 20;
    let read = |path| -> Result<_, Box<dyn std::error::Error>> {
        Ok(pipeline::read(&std::fs::read(path)?)?.pipeline)
    };
    let pipeline = read(path)?;
    let warm = warm.map(read).transpose()?;
    let pool = Pool::separate(NonZeroUsize::new(threads).ok_or("no threads")?)?;
    let runs = warm.iter().map(|small| (small, false));
    for (pipeline, is_told) in runs.chain((0..times).map(|_| (&pipeline, true))) {
        let (start, worked) = (Instant::now(), cpu_seconds());
        let mut http = HttpSettings::default();
        http.scheduler = http.scheduler.with_budget(budget);
        let io = http.scheduler.reserved_bytes();
        let sources = ByteSources::new(http, Environment::default());
        let catalog = Catalog::build(&pipeline.catalog().files, &sources)?;
        let plan = ReadPlan::new(pipeline, &catalog, &sources, ReadSettings::default(), &[])?;
        let planned = start.elapsed();
        let mut settings = RunSettings::default().with_budget(budget);
        settings.shared_bytes = shared.map_or(settings.shared_bytes, |mib| mib << 20);
        settings.look_below = look.unwrap_or(settings.look_below);
        settings.window.sources = open.unwrap_or(settings.window.sources);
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
        let done = run(&plan, &runner, settings, &[], &Count { checks });
        let (taken, worked) = (start.elapsed(), cpu_seconds() - worked);
        if let Some(failure) = done.outcome.error {
            return Err(Box::new(failure.error));
        }
        if !is_told {
            continue;
        }
        done.outcome.warnings.into_iter().for_each(warn);
        let chunks = done.outcome.results.iter().flatten();
        let seen = chunks.fold(Seen::default(), |all, &next| all.then(next));
        let mode = format!("{:?}", plan.mode()).to_lowercase();
        println!(
            "{mode}, {} chunks, {threads} threads: {:.3} s, {:.3} of them planned; strays {:?}",
            plan.chunks().len(),
            taken.as_secs_f64(),
            planned.as_secs_f64(),
            done.strays,
        );
        if checks {
            let [x, y, z] = seen.stored;
            println!(
                "CHECK sum={:016x} stored={x},{y},{z} ground={}",
                seen.sum, seen.ground
            );
        }
        println!(
            "RESULT mode={mode} threads={threads} chunks={} wall_s={:.4} cpu_s={worked:.2} core={} \
             buffer={} units={} decoded={} looked={} peak_mib={} reserved_mib={} estimated_mib={} budget_mib={}",
            plan.chunks().len(),
            taken.as_secs_f64(),
            seen.core,
            seen.buffer,
            done.decoded.units,
            done.decoded.points,
            done.decoded.looked,
            done.outcome.peak_memory.unwrap_or(0) >> 20,
            reserved.iter().sum::<u64>() >> 20,
            done.outcome.peak_estimate >> 20,
            budget >> 20,
        );
    }
    Ok(())
}
