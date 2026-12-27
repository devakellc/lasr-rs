//! The Delaunay triangulation of the points of a cloud, in the plane.
//!
//! [`Delaunay::new`] makes it from the stored numbers of X, Y and Z. It is a
//! function of the set of sites (see [`plane`](crate::plane), which has the rule
//! for points on one circle): the triangles, their order, that of their corners
//! and the hull are the same in whatever order the points come, for any number of
//! threads. Of several points at one site one is kept, the highest and of these
//! the first; [`Delaunay::left_out`] has the others.
//!
//! # A part of a larger set
//!
//! A chunk has the points of a region only. A triangle of theirs is one of the
//! whole set when no other point lies in its circle, or on it, and that is sure
//! when the circle lies within the region that was read:
//! [`Delaunay::is_sure`]. Every triangle for which it is true is a triangle of
//! the whole set, and of the chunk beside it when that read the circle too. Along
//! the border of the region, and beside wide gaps between the points, the circles
//! are larger than the buffer, and the triangles may be others.
//!
//! # What some of them cover
//!
//! [`Delaunay::border`] has the sides around the triangles that are kept, and
//! [`Delaunay::outline`] the polygons that they make.
//!
//! # Time
//!
//! About `n log n` for evenly spread points. The sweep, as every method that
//! turns sides, needs up to `n (n - 1) / 2` turns for sets made to that end
//! (`plane` has the proof that it ends).

pub mod incremental;
mod locate;
mod outline;
mod sweep;

use std::cmp::Ordering;
use std::fmt;

use lasrust_core::{BoundingBox, Scaling};
use rayon::prelude::*;

pub use locate::{Cursor, HullSides, Locator, Position};
pub use outline::Polygon;

use crate::mask::Mask;
use crate::plane::{Plane, ScalesApart, Site, orient};

/// No side, no triangle.
const NONE: u32 = u32::MAX;

/// The most points: the sides of their triangles are numbered in 32 bits.
pub const MAX_POINTS: u64 = (u32::MAX / 6) as u64;

/// A side is `3 t + k`, from corner `k` of the triangle `t` to the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Triangle {
    /// Three points, clockwise, by their places in [`Delaunay::points`].
    corners: [u32; 3],
    /// For each side the same side in the triangle beyond, or [`NONE`].
    beyond: [u32; 3],
}

#[inline]
fn next(side: u32) -> u32 {
    if side % 3 == 2 { side - 2 } else { side + 1 }
}

#[inline]
fn previous(side: u32) -> u32 {
    if side.is_multiple_of(3) {
        side + 2
    } else {
        side - 1
    }
}

/// Why points cannot be triangulated.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The scales of X and Y are not of one kind.
    ScalesApart(ScalesApart),
    /// More points than [`MAX_POINTS`].
    TooManyPoints {
        /// How many.
        points: u64,
    },
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScalesApart(error) => error.fmt(f),
            Self::TooManyPoints { points } => write!(
                f,
                "{points} points are too many for a triangulation, which takes {MAX_POINTS}"
            ),
            Self::Stopped => f.write_str("the triangulation was stopped"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ScalesApart> for Error {
    fn from(error: ScalesApart) -> Self {
        Self::ScalesApart(error)
    }
}

/// The triangulation of the points of a cloud. Points are named by their places
/// in the cloud, triangles by numbers from 0.
#[derive(Clone, Debug)]
pub struct Delaunay {
    plane: Plane,
    triangles: Vec<Triangle>,
    /// The sites of the points that were kept, in the order of the sweep.
    sites: Vec<Site>,
    /// Their places in the cloud.
    points: Vec<u32>,
    /// In the order of the sweep, too.
    hull: Vec<u32>,
    left_out: Vec<[u32; 2]>,
}

/// A circle that surely holds that of a triangle, see [`Delaunay::circle`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    /// Its centre.
    pub x: f64,
    /// Its centre.
    pub y: f64,
    /// Its radius, which can be infinite.
    pub radius: f64,
}

