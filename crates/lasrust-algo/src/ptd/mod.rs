//! Ground points by progressive densification of a triangulation, for
//! `classify_with_ptd` (P. Axelsson, 2000).
//!
//! Ported from lasR's `src/vendor/ptd/PTD.cpp` at commit c16f7aa9, Copyright (c)
//! 2026 Jean-Romain Roussel, MIT, on the triangulation of [`incremental`] and
//! the index of [`crate::index`].
//!
//! 1. Of the points in each square cell of side `spacing` the lowest is a
//!    candidate, the others are never ground.
//! 2. The lowest candidate in each cell of side `res`, for two grids half a cell
//!    apart, is a seed.
//! 3. A ring of virtual points lies `buffer` around the points, each about `res`
//!    from the next and as high as the nearest seed. It and the seeds are
//!    triangulated.
//! 4. The candidates are looked at from the lowest to the highest. One that lies
//!    nearer than `distance` to the plane of the triangle below or above it, and
//!    that is seen from none of its corners at `angle` or more from the plane, is
//!    ground and goes into the triangulation at once. This is done over and over,
//!    `max_iter` times at most, until a pass adds fewer than one point to 2,000.
//! 5. A vertex of the triangulation that is more than `outlier` away from a plane
//!    that most of the vertices around it share is an outlier. This is done twice.
//!
//! # The order decides
//!
//! What is ground depends on what went in before (AL-7 of the specification),
//! the planes that are tried for outliers on random numbers, and these on the
//! number of a vertex. All of this is as in lasR on one thread, so that the
//! classes can be compared (D257, D286). The order of the candidates is that of
//! `std::sort` by height alone, over candidates in the order of their cells, and
//! is a function of the candidates; of points of one height in a cell of `spacing`
//! the first in the cloud is the candidate. The result does not depend on the
//! number of threads.
//!
//! Where it is not lasR's to the last point:
//!
//! - Four points on one circle are triangulated by the rule of
//!   [`plane`](crate::plane), where lasR keeps what came first.
//! - A candidate is left out of a pass only when no triangle around it changed
//!   since it was looked at (V322).
//! - Vertices at the same distance from another are its neighbours in the order of
//!   their numbers; in lasR the shape of the index decides.
//! - The first seed is classified as the others (V335).

mod like_cpp;

use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use lasrust_core::{BoundingBox, Scaling};
use rayon::prelude::*;

use crate::delaunay::incremental::{self, Incremental, Insertion, OUTER};
use crate::index::{KdTree, Points};
use crate::mask::Mask;
use crate::plane::{Plane, ScalesApart, Site};
use like_cpp::{Mt19937, sort};

/// The most virtual points along a side of the ring, so that a stray point far
/// away does not decide the memory: with a `res` of 50 m the sides have 50 km.
const MOST_ON_SIDE: f64 = 1000.0;
/// The points of a ring with so many on each side.
const MOST_VIRTUAL: usize = 4 * MOST_ON_SIDE as usize;

/// How many vertices around it say whether one is an outlier.
const AROUND: usize = 12;

/// How many planes are tried.
const PLANES: usize = 25;

const NONE: u32 = u32::MAX;

/// The parameters of `classify_with_ptd`. Lengths are in the unit of the
/// coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    /// The farthest that a point lies from the plane of its triangle. Above 0.
    pub distance: f64,
    /// The largest angle, in degrees, between that plane and the ways from the
    /// corners to the point. From 0 to 90.
    pub angle: f64,
    /// The side of the cells of the seeds: larger than the largest building.
    /// Above 0.
    pub res: f64,
    /// The side of the cells of the candidates. Triangles whose longest side, in
    /// space, is shorter are not refined. Above 0.
    pub spacing: f64,
    /// How far the ring of virtual points is from the points. With 0 there is
    /// none, and points beyond the seeds are not looked at.
    pub buffer: f64,
    /// The most passes over the candidates. With 0 the seeds are the ground, and no
    /// outlier is looked for.
    pub max_iter: u32,
    /// Outliers lie farther than this from the plane of the vertices around them, in
    /// the unit of the heights. Above 0. lasR has 0.75 whatever the unit (V346).
    pub outlier: f64,
}

impl Default for Parameters {
    /// The defaults of lasR's stage.
    fn default() -> Self {
        Self {
            distance: 1.0,
            angle: 30.0,
            res: 50.0,
            spacing: 0.25,
            buffer: 30.0,
            max_iter: 50,
            outlier: 0.75,
        }
    }
}

