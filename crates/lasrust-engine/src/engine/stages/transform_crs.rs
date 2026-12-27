//! `transform_crs`: takes the points to another CRS (ST-42).

use std::sync::Arc;

use lasrust_algo::removal::compact;
use lasrust_algo::{Dropped, Reprojection, Step};
use lasrust_core::PointCloud;

use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::plan;
use crate::result::StageResult;
use crate::runner::Error;

/// The stage. Every point is moved, those of the buffer too, and stays with the chunk that
/// owned it, as behind a matrix (D251).
pub(super) struct TransformCrs(Arc<Reprojection>);

impl TransformCrs {
    /// `None` when the points have the CRS already.
    pub(super) fn new(setup: &Setup<'_, '_>) -> Option<Self> {
        match setup.plan().moves().by(setup.index())? {
            Step::Crs(crs) => Some(Self(Arc::clone(crs))),
            Step::Matrix(_) => None,
        }
    }
}

impl Execute for TransformCrs {
    type State = Dropped;
    type Part = Dropped;
    type Output = Dropped;
    type Sum = Dropped;

    fn begin(&self, _: &StageChunk<'_>) -> Result<Dropped, Error> {
        Ok(Dropped::default())
    }

    fn points(&self, _: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Dropped, Error> {
        let cloud = Arc::make_mut(points);
        let of_stage = |error: lasrust_core::Error| Error::Stage(Box::new(error));
        let dropped = self.0.apply(cloud).map_err(of_stage)?;
        compact(cloud).map_err(of_stage)?;
        Ok(dropped)
    }

    fn take(&self, _: &StageChunk<'_>, all: &mut Dropped, part: Dropped) -> Result<(), Error> {
        *all = all.and(part);
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, all: Dropped) -> Result<Dropped, Error> {
        Ok(all)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Dropped,
        _: &plan::Chunk,
        output: Option<Dropped>,
    ) -> Result<(), Error> {
        *sum = sum.and(output.unwrap_or_default());
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Dropped) -> Result<(), Error> {
        let name = run.name();
        let points = |count: u64| match count {
            1 => "1 point is".to_owned(),
            count => format!("{count} points are"),
        };
        if sum.outside > 0 {
            run.warn(format!(
                "{name}: {} deleted, outside the area of one of the two CRS",
                points(sum.outside)
            ));
        }
        if sum.too_far > 0 {
            run.warn(format!(
                "{name}: {} deleted, too far away for the 32-bit numbers of the coordinates",
                points(sum.too_far)
            ));
        }
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, _: Dropped) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}
