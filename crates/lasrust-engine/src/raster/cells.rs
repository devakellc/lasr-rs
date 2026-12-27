//! The cells of a chunk: where its points count and which it writes (DM-27,
//! DM-29 to DM-31, DM-33, FX-15).

use std::ops::Range;
use std::sync::Arc;

use lasrust_core::{BoundingBox, Cell, Error, Grid};
use lasrust_io::las::Region;

use super::complete::Complete;

use lasrust_algo::Motion;

use crate::pipeline::{Area, Query};
use crate::plan::{Buffer, Chunk, Chunks, Core, Earlier, Share};

use super::gaps;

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

    /// By how many rows or columns this one goes beyond another, on the side where it does
    /// most.
    fn beyond(&self, other: &Self) -> u32 {
        if self.is_empty() || other.is_empty() {
            return 0;
        }
        let along = |a: &Range<u32>, b: &Range<u32>| {
            let (before, behind) = (b.start.saturating_sub(a.start), a.end.saturating_sub(b.end));
            before.max(behind)
        };
        along(&self.rows, &other.rows).max(along(&self.cols, &other.cols))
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

/// Where stages have moved the points before they come to a raster (ST-14, ST-42).
///
/// Such a raster is made in a run of one chunk alone (D251). Its grid is that over the
/// box around the moved region, and only cells with a point of the core are written:
/// the box holds places beside the region, where points of the buffer lie.
#[derive(Clone, Debug)]
pub struct Moved {
    motion: Motion,
    heights: [f64; 2],
    rounded: f64,
}

impl Moved {
    /// By this motion, with the lowest and the highest Z of the points before, which
    /// matter where it tilts them. `rounded` is how far the rounding to the steps of the
    /// coordinates may have moved a point besides, out of the box around the others.
    pub fn new(motion: impl Into<Motion>, heights: [f64; 2], rounded: f64) -> Self {
        Self {
            motion: motion.into(),
            heights,
            rounded,
        }
    }

    /// How far beyond an outer edge of a raster a point is still on it.
    fn near(moved: Option<&Self>, res: f64) -> f64 {
        let rounded = moved.map_or(0.0, |moved| moved.rounded);
        (ON_THE_EDGE * res).max(rounded.min(0.5 * res))
    }

    /// The box around what lies in this one before.
    ///
    /// # Errors
    ///
    /// A box that is none any more: the numbers are too large.
    pub fn around(&self, b: &BoundingBox) -> Result<BoundingBox, Error> {
        let [z0, z1] = self.heights;
        let [low, high] = self
            .motion
            .bounds([b.xmin(), b.ymin(), z0], [b.xmax(), b.ymax(), z1]);
        BoundingBox::new(low[0], low[1], high[0], high[1])
    }
}

fn moved_by(moved: Option<&Moved>, b: &BoundingBox) -> Result<BoundingBox, Error> {
    moved.map_or(Ok(*b), |moved| moved.around(b))
}

/// A box with `by` more on each side.
pub(crate) fn grown(b: &BoundingBox, by: f64) -> Result<BoundingBox, Error> {
    BoundingBox::new(b.xmin() - by, b.ymin() - by, b.xmax() + by, b.ymax() + by)
}

/// The cells of a merged raster.
#[derive(Clone, Debug)]
pub struct MergedCells {
    grid: Grid,
    /// The box that the grid is over.
    bounds: BoundingBox,
    /// The same before the points were moved.
    unmoved_bounds: BoundingBox,
    /// That of the catalog, where it was read.
    catalog: BoundingBox,
    /// The grid of a run without queries: that over the whole catalog. `None` when
    /// there is none of so many cells.
    of_catalog: Option<Grid>,
    moved: Option<Moved>,
    /// Whether the chunks are those of queries, beyond which there are points.
    by_query: bool,
    /// `h` of FX-15; 0 without a window.
    half: f64,
    /// The cells beyond its region that a chunk writes, for a filter of cells
    /// ([`Self::reaching`]).
    reached: Option<u32>,
    /// The regions of `noprocess` sources, in which it writes none of these (D383).
    left_out: Vec<Block>,
    buffer: Buffer,
    /// That of the pieces of a file that is run alone (D452).
    of_pieces: Buffer,
    independent: bool,
    /// Whether there are several chunks, the pieces of one that was split taken as one.
    has_several: bool,
}

impl MergedCells {
    /// Those of a run over the file of a chunk alone, with `independent_files`: what later
    /// stages of the chunk see is this raster (D442), in which a point on the last line is
    /// in the last row or column, wherever the raster of the run ends.
    fn alone(&self, chunk: &Chunk) -> Result<Option<Self>, Error> {
        let Some(core) = chunk.core().bounds().filter(|_| self.independent) else {
            return Ok(None);
        };
        let file = chunk.piece().map_or(core, |piece| piece.whole);
        let bounds = moved_by(self.moved.as_ref(), &file)?;
        let grid = Grid::aligned(&bounds, self.grid.resolution())?;
        Ok(Some(Self {
            grid,
            bounds,
            unmoved_bounds: file,
            catalog: file,
            of_catalog: Some(grid),
            buffer: match chunk.piece() {
                Some(_) => self.of_pieces,
                None => self.buffer,
            },
            independent: false,
            has_several: false,
            ..self.clone()
        }))
    }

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
        Self::behind(chunks, None, res, window, independent_files)
    }

    /// The same, for points that a matrix has moved.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn behind(
        chunks: &Chunks,
        moved: Option<Moved>,
        res: f64,
        window: f64,
        independent_files: bool,
    ) -> Result<Self, Error> {
        let bounds = moved_by(moved.as_ref(), &chunks.raster_bounds())?;
        let grid = Grid::aligned(&bounds, res)?;
        let of_catalog = match chunks.by_query() {
            true => moved_by(moved.as_ref(), chunks.catalog())
                .and_then(|catalog| Grid::aligned(&catalog, res))
                .ok(),
            false => Some(grid),
        };
        Ok(Self {
            grid,
            bounds,
            of_catalog,
            unmoved_bounds: chunks.raster_bounds(),
            catalog: *chunks.catalog(),
            moved,
            by_query: chunks.by_query(),
            half: half(res, window),
            reached: None,
            left_out: Vec::new(),
            buffer: chunks.buffer(),
            of_pieces: chunks.buffer_of_pieces().unwrap_or(chunks.buffer()),
            independent: independent_files,
            has_several: chunks.has_several(),
        })
    }

    /// Whether the metrics that stream take the points of the buffer too, and each query
    /// for itself (DM-32): with queries, which no neighbour completes, and a buffer. Behind
    /// a matrix only cells with a point of the core are written, and which these are a
    /// batch does not know.
    fn takes_buffer(&self) -> bool {
        self.by_query && self.moved.is_none() && self.buffer.width() > 0.0
    }

    /// Whether a cell of a metric that streams is that of one query, so that the store of
    /// the raster has to know of which ([`Layout::of_queries`](super::Layout::of_queries)).
    pub fn tells_queries(&self) -> bool {
        self.takes_buffer() && self.has_several
    }

    /// The same, of a stage that makes them of the cells of another raster (ST-21, ST-22),
    /// and whose chunks write so many more around their regions, for those that lie in the
    /// region of no chunk (DM-30): [`gap`](Self::gap) says how many are needed. The region
    /// is here the whole block around its cells: a corner in which it can have no point
    /// can have a value of the other raster. With queries or `independent_files` none are written, and none
    /// in the region of a `noprocess` source (D383).
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn reaching(self, cells: u32, chunks: &Chunks) -> Result<Self, Error> {
        let left_out: Result<_, Error> = chunks.not_asked().map(|b| self.region(&b)).collect();
        Ok(Self {
            reached: Some(cells),
            left_out: left_out?,
            ..self
        })
    }

    /// How many cells around their regions the chunks have to write so that together
    /// they write every cell that can have a value: one that is `reach` cells or less from
    /// a cell in which a point of a chunk counts, the window of these cells included. The
    /// regions of `noprocess` sources need none (D383).
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn gap(&self, chunks: &Chunks, reach: u32) -> Result<u32, Error> {
        if self.independent || self.by_query {
            return Ok(0);
        }
        let mut blocks = self.regions(chunks)?;
        let mut of_window = 0;
        if self.half > 0.0 {
            // The cells of D142: a point on a line can count one farther than `half` says.
            for (core, region) in self.cores(chunks).zip(&blocks) {
                of_window = of_window.max(square(&self.grid, self.half, &core?).beyond(region));
            }
        }
        for bounds in chunks.not_asked() {
            blocks.push(self.region(&bounds)?);
        }
        let size = [self.grid.nrows(), self.grid.ncols()];
        Ok(gaps::gap(&blocks, size, reach.saturating_add(of_window)))
    }

    /// The boxes of the core regions of the chunks that have one.
    fn cores(&self, chunks: &Chunks) -> impl Iterator<Item = Result<BoundingBox, Error>> {
        let cores = chunks.iter().filter_map(|chunk| chunk.core().bounds());
        cores.map(|core| moved_by(self.moved.as_ref(), &core))
    }

    /// The cells of a region: those of its box aligned and what DM-29 gives to the box.
    fn region(&self, core: &BoundingBox) -> Result<Block, Error> {
        let aligned = Grid::aligned(core, self.grid.resolution())?;
        Ok(block_of(&self.grid, &aligned).around(&self.closed(core)))
    }

    /// The cells of a raster without a window that lie in no gap between files: those of the
    /// aligned region of each chunk and of each `noprocess` source, which gives its points
    /// to the others (D440), and with [`Beyond::Points`] those that DM-29 gives to its box,
    /// which a corner of the block around both can be beside.
    pub(super) fn covered(&self, chunks: &Chunks, beyond: Beyond) -> Result<Vec<Block>, Error> {
        let mut all = Vec::new();
        let not_asked = chunks
            .not_asked()
            .map(|b| moved_by(self.moved.as_ref(), &b));
        for core in self.cores(chunks).chain(not_asked) {
            let core = core?;
            let aligned = Grid::aligned(&core, self.grid.resolution())?;
            all.push(block_of(&self.grid, &aligned));
            if beyond == Beyond::Points {
                all.push(self.closed(&core));
            }
        }
        all.dedup();
        Ok(all)
    }

    /// The cells of the regions of the chunks.
    fn regions(&self, chunks: &Chunks) -> Result<Vec<Block>, Error> {
        self.cores(chunks).map(|core| self.region(&core?)).collect()
    }

    /// The grid of the raster, whatever the chunks.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// How far the window of a point reaches beyond half a cell, `h` of FX-15; 0 without
    /// a window.
    pub(crate) fn half(&self) -> f64 {
        self.half
    }

    /// Those of a chunk of the run.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`] for its core region.
    pub fn of(&self, chunk: &Chunk) -> Result<ChunkCells, Error> {
        let grid = self.grid;
        let (mut parts, mut hull) = (Parts::default(), Block::default());
        let is_moved = self.moved.is_some();
        if let Some(core) = chunk.core().bounds() {
            let core = moved_by(self.moved.as_ref(), &core)?;
            parts = self.parts(chunk, &core)?;
            hull = parts.hull();
            if !is_moved && matches!(chunk.core(), Core::Disc { .. }) {
                // Its points can fall in these, which it writes only where a
                // metric streams.
                parts.closed = Block::default();
            }
        }
        let taken = match self.takes_buffer() {
            true => Taken::Read(chunk.share()),
            false => Taken::Core(Earlier::default()),
        };
        Ok(ChunkCells {
            place: chunk.place(),
            yields: self.has_several && (self.independent || self.by_query),
            query_index: if self.tells_queries() {
                chunk.index()
            } else {
                0
            },
            taken,
            grid,
            frame: grid,
            origin: [0; 2],
            edge: Edge::Closed,
            half: self.half,
            near: Moved::near(self.moved.as_ref(), grid.resolution()),
            of_core: is_moved,
            query: self.query(chunk),
            whole: None,
            beside: None,
            hull,
            parts,
            ranked: self.independent,
            mask: match is_moved {
                true => None,
                false => Mask::of(chunk, self.buffer, &grid)?,
            },
        })
    }

    /// The query of a chunk, in the coordinates that its points still have.
    fn query(&self, chunk: &Chunk) -> Option<Region> {
        let query = chunk.query().filter(|_| self.moved.is_none());
        query.map(|query| region(&query))
    }

    /// The grid on which the windows of the chunks count their cells
    /// ([`around`](Self::around)): that of the raster, or with queries one with the
    /// buffer around it, where there are points too, and more cells than any window has.
    /// With `independent_files` each has one of its own, which is no larger.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn window_grid(&self) -> Result<Grid, Error> {
        let res = self.grid.resolution();
        Grid::aligned_with_margin(&self.bounds, res, self.beyond()?)
    }

    /// The cells that the grid of the windows has more on each side: those of the buffer,
    /// one for the points on the last line of a query, which are in the cell beyond it,
    /// and one that no window has, since there are points beyond every one.
    fn beyond(&self) -> Result<u32, Error> {
        match self.by_query {
            true => Ok(self.margin_around(&self.unmoved_bounds)?.saturating_add(2)),
            false => Ok(0),
        }
    }

    /// The cells for the buffer on each side of a region (DM-30), given by the box in
    /// which it was read.
    fn margin_around(&self, region: &BoundingBox) -> Result<u32, Error> {
        let (res, width) = (self.grid.resolution(), self.buffer.width());
        let Some(moved) = &self.moved else {
            return Ok(margin(self.buffer, res));
        };
        let (inner, outer) = (moved.around(region)?, moved.around(&grown(region, width)?)?);
        let most = [
            inner.xmin() - outer.xmin(),
            inner.ymin() - outer.ymin(),
            outer.xmax() - inner.xmax(),
            outer.ymax() - inner.ymax(),
        ];
        Ok((most.into_iter().fold(0.0, f64::max) / res).ceil() as u32)
    }

    /// The window of a chunk (DM-30): the cells of its aligned core region and of the
    /// buffer around it, where later stages of the chunk look up what this one made
    /// (EN-32), and those in which its core points fall. They hold the points of the
    /// buffer too, and no mask blanks them.
    ///
    /// Its cells are counted on the [`window_grid`](Self::window_grid), and a point is in
    /// the cell that a run without queries puts it in: the last line of a query is no
    /// edge (DM-29). With `independent_files` both are those of a run over the file of the
    /// chunk alone, whose rows and columns begin there (D442).
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn around(&self, chunk: &Chunk) -> Result<ChunkCells, Error> {
        if let Some(alone) = self.alone(chunk)? {
            return alone.around(chunk);
        }
        let grid = self.window_grid()?;
        let frame = self.of_catalog.unwrap_or(self.grid);
        let edge = match (self.by_query, &self.of_catalog) {
            (false, _) => Edge::Closed,
            (true, Some(_)) => Edge::Folded,
            (true, None) => Edge::Open,
        };
        let mut cells = ChunkCells {
            place: chunk.place(),
            yields: false,
            query_index: 0,
            taken: Taken::All,
            grid,
            frame,
            origin: origin_in(&grid, &frame),
            edge,
            half: self.half,
            near: Moved::near(self.moved.as_ref(), grid.resolution()),
            of_core: false,
            query: None,
            whole: self.whole(chunk, &grid)?,
            beside: None,
            hull: Block::default(),
            parts: Parts::default(),
            ranked: false,
            mask: None,
        };
        let Some(region) = chunk.core().bounds() else {
            return Ok(cells);
        };
        let core = moved_by(self.moved.as_ref(), &region)?;
        let margin = i64::from(self.margin_around(&region)?);
        let aligned = Grid::aligned(&core, grid.resolution())?;
        let [row, col] = origin_in(&grid, &aligned);
        let ends = |first: i64, count: u32| {
            [
                first.saturating_sub(margin),
                first.saturating_add(i64::from(count) - 1 + margin),
            ]
        };
        let mut hull = Block::clipped(
            &grid,
            ends(row, aligned.nrows()),
            ends(col, aligned.ncols()),
        );
        // Rows and columns never fall towards the south and the east.
        let first = cells.cell(core.xmin(), core.ymax());
        let last = cells.cell(core.xmax(), core.ymin());
        if let (Some(first), Some(last)) = (first, last) {
            hull = hull.around(&Block {
                rows: first.row..last.row + 1,
                cols: first.col..last.col + 1,
            });
        }
        cells.parts.aligned = hull.clone();
        cells.hull = hull;
        Ok(cells)
    }

    /// The query that a chunk is, or was cut from, and the cells of its aligned region
    /// in the grid of the windows. `None` without a query.
    fn whole(&self, chunk: &Chunk, grid: &Grid) -> Result<Option<(Region, Block)>, Error> {
        let core = chunk.core().bounds();
        let (Some(core), Some(query)) = (core, self.query(chunk)) else {
            return Ok(None);
        };
        let region = chunk.piece().map_or(core, |piece| piece.whole);
        let aligned = Grid::aligned(&region, grid.resolution())?;
        Ok(Some((query, block_of(grid, &aligned))))
    }

    /// The cells of the [window](Self::around) of a chunk that have every point which
    /// they would have in a run of one chunk. The outermost ones may lack some, and where
    /// files are read alone without a buffer those where other files are. With
    /// `independent_files` they are those of a run over the file alone: none lacks any but
    /// around the pieces that it was cut into, beyond their buffer.
    ///
    /// `reach` is how far around a cell the points lie that its value goes by, beside
    /// those that count in it: 0 for `rasterize`.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn complete(&self, chunks: &Chunks, chunk: &Chunk, reach: f64) -> Result<Complete, Error> {
        if let Some(alone) = self.alone(chunk)? {
            if chunk.piece().is_none() {
                return Ok(Complete::from(&alone.around(chunk)?.hull));
            }
            return alone.complete_with(chunks, chunk, reach, Vec::new());
        }
        // Not further out than its cells may need.
        let around = self.half + reach + 2.0 * self.grid.resolution();
        let unread = chunks.unread(chunk, around);
        self.complete_with(chunks, chunk, reach, unread)
    }

    /// The same where these files, near the chunk, were not read.
    fn complete_with(
        &self,
        chunks: &Chunks,
        chunk: &Chunk,
        reach: f64,
        unread: Vec<BoundingBox>,
    ) -> Result<Complete, Error> {
        let window = self.around(chunk)?;
        let (all, grid) = (window.hull, window.grid);
        let Some(core) = chunk.core().bounds() else {
            return Ok(Complete::from(&all));
        };
        // Not further out than its points are kept (DM-23), which is a little more than
        // the need of a stage.
        let width = self.buffer.reach() - reach;
        // Beyond this box there is no point to miss but in the files that were not read.
        let of = match chunks.by_file_alone() {
            true => chunk.piece().map_or(core, |piece| piece.whole),
            false => self.catalog,
        };
        let around = self.half + reach;
        let known = [
            [core.xmin() - width, core.ymin() - width],
            [core.xmax() + width, core.ymax() + width],
        ];
        let mut open = [
            known[0][0] <= of.xmin(),
            known[0][1] <= of.ymin(),
            known[1][0] >= of.xmax(),
            known[1][1] >= of.ymax(),
        ];
        if let Core::Disc { x, y, radius } = chunk.core() {
            let disc = [x, y, radius + width];
            if self.moved.is_none() {
                return Ok(Complete::in_disc(all, &grid, around, of, disc));
            }
            open = [is_in_disc(edges(&of), disc); 4];
        }
        let clip = chunk.clip();
        if self.moved.is_some() {
            // The region is no box along the rows.
            let is_known = open == [true; 4] && unread.is_empty() && clip.is_none();
            return Ok(Complete::from(&if is_known {
                all
            } else {
                Block::default()
            }));
        }
        let res = grid.resolution();
        // The cells of which no point lies beyond two places. A point as near before a
        // line as `snap` allows is in the cell after it, so the first cell needs all of
        // that distance; at the end it would cost the last cell of a chunk whose buffer
        // ends on a line. The square of a window has no `snap`, and a point on its end
        // counts. Half of the distance is above any rounding.
        let within = |[low, high]: [f64; 2], [open_low, open_high]: [bool; 2], of: &Range<u32>| {
            let half = self.half / res;
            let near = 0.5 * ON_THE_EDGE;
            let first = match (open_low, half > 0.0) {
                (true, _) => of.start,
                (false, true) => (low + half + near).ceil().max(0.0) as u32,
                (false, false) => (low + ON_THE_EDGE).ceil().max(0.0) as u32,
            };
            let end = match (open_high, half > 0.0) {
                (true, _) => of.end,
                (false, true) => (high - half - near).floor().max(0.0) as u32,
                (false, false) => (high + near).floor().max(0.0) as u32,
            };
            let first = first.clamp(of.start, of.end);
            first..end.clamp(first, of.end)
        };
        let [low, high] = known;
        let rows = [(grid.ymax() - high[1]) / res, (grid.ymax() - low[1]) / res];
        let cols = [(low[0] - grid.xmin()) / res, (high[0] - grid.xmin()) / res];
        let block = Block {
            rows: within(rows, [open[3], open[1]], &all.rows),
            cols: within(cols, [open[0], open[2]], &all.cols),
        };
        if let Some(clip) = clip {
            // The files that a query touches are all read.
            let clip = clip.with_reach(width);
            return Ok(Complete::in_area(block, &grid, around, of, clip));
        }
        Ok(Complete::beside(block, &grid, around, self.catalog, unread))
    }

    /// The cells of the merged raster that DM-29 gives to the points of a closed box.
    fn closed(&self, core: &BoundingBox) -> Block {
        let grid = &self.grid;
        // Rows and columns never fall towards the south and the east, so the
        // points of the closed box are in the cells between those of its corners.
        let corner = |x: f64, y: f64| {
            let x = x.clamp(grid.xmin(), grid.xmax());
            let y = y.clamp(grid.ymin(), grid.ymax());
            grid.cell(x, y)
        };
        let first = corner(core.xmin(), core.ymax());
        let last = corner(core.xmax(), core.ymin());
        match (first, last) {
            (Some(first), Some(last)) => Block {
                rows: first.row..last.row + 1,
                cols: first.col..last.col + 1,
            },
            _ => Block::default(),
        }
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
        parts.closed = self.closed(core);
        if self.half > 0.0 && !self.independent && chunk.query().is_none() {
            parts.reached = square(grid, self.half, core);
        }
        let is_alone = self.independent || self.moved.is_some() || chunk.query().is_some();
        if let Some(by) = self.reached.filter(|_| !is_alone) {
            let of = parts.aligned.around(&parts.closed);
            let ends = |r: &Range<u32>| {
                let by = i64::from(by);
                [i64::from(r.start) - by, i64::from(r.end) - 1 + by]
            };
            if !of.is_empty() {
                parts.reached = Block::clipped(grid, ends(&of.rows), ends(&of.cols));
                let left_out = self.left_out.iter().map(|b| b.shared(&parts.reached));
                parts.left_out = left_out.filter(|b| !b.is_empty()).collect();
            }
        }
        Ok(parts)
    }
}

