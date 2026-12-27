//! `region_growing` (ST-32) and `random_walker` (ST-38): the crowns of the trees of an
//! earlier stage in the raster of another, of which `rasterize` writes the cells.
//!
//! The number of a tree is known when all chunks have ended (ST-30). Until then cells hold
//! provisional numbers, in the store of the raster of the run or in a scratch file, and
//! every file is written at the end of the run.

use std::collections::HashSet;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

use lasrust_algo::cells::Cells;
use lasrust_algo::crowns::{self, Parameters, Seed, grow};
use lasrust_algo::walker;
use lasrust_core::{Cell, Grid, NODATA, RasterView, ReadTiles, TILE_CELLS, TILE_SIZE, Tile};
use rayon::prelude::*;

use crate::engine::{Setup, StageChunk};
use crate::output::{OutputError, OutputFiles, OutputPath, ScratchFile};
use crate::pipeline::{ConnectKey, Operation};
use crate::plan::Chunks;
use crate::raster::{Block, ChunkCells, Layout, MergedCells, Patch, Store};
use crate::result::StageResult;
use crate::runner::Error;
use crate::trees::{Finals, MOST_TREES, Numbers, Owners, TooManyTrees, Tree, TreeKey, Trees};

/// What a cell without a crown holds until the end of the run, so that of the chunks that
/// write it the same one decides whether it has a crown and which. Only of chunks that see
/// the same trees: of files that are run alone each has its own, and the crown of a later
/// one wins over none (ST-30, DM-32). Nor in a cell without a height, which says nothing of
/// the crowns there: a query that overlaps can have one.
const NO_CROWN: f32 = -1.0;

/// The label of a cell without a height, beside [`crowns::NONE`] for one without a crown.
const NO_HEIGHT: u32 = crowns::NONE - 1;

type Refusal = Box<dyn std::error::Error + Send + Sync>;

/// How the cells of a crown are found.
enum By {
    /// By `region_growing`.
    Growth(Parameters),
    /// By `random_walker`, in cells with this width and height.
    Walkers(walker::Parameters, [f64; 2]),
}

/// What makes the cells.
pub(super) struct Crowns {
    by: By,
    /// The name of the band, that of the raster in which they grow, as in lasR.
    name: Vec<String>,
    /// Which chunks can own the same tree.
    owners: Owners,
    /// Where the cells of the chunks wait that have a file each, once prepared.
    waiting: Option<Waiting>,
}

/// What a chunk finds.
#[derive(Default)]
pub(super) struct Found {
    /// The provisional numbers of the trees that its cells show.
    pub(super) shown: Vec<u32>,
    /// The trees that it owns and that have no crown.
    pub(super) without: Vec<TreeKey>,
    /// Where its cells wait for its file.
    pub(super) waits_at: Option<u64>,
}

/// The trees of a run without a crown.
#[derive(Default)]
pub(super) struct Without {
    count: u64,
    /// Those of queries, of which several can own a tree. It is one tree (D408).
    known: HashSet<TreeKey>,
}

