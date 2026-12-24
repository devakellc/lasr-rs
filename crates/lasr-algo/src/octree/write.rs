//! The nodes of more points than memory holds, one after the other.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};

use rayon::prelude::*;

use super::{Check, Key, LEAST, Node, Pass, Tree, order};

/// The depths that one pass samples: 0 to 2 of the root (IO-66).
const DEPTHS: u32 = 3;

/// Keeps records until they are needed, in lists. A list gives its records back
/// once, in order.
pub trait Store: Sync {
    /// A list, empty at first.
    type List: Default + Send;
    /// Why records cannot be kept or read, or why the work is to stop.
    type Error: Send;

    /// Puts whole records at the end of a list.
    ///
    /// # Errors
    ///
    /// Those of the store.
    fn put(&self, list: &mut Self::List, records: &[u8]) -> Result<(), Self::Error>;

    /// Puts the records of a list at the end of another.
    ///
    /// # Errors
    ///
    /// Those of the store.
    fn append(&self, list: &mut Self::List, more: Self::List) -> Result<(), Self::Error>;

    /// The bytes of a list.
    fn bytes(&self, list: &Self::List) -> u64;

    /// Takes the next records out of a list, whole ones, in the place of what
    /// `records` holds, and nothing from an empty list. They are gone from the
    /// store.
    ///
    /// # Errors
    ///
    /// Those of the store.
    fn take(&self, list: &mut Self::List, records: &mut Vec<u8>) -> Result<(), Self::Error>;
}

/// Makes the nodes of a file.
pub trait Nodes<E: Send>: Sync {
    /// A node whose records come.
    type Open;
    /// A node that is ready for the file.
    type Ready: Send;

    /// Starts a node.
    ///
    /// # Errors
    ///
    /// Those of what makes the file.
    fn open(&self, key: Key) -> Result<Self::Open, E>;

    /// Gives a node its next records, in the order of the file.
    ///
    /// # Errors
    ///
    /// Those of what makes the file.
    fn add(&self, node: &mut Self::Open, records: &[u8]) -> Result<(), E>;

    /// Ends a node.
    ///
    /// # Errors
    ///
    /// Those of what makes the file.
    fn end(&self, node: Self::Open) -> Result<Self::Ready, E>;

    /// Writes a node. This is called for one node after the other, in an order
    /// that the points and the tree fix.
    ///
    /// # Errors
    ///
    /// Those of what makes the file.
    fn write(&mut self, node: Self::Ready) -> Result<(), E>;
}

/// The order of the nodes in a file (D373): the subtrees of depth 3 by their keys,
/// then the nodes above them by theirs, and the nodes of each subtree again so, by
/// the subtrees three depths below. In a tree that ends before, its deepest nodes
/// are those subtrees.
fn place(deepest: u32, a: Key, b: Key) -> Ordering {
    let mut depth = 0;
    while depth < deepest {
        depth = deepest.min(depth + DEPTHS);
        let order = match (a.above(depth), b.above(depth)) {
            (Some(a), Some(b)) => a.cmp(&b),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => return a.cmp(&b),
        };
        if order.is_ne() {
            return order;
        }
    }
    a.cmp(&b)
}

/// The points of a file as they come, before their number and their bounds are
/// known, which fix the octree (IO-68).
///
/// They wait in the store. When they are more than it is to keep, and a tree was
/// guessed, the first pass over them begins at once with that tree, so that they
/// are kept once and not twice. A guess that turns out wrong costs that time and
/// no more: the file is the same.
///
/// The points that wait then go through the pass little by little, some with each
/// call, so that none takes long: nothing asks there whether the work is to stop.
#[derive(Debug)]
pub struct Input<S: Store> {
    store: S,
    /// The bytes that may wait before the pass begins.
    most: u64,
    /// The tree that the points will have if nothing changes them.
    guess: Option<Tree>,
    waiting: S::List,
    begun: Option<Begun<S::List>>,
}

/// A pass over the points of an octant, and the points that go below it.
#[derive(Debug)]
struct Begun<L> {
    pass: Pass,
    base: Key,
    /// The octants that they go to, by their numbers.
    below: Vec<Option<(Key, L)>>,
}

