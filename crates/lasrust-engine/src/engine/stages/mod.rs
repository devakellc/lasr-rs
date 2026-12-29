//! The stages of lasrust, each an [`Execute`]. To build one: a module
//! or a [`Points`](super::Points) here, and its line in [`made`].

mod attributes;
mod callback;
mod cells;
mod cloth;
mod crowns;
mod delete;
mod densify;
mod filtered;
mod hulls;
mod info;
mod interpolate;
mod load_raster;
mod matrix;
mod mesh;
mod neighborhood;
mod noise;
mod raster_files;
mod rasterize;
mod shape;
mod spikefree;
#[cfg(test)]
mod stops;
mod summarise;
mod tops;
mod transform;
mod transform_crs;
mod triangulate;
#[cfg(test)]
mod vector_ends;
mod words;
mod write_cog;
mod write_las;
mod write_vpc;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

pub(crate) use callback::Callback;
pub use triangulate::{Found, Heights, Lookup, Triangulation};

use lasrust_algo::shape::Near;

use super::chunk::Slot;
use super::contract::{Execute, Setup};
use crate::pipeline::{ConnectKey, Operation, ProductKind, StageName};

/// Why a stage refuses a run before a point is read (EN-10).
#[derive(Debug)]
pub struct Refused {
    /// The stage.
    pub stage: StageName,
    /// Why.
    pub error: Box<dyn std::error::Error + Send + Sync>,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.error)
    }
}

impl std::error::Error for Refused {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.error)
    }
}

/// A stage of the caller of an [`Engine`](super::Engine).
pub struct Own<'p>(Slot<'p>);

impl<'p> Own<'p> {
    /// This stage.
    pub fn new(stage: impl Execute + 'p) -> Self {
        Self(some(stage))
    }

    pub(super) fn into_slot(self) -> Slot<'p> {
        self.0
    }
}

impl fmt::Debug for Own<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Own").finish_non_exhaustive()
    }
}

fn some<'p>(stage: impl Execute + 'p) -> Slot<'p> {
    Some(Box::new(stage))
}

/// What the stages of a run have in common while they are made.
#[derive(Default)]
pub(super) struct Making<'c> {
    files: write_las::Planned<'c>,
    /// What the user should know before the run, each thing once.
    pub(super) warnings: Vec<String>,
    /// What the stages that make triangles or a raster of points saw of these, by their
    /// places.
    seen: BTreeMap<usize, Arc<words::Seen>>,
}

