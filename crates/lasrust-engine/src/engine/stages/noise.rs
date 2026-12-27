//! The stages that give a class to noise: `classify_with_sor` and `classify_with_ipf`
//! (FX-23, FX-24, ST-17).
//!
//! What they do to a point goes by its neighbours, those of the buffer included. The
//! points of the buffer are judged like those of the core, so that the stages after
//! find them as the chunk that owns them has them, as far as the buffer lets it see.

use std::sync::Arc;

use lasrust_algo::attributes::edit_attribute;
use lasrust_algo::index::{KdTree, Points as Neighbours};
use lasrust_algo::{Mask, ipf as few, sor as far};
use lasrust_core::PointCloud;
use lasrust_core::attribute::canonical;

use crate::engine::{Execute, Needs, Points, Setup, StageChunk, StageRun};
use crate::pipeline::Stage;
use crate::plan;
use crate::result::StageResult;
use crate::runner::Error;

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// Gives `class` to the points that `find` finds among those that the filter of the
/// stage matches, all without conditions. `find` gives none when the run stops.
fn classify(
    stage: &Stage,
    cloud: &mut PointCloud,
    class: u8,
    find: impl FnOnce(&Neighbours<'_, 3>) -> Result<Option<Mask>, Error>,
) -> Result<(), Error> {
    let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
    let matched = filter.map(|filter| filter.evaluate(cloud));
    let points = Neighbours::of(cloud, matched.as_ref()).map_err(failed)?;
    let noise = find(&points)?.ok_or(Error::Stopped)?;
    let attribute = canonical::CLASSIFICATION;
    edit_attribute(cloud, attribute.name(), f64::from(class), Some(&noise)).map_err(failed)
}

/// `classify_with_ipf`: the points with few others around.
pub(super) fn ipf<'p>(
    setup: &Setup<'p, '_>,
    radius: f64,
    n: usize,
    class: u8,
) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    Points(move |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let go_on = || !chunk.runner().is_stopped();
        classify(stage, cloud, class, |points| {
            few::isolated_while(points, radius, n, go_on).map_err(failed)
        })
    })
}

/// `classify_with_sor`: the points far from their neighbours.
pub(super) fn sor<'p>(
    setup: &Setup<'p, '_>,
    k: usize,
    m: f64,
    class: u8,
) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    // No chunk has more points than the run, when that is known.
    let points = setup.plan().catalog().point_count().unwrap_or(u64::MAX);
    let points = usize::try_from(points).unwrap_or(usize::MAX);
    Searching {
        buffer: KdTree::<3>::bytes_to_search(points, k.saturating_add(1)),
        points: Points(move |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
            let go_on = || !chunk.runner().is_stopped();
            classify(stage, cloud, class, |points| {
                Ok(far::outliers_while(points, k, m, go_on))
            })
        }),
    }
}

/// A stage that changes the points, in which each thread has a buffer: with a large `k`
/// it is large, whatever the number of points in a chunk.
struct Searching<E> {
    buffer: u64,
    points: E,
}

impl<E: Execute> Execute for Searching<E> {
    type State = E::State;
    type Part = E::Part;
    type Output = E::Output;
    type Sum = E::Sum;

    fn needs(&self, threads: usize) -> Needs {
        Needs {
            chunk: self.buffer.saturating_mul(threads as u64),
            ..Needs::default()
        }
    }

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<E::State, Error> {
        self.points.begin(chunk)
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<E::Part, Error> {
        self.points.points(chunk, points)
    }

    fn take(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut E::State,
        part: E::Part,
    ) -> Result<(), Error> {
        self.points.take(chunk, state, part)
    }

    fn end(&self, chunk: &StageChunk<'_>, state: E::State) -> Result<E::Output, Error> {
        self.points.end(chunk, state)
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut E::Sum,
        chunk: &plan::Chunk,
        output: Option<E::Output>,
    ) -> Result<(), Error> {
        self.points.join(run, sum, chunk, output)
    }

    fn result(&self, run: &StageRun<'_>, sum: E::Sum) -> Result<Option<StageResult>, Error> {
        self.points.result(run, sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_thread_has_a_buffer() {
        let nothing = |_: &StageChunk<'_>, _: &mut PointCloud| Ok(());
        let stage = Searching {
            buffer: 160,
            points: Points(nothing),
        };
        let needs = Needs {
            chunk: 480,
            ..Needs::default()
        };
        assert_eq!(stage.needs(3), needs);
    }
}