/// What a chunk writes in the row or the column beyond its aligned region, when an edge
/// of the region lies on the line before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beyond {
    /// Its cells: a point on that edge is in one of them (DM-29).
    Points,
    /// None: a value is that of the centre of its cell, which lies in no region.
    Nothing,
}

/// The cells of rasters that are written one file per chunk (DM-33).
#[derive(Clone, Debug)]
pub struct FileCells {
    moved: Option<Moved>,
    res: f64,
    half: f64,
    buffer: Buffer,
}

impl FileCells {
    /// Those of resolution `res` and window `window`, for chunks with this
    /// buffer, that of the run ([`Chunks::buffer`]).
    pub fn new(buffer: Buffer, res: f64, window: f64) -> Self {
        Self {
            moved: None,
            res,
            half: half(res, window),
            buffer,
        }
    }

    /// The same, for points that a matrix has moved.
    #[must_use]
    pub fn behind(self, moved: Option<Moved>) -> Self {
        Self { moved, ..self }
    }

    /// The side of a cell.
    pub(crate) fn resolution(&self) -> f64 {
        self.res
    }

    /// The core region of a chunk, where its points are.
    fn core(&self, chunk: &Chunk) -> Result<Option<BoundingBox>, Error> {
        let core = chunk.core().bounds();
        let core = core.map(|core| moved_by(self.moved.as_ref(), &core));
        core.transpose()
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
        let core = self.core(chunk)?;
        core.map(|core| Grid::aligned(&core, self.res)).transpose()
    }

