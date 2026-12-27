//! `svd`, lasR's `geometry_features()` (ST-35): attributes for the shape that the
//! neighbours of a point have (FX-35).
//!
//! The points of the buffer get theirs like those of the core, so that the stages after
//! find them, as far as the buffer lets it see.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasrust_algo::index::Points as Neighbours;
use lasrust_algo::shape::{Around, Features, Near, bytes_of_thread, shapes_while};
use lasrust_algo::{Coordinates, Descriptors, Motion};
use lasrust_core::flags::BUFFERED;
use lasrust_core::{AttributeId, BoundingBox, PointCloud, ValuesMut};
use lasrust_io::las::Region;
use rayon::prelude::*;

use crate::engine::{Execute, Needs, Setup, StageChunk, StageRun};
use crate::pipeline::Pipeline;
use crate::plan::{self, Clip, LargerBuffer};
use crate::reads;
use crate::result::StageResult;
use crate::runner::{self, Error};

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// The stage; `None` for one without neighbours, which no pipeline has.
pub(super) fn features<'p>(
    setup: &Setup<'p, '_>,
    k: usize,
    r: f64,
    features: Features,
    always_up: bool,
) -> Option<impl Execute + use<'p>> {
    let near = Near::of(k, r).ok().flatten()?;
    // No chunk has more points than the run, when that is known.
    let points = setup.plan().catalog().point_count().unwrap_or(u64::MAX);
    Some(Shapes {
        pipeline: setup.plan().pipeline(),
        index: setup.index(),
        near,
        features,
        always_up,
        points: usize::try_from(points).unwrap_or(usize::MAX),
        beyond: Beyond::new(setup, near),
    })
}

struct Shapes<'p> {
    pipeline: &'p Pipeline,
    index: usize,
    near: Near,
    features: Features,
    always_up: bool,
    /// The most points of a chunk.
    points: usize,
    beyond: Beyond,
}

/// What tells the places whose nearest neighbours may lie beyond what their chunk read
/// (ST-35).
pub(super) struct Beyond {
    /// The box of the catalog, beyond which there is no point; `None` when what lies
    /// beyond a chunk does not matter.
    all: Option<BoundingBox>,
    /// Whether each file is run alone, beyond which there is no point for its pieces.
    is_alone: bool,
    /// The matrix from the coordinates of the chunks to those of the points.
    moved: Option<Motion>,
    /// How far from the edge of what a chunk read the points can be wrong, in the
    /// coordinates that were read (D344).
    judged: f64,
    /// The largest step of the coordinates of the sources.
    step: f64,
    larger: LargerBuffer,
    /// The bits of the widest buffer that such a place needs, 0 without one: those of
    /// numbers from 0 have the order of the numbers.
    needed: AtomicU64,
}

impl Beyond {
    pub(super) fn new(setup: &Setup<'_, '_>, near: Near) -> Self {
        let plan = setup.plan();
        // A radius is the need of the stage.
        let is_open = matches!(near, Near::Nearest(_));
        Self {
            all: is_open.then(|| plan.chunks().bounds()),
            is_alone: plan.pipeline().catalog().independent_files,
            moved: setup.moved().cloned(),
            judged: plan.judged(setup.index()),
            step: (plan.catalog().sources().iter())
                .filter_map(|source| source.scaling())
                .flat_map(|[x, y, _]| [x.scale(), y.scale()])
                .fold(0.0, f64::max),
            larger: plan.chunks().larger_buffer(),
            needed: AtomicU64::new(0),
        }
    }

    /// Whether what `known` says of a chunk leaves nearer neighbours of a place possible
    /// than those within `distance`, the farthest that was found. Notes the buffer that
    /// would show them all.
    pub(super) fn is_open(&self, known: &Known, place: [f64; 3], distance: f64) -> bool {
        let is_open = !known.holds(place, distance);
        if is_open {
            let needed = known.needs(place, distance).max(0.0);
            self.needed.fetch_max(needed.to_bits(), Relaxed);
        }
        is_open
    }

