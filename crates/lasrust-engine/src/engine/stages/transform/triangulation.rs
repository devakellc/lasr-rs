//! The values of a triangulation of the chunk.

use std::ops::Range;

use lasrust_algo::lookup::Found;
use lasrust_core::PointCloud;

use super::{Source, Values};
use crate::engine::{Heights, StageChunk, Triangulation};
use crate::pipeline::ConnectKey;
use crate::runner::Error;

/// A triangulation of the chunk.
pub(super) struct OfTriangulation;

impl Source for OfTriangulation {
    fn of_chunk<'c>(
        &self,
        chunk: &StageChunk<'c>,
        _: &PointCloud,
    ) -> Result<Box<dyn Values + 'c>, Error> {
        let of: &Triangulation = chunk.connected(ConnectKey::Connect)?;
        let runner = chunk.runner();
        let heights = Heights::new(of, &|| runner.is_stopped());
        let heights = heights.map_err(|error| Error::Stage(Box::new(error)))?;
        let heights = heights.ok_or(Error::Stopped)?;
        Ok(Box::new(OfChunk { of, heights }))
    }

    fn gaps(&self) -> &'static str {
        "the points"
    }

    fn why_not_sure(&self) -> String {
        "points that their chunks did not read could change it".into()
    }

    fn nothing(&self) -> &'static str {
        "no point to triangulate"
    }
}

/// That of one chunk.
struct OfChunk<'t> {
    of: &'t Triangulation,
    heights: Heights<'t>,
}

impl Values for OfChunk<'_> {
    fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    fn find(
        &self,
        cloud: &PointCloud,
        points: Range<usize>,
        found: &mut [Found],
    ) -> Result<(), Error> {
        let [x, y, _] = cloud.schema().coordinates();
        // Each place is looked for from the one before.
        let mut lookup = self.of.lookup();
        let stored = cloud.x()[points.clone()].iter().zip(&cloud.y()[points]);
        for (found, (&of_x, &of_y)) in found.iter_mut().zip(stored) {
            let (value, is_sure) = self.heights.at(&mut lookup, [of_x, of_y], [x, y]);
            *found = Found { value, is_sure };
        }
        Ok(())
    }
}
