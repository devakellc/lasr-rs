//! One band of a raster as the filters of cells ([`focal`](crate::focal),
//! [`pit_fill`](crate::pit_fill)) read it.

use std::fmt;

use lasrust_core::Raster;
use lasrust_core::raster::NODATA;

/// The cells of one band, row by row from the north, each row from the west
/// (DM-26). A cell that holds the no-data value, or NaN, holds no data.
#[derive(Clone, Copy, Debug)]
pub struct Cells<'a> {
    values: &'a [f32],
    ncols: usize,
    nrows: usize,
    nodata: f32,
}

/// The number of cells is not that of the columns times the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellCount {
    /// How many cells there are.
    pub cells: usize,
    /// The columns.
    pub ncols: usize,
    /// The rows.
    pub nrows: usize,
}

impl fmt::Display for CellCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} cells are not a raster of {} columns and {} rows",
            self.cells, self.ncols, self.nrows
        )
    }
}

impl std::error::Error for CellCount {}

impl<'a> Cells<'a> {
    /// The cells of a raster of `ncols` columns and `nrows` rows.
    pub fn new(
        values: &'a [f32],
        ncols: usize,
        nrows: usize,
        nodata: f32,
    ) -> Result<Self, CellCount> {
        if ncols.checked_mul(nrows) != Some(values.len()) {
            return Err(CellCount {
                cells: values.len(),
                ncols,
                nrows,
            });
        }
        Ok(Self {
            values,
            ncols,
            nrows,
            nodata,
        })
    }

    /// A band of a raster, counted from 0; `None` when there is no such band.
    pub fn of_band(raster: &'a Raster, band: usize) -> Option<Self> {
        // Both fit: the raster is in memory, or has no cells.
        let ncols = usize::try_from(raster.grid().ncols()).ok()?;
        let nrows = usize::try_from(raster.grid().nrows()).ok()?;
        Self::new(raster.bands().get(band)?.cells(), ncols, nrows, NODATA).ok()
    }

    /// The values.
    pub const fn values(&self) -> &'a [f32] {
        self.values
    }

    /// The columns.
    pub const fn ncols(&self) -> usize {
        self.ncols
    }

    /// The rows.
    pub const fn nrows(&self) -> usize {
        self.nrows
    }

    /// The value of a cell without data.
    pub const fn nodata(&self) -> f32 {
        self.nodata
    }

    /// Whether a value of the raster is data.
    #[inline(always)]
    pub(crate) fn is_data(&self, value: f32) -> bool {
        // Both comparisons, without a branch, for the loops over whole rows.
        (value != self.nodata) & !value.is_nan()
    }

    /// The cells of a row.
    #[inline]
    pub(crate) fn row(&self, row: usize) -> &'a [f32] {
        &self.values[row * self.ncols..][..self.ncols]
    }
}
