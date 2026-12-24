//! `pit_fill`: a canopy height model without its cavities and spikes (ST-22).
//!
//! Ported from `chm_prep` by Benoît St-Onge, Geophoton inc. (version of 2
//! October 2023, GNU General Public License,
//! <https://github.com/Geophoton-inc/chm_prep>), as lasR holds it with the no-data
//! values that Jean-Romain Roussel added: `src/vendor/geophoton/chm_prep.cpp`
//! and `src/LASRstages/pitfill.cpp` of lasR, commit `c16f7aa9` (`v0.23`,
//! GPL-3.0). The algorithm is that of St-Onge, B., 2008, Methods for improving
//! the quality of a true orthomosaic of Vexcel UltraCam images created using a
//! lidar digital surface model, Silvilaser 2008, 555-562.
//!
//! Every step gives the bits of the C code but for what V310 and V312 say: which
//! results are no data, the windows of an even size beside the south and east
//! edges, which the C code reads beyond the raster, and sizes of 0 and below.

use std::fmt;
use std::ops::Range;

use rayon::prelude::*;

use crate::cells::Cells;

/// The most cells that the filling of a cavity looks away from it, in each
/// direction (`stepmax`).
const SEARCH: usize = 20;

/// What a cell without data counts as where cavities and spikes are looked
/// for, so that the cells beside it are found.
const DEEP: f32 = -99_999.0;

/// The parameters of [`pit_fill`], named as those of the stage. The default is
/// that of lasR.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    lap_size: u32,
    thr_lap: f32,
    thr_spk: f32,
    med_size: u32,
    dil_radius: u32,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            lap_size: 3,
            thr_lap: 0.1,
            thr_spk: -0.1,
            med_size: 3,
            dil_radius: 0,
        }
    }
}

/// Why parameters of [`pit_fill`] are refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterError {
    /// The size of a window is 0.
    Size {
        /// The name of the parameter.
        parameter: &'static str,
    },
    /// A threshold is not a number.
    Threshold {
        /// The name of the parameter.
        parameter: &'static str,
    },
}

impl fmt::Display for ParameterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size { parameter } => write!(f, "{parameter} is a number of cells above 0"),
            Self::Threshold { parameter } => write!(f, "{parameter} is not a number"),
        }
    }
}

impl std::error::Error for ParameterError {}

impl Parameters {
    /// The parameters: the side of the window of the Laplacian, the value above
    /// which a cell is in a cavity, the one below which it is a spike, the side
    /// of the window of the median, and the radius by which cavities and spikes
    /// are grown; sizes in cells.
    pub fn new(
        lap_size: u32,
        thr_lap: f32,
        thr_spk: f32,
        med_size: u32,
        dil_radius: u32,
    ) -> Result<Self, ParameterError> {
        for (parameter, size) in [("lap_size", lap_size), ("med_size", med_size)] {
            if size == 0 {
                return Err(ParameterError::Size { parameter });
            }
        }
        for (parameter, threshold) in [("thr_lap", thr_lap), ("thr_spk", thr_spk)] {
            if threshold.is_nan() {
                return Err(ParameterError::Threshold { parameter });
            }
        }
        Ok(Self {
            lap_size,
            thr_lap,
            thr_spk,
            med_size,
            dil_radius,
        })
    }

    /// How many cells beyond a cell its result depends on at most, in each
    /// direction: the margin that a part of a raster needs for the results of the whole
    /// (EN-15). 23 for the default.
    ///
    /// The median reaches half its window; a value to fill with, 20 cells from
    /// there; what makes that cell a cavity, the radius of the growth; and its
    /// Laplacian half its window and, for an odd one, a cell more, since the
    /// first cell whose window fits is left out. An even `med_size` with an odd
    /// `lap_size` needs a cell less, since the one reaches farther to the south
    /// and east and the other to the north and west.
    pub fn reach(&self) -> u32 {
        (self.med_size / 2)
            .saturating_add(SEARCH as u32)
            .saturating_add(self.dil_radius)
            .saturating_add(self.lap_size.div_ceil(2))
    }
}

