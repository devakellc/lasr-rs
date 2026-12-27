//! Tree tops: the points, or the cells of a raster, that are the highest in a round
//! window around them (FX-30 to FX-32), for the stage `local_maximum`.
//!
//! The window and what is above what are those of lasR (GPL-3.0), commit `c16f7aa9`
//! (`v0.23`): `src/LASRstages/localmaximum.cpp`. Which of equal heights is the top is
//! not: lasR asks whether another one is a top *already*, here it is one that comes
//! *before* (OQ-350), which no thread and no chunk changes.
//!
//! # How they are found
//!
//! Points are put in square cells whose diagonal is at most half of the window, and each
//! cell remembers its highest point. That one excludes all others of its cell and most
//! of those of the cells around. Windows of several sizes have cells of several sizes,
//! each twice as wide as the one before. For what is left the points of the window are
//! gone over, in a [`Partition`], until one excludes it. It has only the points near what
//! is left that are as high as the lowest of it there: among trees these are few, and the
//! partition takes far more memory for each than the cloud. The cells only save time: a
//! point is excluded by another that is in its window, and never by a cell.
//!
//! As one point of a cell is left at most, and the window is some cells wide, a point is
//! gone over for some dozens of others of each size of cells and not for all, whatever
//! the heights and the windows are.

mod windows;

use std::fmt;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use lasrust_core::Scaling;
use rayon::prelude::*;

use crate::cells::Cells;
use crate::index::{self, Partition, Points};
use crate::mask::Mask;

pub use windows::{Windows, WindowsError};

/// The points that a job goes over at a time, a multiple of 64.
const BLOCK: usize = if cfg!(test) { 1 << 7 } else { 1 << 14 };

/// Those while the windows are searched, where a point takes longer.
const SEARCHED: usize = if cfg!(test) { 1 << 6 } else { 1 << 10 };

/// No point: a cloud has fewer (DM-12).
const NONE: u32 = u32::MAX;

/// What makes a top.
#[derive(Clone, Debug, PartialEq)]
pub struct Tops {
    /// The least value of a top. With a number that is none nothing is a top.
    pub min_height: f64,
    /// The windows.
    pub windows: Windows,
}

