//! `load_raster` (EN-33, ST-15).

use std::sync::Arc;

use lasrust_core::PointCloud;

use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::plan;
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::Error;

/// Reads for each chunk the cells that later stages need there.
pub(super) struct Load<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    stage: usize,
    is_taken: bool,
}

impl<'p, 'c> Load<'p, 'c> {
    pub(super) fn new(setup: &Setup<'p, 'c>) -> Self {
        Self {
            plan: setup.plan(),
            stage: setup.index(),
            is_taken: setup.is_taken(),
        }
    }
}

impl Execute for Load<'_, '_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        if !self.is_taken {
            return Ok(());
        }
        // Before the stage has points: the thread of the chunk may wait for a file.
        let going_on = || chunk.runner().check();
        let window = self.plan.read_raster(self.stage, chunk.plan(), going_on)?;
        chunk.give(window)
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}
