//! P0-5: costs of the column layout, on the decoded points of a file.
//!
//! ```text
//! layout FILE [--threads N] [--reps R]
//! ```
//!
//! Decodes the file once, untimed, then times on a rayon pool of N threads:
//!
//! - unpacking LAS records of format 6 into DM-2 columns, and of format 7,
//!   made in memory by appending a synthetic RGB to each record;
//! - the highest Z per 1 m cell (DM-28, DM-29): scaled `i32` columns
//!   converted to `f64` per point, `f64` columns, and lasR's packed records
//!   read field by field per point, all with lasR's `floor_snapped`; the
//!   same `i32` and `f64` columns with a `floor_snapped` computed inline,
//!   which takes the same decisions; `i32` columns with Z kept as an
//!   integer; and `i32` columns with the cell computed on the integers when
//!   the grid allows it ([`IntegerGrid`]);
//! - `Classification == 2` into a bit mask, on a `u8` column and on packed
//!   records.
//!
//! Each measurement runs once untimed, then R rounds in which each variant
//! compared runs once; every run is checked: columns packed back into the
//! records they came from, rasters and masks against a reference. The time
//! of each kernel over the time of an `f64` one is printed per round.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasr_spikes::{
    Args, Checksum, ChunkDecoder, Columns, FORMAT6_LEN, FORMAT7_LEN, LASR_CLASSIFICATION, LASR_X,
    LASR_Y, LASR_Z, LASR6_LEN, LazFile, PIECE, Timing, Variant, columns_digest, lasr_records,
    measure, measure_variants, pool, records_digest, report, report_ratios, unpack_parallel,
};
use laz::DecompressionSelection;
use rayon::prelude::*;

/// A north-up grid aligned as lasR aligns it (DM-28).
struct Grid {
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
    res: f64,
    ncols: usize,
    nrows: usize,
}

/// lasR's `floor_snapped` (`Grid.h`): the nearest integer when `q` is
/// within 1e-6 of it, else `floor(q)`. Without SSE4.1 `round` and `floor`
/// are calls to software routines.
#[inline(always)]
fn floor_snapped(q: f64) -> i64 {
    let r = q.round();
    if (q - r).abs() < 1e-6 {
        r as i64
    } else {
        q.floor() as i64
    }
}

/// The same decisions with a truncating conversion only. With `f` the
/// floor of `q`: when `q` is within 1e-6 above `f`, both return `f`; when
/// `q - f` is above one half, lasR's nearest integer is `f + 1` and the two
/// compare the same difference, `(f + 1) - q`, with 1e-6; otherwise both
/// return `f`. `q` is between 0 and the size of the grid.
#[inline(always)]
fn floor_snapped_inline(q: f64) -> i64 {
    let t = q as i64;
    let f = if (t as f64) > q { t - 1 } else { t };
    if ((f + 1) as f64) - q < 1e-6 {
        f + 1
    } else {
        f
    }
}

impl Grid {
    fn aligned(min: [f64; 3], max: [f64; 3], res: f64) -> Self {
        // `round` rounds halves away from zero, as C's `round`.
        let low = |v: f64| ((v - res / 2.0) / res).round() * res;
        let (xmin, ymin) = (low(min[0]), low(min[1]));
        let (xmax, ymax) = (low(max[0]) + res, low(max[1]) + res);
        Self {
            xmin,
            ymin,
            xmax,
            ymax,
            res,
            ncols: ((xmax - xmin) / res).round() as usize,
            nrows: ((ymax - ymin) / res).round() as usize,
        }
    }

    fn cells(&self) -> usize {
        self.ncols * self.nrows
    }

    /// lasR's `Grid::cell_from_xy` (DM-29), with lasR's `floor_snapped`
    /// or, with `INLINE`, the inline one.
    #[inline(always)]
    fn cell<const INLINE: bool>(&self, x: f64, y: f64) -> Option<usize> {
        if x < self.xmin || x > self.xmax || y < self.ymin || y > self.ymax {
            return None;
        }
        let snap = if INLINE {
            floor_snapped_inline
        } else {
            floor_snapped
        };
        let mut col = snap((x - self.xmin) / self.res);
        let mut row = snap((self.ymax - y) / self.res);
        if y == self.ymin || row >= self.nrows as i64 {
            row = self.nrows as i64 - 1;
        }
        if x == self.xmax || col >= self.ncols as i64 {
            col = self.ncols as i64 - 1;
        }
        Some(row as usize * self.ncols + col as usize)
    }
}

/// A layout of the coordinates: updates a raster of `Cell` with the points
/// of a range, then makes the `f32` raster of the result.
trait Layout: Sync {
    type Cell: Copy + PartialOrd + Send + Sync;
    const EMPTY: Self::Cell;
    fn max_z(&self, points: Range<usize>, grid: &Grid, raster: &mut [Self::Cell]);
    fn finish(&self, raster: Vec<Self::Cell>) -> Vec<f32>;
}

#[inline(always)]
fn keep_highest<T: PartialOrd>(raster: &mut [T], cell: Option<usize>, z: T) {
    if let Some(cell) = cell
        && z > raster[cell]
    {
        raster[cell] = z;
    }
}

/// Scaled `i32` columns, converted to `f64` per point (DM-13).
#[derive(Clone, Copy)]
struct ScaledI32<'a, const INLINE: bool> {
    x: &'a [i32],
    y: &'a [i32],
    z: &'a [i32],
    scale: [f64; 3],
    offset: [f64; 3],
}

