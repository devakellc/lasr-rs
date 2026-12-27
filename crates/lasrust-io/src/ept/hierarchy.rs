//! The hierarchy of an EPT dataset (IO-39): the keys of its nodes, the pages
//! that list them, and the nodes that a query selects. Nothing here reads a
//! file: a walk says which pages it needs and is given their bytes.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};

use lasrust_core::grid::BoundingBox;

use crate::json::Json;

/// The most nodes that the pages of a dataset may list, all together, those
/// that hold no points and those that lead to a page included: as many as a
/// COPC file may have, a dataset of 80 thousand million points at 10,000 a
/// node (D147). More is most likely a hostile hierarchy, which could fill the
/// memory page by page.
pub const MAX_NODES: usize = 8 << 20;

/// Why the bytes of a page are not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageFault {
    /// They are no page.
    Invalid(String),
    /// The pages list more than [`MAX_NODES`] nodes with this one. It says so
    /// of the dataset, whose page may be sound.
    TooLarge(String),
}

impl fmt::Display for PageFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) | Self::TooLarge(reason) => f.write_str(reason),
        }
    }
}

impl From<String> for PageFault {
    fn from(reason: String) -> Self {
        Self::Invalid(reason)
    }
}

/// The key of a node of the octree, `D-X-Y-Z`: its depth and its place among
/// the 2^D cubes along each axis. Keys are ordered by depth, then X, Y and Z,
/// the order in which the tiles of a chunk are read (FX-16).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EptKey {
    depth: u32,
    x: u32,
    y: u32,
    z: u32,
}

impl EptKey {
    /// The deepest node a key can name. The cube of the root cut 2^31 times
    /// is finer than the 32-bit integers that hold coordinates.
    pub const MAX_DEPTH: u32 = 31;

    /// The root, `0-0-0-0`.
    pub const ROOT: Self = Self {
        depth: 0,
        x: 0,
        y: 0,
        z: 0,
    };

    /// A key; `None` when it lies outside the octree or is deeper than
    /// [`MAX_DEPTH`](Self::MAX_DEPTH).
    pub fn new(depth: u32, x: u32, y: u32, z: u32) -> Option<Self> {
        (depth <= Self::MAX_DEPTH && [x, y, z].iter().all(|&i| i < 1 << depth)).then_some(Self {
            depth,
            x,
            y,
            z,
        })
    }

    /// Reads `D-X-Y-Z` as EPT writes it: four whole numbers in decimal
    /// digits, without sign, space or leading zero, so that two texts are
    /// never one node.
    pub fn parse(text: &str) -> Option<Self> {
        let mut numbers = text.split('-').map(|part| {
            let digits = part.bytes().all(|b| b.is_ascii_digit());
            let padded = part.len() > 1 && part.starts_with('0');
            part.parse().ok().filter(|_| digits && !padded)
        });
        let mut next = || numbers.next().flatten();
        let key = Self::new(next()?, next()?, next()?, next()?)?;
        numbers.next().is_none().then_some(key)
    }

    /// The depth, 0 for the root.
    pub fn depth(self) -> u32 {
        self.depth
    }

    /// The place of the node along X, Y and Z.
    pub fn place(self) -> [u32; 3] {
        [self.x, self.y, self.z]
    }

    /// The cube of the node, in the cube of the root: `[xmin, ymin, zmin,
    /// xmax, ymax, zmax]`.
    pub fn cube(self, root: [f64; 6]) -> [f64; 6] {
        let cells = f64::from(1u32 << self.depth);
        let mut cube = [0.0; 6];
        for (axis, place) in self.place().into_iter().enumerate() {
            let side = root[axis + 3] - root[axis];
            // Exact shares of the side: the cells are a power of two.
            cube[axis] = root[axis] + side * (f64::from(place) / cells);
            cube[axis + 3] = root[axis] + side * ((f64::from(place) + 1.0) / cells);
        }
        cube
    }

    /// Whether a node is this one or lies below it in the octree.
    pub fn holds(self, node: Self) -> bool {
        node.depth.checked_sub(self.depth).is_some_and(|below| {
            let [x, y, z] = node.place().map(|place| place >> below);
            [x, y, z] == self.place()
        })
    }

