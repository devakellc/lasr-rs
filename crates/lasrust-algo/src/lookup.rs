//! The value of a raster at a point, for `transform_with` (ST-13): that of the cell of the
//! point or one between the centres of four cells, and that of the nearest cell with a
//! value where there is none (D250).
//!
//! The interpolation is that of `Raster::get_value_bilinear` and
//! `Grid::four_local_neighbours` of lasR at `c16f7aa9` (GPL-3.0, `THIRD_PARTY.md`), with its
//! order of operations and its rounding to `f32`, so that the same cells give the same
//! value. lasR looks the nearest cell up in a tree, which says nothing of equally near ones.

use std::cmp::Ordering;
use std::ops::Range;

use lasrust_core::{Cell, NODATA, RasterView};
use rayon::prelude::*;

/// What a source of values has for a point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Found {
    /// The value; `None` when there is none.
    pub value: Option<f64>,
    /// Whether nothing that the chunk did not read could change it, or give one where
    /// there is none (ST-11).
    pub is_sure: bool,
}

/// The first band of a raster, to look points up in.
pub struct Lookup<'a> {
    raster: &'a dyn RasterView,
    bilinear: bool,
    /// The centre of the first cell of the raster.
    first: [f64; 2],
    /// The sides of a cell along x and y.
    step: [f64; 2],
    /// The x between which no centre of a cell lies that can be incomplete, and the y,
    /// without an end where the raster ends.
    known: [[f64; 2]; 2],
    marks: Marks,
    /// The y of the centres of the rows of the window, and the x of those of its columns.
    centres: [Vec<f64>; 2],
}

impl std::fmt::Debug for Lookup<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lookup")
            .field("bilinear", &self.bilinear)
            .field("step", &self.step)
            .field("known", &self.known)
            .finish_non_exhaustive()
    }
}

/// The cells around a place: two rows and two columns, `None` where the raster has none,
/// and how far the place is from the centres of the first to those of the second.
struct Around {
    rows: [Option<u32>; 2],
    cols: [Option<u32>; 2],
    down: f64,
    right: f64,
}

/// How near to a centre a place is on it, as a part of the side of a cell.
const ON_A_CENTRE: f64 = 1e-6;

/// The bytes that a [`Lookup`] takes at most for each cell of a window that is not tiny: a
/// mark, and those of the blocks of cells.
pub const PER_CELL: f64 = 1.5;

impl<'a> Lookup<'a> {
    /// Looks the window of a raster through once.
    pub fn new(raster: &'a dyn RasterView, bilinear: bool) -> Self {
        let (rows, cols) = (raster.rows(), raster.cols());
        let mut has_value = vec![false; rows.len() * cols.len()];
        if !has_value.is_empty() {
            let of_rows = has_value.par_chunks_mut(cols.len()).zip(rows);
            of_rows.for_each_init(
                || vec![NODATA; cols.len()],
                |cells, (marks, row)| {
                    raster.copy_block(0, row..row + 1, cols.clone(), cells);
                    for (mark, cell) in marks.iter_mut().zip(cells) {
                        *mark = *cell != NODATA && cell.is_finite();
                    }
                },
            );
        }
        let marks = Marks::new(has_value, cols.len());
        let centres = [
            raster
                .rows()
                .map(|row| raster.centre(Cell { row, col: 0 })[1])
                .collect(),
            cols.map(|col| raster.centre(Cell { row: 0, col })[0])
                .collect(),
        ];
        let [down, across] = raster.complete();
        let [nrows, ncols] = raster.raster_size();
        // Over the whole raster, in which the rounding of large coordinates is lost.
        let first = raster.centre(Cell { row: 0, col: 0 });
        let last = raster.centre(Cell {
            row: nrows,
            col: ncols,
        });
        let step = [
            (last[0] - first[0]) / f64::from(ncols),
            (first[1] - last[1]) / f64::from(nrows),
        ];
        // The next centres beside the complete cells, half a cell beyond the lines around
        // them and a little less for the rounding; with none complete a place that covers
        // nothing.
        let between = |of: &Range<u32>, all: u32, step: f64, line: &dyn Fn(u32) -> f64| {
            let half = (0.5 - ON_A_CENTRE) * step;
            if of.is_empty() {
                return [f64::INFINITY, f64::NEG_INFINITY];
            }
            let low = (of.start > 0).then(|| line(of.start) - half);
            let high = (of.end < all).then(|| line(of.end) + half);
            [
                low.unwrap_or(f64::NEG_INFINITY),
                high.unwrap_or(f64::INFINITY),
            ]
        };
        let x = between(&across, ncols, step[0], &|col| {
            raster.centre(Cell { row: 0, col })[0] - 0.5 * step[0]
        });
        // From the north: the line above a row.
        let [north, south] = between(&down, nrows, step[1], &|row| {
            -(raster.centre(Cell { row, col: 0 })[1] + 0.5 * step[1])
        });
        Self {
            raster,
            bilinear,
            first,
            step,
            known: [x, [-south, -north]],
            marks,
            centres,
        }
    }

