//! A k-d tree: the nearest points of a position, and those within a radius.
//!
//! The points are cut in halves by their number along the axis on which they
//! spread most, until at most [`LEAF`] are left, so that the tree is as deep for
//! points on one spot or on a line as for any others. The nodes lie in the order
//! of a walk that goes to the left first, and the points of a node next to one
//! another: a node needs no pointers, and its place says which points it has.

use std::mem::size_of;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use super::{At, Item, Neighbour, Points, Space};

/// The most points of a leaf.
const LEAF: usize = 16;

/// The least points for which a loop, or the two halves of a node, are given to
/// several threads.
const PARALLEL: usize = if cfg!(test) { 64 } else { 1 << 14 };

/// The most results of `for_each_point` that are held before they are in their
/// places.
const AT_ONCE: usize = if cfg!(test) { 1 << 8 } else { 1 << 20 };

/// Along which axes the points of a node are cut in turn: those of which the
/// widest is at most so many times as wide.
#[derive(Clone, Copy, Debug)]
pub(super) struct InTurn(f64);

impl InTurn {
    /// The widest alone, and all when they are as wide, such as those of points on
    /// one spot. It is the best for points that are nowhere crowded.
    const WIDEST: Self = Self(1.0);
    /// For shapes that pass close by many points on a slanted line: the axes on
    /// which it was not cut would not tell it from what is beside it.
    pub(super) const SLANTED: Self = Self(8.0);
}

/// The most neighbours that are kept in order while they are searched for.
const SORTED: usize = 48;

/// Where a node cuts its points in two, those with the lower numbers along an
/// axis on the left.
#[derive(Clone, Copy, Debug, Default)]
struct Node {
    axis: u32,
    /// The highest coordinate on the left.
    left: i32,
    /// The lowest on the right.
    right: i32,
    /// The lowest number of a point: with it the nearest are found in little
    /// time when very many points are at the same distance.
    first: u32,
}

/// The box and the lowest number of some points.
#[derive(Clone, Copy, Debug)]
struct Extent<const D: usize> {
    min: [i32; D],
    max: [i32; D],
    first: u32,
}

impl<const D: usize> Extent<D> {
    const NONE: Self = Self {
        min: [i32::MAX; D],
        max: [i32::MIN; D],
        first: u32::MAX,
    };

    fn and(mut self, other: Self) -> Self {
        for axis in 0..D {
            self.min[axis] = self.min[axis].min(other.min[axis]);
            self.max[axis] = self.max[axis].max(other.max[axis]);
        }
        self.first = self.first.min(other.first);
        self
    }

    fn of(items: &[Item<D>]) -> Self {
        let of_some = |items: &[Item<D>]| {
            items.iter().fold(Self::NONE, |extent, item| {
                extent.and(Self {
                    min: item.at,
                    max: item.at,
                    first: item.id,
                })
            })
        };
        if items.len() < PARALLEL {
            of_some(items)
        } else {
            let parts = items.par_chunks(PARALLEL).map(of_some);
            parts.reduce(|| Self::NONE, Self::and)
        }
    }
}

/// A k-d tree over points in the plane (`D` = 2) or in space (`D` = 3).
#[derive(Clone, Debug)]
pub struct KdTree<const D: usize> {
    space: Space<D>,
    items: Vec<Item<D>>,
    nodes: Vec<Node>,
    extent: Extent<D>,
}

/// How many nodes are above each leaf of the tree of `len` points, the same for
/// all.
const fn depth(len: usize) -> u32 {
    let mut depth = 0;
    while len.div_ceil(1 << depth) > LEAF {
        depth += 1;
    }
    depth
}

impl<const D: usize> KdTree<D> {
    /// Builds the tree of some points. It takes the memory that
    /// [`bytes`](Self::bytes) says, and none beside it.
    pub fn new(points: &Points<'_, D>) -> Self {
        Self::of_items(points.space, points.items(), InTurn::WIDEST)
    }

