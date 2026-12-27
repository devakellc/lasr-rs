//! One point of each voxel or cell: the stages `sampling_voxel`,
//! `sampling_pixel` and `filter_grid`; and points that keep a distance:
//! `sampling_poisson` ([`poisson()`]); and the latest points of each cell:
//! `keep_latest`.
//!
//! Each function takes the points that the filter of the stage matches, and
//! gives those that go, for [`mark_removed`](crate::removal::mark_removed).
//! The others are not looked at and not in the result: they stay with the stages
//! `sampling_*`, and the caller of [`grid`] removes them too (FX-19). A result is the same
//! for any number of threads (EN-40).
//!
//! Ported from lasR at the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0):
//! what is kept by `LASRsamplingvoxels`, `LASRsamplingpixels` and
//! `LASRsamplingpoisson` of `src/LASRstages/sampling.cpp` and by
//! `LASRfiltergrid` of `src/LASRstages/filter.cpp`, but neither their
//! registries of all the voxels of a box nor their random numbers (see
//! `THIRD_PARTY.md`).
//!
//! [`latest`] is the stage `keep_latest` of a fork of lasR, `devakellc/lasR` at the
//! commit `8c038488` (GPL-3.0): `LASRkeeplatest` of `src/LASRstages/keeplatest.cpp`.

mod poisson;

use std::cmp::Ordering;

use rayon::prelude::*;

pub use poisson::poisson;

use crate::mask::Mask;
use crate::voxels::{CellError, Cells, Coordinates, Lattice, extremes};

/// In which order points are looked at, the first being kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// That of the cloud: lasR's `shuffle_size` of 0.
    Cloud,
    /// A random one, made by this seed from the coordinates of each point, so
    /// that two chunks that share a seed order the points they both read in the
    /// same way, also when a conversion without loss gave them another scale or
    /// offset (FX-18). Points at one place are in the order of the cloud.
    ///
    /// Two stages in a row must not share it: a point that the first kept has a
    /// low rank among those around it, and the second would see the same. A
    /// stage takes [`Order::of_stage`].
    Random(u64),
}

/// Which point of a cell is kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice<'a> {
    /// The first in an order.
    First(Order),
    /// The one with the lowest of these values, one for each point of the
    /// cloud; of equal ones the first in the cloud. One that is not a number is
    /// kept only where there is no number.
    Lowest(&'a [f64]),
    /// The one with the highest, in the same way.
    Highest(&'a [f64]),
}

/// Which point of a cell [`grid`] keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extreme {
    /// The lowest Z.
    Lowest,
    /// The highest Z.
    Highest,
}

