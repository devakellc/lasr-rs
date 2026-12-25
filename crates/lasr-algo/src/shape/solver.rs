//! The eigenvalues of a symmetric matrix of 3 × 3, by the method of Jacobi: turns in the
//! plane of two axes, each of which makes one entry beside the diagonal 0, until all are.
//!
//! It is slower than a formula with the roots of the cubic, and finds small eigenvalues
//! beside large ones and directions of nearly equal ones, which such a formula does not.
//! It takes additions, multiplications, divisions and square roots alone, whose results
//! IEEE 754 lays down to the last bit, so that every processor gives the same.

/// More rounds than any matrix needs: the entries beside the diagonal shrink with the
/// square of what they were, and 5 are common. What is no number would never end.
const ROUNDS: usize = 40;

/// The square of the share that an entry has of its two on the diagonal below which it
/// changes no bit of the values.
const NOTHING: f64 = f64::EPSILON * f64::EPSILON / 16.0;

/// The eigenvalues of a matrix that has none below 0, the largest first, those that
/// rounding left below 0 as 0; and for each its direction of length 1. The matrix is its
/// diagonal, then the entries of X and Y, X and Z, Y and Z.
pub(super) fn solve(matrix: [f64; 6]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut diagonal = [matrix[0], matrix[1], matrix[2]];
    // The entry of the two axes other than its place.
    let mut beside = [matrix[5], matrix[4], matrix[3]];
    // Row by row the directions.
    let mut turned = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..ROUNDS {
        let mut is_done = true;
        for (p, q, r) in [(0, 1, 2), (0, 2, 1), (1, 2, 0)] {
            let entry = beside[r];
            if entry == 0.0 || entry * entry <= NOTHING * diagonal[p] * diagonal[q] {
                continue;
            }
            is_done = false;
            // The tangent of the smaller of the two angles that do it.
            let half = (diagonal[q] - diagonal[p]) / (2.0 * entry);
            let root = (half * half + 1.0).sqrt();
            let tangent = if half < 0.0 { -1.0 } else { 1.0 } / (half.abs() + root);
            let cosine = 1.0 / (tangent * tangent + 1.0).sqrt();
            let sine = tangent * cosine;
            diagonal[p] -= tangent * entry;
            diagonal[q] += tangent * entry;
            beside[r] = 0.0;
            // The entry of p and r is at q, that of q and r at p.
            (beside[q], beside[p]) = (
                cosine * beside[q] - sine * beside[p],
                sine * beside[q] + cosine * beside[p],
            );
            let [of_p, of_q] = [turned[p], turned[q]];
            for axis in 0..3 {
                turned[p][axis] = cosine * of_p[axis] - sine * of_q[axis];
                turned[q][axis] = sine * of_p[axis] + cosine * of_q[axis];
            }
        }
        if is_done {
            break;
        }
    }
    let mut order = [0, 1, 2];
    order.sort_by(|&a: &usize, &b| diagonal[b].total_cmp(&diagonal[a]));
    let directions = order.map(|place| {
        let direction = turned[place];
        let length = direction.iter().map(|v| v * v).sum::<f64>().sqrt();
        direction.map(|v| v / length)
    });
    (order.map(|place| not_below_0(diagonal[place])), directions)
}

/// The value, or 0, never -0, which the maximum of the standard library may give.
fn not_below_0(v: f64) -> f64 {
    if v > 0.0 { v } else { 0.0 }
}
