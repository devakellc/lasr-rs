//! Points that are far from their neighbours: the stage `classify_with_sor`,
//! the statistical outlier removal (FX-23).
//!
//! Follows lasR at the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0): the
//! mean and the deviation are added up as `LASRsor::process` of
//! `src/LASRstages/sor.cpp` does.

use crate::index::{KdTree, Points};
use crate::mask::Mask;

/// The points whose mean distance to their `k` nearest neighbours is more than
/// `m` deviations above the mean of these means. The stage `classify_with_sor`
/// gives them its class, with
/// [`edit_attribute`](crate::attributes::edit_attribute).
///
/// The neighbours are points of `points`, the filter of the stage applied, and
/// only these are found. A point is no neighbour of itself; another at its place
/// is one. Of points that are as far, any gives the same mean.
///
/// Where there are fewer than `k` other points, the mean is over those there are
/// (V350). A point that is alone has no mean, and is not found.
/// The deviation is that of a sample, over the number of points less one, so that
/// nothing is found when only one point counts. An `m` that is not a number finds
/// nothing, and neither does a `k` of 0.
///
/// The result is the same for any number of threads: the distances are found in
/// parallel, their mean and deviation are added up in the order of the points
/// (D254).
///
/// The mask is of as many points as the cloud. Beside it the work takes the
/// memory that [`bytes`] says.
pub fn outliers(points: &Points<'_, 3>, k: usize, m: f64) -> Mask {
    outliers_while(points, k, m, || true).expect("nothing stops it")
}

/// As [`outliers`], as long as `go_on` says so: `None` when it no longer does. It is
/// asked before each point, on any thread, and not while the index is built.
pub fn outliers_while(
    points: &Points<'_, 3>,
    k: usize,
    m: f64,
    go_on: impl Fn() -> bool + Sync,
) -> Option<Mask> {
    let mut means = vec![f64::NAN; points.cloud_len()];
    {
        let tree = KdTree::new(points);
        let all = tree.for_each_point_while(&mut means, go_on, |at, _, found| {
            // The point itself is at 0, or `k` others are and it is not among
            // them: the sum is that of `k` others in both cases.
            tree.k_nearest(at, k.saturating_add(1), found);
            let sum: f64 = found.iter().map(|neighbour| neighbour.distance).sum();
            // Not a number when there is no other.
            sum / (found.len() - 1) as f64
        });
        if !all {
            return None;
        }
    }
    let above = threshold(&means, m);
    // Comparing with what is not a number is false.
    Some(Mask::from_fn(means.len(), |point| means[point] > above))
}

/// The mean of `values` and `m` times their deviation, by Welford's method and
/// one value after the other, as lasR adds them on one thread. What is not a
/// number does not count.
fn threshold(values: &[f64], m: f64) -> f64 {
    let (mut n, mut mean, mut squares) = (0.0, 0.0, 0.0);
    for &value in values.iter().filter(|value| !value.is_nan()) {
        n += 1.0;
        let delta = value - mean;
        mean += delta / n;
        squares += delta * (value - mean);
    }
    mean + m * (squares / (n - 1.0)).sqrt()
}

/// The memory that [`outliers`] takes at most for `points` points in a cloud of
/// `cloud`, in bytes: up to 34 for each when all count, and a buffer of `k`
/// neighbours for each of the `threads`.
pub const fn bytes(cloud: usize, points: usize, k: usize, threads: usize) -> u64 {
    let buffer = KdTree::<3>::bytes_to_search(points, k.saturating_add(1));
    let buffers = buffer.saturating_mul(threads as u64);
    let each = KdTree::<3>::bytes_for_each(points, 8);
    (8 * cloud as u64 + KdTree::<3>::bytes(points) + each).saturating_add(buffers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_threshold_is_the_mean_and_deviations_of_a_sample() {
        let nan = f64::NAN;
        // Mean 5, squares 32 over 7.
        let values = [2.0, 4.0, nan, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        let deviation = (32.0_f64 / 7.0).sqrt();
        for m in [-1.0, 0.0, 0.5, 3.0] {
            assert!((threshold(&values, m) - (5.0 + m * deviation)).abs() < 1e-14);
        }
        // One value has no deviation.
        assert!(threshold(&[1.0], 0.0).is_nan());
        assert!(threshold(&[nan, 1.0], 0.0).is_nan());
        assert_eq!(threshold(&[0.1; 1000], 3.0), 0.1);
    }

    /// One after the other in the order of the points (D254), in `f64`: the bits
    /// are those that lasR has on one thread.
    #[test]
    fn the_threshold_is_added_up_in_the_order_of_the_values() {
        let values: Vec<f64> = (1..=100).map(|i| 1.0 / f64::from(i)).collect();
        let (mut mean, mut squares, mut n) = (0.0, 0.0, 0.0);
        for value in &values {
            n += 1.0;
            let delta = value - mean;
            mean += delta / n;
            squares += delta * (value - mean);
        }
        let expected: f64 = mean + 6.0 * f64::sqrt(squares / (n - 1.0));
        assert_eq!(threshold(&values, 6.0).to_bits(), expected.to_bits());
        let reversed: Vec<f64> = values.iter().rev().copied().collect();
        assert_ne!(threshold(&reversed, 6.0).to_bits(), expected.to_bits());
    }

    /// Two pairs, whose distances differ by one step in a thousand million.
    #[test]
    fn distances_are_not_rounded() {
        const FAR: i32 = 1_000_000_000;
        let (x, y) = ([0, FAR, 0, FAR + 1], [-2 * FAR, -2 * FAR, 2 * FAR, 2 * FAR]);
        let steps = [lasrust_core::Scaling::IDENTITY; 3];
        let points = Points::new([&x, &y, &[0; 4]], steps, None).unwrap();
        let found = outliers(&points, 1, 0.0);
        assert_eq!(found, Mask::from_fn(4, |point| point >= 2));
    }
}
