//! Which of many boxes touch a rectangle: the sources that a chunk reads, or
//! the queries that a point may lie in. A test of each box would take a
//! million queries over ten thousand files 10¹⁰ steps (EN-42); the boxes are
//! packed into a tree of boxes once instead.

use std::ops::ControlFlow;

use lasrust_core::BoundingBox;

/// The number of entries of a node.
const WIDTH: usize = 16;

/// The edges west, south, east and north of a closed rectangle, which may be
/// infinite.
pub(crate) type Edges = [f64; 4];

/// Whether two closed rectangles touch, edges included, as lasR tests it
/// (`FileCollectionIndex::get_overlaps`).
pub(super) fn touch(a: Edges, b: Edges) -> bool {
    #[cfg(test)]
    TESTED.with(|n| n.set(n.get() + 1));
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

#[cfg(test)]
thread_local! {
    /// The boxes that [`touch`] has looked at in this thread, by which the tests
    /// tell a search from a list.
    pub(super) static TESTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The edges of a box.
pub(super) fn edges(b: &BoundingBox) -> Edges {
    [b.xmin(), b.ymin(), b.xmax(), b.ymax()]
}

/// The edges moved outwards on every side.
pub(super) fn grown([west, south, east, north]: Edges, by: f64) -> Edges {
    [west - by, south - by, east + by, north + by]
}

/// Boxes with the numbers they have in a list, from 0.
#[derive(Clone, Debug)]
pub(crate) struct Boxes {
    /// The boxes, those near each other together.
    leaves: Vec<Node>,
    /// The nodes above them: each holds [`WIDTH`] of the level before, the
    /// last level is one node.
    levels: Vec<Vec<Node>>,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    edges: Edges,
    /// The number of the box, or the lowest one below the node.
    first: u32,
}

impl Boxes {
    /// Packs boxes: strips of equal numbers of boxes from west to east, each
    /// from south to north (sort-tile-recursive packing).
    pub(crate) fn new(boxes: impl IntoIterator<Item = Edges>) -> Self {
        let mut leaves: Vec<Node> = (0..)
            .zip(boxes)
            .map(|(first, edges)| Node { edges, first })
            .collect();
        // Halves are added, since the sum of two edges may overflow.
        let middle = |n: &Node, axis: usize| n.edges[axis] / 2.0 + n.edges[axis + 2] / 2.0;
        leaves.sort_unstable_by(|a, b| middle(a, 0).total_cmp(&middle(b, 0)));
        let nodes = leaves.len().div_ceil(WIDTH);
        let strips = (nodes as f64).sqrt().ceil().max(1.0) as usize;
        for strip in leaves.chunks_mut(nodes.div_ceil(strips).max(1) * WIDTH) {
            strip.sort_unstable_by(|a, b| middle(a, 1).total_cmp(&middle(b, 1)));
        }
        let mut levels: Vec<Vec<Node>> = Vec::new();
        loop {
            let below = levels.last().unwrap_or(&leaves);
            if below.len() <= 1 {
                break;
            }
            levels.push(below.chunks(WIDTH).map(Node::over).collect());
        }
        Self { leaves, levels }
    }

    /// Calls `found` with the number of each box that touches a rectangle, in
    /// no order, until it breaks. `skip` says of the lowest number below a
    /// node that nothing there is wanted.
    fn visit(
        &self,
        area: Edges,
        skip: &mut dyn FnMut(u32) -> bool,
        found: &mut dyn FnMut(u32) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        // The level of nodes counted from 1, 0 being the boxes.
        let mut left = vec![(self.levels.len(), 0..1)];
        while let Some((level, range)) = left.pop() {
            let nodes = match level.checked_sub(1) {
                Some(above) => &self.levels[above],
                None => &self.leaves,
            };
            for (at, node) in nodes.iter().enumerate().take(range.end).skip(range.start) {
                if !touch(node.edges, area) || skip(node.first) {
                    continue;
                }
                if level == 0 {
                    found(node.first)?;
                } else {
                    left.push((level - 1, at * WIDTH..(at + 1) * WIDTH));
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Calls `found` with the number of each box that touches the rectangle, in no order,
    /// until it breaks.
    pub(crate) fn each(
        &self,
        area: Edges,
        mut found: impl FnMut(u32) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        self.visit(area, &mut |_| false, &mut found)
    }

    /// Whether a box touches the rectangle and `wanted` holds for its number.
    pub(crate) fn any(&self, area: Edges, mut wanted: impl FnMut(u32) -> bool) -> bool {
        let mut found = |number| match wanted(number) {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(()),
        };
        self.visit(area, &mut |_| false, &mut found).is_break()
    }

    /// The lowest number of the boxes that touch the rectangle.
    pub(crate) fn first(&self, area: Edges) -> Option<u32> {
        let best = std::cell::Cell::new(None);
        let mut found = |number| {
            best.set(Some(number));
            ControlFlow::Continue(())
        };
        let mut skip = |lowest| best.get().is_some_and(|best| lowest >= best);
        let _ = self.visit(area, &mut skip, &mut found);
        best.get()
    }

    /// The numbers of the boxes that touch the rectangle, in order.
    pub(crate) fn all(&self, area: Edges) -> Vec<u32> {
        let mut all = Vec::new();
        let mut found = |number| {
            all.push(number);
            ControlFlow::Continue(())
        };
        let _ = self.visit(area, &mut |_| false, &mut found);
        all.sort_unstable();
        all
    }
}

impl Node {
    fn over(nodes: &[Self]) -> Self {
        let mut over = Self {
            edges: [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ],
            first: u32::MAX,
        };
        for node in nodes {
            for axis in 0..2 {
                over.edges[axis] = over.edges[axis].min(node.edges[axis]);
                over.edges[axis + 2] = over.edges[axis + 2].max(node.edges[axis + 2]);
            }
            over.first = over.first.min(node.first);
        }
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::random::Random;

    /// Against a test of each box, for lists of every length up to beyond two
    /// levels, with boxes that share edges and boxes without width.
    #[test]
    fn a_tree_finds_what_a_list_does() {
        let mut random = Random::new(1);
        for count in (0..40).chain([255, 256, 257, 300, 1000]) {
            let some = |random: &mut Random| -> Edges {
                let [x, y] = [0; 2].map(|_| f64::from(random.below(30)));
                let [w, h] = [0; 2].map(|_| f64::from(random.below(5)));
                [x, y, x + w, y + h]
            };
            let list: Vec<Edges> = (0..count).map(|_| some(&mut random)).collect();
            let boxes = Boxes::new(list.iter().copied());
            for _ in 0..50 {
                let mut area = some(&mut random);
                if random.below(4) == 0 {
                    area[0] = f64::NEG_INFINITY;
                    area[3] = f64::INFINITY;
                }
                let expected: Vec<u32> = (0..)
                    .zip(&list)
                    .filter(|&(_, &b)| touch(b, area))
                    .map(|(i, _)| i)
                    .collect();
                assert_eq!(boxes.all(area), expected);
                assert_eq!(boxes.first(area), expected.first().copied());
                assert_eq!(boxes.any(area, |_| true), !expected.is_empty());
                let last = expected.last().copied();
                assert_eq!(boxes.any(area, |i| Some(i) == last), last.is_some());
            }
        }
    }
}