    /// As [`new`](Self::new), but `None` when `stop` said so. It is asked before each cut
    /// of many points, of which the first, through all of them, takes longest: some
    /// hundred milliseconds for tens of millions.
    pub fn new_unless(points: &Points<'_, D>, stop: &(dyn Fn() -> bool + Sync)) -> Option<Self> {
        let is_stopped = AtomicBool::new(false);
        let ask = || {
            let is_now = is_stopped.load(Ordering::Relaxed) || stop();
            if is_now {
                is_stopped.store(true, Ordering::Relaxed);
            }
            is_now
        };
        if ask() {
            return None;
        }
        let tree = Self::built(points.space, points.items(), InTurn::WIDEST, &ask);
        // Of one that was stopped the nodes are wrong.
        (!is_stopped.load(Ordering::Relaxed)).then_some(tree)
    }

    pub(super) fn of_items(space: Space<D>, items: Vec<Item<D>>, turn: InTurn) -> Self {
        Self::built(space, items, turn, &|| false)
    }

    fn built(
        space: Space<D>,
        mut items: Vec<Item<D>>,
        turn: InTurn,
        stop: &(impl Fn() -> bool + Sync),
    ) -> Self {
        let mut nodes = vec![Node::default(); (1 << depth(items.len())) - 1];
        let extent = build(&space.weights, turn, &mut items, &mut nodes, stop);
        Self {
            space,
            items,
            nodes,
            extent,
        }
    }

    /// The memory of the tree of `points` points, in bytes: from 13 to 14 for each
    /// in the plane, and from 17 to 18 in space.
    pub const fn bytes(points: usize) -> u64 {
        let nodes = (1u64 << depth(points)) - 1;
        points as u64 * size_of::<Item<D>>() as u64 + nodes * size_of::<Node>() as u64
    }

    /// The number of points.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there is no point.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The position of some coordinates. For that of a point of the cloud take
    /// [`at_stored`](Self::at_stored): by its coordinates, which are rounded, a
    /// point can lie some 10⁻⁹ m beside itself, outside a very small radius.
    pub fn at(&self, position: [f64; D]) -> At<D> {
        self.space.at(position)
    }

    /// The position of a point of the cloud from its stored coordinates, which
    /// is exact.
    pub fn at_stored(&self, stored: [i32; D]) -> At<D> {
        At(stored.map(f64::from))
    }

    /// The nearest point, none when there is no point or the position is not
    /// one. Of several at the same distance it is the one with the lowest number.
    pub fn nearest(&self, from: &At<D>) -> Option<Neighbour> {
        let mut nearest = One {
            squared: f64::INFINITY,
            point: u32::MAX,
        };
        self.search(from, &mut nearest);
        (nearest.point != u32::MAX).then(|| self.neighbour(nearest.squared, nearest.point))
    }

    /// The `k` nearest points into `found`, the nearest first and those at the
    /// same distance in the order of their numbers: all points when there are no
    /// more than `k`, and none when the position is not a number.
    ///
    /// A point of the index at that position is among them, so that the `k`
    /// other neighbours of a point of the cloud are found with `k + 1`.
    pub fn k_nearest(&self, from: &At<D>, k: usize, found: &mut Vec<Neighbour>) {
        self.nearest_below(from, k, f64::INFINITY, u32::MAX, found);
    }

    /// The `k` nearest of the points within `radius`, as
    /// [`k_nearest`](Self::k_nearest) gives them.
    pub fn k_nearest_within(
        &self,
        from: &At<D>,
        k: usize,
        radius: f64,
        found: &mut Vec<Neighbour>,
    ) {
        // Below this square, whatever the number of the point.
        let limit = self.space.squared_radius(radius);
        self.nearest_below(from, k, limit, 0, found);
    }