    /// What helps. With a buffer of the farthest distance every place sees that far, and
    /// its neighbours are no farther then: not behind stages that judge points, which may
    /// take some of those away.
    fn helps(&self) -> String {
        let needed = f64::from_bits(self.needed.load(Relaxed));
        let without = self.larger.without();
        if self.judged > 0.0 {
            format!("{without}a larger `buffer` can find them")
        } else if needed.is_finite() {
            let enough = crate::reads::rounded_up(needed);
            format!("{without}a `buffer` of {enough} finds them")
        } else {
            format!(
                "a chunk had fewer points than it looks for; {without}a `buffer` that brings \
                 them helps"
            )
        }
    }

    /// What the chunk knows; `None` when nothing is to be said of it.
    pub(super) fn known(&self, chunk: &plan::Chunk) -> Option<Known> {
        let back = match &self.moved {
            None => None,
            // One without a way back leaves nothing to say.
            Some(motion) => Some((motion.inverse()?, motion.longest_back())),
        };
        Some(Known {
            region: chunk.kept()?,
            clip: chunk.clip(),
            all: match self.is_alone {
                // A whole file has no points beyond its edge.
                true => self.all.and(chunk.piece())?.whole,
                false => self.all?,
            },
            back,
            judged: self.judged,
            step: self.step,
        })
    }

    /// Says once for the run how many of these there are, by the names of one and of
    /// several.
    pub(super) fn warn(&self, run: &StageRun<'_>, count: u64, [one, several]: [&str; 2]) {
        if count > 0 {
            let what = if count == 1 { one } else { several };
            run.warn(format!(
                "{}: {count} {what} may have nearer neighbours than those that were found, \
                 beyond the {} around the chunk that are read; {}",
                run.name(),
                self.larger.than,
                self.helps(),
            ));
        }
    }
}

/// What a chunk knows of the points around it.
pub(super) struct Known {
    /// Where it has all points.
    region: Region,
    /// The area beside which it has none all the same.
    clip: Option<Clip>,
    /// Where there are points at all.
    all: BoundingBox,
    /// The way from the coordinates of the points to those of both, and how long at most what
    /// is 1 long was, when no matrix made it so.
    back: Option<(Motion, Option<f64>)>,
    /// How wide the strip along the edge of the region is where earlier stages may have
    /// left or removed other points than in one chunk, in the coordinates of both.
    judged: f64,
    /// By how much the coordinates that a matrix gave can be rounded.
    step: f64,
}

impl Known {
    /// Whether every point within `distance` of a place is known. A corner of the square
    /// around it can be unknown where the disc is not: only beside a round region.
    pub(super) fn holds(&self, place: [f64; 3], distance: f64) -> bool {
        let (place, distance) = match &self.back {
            None => (Some(place), distance),
            Some((back, _)) if distance == f64::INFINITY => (back.point(place), distance),
            Some((back, Some(longest))) => (back.point(place), longest * distance),
            Some((back, None)) => {
                // The box of what the ball becomes.
                let [low, high] = [-distance, distance].map(|d| place.map(|v| v + d));
                let [low, high] = back.bounds(low, high);
                return self.holds_box([low[0], low[1], high[0], high[1]]);
            }
        };
        place.is_some_and(|[x, y, _]| {
            self.holds_box([x - distance, y - distance, x + distance, y + distance])
        })
    }

    /// The buffer with which every point within `distance` of a place of the chunk is known.
    fn needs(&self, place: [f64; 3], distance: f64) -> f64 {
        // A place that was moved can lie beyond the core by its rounding.
        let distance = distance + self.back.as_ref().map_or(0.0, |_| self.step);
        let distance = match &self.back {
            // Of a run of one query, whose one chunk has an edge too.
            Some((_, Some(longest))) => longest * distance,
            Some((back, None)) if distance.is_finite() => {
                let [low, high] = [-distance, distance].map(|d| place.map(|v| v + d));
                let Some(at) = back.point(place) else {
                    return f64::INFINITY;
                };
                let [low, high] = back.bounds(low, high);
                let axis = |k: usize| (at[k] - low[k]).max(high[k] - at[k]);
                axis(0).max(axis(1))
            }
            _ => distance,
        };
        match self.region {
            Region::Rectangle(_) if self.clip.is_none() => distance,
            // The corners of the square around the place.
            _ => distance * std::f64::consts::SQRT_2,
        }
    }

