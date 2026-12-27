//! `summarise` (ST-3).

use std::sync::Arc;

use lasrust_algo::{Counts, Motion, Sample};
use lasrust_core::PointCloud;

use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::plan;
use crate::result::StageResult;
use crate::runner::Error;
use crate::summarise::{ChunkSummary, Summarise, Total};

/// The stage.
pub(super) struct Summary<'p> {
    stage: Summarise<'p>,
    /// Whether it has metrics, for which a chunk comes at once.
    has_metrics: bool,
    /// What a matrix or another CRS made of the places, and of the areas (D324).
    moved: Option<Motion>,
}

impl<'p> Summary<'p> {
    /// `None` for a stage that is none.
    pub(super) fn new<'c: 'p>(setup: &Setup<'p, 'c>) -> Option<Self> {
        let stage = Summarise::of(setup.stage())?;
        Some(Self {
            has_metrics: stage.has_metrics(),
            stage,
            moved: setup.moved().cloned(),
        })
    }

    /// The area of a chunk where the stage is.
    fn area(&self, chunk: &plan::Chunk) -> f64 {
        let (Some(moved), Some(b)) = (&self.moved, chunk.core().bounds()) else {
            return chunk.area();
        };
        let middle = [
            f64::midpoint(b.xmin(), b.xmax()),
            f64::midpoint(b.ymin(), b.ymax()),
        ];
        moved.area(middle) * chunk.area()
    }
}

/// What the points of a chunk or of a batch give.
pub(super) enum Part {
    Counts(Counts),
    Whole(ChunkSummary),
}

impl Execute for Summary<'_> {
    /// Of the whole chunk with metrics, or the counts so far.
    type State = Part;
    type Part = Part;
    type Output = ChunkSummary;
    type Sum = Total;

    fn begin(&self, _: &StageChunk<'_>) -> Result<Part, Error> {
        Ok(Part::Counts(Counts::default()))
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Part, Error> {
        Ok(if self.has_metrics {
            let area = self.area(chunk.plan());
            Part::Whole(self.stage.chunk(points, area, &mut Sample::new()))
        } else {
            Part::Counts(self.stage.batch(points))
        })
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut Part, part: Part) -> Result<(), Error> {
        match (state, part) {
            (Part::Counts(sum), Part::Counts(counts)) => sum.add(&counts),
            (state, whole) => *state = whole,
        }
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, state: Part) -> Result<ChunkSummary, Error> {
        Ok(match state {
            Part::Whole(summary) => summary,
            // Also without a point (EN-46).
            Part::Counts(counts) => self.stage.counted(counts, self.area(chunk.plan())),
        })
    }

    /// A histogram has an entry for each bin with points: many with a small width.
    fn held(&self, output: &ChunkSummary) -> usize {
        output.held().saturating_sub(1 << 10)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Total,
        chunk: &plan::Chunk,
        output: Option<ChunkSummary>,
    ) -> Result<(), Error> {
        // A chunk that failed has its area and its row (D192).
        let none = || self.stage.counted(Counts::default(), self.area(chunk));
        sum.add(output.unwrap_or_else(none));
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, sum: Total) -> Result<Option<StageResult>, Error> {
        let summary = self.stage.total(sum, run.crs()?.as_ref());
        Ok(Some(StageResult::Summary(summary)))
    }
}
