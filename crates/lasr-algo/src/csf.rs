//! The ground points of a cloud by a cloth simulation (ST-18).
//!
//! Ported from the CSF library of W. Zhang, J. Qi and others (Copyright 2017
//! State Key Laboratory of Remote Sensing Science, Institute of Remote Sensing
//! Science and Engineering, Beijing Normal University; Apache License, version
//! 2.0), as lasR ships it in `src/vendor/csf` at commit `c16f7aa9` (`v0.23`),
//! and from how lasR calls it, `src/LASRstages/csf.cpp` (GPL-3.0). Zhang W, Qi
//! J, Wan P, Wang H, Xie D, Wang X, Yan G: An Easy-to-Use Airborne LiDAR Data
//! Filtering Method Based on Cloth Simulation. Remote Sensing 2016, 8(6), 501.
//! The code was rewritten in Rust, on columns, and changed as told below.
//!
//! The cloud is turned upside down and a cloth falls on it: a grid of particles
//! that move along the vertical only. In every step each particle falls, is
//! drawn towards its 16 neighbours at a distance of 1 and 2 particles, and
//! stops for good where it meets the points. Ground is what lies close to the
//! cloth in the end.
//!
//! The result is that of lasR with one thread, bit for bit, for any number of
//! threads (EN-40). A particle is drawn with its neighbours, one particle after
//! the other, so that the order decides the result; lasR runs that loop on
//! several threads without a lock, and its result with them is another one from
//! run to run. Here the threads keep the order wherever it matters (the module
//! `simulation`).

mod heights;
mod simulation;
mod smoothing;
#[cfg(all(test, not(miri)))]
mod tests;

use std::fmt;
use std::num::NonZeroUsize;

use lasr_core::BoundingBox;
use rayon::prelude::*;

/// The points or particles of a block of work, and the fewest for a thread, about half
/// a millisecond of a step. With less the threads would wait for each other more than
/// they work, all the more on a machine that is busy with something else.
const WORK: usize = 1 << 16;

/// The particles that the cloth has beyond the points on each side.
const BORDER: f64 = 2.0;

/// The most particles of a cloth, as many as lasR can count.
const MOST: f64 = i32::MAX as f64;

/// The parameters of the simulation, by the names of the JSON keys. Those that
/// lasR holds in `f32` are of that type here, since the rounding changes the
/// result: 0.65 is 0.64999998 there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    /// Lays the cloth on the ground where a slope kept it off, once it is still.
    pub slope_smooth: bool,
    /// Points closer to the cloth than this, along the vertical, are ground.
    pub class_threshold: f32,
    /// The distance between particles, in the unit of the coordinates.
    pub cloth_resolution: f32,
    /// How stiff the cloth is: the times that two particles are drawn to each
    /// other in a step. More than 14 is as good as without an end.
    pub rigidness: u32,
    /// The most steps. The simulation stops before when nothing moves by 0.005.
    pub iterations: u32,
    /// The time of a step.
    pub time_step: f32,
}

impl Default for Parameters {
    /// The defaults of the stage in lasR (`LASRcsf::set_parameters`).
    fn default() -> Self {
        Self {
            slope_smooth: false,
            class_threshold: 0.5,
            cloth_resolution: 0.5,
            rigidness: 1,
            iterations: 500,
            time_step: 0.65,
        }
    }
}

impl Parameters {
    /// Whether the parameters make sense, which a stage asks before anything is
    /// read.
    ///
    /// # Errors
    ///
    /// [`Error::Parameter`] for a `cloth_resolution` or a `time_step` that is
    /// not above 0, a `class_threshold` below 0, and any that is not finite.
    pub fn check(&self) -> Result<(), Error> {
        let above = |v: f32| v.is_finite() && v > 0.0;
        let threshold = self.class_threshold;
        let refuse = |name, value: f32, expected| {
            let value = value.into();
            Err(Error::Parameter {
                name,
                value,
                expected,
            })
        };
        if !above(self.cloth_resolution) {
            refuse("cloth_resolution", self.cloth_resolution, "above 0")
        } else if !above(self.time_step) {
            refuse("time_step", self.time_step, "above 0")
        } else if !(threshold.is_finite() && threshold >= 0.0) {
            refuse("class_threshold", threshold, "0 or more")
        } else {
            Ok(())
        }
    }
}

