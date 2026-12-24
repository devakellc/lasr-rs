//! The cells of a chunk: where its points count and which it writes (DM-27,
//! DM-29 to DM-31, DM-33, FX-15).

use std::ops::Range;

use lasr_core::{BoundingBox, Cell, Error, Grid};
use lasr_io::las::Region;

use crate::pipeline::Query;
use crate::plan::{Buffer, Chunk, Chunks, Core};

/// How far beyond an outer edge of a raster, in cells, a point is still on it:
/// what `snap` allows at every other line (DM-29, V287).
const ON_THE_EDGE: f64 = 1e-6;

/// How many cells the window of one point can meet along a row more than that of
/// another: one by where it lies in its cell, and one by the rounding at each end.
pub(super) const SPREAD: u32 = 3;

/// The most cells along a row or a column that a point is taken to count in: more than
/// a block of cells whose values are computed has, of which such a point meets all from
/// one side on.
const MOST_MET: u32 = 1 << 29;

/// A rectangle of cells of a grid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    /// Its rows, from the north.
    pub rows: Range<u32>,
    /// Its columns, from the west.
    pub cols: Range<u32>,
}

impl Block {
    /// The cells of a grid between two rows and two columns, all included,
    /// which may lie beyond it.
    fn clipped(grid: &Grid, rows: [i64; 2], cols: [i64; 2]) -> Self {
        let clip = |[first, last]: [i64; 2], count: u32| {
            let count = i64::from(count);
            // Both within the grid, so within u32.
            let start = first.clamp(0, count) as u32;
            let end = last.saturating_add(1).clamp(0, count) as u32;
            start..end.max(start)
        };
        Self {
            rows: clip(rows, grid.nrows()),
            cols: clip(cols, grid.ncols()),
        }
    }

    /// Whether it has no cell.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() || self.cols.is_empty()
    }

    /// The number of its cells.
    pub fn len(&self) -> u64 {
        self.rows.len() as u64 * self.cols.len() as u64
    }

    /// Whether a cell is one of them.
    pub fn contains(&self, cell: Cell) -> bool {
        self.rows.contains(&cell.row) && self.cols.contains(&cell.col)
    }

    /// Its cells, row by row.
    pub fn cells(&self) -> impl Iterator<Item = Cell> + use<> {
        let cols = self.cols.clone();
        self.rows
            .clone()
            .flat_map(move |row| cols.clone().map(move |col| Cell { row, col }))
    }

    /// The smallest one that holds both.
    fn around(&self, other: &Self) -> Self {
        if self.is_empty() {
            return other.clone();
        }
        if other.is_empty() {
            return self.clone();
        }
        let both = |a: &Range<u32>, b: &Range<u32>| a.start.min(b.start)..a.end.max(b.end);
        Self {
            rows: both(&self.rows, &other.rows),
            cols: both(&self.cols, &other.cols),
        }
    }

    /// The cells of both.
    pub fn shared(&self, other: &Self) -> Self {
        let both = |a: &Range<u32>, b: &Range<u32>| {
            let start = a.start.max(b.start);
            start..a.end.min(b.end).max(start)
        };
        Self {
            rows: both(&self.rows, &other.rows),
            cols: both(&self.cols, &other.cols),
        }
    }
}

/// How much the value of a chunk counts in a cell that several write, for a
/// metric that does not stream (DM-32). The lower one wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// The chunk has every point of the cell that a chunk of the run can have,
    /// or, with `independent_files`, the cell is of its aligned core region.
    Core,
    /// With `independent_files`, a cell that only the closed box of its core
    /// region adds: it can hold a few points of the edge only.
    Edge,
}

/// The cells of a merged raster.
#[derive(Clone, Copy, Debug)]
pub struct MergedCells {
    grid: Grid,
    /// `h` of FX-15; 0 without a window.
    half: f64,
    buffer: Buffer,
    independent: bool,
}

