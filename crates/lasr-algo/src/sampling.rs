//! One point of each voxel or cell: the stages `sampling_voxel`,
//! `sampling_pixel` and `filter_grid`; and points that keep a distance:
//! `sampling_poisson` ([`poisson()`]).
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

mod poisson;

use std::cmp::Ordering;

use rayon::prelude::*;

pub use poisson::poisson;

use crate::cells::{CellError, Cells, Coordinates, Lattice};
use crate::mask::Mask;

/// In which order points are looked at, the first being kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// That of the cloud: lasR's `shuffle_size` of 0.
    Cloud,
    /// A random one, made by this seed from the coordinates of each point, so
    /// that two chunks that share a seed order the points they both read in the
    /// same way. Points at one place are in the order of the cloud.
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
    /// What orders a point before the others; its number decides between equals.
    #[inline]
    fn rank(self, at: [f64; 3]) -> u64 {
        match self {
            Self::Cloud => 0,
            // `+ 0.0`: -0 and 0 are one place.
            Self::Random(seed) => at
                .iter()
                .fold(mix(seed), |state, v| mix(state ^ (v + 0.0).to_bits())),
        }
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
    let cells = Cells::of(&Lattice::cells(res)?, coordinates, points)?;
    let z = |point: u32| coordinates.along(2, point as usize);
    Ok(extreme(&cells, points, keep, z))
}

fn first(cells: &Cells, coordinates: &Coordinates, points: &Mask, order: Order) -> Mask {
    if order == Order::Cloud {
        return all_but(cells, points, |of| of[0]);
    }
    all_but(cells, points, |of| {
        let ranked = of
            .iter()
            .map(|&point| (order.rank(coordinates.at(point as usize)), point));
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
    let mut gone = points.clone();
    kept.iter().for_each(|&point| gone.remove(point as usize));
    gone
}
