//! Runs a pipeline: its stages over the chunks of a [`ReadPlan`], to their results
//! (6.4 to 6.10 of the specification).
//!
//! [`Engine::new`] makes the stages of a plan, and refuses what they cannot do.
//! [`Engine::run`] runs them, with everything around them: the files of the run, its
//! progress and its logs, chunks that fail, warnings, the result and the report. What
//! a stage is to the engine is [`Execute`], whose text is for the author of a stage;
//! the stages themselves are in `stages`.

mod chunk;
mod contract;
mod dynamic;
mod ended;
mod indexing;
mod join;
pub(crate) mod outlook;
mod stages;
mod telling;

use std::collections::HashSet;
use std::fmt;
use std::io::Write;
use std::time::Instant;

pub use contract::{
    Connectable, Connection, Ending, Execute, Message, Needs, Points, RunKind, Setup, StageChunk,
    StageRun,
};
pub use ended::{Ended, FailedChunk};
pub use outlook::{Outlook, split_to_fit};
pub(crate) use stages::Callback;
pub use stages::{Found, Heights, Lookup, Own, Refused, Triangulation};

use crate::checkpoint::Checkpoint;
use crate::output::{OutputError, OutputFiles, OutputPath};
use crate::pipeline::ProductKind;
use crate::platform::Signal;
use crate::prepare::beside_others;
use crate::progress::Step;
use crate::reads::{ReadPlan, Smaller};
use crate::run::run;
use crate::runner::{
    Error, Failure, Ordered, OrderedSink, Pool, Runner, SmallerChunks, Warning, caught, note_places,
};
use crate::trees::{Numbers, Owners};
use chunk::{Slot, Work};
use ended::{Closing, LateWarnings};
use join::{Joined, OfRun};
use telling::Telling;

/// The stages of a run, ready to go.
pub struct Engine<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    stages: Vec<Slot<'p>>,
    warnings: Vec<String>,
}

impl fmt::Debug for Engine<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}

/// How a run is run.
#[non_exhaustive]
pub struct Settings<'a> {
    /// The threads that compute.
    pub pool: &'a Pool,
    /// The memory budget (EN-22), that of the settings of the sources too.
    pub budget: u64,
    /// What the other runs in the process were given, when that made the budget less
    /// (D432).
    pub given: u64,
    /// Writes the files of the run, and is ended with it.
    pub files: &'a OutputFiles,
    /// Whether the run goes on after a chunk that failed (EN-44).
    pub keep_going: bool,
    /// The seed of the run (EN-41).
    pub seed: u64,
    /// The signal that asks the run to stop, once there is one (EN-45).
    pub interrupted: &'a (dyn Fn() -> Option<Signal> + Sync),
    /// Whether the program that has the run stopped it, and no signal did: `interrupted`
    /// gives one then too, and the report names none (D443).
    pub is_stopped: &'a (dyn Fn() -> bool + Sync),
    /// Prints what the run tells while it goes on, and at its end what it found by
    /// then, one message at a time. A progress line is out of the way meanwhile.
    pub tell: &'a (dyn Fn(Message<'_>) + Sync),
    /// Where the progress is shown: standard error, and whether it is a terminal;
    /// `None` shows none (`--no-progress`).
    pub screen: Option<(Box<dyn Write + Send>, bool)>,
    /// Is told of the progress, for a caller that shows it in another way: each time that
    /// `screen` would be, and at the end.
    pub progress: Option<&'a (dyn Fn(&Step) + Sync)>,
    /// `progress_file` (EN-48), as the plan's claims give it, like the others.
    pub progress_file: Option<&'a OutputPath>,
    /// `log_file`.
    pub log_file: Option<&'a OutputPath>,
    /// `profile_file`.
    pub profile_file: Option<&'a OutputPath>,
    /// `--result`: the file that takes the result (EN-9).
    pub result_file: Option<&'a OutputPath>,
    /// `--report`: the file that takes the report (EN-49).
    pub report_file: Option<&'a OutputPath>,
    /// Where the chunks that are done are noted (EN-51): that of the plan, which has the
    /// chunks that it knows as done.
    pub checkpoint: Option<&'a Checkpoint>,
    /// What the user was warned of before the run, for the report: of the pipeline,
    /// the settings, the catalog ([`Catalog::warnings`](lasrust_io::Catalog::warnings))
    /// the plan ([`ReadPlan::warnings`]) and the stages ([`Engine::warnings`]). The
    /// engine tells only what comes after.
    pub warnings: Vec<String>,
}

impl<'a> Settings<'a> {
    /// A run that stops at the first error, that nobody interrupts, and that tells
    /// nothing.
    pub fn new(pool: &'a Pool, budget: u64, files: &'a OutputFiles) -> Self {
        Self {
            pool,
            budget,
            given: 0,
            files,
            keep_going: false,
            seed: 0,
            interrupted: &|| None,
            is_stopped: &|| false,
            tell: &|_| {},
            screen: None,
            progress: None,
            progress_file: None,
            log_file: None,
            profile_file: None,
            result_file: None,
            report_file: None,
            checkpoint: None,
            warnings: Vec::new(),
        }
    }
}