impl<L: Default> Begun<L> {
    fn new(tree: &Tree, base: Key) -> Self {
        let pass = Pass::new(tree, base, DEPTHS);
        Self {
            below: (0..pass.below()).map(|_| None).collect(),
            pass,
            base,
        }
    }

    fn add<S: Store<List = L>>(&mut self, records: &[u8], store: &S) -> Result<(), S::Error> {
        let below = &mut self.below;
        self.pass.add(records, |number, key, record| {
            let (_, list) = below[number].get_or_insert_with(|| (key, L::default()));
            store.put(list, record)
        })
    }

    /// Takes all points of a list.
    fn drain<S: Store<List = L>>(
        &mut self,
        mut list: L,
        store: &S,
        check: &Check<'_, S::Error>,
    ) -> Result<(), S::Error> {
        let mut records = Vec::new();
        loop {
            check()?;
            store.take(&mut list, &mut records)?;
            if records.is_empty() {
                return Ok(());
            }
            self.add(&records, store)?;
        }
    }
}

/// What sampling `bytes` bytes of records takes, with them.
fn cost(bytes: u64, record: usize) -> u64 {
    bytes.saturating_add(Tree::sampling_memory(bytes / record as u64))
}

impl<S: Store> Input<S> {
    /// No point yet, of records of `record` bytes. The first pass begins when more
    /// than `most` bytes of them wait.
    pub fn new(store: S, record: usize, most: u64, guess: Option<Tree>) -> Self {
        Self {
            store,
            most,
            guess: guess.filter(|tree| tree.record == record && tree.deepest > 0),
            waiting: S::List::default(),
            begun: None,
        }
    }

    /// The store.
    pub fn store(&self) -> &S {
        &self.store
    }

    /// The memory of the first pass, 0 before it begins.
    pub fn held(&self) -> u64 {
        self.begun.as_ref().map_or(0, |begun| begun.pass.held())
    }

    /// Takes the next points.
    ///
    /// # Errors
    ///
    /// Those of the store. The input is of no use after one.
    pub fn add(&mut self, records: &[u8]) -> Result<(), S::Error> {
        match &mut self.begun {
            Some(begun) => begun.add(records, &self.store)?,
            None => self.store.put(&mut self.waiting, records)?,
        }
        self.go_on(records.len() as u64)
    }

    /// Takes the points of a list of the store.
    ///
    /// # Errors
    ///
    /// Those of the store, as for [`add`](Self::add).
    pub fn append(&mut self, list: S::List) -> Result<(), S::Error> {
        self.store.append(&mut self.waiting, list)?;
        self.go_on(0)
    }

    /// Begins the first pass, when it is time, and gives it some of the points that
    /// wait: twice as many bytes as came, and no fewer than 8 MiB.
    ///
    /// # Errors
    ///
    /// Those of the store, as for [`add`](Self::add).
    pub fn go_on(&mut self, came: u64) -> Result<(), S::Error> {
        if self.store.bytes(&self.waiting) > self.most
            && let Some(tree) = self.guess.take()
        {
            self.begun = Some(Begun::new(&tree, Key::ROOT));
        }
        let Some(begun) = &mut self.begun else {
            return Ok(());
        };
        let mut left = came.saturating_mul(2).max(STEP);
        let mut records = Vec::new();
        while left > 0 && self.store.bytes(&self.waiting) > 0 {
            self.store.take(&mut self.waiting, &mut records)?;
            begun.add(&records, &self.store)?;
            left = left.saturating_sub(records.len() as u64);
        }
        Ok(())
    }

