//! What the chunks give, joined in their order while the run goes on (EN-31).

use std::collections::HashSet;

use lasrust_core::Crs;

use super::chunk::{Counted, OfChunk, Slot, named, partly_named};
use super::contract::{Message, OfTrees, StageRun, name};
use super::dynamic::InRun;
use crate::output::OutputFiles;
use crate::pipeline::ConnectKey;
use crate::platform::Signal;
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::{Commit, Error, Piece, Pool};

/// The bytes that are counted for each chunk whose outputs wait for one before them,
/// beside what these say that they hold: a chunk that finds no room waits, as at any
/// ordered output.
const OF_CHUNK: usize = 2 << 10;

impl Piece for OfChunk {
    /// None: what stages give is no bytes, and waits in memory alone.
    fn take_bytes(&mut self) -> Vec<u8> {
        Vec::new()
    }

    fn put_bytes(&mut self, _: Vec<u8>) {}

    fn held(&self) -> usize {
        OF_CHUNK.saturating_add(self.held)
    }
}

/// The memory for what waits, whatever the number of chunks: a few of them may have
/// large outputs.
pub(crate) fn memory(budget: u64) -> u64 {
    budget / 16
}

/// The run, for all of its stages.
#[derive(Clone, Copy)]
pub(super) struct OfRun<'e> {
    pub(super) crs: Option<&'e Crs>,
    pub(super) interrupted: &'e (dyn Fn() -> Option<Signal> + Sync),
    pub(super) pool: &'e Pool,
    pub(super) files: &'e OutputFiles,
    pub(super) tell: &'e (dyn Fn(Message<'_>) + Sync),
    pub(super) numbers: &'e OfTrees,
    pub(super) spare: u64,
}

/// The sums of the stages.
pub(super) struct Joined<'e, 'c> {
    plan: &'e ReadPlan<'c>,
    run: OfRun<'e>,
    sums: Vec<Option<Box<dyn InRun + 'e>>>,
    /// What the chunk whose turn it is gave, until its end.
    held: Option<OfChunk>,
    /// What each stage did, in the chunks that did not fail.
    pub(super) counted: Vec<Counted>,
}

impl<'e, 'c> Joined<'e, 'c> {
    pub(super) fn new(plan: &'e ReadPlan<'c>, stages: &'e [Slot<'e>], run: OfRun<'e>) -> Self {
        let sums = stages.iter().map(|stage| Some(stage.as_ref()?.sum()));
        Self {
            plan,
            run,
            sums: sums.collect(),
            held: None,
            counted: vec![Counted::default(); stages.len()],
        }
    }

    fn of(&self, stage: usize) -> StageRun<'e> {
        let OfRun {
            crs,
            interrupted,
            pool,
            files,
            tell,
            numbers,
            spare,
        } = self.run;
        StageRun {
            pipeline: self.plan.pipeline(),
            stage,
            crs,
            interrupted,
            pool,
            files,
            tell,
            numbers,
            spare,
            raster: None,
        }
    }

    /// Puts the files of the chunks that an earlier run has done (EN-51) among those that
    /// a stage wrote in this one, in the order of the chunks.
    fn with_done(&self, stage: usize, files: &mut Vec<String>) {
        let done = self.plan.done_before();
        if done.is_empty() {
            return;
        }
        let new: HashSet<String> = files.drain(..).collect();
        for place in 0..self.plan.chunks().len() {
            let Some(file) = self.plan.outputs().of_chunk(stage, place) else {
                continue;
            };
            let is_there = match done.get(&place) {
                Some(stages) => stages.contains(&stage),
                None => new.contains(file.name()),
            };
            files.extend(is_there.then(|| file.name().to_owned()));
        }
    }

    /// Ends the stages after the last chunk, and gives their results. `check` says
    /// whether the run is to stop, until the first file of the run gets its name.
    pub(super) fn finish(
        &mut self,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Vec<StageResult>, Error> {
        let pipeline = self.plan.pipeline();
        for stage in 0..self.sums.len() {
            let of = self.of(stage);
            check()?;
            let (before, from_here) = self.sums.split_at_mut(stage);
            if let Some(Some(sum)) = from_here.first_mut() {
                let at_end = pipeline.stages()[stage].operation().links().at_end;
                let from = pipeline
                    .connection(stage, ConnectKey::Connect)
                    .filter(|_| at_end);
                let from = from.and_then(|from| before.get(from)?.as_ref());
                let run = StageRun {
                    raster: from.and_then(|from| from.raster()),
                    ..of
                };
                let finished = sum.finish(&run);
                finished.map_err(|error| named(error, || name(pipeline, stage)))?;
            }
        }
        // Whatever the stages have written goes to the disk, and only then is the run
        // asked for the last time: from here on its files get their names, all or none.
        let outputs = self.plan.outputs();
        self.run.files.sync(&check, &|error, output| {
            let mut stages = 0..self.sums.len();
            let of = stages.find(|&k| outputs.at_the_end(k).any(|(_, file)| file == output));
            match of {
                Some(stage) => named(error, || name(pipeline, stage)),
                None => error,
            }
        })?;
        let mut results = Vec::new();
        for stage in 0..self.sums.len() {
            let run = self.of(stage);
            if let Some(sum) = self.sums[stage].take() {
                let result = sum.result(&run).map(|mut result| {
                    if let Some(files) = result.as_mut().and_then(StageResult::files_mut) {
                        self.with_done(stage, files);
                    }
                    result
                });
                results.extend(result.map_err(|error| {
                    let error = named(error, || name(pipeline, stage));
                    let files = (0..self.sums.len()).flat_map(|k| outputs.at_the_end(k));
                    partly_named(error, self.run.files, files.map(|(_, file)| file))
                })?);
            }
        }
        Ok(results)
    }
}

impl Commit<OfChunk> for Joined<'_, '_> {
    fn piece(&mut self, _: usize, piece: OfChunk) -> Result<(), Error> {
        self.held = Some(piece);
        Ok(())
    }

    fn end_chunk(&mut self, place: usize, complete: bool) -> Result<(), Error> {
        let held = self.held.take().filter(|_| complete);
        if held.is_none() && complete {
            return Err(Error::Misused("a chunk ended without what its stages made"));
        }
        let chunk = self.plan.chunks().get(place);
        let chunk = chunk.ok_or(Error::Misused("a chunk that the plan does not have"))?;
        let until = self.plan.runs_to(&chunk).unwrap_or(usize::MAX);
        let mut outputs = Vec::new();
        if let Some(held) = held {
            for (sum, counted) in self.counted.iter_mut().zip(&held.counted) {
                sum.add(counted);
            }
            for warning in &held.warnings {
                (self.run.tell)(Message::Warning(warning));
            }
            // Before the stages, which may ask for numbers.
            for (stage, keys) in &held.owned {
                if let Some(numbers) = &self.run.numbers[*stage] {
                    let joined = numbers.join(chunk.index(), keys);
                    joined.map_err(|error| named(error, || self.of(*stage).name()))?;
                }
            }
            outputs = held.outputs;
        }
        let mut outputs = outputs.into_iter();
        for stage in 0..self.sums.len().min(until) {
            let run = self.of(stage);
            let output = outputs.next().flatten();
            if let Some(sum) = &mut self.sums[stage] {
                let joined = sum.join(&run, &chunk, output);
                joined.map_err(|error| named(error, || run.name()))?;
            }
        }
        Ok(())
    }
}
