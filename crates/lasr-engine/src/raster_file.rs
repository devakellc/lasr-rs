//! The raster files of a run, which `load_raster` names (EN-33, ST-15): what the plan
//! asks of them, and the window that a chunk reads.

use std::fmt;
use std::ops::Range;

use lasr_core::crs::{CrsInfo, CrsKind};
use lasr_core::{Cell, NODATA, RasterView};
use lasr_io::geotiff::{GeoTiff, Placement};
use lasr_io::{ByteSources, Error, Location, Warning};

use crate::pipeline::{Matrix, ProductKind};

/// A part of the plane: the lowest x and y, then the highest. It may have no end.
pub(crate) type Area = [f64; 4];

/// All of it.
const EVERYWHERE: Area = [
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
    f64::INFINITY,
    f64::INFINITY,
];

/// The bytes of the cells of a window that are read before the run is asked whether to go
/// on.
const PART: u64 = 4 << 20;

/// The points that a matrix moves out of an area and these heights, `None` when they are
/// not known.
pub(crate) fn moved(
    area: Area,
    heights: Option<[f64; 2]>,
    matrix: &Matrix,
) -> (Area, Option<[f64; 2]>) {
    let rows = matrix.rows();
    let lifts = rows[0][2] != 0.0 || rows[1][2] != 0.0;
    if area.iter().any(|edge| !edge.is_finite()) || (lifts && heights.is_none()) {
        return (EVERYWHERE, None);
    }
    let [x0, y0, x1, y1] = area;
    let [z0, z1] = heights.unwrap_or_default();
    let [low, high] = matrix.bounds([x0, y0, z0], [x1, y1, z1]);
    let area = [low[0], low[1], high[0], high[1]];
    (area, heights.map(|_| [low[2], high[2]]))
}

/// The grid of a raster file: the cells as the file has them, which need not be square,
/// nor lie on multiples of their size (V298, D258).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileGrid {
    placement: Placement,
    nrows: u32,
    ncols: u32,
}

/// The distance, in cells, within which a point lies on a cell line (DM-29).
const ON_A_LINE: f64 = 1e-6;

impl FileGrid {
    /// Where the cells lie.
    pub fn placement(&self) -> Placement {
        self.placement
    }

    /// The rows, counted from the north.
    pub fn nrows(&self) -> u32 {
        self.nrows
    }

    /// The columns, counted from the west.
    pub fn ncols(&self) -> u32 {
        self.ncols
    }

    /// The columns that x lies east of the west edge, and the rows that y lies south of
    /// the north edge.
    fn place(&self, x: f64, y: f64) -> [f64; 2] {
        let p = self.placement;
        [(x - p.xmin) / p.width, (p.ymax - y) / p.height]
    }

