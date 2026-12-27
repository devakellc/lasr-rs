//! The cell of a point computed on its stored integers (DM-16).
//!
//! DM-16 defines the cell of a point on the `f64` coordinate
//! `x = fl(o + fl(s × X))` (fl the rounding of `f64`, `X` the stored
//! integer, `s` the scale, `o` the offset) and lasR's formula
//! ([`Grid::cell`]). With `X0` and `Y1` the west and north edges in stored
//! units and `k` the resolution in units, the cell of a point strictly inside
//! the grid is `((Y1 − Y) div k, (X − X0) div k)` in integer arithmetic
//! wherever [`IntegerGrid::new`] accepts the grid; elsewhere, and on and
//! beyond the outer edges, the cell is lasR's formula.
//!
//! # Conditions
//!
//! A grid is accepted when:
//!
//! 1. X and Y have the same scale `s > 0` ([`Refusal::Scales`]);
//! 2. `k = round(res / s)` is a whole number from 1 to [`MAX_CELL_UNITS`]
//!    ([`Refusal::NotWholeUnits`]);
//! 3. each edge, `n = round((edge − o) / s)` units from the offset, fits in
//!    `i32` ([`Refusal::EdgeOutOfRange`]);
//! 4. the edges are `ncols × k` and `nrows × k` units apart
//!    ([`Refusal::NotWholeUnits`]);
//! 5. the bound `E` below is at most [`MAX_QUOTIENT_ERROR`].
//!
//! When `E` fails because its resolution term `N × d_r / res` alone exceeds
//! the limit, and `d_r` is larger than rounding explains (`4u × res`), the
//! refusal is [`Refusal::NotWholeUnits`]; when its edge term `d_e / res`
//! alone exceeds the limit and `d_e` is larger than rounding explains
//! (`4u(D + M)`), [`Refusal::EdgeNotOnUnit`]; otherwise
//! [`Refusal::ErrorBound`]. These names only say which term fails: a grid
//! is refused exactly where condition 2, 3, 4 or 5 fails, that is where the
//! integer path is unproven.
//!
//! # The bound, per axis
//!
//! This is the derivation of `docs/benchmarks.md` (section "The integer cell
//! (DM-16)"), with one change: phase 0 also required the distance from each
//! edge to `fl(o + fl(s × n))` to be at most 4 ulps of the edge. That test
//! scales with the edge, not with the arithmetic, which rounds numbers as
//! large as the offset; it refused grids whose offset is far from the data
//! (0.1 m and 0.7 m cells with an offset of 9e6 at scale 0.01) although they
//! qualify. Here that distance, `d_e`, enters the bound only, whose rounding
//! term scales with the offset through `D`.
//!
//! With `u = 2⁻⁵³`, `M` the largest `|edge|` of the axis, `D` the largest
//! `|edge − o|`, `N` its number of cells, `d_e` the largest distance of its
//! two edges to `fl(o + fl(s × n))` and `d_r = |res − fl(k × s)|`:
//!
//! - lasR's `x` is within `u(D + M)` of `o + sX`: the product `fl(s × X)` is
//!   at most `D` in size for a point of the grid and errs by `u` of it, the
//!   sum is at most `M` and errs by `u` of it;
//! - the west edge is within `d_e + u(D + M)` of `o + s × X0`, since
//!   `fl(o + fl(s × X0))` is within `u(D + M)` of `o + s × X0`; the same for
//!   the east edge;
//! - `res = k × s × (1 + ρ)` with `|ρ| ≤ d_r / res + u`;
//! - the subtraction `fl(x − xmin)` and the division by `res` add `u|q|`
//!   each, and `|q| < N`.
//!
//! So lasR's quotient `q = fl(fl(x − xmin) / res)` is within
//!
//! ```text
//! E = (2u(D + M) + d_e) / res + N × (d_r / res + 3u)
//! ```
//!
//! of `q* = (X − X0) / k`, to first order; `E` is computed with 1 % more,
//! which covers the terms of second order. With `E ≤ 5e-7`, for a point
//! strictly inside the grid (`X0 < X < X1`):
//!
//! - `x − xmin ≥ s − E × res > 0` and `xmax − x > 0`, since
//!   `E × k ≤ 0.25`: lasR finds the point inside the grid and off its
//!   edges, so neither the `x == xmax` nor the `y == ymin` clamp applies;
//! - `q*` is a whole number, which lasR's snap returns since `q` is within
//!   `5e-7 < 1e-6` of it, or it is at least `1/k ≥ 2e-6` from one; then `q`
//!   is more than `1.5e-6` from any whole number, the snap does not apply,
//!   and `floor(q) = floor(q*)`: a point on a cell line goes east or south,
//!   as DM-29 says;
//! - `q ≤ N − 1/k + E < N`, so the clamp of the last column or row does not
//!   apply either.
//!
//! The same holds for rows, with `q = fl(fl(ymax − y) / res)` and
//! `q* = (Y1 − Y) / k`. On and beyond the outer edges lasR compares
//! coordinates exactly and a rounded coordinate may fall on either side, so
//! there the cell is lasR's formula.