impl MergedCells {
    /// The cells of a raster of resolution `res` and window `window` over the
    /// chunks of a run (DM-27); with `independent_files`, chunks read no
    /// neighbour (DM-30).
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn new(
        chunks: &Chunks,
        res: f64,
        window: f64,
        independent_files: bool,
    ) -> Result<Self, Error> {
        Ok(Self {
            grid: Grid::aligned(&chunks.raster_bounds(), res)?,
            half: half(res, window),
            buffer: chunks.buffer(),
            independent: independent_files,
        })
    }

    /// The grid of the raster, whatever the chunks.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// Those of a chunk of the run.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`] for its core region.
    pub fn of(&self, chunk: &Chunk) -> Result<ChunkCells, Error> {
        let grid = self.grid;
        let (mut parts, mut hull) = (Parts::default(), Block::default());
        if let Some(core) = chunk.core().bounds() {
            parts = self.parts(chunk, &core)?;
            hull = parts.hull();
            if matches!(chunk.core(), Core::Disc { .. }) {
                // Its points can fall in these, which it writes only where a
                // metric streams.
                parts.closed = Block::default();
            }
        }
        Ok(ChunkCells {
            place: chunk.place(),
            grid,
            frame: grid,
            margin: 0,
            half: self.half,
            query: chunk.query().map(|query| region(&query)),
            hull,
            parts,
            ranked: self.independent,
            mask: Mask::of(chunk, self.buffer, &grid)?,
        })
    }

    /// The cells that a chunk of this core region writes (DM-30). A piece of a
    /// rectangle (EN-12) needs no more: it has no part that a window reaches, and
    /// the cells of the two others are among those of the rectangle, since no
    /// edge that lies further in is aligned, or put in a cell, further out.
    fn parts(&self, chunk: &Chunk, core: &BoundingBox) -> Result<Parts, Error> {
        let grid = &self.grid;
        let mut parts = Parts {
            aligned: block_of(grid, &Grid::aligned(core, grid.resolution())?),
            ..Parts::default()
        };
        // Rows and columns never fall towards the south and the east, so the
        // points of the closed box are in the cells between those of its corners.
        let corner = |x: f64, y: f64| {
            let x = x.clamp(grid.xmin(), grid.xmax());
            let y = y.clamp(grid.ymin(), grid.ymax());
            grid.cell(x, y)
        };
        let first = corner(core.xmin(), core.ymax());
        let last = corner(core.xmax(), core.ymin());
        if let (Some(first), Some(last)) = (first, last) {
            parts.closed = Block {
                rows: first.row..last.row + 1,
                cols: first.col..last.col + 1,
            };
        }
        if self.half > 0.0 && !self.independent && chunk.query().is_none() {
            parts.reached = square(grid, self.half, core);
        }
        Ok(parts)
    }
}

/// The cells of rasters that are written one file per chunk (DM-33).
#[derive(Clone, Copy, Debug)]
pub struct FileCells {
    res: f64,
    half: f64,
    buffer: Buffer,
}

impl FileCells {
    /// Those of resolution `res` and window `window`, for chunks with this
    /// buffer, that of the run ([`Chunks::buffer`]).
    pub fn new(buffer: Buffer, res: f64, window: f64) -> Self {
        Self {
            res,
            half: half(res, window),
            buffer,
        }
    }

    /// The grid of the file of a chunk, its aligned core region. `None` for a
    /// chunk whose core region is empty, which has no file (EN-46). Every other
    /// chunk has one, also without a point, so that these grids, in the order of
    /// the chunks, are those of the files that a VRT lists (IO-58, V34).
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn grid(&self, chunk: &Chunk) -> Result<Option<Grid>, Error> {
        let core = chunk.core().bounds();
        core.map(|core| Grid::aligned(&core, self.res)).transpose()
    }

