//! Raster grids: alignment (DM-28) and the cell of a point (DM-29), and the
//! cell computed on stored integers where it gives the same result
//! ([`IntegerGrid`], DM-16).
//!
//! Ported from lasR at the reference commit `c16f7aa9`, tag `v0.23`
//! (GPL-3.0): `Grid::Grid` and `Grid::cell_from_xy` of
//! `src/LASRcore/Grid.cpp`, `floor_snapped` of `src/LASRcore/Grid.h` and
//! `ROUNDANY` of `src/LASRcore/macros.h`, operation for operation and in the
//! same order, so that every result is lasR's to the bit (see
//! `THIRD_PARTY.md`). The port was made at `d106d8a4`: `Grid.h` and
//! `macros.h` are the same at both commits, and `Grid.cpp` differs only in
//! the constructor's check of the number of cells, which is not ported
//! (D28). The golden table `tests/golden/grid/cells.txt` holds the results
//! of lasR's own code, the same at both commits.

use std::ops::Range;

use crate::Error;
use crate::raster::{TILE_SIZE, Tile};

mod integer;

pub use integer::{IntegerGrid, MAX_CELL_UNITS, MAX_QUOTIENT_ERROR, Refusal};

/// A bounding box in the plane: finite edges, each minimum at most its
/// maximum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoundingBox {
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
}

impl BoundingBox {
    /// A box from its west, south, east and north edges.
    pub fn new(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> Result<Self, Error> {
        let finite = [xmin, ymin, xmax, ymax].iter().all(|v| v.is_finite());
        if finite && xmin <= xmax && ymin <= ymax {
            Ok(Self {
                xmin,
                ymin,
                xmax,
                ymax,
            })
        } else {
            Err(Error::InvalidBox {
                xmin,
                ymin,
                xmax,
                ymax,
            })
        }
    }

    /// West edge.
    pub const fn xmin(&self) -> f64 {
        self.xmin
    }

    /// South edge.
    pub const fn ymin(&self) -> f64 {
        self.ymin
    }

    /// East edge.
    pub const fn xmax(&self) -> f64 {
        self.xmax
    }

    /// North edge.
    pub const fn ymax(&self) -> f64 {
        self.ymax
    }
}

/// A cell of a grid: its row, from 0 at the north, and its column, from 0
/// at the west.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    /// Row, from the north.
    pub row: u32,
    /// Column, from the west.
    pub col: u32,
}

/// A north-up grid of square cells (DM-26) whose edges are aligned on its
/// resolution as lasR aligns them (DM-28).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
    res: f64,
    ncols: u32,
    nrows: u32,
}

/// `ROUNDANY(x, m)` of lasR's `macros.h`: `round(x / m) * m`, with C's
/// `round`, which rounds halves away from zero as `f64::round` does.
#[inline]
fn round_any(x: f64, m: f64) -> f64 {
    (x / m).round() * m
}

/// `floor_snapped` of lasR's `Grid.h`: the nearest integer to `q` when `q`
/// is within 1e-6 of it, else `floor(q)`.
#[inline]
pub(crate) fn floor_snapped(q: f64) -> f64 {
    let r = q.round();
    if (q - r).abs() < 1e-6 { r } else { q.floor() }
}

impl Grid {
    /// The grid of resolution `res` that covers a box, aligned as lasR's
    /// `Grid::Grid(xmin, ymin, xmax, ymax, res)` aligns it (DM-28):
    ///
    /// ```text
    /// xmin' = round((xmin − 0.5 × res) / res) × res
    /// xmax' = round((xmax − 0.5 × res) / res) × res + res
    /// ```
    ///
    /// and the same for Y; the numbers of columns and rows are
    /// `round((xmax' − xmin') / res)` and `round((ymax' − ymin') / res)`.
    /// The resolution must be finite and positive; the aligned edges must be
    /// finite and at least one cell apart in `f64`; the columns and rows must
    /// fit in `u32`. lasR also refuses a grid of more than `INT_MAX` cells;
    /// lasr-rs does not (D28, V63): the raster that holds the cells sets its
    /// own limit ([`Raster::new`](crate::Raster::new)).
    pub fn aligned(bbox: &BoundingBox, res: f64) -> Result<Self, Error> {
        Self::aligned_with_margin(bbox, res, 0)
    }

