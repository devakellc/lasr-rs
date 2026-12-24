//! Points moved by a matrix (ST-14).

use std::fmt;

use lasr_core::{Error, PointCloud, Scaling, Schema, ValuesMut};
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
}
