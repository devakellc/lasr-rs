//! The crowns of trees by random walkers in a raster of heights (FX-37, ST-38).
//!
//! After Grady (2006), Random walks for image segmentation, IEEE Transactions on
//! Pattern Analysis and Machine Intelligence 28, 1768-1783. The graph, its weights,
//! the windows and the relaxation are ported from a fork of lasR, `devakellc/lasR`
//! (GPL-3.0), commit `8c038488`: `LASRrandomwalker::process` and `walk` in
//! `src/LASRstages/randomwalker.cpp`. What differs is said at [`walk`].

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;

use crate::cells::Cells;
use crate::crowns::{Crowns, NONE, Seed};

/// The parameters of [`walk`], named as those of the stage. The default is that of the
/// fork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    /// Only cells of at least this height are part of the canopy.
    pub th_tree: f64,
    /// The share of the height of the seed below which a cell is in no crown.
    pub th_cr: f64,
    /// The largest diameter of a crown, in the unit of the coordinates.
    pub max_cr: f64,
    /// How much a difference in height keeps a walker from a step.
    pub beta: f64,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            th_tree: 2.0,
            th_cr: 0.55,
            max_cr: 20.0,
            beta: 1.0,
        }
    }
}

impl Parameters {
    /// That they are finite numbers, `max_cr` above 0 and `beta` not below.
    pub fn check(&self) -> Result<(), Error> {
        let Self {
            th_tree,
            th_cr,
            max_cr,
            beta,
        } = *self;
        for (parameter, value, holds, needs) in [
            ("th_tree", th_tree, true, "a finite number"),
            ("th_cr", th_cr, true, "a finite number"),
            ("max_cr", max_cr, max_cr > 0.0, "a finite number above 0"),
            ("beta", beta, beta >= 0.0, "a finite number of at least 0"),
        ] {
            if !(holds && value.is_finite()) {
                return Err(Error::Parameter {
                    parameter,
                    value,
                    needs,
                });
            }
        }
        Ok(())
    }
}