impl Crowns {
    /// `None` for another stage.
    pub(super) fn new(
        setup: &Setup<'_, '_>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, Refusal> {
        let operation = setup.stage().operation();
        if !operation.makes_crowns() {
            return Ok(None);
        }
        let pipeline = setup.plan().pipeline();
        let from = |key| pipeline.connection(setup.index(), key);
        let (Some(maker), Some(seeds)) = (from(ConnectKey::Connect1), from(ConnectKey::Connect2))
        else {
            return Err(Error::Misused("crowns without a raster or without trees").into());
        };
        // Those of a file are on a grid of the run, as the plan has checked.
        let Some(res) = setup.plan().cell(setup.index()) else {
            return Err(Error::Misused("a raster without cells").into());
        };
        let by = match *operation {
            Operation::RegionGrowing {
                th_tree,
                th_seed,
                th_cr,
                max_cr,
            } => {
                let parameters = Parameters {
                    th_tree,
                    th_seed,
                    th_cr,
                    max_cr,
                };
                parameters.check()?;
                By::Growth(parameters)
            }
            Operation::RandomWalker { parameters } => {
                parameters.check()?;
                By::Walkers(parameters, [res; 2])
            }
            _ => return Ok(None),
        };
        let is_of_layers = matches!(
            pipeline.stages()[seeds].operation(),
            Operation::Multichm { .. }
        );
        let of = match pipeline.connection(seeds, ConnectKey::Connect) {
            // They are of cells, and there is no raster of these.
            None if is_of_layers => None,
            None => Some("the points"),
            Some(of) if of != maker => Some("another raster"),
            Some(_) => None,
        };
        if let Some(of) = of {
            warnings.push(format!(
                "{}: the crowns grow in the raster of `connect1`, but the trees of `connect2` \
                 were found in {of}",
                setup.name()
            ));
        }
        Ok(Some(Self {
            by,
            name: pipeline.bands(setup.index()),
            owners: Owners::of(setup.plan()),
            waiting: None,
        }))
    }

    pub(super) fn names(&self) -> &[String] {
        &self.name
    }

    pub(super) fn result(&self, files: Vec<String>) -> StageResult {
        match self.by {
            By::Growth(_) => StageResult::RegionGrowing(files),
            By::Walkers(..) => StageResult::RandomWalker(files),
        }
    }

    /// The bytes that these cells and trees need, and beside them each thread.
    fn bytes(&self, [ncols, nrows]: [usize; 2], trees: usize) -> [u64; 2] {
        match &self.by {
            By::Growth(_) => [crowns::bytes(ncols.saturating_mul(nrows), trees), 0],
            By::Walkers(parameters, size) => {
                walker::bytes([ncols, nrows], *size, trees, parameters)
            }
        }
    }

    /// The bytes that a chunk needs for the cells of its window, those around its region
    /// included: their heights, what finds the crowns takes, and what the chunk gives; and
    /// those of each thread. What goes by the trees is added when they are known.
    pub(super) fn memory(
        &self,
        chunks: &Chunks,
        windows: &MergedCells,
    ) -> Result<[u64; 2], lasrust_core::Error> {
        let mut most = [0; 2];
        for chunk in chunks.iter() {
            let cells = windows.around(&chunk)?;
            let block = cells.block();
            let [all, of_thread] = self.bytes([block.cols.len(), block.rows.len()], 0);
            let given = block.len().saturating_mul(2 * size_of::<f32>() as u64);
            most = [
                most[0].max(all.saturating_add(given)),
                most[1].max(of_thread),
            ];
        }
        Ok(most)
    }

    /// Creates the file in which cells wait, beside one of the outputs.
    pub(super) fn prepare(
        &mut self,
        files: &OutputFiles,
        beside: &OutputPath,
    ) -> Result<(), OutputError> {
        self.waiting = Some(Waiting {
            file: files.scratch(beside)?,
            end: AtomicU64::new(0),
        });
        Ok(())
    }

    fn waiting(&self) -> Result<&Waiting, Error> {
        let waiting = self.waiting.as_ref();
        waiting.ok_or(Error::Misused("crowns before the run is prepared"))
    }

    /// The crowns in all cells of the window of a chunk.
    pub(super) fn grown<'c>(&self, chunk: &StageChunk<'c>) -> Result<Grown<'c>, Error> {
        let raster = chunk.connected_raster(ConnectKey::Connect1)?;
        let trees: &Trees = chunk.connected(ConnectKey::Connect2)?;
        let trees = trees.all();
        let runner = chunk.runner();
        let cells = [raster.cols().len(), raster.rows().len()];
        let [with, without] = [trees.len(), 0].map(|trees| self.bytes(cells, trees)[0]);
        runner.needs_more(with - without);
        let stop = || runner.is_stopped();
        let crowns = runner.compute(|| self.grow(raster, trees, &stop))??;
        Ok(Grown {
            raster,
            trees,
            crowns,
            no_crown: match self.owners {
                Owners::Files => NODATA,
                Owners::One | Owners::Queries => NO_CROWN,
            },
        })
    }

    fn grow(
        &self,
        raster: &dyn RasterView,
        trees: &[Tree],
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<crowns::Crowns, Error> {
        let (rows, cols) = (raster.rows(), raster.cols());
        let mut heights = vec![NODATA; rows.len() * cols.len()];
        raster.copy_block(0, rows.clone(), cols.clone(), &mut heights);
        let cells = Cells::new(&heights, cols.len(), rows.len(), NODATA)
            .unwrap_or_else(|error| unreachable!("{error}"));
        let x = cols.clone().map(|col| {
            let row = rows.start;
            raster.centre(Cell { row, col })[0]
        });
        let y = rows.clone().map(|row| {
            let col = cols.start;
            raster.centre(Cell { row, col })[1]
        });
        let (x, y): (Vec<_>, Vec<_>) = (x.collect(), y.collect());
        let seeds = trees.iter().map(|tree| {
            // The Z of a top counts, by whatever attribute it is one, as in lasR.
            let [x, y, height] = tree.place;
            let cell = raster.cell(x, y);
            let cell = cell.filter(|cell| rows.contains(&cell.row) && cols.contains(&cell.col));
            Seed {
                x,
                y,
                height,
                cell: cell.map(|cell| Cell {
                    row: cell.row - rows.start,
                    col: cell.col - cols.start,
                }),
            }
        });
        let seeds: Vec<_> = seeds.collect();
        let mut crowns = match &self.by {
            By::Growth(parameters) => {
                let crowns = grow(&cells, [&x, &y], &seeds, parameters, stop);
                crowns.map_err(|error| match error {
                    crowns::Error::Stopped => Error::Stopped,
                    error => Error::Stage(Box::new(error)),
                })?
            }
            By::Walkers(parameters, size) => {
                let crowns = walker::walk(&cells, *size, &seeds, parameters, stop);
                crowns.map_err(|error| match error {
                    walker::Error::Stopped => Error::Stopped,
                    error => Error::Stage(Box::new(error)),
                })?
            }
        };
        let labels = crowns.labels.par_iter_mut().zip(&heights);
        labels.for_each(|(label, &height)| {
            if height.is_nan() || height == NODATA {
                *label = NO_HEIGHT;
            }
        });
        Ok(crowns)
    }

    /// Keeps the cells of a chunk for its file. Gives their place.
    pub(super) fn wait(&self, store: &Store) -> Result<u64, Error> {
        let waiting = self.waiting()?;
        let all = waiting_bytes(store.layout().grid());
        let first = waiting.end.fetch_add(all, Ordering::Relaxed);
        // Without its space no chunk can go on.
        let written = waiting.write(store, first);
        written.map_err(|error| Error::Run(Box::new(error)))?;
        Ok(first)
    }

    /// The cells that a chunk with this grid left at a place.
    pub(super) fn waited(&self, grid: Grid, first: u64) -> Result<impl ReadTiles + '_, Error> {
        Ok(Waited {
            file: &self.waiting()?.file,
            grid,
            name: &self.name[0],
            first,
        })
    }

    /// Counts the trees of a chunk without a crown.
    pub(super) fn count(&self, all: &mut Without, of_chunk: Vec<TreeKey>) {
        if self.owners == Owners::Queries {
            all.known.extend(of_chunk);
            all.count = all.known.len() as u64;
        } else {
            all.count += of_chunk.len() as u64;
        }
    }

    /// What there is to say of trees without a crown. One that a query found without a
    /// height can have its crown from another.
    pub(super) fn warning(&self, without: &Without, numbers: &Numbers) -> Option<String> {
        let shown = without.known.iter().filter(|key| numbers.is_shown(key));
        let (trees, their) = match without.count - shown.count() as u64 {
            0 => return None,
            1 => ("1 tree has".to_owned(), "its"),
            count => (format!("{count} trees have"), "their"),
        };
        let lower = match self.by {
            By::Growth(_) => "",
            By::Walkers(..) => " or is too low for one",
        };
        Some(format!(
            "{trees} no crown, because a higher one has {their} cell of the raster, or it has no \
             data{lower}"
        ))
    }
}

