//! Points moved by a matrix (ST-14).

use std::fmt;

use lasrust_core::{Error, PointCloud, Scaling, Schema, ValuesMut};
use rayon::prelude::*;

/// How far the products of the columns of a rotation may be from those of a true one,
/// as in lasR.
const TOLERANCE: f64 = 1e-6;

/// The points of a block of work.
const BLOCK: usize = 1 << 14;

/// An affine map of coordinates: a point `p` goes to `A p + t`, in `f64`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    /// The rows of `A`, each with its element of `t` at the end.
    rows: [[f64; 4]; 3],
}

/// What is wrong with a matrix, or with a point that it moved.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum MatrixError {
    /// A number is not finite.
    NotFinite,
    /// The last row is not `0 0 0 1`.
    LastRow,
    /// Its first three rows and columns turn no body: they scale or shear.
    NotOrthogonal,
    /// They mirror.
    Mirrors,
    /// A coordinate has no place in the 32-bit numbers of the points.
    Coordinate {
        /// `X`, `Y` or `Z`.
        axis: &'static str,
        /// The coordinate, moved.
        value: f64,
        /// The scale of the axis.
        scale: f64,
        /// The offset, moved.
        offset: f64,
    },
}

impl fmt::Display for MatrixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFinite => {
                f.write_str("a number of the matrix, or an offset that it moves, is not finite")
            }
            Self::LastRow => f.write_str("the last row of the matrix is not 0 0 0 1"),
            Self::NotOrthogonal => f.write_str(
                "the matrix does not only turn and move points: it scales or shears them, which \
                 `check` false allows",
            ),
            Self::Mirrors => {
                f.write_str("the matrix mirrors the points, which `check` false allows")
            }
            Self::Coordinate {
                axis,
                value,
                scale,
                offset,
            } => write!(
                f,
                "the matrix moves a point to {axis} {value}, which does not fit in 32 bits with \
                 the scale {scale} and the offset {offset}"
            ),
        }
    }
}

impl std::error::Error for MatrixError {}

impl Matrix {
    /// The matrix of these numbers, row after row.
    ///
    /// # Errors
    ///
    /// A number that is not finite; a last row that is not `0 0 0 1`.
    pub fn new(numbers: [f64; 16]) -> Result<Self, MatrixError> {
        if !numbers.iter().all(|number| number.is_finite()) {
            return Err(MatrixError::NotFinite);
        }
        let row = |row: usize| std::array::from_fn(|column| numbers[4 * row + column]);
        if row(3) != [0.0, 0.0, 0.0, 1.0] {
            return Err(MatrixError::LastRow);
        }
        Ok(Self {
            rows: [row(0), row(1), row(2)],
        })
    }

    /// Its four rows.
    pub fn rows(&self) -> [[f64; 4]; 4] {
        let [a, b, c] = self.rows;
        [a, b, c, [0.0, 0.0, 0.0, 1.0]]
    }