impl<const INLINE: bool> Layout for ScaledI32<'_, INLINE> {
    type Cell = f32;
    const EMPTY: f32 = f32::NEG_INFINITY;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [f32]) {
        let (s, o) = (self.scale, self.offset);
        let xs = &self.x[p.clone()];
        let ys = &self.y[p.clone()];
        let zs = &self.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            let x = o[0] + s[0] * f64::from(x);
            let y = o[1] + s[1] * f64::from(y);
            let z = o[2] + s[2] * f64::from(z);
            keep_highest(raster, grid.cell::<INLINE>(x, y), z as f32);
        }
    }

    fn finish(&self, raster: Vec<f32>) -> Vec<f32> {
        raster
    }
}

/// A raster of stored Z kept as integers. `i64` cells, so that the empty
/// mark is outside the values a point can have.
const EMPTY_Z: i64 = i64::MIN;

/// The `f32` raster of a raster of stored Z.
fn z_raster(raster: Vec<i64>, scale: f64, offset: f64) -> Vec<f32> {
    assert!(scale > 0.0);
    raster
        .par_iter()
        .map(|&z| {
            if z == EMPTY_Z {
                f32::NEG_INFINITY
            } else {
                (offset + scale * z as f64) as f32
            }
        })
        .collect()
}

/// Scaled `i32` columns with X and Y converted per point, and Z compared as
/// the stored integer and converted once per cell at the end. DM-16 allows
/// it: with a positive scale the conversion is monotonic, so the raster is
/// the same.
struct ScaledI32IntegerZ<'a>(ScaledI32<'a, false>);

impl Layout for ScaledI32IntegerZ<'_> {
    type Cell = i64;
    const EMPTY: i64 = EMPTY_Z;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [i64]) {
        let (s, o) = (self.0.scale, self.0.offset);
        let xs = &self.0.x[p.clone()];
        let ys = &self.0.y[p.clone()];
        let zs = &self.0.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            let x = o[0] + s[0] * f64::from(x);
            let y = o[1] + s[1] * f64::from(y);
            keep_highest(raster, grid.cell::<false>(x, y), i64::from(z));
        }
    }

    fn finish(&self, raster: Vec<i64>) -> Vec<f32> {
        z_raster(raster, self.0.scale[2], self.0.offset[2])
    }
}

/// Unit roundoff of `f64`.
const U: f64 = f64::EPSILON / 2.0;

/// Largest error, in cells, of lasR's quotient that the integer path
/// accepts: half the 1e-6 of the snap.
const MAX_QUOTIENT_ERROR: f64 = 5e-7;

/// The distance from `x` to the next `f64` away from zero.
fn ulp(x: f64) -> f64 {
    let a = x.abs();
    f64::from_bits(a.to_bits() + 1) - a
}

/// Why a grid does not take the integer path.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Refusal {
    /// X and Y have different scales.
    Scales,
    /// The resolution is not within one ulp of `k × scale` for a whole `k`
    /// from 1 to 500,000, or the grid is not a whole number of cells.
    NotWholeUnits,
    /// An edge, in stored units, does not fit in `i32`: no point there can
    /// be stored.
    EdgeOutOfRange,
    /// An edge is not within 4 ulps of `offset + scale × n` for the nearest
    /// whole number `n`.
    EdgeNotOnUnit,
    /// The error bound of lasR's quotient exceeds [`MAX_QUOTIENT_ERROR`].
    ErrorBound,
}

/// The grid in stored integers, when the cell of DM-29 can be computed on
/// them with the same result for every point (DM-16). With `s` the scale,
/// `o` the offset of an axis and fl() the rounding of `f64`:
///
/// - X and Y have the same scale `s`;
/// - `k = round(res / s)` is from 1 to 500,000 and `res` is within one ulp
///   of `fl(k × s)`;
/// - each edge is within 4 ulps of `fl(o + fl(s × n))`, `n` the nearest
///   whole number of units, which fits in `i32`; the edges are `ncols × k`
///   and `nrows × k` units apart;
/// - the bound E below is at most [`MAX_QUOTIENT_ERROR`].
///
/// The bound, per axis. lasR computes x = fl(o + fl(s × X)), then
/// q = fl(fl(x - xmin) / res); the exact value is q* = (X - X0) / k. With
/// u = 2⁻⁵³, M the largest |edge| and D the largest |edge - o| of the axis:
/// x is within u(D + M) of o + sX (a product of size up to D, a sum of size
/// up to M); xmin is within d_e + u(D + M) of o + sX0, d_e its measured
/// distance to fl(o + fl(s × X0)); `res = k·s·(1 + ρ)` with |ρ| at most
/// d_r / res plus u, d_r = |res - fl(k × s)|; the subtraction and the
/// division add u|q| each, and |q| < N, the cells of the axis. So
///
/// |q - q*| ≤ E = (2u(D + M) + d_e) / res + N(d_r / res + 3u),
///
/// computed with 1 % more. With E ≤ 5e-7, for a point strictly inside the
/// grid (X0 < X < X1): x - xmin ≥ s - E × res > 0 and xmax - x > 0, since
/// E × k ≤ 0.25, so lasR finds the point inside, off its edges; q* is a
/// whole number, which lasR's snap returns, or at least 1/k ≥ 2e-6 from
/// one, so lasR's quotient, within 5e-7 of it, is more than 1e-6 from any
/// whole number and its floor is the floor of q*; and q < N. Hence lasR's
/// cell is ((X - X0) div k, (Y1 - Y) div k): a point on a cell line goes
/// east or south (DM-29). On and beyond the outer edges lasR compares
/// coordinates exactly and a rounded coordinate may fall on either side:
/// there the integer path hands the point to lasR's formula.
#[derive(Clone, Copy, Debug, PartialEq)]
struct IntegerGrid {
    xmin: i32,
    xmax: i32,
    ymin: i32,
    ymax: i32,
    k: u32,
    ncols: usize,
}