/// The raster with its cavities and spikes filled from the cells around them.
///
/// 1. A cell whose Laplacian, over a window of `lap_size`, is above `thr_lap`
///    is in a cavity, and one below `thr_spk` a spike. A cell without data
///    counts as −99,999 there, so that both a lone one and the cells beside
///    it are found.
/// 2. Those cells, grown by `dil_radius`, get the mean of what is found to the
///    west, east, north and south, each weighted by the inverse of its
///    distance: in a sector that widens by a cell on each side with each step
///    away, up to 20 cells, the mean of the cells of the first step that
///    holds one which is not itself to be filled. When nothing is found the
///    cell stays as it is. When one of the cells found has no data, the
///    result is no data.
/// 3. They get the median of a window of `med_size`, the lower one of an even
///    number, in which no data is below every height.
///
/// The other cells stay as they are. The cells of the last row and of the last
/// column are never filled, nor does a cell get a Laplacian, a growth or a
/// median whose window does not fit in the raster, or one of the first two when
/// it is the first that fits.
///
/// An infinity is no data here, and so is a result too large for `f32`. Each
/// step reads only what the one before it made, and adds in one order, so that
/// a result has the same bits for every number of threads (EN-40), and equal
/// values cannot be told apart in it.
pub fn pit_fill(cells: &Cells<'_>, parameters: &Parameters) -> Vec<f32> {
    let ncols = cells.ncols();
    if cells.values().is_empty() {
        return Vec::new();
    }
    let scene: Vec<f32> = cells
        .values()
        .par_iter()
        .map(|&v| {
            if cells.is_data(v) && v.is_finite() {
                v
            } else {
                f32::NEG_INFINITY
            }
        })
        .collect();
    let scene = Grid {
        cells: &scene,
        ncols,
        nrows: cells.nrows(),
    };

    let holes = grow(
        &scene.with(&find(&scene, parameters)),
        parameters.dil_radius as usize,
    );
    let holes = scene.with(&holes);
    let filled = fill(&scene, &holes);
    let mut out = medians(&scene.with(&filled), &holes, parameters.med_size as usize);
    out.par_iter_mut().for_each(|v| {
        if *v == f32::NEG_INFINITY {
            *v = cells.nodata();
        }
    });
    out
}

/// Something per cell of the raster. Of heights, −∞ is no data.
#[derive(Clone, Copy)]
struct Grid<'a, T> {
    cells: &'a [T],
    ncols: usize,
    nrows: usize,
}

impl<'a, T> Grid<'a, T> {
    /// Other cells of the same raster.
    fn with<'b, U>(&self, cells: &'b [U]) -> Grid<'b, U> {
        Grid {
            cells,
            ncols: self.ncols,
            nrows: self.nrows,
        }
    }

    fn row(&self, row: usize) -> &'a [T] {
        &self.cells[row * self.ncols..][..self.ncols]
    }
}

/// How far a window of `size` goes to the north and to the west of its cell;
/// one of an even size goes a cell farther to the south and to the east.
fn before(size: usize) -> usize {
    (size - 1) / 2
}

/// The rows, or columns, of `n` whose cells get the value of a window of
/// `size`: those whose window fits, but for the first of them, as in `chm_prep`.
fn centres(size: usize, n: usize) -> Range<usize> {
    let first = before(size) + 1;
    let after = size - 1 - before(size);
    first..n.saturating_sub(after).max(first)
}

/// The cells of the Laplacian that are not 0: row, column and weight.
fn laplacian(size: usize) -> Vec<(usize, usize, f32)> {
    let centre = before(size);
    let radius = (size - 1) as f64 / 2.0;
    let mut elements = Vec::new();
    let mut sum = 0.0f32;
    for row in 0..size {
        for col in 0..size {
            let (y, x) = (row.abs_diff(centre) as f64, col.abs_diff(centre) as f64);
            let distance = (y * y + x * x).sqrt() as f32;
            if f64::from(distance) <= radius {
                sum += distance;
                elements.push((row, col, distance));
            }
        }
    }
    let base = -sum / elements.len() as f32;
    for element in &mut elements {
        element.2 += base;
    }
    elements
}

/// The cells in cavities and the spikes.
fn find(scene: &Grid<'_, f32>, parameters: &Parameters) -> Vec<bool> {
    let size = parameters.lap_size as usize;
    let rows = centres(size, scene.nrows);
    let cols = centres(size, scene.ncols);
    // No larger than the raster: a window that fits nowhere needs no weights.
    let elements = if rows.is_empty() || cols.is_empty() {
        Vec::new()
    } else {
        laplacian(size)
    };
    let count = (size as f32) * (size as f32);
    let mut holes = vec![false; scene.cells.len()];
    holes
        .par_chunks_mut(scene.ncols)
        .take(scene.nrows - 1)
        .enumerate()
        .for_each_init(Vec::new, |scores, (row, holes)| {
            scores.clear();
            scores.resize(scene.ncols, 0.0f32);
            if rows.contains(&row) {
                for &(r, c, weight) in &elements {
                    let source = &scene.row(row - before(size) + r)
                        [cols.start - before(size) + c..][..cols.len()];
                    for (score, &height) in scores[cols.clone()].iter_mut().zip(source) {
                        let height = if height == f32::NEG_INFINITY {
                            DEEP
                        } else {
                            height
                        };
                        *score += weight * (height / count);
                    }
                }
            }
            let last = scene.ncols - 1;
            for (hole, &score) in holes[..last].iter_mut().zip(&*scores) {
                *hole = score > parameters.thr_lap || score < parameters.thr_spk;
            }
        });
    holes
}