    /// The cells of a chunk on the grid of its file; `None` when it has none.
    /// Its points, core and buffer, are placed on the window that lasR gives
    /// the chunk, with its cells for the buffer, and a cell of the buffer is
    /// none of the file.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn of(&self, chunk: &Chunk) -> Result<Option<ChunkCells>, Error> {
        let (Some(grid), Some(core)) = (self.grid(chunk)?, chunk.core().bounds()) else {
            return Ok(None);
        };
        let margin = margin(self.buffer, self.res);
        let all = Block {
            rows: 0..grid.nrows(),
            cols: 0..grid.ncols(),
        };
        Ok(Some(ChunkCells {
            place: chunk.place(),
            grid,
            frame: Grid::aligned_with_margin(&core, self.res, margin)?,
            margin,
            half: self.half,
            query: None,
            hull: all.clone(),
            parts: Parts {
                aligned: all,
                ..Parts::default()
            },
            ranked: false,
            mask: Mask::of(chunk, self.buffer, &grid)?,
        }))
    }
}

/// The cells of a chunk in a raster.
#[derive(Clone, Debug)]
pub struct ChunkCells {
    place: usize,
    /// The raster that is written.
    grid: Grid,
    /// The grid on which points are placed: that of the raster, or for a file
    /// of the chunk its window with `margin` cells more on each side.
    frame: Grid,
    margin: u32,
    half: f64,
    /// The query of the chunk, the whole one, for a merged raster.
    query: Option<Region>,
    /// Around every cell that it writes.
    hull: Block,
    parts: Parts,
    /// Whether the ranks count.
    ranked: bool,
    mask: Option<Mask>,
}

impl ChunkCells {
    /// The grid of the raster: the whole one, or that of the file of the chunk.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// The place of the chunk in the order of the chunks.
    pub fn place(&self) -> usize {
        self.place
    }

    /// What a chunk needs room for: a block that holds every cell that
    /// [`rank`](Self::rank) accepts and those of all points in the closed box of
    /// the core region, and few others. Empty for a chunk whose core region is.
    ///
    /// A core point outside the box that its source declares (DM-24) can lie
    /// beside it, in a cell of the raster that a metric that streams counts it
    /// in: only a [`Patch::of_cells`](super::Patch::of_cells) has that cell.
    pub fn block(&self) -> &Block {
        &self.hull
    }

    /// How the chunk writes a cell for a metric that does not stream, or for any
    /// metric in a file of its own; `None` when it does not (DM-30, DM-31).
    pub fn rank(&self, cell: Cell) -> Option<Rank> {
        let written = self.parts.blocks().iter().any(|b| b.contains(cell));
        if !written || self.is_blank(cell) {
            return None;
        }
        Some(if self.ranked && !self.parts.aligned.contains(cell) {
            Rank::Edge
        } else {
            Rank::Core
        })
    }

    /// Whether the mask of a circle blanks a cell (DM-31): the only cells that a
    /// metric that streams does not write in a merged raster (DM-30).
    pub fn is_blank(&self, cell: Cell) -> bool {
        self.mask.is_some_and(|mask| mask.blanks(cell))
    }

