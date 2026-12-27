//! Which points of a source are core points of a chunk, which it keeps for its
//! buffer and which it drops (DM-20 to DM-23): the one place that decides it,
//! for every kind of source.
//!
//! It is decided on the coordinate that the source gives,
//! `fl(offset + fl(scale × stored))` (DM-16, D136). Rounding never puts two
//! numbers in the other order, so along an axis this coordinate never falls
//! while the stored integer grows, or never rises when the scale is negative.
//! The stored integers whose coordinate is on one side of an edge are then a
//! range that begins or ends at one of them, which a search over the 2³²
//! integers finds in 32 steps, each computing the coordinate itself. A test of
//! the integers against such ranges gives what a test of the coordinates
//! gives, for every point and every scale, offset and edge: there is no
//! condition to check, unlike for the cells of a raster
//! ([`lasrust_core::IntegerGrid`]). A disc is tested on the coordinates.

use std::sync::Arc;

use lasrust_core::{BoundingBox, Scaling};
use lasrust_io::las::Region;

use super::boxes::Edges;
use crate::pipeline::Area;

/// What a chunk makes of a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Place {
    /// It is not of the chunk.
    Dropped,
    /// It is kept and flagged `buffered`: another chunk owns it, or none.
    Buffer,
    /// It is a core point of the chunk.
    Core,
}

/// The points that a square, or a piece of a chunk that was split, owns
/// (DM-21): those of `[west, east) × (south, north]`, without end on a side
/// that is `None`, an outer edge of what was cut. West, south, east, north.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cell(pub(super) [Option<f64>; 4]);

impl Cell {
    /// Every point.
    pub(super) const ALL: Self = Self([None; 4]);

    /// Its edges, infinite on the outer sides.
    pub(super) fn without_end(&self) -> Edges {
        let [west, south, east, north] = self.0;
        let (low, high) = (f64::NEG_INFINITY, f64::INFINITY);
        [
            west.unwrap_or(low),
            south.unwrap_or(low),
            east.unwrap_or(high),
            north.unwrap_or(high),
        ]
    }

    /// Whether it owns a place of a closed rectangle, by the rule for points
    /// (DM-21): one that only touches its east or its south edge has none.
    pub(super) fn owns_of(&self, [west, south, east, north]: Edges) -> bool {
        let [from_x, above_y, before_x, to_y] = self.without_end();
        let x = west.max(from_x);
        let y = north.min(to_y);
        // An outer side is infinite, and every number is before it.
        x <= east && x < before_x && y >= south && y > above_y
    }

    /// Its edges, those of what was cut on the outer sides.
    pub(super) fn within(&self, whole: Edges) -> Edges {
        std::array::from_fn(|i| self.0[i].unwrap_or(whole[i]))
    }
}

/// A box of edges that may be infinite, or beyond `f64` once grown: they
/// become the largest numbers of `f64`, beyond any point. `None` when an edge
/// is no number, or a minimum is above its maximum.
pub(super) fn boxed(edges: Edges) -> Option<BoundingBox> {
    let [west, south, east, north] = edges.map(|v| v.clamp(f64::MIN, f64::MAX));
    BoundingBox::new(west, south, east, north).ok()
}

/// One end of a range of coordinates, and whether it belongs to the range.
type End = Option<(f64, bool)>;

/// The first and the last stored integer of a range; the first is above the
/// last when it is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    first: i32,
    last: i32,
}

impl Span {
    const ALL: Self = Self {
        first: i32::MIN,
        last: i32::MAX,
    };
    const EMPTY: Self = Self {
        first: i32::MAX,
        last: i32::MIN,
    };

    /// The integers whose coordinate lies between two ends.
    fn between(low: End, high: End, scaling: Scaling) -> Self {
        // With a negative scale the integers are taken in the other order:
        // `!i` is `-1 - i`, which every `i32` has.
        let falls = scaling.scale() < 0.0;
        let coordinate = |i: i32| scaling.coordinate(if falls { !i } else { i });
        // The lowest integer for which `holds` does, which holds for every
        // higher one; one past the last when it holds for none.
        let lowest = |holds: &dyn Fn(f64) -> bool| -> i64 {
            let (mut from, mut to) = (i64::from(i32::MIN), i64::from(i32::MAX) + 1);
            while from < to {
                let middle = from + (to - from) / 2;
                // Below `to`, so an `i32`.
                if holds(coordinate(middle as i32)) {
                    to = middle;
                } else {
                    from = middle + 1;
                }
            }
            from
        };
        let first = match low {
            None => i64::from(i32::MIN),
            Some((edge, true)) => lowest(&|v| v >= edge),
            Some((edge, false)) => lowest(&|v| v > edge),
        };
        let end = match high {
            None => i64::from(i32::MAX) + 1,
            Some((edge, true)) => lowest(&|v| v > edge),
            Some((edge, false)) => lowest(&|v| v >= edge),
        };
        if first >= end {
            return Self::EMPTY;
        }
        // Not empty, so both are integers of the range.
        let (first, last) = (first as i32, (end - 1) as i32);
        if falls {
            Self {
                first: !last,
                last: !first,
            }
        } else {
            Self { first, last }
        }
    }