/// Why there are no tops of some points or cells.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// What [`Points::new`] says of them.
    Points(index::Error),
    /// The size of the cells of a raster is not a number above 0.
    Resolution(f64),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Points(error) => error.fmt(f),
            Self::Resolution(size) => {
                write!(f, "the size of a cell must be a number above 0, not {size}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<index::Error> for Error {
    fn from(error: index::Error) -> Self {
        Self::Points(error)
    }
}

impl Tops {
    /// The tops among the points that `mask` keeps, or among all: `columns` are the
    /// stored X and Y, `scalings` what they mean, and `value` gives the height of a
    /// point, or what else is to be the highest.
    ///
    /// A point is a top when its value is `min_height` or more, no point nearer than
    /// half of its window has a higher value, and none with the same value comes before
    /// it in the columns. So of points at one place with one value the first counts,
    /// and of a row of equal ones, each in the window of the next, the first alone. A
    /// point at half of the window itself is outside; distances are those of
    /// [`index`]. A value that is not a number is not a top, and not higher than one.
    ///
    /// The result is the same for any number of threads. It is that of the whole in a
    /// part that has all points within half of the [largest](Windows::largest) window
    /// of those that are asked for, in the order of the whole. The mask is of as many
    /// points as the cloud; [`bytes`] says what memory it takes.
    ///
    /// # Errors
    ///
    /// Those of [`Points::new`].
    pub fn of_points(
        &self,
        columns: [&[i32]; 2],
        scalings: [Scaling; 2],
        mask: Option<&Mask>,
        value: impl Fn(usize) -> f64 + Sync,
    ) -> Result<Mask, Error> {
        let all = self.of_points_while(columns, scalings, mask, value, || true)?;
        Ok(all.expect("nothing stops it"))
    }

    /// As [`of_points`](Self::of_points), as long as `go_on` says so: `None` when it no
    /// longer does. It is asked on any thread, before some thousands of points and
    /// before each window that is searched, but not while the partition is built.
    ///
    /// # Errors
    ///
    /// Those of [`of_points`](Self::of_points).
    pub fn of_points_while(
        &self,
        columns: [&[i32]; 2],
        scalings: [Scaling; 2],
        mask: Option<&Mask>,
        value: impl Fn(usize) -> f64 + Sync,
        go_on: impl Fn() -> bool + Sync,
    ) -> Result<Option<Mask>, Error> {
        // The checks.
        Points::new(columns, scalings, mask)?;
        let search = Search {
            columns,
            sizes: scalings.map(|s| s.scale().abs()),
            value,
            windows: &self.windows,
            go_on,
            stopped: AtomicBool::new(false),
        };

        // Nothing below the least height is higher than one of that height.
        let mut high = mask.cloned().unwrap_or_else(|| Mask::all(columns[0].len()));
        search.retain(&mut high, BLOCK, |point| {
            (search.value)(point) >= self.min_height
        });

        let mut left = high.clone();
        search.thin(&high, &mut left);
        if !search.goes_on() {
            return Ok(None);
        }
        if left.count() > 0 {
            search.near(&left, &mut high);
            if !search.goes_on() {
                return Ok(None);
            }
            let partition = Partition::new(&Points::new(columns, scalings, Some(&high))?);
            search.retain(&mut left, SEARCHED, |point| {
                search.goes_on() && search.is_top(&partition, point as u32)
            });
        }
        Ok(search.goes_on().then_some(left))
    }

    /// The tops of a raster whose cells have this width and this height: the points are the
    /// centres of the cells that hold data, in rows from the north and in each row from
    /// the west, with the values of the cells. All that
    /// [`of_points`](Self::of_points) says holds for them. The mask is of the cells in
    /// this order.
    ///
    /// # Errors
    ///
    /// When there are more cells than points in a cloud (DM-12), or their size is not a
    /// number above 0.
    pub fn of_cells(&self, cells: &Cells<'_>, size: [f64; 2]) -> Result<Mask, Error> {
        let all = self.of_cells_while(cells, size, || true)?;
        Ok(all.expect("nothing stops it"))
    }

    /// As [`of_cells`](Self::of_cells), as long as `go_on` says so, like
    /// [`of_points_while`](Self::of_points_while).
    ///
    /// # Errors
    ///
    /// Those of [`of_cells`](Self::of_cells).
    pub fn of_cells_while(
        &self,
        cells: &Cells<'_>,
        size: [f64; 2],
        go_on: impl Fn() -> bool + Sync,
    ) -> Result<Option<Mask>, Error> {
        let step = |size: f64| {
            let step = Some(size).filter(|&size| size > 0.0);
            let step = step.and_then(|size| Scaling::new(size, 0.0).ok());
            step.ok_or(Error::Resolution(size))
        };
        let steps = [step(size[0])?, step(size[1])?];
        let values = cells.values();
        if u32::try_from(values.len()).is_err() {
            let points = values.len();
            return Err(index::Error::TooManyPoints { points }.into());
        }
        // Fewer than 2^32 columns and rows, moved to where an i32 begins.
        let moved = |n: usize| (n as i64 + i64::from(i32::MIN)) as i32;
        let ncols = cells.ncols();
        let column = |of: fn(usize, usize) -> usize| -> Vec<i32> {
            let cells = (0..values.len()).into_par_iter();
            cells.map(|cell| moved(of(cell, ncols))).collect()
        };
        let (x, y) = (column(|cell, n| cell % n), column(|cell, n| cell / n));
        let data = Mask::from_fn(values.len(), |cell| cells.is_data(values[cell]));
        let value = |cell: usize| f64::from(values[cell]);
        self.of_points_while([&x, &y], steps, Some(&data), value, go_on)
    }
}

/// The memory that the tops of a cloud of `cloud` points take at most, in bytes, when
/// `points` of them count: some 45 for each. Among trees it is a small part of that, as
/// the partition has only the points that can still exclude one, unless a few points lie
/// so far from the others that the cells which find these are very wide. Those of a
/// raster take 8 more for each cell, and all cells may count.
pub const fn bytes(cloud: usize, points: usize) -> u64 {
    // The highest of the cells are gone when the partition is built.
    3 * (cloud as u64).div_ceil(64) * 8 + Partition::bytes_to_build(points)
}

/// The points, and what is asked of them.
struct Search<'a, V, G> {
    columns: [&'a [i32]; 2],
    /// The steps of the axes.
    sizes: [f64; 2],
    value: V,
    windows: &'a Windows,
    go_on: G,
    stopped: AtomicBool,
}

impl<V: Fn(usize) -> f64 + Sync, G: Fn() -> bool + Sync> Search<'_, V, G> {
    fn goes_on(&self) -> bool {
        if self.stopped.load(Ordering::Relaxed) {
            return false;
        }
        let go_on = (self.go_on)();
        if !go_on {
            self.stopped.store(true, Ordering::Relaxed);
        }
        go_on
    }

    /// Keeps those of the points of a mask for which `keep` is true. When the search
    /// is stopped, what is left has no meaning.
    fn retain(&self, mask: &mut Mask, block: usize, keep: impl Fn(usize) -> bool + Sync) {
        let len = mask.len();
        let blocks = mask.words_mut(0, len).par_chunks_mut(block / 64);
        blocks.enumerate().for_each(|(i, words)| {
            if words.iter().all(|&word| word == 0) || !self.goes_on() {
                return;
            }
            for (j, word) in words.iter_mut().enumerate() {
                let first = i * block + j * 64;
                let mut rest = *word;
                while rest != 0 {
                    let bit = rest.trailing_zeros();
                    rest &= rest - 1;
                    if !keep(first + bit as usize) {
                        *word &= !(1 << bit);
                    }
                }
            }
        });
    }

    fn at(&self, point: u32) -> [i32; 2] {
        self.columns.map(|column| column[point as usize])
    }

    fn value(&self, point: u32) -> f64 {
        (self.value)(point as usize)
    }

    /// Whether a point excludes another one of value `value`, whose window it is in.
    /// Neither value is NaN, and so this orders all points.
    fn excludes(&self, point: u32, other: u32, value: f64) -> bool {
        let own = self.value(point);
        own > value || (own == value && point < other)
    }

    /// The least and the most stored coordinate of each axis among some points; `None` for
    /// no points.
    fn bounds(&self, points: &Mask) -> Option<[[i32; 2]; 2]> {
        let none = [[i32::MAX, i32::MIN]; 2];
        let bounds = blocks(points.len())
            .map(|(start, len)| {
                let mut bounds = none;
                for ([low, high], column) in bounds.iter_mut().zip(self.columns) {
                    let column = &column[start..start + len];
                    for point in points.iter_block(start, len) {
                        *low = column[point].min(*low);
                        *high = column[point].max(*high);
                    }
                }
                bounds
            })
            .reduce(
                || none,
                |a, b| [0, 1].map(|i| [a[i][0].min(b[i][0]), a[i][1].max(b[i][1])]),
            );
        (bounds[0][0] <= bounds[0][1]).then_some(bounds)
    }

    /// Drops those of `left`, which are among `points`, that the highest point of a cell
    /// near them excludes.
    fn thin(&self, points: &Mask, left: &mut Mask) {
        let Some(bounds) = self.bounds(points) else {
            return;
        };
        let levels = Levels::new(bounds, self.sizes, self.windows);
        let level = |point: u32| levels.of(self.windows.at(self.value(point)));
        let has = if levels.grids.len() == 1 {
            1
        } else {
            blocks(points.len())
                .map(|(start, len)| {
                    if !self.goes_on() {
                        return 0;
                    }
                    let points = points.iter_block(start, len);
                    points.fold(0, |has, point| {
                        has | 1_u128 << level((start + point) as u32)
                    })
                })
                .reduce(|| 0, |a, b| a | b)
        };
        let count = points.count();
        let mut highest: Option<Highest> = None;
        for (i, grid) in levels.grids.iter().enumerate() {
            if has >> i & 1 == 0 {
                continue;
            }
            // The highest of a cell is among those of the smaller cells in it.
            let of = match highest.take() {
                Some(finer) => {
                    let points = finer.points();
                    let runs = points.par_chunks(BLOCK).map(|run| run.iter().copied());
                    Highest::new(self, *grid, count, runs)
                }
                None => {
                    let runs = blocks(points.len()).map(|(start, len)| {
                        let points = points.iter_block(start, len);
                        points.map(move |point| (start + point) as u32)
                    });
                    Highest::new(self, *grid, count, runs)
                }
            };
            if !self.goes_on() {
                return;
            }
            self.retain(left, BLOCK, |point| {
                let point = point as u32;
                (levels.grids.len() > 1 && level(point) != i) || !of.exclude(self, point)
            });
            highest = Some(of);
        }
    }

    /// Drops those of `high` that cannot exclude one of `left`: the points of cells that no
    /// window of these touches, and those lower than all whose windows touch their cell.
    ///
    /// The cells only save memory. A point that stays is held against the window itself.
    fn near(&self, left: &Mask, high: &mut Mask) {
        let Some(bounds) = self.bounds(left) else {
            return;
        };
        let count = high.count() as u64;
        // As wide as half of the largest window, or wider, so that there is a cell for
        // eight points at most.
        let mut side = self.windows.largest() / 2.0;
        let grid = loop {
            // The conversion saturates.
            let sides = self
                .sizes
                .map(|size| ((side / size).ceil() as u64).clamp(1, 1 << 33));
            let shape = [0, 1].map(|axis| {
                let [min, max] = bounds[axis];
                u64::from(max.abs_diff(min)) / sides[axis] + 1
            });
            let min = bounds.map(|[min, _]| min);
            let grid = Grid { min, sides, shape };
            if shape[0].saturating_mul(shape[1]) <= (count / 8).max(1) {
                break grid;
            }
            side = (side * 2.0).max(self.sizes[0].min(self.sizes[1]));
        };
        let [cols, rows] = grid.shape;
        // The bits of the least value of `left` around a cell, which order as the values do.
        let ordered = |value: f64| {
            let bits = (value + 0.0).to_bits();
            if bits >> 63 == 0 {
                bits | 1 << 63
            } else {
                !bits
            }
        };
        let least: Vec<_> = (0..cols * rows).map(|_| AtomicU64::new(u64::MAX)).collect();
        blocks(left.len()).for_each(|(start, len)| {
            if !self.goes_on() {
                return;
            }
            for point in left.iter_block(start, len) {
                let point = (start + point) as u32;
                let value = ordered(self.value(point));
                let [col, row] = grid.cell(self.at(point));
                for row in row.saturating_sub(1)..=(row + 1).min(rows - 1) {
                    for col in col.saturating_sub(1)..=(col + 1).min(cols - 1) {
                        let least = &least[grid.number([col, row]) as usize];
                        // Many threads may ask for one cell, and a write holds them up.
                        if value < least.load(Ordering::Relaxed) {
                            least.fetch_min(value, Ordering::Relaxed);
                        }
                    }
                }
            }
        });
        self.retain(high, BLOCK, |point| {
            let at = self.at(point as u32);
            let mut cell = [0; 2];
            for axis in [0, 1] {
                // Beside the box of `left` a window reaches one cell at most.
                let from = i64::from(at[axis]) - i64::from(grid.min[axis]);
                let side = grid.sides[axis] as i64;
                let place = from.div_euclid(side);
                if place < -1 || place > grid.shape[axis] as i64 {
                    return false;
                }
                cell[axis] = place.clamp(0, grid.shape[axis] as i64 - 1) as u64;
            }
            let least = least[grid.number(cell) as usize].load(Ordering::Relaxed);
            ordered(self.value(point as u32)) >= least
        });
    }

    /// Whether no point of the partition that is in the window of a point excludes it.
    fn is_top(&self, partition: &Partition, point: u32) -> bool {
        let value = self.value(point);
        let radius = self.windows.at(value) / 2.0;
        let centre = partition.at_stored(self.at(point));
        let excluded = partition.visit_circle(&centre, radius, |other| {
            if self.excludes(other, point, value) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        excluded.is_continue()
    }
}

/// The runs of points that a job goes over.
fn blocks(points: usize) -> impl IndexedParallelIterator<Item = (usize, usize)> + Clone {
    let starts = (0..points).into_par_iter().step_by(BLOCK);
    starts.map(move |start| (start, BLOCK.min(points - start)))
}

/// Cells of one size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    min: [i32; 2],
    /// The sides of a cell, in steps.
    sides: [u64; 2],
    /// The columns and the rows, at most 2^32.
    shape: [u64; 2],
}

impl Grid {
    fn cell(&self, at: [i32; 2]) -> [u64; 2] {
        [0, 1].map(|axis| u64::from(at[axis].abs_diff(self.min[axis])) / self.sides[axis])
    }

    /// The number of a cell, in rows. There are at most 2^64.
    fn number(&self, [col, row]: [u64; 2]) -> u64 {
        row * self.shape[0] + col
    }
}

/// The grids for windows of all sizes. The cells of each are made of whole ones of the
/// grid before, and the diagonal of a cell is at most half of the windows it is for, but
/// for cells of one step.
struct Levels {
    /// The side of the cells of the first, but for whole steps.
    side: f64,
    /// For each doubling of that side its grid.
    doublings: Vec<u8>,
    grids: Vec<Grid>,
}

impl Levels {
    /// The side of the square whose diagonal is half of a window.
    fn side(window: f64) -> f64 {
        window / 2.0 / std::f64::consts::SQRT_2
    }

    fn new(bounds: [[i32; 2]; 2], sizes: [f64; 2], windows: &Windows) -> Self {
        // Below a step all cells are the same.
        let side = Self::side(windows.smallest()).max(sizes[0].min(sizes[1]));
        let largest = Self::side(windows.largest());
        // The conversion saturates.
        let mut sides = sizes.map(|size| u64::from((side / size) as u32).max(1));
        let (mut doublings, mut grids) = (Vec::new(), Vec::<Grid>::new());
        let mut of_level = side;
        loop {
            let shape = [0, 1].map(|i| {
                let [min, max] = bounds[i];
                u64::from(max.abs_diff(min)) / sides[i] + 1
            });
            if grids.last().is_none_or(|last| last.sides != sides) {
                let min = bounds.map(|[min, _]| min);
                grids.push(Grid { min, sides, shape });
            }
            // Fewer than 66: each doubles a side of at most 2^31 steps.
            doublings.push((grids.len() - 1) as u8);
            of_level *= 2.0;
            if shape == [1, 1] || of_level > largest {
                break;
            }
            for axis in [0, 1] {
                // At most 2^32 steps.
                let twice = 2 * sides[axis];
                if shape[axis] > 1 && twice as f64 * sizes[axis] <= of_level {
                    sides[axis] = twice;
                }
            }
        }
        Self {
            side,
            doublings,
            grids,
        }
    }

    /// The grid for a window. Rounding can give the one beside it, which is as right.
    fn of(&self, window: f64) -> usize {
        let doublings = (Self::side(window) / self.side).log2();
        // Those below 0 are 0.
        let last = self.doublings.len() - 1;
        self.doublings[(doublings as usize).min(last)].into()
    }
}

/// The highest point of each cell.
struct Highest {
    grid: Grid,
    of: Of,
}

enum Of {
    /// By the number of the cell, or [`NONE`].
    All(Vec<AtomicU32>),
    /// Those of the cells that have a point, by their numbers.
    Some(Vec<(u64, u32)>),
}

impl Highest {
    /// Those of some points, which come in runs. All cells get a place when there are not
    /// many more than the `count` points of the search.
    fn new<V: Fn(usize) -> f64 + Sync, G: Fn() -> bool + Sync, R: Iterator<Item = u32>>(
        search: &Search<'_, V, G>,
        grid: Grid,
        count: usize,
        runs: impl ParallelIterator<Item = R>,
    ) -> Self {
        let cell = |point| grid.number(grid.cell(search.at(point)));
        let cells = grid.shape[0].saturating_mul(grid.shape[1]);
        if cells <= 4 * count as u64 {
            let places: Vec<_> = (0..cells).map(|_| AtomicU32::new(NONE)).collect();
            runs.for_each(|run| {
                if !search.goes_on() {
                    return;
                }
                for point in run {
                    let value = search.value(point);
                    let place = &places[cell(point) as usize];
                    // The highest is the same in whatever order they come.
                    let _ = place.try_update(Ordering::Relaxed, Ordering::Relaxed, |other| {
                        (other == NONE || !search.excludes(other, point, value)).then_some(point)
                    });
                }
            });
            let of = Of::All(places);
            return Self { grid, of };
        }
        let mut points: Vec<(u64, u32)> = runs
            .flat_map_iter(|run| {
                let run = search.goes_on().then_some(run);
                run.into_iter().flatten().map(|point| (cell(point), point))
            })
            .collect();
        if search.goes_on() {
            points.par_sort_unstable_by(|&(a, p), &(b, q)| {
                // With one 0, as in `excludes`.
                let by_value = || (search.value(q) + 0.0).total_cmp(&(search.value(p) + 0.0));
                a.cmp(&b).then_with(by_value).then(p.cmp(&q))
            });
            // The first of each cell stays.
            points.dedup_by_key(|&mut (cell, _)| cell);
        }
        let of = Of::Some(points);
        Self { grid, of }
    }

    /// The points, in some order that is always the same.
    fn points(self) -> Vec<u32> {
        match self.of {
            Of::All(places) => {
                let points = places.into_iter().map(AtomicU32::into_inner);
                points.filter(|&point| point != NONE).collect()
            }
            Of::Some(points) => points.into_iter().map(|(_, point)| point).collect(),
        }
    }

    /// Those of the cells of a row, from one to another.
    fn of_row(&self, row: u64, cols: (u64, u64)) -> impl Iterator<Item = u32> {
        let [first, last] = [cols.0, cols.1].map(|col| self.grid.number([col, row]));
        let (all, some) = match &self.of {
            Of::All(places) => (&places[first as usize..=last as usize], &[][..]),
            Of::Some(points) => {
                let start = points.partition_point(|&(cell, _)| cell < first);
                (&[][..], &points[start..])
            }
        };
        let all = all.iter().map(|point| point.load(Ordering::Relaxed));
        let some = some.iter().take_while(move |&&(cell, _)| cell <= last);
        all.filter(|&point| point != NONE)
            .chain(some.map(|&(_, point)| point))
    }

    /// Whether a point is excluded by the highest one of its cell or of one of the 24
    /// around. If not it may be excluded all the same.
    fn exclude<V: Fn(usize) -> f64 + Sync, G: Fn() -> bool + Sync>(
        &self,
        search: &Search<'_, V, G>,
        point: u32,
    ) -> bool {
        let at = search.at(point);
        let value = search.value(point);
        let radius = search.windows.at(value) / 2.0;
        // What is as near to the edge as rounding is left to the partition.
        let limit = radius * radius * (1.0 - 1e-9);
        if limit < 1e-280 {
            // The squares of lengths like these are not as exact as that.
            return false;
        }
        let excludes = |other| {
            if !search.excludes(other, point, value) {
                return false;
            }
            let to = search.at(other);
            let [x, y] =
                [0, 1].map(|axis| f64::from(at[axis].abs_diff(to[axis])) * search.sizes[axis]);
            x * x + y * y < limit
        };
        let [col, row] = self.grid.cell(at);
        if self.of_row(row, (col, col)).any(excludes) {
            return true;
        }
        let near = |at: u64, all: u64| (at.saturating_sub(2), (at + 2).min(all - 1));
        let (cols, rows) = (near(col, self.grid.shape[0]), near(row, self.grid.shape[1]));
        (rows.0..=rows.1).any(|row| self.of_row(row, cols).any(excludes))
    }
}

#[cfg(test)]
mod tests;
