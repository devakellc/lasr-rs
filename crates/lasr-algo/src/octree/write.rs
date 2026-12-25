//! The nodes of more points than memory holds, one after the other.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{self, AtomicBool};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};

use rayon::prelude::*;

use super::pass::lock;
use super::{Check, Key, LEAST, Node, Pass, Tree, order};

/// The depths that one pass samples: 0 to 2 of the root (IO-66).
const DEPTHS: u32 = 3;

/// Keeps records until they are needed, in lists. A list gives its records back
/// once.
///
/// Threads of a pool put records, and must not wait there: a store that writes to
/// a disk does so elsewhere, or in [`settle`](Self::settle) and
/// [`take`](Self::take), which a thread of no pool calls.
pub trait Store: Sync {
    /// A list, empty at first.
    type List: Default + Send + Sync;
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

    /// Waits until the store has no more to do than it may put off.
    ///
    /// # Errors
    ///
    /// Those of the store, also of records that were put before.
    fn settle(&self) -> Result<(), Self::Error>;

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

/// Makes the nodes of a file. Threads of a pool make them, but for what writes them.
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

    /// The most bytes that a node took until it was ready.
    fn held(&self, node: &Self::Ready) -> u64;

    /// Writes a node. This is called for one node after the other, in an order
    /// that the points and the tree fix.
    ///
    /// # Errors
    ///
    /// Those of what makes the file.
    fn write(&self, node: Self::Ready) -> Result<(), E>;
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
/// known, which fix the octree (IO-68). Any number of threads give them at once.
///
/// They wait in the store. When they are more than it is to keep, and a tree was
/// guessed, the first pass over those that come from then on begins with that tree,
/// so that they are kept once and not twice; those that wait go through it at the
/// end. A guess that turns out wrong costs that time and no more: the file is the
/// same.
#[derive(Debug)]
pub struct Input<S: Store> {
    store: S,
    /// The bytes that may wait before the pass begins.
    most: u64,
    /// The tree that the points will have if nothing changes them.
    guess: Option<Tree>,
    waiting: Mutex<S::List>,
    begun: OnceLock<Begun<S::List>>,
}

/// A pass over the points of an octant, and the points that go below it.
#[derive(Debug)]
struct Begun<L> {
    pass: Pass,
    base: Key,
    /// The octants that they go to, by their numbers.
    below: Vec<Mutex<Option<(Key, L)>>>,
}

impl<L: Default + Send + Sync> Begun<L> {
    fn new(tree: &Tree, base: Key) -> Self {
        let pass = Pass::new(tree, base, DEPTHS);
        Self {
            below: (0..pass.below()).map(|_| Mutex::new(None)).collect(),
            pass,
            base,
        }
    }

    fn add<S: Store<List = L>>(&self, records: &mut [u8], store: &S) -> Result<(), S::Error> {
        self.pass.add(records, |number, key, records| {
            let mut below = lock(&self.below[number]);
            let (_, list) = below.get_or_insert_with(|| (key, L::default()));
            store.put(list, records)
        })
    }

    /// Takes all points of a list, some for each thread of `pool` at once.
    fn drain<S: Store<List = L>>(
        &self,
        mut list: L,
        store: &S,
        pool: Option<&rayon::ThreadPool>,
        check: &Check<'_, S::Error>,
    ) -> Result<(), S::Error> {
        let mut blocks = Blocks::new(pool);
        while store.bytes(&list) > 0 {
            let taken = blocks.take(&mut list, store, check)?;
            compute(pool, || {
                let taken = taken.par_iter_mut();
                taken.try_for_each(|records| self.add(records, store))
            })?;
            store.settle()?;
        }
        Ok(())
    }