/// Why points cannot be classified.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A parameter that no result can be computed with.
    Parameter {
        /// Its name.
        name: &'static str,
        /// What it is.
        value: f64,
        /// What it has to be.
        needs: &'static str,
    },
    /// The scales of X and Y are not of one kind.
    ScalesApart(ScalesApart),
    /// More points than [`incremental::MAX_POINTS`].
    TooManyPoints {
        /// How many.
        points: usize,
    },
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter { name, value, needs } => {
                write!(f, "\"{name}\" is {value} and has to be {needs}")
            }
            Self::ScalesApart(error) => error.fmt(f),
            Self::TooManyPoints { points } => write!(
                f,
                "{points} points are too many for a triangulation, which takes {}",
                incremental::MAX_POINTS
            ),
            Self::Stopped => f.write_str("the search for the ground was stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// The points that got a class, by their places in the cloud, in ascending order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classes {
    /// The ground points.
    pub ground: Vec<u32>,
    /// The outliers, which are ground no more.
    pub outliers: Vec<u32>,
}

/// The ground points among the points of `columns`, the stored X, Y and Z of a
/// cloud with the scales `scaling`, or among those that `mask` has. The ring lies
/// around all points of the columns, those that `mask` leaves out included, as in
/// lasR.
///
/// A point whose X or Y is stored as the least or the greatest `i32` is never
/// ground.
///
/// Many points take minutes, so `stop` is asked every few milliseconds, by any of the
/// threads and by several at a time, whether to give up (EN-45); not while the points
/// are sorted by their cells and while an index is built, which takes about a tenth of a
/// second for each million points on one thread. Once it has said so it is hardly asked
/// again.
///
/// # Errors
///
/// [`Error::Stopped`] when `stop` said so; when a parameter is out of its range, when X
/// and Y have scales that [`Plane::new`] refuses, and when there are more points than
/// [`incremental::MAX_POINTS`].
///
/// # Panics
///
/// When the columns, and the mask, are not of one length.
pub fn classify(
    columns: [&[i32]; 3],
    scaling: [Scaling; 3],
    mask: Option<&Mask>,
    parameters: &Parameters,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Classes, Error> {
    let [x, y, z] = columns;
    let same = x.len() == y.len() && x.len() == z.len();
    assert!(same, "columns of different lengths");
    assert!(
        mask.is_none_or(|m| m.len() == x.len()),
        "the mask of another cloud"
    );
    parameters.check()?;
    let stop = &Stop::new(stop);
    let plane = Plane::new(scaling[0], scaling[1]).map_err(Error::ScalesApart)?;
    let points = mask.map_or(x.len(), Mask::count);
    if points as u64 > u64::from(incremental::MAX_POINTS) || u32::try_from(x.len()).is_err() {
        return Err(Error::TooManyPoints { points });
    }
    let (Some(bounds_x), Some(bounds_y)) = (extent(x), extent(y)) else {
        return Ok(Classes::default());
    };
    let cloud = Cloud {
        columns,
        scaling,
        plane,
        bounds: [
            [bounds_x[0], bounds_y[0]].map(f64::from),
            [bounds_x[1], bounds_y[1]].map(f64::from),
        ],
    };
    let candidates = cloud.candidates(mask, parameters.spacing, stop)?;
    if candidates.is_empty() {
        return Ok(Classes::default());
    }
    let seeds = cloud.seeds(&candidates, parameters.res, stop)?;
    let mut ground = Ground::new(cloud, candidates, parameters);
    ground.start(&seeds, parameters, stop)?;
    ground.densify(parameters, stop)?;
    let outliers = if parameters.max_iter == 0 {
        vec![false; ground.vertices.len()]
    } else {
        ground.outliers(parameters, stop)?
    };
    let mut classes = Classes::default();
    for (vertex, outlier) in ground.vertices.iter().zip(outliers) {
        if vertex.point != NONE {
            let class = if outlier {
                &mut classes.outliers
            } else {
                &mut classes.ground
            };
            class.push(vertex.point);
        }
    }
    classes.ground.sort_unstable();
    classes.outliers.sort_unstable();
    Ok(classes)
}

/// The most bytes that [`classify`] holds at once for so many points within `bounds`,
/// its result included. A cell of `spacing` has one candidate, so that many points close together
/// take 32 bytes each and no more.
pub fn memory(points: u64, bounds: &BoundingBox, parameters: &Parameters) -> u64 {
    let ends = [
        [bounds.xmin(), bounds.ymin()],
        [bounds.xmax(), bounds.ymax()],
    ];
    let candidates = match Cells::new(ends, parameters.spacing, "spacing") {
        // Saturates.
        Ok(cells) => points.min((cells.count[0] * cells.count[1]) as u64),
        Err(_) => points,
    };
    // Choosing the candidates, or all that comes after. Each candidate, its
    // vertex and its name stay; beside them there are the lists of the seeds, or
    // later the neighbours and their index, which take more than the result.
    let choosing = points
        .saturating_mul(size_of::<Entry>() as u64)
        .saturating_add(candidates.saturating_mul(size_of::<Candidate>() as u64));
    let stay = size_of::<Candidate>() + size_of::<bool>() + size_of::<Vertex>() + 4;
    // More than a triangulation takes are refused before it is made.
    let candidates = candidates.min(incremental::MAX_POINTS.into());
    let vertices = candidates + MOST_VIRTUAL as u64;
    let sides = [0, 1].map(|k| ends[1][k] - ends[0][k]);
    let [columns, rows] = sides.map(|side| (side / parameters.res).ceil() + 2.0);
    // Of two grids, one in a cell at most. Saturates.
    let seeds = candidates.min((2.0 * columns * rows) as u64) + MOST_VIRTUAL as u64;
    let of_seed = size_of::<(Site, Vertex)>() + size_of::<[f64; 3]>() + 7 * 4 + 16;
    // The sites, the neighbours and what is known of outliers.
    let of_vertex = 2 * 4 + size_of::<[u32; AROUND]>() + 3;
    let looked_at = vertices * of_vertex as u64 + KdTree::<2>::bytes(vertices as usize);
    let triangles = Incremental::memory_within(vertices, sides, parameters.spacing.max(1.0));
    choosing.max(vertices * stay as u64 + triangles + looked_at.max(seeds * of_seed as u64))
}

/// Whether the caller asked to stop.
struct Stop<'a> {
    ask: &'a (dyn Fn() -> bool + Sync),
    /// Whether it said so.
    stopped: AtomicBool,
}

