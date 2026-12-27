//! The quadtree of a `.lax` file: the bounds of its cells and the cells that
//! a region touches. A port of `LASquadtree` (see the module above).

use super::super::region::Region;
use super::{LaxFault, fault};

/// The most levels a tree has: a cell index is then below 2^31.
pub(super) const MAX_LEVELS: u32 = 15;

/// The index of the first cell of a level: 0, 1, 5, 21 and so on
/// (`level_offset` of `LASquadtree`).
const fn level_offset(level: u32) -> u32 {
    ((1u64 << (2 * level)) / 3) as u32
}

/// The bounds of a cell in `f64`: `[xmin, ymin, xmax, ymax]`, infinite on
/// the outer edges of the tree.
pub(super) type Bounds = [f64; 4];

/// The square a tree cuts, in `f32` as the file stores it, and its number of
/// levels.
#[derive(Clone, Copy, Debug)]
pub(super) struct Quadtree {
    levels: u32,
    /// `[xmin, ymin, xmax, ymax]`.
    root: [f32; 4],
}

/// Where a cell is in the tree: its level and the position, among the
/// 4^15 cells of the deepest level, of the first one it covers. Cells sort
/// so that a cell comes just before the cells it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Place {
    first: u32,
    level: u32,
}

impl Place {
    const ROOT: Self = Self { first: 0, level: 0 };

    /// The number of cells of the deepest level that a cell of `level`
    /// covers.
    fn width(level: u32) -> u32 {
        1 << (2 * (MAX_LEVELS - level))
    }

    /// The child `quadrant` of a cell: bit 0 is east, bit 1 north.
    fn child(self, quadrant: u32) -> Self {
        let level = self.level + 1;
        Self {
            first: self.first + quadrant * Self::width(level),
            level,
        }
    }

    /// Whether `other` is this cell or below it.
    pub(super) fn covers(self, other: Self) -> bool {
        self.level <= other.level && self.first <= other.first && other.first < self.end()
    }

    /// The position after the last cell of the deepest level it covers.
    fn end(self) -> u32 {
        self.first + Self::width(self.level)
    }
}

impl Quadtree {
    /// A tree of `levels` levels, at most [`MAX_LEVELS`], over the square
    /// `[xmin, ymin, xmax, ymax]`, whose edges are finite and in order.
    pub(super) fn new(levels: u32, root: [f32; 4]) -> Self {
        Self { levels, root }
    }

    /// Its number of levels.
    pub(super) fn levels(&self) -> u32 {
        self.levels
    }

    /// The square it cuts.
    pub(super) fn root(&self) -> [f32; 4] {
        self.root
    }

    /// The largest index a cell of this tree has.
    pub(super) fn max_index(&self) -> u32 {
        level_offset(self.levels + 1) - 1
    }

    /// Where the cell `index`, at most [`max_index`](Self::max_index), is
    /// (`get_level` and `get_level_index`).
    pub(super) fn place(&self, index: u32) -> Place {
        let mut level = 0;
        while level < self.levels && index >= level_offset(level + 1) {
            level += 1;
        }
        Place {
            first: (index - level_offset(level)) * Place::width(level),
            level,
        }
    }

    /// The cell above the cell `index` of `level`, which is not 0 (`coarsen`).
    pub(super) fn above(index: u32, level: u32) -> u32 {
        level_offset(level - 1) + ((index - level_offset(level)) >> 2)
    }

    /// The cell of the last level that a point is put in (`get_cell_index`): one
    /// beyond the square in a cell on its edge.
    pub(super) fn cell(&self, x: f64, y: f64) -> u32 {
        let [mut xmin, mut ymin, mut xmax, mut ymax] = self.root;
        let mut index = 0;
        for _ in 0..self.levels {
            let (middle_x, middle_y) = ((xmin + xmax) / 2.0, (ymin + ymax) / 2.0);
            index <<= 2;
            if x < f64::from(middle_x) {
                xmax = middle_x;
            } else {
                xmin = middle_x;
                index |= 1;
            }
            if y < f64::from(middle_y) {
                ymax = middle_y;
            } else {
                ymin = middle_y;
                index |= 2;
            }
        }
        level_offset(self.levels) + index
    }