    fn nearest_below(
        &self,
        from: &At<D>,
        k: usize,
        squared: f64,
        point: u32,
        found: &mut Vec<Neighbour>,
    ) {
        found.clear();
        let k = k.min(self.len());
        if k == 0 {
            return;
        }
        found.reserve_exact(most_found(k, self.len()));
        let mut nearest = Nearest {
            k,
            found,
            squared,
            point,
        };
        self.search(from, &mut nearest);
        nearest.finish();
        for neighbour in found {
            *neighbour = self.neighbour(neighbour.distance, neighbour.point);
        }
    }

    /// All points nearer than `radius` into `found`, in the order of their
    /// numbers. A point at the radius itself is not among them, and one at the
    /// position is. There are none within a radius that is not above 0.
    pub fn within(&self, from: &At<D>, radius: f64, found: &mut Vec<Neighbour>) {
        found.clear();
        let mut all = All {
            limit: self.space.squared_radius(radius),
            found,
        };
        self.search(from, &mut all);
        found.sort_unstable_by_key(|neighbour| neighbour.point);
        for neighbour in found {
            *neighbour = self.neighbour(neighbour.distance, neighbour.point);
        }
    }

    /// How many points [`within`](Self::within) finds, `most` when there are
    /// more: the search ends at that number.
    pub fn count_within(&self, from: &At<D>, radius: f64, most: usize) -> usize {
        let mut count = Count {
            limit: self.space.squared_radius(radius),
            left: most,
        };
        if most > 0 {
            self.search(from, &mut count);
        }
        most - count.left
    }

    /// Calls `f` with the number of each point that [`within`](Self::within) finds, in no
    /// order that says anything, and without memory for them.
    pub(crate) fn each_within(&self, from: &At<D>, radius: f64, mut f: impl FnMut(u32)) {
        let all = self.visit_circle(from, self.space.squared_radius(radius), |point| {
            f(point);
            ControlFlow::<()>::Continue(())
        });
        debug_assert!(all.is_continue());
    }

    /// Calls `find` for each point of the index with its position and its number,
    /// in parallel, and puts what it returns at that number of `out`. The other
    /// values of `out` stay.
    ///
    /// The calls go through the points in the order of the tree, where points
    /// near to one another follow each other: their searches read the same
    /// memory. `find` is given a buffer that it may fill, which is kept from one
    /// call to the next for some thousands of points, as rayon cuts the work; what
    /// a search of the nearest keeps in it, [`bytes_to_search`](Self::bytes_to_search)
    /// says.
    ///
    /// # Panics
    ///
    /// When `out` has no place for a point: it has a value for each point of the
    /// cloud, in the index or not.
    pub fn for_each_point<T, F>(&self, out: &mut [T], find: F)
    where
        T: Copy + Default + Send,
        F: Fn(&At<D>, u32, &mut Vec<Neighbour>) -> T + Sync,
    {
        self.for_each_point_while(out, || true, find);
    }

    /// As [`for_each_point`](Self::for_each_point), as long as `go_on` says so, which is
    /// asked before each point. Whether it did to the end: else some values are missing.
    pub fn for_each_point_while<T, F>(
        &self,
        out: &mut [T],
        go_on: impl Fn() -> bool + Sync,
        find: F,
    ) -> bool
    where
        T: Copy + Default + Send,
        F: Fn(&At<D>, u32, &mut Vec<Neighbour>) -> T + Sync,
    {
        const BLOCK: usize = if cfg!(test) { 1 << 5 } else { 1 << 10 };
        let mut values = vec![T::default(); AT_ONCE.min(self.len())];
        for items in self.items.chunks(AT_ONCE) {
            let values = &mut values[..items.len()];
            let blocks = values.par_chunks_mut(BLOCK).zip(items.par_chunks(BLOCK));
            let ended = blocks.try_for_each_init(Vec::new, |found, (values, items)| {
                for (value, item) in values.iter_mut().zip(items) {
                    if !go_on() {
                        return Err(());
                    }
                    *value = find(&self.at_stored(item.at), item.id, found);
                }
                Ok(())
            });
            if ended.is_err() {
                return false;
            }
            for (value, item) in values.iter().zip(items) {
                out[item.id as usize] = *value;
            }
        }
        true
    }