    /// The cells of a chunk on the grid of its file; `None` when it has none.
    /// Its points, core and buffer, are placed on the window that lasR gives
    /// the chunk, with its cells for the buffer, and a cell of the buffer is
    /// none of the file. A point on an edge of the file is in its last row or column
    /// all the same, unless the file of one of `others` has the cell beyond and its
    /// chunk reads the point (DM-29): the chunks around this one that read the points of
    /// each other.
    ///
    /// # Errors
    ///
    /// Those of [`Grid::aligned`].
    pub fn of(&self, chunk: &Chunk, others: &[Chunk]) -> Result<Option<ChunkCells>, Error> {
        let (Some(grid), Some(core)) = (self.grid(chunk)?, self.core(chunk)?) else {
            return Ok(None);
        };
        let margin = margin(self.buffer, self.res);
        let all = Block {
            rows: 0..grid.nrows(),
            cols: 0..grid.ncols(),
        };
        let beside = |other: &Chunk| -> Result<Option<Beside>, Error> {
            let (Some(grid), Some(core)) = (self.grid(other)?, self.core(other)?) else {
                return Ok(None);
            };
            Ok(Some(Beside {
                cells: Region::Rectangle(BoundingBox::new(
                    grid.xmin(),
                    grid.ymin(),
                    grid.xmax(),
                    grid.ymax(),
                )?),
                reads: Region::Rectangle(grown(&core, self.buffer.width())?),
            }))
        };
        // Without cells for the buffer the edges are those of the window.
        let around = (margin > 0).then(|| others.iter().filter_map(|o| beside(o).transpose()));
        let query = chunk.query().filter(|_| self.moved.is_none());
        Ok(Some(ChunkCells {
            place: chunk.place(),
            yields: false,
            query_index: 0,
            taken: Taken::All,
            grid,
            frame: Grid::aligned_with_margin(&core, self.res, margin)?,
            origin: [-i64::from(margin); 2],
            edge: Edge::Closed,
            half: self.half,
            near: Moved::near(self.moved.as_ref(), grid.resolution()),
            of_core: self.moved.is_some(),
            // Without cells for the buffer every point on an edge is one of the file.
            query: query.filter(|_| margin > 0).map(|query| region(&query)),
            whole: None,
            beside: around.map(Iterator::collect).transpose()?,
            hull: all.clone(),
            parts: Parts {
                aligned: all,
                ..Parts::default()
            },
            ranked: false,
            mask: match self.moved {
                Some(_) => None,
                None => Mask::of(chunk, self.buffer, &grid)?,
            },
        }))
    }
}