    /// Whether it is a square that covers the box `[xmin, ymin, xmax, ymax]`, within
    /// the rounding of its edges.
    pub(super) fn fits(&self, bounds: [f64; 4]) -> Result<(), LaxFault> {
        let root = self.root.map(f64::from);
        // LASlib rounds an edge to `f32` at most three times.
        let largest = root.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let slack = 4.0 * f64::from(f32::EPSILON) * largest;
        for axis in 0..2 {
            let (low, high) = (root[axis], root[axis + 2]);
            if bounds[axis] < low - slack || bounds[axis + 2] > high + slack {
                return fault(format!(
                    "its quadtree covers {low} to {high} in {}, the header of the file declares \
                     {} to {}",
                    ["X", "Y"][axis],
                    bounds[axis],
                    bounds[axis + 2]
                ));
            }
        }
        let (width, height) = (root[2] - root[0], root[3] - root[1]);
        if (width - height).abs() > 2.0 * slack {
            return fault(format!(
                "its quadtree is {width} by {height}, and that of LASlib is a square"
            ));
        }
        Ok(())
    }

    /// The bounds of the child `quadrant` of a cell of bounds `b`. The middle
    /// is computed in `f32`, as LASlib computes it when it puts a point in a
    /// cell: a point is west of it when `x < middle`, else east.
    fn quarter(b: [f32; 4], quadrant: u32) -> [f32; 4] {
        let x = (b[0] + b[2]) / 2.0;
        let y = (b[1] + b[3]) / 2.0;
        let [x0, x1] = if quadrant & 1 == 0 {
            [b[0], x]
        } else {
            [x, b[2]]
        };
        let [y0, y1] = if quadrant & 2 == 0 {
            [b[1], y]
        } else {
            [y, b[3]]
        };
        [x0, y0, x1, y1]
    }

    /// The part of the plane whose points LASlib puts in a cell of bounds
    /// `b`: a cell on an outer edge of the tree also takes the points beyond
    /// that edge, because only the middles are compared.
    fn open(&self, b: [f32; 4]) -> Bounds {
        let r = self.root;
        let low = |i: usize| {
            if b[i] == r[i] {
                f64::NEG_INFINITY
            } else {
                f64::from(b[i])
            }
        };
        let high = |i: usize| {
            if b[i] == r[i] {
                f64::INFINITY
            } else {
                f64::from(b[i])
            }
        };
        [low(0), low(1), high(2), high(3)]
    }

    /// Calls `found` with the position in `places`, sorted and none below
    /// another, of each cell the region touches, and its bounds. For the
    /// test, not in what is given, a cell is `reach` larger on each side
    /// along X and Y: how far its points move before the region is tested
    /// against them.
    pub(super) fn touched(
        &self,
        places: &[Place],
        region: &Region,
        reach: [f64; 2],
        found: &mut dyn FnMut(usize, Bounds),
    ) {
        let [x, y] = reach;
        let touches = |b: Bounds| region.touches_cell([b[0] - x, b[1] - y, b[2] + x, b[3] + y]);
        self.visit(places, 0, Place::ROOT, self.root, &touches, found);
    }

    /// `places` are the cells at `node` and below it, the first of them at
    /// the position `at` of the whole. A subtree without cells is not
    /// visited, so the work is bounded by the number of cells times the
    /// levels, whatever the levels of the tree say.
    fn visit(
        &self,
        places: &[Place],
        at: usize,
        node: Place,
        bounds: [f32; 4],
        touches: &dyn Fn(Bounds) -> bool,
        found: &mut dyn FnMut(usize, Bounds),
    ) {
        let Some(first) = places.first() else {
            return;
        };
        let open = self.open(bounds);
        if !touches(open) {
            return;
        }
        // No cell of an index is below another.
        if *first == node {
            return found(at, open);
        }
        let (mut places, mut at) = (places, at);
        for quadrant in 0..4 {
            let child = node.child(quadrant);
            let n = places.partition_point(|p| p.first < child.end());
            let (inside, rest) = places.split_at(n);
            self.visit(
                inside,
                at,
                child,
                Self::quarter(bounds, quadrant),
                touches,
                found,
            );
            places = rest;
            at += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_of_levels_are_laslib_s() {
        let offsets: Vec<u32> = (0..6).map(level_offset).collect();
        assert_eq!(offsets, [0, 1, 5, 21, 85, 341]);
        assert_eq!(level_offset(16), 1_431_655_765);
        let t = Quadtree::new(15, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(t.max_index(), 1_431_655_764);
        let last = t.place(t.max_index());
        assert_eq!((last.level, last.end()), (15, 1 << 30));
        assert_eq!(Quadtree::new(0, [0.0; 4]).max_index(), 0);
        // The second cell of level 2: the south-east quarter of the
        // south-west quarter.
        let p = t.place(6);
        assert_eq!(p, Place::ROOT.child(0).child(1));
    }
}