    /// Samples the points, all of which lie in the cube of `tree`, and writes the
    /// nodes in the order of D373. The octants are sampled in parallel, on `pool` or,
    /// without one, that of the caller, whose thread calls the store and writes. The
    /// nodes and their order do not depend on `memory`.
    ///
    /// Gives back the bytes by which `memory` was too little, 0 when it was enough.
    ///
    /// # Errors
    ///
    /// Those of the store, of the nodes, and of `check`, which is called now and then
    /// and ends the work with its error.
    pub fn finish<N: Nodes<S::Error>>(
        self,
        tree: &Tree,
        memory: Sampling,
        pool: Option<&rayon::ThreadPool>,
        nodes: &mut N,
        check: &Check<'_, S::Error>,
    ) -> Result<u64, S::Error> {
        let store = &self.store;
        let mut writer = Writer {
            tree,
            memory,
            passes: 0,
            over: 0,
            pool,
            store,
            nodes,
            check,
        };
        let mut none = BTreeMap::new();
        let mut points = self.waiting;
        if let Some(mut begun) = self.begun {
            if begun.pass.tree() == tree {
                begun.drain(points, store, check)?;
                writer.below(begun, &mut none)?;
                return Ok(writer.over);
            }
            for records in begun.pass.end().into_values() {
                check()?;
                store.put(&mut points, &records)?;
            }
            for (_, list) in begun.below.into_iter().flatten() {
                store.append(&mut points, list)?;
            }
        }
        if store.bytes(&points) == 0 {
            return Ok(0);
        }
        if writer.fits(&points) {
            writer.subtrees(vec![(Key::ROOT, points)], &mut none)?;
        } else {
            writer.cut(Key::ROOT, points, &mut none)?;
        }
        Ok(writer.over)
    }
}

/// The memory of [`Input::finish`], in bytes.
///
/// As many subtrees are sampled together as it holds, with what that takes. One that
/// it does not hold alone is cut into the subtrees three depths below in a [`Pass`],
/// which takes some of it until they are written. An octant of the deepest that it
/// does not hold is sorted through the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sampling {
    /// For the passes, the first with them, and for what is sampled.
    pub all: u64,
    /// What is sampled gets this however much the passes take.
    pub least: u64,
}

/// Octants that wait for those below, with their records.
type Upper = BTreeMap<Key, Vec<u8>>;

struct Writer<'a, S: Store, N> {
    tree: &'a Tree,
    memory: Sampling,
    /// What the passes hold whose octants are not written yet.
    passes: u64,
    /// The most by which `memory` was too little.
    over: u64,
    pool: Option<&'a rayon::ThreadPool>,
    store: &'a S,
    nodes: &'a mut N,
    check: &'a Check<'a, S::Error>,
}

