//! Spatial indexes: which points are near a position, inside a shape or in a
//! cell (SX-1 to SX-6).
//!
//! | Type | Answers | Used for |
//! |---|---|---|
//! | [`KdTree`] | the `k` nearest, all within a radius, how many | noise, features, the nearest of some places |
//! | [`Partition`] | the points of a box, a circle, a triangle | interpolation, local maxima, region growing |
//! | [`Groups`] | the points of each cell of a raster, or of any other key | sampling, one value for each cell |
//!
//! They are built of [`Points`], the stored coordinates of a cloud (DM-13) and
//! which of its points count, on the current pool of rayon (EN-18). They hold a
//! copy of the coordinates in their own order, and name a point by its number in
//! the cloud. Queries take `&self` and write to a buffer of the caller, which
//! keeps its memory from one query to the next.
//!
//! # Distances
//!
//! A distance is computed on the stored integers, and not on the coordinates as
//! lasR does. The unit is the step of the finest axis. A difference of two
//! stored numbers is a whole number of steps, exact in `f64`, and so are its
//! square and the sum of the squares up to 2⁵³, when the scales are equal or
//! multiples of one another: up to 94,000 km in steps of 1 m, 94 km in steps of
//! 1 mm. Points at the same distance are then at the same distance, wherever the
//! cloud lies. On coordinates of 10⁷ m each difference has an error of up to
//! 2·10⁻⁹ m, and of four points around another at 1 m, any may be the nearest.
//! With scales that are no multiples of one another a distance has an error of
//! some 10⁻¹⁶ of itself.
//!
//! A position that is given as coordinates ([`KdTree::at`]) is not a stored
//! number, and is as near to one as `f64` allows. For a point of the cloud give
//! its stored numbers ([`KdTree::at_stored`]).
//!
//! # Order and ties
//!
//! Points at the same distance are in the order of their numbers, and those with
//! the lowest numbers are among the `k` nearest. This, and nothing of how an index
//! was built, decides every result, so that no number of threads and no other
//! order of work changes one (EN-40).
//!
//! What counts as inside is what counts in lasR: a circle and a sphere are open,
//! a point at the radius itself is not in them, while boxes and triangles are
//! closed. A point of the index at the position of a query is found like any
//! other, itself included.

mod groups;
mod partition;
mod tree;

use std::fmt;

use lasrust_core::cloud::MAX_POINTS;
use lasrust_core::{PointCloud, Scaling};
use rayon::prelude::*;

use crate::mask::Mask;
use crate::removal::WORK;

pub use groups::Groups;
pub use partition::Partition;
pub use tree::KdTree;

/// The largest ratio of two scales, 2¹⁰⁰: with it no square of a distance
/// overflows.
const MAX_RATIO: f64 = (1u128 << 100) as f64;

/// The farthest position, in steps, that has neighbours.
const FARTHEST: f64 = 1e100;