use std::fmt;

use super::{Cell, Grid};
use crate::attribute::Scaling;

/// The largest resolution, in units of the scale, that the integer path
/// takes: `1/k ≥ 2e-6`, so that a quotient that is not whole stays more
/// than the 1e-6 of lasR's snap away from a whole number.
pub const MAX_CELL_UNITS: u32 = 500_000;

/// The largest error bound, in cells, of lasR's quotient that the integer
/// path accepts: half the 1e-6 of lasR's snap.
pub const MAX_QUOTIENT_ERROR: f64 = 5e-7;

/// Unit roundoff of `f64`.
const U: f64 = f64::EPSILON / 2.0;

/// The bound is computed with 1 % more.
const MARGIN: f64 = 1.01;

/// Why [`IntegerGrid::new`] refused a grid: which condition of the module
/// documentation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// X and Y have different scales, or the scale is not positive.
    Scales,
    /// The resolution is not a whole number of units from 1 to
    /// [`MAX_CELL_UNITS`] within rounding error, or the edges are not a
    /// whole number of cells apart.
    NotWholeUnits,
    /// An edge, in stored units, does not fit in `i32`: no point there can be
    /// stored.
    EdgeOutOfRange,
    /// An edge is not on a whole number of units within rounding error.
    EdgeNotOnUnit,
    /// The bound of lasR's quotient exceeds [`MAX_QUOTIENT_ERROR`]: the
    /// coordinates are too large for the resolution.
    ErrorBound,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Scales => "X and Y have different scales, or a scale is not positive",
            Self::NotWholeUnits => "the resolution is not a whole number of units of the scale",
            Self::EdgeOutOfRange => "an edge of the grid is beyond the stored integers",
            Self::EdgeNotOnUnit => "an edge of the grid is not on a whole number of units",
            Self::ErrorBound => "the coordinates are too large for the resolution",
        })
    }
}

/// A grid on which the cell of a point can be computed from its stored
/// integers, with lasR's result for every point (DM-16). See the module
/// documentation for the conditions and their proof.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntegerGrid {
    grid: Grid,
    x: Scaling,
    y: Scaling,
    west: i32,
    east: i32,
    south: i32,
    north: i32,
    k: u32,
    error: f64,
}

impl IntegerGrid {
    /// The integer form of `grid` for coordinates stored with these X and Y
    /// scalings, or why it is refused.
    pub fn new(grid: &Grid, x: Scaling, y: Scaling) -> Result<Self, Refusal> {
        Self::checked(grid, x, y, true)
    }

