//! `spikefree`: a surface of the canopy without pits (spec ST-16), from all
//! returns or the first ones.
//!
//! Points go into a triangulation from the highest to the lowest. A triangle of
//! short sides that a point would split from far below is a part of the canopy
//! with a pulse that went through it: it is frozen, and the point is left out,
//! as all that fall in it later ([`incremental`](crate::delaunay::incremental)).
//!
//! Ported from lasR's `src/vendor/spikefree/Spikefree.cpp` and
//! `src/LASRstages/spikefree.cpp` at commit c16f7aa9, Copyright (c) 2026
//! Jean-Romain Roussel, MIT and GPL-3.0. The algorithm is that of Khosravipour
//! and others (2016).
//!
//! # The order of the points
//!
//! The order decides the result. First goes the highest point of each cell of a
//! coarse grid, then every point from the highest to the lowest. Points of one
//! height go by a number that mixes X and Y, the least first (D308): SplitMix64 of
//! X · 2³² + Y, both as they are stored, as 32 bits, and mirrored where the scale
//! is below 0 ([`Plane::site`]). No two places have one number, so that points that
//! tie are alike in X, Y and Z, and the same for the surface. The surface is
//! therefore a function of the set of points: neither their order nor the number of
//! threads is in it. lasR leaves the order of equal heights open (V323).
//!
//! **The mix is a part of the result and does not change.** Stored with another
//! scale or offset, the same points have other numbers: points of one height then
//! go in in another order, and the surface can differ as one of lasR's does when
//! the points are shuffled. The chunks of a run must therefore all have the scale and
//! offset of the run.
//!
//! By X and then Y flat ground would be a sweep, which takes a time that grows far
//! faster than the points ([`incremental`](crate::delaunay::incremental)). For the
//! same reason the first points go in by their mixed numbers alone, whatever their
//! heights: a slope from the highest down is a sweep too, and as nothing is frozen
//! yet, any order gives the same triangles.
//!
//! What is left is a slope on a regular grid without noise, whose heights sort its
//! points by place, with very many of them in one cell of the first pass: at 1 cm
//! from point to point, 90,000 points took 4 s and 1,000,000 more than 110. The order
//! from the highest down is the algorithm, so that no rule for ties helps. Noise
//! does: a tenth of a millimetre brought such a roof from 40 s to 6.6, and
//! banks, roofs and walls of 1 to 2 million points, as dense and with some
//! millimetres of noise as a scanner gives them, take 0.7 to 5.5 s
//! (`docs/benchmarks.md`).
//!
//! # Threads
//!
//! What a point does depends on all points before it, so that they go in on one
//! thread. Sorting them and filling the cells use the current pool of rayon.
//! Looking points up on many threads before a batch of them goes in was tried: at
//! 40 points for each square metre most triangles had changed by the time their
//! point came, and it was slower than this on 8 threads too.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;

use lasrust_core::raster::NODATA;
use lasrust_core::{BoundingBox, Cell, Grid, Scaling};
use rayon::prelude::*;

use crate::delaunay::incremental::{Incremental, Insertion, MAX_POINTS, OUTER, Triangle};
use crate::mask::Mask;
use crate::plane::{Place, Plane, ScalesApart, Site, interpolate};

/// What freezes a triangle. Both are lengths in the unit of the coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    /// The longest side of a triangle that can freeze. 0 takes it from the
    /// density of the points around.
    pub freeze_distance: f64,
    /// How far below its three corners a point must lie to freeze it.
    pub height_buffer: f64,
}

