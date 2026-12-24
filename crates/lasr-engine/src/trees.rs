//! Trees as stages hand them on: the product [`Trees`] of a chunk, and the [`Numbers`] of
//! the trees of a run (ST-30).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use lasr_core::{Cell, RasterView};

use crate::engine::Connectable;
use crate::pipeline::ProductKind;
use crate::runner::Error;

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

/// The most trees that crowns can tell apart: cells hold their numbers as `f32`, which is
/// exact so far (ST-32).
pub const MOST_TREES: u32 = 1 << 24;

/// No number.
const NONE: u32 = u32::MAX;

/// A run has more trees than the cells of a raster can tell apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooManyTrees;

impl fmt::Display for TooManyTrees {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the run has more than {MOST_TREES} trees, and the 32-bit numbers in the cells of \
             a raster cannot tell more apart"
        )
    }
}

impl std::error::Error for TooManyTrees {}

fn too_many() -> Error {
    Error::Run(Box::new(TooManyTrees))
}

/// The numbers of the trees that one stage finds in a run (ST-30), for the stages that
/// write them into cells before they are known ([`Execute::numbers`]).
///
/// The number of a tree is its place among the features of the run: first by the order of
/// the chunks, then by that of the product. It is known when all chunks before the one
/// that owns the tree have ended, and a crown can belong to a tree of a later chunk. So a
/// stage writes [provisional](Self::provisional) numbers, given at first sight, which go
/// by the threads. It says of each chunk that has ended well which of them it
/// [shows](Self::show), and when all have ended the [final](Self::finals) ones take their
/// places. The engine counts the features itself, chunk after chunk, those of the chunks
/// that did not fail.
///
/// Several chunks can own one tree: queries overlap, and files that are run alone do too
/// ([`independent_files`](crate::pipeline::CatalogOptions::independent_files)). Each has a
/// feature of it then, with a number of its own. In the chunk that has one the tree has the
/// number of that, and in any other that of the first.
///
/// [`Execute::numbers`]: crate::engine::Execute::numbers
#[derive(Debug, Default)]
pub struct Numbers(Mutex<Table>);

#[derive(Debug, Default)]
struct Table {
    trees: HashMap<TreeKey, Known>,
    /// The trees in the chunks that own them, by the places of these, in a run whose chunks
    /// can own the same; else `None`, and all are in `trees`.
    by_owner: Option<HashMap<(TreeKey, usize), Known>>,
    /// Whether a chunk that ended well shows it, by the provisional number.
    shown: Vec<bool>,
    /// How many features there are so far.
    features: u32,
}

/// The numbers of a tree, [`NONE`] where it has none.
#[derive(Clone, Copy, Debug)]
struct Known {
    provisional: u32,
    feature: u32,
}

const UNKNOWN: Known = Known {
    provisional: NONE,
    feature: NONE,
};

impl Known {
    /// The provisional number, given now when there is none.
    fn number(&mut self, shown: &mut Vec<bool>) -> Result<u32, Error> {
        if self.provisional == NONE {
            if shown.len() >= MOST_TREES as usize {
                return Err(too_many());
            }
            self.provisional = shown.len() as u32;
            shown.push(false);
        }
        Ok(self.provisional)
    }
}

impl Numbers {
    /// Of a run in which several chunks `can_share` a tree, or in which each has one owner.
    pub(crate) fn new(can_share: bool) -> Self {
        Self(Mutex::new(Table {
            by_owner: can_share.then(HashMap::new),
            ..Table::default()
        }))
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        // No code of a caller runs under it.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The provisional numbers of these trees, each below [`MOST_TREES`], the same for a
    /// tree whoever asks. To be asked for those that get a cell, all of a chunk at once.
    /// `chunk` is the [place](crate::plan::Chunk::place) of the chunk that sees them.
    ///
    /// # Errors
    ///
    /// More trees than cells can tell apart, which ends the run.
    pub fn provisional<'t>(
        &self,
        chunk: usize,
        seen: impl IntoIterator<Item = &'t Tree>,
    ) -> Result<Vec<u32>, Error> {
        // Whatever the caller does goes before the lock.
        let seen: Vec<_> = (seen.into_iter())
            .map(|tree| (tree.key, tree.is_owned))
            .collect();
        let mut table = self.table();
        let Table {
            trees,
            by_owner,
            shown,
            ..
        } = &mut *table;
        let number = |(key, is_owned)| {
            let known = match by_owner.as_mut().filter(|_| is_owned) {
                Some(by_owner) => by_owner.entry((key, chunk)).or_insert(UNKNOWN),
                None => trees.entry(key).or_insert(UNKNOWN),
            };
            known.number(shown)
        };
        seen.into_iter().map(number).collect()
    }