    /// The grid of [`aligned`](Self::aligned) with `margin` cells more on each
    /// side, in the arithmetic of lasR's `Raster::set_chunk`: the raster window
    /// of a chunk with its buffer (DM-30). The errors are those of `aligned`.
    ///
    /// It is not `aligned` of a box that was aligned before: that one would be
    /// a cell larger, since edges on whole cells are moved outwards.
    pub fn aligned_with_margin(bbox: &BoundingBox, res: f64, margin: u32) -> Result<Self, Error> {
        if !(res.is_finite() && res > 0.0) {
            return Err(Error::InvalidResolution { resolution: res });
        }
        let xmin = round_any(bbox.xmin - 0.5 * res, res);
        let xmax = round_any(bbox.xmax - 0.5 * res, res) + res;
        let ymin = round_any(bbox.ymin - 0.5 * res, res);
        let ymax = round_any(bbox.ymax - 0.5 * res, res) + res;
        let beside = f64::from(margin) * res;
        let (xmin, ymin) = (xmin - beside, ymin - beside);
        let (xmax, ymax) = (xmax + beside, ymax + beside);
        let ncols = ((xmax - xmin) / res).round();
        let nrows = ((ymax - ymin) / res).round();
        let invalid = |reason| Error::InvalidGrid {
            xmin: bbox.xmin,
            ymin: bbox.ymin,
            xmax: bbox.xmax,
            ymax: bbox.ymax,
            resolution: res,
            reason,
        };
        if ![xmin, ymin, xmax, ymax].iter().all(|v| v.is_finite()) {
            return Err(invalid("its aligned edges overflow f64"));
        }
        // An edge plus the resolution rounds back to the edge: the cells
        // would have no width in f64 (lasR's arithmetic gives 0 columns).
        if ncols < 1.0 || nrows < 1.0 {
            return Err(invalid(
                "the resolution is too fine for coordinates this large: f64 cannot tell \
                 the edges of a cell apart",
            ));
        }
        if ncols > f64::from(u32::MAX) || nrows > f64::from(u32::MAX) {
            return Err(invalid(
                "it would have more than 4,294,967,295 columns or rows",
            ));
        }
        Ok(Self {
            xmin,
            ymin,
            xmax,
            ymax,
            res,
            // Exact: whole numbers within the range of u32.
            ncols: ncols as u32,
            nrows: nrows as u32,
        })
    }