/// A step of SplitMix64.
fn mix(state: u64) -> u64 {
    let z = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Order {
    /// The random order of a stage (EN-41): the seed of the run mixed with the
    /// place of the stage in the pipeline, counted from 0, and with nothing of
    /// the chunk. It is a part of the result of a run and does not change.
    pub fn of_stage(run: u64, stage: u32) -> Self {
        Self::Random(mix(mix(run) ^ u64::from(stage)))
    }
}

/// What orders the points of a cloud: the least rank first, and of equal ones
/// the first in the cloud.
struct Ranks {
    seed: u64,
    steps: [Step; 3],
}

impl Ranks {
    /// `None` for the order of the cloud.
    fn new(order: Order, coordinates: &Coordinates) -> Option<Self> {
        let Order::Random(seed) = order else {
            return None;
        };
        Some(Self {
            seed: mix(seed),
            steps: [0, 1, 2].map(|axis| Step::of(coordinates.scaling(axis).scale())),
        })
    }

    #[inline]
    fn of(&self, at: [f64; 3]) -> u64 {
        let places = at.iter().zip(&self.steps);
        places.fold(self.seed, |state, (&v, step)| mix(state ^ step.place(v)))
    }
}

/// The decimal step that the coordinates of an axis are rounded to before they
/// are ranked: a hundredth of the first digit of the scale, 0.0001 for scales of
/// 0.01 and 0.025. The `f64` of one place differ in their last bits with the
/// offset they were made from, which the rounding takes away.
#[derive(Clone, Copy, Debug)]
struct Step {
    /// The step is 10 to this power.
    power: i32,
    /// How many steps make 1, or how many units make a step: the one that is a
    /// whole number.
    whole: f64,
}

impl Step {
    fn of(scale: f64) -> Self {
        // By way of the shortest decimal, which is exact and the same on every
        // machine; logarithms and powers are not.
        let digits = format!("{scale:e}");
        let power = digits
            .split_once('e')
            .and_then(|(_, power)| power.parse().ok());
        let power: i32 = power.unwrap_or(0) - 2;
        let whole = format!("1e{}", power.abs())
            .parse()
            .unwrap_or(f64::INFINITY);
        Self { power, whole }
    }

    /// One number for one place, whatever the step: that of its shortest decimal.
    #[inline]
    fn place(self, coordinate: f64) -> u64 {
        let steps = if self.power < 0 {
            coordinate * self.whole
        } else {
            coordinate / self.whole
        };
        let steps = steps.round();
        // Beyond, steps are finer than `f64`.
        if steps.is_nan() || steps.abs() >= (1u64 << 53) as f64 {
            return coordinate.to_bits();
        }
        let mut digits = steps.abs() as u64;
        if digits == 0 {
            return 0;
        }
        let mut power = self.power;
        while digits.is_multiple_of(10) {
            digits /= 10;
            power += 1;
        }
        (digits << 1 | u64::from(steps < 0.0)) ^ (power as u64) << 54
    }
}

/// The points of `points` that go when each voxel keeps one, the first in
/// `order`: the stage `sampling_voxel`.
///
/// The voxels are cubes of side `res` on whole multiples of it. A point on a
/// side is in the voxel above, east or north of it.
///
/// A voxel reaches less than `res` from any of its points: with a buffer of
/// `res`, and one seed for the run, all chunks keep the same point of a voxel
/// that they share.
///
/// # Errors
///
/// When `res` is not a finite number above 0, or too small to tell the voxels
/// of the coordinates apart.
///
/// # Panics
///
/// When the mask is not of as many points as the coordinates.
pub fn voxels(
    coordinates: &Coordinates,
    points: &Mask,
    res: f64,
    order: Order,
) -> Result<Mask, CellError> {
    let cells = Cells::of(&Lattice::voxels([res; 3])?, coordinates, points)?;
    Ok(first(&cells, coordinates, points, order))
}

/// The points of `points` that go when each cell keeps one: the stage
/// `sampling_pixel`.
///
/// The cells are those of DM-28 and DM-29, squares of side `res` on whole
/// multiples of it, but without an outer edge: a point on a line is always in
/// the cell east or south of it. The buffer is that of [`voxels`].
///
/// # Errors
///
/// As [`voxels`].
///
/// # Panics
///
/// When the mask or the values are not of as many points as the coordinates.
pub fn pixels(
    coordinates: &Coordinates,
    points: &Mask,
    res: f64,
    choice: Choice,
) -> Result<Mask, CellError> {
    if let Choice::Lowest(values) | Choice::Highest(values) = choice {
        assert_eq!(values.len(), coordinates.len(), "values of another cloud");
    }
    let cells = Cells::of(&Lattice::cells(res)?, coordinates, points)?;
    Ok(match choice {
        Choice::First(order) => first(&cells, coordinates, points, order),
        Choice::Lowest(values) => extreme(&cells, points, Extreme::Lowest, |point| {
            values[point as usize]
        }),
        Choice::Highest(values) => extreme(&cells, points, Extreme::Highest, |point| {
            values[point as usize]
        }),
    })
}

/// The points of `points` that go when each cell keeps its lowest or its
/// highest one, of equal ones the first in the cloud: the stage `filter_grid`.
/// It is [`pixels`] for Z.
///
/// The stage also deletes the points that its filter leaves out, as in lasR
/// (FX-19). They are not in the result: the caller marks those that are not in
/// `points` as removed as well.
///
/// # Errors
///
/// As [`voxels`].
///
/// # Panics
///
/// When the mask is not of as many points as the coordinates.
pub fn grid(
    coordinates: &Coordinates,
    points: &Mask,
    res: f64,
    keep: Extreme,
) -> Result<Mask, CellError> {
    if let Some(kept) = extremes(coordinates, points, res, keep == Extreme::Highest)? {
        return Ok(but(points, &kept));
    }
    let cells = Cells::of(&Lattice::cells(res)?, coordinates, points)?;
    let z = |point: u32| coordinates.along(2, point as usize);
    Ok(extreme(&cells, points, keep, z))
}

/// The points of `points` that go because a cell has later ones: the stage
/// `keep_latest` (FX-36). A point goes when its value, a time, is more than `window`
/// below the highest of the points of its cell. One that is not a number stays, and
/// counts for none of the others.
///
/// The cells are those of [`pixels`], and so is the buffer.
///
/// # Errors
///
/// As [`voxels`].
///
/// # Panics
///
/// When the mask or the values are not of as many points as the coordinates.
pub fn latest(
    coordinates: &Coordinates,
    points: &Mask,
    res: f64,
    values: &[f64],
    window: f64,
) -> Result<Mask, CellError> {
    assert_eq!(values.len(), coordinates.len(), "values of another cloud");
    let cells = Cells::of(&Lattice::cells(res)?, coordinates, points)?;
    let kept: Vec<Vec<u32>> = (0..cells.len())
        .into_par_iter()
        .with_min_len(CELLS)
        .fold(Vec::new, |mut kept, cell| {
            let of = &cells.points[cells.range(cell)];
            let value = |point: u32| values[point as usize];
            // `max` passes over what is not a number.
            let last = of.iter().map(|&point| value(point));
            let last = last.fold(f64::NEG_INFINITY, f64::max);
            let is_old = |&point: &u32| last - value(point) > window;
            kept.extend(of.iter().copied().filter(|point| !is_old(point)));
            kept
        })
        .collect();
    let mut gone = points.clone();
    kept.iter()
        .flatten()
        .for_each(|&point| gone.remove(point as usize));
    Ok(gone)
}

fn first(cells: &Cells, coordinates: &Coordinates, points: &Mask, order: Order) -> Mask {
    let Some(ranks) = Ranks::new(order, coordinates) else {
        return all_but(cells, points, |of| of[0]);
    };
    all_but(cells, points, |of| {
        let ranked = of
            .iter()
            .map(|&point| (ranks.of(coordinates.at(point as usize)), point));
        ranked.min().map_or(of[0], |(_, point)| point)
    })
}

fn extreme(cells: &Cells, points: &Mask, keep: Extreme, value: impl Fn(u32) -> f64 + Sync) -> Mask {
    let wins = match keep {
        Extreme::Lowest => Ordering::Less,
        Extreme::Highest => Ordering::Greater,
    };
    all_but(cells, points, |of| {
        let mut best = (value(of[0]), of[0]);
        for &point in &of[1..] {
            let new = value(point);
            if new.partial_cmp(&best.0) == Some(wins) || best.0.is_nan() && !new.is_nan() {
                best = (new, point);
            }
        }
        best.1
    })
}

/// The cells of a block of work.
const CELLS: usize = 1 << 10;

/// The points but the one that `keep` picks of each cell.
fn all_but(cells: &Cells, points: &Mask, keep: impl Fn(&[u32]) -> u32 + Sync) -> Mask {
    let kept: Vec<u32> = (0..cells.len())
        .into_par_iter()
        .with_min_len(CELLS)
        .map(|cell| keep(&cells.points[cells.range(cell)]))
        .collect();
    but(points, &kept)
}

fn but(points: &Mask, kept: &[u32]) -> Mask {
    let mut gone = points.clone();
    kept.iter().for_each(|&point| gone.remove(point as usize));
    gone
}
