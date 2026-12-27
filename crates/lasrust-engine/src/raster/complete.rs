//! Which cells of the window of a chunk hold what a run of one chunk would give them
//! (DM-30).

use lasrust_core::{BoundingBox, Cell, Grid};

use super::Block;
use super::cells::is_in_disc;
use crate::plan::Clip;

/// How near to a line of cells a point is on it, as a part of their side (DM-29).
const NEAR: f64 = 1e-6;

/// The cells of a window that have all their points ([`MergedCells::complete`]). The
/// others may lack some.
///
/// [`MergedCells::complete`]: super::MergedCells::complete
#[derive(Clone, Debug)]
pub struct Complete {
    /// No other cell is.
    within: Block,
    /// Which of these are, where not all.
    test: Option<Test>,
    /// The same, said of each of them, row by row.
    each: Option<Vec<bool>>,
    /// The largest block of them.
    block: Block,
}

#[derive(Clone, Debug)]
struct Test {
    grid: Grid,
    /// How far beside a cell the points lie that it goes by.
    around: f64,
    /// The box of the points of the run.
    of: BoundingBox,
    read: Read,
}

/// Where the points are that the chunk has read.
#[derive(Clone, Debug)]
enum Read {
    /// In a disc.
    Disc([f64; 3]),
    /// Around the area of the reader.
    Area(Clip),
    /// Not in the files with these boxes.
    Beside(Vec<BoundingBox>),
}

impl From<&Block> for Complete {
    /// These cells and no others.
    fn from(block: &Block) -> Self {
        Self {
            within: block.clone(),
            test: None,
            each: None,
            block: block.clone(),
        }
    }
}

impl Complete {
    /// Of these cells those for which `each` holds, row by row.
    ///
    /// # Panics
    ///
    /// When `each` is not as long as the block has cells.
    pub fn each(within: Block, each: Vec<bool>) -> Self {
        assert_eq!(each.len() as u64, within.len(), "one for each cell");
        Self {
            block: within.largest(|cell| each[place(&within, cell)]),
            within,
            test: None,
            each: Some(each),
        }
    }

    /// The bytes that it keeps for its cells.
    pub(super) fn held(&self) -> usize {
        self.each.as_ref().map_or(0, Vec::capacity)
    }

    /// Of some cells those that a disc reaches around, whose centre and radius are given:
    /// all points of the run in it were read. Those lie in the box `of`, and those that a
    /// cell goes by up to `around` beside it.
    pub(super) fn in_disc(
        within: Block,
        grid: &Grid,
        around: f64,
        of: BoundingBox,
        disc: [f64; 3],
    ) -> Self {
        Self::tested(within, grid, around, of, Read::Disc(disc))
    }

    /// Of some cells those that lie where the area of the reader left no point out.
    pub(super) fn in_area(
        within: Block,
        grid: &Grid,
        around: f64,
        of: BoundingBox,
        area: Clip,
    ) -> Self {
        Self::tested(within, grid, around, of, Read::Area(area))
    }

    /// Of some cells those that are beside files which were not read.
    ///
    /// Each cell is held against each of these files: 100 million cells and 100 files take
    /// about a minute. Only files that are read alone leave files unread that overlap a chunk.
    pub(super) fn beside(
        within: Block,
        grid: &Grid,
        around: f64,
        of: BoundingBox,
        unread: Vec<BoundingBox>,
    ) -> Self {
        match unread.is_empty() {
            true => Self::from(&within),
            false => Self::tested(within, grid, around, of, Read::Beside(unread)),
        }
    }

    fn tested(within: Block, grid: &Grid, around: f64, of: BoundingBox, read: Read) -> Self {
        let test = Test {
            grid: *grid,
            around,
            of,
            read,
        };
        Self {
            block: within.largest(|cell| test.holds(cell)),
            within,
            test: Some(test),
            each: None,
        }
    }

    /// Whether a cell is one of them.
    pub fn contains(&self, cell: Cell) -> bool {
        if self.block.contains(cell) {
            return true;
        }
        let holds = || match (&self.each, &self.test) {
            (Some(each), _) => each[place(&self.within, cell)],
            (None, Some(test)) => test.holds(cell),
            (None, None) => false,
        };
        self.within.contains(cell) && holds()
    }

    /// The largest block of them, of several the first by its last row and then by its
    /// first column.
    pub fn block(&self) -> &Block {
        &self.block
    }
}

/// The place of a cell of a block, row by row.
fn place(block: &Block, cell: Cell) -> usize {
    let (row, col) = (cell.row - block.rows.start, cell.col - block.cols.start);
    row as usize * block.cols.len() + col as usize
}

