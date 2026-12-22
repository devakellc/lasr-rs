//! The hierarchy of a COPC file: its nodes and the pages that list them,
//! loaded page by page and checked as they are (IO-34 to IO-36).
//!
//! A page is a run of entries of 32 bytes: a key, a place in the file, a size
//! and a point count. A count of −1 makes the entry a pointer to another
//! page, which holds the node of that key and the nodes below it. Offsets,
//! sizes and counts are what the file says, so each is checked before it is
//! used:
//!
//! - a key lies in the octree, and an entry of a page lies at or below the
//!   key of the page. A page that a query leaves out because its cube does not
//!   touch the region therefore holds nothing for it, unless the file lies
//!   where nobody looked;
//! - a pointer leads strictly below the page it is in, so pages cannot form a
//!   cycle and are at most as deep as keys are;
//! - no two of the nodes and pages seen share a byte of the file. A node or a
//!   page listed twice is refused, and what a hierarchy makes its reader read
//!   and keep is bounded by the size of the file;
//! - no node has two entries that hold points;
//! - a node counts no more points than its bytes can hold (D43), and the
//!   nodes together no more than the header. Once every page is loaded, they
//!   count as many: a node that the hierarchy leaves out is points lost.
//!
//! LASlib, in lasR, checks the last of these and that the pages lie in the
//! hierarchy record, and drops the hierarchy with a warning when they fail:
//! the file is then read as an ordinary LAZ file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;

use crate::las::Unit;

/// The bytes of an entry of a page.
pub(crate) const ENTRY: usize = 32;

/// The most bytes of a page, which is read whole: 8,388,608 entries, a file of
/// 80 thousand million points at 10,000 a node with every node in one page,
/// as lasR writes them. A larger one is a size that lies, over a file with
/// holes or behind a server that sends what it is asked for, and asking for
/// its memory could end the process.
const MAX_PAGE: u64 = 256 << 20;

/// The deepest node a key can name: X, Y and Z are 32-bit integers with a
/// sign, below 2 to the power of the depth.
const MAX_DEPTH: i32 = 31;

/// The key of a node of an octree: its depth, 0 for the root, and its place
/// along X, Y and Z among the nodes of that depth. Keys are ordered by depth,
/// then X, Y and Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoxelKey {
    /// The depth.
    pub depth: u32,
    /// The place along X, from 0, below 2 to the power of the depth.
    pub x: u32,
    /// The place along Y.
    pub y: u32,
    /// The place along Z.
    pub z: u32,
}

impl VoxelKey {
    /// The key of the root node.
    pub const ROOT: Self = Self {
        depth: 0,
        x: 0,
        y: 0,
        z: 0,
    };

    /// Whether the node is that of `ancestor` or lies below it.
    pub fn is_within(self, ancestor: Self) -> bool {
        let Some(up) = self.depth.checked_sub(ancestor.depth) else {
            return false;
        };
        // A shift by 32 takes every bit; keys of files are at most 31 deep.
        let above = |v: u32| v.checked_shr(up).unwrap_or(0);
        [self.x, self.y, self.z].map(above) == [ancestor.x, ancestor.y, ancestor.z]
    }

    /// The key of four integers of a file, when it names a node.
    fn read([depth, x, y, z]: [i32; 4]) -> Option<Self> {
        if !(0..=MAX_DEPTH).contains(&depth) {
            return None;
        }
        let side = 1u32 << depth;
        let place = |v: i32| u32::try_from(v).ok().filter(|&v| v < side);
        Some(Self {
            depth: depth as u32,
            x: place(x)?,
            y: place(y)?,
            z: place(z)?,
        })
    }
}

impl fmt::Display for VoxelKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}-{}-{}", self.depth, self.x, self.y, self.z)
    }
}

/// A node that holds points, a read unit of a COPC file (IO-34): what the
/// hierarchy says of it before any of its points is read (IO-36).
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub(super) key: VoxelKey,
    pub(super) bytes: Range<u64>,
    pub(super) points: u32,
    pub(super) cube: [f64; 6],
    /// How far beyond its cube its points were allowed to lie, along X and
    /// Y, when it was selected.
    pub(super) slack: [f64; 2],
    /// Whether nodes or pages were left out by their cubes when it was.
    pub(super) others_left_out: bool,
}