/// Does work on a pool, or on that of the caller.
fn compute<T: Send>(pool: Option<&rayon::ThreadPool>, work: impl FnOnce() -> T + Send) -> T {
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

impl<S: Store, N: Nodes<S::Error>> Writer<'_, S, N> {
    /// What there is for the subtrees that are sampled together.
    fn left(&self) -> u64 {
        let left = self.memory.all.saturating_sub(self.passes);
        left.max(self.memory.least)
    }

    /// Notes what the passes and these bytes with them are over the memory.
    fn takes(&mut self, bytes: u64) {
        let all = self.passes.saturating_add(bytes);
        self.over = self.over.max(all.saturating_sub(self.memory.all));
    }

    fn cost(&self, list: &S::List) -> u64 {
        cost(self.store.bytes(list), self.tree.record)
    }

    /// Whether a subtree is sampled in memory. One of so few points that they may
    /// go into its parent always is.
    fn fits(&self, list: &S::List) -> bool {
        self.store.bytes(list) < (LEAST * self.tree.record) as u64 || self.cost(list) <= self.left()
    }

    /// Writes the subtree of `base`, whose points these are, in passes. The points
    /// of `base` go to its parent in `above` when they are few.
    fn cut(&mut self, base: Key, points: S::List, above: &mut Upper) -> Result<(), S::Error> {
        if base.depth >= self.tree.deepest {
            return self.merge(base, points);
        }
        let mut begun = Begun::new(self.tree, base);
        begun.drain(points, self.store, self.check)?;
        self.below(begun, above)
    }

    /// Writes a subtree whose upper octants are sampled.
    fn below(&mut self, begun: Begun<S::List>, above: &mut Upper) -> Result<(), S::Error> {
        let Begun { pass, base, below } = begun;
        let held = pass.held();
        self.passes += held;
        self.takes(0);
        let to = self.tree.deepest.min(base.depth + DEPTHS);
        let mut below: Vec<(Key, S::List)> = below.into_iter().flatten().collect();
        below.sort_unstable_by_key(|(key, _)| *key);
        let mut upper = pass.end();
        let mut together = Vec::new();
        let mut cost = 0;
        for (key, list) in below {
            let fits = self.fits(&list);
            let own = self.cost(&list);
            if !fits || cost + own > self.left() {
                self.subtrees(std::mem::take(&mut together), &mut upper)?;
                cost = 0;
            }
            if fits {
                cost += own;
                together.push((key, list));
            } else {
                self.cut(key, list, &mut upper)?;
            }
        }
        self.subtrees(together, &mut upper)?;
        self.passes -= held;
        let mut ready = Upper::new();
        for depth in (base.depth..to).rev() {
            for (key, records) in upper.split_off(&Key { depth, ..Key::ROOT }) {
                let parent = if key == base { &mut *above } else { &mut upper };
                if let Some(records) = self.give_up(key, records, parent) {
                    ready.insert(key, records);
                }
            }
        }
        let ready: Vec<_> = ready.into_iter().collect();
        let check = self.check;
        self.encode(&ready, |tree, (key, records)| {
            Ok((*key, tree.sorted(records, check)?))
        })
    }

    /// Puts the points of an octant into its parent, when they are few and it has
    /// room, and gives them back when not.
    fn give_up(&self, key: Key, mut own: Vec<u8>, above: &mut Upper) -> Option<Vec<u8>> {
        let record = self.tree.record;
        match key.parent().and_then(|parent| above.get_mut(&parent)) {
            Some(parent) if self.tree.merges(own.len() / record, parent.len() / record) => {
                parent.append(&mut own);
                None
            }
            _ => Some(own),
        }
    }

    /// Writes whole subtrees, in the order of their keys, from memory.
    fn subtrees(&mut self, lists: Vec<(Key, S::List)>, above: &mut Upper) -> Result<(), S::Error> {
        self.takes(lists.iter().map(|(_, list)| self.cost(list)).sum());
        let (tree, store) = (self.tree, self.store);
        let mut loaded = Vec::new();
        for (key, mut list) in lists {
            let mut records = Vec::with_capacity(store.bytes(&list) as usize);
            let mut next = Vec::new();
            loop {
                (self.check)()?;
                store.take(&mut list, &mut next)?;
                if next.is_empty() {
                    break;
                }
                records.extend_from_slice(&next);
            }
            loaded.push((key, records));
        }
        let check = self.check;
        let mut sampled: Vec<(Vec<u8>, Vec<Node>)> = compute(self.pool, || {
            let loaded = loaded.into_par_iter();
            let sampled = loaded.map(|(key, records)| {
                let mut nodes = tree.sample(key, &records, check)?;
                nodes[1..].par_sort_unstable_by(|a, b| place(tree.deepest, a.key, b.key));
                Ok((records, nodes))
            });
            sampled.collect::<Result<_, _>>()
        })?;
        for (records, nodes) in &mut sampled {
            let base = &nodes[0];
            if base.points.len() < LEAST {
                let own = tree.gather(records, &base.points, check)?;
                if self.give_up(base.key, own, above).is_none() {
                    nodes.remove(0);
                }
            }
            nodes.sort_unstable_by(|a, b| place(tree.deepest, a.key, b.key));
        }
        let nodes: Vec<(&[u8], &Node)> = sampled
            .iter()
            .flat_map(|(records, nodes)| nodes.iter().map(|node| (&records[..], node)))
            .collect();
        self.encode(&nodes, |tree, (records, node)| {
            let mut points = node.points.clone();
            tree.sort(records, &mut points, check)?;
            Ok((node.key, tree.gather(records, &points, check)?))
        })
    }

    /// Writes nodes in this order; `records` gives the records of one, in theirs.
    fn encode<T: Sync>(
        &mut self,
        nodes: &[T],
        records: impl Fn(&Tree, &T) -> Result<(Key, Vec<u8>), S::Error> + Sync,
    ) -> Result<(), S::Error> {
        // What is encoded waits for those before it.
        let threads = compute(self.pool, rayon::current_num_threads);
        for some in nodes.chunks(WINDOW * threads) {
            let (tree, file, check) = (self.tree, &*self.nodes, self.check);
            let ready = compute(self.pool, || {
                let ready = some.par_iter().with_max_len(1).map(|node| {
                    check()?;
                    let (key, records) = records(tree, node)?;
                    let mut open = file.open(key)?;
                    for some in records.chunks(OUT / tree.record * tree.record) {
                        check()?;
                        file.add(&mut open, some)?;
                    }
                    file.end(open)
                });
                ready.collect::<Result<Vec<_>, _>>()
            });
            for node in ready? {
                self.nodes.write(node)?;
            }
        }
        Ok(())
    }

    /// Writes an octant of more points than memory holds: sorted parts of it, then
    /// all from those.
    fn merge(&mut self, key: Key, mut points: S::List) -> Result<(), S::Error> {
        let (tree, store) = (self.tree, self.store);
        let mut parts: Vec<Part<S::List>> = Vec::new();
        let mut records = Vec::new();
        let mut next = Vec::new();
        loop {
            (self.check)()?;
            store.take(&mut points, &mut next)?;
            records.extend_from_slice(&next);
            // The records, the same in order, and their numbers.
            let full = records.len() as u64 >= (self.left() / 3).min(PART);
            if !records.is_empty() && (full || next.is_empty()) {
                let mut part = Part::default();
                store.put(&mut part.list, &tree.sorted(&records, self.check)?)?;
                parts.push(part);
                self.takes(3 * records.len() as u64);
                records.clear();
            }
            if next.is_empty() {
                break;
            }
        }
        drop((records, next));
        let mut heads = BinaryHeap::new();
        for (i, part) in parts.iter_mut().enumerate() {
            let mut record = Vec::new();
            if part.next(store, tree.record, &mut record)? {
                heads.push(Reverse(Head { record, part: i }));
            }
        }
        let mut node = self.nodes.open(key)?;
        let mut out = Vec::new();
        while let Some(Reverse(mut head)) = heads.pop() {
            out.extend_from_slice(&head.record);
            if out.len() >= OUT {
                (self.check)()?;
                self.nodes.add(&mut node, &out)?;
                out.clear();
            }
            if parts[head.part].next(store, tree.record, &mut head.record)? {
                heads.push(Reverse(head));
            }
        }
        self.nodes.add(&mut node, &out)?;
        let node = self.nodes.end(node)?;
        self.nodes.write(node)
    }
}

