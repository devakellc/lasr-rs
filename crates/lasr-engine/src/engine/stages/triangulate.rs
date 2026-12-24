//! `triangulate` (ST-11): the triangles of the points of a chunk, for the stages that
//! take their values (ST-12, ST-13).
//!
//! A run in one chunk makes triangles across a gap between files, and a raster of them
//! has values there. In a run by file no chunk has the cells of the gap: they stay
//! without data (D354).

use std::cmp::Ordering;
use std::sync::Arc;

use lasr_algo::delaunay::{self, Delaunay, HullSides, Locator};
use lasr_algo::plane::{Plane, Site};
use lasr_algo::{Mask, Matrix};
use lasr_core::{AttributeId, PointCloud, RasterView, Scaling};
use rayon::prelude::*;

use crate::engine::{Connectable, Execute, Setup, StageChunk, StageRun};
use crate::pipeline::{Operation, ProductKind, Stage};
use crate::plan::{self, Known};
use crate::result::StageResult;
use crate::runner::Error;

/// The triangles of the points of a chunk with the values of its points: the product of
/// `triangulate`, one type whichever stage makes it. [`Triangulation::lookup`] finds the
/// value at a place, and whether the points that the chunk did not read could change it.
///
/// It has values of its own, and outlives the points as they were: a stage between the
/// two may change or delete them.
#[derive(Debug)]
pub struct Triangulation {
    shape: Shape,
    max_edge: f64,
    known: Known,
}

#[derive(Debug)]
enum Shape {
    /// No point matches the filter.
    NoPoint,
    /// Fewer than three places, or all on one line.
    NoTriangle {
        plane: Plane,
        sites: Vec<Site>,
        values: Vec<f64>,
    },
    Triangles(Box<Triangles>),
}

#[derive(Debug)]
struct Triangles {
    /// It numbers the points by their places in `values`.
    locator: Locator<Delaunay>,
    values: Vec<f64>,
    /// The sides of the hull beyond which nothing is that the chunk did not read.
    covered: HullSides,
}

/// What a [`Triangulation`] says of a place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// The value in the triangle that holds the place; `None` when none that counts
    /// does, and for one that is no number.
    pub value: Option<f64>,
    /// Whether the points that the chunk did not read could not change this value, or
    /// that there is none (ST-11).
    pub is_sure: bool,
    /// Whether no triangle at all holds the place, not even one that `max_edge` leaves
    /// out: there `transform_with` takes the value of the nearest vertex (ST-13).
    pub is_outside: bool,
    /// Whether the points that the chunk did not read could not change that: a place that
    /// is outside now may lie in a triangle of all points that `max_edge` leaves out, and
    /// has no value for sure then, but not that of the nearest vertex.
    pub is_surely_outside: bool,
}

/// Looks places up in a [`Triangulation`], one after the other: faster when each is near
/// the one before. Every thread has its own.
#[derive(Debug)]
pub struct Lookup<'t> {
    of: &'t Triangulation,
    cursor: Option<(&'t Triangles, delaunay::Cursor<'t>)>,
}

impl Triangulation {
    /// The bytes that it holds for each point. Points that all lie on the hull, as on a
    /// circle, take 22 more, which no estimate can know before they are read.
    pub(crate) const PER_POINT: f64 = 70.0;
    /// Those that it takes beside while it is made: the places of the points in the
    /// cloud, until their values are read, and before them the numbers of the hull while
    /// it grows, without the values.
    pub(crate) const MAKING: f64 = 4.0;