/// Why the ground of a cloud cannot be found.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A parameter that makes no sense.
    Parameter {
        /// Its JSON key.
        name: &'static str,
        /// Its value.
        value: f64,
        /// What it has to be, in words.
        expected: &'static str,
    },
    /// A coordinate that is NaN or infinite.
    NotFinite {
        /// The first such point.
        point: usize,
    },
    /// A cloth of more than 2,147,483,647 particles.
    TooLarge {
        /// The particles along x.
        columns: f64,
        /// The particles along y.
        rows: f64,
    },
    /// Particles that lie closer than coordinates of this size can tell.
    TooFine {
        /// `cloth_resolution`.
        resolution: f64,
    },
    /// The system does not give the memory of the cloth.
    Memory {
        /// The bytes that it takes ([`memory`]).
        bytes: u64,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter {
                name,
                value,
                expected,
            } => write!(f, "'{name}' is {value}: it must be a number {expected}"),
            Self::NotFinite { point } => write!(
                f,
                "a coordinate of point {point} is not a finite number: no cloth can be laid on it"
            ),
            Self::TooLarge { columns, rows } => write!(
                f,
                "the cloth would have {columns} by {rows} particles, more than {MOST}: take a \
                 larger 'cloth_resolution' or smaller chunks"
            ),
            Self::TooFine { resolution } => write!(
                f,
                "'cloth_resolution' is {resolution}, less than the coordinates can tell apart"
            ),
            Self::Memory { bytes } => write!(
                f,
                "no memory for the cloth, which takes {bytes} bytes: take a larger \
                 'cloth_resolution' or smaller chunks"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// The bytes that [`classify`] needs at its peak for the points of `bounds`,
/// beside the points and one byte for each of them: 29 for a particle, 30 with
/// `slope_smooth`. It allocates nothing, and gives `u64::MAX` for a cloth that
/// is too large for [`classify`] or parameters that it refuses.
pub fn memory(bounds: &BoundingBox, parameters: &Parameters) -> u64 {
    if parameters.check().is_err() {
        return u64::MAX;
    }
    let resolution = f64::from(parameters.cloth_resolution);
    let columns = particles(bounds.xmin(), bounds.xmax(), resolution);
    let rows = particles(bounds.ymin(), bounds.ymax(), resolution);
    if columns * rows > MOST {
        return u64::MAX;
    }
    bytes((columns * rows) as u64, parameters)
}

fn bytes(particles: u64, parameters: &Parameters) -> u64 {
    // Two heights (8 and 8), and one of these: for the search for the ground a mark
    // (1), a distance (4), an end (4) and a list (4); in the fall the last height (8)
    // and whether a particle moves (1); for `smoothing` the same (1), the marks (1),
    // places and lists (4, 4 and 4).
    particles * if parameters.slope_smooth { 30 } else { 29 }
}

/// The particles along one axis.
fn particles(min: f64, max: f64, resolution: f64) -> f64 {
    ((max - min) / resolution).floor() + 2.0 * BORDER
}

/// Whether each point is ground, in the order of the points. Without points
/// there is none.
///
/// Of points equally close to a particle, the first is the ground under it: the
/// result depends on the order of the points there, as in lasR, and on nothing
/// else (EN-40). It runs on the current pool of rayon, on `threads` of its threads at
/// most: the threads of one cloth wait for each other, so that several cloths side by
/// side are faster with fewer each (D322).
///
/// # Errors
///
/// [`Error`], before anything that grows with the cloth is allocated.
///
/// # Panics
///
/// When the columns are not of the same length.
pub fn classify(
    x: &[f64],
    y: &[f64],
    z: &[f64],
    parameters: &Parameters,
    threads: NonZeroUsize,
) -> Result<Vec<bool>, Error> {
    let threads = threads.get();
    assert!(
        x.len() == y.len() && y.len() == z.len(),
        "columns of different lengths"
    );
    parameters.check()?;
    if x.is_empty() {
        return Ok(Vec::new());
    }
    let points = Points { x, y, z };
    let cloth = Cloth::of(points, parameters, threads)?;
    let heights = drape(points, &cloth, parameters, threads)?;
    let threshold = parameters.class_threshold.into();
    Ok(cloth.near(points, &heights, threshold, threads))
}

/// The columns of the points.
#[derive(Clone, Copy)]
struct Points<'a> {
    x: &'a [f64],
    y: &'a [f64],
    z: &'a [f64],
}

/// The grid of the particles, rows by y and in a row by x.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cloth {
    /// The particles of a row, 4 or more.
    columns: usize,
    /// 4 or more.
    rows: usize,
    /// The first particle.
    x: f64,
    y: f64,
    /// The height at which the cloth starts, upside down as all its heights.
    start: f64,
    /// The distance between particles.
    step: f64,
}

