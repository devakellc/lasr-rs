//! The outline of triangles (FX-34).
//!
//! The border is followed with the triangles on its right. At a point it goes on
//! with the next side of the border around that point, through triangles that
//! hang together by their sides. A border followed so is that of one set of such
//! triangles, never of two that touch in a point, and a closed curve moved a
//! little into the set neither crosses nor touches itself. So where a border
//! comes to a point again, cutting it there gives rings that do not cross,
//! whatever the order in which the points are cut.
//!
//! Two rings have no more than one point in common. Those of one border that had
//! two, p and q, would come to them in turns, p q p q, and a closed curve that
//! does so crosses itself. Those of different borders of a set have none: gaps
//! that touch in a point have one border around them all.
//!
//! A set has one border that goes around it, and one for each group of holes in
//! it that touch each other. Which set the second kind belongs to is told by the
//! side below its first point by X and then Y: all that is nearer to that point
//! by X, or as near and lower, is of the set, so that the next side below is one
//! of its border too. A sweep over the sides finds it.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use super::{Delaunay, NONE, next};
use crate::plane::{Site, orient};

/// A polygon of an [outline](Delaunay::outline). Its rings are the places of
/// their points in the cloud, the first again at the end. They are simple, and
/// two of them have no more than one point in common.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Polygon {
    /// The outer ring, counterclockwise.
    pub outer: Vec<u32>,
    /// The holes, clockwise.
    pub holes: Vec<Vec<u32>>,
}

/// What [`Delaunay::outline`] takes at most for each side of the border: when all are
/// in one ring, and the lists of its sides and of its points have just grown.
const SIDE_BYTES: u64 = 96;

/// One followed border.
struct Walk {
    /// Where its rings start in the list of all.
    rings: usize,
    /// Its first point by X and then Y.
    first: Site,
    /// Whether it goes around the set.
    is_outer: bool,
}

/// A side with the set above it, from the left to the right. Two in one
/// [`BTreeSet`] lie above each other somewhere, do not cross, and the lower is the
/// lesser. A point is one of which both ends are the same.
#[derive(Clone, Copy)]
struct Low {
    left: Site,
    right: Site,
    walk: u32,
}

impl Low {
    /// How this one lies to another that does not start before it.
    fn to_later(self, other: Self) -> Ordering {
        let above = |site| orient(self.left, self.right, site);
        // They can start at one point.
        0.cmp(&above(other.left))
            .then_with(|| 0.cmp(&above(other.right)))
    }
}

impl Ord for Low {
    fn cmp(&self, other: &Self) -> Ordering {
        if (self.left, self.right) == (other.left, other.right) {
            Ordering::Equal
        } else if self.left[0] <= other.left[0] {
            self.to_later(*other)
        } else {
            other.to_later(*self).reverse()
        }
    }
}

impl PartialOrd for Low {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Low {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Low {}

impl Delaunay {
    /// The polygons that the triangles cover that `keep` accepts, which must
    /// answer the same whenever it is asked: one for each set of them that hang
    /// together by their sides, with the holes in it. Every point of the border is
    /// in a ring, also on a straight part.
    ///
    /// The polygons are valid as those of OGC are, on the sites of the points.
    /// Rounded to coordinates ([`Plane::coordinates`](crate::plane::Plane)) they
    /// are too, unless a triangle is so flat that `f64` cannot tell its height.
    ///
    /// Rings start at their first point by X and then Y. The polygons, and the
    /// holes of each, are in the order of these points, and of the second ones
    /// where the first are the same.
    ///
    /// It asks for each triangle as [`border`](Self::border) does, and again
    /// around the points of the border. Beyond that, time and memory go by the
    /// sides of the border.
    pub fn outline(&self, keep: impl Fn(u32) -> bool) -> Vec<Polygon> {
        let is_border = |side: u32| {
            let beyond = self.beyond(side);
            beyond == NONE || !keep(beyond / 3)
        };
        let all = 0..3 * self.len() as u32;
        let sides: Vec<u32> = all.filter(|&s| keep(s / 3) && is_border(s)).collect();

        // The rings of all walks, one after the other, by their sides.
        let mut in_rings: Vec<u32> = Vec::with_capacity(sides.len());
        let mut starts: Vec<u32> = Vec::new();
        let mut walks: Vec<Walk> = Vec::new();
        let mut is_walked = vec![false; sides.len()];
        // The sides since the start, without the rings that were cut off, and for
        // the point where each starts its place among them.
        let mut open: Vec<u32> = Vec::new();
        let mut places: HashMap<u32, usize> = HashMap::new();
        for i in 0..sides.len() {
            if is_walked[i] {
                continue;
            }
            let from = sides[i];
            let mut walk = Walk {
                rings: starts.len(),
                first: self.ends(from)[0],
                is_outer: false,
            };
            let origin = walk.first;
            let mut area = 0;
            let mut cut = |open: &mut Vec<u32>, places: &mut HashMap<u32, usize>, at: usize| {
                starts.push(in_rings.len() as u32);
                for side in open.drain(at..) {
                    places.remove(&self.corner(side));
                    in_rings.push(side);
                }
            };
            let mut side = from;
            loop {
                if let Ok(k) = sides.binary_search(&side) {
                    is_walked[k] = true;
                }
                if let Some(&at) = places.get(&self.corner(side)) {
                    cut(&mut open, &mut places, at);
                }
                places.insert(self.corner(side), open.len());
                open.push(side);
                let [start, end] = self.ends(side);
                area += orient(origin, start, end);
                walk.first = walk.first.min(start);
                side = next(side);
                while !is_border(side) {
                    side = next(self.beyond(side));
                }
                if side == from {
                    break;
                }
            }
            cut(&mut open, &mut places, 0);
            // The triangles are on the right.
            walk.is_outer = area < 0;
            walks.push(walk);
        }
        drop((sides, is_walked, open, places));

        starts.push(in_rings.len() as u32);
        let ring = |k: usize| &in_rings[starts[k] as usize..starts[k + 1] as usize];
        let rings = |w: usize| {
            let end = walks.get(w + 1).map_or(starts.len() - 1, |w| w.rings);
            walks[w].rings..end
        };
        let sets = self.sets(&walks, |w| rings(w).flat_map(ring).copied());

        let mut polygons = vec![Polygon::default(); walks.iter().filter(|w| w.is_outer).count()];
        // The place of the polygon of a set.
        let mut numbers = vec![0; walks.len()];
        for (number, w) in (0..walks.len()).filter(|&w| walks[w].is_outer).enumerate() {
            numbers[w] = number;
        }
        for (w, &set) in sets.iter().enumerate() {
            let polygon = &mut polygons[numbers[set as usize]];
            for k in rings(w) {
                let (corners, is_outer) = self.ring(ring(k));
                if is_outer {
                    polygon.outer = corners;
                } else {
                    polygon.holes.push(corners);
                }
            }
        }
        // Two rings can start at one point, and then differ in the second.
        let order = |ring: &[u32]| [ring[0], ring[1]].map(|p| self.sites[p as usize]);
        for polygon in &mut polygons {
            polygon.holes.sort_unstable_by_key(|hole| order(hole));
        }
        polygons.sort_unstable_by_key(|polygon| order(&polygon.outer));
        for polygon in &mut polygons {
            for corner in polygon
                .holes
                .iter_mut()
                .chain([&mut polygon.outer])
                .flatten()
            {
                *corner = self.points[*corner as usize];
            }
        }
        polygons
    }

