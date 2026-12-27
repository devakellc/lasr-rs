//! `triangulate` (ST-11): the triangles of the points of a chunk, for the stages that
//! take their values (ST-12, ST-13).
//!
//! A run in one chunk makes triangles across a gap between files, and a raster of them
//! has values there. In a run by file no chunk has the cells of the gap: they stay
//! without data (D354).

mod heights;

use std::cmp::Ordering;
use std::sync::Arc;

use lasrust_algo::delaunay::{self, Delaunay, HullSides, Locator};
use lasrust_algo::plane::{Plane, Site};
use lasrust_algo::{Mask, Matrix, Motion};
use lasrust_core::attribute::canonical;
use lasrust_core::vector::GeometryType;
use lasrust_core::{AttributeId, Owner, PointCloud, RasterView, Scaling, Whose};

use rayon::prelude::*;

use super::mesh::{self, Own, Unsure};
use super::words::{Nothing, Seen};
use super::{Refused, hulls};
use crate::engine::{Connectable, Execute, Needs, Setup, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::pipeline::{Operation, ProductKind, Stage};
use crate::plan::{self, Known};
use crate::result::StageResult;
use crate::runner::{Error, Ordered};
use crate::vectors::{ChunkVectors, VectorOutput, VectorsOfChunk};

pub use heights::Heights;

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
        /// Those that the chunk owns, by their places in `values`: in each [`Share`].
        owned: [Mask; 2],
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
    /// The vertices that the chunk owns, by the same places: in each [`Share`].
    owned: [Mask; 2],
    /// Those that no chunk owns.
    unowned: [Mask; 2],
}

/// Which triangles of a chunk are its own where queries overlap. Without queries both are
/// the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Share {
    /// For a file of the run: one that several queries own is of the first (D420).
    OfRun,
    /// For a file of its own: those that its query has alone, whatever others there are
    /// (D423).
    OfQuery,
}

impl Share {
    /// That of what a stage writes.
    pub(super) fn of(vectors: &VectorOutput) -> Self {
        match vectors.is_of_run() {
            true => Self::OfRun,
            false => Self::OfQuery,
        }
    }

    fn whose(self, owner: Owner) -> Whose {
        match self {
            Self::OfRun => owner.of_run(),
            Self::OfQuery => owner.of_query(),
        }
    }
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
    pub(crate) const PER_POINT: f64 = 70.5;
    /// Those that it takes beside while it is made: the places of the points in the
    /// cloud, until their values are read, and before them the numbers of the hull while
    /// it grows, without the values.
    pub(crate) const MAKING: f64 = 4.0;

    /// The triangulation of the points of a cloud that `mask` has, with the values of
    /// `attribute`; and the places in the cloud of the points that count.
    fn new(
        cloud: &PointCloud,
        mask: Option<&Mask>,
        attribute: &str,
        max_edge: f64,
        known: Known,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Self, Vec<u32>), delaunay::Error> {
        let columns = [cloud.x(), cloud.y(), cloud.z()];
        let scaling = cloud.schema().coordinates();
        let values = Values::new(cloud, attribute);
        let ties = |a: u32, b: u32| values.ties(a, b);
        // Which of the vertices at these places of the cloud, some beside others, are whose.
        let of = |places: &[u32], shared: &[[u32; 2]], which: Whose| {
            [Share::OfRun, Share::OfQuery].map(|share| {
                Mask::from_fn(places.len(), |vertex| {
                    let point = places[vertex];
                    let from = shared.partition_point(|&[counts, _]| counts < point);
                    let beside = shared[from..].iter().take_while(|pair| pair[0] == point);
                    let beside = beside.map(|pair| owner(cloud, pair[1]));
                    share.whose(beside.fold(owner(cloud, point), Owner::or)) == which
                })
            })
        };
        let (shape, places) = match Delaunay::with_ties(columns, scaling, mask, &ties, stop)? {
            Some(mut delaunay) => {
                let shared = shared(cloud, delaunay.left_out());
                let places = delaunay.renumber();
                let locator = Locator::new(delaunay, stop)?;
                let owned = of(&places, &shared, Whose::Own);
                let unowned = of(&places, &shared, Whose::Nobody);
                let shape = Shape::Triangles(Box::new(Triangles {
                    covered: locator
                        .delaunay()
                        .hull_sides(|ends| known.covers_left(ends)),
                    locator,
                    values: values.all(&places),
                    owned,
                    unowned,
                }));
                (shape, places)
            }
            None => {
                let plane = Plane::new(scaling[0], scaling[1]).map_err(delaunay::Error::from)?;
                let places = on_a_line(columns, scaling, &plane, mask, &values);
                let shape = if places.is_empty() {
                    Shape::NoPoint
                } else {
                    let site =
                        |&p: &u32| plane.site(columns[0][p as usize], columns[1][p as usize]);
                    Shape::NoTriangle {
                        plane,
                        sites: places.iter().map(site).collect(),
                        values: values.all(&places),
                        // Of a place with several points that of one: nothing is made
                        // of these, and they are only counted.
                        owned: of(&places, &[], Whose::Own),
                    }
                };
                (shape, places)
            }
        };
        let made = Self {
            shape,
            max_edge,
            known,
        };
        Ok((made, places))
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

    /// Whether a triangle counts under the `max_edge`.
    pub(super) fn keeps_any(&self) -> bool {
        let Shape::Triangles(all) = &self.shape else {
            return false;
        };
        let delaunay = all.locator.delaunay();
        let each = (0..delaunay.len() as u32).into_par_iter();
        each.any(|triangle| delaunay.keeps(triangle, self.max_edge))
    }

    /// The vertices, each with its X, its Y and its value: one for each place that has
    /// points, the highest of them (D249, D336), in no order that means something. Those of a
    /// chunk without triangles are here too.
    pub fn vertices(&self) -> impl ExactSizeIterator<Item = [f64; 3]> + '_ {
        let (plane, sites, values) = self.places();
        sites.iter().zip(values).map(move |(&site, &value)| {
            let [x, y] = plane.map_or([f64::NAN; 2], |plane| plane.coordinates(site));
            [x, y, value]
        })
    }