/// The crowns of a chunk.
pub(super) struct Grown<'c> {
    raster: &'c dyn RasterView,
    trees: &'c [Tree],
    /// In the cells of the window of the raster, those without a height [`NO_HEIGHT`].
    crowns: crowns::Crowns,
    /// What the cells that it writes hold without a crown.
    no_crown: f32,
}

impl Grown<'_> {
    /// The trees in the cells of a block, by their places in the list, and which of them
    /// have one. Those beside the window, and those that the chunk does not write, count as
    /// without a height.
    fn labels(&self, cells: &ChunkCells) -> (Vec<u32>, Vec<bool>) {
        let mut labels = vec![NO_HEIGHT; cells.block().len() as usize];
        let mut are_shown = vec![false; self.trees.len()];
        written(self.raster, cells, |own, there| {
            let label = self.crowns.labels[there];
            labels[own] = label;
            if let Some(is_shown) = are_shown.get_mut(label as usize) {
                *is_shown = true;
            }
        });
        (labels, are_shown)
    }

    /// What the chunk says of its trees before it writes any.
    pub(super) fn found(&self) -> Found {
        let without = self.crowns.without.iter();
        let without = without.map(|&tree| &self.trees[tree as usize]);
        let without = without.filter(|tree| tree.is_owned).map(|tree| tree.key);
        Found {
            without: without.collect(),
            ..Found::default()
        }
    }

    /// The cells that a chunk writes, with provisional numbers, and these.
    pub(super) fn patch(
        &self,
        chunk: &StageChunk<'_>,
        layout: &Layout,
        cells: &ChunkCells,
    ) -> Result<(Patch, Vec<u32>), Error> {
        let trees = self.trees;
        let (labels, are_shown) = self.labels(cells);
        let shown = || (0..trees.len()).filter(|&tree| are_shown[tree]);
        let given = chunk
            .numbers(ConnectKey::Connect2)?
            .provisional(chunk.plan().index(), shown().map(|tree| &trees[tree]))?;
        let mut numbers = vec![crowns::NONE; trees.len()];
        for (tree, number) in shown().zip(&given) {
            numbers[tree] = *number;
        }
        let patch = values(layout, cells, labels, &numbers, self.no_crown);
        Ok((patch, given))
    }

    /// The cells of the window that later stages take in a run of one chunk, with the
    /// numbers that the trees have in the end ([`Finals`]): those of the features, then
    /// those of the others in the cells that are `written`. After them come those that only
    /// cells beside have, which no file shows.
    pub(super) fn window(
        &self,
        layout: &Layout,
        around: &ChunkCells,
        written: &ChunkCells,
    ) -> Result<Patch, Error> {
        let (labels, are_around) = self.labels(around);
        let (_, are_written) = self.labels(written);
        let all = self.trees.iter().enumerate();
        let others = all.clone();
        let others = others.filter(|(at, tree)| !tree.is_owned && are_around[*at]);
        let others = others.map(|(at, tree)| (!are_written[at], tree.key, at));
        let mut others: Vec<_> = others.collect();
        others.sort_unstable();
        let owned = all.filter(|(_, tree)| tree.is_owned).map(|(at, _)| at);
        let ordered = owned.chain(others.into_iter().map(|(.., at)| at));
        let mut numbers = vec![crowns::NONE; self.trees.len()];
        for (number, tree) in (0..).zip(ordered) {
            if number >= MOST_TREES {
                return Err(Error::Run(Box::new(TooManyTrees)));
            }
            numbers[tree] = number;
        }
        Ok(values(layout, around, labels, &numbers, NODATA))
    }
}