    /// The most bytes that [`Delaunay::outline`] holds at once for a border of so
    /// many sides, what it returns included.
    pub fn outline_bytes(sides: u64) -> u64 {
        SIDE_BYTES * sides
    }

    /// For each walk the one that goes around its set. `sides` gives those of a
    /// walk.
    fn sets<I: Iterator<Item = u32>>(
        &self,
        walks: &[Walk],
        sides: impl Fn(usize) -> I,
    ) -> Vec<u32> {
        let mut sets: Vec<u32> = (0..walks.len() as u32).collect();
        let mut inner = sets.clone();
        inner.retain(|&w| !walks[w as usize].is_outer);
        if inner.is_empty() {
            return sets;
        }
        inner.sort_unstable_by_key(|&w| walks[w as usize].first);

        let mut lows: Vec<Low> = Vec::new();
        for walk in 0..walks.len() as u32 {
            lows.extend(sides(walk as usize).filter_map(|side| {
                // The set is on the right of the way from its start.
                let [right, left] = self.ends(side);
                (left[0] < right[0]).then_some(Low { left, right, walk })
            }));
        }
        lows.sort_unstable_by_key(|low| low.left[0]);
        let mut ends: Vec<u32> = (0..lows.len() as u32).collect();
        ends.sort_unstable_by_key(|&k| lows[k as usize].right[0]);
        let mut starts = lows.iter().peekable();
        let mut ends = ends.iter().map(|&k| &lows[k as usize]).peekable();

        // The sides that start before a place and do not end before it.
        let mut here: BTreeSet<Low> = BTreeSet::new();
        for w in inner {
            let first = walks[w as usize].first;
            while let Some(&low) = starts.next_if(|low| low.left[0] < first[0]) {
                while let Some(end) = ends.next_if(|end| end.right[0] <= low.left[0]) {
                    here.remove(end);
                }
                here.insert(low);
            }
            while let Some(end) = ends.next_if(|end| end.right[0] < first[0]) {
                here.remove(end);
            }
            let point = Low {
                left: first,
                right: first,
                walk: w,
            };
            let below = here.range(..point).next_back();
            let below = below.expect("a hole has its set below it").walk;
            // It starts before this one, and has its set.
            sets[w as usize] = sets[below as usize];
        }
        sets
    }

    /// A ring as it is given back, but of places in `points`, and whether it is an
    /// outer one: the other way around, so that the triangles are on the left.
    fn ring(&self, sides: &[u32]) -> (Vec<u32>, bool) {
        let start = |k: usize| self.ends(sides[k])[0];
        let first = (0..sides.len()).min_by_key(|&k| start(k)).unwrap_or(0);
        let origin = start(first);
        let area: i128 = (sides.iter())
            .map(|&side| self.ends(side))
            .map(|[a, b]| orient(origin, a, b))
            .sum();
        let mut corners = Vec::with_capacity(sides.len() + 1);
        let back = sides[..=first].iter().rev();
        let back = back.chain(sides[first..].iter().rev());
        corners.extend(back.map(|&side| self.corner(side)));
        (corners, area < 0)
    }
}
