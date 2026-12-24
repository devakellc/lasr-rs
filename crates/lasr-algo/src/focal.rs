//! `focal`: a function of the cells in a round window around each cell of a
//! raster (ST-21).
//!
//! The window, its order, the treatment of cells without data and the
//! functions are ported from lasR (GPL-3.0), commit `c16f7aa9` (`v0.23`):
//! `Raster::focal` in `src/LASRcore/Raster.cpp` and the functions of
//! `src/LASRstages/focal.cpp`. lasR shrinks some windows to their centre
//! (V295); this port does not.

use std::fmt;

use rayon::prelude::*;

use crate::cells::Cells;

/// The columns that are worked on at a time, so that what is kept for them
/// stays in the nearest caches.
const BLOCK: usize = 2048;

/// The round window of [`focal`]: every cell whose centre is within half of
/// `size` of that of the cell in the middle, which always belongs to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    size: f64,
    resolution: f64,
}

/// A size below 0, a resolution not above 0, or one that is not finite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowError {
    /// The size.
    pub size: f64,
    /// The resolution.
    pub resolution: f64,
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a window of size {} over cells of size {}: the size is a number that is not below \
             0, and that of the cells one above 0",
            self.size, self.resolution
        )
    }
}

impl std::error::Error for WindowError {}

impl Window {
    /// The window of a diameter over cells of a size, both in the unit of the
    /// coordinates.
    pub fn new(size: f64, resolution: f64) -> Result<Self, WindowError> {
        if size.is_finite() && size >= 0.0 && resolution.is_finite() && resolution > 0.0 {
            Ok(Self { size, resolution })
        } else {
            Err(WindowError { size, resolution })
        }
    }

    /// Whether the cell `rows` rows and `cols` columns away belongs to the
    /// window: the one rule of its radius.
    ///
    /// The size and both squares are rounded to `f32`, as in lasR, which
    /// decides about the cells exactly on the circle when the size of a cell
    /// has no exact binary value (V309).
    fn holds(&self, rows: usize, cols: usize) -> bool {
        let radius = f64::from(self.size as f32) / 2.0;
        let (y, x) = (rows as f64 * self.resolution, cols as f64 * self.resolution);
        (rows == 0 && cols == 0) || (y * y + x * x) as f32 <= (radius * radius) as f32
    }

    /// How many cells beyond a cell its result depends on, in each direction:
    /// the margin that a part of a raster needs for the results of the whole
    /// (EN-15). At most `u32::MAX`, more than the columns of any grid.
    pub fn reach(&self) -> u32 {
        // The farthest column of the row of the centre; `holds` is monotone.
        let (mut inside, mut outside) = (0u64, 1u64 << 32);
        while outside - inside > 1 {
            let middle = inside + (outside - inside) / 2;
            if self.holds(0, middle as usize) {
                inside = middle;
            } else {
                outside = middle;
            }
        }
        u32::try_from(inside).unwrap_or(u32::MAX)
    }

    /// For each distance in rows, how far the window goes in columns, no
    /// farther than a raster of this size.
    fn half_widths(&self, ncols: usize, nrows: usize) -> Vec<usize> {
        let mut width = (self.reach() as usize).min(ncols.saturating_sub(1));
        let mut widths = Vec::new();
        for rows in 0..nrows {
            if !self.holds(rows, 0) {
                break;
            }
            while !self.holds(rows, width) {
                width -= 1;
            }
            widths.push(width);
        }
        widths
    }
}

/// What [`focal`] computes of the values in a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    /// The sum in `f32`, divided by the number of values.
    Mean,
    /// The value in the middle, or the mean of the two in the middle.
    Median,
    /// The sum in `f32`, row by row from the north and each from the west.
    Sum,
    /// The smallest value.
    Min,
    /// The largest value.
    Max,
}

impl Function {
    /// The function of a name of the stage (`fun`), as in lasR.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "mean" => Self::Mean,
            "median" => Self::Median,
            "sum" => Self::Sum,
            "min" => Self::Min,
            "max" => Self::Max,
            _ => return None,
        })
    }
}