/// What becomes of a point on or beyond the edges of the grid on which points are placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    /// One on the last line is in the last row or column, and one beyond in no cell.
    Closed,
    /// One on the last line too, and one beyond is in a cell of the rows and columns that
    /// go on: the window of a query can reach beyond the catalog.
    Folded,
    /// The rows and columns go on for all.
    Open,
}

/// The file of a chunk beside another.
#[derive(Clone, Copy, Debug)]
struct Beside {
    /// The box of its cells.
    cells: Region,
    /// That in which the chunk reads points.
    reads: Region,
}

/// Which points a metric that streams takes, and in which cells.
#[derive(Clone, Debug)]
enum Taken {
    /// Those of the core that none of these queries owns, in every cell (DM-32).
    Core(Earlier),
    /// All that the chunk read, in every cell: a file of the chunk (DM-33), or the window
    /// for later stages.
    All,
    /// All that the chunk of a query read, but of the buffer of a piece only those that no
    /// other piece takes, in the cells that the chunk writes for the other metrics. Those
    /// of a piece hold all cells of the query that such a point can lie in: it is beside
    /// the piece, in its rows or in its columns, or beyond a corner of both.
    Read(Option<Share>),
}

/// The cells of a chunk in a raster.
#[derive(Clone, Debug)]
pub struct ChunkCells {
    place: usize,
    /// Whether another chunk can have a value where this one has a default (D428): not where
    /// chunks agree on the points of a cell.
    yields: bool,
    /// The query whose value a cell of a metric that streams takes, or 0 when the values of
    /// all chunks are put together.
    query_index: usize,
    taken: Taken,
    /// The raster that is written.
    grid: Grid,
    /// The grid on which points are placed: that of the raster, for a file of the
    /// chunk its window with cells more on each side, and for a window with queries
    /// that over the catalog.
    frame: Grid,
    /// The row and the column of `grid` where `frame` begins.
    origin: [i64; 2],
    edge: Edge,
    half: f64,
    /// How far beyond an outer edge of the raster a point is still on it.
    near: f64,
    of_core: bool,
    /// The query of the chunk, the whole one.
    query: Option<Region>,
    /// In a window, the whole query and the cells of its aligned region: there the last
    /// line of a query is no edge.
    whole: Option<(Region, Block)>,
    /// For a file whose window has cells for the buffer, the files around it.
    beside: Option<Vec<Beside>>,
    /// Around every cell that it writes.
    hull: Block,
    parts: Parts,
    /// Whether the ranks count.
    ranked: bool,
    mask: Option<Mask>,
}

