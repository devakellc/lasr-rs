//! `classify_with_ptd` (ST-19): classes for the ground and the outliers that the
//! progressive densification of a triangulation finds.
//!
//! Every chunk has a triangulation of its own, over its core and its buffer, so that
//! the classes near an edge can differ from those of the chunk beyond.

use lasrust_algo::attributes::edit_attribute;
use lasrust_algo::{Mask, ptd};
use lasrust_core::attribute::canonical;
use lasrust_core::{BoundingBox, PointCloud};

use crate::engine::{Execute, Points, Setup, StageChunk};
use crate::pipeline::Stage;
use crate::runner::Error;

/// The class of outliers, and that of points that lose the one of the ground.
const NOISE: u8 = 7;
const UNCLASSIFIED: u8 = 1;

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// How far outliers lie from the plane of the vertices around them, in metres (D342).
const OUTLIER: f64 = 0.75;

/// The stage. The points that its filter leaves out are not looked at, and keep their
/// class (V300).
pub(super) fn ground<'p>(
    setup: &Setup<'p, '_>,
    parameters: ptd::Parameters,
    ring: Option<f64>,
    class: u8,
) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    let (plan, index) = (setup.plan(), setup.index());
    let parameters = ptd::Parameters {
        // That of lasR is a length in metres, as the need of the stage (D253).
        buffer: ring.unwrap_or(parameters.buffer / plan.metres_of_unit(index)),
        outlier: OUTLIER / plan.metres_of_height(index),
        ..parameters
    };
    Points(move |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        // Once, before a class changes.
        let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        make_room(chunk, cloud, matched.as_ref(), &parameters);
        let runner = chunk.runner();
        let attributes = cloud.schema().attributes();
        let scaling = [0, 1, 2].map(|axis| attributes[axis].scaling());
        let columns = [cloud.x(), cloud.y(), cloud.z()];
        let stop = || runner.is_stopped();
        let found = ptd::classify(columns, scaling, matched.as_ref(), &parameters, &stop);
        let found = found.map_err(|error| match error {
            ptd::Error::Stopped => Error::Stopped,
            error => failed(error),
        })?;
        reset(cloud, matched.as_ref(), class)?;
        give(cloud, &found.ground, class)?;
        give(cloud, &found.outliers, NOISE)
    })
}

/// The box of the points of a cloud, `None` when there are none.
pub(super) fn around(cloud: &PointCloud) -> Option<BoundingBox> {
    let attributes = cloud.schema().attributes();
    let ends = |axis: usize, column: &[i32]| {
        let scaling = attributes[axis].scaling();
        let of = |stored: Option<&i32>| stored.map(|&v| scaling.coordinate(v));
        let ends = (of(column.iter().min())?, of(column.iter().max())?);
        Some((ends.0.min(ends.1), ends.0.max(ends.1)))
    };
    let (x, y) = (ends(0, cloud.x())?, ends(1, cloud.y())?);
    BoundingBox::new(x.0, y.0, x.1, y.1).ok()
}

/// Counts what the triangulation of the points as they are takes beyond that of the
/// estimate: they can lie beyond the box that their source declares, by which the chunk
/// was let in, and be more than it says. What the chunk holds beside it, its cloud, its
/// rasters and products, is counted already. A second stage of the kind adds to the
/// first, whose triangulation is gone, so that the chunk counts with too much then.
fn make_room(
    chunk: &StageChunk<'_>,
    cloud: &PointCloud,
    matched: Option<&Mask>,
    parameters: &ptd::Parameters,
) {
    let Some(bounds) = around(cloud) else { return };
    let points = matched.map_or(cloud.len(), Mask::count);
    let bytes = ptd::memory(points as u64, &bounds, parameters);
    chunk
        .runner()
        .needs_more(bytes.saturating_sub(chunk.laid()));
}

/// The points of the class that match lose it, as in lasR, where also the others do.
fn reset(cloud: &mut PointCloud, matched: Option<&Mask>, class: u8) -> Result<(), Error> {
    let class_of = canonical::CLASSIFICATION;
    let name = class_of.name();
    let mut classes = vec![0.0; cloud.len()];
    if let Some(id) = cloud.schema().find(name) {
        cloud.read_f64(id, 0, &mut classes).map_err(failed)?;
    }
    let loses = Mask::from_fn(cloud.len(), |point| {
        classes[point] == f64::from(class) && matched.is_none_or(|matched| matched.contains(point))
    });
    drop(classes);
    edit_attribute(cloud, name, UNCLASSIFIED.into(), Some(&loses)).map_err(failed)
}

/// Gives a class to these points, whose places ascend.
fn give(cloud: &mut PointCloud, points: &[u32], class: u8) -> Result<(), Error> {
    let mut points = points.iter().copied().peekable();
    let mask = Mask::from_fn(cloud.len(), |point| {
        points.next_if(|&next| next as usize == point).is_some()
    });
    let class_of = canonical::CLASSIFICATION;
    let name = class_of.name();
    edit_attribute(cloud, name, class.into(), Some(&mask)).map_err(failed)
}
