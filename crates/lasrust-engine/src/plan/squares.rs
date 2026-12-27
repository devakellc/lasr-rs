//! The squares of a run by grid (DM-18): the lines between them, and those
//! that touch a source.

use lasrust_core::{BoundingBox, Grid};

use super::boxes::{Boxes, Edges};
use super::owner::Cell;
use super::{MAX_CHUNKS, PlanError};

/// The lines along one axis, multiples of the size of a square. The line
/// between two squares is one number for both, whoever asks (DM-21).
#[derive(Clone, Copy, Debug)]
struct Axis {
    /// The multiple of the first line.
    origin: f64,
    size: f64,
    /// The first and the last square that touch the box of the catalog, which
    /// are without end on their outer sides. The alignment of DM-28 can put
    /// one more on either side by its rounding.
    first: u32,
    last: u32,
}

impl Axis {
    /// The `count` squares that DM-28 aligns on `low` to `high`.
    fn new(low: f64, high: f64, size: f64, count: u32) -> Self {
        let mut axis = Self {
            // As `Grid::aligned` computes it.
            origin: ((low - 0.5 * size) / size).round(),
            size,
            first: 0,
            last: count - 1,
        };
        // The lines never fall from one to the next, whatever the rounding.
        axis.first = lowest(0, count - 1, |i| axis.line(i + 1) >= low);
        axis.last = lowest(axis.first, count - 1, |i| axis.line(i + 1) > high);
        axis
    }

    /// The line where square `i` begins.
    fn line(&self, i: u32) -> f64 {
        (self.origin + f64::from(i)) * self.size
    }

    /// The edges of squares `from` to `to`, those between them left out;
    /// `None` for the outer sides of the first and the last.
    fn sides(&self, from: u32, to: u32) -> [Option<f64>; 2] {
        [
            (from > self.first).then(|| self.line(from)),
            (to < self.last).then(|| self.line(to + 1)),
        ]
    }

    /// The square that owns a coordinate: the first whose upper line is
    /// `beyond` it.
    fn owner(&self, beyond: impl Fn(f64) -> bool) -> u32 {
        lowest(self.first, self.last, |i| beyond(self.line(i + 1)))
    }
}