    /// The memory that [`for_each_point`](Self::for_each_point) takes with a tree
    /// of `points` points and results of `size` bytes, without the buffers of the
    /// threads.
    pub const fn bytes_for_each(points: usize, size: usize) -> u64 {
        let held = if points < AT_ONCE { points } else { AT_ONCE };
        held as u64 * size as u64
    }

    /// The memory of the buffer in which each thread looks for the `k` nearest of
    /// `points` points, in bytes.
    pub const fn bytes_to_search(points: usize, k: usize) -> u64 {
        let k = if k < points { k } else { points };
        most_found(k, points) as u64 * size_of::<Neighbour>() as u64
    }

    fn neighbour(&self, squared: f64, point: u32) -> Neighbour {
        Neighbour {
            point,
            distance: squared.sqrt() * self.space.unit,
        }
    }

    fn search(&self, from: &At<D>, sink: &mut impl Sink) {
        if self.is_empty() || !from.is_somewhere() {
            return;
        }
        // How far the box of all points is, on each axis.
        let away = std::array::from_fn(|axis| {
            let (at, w) = (from.0[axis], self.space.weights[axis]);
            let below = f64::from(self.extent.min[axis]) - at;
            let above = at - f64::from(self.extent.max[axis]);
            below.max(above).max(0.0) * w
        });
        // It ends early when the sink wants no more.
        let _ = self.descend(from, &self.nodes, &self.items, away, sink);
    }

    /// Searches the points of a node, whose nodes, itself first, and points are
    /// given. Along each axis the points are at least `away`.
    fn descend(
        &self,
        from: &At<D>,
        nodes: &[Node],
        items: &[Item<D>],
        away: [f64; D],
        sink: &mut impl Sink,
    ) -> ControlFlow<()> {
        // In the order of `Space::squared`.
        let mut bound = 0.0;
        for d in away {
            bound += d * d;
        }
        let Some((node, below)) = nodes.split_first() else {
            // A leaf has a point, and the first has the lowest number.
            if sink.wants(bound, items[0].id) {
                for item in items {
                    looked_at();
                    let squared = self.space.squared(from, &item.at);
                    if sink.wants(squared, item.id) {
                        sink.take(squared, item.id)?;
                    }
                }
            }
            return ControlFlow::Continue(());
        };
        if !sink.wants(bound, node.first) {
            return ControlFlow::Continue(());
        }
        let (left_nodes, right_nodes) = below.split_at(below.len() / 2);
        let (left_items, right_items) = items.split_at(items.len() / 2);
        let axis = node.axis as usize;
        let (at, w) = (from.0[axis], self.space.weights[axis]);
        let (mut left, mut right) = (away, away);
        left[axis] = away[axis].max((at - f64::from(node.left)) * w);
        right[axis] = away[axis].max((f64::from(node.right) - at) * w);
        // The nearer half first, and the left one when they are as near: of points
        // at the same coordinate it has those with the lower numbers.
        if left[axis] <= right[axis] {
            self.descend(from, left_nodes, left_items, left, sink)?;
            self.descend(from, right_nodes, right_items, right, sink)
        } else {
            self.descend(from, right_nodes, right_items, right, sink)?;
            self.descend(from, left_nodes, left_items, left, sink)
        }
    }

