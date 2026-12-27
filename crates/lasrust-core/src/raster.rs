//! Rasters (DM-26): a north-up grid of square cells with one or more named
//! `f32` bands. Windows, stores and merging are built on this type by the
//! engine (DM-27, DM-30 to DM-33). [`ReadTiles`] gives the cells of a raster
//! tile by tile to what writes it, wherever they are kept (IO-55, IO-57).

use std::io;
use std::ops::Range;

use crate::Error;
use crate::grid::{Cell, Grid};

/// The no-data value of every raster (DM-26).
pub const NODATA: f32 = -9999.0;

/// The rows and columns of a tile (IO-55).
pub const TILE_SIZE: u32 = 512;

/// The cells of a tile: the length of what [`ReadTiles::read_tile`] fills.
pub const TILE_CELLS: usize = (TILE_SIZE * TILE_SIZE) as usize;

/// A tile of a raster: its row, from 0 at the north, and its column, from 0 at
/// the west. It holds the cells whose row and column, divided by
/// [`TILE_SIZE`], are these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tile {
    /// Row, from the north.
    pub row: u32,
    /// Column, from the west.
    pub col: u32,
}

/// The cells of a finished raster, tile by tile: what a writer reads, from a
/// [`Raster`] or from the store in which the chunks of a run merge (IO-57).
///
/// Several threads may read tiles at once and in any order, each into a buffer
/// of its own. A read can wait for a disk.
pub trait ReadTiles: Sync {
    /// The grid of the cells.
    fn grid(&self) -> &Grid;

    /// The number of bands, at least 1.
    fn band_count(&self) -> usize;

    /// The name of a band, from 0.
    ///
    /// # Panics
    ///
    /// When there is no such band.
    fn band_name(&self, band: usize) -> &str;

    /// Fills `cells` with a tile of a band, row by row from the north, each row
    /// from the west and [`TILE_SIZE`] long. The cells of a tile that lie
    /// beyond the last row or column of the raster are [`NODATA`].
    ///
    /// Returns whether a cell of the tile holds something else than
    /// [`NODATA`]. When none does, the tile is one to leave out, and what
    /// `cells` holds then is not specified.
    ///
    /// # Errors
    ///
    /// The scratch file that holds the cells cannot be read. The error names
    /// the file.
    ///
    /// # Panics
    ///
    /// When there is no such band or tile, or `cells` is not [`TILE_CELLS`]
    /// long.
    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool>;
}

/// A raster around a chunk, whatever made it: what a stage that takes the raster of
/// another looks values up in (EN-32), as `transform_with`, `focal` and `pit_fill` do.
/// Its bands are counted from 0, and all have the same cells. The window of a chunk of
/// `rasterize` is one, and so is that of a file that `load_raster` reads (EN-33).
///
/// Cells are counted on the grid of the whole raster, from its north-west corner, also
/// where the window has not all of them, so that every chunk names a cell alike.
pub trait RasterView: Send + Sync {
    /// The number of its bands, at least 1.
    fn bands(&self) -> usize;

    /// The cell of a place; `None` beyond the raster. The window may not have it.
    fn cell(&self, x: f64, y: f64) -> Option<Cell>;

    /// The value of a cell in a band; `None` for one without data, for a NaN, and beyond
    /// the window.
    ///
    /// # Panics
    ///
    /// When there is no such band.
    fn value(&self, band: usize, cell: Cell) -> Option<f32>;

    /// Of a cell beyond the aligned region of the query of the chunk, whether it is the
    /// query's all the same: points on an edge of the query lie in it and give it its
    /// value. `None` for a cell of the region, without a query, and where the maker of the
    /// raster does not say it.
    fn beyond(&self, _cell: Cell) -> Option<bool> {
        None
    }

    /// The X and Y of the centre of a cell of the raster, also of one that the window
    /// does not have. The cells of a file need not lie on the grid of the run nor be
    /// square: no distance is to be made of a resolution.
    fn centre(&self, cell: Cell) -> [f64; 2];

    /// The rows and the columns of the whole raster: a side of the window that is one of
    /// the raster has no cells beyond it, any other has.
    fn raster_size(&self) -> [u32; 2];

    /// The rows that the window has.
    fn rows(&self) -> Range<u32>;

    /// The columns that the window has.
    fn cols(&self) -> Range<u32>;