    /// The octants that keep a point, and those that points went on to in the order
    /// of their keys.
    fn end(self) -> (Upper, Vec<(Key, L)>) {
        let below = self.below.into_iter();
        let below =
            below.filter_map(|list| list.into_inner().unwrap_or_else(PoisonError::into_inner));
        let mut below: Vec<_> = below.collect();
        below.sort_unstable_by_key(|(key, _)| *key);
        (self.pass.end(), below)
    }
}

/// The blocks that come out of a store at once, some for each thread of a pool.
struct Blocks(Vec<Vec<u8>>);

impl Blocks {
    fn new(pool: Option<&rayon::ThreadPool>) -> Self {
        let threads = compute(pool, rayon::current_num_threads);
        Self(vec![Vec::new(); WINDOW * threads])
    }

    /// Takes the next out of a list, none when it is empty.
    fn take<S: Store>(
        &mut self,
        list: &mut S::List,
        store: &S,
        check: &Check<'_, S::Error>,
    ) -> Result<&mut [Vec<u8>], S::Error> {
        let mut taken = 0;
        while taken < self.0.len() && store.bytes(list) > 0 {
            check()?;
            store.take(list, &mut self.0[taken])?;
            taken += 1;
        }
        Ok(&mut self.0[..taken])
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
            waiting: Mutex::default(),
            begun: OnceLock::new(),
        }
    }

    /// The store.
    pub fn store(&self) -> &S {
        &self.store
    }

    /// The memory of the first pass, 0 before it begins.
    pub fn held(&self) -> u64 {
        self.begun.get().map_or(0, |begun| begun.pass.held())
    }

    /// Takes points, whose records are of no use afterwards.
    ///
    /// # Errors
    ///
    /// Those of the store. The input is of no use after one.
    pub fn add(&self, records: &mut [u8]) -> Result<(), S::Error> {
        if let Some(begun) = self.begun.get() {
            return begun.add(records, &self.store);
        }
        let mut list = S::List::default();
        self.store.put(&mut list, records)?;
        self.append(list)
    }

    /// Takes the points of a list of the store, which wait for the end.
    ///
    /// # Errors
    ///
    /// Those of the store, as for [`add`](Self::add).
    pub fn append(&self, list: S::List) -> Result<(), S::Error> {
        let mut waiting = lock(&self.waiting);
        self.store.append(&mut waiting, list)?;
        if self.store.bytes(&waiting) > self.most
            && let Some(tree) = &self.guess
        {
            self.begun.get_or_init(|| Begun::new(tree, Key::ROOT));
        }
        Ok(())
    }