    /// The triangulation of the points of a cloud that `mask` has, with the values of
    /// `attribute`.
    fn new(
        cloud: &PointCloud,
        mask: Option<&Mask>,
        attribute: &str,
        max_edge: f64,
        known: Known,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Self, delaunay::Error> {
        let columns = [cloud.x(), cloud.y(), cloud.z()];
        let scaling = cloud.schema().coordinates();
        let values = Values::new(cloud, attribute);
        let ties = |a: u32, b: u32| values.ties(a, b);
        let shape = match Delaunay::with_ties(columns, scaling, mask, &ties, stop)? {
            Some(mut delaunay) => {
                let places = delaunay.renumber();
                let locator = Locator::new(delaunay, stop)?;
                Shape::Triangles(Box::new(Triangles {
                    covered: locator
                        .delaunay()
                        .hull_sides(|ends| known.covers_left(ends)),
                    locator,
                    values: values.all(&places),
                }))
            }
            None => {
                let plane = Plane::new(scaling[0], scaling[1]).map_err(delaunay::Error::from)?;
                let places = on_a_line(columns, scaling, &plane, mask, &values);
                if places.is_empty() {
                    Shape::NoPoint
                } else {
                    let site =
                        |&p: &u32| plane.site(columns[0][p as usize], columns[1][p as usize]);
                    Shape::NoTriangle {
                        plane,
                        sites: places.iter().map(site).collect(),
                        values: values.all(&places),
                    }
                }
            }
        };
        Ok(Self {
            shape,
            max_edge,
            known,
        })
    }

    /// That of a chunk without points.
    fn empty(max_edge: f64, known: Known) -> Self {
        let shape = Shape::NoPoint;
        Self {
            shape,
            max_edge,
            known,
        }
    }

    /// Whether no triangle of all points that holds this place counts, when none of the
    /// chunk does: under a `max_edge` above 0 its corners would lie within that of the
    /// place, the chunk would have read them, and a triangle of all points whose corners
    /// it read is one of its own, unless it has points that are none of all (AL-3).
    fn has_none(&self, x: f64, y: f64) -> bool {
        self.known.is_everything()
            || (self.max_edge > 0.0
                && self.known.has_no_other()
                && self.known.covers_disc(x, y, self.max_edge))
    }

    /// Whether no point of the chunk matched the filter.
    pub fn is_empty(&self) -> bool {
        matches!(self.shape, Shape::NoPoint)
    }

    /// Whether there are triangles; not with fewer than three places, nor when all are
    /// on one line.
    pub fn has_triangles(&self) -> bool {
        matches!(self.shape, Shape::Triangles(_))
    }

    /// The vertices, each with its X, its Y and its value: one for each place that has
    /// points, the highest of them (D249, D336), in no order that means something. Those of a
    /// chunk without triangles are here too.
    pub fn vertices(&self) -> impl ExactSizeIterator<Item = [f64; 3]> + '_ {
        let (plane, sites, values): (Option<&Plane>, &[Site], &[f64]) = match &self.shape {
            Shape::NoPoint => (None, &[], &[]),
            Shape::NoTriangle {
                plane,
                sites,
                values,
            } => (Some(plane), sites, values),
            Shape::Triangles(all) => {
                let delaunay = all.locator.delaunay();
                (Some(delaunay.plane()), delaunay.kept(), &all.values)
            }
        };
        sites.iter().zip(values).map(move |(&site, &value)| {
            let [x, y] = plane.map_or([f64::NAN; 2], |plane| plane.coordinates(site));
            [x, y, value]
        })
    }

    /// What the chunk knows of the plane, for the shapes of whoever takes it: the circle
    /// to the nearest vertex of ST-13.
    pub fn known(&self) -> &Known {
        &self.known
    }

    /// Looks places up, for one thread.
    pub fn lookup(&self) -> Lookup<'_> {
        let cursor = match &self.shape {
            Shape::Triangles(all) => Some((&**all, all.locator.cursor())),
            _ => None,
        };
        Lookup { of: self, cursor }
    }
}

impl Lookup<'_> {
    /// What the triangulation says of the place of these coordinates.
    pub fn find(&mut self, x: f64, y: f64) -> Found {
        let (known, max_edge) = (&self.of.known, self.of.max_edge);
        let nothing = |is_surely_outside: bool| Found {
            value: None,
            is_sure: is_surely_outside || self.of.has_none(x, y),
            is_outside: true,
            is_surely_outside,
        };
        let Some((all, cursor)) = &mut self.cursor else {
            return nothing(known.is_everything());
        };
        let delaunay = all.locator.delaunay();
        let Some(place) = delaunay.plane().place(x, y) else {
            return nothing(known.is_everything());
        };
        let position = cursor.find(place);
        if position.is_outside() {
            let is_beyond = || delaunay.is_beyond(position, place, &all.covered);
            return nothing(known.is_everything() || is_beyond());
        }
        let is_sure = |triangle: u32| {
            known.is_everything() || {
                let circle = delaunay.circle(triangle);
                known.covers_disc(circle.x, circle.y, circle.radius)
            }
        };
        let keeps = |triangle: u32| delaunay.keeps(triangle, max_edge);
        let (is_outside, is_surely_outside) = (false, false);
        if let Some(triangle) = delaunay.holds(position, keeps) {
            let value = |point: u32| all.values[point as usize];
            let value = delaunay.interpolate(position, place, |t| t == triangle, value);
            return Found {
                value: value.filter(|value| value.is_finite()),
                is_sure: is_sure(triangle),
                is_outside,
                is_surely_outside,
            };
        }
        // None of those that hold it counts. All of them have to be there in a
        // triangulation of all points, and nothing beside them: on the hull something
        // could be.
        let mut are_sure = true;
        delaunay.holds(position, |triangle| {
            let is_within = || delaunay.neighbours(triangle).iter().all(Option::is_some);
            are_sure &= is_sure(triangle) && (known.is_everything() || is_within());
            false
        });
        Found {
            value: None,
            is_sure: are_sure || self.of.has_none(x, y),
            is_outside,
            is_surely_outside,
        }
    }
}

