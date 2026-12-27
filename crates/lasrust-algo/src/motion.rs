//! Points taken to another CRS (ST-42), and what several stages that move points do
//! together.

use std::sync::Arc;

use lasrust_core::crs::Transform;
use lasrust_core::flags::{BUFFERED, REMOVED};
use lasrust_core::{Error, PointCloud, Scaling, Schema, ValuesMut};
use rayon::prelude::*;

use crate::Matrix;

/// The points of a block of work.
const BLOCK: usize = 1 << 13;

/// The parts of each side of a box whose corners are looked at.
const PARTS: usize = 16;

/// The way of points to another CRS, with the steps that their coordinates have there. Their
/// Z stays.
#[derive(Clone, Debug)]
pub struct Reprojection {
    transform: Transform,
    /// The scale of X and Y there, when it is not that of the points before.
    scale: Option<f64>,
    offsets: [f64; 2],
    /// How long at most, before, what is 1 long there was.
    longest: f64,
}

/// How many points of a cloud found no place in another CRS, without those of its buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// They lie outside the area of one of the two CRS.
    pub outside: u64,
    /// Their coordinates do not fit in the 32-bit numbers of the points.
    pub too_far: u64,
}

impl Dropped {
    /// Both together.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self {
            outside: self.outside + other.outside,
            too_far: self.too_far + other.too_far,
        }
    }
}

impl Reprojection {
    /// For points in this box, given by its lowest and its highest X and Y. The steps are
    /// the same for all points of a run, so that they do not depend on its chunks:
    ///
    /// - between projected CRS the scale of the points stays;
    /// - for angles it is 10⁻⁸, or 10⁻⁷ for a box wider than 20;
    /// - from angles it is 0.001, or 0.01 for a box wider than 2,000,000.
    ///
    /// The offsets are whole numbers near the middle of the box.
    pub fn new(transform: Transform, low: [f64; 2], high: [f64; 2]) -> Self {
        let [from, to] = sides(&transform, low, high);
        let width = (to[0] - from[0]).max(to[1] - from[1]);
        let to_angles = transform.is_to_angles();
        let scale = match (to_angles, transform.is_from_angles()) {
            (true, _) => Some(if width <= 20.0 { 1e-8 } else { 1e-7 }),
            (false, true) => Some(if width <= 2e6 { 1e-3 } else { 1e-2 }),
            (false, false) => None,
        };
        let whole = if to_angles { 1.0 } else { 1000.0 };
        let offsets = [0, 1].map(|axis| {
            let middle = f64::midpoint(from[axis], to[axis]);
            // Nothing of the box has a place there.
            let middle = if middle.is_finite() { middle } else { 0.0 };
            (middle / whole).round() * whole
        });
        Self {
            longest: longest_back(&transform, low, high).unwrap_or(1.0),
            transform,
            scale,
            offsets,
        }
    }

    /// The way of the coordinates.
    pub fn transform(&self) -> &Transform {
        &self.transform
    }

    /// The scales and offsets of the points there.
    ///
    /// # Errors
    ///
    /// None for the numbers that [`new`](Self::new) takes.
    pub fn scalings(&self, [x, y, z]: [Scaling; 3]) -> Result<[Scaling; 3], Error> {
        let of = |axis: Scaling, offset| Scaling::new(self.scale.unwrap_or(axis.scale()), offset);
        Ok([of(x, self.offsets[0])?, of(y, self.offsets[1])?, z])
    }

    /// The schema of points of this schema there.
    ///
    /// # Errors
    ///
    /// Those of [`scalings`](Self::scalings).
    pub fn schema(&self, schema: &mut Schema) -> Result<(), Error> {
        schema.set_coordinates(self.scalings(schema.coordinates())?);
        Ok(())
    }

