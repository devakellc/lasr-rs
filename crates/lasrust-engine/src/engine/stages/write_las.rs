//! `write_las` (ST-9): the calls of the engine to [`crate::write_las`], which decides
//! and writes the files.

use std::sync::Arc;

use lasrust_core::PointCloud;
use lasrust_io::MAX_WARNINGS_PER_KIND;

use super::Refused;
use crate::engine::{Ending, Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputFiles, OutputPath};
use crate::plan;
use crate::reads::{ReadError, ReadPlan};
use crate::result::StageResult;
use crate::run;
use crate::runner::{Error, Ordered, OrderedSink, SPILL_BYTES, Spill, WAITING_MEMORY};
use crate::write_las::{
    ChunkWriter, CopcMemory, LasOutput, LasOutputs, LasPiece, MergedEnd, MergedLas, ReadyFile,
    WriteError, WriteWarning,
};

/// The files of all `write_las` stages of a run, decided when the first is made.
#[derive(Default)]
pub(super) struct Planned<'c>(Option<Arc<LasOutputs<'c>>>);

impl<'c> Planned<'c> {
    /// The files, and the warnings when they were decided now.
    fn get(
        &mut self,
        setup: &Setup<'_, 'c>,
        warnings: &mut Vec<String>,
    ) -> Result<Arc<LasOutputs<'c>>, Refused> {
        if let Some(outputs) = &self.0 {
            return Ok(Arc::clone(outputs));
        }
        let outputs = LasOutputs::new(setup.plan());
        // It can be of a later stage.
        let outputs = outputs.map_err(|error| match error {
            WriteError::Refused { stage, error } => Refused { stage, error },
            error => Refused {
                stage: setup.name(),
                error: Box::new(error),
            },
        })?;
        warnings.extend(outputs.warnings().iter().map(ToString::to_string));
        Ok(Arc::clone(self.0.insert(Arc::new(outputs))))
    }
}

/// The stage.
pub(super) struct WriteLas<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    /// Its place in the pipeline.
    index: usize,
    outputs: Arc<LasOutputs<'c>>,
    /// The file of the run and what writes it, once prepared.
    merged: Option<(MergedLas, OrderedSink<'static, LasPiece>)>,
    run: RunKind,
}

impl<'p, 'c> WriteLas<'p, 'c> {
    pub(super) fn new(
        setup: &Setup<'p, 'c>,
        planned: &mut Planned<'c>,
        warnings: &mut Vec<String>,
    ) -> Result<Self, Refused> {
        Ok(Self {
            plan: setup.plan(),
            index: setup.index(),
            outputs: planned.get(setup, warnings)?,
            merged: None,
            run: RunKind {
                budget: 0,
                keep_going: false,
            },
        })
    }

    fn to<'a>(&'a self, chunk: &StageChunk<'a>) -> LasOutput<'a, 'static> {
        match &self.merged {
            Some((merged, sink)) => LasOutput::Run(merged, sink),
            None => LasOutput::Chunk(chunk.files()),
        }
    }

    /// The writer of a chunk that has a point; `None` when it is to have no file
    /// (V35).
    fn writer(&self, chunk: &StageChunk<'_>) -> Result<Option<ChunkWriter<'c>>, Error> {
        let file = match self.outputs.merged(self.index) {
            Some(file) => Some(Arc::clone(file)),
            None => {
                let file = self.outputs.of_chunk(self.plan, self.index, chunk.plan());
                file.map_err(of_chunk)?
            }
        };
        let memory = CopcMemory::of(self.run.budget, false);
        Ok(file.map(|file| ChunkWriter::within(file, memory)))
    }
}

/// The error of the file of a chunk, which no refusal foresaw: a header that can no
/// longer be read.
fn of_chunk(error: WriteError) -> Error {
    match error {
        WriteError::Source(error) => run::error_of(ReadError::Source(error)),
        WriteError::Read(error) => run::error_of(error),
        error => Error::Stage(Box::new(error)),
    }
}

/// What a chunk wrote.
#[derive(Default)]
pub(super) struct Written {
    points: u64,
    /// The file of the chunk, until it has its name.
    file: Option<ReadyFile>,
    /// Its path from then on.
    path: Option<OutputPath>,
    warning: Option<WriteWarning>,
    /// That nodes of the file have too many points.
    crowded: Option<WriteWarning>,
}

/// What the run wrote.
#[derive(Default)]
pub(super) struct Sum {
    points: u64,
    /// The files that have their names, in the order of the chunks.
    files: Vec<String>,
    /// The file of the run, until it has its name.
    ready: Option<ReadyFile>,
    /// The spatial indexes that lay beside files of chunks.
    indexes: usize,
    /// The files of chunks with nodes of too many points.
    crowded: usize,
}