impl IntegerGrid {
    fn new(grid: &Grid, scale: [f64; 3], offset: [f64; 3]) -> Result<Self, Refusal> {
        let (ig, error, _) = Self::with_error_bound(grid, scale, offset)?;
        if error > MAX_QUOTIENT_ERROR {
            return Err(Refusal::ErrorBound);
        }
        Ok(ig)
    }

    /// All the conditions but the error bound, which is returned, with
    /// whether the resolution or an edge is not exactly what lasR computes
    /// for whole units (which the exact tests of a first version refused).
    fn with_error_bound(
        grid: &Grid,
        scale: [f64; 3],
        offset: [f64; 3],
    ) -> Result<(Self, f64, bool), Refusal> {
        let s = scale[0];
        if s <= 0.0 || scale[1] != s {
            return Err(Refusal::Scales);
        }
        let k = (grid.res / s).round();
        let d_r = (grid.res - k * s).abs();
        if !(1.0..=5e5).contains(&k) || d_r > ulp(grid.res) {
            return Err(Refusal::NotWholeUnits);
        }
        // The nearest whole number of units of an edge, and how far the edge
        // is from that number of units as lasR computes a coordinate.
        let unit = |edge: f64, axis: usize| -> Result<(i32, f64), Refusal> {
            let n = ((edge - offset[axis]) / s).round();
            if n.abs() > f64::from(i32::MAX) {
                return Err(Refusal::EdgeOutOfRange);
            }
            let d_e = (edge - (offset[axis] + s * n)).abs();
            if d_e > 4.0 * ulp(edge) {
                return Err(Refusal::EdgeNotOnUnit);
            }
            Ok((n as i32, d_e))
        };
        let (xmin, dx0) = unit(grid.xmin, 0)?;
        let (xmax, dx1) = unit(grid.xmax, 0)?;
        let (ymin, dy0) = unit(grid.ymin, 1)?;
        let (ymax, dy1) = unit(grid.ymax, 1)?;
        let ig = Self {
            xmin,
            xmax,
            ymin,
            ymax,
            k: k as u32,
            ncols: grid.ncols,
        };
        let kk = i64::from(ig.k);
        let width = i64::from(xmax) - i64::from(xmin);
        let height = i64::from(ymax) - i64::from(ymin);
        if width != kk * grid.ncols as i64 || height != kk * grid.nrows as i64 {
            return Err(Refusal::NotWholeUnits);
        }
        let axis = |lo: f64, hi: f64, o: f64, d_e: f64, cells: usize| -> f64 {
            let m = lo.abs().max(hi.abs());
            let d = (lo - o).abs().max((hi - o).abs());
            let e =
                (2.0 * U * (d + m) + d_e) / grid.res + cells as f64 * (d_r / grid.res + 3.0 * U);
            1.01 * e
        };
        let error = axis(grid.xmin, grid.xmax, offset[0], dx0.max(dx1), grid.ncols).max(axis(
            grid.ymin,
            grid.ymax,
            offset[1],
            dy0.max(dy1),
            grid.nrows,
        ));
        let inexact = d_r > 0.0 || dx0.max(dx1).max(dy0).max(dy1) > 0.0;
        Ok((ig, error, inexact))
    }

    /// The cell of a point strictly inside the grid; `None` for a point on or
    /// beyond an outer edge.
    #[inline(always)]
    fn inner_cell(&self, x: i32, y: i32) -> Option<usize> {
        if x <= self.xmin || x >= self.xmax || y <= self.ymin || y >= self.ymax {
            return None;
        }
        let col = x.wrapping_sub(self.xmin) as u32 / self.k;
        let row = self.ymax.wrapping_sub(y) as u32 / self.k;
        Some(row as usize * self.ncols + col as usize)
    }

    /// The cell of any point: the integer path inside, the `f64` formula on
    /// and beyond the outer edges.
    #[inline(always)]
    fn cell(&self, x: i32, y: i32, grid: &Grid, s: [f64; 3], o: [f64; 3]) -> Option<usize> {
        match self.inner_cell(x, y) {
            Some(cell) => Some(cell),
            None => edge_cell(x, y, grid, s, o),
        }
    }
}

#[cold]
#[inline(never)]
fn edge_cell(x: i32, y: i32, grid: &Grid, s: [f64; 3], o: [f64; 3]) -> Option<usize> {
    grid.cell::<false>(o[0] + s[0] * f64::from(x), o[1] + s[1] * f64::from(y))
}

/// Scaled `i32` columns with the cell computed on the stored integers
/// ([`IntegerGrid`]) and Z compared as the stored integer, converted once
/// per cell at the end: no conversion to `f64` per point inside the grid.
struct IntegerCell<'a> {
    columns: ScaledI32<'a, false>,
    grid: IntegerGrid,
}

impl Layout for IntegerCell<'_> {
    type Cell = i64;
    const EMPTY: i64 = EMPTY_Z;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [i64]) {
        let (s, o) = (self.columns.scale, self.columns.offset);
        let xs = &self.columns.x[p.clone()];
        let ys = &self.columns.y[p.clone()];
        let zs = &self.columns.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            keep_highest(raster, self.grid.cell(x, y, grid, s, o), i64::from(z));
        }
    }

    fn finish(&self, raster: Vec<i64>) -> Vec<f32> {
        z_raster(raster, self.columns.scale[2], self.columns.offset[2])
    }
}