    /// The bytes that it holds.
    pub fn held(&self) -> usize {
        let marks = self.marks.levels.iter().map(|level| level.any.len());
        let centres = self.centres.iter().map(|all| size_of_val(all.as_slice()));
        marks.sum::<usize>() + centres.sum::<usize>()
    }

    /// Whether no cell of the window has a finite value.
    pub fn has_no_value(&self) -> bool {
        self.marks.levels.is_empty()
    }

    /// The value at a place.
    pub fn at(&self, x: f64, y: f64) -> Found {
        let here = match self.bilinear {
            true => self.between([x, y]),
            // Beside the raster there is no cell, and none that a chunk could not know.
            false => self.raster.cell(x, y).map_or(
                Found {
                    value: None,
                    is_sure: true,
                },
                |own| self.of(own),
            ),
        };
        // An infinity is a value between centres and none in the end, as in lasR.
        if here.value.is_some_and(f64::is_finite) {
            return here;
        }
        match self.nearest([x, y]) {
            Some((squared, value)) => Found {
                value: Some(f64::from(value)),
                is_sure: here.is_sure && self.covers([x, y], squared.sqrt()),
            },
            None => Found {
                value: None,
                is_sure: self.covers([x, y], f64::INFINITY),
            },
        }
    }

    /// The value of a cell. One of a file beside the window is known where the raster has
    /// it (D346).
    fn of(&self, cell: Cell) -> Found {
        let value = self.raster.value(0, cell);
        let is_in =
            self.raster.rows().contains(&cell.row) && self.raster.cols().contains(&cell.col);
        Found {
            value: value.map(f64::from),
            is_sure: self.raster.is_complete(cell) || (value.is_some() && !is_in),
        }
    }

    /// The four cells between whose centres a place is, those that the raster has. A place
    /// beside the raster has the cells at the rim that are around it.
    fn around(&self, [x, y]: [f64; 2]) -> Around {
        // Counted on beyond the raster for a place there.
        let (own, [centre_x, centre_y]) = match self.raster.cell(x, y) {
            Some(own) => (
                [i64::from(own.row), i64::from(own.col)],
                self.raster.centre(own),
            ),
            None => {
                let [west, north] = self.first;
                let col = ((x - west) / self.step[0]).round();
                let row = ((north - y) / self.step[1]).round();
                let centre = [west + col * self.step[0], north - row * self.step[1]];
                ([row as i64, col as i64], centre)
            }
        };
        let (is_east, is_south) = (x >= centre_x, y <= centre_y);
        let far = |is_after: bool, offset: f64, side: f64| {
            let part = offset.abs() / side;
            // From the centre of the cell to the west, or to the north.
            if is_after { part } else { 1.0 - part }
        };
        let right = far(is_east, x - centre_x, self.step[0]);
        let down = far(is_south, centre_y - y, self.step[1]);
        let [nrows, ncols] = self.raster.raster_size();
        let beside = |of: i64, is_after: bool, all: u32| {
            // Saturates far beside the raster.
            let first = of.saturating_sub(i64::from(!is_after));
            [first, first.saturating_add(1)].map(|at| u32::try_from(at).ok().filter(|&at| at < all))
        };
        let rows = beside(own[0], is_south, nrows);
        let cols = beside(own[1], is_east, ncols);
        Around {
            rows,
            cols,
            down,
            right,
        }
    }