    fn and(self, other: Self) -> Self {
        Self {
            first: self.first.max(other.first),
            last: self.last.min(other.last),
        }
    }

    /// Both comparisons are made, so that a loop over a column has no branch.
    #[inline(always)]
    fn holds(self, stored: i32) -> bool {
        (self.first <= stored) & (stored <= self.last)
    }
}

/// The points of a source that lie in a part of the plane, by their stored X
/// and Y.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Part {
    /// A rectangle.
    Spans([Span; 2]),
    /// A disc, its edge included.
    Disc { x: f64, y: f64, radius: f64 },
}

impl Part {
    pub(super) const ALL: Self = Self::Spans([Span::ALL; 2]);
    pub(super) const NONE: Self = Self::Spans([Span::EMPTY; 2]);

    /// A region, its edge included.
    pub(super) fn region(region: &Region, scaling: [Scaling; 2]) -> Self {
        match *region {
            Region::Rectangle(b) => {
                let closed = |low, high, scaling| {
                    Span::between(Some((low, true)), Some((high, true)), scaling)
                };
                Self::Spans([
                    closed(b.xmin(), b.xmax(), scaling[0]),
                    closed(b.ymin(), b.ymax(), scaling[1]),
                ])
            }
            Region::Circle { x, y, radius } => Self::Disc { x, y, radius },
        }
    }

    /// The points of this part that a cell owns. A disc is never cut (EN-12)
    /// and has no cell.
    pub(super) fn of_cell(self, cell: &Cell, scaling: [Scaling; 2]) -> Self {
        let Self::Spans([x, y]) = self else {
            return self;
        };
        let [west, south, east, north] = cell.0;
        let (closed, open) = (|v| (v, true), |v| (v, false));
        Self::Spans([
            x.and(Span::between(west.map(closed), east.map(open), scaling[0])),
            y.and(Span::between(
                south.map(open),
                north.map(closed),
                scaling[1],
            )),
        ])
    }
}

/// Tells the core points of a chunk among those of one of its sources, those
/// it keeps for its buffer, and the others (DM-23). It is given the X and Y
/// that the source stores, before any conversion ([`Chunk::test`]).
///
/// [`Chunk::test`]: super::Chunk::test
#[derive(Clone, Debug)]
pub struct PointTest {
    pub(super) scaling: [Scaling; 2],
    pub(super) core: Part,
    pub(super) kept: Part,
    pub(super) within: Option<Within>,
}

/// The area that clips a chunk (ST-41).
#[derive(Clone, Debug)]
pub(super) struct Within {
    pub(super) area: Arc<Area>,
    /// The rectangles whose places are of other chunks.
    pub(super) claimed: Vec<BoundingBox>,
    /// How far around the area the buffer goes.
    pub(super) reach: f64,
}

impl Within {
    fn place(&self, x: f64, y: f64, of_query: Place) -> Place {
        if of_query == Place::Core && self.area.contains(x, y) {
            let holds =
                |b: &BoundingBox| b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax();
            return match self.claimed.iter().any(holds) {
                true => Place::Buffer,
                false => Place::Core,
            };
        }
        match of_query != Place::Dropped && self.area.is_near(x, y, self.reach) {
            true => Place::Buffer,
            false => Place::Dropped,
        }
    }
}

impl PointTest {
    /// Whether every point is a core point, whatever its coordinates, as those
    /// of the source of a by-file chunk are (DM-20): nothing needs testing.
    pub fn is_all_core(&self) -> bool {
        self.core == Part::ALL && self.within.is_none()
    }