/// `f64` columns.
struct Float64<'a, const INLINE: bool> {
    x: &'a [f64],
    y: &'a [f64],
    z: &'a [f64],
}

impl<const INLINE: bool> Layout for Float64<'_, INLINE> {
    type Cell = f32;
    const EMPTY: f32 = f32::NEG_INFINITY;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [f32]) {
        let xs = &self.x[p.clone()];
        let ys = &self.y[p.clone()];
        let zs = &self.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            keep_highest(raster, grid.cell::<INLINE>(x, y), z as f32);
        }
    }

    fn finish(&self, raster: Vec<f32>) -> Vec<f32> {
        raster
    }
}

/// lasR's packed records, the fields read one by one per point.
struct Packed<'a> {
    records: &'a [[u8; LASR6_LEN]],
    scale: [f64; 3],
    offset: [f64; 3],
}

#[inline(always)]
fn i32_at(r: &[u8; LASR6_LEN], o: usize) -> i32 {
    i32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]])
}

impl Layout for Packed<'_> {
    type Cell = f32;
    const EMPTY: f32 = f32::NEG_INFINITY;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [f32]) {
        let (s, o) = (self.scale, self.offset);
        for r in &self.records[p] {
            let x = o[0] + s[0] * f64::from(i32_at(r, LASR_X));
            let y = o[1] + s[1] * f64::from(i32_at(r, LASR_Y));
            let z = o[2] + s[2] * f64::from(i32_at(r, LASR_Z));
            keep_highest(raster, grid.cell::<false>(x, y), z as f32);
        }
    }

    fn finish(&self, raster: Vec<f32>) -> Vec<f32> {
        raster
    }
}

/// The highest Z per cell, on the current pool. Each thread takes pieces of
/// `PIECE` points from a shared counter into its own raster; the rasters are
/// then merged in parallel, cell range by cell range.
fn max_z<L: Layout>(layout: &L, n: usize, grid: &Grid) -> Vec<f32> {
    let pieces = n.div_ceil(PIECE);
    let next = AtomicUsize::new(0);
    let mut rasters = rayon::broadcast(|_| {
        let mut raster = vec![L::EMPTY; grid.cells()];
        loop {
            let piece = next.fetch_add(1, Ordering::Relaxed);
            if piece >= pieces {
                break;
            }
            let start = piece * PIECE;
            layout.max_z(start..n.min(start + PIECE), grid, &mut raster);
        }
        raster
    });
    let mut out = rasters.swap_remove(0);
    merge(&mut out, &rasters);
    layout.finish(out)
}

/// Merges `others` into `out`, cell range by cell range, in parallel.
fn merge<T: Copy + PartialOrd + Send + Sync>(out: &mut [T], others: &[Vec<T>]) {
    out.par_chunks_mut(PIECE)
        .enumerate()
        .for_each(|(k, cells)| {
            for other in others {
                for (a, &b) in cells.iter_mut().zip(&other[k * PIECE..]) {
                    if b > *a {
                        *a = b;
                    }
                }
            }
        });
}

/// The points whose cell is not the same by the three ways: the integer
/// path, lasR's formula and the formula with the inline `floor_snapped`.
fn mismatches(
    xs: &[i32],
    ys: &[i32],
    grid: &Grid,
    ig: &IntegerGrid,
    s: [f64; 3],
    o: [f64; 3],
) -> usize {
    xs.iter()
        .zip(ys)
        .filter(|&(&x, &y)| {
            let (fx, fy) = (o[0] + s[0] * f64::from(x), o[1] + s[1] * f64::from(y));
            let lasr = grid.cell::<false>(fx, fy);
            lasr != grid.cell::<true>(fx, fy) || lasr != ig.cell(x, y, grid, s, o)
        })
        .count()
}

/// Stored coordinates to check a grid with: `random` points drawn from two
/// cells outside to two cells inside the grid, and every pair of the
/// coordinates on, just before and just after each outer edge, the two cell
/// lines next to it and a line in the middle.
fn probe_points(ig: &IntegerGrid, grid: &Grid, random: usize, seed: u64) -> (Vec<i32>, Vec<i32>) {
    let k = i64::from(ig.k);
    let fits = |v: i64| i32::try_from(v).ok();
    let near = |low: i32, high: i32, cells: usize, from_low: bool| -> Vec<i32> {
        let mut v = Vec::new();
        let cells = cells as i64;
        for m in [0, 1, 2, cells / 2, cells - 2, cells - 1, cells] {
            let line = if from_low {
                i64::from(low) + m * k
            } else {
                i64::from(high) - m * k
            };
            v.extend([line - 1, line, line + 1].into_iter().filter_map(fits));
        }
        v
    };
    let xs = near(ig.xmin, ig.xmax, grid.ncols, true);
    let ys = near(ig.ymin, ig.ymax, grid.nrows, false);
    let (mut px, mut py) = (Vec::new(), Vec::new());
    for &x in &xs {
        for &y in &ys {
            px.push(x);
            py.push(y);
        }
    }
    let mut state = seed | 1;
    let mut next = |low: i32, high: i32| -> i32 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let (low, high) = (i64::from(low) - 2 * k, i64::from(high) + 2 * k);
        let v = low + (state % (high - low + 1) as u64) as i64;
        v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    for _ in 0..random {
        px.push(next(ig.xmin, ig.xmax));
        py.push(next(ig.ymin, ig.ymax));
    }
    (px, py)
}