/// The cells within `radius` of one of `holes`, for the cells whose disc fits
/// in the raster, and `holes`. Never one of the last row or column.
fn grow(holes: &Grid<'_, bool>, radius: usize) -> Vec<bool> {
    let mut grown = holes.cells.to_vec();
    let fits = |n: usize| radius..n.saturating_sub(radius).max(radius);
    let (rows, cols) = (fits(holes.nrows), fits(holes.ncols));
    if radius == 0 || rows.is_empty() || cols.is_empty() {
        return grown;
    }
    // For each distance in rows, how far the disc goes in columns.
    let widths: Vec<usize> = (0..=radius)
        .map(|y| ((radius as u64).pow(2) - (y as u64).pow(2)).isqrt() as usize)
        .collect();
    grown
        .par_chunks_mut(holes.ncols)
        .enumerate()
        .filter(|(row, _)| rows.contains(row))
        .for_each(|(row, grown)| {
            for r in row - radius..=row + radius {
                let width = widths[r.abs_diff(row)];
                let source = holes.row(r);
                for from in cols.start - width..=cols.start + width {
                    let source = &source[from..][..cols.len()];
                    for (grown, &hole) in grown[cols.clone()].iter_mut().zip(source) {
                        *grown |= hole;
                    }
                }
            }
        });
    grown
}

/// The heights with those of the holes made from the cells around them.
fn fill(scene: &Grid<'_, f32>, holes: &Grid<'_, bool>) -> Vec<f32> {
    let mut filled = scene.cells.to_vec();
    filled
        .par_chunks_mut(scene.ncols)
        .enumerate()
        .for_each(|(row, filled)| {
            for (col, filled) in filled.iter_mut().enumerate() {
                if holes.row(row)[col]
                    && let Some(height) = around(scene, holes, row, col)
                {
                    *filled = height;
                }
            }
        });
    filled
}

/// The height of a hole from the cells around it: −∞ when one of them has no
/// data or the arithmetic overflows, and `None` when there are none.
fn around(scene: &Grid<'_, f32>, holes: &Grid<'_, bool>, row: usize, col: usize) -> Option<f32> {
    let (ncols, nrows) = (scene.ncols, scene.nrows);
    // The cells of a line across the search, `step` cells away.
    let across = |centre: usize, step: usize, n: usize| {
        centre.saturating_sub(step)..=(centre + step).min(n - 1)
    };
    let west = nearest(
        col,
        |step| across(row, step, nrows).map(move |r| r * ncols + col - step),
        scene,
        holes,
    );
    let east = nearest(
        ncols - 1 - col,
        |step| across(row, step, nrows).map(move |r| r * ncols + col + step),
        scene,
        holes,
    );
    let north = nearest(
        row,
        |step| across(col, step, ncols).map(move |c| (row - step) * ncols + c),
        scene,
        holes,
    );
    let south = nearest(
        nrows - 1 - row,
        |step| across(col, step, ncols).map(move |c| (row + step) * ncols + c),
        scene,
        holes,
    );

    let mut height = None;
    let mut weights = 0.0f32;
    // The order of the additions.
    for (mean, step) in [west, east, north, south].into_iter().flatten() {
        let part = mean / step as f32;
        height = Some(height.map_or(part, |height: f32| height + part));
        weights = (f64::from(weights) + 1.0 / step as f64) as f32;
    }
    height.map(|height| {
        let height = height / weights;
        // Heights are finite: anything else holds the −∞ of a cell without
        // data, or an overflow.
        if height.is_finite() {
            height
        } else {
            f32::NEG_INFINITY
        }
    })
}

/// The mean of the cells that are not holes in the first of the lines
/// `line(1)`, `line(2)` … that has some, and the number of that line. `room` is
/// how many lines the raster has.
fn nearest<I: Iterator<Item = usize>>(
    room: usize,
    line: impl Fn(usize) -> I,
    scene: &Grid<'_, f32>,
    holes: &Grid<'_, bool>,
) -> Option<(f32, usize)> {
    (1..=room.min(SEARCH)).find_map(|step| {
        let (mut sum, mut count) = (0.0f32, 0u32);
        for cell in line(step) {
            if !holes.cells[cell] {
                sum += scene.cells[cell];
                count += 1;
            }
        }
        (count > 0).then(|| (sum / count as f32, step))
    })
}

/// The heights with those of the holes replaced by the median around them.
fn medians(filled: &Grid<'_, f32>, holes: &Grid<'_, bool>, size: usize) -> Vec<f32> {
    let mut out = filled.cells.to_vec();
    let rows = centres(size, filled.nrows);
    let cols = centres(size, filled.ncols);
    if cols.is_empty() {
        return out;
    }
    out.par_chunks_mut(filled.ncols)
        .enumerate()
        .filter(|(row, _)| rows.contains(row))
        .for_each_init(Vec::new, |window, (row, out)| {
            for col in cols.clone() {
                if !holes.row(row)[col] {
                    continue;
                }
                window.clear();
                for r in 0..size {
                    let source = filled.row(row - before(size) + r);
                    window.extend_from_slice(&source[col - before(size)..][..size]);
                }
                let middle = window.len().div_ceil(2) - 1;
                out[col] = *window.select_nth_unstable_by(middle, f32::total_cmp).1;
            }
        });
    out
}
