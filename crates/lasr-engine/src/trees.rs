//! Trees as stages hand them on: the product [`Trees`] of a chunk (ST-30).

use lasr_core::{Cell, RasterView};

use crate::engine::Connectable;
use crate::pipeline::ProductKind;

/// What tells a tree from all others of the stage that found it, the same in every chunk
/// that sees it. Keys have an order, which no chunk and no thread changes either.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TreeKey([u64; 2]);

impl TreeKey {
    /// Of a top among points: its X and Y, those that its source gives
    /// ([`PointCloud::source_places`](lasr_core::PointCloud::source_places)), since those
    /// of the points of a chunk are rounded to the scale of the chunk. No two tops have
    /// the same: the window of each holds what is at its place. In a run of one chunk,
    /// the only one that a matrix leaves which does not keep distances, they are those of
    /// the points themselves.
    ///
    /// The order is that of X, then Y.
    pub fn of_point(x: f64, y: f64) -> Self {
        // The order of the bits is that of the numbers, the two zeros being one.
        let ordered = |value: f64| {
            let bits = (value + 0.0).to_bits();
            match bits >> 63 {
                0 => bits | 1 << 63,
                _ => !bits,
            }
        };
        Self([ordered(x), ordered(y)])
    }

    /// Of a top among cells: its cell in the raster of the run. The order is that of the
    /// rows from the north, then of the columns from the west.
    pub fn of_cell(cell: Cell) -> Self {
        Self([cell.row.into(), cell.col.into()])
    }
}

/// The top of a tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tree {
    /// What it is known by in every chunk.
    pub key: TreeKey,
    /// X, Y and Z of the point; of a cell its centre and its value.
    pub place: [f64; 3],
    /// The value by which it is a top: its Z, or that of another attribute.
    pub height: f64,
    /// Whether the chunk owns it: of all chunks that see a tree one does, whose features
    /// it is among.
    pub is_owned: bool,
}

/// The trees of a chunk, those of its buffer included, in the order of FX-30: the one
/// product of the kind [`ProductKind::Trees`], whichever stage made it. A stage that
/// takes it asks [`StageChunk::connected`](crate::engine::StageChunk::connected) for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trees {
    trees: Vec<Tree>,
    /// The recorded values of each tree, one tree after the other.
    recorded: Vec<f64>,
    /// How many each has.
    width: usize,
}

impl Trees {
    /// These trees, of which nothing is recorded.
    pub fn new(trees: Vec<Tree>) -> Self {
        Self {
            trees,
            ..Self::default()
        }
    }

    /// These trees with `width` recorded values each (`record_attributes`), those of a
    /// tree side by side. What they are is said by the stage that made them.
    ///
    /// # Panics
    ///
    /// When there are not as many values.
    pub fn with_recorded(trees: Vec<Tree>, recorded: Vec<f64>, width: usize) -> Self {
        let values = trees.len().checked_mul(width);
        assert_eq!(values, Some(recorded.len()), "a tree has {width} values");
        Self {
            trees,
            recorded,
            width,
        }
    }

    /// All of them.
    pub fn all(&self) -> &[Tree] {
        &self.trees
    }

    /// Those that the chunk owns, each with its index in [`all`](Self::all): the order of
    /// its features, and of their numbers.
    pub fn owned(&self) -> impl Iterator<Item = (usize, &Tree)> {
        let all = self.trees.iter().enumerate();
        all.filter(|(_, tree)| tree.is_owned)
    }

    /// The recorded values of the tree at an index.
    ///
    /// # Panics
    ///
    /// When there is no such tree.
    pub fn recorded(&self, tree: usize) -> &[f64] {
        assert!(tree < self.trees.len(), "a tree that is not there");
        &self.recorded[tree * self.width..][..self.width]
    }
}

impl Connectable for Trees {
    fn kind(&self) -> ProductKind {
        ProductKind::Trees
    }

    fn held(&self) -> usize {
        size_of::<Self>()
            + self.trees.capacity() * size_of::<Tree>()
            + self.recorded.capacity() * size_of::<f64>()
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_order_of_places() {
        let numbers = [
            f64::MIN,
            -2.5,
            -2.0,
            -1e-300,
            0.0,
            1e-300,
            1.0,
            1.5,
            f64::MAX,
        ];
        for (i, &a) in numbers.iter().enumerate() {
            for (j, &b) in numbers.iter().enumerate() {
                let (left, right) = (TreeKey::of_point(a, 1.0), TreeKey::of_point(b, 1.0));
                assert_eq!(left.cmp(&right), i.cmp(&j), "{a} {b}");
                let (left, right) = (TreeKey::of_point(1.0, a), TreeKey::of_point(1.0, b));
                assert_eq!(left.cmp(&right), i.cmp(&j), "{a} {b}");
                assert!(TreeKey::of_point(-1.0, a) < TreeKey::of_point(1.0, b));
            }
        }
        assert_eq!(TreeKey::of_point(-0.0, 0.0), TreeKey::of_point(0.0, -0.0));
        let of = |row, col| TreeKey::of_cell(Cell { row, col });
        assert!(of(0, 9) < of(1, 0) && of(1, 0) < of(1, 1));
    }

    #[test]
    fn trees_have_their_own_values() {
        let tree = |x: f64, is_owned| Tree {
            key: TreeKey::of_point(x, 0.0),
            place: [x, 0.0, 9.0],
            height: 9.0,
            is_owned,
        };
        let all = vec![tree(1.0, false), tree(2.0, true), tree(3.0, true)];
        let trees = Trees::with_recorded(all.clone(), (0..6).map(f64::from).collect(), 2);
        assert_eq!(trees.recorded(1), [2.0, 3.0]);
        let owned: Vec<_> = trees.owned().collect();
        assert_eq!(owned, [(1, &all[1]), (2, &all[2])]);
        assert!(trees.held() >= 3 * size_of::<Tree>() + 48);
        assert!(Trees::new(all).recorded(2).is_empty());
    }
}
