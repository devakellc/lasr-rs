//! The shape that the neighbours of a point have: the stage `svd`, which lasR's
//! documentation calls `geometry_features` (FX-35).
//!
//! What it gives are the features of `LASRsvd::process` of `src/LASRstages/svd.cpp` of
//! lasR at the reference commit `c16f7aa9`, tag `v0.23`, which solves with Eigen in `f64`.
//! Here the covariance is added up in whole numbers, from the stored coordinates relative
//! to the point. So it has no error but that of its conversion to `f64` at the end, its
//! bits depend neither on the order of the neighbours nor on where the cloud lies, and
//! points on a line or in a plane are known for that.

mod features;
mod functions;
mod solver;
#[cfg(test)]
mod tests;

use std::fmt;
use std::num::NonZeroUsize;

use crate::index::{At, KdTree, Neighbour, Points};

pub use features::{Features, UnknownFeature};

/// The eigenvalues of the covariance of some places, and their directions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// λ1, λ2 and λ3, the largest first and none below 0, in the square of the unit of
    /// the coordinates.
    pub values: [f64; 3],
    /// The direction of each, X, Y and Z of length 1, whose component of the largest
    /// amount is positive. Of equal values they are any that are upright on each other.
    /// Not numbers when there is no shape.
    pub directions: [[f64; 3]; 3],
}

impl Shape {
    /// That of fewer than three points, or of points at one place: its values are 0, and
    /// what has no meaning is not a number (V396, V445).
    pub const NONE: Self = Self {
        values: [0.0; 3],
        directions: [[f64::NAN; 3]; 3],
    };

    /// The shape of the places that `offsets` gives, each the difference of its stored
    /// numbers to those of one place, the same for all; `scales` are the sizes of a step
    /// along each axis.
    ///
    /// λ3 is 0 to the bit for places in a plane, and λ2 too for places on a line, however
    /// they lie, where whole numbers of 128 bits hold the determinant: as long as the
    /// steps from one end to the other, times the number of places, are below a million.
    /// Beyond that it is what rounding leaves, some 10⁻¹⁶ of λ1.
    ///
    /// The places are at most 2³² steps apart along an axis, and at most 2³² of them, as
    /// the points of a cloud are, whose stored numbers have 32 bits. That is not checked:
    /// beyond it the sums can leave their 128 bits, and the values are wrong, 0 for one,
    /// or the build with debug assertions panics.
    pub fn of(offsets: impl IntoIterator<Item = [i64; 3]>, scales: [f64; 3]) -> Self {
        let mut sums = Sums::default();
        for offset in offsets {
            sums.add(offset);
        }
        sums.shape(scales)
    }

    /// (λ1 − λ3) / λ1.
    pub fn anisotropy(&self) -> f64 {
        let [first, _, third] = self.values;
        (first - third) / first
    }

    /// (λ2 − λ3) / λ1.
    pub fn planarity(&self) -> f64 {
        let [first, second, third] = self.values;
        (second - third) / first
    }

    /// λ3 / λ1.
    pub fn sphericity(&self) -> f64 {
        self.values[2] / self.values[0]
    }

    /// (λ1 − λ2) / λ1.
    pub fn linearity(&self) -> f64 {
        let [first, second, _] = self.values;
        (first - second) / first
    }

    /// The cube root of λ1 λ2 λ3.
    pub fn omnivariance(&self) -> f64 {
        let [first, second, third] = self.values;
        if third > 0.0 {
            // The product of three small numbers may be none any more.
            first * functions::cube_root((second / first) * (third / first))
        } else {
            0.0
        }
    }

    /// λ3 / (λ1 + λ2 + λ3).
    pub fn curvature(&self) -> f64 {
        self.values[2] / self.eigensum()
    }

    /// λ1 + λ2 + λ3.
    pub fn eigensum(&self) -> f64 {
        let [first, second, third] = self.values;
        first + second + third
    }

    /// The direction in which the places are spread least, that of λ3; with `always_up`
    /// turned so that its Z is not negative.
    pub fn normal(&self, always_up: bool) -> [f64; 3] {
        let normal = self.directions[2];
        if always_up && normal[2] < 0.0 {
            normal.map(|v| -v)
        } else {
            normal
        }
    }

    /// The angle between the normal and the vertical, 0 to 90 degrees.
    pub fn inclination(&self) -> f64 {
        let [x, y, z] = self.directions[2];
        functions::degrees((x * x + y * y).sqrt(), z.abs())
    }
}

/// The sums of offsets and of their products, exact.
#[derive(Clone, Copy, Debug, Default)]
struct Sums {
    count: u64,
    of: [i128; 3],
    /// Of the products of the axes of [`PAIRS`].
    products: [i128; 6],
}