    /// Calls `f` for the points of a closed box of stored coordinates, until it
    /// breaks. A part of the box for which `outside` holds is left out: no point
    /// of it is wanted.
    pub(super) fn visit_box<B>(
        &self,
        min: [i32; D],
        max: [i32; D],
        outside: &impl Fn([i32; D], [i32; D]) -> bool,
        f: &mut impl FnMut(&Item<D>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let min = std::array::from_fn(|axis| min[axis].max(self.extent.min[axis]));
        let max = std::array::from_fn(|axis| max[axis].min(self.extent.max[axis]));
        visit_box(&self.nodes, &self.items, min, max, outside, f)
    }

    /// Calls `f` for the points whose square of the distance is below `limit`,
    /// until it breaks.
    pub(super) fn visit_circle<B>(
        &self,
        from: &At<D>,
        limit: f64,
        f: impl FnMut(u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let mut visit = Visit {
            limit,
            f,
            end: ControlFlow::Continue(()),
        };
        self.search(from, &mut visit);
        visit.end
    }

    /// The memory that is held, in bytes.
    #[cfg(test)]
    pub(super) fn held(&self) -> u64 {
        (self.items.capacity() * size_of::<Item<D>>() + self.nodes.capacity() * size_of::<Node>())
            as u64
    }
}

/// Visits the points of a node that are from `min` to `max`, a box that is no
/// larger than what is known of that of the node.
fn visit_box<const D: usize, B>(
    nodes: &[Node],
    items: &[Item<D>],
    min: [i32; D],
    max: [i32; D],
    outside: &impl Fn([i32; D], [i32; D]) -> bool,
    f: &mut impl FnMut(&Item<D>) -> ControlFlow<B>,
) -> ControlFlow<B> {
    if (0..D).any(|axis| min[axis] > max[axis]) || outside(min, max) {
        return ControlFlow::Continue(());
    }
    let Some((node, below)) = nodes.split_first() else {
        for item in items {
            looked_at();
            if (0..D).all(|axis| (min[axis]..=max[axis]).contains(&item.at[axis])) {
                f(item)?;
            }
        }
        return ControlFlow::Continue(());
    };
    let (left_nodes, right_nodes) = below.split_at(below.len() / 2);
    let (left_items, right_items) = items.split_at(items.len() / 2);
    let axis = node.axis as usize;
    let (mut left, mut right) = (max, min);
    left[axis] = left[axis].min(node.left);
    right[axis] = right[axis].max(node.right);
    visit_box(left_nodes, left_items, min, left, outside, f)?;
    visit_box(right_nodes, right_items, right, max, outside, f)
}

/// Counts the points that a thread looks at, for the tests of how many these are.
#[inline]
fn looked_at() {
    #[cfg(test)]
    LOOKED_AT.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
thread_local! {
    pub(super) static LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Puts the points of a node in their order and fills its nodes, itself first.
fn build<const D: usize>(
    weights: &[f64; D],
    turn: InTurn,
    items: &mut [Item<D>],
    nodes: &mut [Node],
    stop: &(impl Fn() -> bool + Sync),
) -> Extent<D> {
    let parallel = items.len() >= PARALLEL;
    if parallel && stop() {
        return Extent::NONE;
    }
    let extent = Extent::of(items);
    let Some((node, below)) = nodes.split_first_mut() else {
        items.sort_unstable_by_key(|item| item.id);
        return extent;
    };
    // All but a few nodes of points on one spot, which are cut along each axis in
    // turn, then tell the spot on whichever axis it was reached.
    let spreads: [f64; D] = std::array::from_fn(|axis| {
        (f64::from(extent.max[axis]) - f64::from(extent.min[axis])) * weights[axis]
    });
    let widest = spreads.iter().fold(0.0, |a: f64, &b| a.max(b));
    let level = (below.len() + 2).trailing_zeros() as usize;
    let axis = (level..level + D)
        .map(|axis| axis % D)
        .find(|&axis| spreads[axis] * turn.0 >= widest)
        .expect("the widest is one of them");
    let half = items.len() / 2;
    // The coordinate, moved to where unsigned numbers keep its order, then the
    // number of the point: no two are equal, and which points go left does not
    // depend on how they are moved.
    items.select_nth_unstable_by_key(half, |item| {
        u64::from(item.at[axis] as u32 ^ (1 << 31)) << 32 | u64::from(item.id)
    });
    let (left_items, right_items) = items.split_at_mut(half);
    let (left_nodes, right_nodes) = below.split_at_mut(below.len() / 2);
    let mut left = || build(weights, turn, left_items, left_nodes, stop);
    let mut right = || build(weights, turn, right_items, right_nodes, stop);
    let (left, right) = if parallel {
        rayon::join(left, right)
    } else {
        (left(), right())
    };
    *node = Node {
        axis: axis as u32,
        left: left.max[axis],
        right: right.min[axis],
        first: extent.first,
    };
    extent
}

/// What a search collects.
trait Sink {
    /// Whether a point at this square of a distance and with this number would
    /// be taken; for a node, whether one that is no nearer and whose number is no
    /// lower could be.
    fn wants(&self, squared: f64, point: u32) -> bool;

    /// Takes a point that [`wants`](Self::wants) accepted. The search ends when
    /// it breaks.
    fn take(&mut self, squared: f64, point: u32) -> ControlFlow<()>;
}

/// Whether a point comes before another: nearer, or as near with a lower number.
#[inline]
fn before(squared: f64, point: u32, other: f64, other_point: u32) -> bool {
    squared < other || (squared == other && point < other_point)
}

struct One {
    squared: f64,
    point: u32,
}

impl Sink for One {
    #[inline]
    fn wants(&self, squared: f64, point: u32) -> bool {
        before(squared, point, self.squared, self.point)
    }

    #[inline]
    fn take(&mut self, squared: f64, point: u32) -> ControlFlow<()> {
        (self.squared, self.point) = (squared, point);
        ControlFlow::Continue(())
    }
}

/// The most neighbours that a search for the `k` nearest of `points` points holds
/// at once.
const fn most_found(k: usize, points: usize) -> usize {
    let most = if k > SORTED { k.saturating_mul(2) } else { k };
    if most < points { most } else { points }
}

/// The `k` nearest, `k` from 1. Their distances are squares until the end.
struct Nearest<'a> {
    k: usize,
    found: &'a mut Vec<Neighbour>,
    /// Only what comes before this is wanted: the last of `k`, once there are.
    squared: f64,
    point: u32,
}

impl Nearest<'_> {
    /// Keeps the first `k` of what was taken, in any order, when they are many:
    /// a place in the order for each would take a time of `k` for each.
    fn shrink(&mut self) {
        if self.found.len() >= self.k {
            self.found
                .select_nth_unstable_by(self.k - 1, Neighbour::order);
            self.found.truncate(self.k);
            let last = self.found[self.k - 1];
            (self.squared, self.point) = (last.distance, last.point);
        }
    }

    fn finish(&mut self) {
        if self.k > SORTED {
            self.shrink();
            self.found.sort_unstable_by(Neighbour::order);
        }
    }
}

impl Neighbour {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        let distances = self.distance.total_cmp(&other.distance);
        distances.then(self.point.cmp(&other.point))
    }
}

impl Sink for Nearest<'_> {
    #[inline]
    fn wants(&self, squared: f64, point: u32) -> bool {
        before(squared, point, self.squared, self.point)
    }