impl<'c> Execute for WriteLas<'_, 'c> {
    /// Nothing before the first point; then `None` for a chunk that is to have no
    /// file.
    type State = Option<Option<ChunkWriter<'c>>>;
    type Part = Arc<PointCloud>;
    type Output = Written;
    type Sum = Sum;

    fn told(&mut self, run: RunKind) {
        self.run = run;
    }

    fn needs(&self, threads: usize) -> Needs {
        let memory = self.outputs.memory(self.index, threads, self.run.budget);
        Needs {
            run: memory.run,
            chunk: memory.chunk,
            point: memory.point,
            at_most: memory.at_most,
        }
    }

    fn ending(&self, threads: usize, spare: u64) -> Ending {
        let budget = self.run.budget;
        self.outputs.ending(self.index, threads, budget, spare)
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let Some(file) = self.outputs.merged(self.index) else {
            return Ok(());
        };
        let spill = files.scratch(file.path());
        let spill = spill.map_err(|error| Error::Run(Box::new(error)))?;
        let RunKind { budget, keep_going } = self.run;
        let memory = CopcMemory::of(budget, true);
        let merged = MergedLas::create_within(file, files, memory, keep_going)?;
        let sink = OrderedSink::owning(
            Box::new(merged.clone()),
            WAITING_MEMORY,
            Some(Spill::new(spill, SPILL_BYTES)),
        );
        self.merged = Some((merged, sink));
        Ok(())
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        self.merged.as_ref().map(|(_, sink)| sink as _)
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<Self::State, Error> {
        Ok(None)
    }

    fn points(
        &self,
        _: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Arc<PointCloud>, Error> {
        Ok(Arc::clone(points))
    }

    fn take(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut Self::State,
        points: Arc<PointCloud>,
    ) -> Result<(), Error> {
        let writer = match state {
            Some(writer) => writer,
            None => state.insert(self.writer(chunk)?),
        };
        match writer {
            Some(writer) => writer.add(chunk.runner(), self.to(chunk), &points, chunk.tile_times()),
            None => Ok(()),
        }
    }

    fn end(&self, chunk: &StageChunk<'_>, state: Self::State) -> Result<Written, Error> {
        let Some(writer) = state.flatten() else {
            return Ok(Written::default());
        };
        let end = writer.end(chunk.runner(), self.to(chunk), chunk.tile_times())?;
        let warning = end.file.as_ref().and_then(ReadyFile::warning);
        warning.into_iter().for_each(|w| chunk.warn(w));
        Ok(Written {
            points: end.points,
            file: end.file,
            ..Written::default()
        })
    }

    fn commit(&self, _: &StageChunk<'_>, written: &mut Written) -> Result<(), Error> {
        if let Some(file) = written.file.take() {
            let path = file.path().clone();
            written.crowded = file.crowded();
            written.warning = file.commit()?;
            written.path = Some(path);
        }
        Ok(())
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut Sum,
        _: &plan::Chunk,
        written: Option<Written>,
    ) -> Result<(), Error> {
        let Some(written) = written else {
            // The file of the run learns of it from the sink.
            return Ok(());
        };
        sum.points += written.points;
        sum.files
            .extend(written.path.map(|path| path.name().to_owned()));
        if let Some(warning) = written.warning {
            sum.indexes += 1;
            if sum.indexes <= MAX_WARNINGS_PER_KIND {
                run.warn(warning);
            }
        }
        if let Some(warning) = written.crowded {
            sum.crowded += 1;
            if sum.crowded <= MAX_WARNINGS_PER_KIND {
                run.warn(warning);
            }
        }
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        if let Some((merged, _)) = &self.merged {
            match merged.finish(sum.points, run.pool(), &|| run.check())? {
                MergedEnd::Ready(file) => {
                    let told = file.warning().into_iter().chain(file.crowded());
                    told.for_each(|w| run.warn(w));
                    sum.ready = Some(file);
                }
                MergedEnd::NotWritten(warning) => run.warn(warning),
            }
        }
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, mut sum: Sum) -> Result<Option<StageResult>, Error> {
        if let Some(file) = sum.ready.take() {
            let name = file.path().name().to_owned();
            file.commit()?.into_iter().for_each(|w| run.warn(w));
            sum.files.push(name);
        }
        let more = sum.indexes.saturating_sub(MAX_WARNINGS_PER_KIND);
        if more > 0 {
            run.warn(WriteWarning::IndexesLeft { count: more });
        }
        let more = sum.crowded.saturating_sub(MAX_WARNINGS_PER_KIND);
        if more > 0 {
            run.warn(WriteWarning::CrowdedFiles { count: more });
        }
        Ok(Some(StageResult::WriteLas(sum.files)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source that can no longer be read is told as one, whether the file or the
    /// points of the chunk need it.
    #[test]
    fn an_error_of_a_source_is_no_error_of_the_stage() {
        let gone = || lasrust_io::Location::parse("").unwrap_err();
        assert!(matches!(of_chunk(gone().into()), Error::Io(_)));
        let read = WriteError::Read(ReadError::Source(gone()));
        assert!(matches!(of_chunk(read), Error::Io(_)));
    }
}