impl Delaunay {
    /// The triangulation of the points of `columns`, the stored X, Y and Z of a
    /// cloud with the scales `scaling`, or of those that `mask` has. `None` for
    /// fewer than three sites, and when all lie on one line.
    ///
    /// Many points take minutes, so `stop` is asked, by any of the threads and by
    /// several at a time, whether to give up (EN-45): about every ten milliseconds,
    /// but only every half a second or so for each 50 million points while they are
    /// brought in order.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`] when `stop` said so; when there are more points than
    /// [`MAX_POINTS`], or X and Y have scales that [`Plane::new`] refuses.
    ///
    /// # Panics
    ///
    /// When the columns, and the mask, are not of one length.
    pub fn new(
        columns: [&[i32]; 3],
        scaling: [Scaling; 3],
        mask: Option<&Mask>,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Self>, Error> {
        Self::with_ties(columns, scaling, mask, &|_, _| Ordering::Equal, stop)
    }

    /// As [`Delaunay::new`], but of several points at one site and one height that one is
    /// kept which `ties` puts before the others, and the first where it says that they
    /// are equal: for an attribute that tells them apart (D336).
    ///
    /// # Errors
    ///
    /// Those of [`Delaunay::new`].
    ///
    /// # Panics
    ///
    /// As [`Delaunay::new`].
    pub fn with_ties(
        columns: [&[i32]; 3],
        scaling: [Scaling; 3],
        mask: Option<&Mask>,
        ties: &(dyn Fn(u32, u32) -> Ordering + Sync),
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Self>, Error> {
        let [x, y, z] = columns;
        let same = x.len() == y.len() && x.len() == z.len();
        assert!(same, "columns of different lengths");
        assert!(
            mask.is_none_or(|m| m.len() == x.len()),
            "the mask of another cloud"
        );
        let plane = Plane::new(scaling[0], scaling[1]).map_err(Error::ScalesApart)?;
        let count = mask.map_or(x.len(), Mask::count);
        if count as u64 > MAX_POINTS || x.len() as u64 > u64::from(u32::MAX) {
            return Err(Error::TooManyPoints {
                points: count as u64,
            });
        }
        let site = |p: u32| plane.site(x[p as usize], y[p as usize]);

        let mut order: Vec<(u64, u32)> = Vec::with_capacity(count);
        match mask {
            None => order.extend((0..x.len() as u32).map(|p| (0, p))),
            Some(mask) => order.extend(mask.iter().map(|p| (0, p as u32))),
        }
        let ask = || match stop() {
            true => Err(Error::Stopped),
            false => Ok(()),
        };
        let extents = order.par_chunks(AT_ONCE).map(|part| {
            ask()?;
            Ok::<_, Error>(Extent::of(part.iter().map(|&(_, p)| site(p))))
        });
        let extent = extents.try_reduce(Extent::default, |a, b| Ok(a.and(b)))?;
        let Some(centre) = extent.centre() else {
            return Ok(None);
        };
        order.par_chunks_mut(AT_ONCE).try_for_each(|part| {
            ask()?;
            for (distance, p) in part {
                let [dx, dy] = [0, 1].map(|k| u64::from(site(*p)[k].abs_diff(centre[k])));
                // At most 2^31 each, as `centre` has it.
                *distance = dx * dx + dy * dy;
            }
            Ok::<_, Error>(())
        })?;
        // The order of the sites among those as far, and of the points at one
        // site: no two compare as equal.
        let height = |p: u32| {
            let z = z[p as usize];
            if scaling[2].scale() < 0.0 { !z } else { z }
        };
        let compare = |&(d, p): &(u64, u32), &(e, q): &(u64, u32)| {
            d.cmp(&e)
                .then_with(|| site(p).cmp(&site(q)))
                .then_with(|| match height(p) == height(q) {
                    true => ties(p, q),
                    false => Ordering::Equal,
                })
                .then_with(|| at_one_site((height(p), p), (height(q), q)))
        };
        sort(&mut order, &compare, stop)?;

        let mut sites: Vec<Site> = Vec::with_capacity(count);
        let mut points: Vec<u32> = Vec::with_capacity(count);
        let mut left_out = Vec::new();
        // The points lie all over the cloud, which their coordinates take most of the
        // time here to come from.
        let mut found = Vec::new();
        for part in order.chunks(AT_ONCE) {
            ask()?;
            part.par_iter()
                .map(|&(_, p)| site(p))
                .collect_into_vec(&mut found);
            for (&(_, p), &site) in part.iter().zip(&found) {
                match (sites.last(), points.last()) {
                    (Some(&last), Some(&first)) if last == site => left_out.push([p, first]),
                    _ => {
                        sites.push(site);
                        points.push(p);
                    }
                }
            }
        }
        drop((order, found));
        sites.shrink_to_fit();
        points.shrink_to_fit();
        left_out.shrink_to_fit();
        let Some((triangles, hull)) = sweep::triangles(&plane, &sites, centre, stop)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            plane,
            triangles,
            sites,
            points,
            hull,
            left_out,
        }))
    }

    /// The most bytes that [`Delaunay::new`] holds at once for so many points,
    /// what it returns included; that alone takes 60 bytes for each point.
    pub fn memory(points: u64) -> u64 {
        // The triangles, two for each point, a site and a place in the cloud, and
        // three numbers for the hull while it grows; and the hash of the sweep.
        // The list of a hull of many points takes less than the triangles that it
        // spares, one for each. The 16 bytes to sort by are gone when the
        // triangles are made, and those of a point that is left out are fewer.
        let hash = 4 * sweep::buckets(points as usize) as u64;
        points * (48 + 12 + 12) + hash
    }

    /// How many triangles there are, at least one.
    #[expect(clippy::len_without_is_empty, reason = "it never is")]
    pub fn len(&self) -> usize {
        self.triangles.len()
    }

    /// The plane of the points.
    pub fn plane(&self) -> &Plane {
        &self.plane
    }

    /// The sites of the points that were kept, in an order of its own: that of their
    /// numbers once it is [renumbered](Self::renumber).
    pub fn kept(&self) -> &[Site] {
        &self.sites
    }

    /// The three points of a triangle, clockwise.
    ///
    /// # Panics
    ///
    /// This and the other methods, when there is no such triangle.
    #[inline]
    pub fn points(&self, triangle: u32) -> [u32; 3] {
        let corners = self.triangles[triangle as usize].corners;
        corners.map(|p| self.points[p as usize])
    }

    /// The sites of the three points of a triangle, clockwise.
    #[inline]
    pub fn sites(&self, triangle: u32) -> [Site; 3] {
        let corners = self.triangles[triangle as usize].corners;
        corners.map(|p| self.sites[p as usize])
    }

    /// The triangles beyond the three sides of one: from its first corner to its
    /// second, from there to its third, and back. `None` along the hull.
    #[inline]
    pub fn neighbours(&self, triangle: u32) -> [Option<u32>; 3] {
        let beyond = self.triangles[triangle as usize].beyond;
        beyond.map(|side| (side != NONE).then_some(side / 3))
    }

    /// The points of the convex hull, clockwise from the one that is first by X
    /// and then Y, those along a straight part of it included.
    pub fn hull(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.hull.iter().map(|&p| self.points[p as usize])
    }

    /// The points at the site of another, each with the point that was kept
    /// there.
    pub fn left_out(&self) -> &[[u32; 2]] {
        &self.left_out
    }

    /// Names the points by their places among those that were kept, from 0, for a
    /// triangulation that outlives its cloud, and gives the places that they had, in
    /// that order. Those that were left out are forgotten.
    pub fn renumber(&mut self) -> Vec<u32> {
        self.left_out = Vec::new();
        let own = (0..self.points.len() as u32).collect();
        std::mem::replace(&mut self.points, own)
    }

    /// The bytes that it holds.
    pub fn held(&self) -> usize {
        let Self {
            plane: _,
            triangles,
            sites,
            points,
            hull,
            left_out,
        } = self;
        triangles.capacity() * size_of::<Triangle>()
            + sites.capacity() * size_of::<Site>()
            + (points.capacity() + hull.capacity()) * size_of::<u32>()
            + left_out.capacity() * size_of::<[u32; 2]>()
    }

    /// Whether a triangle counts under the `max_edge` of `triangulate`: with 0
    /// each does, with a number above 0 one whose longest side is shorter, and
    /// with one below 0 one whose longest side is longer than its amount.
    pub fn keeps(&self, triangle: u32, max_edge: f64) -> bool {
        if max_edge == 0.0 {
            return true;
        }
        let [a, b, c] = self.sites(triangle);
        let longest = [(a, b), (b, c), (c, a)]
            .map(|(p, q)| self.plane.distance2(p, q))
            .into_iter()
            .fold(0.0, f64::max);
        let limit = max_edge * max_edge;
        if max_edge > 0.0 {
            longest < limit
        } else {
            longest > limit
        }
    }

    /// The border of the triangles that `keep` accepts: every side of one beyond
    /// which there is none, as its two points, with the triangle on the right of
    /// the way from the first to the second.
    pub fn border<'a>(
        &'a self,
        keep: impl Fn(u32) -> bool + 'a,
    ) -> impl Iterator<Item = [u32; 2]> + 'a {
        (0..3 * self.triangles.len() as u32).filter_map(move |side| {
            let beyond = self.beyond(side);
            let ends = keep(side / 3) && (beyond == NONE || !keep(beyond / 3));
            ends.then(|| [side, next(side)].map(|s| self.points[self.corner(s) as usize]))
        })
    }

    /// The circle through the corners of a triangle, in coordinates, with a
    /// radius that is larger by one step of the scale and by what the numbers may
    /// be wrong: the circle itself, and points that were moved by less than a
    /// step when they were brought to the scale of the cloud (DM-14), lie in it.
    pub fn circle(&self, triangle: u32) -> Circle {
        /// Far more than the rounding of the few operations below adds up to.
        const WRONG: f64 = 1e-14;
        let [a, b, c] = self.sites(triangle);
        let area = 2.0 * orient(a, b, c).abs() as f64;
        let weights = self.plane.weights().map(|w| w as f64);
        let from = |p: Site| [0, 1].map(|k| (f64::from(p[k]) - f64::from(a[k])) * weights[k]);
        let (d, e) = (from(b), from(c));
        let square = |v: [f64; 2]| v[0] * v[0] + v[1] * v[1];
        // The centre, from `a`, in steps. The area is exact but for one
        // rounding; the difference of two products loses what they have in
        // common.
        let area = area * weights[0] * weights[1];
        let along = |k: usize| {
            let (p, q) = (e[k] * square(d), d[k] * square(e));
            let wrong = WRONG * (p.abs() + q.abs()) / area;
            ((p - q) / area, wrong)
        };
        let ((up, wrong_up), (right, wrong_right)) = (along(0), along(1));
        // `b` and `c` are clockwise from `a`.
        let centre = [-right, up];
        let radius = square(centre).sqrt() * (1.0 + WRONG) + 2.0 * (wrong_up + wrong_right);
        let origin = self.plane.coordinates(a);
        let steps = self.plane.steps();
        let [x, y] = [0, 1].map(|k| origin[k] + centre[k] / weights[k] * steps[k]);
        let radius = [0, 1]
            .map(|k| (radius / weights[k] + 1.0) * steps[k] + WRONG * origin[k].abs())
            .into_iter()
            .fold(0.0, f64::max);
        Circle { x, y, radius }
    }

    /// Whether a triangle is one of every set that has the same points in
    /// `region`, however many there are beyond: whether its circle lies within.
    /// One that does by less than a step of the scale counts as one that does
    /// not.
    pub fn is_sure(&self, triangle: u32, region: &BoundingBox) -> bool {
        let Circle { x, y, radius } = self.circle(triangle);
        // Not so when a number is infinite or none.
        x - radius > region.xmin()
            && x + radius < region.xmax()
            && y - radius > region.ymin()
            && y + radius < region.ymax()
    }

    #[inline]
    fn corner(&self, side: u32) -> u32 {
        self.triangles[(side / 3) as usize].corners[(side % 3) as usize]
    }

    #[inline]
    fn beyond(&self, side: u32) -> u32 {
        self.triangles[(side / 3) as usize].beyond[(side % 3) as usize]
    }

    /// Where a side starts and ends.
    #[inline]
    fn ends(&self, side: u32) -> [Site; 2] {
        let Triangle { corners, .. } = self.triangles[(side / 3) as usize];
        let k = (side % 3) as usize;
        [corners[k], corners[(k + 1) % 3]].map(|p| self.sites[p as usize])
    }
}