    /// The value between the centres of the four cells around a place; those without a
    /// value do not count. A place beside the raster is like one in a cell without data.
    fn between(&self, place: [f64; 2]) -> Found {
        let Around {
            rows,
            cols,
            down,
            right,
        } = self.around(place);
        let (mut sum, mut weights, mut is_sure) = (0.0, 0.0, true);
        for (row, of_row) in rows.into_iter().zip([1.0 - down, down]) {
            for (col, of_col) in cols.into_iter().zip([1.0 - right, right]) {
                let weight = of_col * of_row;
                // Beyond the raster there is no value to miss.
                let (Some(row), Some(col)) = (row, col) else {
                    continue;
                };
                if weight == 0.0 {
                    continue;
                }
                let of = self.of(Cell { row, col });
                is_sure &= of.is_sure;
                if let Some(value) = of.value {
                    sum += value * weight;
                    weights += weight;
                }
            }
        }
        Found {
            value: (weights > 0.0).then(|| f64::from((sum / weights) as f32)),
            is_sure,
        }
    }

    /// Whether the centre of no cell that can be incomplete lies in the circle of this
    /// radius or on it. Beyond the raster there is none.
    fn covers(&self, place: [f64; 2], radius: f64) -> bool {
        let mut sides = self.known.iter().zip(place);
        sides.all(|([low, high], at)| {
            (*low == f64::NEG_INFINITY || at - radius >= *low)
                && (*high == f64::INFINITY || at + radius <= *high)
        })
    }

    /// The square of the distance to the nearest cell with a finite value, and the value; of
    /// equally near ones that of the smaller x, then of the smaller y (D287). It is one of
    /// the window, or one of the four around the place that are known beside it (D346).
    fn nearest(&self, place: [f64; 2]) -> Option<(f64, f32)> {
        let mut best = self.nearest_beside(place);
        if let Some(top) = self.marks.levels.len().checked_sub(1) {
            self.look([0; 2], top, place, &mut best);
        }
        let best: Near = best?;
        Some((best.squared, self.raster.value(0, best.cell)?))
    }

    /// The nearest of the four cells around a place that are beside the window.
    fn nearest_beside(&self, place: [f64; 2]) -> Option<Near> {
        let Around { rows, cols, .. } = self.around(place);
        let (of_rows, of_cols) = (self.raster.rows(), self.raster.cols());
        let mut best = None;
        for row in rows.into_iter().flatten() {
            for col in cols.into_iter().flatten() {
                let cell = Cell { row, col };
                let is_in = of_rows.contains(&row) && of_cols.contains(&col);
                let value = self.raster.value(0, cell);
                if is_in || !value.is_some_and(f32::is_finite) {
                    continue;
                }
                let centre = self.raster.centre(cell);
                let [dx, dy] = [centre[0] - place[0], centre[1] - place[1]];
                let near = Near {
                    squared: dx * dx + dy * dy,
                    centre,
                    cell,
                };
                if best.is_none_or(|best| near.is_before(&best)) {
                    best = Some(near);
                }
            }
        }
        best
    }