    /// The cell that holds a point, by the rule of DM-29: one on a line belongs to the
    /// cell east or south of it, on the east or the south edge of the raster to the last
    /// one. `None` beside the raster.
    pub fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        let [col, row] = self.place(x, y);
        let of = |place: f64, count: u32| {
            let line = place.round();
            let is_on = (place - line).abs() < ON_A_LINE;
            let at = match is_on {
                true if line == f64::from(count) => line - 1.0,
                true => line,
                false => place.floor(),
            };
            // Not of a NaN either. It fits.
            (at >= 0.0 && at < f64::from(count)).then_some(at as u32)
        };
        Some(Cell {
            row: of(row, self.nrows)?,
            col: of(col, self.ncols)?,
        })
    }

    /// The centre of a cell.
    pub fn centre(&self, cell: Cell) -> [f64; 2] {
        let p = self.placement;
        [
            p.xmin + (f64::from(cell.col) + 0.5) * p.width,
            p.ymax - (f64::from(cell.row) + 0.5) * p.height,
        ]
    }

    /// The edges of the raster.
    fn area(&self) -> Area {
        let p = self.placement;
        [
            p.xmin,
            p.ymax - f64::from(self.nrows) * p.height,
            p.xmin + f64::from(self.ncols) * p.width,
            p.ymax,
        ]
    }

    /// Whether the raster and an area share more than an edge, as lasR tells it.
    pub(crate) fn meets(&self, area: Area) -> bool {
        let of = self.area();
        !(area[0] >= of[2] || area[2] <= of[0] || area[1] >= of[3] || area[3] <= of[1])
    }

    /// The rows and the columns of the cells that an area meets, with one more on each
    /// side: a point at its edge is between the centres of cells on both. None when the
    /// raster does not reach so far.
    pub(crate) fn window(&self, area: Area) -> [Range<u32>; 2] {
        let [west, north] = self.place(area[0], area[3]);
        let [east, south] = self.place(area[2], area[1]);
        // Saturates, and is within the raster.
        let of = |first: f64, last: f64, count: u32| {
            let within = |at: f64| at.clamp(0.0, f64::from(count)) as u32;
            within(first.floor() - 1.0)..within(last.floor() + 2.0)
        };
        let all = [of(north, south, self.nrows), of(west, east, self.ncols)];
        match all.iter().any(|range| range.is_empty()) {
            true => [0..0, 0..0],
            false => all,
        }
    }

    /// Why the cells are not those of a grid of the run (DM-26, DM-28); `None` when they
    /// are square and lie on multiples of their size.
    pub fn beside(&self) -> Option<BesideTheGrid> {
        let p = self.placement;
        // Over the whole raster no cell may leave its line.
        let count = f64::from(self.nrows.max(self.ncols));
        if (p.width - p.height).abs() * count > ON_A_LINE * p.width {
            return Some(BesideTheGrid::NotSquare);
        }
        let is_multiple = |edge: f64| {
            let cells = edge / p.width;
            (cells - cells.round()).abs() < ON_A_LINE
        };
        let on = is_multiple(p.xmin) && is_multiple(p.ymax);
        (!on).then_some(BesideTheGrid::Shifted)
    }
}

/// Why a raster is not on a grid of the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BesideTheGrid {
    /// Its cells are not square.
    NotSquare,
    /// They do not lie on multiples of their size.
    Shifted,
}

/// The file of a `load_raster`, open for the run.
#[derive(Debug)]
pub struct RasterFile {
    file: GeoTiff,
    location: Location,
    band: u32,
    grid: FileGrid,
}

impl RasterFile {
    /// Reads what a file says of its raster, and none of its cells.
    ///
    /// # Errors
    ///
    /// Those of [`GeoTiff::open_at`]; a file without the band.
    pub fn open(sources: &ByteSources, location: &Location, band: u32) -> Result<Self, Error> {
        let file = GeoTiff::open_at(sources, location)?;
        file.read(band, 0..0, 0..0, &mut [])?;
        let grid = FileGrid {
            placement: file.placement(),
            nrows: file.nrows(),
            ncols: file.ncols(),
        };
        Ok(Self {
            file,
            location: location.clone(),
            band,
            grid,
        })
    }

    /// Where the file is.
    pub fn location(&self) -> &Location {
        &self.location
    }

    /// Where its cells lie.
    pub fn grid(&self) -> &FileGrid {
        &self.grid
    }

    /// What its CRS says, when it has one.
    pub fn crs(&self) -> Option<&CrsInfo> {
        self.file.crs().map(|crs| crs.info())
    }

    /// Why it has no CRS when there may be one beside it.
    pub(crate) fn warnings(&self) -> &[Warning] {
        self.file.warnings()
    }

    /// The size of a cell, the longer side: how far beyond itself a stage needs points
    /// or cells that asks for one cell more.
    pub fn cell(&self) -> f64 {
        self.grid.placement.width.max(self.grid.placement.height)
    }

    /// The bytes of the cells of the window of an area.
    pub(crate) fn window_bytes(&self, area: Area) -> u64 {
        let [rows, cols] = self.grid.window(area);
        rows.len() as u64 * cols.len() as u64 * size_of::<f32>() as u64
    }