    #[inline]
    fn take(&mut self, squared: f64, point: u32) -> ControlFlow<()> {
        let new = Neighbour {
            point,
            distance: squared,
        };
        if self.k > SORTED {
            if self.found.len() == 2 * self.k {
                self.shrink();
                if !self.wants(squared, point) {
                    return ControlFlow::Continue(());
                }
            }
            self.found.push(new);
            return ControlFlow::Continue(());
        }
        // Into its place from the end, over the last one when there are `k`.
        if self.found.len() < self.k {
            self.found.push(new);
        }
        let mut place = self.found.len() - 1;
        while place > 0 {
            let other = self.found[place - 1];
            if before(other.distance, other.point, squared, point) {
                break;
            }
            self.found[place] = other;
            place -= 1;
        }
        self.found[place] = new;
        if self.found.len() == self.k {
            let last = self.found[self.k - 1];
            (self.squared, self.point) = (last.distance, last.point);
        }
        ControlFlow::Continue(())
    }
}

/// All within a radius, whose square is `limit`.
struct All<'a> {
    limit: f64,
    found: &'a mut Vec<Neighbour>,
}

impl Sink for All<'_> {
    #[inline]
    fn wants(&self, squared: f64, _: u32) -> bool {
        squared < self.limit
    }

    #[inline]
    fn take(&mut self, squared: f64, point: u32) -> ControlFlow<()> {
        self.found.push(Neighbour {
            point,
            distance: squared,
        });
        ControlFlow::Continue(())
    }
}