impl Cloth {
    /// The cloth over the points, of which there is one at least.
    fn of(points: Points<'_>, parameters: &Parameters, threads: usize) -> Result<Self, Error> {
        let (xmin, xmax) = range(points.x, threads);
        let (ymin, ymax) = range(points.y, threads);
        let (zmin, zmax) = range(points.z, threads);
        if [xmin, xmax, ymin, ymax, zmin, zmax]
            .iter()
            .any(|v| !v.is_finite())
        {
            let bad = |&i: &usize| {
                !(points.x[i].is_finite() && points.y[i].is_finite() && points.z[i].is_finite())
            };
            let point = (0..points.x.len()).find(bad).unwrap_or(0);
            return Err(Error::NotFinite { point });
        }
        let step = f64::from(parameters.cloth_resolution);
        let columns = particles(xmin, xmax, step);
        let rows = particles(ymin, ymax, step);
        if columns * rows > MOST {
            return Err(Error::TooLarge { columns, rows });
        }
        let cloth = Self {
            columns: columns as usize,
            rows: rows as usize,
            x: xmin - BORDER * step,
            y: ymin - BORDER * step,
            start: -zmin + 0.05,
            step,
        };
        // Places grow with the coordinates, so the last ones tell for all. The
        // particle after the last can be asked for when a width rounds down and
        // the place up (`near`).
        let fits = |last: f64, first: f64, count: usize| {
            let place = (last - first) / step;
            ((place + 0.5) as usize) < count && (place as usize) < count
        };
        if fits(xmax, cloth.x, cloth.columns) && fits(ymax, cloth.y, cloth.rows) {
            Ok(cloth)
        } else {
            Err(Error::TooFine { resolution: step })
        }
    }

    fn len(&self) -> usize {
        self.columns * self.rows
    }

    /// Whether each point lies within `threshold` of the cloth, whose height
    /// between four particles is bilinear.
    fn near(
        &self,
        points: Points<'_>,
        heights: &[f64],
        threshold: f64,
        threads: usize,
    ) -> Vec<bool> {
        let last = heights.len() - 1;
        let near = |i: usize| {
            let (dx, dy) = (points.x[i] - self.x, points.y[i] - self.y);
            let (column, row) = ((dx / self.step) as usize, (dy / self.step) as usize);
            let right = (dx - column as f64 * self.step) / self.step;
            let up = (dy - row as f64 * self.step) / self.step;
            // A width of 9.999… steps has no particle at 10, and a point there can
            // be at a place of 10.000…: its neighbours to the right are then the
            // first of the next row, as in lasR, with a weight of next to nothing.
            // Past the last row lasR reads beyond its memory.
            let at = |row: usize, column: usize| heights[(row * self.columns + column).min(last)];
            let height = at(row, column) * (1.0 - right) * (1.0 - up)
                + at(row + 1, column) * (1.0 - right) * up
                + at(row + 1, column + 1) * right * up
                + at(row, column + 1) * right * (1.0 - up);
            (height - -points.z[i]).abs() < threshold
        };
        (0..points.x.len())
            .into_par_iter()
            .with_min_len(block(points.x.len(), threads))
            .map(near)
            .collect()
    }
}