    /// The same file, that keeps the strips and tiles it unpacks up to `most` bytes, and
    /// no more than the windows of all chunks need: of `rows` rows at most and, all
    /// together, of `cols` columns. Chunks that run at once are of two rows of chunks at
    /// most as a rule. With less room than that, neighbours still share some.
    #[must_use]
    pub(crate) fn with_store(self, [rows, cols]: [u32; 2], most: u64) -> Self {
        let needed = self.file.store_for(rows, cols).saturating_mul(2);
        Self {
            file: self.file.with_store(needed.min(most)),
            ..self
        }
    }

    /// The most bytes of strips and tiles that are kept, once for the run.
    pub fn store_memory(&self) -> u64 {
        self.file.store_memory()
    }

    /// The most bytes that reading a window holds beside its cells.
    pub(crate) fn reading_bytes(&self) -> u64 {
        self.file.memory()
    }

    /// Reads the window of an area, from a thread that may wait (EN-19). `check` is
    /// asked between two parts of it whether to go on (EN-45).
    ///
    /// # Errors
    ///
    /// Those of `check` and of [`GeoTiff::read`]; a window that the machine has no
    /// memory for.
    pub(crate) fn read<E: From<Error>>(
        &self,
        area: Area,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<RasterWindow, E> {
        let [rows, cols] = self.grid.window(area);
        let mut cells = Vec::new();
        let count = rows.len().checked_mul(cols.len());
        let is_there = count.is_some_and(|count| cells.try_reserve_exact(count).is_ok());
        if !is_there {
            return Err(Error::UnsupportedRaster {
                location: self.location.to_string(),
                reason: format!(
                    "there is no memory for the {} rows and {} columns that a chunk needs of it",
                    rows.len(),
                    cols.len()
                ),
            }
            .into());
        }
        cells.resize(count.unwrap_or(0), NODATA);
        let mut rest = cells.as_mut_slice();
        for part in parts(&rows, cols.len(), self.file.block_shape().0) {
            check()?;
            let (now, later) = rest.split_at_mut(part.len() * cols.len());
            self.file.read(self.band, part, cols.clone(), now)?;
            rest = later;
        }
        Ok(RasterWindow {
            grid: self.grid,
            rows,
            cols,
            cells,
        })
    }
}

/// Cuts the rows of a window between strips or tiles, so that none is unpacked twice, in
/// parts of some [`PART`] bytes, or of one row of strips or tiles where that is more.
fn parts(rows: &Range<u32>, ncols: usize, block: u32) -> impl Iterator<Item = Range<u32>> {
    let block = u64::from(block.max(1));
    let of_block = block * (ncols.max(1) * size_of::<f32>()) as u64;
    let step = block * (PART / of_block).max(1);
    let (mut start, end) = (rows.start, rows.end);
    std::iter::from_fn(move || {
        let cut = (u64::from(start) / step + 1) * step;
        let part = start..end.min(u32::try_from(cut).unwrap_or(u32::MAX));
        start = part.end;
        (!part.is_empty()).then_some(part)
    })
}

/// The cells of one band of a raster file that a chunk needs: the product of
/// `load_raster` (EN-33).
#[derive(Clone, Debug)]
pub struct RasterWindow {
    grid: FileGrid,
    rows: Range<u32>,
    cols: Range<u32>,
    cells: Vec<f32>,
}

impl RasterWindow {
    /// The grid of the whole raster, by which cells are counted.
    pub fn grid(&self) -> &FileGrid {
        &self.grid
    }

    /// The cells as the file has them, NaN included, row by row from the north, those
    /// without data [`NODATA`].
    pub fn cells(&self) -> &[f32] {
        &self.cells
    }
}

impl RasterView for RasterWindow {
    fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        self.grid.cell(x, y)
    }

    fn bands(&self) -> usize {
        1
    }