/// Why an index cannot be made of some columns.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Columns, or a mask, of different lengths.
    Lengths {
        /// The length of the first column.
        expected: usize,
        /// The other one.
        found: usize,
    },
    /// More points than a cloud may have (DM-12).
    TooManyPoints {
        /// How many.
        points: usize,
    },
    /// Scales so far apart that a distance cannot be computed.
    Scales {
        /// The smallest, without its sign.
        smallest: f64,
        /// The largest.
        largest: f64,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lengths { expected, found } => write!(
                f,
                "no index of columns of different lengths: {expected} and {found} points"
            ),
            Self::TooManyPoints { points } => {
                write!(f, "no index of {points} points: at most {MAX_POINTS}")
            }
            Self::Scales { smallest, largest } => write!(
                f,
                "no index of coordinates whose scales are {smallest} and {largest}: they are too \
                 far apart for a distance"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Points in `D` dimensions, 2 or 3: columns of stored coordinates, what they
/// mean, and which of the points count.
#[derive(Clone, Copy, Debug)]
pub struct Points<'a, const D: usize> {
    columns: [&'a [i32]; D],
    mask: Option<&'a Mask>,
    space: Space<D>,
}

impl<'a> Points<'a, 3> {
    /// The points of a cloud in space, those that `mask` keeps, or all.
    pub fn of(cloud: &'a PointCloud, mask: Option<&'a Mask>) -> Result<Self, Error> {
        let columns = [cloud.x(), cloud.y(), cloud.z()];
        Self::new(columns, cloud.schema().coordinates(), mask)
    }
}

impl<'a> Points<'a, 2> {
    /// The points of a cloud in the plane, X and Y, those that `mask` keeps, or
    /// all.
    pub fn plane(cloud: &'a PointCloud, mask: Option<&'a Mask>) -> Result<Self, Error> {
        let [x, y, _] = cloud.schema().coordinates();
        Self::new([cloud.x(), cloud.y()], [x, y], mask)
    }
}

impl<'a, const D: usize> Points<'a, D> {
    /// Points from their columns, for places that are no cloud too: the columns
    /// and rows of raster cells, say, whose scale is the resolution.
    pub fn new(
        columns: [&'a [i32]; D],
        scalings: [Scaling; D],
        mask: Option<&'a Mask>,
    ) -> Result<Self, Error> {
        const { assert!(D == 2 || D == 3) };
        let expected = columns[0].len();
        let lengths = columns.iter().map(|c| c.len());
        if let Some(found) = lengths
            .chain(mask.map(Mask::len))
            .find(|&found| found != expected)
        {
            return Err(Error::Lengths { expected, found });
        }
        if expected as u64 > MAX_POINTS {
            return Err(Error::TooManyPoints { points: expected });
        }
        Ok(Self {
            columns,
            mask,
            space: Space::new(scalings)?,
        })
    }

    /// How many points count.
    pub fn count(&self) -> usize {
        self.mask.map_or(self.columns[0].len(), Mask::count)
    }

    /// How many points the cloud has, those that do not count included.
    pub fn cloud_len(&self) -> usize {
        self.columns[0].len()
    }

    /// The stored numbers of a point of the cloud, whether it counts or not.
    pub(crate) fn stored(&self, point: u32) -> [i32; D] {
        self.columns.map(|column| column[point as usize])
    }

    /// What the stored numbers mean.
    pub(crate) fn scalings(&self) -> [Scaling; D] {
        self.space.scalings
    }

    fn item(&self, point: usize) -> Item<D> {
        Item {
            at: self.columns.map(|column| column[point]),
            // Checked by `new`.
            id: point as u32,
        }
    }

    /// The points that count, in their order, in a vector of just their number.
    fn items(&self) -> Vec<Item<D>> {
        let len = self.columns[0].len();
        let Some(mask) = self.mask else {
            return (0..len).into_par_iter().map(|i| self.item(i)).collect();
        };
        let mut items = vec![Item::NONE; mask.count()];
        let mut blocks = Vec::with_capacity(len.div_ceil(WORK));
        let mut rest = items.as_mut_slice();
        for start in (0..len).step_by(WORK) {
            let n = WORK.min(len - start);
            let (block, after) = rest.split_at_mut(mask.iter_block(start, n).count());
            blocks.push((start, n, block));
            rest = after;
        }
        blocks.into_par_iter().for_each(|(start, n, block)| {
            for (item, i) in block.iter_mut().zip(mask.iter_block(start, n)) {
                *item = self.item(start + i);
            }
        });
        items
    }
}

/// A point of an index: its stored coordinates and its number in the cloud.
#[derive(Clone, Copy, Debug)]
struct Item<const D: usize> {
    at: [i32; D],
    id: u32,
}

impl<const D: usize> Item<D> {
    const NONE: Self = Self { at: [0; D], id: 0 };
}

/// A position to search from, in the steps of the index that made it
/// ([`KdTree::at`], [`Partition::at`]): of no use to one of other scales.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct At<const D: usize>([f64; D]);

/// What the stored numbers of an index mean, and how far apart two are.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Space<const D: usize> {
    scalings: [Scaling; D],
    /// The size of a step of each axis, in `unit`.
    weights: [f64; D],
    /// The step of the finest axis, in the unit of the coordinates.
    unit: f64,
}

/// `v`, or the whole number that it misses by what the rounding of two decimals
/// and of their quotient can add up to: 0.3 / 0.1 is 3 steps.
fn whole(v: f64) -> f64 {
    let near = v.round();
    if (v - near).abs() <= 4.0 * f64::EPSILON * v.abs() {
        near
    } else {
        v
    }
}

impl<const D: usize> Space<D> {
    fn new(scalings: [Scaling; D]) -> Result<Self, Error> {
        let sizes = scalings.map(|s| s.scale().abs());
        let unit = sizes.into_iter().fold(f64::INFINITY, f64::min);
        let weights = sizes.map(|size| whole(size / unit));
        if weights.iter().any(|&w| w > MAX_RATIO) {
            return Err(Error::Scales {
                smallest: unit,
                largest: sizes.into_iter().fold(0.0, f64::max),
            });
        }
        Ok(Self {
            scalings,
            weights,
            unit,
        })
    }

    fn at(&self, position: [f64; D]) -> At<D> {
        At(std::array::from_fn(|axis| {
            let s = self.scalings[axis];
            (position[axis] - s.offset()) / s.scale()
        }))
    }

    /// The square of the distance of a position to a point, in units.
    ///
    /// The bound of a box that holds the point is computed with the same
    /// operations in the same order, each of which keeps an order in `f64`: it
    /// is never above this, not in its last bit either.
    #[inline]
    fn squared(&self, from: &At<D>, to: &[i32; D]) -> f64 {
        let mut sum = 0.0;
        for axis in 0..D {
            let d = (from.0[axis] - f64::from(to[axis])) * self.weights[axis];
            sum += d * d;
        }
        sum
    }

    /// The square of a radius, in units; 0, which nothing is within, for one
    /// that is not above 0 or not a number.
    fn squared_radius(&self, radius: f64) -> f64 {
        if radius > 0.0 {
            let steps = whole(radius / self.unit);
            // What is at the position is within any radius, also within one whose
            // square is too small for a number.
            (steps * steps).max(f64::MIN_POSITIVE)
        } else {
            0.0
        }
    }
}

impl<const D: usize> At<D> {
    /// Whether the position can have neighbours: not when it is not a number,
    /// infinite, or so far that the square of a distance would be.
    fn is_somewhere(&self) -> bool {
        self.0.iter().all(|v| v.abs() <= FARTHEST)
    }
}

/// A point found, and how far it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neighbour {
    /// Its number in the cloud.
    pub point: u32,
    /// Its distance, in the unit of the coordinates.
    pub distance: f64,
}

#[cfg(test)]
mod tests;
