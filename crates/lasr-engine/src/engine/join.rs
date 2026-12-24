//! What the chunks give, joined in their order while the run goes on (EN-31).

use lasr_core::Crs;

use super::chunk::{Counted, OfChunk, Slot, named};
use super::contract::{Message, StageRun, name};
use super::dynamic::InRun;
use crate::output::OutputFiles;
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::{Commit, Error, Piece, Pool};

/// The most chunks whose outputs wait for one before them, and the bytes that are
/// counted for each beside what its outputs say that they hold: a chunk that finds no
/// room waits, as at any ordered output.
const WAITING_CHUNKS: u64 = 1 << 14;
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

/// The memory for what waits, in a run of so many chunks with this budget.
pub(super) fn memory(chunks: usize, budget: u64) -> u64 {
    let chunks = WAITING_CHUNKS.min(chunks as u64);
    (chunks * 2 * OF_CHUNK as u64).min(budget / 16)
}

/// The run, for all of its stages.
#[derive(Clone, Copy)]
pub(super) struct OfRun<'e> {
    pub(super) crs: Option<&'e Crs>,
    pub(super) pool: &'e Pool,
    pub(super) files: &'e OutputFiles,
    pub(super) tell: &'e (dyn Fn(Message<'_>) + Sync),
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
            pool,
            files,
            tell,
        } = self.run;
        StageRun {
            pipeline: self.plan.pipeline(),
            stage,
            crs,
            pool,
            files,
            tell,
        }
    }

    /// Ends the stages after the last chunk, and gives their results. `check` says
    /// whether the run is to stop, before each file of the run gets its name.
    pub(super) fn finish(
        &mut self,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Vec<StageResult>, Error> {
        let pipeline = self.plan.pipeline();
        for stage in 0..self.sums.len() {
            let run = self.of(stage);
            check()?;
            if let Some(sum) = &mut self.sums[stage] {
                let finished = sum.finish(&run);
                finished.map_err(|error| named(error, || name(pipeline, stage)))?;
            }
        }
        let mut results = Vec::new();
        for stage in 0..self.sums.len() {
            let run = self.of(stage);
            check()?;
            if let Some(sum) = self.sums[stage].take() {
                let result = sum.result(&run);
                results.extend(result.map_err(|error| named(error, || name(pipeline, stage)))?);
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
        let until = self.plan.stopped_at(&chunk).unwrap_or(usize::MAX);
        let mut outputs = Vec::new();
        if let Some(held) = held {
            for (sum, counted) in self.counted.iter_mut().zip(&held.counted) {
                sum.add(counted);
            }
            for warning in &held.warnings {
                (self.run.tell)(Message::Warning(warning));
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
