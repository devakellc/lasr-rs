//! The raster of a chunk that later stages look values up in (EN-32, DM-30).

use std::ops::Range;

use lasrust_core::{Cell, NODATA, RasterView};

use super::{Block, ChunkCells, Complete, Layout, Patch};
use crate::engine::Connectable;
use crate::pipeline::ProductKind;

/// The window of a chunk with the cells of its buffer: what a stage that makes a raster
/// gives to those that connect to it.
///
/// Its cells are counted on [`MergedCells::window_grid`](super::MergedCells::window_grid),
/// which is that of the merged raster but for the chunks of queries: there it has the
/// buffer around it, and for files that are run alone, which have that of their own file
/// (D442). So a stage that writes the cells of its own finds them by their
/// [`centre`](RasterView::centre).
#[derive(Debug)]
pub struct RasterWindow {
    cells: ChunkCells,
    /// The cells that hold what a run of one chunk would give them.
    complete: Complete,
    /// Those of each band, at least one.
    values: Vec<Vec<f32>>,
    /// Those beyond the region of the query that are the query's all the same, in order,
    /// where the maker of the raster says it.
    beyond: Option<Vec<Cell>>,
}

impl RasterWindow {
    /// That of these cells ([`MergedCells::around`](super::MergedCells::around)), of
    /// which those in `complete` have all their points
    /// ([`MergedCells::complete`](super::MergedCells::complete)), with the values of
    /// some patches. A cell that no patch has is one without data, as all are without
    /// a patch.
    pub fn new(
        cells: &ChunkCells,
        complete: impl Into<Complete>,
        layout: &Layout,
        patches: Vec<Patch>,
    ) -> Self {
        let block = cells.block();
        let mut patches = patches.into_iter();
        let all = match patches.next() {
            Some(first) if first.is_block(block) => first,
            first => {
                let mut all = Patch::of_block(layout, block.clone());
                if let Some(first) = first {
                    // A cell beside the window is none of it.
                    all.absorb(layout, &first);
                }
                all
            }
        };
        let all = patches.fold(all, |mut all, patch| {
            all.absorb(layout, &patch);
            all
        });
        Self {
            cells: cells.clone(),
            complete: complete.into(),
            values: all.into_values().collect(),
            beyond: None,
        }
    }

    /// The same, where these cells beyond the region of the query are the query's
    /// ([`Cloud::beyond`](super::Cloud::beyond)); `None` where nothing says it.
    #[must_use]
    pub fn with_beyond(mut self, mut cells: Option<Vec<Cell>>) -> Self {
        if let Some(cells) = &mut cells {
            cells.sort_unstable_by_key(|cell| (cell.row, cell.col));
        }
        self.beyond = cells;
        self
    }

    /// The place of a cell among the values.
    #[inline]
    fn slot(&self, cell: Cell) -> Option<usize> {
        let block = self.cells.block();
        block.contains(cell).then(|| {
            let (row, col) = (cell.row - block.rows.start, cell.col - block.cols.start);
            row as usize * block.cols.len() + col as usize
        })
    }
}

impl Connectable for RasterWindow {
    fn kind(&self) -> ProductKind {
        ProductKind::Raster
    }

    fn held(&self) -> usize {
        let values = self.values.iter().map(Vec::capacity);
        let beyond = self.beyond.as_ref().map_or(0, Vec::capacity);
        size_of::<f32>() * values.sum::<usize>() + size_of::<Cell>() * beyond + self.complete.held()
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        Some(self)
    }
}

impl RasterView for RasterWindow {
    fn bands(&self) -> usize {
        self.values.len()
    }

    fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        self.cells.cell(x, y)
    }

    fn value(&self, band: usize, cell: Cell) -> Option<f32> {
        let values = &self.values[band];
        let value = values[self.slot(cell)?];
        // Not of a NaN either.
        (value != NODATA && !value.is_nan()).then_some(value)
    }

    fn beyond(&self, cell: Cell) -> Option<bool> {
        let key = |cell: &Cell| (cell.row, cell.col);
        let beyond = self.beyond.as_ref();
        let beyond = beyond.filter(|_| !self.cells.is_of_region(cell))?;
        Some(beyond.binary_search_by_key(&key(&cell), key).is_ok())
    }

    fn centre(&self, cell: Cell) -> [f64; 2] {
        self.cells.grid().centre(cell)
    }

    fn raster_size(&self) -> [u32; 2] {
        let grid = self.cells.grid();
        [grid.nrows(), grid.ncols()]
    }

    fn rows(&self) -> Range<u32> {
        self.cells.block().rows.clone()
    }

    fn cols(&self) -> Range<u32> {
        self.cells.block().cols.clone()
    }

    fn complete(&self) -> [Range<u32>; 2] {
        let Block { rows, cols } = self.complete.block();
        [rows.clone(), cols.clone()]
    }

    fn is_complete(&self, cell: Cell) -> bool {
        self.complete.contains(cell)
    }

    fn copy_block(&self, band: usize, rows: Range<u32>, cols: Range<u32>, cells: &mut [f32]) {
        let values = &self.values[band];
        assert_eq!(
            cells.len() as u64,
            rows.len() as u64 * cols.len() as u64,
            "a slice of another length than the block"
        );
        if cells.is_empty() {
            return;
        }
        let here = self.cells.block();
        let shared = here.shared(&Block {
            rows: rows.clone(),
            cols: cols.clone(),
        });
        cells.fill(NODATA);
        if shared.is_empty() {
            return;
        }
        let before = (shared.cols.start - cols.start) as usize;
        let from = Cell {
            row: shared.rows.start,
            col: shared.cols.start,
        };
        let from = self.slot(from).unwrap_or(values.len());
        let of_here = values[from..].chunks(here.cols.len());
        let to = cells.chunks_mut(cols.len());
        let to = to.skip((shared.rows.start - rows.start) as usize);
        for (to, from) in to.zip(of_here).take(shared.rows.len()) {
            let to = to[before..].iter_mut().take(shared.cols.len());
            for (to, &value) in to.zip(from) {
                *to = if value.is_nan() { NODATA } else { value };
            }
        }
    }
}