    /// The rows and the columns of a block of cells of the window that are all
    /// [complete](Self::is_complete): the largest one, beside which there can be others.
    /// With queries that are circles and with `independent_files` there are. All cells of
    /// the window of a file are in it.
    fn complete(&self) -> [Range<u32>; 2];

    /// Whether a cell of the window holds what that of a run of one chunk would. Of one
    /// that does not, mostly at a side of the window, another chunk may know more points.
    /// A place whose value comes from complete cells alone is sure (ST-11, ST-13).
    fn is_complete(&self, cell: Cell) -> bool {
        let [rows, cols] = self.complete();
        rows.contains(&cell.row) && cols.contains(&cell.col)
    }

    /// Fills `cells` with a block of a band of the raster, row by row from the north, for
    /// the functions that work on a slice: the [`value`](Self::value) of each cell, and
    /// [`NODATA`] where there is none, also beyond the window.
    ///
    /// # Panics
    ///
    /// When there is no such band, or `cells` is not as long as the block has cells.
    fn copy_block(&self, band: usize, rows: Range<u32>, cols: Range<u32>, cells: &mut [f32]) {
        assert!(band < self.bands(), "a raster without this band");
        assert_eq!(
            cells.len() as u64,
            rows.len() as u64 * cols.len() as u64,
            "a slice of another length than the block"
        );
        let all = rows.flat_map(|row| cols.clone().map(move |col| Cell { row, col }));
        for (to, cell) in cells.iter_mut().zip(all) {
            *to = self.value(band, cell).unwrap_or(NODATA);
        }
    }
}

/// A raster in memory: a grid and its bands.
#[derive(Clone, Debug, PartialEq)]
pub struct Raster {
    grid: Grid,
    bands: Vec<Band>,
}

/// A band of a raster: a name and one `f32` per cell, row by row from the
/// north, each row from the west ([`Grid::index`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    name: String,
    cells: Vec<f32>,
}

impl Raster {
    /// A raster with one band per name, every cell [`NODATA`]. At least one
    /// band is needed, and the cells of a band must fit in memory on this
    /// platform.
    pub fn new<S: Into<String>>(
        grid: Grid,
        names: impl IntoIterator<Item = S>,
    ) -> Result<Self, Error> {
        let too_large = Error::RasterTooLarge {
            ncols: grid.ncols(),
            nrows: grid.nrows(),
        };
        let ncells = usize::try_from(grid.ncells()).map_err(|_| too_large.clone())?;
        if ncells
            .checked_mul(size_of::<f32>())
            .is_none_or(|b| b > isize::MAX as usize)
        {
            return Err(too_large);
        }
        let bands: Vec<Band> = names
            .into_iter()
            .map(|name| Band {
                name: name.into(),
                cells: vec![NODATA; ncells],
            })
            .collect();
        if bands.is_empty() {
            return Err(Error::NoBand);
        }
        Ok(Self { grid, bands })
    }

    /// The grid.
    pub const fn grid(&self) -> &Grid {
        &self.grid
    }

    /// The bands, in order.
    pub fn bands(&self) -> &[Band] {
        &self.bands
    }

    /// The bands, mutable; their cells can change, not their number.
    pub fn bands_mut(&mut self) -> &mut [Band] {
        &mut self.bands
    }

    /// The position of a cell of the grid in the cells of a band.
    ///
    /// # Panics
    ///
    /// When the cell is outside the grid.
    pub fn index(&self, cell: Cell) -> usize {
        assert!(
            cell.row < self.grid.nrows() && cell.col < self.grid.ncols(),
            "{cell:?} is outside a grid of {} rows and {} columns",
            self.grid.nrows(),
            self.grid.ncols()
        );
        // Below the number of cells, which fits in usize (`Raster::new`).
        self.grid.index(cell) as usize
    }
}

impl ReadTiles for Raster {
    fn grid(&self) -> &Grid {
        &self.grid
    }

    fn band_count(&self) -> usize {
        self.bands.len()
    }