    /// Where the points of the node may lie in X and Y, `[xmin, ymin, xmax,
    /// ymax]`: its cube, grown by `slack` along each axis, and without end on
    /// a side that is one of the root cube, since a writer puts a point beyond
    /// that cube in the nearest node (IO-34, IO-40).
    pub(super) fn reach(self, root: [f64; 6], slack: [f64; 2]) -> [f64; 4] {
        let cube = self.cube(root);
        let last = (1u64 << self.depth) - 1;
        let mut reach = [0.0; 4];
        for (axis, place) in [self.x, self.y].into_iter().enumerate() {
            reach[axis] = match place {
                0 => f64::NEG_INFINITY,
                _ => cube[axis] - slack[axis],
            };
            reach[axis + 2] = match u64::from(place) == last {
                true => f64::INFINITY,
                false => cube[axis + 3] + slack[axis],
            };
        }
        reach
    }

    /// Whether the reach of the node touches a region, edges included.
    fn touches(self, root: [f64; 6], slack: [f64; 2], region: &BoundingBox) -> bool {
        let reach = self.reach(root, slack);
        !(reach[2] < region.xmin()
            || reach[0] > region.xmax()
            || reach[3] < region.ymin()
            || reach[1] > region.ymax())
    }
}

impl fmt::Display for EptKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}-{}-{}", self.depth, self.x, self.y, self.z)
    }
}

/// A node that holds points, as a query of a dataset gave it.
///
/// The nodes of a region are asked for with that region, each time
/// ([`EptDataset::nodes`](super::EptDataset::nodes)), and no others are chosen
/// from them: only the dataset knows how far outside its cube a node may hold
/// points, and that nodes were left out, by which it checks the tiles. A
/// caller that lists every node once and picks those whose cubes touch a
/// region loses points at its edge without a word. Nodes serve the dataset
/// that gave them, and no other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EptNode {
    pub(super) key: EptKey,
    pub(super) points: u64,
    /// The hierarchy it was selected from ([`EptHierarchy::id`]).
    pub(super) of: u32,
    /// When the query that gave it left out nodes by their cubes: how far
    /// outside the cubes, along X and Y, it looked for points.
    pub(super) slack: Option<[f32; 2]>,
}

impl EptNode {
    /// Its key.
    pub fn key(&self) -> EptKey {
        self.key
    }

    /// The points the hierarchy counts in it, at least 1, which its tile may
    /// contradict.
    pub fn points(&self) -> u64 {
        self.points
    }

    /// Whether the query that gave this node left out others because the
    /// hierarchy places them away from its region. A point that lies outside
    /// the cube of its node is then an error, in this tile and in any other of
    /// the dataset: some of the region may have been missed (IO-40, D132).
    pub fn others_left_out(&self) -> bool {
        self.slack.is_some()
    }
}

/// What a query selects of a dataset: all of it by default.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EptQuery {
    /// The nodes whose cube touches this region in X and Y, edges included
    /// (IO-34): the region of a chunk with its buffer. A side of a cube that
    /// is one of the root cube counts as open. `None` for every node, whatever
    /// the cubes say.
    pub region: Option<BoundingBox>,
    /// The nodes at this depth and above, `-depth` (IO-35), those of pages
    /// reached through a node at that depth included (V33).
    pub depth: Option<u32>,
}

/// What a page says of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listed {
    /// It holds this many points, perhaps none.
    Points(u64),
    /// The page of its own name lists it and what lies below it (−1).
    Page,
}

/// A hierarchy file: the nodes it lists.
#[derive(Debug)]
struct Page {
    /// In the order of their keys: by depth, then X, Y and Z.
    nodes: Vec<(EptKey, Listed)>,
    /// Those of each depth, where they are and how many are not empty.
    depths: Vec<(Range<usize>, usize)>,
}

impl Page {
    fn of(nodes: Vec<(EptKey, Listed)>) -> Self {
        let mut depths = Vec::new();
        let mut start = 0;
        for same in nodes.chunk_by(|(a, _), (b, _)| a.depth == b.depth) {
            let filled = same.iter().filter(|(_, l)| *l != Listed::Points(0));
            depths.push((start..start + same.len(), filled.count()));
            start += same.len();
        }
        Self { nodes, depths }
    }

