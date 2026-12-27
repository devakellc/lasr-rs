//! A partition of the plane into cells: the points of boxes, circles and
//! triangles.
//!
//! In place of `FastGridPartition2D` and `GridPartition` of lasR
//! (`src/LASRcore/`), whose idea it is: cells of a few points each, and only
//! those that a shape touches are looked at. Nothing of their code is here.

use std::mem::size_of;
use std::ops::ControlFlow;

use lasrust_core::Scaling;
use rayon::prelude::*;

use super::tree::InTurn;
use super::{At, Item, KdTree, Points, Space};

/// The points of a cell on average, were they spread evenly.
const PER_CELL: usize = 2;

/// With more points than this in the cell of a point, on average over the
/// points, the partition is a tree: they are not spread evenly at all.
const CROWDED: u64 = 64;

/// The points that one job sorts into bands.
const BLOCK: usize = if cfg!(test) { 100 } else { 1 << 16 };

/// The most bands of cells, each of which one job fills.
const BANDS: usize = 256;

/// The points of a cloud in the plane, by where they are.
///
/// Of the points of a shape `visit_…` gives the numbers one by one, in an order
/// that depends on the points and the shape alone, until it is told to stop; `in_…` puts them
/// into a buffer in the order of their numbers.
#[derive(Clone, Debug)]
pub struct Partition {
    space: Space<2>,
    cells: Cells,
}

#[derive(Clone, Debug)]
enum Cells {
    Grid(Grid),
    /// For points of which most are in a few cells of any grid, such as two
    /// groups far apart.
    Tree(KdTree<2>),
}

impl Partition {
    /// Sorts points into cells of about two points each, or into a k-d tree when
    /// they are on few spots of their box.
    pub fn new(points: &Points<'_, 2>) -> Self {
        let space = points.space;
        let items = points.items();
        let cells = match Grid::new(&space, &items) {
            Some(grid) => Cells::Grid(grid),
            None => Cells::Tree(KdTree::of_items(space, items, InTurn::SLANTED)),
        };
        Self { space, cells }
    }

    /// The most memory that the partition of `points` points takes, in bytes,
    /// once it is built.
    pub const fn bytes(points: usize) -> u64 {
        let grid = (points * size_of::<Item<2>>()) as u64
            + (most_cells(points) + 1) * size_of::<u32>() as u64;
        let tree = KdTree::<2>::bytes(points);
        if grid > tree { grid } else { tree }
    }

    /// The most memory that building it takes, in bytes, itself included. It is
    /// some kilobytes more for a small number of points.
    pub const fn bytes_to_build(points: usize) -> u64 {
        // Another copy of the points and, while they are cut in bands, one more.
        Self::bytes(points)
            + 2 * (points * size_of::<Item<2>>()) as u64
            + (points.div_ceil(BLOCK) * BANDS * size_of::<u32>()) as u64
    }

    /// The number of points.
    pub fn len(&self) -> usize {
        match &self.cells {
            Cells::Grid(grid) => grid.items.len(),
            Cells::Tree(tree) => tree.len(),
        }
    }

    /// Whether there is no point.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The position of some coordinates, as [`KdTree::at`] gives it: for a point
    /// of the cloud there is [`at_stored`](Self::at_stored).
    pub fn at(&self, position: [f64; 2]) -> At<2> {
        self.space.at(position)
    }

    /// The position of a point of the cloud from its stored coordinates, which
    /// is exact.
    pub fn at_stored(&self, stored: [i32; 2]) -> At<2> {
        At(stored.map(f64::from))
    }

