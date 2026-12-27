//! `load_matrix`, and `transform_with` its matrix (ST-14).

use std::sync::Arc;

use lasrust_algo::Matrix;
use lasrust_core::{PointCloud, RasterView};

use crate::engine::{Connectable, Execute, Points, StageChunk, StageRun};
use crate::pipeline::{ConnectKey, ProductKind};
use crate::plan;
use crate::result::StageResult;
use crate::runner::Error;

impl Connectable for Matrix {
    fn kind(&self) -> ProductKind {
        ProductKind::Matrix
    }

    fn held(&self) -> usize {
        size_of::<Self>()
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        None
    }
}

/// `load_matrix`: the matrix is a product of the run, and in its result.
pub(super) struct Load(pub(super) Matrix);

impl Execute for Load {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn product(&self) -> Option<&dyn Connectable> {
        Some(&self.0)
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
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
        Ok(Some(StageResult::Matrix(self.0.rows())))
    }
}

/// `transform_with` a matrix. Every point is moved, those of the buffer too, and stays
/// with the chunk that owned it (D251).
pub(super) fn transform() -> impl Execute {
    Points(|chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let matrix: &Matrix = chunk.connected(ConnectKey::Connect)?;
        matrix
            .apply(cloud)
            .map_err(|error| Error::Stage(Box::new(error)))
    })
}
