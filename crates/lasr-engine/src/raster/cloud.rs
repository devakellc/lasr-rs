//! What the points of a cloud give to the cells of a raster (FX-10 to FX-15).

use std::ops::Range;

use lasr_algo::{Function, Mask, Metric, MetricSet, Sample, StageFilter};
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_core::{Cell, Grid, NODATA, PointCloud};
use rayon::prelude::*;

use super::{Block, ChunkCells, Layout, Merge, Patch};

/// The points that a thread puts in cells at a time.
const POINTS: usize = 1 << 17;

/// The rows whose cells are computed at a time, for each thread.
const ROWS: usize = 16;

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
    pub fn layout(&self, grid: Grid) -> Result<Layout, lasr_core::Error> {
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

/// The cells of a point.
#[inline]
fn met(cells: &ChunkCells, x: f64, y: f64) -> Block {
    if cells.has_window() {
        return cells.window(x, y);
    }
    match cells.cell(x, y) {
        Some(Cell { row, col }) => Block {
            rows: row..row + 1,
            cols: col..col + 1,
        },
        None => Block::default(),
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
    /// pool of rayon. `of_core` leaves the points of the buffer out: those of a merged
    /// raster (DM-32), not those of a file of the chunk (DM-33). No patch is larger
    /// than one of the single cells of its points.
    pub fn streamed(&self, of_core: bool) -> Vec<Patch> {
        let of_core = of_core || self.cells.of_core();
        let gone = if of_core { BUFFERED | REMOVED } else { REMOVED };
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
            if let Some(cell) = self.cells.cell(x, y) {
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
    /// included (DM-32), on the pool of rayon. `check` is asked now and then whether to
    /// go on.
    ///
    /// # Errors
    ///
    /// That of `check`.
    pub fn whole<E: Send>(&self, check: impl Fn() -> Result<(), E>) -> Result<Patch, E> {
        let len = self.points.len();
        let parts = || (0..len.div_ceil(POINTS)).into_par_iter();
        let part = |part: usize| part * POINTS..len.min((part + 1) * POINTS);
        // Each point by the first row that it counts in; the last for none.
        const NONE: u32 = u32::MAX;
        let mut by_row = vec![(NONE, 0); len];
        let of_parts = by_row.par_chunks_mut(POINTS).enumerate();
        let counted = of_parts.map(|(number, by_row)| {
            let points = part(number);
            let (first, mut span, mut met_cells) = (points.start, 0, 0);
            self.points.for_each_place(points, |i, x, y| {
                let block = met(self.cells, x, y);
                if !block.is_empty() {
                    by_row[i - first] = (block.rows.start, i as u32);
                    span = span.max(block.rows.end - block.rows.start);
                    met_cells += block.len();
                }
            });
            (span, met_cells)
        });
        let (span, met_cells) = counted.reduce(|| (0, 0), |a, b| (a.0.max(b.0), a.1 + b.1));
        by_row.par_sort_unstable();
        by_row.truncate(by_row.partition_point(|&(row, _)| row != NONE));
        check()?;

        let all = self.cells.block();
        let cells = || {
            let of = |points| {
                let mut cells = Vec::new();
                self.points.for_each_place(points, |_, x, y| {
                    cells.extend(met(self.cells, x, y).cells());
                });
                cells
            };
            parts().flat_map_iter(|number| of(part(number))).collect()
        };
        let mut patch = self.patch(all.clone(), met_cells, cells);
        let passing = self.passing();
        let at_once = ROWS * rayon::current_num_threads();
        // Rows without points between those that have some are passed over.
        let mut next = by_row.first().map_or(all.rows.end, |&(row, _)| row);
        while next < all.rows.end {
            check()?;
            let end = all.rows.end.min(next.saturating_add(at_once as u32));
            let rows = (next..end).into_par_iter();
            let made = rows.map_init(Work::default, |work, row| {
                self.row(row, span, &by_row, &passing, work)
            });
            for (cells, values) in made.collect::<Vec<_>>() {
                let bands = self.layout.bands().len();
                for (cell, values) in cells.iter().zip(values.chunks(bands)) {
                    if let Some(slot) = patch.slot(*cell) {
                        for (band, &value) in values.iter().enumerate() {
                            patch.add(band, slot, value);
                        }
                    }
                }
            }
            let left = by_row.partition_point(|&(row, _)| row.saturating_add(span) <= end);
            next = by_row
                .get(left)
                .map_or(all.rows.end, |&(row, _)| row.max(end));
        }
        Ok(patch)
    }

    /// The cells of a row that have points, with the values of their bands.
    fn row(
        &self,
        row: u32,
        span: u32,
        by_row: &[(u32, u32)],
        passing: &Mask,
        work: &mut Work,
    ) -> (Vec<Cell>, Vec<f32>) {
        let Work { points, sample } = work;
        points.clear();
        let from = by_row.partition_point(|&(first, _)| first.saturating_add(span) <= row);
        let near = by_row[from..]
            .iter()
            .take_while(|&&(first, _)| first <= row);
        for &(_, point) in near {
            let i = point as usize;
            self.points.for_each_place(i..i + 1, |_, x, y| {
                let block = met(self.cells, x, y);
                if block.rows.contains(&row) {
                    points.extend(block.cols.map(|col| (col, point)));
                }
            });
        }
        // The points of a cell in their order (EN-21).
        points.sort_unstable();
        let metrics = self.metrics.set.metrics();
        let values = metrics.iter().map(|m| m.operand().of(self.points));
        let values: Vec<_> = values.collect();
        let (mut cells, mut made) = (Vec::new(), Vec::new());
        for of_cell in points.chunk_by(|a, b| a.0 == b.0) {
            let cell = Cell {
                row,
                col: of_cell[0].0,
            };
            if self.cells.rank(cell).is_none() {
                continue;
            }
            let is_core = |&(_, point): &(u32, u32)| !self.points.is_buffered(point as usize);
            if self.cells.of_core() && !of_cell.iter().any(is_core) {
                continue;
            }
            cells.push(cell);
            let mut before = None;
            for (metric, values) in metrics.iter().zip(&values) {
                // The sample keeps what metrics of one attribute share.
                if before != Some(metric.operand()) {
                    sample.clear();
                    for &(_, point) in of_cell {
                        if passing.contains(point as usize) {
                            sample.push(values.point(point as usize));
                        }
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
        (cells, made)
    }
}

/// What a thread needs for a row, kept for the next one.
#[derive(Debug, Default)]
struct Work {
    /// The column and the index of each point.
    points: Vec<(u32, u32)>,
    sample: Sample,
}
