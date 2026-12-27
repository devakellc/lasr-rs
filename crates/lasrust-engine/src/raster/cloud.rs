//! What the points of a cloud give to the cells of a raster (FX-10 to FX-15).

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

use lasrust_algo::{Function, Mask, Metric, MetricSet, Sample, StageFilter};
use lasrust_core::flags::{BUFFERED, REMOVED};
use lasrust_core::{Cell, Grid, NODATA, PointCloud};
use rayon::prelude::*;

use super::cells::SPREAD;
use super::{Block, ChunkCells, Layout, Merge, Patch};

/// The points that a thread puts in cells at a time.
const POINTS: usize = 1 << 17;

/// The rows whose cells are computed at a time, for each thread.
const ROWS: usize = 16;

/// The most cells whose values are computed before they go into the patch, but for one
/// row for each thread.
const CELLS: usize = 1 << 20;

/// The metrics of a `rasterize`.
#[derive(Clone, Debug)]
pub struct Metrics {
    names: Vec<String>,
    set: MetricSet,
    streams: bool,
    default: f32,
}

impl Metrics {
    /// These, by the names that the bands get. `streams` says that the raster does
    /// (FX-13). `default` is the value of a cell whose points the filter of the stage
    /// all rejects, for a raster that does not stream (FX-14).
    pub fn new(names: &[String], set: MetricSet, streams: bool, default: Option<f32>) -> Self {
        Self {
            names: names.to_vec(),
            set,
            streams,
            default: default.unwrap_or(NODATA),
        }
    }

    /// Whether the raster streams.
    pub fn streams(&self) -> bool {
        self.streams
    }

    /// The names of the bands.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The bands of a raster on this grid.
    ///
    /// # Errors
    ///
    /// No metric.
    pub fn layout(&self, grid: Grid) -> Result<Layout, lasrust_core::Error> {
        let rule = |metric: &Metric| match metric.function() {
            _ if !self.streams => Merge::First,
            Function::Max => Merge::Max,
            Function::Min => Merge::Min,
            _ => Merge::Count,
        };
        let rules = self.set.metrics().iter().map(rule);
        Layout::new(grid, self.names.iter().cloned().zip(rules))
    }
}

/// The points of a chunk, or of a batch, with what a raster takes of them.
#[derive(Clone, Copy, Debug)]
pub struct Cloud<'a> {
    /// The points, where the stage is.
    pub points: &'a PointCloud,
    /// The filter of the stage.
    pub filter: Option<&'a StageFilter>,
    /// The metrics.
    pub metrics: &'a Metrics,
    /// The cells of the chunk.
    pub cells: &'a ChunkCells,
    /// The bands, on the grid of the cells.
    pub layout: &'a Layout,
}

/// The points that all threads together look at between two questions whether to go on:
/// some tens of milliseconds of work for one.
const ASKED: usize = 1 << 20;

/// Where a point counts: the first of its rows and of its columns, counted from those
/// that lie [`Near::off`] before the block of the chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Placed {
    row: u32,
    col: u32,
    point: u32,
    /// The rows and the columns that it has more than [`Near::least`].
    more: [u8; 2],
}

/// The points by where they count, each once whatever the window.
struct Near {
    /// By row, then by column, then in their order.
    placed: Vec<Placed>,
    least: u32,
    off: u32,
}

/// The bytes of a [`Work`] for each point: its number, its value, and the value once more
/// where they are sorted.
const OF_POINT: u64 = 20;

/// The points that all threads together may have the values of in hand, so that what
/// the cells of a large window need does not grow with the threads.
struct Room {
    of: Mutex<Rest>,
    freed: Condvar,
    /// The points that were looked at.
    looks: AtomicUsize,
}

/// What is left of a [`Room`].
struct Rest {
    points: usize,
    /// Memory that was used for so many points, for the next cell.
    kept: Vec<(usize, Work)>,
}

/// Room for so many points, given back when it is dropped, also by a panic: else the
/// threads that wait for it would wait for ever.
struct Held<'r> {
    room: &'r Room,
    points: usize,
    work: Work,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.room.give(self.points, std::mem::take(&mut self.work));
    }
}

impl Room {
    fn new(points: usize) -> Self {
        Self {
            of: Mutex::new(Rest {
                points,
                kept: Vec::new(),
            }),
            freed: Condvar::new(),
            looks: AtomicUsize::new(0),
        }
    }