impl<'a> Stop<'a> {
    /// The steps of a loop after which it asks: a millisecond or two.
    const STEPS: usize = 1 << 11;

    fn new(ask: &'a (dyn Fn() -> bool + Sync)) -> Self {
        Self {
            ask,
            stopped: AtomicBool::new(false),
        }
    }

    /// Asks. What is computed from then on is thrown away.
    fn asks(&self) -> bool {
        if !self.stopped.load(Ordering::Relaxed) && (self.ask)() {
            self.stopped.store(true, Ordering::Relaxed);
        }
        self.stopped.load(Ordering::Relaxed)
    }

    fn check(&self) -> Result<(), Error> {
        if self.asks() {
            Err(Error::Stopped)
        } else {
            Ok(())
        }
    }

    /// Asks in one of [`STEPS`](Self::STEPS) steps of a loop.
    fn check_at(&self, step: usize) -> Result<(), Error> {
        if step.is_multiple_of(Self::STEPS) {
            self.check()
        } else {
            Ok(())
        }
    }

    /// The same for a loop of several threads: whether to skip what is left.
    fn skips(&self, step: usize) -> bool {
        if step.is_multiple_of(Self::STEPS) {
            self.asks()
        } else {
            self.stopped.load(Ordering::Relaxed)
        }
    }
}

impl Parameters {
    /// Whether a result can be computed with these.
    ///
    /// # Errors
    ///
    /// [`Error::Parameter`] for the first that is out of its range.
    pub fn check(&self) -> Result<(), Error> {
        check(self)
    }
}

fn check(p: &Parameters) -> Result<(), Error> {
    const ABOVE: &str = "a number above 0";
    let above = |v: f64| v > 0.0 && v.is_finite();
    let all = [
        ("distance", p.distance, above(p.distance), ABOVE),
        (
            "angle",
            p.angle,
            (0.0..=90.0).contains(&p.angle),
            "a number of degrees from 0 to 90",
        ),
        ("res", p.res, above(p.res), ABOVE),
        ("spacing", p.spacing, above(p.spacing), ABOVE),
        (
            "buffer_size",
            p.buffer,
            p.buffer >= 0.0 && p.buffer.is_finite(),
            "0 or a number above it",
        ),
        ("outlier", p.outlier, above(p.outlier), ABOVE),
    ];
    match all.into_iter().find(|&(_, _, right, _)| !right) {
        None => Ok(()),
        Some((name, value, _, needs)) => Err(Error::Parameter { name, value, needs }),
    }
}