/// Which resolutions take the integer path on a tile with the bounds
/// `min`, `max`, at scales 0.01, 0.001 and 0.0001 and three offsets: 0, the
/// minimum of the data, and a typed decimal (the whole metres of the minimum
/// plus 0.01). Each accepted grid is checked against lasR's formula on
/// 20,000 random points and on the edges and lines of [`probe_points`].
fn grids_report(min: [f64; 3], max: [f64; 3]) {
    const RESOLUTIONS: [f64; 32] = [
        0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3, 0.333, 0.35, 0.4, 0.45,
        0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1.0, 1.5, 2.0, 2.5, 3.0, 5.0, 7.0, 10.0, 20.0,
    ];
    let typed = [min[0].floor() + 0.01, min[1].floor() + 0.01, 0.0];
    for scale in [0.01, 0.001, 0.0001] {
        for (label, offset) in [
            ("zero", [0.0; 3]),
            ("data-minimum", [min[0], min[1], 0.0]),
            ("typed-decimal", typed),
        ] {
            let (mut accepted, mut refused, mut inexact) = (Vec::new(), Vec::new(), 0);
            for (i, &res) in RESOLUTIONS.iter().enumerate() {
                let grid = Grid::aligned(min, max, res);
                match IntegerGrid::new(&grid, [scale; 3], offset) {
                    Ok(ig) => {
                        let (xs, ys) = probe_points(&ig, &grid, 20_000, i as u64 + 1);
                        let wrong = mismatches(&xs, &ys, &grid, &ig, [scale; 3], offset);
                        assert_eq!(wrong, 0, "scale {scale} offset {label} res {res}");
                        accepted.push(format!("{res}"));
                        let (_, _, not_exact) =
                            IntegerGrid::with_error_bound(&grid, [scale; 3], offset)
                                .expect("accepted");
                        inexact += usize::from(not_exact);
                    }
                    Err(why) => refused.push(format!("{res}:{why:?}")),
                }
            }
            println!(
                "GRIDS scale={scale} offset={label} accepted={} refused={} \
                 accepted_not_exact={inexact}",
                accepted.join(","),
                refused.join(",")
            );
        }
    }
}

/// Checks the integer path and the inline `floor_snapped` against lasR's
/// formula for every point of the file and for points on and next to every
/// kind of line, and that a point on a cell line goes east or south (DM-29).
fn check_cells(columns: &ScaledI32<'_, false>, grid: &Grid, ig: &IntegerGrid) {
    let (s, o) = (columns.scale, columns.offset);
    assert_eq!(mismatches(columns.x, columns.y, grid, ig, s, o), 0);
    let k = ig.k as i32;
    let (mut vertical, mut horizontal, mut edge) = (0u64, 0u64, 0u64);
    for (&x, &y) in columns.x.iter().zip(columns.y) {
        match ig.inner_cell(x, y) {
            None => edge += 1,
            Some(_) => {
                vertical += u64::from((x - ig.xmin) % k == 0);
                horizontal += u64::from((ig.ymax - y) % k == 0);
            }
        }
    }
    println!(
        "CELLS points={} on_vertical_lines={vertical} on_horizontal_lines={horizontal} \
         on_outer_edges={edge}: the three ways give the same cell",
        columns.x.len()
    );

    // Coordinates on, just before and just after the outer edges, the lines
    // next to them and lines in the middle; every pair of them.
    let near = |low: i32, high: i32, cells: i32, from_low: bool| {
        let mut v = Vec::new();
        for m in [0, 1, 2, cells / 2, cells - 1, cells] {
            let line = if from_low { low + m * k } else { high - m * k };
            v.extend([line - 1, line, line + 1]);
        }
        v
    };
    let (ncols, nrows) = (grid.ncols as i32, grid.nrows as i32);
    let xs = near(ig.xmin, ig.xmax, ncols, true);
    let ys = near(ig.ymin, ig.ymax, nrows, false);
    let (mut px, mut py) = (Vec::new(), Vec::new());
    for &x in &xs {
        for &y in &ys {
            px.push(x);
            py.push(y);
        }
    }
    assert_eq!(mismatches(&px, &py, grid, ig, s, o), 0);
    // Lines: east and south of them; outer east and south edges: last
    // column and row; one unit beyond the edges: outside.
    let (ymid, xmid) = (
        ig.ymax - k / 2 - k * (nrows / 2),
        ig.xmin + k / 2 + k * (ncols / 2),
    );
    let col_of = |x: i32| ig.cell(x, ymid, grid, s, o).map(|c| c % grid.ncols);
    let row_of = |y: i32| ig.cell(xmid, y, grid, s, o).map(|c| c / grid.ncols);
    let mut lines = 0;
    for m in 1..ncols {
        assert_eq!(col_of(ig.xmin + m * k), Some(m as usize));
        lines += 1;
    }
    for m in 1..nrows {
        assert_eq!(row_of(ig.ymax - m * k), Some(m as usize));
        lines += 1;
    }
    let edges = [
        (col_of(ig.xmin), Some(0)),
        (col_of(ig.xmax), Some(grid.ncols - 1)),
        (row_of(ig.ymax), Some(0)),
        (row_of(ig.ymin), Some(grid.nrows - 1)),
        (col_of(ig.xmin - 1), None),
        (col_of(ig.xmax + 1), None),
        (row_of(ig.ymax + 1), None),
        (row_of(ig.ymin - 1), None),
    ];
    for (got, want) in edges {
        assert_eq!(got, want);
    }
    println!(
        "CELLS synthetic_pairs={} line_points={lines} edge_points={}: the same cell; \
         points on cell lines go east and south",
        px.len(),
        edges.len()
    );
}