    /// Waits for room for so many points, no more than there are in all. Whoever has
    /// room gives it back without waiting for another thread.
    fn take(&self, points: usize) -> Held<'_> {
        let rest = self.of.lock().unwrap_or_else(PoisonError::into_inner);
        let rest = self.freed.wait_while(rest, |rest| rest.points < points);
        let mut rest = rest.unwrap_or_else(PoisonError::into_inner);
        rest.points -= points;
        let work = rest.kept.pop().map(|(_, work)| work).unwrap_or_default();
        // The memory that waits and that in use are of no more points than there are.
        while rest.kept.iter().map(|(of, _)| of).sum::<usize>() > rest.points {
            rest.kept.pop();
        }
        drop(rest);
        Held {
            room: self,
            points,
            work,
        }
    }

    fn give(&self, points: usize, work: Work) {
        let mut rest = self.of.lock().unwrap_or_else(PoisonError::into_inner);
        rest.points += points;
        rest.kept.push((points, work));
        drop(rest);
        self.freed.notify_all();
    }
}

impl Cloud<'_> {
    /// The points that pass the filter.
    fn passing(&self) -> Mask {
        let filter = self.filter.filter(|filter| !filter.is_empty());
        match filter {
            Some(filter) => filter.evaluate(self.points),
            None => Mask::all(self.points.len()),
        }
    }

    /// The patches of a raster that streams, one for each part of the points, on the
    /// pool of rayon. The cells say whether those of the buffer count: not in a merged
    /// raster, but for that of queries (DM-32), and in a file of the chunk (DM-33). No
    /// patch is larger than one of the single cells of its points.
    pub fn streamed(&self) -> Vec<Patch> {
        let gone = match self.cells.takes_buffer() {
            true => REMOVED,
            false => BUFFERED | REMOVED,
        };
        let passing = self.passing();
        let flags = self.points.flags();
        let part = |part: usize| {
            let from = part * POINTS;
            let to = self.points.len().min(from + POINTS);
            self.of_part(from..to, |i| flags[i] & gone == 0 && passing.contains(i))
        };
        let parts = (0..self.points.len().div_ceil(POINTS)).into_par_iter();
        parts.filter_map(part).collect()
    }

    /// The cells of a window beyond the aligned region of its query that are the query's:
    /// a point of it lies in them, on an edge of the query, and where the raster streams
    /// such points give them the value of the first band, that of the raster of the run.
    /// Each comes once. `all` are the patches of the window.
    pub fn beyond(&self, all: &[Patch]) -> Vec<Cell> {
        if !self.cells.has_region() {
            return Vec::new();
        }
        let passing = self.passing();
        let flags = self.points.flags();
        let bands = self.metrics.set.metrics();
        let values = bands[0].operand().of(self.points);
        let part = |part: usize| {
            let points = part * POINTS..self.points.len().min((part + 1) * POINTS);
            let mut found = Vec::new();
            self.points.for_each_place(points, |i, x, y| {
                if flags[i] & REMOVED == 0 && passing.contains(i) {
                    let cell = self.cells.beyond(x, y);
                    found.extend(cell.map(|cell| (cell, values.point(i) as f32)));
                }
            });
            found
        };
        let parts = (0..self.points.len().div_ceil(POINTS)).into_par_iter();
        let found: Vec<(Cell, f32)> = parts.flat_map_iter(part).collect();
        let cells: Vec<Cell> = found.iter().map(|&(cell, _)| cell).collect();
        let empty = || Patch::of_cells(self.layout, cells.clone());
        let mut own = empty();
        if self.metrics.streams() {
            for &(cell, value) in &found {
                if let Some(slot) = own.slot(cell) {
                    own.add(0, slot, value);
                }
            }
            let of_window = all.iter().fold(empty(), |mut to, patch| {
                to.absorb(self.layout, patch);
                to
            });
            let pairs = own.bits(0).iter().zip(of_window.bits(0));
            let is_own: Vec<bool> = pairs.map(|(own, all)| own == all).collect();
            return own.which(&is_own);
        }
        let count = own.bits(0).len();
        own.which(&vec![true; count])
    }

    fn of_part(&self, points: Range<usize>, counts: impl Fn(usize) -> bool) -> Option<Patch> {
        let bands = self.metrics.set.metrics();
        // Every metric that streams is one of Z (FX-13).
        let values = bands[0].operand().of(self.points);
        let mut placed = Vec::with_capacity(points.len());
        let mut hull: Option<[u32; 4]> = None;
        self.points.for_each_place(points, |i, x, y| {
            if !counts(i) {
                return;
            }
            if !self.cells.takes(self.points.is_buffered(i), x, y) {
                return;
            }
            let cell = self.cells.cell(x, y);
            if let Some(cell) = cell.filter(|&cell| self.cells.query_of(cell).is_some()) {
                placed.push((cell, values.point(i) as f32));
                let Cell { row, col } = cell;
                let [top, bottom, left, right] = hull.unwrap_or([row, row, col, col]);
                hull = Some([top.min(row), bottom.max(row), left.min(col), right.max(col)]);
            }
        });
        let [top, bottom, left, right] = hull?;
        let block = Block {
            rows: top..bottom + 1,
            cols: left..right + 1,
        };
        let cells = || placed.iter().map(|&(cell, _)| cell).collect();
        let mut patch = self.patch(block, placed.len() as u64, cells);
        for &(cell, value) in &placed {
            if let Some(slot) = patch.slot(cell) {
                for band in 0..bands.len() {
                    patch.add(band, slot, value);
                }
            }
        }
        Some(patch)
    }

    /// The smaller of the patch of a block and that of so many cells.
    fn patch(&self, block: Block, count: u64, cells: impl FnOnce() -> Vec<Cell>) -> Patch {
        if Patch::bytes_of_cells(self.layout, count) < Patch::bytes_of_block(self.layout, &block) {
            Patch::of_cells(self.layout, cells())
        } else {
            Patch::of_block(self.layout, block)
        }
    }

    /// The patch of a raster that does not stream, of all points, those of the buffer
    /// included (DM-32), on the pool of rayon. `check` is asked whether to go on, by
    /// several threads and as often as they have done some work.
    ///
    /// The cells that hold a large part of the points take memory for no more points than
    /// there are, all threads together, and for those that fit in `spare` bytes: with
    /// more, more of these cells are computed at once.
    ///
    /// # Errors
    ///
    /// That of `check`.
    pub fn whole<E: Send>(
        &self,
        spare: u64,
        check: impl Fn() -> Result<(), E> + Sync,
    ) -> Result<Patch, E> {
        let (near, met_cells) = self.near(&check)?;
        check()?;
        let all = self.cells.block();
        let cells = || {
            let of = |of: &Placed| {
                let along = |first: u32, more: u8, block: &Range<u32>| {
                    let end = first.saturating_add(near.least + u32::from(more));
                    let within = |at: u32| at.saturating_sub(near.off).min(block.len() as u32);
                    block.start + within(first)..block.start + within(end)
                };
                let block = Block {
                    rows: along(of.row, of.more[0], &all.rows),
                    cols: along(of.col, of.more[1], &all.cols),
                };
                block.cells()
            };
            near.placed.par_iter().flat_map_iter(of).collect()
        };
        let mut patch = self.patch(all.clone(), met_cells, cells);
        let passing = self.passing();
        let more = usize::try_from(spare / OF_POINT).unwrap_or(usize::MAX);
        let room = Room::new(self.points.len().saturating_add(more));
        let threads = rayon::current_num_threads();
        let wide = CELLS / all.cols.len().max(1);
        let at_once = wide.clamp(threads, ROWS * threads) as u32;
        // Rows without points between those that have some are passed over.
        let mut next = near.first_row(0, all);
        while next < all.rows.end {
            let end = all.rows.end.min(next.saturating_add(at_once));
            let rows = (next..end).into_par_iter();
            let made = rows.map_init(Work::default, |work, row| {
                self.row(row, &near, &passing, &room, &check, work)
            });
            for made in made.collect::<Result<Vec<_>, E>>()? {
                let bands = self.layout.bands().len();
                for (cell, values) in made.cells.iter().zip(made.values.chunks(bands)) {
                    if let Some(slot) = patch.slot(*cell) {
                        for (band, &value) in values.iter().enumerate() {
                            patch.add(band, slot, value);
                        }
                    }
                }
                for cell in made.defaults {
                    if let Some(slot) = patch.slot(cell) {
                        patch.set_default(slot);
                    }
                }
            }
            check()?;
            next = near.first_row(end - all.rows.start, all);
        }
        Ok(patch)
    }

    /// The points by where they count, and in how many cells they do together.
    fn near<E: Send>(&self, check: &(impl Fn() -> Result<(), E> + Sync)) -> Result<(Near, u64), E> {
        const NONE: Placed = Placed {
            row: u32::MAX,
            col: u32::MAX,
            point: u32::MAX,
            more: [0; 2],
        };
        let least = self.cells.least_met();
        let off = least.saturating_add(SPREAD);
        let all = self.cells.block();
        let mut placed = vec![NONE; self.points.len()];
        let of_parts = placed.par_chunks_mut(POINTS).enumerate();
        let met_cells = of_parts.map(|(number, placed)| {
            let first = number * POINTS;
            let points = first..first + placed.len();
            let mut met_cells = 0_u64;
            check()?;
            self.points.for_each_place(points, |i, x, y| {
                let Some([rows, cols]) = self.cells.met(x, y) else {
                    return;
                };
                // It meets the block, so that it begins no more than `off` before.
                let from = |[first, _]: [i64; 2], of: &Range<u32>| {
                    (first - i64::from(of.start) + i64::from(off)) as u32
                };
                let more = |[first, last]: [i64; 2]| (last - first + 1 - i64::from(least)) as u8;
                placed[i - first] = Placed {
                    row: from(rows, &all.rows),
                    col: from(cols, &all.cols),
                    point: i as u32,
                    more: [more(rows), more(cols)],
                };
                let within = |[first, last]: [i64; 2], of: &Range<u32>| {
                    let end = (last + 1).min(of.end.into());
                    (end - first.max(of.start.into())) as u64
                };
                met_cells += within(rows, &all.rows) * within(cols, &all.cols);
            });
            Ok(met_cells)
        });
        let met_cells = met_cells.try_reduce(|| 0, |a, b| Ok(a + b))?;
        placed.par_sort_unstable();
        placed.truncate(placed.partition_point(|placed| *placed != NONE));
        Ok((Near { placed, least, off }, met_cells))
    }

    /// The cells of a row that have points.
    fn row<E>(
        &self,
        row: u32,
        near: &Near,
        passing: &Mask,
        room: &Room,
        check: &(impl Fn() -> Result<(), E> + Sync),
        work: &mut Work,
    ) -> Result<Row, E> {
        let all = self.cells.block();
        let metrics = self.metrics.set.metrics();
        let values = metrics.iter().map(|m| m.operand().of(self.points));
        let values: Vec<_> = values.collect();
        let (least, off, most) = (near.least, near.off, near.least + SPREAD);
        // The points that begin in this row or in one before from which they can reach
        // it, row by row, and of each those that can reach the column.
        let at_row = row - all.rows.start + off;
        let rows = near.rows(at_row.saturating_sub(most - 1), at_row);
        let mut lines: Vec<(&[Placed], usize, usize)> = near.placed[rows]
            .chunk_by(|a, b| a.row == b.row)
            .map(|line| (line, 0, 0))
            .collect();
        let mut made = Row::default();
        let has_default = self.metrics.default != NODATA && self.cells.yields();
        let end = all.cols.len() as u32 + off;
        let mut next = off;
        while next < end {
            let at = next;
            let mut count = 0;
            for (line, from, to) in &mut lines {
                *to += line[*to..].iter().take_while(|p| p.col <= at).count();
                let gone = line[*from..*to].iter();
                *from += gone.take_while(|p| p.col + most <= at).count();
                count += *to - *from;
            }
            if count == 0 {
                // The next column in which a point begins.
                let later = lines.iter().filter_map(|(line, _, to)| line.get(*to));
                next = later.map(|p| p.col).min().unwrap_or(end);
                continue;
            }
            next += 1;
            let cell = Cell {
                row,
                col: all.cols.start + (at - off),
            };
            if self.cells.rank(cell).is_none() {
                continue;
            }
            // It may wrap.
            let looks = room.looks.fetch_add(count, Ordering::Relaxed);
            if looks / ASKED != looks.wrapping_add(count) / ASKED {
                check()?;
            }
            let is_large = count > self.points.len() / (4 * rayon::current_num_threads());
            let mut large = is_large.then(|| room.take(count));
            let work = large.as_mut().map_or(&mut *work, |held| &mut held.work);
            let reaches = |p: &&Placed| {
                at_row - p.row < least + u32::from(p.more[0])
                    && at - p.col < least + u32::from(p.more[1])
            };
            let met = lines.iter().flat_map(|&(line, from, to)| &line[from..to]);
            work.points.clear();
            work.points.extend(met.filter(reaches).map(|p| p.point));
            let is_buffered = |&point: &u32| self.points.is_buffered(point as usize);
            let is_none = self.cells.of_core() && work.points.iter().all(is_buffered);
            if !work.points.is_empty() && !is_none {
                // In their order (EN-21).
                work.points.sort_unstable();
                made.cells.push(cell);
                let passes = |&point: &u32| passing.contains(point as usize);
                if has_default && !work.points.iter().any(passes) {
                    made.defaults.push(cell);
                }
                self.evaluate(passing, work, &mut made.values, |metric, point| {
                    values[metric].point(point)
                });
            }
        }
        Ok(made)
    }

    /// The values of the bands for the points of a cell, of which `value` gives that of
    /// the attribute of a metric.
    fn evaluate(
        &self,
        passing: &Mask,
        work: &mut Work,
        made: &mut Vec<f32>,
        value: impl Fn(usize, usize) -> f64,
    ) {
        let Work { points, sample, .. } = work;
        let mut before = None;
        for (number, metric) in self.metrics.set.metrics().iter().enumerate() {
            // The sample keeps what metrics of one attribute share.
            if before != Some(metric.operand()) {
                sample.clear();
                let kept = points.iter().map(|&point| point as usize);
                for point in kept.filter(|&point| passing.contains(point)) {
                    sample.push(value(number, point));
                }
                before = Some(metric.operand());
            }
            made.push(if sample.is_empty() {
                self.metrics.default
            } else {
                sample.evaluate(metric.function()).unwrap_or(NODATA)
            });
        }
    }
}