/// The least and the greatest.
fn extent(column: &[i32]) -> Option<[i32; 2]> {
    let (least, greatest) = (column.par_iter().min()?, column.par_iter().max()?);
    Some([*least, *greatest])
}

/// The cells of lasR's `Grid`: columns from the west, rows from the north, from
/// a whole number of units on.
struct Cells {
    least: [f64; 2],
    greatest: [f64; 2],
    count: [f64; 2],
    side: f64,
}

impl Cells {
    /// `name` is that of the parameter with the side.
    fn new([least, greatest]: [[f64; 2]; 2], side: f64, name: &'static str) -> Result<Self, Error> {
        let least = least.map(f64::floor);
        let count = [0, 1].map(|k| ((greatest[k] - least[k]) / side).ceil().max(1.0));
        // Beyond this the cells have no numbers of their own.
        if count.iter().any(|&c| c > 9e15) {
            return Err(Error::Parameter {
                name,
                value: side,
                needs: "larger beside the extent of the points",
            });
        }
        Ok(Self {
            least,
            greatest: [0, 1].map(|k| least[k] + count[k] * side),
            count,
            side,
        })
    }

    /// The row and the column of a place, `None` beyond the cells.
    fn cell(&self, [x, y]: [f64; 2]) -> Option<[u64; 2]> {
        let within = |k: usize, v: f64| self.least[k] <= v && v <= self.greatest[k];
        if !(within(0, x) && within(1, y)) {
            return None;
        }
        let last = self.count.map(|c| c - 1.0);
        let column = ((x - self.least[0]) / self.side).floor().min(last[0]);
        let row = ((self.greatest[1] - y) / self.side).floor().min(last[1]);
        Some([row as u64, column as u64])
    }
}

/// A point while the candidates are chosen: its cell, its height, so that a
/// larger number is higher, and its place in the cloud.
type Entry = ([u64; 2], i32, u32);

struct Cloud<'a> {
    columns: [&'a [i32]; 3],
    scaling: [Scaling; 3],
    plane: Plane,
    /// The stored numbers of the corners of the box of all points.
    bounds: [[f64; 2]; 2],
}

/// A candidate: its height as [`Entry`] has it, and its place in the cloud.
#[derive(Clone, Copy)]
struct Candidate {
    height: i32,
    point: u32,
}