/// The values of an attribute in a cloud. One that is not there, or has no value, reads
/// as 0 (DM-6).
struct Values<'c> {
    cloud: &'c PointCloud,
    column: Option<AttributeId>,
}

impl<'c> Values<'c> {
    fn new(cloud: &'c PointCloud, attribute: &str) -> Self {
        let column = cloud.schema().find(attribute);
        Self { cloud, column }
    }

    fn of(&self, point: u32) -> f64 {
        let mut value = [0.0];
        match self.column {
            Some(column) if (self.cloud.read_f64(column, point as usize, &mut value)).is_ok() => {
                value[0]
            }
            _ => 0.0,
        }
    }

    /// Which of two points at one place and one height counts before the other: that
    /// with the larger value, and one with a number before one without (D336).
    fn ties(&self, a: u32, b: u32) -> Ordering {
        let (a, b) = (self.of(a), self.of(b));
        (a.is_nan().cmp(&b.is_nan())).then_with(|| match a.is_nan() {
            true => Ordering::Equal,
            // It tells the two zeros apart.
            false => b.total_cmp(&a),
        })
    }

    /// Those of the points at these places of the cloud.
    fn all(&self, places: &[u32]) -> Vec<f64> {
        const WORK: usize = 1 << 14;
        let mut values = vec![0.0; places.len()];
        let blocks = values.par_chunks_mut(WORK).zip(places.par_chunks(WORK));
        blocks.for_each(|(values, places)| {
            for (value, &place) in values.iter_mut().zip(places) {
                *value = self.of(place);
            }
        });
        values
    }
}

/// The points that count of those that make no triangle, by the rule of the
/// triangulation: for each place the highest (D249), of these the one that `values`
/// puts first (D336).
fn on_a_line(
    [x, y, z]: [&[i32]; 3],
    scaling: [Scaling; 3],
    plane: &Plane,
    mask: Option<&Mask>,
    values: &Values<'_>,
) -> Vec<u32> {
    let mut all: Vec<u32> = match mask {
        None => (0..x.len() as u32).collect(),
        Some(mask) => mask.iter().map(|point| point as u32).collect(),
    };
    let site = |p: u32| plane.site(x[p as usize], y[p as usize]);
    // The highest first.
    let height = |p: u32| match z[p as usize] {
        z if scaling[2].scale() < 0.0 => z,
        z => !z,
    };
    all.par_sort_unstable_by(|&p, &q| {
        let by_place = (site(p), height(p)).cmp(&(site(q), height(q)));
        by_place
            .then_with(|| values.ties(p, q))
            .then_with(|| p.cmp(&q))
    });
    all.dedup_by_key(|p| site(*p));
    all.shrink_to_fit();
    all
}

impl Connectable for Triangulation {
    fn kind(&self) -> ProductKind {
        ProductKind::Triangulation
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        None
    }

    fn held(&self) -> usize {
        size_of::<Self>()
            + match &self.shape {
                Shape::NoPoint => 0,
                Shape::NoTriangle { sites, values, .. } => {
                    sites.capacity() * size_of::<Site>() + values.capacity() * size_of::<f64>()
                }
                Shape::Triangles(all) => {
                    size_of::<Triangles>()
                        + all.locator.held()
                        + all.values.capacity() * size_of::<f64>()
                        + all.covered.held()
                }
            }
    }
}

/// The longer step of X and Y.
fn step(cloud: &PointCloud) -> f64 {
    let [x, y, _] = cloud.schema().coordinates();
    x.scale().abs().max(y.scale().abs())
}

/// How far from z 0 the points of a cloud were read, before a matrix moved them, at most.
fn highest(cloud: &PointCloud, moved: &Matrix) -> f64 {
    let Some(back) = moved.inverse() else {
        return 0.0;
    };
    let scaling = cloud.schema().coordinates();
    let all = [cloud.x(), cloud.y(), cloud.z()];
    let ends: [[f64; 2]; 3] = std::array::from_fn(|axis| {
        let ends = [all[axis].par_iter().min(), all[axis].par_iter().max()];
        ends.map(|end| scaling[axis].coordinate(end.copied().unwrap_or(0)))
    });
    // The corners of the box of the points.
    let corners = (0..8).map(|k| [ends[0][k & 1], ends[1][(k >> 1) & 1], ends[2][k >> 2]]);
    let heights = corners.map(|corner| back.point(corner)[2].abs());
    heights.fold(0.0, f64::max)
}