    /// Calls `found` for the nodes down to a depth for which
    /// [`EptKey::touches`] holds, everywhere for `None`, in the order of their
    /// keys. Whether it left out one that is not empty by its place.
    ///
    /// A node lies farther east the greater its X, however its cube is rounded,
    /// and farther north the greater its Y: the nodes of a depth are searched for
    /// the columns that a region touches, and each of these for its rows, so that
    /// a page of many nodes is not gone through for every chunk of a run.
    fn select(
        &self,
        depth: Option<u32>,
        region: Option<(BoundingBox, [f64; 6], [f64; 2])>,
        mut found: impl FnMut(EptKey, Listed),
    ) -> bool {
        let mut left_out = false;
        for (range, filled) in &self.depths {
            let nodes = &self.nodes[range.clone()];
            if depth.is_some_and(|most| nodes[0].0.depth > most) {
                break;
            }
            let Some((region, root, slack)) = region else {
                nodes.iter().for_each(|&(node, listed)| found(node, listed));
                continue;
            };
            let mut taken = 0;
            let reach = |node: &(EptKey, Listed)| node.0.reach(root, slack);
            let from = nodes.partition_point(|n| reach(n)[2] < region.xmin());
            let to = nodes.partition_point(|n| reach(n)[0] <= region.xmax());
            let mut columns = nodes.get(from..to).unwrap_or_default();
            while let Some((first, _)) = columns.first() {
                let x = first.x;
                let (column, others) = columns.split_at(columns.partition_point(|n| n.0.x == x));
                columns = others;
                let from = column.partition_point(|n| reach(n)[3] < region.ymin());
                let to = column.partition_point(|n| reach(n)[1] <= region.ymax());
                for &(node, listed) in column.get(from..to).unwrap_or_default() {
                    debug_assert!(node.touches(root, slack, &region));
                    taken += usize::from(listed != Listed::Points(0));
                    found(node, listed);
                }
            }
            left_out |= taken < *filled;
        }
        left_out
    }

    /// Reads the bytes of the page of `key`. Everything in it must have a
    /// meaning: a member passed over would be a hole in the points that
    /// nothing tells. It lists its node and nodes below it only, since a query
    /// that does not reach that node does not read it; and, but for the root
    /// page, it says how many points its node holds, which the page that leads
    /// to it does not. The error quotes nothing of the file but a key.
    ///
    /// `known` nodes are listed by other pages, and `most` may be by all.
    fn parse(key: EptKey, bytes: &[u8], known: usize, most: usize) -> Result<Self, PageFault> {
        let json = Json::parse(bytes)?;
        let members = || {
            json.all_members()
                .ok_or_else(|| "it is not a JSON object".to_owned())
        };
        // Counted first: a list that grows holds three times its entries.
        let mut entries = Vec::with_capacity(members()?.count());
        for (number, (name, value)) in (1u64..).zip(members()?) {
            let node = name
                .raw()
                .strip_prefix('"')
                .and_then(|n| n.strip_suffix('"'))
                .and_then(EptKey::parse)
                .ok_or_else(|| {
                    format!(
                        "the name of its member {number} is not the key D-X-Y-Z of a node of an \
                         octree of at most {} depths below its root",
                        EptKey::MAX_DEPTH
                    )
                })?;
            if !key.holds(node) {
                return Err(PageFault::Invalid(format!(
                    "it lists node {node}, which is not below its own node {key}: a query that \
                     reaches the one need not reach the other"
                )));
            }
            let listed = match value.whole() {
                Some(points) => Listed::Points(points),
                None if value.is_minus_one() => Listed::Page,
                None => {
                    return Err(PageFault::Invalid(format!(
                        "the point count of node {node} is neither a whole number nor -1"
                    )));
                }
            };
            if listed == Listed::Page && node == key {
                return Err(PageFault::Invalid(format!(
                    "it sends the reader of node {node} to itself: the point count of the node \
                     is not known"
                )));
            }
            entries.push((node, listed));
        }
        entries.sort_unstable_by_key(|(node, _)| *node);
        if let Some(pair) = entries.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            let reason = format!("it lists node {} more than once", pair[0].0);
            return Err(reason.into());
        }
        // The lowest key it may list is its own.
        if key != EptKey::ROOT && entries.first().is_none_or(|(node, _)| *node != key) {
            return Err(PageFault::Invalid(format!(
                "it does not say how many points its own node {key} holds, and the page that \
                 leads to it left that to it"
            )));
        }
        // Asked last, of a page that is one: whether a dataset is too large
        // then does not depend on the order in which its pages arrive.
        if entries.len() > most.saturating_sub(known) {
            return Err(PageFault::TooLarge(format!(
                "its hierarchy is too large: the pages read so far list {} nodes, and at most \
                 {most} are read; the dataset may be sound",
                known + entries.len()
            )));
        }
        Ok(Self::of(entries))
    }
}