impl Cloud<'_> {
    fn site(&self, point: u32) -> Site {
        let [x, y, _] = self.columns;
        self.plane.site(x[point as usize], y[point as usize])
    }

    /// The box in coordinates.
    fn corners(&self) -> [[f64; 2]; 2] {
        // A scale below 0 turns an axis round.
        let ends = self
            .bounds
            .map(|end| [0, 1].map(|k| self.scaling[k].coordinate(end[k] as i32)));
        [f64::min, f64::max].map(|of| [0, 1].map(|k| of(ends[0][k], ends[1][k])))
    }

    /// What lasR takes from the coordinates X and Y, a whole number.
    fn middle(&self) -> [f64; 2] {
        let [least, greatest] = self.corners();
        [0, 1].map(|k| ((least[k] + greatest[k]) / 2.0).round())
    }

    /// The box, less the middle.
    fn moved(&self) -> [[f64; 2]; 2] {
        let middle = self.middle();
        self.corners().map(|c| [0, 1].map(|k| c[k] - middle[k]))
    }

    /// The place of a point, less the middle, and its height.
    fn at(&self, point: u32, middle: [f64; 2]) -> [f64; 3] {
        let of = |k: usize| self.scaling[k].coordinate(self.columns[k][point as usize]);
        [of(0) - middle[0], of(1) - middle[1], of(2)]
    }

    /// The lowest point of each cell, the lowest of all first.
    fn candidates(
        &self,
        mask: Option<&Mask>,
        spacing: f64,
        stop: &Stop<'_>,
    ) -> Result<Vec<Candidate>, Error> {
        let cells = Cells::new(self.corners(), spacing, "spacing")?;
        let down = self.scaling[2].scale() < 0.0;
        let entry = |p: usize| -> Entry {
            let [x, y, _] = self.at(p as u32, [0.0; 2]);
            let z = self.columns[2][p];
            // Every point is within: the cells are those of the box.
            let cell = cells.cell([x, y]).unwrap_or([u64::MAX; 2]);
            (cell, if down { !z } else { z }, p as u32)
        };
        let mut entries: Vec<Entry> = match mask {
            None => (0..self.columns[0].len())
                .into_par_iter()
                .map(entry)
                .collect(),
            Some(mask) => {
                let mut entries = Vec::with_capacity(mask.count());
                entries.extend(mask.iter().map(entry));
                entries
            }
        };
        stop.check()?;
        entries.par_sort_unstable();
        stop.check()?;
        entries.dedup_by_key(|&mut (cell, _, _)| cell);
        let mut candidates: Vec<Candidate> = entries
            .iter()
            .map(|&(_, height, point)| Candidate { height, point })
            .collect();
        drop(entries);
        sort(&mut candidates, |a, b| a.height < b.height, &|| stop.asks());
        stop.check()?;
        Ok(candidates)
    }

    /// The places in `candidates` of the seeds, in the order of X and then Y.
    fn seeds(
        &self,
        candidates: &[Candidate],
        res: f64,
        stop: &Stop<'_>,
    ) -> Result<Vec<u32>, Error> {
        let half = res * 0.5;
        let moved = self.moved();
        let middle = self.middle();
        let mut seeds = Vec::new();
        for by in [0.0, half] {
            let cells = Cells::new(moved.map(|c| c.map(|v| v + by)), res, "res")?;
            let mut taken = HashSet::new();
            for (i, candidate) in (0..).zip(candidates) {
                stop.check_at(i as usize)?;
                let [x, y, _] = self.at(candidate.point, middle);
                // The first in a cell is the lowest.
                if cells.cell([x, y]).is_some_and(|cell| taken.insert(cell)) {
                    seeds.push(i);
                }
            }
        }
        // No two candidates are at one place.
        let place = |&i: &u32| self.at(candidates[i as usize].point, middle);
        seeds.sort_unstable_by(|a, b| {
            let ([ax, ay, _], [bx, by, _]) = (place(a), place(b));
            ax.total_cmp(&bx).then(ay.total_cmp(&by))
        });
        seeds.dedup();
        Ok(seeds)
    }
}

/// A vertex of the triangulation.
#[derive(Clone, Copy)]
struct Vertex {
    at: [f64; 3],
    /// Its place in the cloud, or [`NONE`].
    point: u32,
}

struct Ground<'a> {
    cloud: Cloud<'a>,
    middle: [f64; 2],
    candidates: Vec<Candidate>,
    /// The candidates that went in, or never will.
    done: Vec<bool>,
    triangles: Incremental,
    /// The vertices by the numbers that lasR gives them, which start the random
    /// numbers, but without the four of the outer square.
    vertices: Vec<Vertex>,
    /// These numbers for the vertices of `triangles`.
    names: Vec<u32>,
}

impl<'a> Ground<'a> {
    fn new(cloud: Cloud<'a>, candidates: Vec<Candidate>, parameters: &Parameters) -> Self {
        let middle = cloud.middle();
        let ends = cloud
            .bounds
            .map(|end| cloud.plane.site(end[0] as i32, end[1] as i32));
        let cell = parameters.spacing.max(1.0);
        // Without room for the ring these lists would double at the end.
        let vertices = candidates.len() + MOST_VIRTUAL;
        Self {
            triangles: Incremental::new(cloud.plane, ends, cell, vertices),
            vertices: Vec::with_capacity(vertices),
            names: Vec::with_capacity(vertices),
            done: vec![false; candidates.len()],
            candidates,
            middle,
            cloud,
        }
    }

