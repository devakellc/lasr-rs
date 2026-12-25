//! `transform_with` a raster or a triangulation (ST-13).
//!
//! Where the value of a point comes from is a [`Source`], and [`Transform`] does with it
//! what the stage says, whatever the source is.

mod triangulation;

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use lasr_algo::lookup::{Found, Lookup};
use lasr_algo::removal::compact;
use lasr_algo::{AttributeError, Descriptors};
use lasr_core::attribute::{Scaling, canonical};
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_core::{AttributeId, PointCloud, ValuesMut};
use rayon::prelude::*;

use super::Making;
use super::words::{Root, helps, wider};
use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::pipeline::{Operation, Operator};
use crate::plan;
use crate::printable;
use crate::reads::{self, ReadPlan};
use crate::result::StageResult;
use crate::runner::Error;

/// The points that are looked up one after the other, for which a source is asked at once.
const BLOCK: usize = 1 << 14;

/// The chunks that a warning names.
const NAMED: usize = 5;

/// Where the values come from, for the run.
pub(super) trait Source: Send + Sync {
    /// Gets ready for the points of a chunk, once, on the pool.
    fn of_chunk<'c>(
        &self,
        chunk: &StageChunk<'c>,
        cloud: &PointCloud,
    ) -> Result<Box<dyn Values + 'c>, Error>;

    /// In what a gap leaves points whose value is not sure.
    fn gaps(&self) -> &'static str;

    /// Why points may have a value that is not sure: the end of a sentence that begins with
    /// their number.
    fn why_not_sure(&self) -> String;

    /// What a chunk lacks that has no value for any point, such as "no cell with a value".
    fn nothing(&self) -> &'static str;
}

/// The values for the points of a chunk.
pub(super) trait Values: Sync {
    /// Whether no point of the chunk can have one.
    fn is_empty(&self) -> bool;

    /// Finds those of some points, which are as many as `found` has places. Several
    /// threads ask at once, each for a block of points next to each other. A value that is
    /// not finite is none, as in lasR.
    fn find(
        &self,
        cloud: &PointCloud,
        points: Range<usize>,
        found: &mut [Found],
    ) -> Result<(), Error>;
}

/// A raster of the chunk.
struct OfRaster {
    bilinear: bool,
}

impl Source for OfRaster {
    fn of_chunk<'c>(
        &self,
        chunk: &StageChunk<'c>,
        _: &PointCloud,
    ) -> Result<Box<dyn Values + 'c>, Error> {
        // Asked for with the points: it has their cells beside the window (D346).
        let raster = chunk.connected_raster(crate::pipeline::ConnectKey::Connect)?;
        Ok(Box::new(Lookup::new(raster, self.bilinear)))
    }

    fn gaps(&self) -> &'static str {
        "the points and in the raster"
    }

    fn why_not_sure(&self) -> String {
        "cells that their chunks did not read, or not with all their points, could change it".into()
    }

    fn nothing(&self) -> &'static str {
        "no cell with a value"
    }
}

impl Values for Lookup<'_> {
    fn is_empty(&self) -> bool {
        self.has_no_value()
    }

    fn find(
        &self,
        cloud: &PointCloud,
        points: Range<usize>,
        found: &mut [Found],
    ) -> Result<(), Error> {
        let [x, y, _] = cloud.schema().coordinates();
        let stored = cloud.x()[points.clone()].iter().zip(&cloud.y()[points]);
        for (found, (&of_x, &of_y)) in found.iter_mut().zip(stored) {
            *found = self.at(x.coordinate(of_x), y.coordinate(of_y));
        }
        Ok(())
    }
}

/// `transform_with` a raster or a triangulation.
pub(super) struct Transform<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    stage: usize,
    /// What the values were made of.
    root: Option<Root>,
    source: Box<dyn Source>,
    operator: Operator,
    /// The attribute that takes the values, Z without another.
    store_in: &'p str,
}