    /// Samples the points, all of which lie in the cube of `tree`, and writes the
    /// nodes in the order of D373. The octants are sampled in parallel, on `pool` or,
    /// without one, that of all. The caller, best a thread of no pool, waits, reads
    /// from the store and writes. The nodes and their order do not depend on
    /// `memory`.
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
        nodes: &N,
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
        let waiting = self.waiting.into_inner();
        let mut points = waiting.unwrap_or_else(PoisonError::into_inner);
        if let Some(begun) = self.begun.into_inner() {
            if begun.pass.tree() == tree {
                begun.drain(points, store, pool, check)?;
                writer.below(begun, &mut none)?;
                return Ok(writer.over);
            }
            let (kept, below) = begun.end();
            for records in kept.into_values() {
                check()?;
                store.put(&mut points, &records)?;
                store.settle()?;
            }
            for (_, list) in below {
                store.append(&mut points, list)?;
            }
        }
        if store.bytes(&points) == 0 {
            return Ok(0);
        }
        // One octant after the other is sampled on one thread from its top, and a pass
        // on all.
        let few = tree.deepest == 0 || store.bytes(&points) <= WHOLE;
        if few && writer.fits(Key::ROOT, &points) {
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

/// A node, and records of which some are its own, those of these numbers, or all.
type Unsorted<'a> = (Key, &'a [u8], Option<&'a [u32]>);

struct Writer<'a, S: Store, N> {
    tree: &'a Tree,
    memory: Sampling,
    /// What the passes hold whose octants are not written yet.
    passes: u64,
    /// The most by which `memory` was too little.
    over: u64,
    pool: Option<&'a rayon::ThreadPool>,
    store: &'a S,
    nodes: &'a N,
    check: &'a Check<'a, S::Error>,
}

/// Does work on a pool, or on that of all.
fn compute<T: Send>(pool: Option<&rayon::ThreadPool>, work: impl FnOnce() -> T + Send) -> T {
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

/// Does work on the thread of the caller, which gives jobs to a pool, or that of
/// all, and waits for them.
fn in_scope<'s, T>(
    pool: Option<&rayon::ThreadPool>,
    work: impl FnOnce(&rayon::Scope<'s>) -> T,
) -> T {
    match pool {
        Some(pool) => pool.in_place_scope(work),
        None => rayon::in_place_scope(work),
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

    /// What sampling and encoding a subtree takes, but for what the caller counts for
    /// encoding nodes of [`Options::max_points`](super::Options::max_points).
    fn cost(&self, base: Key, list: &S::List) -> u64 {
        let bytes = self.store.bytes(list);
        cost(bytes, self.tree.record).saturating_add(self.beyond(base, bytes))
    }

    /// The bytes of records that must come into nodes of more points than one is to
    /// have, since the tree goes no deeper. Encoding them takes no more than that. A
    /// cloud is mostly flat, so that four of eight octants have its points.
    fn beyond(&self, base: Key, bytes: u64) -> u64 {
        let nodes = 4_u64.pow(self.tree.deepest - base.depth);
        let full = (self.tree.most as u64).saturating_mul(nodes);
        bytes.saturating_sub(full.saturating_mul(self.tree.record as u64))
    }

    /// Whether a subtree is sampled in memory. One of so few points that they may
    /// go into its parent always is.
    fn fits(&self, base: Key, list: &S::List) -> bool {
        self.store.bytes(list) < (LEAST * self.tree.record) as u64
            || self.cost(base, list) <= self.left()
    }

    /// Writes the subtree of `base`, whose points these are, in passes. The points
    /// of `base` go to its parent in `above` when they are few.
    fn cut(&mut self, base: Key, points: S::List, above: &mut Upper) -> Result<(), S::Error> {
        if base.depth >= self.tree.deepest {
            return self.merge(base, points);
        }
        let begun = Begun::new(self.tree, base);
        begun.drain(points, self.store, self.pool, self.check)?;
        self.below(begun, above)
    }

    /// Writes a subtree whose upper octants are sampled.
    fn below(&mut self, begun: Begun<S::List>, above: &mut Upper) -> Result<(), S::Error> {
        let (base, held) = (begun.base, begun.pass.held());
        self.passes += held;
        self.takes(0);
        let to = self.tree.deepest.min(base.depth + DEPTHS);
        let (mut upper, below) = begun.end();
        let mut together = Vec::new();
        let mut cost = 0;
        for (key, list) in below {
            let fits = self.fits(key, &list);
            let own = self.cost(key, &list);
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
        let ready = ready
            .iter()
            .map(|(key, records)| (*key, &records[..], None));
        let ready: Vec<Unsorted<'_>> = ready.collect();
        self.encode(&ready)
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

    /// The records of a list, one after the other. This thread takes them out of the
    /// store, and the pool puts them together.
    fn load(&self, mut list: S::List) -> Result<Vec<u8>, S::Error> {
        let mut records = vec![0; self.store.bytes(&list) as usize];
        let mut blocks = Blocks::new(self.pool);
        let mut rest = &mut records[..];
        while !rest.is_empty() {
            let taken = blocks.take(&mut list, self.store, self.check)?;
            let to = taken.iter().map(|block| {
                let (to, later) = std::mem::take(&mut rest).split_at_mut(block.len());
                rest = later;
                to
            });
            let to: Vec<&mut [u8]> = to.collect();
            compute(self.pool, || {
                let copies = to.into_par_iter().zip(taken);
                copies.for_each(|(to, block)| to.copy_from_slice(block));
            });
        }
        Ok(records)
    }

    /// Writes whole subtrees, in the order of their keys, from memory.
    fn subtrees(&mut self, lists: Vec<(Key, S::List)>, above: &mut Upper) -> Result<(), S::Error> {
        self.takes(lists.iter().map(|(key, list)| self.cost(*key, list)).sum());
        let tree = self.tree;
        let mut loaded = Vec::new();
        for (key, list) in lists {
            loaded.push((key, self.load(list)?));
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
        let nodes = sampled.iter().flat_map(|(records, nodes)| {
            let nodes = nodes.iter();
            nodes.map(|node| (node.key, &records[..], Some(&node.points[..])))
        });
        let nodes: Vec<Unsorted<'_>> = nodes.collect();
        self.encode(&nodes)
    }

    /// Writes nodes in this order.
    fn encode(&mut self, nodes: &[Unsorted<'_>]) -> Result<(), S::Error> {
        let (tree, file, check) = (self.tree, self.nodes, self.check);
        let encoded = |&(key, records, points): &Unsorted<'_>| {
            check()?;
            let all = || (0..(records.len() / tree.record) as u32).collect();
            let mut points = points.map_or_else(all, <[u32]>::to_vec);
            tree.sort(records, &mut points, check)?;
            let mut open = file.open(key)?;
            // In pieces, so that a large node is not held twice.
            let mut piece = Vec::new();
            for some in points.chunks((OUT / tree.record).max(1)) {
                check()?;
                piece.clear();
                tree.copy(records, some, &mut piece);
                file.add(&mut open, &piece)?;
            }
            file.end(open)
        };
        // What is encoded waits for those before it, and nothing waits for a node
        // that takes long but the last of so many.
        let most = WINDOW * compute(self.pool, rayon::current_num_threads);
        let over = AtomicBool::new(false);
        let (encoded, over) = (&encoded, &over);
        let (sender, receiver) = mpsc::channel();
        in_scope(self.pool, move |scope| {
            let mut given = nodes.iter().enumerate();
            let mut give = || {
                let Some((at, node)) = given.next() else {
                    return;
                };
                let sender = sender.clone();
                scope.spawn(move |_| {
                    if !over.load(atomic::Ordering::Relaxed) {
                        let node = catch_unwind(AssertUnwindSafe(|| encoded(node)));
                        // Nobody takes it after an error.
                        let _ = sender.send((at, node));
                    }
                });
            };
            (0..most).for_each(|_| give());
            let mut ready = BTreeMap::new();
            for at in 0..nodes.len() {
                let node = loop {
                    if let Some(node) = ready.remove(&at) {
                        break node;
                    }
                    // Every node that was given comes, also when the caller is a
                    // thread of the pool, which then works on them too.
                    ready.extend(match rayon::yield_now() {
                        None => receiver.recv().ok(),
                        Some(_) => receiver.try_recv().ok(),
                    });
                };
                let written = match node {
                    Ok(node) => node.and_then(|node| file.write(node)),
                    Err(panic) => {
                        over.store(true, atomic::Ordering::Relaxed);
                        resume_unwind(panic)
                    }
                };
                if written.is_err() {
                    over.store(true, atomic::Ordering::Relaxed);
                    return written;
                }
                give();
            }
            Ok(())
        })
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
            // Another block may be as long as this one.
            let full = (records.len() + next.len()) as u64 > (self.left() / 3).min(PART);
            if !records.is_empty() && (full || next.is_empty()) {
                let mut part = Part::default();
                store.put(&mut part.list, &tree.sorted(&records, self.check)?)?;
                store.settle()?;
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
        self.takes(self.nodes.held(&node));
        self.nodes.write(node)
    }
}

/// The nodes that are encoded together, or the blocks of points that go through a
/// pass, for each thread.
pub(super) const WINDOW: usize = 4;
/// The most bytes of all points that are sampled without a pass, but in a tree of one
/// octant.
const WHOLE: u64 = if cfg!(test) { 1 << 16 } else { 32 << 20 };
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