/// One bit per point: `class[i] == value`.
fn mask_u8(class: &[u8], value: u8, mask: &mut [u64]) {
    mask.par_chunks_mut(PIECE / 64)
        .zip(class.par_chunks(PIECE))
        .for_each(|(words, class)| {
            for (word, class) in words.iter_mut().zip(class.chunks(64)) {
                let mut bits = 0u64;
                for (i, &c) in class.iter().enumerate() {
                    bits |= u64::from(c == value) << i;
                }
                *word = bits;
            }
        });
}

/// The same on lasR's packed records.
fn mask_packed(records: &[[u8; LASR6_LEN]], value: u8, mask: &mut [u64]) {
    mask.par_chunks_mut(PIECE / 64)
        .zip(records.par_chunks(PIECE))
        .for_each(|(words, records)| {
            for (word, records) in words.iter_mut().zip(records.chunks(64)) {
                let mut bits = 0u64;
                for (i, r) in records.iter().enumerate() {
                    bits |= u64::from(r[LASR_CLASSIFICATION] == value) << i;
                }
                *word = bits;
            }
        });
}

/// FNV-1a of the bits of a raster, to compare runs.
fn raster_digest(raster: &[f32]) -> u64 {
    raster.iter().fold(0xcbf2_9ce4_8422_2325, |h, v| {
        (h ^ u64::from(v.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Format 7 records: each format 6 record followed by a synthetic RGB.
fn with_rgb(records: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(records.len() / FORMAT6_LEN * FORMAT7_LEN);
    for (i, r) in records.as_chunks::<FORMAT6_LEN>().0.iter().enumerate() {
        out.extend_from_slice(r);
        for c in [i as u16, (i * 3) as u16, (i * 7) as u16] {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    out
}

/// Times unpacking `records` into `columns`, checking every run by packing
/// the columns back.
fn time_unpack(
    name: &str,
    records: &[u8],
    rgb: bool,
    columns: &mut Columns,
    pool: &rayon::ThreadPool,
    reps: usize,
) -> Timing {
    let expected = records_digest(records);
    let columns = RefCell::new(columns);
    let variant = Variant::new(name, || {
        let mut columns = columns.borrow_mut();
        let out = columns.as_mut();
        pool.install(|| unpack_parallel(records, rgb, out));
    })
    .prepare(|| columns.borrow_mut().fill_sentinel())
    .check(|| assert_eq!(columns_digest(&columns.borrow()), expected, "{name}"));
    measure_variants(1, reps, &mut [variant]).remove(0)
}

fn main() {
    let args = Args::parse();
    let [path] = &args.positional[..] else {
        eprintln!("usage: layout FILE [--threads N] [--reps R]");
        std::process::exit(2);
    };
    let threads = args.number("threads", 1);
    let reps = args.number("reps", 5);
    let file = LazFile::open(path).unwrap_or_else(|e| panic!("{e}"));
    let n = file.points;
    let pool = pool(threads);

    let mut records = vec![0u8; n * FORMAT6_LEN];
    pool.install(|| {
        file.decode_parallel(
            ChunkDecoder::Records,
            DecompressionSelection::all(),
            &mut records,
        )
    });
    let checksum = Checksum::of_records(&records, FORMAT6_LEN);
    println!(
        "CHECKSUM layout records_digest={:016x} {checksum}",
        records_digest(&records)
    );

    // Unpacking, into columns allocated and written once before timing.
    let mut cols = Columns::zeroed(n, false);
    let t = time_unpack("unpack-format6", &records, false, &mut cols, &pool, reps);
    report("unpack-format6", threads, n, &t);

    let records7 = with_rgb(&records);
    drop(records);
    let mut cols7 = Columns::zeroed(n, true);
    let t = time_unpack("unpack-format7", &records7, true, &mut cols7, &pool, reps);
    report("unpack-format7", threads, n, &t);
    drop(records7);
    drop(cols7);

    // The layouts of the coordinates.
    let (scale, offset) = (file.scale, file.offset);
    let to_f64 = |v: &[i32], a: usize| -> Vec<f64> {
        v.iter()
            .map(|&s| offset[a] + scale[a] * f64::from(s))
            .collect()
    };
    let (x64, y64, z64) = (to_f64(&cols.x, 0), to_f64(&cols.y, 1), to_f64(&cols.z, 2));
    let packed = lasr_records(&cols);
    let (packed, _) = packed.as_chunks::<LASR6_LEN>();
    let grid = Grid::aligned(file.min, file.max, 1.0);
    println!(
        "GRID xmin={} ymin={} xmax={} ymax={} ncols={} nrows={}",
        grid.xmin, grid.ymin, grid.xmax, grid.ymax, grid.ncols, grid.nrows
    );
    let i32_layout = ScaledI32::<false> {
        x: &cols.x,
        y: &cols.y,
        z: &cols.z,
        scale,
        offset,
    };
    let i32_inline = ScaledI32::<true> {
        x: &cols.x,
        y: &cols.y,
        z: &cols.z,
        scale,
        offset,
    };
    let f64_layout = Float64::<false> {
        x: &x64,
        y: &y64,
        z: &z64,
    };
    let f64_inline = Float64::<true> {
        x: &x64,
        y: &y64,
        z: &z64,
    };
    let packed_layout = Packed {
        records: packed,
        scale,
        offset,
    };
    grids_report(file.min, file.max);
    let integer_grid =
        IntegerGrid::new(&grid, scale, offset).expect("the cells are not computed on integers");
    check_cells(&i32_layout, &grid, &integer_grid);
    let integer_cell = IntegerCell {
        columns: i32_layout,
        grid: integer_grid,
    };
    let integer_z = ScaledI32IntegerZ(i32_layout);

    // The reference raster, then the kernels interleaved, each run checked
    // against it.
    let reference = pool.install(|| max_z(&f64_layout, n, &grid));
    let names = [
        "maxz-i32",
        "maxz-f64",
        "maxz-packed",
        "maxz-i32-integer-z",
        "maxz-i32-inline",
        "maxz-f64-inline",
        "maxz-integer-cell",
    ];
    let kernels: [&(dyn Fn() -> Vec<f32> + Sync); 7] = [
        &|| max_z(&i32_layout, n, &grid),
        &|| max_z(&f64_layout, n, &grid),
        &|| max_z(&packed_layout, n, &grid),
        &|| max_z(&integer_z, n, &grid),
        &|| max_z(&i32_inline, n, &grid),
        &|| max_z(&f64_inline, n, &grid),
        &|| max_z(&integer_cell, n, &grid),
    ];
    let rasters: Vec<RefCell<Vec<f32>>> = kernels.iter().map(|_| RefCell::default()).collect();
    let mut variants: Vec<Variant<'_>> = names
        .iter()
        .zip(kernels)
        .zip(&rasters)
        .map(|((&name, kernel), raster)| {
            let (pool, reference) = (&pool, &reference);
            Variant::new(name, move || *raster.borrow_mut() = pool.install(kernel))
                .prepare(move || raster.borrow_mut().clear())
                .check(move || assert!(*raster.borrow() == *reference, "{name}: wrong raster"))
        })
        .collect();
    let timings = measure_variants(1, reps, &mut variants);
    drop(variants);
    for (name, t) in names.iter().zip(&timings) {
        report(name, threads, n, t);
    }
    // Each kernel over an f64 one with the same rounding, in the same round.
    let pairs = [(0, 1), (2, 1), (3, 1), (6, 1), (4, 5), (6, 5)];
    report_ratios(&names, &timings, &pairs, threads);
    let filled = reference.iter().filter(|v| v.is_finite()).count();
    let highest = reference.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    println!(
        "RASTER cells={} filled={filled} highest={highest} digest={:016x}",
        grid.cells(),
        raster_digest(&reference)
    );

    // The merge alone, for its share of the kernel time.
    let others = vec![reference.clone(); threads - 1];
    let mut merged = reference.clone();
    let t = measure(reps, || pool.install(|| merge(&mut merged, &others)));
    assert!(merged == reference);
    report("maxz-merge", threads, grid.cells(), &t);
    drop(others);

    // The condition, on a u8 column and on packed records, each run checked
    // against a mask made by a plain loop.
    let mut expected = vec![0u64; n.div_ceil(64)];
    for (i, &c) in cols.classification.iter().enumerate() {
        expected[i / 64] |= u64::from(c == 2) << (i % 64);
    }
    let ones: u64 = expected.iter().map(|w| u64::from(w.count_ones())).sum();
    assert_eq!(ones, checksum.classes[2]);
    let masks = [
        RefCell::new(vec![0u64; n.div_ceil(64)]),
        RefCell::new(vec![0u64; n.div_ceil(64)]),
    ];
    let (pool_ref, expected_ref, cols_ref) = (&pool, &expected, &cols);
    let mut variants = vec![
        Variant::new("mask-u8", || {
            let mut mask = masks[0].borrow_mut();
            let mask: &mut [u64] = &mut mask;
            pool_ref.install(|| mask_u8(&cols_ref.classification, 2, mask))
        })
        .prepare(|| masks[0].borrow_mut().fill(0))
        .check(|| assert!(*masks[0].borrow() == *expected_ref, "mask-u8")),
        Variant::new("mask-packed", || {
            let mut mask = masks[1].borrow_mut();
            let mask: &mut [u64] = &mut mask;
            pool_ref.install(|| mask_packed(packed, 2, mask))
        })
        .prepare(|| masks[1].borrow_mut().fill(0))
        .check(|| assert!(*masks[1].borrow() == *expected_ref, "mask-packed")),
    ];
    let timings = measure_variants(1, reps, &mut variants);
    report("mask-u8", threads, n, &timings[0]);
    report("mask-packed", threads, n, &timings[1]);
    println!("MASK ones={ones}");

    // Bytes per point: all attributes, then X, Y, Z and classification. The
    // pruned columns of a load of Z and classification only hold X, Y, Z,
    // the return numbers, the scanner channel and the classification.
    assert_eq!(cols.bytes_per_point(), 32);
    for (layout, all6, all7, xyzc) in [
        ("columns-i32", 32, 38, 13),
        ("columns-i32-pruned", 16, 16, 13),
        ("columns-f64", 44, 50, 25),
        ("lasr-packed", LASR6_LEN, LASR6_LEN + 6, LASR6_LEN),
        ("las-records", FORMAT6_LEN, FORMAT7_LEN, FORMAT6_LEN),
    ] {
        println!("BYTES {layout} format6={all6} format7={all7} xyz_class={xyzc}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(xmin: f64, ymin: f64, ncols: usize, nrows: usize, res: f64) -> Grid {
        Grid {
            xmin,
            ymin,
            xmax: xmin + ncols as f64 * res,
            ymax: ymin + nrows as f64 * res,
            res,
            ncols,
            nrows,
        }
    }

    #[test]
    fn inline_floor_snapped_takes_lasr_decisions() {
        let deltas = [
            -2e-6,
            -1.0000001e-6,
            -1e-6,
            -9.999999e-7,
            -5e-7,
            -1e-12,
            0.0,
            1e-12,
            5e-7,
            9.999999e-7,
            1e-6,
            1.0000001e-6,
            2e-6,
            0.25,
            0.5,
            0.75,
        ];
        for m in [0.0, 1.0, 2.0, 999.0, 1000.0, 123_456.0, 1e8] {
            for d in deltas {
                let q = m + d;
                if q >= 0.0 {
                    assert_eq!(floor_snapped_inline(q), floor_snapped(q), "q = {q}");
                }
            }
        }
    }

    const SCALE_UNIT: [f64; 2] = [0.01, 0.001];

    /// The resolutions the first version of the conditions refused on the
    /// benchmark tile, then those it accepted.
    const RESOLUTIONS: [f64; 24] = [
        0.1, 0.15, 0.3, 0.35, 0.4, 0.45, 0.55, 0.6, 0.65, 0.7, 0.9, 0.2, 0.25, 0.5, 0.75, 0.8, 1.0,
        1.5, 2.0, 2.5, 3.0, 5.0, 7.0, 10.0,
    ];

    #[test]
    fn typical_resolutions_take_the_integer_path_and_give_lasr_cells() {
        // The bounds of the benchmark tile. At scale 0.001 its Y does not fit
        // in i32 with offset 0, so that case uses its X range on both axes.
        let tile = (
            [502_500.01, 4_378_000.0, 0.0],
            [503_500.0, 4_378_999.99, 0.0],
        );
        let square = ([502_500.01, 502_500.0, 0.0], [503_500.0, 503_499.99, 0.0]);
        let mut checked = 0;
        for s in SCALE_UNIT {
            for (name, offset) in [
                ("zero", [0.0; 3]),
                ("data minimum", [502_500.01, 4_378_000.0, 0.0]),
                ("typed decimal", [502_500.01, 4_378_000.01, 0.0]),
            ] {
                let (min, max) = if s == 0.001 && name == "zero" {
                    square
                } else {
                    tile
                };
                for (i, &res) in RESOLUTIONS.iter().enumerate() {
                    let g = Grid::aligned(min, max, res);
                    let ig = IntegerGrid::new(&g, [s; 3], offset)
                        .unwrap_or_else(|why| panic!("scale {s}, {name}, {res} m: {why:?}"));
                    let (xs, ys) = probe_points(&ig, &g, 10_000, i as u64 + 7);
                    assert_eq!(
                        mismatches(&xs, &ys, &g, &ig, [s; 3], offset),
                        0,
                        "scale {s}, {name}, {res} m"
                    );
                    checked += xs.len();
                }
            }
        }
        assert!(checked > 1_000_000);
    }

    #[test]
    fn the_reviewers_fine_grid_is_refused() {
        // Scale 0.0001 and cells of 0.1 mm (k = 1) or 0.2 mm (k = 2) near
        // y = 4,378,000, offsets next to the data so that the stored values
        // are small: every other condition holds, the error bound refuses the
        // grid, and without it some points get another cell than lasR's
        // formula.
        let (s, o) = ([0.0001; 3], [502_500.0, 4_378_000.0, 0.0]);
        for k in [1.0, 2.0] {
            let g = grid(502_500.0, 4_378_000.0, 1000, 1000, k * 0.0001);
            assert_eq!(IntegerGrid::new(&g, s, o), Err(Refusal::ErrorBound));
            let (ig, error, _) = IntegerGrid::with_error_bound(&g, s, o).expect("other condition");
            assert!(error > MAX_QUOTIENT_ERROR);
            let (xs, ys) = probe_points(&ig, &g, 20_000, 3);
            assert!(mismatches(&xs, &ys, &g, &ig, s, o) > 0);
        }
    }

    #[test]
    fn the_lowest_z_counts_in_the_integer_kernels() {
        let g = grid(0.0, 0.0, 2, 2, 1.0);
        let (s, o) = ([0.01; 3], [0.0; 3]);
        let x = [50, 150, 50, 150];
        let y = [50, 50, 150, 150];
        let z = [i32::MIN, i32::MIN + 1, 0, i32::MAX];
        let i32_layout = ScaledI32::<false> {
            x: &x,
            y: &y,
            z: &z,
            scale: s,
            offset: o,
        };
        let (x64, y64, z64): (Vec<f64>, Vec<f64>, Vec<f64>) = (
            x.iter().map(|&v| f64::from(v) * 0.01).collect(),
            y.iter().map(|&v| f64::from(v) * 0.01).collect(),
            z.iter().map(|&v| f64::from(v) * 0.01).collect(),
        );
        let reference = max_z(
            &Float64::<false> {
                x: &x64,
                y: &y64,
                z: &z64,
            },
            4,
            &g,
        );
        assert!(reference.iter().all(|v| v.is_finite()));
        let ig = IntegerGrid::new(&g, s, o).expect("refused");
        assert_eq!(max_z(&ScaledI32IntegerZ(i32_layout), 4, &g), reference);
        let cell = IntegerCell {
            columns: i32_layout,
            grid: ig,
        };
        assert_eq!(max_z(&cell, 4, &g), reference);
        assert_eq!(max_z(&i32_layout, 4, &g), reference);
    }
}
