//! Trees as stages hand them on: the product [`Trees`] of a chunk, and the [`Numbers`] of
//! the trees of a run (ST-30).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use lasrust_core::{Cell, RasterView};

use crate::engine::Connectable;
use crate::pipeline::ProductKind;
use crate::reads::ReadPlan;
use crate::runner::Error;

/// What tells a tree from all others of the stage that found it, the same in every chunk
/// that sees it. Keys have an order, which no chunk and no thread changes either.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TreeKey([u64; 2]);

impl TreeKey {
    /// Of a top among points: its X and Y, those that its source gives
    /// ([`PointCloud::source_places`](lasrust_core::PointCloud::source_places)), since those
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

    /// The bytes of a key, for a file where it waits.
    pub(crate) const BYTES: usize = 16;

    pub(crate) fn to_bytes(self) -> [u8; Self::BYTES] {
        (u128::from(self.0[0]) << 64 | u128::from(self.0[1])).to_le_bytes()
    }

    pub(crate) fn from_bytes(bytes: [u8; Self::BYTES]) -> Self {
        let both = u128::from_le_bytes(bytes);
        Self([(both >> 64) as u64, both as u64])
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
    /// it is among. Where queries overlap or files are run alone several can
    /// ([`Features`]).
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

/// Which chunks can own the same tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Owners {
    /// None: each tree has one owner.
    #[default]
    One,
    /// Those of queries, which overlap. It is one tree (D408).
    Queries,
    /// Those of files that are run alone. Each has its own.
    Files,
}

impl Owners {
    pub(crate) fn of(plan: &ReadPlan<'_>) -> Self {
        if plan.pipeline().catalog().independent_files {
            return Self::Files;
        }
        let first = plan.chunks().iter().next();
        match first.is_some_and(|chunk| chunk.query().is_some()) {
            true => Self::Queries,
            false => Self::One,
        }
    }
}

/// The numbers of the features of trees, for the output that writes them in the order of
/// the chunks: the places among the features of the run, from 0, the same that
/// [`Numbers`] has in the end.
///
/// Where queries overlap, several chunks have a feature of one tree. It has the first
/// number in all of them, and a file of the run leaves out every one but the first (D408).
///
/// The chunks come in their order, and of each the trees that it owns in that of its
/// product, then its [end](Self::end_chunk).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Features {
    /// The numbers of the trees that were there, in a run of queries.
    known: Option<HashMap<TreeKey, u64>>,
    /// The new ones of the chunk whose turn it is, in a run of queries.
    of_chunk: Vec<TreeKey>,
    /// The number of the next new one, and of the first of the chunk.
    next: u64,
    before: u64,
}

/// The number of a feature of a tree ([`Features::number`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureNumber {
    /// The place of the tree among the features of the run, from 0.
    pub number: u64,
    /// Whether a chunk before has a feature of this tree.
    pub is_repeat: bool,
}

impl Features {
    /// Those of a run, before its first chunk.
    pub fn new(plan: &ReadPlan<'_>) -> Self {
        Self::with(Owners::of(plan))
    }

    pub(crate) fn with(owners: Owners) -> Self {
        Self {
            known: (owners == Owners::Queries).then(HashMap::new),
            of_chunk: Vec::new(),
            next: 0,
            before: 0,
        }
    }

    /// Whether features can repeat. When none can, their numbers follow each other and
    /// their keys are not looked at.
    pub fn can_repeat(&self) -> bool {
        self.known.is_some()
    }

    /// The number of the next feature of the chunk whose turn it is.
    pub fn number(&mut self, key: TreeKey) -> FeatureNumber {
        let number = self.next;
        if let Some(known) = &mut self.known {
            match known.entry(key) {
                Entry::Occupied(entry) => {
                    return FeatureNumber {
                        number: *entry.get(),
                        is_repeat: true,
                    };
                }
                Entry::Vacant(entry) => {
                    entry.insert(number);
                    self.of_chunk.push(key);
                }
            }
        }
        self.next += 1;
        FeatureNumber {
            number,
            is_repeat: false,
        }
    }

    /// So many features come whose numbers follow each other, as [`number`](Self::number)
    /// would give them: for a run in which none [can repeat](Self::can_repeat).
    pub(crate) fn follow(&mut self, features: u64) {
        self.next += features;
    }

    /// The chunk whose turn it is has no more. One that is not `complete` failed, and its
    /// features count for nothing: the first is one of a later chunk.
    pub fn end_chunk(&mut self, complete: bool) {
        let of_chunk = self.of_chunk.drain(..);
        if complete {
            self.before = self.next;
        } else {
            self.next = self.before;
            if let Some(known) = &mut self.known {
                for key in of_chunk {
                    known.remove(&key);
                }
            }
        }
    }

    /// The features of the chunks so far, each tree once.
    pub fn count(&self) -> u64 {
        self.next
    }