/// The numbers of the trees in the cells of a block, `without` in those that have a height
/// and no crown, and no data in those without a height.
fn values(
    layout: &Layout,
    cells: &ChunkCells,
    labels: Vec<u32>,
    numbers: &[u32],
    without: f32,
) -> Patch {
    let value = |label: u32| match label {
        crowns::NONE => without,
        NO_HEIGHT => NODATA,
        // Exact, below the most trees that there can be.
        label => numbers[label as usize] as f32,
    };
    let values = labels.into_iter().map(value).collect();
    Patch::of_values(layout, cells.block().clone(), values)
}

/// Calls `each` with the place of every cell that a chunk writes, in its block and in the
/// window of a raster over cells of the same lines, but for those beside the window. The
/// raster can be another than that which is written: the cells are found by their centres,
/// the rows and the columns each alone.
fn written(raster: &dyn RasterView, cells: &ChunkCells, mut each: impl FnMut(usize, usize)) {
    let block = cells.block();
    let window = Block {
        rows: raster.rows(),
        cols: raster.cols(),
    };
    if block.is_empty() || window.is_empty() {
        return;
    }
    // A row is one there with whatever column, but the window need not have that of the
    // block.
    let [x, y] = raster.centre(Cell {
        row: window.rows.start,
        col: window.cols.start,
    });
    let centre = |row, col| cells.grid().centre(Cell { row, col });
    let cols = block.cols.clone().map(|col| {
        let there = raster.cell(centre(block.rows.start, col)[0], y)?.col;
        let there = window.cols.contains(&there).then_some(there)?;
        Some((there - window.cols.start) as usize)
    });
    let cols: Vec<_> = cols.collect();
    let mut first = 0;
    for row in block.rows.clone() {
        let there = raster.cell(x, centre(row, block.cols.start)[1]);
        let there = there.map(|cell| cell.row);
        if let Some(there) = there.filter(|row| window.rows.contains(row)) {
            let before = (there - window.rows.start) as usize * window.cols.len();
            for (at, (col, there)) in block.cols.clone().zip(&cols).enumerate() {
                if let (Some(there), Some(_)) = (there, cells.rank(Cell { row, col })) {
                    each(first + at, before + there);
                }
            }
        }
        first += block.cols.len();
    }
}

