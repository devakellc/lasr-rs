//! The stages of lasr-rs, each an [`Execute`]. To build one: a module
//! or a [`Points`](super::Points) here, and its line in [`made`].

mod attributes;
mod cells;
mod delete;
mod info;
mod summarise;

use std::fmt;

use super::chunk::Slot;
use super::contract::{Execute, Setup};
use crate::pipeline::{Operation, StageName};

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

/// Makes the stage of a run. It creates nothing.
pub(super) fn made<'p>(setup: &Setup<'p, '_>) -> Result<Slot<'p>, Refused> {
    let operation = setup.stage().operation();
    Ok(match operation {
        // Done by the reading, by the plan and by `StageRun::crs`. A `nothing` has the
        // points read by its description, and costs nothing here (QR-1).
        Operation::Reader(_)
        | Operation::StopIf(_)
        | Operation::SetCrs { .. }
        | Operation::Nothing { .. } => None,
        Operation::Info => some(info::Info::new(setup)?),
        Operation::Summarise { .. } => summarise::Summary::new(setup).and_then(some),
        Operation::DeletePoints => some(delete::points(setup)),
        Operation::EditAttribute { attribute, value } => {
            some(attributes::edit(setup, attribute, *value))
        }
        Operation::AddAttribute(_)
        | Operation::AddRgb
        | Operation::RemoveAttributes(_)
        | Operation::RemoveRgb
        | Operation::KeepAttributes(_) => some(attributes::change(setup)),
        // Without `spatial` it does nothing (ST-20).
        Operation::Sort { spatial: false } => None,
        Operation::Sort { spatial: true } => some(cells::sort(setup)?),
        Operation::SamplingVoxel { .. }
        | Operation::SamplingPixel { .. }
        | Operation::SamplingPoisson { .. }
        | Operation::FilterGrid { .. } => some(cells::keep(setup)),
        Operation::ClassifyWithIvf { res, n, class } => {
            some(cells::isolated(setup, *res, *n, *class))
        }
        Operation::Rasterize { .. } | Operation::WriteLas { .. } => {
            return Err(Refused {
                stage: setup.name(),
                error: "this version of lasr-rs does not run this stage yet".into(),
            });
        }
    })
}