    /// Looks for a nearer cell in a block of a level, given by its row and column there.
    fn look(&self, [row, col]: [usize; 2], level: usize, place: [f64; 2], best: &mut Option<Near>) {
        let Some(below) = level.checked_sub(1) else {
            let near = self.near([row, col], 0, place);
            if best.is_none_or(|best| near.is_before(&best)) {
                *best = Some(near);
            }
            return;
        };
        let parts = [[0, 0], [0, 1], [1, 0], [1, 1]].map(|[down, right]| {
            let at = [2 * row + down, 2 * col + right];
            let is_marked = self.marks.levels[below].is_marked(at);
            is_marked.then(|| (self.near(at, below, place).squared, at))
        });
        let mut parts: [Option<(f64, [usize; 2])>; 4] = parts;
        parts.sort_by(|a, b| match (a, b) {
            (Some((a, _)), Some((b, _))) => a.total_cmp(b),
            (a, b) => b.is_some().cmp(&a.is_some()),
        });
        for (squared, at) in parts.into_iter().flatten() {
            // One as near as the best can come before it.
            if best.is_none_or(|best| squared <= best.squared) {
                self.look(at, below, place, best);
            }
        }
    }

    /// The nearest place of the centres of a block, whether or not they have a value. A
    /// cell in it is no nearer, also as the numbers are rounded, which are the same.
    fn near(&self, at: [usize; 2], level: usize, [x, y]: [f64; 2]) -> Near {
        let [rows, cols] = &self.centres;
        let ends = |at: usize, count: usize| {
            let from = at << level;
            [from, (from + (1 << level)).min(count) - 1]
        };
        // From the north to the south, and from the west to the east.
        let ([north, south], [west, east]) = (ends(at[0], rows.len()), ends(at[1], cols.len()));
        let dx = x.clamp(cols[west], cols[east]) - x;
        let dy = y.clamp(rows[south], rows[north]) - y;
        Near {
            squared: dx * dx + dy * dy,
            centre: [cols[west], rows[south]],
            cell: Cell {
                row: self.raster.rows().start + south as u32,
                col: self.raster.cols().start + west as u32,
            },
        }
    }
}

/// Which cells of a window have a value, and which blocks of 2 by 2, 4 by 4 and so on have
/// a cell with one, up to one block of all.
struct Marks {
    /// The cells first; none for a window without cells.
    levels: Vec<Level>,
}

struct Level {
    any: Vec<bool>,
    ncols: usize,
}

impl Level {
    fn size(&self) -> [usize; 2] {
        [self.any.len() / self.ncols, self.ncols]
    }

    fn is_marked(&self, [row, col]: [usize; 2]) -> bool {
        // A row beyond the last has no place among them.
        col < self.ncols && self.any.get(row * self.ncols + col) == Some(&true)
    }
}

impl Marks {
    fn new(cells: Vec<bool>, ncols: usize) -> Self {
        let mut levels = Vec::new();
        if cells.contains(&true) {
            levels.push(Level { any: cells, ncols });
        }
        while let Some(below) = levels.last().filter(|level| level.any.len() > 1) {
            let [nrows, ncols] = below.size().map(|n| n.div_ceil(2));
            let mut any = vec![false; nrows * ncols];
            let rows = below.any.chunks(2 * below.ncols);
            for (to, from) in any.chunks_mut(ncols).zip(rows) {
                for (at, mark) in from.iter().enumerate() {
                    to[at % below.ncols / 2] |= mark;
                }
            }
            levels.push(Level { any, ncols });
        }
        Self { levels }
    }
}

/// A cell with a value, as far as it is from a place.
#[derive(Clone, Copy)]
struct Near {
    squared: f64,
    centre: [f64; 2],
    cell: Cell,
}

impl Near {
    fn is_before(&self, other: &Self) -> bool {
        let of = |near: &Self| [near.squared, near.centre[0], near.centre[1]];
        let mut parts = of(self).into_iter().zip(of(other));
        let differs = parts.find_map(|(a, b)| {
            let order = a.total_cmp(&b);
            order.is_ne().then_some(order)
        });
        differs == Some(Ordering::Less)
    }
}

#[cfg(test)]
#[path = "lookup/tests.rs"]
mod tests;
