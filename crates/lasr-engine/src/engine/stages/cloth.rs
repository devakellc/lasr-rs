//! `classify_with_csf` (ST-18): a class for the ground, found by a cloth that falls on
//! the points turned upside down.
//!
//! Every chunk has a cloth of its own, over its core and its buffer, so that the
//! classes near an edge can differ from those of the chunk beyond (D256).

use lasr_algo::attributes::edit_attribute;
use lasr_algo::{Coordinates, Mask, csf};
use lasr_core::attribute::canonical;
use lasr_core::{BoundingBox, PointCloud};
use rayon::prelude::*;

use crate::engine::{Execute, Points, Setup, StageChunk};
use crate::pipeline::Stage;
use crate::runner::Error;

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// The points of a block of work.
const WORK: usize = 1 << 16;

/// The stage. The points that its filter leaves out are not under the cloth, and keep
/// their class.
pub(super) fn ground<'p>(
    setup: &Setup<'p, '_>,
    parameters: csf::Parameters,
    class: u8,
) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    Points(move |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        // Once: lasR asks the filter again when it has changed classes (V328).
        let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        let columns = columns(cloud, matched.as_ref());
        make_room(chunk, cloud, &columns, &parameters);
        let [x, y, z] = &columns;
        let runner = chunk.runner();
        let threads = runner.threads();
        let ground = csf::classify(x, y, z, &parameters, threads, &|| runner.is_stopped());
        let ground = ground.map_err(|error| match error {
            csf::Error::Stopped => Error::Stopped,
            csf::Error::NotFinite { point } => {
                // Its place in the chunk, not among those that match.
                let place = matched.as_ref().and_then(|mask| mask.iter().nth(point));
                failed(csf::Error::NotFinite {
                    point: place.unwrap_or(point),
                })
            }
            error => failed(error),
        })?;
        drop(columns);
        let ground = match &matched {
            None => Mask::from_fn(cloud.len(), |point| ground[point]),
            Some(matched) => {
                let mut ground = ground.into_iter();
                Mask::from_fn(cloud.len(), |point| {
                    matched.contains(point) && ground.next() == Some(true)
                })
            }
        };
        classify(cloud, matched.as_ref(), &ground, class)
    })
}

/// X, Y and Z of the points that match, in their order.
fn columns(cloud: &PointCloud, matched: Option<&Mask>) -> [Vec<f64>; 3] {
    let coordinates = Coordinates::of(cloud);
    [0, 1, 2].map(|axis| match matched {
        None => (0..cloud.len())
            .into_par_iter()
            .with_min_len(WORK)
            .map(|point| coordinates.at(point)[axis])
            .collect(),
        Some(matched) => {
            let mut values = Vec::with_capacity(matched.count());
            values.extend(matched.iter().map(|point| coordinates.at(point)[axis]));
            values
        }
    })
}

/// Counts the cloth over the points as they are, which can lie beyond the box that
/// their source declares, by which the chunk was let in.
fn make_room(
    chunk: &StageChunk<'_>,
    cloud: &PointCloud,
    [x, y, z]: &[Vec<f64>; 3],
    parameters: &csf::Parameters,
) {
    let ends = |values: &[f64]| {
        let blocks = values.par_chunks(WORK);
        let of = |(min, max): (f64, f64), v: &f64| (min.min(*v), max.max(*v));
        let none = (f64::INFINITY, f64::NEG_INFINITY);
        blocks
            .map(|block| block.iter().fold(none, of))
            .reduce(|| none, |a, b| (a.0.min(b.0), a.1.max(b.1)))
    };
    let ((xmin, xmax), (ymin, ymax)) = (ends(x), ends(y));
    // None without points.
    let Ok(bounds) = BoundingBox::new(xmin, ymin, xmax, ymax) else {
        return;
    };
    let cloth = csf::memory(&bounds, parameters);
    // Of one that is too large the simulation takes nothing.
    if cloth < u64::MAX {
        let attributes = cloud.schema().attributes().iter();
        let width: usize = attributes.map(|a| a.storage().size()).sum();
        let columns = (x.len() + y.len() + z.len()) * size_of::<f64>() + x.len();
        let points = cloud.len() * (width + 1) + columns;
        chunk.runner().needs(cloth.saturating_add(points as u64));
    }
}

/// Points of the class lose it, and the ground gets it, but for water, class 9, which
/// stays what it is, as in lasR.
fn classify(
    cloud: &mut PointCloud,
    matched: Option<&Mask>,
    ground: &Mask,
    class: u8,
) -> Result<(), Error> {
    const WATER: f64 = 9.0;
    let classification = canonical::CLASSIFICATION;
    let name = classification.name();
    let class = f64::from(class);
    let mut classes = vec![0.0; cloud.len()];
    if let Some(id) = cloud.schema().find(name) {
        cloud.read_f64(id, 0, &mut classes).map_err(failed)?;
    }
    let old = |point: usize| classes[point];
    let gets = Mask::from_fn(cloud.len(), |point| {
        ground.contains(point) && (old(point) != WATER || class == WATER)
    });
    let loses = Mask::from_fn(cloud.len(), |point| {
        old(point) == class && matched.is_none_or(|matched| matched.contains(point))
    });
    drop(classes);
    edit_attribute(cloud, name, 0.0, Some(&loses)).map_err(failed)?;
    edit_attribute(cloud, name, class, Some(&gets)).map_err(failed)
}