impl Node {
    /// Its key.
    pub fn key(&self) -> VoxelKey {
        self.key
    }

    /// The number of its points.
    pub fn point_count(&self) -> u64 {
        u64::from(self.points)
    }

    /// Its bytes in the file, the compressed size of its points.
    pub fn bytes(&self) -> Range<u64> {
        self.bytes.clone()
    }

    /// Its cube, `[xmin, ymin, zmin, xmax, ymax, zmax]`.
    pub fn cube(&self) -> [f64; 6] {
        self.cube
    }

    /// The LAZ chunk it is, its records numbered from 0.
    pub fn unit(&self) -> Unit {
        Unit::chunk(0..self.point_count(), self.bytes())
    }
}

/// What the file bounds its hierarchy by.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// The start of the point data: no node and no page starts before it.
    pub(super) data: u64,
    /// The length of the file, when it is known.
    pub(super) length: Option<u64>,
    /// The points of the file.
    pub(super) points: u64,
}

/// A fault of a hierarchy: the byte of the file where it is, and what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Fault {
    pub(super) at: u64,
    pub(super) reason: String,
}

/// Bytes of the file that a node or a page takes.
#[derive(Clone, Copy, Debug)]
struct Extent {
    end: u64,
    key: VoxelKey,
    /// The points of a node, 0 for a page.
    points: u32,
}

/// The part of a hierarchy that is loaded.
#[derive(Debug)]
pub(super) struct Tree {
    limits: Limits,
    /// The nodes with points and the pages seen, by their first byte.
    extents: BTreeMap<u64, Extent>,
    /// The keys of those nodes.
    keys: BTreeSet<VoxelKey>,
    /// The nodes whose page a pointer named, the root among them.
    pages: BTreeSet<VoxelKey>,
    /// Those of these pages that are not loaded.
    pending: BTreeMap<VoxelKey, Range<u64>>,
    /// The points of the nodes.
    points: u64,
    /// The first fault found: the hierarchy cannot be used from then on.
    fault: Option<Fault>,
}

impl Tree {
    /// A hierarchy whose root page is at `root`, not loaded.
    pub(super) fn new(root: Range<u64>, limits: Limits) -> Self {
        let mut tree = Self {
            limits,
            extents: BTreeMap::new(),
            keys: BTreeSet::new(),
            pages: BTreeSet::new(),
            pending: BTreeMap::new(),
            points: 0,
            fault: None,
        };
        if root.is_empty() {
            // The hierarchy of a file of no point.
            tree.close();
        } else if let Err(reason) = tree.page(VoxelKey::ROOT, root.clone()) {
            tree.fault = Some(Fault {
                at: root.start,
                reason,
            });
        }
        tree
    }

    /// The fault that makes the hierarchy unusable.
    pub(super) fn fault(&self) -> Option<&Fault> {
        self.fault.as_ref()
    }

    /// The pages not loaded, by key, with their bytes.
    pub(super) fn pending(&self) -> impl Iterator<Item = (VoxelKey, Range<u64>)> {
        self.pending.iter().map(|(k, r)| (*k, r.clone()))
    }

    /// The nodes with points of the pages loaded, in the order of the file:
    /// key, bytes, points.
    pub(super) fn nodes(&self) -> impl Iterator<Item = (VoxelKey, Range<u64>, u32)> {
        self.extents
            .iter()
            .filter(|(_, e)| e.points > 0)
            .map(|(&start, e)| (e.key, start..e.end, e.points))
    }