    /// Takes every point there, its x and y rounded to the steps, and marks those that find
    /// no place as removed.
    ///
    /// # Errors
    ///
    /// Those of [`scalings`](Self::scalings).
    pub fn apply(&self, cloud: &mut PointCloud) -> Result<Dropped, Error> {
        let from = cloud.schema().coordinates();
        let to = self.scalings(from)?;
        let parts = cloud.parts_mut();
        let mut columns = parts.columns.into_iter();
        let (Some(ValuesMut::I32(x)), Some(ValuesMut::I32(y))) = (columns.next(), columns.next())
        else {
            unreachable!("coordinates are the first three columns, of i32")
        };
        let blocks = x.par_chunks_mut(BLOCK).zip(y.par_chunks_mut(BLOCK));
        let blocks = blocks.zip(parts.flags.par_chunks_mut(BLOCK));
        let dropped = blocks.map(|((x, y), flags)| {
            let mut dropped = Dropped::default();
            for ((x, y), flags) in x.iter_mut().zip(y).zip(flags) {
                let own = u64::from(*flags & BUFFERED == 0);
                let place = [from[0].coordinate(*x), from[1].coordinate(*y)];
                let Some(there) = self.transform.at(place[0], place[1]) else {
                    *flags |= REMOVED;
                    dropped.outside += own;
                    continue;
                };
                match (to[0].stored(there.0), to[1].stored(there.1)) {
                    (Some(there_x), Some(there_y)) => (*x, *y) = (there_x, there_y),
                    _ => {
                        *flags |= REMOVED;
                        dropped.too_far += own;
                    }
                }
            }
            dropped
        });
        let dropped = dropped.reduce(Dropped::default, Dropped::and);
        cloud.set_coordinates(to);
        Ok(dropped)
    }

    /// How long at most, before, what is 1 long there was, in the box that it was made for:
    /// what a distance around a point there takes around it here. 1 when nothing in the box
    /// has a place there.
    pub fn longest_back(&self) -> f64 {
        self.longest
    }
}

/// The four derivatives at a place: those of x there by x and by y here, and those of y.
fn derivatives(transform: &Transform, [x, y]: [f64; 2]) -> Option<[f64; 4]> {
    let step = if transform.is_from_angles() {
        1e-5
    } else {
        1.0
    };
    let at = |dx: f64, dy: f64| transform.at(x + dx * step, y + dy * step);
    let (east, west) = (at(1.0, 0.0)?, at(-1.0, 0.0)?);
    let (north, south) = (at(0.0, 1.0)?, at(0.0, -1.0)?);
    let by = 2.0 * step;
    Some([
        (east.0 - west.0) / by,
        (north.0 - south.0) / by,
        (east.1 - west.1) / by,
        (north.1 - south.1) / by,
    ])
}

fn longest_back(transform: &Transform, low: [f64; 2], high: [f64; 2]) -> Option<f64> {
    let of = |place| {
        let [a, b, c, d] = derivatives(transform, place)?;
        // One over the smaller singular value.
        let sum = a * a + b * b + c * c + d * d;
        let area = (a * d - b * c).abs();
        let larger = (0.5 * (sum + (sum * sum - 4.0 * area * area).max(0.0).sqrt())).sqrt();
        Some(larger / area).filter(|back| back.is_finite())
    };
    places(low, high).filter_map(of).reduce(f64::max)
}

/// Places in a box, those at its corners and along its sides among them, row after row.
fn places(low: [f64; 2], high: [f64; 2]) -> impl Iterator<Item = [f64; 2]> {
    let at = move |axis: usize, part: usize| match part {
        PARTS => high[axis],
        part => low[axis] + (high[axis] - low[axis]) * part as f64 / PARTS as f64,
    };
    (0..=PARTS).flat_map(move |row| (0..=PARTS).map(move |column| [at(0, column), at(1, row)]))
}