/// Makes the stage of a run. It creates nothing.
pub(super) fn made<'p, 'c: 'p>(
    setup: &Setup<'p, 'c>,
    making: &mut Making<'c>,
) -> Result<Slot<'p>, Refused> {
    let operation = setup.stage().operation();
    Ok(match operation {
        // The caller of the engine makes it, who has somebody to give the points to.
        Operation::Callback { .. } => None,
        // Done by the reading, by the plan, by `StageRun::crs` and before the chunks. A `nothing` has the
        // points read by its description, and costs nothing here (QR-1).
        Operation::Reader(_)
        | Operation::StopIf(_)
        | Operation::SetCrs { .. }
        | Operation::WriteLax { .. }
        | Operation::Nothing { .. } => None,
        Operation::Info => some(info::Info::new(setup)?),
        Operation::Summarise { .. } => summarise::Summary::new(setup).and_then(some),
        Operation::DeletePoints => some(delete::points(setup)),
        Operation::Triangulate {
            max_edge,
            attribute,
        } => {
            let warnings = &mut making.warnings;
            warnings.extend(triangulate::by_chunk(setup));
            let stage = triangulate::Triangulate::new(setup, *max_edge, attribute, warnings)?;
            making.seen.insert(setup.index(), stage.seen());
            some(stage)
        }
        Operation::Rasterize { .. }
        | Operation::RasterizeTriangulation { .. }
        | Operation::Spikefree { .. }
        | Operation::Focal { .. }
        | Operation::PitFill { .. }
        | Operation::RegionGrowing { .. }
        | Operation::RandomWalker { .. } => {
            let stage = rasterize::Rasterize::new(setup, making);
            let stage = stage.map_err(|error| Refused {
                stage: setup.name(),
                error,
            })?;
            stage.and_then(some)
        }
        Operation::LoadMatrix { matrix, .. } => some(matrix::Load(*matrix)),
        Operation::LoadRaster { .. } => some(load_raster::Load::new(setup)),
        Operation::TransformCrs { .. } => transform_crs::TransformCrs::new(setup).and_then(some),
        Operation::TransformWith { .. }
            if setup.connection(ConnectKey::Connect).map(|from| from.kind)
                == Some(ProductKind::Matrix) =>
        {
            some(matrix::transform())
        }
        Operation::TransformWith { .. }
            if setup.connection(ConnectKey::Connect).map(|from| from.kind)
                == Some(ProductKind::Raster) =>
        {
            transform::Transform::with_raster(setup, making).and_then(some)
        }
        Operation::TransformWith { .. } => {
            transform::Transform::with_triangulation(setup, making).and_then(some)
        }
        Operation::WriteLas { .. } => {
            let Making {
                files, warnings, ..
            } = making;
            some(write_las::WriteLas::new(setup, files, warnings)?)
        }
        Operation::WriteVpc { .. } => {
            let stage = write_vpc::WriteVpc::new(setup);
            some(stage.map_err(|error| Refused {
                stage: setup.name(),
                error,
            })?)
        }
        Operation::WriteCog { .. } => {
            let stage = write_cog::WriteCog::new(setup, &mut making.warnings);
            some(stage.map_err(|error| Refused {
                stage: setup.name(),
                error,
            })?)
        }
        Operation::EditAttribute { attribute, value } => {
            some(attributes::edit(setup, attribute, *value))
        }
        Operation::AddAttribute(_)
        | Operation::AddRgb
        | Operation::RemoveAttributes(_)
        | Operation::RemoveRgb
        | Operation::KeepAttributes(_) => some(attributes::change(setup)),
        Operation::ClassifyWithPtd {
            parameters,
            ring,
            class,
        } => some(densify::ground(setup, *parameters, *ring, *class)),
        // Without `spatial` it does nothing (ST-20).
        Operation::Sort { spatial: false } => None,
        Operation::Sort { spatial: true } => some(cells::sort(setup)?),
        Operation::SamplingVoxel { .. }
        | Operation::SamplingPixel { .. }
        | Operation::SamplingPoisson { .. }
        | Operation::FilterGrid { .. }
        | Operation::KeepLatest { .. } => some(cells::keep(setup)),
        Operation::ClassifyWithIvf { res, n, class } => {
            some(cells::isolated(setup, *res, *n, *class))
        }
        Operation::ClassifyWithCsf { parameters, class } => {
            some(cloth::ground(setup, *parameters, *class))
        }
        Operation::ClassifyWithSor { k, m, class } => some(noise::sor(setup, *k, *m, *class)),
        Operation::ClassifyWithIpf { radius, n, class } => {
            some(noise::ipf(setup, *radius, *n, *class))
        }
        Operation::Hulls => hulls::Hulls::new(setup, &mut making.warnings)?.and_then(some),
        Operation::Svd { features, .. } if features.is_empty() => None,
        Operation::Svd {
            k,
            r,
            features,
            always_up,
        } => shape::features(setup, *k, *r, *features, *always_up).and_then(some),
        Operation::NeighborhoodMetrics { k, r, metrics } => {
            // Every pipeline has one or the other.
            let Some(near) = Near::of(*k, *r).ok().flatten() else {
                return Ok(None);
            };
            let warnings = &mut making.warnings;
            let stage = neighborhood::Neighborhood::new(setup, near, metrics, warnings);
            let stage = stage.map_err(|error| Refused {
                stage: setup.name(),
                error,
            })?;
            stage.and_then(some)
        }
        Operation::LocalMaximum { .. } | Operation::Multichm { .. } => {
            let stage = tops::LocalMaximum::new(setup, &mut making.warnings);
            let stage = stage.map_err(|error| Refused {
                stage: setup.name(),
                error,
            })?;
            stage.and_then(some)
        }
    })
}
