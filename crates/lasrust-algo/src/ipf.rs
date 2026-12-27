//! Points with few others around: the stage `classify_with_ipf`, the isolated
//! points filter (FX-24).
//!
//! What it finds is that of `LASRipf::process` of `src/LASRstages/ipf.cpp` of
//! lasR at the reference commit `c16f7aa9`, tag `v0.23`, whose radius is the
//! square of this one (V305).

use std::fmt;

use crate::index::{KdTree, Points};
use crate::mask::Mask;

/// The points that have at most `n` others nearer than `radius`, in the unit of
/// the coordinates. The stage `classify_with_ipf` gives them its class, with
/// [`edit_attribute`](crate::attributes::edit_attribute).
///
/// The neighbours are points of `points`, the filter of the stage applied, and
/// only these are found. A point is no neighbour of itself; another at its place
/// is one, and one at the radius itself is not (D290).
///
/// A point stops looking when it has found enough, so that a radius with very
/// many points costs little more than one with few.
///
/// The result is the same for any number of threads, and, with a buffer of
/// `radius`, however the points are cut into chunks. The mask is of as many
/// points as the cloud. Beside it the work takes the memory that [`bytes`] says.
///
/// # Errors
///
/// When the radius is not above 0, as in lasR, or not a number.
pub fn isolated(points: &Points<'_, 3>, radius: f64, n: usize) -> Result<Mask, BadRadius> {
    let all = isolated_while(points, radius, n, || true)?;
    Ok(all.expect("nothing stops it"))
}

/// As [`isolated`], as long as `go_on` says so: `None` when it no longer does. It is
/// asked before each point, on any thread, and not while the index is built.
///
/// # Errors
///
/// Those of [`isolated`].
pub fn isolated_while(
    points: &Points<'_, 3>,
    radius: f64,
    n: usize,
    go_on: impl Fn() -> bool + Sync,
) -> Result<Option<Mask>, BadRadius> {
    if radius.is_nan() || radius <= 0.0 {
        return Err(BadRadius(radius));
    }
    let mut isolated = vec![false; points.cloud_len()];
    let tree = KdTree::new(points);
    // The point itself is counted too.
    let enough = n.saturating_add(2);
    let all = tree.for_each_point_while(&mut isolated, go_on, |at, _, _| {
        tree.count_within(at, radius, enough) < enough
    });
    Ok(all.then(|| Mask::from_fn(isolated.len(), |point| isolated[point])))
}

/// The memory that [`isolated`] takes at most for `points` points in a cloud of
/// `cloud`, in bytes: up to 20 for each when all count.
pub const fn bytes(cloud: usize, points: usize) -> u64 {
    cloud as u64 + KdTree::<3>::bytes(points) + KdTree::<3>::bytes_for_each(points, 1)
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