/// The size of the blocks in which this many values are worked on: no more of them than
/// `threads`.
fn block(values: usize, threads: usize) -> usize {
    WORK.max(values.div_ceil(threads))
}

/// The least and the largest value; NaN when there is one.
fn range(values: &[f64], threads: usize) -> (f64, f64) {
    let widen = |(min, max): (f64, f64), (low, high): (f64, f64)| {
        if min.is_nan() || low.is_nan() {
            (f64::NAN, f64::NAN)
        } else {
            (min.min(low), max.max(high))
        }
    };
    let none = (f64::INFINITY, f64::NEG_INFINITY);
    values
        .par_chunks(block(values.len(), threads))
        .map(|block| block.iter().fold(none, |range, &v| widen(range, (v, v))))
        .reduce(|| none, widen)
}

/// The heights of the cloth once it has fallen, upside down.
fn drape(
    points: Points<'_>,
    cloth: &Cloth,
    parameters: &Parameters,
    threads: usize,
) -> Result<Vec<f64>, Error> {
    let heights::Ground { heights, stuck } = heights::ground(points, cloth, parameters)?;
    let stuck = parameters.slope_smooth.then_some(stuck);
    let (mut positions, mut movable) = simulation::run(&heights, cloth, parameters, threads)?;
    if let Some(stuck) = stuck {
        smoothing::run(&mut positions, &mut movable, &heights, stuck, cloth)
            .map_err(|_| no_memory(cloth, parameters))?;
    }
    Ok(positions)
}

fn no_memory(cloth: &Cloth, parameters: &Parameters) -> Error {
    let bytes = bytes(cloth.len() as u64, parameters);
    Error::Memory { bytes }
}

/// As many values as the cloth has particles, or an error when the system has no
/// memory for them.
fn filled<T>(
    cloth: &Cloth,
    parameters: &Parameters,
    value: impl FnMut() -> T,
) -> Result<Vec<T>, Error> {
    let mut values = reserved(cloth, parameters, 0)?;
    values.resize_with(cloth.len(), value);
    Ok(values)
}

/// Room for as many values and some more.
fn reserved<T>(cloth: &Cloth, parameters: &Parameters, more: usize) -> Result<Vec<T>, Error> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(cloth.len() + more)
        .map_err(|_| no_memory(cloth, parameters))?;
    Ok(values)
}

/// The neighbours of a particle, columns and rows away, in the order in which
/// the constructor of lasR's `Cloth` enters them: it goes over the particles
/// column by column and joins each to those to the right and above, for the
/// distance of 1 and then for that of 2.
const NEIGHBOURS: [(isize, isize); 16] = [
    (-1, -1),
    (-1, 0),
    (-1, 1),
    (0, -1),
    (1, -1),
    (1, 0),
    (0, 1),
    (1, 1),
    (-2, -2),
    (-2, 0),
    (-2, 2),
    (0, -2),
    (2, -2),
    (2, 0),
    (0, 2),
    (2, 2),
];

/// The neighbours of the particle at a column and a row that the cloth has.
fn neighbours(
    column: usize,
    row: usize,
    columns: usize,
    rows: usize,
) -> impl Iterator<Item = usize> {
    NEIGHBOURS.iter().filter_map(move |&(dx, dy)| {
        let x = column.checked_add_signed(dx).filter(|&x| x < columns)?;
        let y = row.checked_add_signed(dy).filter(|&y| y < rows)?;
        Some(y * columns + x)
    })
}