impl Near {
    /// The places of the points that begin in a row between these two, both included.
    fn rows(&self, first: u32, last: u32) -> Range<usize> {
        let from = self.placed.partition_point(|p| p.row < first);
        let len = self.placed[from..].partition_point(|p| p.row <= last);
        from..from + len
    }

    /// The first row of a block that a point can reach, from this number of rows on; the
    /// end of the block when there is none.
    fn first_row(&self, number: u32, all: &Block) -> u32 {
        let (at, most) = (number + self.off, self.least + SPREAD);
        let from = self.placed.partition_point(|p| p.row + most <= at);
        self.placed.get(from).map_or(all.rows.end, |p| {
            all.rows.start + p.row.saturating_sub(self.off).max(number)
        })
    }
}

/// The cells of a row that have points.
#[derive(Debug, Default)]
struct Row {
    cells: Vec<Cell>,
    /// Of each cell, those of its bands.
    values: Vec<f32>,
    /// Those of the cells whose values are the default, where that has to be told.
    defaults: Vec<Cell>,
}

/// What a thread needs for a row, kept for the next one.
#[derive(Debug, Default)]
struct Work {
    /// The points of a cell.
    points: Vec<u32>,
    sample: Sample,
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::time::Duration;

    use super::super::MergedCells;
    use super::super::tests::{chunks, cloud_of};
    use super::*;