    fn value(&self, band: usize, cell: Cell) -> Option<f32> {
        assert_eq!(band, 0, "a raster without this band");
        if !(self.rows.contains(&cell.row) && self.cols.contains(&cell.col)) {
            return None;
        }
        let row = (cell.row - self.rows.start) as usize;
        let col = (cell.col - self.cols.start) as usize;
        let value = self.cells[row * self.cols.len() + col];
        // A NaN that the file does not name is no value either (D321).
        (value != NODATA && !value.is_nan()).then_some(value)
    }

    fn centre(&self, cell: Cell) -> [f64; 2] {
        self.grid.centre(cell)
    }

    fn raster_size(&self) -> [u32; 2] {
        [self.grid.nrows, self.grid.ncols]
    }

    fn rows(&self) -> Range<u32> {
        self.rows.clone()
    }

    fn cols(&self) -> Range<u32> {
        self.cols.clone()
    }

    /// The file knows them all.
    fn complete(&self) -> [Range<u32>; 2] {
        [self.rows(), self.cols()]
    }
}

impl crate::engine::Connectable for RasterWindow {
    fn kind(&self) -> ProductKind {
        ProductKind::Raster
    }

    fn held(&self) -> usize {
        size_of_val(self.cells.as_slice())
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        Some(self)
    }
}

/// Whether two CRS are known to differ in the plane: by their codes when both have one,
/// else by their kind or their unit. The keys of a raster and the WKT of a point cloud
/// are of the same CRS most often, whatever their texts.
pub(crate) fn differ(a: &CrsInfo, b: &CrsInfo) -> bool {
    if let (Some(a), Some(b)) = (a.horizontal, b.horizontal) {
        return a != b;
    }
    if let (Some(a), Some(b)) = (a.horizontal_kind, b.horizontal_kind)
        && a != b
    {
        return true;
    }
    match (&a.linear_unit, &b.linear_unit) {
        (Some(a), Some(b)) => (a.factor - b.factor).abs() > 1e-9 * b.factor,
        _ => false,
    }
}