    /// A chunk that ended well has cells with these provisional numbers: to be said in
    /// [`merge`](crate::engine::Execute::merge) or
    /// [`join`](crate::engine::Execute::join). A tree that only chunks showed which failed
    /// gets no number, so that the others do not depend on what those did before.
    ///
    /// # Panics
    ///
    /// When there is no such number.
    pub fn show(&self, provisional: &[u32]) {
        let mut table = self.table();
        for &number in provisional {
            table.shown[number as usize] = true;
        }
    }

    /// The features of the next chunk, in the order of the chunks: the trees that it owns,
    /// in that of its product.
    pub(crate) fn join(&self, chunk: usize, owned: &[TreeKey]) -> Result<(), Error> {
        let mut table = self.table();
        let Table {
            trees,
            by_owner,
            features,
            ..
        } = &mut *table;
        for &key in owned {
            if *features >= MOST_TREES {
                return Err(too_many());
            }
            let known = trees.entry(key).or_insert(UNKNOWN);
            // The first, should there be several.
            if known.feature == NONE {
                known.feature = *features;
            }
            if let Some(by_owner) = by_owner {
                by_owner.entry((key, chunk)).or_insert(UNKNOWN).feature = *features;
            }
            *features += 1;
        }
        Ok(())
    }

    /// The numbers by which the provisional ones are to be replaced, once every chunk has
    /// ended: in [`finish`](crate::engine::Execute::finish). Those of the features; and
    /// after them, in the order of their keys, those of the trees that are shown and have
    /// no feature, since they lie beyond the region of the run or their chunk failed.
    ///
    /// # Errors
    ///
    /// More trees than cells can tell apart.
    pub fn finals(&self) -> Result<Finals, Error> {
        let table = self.table();
        let mut finals = vec![NONE; table.shown.len()];
        let mut others = Vec::new();
        let trees = table.trees.iter().map(|(key, known)| (*key, None, known));
        let by_owner = table.by_owner.iter().flatten();
        let by_owner = by_owner.map(|((key, chunk), known)| (*key, Some(*chunk), known));
        for (key, chunk, known) in trees.chain(by_owner) {
            if known.provisional == NONE {
                continue;
            }
            let provisional = known.provisional as usize;
            if known.feature != NONE {
                finals[provisional] = known.feature;
            } else if table.shown[provisional] {
                others.push((key, chunk, provisional));
            }
        }
        if others.len() > (MOST_TREES - table.features) as usize {
            return Err(too_many());
        }
        others.sort_unstable();
        for (number, (.., provisional)) in (table.features..).zip(others) {
            finals[provisional] = number;
        }
        Ok(Finals(finals))
    }

    /// The bytes that the table takes, which are taken off the memory for chunks as it
    /// grows (EN-23).
    pub(crate) fn held(&self) -> u64 {
        let table = self.table();
        let by_owner = table.by_owner.as_ref().map_or(0, of_map);
        of_map(&table.trees) + by_owner + table.shown.capacity() as u64
    }
}

/// The bytes of a map: seven eighths of its places are used at most, and each has a byte
/// beside its entry.
fn of_map<K, V>(map: &HashMap<K, V>) -> u64 {
    let places = map.capacity() as u64 * 8 / 7;
    places * (size_of::<(K, V)>() as u64 + 1)
}

/// The numbers of the trees of a run, by their provisional ones ([`Numbers::finals`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finals(Vec<u32>);

