//! The stages of a pipeline side by side, whatever their types: [`Execute`] without
//! its associated types.

use std::any::Any;
use std::sync::Arc;

use lasrust_core::{PointCloud, ReadTiles};

use super::contract::{Connectable, Ending, Execute, Needs, RunKind, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::pipeline::ConnectKey;
use crate::plan;
use crate::result::StageResult;
use crate::runner::{Error, Ordered};

/// A part or an output of a stage, which gets back what it gave.
pub(super) type Made = Box<dyn Any + Send>;

/// An [`Execute`].
pub(super) trait AnyStage: Sync {
    fn told(&mut self, run: RunKind);
    fn needs(&self, threads: usize) -> Needs;
    fn ending(&self, threads: usize, spare: u64) -> Ending;
    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error>;
    fn product(&self) -> Option<&dyn Connectable>;
    fn sink(&self) -> Option<&dyn Ordered>;
    fn grown(&self) -> u64;
    fn numbers(&self) -> Option<ConnectKey>;
    fn begin<'e>(&'e self, chunk: &StageChunk<'_>) -> Result<Box<dyn InChunk + 'e>, Error>;
    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Made, Error>;
    /// Its sum, before the first chunk.
    fn sum<'e>(&'e self) -> Box<dyn InRun + 'e>;
}

/// A stage in a chunk: the calls after [`Execute::begin`], in their order.
pub(super) trait InChunk {
    fn take(&mut self, chunk: &StageChunk<'_>, part: Made) -> Result<(), Error>;
    fn end(&mut self, chunk: &StageChunk<'_>) -> Result<(), Error>;
    fn commit(&mut self, chunk: &StageChunk<'_>) -> Result<(), Error>;
    fn merge(&mut self, chunk: &StageChunk<'_>) -> Result<(), Error>;
    /// Its output, and what that [holds](Execute::held).
    fn output(self: Box<Self>) -> Result<(Made, usize), Error>;
}

/// The sum of a stage.
pub(super) trait InRun: Send {
    fn join(
        &mut self,
        run: &StageRun<'_>,
        chunk: &plan::Chunk,
        output: Option<Made>,
    ) -> Result<(), Error>;
    fn finish(&mut self, run: &StageRun<'_>) -> Result<(), Error>;
    fn raster(&self) -> Option<&dyn ReadTiles>;
    fn result(self: Box<Self>, run: &StageRun<'_>) -> Result<Option<StageResult>, Error>;
}

const OF_ANOTHER: Error = Error::Misused("a stage gets what another made");
const OUT_OF_TURN: Error = Error::Misused("the calls of a stage come out of their order");

impl<S: Execute> AnyStage for S {
    fn told(&mut self, run: RunKind) {
        Execute::told(self, run);
    }

    fn needs(&self, threads: usize) -> Needs {
        Execute::needs(self, threads)
    }

    fn ending(&self, threads: usize, spare: u64) -> Ending {
        Execute::ending(self, threads, spare)
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        Execute::prepare(self, files)
    }

    fn product(&self) -> Option<&dyn Connectable> {
        Execute::product(self)
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        Execute::sink(self)
    }

    fn grown(&self) -> u64 {
        Execute::grown(self)
    }

    fn numbers(&self) -> Option<ConnectKey> {
        Execute::numbers(self)
    }

    fn begin<'e>(&'e self, chunk: &StageChunk<'_>) -> Result<Box<dyn InChunk + 'e>, Error> {
        Ok(Box::new(OfChunk {
            stage: self,
            state: Some(Execute::begin(self, chunk)?),
            output: None,
        }))
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Made, Error> {
        Ok(Box::new(Execute::points(self, chunk, points)?))
    }

    fn sum<'e>(&'e self) -> Box<dyn InRun + 'e> {
        Box::new(OfRun {
            stage: self,
            sum: S::Sum::default(),
        })
    }
}

struct OfChunk<'e, S: Execute> {
    stage: &'e S,
    /// Until the end.
    state: Option<S::State>,
    /// From then on.
    output: Option<S::Output>,
}

impl<S: Execute> InChunk for OfChunk<'_, S> {
    fn take(&mut self, chunk: &StageChunk<'_>, part: Made) -> Result<(), Error> {
        let part = part.downcast::<S::Part>().map_err(|_| OF_ANOTHER)?;
        let state = self.state.as_mut().ok_or(OUT_OF_TURN)?;
        self.stage.take(chunk, state, *part)
    }

    fn end(&mut self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        let state = self.state.take().ok_or(OUT_OF_TURN)?;
        self.output = Some(self.stage.end(chunk, state)?);
        Ok(())
    }

    fn commit(&mut self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        let output = self.output.as_mut().ok_or(OUT_OF_TURN)?;
        self.stage.commit(chunk, output)
    }

    fn merge(&mut self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        let output = self.output.as_mut().ok_or(OUT_OF_TURN)?;
        self.stage.merge(chunk, output)
    }

    fn output(self: Box<Self>) -> Result<(Made, usize), Error> {
        let output = self.output.ok_or(OUT_OF_TURN)?;
        let held = self.stage.held(&output);
        Ok((Box::new(output), held))
    }
}

struct OfRun<'e, S: Execute> {
    stage: &'e S,
    sum: S::Sum,
}

impl<S: Execute> InRun for OfRun<'_, S> {
    fn join(
        &mut self,
        run: &StageRun<'_>,
        chunk: &plan::Chunk,
        output: Option<Made>,
    ) -> Result<(), Error> {
        let output = output.map(|output| output.downcast::<S::Output>());
        let output = output.transpose().map_err(|_| OF_ANOTHER)?;
        let output = output.map(|output| *output);
        self.stage.join(run, &mut self.sum, chunk, output)
    }

    fn finish(&mut self, run: &StageRun<'_>) -> Result<(), Error> {
        self.stage.finish(run, &mut self.sum)
    }

    fn raster(&self) -> Option<&dyn ReadTiles> {
        self.stage.raster(&self.sum)
    }

    fn result(self: Box<Self>, run: &StageRun<'_>) -> Result<Option<StageResult>, Error> {
        self.stage.result(run, self.sum)
    }
}