    /// The triangles that count and that the chunk owns: those of which it owns the first
    /// corner, by X and then Y, of the corners that a chunk owns (ST-33, D388).
    pub(super) fn own(&self, share: Share) -> Own<'_> {
        let of = match &self.shape {
            Shape::Triangles(all) => Some(&**all),
            _ => None,
        };
        let are_own = of.map_or_else(Vec::new, |all| {
            let delaunay = all.locator.delaunay();
            let [owned, unowned] = [&all.owned, &all.unowned].map(|of| &of[share as usize]);
            let is_own = |triangle: u32| {
                let mut corners = delaunay.points(triangle);
                corners.sort_unstable_by_key(|&corner| delaunay.kept()[corner as usize]);
                let mut corners = corners.into_iter().map(|corner| corner as usize);
                let first = corners.find(|&corner| !unowned.contains(corner));
                first.is_some_and(|first| owned.contains(first))
                    && delaunay.keeps(triangle, self.max_edge)
            };
            // Of a known length, so that they are gathered in their place.
            let mut are_own = vec![false; delaunay.len()];
            let each = are_own.par_iter_mut().enumerate();
            each.for_each(|(triangle, own)| *own = is_own(triangle as u32));
            are_own
        });
        let is_unsure = |&(triangle, &is_own): &(usize, &bool)| {
            let circle = |all: &Triangles| all.locator.delaunay().circle(triangle as u32);
            let circle = of.filter(|_| is_own).map(circle);
            circle.is_some_and(|c| !self.known.covers_disc(c.x, c.y, c.radius))
        };
        let unsure = match self.known.is_everything() {
            true => Unsure::default(),
            false => Unsure {
                triangles: are_own.par_iter().enumerate().filter(is_unsure).count() as u64,
                corners: self.open_corners(share),
            },
        };
        Own::new(
            of.map(|all| (all.locator.delaunay(), &all.values[..])),
            are_own,
            unsure,
        )
    }

    /// How many vertices the chunk owns that lie on its hull and beyond which there can be
    /// points that it did not read: triangles of these can be missing.
    fn open_corners(&self, share: Share) -> u64 {
        let is_open = |at: [f64; 2]| !self.has_none(at[0], at[1]);
        let count = match &self.shape {
            Shape::NoPoint => 0,
            Shape::NoTriangle {
                plane,
                sites,
                owned,
                ..
            } => {
                let vertices = owned[share as usize].iter();
                let open = vertices.filter(|&v| is_open(plane.coordinates(sites[v])));
                open.count()
            }
            Shape::Triangles(all) => {
                let delaunay = all.locator.delaunay();
                let count = delaunay.hull().len();
                let is_open = |&(place, vertex): &(usize, u32)| {
                    // The sides to the next one and from the one before.
                    let sides = [place, (place + count - 1) % count];
                    all.owned[share as usize].contains(vertex as usize)
                        && !sides.iter().all(|&side| all.covered.has(side))
                        && is_open(
                            delaunay
                                .plane()
                                .coordinates(delaunay.kept()[vertex as usize]),
                        )
                };
                delaunay.hull().enumerate().filter(is_open).count()
            }
        };
        count as u64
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
pub(super) struct Values<'c> {
    cloud: &'c PointCloud,
    column: Option<AttributeId>,
}

