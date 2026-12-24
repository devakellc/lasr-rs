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
//! Points are put in square cells whose diagonal is about half of the smallest
//! window, and each cell remembers its highest point. That one excludes nearly all
//! others of its cell and most of those of the cells around. For what is left the
//! points of the window are gone over, in a [`Partition`], until one excludes it. The
//! cells only save time: a point is excluded by another that is in its window, and
//! never by a cell.

mod windows;

use std::fmt;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use lasr_core::Scaling;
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
        if let Some(highest) = search.highest(&high) {
            search.retain(&mut left, BLOCK, |point| {
                !highest.exclude(&search, point as u32)
            });
        }
        if !search.goes_on() {
            return Ok(None);
        }
        if left.count() > 0 {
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
/// `points` of them count: some 45 for each. Those of a raster take 8 more for each
/// cell, and all cells may count.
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

    /// The highest points of the cells of some points; none for no points.
    fn highest(&self, points: &Mask) -> Option<Highest> {
        let count = points.count();
        let starts = (0..points.len()).into_par_iter().step_by(BLOCK);
        let blocks = starts.map(|start| (start, BLOCK.min(points.len() - start)));
        let none = [[i32::MAX, i32::MIN]; 2];
        let [[west, east], [south, north]] = blocks
            .clone()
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
        if count == 0 {
            return None;
        }
        let side = self.windows.smallest() / 2.0 / std::f64::consts::SQRT_2;
        // The conversion saturates.
        let sides = self.sizes.map(|size| ((side / size) as u32).max(1));
        let shape = [
            u64::from(east.abs_diff(west) / sides[0]) + 1,
            u64::from(north.abs_diff(south) / sides[1]) + 1,
        ];
        // No more places than points. When there are more cells several share a place,
        // of which one then has its highest, and the others are worth less.
        let places = shape[0].saturating_mul(shape[1]).min(count as u64);
        let highest = Highest {
            min: [west, south],
            sides,
            shape,
            points: (0..places).map(|_| AtomicU32::new(NONE)).collect(),
        };
        blocks.for_each(|(start, len)| {
            if !self.goes_on() {
                return;
            }
            for point in points.iter_block(start, len) {
                let point = (start + point) as u32;
                let value = self.value(point);
                let place = highest.place(highest.cell(self.at(point)));
                // The highest is the same in whatever order they come.
                let _ = place.try_update(Ordering::Relaxed, Ordering::Relaxed, |other| {
                    (other == NONE || !self.excludes(other, point, value)).then_some(point)
                });
            }
        });
        Some(highest)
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

/// The highest point of each cell, or of some that share a place.
struct Highest {
    min: [i32; 2],
    /// The sides of a cell, in steps.
    sides: [u32; 2],
    /// The columns and the rows, at most 2^32.
    shape: [u64; 2],
    points: Vec<AtomicU32>,
}

impl Highest {
    fn cell(&self, at: [i32; 2]) -> [u64; 2] {
        [0, 1].map(|axis| u64::from(at[axis].abs_diff(self.min[axis]) / self.sides[axis]))
    }

    fn place(&self, [col, row]: [u64; 2]) -> &AtomicU32 {
        // Below 2^64, the most cells there are.
        &self.points[((row * self.shape[0] + col) % self.points.len() as u64) as usize]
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
        let excludes = |cell: [u64; 2]| {
            let other = self.place(cell).load(Ordering::Relaxed);
            if other == NONE || !search.excludes(other, point, value) {
                return false;
            }
            let to = search.at(other);
            let [x, y] =
                [0, 1].map(|axis| f64::from(at[axis].abs_diff(to[axis])) * search.sizes[axis]);
            x * x + y * y < limit
        };
        let own = self.cell(at);
        if excludes(own) {
            return true;
        }
        let [cols, rows] = [0, 1]
            .map(|axis| own[axis].saturating_sub(2)..=(own[axis] + 2).min(self.shape[axis] - 1));
        rows.into_iter()
            .any(|row| cols.clone().any(|col| excludes([col, row])))
    }
}

#[cfg(test)]
mod tests;