/// Why there are no crowns.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A parameter that makes no sense.
    Parameter {
        /// Its name.
        parameter: &'static str,
        /// Its value.
        value: f64,
        /// What it must be.
        needs: &'static str,
    },
    /// The sides of a cell are not finite numbers above 0.
    Size([f64; 2]),
    /// More seeds than labels, or a raster of more cells than are numbered.
    TooMany,
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter {
                parameter,
                value,
                needs,
            } => write!(f, "{parameter} is {value}, not {needs}"),
            Self::Size([width, height]) => {
                write!(f, "a cell of {width} by {height} has no area")
            }
            Self::TooMany => write!(f, "{NONE} trees or cells are more than one raster can hold"),
            Self::Stopped => f.write_str("the walk to the trees was stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// What is added to every weight, so that a walker can take the steepest step too.
const FLOOR: f64 = 1e-6;

/// The sweeps of a window end after so many,
const SWEEPS: usize = 200;

/// or when no value changed by more than this.
const TOLERANCE: f64 = 1e-5;

/// A walker comes from a cell when this probability is exceeded. Below it is noise.
const REACHED: f32 = 1e-8;

/// The bytes that a window takes for each of its cells.
const OF_WINDOW: u64 = 4 + 4 + 4 + 4 + 4 * 4 + 4 * 4;

/// The crown of each seed: each cell of the canopy is that of the seed which a walker
/// from this cell most likely reaches before any other.
///
/// The canopy is the cells of at least `th_tree`. Their heights are put between 0 and
/// 1, the lowest and the highest of the raster that is given, and a step between two
/// cells that share a side has the weight `exp(-beta d²) + 1e-6` of the difference `d`
/// of these. For each seed the probabilities are found in the window of the cells that
/// are no farther than half of `max_cr` from its cell, by successive over-relaxation
/// in at most 200 sweeps: beyond the window no walker comes back. A cell goes to the
/// seed with the highest probability, of equal ones to the seed whose cell comes first,
/// row by row. It is in no crown when it is lower than `th_cr` times the height of that
/// seed.
///
/// `size` is the width and the height of a cell, `Cells` those of the raster.
///
/// Differences from the fork:
///
/// - Of several seeds in one cell the highest has the crown, and of equal ones the first
///   in the list, as in [`grow`](crate::crowns::grow). The fork takes the first (V480).
/// - Equal probabilities go by the cells of the seeds, not by their order in the list,
///   which differs between the chunks of a run (V480).
/// - An infinite height is no data, and a seed whose height is not a finite number has no
///   crown, as in `grow`.
/// - The window has as many rows as the height of a cell asks for, where the fork goes by
///   the width alone.
///
/// As the heights are put between those of the raster, another part of it can have other
/// crowns. The result does not depend on the number of threads (EN-40). `stop` is asked
/// before each window and each of its sweeps.
///
/// It takes at most [`bytes`] of memory.
///
/// # Errors
///
/// [`Error::Stopped`] when `stop` said so. Any other [`Error`] comes before anything is
/// allocated.
pub fn walk(
    cells: &Cells<'_>,
    size: [f64; 2],
    seeds: &[Seed],
    parameters: &Parameters,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Crowns, Error> {
    parameters.check()?;
    if !size.iter().all(|side| side.is_finite() && *side > 0.0) {
        return Err(Error::Size(size));
    }
    let count = cells.values().len();
    if [seeds.len(), count].iter().any(|&n| n >= NONE as usize) {
        return Err(Error::TooMany);
    }
    if stop() {
        return Err(Error::Stopped);
    }
    let canopy = Canopy::new(cells, parameters);
    let labels = plant(&canopy, seeds);
    // In the order of their cells: the rank of a seed is its place here.
    let planted = labels.iter().enumerate();
    let planted = planted.filter(|&(_, &label)| label != NONE);
    let planted: Vec<(u32, u32)> = planted.map(|(at, &label)| (at as u32, label)).collect();

    let best: Vec<AtomicU64> = (0..count).map(|_| AtomicU64::new(0)).collect();
    let halves = size.map(|side| (parameters.max_cr / 2.0 / side).ceil());
    let window = Reach {
        cols: halves[0].min(cells.ncols() as f64) as usize,
        rows: halves[1].min(cells.nrows() as f64) as usize,
        size,
        square: (parameters.max_cr / 2.0).powi(2),
    };
    (planted.par_iter().enumerate()).try_for_each_init(
        Window::default,
        |room, (rank, &(at, _))| {
            let rank = rank as u32;
            best[at as usize].fetch_max(claim(f32::INFINITY, rank), Ordering::Relaxed);
            room.solve(&canopy, &labels, at as usize, &window, stop)?;
            for (&cell, &p) in room.cells.iter().zip(&room.reached) {
                if p > REACHED {
                    best[cell as usize].fetch_max(claim(p, rank), Ordering::Relaxed);
                }
            }
            Ok(())
        },
    )?;
    drop(labels);

    let owner = |(cell, best): (usize, AtomicU64)| {
        let rank = match best.into_inner() {
            0 => return NONE,
            best => u32::MAX - best as u32,
        };
        let label = planted[rank as usize].1;
        let limit = parameters.th_cr * seeds[label as usize].height;
        match f64::from(cells.values()[cell]) < limit {
            true => NONE,
            false => label,
        }
    };
    let labels: Vec<u32> = best.into_par_iter().enumerate().map(owner).collect();
    let mut has_crown = vec![false; seeds.len()];
    for &label in &labels {
        if let Some(has) = has_crown.get_mut(label as usize) {
            *has = true;
        }
    }
    let without = (0u32..).zip(has_crown).filter(|(_, has)| !has);
    Ok(Crowns {
        labels,
        without: without.map(|(label, _)| label).collect(),
    })
}

/// The most memory that [`walk`] takes for a raster of these columns and rows, with cells
/// of this size, and a list of seeds, with its result: that which is there once, and that
/// which each thread needs.
pub fn bytes(
    [ncols, nrows]: [usize; 2],
    size: [f64; 2],
    seeds: usize,
    parameters: &Parameters,
) -> [u64; 2] {
    let cells = (ncols as u64).saturating_mul(nrows as u64);
    // The heights, four weights, the seed of a cell, the best claim, the labels.
    let all = cells.saturating_mul(4 + 4 * 4 + 4 + 8 + 4);
    // The planted ones, in a list that grew, and whether one has a crown.
    let planted = (seeds as u64).min(cells).saturating_mul(3 * 8);
    let of_seeds = planted.saturating_add((seeds as u64).saturating_mul(1 + 3 * 4));
    let side = |of: f64, most: usize| {
        let half = (parameters.max_cr / 2.0 / of).ceil();
        (2.0 * half + 1.0).min(most as f64) as u64
    };
    let window = side(size[0], ncols).saturating_mul(side(size[1], nrows));
    [
        all.saturating_add(of_seeds),
        window.saturating_mul(OF_WINDOW),
    ]
}

/// A claim of a seed to a cell: of two the larger has the cell, by its probability and
/// then by its rank. None is 0.
fn claim(p: f32, rank: u32) -> u64 {
    // The bits of numbers above 0 have the order of the numbers.
    u64::from(p.to_bits()) << 32 | u64::from(u32::MAX - rank)
}

/// The cells of the neighbours, by row and column: north, south, west and east.
const BESIDE: [[isize; 2]; 4] = [[-1, 0], [1, 0], [0, -1], [0, 1]];

/// The graph of the cells that are high enough.
struct Canopy {
    ncols: usize,
    nrows: usize,
    /// The heights between 0 and 1, NaN beside the canopy.
    heights: Vec<f32>,
    /// The weights of the steps from each cell, 0 where there is none.
    weights: Vec<[f32; 4]>,
}

impl Canopy {
    fn new(cells: &Cells<'_>, parameters: &Parameters) -> Self {
        let (ncols, nrows) = (cells.ncols(), cells.nrows());
        let height = |value: f32| {
            let is_high = f64::from(value) >= parameters.th_tree;
            (cells.is_data(value) && value.is_finite() && is_high).then(|| f64::from(value))
        };
        let all = cells.values().par_iter().filter_map(|&value| height(value));
        let [low, high] = all.map(|value| [value; 2]).reduce(
            || [f64::INFINITY, f64::NEG_INFINITY],
            |a, b| [a[0].min(b[0]), a[1].max(b[1])],
        );
        let span = if high > low { high - low } else { 1.0 };
        let heights = cells.values().par_iter();
        let heights: Vec<f32> = heights
            .map(|&value| height(value).map_or(f32::NAN, |z| ((z - low) / span) as f32))
            .collect();
        let mut canopy = Self {
            ncols,
            nrows,
            heights,
            weights: Vec::new(),
        };
        let weights = (0..canopy.heights.len()).into_par_iter().map(|cell| {
            let own = canopy.heights[cell];
            let place = [cell / ncols, cell % ncols];
            BESIDE.map(|step| {
                let Some(next) = canopy.beside(place, step) else {
                    return 0.0;
                };
                let d = f64::from(own - canopy.heights[next]);
                // One of the two is beside the canopy.
                if d.is_nan() {
                    return 0.0;
                }
                ((-parameters.beta * d * d).exp() + FLOOR) as f32
            })
        });
        canopy.weights = weights.collect();
        canopy
    }

    fn beside(&self, [row, col]: [usize; 2], [down, right]: [isize; 2]) -> Option<usize> {
        let row = row.checked_add_signed(down).filter(|&r| r < self.nrows)?;
        let col = col.checked_add_signed(right).filter(|&c| c < self.ncols)?;
        Some(row * self.ncols + col)
    }
}

/// The seed of each cell that has one, by its place in the list.
fn plant(canopy: &Canopy, seeds: &[Seed]) -> Vec<u32> {
    let mut labels = vec![NONE; canopy.heights.len()];
    for (label, seed) in (0u32..).zip(seeds) {
        let Some(cell) = seed.cell.filter(|_| seed.height.is_finite()) else {
            continue;
        };
        let (row, col) = (cell.row as usize, cell.col as usize);
        if row >= canopy.nrows || col >= canopy.ncols {
            continue;
        }
        let at = row * canopy.ncols + col;
        if canopy.heights[at].is_nan() {
            continue;
        }
        let of = &mut labels[at];
        if *of == NONE || seeds[*of as usize].height < seed.height {
            *of = label;
        }
    }
    labels
}

/// How far around the cell of a seed its walkers go.
struct Reach {
    cols: usize,
    rows: usize,
    /// The width and the height of a cell.
    size: [f64; 2],
    /// That of the distance.
    square: f64,
}

/// The cells around a seed whose probabilities are looked for, in lists that serve one
/// seed after the other.
#[derive(Default)]
struct Window {
    /// For each cell of the window its place in the lists below.
    places: Vec<u32>,
    /// The cells, by their places in the raster.
    cells: Vec<u32>,
    /// The probabilities, and after them the 0 of what is beyond and the 1 of the seed.
    reached: Vec<f32>,
    /// One divided by the sum of the weights.
    inverse: Vec<f32>,
    weights: Vec<[f32; 4]>,
    /// The places of the four neighbours in `reached`.
    beside: Vec<[u32; 4]>,
}

impl Window {
    fn solve(
        &mut self,
        canopy: &Canopy,
        labels: &[u32],
        seed: usize,
        reach: &Reach,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), Error> {
        let ncols = canopy.ncols;
        let (row, col) = (seed / ncols, seed % ncols);
        let rows = row.saturating_sub(reach.rows)..(row + reach.rows + 1).min(canopy.nrows);
        let cols = col.saturating_sub(reach.cols)..(col + reach.cols + 1).min(ncols);
        self.places.clear();
        self.cells.clear();
        for r in rows.clone() {
            let y = (r as f64 - row as f64) * reach.size[1];
            for c in cols.clone() {
                let x = (c as f64 - col as f64) * reach.size[0];
                let cell = r * ncols + c;
                let is_free = !canopy.heights[cell].is_nan()
                    && labels[cell] == NONE
                    && x * x + y * y <= reach.square;
                self.places.push(match is_free {
                    true => self.cells.len() as u32,
                    false => NONE,
                });
                if is_free {
                    self.cells.push(cell as u32);
                }
            }
        }
        let free = self.cells.len();
        let (beyond, own) = (free as u32, free as u32 + 1);
        self.reached.clear();
        self.reached.resize(free + 2, 0.0);
        self.reached[free + 1] = 1.0;
        self.inverse.clear();
        self.weights.clear();
        self.beside.clear();
        for &cell in &self.cells {
            let cell = cell as usize;
            let weights = canopy.weights[cell];
            let place = [cell / ncols, cell % ncols];
            let beside = BESIDE.map(|step| {
                let Some(next) = canopy.beside(place, step) else {
                    return beyond;
                };
                let (r, c) = (next / ncols, next % ncols);
                if next == seed {
                    return own;
                }
                if !(rows.contains(&r) && cols.contains(&c)) {
                    return beyond;
                }
                let at = self.places[(r - rows.start) * cols.len() + c - cols.start];
                if at == NONE { beyond } else { at }
            });
            let sum: f64 = weights.iter().copied().map(f64::from).sum();
            self.inverse
                .push(if sum > 0.0 { (1.0 / sum) as f32 } else { 0.0 });
            self.weights.push(weights);
            self.beside.push(beside);
        }
        // The best factor for a rectangle of these sides.
        let side = rows.len().max(cols.len()) as f64;
        let omega = 2.0 / (1.0 + (std::f64::consts::PI / side).sin());
        for _ in 0..SWEEPS {
            if stop() {
                return Err(Error::Stopped);
            }
            let mut most = 0.0_f64;
            for at in 0..free {
                let [a, b, c, d] = self.weights[at];
                let beside = self.beside[at].map(|at| f64::from(self.reached[at as usize]));
                let sum = f64::from(a) * beside[0]
                    + f64::from(b) * beside[1]
                    + f64::from(c) * beside[2]
                    + f64::from(d) * beside[3];
                let own = f64::from(self.reached[at]);
                let change = omega * (sum * f64::from(self.inverse[at]) - own);
                self.reached[at] += change as f32;
                most = most.max(change.abs());
            }
            if most <= TOLERANCE {
                break;
            }
        }
        self.reached.truncate(free);
        Ok(())
    }
}
