//! Rasters (DM-26): a north-up grid of square cells with one or more named
//! `f32` bands. Windows, stores and merging are built on this type by the
//! engine (DM-27, DM-30 to DM-33).

use std::ops::Range;

use crate::Error;
use crate::grid::{Cell, Grid};

/// The no-data value of every raster (DM-26).
pub const NODATA: f32 = -9999.0;

/// One band of a raster around a chunk, whatever made it: what a stage that takes the
/// raster of another looks values up in (EN-32), as `transform_with`, `focal` and
/// `pit_fill` do. The window of a chunk of `rasterize` is one, and so is that of a
/// file that `load_raster` reads (EN-33).
///
/// Cells are counted on the grid of the whole raster, from its north-west corner, also
/// where the window has not all of them, so that every chunk names a cell alike.
pub trait RasterView: Send + Sync {
    /// The cell of a place; `None` beyond the raster. The window may not have it.
    fn cell(&self, x: f64, y: f64) -> Option<Cell>;

    /// The value of a cell; `None` for one without data, for a NaN, and beyond the
    /// window.
    fn value(&self, cell: Cell) -> Option<f32>;

    /// The rows that the window has.
    fn rows(&self) -> Range<u32>;

    /// The columns that the window has.
    fn cols(&self) -> Range<u32>;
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
}