impl ChunkCells {
    /// The same, for a metric that streams, where a point that several queries own counts
    /// for the first of them alone (D403): `chunks` are those of the run, and `takes` says
    /// by its place whether one gets to the raster and is not stopped (D424). It changes
    /// nothing where only one query gives a cell its value ([`query_of`](Self::query_of)).
    /// Behind a matrix, where a point no longer lies in the query that owns it, a run has
    /// one chunk (D251).
    #[must_use]
    pub fn counted_once(
        mut self,
        chunks: &Chunks,
        chunk: &Chunk,
        takes: impl Fn(usize) -> bool,
    ) -> Self {
        if let Taken::Core(earlier) = &mut self.taken {
            *earlier = chunks.earlier(chunk, takes);
        }
        self
    }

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
        if !self.parts.contains(cell) || self.is_blank(cell) {
            return None;
        }
        Some(if self.ranked && !self.parts.aligned.contains(cell) {
            Rank::Edge
        } else {
            Rank::Core
        })
    }

    /// How the chunk writes a cell for a metric that streams, in a merged raster: the
    /// number of the query that the value is of, and the one with the lowest wins
    /// (DM-32). It is 0 where the values of all chunks are put together. `None` when it
    /// does not write the cell (DM-30, DM-31).
    pub fn query_of(&self, cell: Cell) -> Option<usize> {
        let is_written = match &self.taken {
            Taken::Read(_) => self.parts.contains(cell),
            Taken::Core(_) | Taken::All => true,
        };
        (is_written && !self.is_blank(cell)).then_some(self.query_index)
    }

    /// Whether its defaults have to be marked, as those that give way to the value of
    /// another chunk (D428): with `independent_files` or several queries, whose chunks do
    /// not read the same points of a cell. The store takes more memory with them.
    pub(super) fn yields(&self) -> bool {
        self.yields
    }

    /// Whether a metric that streams takes the points of the buffer.
    pub(super) fn takes_buffer(&self) -> bool {
        !self.of_core && !matches!(self.taken, Taken::Core(_))
    }

    /// Whether a metric that streams takes a point, by the coordinates that its source
    /// gives; one of the buffer only where it takes [any](Self::takes_buffer).
    #[inline]
    pub(super) fn takes(&self, is_buffered: bool, x: f64, y: f64) -> bool {
        match &self.taken {
            Taken::Read(Some(share)) => !is_buffered || share.holds(x, y),
            Taken::Core(earlier) => earlier.is_empty() || !earlier.own(x, y),
            Taken::Read(None) | Taken::All => true,
        }
    }

    /// Whether a cell is one of the aligned core region of the chunk, or of the window
    /// that later stages see.
    pub fn is_aligned(&self, cell: Cell) -> bool {
        self.parts.aligned.contains(cell)
    }

    /// Whether the mask of a circle or of an area blanks a cell (DM-31).
    pub fn is_blank(&self, cell: Cell) -> bool {
        self.mask.as_ref().is_some_and(|mask| mask.blanks(cell))
    }

    /// The cell that a point counts in, without a window (DM-29), by the
    /// coordinates that its source gives
    /// ([`PointCloud::for_each_place`](lasrust_core::PointCloud::for_each_place)).
    /// `None` when it is outside the raster. The chunk need not write the cell.
    ///
    /// A point on the last line of the raster is in the last row or column, but
    /// with queries in none when it does not lie in that of the chunk.
    #[inline]
    pub fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        let frame = &self.frame;
        let is_beside = self.query.is_some_and(|query| !query.contains(x, y));
        let is_open = is_beside || self.edge == Edge::Open;
        let on = || {
            let x = onto(x, frame.xmin(), frame.xmax(), self.near);
            let y = onto(y, frame.ymin(), frame.ymax(), self.near);
            frame.cell(x, y)
        };
        let [row, col] = match if is_open { None } else { on() } {
            Some(cell) => [i64::from(cell.row), i64::from(cell.col)],
            None if is_open || self.edge == Edge::Folded => {
                // Saturates.
                frame.row_and_column(x, y).map(|at| at as i64)
            }
            None => return None,
        };
        let [row, col] = match &self.beside {
            Some(files) if !is_beside => self.onto_file(files, [x, y], [row, col])?,
            _ => [row, col],
        };
        let on_grid = |at: i64, origin: i64, count: u32| {
            let at = at.saturating_add(origin);
            u32::try_from(at).ok().filter(|&at| at < count)
        };
        Some(Cell {
            row: on_grid(row, self.origin[0], self.grid.nrows())?,
            col: on_grid(col, self.origin[1], self.grid.ncols())?,
        })
    }

    /// The row and the column of `frame` for a point of the window of a file: those that
    /// it has there, but on an edge of the file the last ones of the file, where no other
    /// file has the cell beyond. `None` when another has it.
    fn onto_file(&self, files: &[Beside], [x, y]: [f64; 2], at: [i64; 2]) -> Option<[i64; 2]> {
        let (grid, near) = (&self.grid, self.near);
        let first = -self.origin[0];
        let onto = |at: i64, count: u32, is_on: [bool; 2]| {
            let last = first + i64::from(count) - 1;
            match is_on {
                [true, _] if at == first - 1 => first,
                [_, true] if at == last + 1 => last,
                _ => at,
            }
        };
        let [row, col] = at;
        let is_on = [grid.ymax() + near > y, y > grid.ymin() - near];
        let row_onto = onto(row, grid.nrows(), is_on);
        let is_on = [x > grid.xmin() - near, grid.xmax() + near > x];
        let col_onto = onto(col, grid.ncols(), is_on);
        if [row_onto, col_onto] == at {
            return Some(at);
        }
        let res = grid.resolution();
        let has = |[row, col]: [i64; 2]| {
            let centre = |at: i64| (at as f64 + 0.5) * res;
            let (east, north) = (
                self.frame.xmin() + centre(col),
                self.frame.ymax() - centre(row),
            );
            let of = |file: &Beside| file.cells.contains(east, north) && file.reads.contains(x, y);
            files.iter().any(of)
        };
        // A point on the outer edge of all files, and on a line between two of them, is in
        // the last column of the one that has its row.
        let beyond = [at, [row, col_onto], [row_onto, col]];
        let is_ours = beyond
            .iter()
            .all(|&at| at == [row_onto, col_onto] || !has(at));
        is_ours.then_some([row_onto, col_onto])
    }

    /// The cell of a point of the query that lies in one beyond the aligned region of the
    /// query, as one on a south or an east edge can. `None` for any other, and for cells
    /// that are not those of a window.
    #[inline]
    pub(super) fn beyond(&self, x: f64, y: f64) -> Option<Cell> {
        let (query, whole) = self.whole.as_ref()?;
        let cell = query.contains(x, y).then(|| self.cell(x, y)).flatten();
        cell.filter(|&cell| self.hull.contains(cell) && !whole.contains(cell))
    }

    /// Whether these are the cells of the window of a query.
    pub(crate) fn has_region(&self) -> bool {
        self.whole.is_some()
    }

    /// Whether a cell of a window is one of the aligned region of the query; so is every
    /// one without a query.
    pub(crate) fn is_of_region(&self, cell: Cell) -> bool {
        self.whole
            .as_ref()
            .is_none_or(|(_, whole)| whole.contains(cell))
    }

    /// The cells that a point counts in with a window larger than a cell: those
    /// that the square around it meets (FX-15), without those outside
    /// [`block`](Self::block).
    pub fn window(&self, x: f64, y: f64) -> Block {
        let Ok(point) = BoundingBox::new(x, y, x, y) else {
            return Block::default();
        };
        let [rows, cols] = self.on_grid(square_of(&self.frame, self.half, &point));
        Block::clipped(&self.grid, rows, cols).shared(&self.hull)
    }

    /// Rows and columns of `frame` as `grid` counts them.
    fn on_grid(&self, [rows, cols]: [[i64; 2]; 2]) -> [[i64; 2]; 2] {
        let [row, col] = self.origin;
        [
            rows.map(|at| at.saturating_add(row)),
            cols.map(|at| at.saturating_add(col)),
        ]
    }

    /// Whether the chunk writes only the cells that a point of its core counts in,
    /// whatever the metric: where a matrix has moved the points ([`Moved`]).
    pub fn of_core(&self) -> bool {
        self.of_core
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
        let ends = self.on_grid(square_of(&self.frame, self.half, &point));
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
    /// Those that the window of a point in this box can reach (D142), or a filter of
    /// cells (D356).
    reached: Block,
    /// The blocks of `reached` that it does not write (D383).
    left_out: Vec<Block>,
}