impl Test {
    /// A box that holds every point that a cell goes by, and no line of cells beside them.
    fn square(&self, cell: Cell) -> [f64; 4] {
        let res = self.grid.resolution();
        let ([x, y], half) = (self.grid.centre(cell), 0.5 * res + self.around);
        let [west, south, east, north] = [x - half, y - half, x + half, y + half];
        let near = NEAR * res;
        // A point on the line to the east or to the south is in the next cell, unless
        // that line is the last of the raster.
        let is_shared = |is_last: bool| self.around > 0.0 || is_last;
        let of_east = is_shared(east + near >= self.of.xmax());
        let of_south = is_shared(south - near <= self.of.ymin());
        [
            west - near,
            if of_south {
                south - near
            } else {
                south + 0.5 * near
            },
            if of_east {
                east + near
            } else {
                east - 0.5 * near
            },
            north + near,
        ]
    }

    fn holds(&self, cell: Cell) -> bool {
        let square = self.square(cell);
        let shared = |b: &BoundingBox| {
            let [west, south, east, north] = square;
            let shared = [
                west.max(b.xmin()),
                south.max(b.ymin()),
                east.min(b.xmax()),
                north.min(b.ymax()),
            ];
            (shared[0] <= shared[2] && shared[1] <= shared[3]).then_some(shared)
        };
        match &self.read {
            Read::Disc(disc) => shared(&self.of).is_none_or(|shared| is_in_disc(shared, *disc)),
            Read::Area(area) => shared(&self.of).is_none_or(|shared| area.holds_box(shared)),
            Read::Beside(unread) => unread.iter().all(|b| shared(b).is_none()),
        }
    }
}