impl Finals {
    /// The number of a tree. `None` when no chunk that ended well shows it, or when there
    /// is no such provisional number.
    pub fn of(&self, provisional: u32) -> Option<u32> {
        let number = self.0.get(provisional as usize).copied();
        number.filter(|number| *number != NONE)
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

    fn tree(x: u32, is_owned: bool) -> Tree {
        Tree {
            key: TreeKey::of_point(x.into(), 0.0),
            place: [x.into(), 0.0, 9.0],
            height: 9.0,
            is_owned,
        }
    }

    /// The chunks end in any order, and one fails.
    #[test]
    fn numbers_go_by_the_order_of_the_chunks() {
        let keys = |trees: &[u32]| -> Vec<TreeKey> {
            let trees = trees.iter();
            trees.map(|&x| tree(x, true).key).collect()
        };
        let of = |numbers: &Numbers, chunk, trees: &[(u32, bool)]| {
            let trees: Vec<Tree> = trees.iter().map(|&(x, own)| tree(x, own)).collect();
            numbers.provisional(chunk, &trees).unwrap()
        };
        let mut expected = None;
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let numbers = Numbers::new(false);
            let mut shown = [const { Vec::new() }; 3];
            for chunk in order {
                let trees: &[_] = match chunk {
                    // 50 is of the chunk that fails, 99 and 98 of none.
                    0 => &[(7, true), (3, true), (5, false), (50, false), (99, false)],
                    1 => &[(50, true), (97, false)],
                    _ => &[(3, false), (5, true), (98, false)],
                };
                shown[chunk] = of(&numbers, chunk, trees);
                if chunk != 1 {
                    numbers.show(&shown[chunk]);
                }
            }
            numbers.join(0, &keys(&[7, 3])).unwrap();
            // 4 has no crown.
            numbers.join(2, &keys(&[4, 5])).unwrap();
            let finals = numbers.finals().unwrap();
            let of = |chunk: usize| -> Vec<Option<u32>> {
                shown[chunk].iter().map(|&n| finals.of(n)).collect()
            };
            assert_eq!(of(0), [0, 1, 3, 4, 6].map(Some));
            assert_eq!(of(1), [Some(4), None]);
            assert_eq!(of(2), [1, 3, 5].map(Some));
            assert_eq!(finals.of(1000), None);
            let all = [of(0), of(1), of(2)];
            assert_eq!(*expected.get_or_insert(all.clone()), all);
        }
    }

    /// Queries that overlap.
    #[test]
    fn a_tree_of_several_chunks_has_the_number_of_its_own_feature() {
        let numbers = Numbers::new(true);
        let of = |chunk, own| numbers.provisional(chunk, &[tree(1, own)]).unwrap()[0];
        let provisional = [of(1, true), of(0, true), of(2, false)];
        numbers.show(&provisional);
        for chunk in [0, 1] {
            numbers.join(chunk, &[tree(1, true).key]).unwrap();
        }
        let finals = numbers.finals().unwrap();
        assert_eq!(provisional.map(|n| finals.of(n)), [1, 0, 0].map(Some));
        // Elsewhere the first counts too, and the features after it keep their places.
        let numbers = Numbers::new(false);
        let provisional = numbers.provisional(0, &[tree(1, true), tree(2, true)]);
        numbers.join(0, &[tree(1, true).key]).unwrap();
        let both = [tree(1, true).key, tree(2, true).key];
        numbers.join(1, &both).unwrap();
        let finals = numbers.finals().unwrap();
        let of: Vec<_> = provisional
            .unwrap()
            .into_iter()
            .map(|n| finals.of(n))
            .collect();
        assert_eq!(of, [Some(0), Some(2)]);
    }

    /// Without the trees themselves, which would take long.
    #[test]
    fn more_trees_than_cells_tell_apart_are_refused() {
        let refused = |result: Result<(), Error>| {
            let error = result.unwrap_err();
            assert!(error.concerns_run());
            assert!(
                error.to_string().contains("more than 16777216 trees"),
                "{error}"
            );
        };
        assert_eq!((MOST_TREES - 1) as f32 as u32, MOST_TREES - 1);
        let numbers = Numbers::new(false);
        numbers.table().features = MOST_TREES - 1;
        numbers.join(0, &[tree(1, true).key]).unwrap();
        refused(numbers.join(1, &[tree(2, true).key]));
        // One without a feature is one too many.
        assert!(numbers.finals().is_ok());
        numbers.show(&numbers.provisional(1, &[tree(3, false)]).unwrap());
        refused(numbers.finals().map(|_| ()));
        numbers.table().shown = vec![false; MOST_TREES as usize - 1];
        let number = numbers.provisional(1, &[tree(4, false)]).unwrap();
        assert_eq!(number, [MOST_TREES - 1]);
        refused(numbers.provisional(1, &[tree(5, false)]).map(|_| ()));
    }

    #[test]
    fn the_table_says_what_it_holds() {
        for can_share in [false, true] {
            let numbers = Numbers::new(can_share);
            assert_eq!(numbers.held(), 0);
            let keys: Vec<TreeKey> = (0..1000).map(|x| tree(x, true).key).collect();
            numbers.join(0, &keys).unwrap();
            let each = numbers.held() / 1000;
            // 24 bytes a tree, and what a map leaves free.
            let (least, most) = if can_share { (25 + 33, 140) } else { (25, 57) };
            assert!((least..=most).contains(&each), "{each}");
        }
    }
}