    fn band_name(&self, band: usize) -> &str {
        &self.bands[band].name
    }

    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        assert_eq!(cells.len(), TILE_CELLS, "the cells of a tile");
        let [rows, cols] = self.grid.tile_extent(tile);
        let from = &self.bands[band].cells;
        cells.fill(NODATA);
        let mut any = false;
        let (lines, _) = cells.as_chunks_mut::<{ TILE_SIZE as usize }>();
        for (row, to) in rows.zip(lines) {
            let start = self.index(Cell {
                row,
                col: cols.start,
            });
            let from = &from[start..start + cols.len()];
            any |= from.iter().any(|&v| v != NODATA);
            to[..from.len()].copy_from_slice(from);
        }
        Ok(any)
    }
}

impl Band {
    /// The name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The cells.
    pub fn cells(&self) -> &[f32] {
        &self.cells
    }

    /// The cells, mutable.
    pub fn cells_mut(&mut self) -> &mut [f32] {
        &mut self.cells
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::BoundingBox;

    #[test]
    fn a_raster_starts_as_no_data_in_every_band() {
        let grid = Grid::aligned(&BoundingBox::new(0.5, 0.5, 3.5, 2.5).unwrap(), 1.0).unwrap();
        let mut r = Raster::new(grid, ["z_max", "count"]).unwrap();
        assert_eq!(r.bands().len(), 2);
        assert_eq!(r.bands()[1].name(), "count");
        for band in r.bands() {
            assert_eq!(band.cells().len(), 12);
            assert!(band.cells().iter().all(|&v| v == NODATA));
        }
        let cell = r.grid().cell(3.9, 0.1).unwrap();
        let i = r.index(cell);
        assert_eq!(i, 11);
        r.bands_mut()[0].cells_mut()[i] = 12.5;
        assert_eq!(r.bands()[0].cells()[11], 12.5);
        assert_eq!(NODATA, -9999.0);
    }

    #[test]
    fn a_raster_is_read_tile_by_tile() {
        // 1025 columns and 513 rows: three tiles by two, the last ones of one
        // column and of one row.
        let grid = Grid::aligned(&BoundingBox::new(0.5, 0.5, 1024.5, 512.5).unwrap(), 1.0).unwrap();
        assert_eq!((grid.ncols(), grid.nrows()), (1025, 513));
        assert_eq!((grid.tile_rows(), grid.tile_cols()), (2, 3));
        let mut r = Raster::new(grid, ["a", "b"]).unwrap();
        for (i, v) in r.bands_mut()[1].cells_mut().iter_mut().enumerate() {
            *v = i as f32;
        }
        let tiles: &dyn ReadTiles = &r;
        assert_eq!((tiles.band_count(), tiles.band_name(1)), (2, "b"));
        let mut cells = vec![0.0; TILE_CELLS];
        for row in 0..2 {
            for col in 0..3 {
                let tile = Tile { row, col };
                assert!(!tiles.read_tile(0, tile, &mut cells).unwrap());
                assert!(tiles.read_tile(1, tile, &mut cells).unwrap());
                for (i, &v) in (0..).zip(&cells) {
                    let row = row * TILE_SIZE + i / TILE_SIZE;
                    let col = col * TILE_SIZE + i % TILE_SIZE;
                    let inside = row < 513 && col < 1025;
                    let expected = if inside {
                        (row * 1025 + col) as f32
                    } else {
                        NODATA
                    };
                    assert_eq!(v, expected, "{row} {col}");
                }
            }
        }
        // A value that is no number is one.
        r.bands_mut()[0].cells_mut()[1024] = f32::NAN;
        let last = Tile { row: 0, col: 2 };
        assert!(r.read_tile(0, last, &mut cells).unwrap());
        assert!(cells[0].is_nan());
    }

    #[test]
    #[should_panic(expected = "outside a grid")]
    fn a_tile_outside_the_grid_is_none() {
        let grid = Grid::aligned(&BoundingBox::new(0.5, 0.5, 511.5, 511.5).unwrap(), 1.0).unwrap();
        assert_eq!((grid.tile_rows(), grid.tile_cols()), (1, 1));
        let r = Raster::new(grid, ["a"]).unwrap();
        let _ = r.read_tile(0, Tile { row: 0, col: 1 }, &mut vec![0.0; TILE_CELLS]);
    }

    #[test]
    fn a_raster_needs_a_band() {
        let grid = Grid::aligned(&BoundingBox::new(0.0, 0.0, 1.0, 1.0).unwrap(), 1.0).unwrap();
        assert_eq!(Raster::new(grid, Vec::<String>::new()), Err(Error::NoBand));
    }

    #[test]
    #[should_panic(expected = "outside a grid")]
    fn a_cell_outside_the_grid_has_no_index() {
        let grid = Grid::aligned(&BoundingBox::new(0.0, 0.0, 1.0, 1.0).unwrap(), 1.0).unwrap();
        let r = Raster::new(grid, ["a"]).unwrap();
        r.index(Cell {
            row: 0,
            col: grid.ncols(),
        });
    }

    #[test]
    fn a_raster_too_large_for_memory_is_refused_before_allocating() {
        let bbox = BoundingBox::new(0.0, 0.0, 4e9, 4e9).unwrap();
        let grid = Grid::aligned(&bbox, 1.0).unwrap();
        assert!(matches!(
            Raster::new(grid, ["a"]),
            Err(Error::RasterTooLarge { .. })
        ));
    }

    /// Rows 1 and 2 and columns 1 to 3 of a raster of 4 rows and 5 columns, of which the
    /// second band has twice the values of the first.
    struct Window(Grid, Vec<f32>);

    impl RasterView for Window {
        fn bands(&self) -> usize {
            2
        }

        fn cell(&self, x: f64, y: f64) -> Option<Cell> {
            self.0.cell(x, y)
        }

        fn value(&self, band: usize, cell: Cell) -> Option<f32> {
            let times = [1.0, 2.0][band];
            let has = self.rows().contains(&cell.row) && self.cols().contains(&cell.col);
            let value = has.then(|| self.1[((cell.row - 1) * 3 + cell.col - 1) as usize])?;
            (value != NODATA && !value.is_nan()).then_some(times * value)
        }

        fn centre(&self, cell: Cell) -> [f64; 2] {
            self.0.centre(cell)
        }

        fn raster_size(&self) -> [u32; 2] {
            [self.0.nrows(), self.0.ncols()]
        }

        fn rows(&self) -> Range<u32> {
            1..3
        }

        fn cols(&self) -> Range<u32> {
            1..4
        }

        fn complete(&self) -> [Range<u32>; 2] {
            [1..2, 2..4]
        }
    }

    #[test]
    fn a_window_is_seen_as_a_part_of_its_raster() {
        let bbox = BoundingBox::new(10.5, -19.5, 19.5, -12.5).unwrap();
        let grid = Grid::aligned(&bbox, 2.0).unwrap();
        let window = Window(grid, vec![1.0, NODATA, 3.0, f32::NAN, 5.0, 6.0]);
        let window: &dyn RasterView = &window;
        assert_eq!(window.raster_size(), [4, 5]);
        for (row, col) in (0..4).flat_map(|row| (0..5).map(move |col| (row, col))) {
            let cell = Cell { row, col };
            let [x, y] = window.centre(cell);
            assert_eq!(
                [x, y],
                [11.0 + 2.0 * f64::from(col), -13.0 - 2.0 * f64::from(row)]
            );
            assert_eq!(window.cell(x, y), Some(cell));
        }
        // Beyond the window on three sides, and beyond the raster on the fourth.
        let mut cells = [0.0; 15];
        window.copy_block(0, 1..4, 1..6, &mut cells);
        let n = NODATA;
        assert_eq!(cells, [1.0, n, 3.0, n, n, n, 5.0, 6.0, n, n, n, n, n, n, n]);
        let mut cells = [0.0; 2];
        window.copy_block(1, 1..2, 3..5, &mut cells);
        assert_eq!(cells, [6.0, n]);
    }

    #[test]
    #[should_panic(expected = "another length")]
    fn a_block_fills_its_slice() {
        let bbox = BoundingBox::new(10.5, -19.5, 19.5, -12.5).unwrap();
        let grid = Grid::aligned(&bbox, 2.0).unwrap();
        Window(grid, vec![0.0; 6]).copy_block(0, 1..3, 1..3, &mut [0.0; 5]);
    }

    /// Also when the block has no cell, of which no value is asked.
    #[test]
    #[should_panic(expected = "a raster without this band")]
    fn a_block_is_of_a_band_that_there_is() {
        let bbox = BoundingBox::new(10.5, -19.5, 19.5, -12.5).unwrap();
        let grid = Grid::aligned(&bbox, 2.0).unwrap();
        Window(grid, vec![0.0; 6]).copy_block(2, 1..1, 1..3, &mut []);
    }
}