/// The raster of a function of the window around each cell.
///
/// Cells without data are left out of the window, and so is what the window
/// covers beyond the raster. A cell gets a result when its window holds a
/// value, whether it holds one itself or not; the others get the no-data
/// value, and so does a result that is not a number (the sum of two
/// infinities).
///
/// Values are added row by row from the north, each row from the west, so
/// that a result has the same bits for every number of threads (EN-40). Of 0
/// and −0, `min` and `max` give the one that comes first in that order, and
/// `median` takes −0 as the smaller.
///
/// The time grows with the cells times those of the window. The memory is
/// that of the result, and for each thread a few KiB, or for `median` the
/// values of a window.
pub fn focal(cells: &Cells<'_>, window: &Window, function: Function) -> Vec<f32> {
    let (ncols, nrows) = (cells.ncols(), cells.nrows());
    let mut out = vec![cells.nodata(); cells.values().len()];
    if out.is_empty() {
        return out;
    }
    let widths = window.half_widths(ncols, nrows);
    out.par_chunks_mut(ncols)
        .enumerate()
        .for_each_init(Scratch::default, |scratch, (row, out)| {
            if function == Function::Median {
                medians(cells, &widths, row, &mut scratch.values, out);
                return;
            }
            for (block, out) in out.chunks_mut(BLOCK).enumerate() {
                reduce(cells, &widths, row, block * BLOCK, function, scratch, out);
            }
        });
    out
}

/// What a thread keeps from row to row.
#[derive(Default)]
struct Scratch {
    values: Vec<f32>,
    counts: Vec<u32>,
}

/// The rows of the window around `row`, each with how far it goes in columns.
fn window_rows(
    widths: &[usize],
    row: usize,
    nrows: usize,
) -> impl Iterator<Item = (usize, usize)> + '_ {
    let first = row.saturating_sub(widths.len() - 1);
    let last = (row + widths.len() - 1).min(nrows - 1);
    (first..=last).map(move |r| (r, widths[r.abs_diff(row)]))
}

/// The results of the cells of `row` from the column `start`, for every
/// function but the median. The outer loops go over the window, in its order,
/// and the inner one over the cells, which then needs no other order.
fn reduce(
    cells: &Cells<'_>,
    widths: &[usize],
    row: usize,
    start: usize,
    function: Function,
    scratch: &mut Scratch,
    out: &mut [f32],
) {
    let initial = match function {
        Function::Min => f32::INFINITY,
        Function::Max => f32::NEG_INFINITY,
        _ => 0.0,
    };
    let Scratch { values, counts } = scratch;
    values.clear();
    values.resize(out.len(), initial);
    counts.clear();
    counts.resize(out.len(), 0);

    let end = start + out.len();
    for (r, width) in window_rows(widths, row, cells.nrows()) {
        let source = cells.row(r);
        // The columns of the window relative to the centre, moved by `width`
        // so that they are not negative: `shift - width`.
        for shift in 0..=2 * width {
            // The centres whose cell at this place is inside the raster.
            let from = start.max(width.saturating_sub(shift));
            let to = end.min((cells.ncols() + width).saturating_sub(shift));
            if from >= to {
                continue;
            }
            let values = &mut values[from - start..to - start];
            let counts = &mut counts[from - start..to - start];
            let source = &source[from + shift - width..to + shift - width];
            let zipped = values.iter_mut().zip(counts).zip(source);
            match function {
                Function::Min => zipped.for_each(|((best, count), &v)| {
                    let data = cells.is_data(v);
                    *best = if data & (v < *best) { v } else { *best };
                    *count += u32::from(data);
                }),
                Function::Max => zipped.for_each(|((best, count), &v)| {
                    let data = cells.is_data(v);
                    *best = if data & (v > *best) { v } else { *best };
                    *count += u32::from(data);
                }),
                _ => zipped.for_each(|((sum, count), &v)| {
                    let data = cells.is_data(v);
                    // Adding 0 changes no bit: a sum that starts at 0 is
                    // never −0.
                    *sum += if data { v } else { 0.0 };
                    *count += u32::from(data);
                }),
            }
        }
    }

    for ((out, &value), &count) in out.iter_mut().zip(&*values).zip(&*counts) {
        let result = match function {
            Function::Mean => value / count as f32,
            _ => value,
        };
        if count > 0 && !result.is_nan() {
            *out = result;
        }
    }
}

/// The medians of a row.
fn medians(
    cells: &Cells<'_>,
    widths: &[usize],
    row: usize,
    values: &mut Vec<f32>,
    out: &mut [f32],
) {
    for (col, out) in out.iter_mut().enumerate() {
        values.clear();
        for (r, width) in window_rows(widths, row, cells.nrows()) {
            let last = (col + width).min(cells.ncols() - 1);
            let source = &cells.row(r)[col.saturating_sub(width)..=last];
            values.extend(source.iter().filter(|&&v| cells.is_data(v)));
        }
        if values.is_empty() {
            continue;
        }
        let middle = values.len() / 2;
        let odd = values.len() % 2 == 1;
        let (below, &mut upper, _) = values.select_nth_unstable_by(middle, f32::total_cmp);
        let median = if odd {
            upper
        } else {
            let lower = below.iter().copied().max_by(f32::total_cmp);
            (lower.unwrap_or(upper) + upper) / 2.0
        };
        if !median.is_nan() {
            *out = median;
        }
    }
}