/// The lowest number of `low..=high` for which `holds` does, which holds for
/// every higher one too; `high` when it holds for none.
fn lowest(mut low: u32, mut high: u32, holds: impl Fn(u32) -> bool) -> u32 {
    while low < high {
        let middle = low + (high - low) / 2;
        if holds(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// A square: its column from the west, and its row counted from the south.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Square {
    row: u32,
    column: u32,
}

impl Square {
    /// Its place in the order of DM-18: row by row from the north-west.
    fn order(&self) -> (std::cmp::Reverse<u32>, u32) {
        (std::cmp::Reverse(self.row), self.column)
    }
}

/// The lattice of the squares.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lattice {
    x: Axis,
    y: Axis,
}

impl Lattice {
    pub(super) fn new(catalog: &BoundingBox, size: f64) -> Result<Self, PlanError> {
        let grid = Grid::aligned(catalog, size).map_err(PlanError::Grid)?;
        Ok(Self {
            x: Axis::new(catalog.xmin(), catalog.xmax(), size, grid.ncols()),
            y: Axis::new(catalog.ymin(), catalog.ymax(), size, grid.nrows()),
        })
    }

    /// The squares that touch a source, in the order of DM-18.
    pub(super) fn touched(&self, sources: &Boxes) -> Result<Vec<Square>, PlanError> {
        // Blocks of squares are halved while they touch a source. A block that
        // does holds a square that does, so the work follows the squares found
        // and not those of the lattice, of which there can be 10¹⁹.
        let mut found = Vec::new();
        let whole = [self.x.first, self.y.first, self.x.last, self.y.last];
        let mut blocks = vec![whole];
        while let Some(block) = blocks.pop() {
            let [west, south, east, north] = block;
            if !sources.any(self.cell(block).without_end(), |_| true) {
                continue;
            }
            if west == east && south == north {
                if found.len() == MAX_CHUNKS {
                    return Err(PlanError::TooMany);
                }
                found.push(Square {
                    row: south,
                    column: west,
                });
            } else if east - west >= north - south {
                let middle = west + (east - west) / 2;
                blocks.push([west, south, middle, north]);
                blocks.push([middle + 1, south, east, north]);
            } else {
                let middle = south + (north - south) / 2;
                blocks.push([west, south, east, middle]);
                blocks.push([west, middle + 1, east, north]);
            }
        }
        found.sort_unstable_by_key(Square::order);
        Ok(found)
    }

    /// What a block of squares owns, from its columns and rows.
    fn cell(&self, [west, south, east, north]: [u32; 4]) -> Cell {
        let [west, east] = self.x.sides(west, east);
        let [south, north] = self.y.sides(south, north);
        Cell([west, south, east, north])
    }

    /// What a square owns.
    pub(super) fn cell_of(&self, Square { row, column }: Square) -> Cell {
        self.cell([column, row, column, row])
    }

    /// The edges of a square, also where it owns what lies beyond.
    pub(super) fn edges_of(&self, Square { row, column }: Square) -> Edges {
        let (x, y) = (&self.x, &self.y);
        [
            x.line(column),
            y.line(row),
            x.line(column + 1),
            y.line(row + 1),
        ]
    }

    /// The square that owns a point (DM-21), whether it touches a source or
    /// not.
    fn owner(&self, x: f64, y: f64) -> Square {
        Square {
            column: self.x.owner(|line| x < line),
            row: self.y.owner(|line| y <= line),
        }
    }

    /// The place among `squares`, which are in order, of the one that owns a
    /// point.
    pub(super) fn find(&self, squares: &[Square], x: f64, y: f64) -> Option<usize> {
        let owner = self.owner(x, y).order();
        squares.binary_search_by_key(&owner, Square::order).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lattice(edges: [f64; 4], size: f64) -> Lattice {
        let [a, b, c, d] = edges;
        Lattice::new(&BoundingBox::new(a, b, c, d).unwrap(), size).unwrap()
    }

    /// The lines are those of the grid that lasR aligns.
    #[test]
    fn the_lines_are_those_of_the_grid() {
        for (low, high, size) in [
            (0.0, 100.0, 10.0),
            (-35.0, 12.0, 7.0),
            (885_022.37, 885_321.9, 33.3),
            (0.1, 0.9, 0.1),
        ] {
            let bounds = BoundingBox::new(low, low, high, high).unwrap();
            let grid = Grid::aligned(&bounds, size).unwrap();
            let count = grid.ncols();
            let axis = Axis::new(low, high, size, count);
            assert_eq!(axis.line(0), grid.xmin());
            assert!((axis.line(count) - grid.xmax()).abs() < 1e-9);
            assert!(axis.line(axis.first + 1) >= low && axis.line(axis.last) <= high);
        }
    }

    /// Halves round away from zero (DM-28): a box from 0 to 10 has a square
    /// west of it that touches it, and one that begins on its east edge.
    #[test]
    fn a_box_on_lines_touches_the_squares_around_it() {
        let found = |b: [f64; 4]| {
            let l = lattice(b, 10.0);
            let squares = l.touched(&Boxes::new([b])).unwrap();
            squares.iter().map(|&s| l.edges_of(s)).collect::<Vec<_>>()
        };
        assert_eq!(
            found([0.0, 5.0, 10.0, 6.0]),
            [
                [-10.0, 0.0, 0.0, 10.0],
                [0.0, 0.0, 10.0, 10.0],
                [10.0, 0.0, 20.0, 10.0]
            ]
        );
        assert_eq!(
            found([15.0, 10.0, 16.0, 20.0]),
            [[10.0, 20.0, 20.0, 30.0], [10.0, 10.0, 20.0, 20.0]]
        );
    }
}
