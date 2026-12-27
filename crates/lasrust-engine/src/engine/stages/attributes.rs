//! The stages that change attributes (ST-4 to ST-7): of every point of a chunk, those
//! of its buffer included. What they refuse is refused by the plan (EN-10).

use lasrust_algo::attributes::edit_attribute;
use lasrust_algo::{AttributeError, Descriptors};
use lasrust_core::PointCloud;

use crate::engine::{Execute, Points, Setup, StageChunk};
use crate::pipeline::Stage;
use crate::reads;
use crate::runner::Error;

fn refused(error: AttributeError) -> Error {
    Error::Stage(Box::new(error))
}

/// `edit_attribute`: sets the attribute of the points that its filter matches, of all
/// without conditions.
pub(super) fn edit<'p>(
    setup: &Setup<'p, '_>,
    attribute: &'p str,
    value: f64,
) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
    Points(move |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        let mask = filter.map(|filter| filter.evaluate(cloud));
        edit_attribute(cloud, attribute, value, mask.as_ref()).map_err(refused)
    })
}

/// The stages that add and remove attributes. What they do is found for the points
/// of each call: an attribute that nothing uses was not decoded, and is not there to
/// be removed (EN-11).
pub(super) fn change<'p>(setup: &Setup<'p, '_>) -> impl Execute + use<'p> {
    let (pipeline, index) = (setup.plan().pipeline(), setup.index());
    Points(move |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        // That descriptors were left unread was told by the plan (D166).
        let change = reads::change(pipeline, index, cloud.schema(), Descriptors::AllRead);
        let change = change.map_err(refused)?;
        change
            .apply(cloud)
            .map_err(|error| Error::Stage(Box::new(error)))
    })
}