    /// Triangulates the ring and the seeds.
    fn start(
        &mut self,
        seeds: &[u32],
        parameters: &Parameters,
        stop: &Stop<'_>,
    ) -> Result<(), Error> {
        let places: Vec<[f64; 3]> = seeds
            .iter()
            .map(|&i| {
                self.cloud
                    .at(self.candidates[i as usize].point, self.middle)
            })
            .collect();
        let (x, y): (Vec<i32>, Vec<i32>) = seeds
            .iter()
            .map(|&i| <(i32, i32)>::from(self.site(i as usize)))
            .unzip();
        let tree = self.tree([&x, &y]);
        let mut virtuals = Vec::new();
        for [x, y] in ring(self.cloud.moved(), parameters) {
            // The height of the nearest seed, of two as near that of the first.
            let place = tree.at([x + self.middle[0], y + self.middle[1]]);
            if let (Some(site), Some(nearest)) = (self.site_of([x, y]), tree.nearest(&place)) {
                let at = [x, y, places[nearest.point as usize][2]];
                virtuals.push((site, Vertex { at, point: NONE }));
            }
        }
        let mut real = Vec::with_capacity(seeds.len());
        for (&i, at) in seeds.iter().zip(places) {
            let point = self.candidates[i as usize].point;
            real.push((self.site(i as usize), Vertex { at, point }));
            self.done[i as usize] = true;
        }
        self.insert_all(&virtuals, stop)?;
        self.insert_all(&real, stop)
    }

    /// Inserts vertices, which get their numbers by their order. But they go in
    /// mixed: sorted ones take long (see the head of `incremental`), and the
    /// triangles of a set do not depend on the order.
    fn insert_all(&mut self, vertices: &[(Site, Vertex)], stop: &Stop<'_>) -> Result<(), Error> {
        let mut mixed: Vec<u32> = (0..vertices.len() as u32).collect();
        mixed.sort_unstable_by_key(|&k| (mix(k), k));
        let mut inserted = vec![NONE; vertices.len()];
        for (step, k) in mixed.into_iter().enumerate() {
            stop.check_at(step)?;
            if let Insertion::New(v) = self.triangles.insert(vertices[k as usize].0) {
                inserted[k as usize] = v - OUTER;
            }
        }
        let count = (self.triangles.vertices() - OUTER) as usize;
        self.names.resize(count, NONE);
        for (&(_, vertex), v) in vertices.iter().zip(inserted) {
            if v != NONE {
                self.names[v as usize] = self.add(vertex);
            }
        }
        Ok(())
    }

    /// Keeps a vertex, and gives its number.
    fn add(&mut self, vertex: Vertex) -> u32 {
        let name = self.vertices.len();
        debug_assert!(name < self.vertices.capacity(), "`memory` counts no more");
        self.vertices.push(vertex);
        name as u32
    }

    /// The index of some sites.
    fn tree(&self, columns: [&[i32]; 2]) -> KdTree<2> {
        let scaling = [self.cloud.scaling[0], self.cloud.scaling[1]];
        let points = Points::new(columns, scaling, None);
        // `Plane::new` allows no scales so far apart, and there are few enough.
        KdTree::new(&points.expect("an index of sites"))
    }

    fn site(&self, candidate: usize) -> Site {
        self.cloud.site(self.candidates[candidate].point)
    }

    /// The site nearest to a place, `None` beyond the numbers that are stored.
    fn site_of(&self, at: [f64; 2]) -> Option<Site> {
        let [x, y] = [0, 1].map(|k| {
            let scaling = self.cloud.scaling[k];
            let steps = (at[k] + self.middle[k] - scaling.offset()) / scaling.scale();
            let steps = steps.round();
            (f64::from(i32::MIN)..=f64::from(i32::MAX))
                .contains(&steps)
                .then_some(steps as i32)
        });
        Some(self.cloud.plane.site(x?, y?))
    }

    fn densify(&mut self, parameters: &Parameters, stop: &Stop<'_>) -> Result<(), Error> {
        // What neither the last pass nor this one so far changed gives the same
        // answer again.
        let mut since = 0;
        for _ in 0..parameters.max_iter {
            let start = self.triangles.vertices();
            for i in 0..self.candidates.len() {
                stop.check_at(i)?;
                if !self.done[i] && self.triangles.changed(self.site(i), since) {
                    self.look_at(i, parameters);
                }
            }
            since = start;
            let vertices = self.triangles.vertices();
            if !goes_on(vertices - start, vertices) {
                break;
            }
        }
        Ok(())
    }