impl<'p, 'c: 'p> Transform<'p, 'c> {
    /// `None` for a stage that is none.
    pub(super) fn with_raster(setup: &Setup<'p, 'c>, making: &Making<'_>) -> Option<Self> {
        Self::with(setup, making, |bilinear| Box::new(OfRaster { bilinear }))
    }

    /// `None` for a stage that is none.
    pub(super) fn with_triangulation(setup: &Setup<'p, 'c>, making: &Making<'_>) -> Option<Self> {
        Self::with(setup, making, |_| Box::new(triangulation::OfTriangulation))
    }

    /// With the source that `source` makes, given `bilinear`.
    fn with(
        setup: &Setup<'p, 'c>,
        making: &Making<'_>,
        source: impl Fn(bool) -> Box<dyn Source>,
    ) -> Option<Self> {
        let Operation::TransformWith {
            operator,
            bilinear,
            store_in,
        } = setup.stage().operation()
        else {
            return None;
        };
        Some(Self {
            plan: setup.plan(),
            stage: setup.index(),
            root: Root::of(setup, making),
            source: source(*bilinear),
            operator: *operator,
            store_in: store_in.as_deref().unwrap_or(canonical::Z),
        })
    }

    /// Gives the points of a block their new numbers, which are the old ones at first.
    fn block<T: Stored>(
        &self,
        (values, before): (&dyn Values, Option<&Before>),
        cloud: &PointCloud,
        scaling: Scaling,
        first: usize,
        to: &mut [T],
    ) -> Result<Block, Error> {
        let points = first..first + to.len();
        let mut found = vec![Found::default(); to.len()];
        values.find(cloud, points.clone(), &mut found)?;
        let of_z = cloud.schema().coordinates()[2];
        let mut block = Block::default();
        let of_points = cloud.z()[points.clone()].iter().zip(&cloud.flags()[points]);
        for (at, ((found, to), (&z, flags))) in (first..).zip(found.iter().zip(to).zip(of_points)) {
            let is_core = flags & BUFFERED == 0;
            block.unsure += u64::from(is_core && !found.is_sure);
            let Some(value) = found.value.filter(|value| value.is_finite()) else {
                if self.operator != Operator::Set {
                    block.removed.push(at);
                    block.removed_core += u64::from(is_core);
                } else if let Some(before) = before.filter(|_| is_core) {
                    block.changed += u64::from(before.differs(at, to.value(scaling)));
                }
                continue;
            };
            let value = match self.operator {
                Operator::Subtract => of_z.coordinate(z) - value,
                Operator::Add => of_z.coordinate(z) + value,
                Operator::Set => value,
            };
            *to = T::of(value, scaling);
        }
        Ok(block)
    }

    /// The new numbers of all points, and what became of them.
    fn all<T: Stored>(
        &self,
        chunk: &StageChunk<'_>,
        values: (&dyn Values, Option<&Before>),
        cloud: &PointCloud,
        scaling: Scaling,
        old: &[T],
    ) -> Result<(Vec<T>, Vec<Block>), Error> {
        let mut new = old.to_vec();
        let blocks = new.par_chunks_mut(BLOCK).enumerate();
        let blocks = blocks.map(|(at, to)| {
            chunk.runner().check()?;
            self.block(values, cloud, scaling, at * BLOCK, to)
        });
        let blocks = blocks.collect::<Result<Vec<_>, Error>>()?;
        Ok((new, blocks))
    }
}

/// A number as an attribute stores it.
trait Stored: Copy + Send + Sync {
    /// Rounded and clamped to the type (ST-4).
    fn of(value: f64, scaling: Scaling) -> Self;

    fn value(self, scaling: Scaling) -> f64;
}

/// The numbers of an attribute before it took the scale of Z.
struct Before {
    numbers: Vec<i32>,
    scaling: Scaling,
}