/// Why there is no surface.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The freeze distance is below 0 or no number.
    FreezeDistance(f64),
    /// The height buffer is not above 0.
    HeightBuffer(f64),
    /// The scales of X and Y are not of one kind.
    ScalesApart(ScalesApart),
    /// More points than a triangulation takes.
    TooManyPoints {
        /// How many.
        points: u64,
    },
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FreezeDistance(v) => write!(f, "a freeze distance of {v} is not 0 or more"),
            Self::HeightBuffer(v) => write!(f, "a height buffer of {v} is not above 0"),
            Self::ScalesApart(error) => error.fmt(f),
            Self::TooManyPoints { points } => write!(
                f,
                "{points} points are too many for a triangulation, which takes {MAX_POINTS}"
            ),
            Self::Stopped => f.write_str("the surface was stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// The surface.
#[derive(Clone, Debug)]
pub struct Surface {
    plane: Plane,
    tin: Incremental,
    /// Of the vertices; those of the outer square have none.
    heights: Vec<f64>,
    refused: usize,
}

/// Square cells over a box, as lasR lays them: columns from the first whole number
/// at or before its west edge, and rows down from as many whole cells above the
/// whole number at or before its south edge as the box needs.
#[derive(Clone, Copy)]
struct Squares {
    west: f64,
    north: f64,
    size: f64,
    /// The numbers of the last column and the last row of the box.
    last: [i64; 2],
}

impl Squares {
    fn new(bbox: &BoundingBox, size: f64) -> Self {
        let (west, south) = (bbox.xmin().floor(), bbox.ymin().floor());
        let columns = ((bbox.xmax() - west) / size).ceil();
        let rows = ((bbox.ymax() - south) / size).ceil();
        Self {
            west,
            north: south + rows * size,
            size,
            last: [columns, rows].map(|n| (n as i64 - 1).max(0)),
        }
    }

    /// The column and the row of a place. One on a line between two cells is in that
    /// east or south of it, and one on the outer edge of the box in the last (D325),
    /// where the last bits of an edge decide nothing. A point farther out, of the buffer
    /// around the queries of a run, is in a cell of its own beyond: in the last, it
    /// would make that denser than it is.
    fn cell(&self, [x, y]: [f64; 2]) -> [i64; 2] {
        /// Far less than the scale of a coordinate, in cells.
        const NOTHING: f64 = 1e-6;
        let distances = [x - self.west, self.north - y].map(|d| d / self.size);
        [0, 1].map(|axis| {
            let (d, last) = (distances[axis], self.last[axis]);
            let is_in = d >= -NOTHING && d <= (last + 1) as f64 + NOTHING;
            let cell = d.floor() as i64;
            if is_in { cell.clamp(0, last) } else { cell }
        })
    }
}

/// A point as one number, which orders the points: the highest first, then by the
/// mixed number of its place.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key(u128);

impl Key {
    fn new(site: Site, z: i32) -> Self {
        let up = (!z) as u32 ^ (1 << 31);
        Self(u128::from(up) << 64 | u128::from(mix(site)))
    }

    #[inline]
    fn mixed(self) -> u64 {
        self.0 as u64
    }

    #[inline]
    fn site(self) -> Site {
        unmix(self.mixed())
    }

    #[inline]
    fn z(self) -> i32 {
        !(((self.0 >> 64) as u32 ^ (1 << 31)) as i32)
    }
}

/// SplitMix64 (Steele, Lea and Flood 2014) of a place, a permutation of the numbers
/// of 64 bits. A part of the result: it does not change.
#[inline]
fn mix([x, y]: Site) -> u64 {
    let v = u64::from(x as u32) << 32 | u64::from(y as u32);
    let v = v.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let v = (v ^ v >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let v = (v ^ v >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ v >> 31
}

/// The place of a mixed number.
#[inline]
fn unmix(v: u64) -> Site {
    // The factors are the inverses of those above modulo 2^64.
    let v = (v ^ v >> 31 ^ v >> 62).wrapping_mul(0x3196_42b2_d24d_8ec3);
    let v = (v ^ v >> 27 ^ v >> 54).wrapping_mul(0x96de_1b17_3f11_9089);
    let v = (v ^ v >> 30 ^ v >> 60).wrapping_sub(0x9e37_79b9_7f4a_7c15);
    [(v >> 32) as i32, v as i32]
}

/// After how many points the caller is asked whether to stop. Even on a slope that
/// takes a hundred seconds for a million they take a second or two.
const ASKS: usize = 1 << 12;

/// The smallest cells of the triangulation.
const CELL: f64 = 1.0;

/// The side of the squares in which the density is counted, as in lasR.
const DENSITY_CELL: f64 = 5.0;

/// The square of a freeze distance, and the side of the squares whose highest points go
/// in first. So small a distance that its square is 0 counts as 0, as in lasR.
fn first_cells(distance: f32) -> (f32, f64) {
    let square = distance * distance;
    let size = if square > 0.0 {
        f64::from((20.0 * square.sqrt()).min(10.0))
    } else {
        10.0
    };
    (square, size)
}

/// What freezes a triangle.
struct Rule {
    reach: Reach,
    /// How far above the point its corners stand.
    buffer: f64,
}

/// The longest side of a triangle that freezes.
enum Reach {
    /// The square of the longest side.
    Same(f64),
    /// That, for each cell.
    Cells(Squares, HashMap<[i64; 2], f64>),
}

impl Surface {
    /// The surface over the points of `columns`, the stored X, Y and Z of a cloud
    /// with the scales `scaling`, or over those that `mask` has. Without points it
    /// has no value anywhere.
    ///
    /// `bbox` is the box of the run. Over it lie the square cells in which the first
    /// points are sought and the density is counted: they begin at the whole numbers
    /// at or before its south-west corner, and a point on its south or east edge
    /// belongs to the last row or column (D325). `None` is the box of the points of
    /// `columns`, those that `mask` leaves out included, as in lasR. The chunks of a
    /// run must all give the box of the run, not their own: with a freeze distance of
    /// 0, cells that lie elsewhere give another surface. A point outside the box
    /// counts in the nearest cell.
    ///
    /// Both parameters are rounded to `f32`, as in lasR, which also takes a freeze
    /// distance whose square is 0 there for 0.
    ///
    /// Many points take minutes, so `stop` is asked for every some thousand of them
    /// whether to give up (EN-45).
    ///
    /// # Errors
    ///
    /// See [`Error`]; [`Error::Stopped`] when `stop` said so.
    ///
    /// # Panics
    ///
    /// When the columns, and the mask, are not of one length.
    pub fn new(
        columns: [&[i32]; 3],
        scaling: [Scaling; 3],
        mask: Option<&Mask>,
        bbox: Option<BoundingBox>,
        parameters: Parameters,
        stop: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        let [x, y, z] = columns;
        assert!(
            x.len() == y.len() && x.len() == z.len(),
            "columns of different lengths"
        );
        assert!(
            mask.is_none_or(|m| m.len() == x.len()),
            "the mask of another cloud"
        );
        let distance = parameters.freeze_distance as f32;
        let buffer = f64::from(parameters.height_buffer as f32);
        if distance.is_nan() || distance < 0.0 {
            return Err(Error::FreezeDistance(parameters.freeze_distance));
        }
        if buffer.is_nan() || buffer <= 0.0 {
            return Err(Error::HeightBuffer(parameters.height_buffer));
        }
        let plane = Plane::new(scaling[0], scaling[1]).map_err(Error::ScalesApart)?;
        let count = mask.map_or(x.len(), Mask::count);
        if count > MAX_POINTS as usize {
            return Err(Error::TooManyPoints {
                points: count as u64,
            });
        }

        // Heights that grow with the number, whatever the sign of the scale.
        let mirror = scaling[2].scale() < 0.0;
        let up = |z: i32| if mirror { !z } else { z };
        let height = |z: i32| scaling[2].coordinate(up(z));
        let key = |p: usize| Key::new(plane.site(x[p], y[p]), up(z[p]));
        let mut points: Vec<Key> = match mask {
            None => (0..x.len()).into_par_iter().map(key).collect(),
            Some(mask) => mask.iter().map(key).collect(),
        };
        points.par_sort_unstable();

        // Of all points, those that the mask leaves out too, as in lasR.
        let ends = |v: &[i32]| {
            let ends = v.par_iter().map(|&v| (v, v));
            ends.reduce_with(|a, b| (a.0.min(b.0), a.1.max(b.1)))
                .unwrap_or((0, 0))
        };
        let (x, y) = (ends(x), ends(y));
        let corners = [plane.site(x.0, y.0), plane.site(x.1, y.1)];
        let bounds = [0, 1].map(|k| {
            [0, 1].map(|axis| {
                let (a, b) = (corners[0][axis], corners[1][axis]);
                if k == 0 { a.min(b) } else { a.max(b) }
            })
        });
        let bbox = bbox.unwrap_or_else(|| {
            let [low, high] = bounds.map(|site| plane.coordinates(site));
            BoundingBox::new(low[0], low[1], high[0], high[1]).expect("ends in order")
        });

        let (square, size) = first_cells(distance);
        let mut surface = Self {
            plane,
            tin: Incremental::new(plane, bounds, CELL, count),
            heights: {
                // A list that doubles would hold up to three times as much.
                let mut heights = Vec::with_capacity(count + OUTER as usize);
                heights.resize(OUTER as usize, f64::NAN);
                heights
            },
            refused: 0,
        };
        let coarse = Squares::new(&bbox, size);
        let mut seen = HashSet::new();
        let mut first = |p: &Key| seen.insert(coarse.cell(plane.coordinates(p.site())));
        // Less than 2^30 points.
        let mut first: Vec<u32> = (0..points.len() as u32)
            .filter(|&k| first(&points[k as usize]))
            .collect();
        drop(seen);
        first.par_sort_unstable_by_key(|&k| points[k as usize].mixed());
        let ask = |done: usize| match done.is_multiple_of(ASKS) && stop() {
            true => Err(Error::Stopped),
            false => Ok(()),
        };
        for (done, &k) in first.iter().enumerate() {
            ask(done)?;
            let point = points[k as usize];
            // None is frozen yet, so that any order gives the same triangles. A
            // point at the end of the numbers is counted below.
            if let Insertion::New(_) = surface.tin.insert(point.site()) {
                surface.heights.push(height(point.z()));
            }
        }
        drop(first);
        let reach = if square > 0.0 {
            Reach::Same(f64::from(square))
        } else {
            Reach::adaptive(&plane, &bbox, &points)
        };
        let rule = Rule { reach, buffer };
        for (done, point) in points.iter().enumerate() {
            ask(done)?;
            surface.take(point.site(), height(point.z()), &rule);
        }
        Ok(surface)
    }

    /// Whether a point freezes the triangle that holds it.
    fn freezes(&self, triangle: Triangle, site: Site, height: f64, rule: &Rule) -> bool {
        let corners = self.tin.corners(triangle);
        // NaN, which is above nothing, for a corner of the outer square.
        let above = |v: u32| self.heights[v as usize] - height >= rule.buffer;
        if !corners.into_iter().all(above) {
            return false;
        }
        let [a, b, c] = corners.map(|v| self.tin.site(v));
        let longest = [(a, b), (b, c), (c, a)]
            .map(|(p, q)| self.plane.distance2(p, q))
            .into_iter()
            .fold(0.0, f64::max);
        longest <= rule.reach.at(&self.plane, site)
    }

    /// Lets a point into the triangle that holds it, or freezes that.
    fn take(&mut self, site: Site, height: f64, rule: &Rule) {
        let Some(triangle) = self.tin.locate(site) else {
            self.refused += 1;
            return;
        };
        if self.tin.is_frozen(triangle) {
            return;
        }
        if self.freezes(triangle, site, height, rule) {
            self.tin.freeze(triangle);
        } else if let Insertion::New(_) = self.tin.insert_in(triangle, site) {
            self.heights.push(height);
        }
    }

    /// The height of the surface at a place, `None` outside the triangles of the
    /// points and on their outline, and for coordinates that are not finite.
    pub fn at(&self, x: f64, y: f64) -> Option<f64> {
        self.at_after(x, y, &mut None)
    }

    /// The same after another place, `last`, and its triangle: this one then takes its
    /// place there.
    fn at_after(&self, x: f64, y: f64, last: &mut Option<(Place, Triangle)>) -> Option<f64> {
        let place = self.plane.place(x, y)?;
        let triangle = self.tin.locate_after(place, *last)?;
        *last = Some((place, triangle));
        if self.tin.is_outer(triangle) {
            return None;
        }
        let corners = self.tin.corners(triangle);
        Some(interpolate(
            corners.map(|v| self.tin.site(v)),
            corners.map(|v| self.heights[v as usize]),
            place,
        ))
    }

    /// Fills the cells of these rows and columns of a grid, row by row from the north,
    /// with the heights at their centres, [`NODATA`] where there is none. A centre is
    /// rounded to 0.0001, as in lasR.
    ///
    /// # Panics
    ///
    /// When there are not as many cells as in these rows and columns.
    pub fn fill(&self, grid: &Grid, rows: Range<u32>, cols: Range<u32>, cells: &mut [f32]) {
        let count = rows.len() as u64 * cols.len() as u64;
        assert_eq!(
            cells.len() as u64,
            count,
            "the cells of the rows and columns"
        );
        let round = |v: f64| (v / 0.0001).round() * 0.0001;
        cells
            .par_chunks_mut(cols.len().max(1))
            .zip(rows)
            .for_each(|(cells, row)| {
                let mut last = None;
                for (cell, col) in cells.iter_mut().zip(cols.clone()) {
                    let [x, y] = grid.centre(Cell { row, col }).map(round);
                    let height = self.at_after(x, y, &mut last);
                    *cell = height.map_or(NODATA, |z| z as f32);
                }
            });
    }

    /// How many points were left out because X or Y is stored as the least or the
    /// greatest number there is.
    pub fn refused(&self) -> usize {
        self.refused
    }

    /// The most bytes that [`Surface::new`] holds at once for so many points within a
    /// box with these sides, beyond the columns. So much is taken where every point
    /// becomes a vertex, as on a flat ground; how many do is not known before.
    pub fn memory(points: u64, sides: [f64; 2], parameters: &Parameters) -> u64 {
        // The squares that have a point, at most one for each, in a table that doubles
        // when it is seven eighths full. Saturates.
        let (square, size) = first_cells(parameters.freeze_distance as f32);
        let size = if square > 0.0 { size } else { DENSITY_CELL };
        let [columns, rows] = sides.map(|side| (side / size).max(0.0).ceil() + 1.0);
        let squares = points.min((columns * rows) as u64);
        let vertices = points.min(MAX_POINTS.into());
        // The keys and the heights.
        points
            .saturating_mul(16 + 8)
            .saturating_add(squares.saturating_mul(88))
            .saturating_add(Incremental::memory_within(vertices, sides, CELL))
            .saturating_add(4096)
    }
}

impl Reach {
    /// lasR's rule for a freeze distance of 0: 1.96 times the spacing of the
    /// points in a cell of 5 by 5, and 1.42; a spacing of 10 for a single point.
    fn adaptive(plane: &Plane, bbox: &BoundingBox, points: &[Key]) -> Self {
        let squares = Squares::new(bbox, DENSITY_CELL);
        let mut counts: HashMap<[i64; 2], f64> = HashMap::new();
        for point in points {
            *counts
                .entry(squares.cell(plane.coordinates(point.site())))
                .or_default() += 1.0;
        }
        for value in counts.values_mut() {
            let density = *value * 0.04;
            let spacing = if density < 0.05 {
                10.0
            } else {
                1.0 / density.sqrt()
            };
            let side = 1.96 * spacing + 1.42;
            *value = side * side;
        }
        Self::Cells(squares, counts)
    }

    fn at(&self, plane: &Plane, site: Site) -> f64 {
        match self {
            Self::Same(square) => *square,
            // Every point was counted.
            Self::Cells(squares, all) => all
                .get(&squares.cell(plane.coordinates(site)))
                .copied()
                .unwrap_or(0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CENTIMETRES: f64 = 0.01;

    fn scales() -> [Scaling; 3] {
        [Scaling::new(CENTIMETRES, 0.0).unwrap(); 3]
    }

    fn parameters(freeze_distance: f64, height_buffer: f64) -> Parameters {
        Parameters {
            freeze_distance,
            height_buffer,
        }
    }

    fn bbox(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> Option<BoundingBox> {
        Some(BoundingBox::new(xmin, ymin, xmax, ymax).unwrap())
    }

    fn columns(points: &[[i32; 3]]) -> [Vec<i32>; 3] {
        [0, 1, 2].map(|k| points.iter().map(|p| p[k]).collect())
    }

    fn surface(points: &[[i32; 3]], parameters: Parameters) -> Surface {
        let [x, y, z] = &columns(points);
        Surface::new([x, y, z], scales(), None, None, parameters, &|| false).unwrap()
    }

    fn fill(surface: &Surface, grid: &Grid, cells: &mut [f32]) {
        surface.fill(grid, 0..grid.nrows(), 0..grid.ncols(), cells);
    }

    /// Whole numbers below a bound, the same in every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: i32) -> i32 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) % n as u64) as i32
        }

        /// Points of few heights on few places, so that many tie.
        fn cloud(&mut self, count: usize, side: i32, step: i32, heights: i32) -> Vec<[i32; 3]> {
            (0..count)
                .map(|_| {
                    let mut place = || self.below(side / step) * step;
                    [place(), place(), self.below(heights) * 10]
                })
                .collect()
        }

        fn shuffle(&mut self, points: &mut [[i32; 3]]) {
            for k in (1..points.len()).rev() {
                points.swap(k, self.below(k as i32 + 1) as usize);
            }
        }
    }

    /// The heights at places all over a square, those of the points among them.
    fn values(surface: &Surface, side: f64) -> Vec<Option<u64>> {
        let at = |k: i32| f64::from(k) / 40.0 * side;
        (0..=1680)
            .map(|k| surface.at(at(k % 41), at(k / 41)).map(f64::to_bits))
            .collect()
    }

    /// The rules once more, step by step, on lists alone, over the box of the points.
    fn plain(points: &[[i32; 3]], parameters: Parameters) -> Surface {
        let end = |k: usize, high: bool| {
            let values = points.iter().map(|p| p[k]);
            let end = if high { values.max() } else { values.min() };
            f64::from(end.unwrap()) * CENTIMETRES
        };
        let ends = [false, true].map(|high| [0, 1].map(|k| end(k, high)));
        plain_over(points, ends, parameters)
    }

    /// The same over a box from its south-west corner to its north-east one.
    fn plain_over(
        points: &[[i32; 3]],
        [low, high]: [[f64; 2]; 2],
        parameters: Parameters,
    ) -> Surface {
        let mut order = points.to_vec();
        order.sort_by_key(|&[x, y, z]| (-z, mix([x, y]), x, y));
        let floor = |v: i32| f64::from(v) * CENTIMETRES;
        let low = low.map(f64::floor);
        let cell = |p: &[i32; 3], size: f64| {
            let count = [0, 1].map(|k| ((high[k] - low[k]) / size).ceil());
            let north = low[1] + count[1] * size;
            let mut cell = [
                ((floor(p[0]) - low[0]) / size).floor(),
                ((north - floor(p[1])) / size).floor(),
            ];
            if floor(p[0]) == low[0] + count[0] * size {
                cell[0] = count[0] - 1.0;
            }
            if floor(p[1]) == low[1] {
                cell[1] = count[1] - 1.0;
            }
            cell.map(|v| v as i64)
        };
        let fixed = parameters.freeze_distance;
        let size = if fixed > 0.0 {
            (20.0 * fixed).min(10.0)
        } else {
            10.0
        };
        let step = scales();
        let plane = Plane::new(step[0], step[1]).unwrap();
        let mut result = Surface {
            plane,
            tin: Incremental::new(plane, [[0, 0], [1, 1]], 1.0, points.len()),
            heights: vec![f64::NAN; 4],
            refused: 0,
        };
        let mut taken = Vec::new();
        for p in &order {
            if !taken.contains(&cell(p, size)) {
                taken.push(cell(p, size));
                if let Insertion::New(_) = result.tin.insert([p[0], p[1]]) {
                    result.heights.push(floor(p[2]));
                }
            }
        }
        for p in &order {
            let triangle = result.tin.locate([p[0], p[1]]).unwrap();
            if result.tin.is_frozen(triangle) {
                continue;
            }
            let longest = if fixed > 0.0 {
                fixed
            } else {
                let beside = order
                    .iter()
                    .filter(|q| cell(q, 5.0) == cell(p, 5.0))
                    .count();
                let spacing = if beside == 1 {
                    10.0
                } else {
                    (25.0 / beside as f64).sqrt()
                };
                1.96 * spacing + 1.42
            };
            if !result.tin.is_outer(triangle) {
                let corners = result.tin.corners(triangle);
                let sites = corners.map(|v| result.tin.site(v));
                let short = [(0, 1), (1, 2), (2, 0)].iter().all(|&(a, b)| {
                    let [dx, dy] = [0, 1].map(|k| floor(sites[a][k]) - floor(sites[b][k]));
                    dx.hypot(dy) <= longest
                });
                let low = corners.map(|v| result.heights[v as usize]);
                let low = low.into_iter().fold(f64::INFINITY, f64::min);
                if short && low - floor(p[2]) >= parameters.height_buffer {
                    result.tin.freeze(triangle);
                    continue;
                }
            }
            if let Insertion::New(_) = result.tin.insert([p[0], p[1]]) {
                result.heights.push(floor(p[2]));
            }
        }
        result
    }

    #[test]
    fn the_surface_is_that_of_the_rules_step_by_step() {
        let mut random = Random(5);
        for (distance, buffer) in [(1.3, 0.55), (0.37, 0.25), (3.0, 1.05), (0.0, 0.55)] {
            for (count, step) in [(500, 1), (500, 50), (60, 7)] {
                let points = random.cloud(count, 1500, step, 100);
                let parameters = parameters(distance, buffer);
                let (built, plain) = (surface(&points, parameters), plain(&points, parameters));
                assert_eq!(built.heights.len(), plain.heights.len());
                assert_eq!(values(&built, 15.0), values(&plain, 15.0));
            }
        }
    }

    /// Points on all four sides of a box of whole cells of 5 and of 10, few enough
    /// that the density decides.
    #[test]
    fn points_on_the_outer_edges_are_in_the_last_cells() {
        let mut random = Random(14);
        let mut others = 0;
        for distance in [0.0, 1.0, 3.0] {
            for _ in 0..20 {
                let mut points = random.cloud(150, 2001, 1, 100);
                for k in 0..40 {
                    let (along, z) = (random.below(2001), random.below(100) * 10);
                    let edge = k / 2 % 2 * 2000;
                    let place = if k % 2 == 0 {
                        [along, edge]
                    } else {
                        [edge, along]
                    };
                    points.push([place[0], place[1], z]);
                }
                let parameters = parameters(distance, 0.55);
                let (built, plain) = (surface(&points, parameters), plain(&points, parameters));
                assert_eq!(built.heights.len(), plain.heights.len());
                assert_eq!(values(&built, 20.0), values(&plain, 20.0));
                // With a box that ends a little farther east and south the points on
                // these edges have cells of their own.
                let [x, y, z] = &columns(&points);
                let wide = bbox(0.0, -5.0, 20.1, 20.0);
                let apart = Surface::new([x, y, z], scales(), None, wide, parameters, &|| false);
                others += i32::from(values(&apart.unwrap(), 20.0) != values(&built, 20.0));
            }
        }
        assert!(others > 10, "{others}");
    }

    /// Points of a buffer around the box, and some on its edges, as a query has them.
    #[test]
    fn points_around_the_box_are_in_cells_beyond() {
        let mut random = Random(23);
        let (low, high) = ([10.0, 10.0], [30.0, 30.0]);
        let over = bbox(10.0, 10.0, 30.0, 30.0);
        for distance in [0.0, 1.0, 3.0] {
            for _ in 0..20 {
                let mut points = random.cloud(400, 4001, 1, 100);
                for k in 0..40 {
                    let (along, z) = (random.below(4001), random.below(100) * 10);
                    let edge = 1000 + k / 2 % 2 * 2000;
                    let place = if k % 2 == 0 {
                        [along, edge]
                    } else {
                        [edge, along]
                    };
                    points.push([place[0], place[1], z]);
                }
                let parameters = parameters(distance, 0.55);
                let [x, y, z] = &columns(&points);
                let built = Surface::new([x, y, z], scales(), None, over, parameters, &|| false);
                let built = built.unwrap();
                let plain = plain_over(&points, [low, high], parameters);
                assert_eq!(built.heights.len(), plain.heights.len());
                assert_eq!(values(&built, 40.0), values(&plain, 40.0));
            }
        }
    }

    #[test]
    fn cells_lie_over_the_box_as_those_of_lasr() {
        let of = |b: Option<BoundingBox>, size, at| Squares::new(&b.unwrap(), size).cell(at);
        let whole = bbox(0.5, 0.25, 20.0, 10.0);
        // From 0 and 0, with four columns and two rows.
        for (at, cell) in [
            ([0.5, 10.0], [0, 0]),
            ([5.0, 5.0], [1, 1]),
            ([4.99, 5.01], [0, 0]),
            ([19.99, 0.25], [3, 1]),
            ([20.0, 0.25], [3, 1]),
            ([20.0, 0.0], [3, 1]),
            ([-1e-16, 10.0], [0, 0]),
            // Beyond the box, where the points of a buffer lie.
            ([20.01, 5.0], [4, 1]),
            ([10.0, -0.01], [2, 2]),
            ([-0.01, 10.01], [-1, -1]),
            ([-7.0, 21.0], [-2, -3]),
        ] {
            assert_eq!(of(whole, 5.0, at), cell, "{at:?}");
        }
        // An edge that is no line between cells changes nothing.
        assert_eq!(of(bbox(0.0, 0.0, 20.01, 10.0), 5.0, [20.0, 0.0]), [4, 1]);
        // The last bits, and a box without an area.
        assert_eq!(of(whole, 5.0, [20.000_000_000_000_004, -1e-16]), [3, 1]);
        assert_eq!(of(bbox(3.0, 4.0, 3.0, 4.0), 5.0, [3.0, 4.0]), [0, 0]);
    }

    /// Frozen triangles, and then many points of one height around them.
    #[test]
    fn many_points_of_one_height_give_the_surface_of_the_rules() {
        let mut random = Random(12);
        let mut most = 0;
        for step in [1, 20] {
            // A canopy, two heights below it of which the first freezes triangles,
            // and one farther down.
            let mut points = random.cloud(200, 1500, step, 1);
            points.iter_mut().for_each(|p| p[2] = 1000);
            for z in [500, 490, 100] {
                let level = random.cloud(1700, 1500, step, 1);
                points.extend(level.iter().map(|p| [p[0], p[1], z]));
            }
            let parameters = parameters(1.3, 0.5);
            let (built, plain) = (surface(&points, parameters), plain(&points, parameters));
            assert_eq!(built.heights.len(), plain.heights.len());
            assert_eq!(values(&built, 15.0), values(&plain, 15.0));
            let of = |z: f64| built.heights.iter().filter(|&&h| h == z).count();
            assert!(of(5.0) > 100 && of(4.9) > 100, "{} {}", of(5.0), of(4.9));
            most = most.max(
                built
                    .tin
                    .triangles()
                    .filter(|&t| built.tin.is_frozen(t))
                    .count(),
            );
        }
        assert!(most > 20, "{most} frozen");
    }

    /// The mix is a part of the result: these numbers stay as they are. The first is
    /// the first of SplitMix64 from the seed 0, and all are worked out apart.
    #[test]
    fn the_mixed_number_of_a_place_does_not_change() {
        for (site, number) in [
            ([0, 0], 0xe220_a839_7b1d_cdaf),
            ([0, 1], 0x910a_2dec_8902_5cc1),
            ([1, 0], 0xc42c_5a1a_a382_0138),
            ([-1, -1], 0xe4d9_7177_1b65_2c20),
            ([48126000, -1234567], 0x63c1_12aa_f675_08f1),
            ([-2147483648, 2147483647], 0x1939_1b55_6c95_9740),
        ] {
            assert_eq!(mix(site), number, "{site:?}");
        }
        let mut random = Random(2);
        let ends = [i32::MIN, -1, 0, 1, i32::MAX];
        let mut sites: Vec<Site> = ends.iter().flat_map(|&x| ends.map(|y| [x, y])).collect();
        sites.extend((0..1000).map(|_| [random.below(i32::MAX), -random.below(i32::MAX)]));
        for site in sites {
            for z in ends {
                let key = Key::new(site, z);
                assert_eq!((key.site(), key.z()), (site, z));
                assert!(z == i32::MAX || Key::new([7, 7], z + 1) < key);
            }
        }
    }

    /// Two points of one height between three high ones, of which the first of the
    /// two leaves no triangle whole for the other.
    #[test]
    fn of_equal_heights_the_least_mixed_number_goes_in_first() {
        let mut firsts = [0; 2];
        for at in 0..40 {
            let (a, b) = ([10 + at, 20], [20, 12 + at]);
            let points = [
                [0, 0, 1000],
                [0, 100, 1000],
                [100, 0, 1000],
                [a[0], a[1], 900],
                [b[0], b[1], 900],
            ];
            // The sides are too long to freeze.
            let made = surface(&points, parameters(1.4, 0.5));
            let first = if mix(a) < mix(b) { a } else { b };
            firsts[usize::from(first == b)] += 1;
            assert_eq!(made.tin.site(OUTER + 3), first);
        }
        assert!(firsts.iter().all(|&n| n > 5), "{firsts:?}");
    }

    /// A grid, `step` hundredths apart: flat, or with a `slope` that makes each point
    /// higher than the one before. Gives the time that it took.
    fn flat(side: i32, step: i32, slope: i32) -> std::time::Duration {
        let points: Vec<_> = (0..side * side)
            .map(|k| [k / side * step, k % side * step, 70 + k * slope])
            .collect();
        let start = std::time::Instant::now();
        let made = surface(&points, parameters(1.0, 0.5));
        let time = start.elapsed();
        assert_eq!(made.heights.len(), points.len() + 4);
        let middle = f64::from(side * step) * 0.004_321;
        let at = made.at(middle, middle).unwrap();
        let height = 0.7 + middle / f64::from(step) * f64::from((side + 1) * slope);
        // A place is known to 1/65536 of a step.
        let near = 1e-9 + 0.01 * f64::from((side + 1) * slope) / 65536.0;
        assert!((at - height).abs() < near, "{at}, not {height}");
        time
    }

    #[test]
    fn flat_ground_ends() {
        for step in [1, 100, 1000] {
            flat(80, step, 0);
            flat(80, step, 1);
        }
    }

    /// Flat, and a slope, which its heights sort by place.
    #[test]
    #[ignore = "is about time, and takes a minute, or many without optimization"]
    fn a_million_points_of_flat_ground_end() {
        let flat = |step, slope| {
            let time = flat(1000, step, slope);
            assert!(time.as_secs() < 60, "{step} apart, {slope}: {time:?}");
        };
        for step in [1, 10, 100, 1000] {
            flat(step, 0);
            // A slope within one cell of the first pass goes in side by side, by its
            // heights, and does not end in time.
            if step > 1 {
                flat(step, 1);
            }
        }
    }

    #[test]
    fn neither_the_order_of_the_points_nor_the_threads_change_it() {
        let mut random = Random(1);
        for distance in [0.0, 1.0, 4.0] {
            let mut points = random.cloud(800, 2000, 50, 40);
            let first = values(&surface(&points, parameters(distance, 0.5)), 20.0);
            assert!(first.iter().flatten().count() > 1000);
            for threads in [1, 2, 7] {
                random.shuffle(&mut points);
                let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
                let other = pool
                    .build()
                    .unwrap()
                    .install(|| values(&surface(&points, parameters(distance, 0.5)), 20.0));
                assert!(other == first, "{threads} threads, distance {distance}");
            }
        }
    }

    #[test]
    fn a_pulse_through_the_canopy_leaves_no_pit() {
        let mut points = vec![
            [0, 0, 1000],
            [100, 0, 1010],
            [0, 100, 1020],
            [100, 100, 1030],
        ];
        points.push([30, 30, 200]);
        // The sides are 1, 1 and 1.41 long, and the lowest corner stands at 10.
        let at = |distance, buffer| surface(&points, parameters(distance, buffer)).at(0.3, 0.3);
        let whole = at(1.5, 0.5).unwrap();
        assert!((10.0..10.3).contains(&whole), "{whole}");
        assert_eq!(at(1.4, 0.5), Some(2.0));
        assert_eq!(at(1.5, 8.0), Some(whole));
        assert_eq!(at(1.5, 8.25), Some(2.0));
        // A point beside it in the frozen triangle is out too, however high.
        points.push([20, 20, 990]);
        assert_eq!(
            surface(&points, parameters(1.5, 0.5)).at(0.2, 0.2),
            Some(9.9)
        );
        points[5][2] = 100;
        assert!(surface(&points, parameters(1.5, 0.5)).at(0.2, 0.2) > Some(10.0));
    }

    /// A low point just north-east of where the lines at `line` cross, among three
    /// high ones, one in each of the other quarters: it is in the surface only when
    /// it goes in first, as the highest of a cell that begins at these lines.
    #[test]
    fn the_highest_point_of_each_cell_goes_in_first() {
        let is_in = |distance, line: i32| {
            let points = [
                [line - 10, line - 10, 1000],
                [line - 10, line + 20, 1001],
                [line + 20, line - 10, 1002],
                [line + 1, line + 1, 100],
            ];
            let [x, y, z] = &columns(&points);
            let run = bbox(0.7, 0.2, 60.0, 60.0);
            let made = Surface::new(
                [x, y, z],
                scales(),
                None,
                run,
                parameters(distance, 0.5),
                &|| false,
            );
            let at = f64::from(line + 1) * CENTIMETRES;
            made.unwrap().at(at, at).unwrap() < 5.0
        };
        // Cells of 20 times the distance, and of 10 at most.
        assert!(is_in(0.45, 900) && is_in(0.45, 1800));
        assert!(!is_in(0.45, 450) && !is_in(0.45, 1000));
        for distance in [0.5, 1.0, 3.0, 0.0, 1e-30] {
            assert!(is_in(distance, 1000) && !is_in(distance, 500));
            assert!(is_in(distance, 3000) && !is_in(distance, 1500));
        }
    }

    #[test]
    fn the_freeze_distance_follows_the_density_around_the_point() {
        // Sides of 11.3, 12.6 and 12.6 around a point of 5 at (11, 11).
        let corners = [[1600, 1600, 2000], [400, 1200, 2000], [1200, 400, 2000]];
        let height = |low: usize, distance| {
            let mut points = corners.to_vec();
            points.extend((0..low).map(|k| [1100, 1100, 500 - k as i32]));
            let [x, y, z] = &columns(&points);
            let parameters = parameters(distance, 0.5);
            let run = bbox(0.0, 0.0, 20.0, 20.0);
            let made = Surface::new([x, y, z], scales(), None, run, parameters, &|| false);
            made.unwrap().at(11.0, 11.0).unwrap()
        };
        // Alone among 25: 21.02. Two: 1.96 * 3.54 + 1.42 = 8.35.
        assert_eq!(height(1, 0.0), 20.0);
        assert_eq!(height(2, 0.0), 5.0);
        // So small that its square is 0 in `f32`.
        assert_eq!(height(1, 1e-30), 20.0);
        assert_eq!(height(1, 1e-3), 5.0);
    }

    #[test]
    fn cells_have_the_height_at_their_centres() {
        let points = Random(8).cloud(300, 1000, 1, 500);
        let made = surface(&points, parameters(0.5, 0.5));
        let bbox = lasrust_core::BoundingBox::new(-1.0, 0.0, 10.0, 7.0).unwrap();
        let grid = Grid::aligned(&bbox, 0.25).unwrap();
        let mut cells = vec![0.0; grid.ncells() as usize];
        fill(&made, &grid, &mut cells);
        for (k, &cell) in cells.iter().enumerate() {
            let (row, column) = (k / grid.ncols() as usize, k % grid.ncols() as usize);
            let x = grid.xmin() + 0.125 + 0.25 * column as f64;
            let y = grid.ymax() - 0.125 - 0.25 * row as f64;
            match made.at(x, y) {
                Some(z) => assert!((z as f32 - cell).abs() < 1e-4, "{x} {y}: {cell}, not {z}"),
                None => assert_eq!(cell, NODATA),
            }
        }
    }

    /// Centres between two steps of 0.0001, on a slope of 45 degrees.
    #[test]
    fn a_centre_is_rounded_to_a_ten_thousandth() {
        let points = [[0, 0, 0], [100, 0, 100], [0, 100, 0], [100, 100, 100]];
        let made = surface(&points, parameters(0.5, 0.5));
        let res = 0.00027;
        let grid = Grid::aligned(&bbox(0.0, 0.0, 0.01, 0.01).unwrap(), res).unwrap();
        let columns = grid.ncols() as usize;
        let mut cells = vec![0.0; grid.ncells() as usize];
        fill(&made, &grid, &mut cells);
        let mut up = 0;
        for (column, &cell) in cells[5 * columns..][..columns].iter().enumerate().skip(1) {
            let steps = (grid.xmin() + (column as f64 + 0.5) * res) / 0.0001;
            // As near to whole steps as a place in the triangulation is known.
            let off = f64::from(cell) / 0.0001 - steps.round();
            assert!(off.abs() < 0.01, "{steps}: {cell}");
            up += i32::from(steps.round() > steps + 0.1);
        }
        assert!(up > 10, "{up}");
    }

    /// What the surface adds to its triangulation: a key of 16 bytes and a height of 8 for
    /// each point, and 88 for each square that can have one.
    #[test]
    fn the_memory_counts_what_the_surface_adds() {
        assert_eq!(size_of::<Key>(), 16);
        let sides = [1000.0, 500.0];
        for points in [0, 1, 1000, 1 << 29] {
            let of_triangles = Incremental::memory_within(points, sides, 1.0);
            for (distance, squares) in [(0.0, 201 * 101), (1e-30, 201 * 101), (3.0, 101 * 51)] {
                let said = Surface::memory(points, sides, &parameters(distance, 0.5));
                let of_squares = 88 * points.min(squares);
                assert_eq!(said, of_triangles + 24 * points + of_squares + 4096);
            }
        }
        // No more triangles than there can be, but all of the keys.
        let most = u64::from(MAX_POINTS);
        let said = |points| Surface::memory(points, sides, &parameters(0.0, 0.5));
        assert_eq!(said(most + 5) - said(most), 5 * 24);
        assert_eq!(said(u64::MAX), u64::MAX);
        // Far apart and close together.
        let each = |sides| Surface::memory(1_000_000, sides, &parameters(0.0, 0.5)) / 1_000_000;
        assert_eq!([each([1e6, 1e6]), each([100.0, 100.0])], [272, 120]);
    }

    #[test]
    fn some_rows_and_columns_are_those_of_the_whole_grid() {
        let made = surface(&Random(8).cloud(300, 1000, 1, 500), parameters(0.5, 0.5));
        let grid = Grid::aligned(&bbox(-1.0, 0.0, 10.0, 7.0).unwrap(), 0.25).unwrap();
        let mut whole = vec![0.0; grid.ncells() as usize];
        fill(&made, &grid, &mut whole);
        for (rows, cols) in [(3..17, 5..32), (0..1, 0..1), (4..4, 0..9), (4..9, 7..7)] {
            let mut cells = vec![0.0; rows.len() * cols.len()];
            made.fill(&grid, rows.clone(), cols.clone(), &mut cells);
            let all = rows.flat_map(|row| cols.clone().map(move |col| Cell { row, col }));
            let of_whole = all.map(|cell| whole[grid.index(cell) as usize]);
            assert!(of_whole.eq(cells));
        }
    }

    /// Told to stop at any of the times at which it asks, it ends with that error.
    #[test]
    fn it_can_be_stopped_wherever_it_asks() {
        let points = Random(11).cloud(20_000, 10_000, 1, 3000);
        let [x, y, z] = &columns(&points);
        let run = |last: usize| {
            let asked = std::cell::Cell::new(0);
            let stop = || asked.replace(asked.get() + 1) >= last;
            let given = parameters(0.5, 0.5);
            let made = Surface::new([x, y, z], scales(), None, None, given, &stop);
            (made.err(), asked.get())
        };
        let (error, asks) = run(usize::MAX);
        // Twice through the points, the first time through some of them.
        assert!(error.is_none() && asks > 5, "{error:?}, {asks}");
        for last in 0..asks {
            assert_eq!(run(last), (Some(Error::Stopped), last + 1));
        }
    }

    /// Through how many triangles the walks go for each of `cells` by `cells` over a square
    /// of this side, in hundredths, and that the heights are those of places looked up alone.
    fn steps_of_cells(points: &[[i32; 3]], side: i32, cells: u32) -> f64 {
        use crate::delaunay::incremental::STEPS;
        let made = surface(points, parameters(0.5, 0.5));
        let end = f64::from(side) * CENTIMETRES;
        let bbox = BoundingBox::new(0.0, 0.0, end, end).unwrap();
        let grid = Grid::aligned(&bbox, end / f64::from(cells)).unwrap();
        let mut heights = vec![0.0; (grid.nrows() * grid.ncols()) as usize];
        // On one thread, whose steps are counted.
        let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
        let steps = pool.unwrap().install(|| {
            let before = STEPS.get();
            fill(&made, &grid, &mut heights);
            STEPS.get() - before
        });
        let round = |v: f64| (v / 0.0001).round() * 0.0001;
        let alone = (0..grid.nrows()).flat_map(|row| (0..grid.ncols()).map(move |col| (row, col)));
        for ((row, col), &height) in alone.zip(&heights) {
            let [x, y] = grid.centre(Cell { row, col }).map(round);
            assert_eq!(made.at(x, y).map_or(NODATA, |z| z as f32), height);
        }
        steps as f64 / heights.len() as f64
    }

    /// The work for each cell is the same for sixteen times as many points, across the
    /// gaps between them too.
    #[test]
    fn walks_do_not_get_longer_with_more_points() {
        let sizes = if cfg!(miri) { [100, 200] } else { [500, 8000] };
        for (k, count) in sizes.into_iter().enumerate() {
            let side = 1000 << (2 * k);
            // Four squares, as far apart as six of their sides.
            let mut points = Random(41).cloud(count, 2 * side, 1, 300);
            for p in points.iter_mut().flat_map(|p| &mut p[..2]) {
                *p += if *p < side { 0 } else { 6 * side };
            }
            let steps = steps_of_cells(&points, 8 * side, 80);
            assert!(steps < 4.0, "{count}: {steps} steps for each cell");
        }
    }

    /// From one large cell to the next is farther than from a point of the index: a walk
    /// that always goes on from the last cell takes some 15 steps here.
    #[test]
    #[cfg_attr(miri, ignore = "of few points both ways are as short")]
    fn walks_start_from_what_is_nearest() {
        const COUNT: usize = 32_000;
        let side = (10.0 * (COUNT as f64).sqrt()) as i32;
        let steps = steps_of_cells(&Random(41).cloud(COUNT, side, 1, 300), side, 8);
        assert!(steps < 6.0, "{steps} steps for each cell");
    }

    #[test]
    fn of_points_at_one_place_the_highest_counts() {
        let points = [
            [0, 0, 5],
            [0, 0, 700],
            [900, 0, 1],
            [0, 900, 1],
            [-900, -900, 1],
            [0, 0, 300],
        ];
        let made = surface(&points, parameters(0.5, 0.5));
        assert_eq!(made.at(0.0, 0.0), Some(7.0));
        // A corner of the outline and a place on a side of it.
        assert_eq!([made.at(9.0, 0.0), made.at(4.5, 4.5)], [None; 2]);
    }

    #[test]
    fn a_chunk_that_knows_the_box_of_the_run_gives_its_surface() {
        let mut random = Random(9);
        let mut points = random.cloud(6000, 6000, 1, 3000);
        // The edges of the chunk are a line of cells and one between two.
        for edge in [0, 1730, 5000, 6000] {
            points.extend((0..60).map(|k| [edge, k * 100 + 50, 1000 + k]));
            points.extend((0..60).map(|k| [k * 100 + 50, edge, 1100 + k]));
        }
        let part: Vec<_> = points
            .iter()
            .copied()
            .filter(|p| (1730..=5000).contains(&p[0]) && p[1] <= 5000)
            .collect();
        let whole = surface(&points, parameters(0.0, 0.5));
        let [x, y, z] = &columns(&part);
        let of = |run| {
            let part = Surface::new(
                [x, y, z],
                scales(),
                None,
                run,
                parameters(0.0, 0.5),
                &|| false,
            );
            let part = part.unwrap();
            let places =
                (0..900).map(|k| (28.0 + f64::from(k % 30) / 3.0, f64::from(k / 30) * 1.3));
            places
                .filter(|&(x, y)| part.at(x, y) != whole.at(x, y))
                .count()
        };
        assert_eq!(of(bbox(0.0, 0.0, 60.0, 60.0)), 0);
        assert!(of(None) > 50);
    }

    /// Without a box, the cells lie over all points, as in lasR.
    #[test]
    fn a_point_that_the_mask_leaves_out_counts_for_the_box() {
        let mut points = Random(13).cloud(300, 2000, 1, 500);
        points
            .iter_mut()
            .for_each(|p| (p[0], p[1]) = (p[0] + 700, p[1] + 700));
        points.push([310, 420, 0]);
        let mask = Mask::from_fn(points.len(), |p| p < 300);
        let [x, y, z] = &columns(&points);
        let of = |run| {
            let made = Surface::new(
                [x, y, z],
                scales(),
                Some(&mask),
                run,
                parameters(0.0, 0.5),
                &|| false,
            );
            values(&made.unwrap(), 27.0)
        };
        let end = |v: &[i32]| f64::from(*v.iter().max().unwrap()) * CENTIMETRES;
        let of_all = of(bbox(3.1, 4.2, end(x), end(y)));
        assert!(of(None) == of_all);
        assert!(of_all != of(bbox(7.0, 7.0, end(x), end(y))));
    }

    #[test]
    fn a_mask_leaves_points_out() {
        let mut random = Random(3);
        let points = random.cloud(400, 1000, 1, 500);
        let kept: Vec<_> = points.iter().copied().filter(|p| p[2] % 30 == 0).collect();
        let mask = Mask::from_fn(points.len(), |p| points[p][2] % 30 == 0);
        let [x, y, z] = &columns(&points);
        let run = bbox(0.0, 0.0, 10.0, 10.0);
        let masked = Surface::new(
            [x, y, z],
            scales(),
            Some(&mask),
            run,
            parameters(1.0, 0.5),
            &|| false,
        );
        let [x, y, z] = &columns(&kept);
        let alone = Surface::new(
            [x, y, z],
            scales(),
            None,
            run,
            parameters(1.0, 0.5),
            &|| false,
        );
        assert_eq!(
            values(&masked.unwrap(), 10.0),
            values(&alone.unwrap(), 10.0)
        );
    }

    /// lasR sorts by `f32` and compares in `f64`, and stops here (V340).
    #[test]
    fn heights_that_f32_cannot_tell_apart_keep_their_order() {
        let mut random = Random(4);
        let points = random.cloud(300, 1000, 1, 3000);
        let [x, y, z] = &columns(&points);
        let fine = Scaling::new(0.00025, 5000.0).unwrap();
        let [step, ..] = scales();
        let of = |z_scale| {
            let all = [step, step, z_scale];
            Surface::new([x, y, z], all, None, None, parameters(1.0, 0.01), &|| false).unwrap()
        };
        let low = of(Scaling::new(0.00025, 0.0).unwrap());
        let high = of(fine);
        for k in 0..400 {
            let (x, y) = (f64::from(k % 20) / 2.0, f64::from(k / 20) / 2.0);
            match (low.at(x, y), high.at(x, y)) {
                (Some(a), Some(b)) => assert!((a + 5000.0 - b).abs() < 1e-9),
                (a, b) => assert_eq!(a, b),
            }
        }
    }

    #[test]
    fn a_scale_below_zero_turns_the_order_of_the_numbers() {
        let mut random = Random(6);
        let points = random.cloud(500, 1000, 1, 500);
        let [x, y, z] = &columns(&points);
        let minus: Vec<i32> = z.iter().map(|v| -v).collect();
        let [step, ..] = scales();
        let down = Scaling::new(-CENTIMETRES, 0.0).unwrap();
        let of = |z: &[i32], z_scale| {
            let all = [step, step, z_scale];
            let made = Surface::new([x, y, z], all, None, None, parameters(1.0, 0.5), &|| false);
            values(&made.unwrap(), 10.0)
        };
        assert_eq!(of(z, step), of(&minus, down));
    }

    #[test]
    fn parameters_out_of_range_are_errors() {
        let of = |distance, buffer| {
            let none: [&[i32]; 3] = [&[]; 3];
            Surface::new(
                none,
                scales(),
                None,
                None,
                parameters(distance, buffer),
                &|| false,
            )
            .err()
        };
        assert_eq!(of(-0.5, 1.0), Some(Error::FreezeDistance(-0.5)));
        assert!(matches!(of(f64::NAN, 1.0), Some(Error::FreezeDistance(_))));
        assert_eq!(of(1.0, 0.0), Some(Error::HeightBuffer(0.0)));
        assert_eq!(of(1.0, -1.0), Some(Error::HeightBuffer(-1.0)));
        assert!(matches!(of(1.0, f64::NAN), Some(Error::HeightBuffer(_))));
        // Nothing is left of it in `f32`.
        assert_eq!(of(1.0, 1e-60), Some(Error::HeightBuffer(1e-60)));
        assert_eq!(of(f64::INFINITY, f64::INFINITY), None);
        assert_eq!(
            Error::HeightBuffer(-1.0).to_string(),
            "a height buffer of -1 is not above 0"
        );
    }

    #[test]
    fn hostile_points_and_parameters_give_no_panic() {
        let ends = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
        let mut wide = Vec::new();
        for x in ends {
            for y in ends {
                wide.push([x, y, x ^ y]);
            }
        }
        let clouds = [
            vec![],
            vec![[3, 4, 5]],
            vec![[3, 4, 5]; 50],
            (0..50).map(|k| [k, 2 * k, k % 7]).collect(),
            wide,
        ];
        let grid = Grid::aligned(
            &lasrust_core::BoundingBox::new(-10.0, -10.0, 10.0, 10.0).unwrap(),
            1.0,
        )
        .unwrap();
        for (k, points) in clouds.iter().enumerate() {
            for distance in [0.0, 1e-30, 1e-20, 1e-3, 1.0, 1e30, f64::INFINITY] {
                for buffer in [1e-30, 0.5, f64::INFINITY] {
                    let made = surface(points, parameters(distance, buffer));
                    let mut cells = vec![0.0; grid.ncells() as usize];
                    fill(&made, &grid, &mut cells);
                    // Only the last has an area.
                    assert_eq!(cells.iter().any(|&v| v != NODATA), k == 4);
                    assert_eq!(made.refused(), if k == 4 { 49 - 25 } else { 0 });
                    for v in [f64::NAN, f64::INFINITY, -1e300, 1e300] {
                        assert_eq!(made.at(v, 0.0), None);
                    }
                }
            }
        }
        // Boxes that are not those of the points.
        let [x, y, z] = &columns(&clouds[4]);
        for run in [
            bbox(0.0, 0.0, 0.0, 0.0),
            bbox(1e300, -1e300, 1e300, -1e300),
            bbox(-f64::MAX, -f64::MAX, f64::MAX, f64::MAX),
        ] {
            for distance in [0.0, 1.0] {
                let parameters = parameters(distance, 0.5);
                Surface::new([x, y, z], scales(), None, run, parameters, &|| false).unwrap();
            }
        }
    }
}