    /// Takes a candidate into the triangulation when it is ground.
    fn look_at(&mut self, i: usize, parameters: &Parameters) {
        let site = self.site(i);
        let Some(triangle) = self.triangles.locate(site) else {
            self.done[i] = true;
            return;
        };
        // Corners without a height: a place beyond the seeds and the ring.
        if self.triangles.is_outer(triangle) {
            return;
        }
        let corners = self.triangles.corners(triangle).map(|v| {
            let name = self.names[(v - OUTER) as usize];
            self.vertices[name as usize].at
        });
        if longest2(corners) < parameters.spacing * parameters.spacing {
            self.done[i] = true;
            return;
        }
        let point = self.candidates[i].point;
        let at = self.cloud.at(point, self.middle);
        let ground = above(at, corners).is_some_and(|(distance, angle)| {
            angle < parameters.angle && distance < parameters.distance
        });
        if !ground {
            return;
        }
        // Or it lies at the place of a virtual point, and stays there.
        self.done[i] = true;
        if let Insertion::New(_) = self.triangles.insert_in(triangle, site) {
            let name = self.add(Vertex { at, point });
            self.names.push(name);
        }
    }

    /// Which vertices are outliers.
    fn outliers(&self, parameters: &Parameters, stop: &Stop<'_>) -> Result<Vec<bool>, Error> {
        let limit = parameters.outlier;
        let around = self.around(parameters, stop)?;
        let mut outliers = vec![false; self.vertices.len()];
        for _ in 0..2 {
            // One that was found is asked by none that comes after it. So that
            // the result is that of one thread, all are looked at with what was
            // known before, and those that asked one that was found since again.
            let before = outliers.clone();
            let found: Vec<bool> = (0..self.vertices.len())
                .into_par_iter()
                .map(|v| {
                    before[v] || !stop.skips(v) && self.is_outlier(v, &around[v], &before, limit)
                })
                .collect();
            for (v, found) in found.into_iter().enumerate() {
                stop.check_at(v)?;
                let asked = around[v].iter().filter(|&&n| n != NONE);
                let again = !before[v]
                    && asked
                        .into_iter()
                        .any(|&n| outliers[n as usize] != before[n as usize]);
                outliers[v] = if again {
                    self.is_outlier(v, &around[v], &outliers, limit)
                } else {
                    found
                };
            }
        }
        stop.check()?;
        Ok(outliers)
    }

    /// The vertices around each one, the nearest first, but for those that are
    /// nearer than √3 times `spacing`; the rest is [`NONE`].
    fn around(
        &self,
        parameters: &Parameters,
        stop: &Stop<'_>,
    ) -> Result<Vec<[u32; AROUND]>, Error> {
        let mut columns = [vec![0; self.vertices.len()], vec![0; self.vertices.len()]];
        for (v, &name) in (OUTER..).zip(&self.names) {
            let site = self.triangles.site(v);
            for k in 0..2 {
                columns[k][name as usize] = site[k];
            }
        }
        let tree = self.tree([&columns[0], &columns[1]]);
        let near = 3.0 * parameters.spacing * parameters.spacing;
        let around = (0..self.vertices.len())
            .into_par_iter()
            .map_init(Vec::new, |found, v| {
                let mut around = [NONE; AROUND];
                if stop.skips(v) {
                    return around;
                }
                let at = tree.at_stored([columns[0][v], columns[1][v]]);
                tree.k_nearest(&at, AROUND + 1, found);
                // The first is the vertex itself: no two are at one site.
                let far = found[1..].iter().filter(|n| n.distance * n.distance > near);
                for (to, n) in around.iter_mut().zip(far) {
                    *to = n.point;
                }
                around
            })
            .collect();
        stop.check()?;
        Ok(around)
    }

    /// Whether a vertex is far from the plane through three of the vertices around
    /// it, tried at random, that most of the others are near.
    fn is_outlier(
        &self,
        vertex: usize,
        around: &[u32; AROUND],
        outliers: &[bool],
        limit: f64,
    ) -> bool {
        let mut near = [[0.0; 3]; AROUND];
        let mut count = 0;
        for &n in around {
            if n != NONE && !outliers[n as usize] {
                near[count] = self.vertices[n as usize].at;
                count += 1;
            }
        }
        if count < 3 {
            return false;
        }
        let near = &near[..count];
        let enough = (count as f64 * 0.75) as usize;
        let mut random = Mt19937::new(vertex as u32 + OUTER);
        let mut best: Option<(usize, [f64; 3], f64)> = None;
        for _ in 0..PLANES {
            let [i, j, k] = [0; 3].map(|_| random.below(count as u32) as usize);
            if i == j || i == k || j == k {
                continue;
            }
            let normal = cross(less(near[j], near[i]), less(near[k], near[i]));
            let square = dot(normal, normal);
            if square < 1e-18 {
                continue;
            }
            let shorter = 1.0 / square.sqrt();
            let normal = normal.map(|v| v * shorter);
            let far = -dot(normal, near[i]);
            let on = |at: &&[f64; 3]| (dot(normal, **at) + far).abs() < limit * 0.75;
            let on = near.iter().filter(on).count();
            if best.is_none_or(|(most, _, _)| on > most) {
                best = Some((on, normal, far));
                if on >= enough {
                    break;
                }
            }
        }
        let at = self.vertices[vertex].at;
        best.is_some_and(|(_, normal, far)| (dot(normal, at) + far).abs() > limit)
    }
}