    /// The cell of a point, as lasR's `Grid::cell_from_xy` computes it
    /// (DM-29): `col = snap((x − xmin) / res)` and
    /// `row = snap((ymax − y) / res)`, `snap` being lasR's `floor_snapped`; a
    /// point on the south edge, or whose row is beyond the last, takes the
    /// last row; a point on the east edge, or whose column is beyond the
    /// last, the last column. A point on a vertical cell line thus falls in
    /// the cell east of it, a point on a horizontal line in the cell south
    /// of it.
    ///
    /// `None` for a point outside the closed grid, where lasR returns -1,
    /// and for a coordinate that is not a number, for which lasR's result is
    /// undefined.
    #[inline]
    pub fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        if !(x >= self.xmin && x <= self.xmax && y >= self.ymin && y <= self.ymax) {
            return None;
        }
        // Both quotients are at least 0 and at most a little above the
        // number of columns or rows, so the conversions below are exact.
        let [row, col] = self.row_and_column(x, y);
        let row = if y == self.ymin || row >= f64::from(self.nrows) {
            self.nrows - 1
        } else {
            row as u32
        };
        let col = if x == self.xmax || col >= f64::from(self.ncols) {
            self.ncols - 1
        } else {
            col as u32
        };
        Some(Cell { row, col })
    }

    /// The row and the column of a place, whole numbers that count on beyond the
    /// grid: those of [`cell`](Self::cell) before it moves a point on or beyond
    /// the last line into the last cell, and leaves out the others.
    #[inline]
    pub fn row_and_column(&self, x: f64, y: f64) -> [f64; 2] {
        [
            floor_snapped((self.ymax - y) / self.res),
            floor_snapped((x - self.xmin) / self.res),
        ]
    }

    /// The X and Y of the centre of a cell, also of one beyond the last.
    pub fn centre(&self, cell: Cell) -> [f64; 2] {
        [
            self.xmin + (f64::from(cell.col) + 0.5) * self.res,
            self.ymax - (f64::from(cell.row) + 0.5) * self.res,
        ]
    }

    /// West edge.
    pub const fn xmin(&self) -> f64 {
        self.xmin
    }

    /// South edge.
    pub const fn ymin(&self) -> f64 {
        self.ymin
    }

    /// East edge.
    pub const fn xmax(&self) -> f64 {
        self.xmax
    }

    /// North edge.
    pub const fn ymax(&self) -> f64 {
        self.ymax
    }

    /// The width and height of a cell.
    pub const fn resolution(&self) -> f64 {
        self.res
    }

    /// The number of columns.
    pub const fn ncols(&self) -> u32 {
        self.ncols
    }

    /// The number of rows.
    pub const fn nrows(&self) -> u32 {
        self.nrows
    }

    /// The number of cells.
    pub const fn ncells(&self) -> u64 {
        self.ncols as u64 * self.nrows as u64
    }

    /// The index of a cell in a row-major array of the cells, rows from the
    /// north: `row × ncols + col`, as lasR numbers cells.
    pub const fn index(&self, cell: Cell) -> u64 {
        cell.row as u64 * self.ncols as u64 + cell.col as u64
    }

    /// The number of rows of tiles (IO-55).
    pub const fn tile_rows(&self) -> u32 {
        self.nrows.div_ceil(TILE_SIZE)
    }

    /// The number of columns of tiles.
    pub const fn tile_cols(&self) -> u32 {
        self.ncols.div_ceil(TILE_SIZE)
    }

    /// The rows and the columns of the grid that lie in a tile: fewer than
    /// [`TILE_SIZE`] in the last row and the last column of tiles.
    ///
    /// # Panics
    ///
    /// When the tile is outside the grid.
    pub fn tile_extent(&self, tile: Tile) -> [Range<u32>; 2] {
        assert!(
            tile.row < self.tile_rows() && tile.col < self.tile_cols(),
            "{tile:?} is outside a grid of {} rows and {} columns of tiles",
            self.tile_rows(),
            self.tile_cols()
        );
        let along = |tile: u32, end: u32| {
            let start = tile * TILE_SIZE;
            start..start.saturating_add(TILE_SIZE).min(end)
        };
        [along(tile.row, self.nrows), along(tile.col, self.ncols)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(xmin: f64, ymin: f64, xmax: f64, ymax: f64, res: f64) -> Grid {
        Grid::aligned(&BoundingBox::new(xmin, ymin, xmax, ymax).unwrap(), res).unwrap()
    }

    #[test]
    fn invalid_boxes_and_resolutions() {
        for (xmin, ymin, xmax, ymax) in [
            (1.0, 0.0, 0.0, 1.0),
            (0.0, 1.0, 1.0, 0.0),
            (f64::NAN, 0.0, 1.0, 1.0),
            (0.0, 0.0, f64::INFINITY, 1.0),
        ] {
            assert!(BoundingBox::new(xmin, ymin, xmax, ymax).is_err());
        }
        let b = BoundingBox::new(0.0, 0.0, 10.0, 10.0).unwrap();
        for res in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                Grid::aligned(&b, res).map_err(|e| e.to_string()),
                Err(Error::InvalidResolution { resolution: res }.to_string())
            );
        }
    }

    #[test]
    fn grids_that_cannot_be_made_say_why() {
        let message = |bbox: [f64; 4], res: f64| {
            let b = BoundingBox::new(bbox[0], bbox[1], bbox[2], bbox[3]).unwrap();
            Grid::aligned(&b, res).unwrap_err().to_string()
        };
        assert_eq!(
            message([0.0, 0.0, 1e12, 1.0], 1e-3),
            "no grid of resolution 0.001 over [0, 0, 1000000000000, 1]: it would have more \
             than 4,294,967,295 columns or rows"
        );
        // At 1e17 the spacing of f64 is 16: an edge plus 1 is the edge.
        assert_eq!(
            message([1e17, 0.0, 1e17, 0.0], 1.0),
            "no grid of resolution 1 over [100000000000000000, 0, 100000000000000000, 0]: the \
             resolution is too fine for coordinates this large: f64 cannot tell the edges of \
             a cell apart"
        );
        assert!(message([0.0, 1e17, 1.0, 1e17], 1.0).contains("too fine"));
        assert!(
            message([-f64::MAX, 0.0, f64::MAX, 1.0], f64::MAX)
                .ends_with("its aligned edges overflow f64")
        );
    }

    #[test]
    fn edges_on_whole_cells_round_halves_away_from_zero() {
        // An edge on a multiple of the resolution gives a half in ROUNDANY:
        // round(-0.5) is -1, so a box from 0 to 10 at 1 m starts at -1 and
        // ends at 11.
        let g = grid(0.0, 0.0, 10.0, 10.0, 1.0);
        assert_eq!(
            (g.xmin(), g.ymin(), g.xmax(), g.ymax()),
            (-1.0, -1.0, 11.0, 11.0)
        );
        assert_eq!((g.ncols(), g.nrows(), g.ncells()), (12, 12, 144));
        let g = grid(1.0, -3.0, 9.0, -1.0, 1.0);
        assert_eq!(
            (g.xmin(), g.ymin(), g.xmax(), g.ymax()),
            (1.0, -4.0, 10.0, -1.0)
        );
        // One point makes one cell.
        let g = grid(2.3, 7.7, 2.3, 7.7, 1.0);
        assert_eq!((g.xmin(), g.xmax(), g.ncols(), g.nrows()), (2.0, 3.0, 1, 1));
    }

    #[test]
    fn a_margin_adds_whole_cells() {
        let bbox = BoundingBox::new(0.5, 0.0, 10.0, 7.5).unwrap();
        let g = Grid::aligned_with_margin(&bbox, 2.0, 3).unwrap();
        let inner = Grid::aligned(&bbox, 2.0).unwrap();
        assert_eq!(
            (inner.xmin(), inner.ymin(), inner.xmax(), inner.ymax()),
            (0.0, -2.0, 12.0, 8.0)
        );
        assert_eq!(
            (g.xmin(), g.ymin(), g.xmax(), g.ymax()),
            (-6.0, -8.0, 18.0, 14.0)
        );
        assert_eq!((g.ncols(), g.nrows()), (12, 11));
        assert_eq!(g.row_and_column(18.0, -8.0), [11.0, 12.0]);
        assert_eq!(g.cell(18.0, -8.0), Some(Cell { row: 10, col: 11 }));
        assert_eq!(g.row_and_column(-6.5, 20.0), [-3.0, -1.0]);
        assert!(Grid::aligned_with_margin(&bbox, 2.0, u32::MAX).is_err());
    }

    #[test]
    fn points_on_lines_go_east_and_south_and_edges_into_the_last_cell() {
        let g = grid(0.5, 0.5, 3.5, 2.5, 1.0); // [0, 4] × [0, 3]
        assert_eq!((g.ncols(), g.nrows()), (4, 3));
        let cell = |x, y| g.cell(x, y).map(|c| (c.row, c.col));
        assert_eq!(cell(0.0, 3.0), Some((0, 0))); // north-west corner
        assert_eq!(cell(1.0, 1.5), Some((1, 1))); // vertical line: east
        assert_eq!(cell(1.5, 2.0), Some((1, 1))); // horizontal line: south
        assert_eq!(cell(4.0, 1.5), Some((1, 3))); // east edge: last column
        assert_eq!(cell(1.5, 0.0), Some((2, 1))); // south edge: last row
        assert_eq!(cell(4.0, 0.0), Some((2, 3)));
        assert_eq!(cell(-0.0, 3.0), Some((0, 0)));
        assert_eq!(cell(4.000_000_000_000_001, 1.0), None);
        assert_eq!(cell(-1e-300, 1.0), None);
        assert_eq!(cell(f64::NAN, 1.0), None);
        assert_eq!(cell(1.0, f64::NAN), None);
        assert_eq!(cell(f64::INFINITY, 1.0), None);
        assert_eq!(g.index(Cell { row: 2, col: 3 }), 11);
    }

    #[test]
    fn floor_snapped_snaps_within_a_millionth() {
        assert_eq!(floor_snapped(2.0 - 9.9e-7), 2.0);
        assert_eq!(floor_snapped(2.0 - 1.1e-6), 1.0);
        assert_eq!(floor_snapped(2.0 + 9.9e-7), 2.0);
        assert_eq!(floor_snapped(2.5), 2.0);
        assert_eq!(floor_snapped(0.0), 0.0);
        // A line of a 0.1 m grid computed in f64 can fall just below it.
        assert_eq!(0.3 / 0.1, 2.9999999999999996);
        assert_eq!(floor_snapped(0.3 / 0.1), 3.0);
    }
}