/// The nodes that are encoded together, for each thread.
pub(super) const WINDOW: usize = 4;
/// The bytes of points that wait which the first pass takes at once, at least.
const STEP: u64 = if cfg!(test) { 1 << 10 } else { 8 << 20 };
/// The most bytes that [`Writer::merge`] sorts at once, which nothing can stop.
const PART: u64 = 32 << 20;
/// The bytes that a node is given at once, which are compressed before the next.
pub(super) const OUT: usize = if cfg!(test) { 1 << 12 } else { 1 << 20 };

/// A sorted part of an octant.
#[derive(Default)]
struct Part<L> {
    list: L,
    records: Vec<u8>,
    at: usize,
}

impl<L> Part<L> {
    /// Its next record; `false` at its end.
    fn next<S: Store<List = L>>(
        &mut self,
        store: &S,
        len: usize,
        record: &mut Vec<u8>,
    ) -> Result<bool, S::Error> {
        if self.at == self.records.len() {
            store.take(&mut self.list, &mut self.records)?;
            self.at = 0;
        }
        record.clear();
        record.extend(self.records[self.at..].iter().take(len));
        self.at += record.len();
        Ok(!record.is_empty())
    }
}

/// The first record left of a part, ordered as the file is.
struct Head {
    record: Vec<u8>,
    part: usize,
}

impl Ord for Head {
    fn cmp(&self, other: &Self) -> Ordering {
        order(&self.record, &other.record)
    }
}

impl PartialOrd for Head {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Head {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Head {}