    fn holds_box(&self, [x0, y0, x1, y1]: [f64; 4]) -> bool {
        let (all, by) = (&self.all, self.judged);
        let [x0, y0, x1, y1] = [x0 - by, y0 - by, x1 + by, y1 + by];
        let xs = [x0.max(all.xmin()), x1.min(all.xmax())];
        let ys = [y0.max(all.ymin()), y1.min(all.ymax())];
        // Both regions are convex.
        xs[0] > xs[1]
            || ys[0] > ys[1]
            || xs
                .iter()
                .all(|&x| ys.iter().all(|&y| self.region.contains(x, y)))
                && (self.clip.as_ref())
                    .is_none_or(|clip| clip.holds_box([xs[0], ys[0], xs[1], ys[1]]))
    }
}

/// What `make` makes of the neighbours of each point, unless the chunk is to stop (EN-45).
fn shapes<T: Copy + Default + Send>(
    runner: &runner::Chunk<'_>,
    points: &Neighbours<'_, 3>,
    near: Near,
    make: impl Fn(&Around) -> T + Sync,
) -> Result<Vec<T>, Error> {
    let made = shapes_while(points, near, || !runner.is_stopped(), make);
    made.map_err(failed)?.ok_or(Error::Stopped)
}

impl Shapes<'_> {
    /// Finds the features with places for `N` of them, and writes them to their columns.
    /// Returns how many points may have nearer neighbours than those that were found.
    fn write<const N: usize>(
        &self,
        chunk: &StageChunk<'_>,
        cloud: &mut PointCloud,
    ) -> Result<u64, Error>
    where
        [f32; N]: Default,
    {
        // Once, before an attribute changes.
        let stage = &self.pipeline.stages()[self.index];
        let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        let known = self.beyond.known(chunk.plan());
        let open = AtomicU64::new(0);
        let values = {
            let points = Neighbours::of(cloud, matched.as_ref()).map_err(failed)?;
            let (coordinates, flags) = (Coordinates::of(cloud), cloud.flags());
            shapes(chunk.runner(), &points, self.near, |around| {
                let point = around.point as usize;
                if let Some(known) = &known
                    && flags[point] & BUFFERED == 0
                    && self.beyond.is_open(
                        known,
                        coordinates.at(point),
                        around.kth.unwrap_or(f64::INFINITY),
                    )
                {
                    open.fetch_add(1, Relaxed);
                }
                let mut values = <[f32; N]>::default();
                self.features
                    .write(&around.shape, self.always_up, &mut values);
                values
            })?
        };
        // That descriptors were left unread was told by the plan (D166).
        let change = reads::change(
            self.pipeline,
            self.index,
            cloud.schema(),
            Descriptors::AllRead,
        );
        change.map_err(failed)?.apply(cloud).map_err(failed)?;
        for (place, name) in self.features.names().enumerate() {
            let Some(AttributeId::Column(column)) = cloud.schema().find(name) else {
                return Err(Error::Misused("an attribute that was added is not there"));
            };
            let ValuesMut::F32(column) = cloud.values_mut(column) else {
                return Err(Error::Misused(
                    "an attribute that was added has another type",
                ));
            };
            let all = column.par_iter_mut().zip(&values).enumerate();
            all.with_min_len(1 << 14).for_each(|(point, (to, from))| {
                if matched
                    .as_ref()
                    .is_none_or(|matched| matched.contains(point))
                {
                    *to = from[place];
                }
            });
        }
        Ok(open.into_inner())
    }
}

