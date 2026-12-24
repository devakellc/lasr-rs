//! `classify_with_csf` (ST-18): a class for the ground, found by a cloth that falls on
//! the points turned upside down.
//!
//! Every chunk has a cloth of its own, over its core and its buffer, so that the
//! classes near an edge can differ from those of the chunk beyond (D256, D332).

use std::sync::Arc;

use lasr_algo::attributes::edit_attribute;
use lasr_algo::{Coordinates, Mask, csf};
use lasr_core::attribute::canonical;
use lasr_core::{BoundingBox, PointCloud};
use rayon::prelude::*;

use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::pipeline::{Stage, StageName};
use crate::plan;
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::Error;

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// The points of a block of work.
const WORK: usize = 1 << 16;

/// The stage. The points that its filter leaves out are not under the cloth, and keep
/// their class.
pub(super) fn ground<'p, 'c: 'p>(
    setup: &Setup<'p, 'c>,
    parameters: csf::Parameters,
    class: u8,
) -> impl Execute + use<'p, 'c> {
    Cloths {
        plan: setup.plan(),
        stage: setup.stage(),
        parameters,
        class,
    }
}

struct Cloths<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    stage: &'p Stage,
    parameters: csf::Parameters,
    class: u8,
}

/// The cloths that did not arrive.
#[derive(Default)]
pub(super) struct Hanging {
    /// Those that still fell at the end.
    falling: usize,
    /// The farthest that one of these went in its last step.
    farthest: f64,
    /// Those whose steps are too short.
    short: usize,
}

impl Hanging {
    fn add(&mut self, why: Option<csf::Hanging>) {
        match why {
            None => {}
            Some(csf::Hanging::Falling(movement)) => {
                self.falling += 1;
                self.farthest = self.farthest.max(movement);
            }
            // Its steps are those of every chunk.
            Some(_) => self.short += 1,
        }
    }

    /// What the user is told, a text for each cause: what helps with one does not with
    /// the other.
    fn warnings(&self, stage: &StageName) -> Vec<String> {
        let chunks = |count| if count == 1 { "chunk" } else { "chunks" };
        let mut texts = Vec::new();
        if self.falling > 0 {
            texts.push(format!(
                "{stage}: in {} {} the cloth still fell when its steps ended, by up to {:.3} in \
                 the last one, so ground is missing where it did not arrive; more `iterations` \
                 let it fall farther, and smaller chunks shorten its way; where points far below \
                 the ground hold it up only leaving them out helps, with a filter",
                self.falling,
                chunks(self.falling),
                self.farthest,
            ));
        }
        if self.short > 0 {
            texts.push(format!(
                "{stage}: in {} {} the cloth ended where it began, so ground is missing: with this \
                 `time_step` its first step is shorter than 0.005, at which it counts as still; a \
                 `time_step` of 0.4 or more lets it fall, more `iterations` do not",
                self.short,
                chunks(self.short),
            ));
        }
        texts
    }
}

impl Execute for Cloths<'_, '_> {
    /// Why the cloth did not arrive.
    type State = Option<csf::Hanging>;
    type Part = Option<csf::Hanging>;
    type Output = Option<csf::Hanging>;
    type Sum = Hanging;

    fn begin(&self, _: &StageChunk<'_>) -> Result<Option<csf::Hanging>, Error> {
        Ok(None)
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Option<csf::Hanging>, Error> {
        let Self {
            plan,
            stage,
            parameters,
            class,
        } = self;
        let cloud = Arc::make_mut(points);
        // Once: lasR asks the filter again when it has changed classes (V328).
        let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        let columns = columns(cloud, matched.as_ref());
        make_room(chunk, &columns, parameters, plan.cloth_memory(chunk.plan()));
        let [x, y, z] = &columns;
        let runner = chunk.runner();
        let threads = runner.threads();
        let ground = csf::classify(x, y, z, parameters, threads, &|| runner.is_stopped());
        let csf::Ground {
            points: ground,
            hanging,
            ..
        } = ground.map_err(|error| match error {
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
        classify(cloud, matched.as_ref(), &ground, *class)?;
        Ok(hanging)
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut Option<csf::Hanging>,
        part: Option<csf::Hanging>,
    ) -> Result<(), Error> {
        *state = part;
        Ok(())
    }

    fn end(
        &self,
        _: &StageChunk<'_>,
        state: Option<csf::Hanging>,
    ) -> Result<Option<csf::Hanging>, Error> {
        Ok(state)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Hanging,
        _: &plan::Chunk,
        output: Option<Option<csf::Hanging>>,
    ) -> Result<(), Error> {
        sum.add(output.flatten());
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Hanging) -> Result<(), Error> {
        for text in sum.warnings(&run.name()) {
            run.warn(text);
        }
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, _: Hanging) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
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

/// Counts what the cloth over the points as they are takes beyond that of the estimate:
/// they can lie beyond the box that their source declares, by which the chunk was let
/// in. More points than estimated are counted when they are read, with the columns.
/// `estimated` is the largest cloth of the chunk. Called once for each cloth: a second
/// one that is too large adds to the first, which is gone, so that the chunk counts with
/// too much then.
fn make_room(
    chunk: &StageChunk<'_>,
    [x, y, _]: &[Vec<f64>; 3],
    parameters: &csf::Parameters,
    estimated: u64,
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
        chunk.runner().needs_more(cloth.saturating_sub(estimated));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_farthest_of_all_chunks_is_told() {
        let mut sum = Hanging::default();
        let falling = [0.25, 1.5, 0.75].map(|movement| Some(csf::Hanging::Falling(movement)));
        falling
            .into_iter()
            .chain([None])
            .for_each(|why| sum.add(why));
        let stage = StageName {
            number: Some(3),
            algoname: "classify_with_csf".into(),
        };
        let [text] = &sum.warnings(&stage)[..] else {
            panic!("one cause")
        };
        assert!(text.contains("in 3 chunks the cloth still fell"), "{text}");
        assert!(text.contains("by up to 1.500 in the last one"), "{text}");
    }
}
