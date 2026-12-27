//! What the stages say of a run before it starts, for `lasrust plan` (EN-17), and how the
//! budget is divided, as the run divides it (EN-23).

use lasrust_io::Location;

use super::chunk::Slot;
use super::stages::{Making, Refused, made};
use super::{Ending, Needs, RunKind, Setup, contract, join};
use crate::listing::size;
use crate::reads::{ReadError, ReadPlan, Smaller, Squares};
use crate::run::{Beside, RunSettings, least_memory};
use crate::runner;

/// What the stages of a planned run say of it, without a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outlook {
    /// What they warn of ([`Engine::warnings`](super::Engine::warnings)), and each
    /// stage that this version does not run: [`Engine::new`](super::Engine::new)
    /// refuses it.
    pub warnings: Vec<String>,
    /// What is left of the budget for the chunks (EN-23), in bytes.
    pub chunk_memory: u64,
    /// What the stages take for the whole run, which is taken off the budget before the
    /// chunks: the raster of a run among it, in whole tiles.
    pub run_memory: u64,
    /// What the stages take for a chunk beside its points.
    pub beside: Beside,
    /// What the stages take when the last chunk has ended: the memory of the one that
    /// takes most, and all of their scratch files.
    pub ending: Ending,
}

impl Outlook {
    /// That of a run of this kind on so many threads. It makes the stages, reads
    /// the headers that they need, and creates nothing.
    ///
    /// # Errors
    ///
    /// What a stage refuses before a point is read (EN-10).
    pub fn new(plan: &ReadPlan<'_>, run: RunKind, threads: usize) -> Result<Self, Refused> {
        let mut making = Making::default();
        let mut needs = Needs::default();
        let mut stages = Vec::new();
        for index in 0..plan.pipeline().stages().len() {
            let mut stage = made(&Setup::of(plan, index), &mut making)?;
            if let Some(stage) = &mut stage {
                // Before it is asked, as in a run.
                stage.told(run);
                needs = needs.and(stage.needs(threads));
            }
            stages.push(stage);
        }
        let chunk_memory = memory(plan, run.budget, needs).1;
        let (ending, warnings) = ending(plan, &stages, threads, chunk_memory);
        making.warnings.extend(warnings);
        Ok(Self {
            warnings: making.warnings,
            chunk_memory,
            run_memory: needs.run,
            beside: needs.beside(),
            ending,
        })
    }
}

/// What there is for the cells of a chunk that reads no point, and whether each chunk of
/// the plan keeps to it, by what warns of one that does not (EN-25).
fn room(plan: &ReadPlan<'_>, run: RunKind, threads: usize) -> Result<(u64, bool), Refused> {
    let outlook = Outlook::new(plan, run, threads)?;
    let within = outlook.chunk_memory.saturating_sub(outlook.beside.of(0));
    let fits = plan.chunks().iter().all(|chunk| {
        let needed = least_memory(&plan.without_points(&chunk), plan.mode(), 0);
        needed.saturating_add(outlook.beside.of(0)) <= outlook.chunk_memory
    });
    Ok((within, fits))
}

/// A value of the option `chunk` with which no chunk of such a run is too large (D433).
pub(crate) fn smaller(plan: &ReadPlan<'_>, run: RunKind, threads: usize) -> Smaller {
    plan.chunk_that_fits(|plan| room(plan, run, threads).is_ok_and(|(_, fits)| fits))
}

/// Splits the chunks of a run that reads no point and has too large ones, each along the
/// lines of the largest `chunk` with which none is (D438), where the result does not depend
/// on the chunks. Else, and where no such size is found, the plan is as it was. `inputs` are
/// those of [`ReadPlan::new`].
///
/// # Errors
///
/// Those of [`ReadPlan::new`]. What a stage refuses is left to [`Outlook::new`].
pub fn split_to_fit<'c>(
    mut plan: ReadPlan<'c>,
    run: RunKind,
    threads: usize,
    inputs: &[Location],
) -> Result<ReadPlan<'c>, ReadError> {
    if !plan.can_have_squares() || !plan.has_cells() {
        return Ok(plan);
    }
    let Ok((mut within, false)) = room(&plan, run, threads) else {
        return Ok(plan);
    };
    for side in plan.sizes() {
        plan = plan.split_again(Some(Squares { side, within }), inputs)?;
        match room(&plan, run, threads) {
            Ok((_, true)) => return Ok(plan),
            // Never more than there is. Smaller chunks leave no less today: a run without
            // points keeps no strips of its raster files (D461).
            Ok((left, false)) => within = within.min(left),
            Err(_) => break,
        }
    }
    plan.split_again(None, inputs)
}

/// What the stages take when the last chunk has ended and leaves them so much, and a
/// warning for each that needs more.
pub(super) fn ending(
    plan: &ReadPlan<'_>,
    stages: &[Slot<'_>],
    threads: usize,
    spare: u64,
) -> (Ending, Vec<String>) {
    let mut all = Ending::default();
    let mut warnings = Vec::new();
    for (index, stage) in stages.iter().enumerate() {
        let Some(stage) = stage else { continue };
        let of = stage.ending(threads, spare);
        if of.memory > spare {
            warnings.push(format!(
                "{}: writing its file needs {} of memory once the chunks are done, and there \
                 are {}: it may exceed the budget",
                contract::name(plan.pipeline(), index),
                size(of.memory),
                size(spare)
            ));
        }
        all.memory = all.memory.max(of.memory);
        all.scratch = all.scratch.saturating_add(of.scratch);
    }
    (all, warnings)
}

/// How a run reads whose stages need so much, and the memory for its chunks: the
/// budget without what the I/O layer takes, what raster files keep unpacked, what waits at the outputs and for the
/// results of the stages, and the points that chunks share (EN-23, EN-31).
pub(super) fn memory(plan: &ReadPlan<'_>, budget: u64, needs: Needs) -> (RunSettings, u64) {
    let mut reading = RunSettings::default().with_budget(budget);
    reading.beside = needs.beside();
    let reserved = [
        needs.run,
        reading.reserved_bytes(plan),
        plan.io_memory(),
        plan.raster_stores(),
        join::memory(budget),
    ];
    (reading, runner::chunk_memory(budget, &reserved))
}