impl<'c> Values<'c> {
    pub(super) fn new(cloud: &'c PointCloud, attribute: &str) -> Self {
        let column = cloud.schema().find(attribute);
        Self { cloud, column }
    }

    pub(super) fn of(&self, point: u32) -> f64 {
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
                Shape::NoTriangle {
                    sites,
                    values,
                    owned,
                    ..
                } => {
                    sites.capacity() * size_of::<Site>()
                        + values.capacity() * size_of::<f64>()
                        + 2 * owned[0].len().div_ceil(8)
                }
                Shape::Triangles(all) => {
                    size_of::<Triangles>()
                        + all.locator.held()
                        + all.values.capacity() * size_of::<f64>()
                        + all.covered.held()
                        + 4 * all.owned[0].len().div_ceil(8)
                }
            }
    }
}

/// Which chunk owns a point of a cloud. One of the buffer that does not say it is of none:
/// there is no other chunk then.
fn owner(cloud: &PointCloud, point: u32) -> Owner {
    let point = point as usize;
    let of_flag = || match cloud.is_buffered(point) {
        true => Owner::of_both(Whose::Nobody),
        false => Owner::of_both(Whose::Own),
    };
    cloud.owners().map_or_else(of_flag, |owners| owners[point])
}

/// The points that count at places with others whose owner is another, each with one of
/// those, in the order of their numbers. `left_out` has each point that does not count with
/// the one that does.
fn shared(cloud: &PointCloud, left_out: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let differ = |&&[out, counts]: &&[u32; 2]| owner(cloud, out) != owner(cloud, counts);
    let mut shared = Vec::with_capacity(left_out.iter().filter(differ).count());
    shared.extend(
        left_out
            .iter()
            .filter(differ)
            .map(|&[out, counts]| [counts, out]),
    );
    shared.sort_unstable();
    shared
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

/// The triangles of a chunk, and the heights of their points for the output when the
/// values are others.
pub(super) struct Made {
    triangulation: Triangulation,
    heights: Option<Vec<f64>>,
}

/// The stage. It does nothing when no stage takes what it makes and it has no output.
/// What is said before a run of several chunks when an earlier stage has a rule for each
/// chunk, a threshold (D254), a cloth or a densification (D256): what it does to the points is then no
/// matter of the buffer, and differs in cells that are called sure (ST-11).
pub(super) fn by_chunk(setup: &Setup<'_, '_>) -> Option<String> {
    let pipeline = setup.plan().pipeline();
    let chunks = setup.plan().chunks();
    // Files that are run alone have several only when they were split.
    let is_alone = pipeline.catalog().independent_files && !chunks.has_pieces();
    if !setup.is_taken() || is_alone || chunks.len() < 2 {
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
    /// The file of its triangles (ST-34).
    vectors: Option<VectorOutput>,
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
    /// Whether they went to another CRS, behind which no triangle is as it was.
    is_reprojected: bool,
    /// How far from the edge of what a chunk reads the points can be wrong.
    judged: f64,
    nothing: Nothing<'p>,
}

impl<'p> Triangulate<'p> {
    pub(super) fn new(
        setup: &Setup<'p, '_>,
        max_edge: f64,
        attribute: &'p str,
        warnings: &mut Vec<String>,
    ) -> Result<Self, Refused> {
        let vectors = hulls::output(setup, GeometryType::MultiPolygon, true, warnings)?;
        let pipeline = setup.plan().pipeline();
        let before = 0..setup.index();
        Ok(Self {
            vectors,
            stage: setup.stage(),
            is_taken: setup.is_taken(),
            attribute,
            max_edge,
            chunks: setup.plan().chunks(),
            is_independent: pipeline.catalog().independent_files,
            moved: setup.moved().and_then(Motion::matrix).copied(),
            is_reprojected: setup.moved().is_some_and(|moved| moved.matrix().is_none()),
            matrices: before
                .filter_map(|at| pipeline.moves_by(at).copied())
                .collect(),
            judged: setup.plan().judged(setup.index()),
            nothing: Nothing::new(setup),
        })
    }

    /// What its chunks see of the points.
    pub(super) fn seen(&self) -> Arc<Seen> {
        self.nothing.seen()
    }

    /// Whether anybody wants the triangles.
    fn is_wanted(&self) -> bool {
        self.is_taken || self.vectors.is_some()
    }

    /// Writes the triangles that a chunk owns, and says how many are not sure.
    fn write(
        &self,
        chunk: &StageChunk<'_>,
        vectors: &VectorOutput,
        made: &Made,
    ) -> Result<(VectorsOfChunk, Unsure), Error> {
        let runner = chunk.runner();
        let own = runner.compute(|| made.triangulation.own(Share::of(vectors)))?;
        let unsure = own.unsure();
        let mut state = ChunkVectors::default();
        let mut meshes = runner.compute(|| own.meshes(made.heights.as_deref()))?;
        while let Some(mesh) = runner.compute(|| meshes.next())? {
            vectors.add(chunk, &mut state, vec![hulls::feature(mesh)])?;
        }
        Ok((vectors.end(chunk, state)?, unsure))
    }

    /// What a chunk knows, for coordinates with steps of at most `step`, and points read
    /// at most `highest` from z 0.
    fn known(&self, chunk: &StageChunk<'_>, step: f64, highest: f64) -> Known {
        let of = (self.chunks, chunk.plan());
        match self.is_independent && of.1.piece().is_none() {
            true => Known::everything(),
            false if self.is_reprojected => Known::reprojected(of.0, of.1, self.judged),
            false => {
                let moved = (self.moved, &self.matrices[..]);
                Known::new(of.0, of.1, moved, step, highest, self.judged)
            }
        }
    }
}

impl Execute for Triangulate<'_> {
    type State = Option<Made>;
    type Part = Option<Made>;
    type Output = Option<(VectorsOfChunk, Unsure)>;
    type Sum = hulls::Sum;

    fn needs(&self, threads: usize) -> Needs {
        let of =
            |vectors: &VectorOutput| vectors.needs(threads, mesh::POSITIONS).and(mesh::FEATURE);
        self.vectors.as_ref().map_or_else(Needs::default, of)
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let prepare = |vectors: &mut VectorOutput| vectors.prepare(files);
        self.vectors.as_mut().map_or(Ok(()), prepare)
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        self.vectors.as_ref()?.sink()
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<Self::State, Error> {
        Ok(None)
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Self::Part, Error> {
        if !self.is_wanted() {
            return Ok(None);
        }
        let cloud: &PointCloud = points;
        if chunk.keeps_owners() && cloud.owners().is_none() {
            return Err(Error::Misused("points that do not say whose they are"));
        }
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
        let (triangulation, places) = made.map_err(of_run)?;
        let is_height = self.attribute == canonical::Z;
        let heights = (self.vectors.is_some() && !is_height)
            .then(|| Values::new(cloud, canonical::Z).all(&places));
        Ok(Some(Made {
            triangulation,
            heights,
        }))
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

    fn end(&self, chunk: &StageChunk<'_>, state: Self::State) -> Result<Self::Output, Error> {
        if !self.is_wanted() {
            return Ok(None);
        }
        let made = state.unwrap_or_else(|| Made {
            triangulation: Triangulation::empty(self.max_edge, self.known(chunk, 0.0, 0.0)),
            heights: None,
        });
        let vectors = self.vectors.as_ref();
        let written = vectors.map(|vectors| self.write(chunk, vectors, &made));
        let written = written.transpose()?;
        if self.is_taken {
            let of = &made.triangulation;
            chunk.runner().compute(|| self.nothing.triangles(of))?;
            chunk.give(made.triangulation)?;
        }
        Ok(written)
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut Self::Output) -> Result<(), Error> {
        match (&self.vectors, output) {
            (Some(vectors), Some((written, _))) => vectors.commit(written),
            _ => Ok(()),
        }
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut Self::Sum,
        _: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error> {
        self.nothing.ended(output.is_some());
        match &self.vectors {
            Some(vectors) => sum.join(run, vectors, output.flatten()),
            None => Ok(()),
        }
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Self::Sum) -> Result<(), Error> {
        self.nothing.warn(run);
        match &self.vectors {
            Some(vectors) => sum.finish(run, vectors),
            None => Ok(()),
        }
    }

    fn result(&self, run: &StageRun<'_>, sum: Self::Sum) -> Result<Option<StageResult>, Error> {
        let Some(vectors) = &self.vectors else {
            return Ok(None);
        };
        let files = sum.files(run, vectors, self.chunks.larger_buffer())?;
        Ok(Some(StageResult::Vectors {
            key: "triangulate",
            files,
        }))
    }
}

#[cfg(test)]
mod tests;