/// The pages of a dataset read so far. Each is read once, whatever points to
/// it; and a page leads to deeper nodes only, so a walk ends after at most 32
/// rounds, one for each depth from 0 to [`EptKey::MAX_DEPTH`].
#[derive(Debug)]
pub struct EptHierarchy {
    /// Tells its nodes from those of another.
    id: u32,
    cube: [f64; 6],
    pages: HashMap<EptKey, Page>,
    /// The pages that could not be read and are left out.
    gone: HashSet<EptKey>,
    /// The nodes that the pages list, and the most that they may, which only
    /// tests change.
    pub(super) listed: usize,
    pub(super) most: usize,
    /// Why the hierarchy is refused, once a page passed the maximum: for good,
    /// so that what is answered later does not depend on which pages were read
    /// before that one.
    too_large: Option<String>,
    /// Whether every page listed is known, read or left out.
    whole: bool,
    /// The number of pages known when that was last asked.
    looked: usize,
}

impl EptHierarchy {
    /// The hierarchy of a dataset whose root node is `cube`
    /// ([`EptInfo::cube`](super::EptInfo::cube)), with no page read yet.
    pub fn new(cube: [f64; 6]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            cube,
            pages: HashMap::new(),
            gone: HashSet::new(),
            listed: 0,
            most: MAX_NODES,
            too_large: None,
            whole: false,
            looked: 0,
        }
    }

    /// The fault of a hierarchy that was found to be too large (D159).
    pub(super) fn refused(&self) -> Option<PageFault> {
        self.too_large.clone().map(PageFault::TooLarge)
    }

    /// The number of pages read, those left out included.
    pub fn pages(&self) -> usize {
        self.pages.len() + self.gone.len()
    }

    /// Whether the page of `key` was read or left out.
    fn is_known(&self, key: EptKey) -> bool {
        self.pages.contains_key(&key) || self.gone.contains(&key)
    }

    /// Whether every page that a page lists is known, as of the last
    /// [`total`](Self::total).
    pub(super) fn is_whole(&self) -> bool {
        self.whole
    }

    /// The points of all its nodes, each counted once: given once, when every
    /// page listed has been read, and never when one was left out (D133).
    pub(super) fn total(&mut self) -> Option<u64> {
        if self.whole || self.looked == self.pages() {
            return None;
        }
        self.looked = self.pages();
        let mut listed = self.pages.values().flat_map(|page| &page.nodes);
        if !listed.all(|(node, l)| *l != Listed::Page || self.is_known(*node)) {
            return None;
        }
        self.whole = true;
        if !self.gone.is_empty() {
            return None;
        }
        let walk = self.walk(EptQuery::default());
        let sum = walk.nodes.values().map(|&n| u128::from(n)).sum::<u128>();
        Some(u64::try_from(sum).unwrap_or(u64::MAX))
    }

    /// Starts to select the nodes of a query, by their cubes as they are.
    pub fn walk(&mut self, query: EptQuery) -> EptWalk<'_> {
        self.walk_within(query, [0.0; 2])
    }

    /// Starts to select the nodes of a query whose points may lie `slack`
    /// outside their cubes along X and Y.
    pub(super) fn walk_within(&mut self, query: EptQuery, slack: [f64; 2]) -> EptWalk<'_> {
        let mut walk = EptWalk {
            hierarchy: self,
            query,
            slack,
            left_out: false,
            reached: HashSet::from([EptKey::ROOT]),
            nodes: HashMap::new(),
            wanted: Vec::new(),
        };
        walk.visit(EptKey::ROOT);
        walk
    }

    /// Reads and keeps the page of `key`, unless the hierarchy is refused.
    fn insert(&mut self, key: EptKey, bytes: &[u8]) -> Result<(), PageFault> {
        if let Some(fault) = self.refused() {
            return Err(fault);
        }
        let page = Page::parse(key, bytes, self.listed, self.most).inspect_err(|fault| {
            if let PageFault::TooLarge(reason) = fault {
                self.too_large = Some(reason.clone());
            }
        })?;
        self.listed += page.nodes.len();
        self.pages.insert(key, page);
        Ok(())
    }

    /// Starts to look for the nodes that hold points in the order of their
    /// keys.
    pub(super) fn search(&mut self) -> Search<'_> {
        Search {
            hierarchy: self,
            next: BinaryHeap::from([Reverse((EptKey::ROOT, None))]),
            reached: HashSet::from([EptKey::ROOT]),
        }
    }
}