impl Before {
    /// Whether the value of a point is another now, by more than the rounding of a
    /// product: beyond what the type holds in the new scale, or between two steps of it.
    fn differs(&self, at: usize, now: f64) -> bool {
        let was = self.numbers[at].value(self.scaling);
        (was - now).abs() > 1e-9 * was.abs().max(self.scaling.offset().abs())
    }
}

impl Stored for i32 {
    fn of(value: f64, scaling: Scaling) -> Self {
        // The conversion clamps.
        ((value - scaling.offset()) / scaling.scale()).round() as i32
    }

    fn value(self, scaling: Scaling) -> f64 {
        f64::from(self) * scaling.scale() + scaling.offset()
    }
}

impl Stored for f64 {
    fn of(value: f64, scaling: Scaling) -> Self {
        ((value - scaling.offset()) / scaling.scale()).clamp(f64::MIN, f64::MAX)
    }

    fn value(self, scaling: Scaling) -> f64 {
        self * scaling.scale() + scaling.offset()
    }
}

/// What became of the points of a block.
#[derive(Default)]
struct Block {
    /// Those without a value that go.
    removed: Vec<usize>,
    /// How many of them are the chunk's own.
    removed_core: u64,
    /// The own points whose value, or the lack of one, is not sure.
    unsure: u64,
    /// The own points without a value, whose number the new scale does not hold.
    changed: u64,
}

/// What became of the points of a chunk that are its own.
#[derive(Default)]
pub(super) struct Counted {
    removed: u64,
    unsure: u64,
    changed: u64,
    /// Whether there was no value for any point.
    has_nothing: bool,
}

/// The same for the run.
#[derive(Default)]
pub(super) struct Total {
    removed: u64,
    unsure: u64,
    changed: u64,
    /// The points deleted in the chunks without any value, how many these are, and the
    /// names of the first.
    of_empty: (u64, u64, Vec<String>),
}

impl Execute for Transform<'_, '_> {
    type State = Counted;
    type Part = Counted;
    type Output = Counted;
    type Sum = Total;