impl fmt::Debug for Settings<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("pool", &self.pool)
            .field("budget", &self.budget)
            .field("keep_going", &self.keep_going)
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

/// An error of an output of the run.
fn of_output(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

impl<'p, 'c> Engine<'p, 'c> {
    /// Makes the stages of a planned run. Nothing is created.
    ///
    /// # Errors
    ///
    /// What a stage refuses before a point is read (EN-10).
    pub fn new(plan: &'p ReadPlan<'c>) -> Result<Self, Refused> {
        Self::with(plan, |_| None)
    }

    /// As [`new`](Self::new), with stages of the caller in the places for which `own`
    /// gives one. Their descriptions stay those that the plan has.
    ///
    /// # Errors
    ///
    /// Those of [`new`](Self::new), of the other stages.
    pub fn with(
        plan: &'p ReadPlan<'c>,
        mut own: impl FnMut(&Setup<'p, 'c>) -> Option<Own<'p>>,
    ) -> Result<Self, Refused> {
        let mut making = stages::Making::default();
        let of = |index| {
            let setup = Setup::of(plan, index);
            match own(&setup) {
                Some(own) => Ok(own.into_slot()),
                None => stages::made(&setup, &mut making),
            }
        };
        let stages = (0..plan.pipeline().stages().len()).map(of);
        Ok(Self {
            stages: stages.collect::<Result<_, _>>()?,
            warnings: making.warnings,
            plan,
        })
    }

    /// What the stages warn of before the run, such as what the files that they will
    /// write cannot hold: for the caller to tell, as those of the plan, and to give
    /// to [`Settings::warnings`].
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Runs the chunks, ends every file of the run, and gives the results of the
    /// stages in the order of the pipeline. The result and the report are written
    /// here when they have a file, before the progress says 100 (D207).
    ///
    /// The calling thread, none of the pool, waits until the run has ended.
    pub fn run(mut self, mut settings: Settings<'p>) -> Ended {
        let (plan, start) = (self.plan, Instant::now());
        let late = LateWarnings::before(plan);
        let telling = Telling::start(plan, &mut settings, start);
        let telling = match telling {
            Ok(telling) => telling,
            Err(error) => return Ended::before(plan, &settings, start, of_output(error)),
        };
        let mut closing = Closing::new(plan, &telling, &settings, late);
        let error = self.chunks(&settings, &telling, &mut closing);
        closing.end(error)
    }

    /// Everything up to the results of the stages. Gives the error that ended the run.
    fn chunks(
        &mut self,
        settings: &Settings<'p>,
        telling: &Telling<'_, 'c>,
        closing: &mut Closing<'_, 'c>,
    ) -> Option<Failure> {
        let plan = self.plan;
        // Where a panic was, also of a call outside of the chunks.
        let _places = note_places();
        let of_run = |error| Failure { chunk: None, error };
        // Before anything is read (EN-10).
        let mut dirs = HashSet::new();
        let indexes = plan.outputs().indexes();
        let of_indexes = (indexes.iter()).flat_map(|all| all.files.iter().map(|file| &file.output));
        for output in plan.outputs().iter().chain(of_indexes) {
            if dirs.insert(output.target().parent())
                && let Err(error) = settings.files.probe(output)
            {
                return Some(of_run(of_output(error)));
            }
        }
        if let Some(checkpoint) = settings.checkpoint
            && let Err(error) = checkpoint.begin()
        {
            return Some(of_run(of_output(error)));
        }
        let threads = settings.pool.threads().get();
        let mut needs = Needs::default();
        for (index, stage) in self.stages.iter_mut().enumerate() {
            let Some(stage) = stage else { continue };
            let prepared = caught(|| {
                stage.told(RunKind {
                    budget: settings.budget,
                    keep_going: settings.keep_going,
                });
                let of = stage.needs(threads);
                stage.prepare(settings.files)?;
                let links = plan.pipeline().stages()[index].operation().links();
                let product = stage.product();
                let kind = product.map(|product| product.kind());
                if links.of_run && plan.pipeline().is_taken(index) && kind != links.makes {
                    return Err(Error::Misused("a stage does not make its product"));
                }
                let held = product.map_or(0, |product| product.held() as u64);
                let run = of.run.max(held);
                Ok(Needs { run, ..of })
            });
            let of = match prepared.flatten() {
                Ok(of) => of,
                Err(error) => {
                    let error = chunk::named(error, || contract::name(plan.pipeline(), index));
                    return Some(of_run(error));
                }
            };
            needs = needs.and(of);
        }
        let (mut reading, for_chunks) = outlook::memory(plan, settings.budget, needs);
        reading.gathers = settings.keep_going;
        let (_, warnings) = outlook::ending(plan, &self.stages, threads, for_chunks);
        warnings.into_iter().for_each(|text| telling.of_run(text));
        let waiting = join::memory(settings.budget);
        // Whatever is read is read with them.
        if let Some(indexes) = indexes
            && let Err(error) = indexing::make(plan, indexes, settings, for_chunks)
        {
            let error = chunk::named(error, || contract::name(plan.pipeline(), indexes.stage));
            return Some(of_run(error));
        }
        let mut runner = Runner::new(settings.pool, for_chunks);
        runner.keep_going = settings.keep_going;
        runner.seed = settings.seed;
        runner.interrupted = settings.interrupted;
        let run_kind = RunKind {
            budget: settings.budget,
            keep_going: settings.keep_going,
        };
        let others = beside_others(settings.given);
        let warn = |warning: Warning| {
            // Where no point is read the plan knows which chunks are small enough (D433).
            let such = match &warning {
                Warning::ChunkTooLarge {
                    smaller: SmallerChunks::ByChunk,
                    ..
                } => outlook::smaller(plan, run_kind, threads),
                _ => Smaller::Unknown,
            };
            let is_large = matches!(warning, Warning::ChunkTooLarge { .. });
            let others = if is_large { &*others } else { "" };
            telling.of_run(format!("{warning}{such}{others}"));
        };
        runner.warn = &warn;
        let ended = |place, result: Result<(), &Error>| telling.ended(place, result);
        runner.ended = &ended;

        let tell = |message: Message<'_>| telling.message(message);
        let mut numbers: Vec<Option<Numbers>> = self.stages.iter().map(|_| None).collect();
        let owners = Owners::of(plan);
        for (index, stage) in self.stages.iter().enumerate() {
            let Some(key) = stage.as_ref().and_then(|stage| stage.numbers()) else {
                continue;
            };
            let from = contract::connection(plan.pipeline(), index, key);
            match from.filter(|from| from.kind == ProductKind::Trees) {
                Some(from) => {
                    numbers[from.stage] = Some(Numbers::new(owners));
                }
                None => {
                    let error = Error::Misused("a stage asks for the numbers of no trees");
                    let error = chunk::named(error, || contract::name(plan.pipeline(), index));
                    return Some(of_run(error));
                }
            }
        }
        let held = || {
            let all = numbers.iter().flatten();
            let grown = self.stages.iter().flatten().map(|stage| stage.grown());
            (all.map(Numbers::held).chain(grown)).fold(0, u64::saturating_add)
        };
        runner.beside = &held;
        let run_of = OfRun {
            numbers: &numbers,
            crs: plan.catalog().crs(),
            interrupted: settings.interrupted,
            pool: settings.pool,
            files: settings.files,
            tell: &tell,
            spare: for_chunks,
        };
        let mut of_stages = Vec::new();
        for (index, stage) in self.stages.iter().enumerate() {
            let Some(stage) = stage else { continue };
            match caught(|| stage.sink()) {
                Ok(sink) => of_stages.extend(sink),
                Err(error) => {
                    let error = chunk::named(error, || contract::name(plan.pipeline(), index));
                    return Some(of_run(error));
                }
            }
        }
        let mut products = Vec::with_capacity(self.stages.len());
        for stage in &self.stages {
            // It was asked before, and did not panic.
            products.push(stage.as_ref().and_then(|stage| stage.product()));
        }
        let mut joined = Joined::new(plan, &self.stages, run_of);
        let mut outcome = {
            let sink = OrderedSink::new(&mut joined, waiting, None);
            let mut sinks: Vec<&dyn Ordered> = vec![&sink];
            sinks.append(&mut of_stages);
            let work = Work {
                plan,
                stages: &self.stages,
                files: settings.files,
                interrupted: settings.interrupted,
                of_run: &products,
                numbers: &numbers,
                joined: &sink,
                sinks: &sinks,
                ended: std::sync::Mutex::default(),
                telling,
                checkpoint: settings.checkpoint,
            };
            run(plan, &runner, reading, &sinks, &work)
        };
        let mut error = outcome.outcome.error.take();
        if error.is_none() {
            let check = || match (settings.interrupted)() {
                Some(signal) => Err(Error::Interrupted(signal)),
                None => Ok(()),
            };
            let mut finish = || caught(|| joined.finish(check)).flatten();
            // The program `lasrust`, whose pool is that of the process, has one run and no
            // thread for this.
            let finished = match settings.pool.is_own() {
                true => closing.peak.during(finish),
                false => finish(),
            };
            // The file of a VRT whose chunk failed went with the chunk.
            let failed: HashSet<usize> = (outcome.outcome.failed.iter())
                .map(|(place, _)| *place)
                .collect();
            let mut files = (0..self.stages.len())
                .flat_map(|k| plan.outputs().at_the_end(k))
                .filter(|(place, _)| place.is_none_or(|place| !failed.contains(&place)));
            let is_forgotten = files.any(|(_, file)| settings.files.is_unnamed(file));
            let finished = finished.and_then(|results| match is_forgotten {
                true => Err(Error::Misused(
                    "a stage neither commits nor discards its file of the run",
                )),
                false => Ok(results),
            });
            match finished {
                Ok(results) => closing.results = results,
                Err(failed) => error = Some(of_run(failed)),
            }
        }
        closing.ran(outcome, &joined.counted);
        error
    }
}