/// The selection of the nodes of a query, page after page (IO-39): it says
/// which pages it needs ([`wanted`](Self::wanted)), is given each of them
/// ([`page`](Self::page)) or told that it is left out
/// ([`leave_out`](Self::leave_out)), and so on until it needs none. The pages
/// needed at once are those that no other has to be read for: they are
/// fetched together.
#[derive(Debug)]
pub struct EptWalk<'h> {
    hierarchy: &'h mut EptHierarchy,
    query: EptQuery,
    slack: [f64; 2],
    /// Whether nodes or pages were left out by their cubes.
    left_out: bool,
    /// The pages needed so far, read or not.
    reached: HashSet<EptKey>,
    nodes: HashMap<EptKey, u64>,
    wanted: Vec<EptKey>,
}

impl EptWalk<'_> {
    /// Takes the pages to read next, in the order of their keys; none when
    /// the selection is complete.
    pub fn wanted(&mut self) -> Vec<EptKey> {
        self.wanted.sort_unstable();
        std::mem::take(&mut self.wanted)
    }

    /// Gives the bytes of a page that was wanted.
    ///
    /// # Errors
    ///
    /// Why the bytes are no page, or one too many. Nothing of it is taken then,
    /// and after one too many no other page is, in this walk or a later one.
    pub fn page(&mut self, key: EptKey, bytes: &[u8]) -> Result<(), PageFault> {
        self.hierarchy.insert(key, bytes)?;
        self.visit(key);
        Ok(())
    }

    /// Leaves out a page that cannot be read (IO-17), here and in every later
    /// walk of the hierarchy.
    pub fn leave_out(&mut self, key: EptKey) {
        self.hierarchy.gone.insert(key);
    }

    /// Whether the query left out nodes, or pages, by their cubes so far.
    pub(super) fn others_left_out(&self) -> bool {
        self.left_out
    }

    /// The nodes selected in the pages given, in the order of their keys,
    /// each once.
    pub fn finish(self) -> Vec<EptNode> {
        let of = self.hierarchy.id;
        let slack = self.left_out.then(|| self.slack.map(|s| s as f32));
        let mut nodes: Vec<EptNode> = self
            .nodes
            .into_iter()
            .map(|(key, points)| EptNode {
                key,
                points,
                of,
                slack,
            })
            .collect();
        nodes.sort_unstable_by_key(|node| node.key);
        nodes
    }

    /// Takes the nodes of a page, and of the pages it leads to that are read.
    fn visit(&mut self, key: EptKey) {
        let mut pages = vec![key];
        while let Some(key) = pages.pop() {
            let page = match self.hierarchy.pages.get(&key) {
                Some(page) => page,
                None if self.hierarchy.gone.contains(&key) => continue,
                None => {
                    self.wanted.push(key);
                    continue;
                }
            };
            let (query, cube, slack) = (self.query, self.hierarchy.cube, self.slack);
            let region = query.region.map(|region| (region, cube, slack));
            // Counted first: a set that grows holds three times its entries.
            let (mut count, mut leads) = (0, 0);
            self.left_out |= page.select(query.depth, region, |_, listed| {
                count += 1;
                leads += usize::from(listed == Listed::Page);
            });
            self.reached.reserve(leads);
            self.wanted.reserve(leads);
            self.nodes.reserve(count - leads);
            page.select(query.depth, region, |node, listed| {
                match listed {
                    Listed::Points(0) => {}
                    // One node, whatever the pages that list it: its points
                    // must not count twice. The larger count stands,
                    // whichever page came first.
                    Listed::Points(points) => {
                        let known = self.nodes.entry(node).or_default();
                        *known = points.max(*known);
                    }
                    Listed::Page => {
                        if self.reached.insert(node) {
                            if self.hierarchy.is_known(node) {
                                pages.push(node);
                            } else {
                                self.wanted.push(node);
                            }
                        }
                    }
                }
            });
        }
    }
}