/// A CRS in a message: its code, else its kind and unit.
pub(crate) struct Shown<'c>(pub(crate) &'c CrsInfo);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(code) = self.0.horizontal {
            return write!(f, "EPSG:{code}");
        }
        f.write_str(match self.0.horizontal_kind {
            Some(CrsKind::Projected) => "a projected CRS without a code",
            Some(CrsKind::Geographic) => "a geographic CRS without a code",
            _ => "a CRS without a code",
        })?;
        match &self.0.linear_unit {
            Some(unit) => write!(f, ", in units of {} m", unit.factor),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use lasr_io::{Environment, HttpSettings};

    use super::*;
    use lasr_core::Crs;

    fn grid(xmin: f64, ymax: f64, width: f64, height: f64) -> FileGrid {
        FileGrid {
            placement: Placement {
                xmin,
                ymax,
                width,
                height,
            },
            nrows: 4,
            ncols: 5,
        }
    }

    #[test]
    fn the_cell_of_a_point_is_that_of_the_file() {
        // 10 wide and 5 high, 4 beside a multiple of 10.
        let grid = grid(1004.0, 2020.0, 10.0, 5.0);
        let cell = |x, y| grid.cell(x, y).map(|cell| (cell.row, cell.col));
        assert_eq!(cell(1004.0, 2020.0), Some((0, 0)));
        assert_eq!(cell(1013.9, 2019.0), Some((0, 0)));
        // On a line, or as good as on it: east and south of it.
        assert_eq!(cell(1014.0, 2015.0), Some((1, 1)));
        assert_eq!(cell(1014.0 - 5e-6, 2015.0 + 2e-6), Some((1, 1)));
        assert_eq!(cell(1014.0 - 5e-5, 2015.0 + 5e-5), Some((0, 0)));
        // The outer edges, and beyond them.
        assert_eq!(cell(1054.0, 2000.0), Some((3, 4)));
        assert_eq!(cell(1054.1, 2010.0), None);
        assert_eq!(cell(1003.9, 2010.0), None);
        assert_eq!(cell(1010.0, 1999.9), None);
        assert_eq!(cell(1010.0, 2020.1), None);
        assert_eq!(cell(f64::NAN, 2010.0), None);
        assert_eq!(cell(f64::INFINITY, 2010.0), None);
        for row in 0..4 {
            for col in 0..5 {
                let cell = Cell { row, col };
                let [x, y] = grid.centre(cell);
                assert_eq!(grid.cell(x, y), Some(cell));
            }
        }
    }

    #[test]
    fn a_window_has_the_cells_around_the_area() {
        let grid = grid(0.0, 40.0, 10.0, 10.0);
        let window = |area: Area| {
            let [rows, cols] = grid.window(area);
            (rows.start, rows.end, cols.start, cols.end)
        };
        assert_eq!(window([21.0, 21.0, 22.0, 22.0]), (0, 3, 1, 4));
        assert_eq!(window([0.0, 0.0, 5.0, 5.0]), (2, 4, 0, 2));
        assert_eq!(window([-1e9, -1e9, 1e9, 1e9]), (0, 4, 0, 5));
        assert_eq!(window(EVERYWHERE), (0, 4, 0, 5));
        // Beside the raster by less than a cell, and by more.
        assert_eq!(window([55.0, 0.0, 56.0, 5.0]), (2, 4, 4, 5));
        assert_eq!(window([75.0, 0.0, 76.0, 5.0]), (0, 0, 0, 0));
        assert_eq!(window([0.0, -30.0, 5.0, -25.0]), (0, 0, 0, 0));
        // Only an edge is shared: lasR refuses such a file.
        assert!(!grid.meets([50.0, 0.0, 60.0, 5.0]) && !grid.meets([0.0, 40.0, 5.0, 45.0]));
        assert!(grid.meets([49.0, 0.0, 60.0, 5.0]) && grid.meets([7.0, 7.0, 7.0, 7.0]));
    }

    /// D321: a NaN is no value, whether or not the file names one.
    #[test]
    fn a_window_has_values_where_the_file_has_some() {
        let window = RasterWindow {
            grid: grid(0.0, 40.0, 10.0, 10.0),
            rows: 1..2,
            cols: 2..5,
            cells: vec![f32::NAN, NODATA, 7.5],
        };
        let value = |col| window.value(0, Cell { row: 1, col });
        assert_eq!([1, 2, 3, 4].map(value), [None, None, None, Some(7.5)]);
        assert_eq!(window.value(0, Cell { row: 0, col: 4 }), None);
    }

    /// It has the band that was asked for, whichever that is in the file.
    #[test]
    #[should_panic(expected = "a raster without this band")]
    fn a_window_has_one_band() {
        let window = RasterWindow {
            grid: grid(0.0, 40.0, 10.0, 10.0),
            rows: 0..1,
            cols: 0..1,
            cells: vec![7.5],
        };
        assert_eq!((window.bands(), window.complete()), (1, [0..1, 0..1]));
        window.value(1, Cell { row: 0, col: 0 });
    }

    #[test]
    fn which_rasters_are_on_a_grid_of_the_run() {
        assert_eq!(grid(1000.0, 2020.0, 10.0, 10.0).beside(), None);
        assert_eq!(grid(273_400.1, 5_274_400.3, 0.1, 0.1).beside(), None);
        let shifted = Some(BesideTheGrid::Shifted);
        assert_eq!(grid(1004.0, 2020.0, 10.0, 10.0).beside(), shifted);
        assert_eq!(grid(1000.0, 2024.0, 10.0, 10.0).beside(), shifted);
        let uneven = grid(1000.0, 2020.0, 10.0, 5.0).beside();
        assert_eq!(uneven, Some(BesideTheGrid::NotSquare));
    }

    #[test]
    fn where_a_matrix_moves_an_area() {
        let of = |numbers: [f64; 8]| {
            let mut all = [0.0; 16];
            all[..8].copy_from_slice(&numbers);
            all[10] = 1.0;
            all[15] = 1.0;
            Matrix::new(all).unwrap()
        };
        let quarter = of([0.0, -1.0, 0.0, 100.0, 1.0, 0.0, 0.0, 0.0]);
        let (area, heights) = moved([1.0, 2.0, 3.0, 5.0], None, &quarter);
        assert_eq!((area, heights), ([95.0, 1.0, 98.0, 3.0], None));
        // One that tilts needs the heights.
        let tilts = of([1.0, 0.0, 2.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let (area, heights) = moved([1.0, 2.0, 3.0, 5.0], Some([10.0, 20.0]), &tilts);
        assert_eq!(area, [21.0, 2.0, 43.0, 5.0]);
        assert_eq!(heights, Some([10.0, 20.0]));
        assert_eq!(moved([1.0, 2.0, 3.0, 5.0], None, &tilts).0, EVERYWHERE);
        assert_eq!(moved(EVERYWHERE, None, &quarter).0, EVERYWHERE);
    }

    #[test]
    fn when_two_crs_differ() {
        let crs = |code| Crs::given(Some(code), None).unwrap().unwrap().crs;
        let of = |code| crs(code).info().clone();
        let without = |mut info: CrsInfo| {
            info.horizontal = None;
            info
        };
        let (utm17, utm18, feet) = (of(26917), of(26918), of(2263));
        assert!(differ(&utm17, &utm18) && !differ(&utm17, &utm17));
        // Without a code, what is known: the unit, the kind.
        assert!(!differ(&without(utm17.clone()), &utm18));
        assert!(differ(&without(utm17.clone()), &feet));
        assert!(differ(&without(of(4326)), &utm17));
        assert_eq!(Shown(&utm17).to_string(), "EPSG:26917");
        assert_eq!(
            Shown(&without(utm17)).to_string(),
            "a projected CRS without a code, in units of 1 m"
        );
    }

    /// EN-45: a window is read in parts that no strip or tile is in two of, and the run
    /// is asked before each.
    #[test]
    fn a_window_is_read_in_parts_between_strips() {
        let of = |rows: Range<u32>, ncols, block| -> Vec<u32> {
            let mut end = rows.start;
            let ends = parts(&rows, ncols, block).map(|part| {
                assert_eq!(part.start, end);
                end = part.end;
                end
            });
            ends.collect()
        };
        assert_eq!(of(3..3, 10, 8), [0; 0]);
        assert_eq!(of(3..30, 10, 8), [30]);
        // The last row of each part. With 1 MiB a row, four rows at a time, as strips of
        // 1, 2 or 3 allow.
        let row = 1 << 18;
        assert_eq!(of(3..10, row, 1), [4, 8, 10]);
        assert_eq!(of(3..10, row, 2), [4, 8, 10]);
        assert_eq!(of(3..10, row, 3), [6, 9, 10]);
        // One strip is never cut, and the last row that can be is no end.
        assert_eq!(of(3..100, row, 512), [100]);
        let last = u32::MAX;
        assert_eq!(of(last - 1..last, row, last), [last]);

        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data");
        let location = root.join("raster").join("topo_10m.tif");
        let location = Location::parse(location.to_str().unwrap()).unwrap();
        let file = RasterFile::open(&sources, &location, 1).unwrap();
        let everywhere = |check: Result<(), Error>| {
            let mut check = Some(check);
            file.read(EVERYWHERE, || check.take().unwrap())
        };
        assert_eq!(everywhere(Ok(())).unwrap().cells().len(), 32 * 32);
        let stopped = Error::Catalog {
            reason: "stopped".into(),
        };
        assert!(
            everywhere(Err(stopped))
                .unwrap_err()
                .to_string()
                .contains("stopped")
        );
    }
}