    fn begin(&self, _: &StageChunk<'_>) -> Result<Counted, Error> {
        Ok(Counted::default())
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Counted, Error> {
        let cloud = Arc::make_mut(points);
        let of_stage = |error: AttributeError| Error::Stage(Box::new(error));
        let pipeline = self.plan.pipeline();
        let change = reads::change(pipeline, self.stage, cloud.schema(), Descriptors::AllRead);
        let change = change.map_err(of_stage)?;
        // Only an `i32` takes the scale of Z.
        let column = match cloud.schema().find(self.store_in) {
            Some(AttributeId::Column(at)) if self.operator == Operator::Set => Some(at),
            _ => None,
        };
        let before = column.filter(|_| change.scaled.is_some()).and_then(|at| {
            let lasr_core::Values::I32(numbers) = cloud.columns()[at].values() else {
                return None;
            };
            Some(Before {
                numbers: numbers.to_vec(),
                scaling: cloud.schema().attributes()[at].scaling(),
            })
        });
        change
            .apply(cloud)
            .map_err(|error| Error::Stage(Box::new(error)))?;
        let Some(AttributeId::Column(to)) = cloud.schema().find(self.store_in) else {
            return Err(Error::Misused("a value is stored in no column"));
        };
        let scaling = cloud.schema().attributes()[to].scaling();
        let values = self.source.of_chunk(chunk, cloud)?;
        let has_nothing = values.is_empty();
        let blocks = match cloud.columns()[to].values() {
            lasr_core::Values::I32(old) => {
                let (new, blocks) =
                    self.all(chunk, (&*values, before.as_ref()), cloud, scaling, old)?;
                drop(values);
                if let ValuesMut::I32(column) = cloud.values_mut(to) {
                    column.copy_from_slice(&new);
                }
                blocks
            }
            lasr_core::Values::F64(old) => {
                let (new, blocks) =
                    self.all(chunk, (&*values, before.as_ref()), cloud, scaling, old)?;
                drop(values);
                if let ValuesMut::F64(column) = cloud.values_mut(to) {
                    column.copy_from_slice(&new);
                }
                blocks
            }
            _ => return Err(Error::Misused("a value is stored in a column of no height")),
        };
        let mut counted = Counted {
            has_nothing,
            ..Counted::default()
        };
        let flags = cloud.flags_mut();
        let mut is_whole = true;
        for block in blocks {
            counted.removed += block.removed_core;
            counted.unsure += block.unsure;
            counted.changed += block.changed;
            is_whole &= block.removed.is_empty();
            block.removed.iter().for_each(|&at| flags[at] |= REMOVED);
        }
        if !is_whole {
            compact(cloud).map_err(|error| Error::Stage(Box::new(error)))?;
        }
        Ok(counted)
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut Counted, part: Counted) -> Result<(), Error> {
        // A run with a connection loads its chunks, whose points come at once.
        *state = part;
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, state: Counted) -> Result<Counted, Error> {
        Ok(state)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Total,
        chunk: &plan::Chunk,
        output: Option<Counted>,
    ) -> Result<(), Error> {
        let counted = output.unwrap_or_default();
        sum.unsure += counted.unsure;
        sum.changed += counted.changed;
        if !counted.has_nothing {
            sum.removed += counted.removed;
        } else if counted.removed > 0 {
            let (points, chunks, names) = &mut sum.of_empty;
            *points += counted.removed;
            *chunks += 1;
            if names.len() < NAMED {
                names.push(chunk.name().to_owned());
            }
        }
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Total) -> Result<(), Error> {
        let name = run.name();
        if sum.removed > 0 {
            run.warn(format!(
                "{name}: {} without a value {} deleted",
                Points(sum.removed),
                are(sum.removed)
            ));
        }
        let (points, chunks, names) = &sum.of_empty;
        if *points > 0 {
            let names: Vec<_> = names.iter().map(|name| lasr_algo::quote(name)).collect();
            let more = match chunks - names.len() as u64 {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            run.warn(format!(
                "{name}: {} of {} {}{more}, where there is {}, {} deleted",
                Points(*points),
                if *chunks == 1 { "chunk" } else { "chunks" },
                names.join(", "),
                self.source.nothing(),
                are(*points)
            ));
        }
        if sum.changed > 0 {
            run.warn(format!(
                "{name}: '{}' took the scale of Z, in which it cannot hold the value that {} \
                 without one from the raster had before: the nearest that it can hold is \
                 stored; an attribute of type `double` keeps them",
                printable(self.store_in),
                Points(sum.changed),
            ));
        }
        // Without a point in the whole run no buffer finds one (D455).
        let has_points = !self.root.as_ref().is_some_and(Root::has_no_point);
        if sum.unsure > 0 && has_points {
            let gaps = self.source.gaps();
            let helps = match self.plan.pipeline().catalog().independent_files {
                true => format!("without `independent_files`, {}", helps(gaps)),
                false => wider(self.plan.chunks().buffer().width(), gaps),
            };
            run.warn(format!(
                "{name}: the value of {} is not sure: {}; {helps}",
                Points(sum.unsure),
                self.source.why_not_sure(),
            ));
        }
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, _: Total) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// A number of points in words.
struct Points(u64);

impl fmt::Display for Points {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} point{}", self.0, if self.0 == 1 { "" } else { "s" })
    }
}

fn are(points: u64) -> &'static str {
    if points == 1 { "is" } else { "are" }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers are clamped to the finite ones of the type (ST-4).
    #[test]
    fn what_is_stored_is_finite() {
        let scaling = Scaling::new(1e-300, 0.0).unwrap();
        for (value, stored) in [(1e20, f64::MAX), (-1e20, f64::MIN), (1.0, 1.0 / 1e-300)] {
            assert_eq!(<f64 as Stored>::of(value, scaling), stored);
        }
        for (value, stored) in [(1.0, i32::MAX), (-1.0, i32::MIN)] {
            assert_eq!(<i32 as Stored>::of(value, scaling), stored);
        }
    }
}