/// The lowest and the highest x and y that a box has on the other side, a little too wide:
/// between two places that are looked at a side of the box is bent. Infinite, the lowest
/// above the highest, when nothing in it has a place there.
fn sides(transform: &Transform, low: [f64; 2], high: [f64; 2]) -> [[f64; 2]; 2] {
    let there: Vec<Option<[f64; 2]>> = places(low, high)
        .map(|[x, y]| transform.at(x, y).map(|(x, y)| [x, y]))
        .collect();
    let mut to = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
    for place in there.iter().flatten() {
        for axis in 0..2 {
            to[0][axis] = to[0][axis].min(place[axis]);
            to[1][axis] = to[1][axis].max(place[axis]);
        }
    }
    // How far a line over two parts lies from their middle, which is four times what it can
    // be off between two places.
    let mut bent = [0.0_f64; 2];
    let row = PARTS + 1;
    for at in 0..there.len() {
        for step in [1, row] {
            let is_inside = if step == 1 { at % row } else { at / row };
            if !(1..PARTS).contains(&is_inside) {
                continue;
            }
            if let (Some(a), Some(b), Some(c)) = (there[at - step], there[at], there[at + step]) {
                for axis in 0..2 {
                    let off = (f64::midpoint(a[axis], c[axis]) - b[axis]).abs();
                    bent[axis] = bent[axis].max(off);
                }
            }
        }
    }
    for axis in 0..2 {
        to[0][axis] -= bent[axis];
        to[1][axis] += bent[axis];
    }
    to
}

/// What one stage does to the coordinates of points.
#[derive(Clone, Debug)]
pub enum Step {
    /// `transform_with` a matrix.
    Matrix(Matrix),
    /// `transform_crs`.
    Crs(Arc<Reprojection>),
}

impl Step {
    /// The schema of points once they are moved.
    ///
    /// # Errors
    ///
    /// Those of [`Matrix::schema`] and [`Reprojection::schema`].
    pub fn schema(&self, schema: &mut Schema) -> Result<(), Error> {
        match self {
            Self::Matrix(matrix) => matrix.schema(schema),
            Self::Crs(reprojection) => reprojection.schema(schema),
        }
    }
}

/// What stages do to the coordinates of points, one after the other. Matrices that follow
/// each other are one.
#[derive(Clone, Debug)]
pub struct Motion {
    steps: Vec<Step>,
}

impl From<Matrix> for Motion {
    fn from(matrix: Matrix) -> Self {
        Self {
            steps: vec![Step::Matrix(matrix)],
        }
    }
}

impl Motion {
    /// This one and then a step, or that step alone.
    pub fn then(before: Option<&Self>, next: &Step) -> Self {
        let mut steps = before.map_or_else(Vec::new, |before| before.steps.clone());
        match (steps.last_mut(), next) {
            (Some(Step::Matrix(last)), Step::Matrix(next)) => *last = last.then(next),
            _ => steps.push(next.clone()),
        }
        Self { steps }
    }

    /// The one matrix that it is; `None` when it has a step to another CRS.
    pub fn matrix(&self) -> Option<&Matrix> {
        match &self.steps[..] {
            [Step::Matrix(matrix)] => Some(matrix),
            _ => None,
        }
    }

    /// Where a point goes; `None` for one that has no place there.
    pub fn point(&self, point: [f64; 3]) -> Option<[f64; 3]> {
        self.steps.iter().try_fold(point, |point, step| match step {
            Step::Matrix(matrix) => Some(matrix.point(point)),
            Step::Crs(crs) => {
                let (x, y) = crs.transform.at(point[0], point[1])?;
                Some([x, y, point[2]])
            }
        })
    }

    /// The lowest and the highest coordinates in a box once it is moved, those of a box to
    /// another CRS a little too wide. Infinite when nothing in the box has a place there.
    pub fn bounds(&self, low: [f64; 3], high: [f64; 3]) -> [[f64; 3]; 2] {
        self.steps
            .iter()
            .fold([low, high], |[low, high], step| match step {
                Step::Matrix(matrix) => matrix.bounds(low, high),
                Step::Crs(crs) => {
                    let of = |v: [f64; 3]| [v[0], v[1]];
                    let [a, b] = sides(&crs.transform, of(low), of(high));
                    [[a[0], a[1], low[2]], [b[0], b[1], high[2]]]
                }
            })
    }

    /// Whether two points are as far apart in x and y as before ([`Matrix::keeps_distances`]):
    /// never in another CRS.
    pub fn keeps_distances(&self) -> bool {
        self.matrix().is_some_and(Matrix::keeps_distances)
    }