    /// The points of a box, its edges included, decided on the coordinates of
    /// the points (DM-16). `min` and `max` are X and Y; a box with an edge that
    /// is not a number has no point.
    pub fn visit_box<B>(
        &self,
        min: [f64; 2],
        max: [f64; 2],
        mut found: impl FnMut(u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let [x, y] = self.space.scalings;
        let (x, y) = (
            stored_between(x, min[0], max[0]),
            stored_between(y, min[1], max[1]),
        );
        let (Some((left, right)), Some((bottom, top))) = (x, y) else {
            return ControlFlow::Continue(());
        };
        self.visit([left, bottom], [right, top], &|_, _| false, &mut |item| {
            found(item.id)
        })
    }

    /// The points nearer to a position than `radius`. A point at the radius
    /// itself is not among them, and one at the position is. There are none
    /// within a radius that is not above 0.
    pub fn visit_circle<B>(
        &self,
        centre: &At<2>,
        radius: f64,
        mut found: impl FnMut(u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let limit = self.space.squared_radius(radius);
        if limit == 0.0 || !centre.is_somewhere() {
            return ControlFlow::Continue(());
        }
        let grid = match &self.cells {
            Cells::Grid(grid) => grid,
            Cells::Tree(tree) => return tree.visit_circle(centre, limit, found),
        };
        // A step more on each side than the circle, for the rounding of its own
        // edges. The conversions saturate.
        let reach = self.space.weights.map(|w| limit.sqrt() / w);
        let min = std::array::from_fn(|axis| (centre.0[axis] - reach[axis] - 1.0).floor() as i32);
        let max = std::array::from_fn(|axis| (centre.0[axis] + reach[axis] + 1.0).ceil() as i32);
        grid.visit(min, max, &mut |item| {
            if self.space.squared(centre, &item.at) < limit {
                found(item.id)?;
            }
            ControlFlow::Continue(())
        })
    }

    /// The points of a triangle between three points of the cloud, given by
    /// their stored coordinates in any order, its edges and corners included. It
    /// is decided without rounding: a point on the edge of two triangles is in
    /// both, and one between them in neither. A triangle without area has the
    /// points on it.
    pub fn visit_triangle<B>(
        &self,
        corners: [[i32; 2]; 3],
        mut found: impl FnMut(u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let [a, b, c] = corners;
        let min: [i32; 2] = std::array::from_fn(|axis| a[axis].min(b[axis]).min(c[axis]));
        let max: [i32; 2] = std::array::from_fn(|axis| a[axis].max(b[axis]).max(c[axis]));
        // The products of two differences below 2^31, and the difference of two
        // such products, fit in 64 bits.
        let small = (0..2).all(|axis| max[axis].checked_sub(min[axis]).is_some());
        let sides = |p: [i32; 2]| {
            if small {
                sides(corners, p, |a, b, c, d| (a * b).cmp(&(c * d)) as i32)
            } else {
                sides(corners, p, |a, b, c, d| {
                    (i128::from(a) * i128::from(b)).cmp(&(i128::from(c) * i128::from(d))) as i32
                })
            }
        };
        // To which side of an edge its third corner is: the inside.
        let way = sides(c)[0];
        // Whether all of a box is beyond one of the edges.
        let outside = |min: [i32; 2], max: [i32; 2]| {
            let corners = [min, [min[0], max[1]], [max[0], min[1]], max].map(sides);
            (0..3).any(|edge| {
                let beyond = |side: i32| corners.iter().all(|sides| sides[edge] == side);
                (way >= 0 && beyond(-1)) || (way <= 0 && beyond(1))
            })
        };
        self.visit(min, max, &outside, &mut |item| {
            // On no side of the edges, or on the same: whichever way the corners go.
            let sides = sides(item.at);
            if sides.iter().all(|&s| s >= 0) || sides.iter().all(|&s| s <= 0) {
                found(item.id)?;
            }
            ControlFlow::Continue(())
        })
    }

    /// The points of a box into `found`: [`visit_box`](Self::visit_box).
    pub fn in_box(&self, min: [f64; 2], max: [f64; 2], found: &mut Vec<u32>) {
        collect(found, |push| self.visit_box(min, max, push));
    }

    /// The points of a circle into `found`: [`visit_circle`](Self::visit_circle).
    pub fn in_circle(&self, centre: &At<2>, radius: f64, found: &mut Vec<u32>) {
        collect(found, |push| self.visit_circle(centre, radius, push));
    }

    /// The points of a triangle into `found`:
    /// [`visit_triangle`](Self::visit_triangle).
    pub fn in_triangle(&self, corners: [[i32; 2]; 3], found: &mut Vec<u32>) {
        collect(found, |push| self.visit_triangle(corners, push));
    }

    /// Calls `f` for the points of a closed box of stored coordinates. It may
    /// leave out those of a part of it that is `outside` the shape.
    fn visit<B>(
        &self,
        min: [i32; 2],
        max: [i32; 2],
        outside: &impl Fn([i32; 2], [i32; 2]) -> bool,
        f: &mut impl FnMut(&Item<2>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        match &self.cells {
            Cells::Grid(grid) => grid.visit(min, max, f),
            Cells::Tree(tree) => tree.visit_box(min, max, outside, f),
        }
    }

    #[cfg(test)]
    pub(super) fn is_tree(&self) -> bool {
        matches!(self.cells, Cells::Tree(_))
    }

    /// The memory that is held, in bytes.
    #[cfg(test)]
    pub(super) fn held(&self) -> u64 {
        match &self.cells {
            Cells::Grid(grid) => {
                (grid.items.capacity() * size_of::<Item<2>>()
                    + grid.starts.capacity() * size_of::<u32>()) as u64
            }
            Cells::Tree(tree) => tree.held(),
        }
    }
}

fn collect(
    found: &mut Vec<u32>,
    visit: impl FnOnce(&mut dyn FnMut(u32) -> ControlFlow<()>) -> ControlFlow<()>,
) {
    found.clear();
    let _ = visit(&mut |point| {
        found.push(point);
        ControlFlow::Continue(())
    });
    found.sort_unstable();
}

/// On which side of each edge of a triangle a point of its box is, 0 on the line.
/// `turn` gives the sign of `a × b − c × d`.
#[inline]
fn sides(
    corners: [[i32; 2]; 3],
    p: [i32; 2],
    turn: impl Fn(i64, i64, i64, i64) -> i32,
) -> [i32; 3] {
    let [px, py] = p.map(i64::from);
    let side = |from: [i32; 2], to: [i32; 2]| {
        let ([fx, fy], [tx, ty]) = (from.map(i64::from), to.map(i64::from));
        turn(tx - fx, py - fy, ty - fy, px - fx)
    };
    let [a, b, c] = corners;
    [side(a, b), side(b, c), side(c, a)]
}

/// The first and the last stored number whose coordinate is from `min` to `max`,
/// if any: exactly those, whatever the scale and the offset, since coordinates
/// never decrease with the stored number, or never increase.
fn stored_between(scaling: Scaling, min: f64, max: f64) -> Option<(i32, i32)> {
    if min.is_nan() || max.is_nan() {
        return None;
    }
    let (first, after) = if scaling.scale() > 0.0 {
        (
            first_stored(|stored| scaling.coordinate(stored) >= min),
            first_stored(|stored| scaling.coordinate(stored) > max),
        )
    } else {
        (
            first_stored(|stored| scaling.coordinate(stored) <= max),
            first_stored(|stored| scaling.coordinate(stored) < min),
        )
    };
    let (first, last) = (i32::try_from(first).ok()?, i32::try_from(after - 1).ok()?);
    (first <= last).then_some((first, last))
}

/// The first number for which `test` holds, 2³¹ for none; it holds for all after.
fn first_stored(test: impl Fn(i32) -> bool) -> i64 {
    let (mut low, mut high) = (i64::from(i32::MIN), i64::from(i32::MAX) + 1);
    while low < high {
        // Below 2^31, since it is below `high`.
        let middle = low + (high - low) / 2;
        if test(middle as i32) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// The most cells of a grid of `points` points: with `wanted` of them there are
/// `(a / side + 1) × (b / side + 1)` at most, `side` being the larger of
/// `sqrt(a × b / wanted)` and of the longer of `a` and `b` over `wanted`.
const fn most_cells(points: usize) -> u64 {
    3 * wanted_cells(points) + 1
}

const fn wanted_cells(points: usize) -> u64 {
    points.div_ceil(PER_CELL) as u64
}

/// Points in cells, whose sides are whole numbers of steps, so that the cell of
/// a point is exact.
#[derive(Clone, Debug)]
struct Grid {
    min: [i32; 2],
    max: [i32; 2],
    /// The sides of a cell in steps, at least 1.
    side: [u32; 2],
    ncols: usize,
    /// Where the points of each cell start, row by row, and their number.
    starts: Vec<u32>,
    /// The points, those of a cell in the order of their numbers.
    items: Vec<Item<2>>,
}

impl Grid {
    /// The grid of some points; none when they are crowded in a few cells.
    fn new(space: &Space<2>, points: &[Item<2>]) -> Option<Self> {
        let (min, max) = points
            .par_chunks(BLOCK)
            .map(|block| {
                let none = ([i32::MAX; 2], [i32::MIN; 2]);
                block
                    .iter()
                    .fold(none, |a, item| both(a, (item.at, item.at)))
            })
            .reduce(|| ([i32::MAX; 2], [i32::MIN; 2]), both);
        if points.is_empty() {
            return Some(Self {
                min: [0; 2],
                max: [0; 2],
                side: [1; 2],
                ncols: 1,
                starts: vec![0; 2],
                items: Vec::new(),
            });
        }
        let last: [u32; 2] = std::array::from_fn(|axis| max[axis].abs_diff(min[axis]));
        let lengths: [f64; 2] =
            std::array::from_fn(|axis| f64::from(last[axis]) * space.weights[axis]);
        let wanted = wanted_cells(points.len()) as f64;
        let square = (lengths[0] / wanted * lengths[1]).sqrt();
        let square = square.max(lengths[0].max(lengths[1]) / wanted);
        // The conversion saturates, and a side of all steps is one cell.
        let side: [u32; 2] =
            std::array::from_fn(|axis| ((square / space.weights[axis]).ceil() as u32).max(1));
        let [ncols, nrows] = std::array::from_fn(|axis| (last[axis] / side[axis]) as usize + 1);
        let mut grid = Self {
            min,
            max,
            side,
            ncols,
            starts: vec![0; ncols * nrows + 1],
            items: vec![Item::NONE; points.len()],
        };
        let crowd = grid.fill(points);
        (crowd <= CROWDED * points.len() as u64).then_some(grid)
    }

    /// Puts the points in their cells; returns the sum of the squares of the
    /// numbers of points of the cells.
    ///
    /// Each block of points is first sorted into bands of cells, then each band
    /// takes its points from the blocks in their order: every job writes to its
    /// own part of the memory, and the points of a cell stay in their order.
    fn fill(&mut self, points: &[Item<2>]) -> u64 {
        let (min, side, ncols) = (self.min, self.side, self.ncols);
        let cell = move |item: &Item<2>| {
            let [col, row] = std::array::from_fn(|axis| {
                (item.at[axis].abs_diff(min[axis]) / side[axis]) as usize
            });
            row * ncols + col
        };
        let ncells = self.starts.len() - 1;
        let band_cells = ncells.div_ceil(BANDS);
        let bands = ncells.div_ceil(band_cells);
        // The points of each block by band, and where each band ends.
        let blocks: Vec<(Vec<Item<2>>, Vec<u32>)> = points
            .par_chunks(BLOCK)
            .map(|block| {
                let mut places = vec![0u32; bands];
                for item in block {
                    places[cell(item) / band_cells] += 1;
                }
                to_starts(&mut places);
                let mut sorted = vec![Item::NONE; block.len()];
                for item in block {
                    let place = &mut places[cell(item) / band_cells];
                    sorted[*place as usize] = *item;
                    *place += 1;
                }
                (sorted, places)
            })
            .collect();
        let of_band = |band: usize| {
            blocks.iter().flat_map(move |(sorted, ends)| {
                let start = if band == 0 { 0 } else { ends[band - 1] };
                &sorted[start as usize..ends[band] as usize]
            })
        };

        let Self { starts, items, .. } = self;
        let (total, starts) = starts.split_last_mut().expect("one more than the cells");
        *total = points.len() as u32;
        let mut jobs = Vec::with_capacity(bands);
        let mut rest = items.as_mut_slice();
        let mut first = 0u32;
        for (band, starts) in starts.chunks_mut(band_cells).enumerate() {
            let ends = blocks
                .iter()
                .map(|(_, ends)| ends[band] - if band == 0 { 0 } else { ends[band - 1] });
            let count = ends.sum::<u32>();
            let (items, after) = rest.split_at_mut(count as usize);
            rest = after;
            jobs.push((band, starts, items, first));
            first += count;
        }
        jobs.into_par_iter()
            .map(|(band, starts, items, first)| {
                let from = band * band_cells;
                for item in of_band(band) {
                    starts[cell(item) - from] += 1;
                }
                let crowd: u64 = starts.iter().map(|&n| u64::from(n) * u64::from(n)).sum();
                to_starts(starts);
                for item in of_band(band) {
                    let place = &mut starts[cell(item) - from];
                    items[*place as usize] = *item;
                    *place += 1;
                }
                // Each start is now that of the next cell.
                for i in (1..starts.len()).rev() {
                    starts[i] = first + starts[i - 1];
                }
                starts[0] = first;
                crowd
            })
            .sum::<u64>()
    }

    fn visit<B>(
        &self,
        min: [i32; 2],
        max: [i32; 2],
        f: &mut impl FnMut(&Item<2>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let min: [i32; 2] = std::array::from_fn(|axis| min[axis].max(self.min[axis]));
        let max: [i32; 2] = std::array::from_fn(|axis| max[axis].min(self.max[axis]));
        if self.items.is_empty() || min[0] > max[0] || min[1] > max[1] {
            return ControlFlow::Continue(());
        }
        let cell = |at: i32, axis: usize| (at.abs_diff(self.min[axis]) / self.side[axis]) as usize;
        for row in cell(min[1], 1)..=cell(max[1], 1) {
            // The cells of a row follow each other.
            let first = self.starts[row * self.ncols + cell(min[0], 0)];
            let end = self.starts[row * self.ncols + cell(max[0], 0) + 1];
            for item in &self.items[first as usize..end as usize] {
                let [x, y] = item.at;
                if x >= min[0] && x <= max[0] && y >= min[1] && y <= max[1] {
                    f(item)?;
                }
            }
        }
        ControlFlow::Continue(())
    }
}

type Box2 = ([i32; 2], [i32; 2]);

fn both(a: Box2, b: Box2) -> Box2 {
    (
        std::array::from_fn(|axis| a.0[axis].min(b.0[axis])),
        std::array::from_fn(|axis| a.1[axis].max(b.1[axis])),
    )
}

/// Turns numbers into where each starts when they follow each other.
fn to_starts(counts: &mut [u32]) {
    let mut start = 0;
    for count in counts {
        start += std::mem::replace(count, start);
    }
}