/// What a search comes to next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Step {
    /// The page of this node has to be read, or left out.
    Page(EptKey),
    /// The next node that holds points.
    Node(EptNode),
}

/// The nodes that hold points in the order of their keys, reading no more
/// pages than that takes: a page lists only its node and nodes below it
/// ([`Page::parse`]), all of higher keys.
#[derive(Debug)]
pub(super) struct Search<'h> {
    hierarchy: &'h mut EptHierarchy,
    /// The nodes known, with their count, `None` for a page.
    next: BinaryHeap<Reverse<(EptKey, Option<u64>)>>,
    reached: HashSet<EptKey>,
}

impl Search<'_> {
    /// The next step; `None` when no node is left.
    pub(super) fn step(&mut self) -> Option<Step> {
        while let Some(Reverse((key, points))) = self.next.pop() {
            if let Some(points) = points {
                return Some(Step::Node(EptNode {
                    key,
                    points,
                    of: self.hierarchy.id,
                    slack: None,
                }));
            }
            match self.hierarchy.pages.get(&key) {
                None if self.hierarchy.gone.contains(&key) => {}
                None => {
                    // Asked for again once it is read or left out.
                    self.next.push(Reverse((key, None)));
                    return Some(Step::Page(key));
                }
                Some(page) => {
                    for &(node, listed) in &page.nodes {
                        match listed {
                            Listed::Points(0) => {}
                            Listed::Points(points) => {
                                self.next.push(Reverse((node, Some(points))));
                            }
                            Listed::Page => {
                                if self.reached.insert(node) {
                                    self.next.push(Reverse((node, None)));
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Gives the bytes of the page a step asked for.
    pub(super) fn page(&mut self, key: EptKey, bytes: &[u8]) -> Result<(), PageFault> {
        self.hierarchy.insert(key, bytes)
    }

    /// Leaves out the page a step asked for.
    pub(super) fn leave_out(&mut self, key: EptKey) {
        self.hierarchy.gone.insert(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The search of a page gives what a test of each of its nodes gives.
    #[test]
    fn a_page_is_searched_as_if_each_node_was_tested() {
        let mut state = 7u32;
        let mut random = move |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) % below
        };
        let mut nodes = Vec::new();
        for depth in 0..6 {
            for x in 0..1u32 << depth {
                for y in 0..1u32 << depth {
                    let listed = match random(4) {
                        0 => continue,
                        1 => Listed::Points(0),
                        2 => Listed::Points(5),
                        _ => Listed::Page,
                    };
                    let z = random(1 << depth);
                    nodes.push((EptKey { depth, x, y, z }, listed));
                }
            }
        }
        nodes.sort_unstable_by_key(|(node, _)| *node);
        let page = Page::of(nodes.clone());
        let root = [0.1, -7.3, 0.0, 100.1, 92.7, 100.0];
        let (mut some, mut none) = (0, 0);
        for case in 0..400 {
            let at = |v: u32| f64::from(v) - 30.0;
            let (x, y) = (at(random(160)), at(random(160)));
            let (w, h) = (f64::from(random(30)), f64::from(random(30)));
            let region = BoundingBox::new(x, y, x + w, y + h).unwrap();
            let slack = [[0.0, 0.0], [0.5, 3.0]][case % 2];
            let depth = [None, Some(3)][case / 2 % 2];
            let shallow = |n: &&(EptKey, Listed)| depth.is_none_or(|d| n.0.depth <= d);
            let touches = |n: &&(EptKey, Listed)| n.0.touches(root, slack, &region);
            let each: Vec<_> = nodes
                .iter()
                .filter(shallow)
                .filter(touches)
                .copied()
                .collect();
            let mut others = nodes.iter().filter(shallow).filter(|n| !touches(n));
            let left_out = others.any(|n| n.1 != Listed::Points(0));
            let mut found = Vec::new();
            let area = Some((region, root, slack));
            let told = page.select(depth, area, |node, listed| found.push((node, listed)));
            assert_eq!((found, told), (each.clone(), left_out));
            some += usize::from(each.len() > 5);
            none += usize::from(!left_out);
            let mut all = 0;
            assert!(!page.select(depth, None, |_, _| all += 1));
            assert_eq!(all, nodes.iter().filter(shallow).count());
        }
        assert!(some > 100 && none < 400, "{some} {none}");
    }

    /// The nodes of all the pages count, each page as it is read: the one that
    /// passes the maximum is refused before anything of it is kept.
    #[test]
    fn the_nodes_of_all_pages_have_a_maximum() {
        for (most, taken) in [(7, 3), (5, 2), (3, 1), (2, 0)] {
            let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
            assert_eq!(hierarchy.most, 8_388_608);
            hierarchy.most = most;
            let pages: [(&str, &[u8]); 3] = [
                // Those without points and those of pages too.
                ("0-0-0-0", br#"{"0-0-0-0":0,"1-0-0-0":-1,"1-1-0-0":-1}"#),
                ("1-0-0-0", br#"{"1-0-0-0":4,"2-0-0-0":0}"#),
                ("1-1-0-0", br#"{"1-1-0-0":4}"#),
            ];
            let mut walk = hierarchy.walk(EptQuery::default());
            let mut found = 0;
            for (key, bytes) in pages {
                match walk.page(EptKey::parse(key).unwrap(), bytes) {
                    Ok(()) => found += 1,
                    Err(PageFault::TooLarge(reason)) => {
                        assert!(reason.contains(&format!("at most {most} are")), "{reason}");
                        break;
                    }
                    Err(other) => panic!("{other:?}"),
                }
            }
            assert_eq!(found, taken, "{most}");
            assert_eq!(hierarchy.pages(), taken);
            // Refused for good: a page that would fit is not taken either.
            let mut walk = hierarchy.walk(EptQuery::default());
            let small = walk.page(EptKey::new(1, 1, 1, 1).unwrap(), br#"{"1-1-1-1":4}"#);
            match small {
                Ok(()) => assert_eq!(taken, 3),
                Err(fault) => {
                    assert!(matches!(fault, PageFault::TooLarge(_)), "{fault:?}");
                    assert!(taken < 3);
                }
            }
        }
    }

    /// A page that is none does not count, in whatever order it comes: which
    /// arrives first from a server does not decide whether a dataset is read.
    #[test]
    fn a_page_that_is_none_does_not_make_a_hierarchy_too_large() {
        let good = ("1-0-0-0", &br#"{"1-0-0-0":4,"2-0-0-0":4}"#[..], true);
        let bad = ("1-1-0-0", &br#"{"1-1-0-0":4,"2-0-0-0":4}"#[..], false);
        for order in [[good, bad], [bad, good]] {
            let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
            hierarchy.most = 4;
            let mut walk = hierarchy.walk(EptQuery::default());
            let root = br#"{"1-0-0-0":-1,"1-1-0-0":-1}"#;
            walk.page(EptKey::ROOT, root).unwrap();
            for (key, bytes, taken) in order {
                match walk.page(EptKey::parse(key).unwrap(), bytes) {
                    Ok(()) => assert!(taken),
                    Err(PageFault::Invalid(_)) => assert!(!taken),
                    Err(other) => panic!("{other:?}"),
                }
            }
        }
    }
}
