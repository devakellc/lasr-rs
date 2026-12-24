//! Runs a pipeline: its stages over the chunks of a [`ReadPlan`], to their results
//! (6.4 to 6.9 of the specification).
//!
//! [`Engine::new`] makes the stages of a plan, and refuses what they cannot do.
//! [`Engine::run`] runs them. What a stage is to the engine is [`Execute`], whose
//! text is for the author of a stage; the stages themselves are in `stages`.

mod chunk;
mod contract;
mod dynamic;
mod join;
mod stages;

use std::fmt;
use std::time::Instant;

pub use contract::{Execute, Message, Needs, Points, Setup, StageChunk, StageRun};
pub use stages::Refused;

use crate::output::OutputFiles;
use crate::platform::Signal;
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::run::{RunSettings, run};
use crate::runner::{Error, Failure, Ordered, OrderedSink, Pool, Runner, chunk_memory};
use chunk::{Slot, Work};
use join::{Joined, OfRun};

/// The stages of a run, ready to go.
pub struct Engine<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    stages: Vec<Slot<'p>>,
}

impl fmt::Debug for Engine<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}

impl<'p, 'c> Engine<'p, 'c> {
    /// Makes the stages of a planned run. Nothing is created.
    ///
    /// # Errors
    ///
    /// What a stage refuses before a point is read (EN-10).
    pub fn new(plan: &'p ReadPlan<'c>) -> Result<Self, Refused> {
        let stages = (0..plan.pipeline().stages().len())
            .map(|index| stages::made(&Setup::new(plan, index)))
            .collect::<Result<_, _>>()?;
        Ok(Self { plan, stages })
    }

    /// Puts a stage of the caller in the place of the one at an index of the
    /// pipeline, whose description stays the one that the plan has.
    #[must_use]
    pub fn with_stage(mut self, index: usize, stage: impl Execute + 'p) -> Self {
        if let Some(slot) = self.stages.get_mut(index) {
            *slot = Some(Box::new(stage));
        }
        self
    }

    /// Runs the chunks, and gives the results of the stages in the order of the
    /// pipeline.
    ///
    /// The calling thread, none of the pool, waits until the run has ended.
    pub fn run(mut self, settings: &Settings<'_>) -> Ended {
        let plan = self.plan;
        let threads = settings.pool.threads().get();
        let mut needs = Needs::default();
        for stage in self.stages.iter().flatten() {
            let of = stage.needs(threads);
            needs.run = needs.run.saturating_add(of.run);
            needs.chunk = needs.chunk.saturating_add(of.chunk);
        }
        let mut reading = RunSettings::default().with_budget(settings.budget);
        reading.beside = needs.chunk;
        let mut sources = plan.catalog().sources().iter();
        let io = if sources.any(|source| source.location().is_remote()) {
            plan.sources().settings().scheduler.reserved_bytes()
        } else {
            0
        };
        let waiting = join::memory(plan.chunks().len(), settings.budget);
        let reserved = [needs.run, reading.reserved_bytes(plan), io, waiting];
        let mut runner = Runner::new(settings.pool, chunk_memory(settings.budget, &reserved));
        runner.keep_going = settings.keep_going;
        runner.seed = settings.seed;
        runner.interrupted = settings.interrupted;

        for (index, stage) in self.stages.iter_mut().enumerate() {
            let prepared = stage.as_mut().map(|stage| stage.prepare(settings.files));
            if let Some(Err(error)) = prepared {
                let name = || contract::name(plan.pipeline(), index);
                return Ended::before(chunk::named(error, name));
            }
        }
        let run_of = OfRun {
            crs: plan.catalog().crs(),
            pool: settings.pool,
            files: settings.files,
            tell: settings.tell,
        };
        let mut joined = Joined::new(plan, &self.stages, run_of);
        let outcome = {
            let sink = OrderedSink::new(&mut joined, waiting, None);
            let mut sinks: Vec<&dyn Ordered> = vec![&sink];
            sinks.extend(
                self.stages
                    .iter()
                    .flatten()
                    .filter_map(|stage| stage.sink()),
            );
            let work = Work {
                plan,
                stages: &self.stages,
                files: settings.files,
                joined: &sink,
                start: Instant::now(),
            };
            run(plan, &runner, reading, &sinks, &work)
        };
        let mut ended = Ended {
            results: Vec::new(),
            error: outcome.outcome.error,
            failed: outcome.outcome.failed,
        };
        if ended.error.is_none() {
            let check = || match (settings.interrupted)() {
                Some(signal) => Err(Error::Interrupted(signal)),
                None => Ok(()),
            };
            match joined.finish(check) {
                Ok(results) => ended.results = results,
                Err(error) => ended.error = Some(Failure { chunk: None, error }),
            }
        }
        ended
    }
}

/// How a run is run.
#[derive(Clone, Copy)]
pub struct Settings<'a> {
    /// The threads that compute.
    pub pool: &'a Pool,
    /// The memory budget (EN-22).
    pub budget: u64,
    /// Writes the files of the run.
    pub files: &'a OutputFiles,
    /// Whether the run goes on after a chunk that failed (EN-44).
    pub keep_going: bool,
    /// The seed of the run (EN-41).
    pub seed: u64,
    /// The signal that asks the run to stop, once there is one (EN-45).
    pub interrupted: &'a (dyn Fn() -> Option<Signal> + Sync),
    /// Prints what the run tells while it goes on.
    pub tell: &'a (dyn Fn(Message<'_>) + Sync),
}

/// How a run ended.
#[derive(Debug)]
pub struct Ended {
    /// What the stages return, in the order of the pipeline (EN-9); empty when an
    /// error ended the run.
    pub results: Vec<StageResult>,
    /// What ended the run early.
    pub error: Option<Failure>,
    /// The chunks that failed while the run went on, by their places.
    pub failed: Vec<(usize, Error)>,
}

impl Ended {
    fn before(error: Error) -> Self {
        Self {
            results: Vec::new(),
            error: Some(Failure { chunk: None, error }),
            failed: Vec::new(),
        }
    }
}