    /// The places of points, from the columns of their stored X and Y.
    /// `places` is emptied first.
    ///
    /// # Panics
    ///
    /// When the columns have not the same length.
    pub fn places(&self, x: &[i32], y: &[i32], places: &mut Vec<Place>) {
        assert_eq!(x.len(), y.len(), "a point has an X and a Y");
        places.clear();
        // One loop for each pair of shapes, so that none asks at every point
        // which it is.
        match (self.core, self.kept) {
            (Part::Spans(core), Part::Spans(kept)) => {
                fill(x, y, places, within(core), within(kept));
            }
            (
                Part::Spans(core),
                Part::Disc {
                    x: cx,
                    y: cy,
                    radius,
                },
            ) => {
                fill(x, y, places, within(core), self.near(cx, cy, radius));
            }
            (
                Part::Disc {
                    x: cx,
                    y: cy,
                    radius,
                },
                Part::Spans(kept),
            ) => {
                fill(x, y, places, self.near(cx, cy, radius), within(kept));
            }
            (
                Part::Disc {
                    x: cx,
                    y: cy,
                    radius,
                },
                Part::Disc {
                    x: kx,
                    y: ky,
                    radius: reach,
                },
            ) => {
                let (core, kept) = (self.near(cx, cy, radius), self.near(kx, ky, reach));
                fill(x, y, places, core, kept);
            }
        }
        if let Some(within) = &self.within {
            let [of_x, of_y] = self.scaling;
            for ((place, &x), &y) in places.iter_mut().zip(x).zip(y) {
                if *place != Place::Dropped {
                    *place = within.place(of_x.coordinate(x), of_y.coordinate(y), *place);
                }
            }
        }
    }

    /// The closed disc, tested as [`Region::contains`] tests it.
    fn near(&self, cx: f64, cy: f64, radius: f64) -> impl Fn(i32, i32) -> bool + use<> {
        let [x, y] = self.scaling;
        let square = radius * radius;
        move |stored_x, stored_y| {
            let (dx, dy) = (cx - x.coordinate(stored_x), cy - y.coordinate(stored_y));
            dx * dx + dy * dy <= square
        }
    }
}

fn within([spans_x, spans_y]: [Span; 2]) -> impl Fn(i32, i32) -> bool {
    move |x, y| spans_x.holds(x) & spans_y.holds(y)
}

#[inline(always)]
fn fill(
    x: &[i32],
    y: &[i32],
    places: &mut Vec<Place>,
    core: impl Fn(i32, i32) -> bool,
    kept: impl Fn(i32, i32) -> bool,
) {
    places.extend(x.iter().zip(y).map(|(&x, &y)| {
        let other = if kept(x, y) {
            Place::Buffer
        } else {
            Place::Dropped
        };
        if core(x, y) { Place::Core } else { other }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::random::Random;

    /// The range of integers against the comparison of each coordinate, near
    /// its ends and at random integers: scales of either sign, of any size and
    /// not representable, offsets far from the points, edges on a coordinate,
    /// one step of `f64` beside it, and beyond every point.
    #[test]
    fn a_span_holds_what_the_comparison_of_coordinates_does() {
        let mut random = Random::new(2);
        let mut on_an_edge = 0;
        for _ in 0..3000 {
            let scale = random.pick(&[0.01, 0.25, 0.001, 1.0, 1e-9, 3.7e5, 1e300, -0.01, -0.3]);
            let offset = random.pick(&[0.0, 0.03, -1000.0, 885_000.0, 9.4e6, 1e17, -1e300]);
            let scaling = Scaling::new(scale, offset).unwrap();
            let edge = |random: &mut Random| -> End {
                let near = random.pick(&[0, 1000, -77, i32::MAX, i32::MIN]);
                let at = scaling.coordinate(near.saturating_add(random.below(9) as i32 - 4));
                let at = random.pick(&[at, at.next_up(), at.next_down(), at + scale / 2.0]);
                match random.below(12) {
                    0 => None,
                    1 => Some((random.pick(&[f64::MAX, f64::MIN]), true)),
                    _ => Some((at, random.below(2) == 0)),
                }
            };
            let (low, high) = (edge(&mut random), edge(&mut random));
            let span = Span::between(low, high, scaling);
            let expected = |i: i32| {
                let v = scaling.coordinate(i);
                low.is_none_or(|(e, closed)| v > e || closed && v == e)
                    && high.is_none_or(|(e, closed)| v < e || closed && v == e)
            };
            let mut looked: Vec<i32> = (0..50).map(|_| random.next() as i32).collect();
            for near in [span.first, span.last, 0, 1000, -77, i32::MAX, i32::MIN] {
                looked.extend((-6..=6).map(|d| near.saturating_add(d)));
            }
            for i in looked {
                assert_eq!(
                    span.holds(i),
                    expected(i),
                    "{i} {low:?} {high:?} {scaling:?}"
                );
                let v = scaling.coordinate(i);
                on_an_edge += usize::from([low, high].iter().flatten().any(|e| e.0 == v));
            }
        }
        assert!(on_an_edge > 1000, "{on_an_edge}");
    }
}