impl Execute for Shapes<'_> {
    /// How many points may have nearer neighbours.
    type State = u64;
    type Part = u64;
    type Output = u64;
    type Sum = u64;

    fn needs(&self, threads: usize) -> Needs {
        // A search holds no more points than there are.
        let buffers = |points| bytes_of_thread(points, self.near).saturating_mul(threads as u64);
        Needs {
            point: buffers(1),
            at_most: buffers(self.points),
            ..Needs::default()
        }
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<u64, Error> {
        Ok(0)
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<u64, Error> {
        let cloud = Arc::make_mut(points);
        match self.features.places() {
            1 => self.write::<1>(chunk, cloud),
            2 => self.write::<2>(chunk, cloud),
            4 => self.write::<4>(chunk, cloud),
            8 => self.write::<8>(chunk, cloud),
            16 => self.write::<16>(chunk, cloud),
            _ => self.write::<32>(chunk, cloud),
        }
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut u64, part: u64) -> Result<(), Error> {
        *state += part;
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, state: u64) -> Result<u64, Error> {
        Ok(state)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut u64,
        _: &plan::Chunk,
        output: Option<u64>,
    ) -> Result<(), Error> {
        *sum += output.unwrap_or(0);
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut u64) -> Result<(), Error> {
        self.beyond.warn(run, *sum, ["point", "points"]);
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, _: u64) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use lasrust_algo::Matrix;

    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::platform::Signal;

    #[test]
    fn what_a_chunk_knows() {
        let bounds = |a, b, c, d| BoundingBox::new(a, b, c, d).unwrap();
        let known = |region, back| Known {
            region,
            clip: None,
            all: bounds(0.0, 0.0, 100.0, 100.0),
            back,
            judged: 0.0,
            step: 0.0,
        };
        // On the west there is nothing beyond the box of all points.
        let west = Region::Rectangle(bounds(-10.0, 20.0, 60.0, 70.0));
        let of = known(west, None);
        assert!(of.holds([5.0, 45.0, 9.0], 25.0));
        assert!(!of.holds([5.0, 45.0, 9.0], 25.1));
        assert!(of.holds([50.0, 45.0, 9.0], 10.0));
        assert!(!of.holds([50.0, 45.0, 9.0], 10.1));
        assert!(!of.holds([5.0, 45.0, 9.0], f64::INFINITY));
        let whole = known(Region::Rectangle(bounds(-9.0, 0.0, 100.0, 101.0)), None);
        assert!(whole.holds([5.0, 45.0, 9.0], f64::INFINITY));
        let disc = Region::Circle {
            x: 50.0,
            y: 50.0,
            radius: 20.0,
        };
        let disc = known(disc, None);
        assert!(disc.holds([50.0, 50.0, 0.0], 14.0));
        assert!(!disc.holds([60.0, 50.0, 0.0], 10.1));
        // A strip along the edges counts only where points lie beyond.
        let strip = |of: Known| Known { judged: 5.0, ..of };
        let near = strip(known(west, None));
        assert!(near.holds([5.0, 45.0, 9.0], 19.9) && !near.holds([5.0, 45.0, 9.0], 20.1));
        assert!(!near.holds([57.0, 45.0, 9.0], 0.0));
        assert!(strip(whole).holds([5.0, 45.0, 9.0], f64::INFINITY));
        // Each side by itself: 10 from one, more from the others.
        let sides = |of: &Known, matrix: Option<&Matrix>, times: f64| {
            for [x, y] in [[50.0, 45.0], [30.0, 30.0], [30.0, 60.0]] {
                let place = [x, y, 9.0];
                let place = matrix.map_or(place, |matrix| matrix.point(place));
                assert!(of.holds(place, 9.9 * times), "{x} {y}");
                assert!(!of.holds(place, 10.1 * times), "{x} {y}");
            }
        };
        sides(&of, None, 1.0);
        let east = Region::Rectangle(bounds(20.0, -10.0, 110.0, 110.0));
        let east = known(east, None);
        assert!(east.holds([30.0, 50.0, 0.0], 9.9) && !east.holds([30.0, 50.0, 0.0], 10.1));
        // The points were turned by 90 degrees and moved, or made ten times as far apart.
        let turned = [
            0., -1., 0., 1000., 1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        let grown = [
            10., 0., 0., 0., 0., 10., 0., 0., 0., 0., 10., 0., 0., 0., 0., 1.,
        ];
        for (matrix, times) in [(turned, 1.0), (grown, 10.0)] {
            let matrix = Matrix::new(matrix).unwrap();
            let of = known(west, matrix.inverse().map(|back| (back.into(), None)));
            let place = matrix.point([5.0, 45.0, 9.0]);
            assert!(of.holds(place, 24.9 * times));
            assert!(!of.holds(place, 25.1 * times));
            assert!(!of.holds(place, f64::INFINITY));
            sides(&of, Some(&matrix), times);
            // A strip is as wide as it was read.
            let of = Known { judged: 5.0, ..of };
            assert!(of.holds(place, 19.9 * times) && !of.holds(place, 20.1 * times));
        }
    }

    /// EN-45: the signal comes with the hundredth point, and no thread takes another one
    /// after the run has heard it.
    #[test]
    fn no_point_is_looked_at_after_a_stop() {
        const THREADS: usize = 3;
        let column: Vec<i32> = (0..10_000).collect();
        let scalings = [lasrust_core::Scaling::IDENTITY; 3];
        let points = Neighbours::new([&column[..]; 3], scalings, None).unwrap();
        let near = Near::of(4, 0.0).unwrap().unwrap();
        let pool = runner::Pool::separate(THREADS.try_into().unwrap()).unwrap();
        for stops in [false, true] {
            let (has_signal, seen) = (AtomicBool::new(false), AtomicU64::new(0));
            let mut runner = runner::Runner::new(&pool, 1);
            let interrupted = || has_signal.load(Relaxed).then_some(Signal::Interrupt);
            runner.interrupted = &interrupted;
            let outcome = runner.run(&[1], &[], |chunk| {
                let look = |around: &Around| {
                    if seen.fetch_add(1, Relaxed) + 1 >= 100 && stops {
                        has_signal.store(true, Relaxed);
                        while !chunk.is_stopped() {
                            std::thread::yield_now();
                        }
                    }
                    around.count
                };
                chunk.compute(|| shapes(chunk, &points, near, look))?
            });
            let seen = seen.into_inner();
            if stops {
                let error = outcome.error.unwrap().error;
                assert!(matches!(error, Error::Interrupted(_)), "{error:?}");
                assert!((100..100 + THREADS as u64).contains(&seen), "{seen}");
            } else {
                assert!(outcome.error.is_none() && seen == 10_000);
                assert_eq!(outcome.results, [Some(vec![4; 10_000])]);
            }
        }
    }

    /// Each thread has a buffer, for no more points than a chunk has.
    #[test]
    fn what_the_threads_hold() {
        let svd = crate::pipeline::stages::geometry_features(9, 0.0, "s", false, &[]).unwrap();
        let reader = crate::pipeline::stages::reader_coverage(&[], None).unwrap();
        let pipeline = Pipeline::new(
            crate::pipeline::CatalogOptions::new(vec![
                lasrust_io::Location::parse("a.las").unwrap(),
            ]),
            crate::pipeline::Options::default(),
            vec![reader, svd],
        );
        let pipeline = pipeline.unwrap();
        let of = |k, points| Shapes {
            pipeline: &pipeline,
            index: 1,
            near: Near::of(k, 0.0).unwrap().unwrap(),
            features: Features::parse("s").unwrap(),
            always_up: false,
            points,
            beyond: Beyond {
                all: None,
                moved: None,
                judged: 0.0,
                step: 0.0,
                is_alone: false,
                larger: LargerBuffer {
                    than: 0.0,
                    is_alone: false,
                },
                needed: AtomicU64::new(0),
            },
        };
        for (k, points) in [(9, 1000), (1_000_000_000, 5000), (300, 20)] {
            let one = of(k, points).needs(1);
            assert_eq!((one.run, one.chunk, one.point), (0, 0, 16));
            let near = Near::of(k, 0.0).unwrap().unwrap();
            for of_chunk in [1, 100, points] {
                let found = (one.point * of_chunk as u64).min(one.at_most);
                assert_eq!(found, bytes_of_thread(of_chunk.min(points), near));
            }
            let eight = of(k, points).needs(8);
            assert_eq!((eight.point, eight.at_most), (128, 8 * one.at_most));
        }
    }
}