    /// The cell that a point counts in, without a window (DM-29), by the
    /// coordinates that its source gives
    /// ([`PointCloud::for_each_place`](lasr_core::PointCloud::for_each_place)).
    /// `None` when it is outside the raster. The chunk need not write the cell.
    ///
    /// A point on the last line of the raster is in the last row or column, but
    /// with queries in none when it does not lie in that of the chunk.
    #[inline]
    pub fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        let frame = &self.frame;
        let is_beside = self.query.is_some_and(|query| !query.contains(x, y));
        let cell = if is_beside {
            let [row, col] = frame.row_and_column(x, y);
            let holds = |at: f64, count: u32| at >= 0.0 && at < f64::from(count);
            if !(holds(row, frame.nrows()) && holds(col, frame.ncols())) {
                return None;
            }
            // Whole numbers within u32.
            let (row, col) = (row as u32, col as u32);
            Cell { row, col }
        } else {
            let near = ON_THE_EDGE * frame.resolution();
            let x = onto(x, frame.xmin(), frame.xmax(), near);
            let y = onto(y, frame.ymin(), frame.ymax(), near);
            frame.cell(x, y)?
        };
        let cell = Cell {
            row: cell.row.checked_sub(self.margin)?,
            col: cell.col.checked_sub(self.margin)?,
        };
        (cell.row < self.grid.nrows() && cell.col < self.grid.ncols()).then_some(cell)
    }

    /// The cells that a point counts in with a window larger than a cell: those
    /// that the square around it meets (FX-15), without those outside
    /// [`block`](Self::block).
    pub fn window(&self, x: f64, y: f64) -> Block {
        let Ok(point) = BoundingBox::new(x, y, x, y) else {
            return Block::default();
        };
        let [rows, cols] = square_of(&self.frame, self.half, &point);
        let without = |ends: [i64; 2]| ends.map(|v| v.saturating_sub(i64::from(self.margin)));
        Block::clipped(&self.grid, without(rows), without(cols)).shared(&self.hull)
    }

    /// The first and the last row and column of the cells that a point counts in, all
    /// included: its own ([`cell`](Self::cell)), or those of its
    /// [`window`](Self::window), of which some can lie beyond [`block`](Self::block).
    /// `None` when all do.
    #[inline]
    pub(super) fn met(&self, x: f64, y: f64) -> Option<[[i64; 2]; 2]> {
        if !self.has_window() {
            let cell = self.cell(x, y).filter(|&cell| self.hull.contains(cell))?;
            return Some([cell.row, cell.col].map(|at| [i64::from(at); 2]));
        }
        let point = BoundingBox::new(x, y, x, y).ok()?;
        let margin = i64::from(self.margin);
        let ends = square_of(&self.frame, self.half, &point);
        let ends = ends.map(|ends| ends.map(|at| at.saturating_sub(margin)));
        let meets = |[first, last]: [i64; 2], of: &Range<u32>| {
            first < i64::from(of.end) && last >= i64::from(of.start)
        };
        let is_met = meets(ends[0], &self.hull.rows) && meets(ends[1], &self.hull.cols);
        let shown = |[first, last]: [i64; 2], of: &Range<u32>| {
            let most = i64::from(MOST_MET);
            if last - first < most {
                [first, last]
            } else if first >= i64::from(of.start) {
                [first, first + most - 1]
            } else {
                let last = last.min(i64::from(of.end) - 1);
                [last - most + 1, last]
            }
        };
        is_met.then(|| {
            [
                shown(ends[0], &self.hull.rows),
                shown(ends[1], &self.hull.cols),
            ]
        })
    }

    /// Every point counts in at least as many cells along a row, and along a column, and
    /// in no more than [`SPREAD`] others.
    pub(super) fn least_met(&self) -> u32 {
        // Saturates.
        let least = (2.0 * self.half / self.frame.resolution()).floor() as u32;
        least.clamp(1, MOST_MET - SPREAD)
    }

    /// Whether points count in the cells of a window and not in one.
    pub fn has_window(&self) -> bool {
        self.half > 0.0
    }
}

/// A coordinate that lies beyond an edge by no more than `near` is on it.
#[inline]
fn onto(v: f64, low: f64, high: f64, near: f64) -> f64 {
    if v < low && low - v < near {
        low
    } else if v > high && v - high < near {
        high
    } else {
        v
    }
}

/// The cells that a chunk writes (DM-30).
#[derive(Clone, Debug, Default)]
struct Parts {
    /// Those of its aligned core region.
    aligned: Block,
    /// Those that DM-29 gives to the points of its closed box.
    closed: Block,
    /// Those that the window of a point in this box can reach (D142).
    reached: Block,
}