impl Block {
    /// The largest block of these cells for which `holds` does; of several the first by
    /// its last row and then by its first column. Empty when it does for none.
    pub fn largest(&self, holds: impl Fn(Cell) -> bool) -> Self {
        let mut best = (0, Self::default());
        // How many cells above the end of each column are held in a row, and the columns
        // from which a block of such a height can go on.
        let mut heights = vec![0_u32; self.cols.len()];
        let mut open: Vec<(u32, u32)> = Vec::new();
        for row in self.rows.clone() {
            for (height, col) in heights.iter_mut().zip(self.cols.clone()) {
                *height = if holds(Cell { row, col }) {
                    *height + 1
                } else {
                    0
                };
            }
            let ends = self.cols.start..=self.cols.end;
            for (col, height) in ends.zip(heights.iter().copied().chain([0])) {
                let mut from = col;
                while let Some(&(start, high)) = open.last().filter(|(_, high)| *high >= height) {
                    let size = u64::from(high) * u64::from(col - start);
                    if size > best.0 {
                        let block = Self {
                            rows: row + 1 - high..row + 1,
                            cols: start..col,
                        };
                        best = (size, block);
                    }
                    from = start;
                    open.pop();
                }
                open.push((from, height));
            }
            open.clear();
        }
        best.1
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::{NODATA, RasterView, Scaling};

    use super::super::{Layout, Merge, MergedCells, Moved, Patch, RasterWindow};
    use super::*;
    use crate::engine::Connectable;
    use crate::pipeline::{Matrix, Query};
    use crate::plan::{Buffer, Chunks, Cutting, Need, Place, PlanError, Source, Split};

    /// In the place of the side of a chunk: chunks by file, each cut in four.
    const SPLIT: f64 = -1.0;

    fn boxed([xmin, ymin, xmax, ymax]: [f64; 4]) -> BoundingBox {
        BoundingBox::new(xmin, ymin, xmax, ymax).unwrap()
    }

    fn cut(boxes: &[[f64; 4]], cutting: &Cutting<'_>) -> Chunks {
        let of = |b: &[f64; 4]| Source {
            stem: "f".into(),
            bounds: boxed(*b),
        };
        Chunks::new(boxes.iter().map(of).collect(), cutting).unwrap()
    }

    /// Where points are between two ends: there, on every line of cells, nearer to it than
    /// `snap` allows and farther, and beside the middle of cells.
    fn places([low, high]: [f64; 2]) -> impl Iterator<Item = f64> {
        let beside = [
            0.0,
            -1e-7,
            1e-7,
            // In the cell after the line all the same (DM-29): to the east or the south.
            -9e-7,
            9e-7,
            -1e-5,
            1e-5,
            0.5 - 1e-5,
            0.5 - 1e-7,
            0.5,
            0.5 + 1e-7,
            0.5 + 1e-5,
        ];
        let all = (-6..=10).flat_map(move |v| beside.map(|by| f64::from(v) + by));
        let all = all.filter(move |v| (low..=high).contains(v));
        all.chain([low, high])
    }

    /// The row and the column of a cell from the origin of the coordinates.
    fn key(grid: &Grid, cell: Cell) -> [i64; 2] {
        grid.centre(cell).map(|v| v.floor() as i64)
    }

    /// DM-30: a cell is complete when the chunk has read every point that counts in it,
    /// by the test that says which it reads, and only then.
    #[test]
    fn a_cell_is_complete_when_no_point_of_it_was_left_out() {
        let circle = |x, y, radius| Query::Circle { x, y, radius };
        let rectangle = |b| Query::Rectangle(boxed(b));
        let one = &[[-4.7, -4.6, 8.7, 7.6]][..];
        let several = &[
            [-4.7, -4.6, 2.0, 7.6],
            [2.0, -4.6, 8.7, 1.5],
            [0.5, 0.0, 8.7, 7.6],
        ][..];
        // Files that lie on the last lines of the raster alone, which are in its last column
        // and its last row.
        let on_lines = &[
            [-5.0, 1.0, -1.0, 7.0],
            [-1.0, 1.0, -1.0, 3.0],
            [-5.0, 1.0, -2.0, 1.0],
        ][..];
        let queries = [
            vec![circle(1.3, 2.1, 3.37)],
            // Its box holds the files and it does not; and one that does.
            vec![circle(2.0, 1.5, 8.13)],
            vec![circle(2.0, 1.5, 12.0)],
            vec![
                rectangle([-2.0, -1.0, 3.0, 4.0]),
                rectangle([0.5, 0.5, 20.0, 6.0]),
            ],
            vec![],
        ];
        let need = Need {
            distance: 1.0,
            cell: 1.0,
        };
        let buffers = [
            Buffer::NONE,
            Buffer::new(0.0, [need]).unwrap(),
            // Its end is on a line.
            Buffer::new(2.0, []).unwrap(),
            // Its end is so near before a line that points beyond it are in the cell after.
            Buffer::new(2.0 + 7e-7, []).unwrap(),
        ];
        let scaling = [Scaling::new(1e-7, 0.0).unwrap(); 2];
        let (mut complete, mut partial) = (0, 0);
        for (boxes, queries, buffer, chunk, window) in [one, several, on_lines]
            .into_iter()
            .flat_map(|boxes| queries.iter().map(move |queries| (boxes, queries)))
            .flat_map(|(a, b)| buffers.iter().map(move |buffer| (a, b, *buffer)))
            .flat_map(|(a, b, c)| [0.0, 7.0, SPLIT].map(move |chunk| (a, b, c, chunk)))
            .flat_map(|(a, b, c, d)| [1.0, 2.0].map(move |window| (a, b, c, d, window)))
        {
            if chunk != 0.0 && !queries.is_empty() {
                continue;
            }
            let cutting = Cutting {
                chunk: if chunk == SPLIT { 0.0 } else { chunk },
                queries,
                buffer,
                ..Cutting::default()
            };
            let mut chunks = cut(boxes, &cutting);
            if chunk == SPLIT {
                let split = Split {
                    target: 1,
                    max_depth: 1,
                };
                let root = boxed([-6.0, -6.0, 10.0, 10.0]);
                let halves = chunks.split::<PlanError>(&split, |_| Some(root), |_, _| Ok(2));
                halves.unwrap();
            }
            let whole = cut(boxes, &Cutting::default());
            // Rounding can put a point into the square of a window from as near as this.
            let near = if window > 1.0 { 4e-7 } else { 0.0 };
            let whole = MergedCells::new(&whole, 1.0, window + near, false).unwrap();
            let b = chunks.bounds();
            let b = [b.xmin(), b.ymin(), b.xmax(), b.ymax()];
            let catalog = cut(&[b], &Cutting::default()).get(0).unwrap();
            let all = whole.around(&catalog).unwrap();
            let run = *all.grid();
            // Every point, with the cells that it counts in.
            let points = chunks.sources().iter().map(|source| {
                let b = source.bounds;
                let xs = places([b.xmin(), b.xmax()]).map(|x| scaling[0].stored(x).unwrap());
                let ys = places([b.ymin(), b.ymax()]).map(|y| scaling[1].stored(y).unwrap());
                let ys: Vec<i32> = ys.collect();
                let of = |x: i32, y: i32| {
                    let (x, y) = (scaling[0].coordinate(x), scaling[1].coordinate(y));
                    match window > 1.0 {
                        true => all.window(x, y),
                        false => all.cell(x, y).map_or(Block::default(), |cell| Block {
                            rows: cell.row..cell.row + 1,
                            cols: cell.col..cell.col + 1,
                        }),
                    }
                };
                let points = xs.flat_map(|x| ys.iter().map(move |&y| (x, y)));
                let points = points.map(|(x, y)| (x, y, of(x, y)));
                points.collect::<Vec<_>>()
            });
            let points: Vec<_> = points.collect();
            let cells = MergedCells::new(&chunks, 1.0, window, false).unwrap();
            for of in chunks.iter() {
                let here = cells.around(&of).unwrap();
                let found = cells.complete(&chunks, &of, 0.0).unwrap();
                // The cells that lack a point.
                let mut lacking = vec![false; (run.nrows() * run.ncols()) as usize];
                for (index, points) in points.iter().enumerate() {
                    let mut read = vec![Place::Dropped; points.len()];
                    if of.sources().iter().any(|source| source.index == index) {
                        let x: Vec<i32> = points.iter().map(|p| p.0).collect();
                        let y: Vec<i32> = points.iter().map(|p| p.1).collect();
                        of.test(index, scaling).places(&x, &y, &mut read);
                    }
                    let left_out = points.iter().zip(read);
                    let left_out = left_out.filter(|(_, place)| *place == Place::Dropped);
                    for cell in left_out.flat_map(|(point, _)| point.2.cells()) {
                        lacking[run.index(cell) as usize] = true;
                    }
                }
                for cell in here.block().cells() {
                    let [x, y] = here.grid().centre(cell);
                    // One beyond the raster holds no point, whether or not that is known.
                    let Some(of_run) = run.cell(x, y) else {
                        continue;
                    };
                    let is_complete = !lacking[run.index(of_run) as usize];
                    // Of one that only touches the box of the run it need not be known.
                    let is_beside =
                        x + 0.5 <= b[0] || y + 0.5 <= b[1] || x - 0.5 >= b[2] || y - 0.5 >= b[3];
                    let is_found = found.contains(cell);
                    assert!(
                        is_found == is_complete || (is_beside && !is_found),
                        "{cutting:?} split {} window {window} {boxes:?} {:?} {x} {y}: {is_found}",
                        chunk == SPLIT,
                        of.core(),
                    );
                    let count = if is_complete {
                        &mut complete
                    } else {
                        &mut partial
                    };
                    *count += 1;
                }
                assert!(found.block().cells().all(|cell| found.contains(cell)));
                let any = here.block().cells().any(|cell| found.contains(cell));
                assert_eq!(any, !found.block().is_empty());
            }
        }
        assert!(complete > 1000 && partial > 1000, "{complete} {partial}");
    }

    /// DM-29: in the window of a query a point is in the cell in which a run without
    /// queries has it, and the window has that of each point of the query. No window
    /// reaches a side of the grid of the windows.
    #[test]
    fn the_last_line_of_a_query_is_no_edge() {
        let whole = |boxes: &[[f64; 4]]| {
            let chunks = cut(boxes, &Cutting::default());
            MergedCells::new(&chunks, 1.0, 1.0, false).unwrap()
        };
        for boxes in [[[0.0, 0.0, 12.0, 11.0]], [[-12.0, -11.0, 0.0, 0.0]]] {
            let [x, y] = [boxes[0][0], boxes[0][1]];
            let of =
                |b: [f64; 4]| Query::Rectangle(boxed([x + b[0], y + b[1], x + b[2], y + b[3]]));
            let queries = [
                of([3.0, 2.0, 6.0, 5.0]),
                of([4.5, 4.5, 8.0, 8.0]),
                of([6.0, 0.0, 12.0, 3.0]),
            ];
            for (queries, buffer) in [
                (&queries[..1], 0.0),
                (&queries[..1], 2.0),
                (&queries[..], 0.0),
                (&queries[..], 1.3),
            ] {
                let cutting = Cutting {
                    queries,
                    buffer: Buffer::new(buffer, []).unwrap(),
                    ..Cutting::default()
                };
                let chunks = cut(&boxes, &cutting);
                let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
                let run = *whole(&boxes).grid();
                for chunk in chunks.iter() {
                    let here = cells.around(&chunk).unwrap();
                    let (grid, block) = (here.grid(), here.block());
                    assert!(block.rows.start > 0 && block.cols.start > 0);
                    assert!(block.rows.end < grid.nrows() && block.cols.end < grid.ncols());
                    let core = chunk.core().bounds().unwrap();
                    for (dx, dy) in (0..=24).flat_map(|i| (0..=22).map(move |j| (i, j))) {
                        let (x, y) = (x + f64::from(dx) / 2.0, y + f64::from(dy) / 2.0);
                        let Some(cell) = here.cell(x, y) else {
                            continue;
                        };
                        let of_run = run.cell(x, y).unwrap();
                        assert_eq!(key(grid, cell), key(&run, of_run), "{x} {y}");
                        let is_in =
                            |low: f64, v: f64, high: f64| low - buffer <= v && v <= high + buffer;
                        let is_in = is_in(core.xmin(), x, core.xmax())
                            && is_in(core.ymin(), y, core.ymax());
                        assert!(block.contains(cell) || !is_in || buffer > 0.0, "{x} {y}");
                    }
                    let corner = here.cell(core.xmax(), core.ymin()).unwrap();
                    assert!(block.contains(corner));
                }
            }
        }
    }

    /// The rounding to the steps of the coordinates can put a moved point out of the box
    /// around the others: it is in the last cell.
    #[test]
    fn a_point_that_was_rounded_out_of_the_raster_is_in_it() {
        let chunks = cut(&[[0.2, 0.2, 9.8, 9.8]], &Cutting::default());
        let chunk = chunks.get(0).unwrap();
        let of = |rounded| {
            let mut same = [0.0; 16];
            for at in [0, 5, 10, 15] {
                same[at] = 1.0;
            }
            let moved = Moved::new(Matrix::new(same).unwrap(), [0.0; 2], rounded);
            let cells = MergedCells::behind(&chunks, Some(moved), 1.0, 1.0, false).unwrap();
            cells.around(&chunk).unwrap()
        };
        let last = of(0.01).cell(9.5, 0.5);
        assert!(last.is_some());
        assert_eq!(of(0.01).cell(10.005, -0.005), last);
        assert_eq!(of(0.01).cell(10.02, 0.5), None);
        assert_eq!(of(0.0).cell(10.005, 0.5), None);
    }

    /// Behind a matrix the cells of a chunk that has read every point are complete, and
    /// none when it left out a file.
    #[test]
    fn a_window_behind_a_matrix_is_complete_or_not() {
        let mut same = [0.0; 16];
        for at in [0, 5, 10, 15] {
            same[at] = 1.0;
        }
        let moved = Moved::new(Matrix::new(same).unwrap(), [0.0; 2], 0.0);
        let boxes = [[0.0, 0.0, 10.0, 10.0], [4.0, 4.0, 6.0, 6.0]];
        let disc = |radius| Query::Circle {
            x: 5.0,
            y: 5.0,
            radius,
        };
        for (files, queries, is_known) in [
            (1, vec![], true),
            (2, vec![], false),
            (2, vec![disc(7.2)], true),
            (2, vec![disc(6.9)], false),
        ] {
            let noprocess = [false, true];
            let cutting = Cutting {
                queries: &queries,
                noprocess: queries.is_empty().then_some(&noprocess[..files]),
                ..Cutting::default()
            };
            let chunks = cut(&boxes[..files], &cutting);
            let cells = MergedCells::behind(&chunks, Some(moved.clone()), 1.0, 1.0, false).unwrap();
            let chunk = chunks.get(0).unwrap();
            let found = cells.complete(&chunks, &chunk, 0.0).unwrap();
            let all = cells.around(&chunk).unwrap();
            let expected = if is_known { all.block().len() } else { 0 };
            assert_eq!(found.block().len(), expected, "{files} {queries:?}");
        }
    }

    /// A NaN is no value, and what a window holds is counted in bytes.
    #[test]
    fn a_window_has_no_value_that_is_none() {
        let chunks = cut(&[[0.0, 0.0, 10.0, 5.0]], &Cutting::default());
        let chunk = chunks.get(0).unwrap();
        let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
        let cells = cells.around(&chunk).unwrap();
        let bands = [("a", Merge::First), ("b", Merge::First)];
        let layout = Layout::new(*cells.grid(), bands).unwrap();
        let mut patch = Patch::of_block(&layout, cells.block().clone());
        let [nan, known] = [1, 2].map(|col| Cell { row: 1, col });
        for (cell, value) in [(nan, f32::NAN), (known, 7.0)] {
            let slot = patch.slot(cell).unwrap();
            for band in 0..2 {
                patch.add(band, slot, value);
            }
        }
        let window = RasterWindow::new(&cells, cells.block(), &layout, vec![patch]);
        assert_eq!(
            [nan, known].map(|cell| window.value(1, cell)),
            [None, Some(7.0)]
        );
        let mut row = [0.0; 3];
        window.copy_block(0, 1..2, 0..3, &mut row);
        assert_eq!(row, [NODATA, NODATA, 7.0]);
        assert_eq!(window.held() as u64, 2 * 4 * cells.block().len());
    }
}