    /// The bytes that it holds, for [`Execute::grown`](crate::engine::Execute::grown).
    pub fn held(&self) -> u64 {
        let of_chunk = self.of_chunk.capacity() * size_of::<TreeKey>();
        self.known.as_ref().map_or(0, of_map) + of_chunk as u64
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
/// A tree that several queries own is one tree with one number, the first, in every chunk
/// (D408). Of files that are run alone
/// ([`independent_files`](crate::pipeline::CatalogOptions::independent_files)) each has
/// trees of its own: a tree has in each the number of the feature there.
///
/// [`Execute::numbers`]: crate::engine::Execute::numbers
#[derive(Debug, Default)]
pub struct Numbers(Mutex<Table>);

#[derive(Debug, Default)]
struct Table {
    trees: KnownTrees,
    /// Whether a chunk that ended well shows it, by the provisional number.
    shown: Vec<bool>,
    /// How many features there are so far, a tree of several queries being one.
    features: u32,
    owners: Owners,
}

/// What is known of the trees.
#[derive(Debug)]
enum KnownTrees {
    /// By their keys.
    OfRun(HashMap<TreeKey, Known>),
    /// In a run whose files are run alone, by the file too, whose pieces see the same trees.
    /// The cells of its raster count from its own corner, and another file has the same for
    /// others. Those of a loaded raster count from the corner of that: there the same key is
    /// one tree, of which each file has a number of its own.
    OfFiles(HashMap<(TreeKey, usize), Known>),
}

impl Default for KnownTrees {
    fn default() -> Self {
        Self::OfRun(HashMap::new())
    }
}

impl KnownTrees {
    /// A tree of the chunk with this [index](crate::plan::Chunk::index).
    fn of(&mut self, key: TreeKey, index: usize) -> &mut Known {
        match self {
            Self::OfRun(trees) => trees.entry(key).or_insert(UNKNOWN),
            Self::OfFiles(trees) => trees.entry((key, index)).or_insert(UNKNOWN),
        }
    }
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
    pub(crate) fn new(owners: Owners) -> Self {
        Self(Mutex::new(Table {
            trees: match owners {
                Owners::Files => KnownTrees::OfFiles(HashMap::new()),
                Owners::One | Owners::Queries => KnownTrees::default(),
            },
            owners,
            ..Table::default()
        }))
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        // No code of a caller runs under it.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The provisional numbers of these trees, each below [`MOST_TREES`], the same for a
    /// tree whoever asks. To be asked for those that get a cell, all of a chunk at once.
    /// `index` is [that](crate::plan::Chunk::index) of the chunk that sees them, which the
    /// pieces of a file share.
    ///
    /// # Errors
    ///
    /// More trees than cells can tell apart, which ends the run.
    pub fn provisional<'t>(
        &self,
        index: usize,
        seen: impl IntoIterator<Item = &'t Tree>,
    ) -> Result<Vec<u32>, Error> {
        // Whatever the caller does goes before the lock.
        let seen: Vec<_> = seen.into_iter().map(|tree| tree.key).collect();
        let mut table = self.table();
        let Table { trees, shown, .. } = &mut *table;
        let number = |key| trees.of(key, index).number(shown);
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

    /// Whether a chunk [shows](Self::show) this tree, in a run whose chunks see the same
    /// trees.
    pub(crate) fn is_shown(&self, key: &TreeKey) -> bool {
        let table = self.table();
        let known = match &table.trees {
            KnownTrees::OfRun(trees) => trees.get(key),
            KnownTrees::OfFiles(_) => None,
        };
        let provisional = known.map(|known| known.provisional as usize);
        provisional.is_some_and(|at| table.shown.get(at).is_some_and(|&is_shown| is_shown))
    }

    /// The features of the next chunk, in the order of the chunks: the trees that it owns,
    /// in that of its product. `index` is as in [`provisional`](Self::provisional).
    pub(crate) fn join(&self, index: usize, owned: &[TreeKey]) -> Result<(), Error> {
        let mut table = self.table();
        let Table {
            trees,
            features,
            owners,
            ..
        } = &mut *table;
        for &key in owned {
            let known = trees.of(key, index);
            if *owners == Owners::Queries && known.feature != NONE {
                continue;
            }
            if *features >= MOST_TREES {
                return Err(too_many());
            }
            // The first, should there be several.
            if known.feature == NONE {
                known.feature = *features;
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
        let mut add = |key: TreeKey, index: usize, known: &Known| {
            if known.provisional == NONE {
                return;
            }
            let provisional = known.provisional as usize;
            if known.feature != NONE {
                finals[provisional] = known.feature;
            } else if table.shown[provisional] {
                others.push((key, index, provisional));
            }
        };
        match &table.trees {
            KnownTrees::OfRun(trees) => trees.iter().for_each(|(key, known)| add(*key, 0, known)),
            KnownTrees::OfFiles(trees) => {
                (trees.iter()).for_each(|((key, index), known)| add(*key, *index, known));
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
        let trees = match &table.trees {
            KnownTrees::OfRun(trees) => of_map(trees),
            KnownTrees::OfFiles(trees) => of_map(trees),
        };
        trees + table.shown.capacity() as u64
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
            let numbers = Numbers::new(Owners::One);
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

    /// D408: one tree of two queries has one number, the first, and the features after it
    /// follow without a gap. Files that are run alone have each their own.
    #[test]
    fn a_tree_of_several_chunks_has_one_number_or_that_of_each_file() {
        for (owners, expected) in [
            (Owners::One, [0, 0, 2]),
            (Owners::Queries, [0, 0, 1]),
            (Owners::Files, [1, 0, 2]),
        ] {
            let numbers = Numbers::new(owners);
            let of = |chunk, x| numbers.provisional(chunk, &[tree(x, true)]).unwrap()[0];
            let provisional = [of(1, 1), of(0, 1), of(1, 2)];
            numbers.show(&provisional);
            numbers.join(0, &[tree(1, true).key]).unwrap();
            let both = [tree(1, true).key, tree(2, true).key];
            numbers.join(1, &both).unwrap();
            // One that sees it and does not own it has the first; in a file of its own it is
            // another tree, without a feature there. The next piece of a file has that of
            // the piece that owns it.
            let beside = numbers.provisional(2, &[tree(1, false)]).unwrap();
            let piece = numbers.provisional(1, &[tree(1, false)]).unwrap();
            numbers.show(&[beside[0], piece[0]]);
            let finals = numbers.finals().unwrap();
            let all = provisional.map(|n| finals.of(n));
            assert_eq!(all, expected.map(Some), "{owners:?}");
            let found = [finals.of(beside[0]), finals.of(piece[0])];
            let is_alone = owners == Owners::Files;
            assert_eq!(
                found,
                if is_alone {
                    [Some(3), Some(1)]
                } else {
                    [Some(0); 2]
                }
            );
        }
    }

    /// D408: a file has the numbers of the crowns, the chunk that failed leaving none.
    #[test]
    fn features_have_the_numbers_of_the_trees() {
        let chunks: [&[u32]; 5] = [&[7, 3], &[3, 9, 8], &[], &[9, 7, 4, 8], &[4, 5]];
        for owners in [Owners::One, Owners::Queries, Owners::Files] {
            for failed in [None, Some(0), Some(1), Some(3)] {
                let numbers = Numbers::new(owners);
                let mut features = Features::with(owners);
                assert_eq!(features.can_repeat(), owners == Owners::Queries);
                let mut written = Vec::new();
                let mut in_file = 0;
                for (place, trees) in chunks.iter().enumerate() {
                    let keys: Vec<_> = trees.iter().map(|&x| tree(x, true).key).collect();
                    let is_whole = failed != Some(place);
                    let of: Vec<_> = keys.iter().map(|&key| features.number(key)).collect();
                    features.end_chunk(is_whole);
                    if !is_whole {
                        continue;
                    }
                    numbers.join(place, &keys).unwrap();
                    for (&x, of) in trees.iter().zip(of) {
                        // What a file of the run holds has its place as its number.
                        if !of.is_repeat {
                            assert_eq!(of.number, in_file);
                            in_file += 1;
                        }
                        let seen = numbers.provisional(place, &[tree(x, true)]).unwrap()[0];
                        written.push((x, of, seen));
                    }
                    assert_eq!(features.count(), in_file);
                }
                let finals = numbers.finals().unwrap();
                for (x, of, seen) in written {
                    // Without queries no tree has two owners but in files of their own.
                    if owners != Owners::One {
                        let number = finals.of(seen).map(u64::from);
                        assert_eq!(number, Some(of.number), "{owners:?} {failed:?} {x}");
                    }
                }
            }
        }
        let mut features = Features::with(Owners::Queries);
        for x in 0..1000 {
            features.number(tree(x, true).key);
        }
        let with_chunk = features.held();
        assert!((1000 * (25 + 16)..=1000 * (57 + 33)).contains(&with_chunk));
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
        let numbers = Numbers::new(Owners::One);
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
        for owners in [Owners::One, Owners::Queries, Owners::Files] {
            let numbers = Numbers::new(owners);
            assert_eq!(numbers.held(), 0);
            let keys: Vec<TreeKey> = (0..1000).map(|x| tree(x, true).key).collect();
            numbers.join(0, &keys).unwrap();
            let each = numbers.held() / 1000;
            // 24 bytes a tree, and what a map leaves free.
            let (least, most) = match owners {
                Owners::Files => (25 + 33, 140),
                _ => (25, 57),
            };
            assert!((least..=most).contains(&each), "{each}");
        }
    }
}