/// Whether a pass that added so many vertices, of all that there are now, is
/// followed by another: from one to 2,000 on, in the precision of lasR.
fn goes_on(added: u32, vertices: u32) -> bool {
    let part = (f64::from(added) / f64::from(vertices)) as f32;
    part >= 0.5 / 1000.0
}

/// The places of the virtual points, in lasR's order.
fn ring([least, greatest]: [[f64; 2]; 2], parameters: &Parameters) -> Vec<[f64; 2]> {
    if parameters.buffer <= 0.0 {
        return Vec::new();
    }
    let mut random = Mt19937::new(42);
    let away = parameters.buffer - 1.0;
    let least = least.map(|v| v - away);
    let greatest = greatest.map(|v| v + away);
    let along = |k: usize| {
        let length = greatest[k] - least[k];
        // One at least: lasR divides by 0 where `res` is more than twice this.
        let parts = (length / parameters.res).round().clamp(1.0, MOST_ON_SIDE);
        (parts as u32, length / parts)
    };
    let ((columns, width), (rows, height)) = (along(0), along(1));
    let mut ring = Vec::new();
    for i in 0..=columns {
        let x = least[0] + f64::from(i) * width;
        let x = x + random.half();
        ring.push([x, least[1] + random.half()]);
        ring.push([x, greatest[1] + random.half()]);
    }
    for i in 1..rows {
        let y = least[1] + f64::from(i) * height;
        let y = y + random.half();
        ring.push([least[0] + random.half(), y]);
        ring.push([greatest[0] + random.half(), y]);
    }
    ring
}

/// The square of the longest side of a triangle in space.
fn longest2([a, b, c]: [[f64; 3]; 3]) -> f64 {
    let square = |p, q| {
        let way = less(p, q);
        dot(way, way)
    };
    square(a, b).max(square(b, c)).max(square(c, a))
}

/// How far a point is from the plane of a triangle in space, and the largest
/// angle, in degrees, between that plane and the ways from the corners to the
/// point. `None` when it is not above or below the triangle, along the normal of
/// the plane, or when the triangle is too thin to tell.
fn above(p: [f64; 3], [a, b, c]: [[f64; 3]; 3]) -> Option<(f64, f64)> {
    let (ab, ac) = (less(b, a), less(c, a));
    let normal = cross(ab, ac);
    let length = dot(normal, normal).sqrt();
    let normal = if length == 0.0 {
        normal
    } else {
        normal.map(|v| v / length)
    };
    let height = dot(less(p, a), normal);
    let foot = [0, 1, 2].map(|k| p[k] - normal[k] * height);
    let way = less(foot, a);
    let (bb, bc, cc) = (dot(ab, ab), dot(ab, ac), dot(ac, ac));
    let (pb, pc) = (dot(way, ab), dot(way, ac));
    let all = bb * cc - bc * bc;
    if all.abs() < 1e-9 {
        return None;
    }
    let v = (cc * pb - bc * pc) / all;
    let w = (bb * pc - bc * pb) / all;
    if 1.0 - v - w < 0.0 || v < 0.0 || w < 0.0 {
        return None;
    }
    let distance = height.abs();
    let angle = [a, b, c]
        .map(|corner| {
            let way = less(foot, corner);
            distance.atan2(dot(way, way).sqrt()) * 180.0 / std::f64::consts::PI
        })
        .into_iter()
        .fold(0.0, f64::max);
    Some((distance, angle))
}

/// The way from `b` to `a`.
#[inline]
fn less(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// SplitMix64, for an order without a pattern.
fn mix(k: u32) -> u64 {
    let mut z = u64::from(k)
        .wrapping_add(1)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests;