    /// How long at most, before, what is 1 long now was, in the box of the run; `None` with a
    /// matrix that does not keep distances.
    pub fn longest_back(&self) -> Option<f64> {
        let of = |step: &Step| match step {
            Step::Matrix(matrix) => matrix.keeps_distances().then_some(1.0),
            Step::Crs(crs) => Some(crs.longest),
        };
        self.steps.iter().map(of).product()
    }

    /// Whether the height of a point says where its x and y go.
    pub fn tilts(&self) -> bool {
        self.steps.iter().any(|step| match step {
            Step::Matrix(matrix) => {
                let rows = matrix.rows();
                rows[0][2] != 0.0 || rows[1][2] != 0.0
            }
            Step::Crs(_) => false,
        })
    }

    /// The way back; `None` when a matrix has none.
    pub fn inverse(&self) -> Option<Self> {
        let back = |step: &Step| match step {
            Step::Matrix(matrix) => matrix.inverse().map(Step::Matrix),
            Step::Crs(crs) => Some(Step::Crs(Arc::new(Reprojection {
                transform: crs.transform.reversed(),
                ..Reprojection::clone(crs)
            }))),
        };
        let steps: Option<_> = self.steps.iter().rev().map(back).collect();
        Some(Self { steps: steps? })
    }

    /// How many times as large an area in x and y is around a place once it is moved; 1 where
    /// that cannot be told.
    pub fn area(&self, [x, y]: [f64; 2]) -> f64 {
        let mut place = [x, y, 0.0];
        let mut area = 1.0;
        for step in &self.steps {
            match step {
                Step::Matrix(matrix) => {
                    area *= matrix.area();
                    place = matrix.point(place);
                }
                Step::Crs(crs) => {
                    let of = [place[0], place[1]];
                    let there = crs.transform.at(of[0], of[1]);
                    let (Some([a, b, c, d]), Some((x, y))) =
                        (derivatives(&crs.transform, of), there)
                    else {
                        return 1.0;
                    };
                    area *= (a * d - b * c).abs();
                    place = [x, y, place[2]];
                }
            }
        }
        area
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::crs::Crs;

    use super::*;

    fn transform(from: u32, to: u32) -> Transform {
        let of = |code| Crs::from_codes(Some(code), None);
        Transform::new(&of(from), &of(to)).unwrap()
    }

    /// The box holds every place of the one before, also where a pole or the line where the
    /// longitudes begin anew lies in it, and is hardly wider for a small one.
    #[test]
    fn the_box_there_holds_what_lay_in_it() {
        let boxes = [
            (
                32631,
                4326,
                [400_000.0, 5_000_000.0],
                [600_000.0, 5_400_000.0],
            ),
            (32631, 3857, [400_000.0, 0.0], [600_000.0, 9_000_000.0]),
            (28992, 32632, [100_000.0, 400_000.0], [101_000.0, 401_000.0]),
            (3413, 4326, [-900_000.0, -700_000.0], [500_000.0, 800_000.0]),
            (4326, 3035, [-5.0, 40.0], [20.0, 60.0]),
        ];
        for (from, to, low, high) in boxes {
            let there = transform(from, to);
            let [a, b] = sides(&there, low, high);
            let mut least = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
            for at in 0..101 * 101 {
                let part = [at % 101, at / 101].map(|v| f64::from(v) / 100.0);
                let of = |axis: usize| low[axis] + part[axis] * (high[axis] - low[axis]);
                let (x, y) = there.at(of(0), of(1)).unwrap();
                for (axis, v) in [x, y].into_iter().enumerate() {
                    assert!(a[axis] <= v && v <= b[axis], "{from} {to}: {x} {y}");
                    least[0][axis] = least[0][axis].min(v);
                    least[1][axis] = least[1][axis].max(v);
                }
            }
            if ![3413, 32631].contains(&from) || to == 4326 && from != 3413 {
                for axis in 0..2 {
                    let width = least[1][axis] - least[0][axis];
                    assert!(b[axis] - a[axis] < 1.03 * width, "{from} {to}");
                }
            }
        }
    }

    #[test]
    fn a_motion_of_several_steps() {
        let turn = Matrix::new([
            0., -1., 0., 5e5, 1., 0., 0., 5e6, 0., 0., 2., 1., 0., 0., 0., 1.,
        ])
        .unwrap();
        let (low, high) = ([400_000.0, 4_900_000.0], [600_000.0, 5_100_000.0]);
        let crs = Reprojection::new(transform(32631, 4326), low, high);
        // Whole degrees near the middle, and steps of a millimetre.
        assert_eq!((crs.scale, crs.offsets), (Some(1e-8), [3.0, 45.0]));
        let first = Motion::then(None, &Step::Matrix(turn));
        let both = Motion::then(Some(&first), &Step::Crs(Arc::new(crs)));
        assert!(both.matrix().is_none() && !both.keeps_distances() && !both.tilts());
        assert_eq!(
            Motion::then(Some(&first), &Step::Matrix(turn)).steps.len(),
            1
        );

        let place = [1000.0, 2000.0, 7.0];
        let there = both.point(place).unwrap();
        let (x, y) = transform(32631, 4326).at(498_000.0, 5_001_000.0).unwrap();
        assert_eq!(there, [x, y, 15.0]);
        let back = both.inverse().unwrap().point(there).unwrap();
        assert!(
            back.iter().zip(place).all(|(a, b)| (a - b).abs() < 1e-6),
            "{back:?}"
        );
        // The square metres of a degree by a degree at 45 degrees north.
        let area = both.area([place[0], place[1]]);
        assert!(
            (1.0 / area / (78_847.0 * 111_132.0) - 1.0).abs() < 5e-3,
            "{area}"
        );
    }

    /// The farthest that a metre there reaches here: the metre of web Mercator is shorter
    /// away from the equator.
    #[test]
    fn how_long_a_distance_was() {
        let of =
            |from, to, low, high| Reprojection::new(transform(from, to), low, high).longest_back();
        let (low, high) = ([499_000.0, 6_650_000.0], [501_000.0, 6_652_000.0]);
        let back = of(32631, 3857, low, high);
        assert!((back - 0.5).abs() < 0.005, "{back}");
        let back = of(32631, 4326, low, high);
        assert!((back - 111_400.0).abs() < 200.0, "{back}");
    }

    /// A point without a place there is marked, and counts when it is the chunk's own.
    #[test]
    fn points_without_a_place_there_go() {
        let of = |scale, offset| Scaling::new(scale, offset).unwrap();
        let schema = Schema::new(of(0.01, 0.0), of(0.01, 0.0), of(0.01, 0.0));
        let mut cloud = PointCloud::new(schema, 4);
        let columns = [
            [10_00, 11_00, 10_00, 10_00],
            [45_00, 46_00, 95_00, 95_00],
            [1, 2, 3, 4],
        ];
        for (column, from) in cloud.parts_mut().columns.iter_mut().zip(columns) {
            let ValuesMut::I32(column) = column else {
                unreachable!()
            };
            column.copy_from_slice(&from);
        }
        cloud.flags_mut()[3] = BUFFERED;
        let there = transform(4326, 32632);
        let crs = Reprojection::new(there.clone(), [10.0, 45.0], [11.0, 46.0]);
        let dropped = crs.apply(&mut cloud).unwrap();
        assert_eq!((dropped.outside, dropped.too_far), (1, 0));
        assert_eq!(cloud.flags(), [0, 0, REMOVED, BUFFERED | REMOVED]);
        assert_eq!(cloud.z(), [1, 2, 3, 4]);
        let [x, y, _] = cloud.schema().coordinates();
        assert_eq!((x.scale(), x.offset() % 1000.0), (0.001, 0.0));
        let (east, north) = there.at(11.0, 46.0).unwrap();
        assert!((x.coordinate(cloud.x()[1]) - east).abs() <= 0.000_501);
        assert!((y.coordinate(cloud.y()[1]) - north).abs() <= 0.000_501);
    }
}