/// What the run is told: one that was asked to stop has no defect of its own.
fn of_run(error: delaunay::Error) -> Error {
    match error {
        delaunay::Error::Stopped => Error::Stopped,
        error => Error::Stage(Box::new(error)),
    }
}

/// What is said before a run of several chunks when an earlier stage has a rule for each
/// chunk, a threshold (D254), a cloth or a densification (D256): what it does to the points is then no
/// matter of the buffer, and differs in cells that are called sure (ST-11).
pub(super) fn by_chunk(setup: &Setup<'_, '_>) -> Option<String> {
    let pipeline = setup.plan().pipeline();
    if !setup.is_taken() || pipeline.catalog().independent_files || setup.plan().chunks().len() < 2
    {
        return None;
    }
    let mut names: Vec<_> = pipeline.stages()[..setup.index()]
        .iter()
        .map(Stage::operation)
        .filter(|of| {
            matches!(
                of,
                Operation::ClassifyWithSor { .. }
                    | Operation::ClassifyWithCsf { .. }
                    | Operation::ClassifyWithPtd { .. }
            )
        })
        .map(|of| format!("'{}'", of.algoname()))
        .collect();
    names.dedup();
    let names = match &names[..] {
        [] => return None,
        names => names.join(" and "),
    };
    Some(format!(
        "{}: {names} before it decides for each chunk by itself, so that values of the \
         triangulation can differ from those of a run in one chunk, whatever the `buffer`; no \
         warning counts these",
        setup.name()
    ))
}

/// The stage. It does nothing when no stage takes what it makes.
pub(super) struct Triangulate<'p> {
    stage: &'p Stage,
    is_taken: bool,
    attribute: &'p str,
    max_edge: f64,
    chunks: &'p plan::Chunks,
    /// Whether each file is a run of its own.
    is_independent: bool,
    /// The matrix from what was read to the points here, and those that it is made of.
    moved: Option<Matrix>,
    matrices: Vec<Matrix>,
    /// How far from the edge of what a chunk reads the points can be wrong.
    judged: f64,
}

impl<'p> Triangulate<'p> {
    pub(super) fn new(setup: &Setup<'p, '_>, max_edge: f64, attribute: &'p str) -> Self {
        let pipeline = setup.plan().pipeline();
        let before = 0..setup.index();
        Self {
            stage: setup.stage(),
            is_taken: setup.is_taken(),
            attribute,
            max_edge,
            chunks: setup.plan().chunks(),
            is_independent: pipeline.catalog().independent_files,
            moved: setup.moved(),
            matrices: before
                .filter_map(|at| pipeline.moves_by(at).copied())
                .collect(),
            judged: setup.plan().judged(setup.index()),
        }
    }

    /// What a chunk knows, for coordinates with steps of at most `step`, and points read
    /// at most `highest` from z 0.
    fn known(&self, chunk: &StageChunk<'_>, step: f64, highest: f64) -> Known {
        let of = (self.chunks, chunk.plan());
        match self.is_independent {
            true => Known::everything(),
            false => {
                let moved = (self.moved, &self.matrices[..]);
                Known::new(of.0, of.1, moved, step, highest, self.judged)
            }
        }
    }
}

impl Execute for Triangulate<'_> {
    type State = Option<Triangulation>;
    type Part = Option<Triangulation>;
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<Self::State, Error> {
        Ok(None)
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Self::Part, Error> {
        if !self.is_taken {
            return Ok(None);
        }
        let cloud: &PointCloud = points;
        let filter = self.stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        let highest = self.moved.map_or(0.0, |moved| highest(cloud, &moved));
        let known = self.known(chunk, step(cloud), highest);
        let runner = chunk.runner();
        let made = Triangulation::new(
            cloud,
            matched.as_ref(),
            self.attribute,
            self.max_edge,
            known,
            &|| runner.is_stopped(),
        );
        made.map(Some).map_err(of_run)
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut Self::State,
        part: Self::Part,
    ) -> Result<(), Error> {
        *state = part;
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, state: Self::State) -> Result<(), Error> {
        if !self.is_taken {
            return Ok(());
        }
        let empty = || Triangulation::empty(self.max_edge, self.known(chunk, 0.0, 0.0));
        chunk.give(state.unwrap_or_else(empty))
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
