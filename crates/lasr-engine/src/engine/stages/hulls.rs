//! `hulls` (ST-33): the box of each chunk, or the outline of the triangles that it owns.

use std::sync::Arc;

use lasr_core::PointCloud;
use lasr_core::vector::{Feature, Geometry, GeometryType, Layer};

use super::mesh::{self, Unsure};
use super::{Refused, Triangulation};
use crate::engine::{Execute, Needs, Setup, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::pipeline::ConnectKey;
use crate::plan;
use crate::result::StageResult;
use crate::runner::{Error, Ordered};
use crate::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};

/// The vector file of a stage whose features have a geometry and nothing else; `None`
/// when it has no `output`.
pub(super) fn output(
    setup: &Setup<'_, '_>,
    geometry: GeometryType,
    has_z: bool,
    warnings: &mut Vec<String>,
) -> Result<Option<VectorOutput>, Refused> {
    let refused = |error| Refused {
        stage: setup.name(),
        error,
    };
    let layer = setup
        .crs()
        .and_then(|crs| Layer::new("layer", geometry, has_z, Vec::new(), crs));
    let layer = layer.map_err(|error| refused(error.into()))?;
    let made = VectorOutput::new(setup.plan(), setup.index(), layer, Numbers::None);
    let made = made.map_err(|error| refused(error.into()))?;
    let name = setup.name();
    let said = made.iter().flat_map(VectorOutput::warnings);
    warnings.extend(said.map(|warning| format!("{name}: {warning}")));
    Ok(made)
}

/// A feature without a number and without attributes.
pub(super) fn feature(geometry: Geometry) -> Feature {
    Feature {
        id: None,
        geometry,
        values: Vec::new(),
    }
}

/// The stage, when it has an output.
pub(super) struct Hulls {
    vectors: VectorOutput,
    is_connected: bool,
    /// The buffer of the run.
    width: f64,
}

/// What the chunks gave: their features, and what in them is not sure.
#[derive(Default)]
pub(super) struct Sum {
    vectors: VectorSum,
    unsure: Unsure,
}

impl Sum {
    /// Adds what the next chunk gave.
    pub(super) fn join(
        &mut self,
        run: &StageRun<'_>,
        vectors: &VectorOutput,
        output: Option<(VectorsOfChunk, Unsure)>,
    ) -> Result<(), Error> {
        let (of_chunk, unsure) = output.unzip();
        self.unsure.add(unsure.unwrap_or_default());
        vectors.join(run, &mut self.vectors, of_chunk)
    }

    pub(super) fn finish(
        &mut self,
        run: &StageRun<'_>,
        vectors: &VectorOutput,
    ) -> Result<(), Error> {
        vectors.finish(run, &mut self.vectors)
    }

    /// The files of the run, whose buffer had this width.
    pub(super) fn files(
        self,
        run: &StageRun<'_>,
        vectors: &VectorOutput,
        width: f64,
    ) -> Result<Vec<String>, Error> {
        if let Some(warning) = self.unsure.warning(width) {
            run.warn(format_args!("{}: {warning}", run.name()));
        }
        vectors.result(run, self.vectors)
    }
}

impl Hulls {
    pub(super) fn new(
        setup: &Setup<'_, '_>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, Refused> {
        let is_connected = setup.connection(ConnectKey::Connect).is_some();
        // Its box is that of what is read, and says nothing of where the points are now.
        if !is_connected && setup.moved().is_some() {
            return Err(Refused {
                stage: setup.name(),
                error: "without `connect` it writes the boxes of the chunks, and a matrix has \
                        moved their points: put it before the matrix, or give it a triangulation"
                    .into(),
            });
        }
        let geometry = match is_connected {
            true => GeometryType::MultiPolygon,
            false => GeometryType::Polygon,
        };
        let vectors = output(setup, geometry, false, warnings)?;
        Ok(vectors.map(|vectors| Self {
            vectors,
            is_connected,
            width: setup.plan().chunks().buffer().width(),
        }))
    }
}

impl Execute for Hulls {
    type State = ();
    type Part = ();
    type Output = (VectorsOfChunk, Unsure);
    type Sum = Sum;

    fn needs(&self, threads: usize) -> Needs {
        // An outline is counted when its size is known.
        self.vectors.needs(threads, 5)
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        self.vectors.prepare(files)
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        self.vectors.sink()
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

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<Self::Output, Error> {
        let (geometry, unsure) = match self.is_connected {
            false => (mesh::frame(chunk.plan()), Unsure::default()),
            true => {
                let made: &Triangulation = chunk.connected(ConnectKey::Connect)?;
                let runner = chunk.runner();
                runner.compute(|| {
                    let own = made.own();
                    runner.needs_more(own.outline_bytes());
                    (own.outline(), own.unsure())
                })?
            }
        };
        let mut state = ChunkVectors::default();
        let features = geometry.map(feature).into_iter().collect();
        self.vectors.add(chunk, &mut state, features)?;
        Ok((self.vectors.end(chunk, state)?, unsure))
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut Self::Output) -> Result<(), Error> {
        self.vectors.commit(&mut output.0)
    }

    fn held(&self, output: &Self::Output) -> usize {
        self.vectors.held(&output.0)
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut Sum,
        _: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error> {
        sum.join(run, &self.vectors, output)
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        sum.finish(run, &self.vectors)
    }

    fn result(&self, run: &StageRun<'_>, sum: Sum) -> Result<Option<StageResult>, Error> {
        let files = sum.files(run, &self.vectors, self.width)?;
        let key = "hulls";
        Ok(Some(StageResult::Vectors { key, files }))
    }
}