    /// The conditions; with `bound` false, every one but the last, so that
    /// the tests can show what the bound prevents.
    fn checked(grid: &Grid, x: Scaling, y: Scaling, bound: bool) -> Result<Self, Refusal> {
        let s = x.scale();
        if s <= 0.0 || y.scale() != s {
            return Err(Refusal::Scales);
        }
        let res = grid.resolution();
        let k = (res / s).round();
        if !(1.0..=f64::from(MAX_CELL_UNITS)).contains(&k) {
            return Err(Refusal::NotWholeUnits);
        }
        let d_r = (res - k * s).abs();
        let (ncols, nrows) = (f64::from(grid.ncols()), f64::from(grid.nrows()));
        // The resolution term alone fails the bound, and rounding cannot
        // explain d_r: the user's resolution and fl(k × s) are each within
        // u × res of k × s.
        if MARGIN * ncols.max(nrows) * d_r / res > MAX_QUOTIENT_ERROR && d_r > 4.0 * U * res {
            return Err(Refusal::NotWholeUnits);
        }
        // An edge in stored units, and its distance to the coordinate lasR
        // computes for that number of units.
        let unit = |edge: f64, scaling: Scaling| -> Result<(i32, f64), Refusal> {
            let n = ((edge - scaling.offset()) / s).round();
            if !(n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX)) {
                return Err(Refusal::EdgeOutOfRange);
            }
            // Exact: a whole number within the range of i32.
            let n = n as i32;
            Ok((n, (edge - scaling.coordinate(n)).abs()))
        };
        let (west, d_west) = unit(grid.xmin(), x)?;
        let (east, d_east) = unit(grid.xmax(), x)?;
        let (south, d_south) = unit(grid.ymin(), y)?;
        let (north, d_north) = unit(grid.ymax(), y)?;
        let (d_x, d_y) = (d_west.max(d_east), d_south.max(d_north));
        // D + M of an axis: the size of what lasR's arithmetic rounds.
        let size = |low: f64, high: f64, offset: f64| {
            let m = low.abs().max(high.abs());
            let d = (low - offset).abs().max((high - offset).abs());
            d + m
        };
        let size_x = size(grid.xmin(), grid.xmax(), x.offset());
        let size_y = size(grid.ymin(), grid.ymax(), y.offset());
        // The edge term alone fails the bound, and rounding cannot explain
        // d_e: the coordinate of n units errs by at most u(D + M), the
        // aligned edge by at most 2uM.
        let off_unit =
            |d_e: f64, size: f64| MARGIN * d_e / res > MAX_QUOTIENT_ERROR && d_e > 4.0 * U * size;
        if off_unit(d_x, size_x) || off_unit(d_y, size_y) {
            return Err(Refusal::EdgeNotOnUnit);
        }
        // k ≤ 500,000 and the counts fit in u32: no overflow in i64.
        let k_units = k as i64;
        if i64::from(east) - i64::from(west) != k_units * i64::from(grid.ncols())
            || i64::from(north) - i64::from(south) != k_units * i64::from(grid.nrows())
        {
            return Err(Refusal::NotWholeUnits);
        }
        let axis = |size: f64, d_e: f64, cells: f64| {
            MARGIN * ((2.0 * U * size + d_e) / res + cells * (d_r / res + 3.0 * U))
        };
        let error = axis(size_x, d_x, ncols).max(axis(size_y, d_y, nrows));
        if bound && (error.is_nan() || error > MAX_QUOTIENT_ERROR) {
            return Err(Refusal::ErrorBound);
        }
        Ok(Self {
            grid: *grid,
            x,
            y,
            west,
            east,
            south,
            north,
            // Exact: a whole number from 1 to 500,000.
            k: k as u32,
            error,
        })
    }

    /// The grid.
    pub const fn grid(&self) -> &Grid {
        &self.grid
    }

    /// The resolution in units of the scale, `k`.
    pub const fn cell_units(&self) -> u32 {
        self.k
    }

    /// The west, south, east and north edges in stored units.
    pub const fn stored_edges(&self) -> [i32; 4] {
        [self.west, self.south, self.east, self.north]
    }

    /// The bound `E` of the module documentation, at most
    /// [`MAX_QUOTIENT_ERROR`].
    pub const fn error_bound(&self) -> f64 {
        self.error
    }

    /// The cell of a point strictly inside the grid, from its stored X and
    /// Y; `None` for a point on or beyond an outer edge.
    #[inline]
    pub fn inner_cell(&self, x: i32, y: i32) -> Option<Cell> {
        if x <= self.west || x >= self.east || y <= self.south || y >= self.north {
            return None;
        }
        Some(Cell {
            row: self.north.abs_diff(y) / self.k,
            col: x.abs_diff(self.west) / self.k,
        })
    }

    /// The cell of any point from its stored X and Y, the one
    /// [`Grid::cell`] gives for its coordinates: the integer path inside the
    /// grid, lasR's formula on and beyond the outer edges.
    #[inline]
    pub fn cell(&self, x: i32, y: i32) -> Option<Cell> {
        match self.inner_cell(x, y) {
            Some(cell) => Some(cell),
            None => self.edge_cell(x, y),
        }
    }

    #[cold]
    #[inline(never)]
    fn edge_cell(&self, x: i32, y: i32) -> Option<Cell> {
        self.grid.cell(self.x.coordinate(x), self.y.coordinate(y))
    }
}

#[cfg(test)]
mod tests;
