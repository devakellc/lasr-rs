//! `filter`: deletes the points that match its filter (EN-29).

use lasrust_algo::removal::{compact, delete_points};
use lasrust_core::PointCloud;

use crate::engine::{Execute, Points, Setup, StageChunk};
use crate::runner::Error;

/// The stage.
pub(super) fn points<'p>(setup: &Setup<'p, '_>) -> impl Execute + use<'p> {
    // Without conditions it deletes every point.
    let filter = setup.stage().filter().of_stage().cloned();
    let filter = filter.unwrap_or_default();
    Points(move |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        delete_points(cloud, &filter);
        compact(cloud).map_err(|error| Error::Stage(Box::new(error)))?;
        Ok(())
    })
}