    /// Takes in the page of `key` from its bytes. One that another thread
    /// brought first is left alone.
    pub(super) fn load(&mut self, key: VoxelKey, bytes: &[u8]) {
        if self.fault.is_some() {
            return;
        }
        let Some(range) = self.pending.remove(&key) else {
            return;
        };
        let wanted = range.end - range.start;
        if bytes.len() as u64 != wanted {
            self.fault = Some(Fault {
                at: range.start + bytes.len() as u64,
                reason: format!(
                    "the file ends within the page of the node {key} of its COPC hierarchy, of \
                     {wanted} bytes"
                ),
            });
            return;
        }
        for (i, entry) in bytes.as_chunks::<ENTRY>().0.iter().enumerate() {
            if let Err(reason) = self.entry(key, entry) {
                self.fault = Some(Fault {
                    at: range.start + (i * ENTRY) as u64,
                    reason,
                });
                return;
            }
        }
        if self.pending.is_empty() {
            self.close();
        }
    }

    /// Takes in an entry of the page of `page`.
    fn entry(&mut self, page: VoxelKey, entry: &[u8; ENTRY]) -> Result<(), String> {
        let word = |at: usize| {
            i32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]])
        };
        let four = [word(0), word(4), word(8), word(12)];
        let Some(key) = VoxelKey::read(four) else {
            return Err(format!(
                "the key {}-{}-{}-{} of its COPC hierarchy names no node of an octree",
                four[0], four[1], four[2], four[3]
            ));
        };
        if !key.is_within(page) {
            return Err(format!(
                "the page of the node {page} of its COPC hierarchy lists the node {key}, which \
                 does not lie below it"
            ));
        }
        let start = u64::from(word(16) as u32) | u64::from(word(20) as u32) << 32;
        let (size, count) = (word(24), word(28));
        if count == 0 {
            // No points, whatever the place; nodes below may have some.
            return Ok(());
        }
        let bytes = u64::try_from(size)
            .ok()
            .filter(|&s| s > 0)
            .and_then(|s| Some(start..start.checked_add(s)?))
            .ok_or_else(|| {
                format!("the node {key} of its COPC hierarchy is {size} bytes long at {start}")
            })?;
        if count == -1 {
            if key == page {
                return Err(format!(
                    "the page of the node {page} of its COPC hierarchy points to a page of the \
                     same node"
                ));
            }
            return self.page(key, bytes);
        }
        let Ok(points) = u32::try_from(count) else {
            return Err(format!(
                "the node {key} of its COPC hierarchy counts {count} points"
            ));
        };
        if let Some(reason) = Unit::chunk(0..u64::from(points), bytes.clone()).too_dense() {
            return Err(format!("of the node {key} of its COPC hierarchy, {reason}"));
        }
        if !self.keys.insert(key) {
            return Err(format!("its COPC hierarchy lists the node {key} twice"));
        }
        self.points += u64::from(points);
        if self.points > self.limits.points {
            return Err(format!(
                "the nodes of its COPC hierarchy count {} points up to the node {key}, more than \
                 the {} of its header",
                self.points, self.limits.points
            ));
        }
        self.claim(key, bytes, points)
    }

    /// Takes in a pointer to the page of `key`.
    fn page(&mut self, key: VoxelKey, bytes: Range<u64>) -> Result<(), String> {
        let size = bytes.end - bytes.start;
        if !size.is_multiple_of(ENTRY as u64) {
            return Err(format!(
                "the page of the node {key} of its COPC hierarchy is {size} bytes long, not a \
                 whole number of entries of {ENTRY}"
            ));
        }
        if size > MAX_PAGE {
            return Err(format!(
                "the page of the node {key} of its COPC hierarchy is {size} bytes long, more \
                 than the {MAX_PAGE} that are read"
            ));
        }
        if !self.pages.insert(key) {
            return Err(format!(
                "its COPC hierarchy points to two pages of the node {key}"
            ));
        }
        self.claim(key, bytes.clone(), 0)?;
        self.pending.insert(key, bytes);
        Ok(())
    }

    /// Takes the bytes of a node or, with no points, of a page: within the
    /// file, after the start of its point data, and nobody else's.
    fn claim(&mut self, key: VoxelKey, bytes: Range<u64>, points: u32) -> Result<(), String> {
        let name = |key: VoxelKey, points: u32| match points {
            0 => format!("the page of the node {key}"),
            _ => format!("the node {key}"),
        };
        let place = format!(
            "{} of its COPC hierarchy is at the bytes {} to {}",
            name(key, points),
            bytes.start,
            bytes.end - 1
        );
        if bytes.start < self.limits.data {
            return Err(format!(
                "{place}, before the point data at {}",
                self.limits.data
            ));
        }
        if let Some(length) = self.limits.length
            && bytes.end > length
        {
            return Err(format!("{place}, and the file ends at {length}"));
        }
        // The extents kept do not overlap, so the last that starts before
        // the end is the only one that can reach into these bytes.
        if let Some((&start, other)) = self.extents.range(..bytes.end).next_back()
            && other.end > bytes.start
        {
            return Err(format!(
                "{place}, and {} at {start} to {}: the two overlap",
                name(other.key, other.points),
                other.end - 1
            ));
        }
        self.extents.insert(
            bytes.start,
            Extent {
                end: bytes.end,
                key,
                points,
            },
        );
        Ok(())
    }

    /// Checks a hierarchy that is loaded whole: its nodes hold every point.
    fn close(&mut self) {
        if self.points != self.limits.points {
            self.fault = Some(Fault {
                at: self
                    .extents
                    .iter()
                    .find(|(_, e)| e.points == 0)
                    .map_or(0, |(&start, _)| start),
                reason: format!(
                    "the nodes of its COPC hierarchy hold {} points, and its header counts {}",
                    self.points, self.limits.points
                ),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(depth: u32, x: u32, y: u32, z: u32) -> VoxelKey {
        VoxelKey { depth, x, y, z }
    }

    /// An entry of a page.
    fn entry(k: [i32; 4], offset: u64, size: i32, count: i32) -> Vec<u8> {
        let mut out: Vec<u8> = k.iter().flat_map(|v| v.to_le_bytes()).collect();
        out.extend(offset.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(count.to_le_bytes());
        out
    }

    /// A tree whose root page, at 10,000, holds `entries`, in a file of
    /// 20,000 bytes and 100 points.
    fn tree(entries: &[Vec<u8>]) -> Tree {
        let page = entries.concat();
        let mut tree = Tree::new(
            10_000..10_000 + page.len() as u64,
            Limits {
                data: 1000,
                length: Some(20_000),
                points: 100,
            },
        );
        tree.load(VoxelKey::ROOT, &page);
        tree
    }

    fn fault(entries: &[Vec<u8>]) -> (u64, String) {
        let tree = tree(entries);
        let fault = tree.fault().expect("a fault");
        (fault.at, fault.reason.clone())
    }

    #[test]
    fn a_key_lies_below_its_ancestors_only() {
        let k = key(3, 5, 2, 7);
        assert!(k.is_within(k) && k.is_within(VoxelKey::ROOT));
        assert!(k.is_within(key(2, 2, 1, 3)) && k.is_within(key(1, 1, 0, 1)));
        assert!(!k.is_within(key(2, 2, 1, 2)) && !k.is_within(key(2, 3, 1, 3)));
        assert!(!k.is_within(key(2, 2, 0, 3)) && !key(2, 2, 1, 3).is_within(k));
        assert_eq!(k.to_string(), "3-5-2-7");
        assert!(key(1, 1, 1, 1) < key(2, 0, 0, 0) && key(2, 0, 3, 3) < key(2, 1, 0, 0));
    }

    #[test]
    fn nodes_come_in_the_order_of_the_file_and_empty_ones_do_not() {
        let tree = tree(&[
            entry([1, 1, 0, 0], 3000, 500, 40),
            entry([0, 0, 0, 0], 2000, 500, 50),
            entry([1, 0, 0, 0], 0, 0, 0),
            entry([2, 0, 1, 0], 2500, 500, 10),
        ]);
        assert_eq!(tree.fault(), None);
        let nodes: Vec<_> = tree.nodes().collect();
        assert_eq!(
            nodes,
            [
                (key(0, 0, 0, 0), 2000..2500, 50),
                (key(2, 0, 1, 0), 2500..3000, 10),
                (key(1, 1, 0, 0), 3000..3500, 40),
            ]
        );
    }

    /// One entry that lies, for each thing an entry can lie about: the fault
    /// is at the entry, the second, and says what.
    #[test]
    fn entries_that_lie_are_refused() {
        let root = entry([0, 0, 0, 0], 2000, 500, 50);
        for (what, second) in [
            ("names no node", entry([1, 2, 0, 0], 3000, 500, 50)),
            ("names no node", entry([1, 0, -1, 0], 3000, 500, 50)),
            ("names no node", entry([-1, 0, 0, 0], 3000, 500, 50)),
            ("names no node", entry([32, 0, 0, 0], 3000, 500, 50)),
            // Its key is checked though it holds nothing.
            ("names no node", entry([1, 0, 0, 2], 0, 0, 0)),
            ("is 0 bytes long", entry([1, 0, 0, 0], 3000, 0, 50)),
            ("is -5 bytes long", entry([1, 0, 0, 0], 3000, -5, 50)),
            ("bytes long at", entry([1, 0, 0, 0], u64::MAX, 500, 50)),
            ("counts -2 points", entry([1, 0, 0, 0], 3000, 500, -2)),
            (
                "lists the node 0-0-0-0 twice",
                entry([0, 0, 0, 0], 3000, 500, 50),
            ),
            ("count 101 points", entry([1, 0, 0, 0], 3000, 500, 51)),
            (
                "before the point data at 1000",
                entry([1, 0, 0, 0], 999, 500, 50),
            ),
            (
                "the file ends at 20000",
                entry([1, 0, 0, 0], 19_501, 500, 50),
            ),
            // Overlaps: the last byte, the first, within, around, the same,
            // the page itself.
            ("overlap", entry([1, 0, 0, 0], 1501, 500, 50)),
            ("overlap", entry([1, 0, 0, 0], 2499, 500, 50)),
            ("overlap", entry([1, 0, 0, 0], 2100, 10, 50)),
            ("overlap", entry([1, 0, 0, 0], 1900, 700, 50)),
            ("overlap", entry([1, 0, 0, 0], 2000, 500, 50)),
            ("overlap", entry([1, 0, 0, 0], 9_600, 500, 50)),
            // Pages.
            ("before the point data", entry([1, 0, 0, 0], 968, 32, -1)),
            (
                "points to a page of the same node",
                entry([0, 0, 0, 0], 11_000, 32, -1),
            ),
            (
                "is 33 bytes long, not a whole",
                entry([1, 0, 0, 0], 11_000, 33, -1),
            ),
            ("overlap", entry([1, 0, 0, 0], 10_000, 64, -1)),
            ("overlap", entry([1, 0, 0, 0], 2016, 32, -1)),
            (
                "the file ends at 20000",
                entry([1, 0, 0, 0], 19_969, 32, -1),
            ),
        ] {
            let (at, reason) = fault(&[root.clone(), second]);
            assert!(reason.contains(what), "{what}: {reason}");
            assert_eq!(at, 10_032, "{reason}");
        }
        // The densest count that is not refused (D43), and the next.
        let dense = |count| Unit::chunk(0..count, 0..2).too_dense();
        assert!(dense(8192).is_none() && dense(8193).is_some());
        let limits = Limits {
            data: 0,
            length: None,
            points: 10_000,
        };
        for (count, refused) in [(8192, false), (8193, true)] {
            let mut tree = Tree::new(100..164, limits);
            let page = [entry([0; 4], 0, 2, count), entry([1, 0, 0, 0], 10, 2, 1)].concat();
            tree.load(VoxelKey::ROOT, &page);
            let reason = tree.fault().map(|f| f.reason.clone()).unwrap_or_default();
            assert_eq!(reason.contains("LASzip cannot encode"), refused, "{reason}");
        }
    }

    /// A page is read whole, so its size is bounded, whatever the length of
    /// the file: the size alone is looked at.
    #[test]
    fn a_page_is_at_most_256_mib() {
        let limits = Limits {
            data: 1000,
            length: Some(1 << 40),
            points: 100,
        };
        let root = |size| Tree::new(10_000..10_000 + size, limits);
        assert_eq!(root(MAX_PAGE).fault(), None);
        let tree = root(MAX_PAGE + 32);
        let reason = &tree.fault().unwrap().reason;
        assert!(reason.contains("more than the 268435456"), "{reason}");
        assert_eq!(tree.pending().count(), 0, "a page that would be read");
    }

    #[test]
    fn a_whole_hierarchy_counts_the_points_of_the_header() {
        let page = [entry([0, 0, 0, 0], 2000, 500, 99)];
        let (_, reason) = fault(&page);
        assert!(reason.contains("hold 99 points, and its header counts 100"));
        // Not known to be wrong while a page is not loaded, then wrong.
        let mut tree = tree(&[page[0].clone(), entry([1, 0, 0, 0], 12_000, 32, -1)]);
        assert_eq!(tree.fault(), None);
        let below = key(1, 0, 0, 0);
        assert_eq!(
            tree.pending().collect::<Vec<_>>(),
            [(below, 12_000..12_032)]
        );
        tree.load(below, &entry([1, 0, 0, 0], 0, 0, 0));
        assert!(tree.fault().unwrap().reason.contains("hold 99 points"));
        // No page at all is the hierarchy of a file of no point.
        let limits = |points| Limits {
            data: 1000,
            length: Some(20_000),
            points,
        };
        assert_eq!(Tree::new(0..0, limits(0)).fault(), None);
        assert!(Tree::new(0..0, limits(1)).fault().is_some());
    }

    #[test]
    fn a_page_holds_what_lies_below_its_node() {
        let pointer = entry([1, 1, 0, 0], 12_000, 32, -1);
        let root = entry([0, 0, 0, 0], 2000, 500, 50);
        let below = key(1, 1, 0, 0);
        let load = |e: Vec<u8>| {
            let mut tree = tree(&[root.clone(), pointer.clone()]);
            tree.load(below, &e);
            tree.fault().map(|f| f.reason.clone())
        };
        assert_eq!(load(entry([1, 1, 0, 0], 3000, 500, 50)), None);
        assert_eq!(load(entry([3, 7, 1, 2], 3000, 500, 50)), None);
        for outside in [[0, 0, 0, 0], [1, 0, 0, 0], [2, 1, 0, 0]] {
            // A node, and a page.
            for e in [
                entry(outside, 3000, 500, 50),
                entry(outside, 13_000, 32, -1),
            ] {
                let reason = load(e).unwrap();
                assert!(reason.contains("does not lie below it"), "{reason}");
            }
        }
        // A cycle: back to its own page, and to its own node elsewhere.
        assert!(load(entry([1, 1, 0, 0], 12_000, 32, -1)).is_some());
        assert!(load(entry([1, 1, 0, 0], 13_000, 32, -1)).is_some());
        assert!(
            load(entry([2, 2, 0, 0], 10_000, 64, -1))
                .unwrap()
                .contains("overlap")
        );
        // Cut by the end of the file, and brought twice.
        assert!(
            load(vec![0; 31])
                .unwrap()
                .contains("the file ends within the page")
        );
        let mut twice = tree(&[root.clone(), pointer.clone()]);
        let page = entry([1, 1, 0, 0], 3000, 500, 50);
        twice.load(below, &page);
        twice.load(below, &page);
        assert_eq!(twice.fault(), None);
        assert_eq!(twice.nodes().count(), 2);
        // Two pages of one node, in one page and in two, whichever is
        // loaded first.
        let mut both = tree(&[
            root.clone(),
            pointer.clone(),
            entry([2, 2, 0, 0], 14_000, 32, -1),
        ]);
        both.load(key(2, 2, 0, 0), &entry([2, 2, 0, 0], 3000, 500, 1));
        both.load(below, &entry([2, 2, 0, 0], 13_000, 32, -1));
        assert!(
            both.fault()
                .unwrap()
                .reason
                .contains("two pages of the node 2-2-0-0")
        );
        let (_, reason) = fault(&[root, pointer, entry([1, 1, 0, 0], 13_000, 32, -1)]);
        assert!(reason.contains("two pages of the node 1-1-0-0"), "{reason}");
    }
}