/// The bytes of a cell.
const SIZE: u64 = size_of::<f32>() as u64;

/// The cells of chunks until their files are written: for each chunk those of its grid,
/// tile after tile, without what the tiles have beyond it.
struct Waiting {
    file: ScratchFile,
    /// The end of what is given away.
    end: AtomicU64,
}

/// What the cells of a file with this grid take while they wait.
pub(super) fn waiting_bytes(grid: &Grid) -> u64 {
    u64::from(grid.nrows()) * u64::from(grid.ncols()) * SIZE
}

/// The rows and columns of the grid that a tile holds, and the cells before it.
fn part(grid: &Grid, tile: Tile) -> ([usize; 2], u64) {
    let of = |at: u32, all: u32| {
        let first = at * TILE_SIZE;
        (first, (all - first).min(TILE_SIZE))
    };
    let (row, rows) = of(tile.row, grid.nrows());
    let (col, cols) = of(tile.col, grid.ncols());
    let before = u64::from(row) * u64::from(grid.ncols()) + u64::from(rows) * u64::from(col);
    ([rows as usize, cols as usize], before)
}

impl Waiting {
    fn write(&self, store: &Store, first: u64) -> io::Result<()> {
        let grid = store.layout().grid();
        let mut cells = vec![NODATA; TILE_CELLS];
        let mut bytes = Vec::new();
        for row in 0..grid.tile_rows() {
            for col in 0..grid.tile_cols() {
                let tile = Tile { row, col };
                if !store.read_tile(0, tile, &mut cells)? {
                    cells.fill(NODATA);
                }
                let ([rows, cols], before) = part(grid, tile);
                bytes.clear();
                for row in cells.chunks(TILE_SIZE as usize).take(rows) {
                    let row = row[..cols].iter();
                    bytes.extend(row.flat_map(|value| value.to_le_bytes()));
                }
                self.file.write_all_at(&bytes, first + before * SIZE)?;
            }
        }
        Ok(())
    }
}

struct Waited<'a> {
    file: &'a ScratchFile,
    grid: Grid,
    name: &'a str,
    first: u64,
}

impl ReadTiles for Waited<'_> {
    fn grid(&self) -> &Grid {
        &self.grid
    }

    fn band_count(&self) -> usize {
        1
    }

    fn band_name(&self, _: usize) -> &str {
        self.name
    }

    fn read_tile(&self, _: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        let ([rows, cols], before) = part(&self.grid, tile);
        let mut bytes = vec![0; rows * cols * SIZE as usize];
        let at = self.first + before * SIZE;
        self.file.read_exact_at(&mut bytes, at)?;
        cells.fill(NODATA);
        let (values, _) = bytes.as_chunks();
        let to = cells.chunks_mut(TILE_SIZE as usize);
        for (to, from) in to.zip(values.chunks(cols)) {
            for (to, from) in to.iter_mut().zip(from) {
                *to = f32::from_le_bytes(*from);
            }
        }
        Ok(true)
    }
}

/// Cells with the numbers that the trees have in the end.
pub(super) struct Numbered<'a> {
    pub(super) cells: &'a dyn ReadTiles,
    pub(super) numbers: &'a Finals,
}

impl ReadTiles for Numbered<'_> {
    fn grid(&self) -> &Grid {
        self.cells.grid()
    }

    fn band_count(&self) -> usize {
        self.cells.band_count()
    }

    fn band_name(&self, band: usize) -> &str {
        self.cells.band_name(band)
    }

    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        if !self.cells.read_tile(band, tile, cells)? {
            return Ok(false);
        }
        let mut any = false;
        for cell in cells.iter_mut().filter(|cell| **cell != NODATA) {
            if *cell == NO_CROWN {
                *cell = NODATA;
                continue;
            }
            let number = self.numbers.of(*cell as u32);
            let number = number.ok_or_else(|| io::Error::other("a crown of no tree"))?;
            // Exact, as the provisional one.
            *cell = number as f32;
            any = true;
        }
        Ok(any)
    }
}