    /// A panic at a cell that holds room gives the room back: the threads that wait for
    /// it end, and with them the run.
    #[test]
    #[cfg_attr(miri, ignore = "it takes too long")]
    fn a_panic_gives_the_room_back() {
        let rows = |threads: usize| {
            let chunks = chunks(&[[0.0, 0.0, 20.0, 20.0]]);
            let merged = MergedCells::new(&chunks, 1.0, 41.0, false).unwrap();
            let cells = merged.of(&chunks.get(0).unwrap()).unwrap();
            let names = ["z_mean".to_owned()];
            let metrics = Metrics::new(&names, MetricSet::parse(&names).unwrap(), false, None);
            let places: Vec<_> = (0..200).map(|i| [f64::from(i) / 10.0; 2]).collect();
            let points = cloud_of(&places);
            let cloud = Cloud {
                points: &points,
                filter: None,
                metrics: &metrics,
                cells: &cells,
                layout: &metrics.layout(*merged.grid()).unwrap(),
            };
            let check = || Ok::<_, ()>(());
            let (near, _) = cloud.near(&check).unwrap();
            // Whether the last point passes cannot be asked: every cell has it.
            let (passing, room) = (Mask::all(199), Room::new(200));
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
            let ended = catch_unwind(AssertUnwindSafe(|| {
                pool.build().unwrap().install(|| {
                    cells.block().rows.clone().into_par_iter().for_each(|row| {
                        let mut work = Work::default();
                        let made = cloud.row(row, &near, &passing, &room, &check, &mut work);
                        assert!(made.is_ok());
                    });
                });
            }));
            assert!(ended.is_err());
            assert_eq!(room.of.into_inner().unwrap().points, 200);
        };
        for threads in [1, 4] {
            let (done, wait) = std::sync::mpsc::channel();
            let run = std::thread::spawn(move || {
                rows(threads);
                done.send(()).unwrap();
            });
            let ended = wait.recv_timeout(Duration::from_secs(60));
            assert!(
                ended.is_ok(),
                "{threads} threads: {ended:?}, {}",
                run.is_finished()
            );
        }
    }
}