impl Parts {
    fn contains(&self, cell: Cell) -> bool {
        let is_left_out = || self.left_out.iter().any(|b| b.contains(cell));
        self.aligned.contains(cell)
            || self.closed.contains(cell)
            || self.reached.contains(cell) && !is_left_out()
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

/// West, south, east, north.
fn edges(b: &BoundingBox) -> [f64; 4] {
    [b.xmin(), b.ymin(), b.xmax(), b.ymax()]
}

/// Whether a disc holds a box, by its corners.
pub(super) fn is_in_disc([west, south, east, north]: [f64; 4], [x, y, radius]: [f64; 3]) -> bool {
    let dx = (x - west).max(east - x);
    let dy = (y - south).max(north - y);
    radius >= 0.0 && dx * dx + dy * dy <= radius * radius
}

fn region(query: &Query) -> Region {
    match *query {
        Query::Circle { x, y, radius } => Region::Circle { x, y, radius },
        Query::Rectangle(b) => Region::Rectangle(b),
    }
}

/// The mask of a query (DM-31).
#[derive(Clone, Debug)]
enum Mask {
    Disc(DiscMask),
    /// The cells of a grid whose centres lie beside an area (ST-41).
    Area(Arc<Area>, Grid),
}

impl Mask {
    /// That of a chunk; `None` for one that has none, or whose buffer has no cell.
    fn of(chunk: &Chunk, buffer: Buffer, grid: &Grid) -> Result<Option<Self>, Error> {
        if let Some(clip) = chunk.clip() {
            let has_buffer = margin(buffer, grid.resolution()) > 0;
            return Ok(has_buffer.then_some(Self::Area(clip.area, *grid)));
        }
        Ok(DiscMask::of(chunk, buffer, grid)?.map(Self::Disc))
    }

    fn blanks(&self, cell: Cell) -> bool {
        match self {
            Self::Disc(disc) => disc.blanks(cell),
            Self::Area(area, grid) => {
                let [x, y] = grid.centre(cell);
                !area.contains(x, y)
            }
        }
    }
}

/// The mask of a circle.
#[derive(Clone, Copy, Debug)]
struct DiscMask {
    /// Where the window of the whole circle, without its buffer, begins in the
    /// grid.
    row: i64,
    col: i64,
    nrows: u32,
    ncols: u32,
}

impl DiscMask {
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