impl Parts {
    fn blocks(&self) -> [&Block; 3] {
        [&self.aligned, &self.closed, &self.reached]
    }

    fn hull(&self) -> Block {
        self.aligned.around(&self.closed).around(&self.reached)
    }
}

/// `h` of FX-15.
fn half(res: f64, window: f64) -> f64 {
    if window > res {
        (window - res) / 2.0
    } else {
        0.0
    }
}

/// The cells that the window of a chunk has more on each side for its buffer
/// (DM-30). Beyond `u32` no grid can be made.
fn margin(buffer: Buffer, res: f64) -> u32 {
    (buffer.width() / res).ceil() as u32
}

/// The first and last rows and columns of the cells that a box grown by `h`
/// meets, without `snap` (FX-15); they can lie beyond the grid.
fn square_of(grid: &Grid, h: f64, b: &BoundingBox) -> [[i64; 2]; 2] {
    let res = grid.resolution();
    let floor = |v: f64| (v / res).floor() as i64;
    [
        [
            floor(grid.ymax() - b.ymax() - h),
            floor(grid.ymax() - b.ymin() + h),
        ],
        [
            floor(b.xmin() - h - grid.xmin()),
            floor(b.xmax() + h - grid.xmin()),
        ],
    ]
}

fn square(grid: &Grid, h: f64, b: &BoundingBox) -> Block {
    let [rows, cols] = square_of(grid, h, b);
    Block::clipped(grid, rows, cols)
}

/// The row and column of `grid` where another grid of its lines begins.
fn origin_in(grid: &Grid, other: &Grid) -> [i64; 2] {
    let res = grid.resolution();
    [
        ((grid.ymax() - other.ymax()) / res).round() as i64,
        ((other.xmin() - grid.xmin()) / res).round() as i64,
    ]
}

/// The cells of `other` in `grid`.
fn block_of(grid: &Grid, other: &Grid) -> Block {
    let [row, col] = origin_in(grid, other);
    let ends = |first: i64, count: u32| [first, first.saturating_add(i64::from(count) - 1)];
    Block::clipped(grid, ends(row, other.nrows()), ends(col, other.ncols()))
}

fn region(query: &Query) -> Region {
    match *query {
        Query::Circle { x, y, radius } => Region::Circle { x, y, radius },
        Query::Rectangle(b) => Region::Rectangle(b),
    }
}

/// The mask of a circle (DM-31).
#[derive(Clone, Copy, Debug)]
struct Mask {
    /// Where the window of the whole circle, without its buffer, begins in the
    /// grid.
    row: i64,
    col: i64,
    nrows: u32,
    ncols: u32,
}

impl Mask {
    /// That of a chunk; `None` for one that has no circle, whose circle is a
    /// rectangle (DM-19), or whose buffer has no cell.
    fn of(chunk: &Chunk, buffer: Buffer, grid: &Grid) -> Result<Option<Self>, Error> {
        let Some(Query::Circle { x, y, radius }) = chunk.query() else {
            return Ok(None);
        };
        if matches!(chunk.core(), Core::Rectangle(_)) || margin(buffer, grid.resolution()) == 0 {
            return Ok(None);
        }
        let around = BoundingBox::new(x - radius, y - radius, x + radius, y + radius)?;
        let window = Grid::aligned(&around, grid.resolution())?;
        let [row, col] = origin_in(grid, &window);
        Ok(Some(Self {
            row,
            col,
            nrows: window.nrows(),
            ncols: window.ncols(),
        }))
    }

    /// In 32 bits, as lasR computes it.
    fn blanks(&self, cell: Cell) -> bool {
        let from =
            |at: u32, first: i64, count: u32| (i64::from(at) - first) as f32 - count as f32 / 2.0;
        let dx = from(cell.col, self.col, self.ncols);
        let dy = from(cell.row, self.row, self.nrows);
        (dx * dx + dy * dy).sqrt() > self.ncols as f32 / 2.0
    }
}
