//! What the stages say of a run before it starts, for `lasr plan` (EN-17), and how the
//! budget is divided, as the run divides it (EN-23).

use super::stages::{Making, Refused, made};
use super::{Needs, RunKind, Setup, join};
use crate::reads::ReadPlan;
use crate::run::{Beside, RunSettings};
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
    /// What the stages take for a chunk beside its points.
    pub beside: Beside,
}

impl Outlook {
    /// That of a run with this budget and so many threads. It makes the stages, reads
    /// the headers that they need, and creates nothing.
    ///
    /// # Errors
    ///
    /// What a stage refuses before a point is read (EN-10).
    pub fn new(plan: &ReadPlan<'_>, budget: u64, threads: usize) -> Result<Self, Refused> {
        let mut making = Making::to_look();
        let mut needs = Needs::default();
        for index in 0..plan.pipeline().stages().len() {
            if let Some(mut stage) = made(&Setup::new(plan, index), &mut making)? {
                stage.told(RunKind {
                    budget,
                    keep_going: false,
                });
                needs = needs.and(stage.needs(threads));
            }
        }
        Ok(Self {
            warnings: making.warnings,
            chunk_memory: memory(plan, budget, needs).1,
            beside: needs.beside(),
        })
    }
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