/// All within a radius, until the function that is given them breaks.
struct Visit<F, B> {
    limit: f64,
    f: F,
    end: ControlFlow<B>,
}

impl<B, F: FnMut(u32) -> ControlFlow<B>> Sink for Visit<F, B> {
    #[inline]
    fn wants(&self, squared: f64, _: u32) -> bool {
        squared < self.limit
    }

    #[inline]
    fn take(&mut self, _: f64, point: u32) -> ControlFlow<()> {
        self.end = (self.f)(point);
        if self.end.is_break() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

/// How many within a radius, up to a number.
struct Count {
    limit: f64,
    left: usize,
}

impl Sink for Count {
    #[inline]
    fn wants(&self, squared: f64, _: u32) -> bool {
        squared < self.limit
    }

    #[inline]
    fn take(&mut self, _: f64, _: u32) -> ControlFlow<()> {
        self.left -= 1;
        if self.left == 0 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Points;
    use lasrust_core::Scaling;

    /// Counts what is asked of another sink.
    struct Asked<S>(S, std::cell::Cell<usize>);

    impl<S: Sink> Sink for Asked<S> {
        fn wants(&self, squared: f64, point: u32) -> bool {
            self.1.set(self.1.get() + 1);
            self.0.wants(squared, point)
        }

        fn take(&mut self, squared: f64, point: u32) -> ControlFlow<()> {
            self.0.take(squared, point)
        }
    }

    /// How many times a search of 10 asks whether a point or a node is wanted.
    fn asked<const D: usize>(tree: &KdTree<D>, from: [i32; D]) -> (usize, Vec<u32>) {
        let mut found = Vec::new();
        let mut sink = Asked(
            Nearest {
                k: 10,
                found: &mut found,
                squared: f64::INFINITY,
                point: u32::MAX,
            },
            Default::default(),
        );
        tree.search(&tree.at_stored(from), &mut sink);
        let asked = sink.1.get();
        (asked, found.iter().map(|n| n.point).collect())
    }

    /// Ties are decided by number, and all points that may win one must be looked
    /// at: a search of points that are all as far must not become a loop over them.
    #[test]
    fn many_points_at_the_same_distance_are_not_all_looked_at() {
        let zeros = vec![0; 100_000];
        let points = Points::new([&zeros, &zeros], [Scaling::IDENTITY; 2], None).unwrap();
        let tree = KdTree::new(&points);
        for from in [[0, 0], [3, 4], [-3, 4], [0, -1]] {
            let (asked, found) = asked(&tree, from);
            assert!(asked < 100, "{asked}");
            assert!(found.into_iter().eq(0..10));
        }
    }

    /// A bound that is too low, or halves that overlap, give the same points in
    /// more time.
    #[test]
    fn a_search_looks_at_few_points() {
        // Even over a cube around 0, without an order.
        let column = |factor: u32| -> Vec<i32> {
            let values = (0..50_000u32).map(|i| i.wrapping_mul(factor) as i32 >> 12);
            values.collect()
        };
        let c = [2_654_435_769, 1_779_033_703, 3_144_134_277].map(column);
        let points = Points::new([&c[0], &c[1], &c[2]], [Scaling::IDENTITY; 3], None).unwrap();
        let tree = KdTree::new(&points);
        let of = |i: usize| asked(&tree, [c[0][i], c[1][i], c[2][i]]).0;
        let mean = (0..1000).map(|i| of(i * 50)).sum::<usize>() / 1000;
        assert!(mean < 200, "{mean}");
    }
}