/// So many points are sorted, or passed over, in some ten milliseconds at the most;
/// then it is asked whether to stop.
const AT_ONCE: usize = 1 << 17;

/// Sorts, in parallel, the parts one after the other so that `stop` can be asked
/// between them. The order is that of `compare` alone, in which no two are equal.
fn sort<T: Send>(
    all: &mut [T],
    compare: &(impl Fn(&T, &T) -> Ordering + Sync),
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<(), Error> {
    if stop() {
        return Err(Error::Stopped);
    }
    if all.len() <= AT_ONCE {
        all.sort_unstable_by(compare);
        return Ok(());
    }
    let half = all.len() / 2;
    all.select_nth_unstable_by(half, compare);
    let (low, high) = all.split_at_mut(half);
    let both = rayon::join(|| sort(low, compare, stop), || sort(high, compare, stop));
    both.0.and(both.1)
}

/// Which of two points at one site is kept, the lesser: the higher one, and of
/// two as high the one that comes first in the cloud. Each has its height and
/// its place in the cloud.
fn at_one_site((z, p): (i32, u32), (other_z, q): (i32, u32)) -> Ordering {
    other_z.cmp(&z).then(p.cmp(&q))
}

/// Where sites lie, of which the parts can be taken one by one.
#[derive(Clone, Copy)]
struct Extent {
    least: [i32; 2],
    greatest: [i32; 2],
    sum: [i64; 2],
    count: i64,
}

impl Default for Extent {
    fn default() -> Self {
        Self {
            least: [i32::MAX; 2],
            greatest: [i32::MIN; 2],
            sum: [0; 2],
            count: 0,
        }
    }
}

impl Extent {
    fn of(sites: impl Iterator<Item = Site>) -> Self {
        let mut all = Self::default();
        for site in sites {
            all.count += 1;
            for k in 0..2 {
                all.least[k] = all.least[k].min(site[k]);
                all.greatest[k] = all.greatest[k].max(site[k]);
                all.sum[k] += i64::from(site[k]);
            }
        }
        all
    }

    fn and(self, other: Self) -> Self {
        Self {
            least: [0, 1].map(|k| self.least[k].min(other.least[k])),
            greatest: [0, 1].map(|k| self.greatest[k].max(other.greatest[k])),
            sum: [0, 1].map(|k| self.sum[k] + other.sum[k]),
            count: self.count + other.count,
        }
    }

    /// The centre of the sweep, `None` without sites: their mean, near which most of
    /// them lie even when a few are far away. It is at most 2^31 steps from each
    /// along both axes; where the mean could be farther, the middle is taken.
    fn centre(&self) -> Option<Site> {
        (self.count > 0).then(|| {
            [0, 1].map(|k| {
                if self.greatest[k].abs_diff(self.least[k]) <= 1 << 31 {
                    // Between the least and the greatest.
                    self.sum[k].div_euclid(self.count) as i32
                } else {
                    self.least[k].midpoint(self.greatest[k])
                }
            })
        })
    }
}

#[cfg(test)]
mod tests;