    /// That it keeps the shape of what it moves (`check`).
    ///
    /// # Errors
    ///
    /// Columns that are not orthonormal within 10⁻⁶; a determinant that is not 1.
    pub fn check(&self) -> Result<(), MatrixError> {
        let r = &self.rows;
        for i in 0..3 {
            for j in 0..3 {
                let product: f64 = r.iter().map(|row| row[i] * row[j]).sum();
                let expected = if i == j { 1.0 } else { 0.0 };
                if !is_near(product, expected) {
                    return Err(MatrixError::NotOrthogonal);
                }
            }
        }
        let determinant = r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1])
            - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
            + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
        if is_near(determinant, 1.0) {
            Ok(())
        } else {
            Err(MatrixError::Mirrors)
        }
    }

    /// Whether two points are as far apart in x and y as before, whatever their z:
    /// not when it tilts, scales or shears them (D251).
    pub fn keeps_distances(&self) -> bool {
        let [a, b, _] = &self.rows;
        is_near(a[0] * a[0] + b[0] * b[0], 1.0)
            && is_near(a[1] * a[1] + b[1] * b[1], 1.0)
            && is_near(a[0] * a[1] + b[0] * b[1], 0.0)
            && is_near(a[2], 0.0)
            && is_near(b[2], 0.0)
    }

    /// The matrix that moves points as this one and then `next`.
    pub fn then(&self, next: &Self) -> Self {
        let rows = next.rows.map(|row| {
            std::array::from_fn(|column| {
                let sum: f64 = (0..3).map(|k| row[k] * self.rows[k][column]).sum();
                sum + if column == 3 { row[3] } else { 0.0 }
            })
        });
        Self { rows }
    }

    /// The matrix that moves the points back; `None` for one that flattens them, so that
    /// nothing does.
    pub fn inverse(&self) -> Option<Self> {
        let r = &self.rows;
        // The cofactor of a place, its row and column taken round.
        let cofactor = |i: usize, j: usize| {
            let at = |k: usize, l: usize| r[(i + k) % 3][(j + l) % 3];
            at(1, 1) * at(2, 2) - at(1, 2) * at(2, 1)
        };
        let determinant: f64 = (0..3).map(|j| r[0][j] * cofactor(0, j)).sum();
        let rows = [0, 1, 2].map(|i| {
            let [a, b, c] = [0, 1, 2].map(|j| cofactor(j, i) / determinant);
            [a, b, c, -(a * r[0][3] + b * r[1][3] + c * r[2][3])]
        });
        let is_there = rows.as_flattened().iter().all(|number| number.is_finite());
        is_there.then_some(Self { rows })
    }

    /// Whether squares along x and y are so again once they are moved: when it
    /// [keeps distances](Self::keeps_distances) and turns by a multiple of 90 degrees.
    pub fn keeps_squares(&self) -> bool {
        let [a, b, _] = &self.rows;
        self.keeps_distances() && (is_near(a[0], 0.0) || is_near(b[0], 0.0))
    }

    /// How many times as large an area in x and y is once it is moved: exactly 1 for a
    /// matrix that [keeps distances](Self::keeps_distances).
    pub fn area(&self) -> f64 {
        let [a, b, _] = &self.rows;
        if self.keeps_distances() {
            return 1.0;
        }
        (a[0] * b[1] - a[1] * b[0]).abs()
    }

    /// The lowest and the highest coordinates in a box, given by its own, once it is
    /// moved.
    pub fn bounds(&self, low: [f64; 3], high: [f64; 3]) -> [[f64; 3]; 2] {
        let mut to = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
        for corner in 0..8 {
            let of = |axis: usize| if corner >> axis & 1 == 0 { low } else { high }[axis];
            let moved = self.point([of(0), of(1), of(2)]);
            for axis in 0..3 {
                to[0][axis] = to[0][axis].min(moved[axis]);
                to[1][axis] = to[1][axis].max(moved[axis]);
            }
        }
        to
    }

    /// Where a point goes.
    #[inline]
    pub fn point(&self, [x, y, z]: [f64; 3]) -> [f64; 3] {
        // In this order, as lasR adds them.
        self.rows.map(|[a, b, c, t]| a * x + b * y + c * z + t)
    }

    /// The scales and offsets of the points once they are moved: the offsets are moved
    /// too, and the scales stay.
    ///
    /// # Errors
    ///
    /// An offset that is no longer finite.
    pub fn scalings(&self, from: [Scaling; 3]) -> Result<[Scaling; 3], Error> {
        let offsets = self.point(from.map(Scaling::offset));
        let mut to = from;
        for (to, offset) in to.iter_mut().zip(offsets) {
            *to = Scaling::new(to.scale(), offset)?;
        }
        Ok(to)
    }

    /// The schema of points of this schema once they are moved.
    ///
    /// # Errors
    ///
    /// Those of [`scalings`](Self::scalings).
    pub fn schema(&self, schema: &mut Schema) -> Result<(), Error> {
        schema.set_coordinates(self.scalings(schema.coordinates())?);
        Ok(())
    }

    /// Moves every point. Each coordinate is rounded to the step of its axis.
    ///
    /// # Errors
    ///
    /// A coordinate that does not fit in `i32`, the first in the order of the points;
    /// the cloud is of no use then.
    pub fn apply(&self, cloud: &mut PointCloud) -> Result<(), MatrixError> {
        let from = cloud.schema().coordinates();
        let to = self.scalings(from).map_err(|_| MatrixError::NotFinite)?;
        let mut parts = cloud.parts_mut();
        let [ValuesMut::I32(x), ValuesMut::I32(y), ValuesMut::I32(z), ..] = &mut parts.columns[..]
        else {
            unreachable!("coordinates are the first three columns, of i32")
        };
        let blocks = x.par_chunks_mut(BLOCK).zip(y.par_chunks_mut(BLOCK));
        let blocks = blocks.zip(z.par_chunks_mut(BLOCK)).enumerate();
        let first = blocks.filter_map(|(block, ((x, y), z))| {
            let error = x.iter_mut().zip(y).zip(z).find_map(|((x, y), z)| {
                let axes = [x, y, z];
                let stored = [*axes[0], *axes[1], *axes[2]];
                let moved = self.point(std::array::from_fn(|i| from[i].coordinate(stored[i])));
                for (i, axis) in axes.into_iter().enumerate() {
                    match to[i].stored(moved[i]) {
                        Some(stored) => *axis = stored,
                        None => {
                            return Some(MatrixError::Coordinate {
                                axis: ["X", "Y", "Z"][i],
                                value: moved[i],
                                scale: to[i].scale(),
                                offset: to[i].offset(),
                            });
                        }
                    }
                }
                None
            });
            error.map(|error| (block, error))
        });
        if let Some((_, error)) = first.min_by_key(|(block, _)| *block) {
            return Err(error);
        }
        cloud.set_coordinates(to);
        Ok(())
    }
}