/// The entries of a symmetric matrix: the diagonal, then X and Y, X and Z, Y and Z.
const PAIRS: [(usize, usize); 6] = [(0, 0), (1, 1), (2, 2), (0, 1), (0, 2), (1, 2)];

impl Sums {
    fn add(&mut self, offset: [i64; 3]) {
        let offset = offset.map(i128::from);
        self.count += 1;
        for (sum, v) in self.of.iter_mut().zip(offset) {
            *sum += v;
        }
        for (sum, (a, b)) in self.products.iter_mut().zip(PAIRS) {
            *sum += offset[a] * offset[b];
        }
    }

    fn shape(&self, scales: [f64; 3]) -> Shape {
        if self.count < 3 {
            return Shape::NONE;
        }
        // n² times the covariance with n. That is at most n² (2³² / 2)², below 2¹²⁶, for
        // the 2³² points that there can be, which the two terms alone may not be: what
        // they lose beyond 128 bits is the same in both.
        let n = i128::from(self.count);
        let scatter: [i128; 6] = std::array::from_fn(|i| {
            let (a, b) = PAIRS[i];
            let product = self.of[a].wrapping_mul(self.of[b]);
            n.wrapping_mul(self.products[i]).wrapping_sub(product)
        });
        let rank = rank(&scatter);
        if rank == Some(0) {
            return Shape::NONE;
        }
        // Scales as they are would let their squares leave the range of numbers.
        let unit = scales.iter().fold(0.0, |unit: f64, s| unit.max(s.abs()));
        let sizes = scales.map(|scale| scale / unit);
        let matrix: [f64; 6] = std::array::from_fn(|i| {
            let (a, b) = PAIRS[i];
            scatter[i] as f64 * (sizes[a] * sizes[b])
        });
        let (mut values, mut directions) = solver::solve(matrix);
        match rank {
            Some(1) => values = [matrix[0] + matrix[1] + matrix[2], 0.0, 0.0],
            Some(2) => values[2] = 0.0,
            _ => {}
        }
        let count = self.count as f64;
        let values = values.map(|v| v / (count * (count - 1.0)) * unit * unit);
        for direction in &mut directions {
            let largest = direction
                .iter()
                .fold(0.0, |a: f64, &b| if b.abs() > a.abs() { b } else { a });
            if largest < 0.0 {
                *direction = direction.map(|v| -v);
            }
        }
        Shape { values, directions }
    }
}

/// In how many directions places with this scatter are spread: 0 at one place, 1 on a
/// line, 2 in a plane. `None` when the numbers are too large to tell a plane or a line.
/// Scales do not matter to it.
fn rank(&[xx, yy, zz, xy, xz, yz]: &[i128; 6]) -> Option<u32> {
    if xx == 0 && yy == 0 && zz == 0 {
        return Some(0);
    }
    let minor =
        |a: i128, b: i128, c: i128, d: i128| a.checked_mul(b)?.checked_sub(c.checked_mul(d)?);
    let minors = [
        minor(xx, yy, xy, xy)?,
        minor(xx, zz, xz, xz)?,
        minor(yy, zz, yz, yz)?,
    ];
    // They are 0 or more, and so are the others when these are 0.
    if minors == [0; 3] {
        return Some(1);
    }
    let first = xx.checked_mul(minors[2])?;
    let second = xy.checked_mul(minor(xy, zz, xz, yz)?)?;
    let third = xz.checked_mul(minor(xy, yz, yy, xz)?)?;
    let determinant = first.checked_sub(second)?.checked_add(third)?;
    Some(if determinant == 0 { 2 } else { 3 })
}

/// Which points are the neighbours of a point, itself among them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Near {
    /// So many that are nearest, of equally near ones the first of the cloud.
    Nearest(NonZeroUsize),
    /// All that are nearer than this, in the unit of the coordinates.
    Within(f64),
    /// The nearest of those that are nearer than this.
    NearestWithin(NonZeroUsize, f64),
}

impl Near {
    /// The nearest `k`, those within `r`, or both, where 0 stands for none, as lasR has
    /// them; `None` with neither.
    ///
    /// # Errors
    ///
    /// An `r` below 0, or that is no number.
    pub fn of(k: usize, r: f64) -> Result<Option<Self>, BadRadius> {
        if r.is_nan() || r < 0.0 {
            return Err(BadRadius(r));
        }
        Ok(match (NonZeroUsize::new(k), r > 0.0) {
            (None, false) => None,
            (Some(k), false) => Some(Self::Nearest(k)),
            (None, true) => Some(Self::Within(r)),
            (Some(k), true) => Some(Self::NearestWithin(k, r)),
        })
    }