fn is_near(value: f64, expected: f64) -> bool {
    (value - expected).abs() <= TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [f64; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];

    /// A turn about z by an angle, and a way.
    fn turn(angle: f64, way: [f64; 3]) -> Matrix {
        let (s, c) = angle.sin_cos();
        Matrix::new([
            c, -s, 0., way[0], s, c, 0., way[1], 0., 0., 1., way[2], 0., 0., 0., 1.,
        ])
        .unwrap()
    }

    fn cloud(points: impl Iterator<Item = [i32; 3]>) -> PointCloud {
        let xy = |offset| Scaling::new(0.01, offset).unwrap();
        let schema = Schema::new(
            xy(500_000.0),
            xy(4_000_000.123),
            Scaling::new(0.00025, -7.0).unwrap(),
        );
        let points: Vec<_> = points.collect();
        let mut cloud = PointCloud::new(schema, points.len());
        let mut parts = cloud.parts_mut();
        for (axis, column) in parts.columns.iter_mut().enumerate() {
            let ValuesMut::I32(column) = column else {
                unreachable!()
            };
            column
                .iter_mut()
                .zip(&points)
                .for_each(|(v, p)| *v = p[axis]);
        }
        cloud
    }

    /// Numbers spread over the range of `i32` divided by `by`.
    fn some(by: i32) -> impl Iterator<Item = [i32; 3]> {
        let next = move |n: u32, k: u32| (n.wrapping_mul(2_654_435_761).rotate_left(k) as i32) / by;
        (0..40_000).map(move |n| [next(n, 0), next(n, 7), next(n, 17)])
    }

    #[test]
    fn the_identity_changes_nothing() {
        let before = cloud(some(1));
        let mut after = before.clone();
        Matrix::new(IDENTITY).unwrap().apply(&mut after).unwrap();
        assert_eq!(after, before);
    }

    #[test]
    fn a_turn_and_its_inverse_give_the_points_back_within_a_step() {
        let before = cloud(some(4));
        let angle = 0.7_f64;
        let mut after = before.clone();
        turn(angle, [0.0; 3]).apply(&mut after).unwrap();
        assert_ne!(after.x(), before.x());
        turn(-angle, [0.0; 3]).apply(&mut after).unwrap();
        for (a, b) in [
            (after.x(), before.x()),
            (after.y(), before.y()),
            (after.z(), before.z()),
        ] {
            assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1));
        }
    }

    #[test]
    fn a_coordinate_beyond_the_range_is_an_error_the_first_of_all() {
        let far = i32::MAX - 5;
        let points = (0..50_000).map(|n| match n {
            40_000 | 45_000 => [n, far, 0],
            _ => [n, 0, 0],
        });
        let mut cloud = cloud(points);
        // Moves y by x: 40,000 steps beyond the end.
        let mut shear = IDENTITY;
        shear[4] = 1.0;
        let error = Matrix::new(shear).unwrap().apply(&mut cloud).unwrap_err();
        let MatrixError::Coordinate { axis, value, .. } = error else {
            panic!("{error}")
        };
        assert_eq!(axis, "Y");
        let expected = 4_500_400.123 + f64::from(far) * 0.01;
        assert!((value - expected).abs() < 1e-3, "{value} {expected}");
    }

    #[test]
    fn what_a_matrix_does_to_distances() {
        let of = |change: &[(usize, f64)]| {
            let mut numbers = IDENTITY;
            change
                .iter()
                .for_each(|&(place, value)| numbers[place] = value);
            Matrix::new(numbers)
        };
        // Moved; mirrored; z alone stretched; stretched; sheared; tilted.
        let (s, c) = 0.1_f64.sin_cos();
        for (change, check, keeps) in [
            (&[(3, 1e6), (7, -5.0), (11, 3.0)][..], Ok(()), true),
            (&[(0, -1.0)], Err(MatrixError::Mirrors), true),
            (&[(10, 2.0)], Err(MatrixError::NotOrthogonal), true),
            (&[(0, 2.0)], Err(MatrixError::NotOrthogonal), false),
            (&[(1, 0.1)], Err(MatrixError::NotOrthogonal), false),
            (&[(0, 1.0 + 1e-7)], Ok(()), true),
            (&[(0, 1.0 + 1e-6)], Err(MatrixError::NotOrthogonal), false),
            (&[(5, c), (6, -s), (9, s), (10, c)], Ok(()), false),
        ] {
            let matrix = of(change).unwrap();
            assert_eq!(matrix.check(), check, "{change:?}");
            assert_eq!(matrix.keeps_distances(), keeps, "{change:?}");
        }
        assert!(turn(2.0, [1.0; 3]).check().is_ok() && turn(2.0, [1.0; 3]).keeps_distances());
        assert_eq!(of(&[(12, 1.0)]), Err(MatrixError::LastRow));
        assert_eq!(of(&[(15, 2.0)]), Err(MatrixError::LastRow));
        assert_eq!(of(&[(3, f64::INFINITY)]), Err(MatrixError::NotFinite));
        // Finite numbers whose products are not.
        let far = of(&[(0, 1e308)]).unwrap();
        assert_eq!(far.apply(&mut cloud(some(1))), Err(MatrixError::NotFinite));
    }

    /// Two one after the other, and back.
    #[test]
    fn matrices_one_after_the_other() {
        let shear = [
            2., 0.5, 0.25, 10., 0., 3., 0., -5., 1., 0., 1., 2., 0., 0., 0., 1.,
        ];
        let (first, next) = (turn(0.7, [5.0, -3.0, 1.0]), Matrix::new(shear).unwrap());
        let near = |a: [f64; 3], b: [f64; 3]| {
            assert!(
                a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9),
                "{a:?} {b:?}"
            );
        };
        let both = first.then(&next);
        for point in [[0.0; 3], [1.0, 2.0, 3.0], [-40.0, 7.5, 0.25]] {
            let moved = next.point(first.point(point));
            near(both.point(point), moved);
            near(both.inverse().unwrap().point(moved), point);
        }
        // All points come to z 0, or to one line.
        for flat in [10, 5] {
            let mut numbers = IDENTITY;
            numbers[flat] = 0.0;
            assert_eq!(Matrix::new(numbers).unwrap().inverse(), None);
        }
    }

    #[test]
    fn what_becomes_of_squares_and_areas() {
        let quarter = std::f64::consts::FRAC_PI_2;
        for (angle, squares) in [(0.0, true), (0.7, false), (quarter / 2.0, false)] {
            for quarters in 0..4 {
                let matrix = turn(angle + f64::from(quarters) * quarter, [3.0; 3]);
                assert_eq!((matrix.keeps_squares(), matrix.area()), (squares, 1.0));
            }
        }
        let of = |change: &[(usize, f64)]| {
            let mut numbers = IDENTITY;
            change.iter().for_each(|&(at, number)| numbers[at] = number);
            Matrix::new(numbers).unwrap()
        };
        // Scaled and mirrored, sheared, flattened, tilted by 60 degrees about x.
        let (s, c) = 60.0_f64.to_radians().sin_cos();
        for (matrix, area) in [
            (of(&[(0, -2.0), (5, 3.0)]), 6.0),
            (of(&[(1, 5.0)]), 1.0),
            (of(&[(0, 0.0)]), 0.0),
            (of(&[(5, c), (6, -s), (9, s), (10, c)]), c),
        ] {
            assert!(!matrix.keeps_squares());
            assert_eq!(matrix.area(), area);
        }
        let turned = turn(quarter / 2.0, [10.0, 0.0, 1.0]);
        let [low, high] = turned.bounds([0.0, 0.0, 5.0], [2.0, 2.0, 6.0]);
        let half = 2.0_f64.sqrt();
        for (a, b) in low.into_iter().zip([10.0 - half, 0.0, 6.0]) {
            assert!((a - b).abs() < 1e-12);
        }
        for (a, b) in high.into_iter().zip([10.0 + half, 2.0 * half, 7.0]) {
            assert!((a - b).abs() < 1e-12);
        }
    }
}