    /// Puts the neighbours of a position into `found`, in no order that says anything for a
    /// radius alone, else the nearest first. Gives how far the `k`-th is: `None` where
    /// there are fewer than `k`, and without a `k`.
    pub fn find(self, tree: &KdTree<3>, from: &At<3>, found: &mut Vec<Neighbour>) -> Option<f64> {
        let k = match self {
            Self::Within(radius) => {
                tree.within(from, radius, found);
                return None;
            }
            Self::Nearest(k) => {
                tree.k_nearest(from, k.get(), found);
                k
            }
            Self::NearestWithin(k, radius) => {
                tree.k_nearest_within(from, k.get(), radius, found);
                k
            }
        };
        found.get(k.get() - 1).map(|neighbour| neighbour.distance)
    }

    /// How many neighbours a search holds at once: none within a radius alone.
    const fn held(self) -> usize {
        match self {
            Self::Nearest(k) | Self::NearestWithin(k, _) => k.get(),
            Self::Within(_) => 0,
        }
    }
}

/// What was found around a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Around {
    /// The number of the point in the cloud.
    pub point: u32,
    /// The shape of its neighbours.
    pub shape: Shape,
    /// How many they are, the point itself among them.
    pub count: usize,
    /// How far the `k`-th of them is; `None` where there are fewer than `k`, and without
    /// a `k`.
    pub kth: Option<f64>,
}

/// What `make` makes of the shape of the neighbours of each point, by the number of the
/// point in the cloud; a default for the points that do not count.
///
/// The neighbours are points of `points`, the filter of the stage applied. The result is
/// the same for any number of threads. It is of as many values as the cloud. Beside it the
/// work takes the memory that [`bytes`] and [`bytes_of_thread`] say.
///
/// # Errors
///
/// When a radius is not above 0, or not a number.
pub fn shapes<T>(
    points: &Points<'_, 3>,
    near: Near,
    make: impl Fn(&Around) -> T + Sync,
) -> Result<Vec<T>, BadRadius>
where
    T: Copy + Default + Send,
{
    let all = shapes_while(points, near, || true, make)?;
    Ok(all.expect("nothing stops it"))
}

/// As [`shapes`], as long as `go_on` says so: `None` when it no longer does. It is asked
/// before each point, on any thread, and not while the index is built.
///
/// # Errors
///
/// Those of [`shapes`].
pub fn shapes_while<T>(
    points: &Points<'_, 3>,
    near: Near,
    go_on: impl Fn() -> bool + Sync,
    make: impl Fn(&Around) -> T + Sync,
) -> Result<Option<Vec<T>>, BadRadius>
where
    T: Copy + Default + Send,
{
    if let Near::Within(radius) | Near::NearestWithin(_, radius) = near
        && (radius.is_nan() || radius <= 0.0)
    {
        return Err(BadRadius(radius));
    }
    let scales = points.scalings().map(|scaling| scaling.scale());
    let mut made = vec![T::default(); points.cloud_len()];
    let tree = KdTree::new(points);
    let all = tree.for_each_point_while(&mut made, go_on, |at, point, found| {
        let centre = points.stored(point).map(i64::from);
        let mut sums = Sums::default();
        let mut add = |point: u32| {
            let stored = points.stored(point);
            sums.add(std::array::from_fn(|axis| {
                i64::from(stored[axis]) - centre[axis]
            }));
        };
        let kth = match near {
            Near::Within(radius) => {
                // Without memory for them.
                tree.each_within(at, radius, &mut add);
                None
            }
            _ => {
                let kth = near.find(&tree, at, found);
                found.iter().for_each(|neighbour| add(neighbour.point));
                kth
            }
        };
        make(&Around {
            point,
            shape: sums.shape(scales),
            count: sums.count as usize,
            kth,
        })
    });
    Ok(all.then_some(made))
}

/// The memory that [`shapes`] takes at most for `points` points in a cloud of `cloud` and
/// values of `size` bytes, its result among it, but for the
/// [buffers of the threads](bytes_of_thread).
pub const fn bytes(cloud: usize, points: usize, size: usize) -> u64 {
    let made = size as u64 * cloud as u64 + KdTree::<3>::bytes_for_each(points, size);
    made + KdTree::<3>::bytes(points)
}

/// The memory in which each thread looks for the neighbours of a point.
pub const fn bytes_of_thread(points: usize, near: Near) -> u64 {
    match near.held() {
        0 => 0,
        k => KdTree::<3>::bytes_to_search(points, k),
    }
}

/// A radius within which nothing can be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadRadius(pub f64);

impl fmt::Display for BadRadius {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a radius must be above 0, not {}", self.0)
    }
}

impl std::error::Error for BadRadius {}
