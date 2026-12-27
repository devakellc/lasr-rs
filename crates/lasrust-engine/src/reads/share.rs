//! Which part of a box lies in a region, by its area: what the estimates of
//! kept points go by (EN-13).

use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

use lasrust_core::BoundingBox;
use lasrust_io::las::Region;

/// The edges west, south, east and north of a rectangle.
pub(crate) type Edges = [f64; 4];

pub(super) fn edges(b: &BoundingBox) -> Edges {
    [b.xmin(), b.ymin(), b.xmax(), b.ymax()]
}

/// What two rectangles share; `None` when they do not touch.
pub(super) fn common(a: Edges, b: Edges) -> Option<Edges> {
    let shared = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (shared[0] <= shared[2] && shared[1] <= shared[3]).then_some(shared)
}

/// Where the points of a node lie: the part of its cube in the declared box of
/// its source, or its cube when that lies beside the box, which is then wrong.
pub(super) fn footprint(cube: [f64; 6], bounds: Edges) -> Edges {
    let [west, south, _, east, north, _] = cube;
    let cube = [west, south, east, north];
    common(cube, bounds).unwrap_or(cube)
}

/// The share of the points of a box that lie in a region, taken as spread
/// evenly over it: from 0 to 1. The box may have no width or no height. Where the
/// numbers are too large, or too far apart, to tell, it is 1: an estimate may be
/// too high, and never nothing for want of precision.
pub(super) fn share(of: Edges, region: Option<&Region>) -> f64 {
    let share = match region {
        None => 1.0,
        Some(Region::Rectangle(b)) => match common(of, edges(b)) {
            None => 0.0,
            Some(part) => {
                let along = |axis: usize| {
                    let whole = of[axis + 2] - of[axis];
                    if whole > 0.0 && whole.is_finite() {
                        (part[axis + 2] - part[axis]) / whole
                    } else {
                        1.0
                    }
                };
                along(0) * along(1)
            }
        },
        Some(&Region::Circle { x, y, radius }) => {
            let [west, south, east, north] = [of[0] - x, of[1] - y, of[2] - x, of[3] - y];
            // The nearest and the farthest place of the box.
            let near = [west.max(-east).max(0.0), south.max(-north).max(0.0)];
            let far = [west.abs().max(east.abs()), south.abs().max(north.abs())];
            if near[0].hypot(near[1]) > radius {
                return 0.0;
            }
            if far[0].hypot(far[1]) <= radius {
                return 1.0;
            }
            match (east > west, north > south) {
                (true, true) => {
                    let quarter = |x, y| quarter_area(x, y, radius);
                    let parts = [
                        quarter(east, north),
                        -quarter(west, north),
                        -quarter(east, south),
                        quarter(west, south),
                    ];
                    let whole = (east - west) * (north - south);
                    // Each is known to some 1e-15 of the largest; a disc far
                    // larger than the box leaves nothing of what they differ by.
                    let largest = parts
                        .into_iter()
                        .fold(radius * radius, |a: f64, b| a.max(b.abs()));
                    if largest * 1e-13 > whole {
                        1.0
                    } else {
                        parts.into_iter().sum::<f64>() / whole
                    }
                }
                // On a line, or in a point.
                (true, false) => chord(west, east, south, radius),
                (false, true) => chord(south, north, west, radius),
                (false, false) => f64::from(u8::from(west.hypot(south) <= radius)),
            }
        }
    };
    if share.is_finite() {
        share.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// The share of the segment from `low` to `high`, at `away` from the centre of
/// a disc, that lies in it.
fn chord(low: f64, high: f64, away: f64, radius: f64) -> f64 {
    if away.abs() > radius {
        return 0.0;
    }
    let half = (radius * radius - away * away).sqrt();
    (high.min(half) - low.max(-half)).max(0.0) / (high - low)
}

/// The area that a disc around the origin shares with the rectangle from the
/// origin to a corner, with the sign of `x · y`: four of them, added and taken
/// away, make that of any rectangle.
fn quarter_area(x: f64, y: f64, radius: f64) -> f64 {
    let sign = x.signum() * y.signum();
    let (x, y) = (x.abs().min(radius), y.abs().min(radius));
    if x.hypot(y) <= radius {
        return sign * x * y;
    }
    // The integral of min(y, √(r² − t²)) for t from 0 to x: the rectangle up to
    // where the circle comes below y, then the circle.
    let r2 = radius * radius;
    let under = |t: f64| {
        let angle = if t >= radius {
            FRAC_PI_2
        } else {
            (t / radius).asin()
        };
        (t * (r2 - t * t).max(0.0).sqrt() + r2 * angle) / 2.0
    };
    let meets = (r2 - y * y).max(0.0).sqrt();
    sign * (y * meets + under(x) - under(meets))
}

/// The points of the nodes of an octree, added up over the plane, so that the
/// points of a rectangle are estimated without looking at every node: the
/// split asks for a rectangle for each cell that it looks at (EN-12).
#[derive(Debug, Default)]
pub(super) struct Density {
    /// For each cell of a depth: the points of its own nodes, at any height,
    /// and with those of the cells below it.
    cells: HashMap<(u32, u32, u32), [u64; 2]>,
}

impl Density {
    /// Adds a node by its depth, its place along X and Y, and its points.
    pub(super) fn add(&mut self, depth: u32, x: u32, y: u32, points: u64) {
        let own = self.cells.entry((depth, x, y)).or_default();
        own[0] = own[0].saturating_add(points);
        for up in 0..=depth {
            // A place is below 2 to the power of its depth, 31 at most.
            let key = (depth - up, x >> up, y >> up);
            let cell = self.cells.entry(key).or_default();
            cell[1] = cell[1].saturating_add(points);
        }
    }

    /// The points in `area`, the nodes having these cubes in the plane, and the
    /// source this box.
    pub(super) fn within(
        &self,
        area: &BoundingBox,
        cube: impl Fn(u32, u32, u32) -> [f64; 6],
        bounds: Edges,
    ) -> f64 {
        let region = Region::Rectangle(*area);
        let mut points = 0.0;
        let mut left = vec![(0, 0, 0)];
        while let Some(key @ (depth, x, y)) = left.pop() {
            let Some(&[own, all]) = self.cells.get(&key) else {
                continue;
            };
            // By the cube, in which those below lie, and not by the part of it
            // in the box, beside which some of them can be.
            let cube = cube(depth, x, y);
            let plane = [cube[0], cube[1], cube[3], cube[4]];
            let Some(part) = common(plane, edges(area)) else {
                continue;
            };
            if part == plane {
                points += all as f64;
            } else {
                points += own as f64 * share(footprint(cube, bounds), Some(&region));
                for (dx, dy) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    // Of a cell at depth 31 there is none, and no overflow.
                    left.push((depth + 1, 2 * x + dx, 2 * y + dy));
                }
            }
        }
        points
    }

    /// The points of all nodes.
    pub(super) fn total(&self) -> u64 {
        self.cells.get(&(0, 0, 0)).map_or(0, |cell| cell[1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle(e: Edges) -> Region {
        Region::Rectangle(BoundingBox::new(e[0], e[1], e[2], e[3]).unwrap())
    }

    /// Where the numbers do not say, the share is 1, and where they do it is
    /// exact, however large the disc.
    #[test]
    fn a_share_that_is_not_known_is_all() {
        let of = [0.0, 0.0, 100.0, 50.0];
        let disc = |x: f64, y: f64, radius: f64| share(of, Some(&Region::Circle { x, y, radius }));
        // The rim cuts the box.
        assert_eq!(disc(1e9, 20.0, 1e9 - 1.0), 1.0);
        assert_eq!(disc(1e160, 20.0, 1e160), 1.0);
        assert_eq!(disc(1e9, 20.0, 1e9 - 200.0), 0.0);
        assert_eq!(disc(1e9, 20.0, 1e9 + 200.0), 1.0);
        let half = disc(50.0 + 1e4, 25.0, 1e4);
        assert!((half - 0.5).abs() < 0.01, "{half}");
        let huge = [-1.7e308, -1.0, 1.7e308, 1.0];
        assert_eq!(share(huge, Some(&rectangle([0.0, -1.0, 9.0, 1.0]))), 1.0);
        // Quarters whose areas are infinite, and differ by no number.
        let (x, y, radius) = (0.0, 0.0, 1e160);
        let huge = [-1e200, -1e200, 1e200, 1e200];
        assert_eq!(share(huge, Some(&Region::Circle { x, y, radius })), 1.0);
    }

    /// Against a count of the points of a fine grid.
    #[test]
    fn shares_of_rectangles_and_discs() {
        let mut state = 5u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 40) as f64 / 16_777_216.0
        };
        for i in 0..200 {
            let (x, y) = (next() * 10.0, next() * 10.0);
            let of = [x, y, x + 0.1 + next() * 10.0, y + 0.1 + next() * 10.0];
            let region = if i % 2 == 0 {
                let (x, y) = (next() * 12.0, next() * 12.0);
                rectangle([x, y, x + next() * 9.0, y + next() * 9.0])
            } else {
                Region::Circle {
                    x: next() * 20.0,
                    y: next() * 20.0,
                    radius: 0.1 + next() * 9.0,
                }
            };
            let steps = 200;
            let at = |low: f64, high: f64, i: i32| {
                low + (high - low) * (f64::from(i) + 0.5) / f64::from(steps)
            };
            let mut inside = 0;
            for i in 0..steps {
                for j in 0..steps {
                    let (px, py) = (at(of[0], of[2], i), at(of[1], of[3], j));
                    inside += i32::from(region.contains(px, py));
                }
            }
            let expected = f64::from(inside) / f64::from(steps * steps);
            let given = share(of, Some(&region));
            assert!(
                (given - expected).abs() < 0.012,
                "{of:?} {region:?}: {given} {expected}"
            );
        }
    }

    #[test]
    fn shares_of_flat_boxes() {
        let disc = Region::Circle {
            x: 0.0,
            y: 0.0,
            radius: 5.0,
        };
        assert_eq!(share([-5.0, 3.0, 5.0, 3.0], Some(&disc)), 0.8);
        assert_eq!(share([3.0, 0.0, 3.0, 8.0], Some(&disc)), 0.5);
        assert_eq!(share([3.0, 4.0, 3.0, 4.0], Some(&disc)), 1.0);
        assert_eq!(share([3.0, 4.1, 3.0, 4.1], Some(&disc)), 0.0);
        assert_eq!(share([-9.0, 6.0, 9.0, 6.0], Some(&disc)), 0.0);
        assert_eq!(share([-1.0, -1.0, 1.0, 1.0], None), 1.0);
        let square = rectangle([0.0, 0.0, 4.0, 4.0]);
        assert_eq!(share([2.0, 1.0, 2.0, 1.0], Some(&square)), 1.0);
        assert_eq!(share([4.0, 2.0, 4.0, 6.0], Some(&square)), 0.5);
        // Without end, as the outer side of a chunk is.
        let outer = rectangle([0.0, f64::MIN, f64::MAX, f64::MAX]);
        assert_eq!(share([-1.0, 0.0, 1.0, 1.0], Some(&outer)), 0.5);
    }

    /// The sum over the cells is that over the nodes.
    #[test]
    fn a_density_adds_up_as_its_nodes() {
        let cube = |depth: u32, x: u32, y: u32| {
            let side = 64.0 / f64::from(depth).exp2();
            let (x, y) = (f64::from(x) * side, f64::from(y) * side);
            [x, y, 0.0, x + side, y + side, side]
        };
        let bounds = [3.0, 0.0, 50.0, 64.0];
        let mut density = Density::default();
        let mut nodes = Vec::new();
        let mut state = 1u32;
        for depth in 0..6 {
            for _ in 0..20 {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let (x, y) = (
                    state >> 8 & ((1 << depth) - 1),
                    state >> 16 & ((1 << depth) - 1),
                );
                density.add(depth, x, y, u64::from(state >> 20));
                nodes.push((depth, x, y, f64::from(state >> 20)));
            }
        }
        for area in [
            [0.0, 0.0, 64.0, 64.0],
            [10.0, 7.0, 33.0, 9.0],
            [60.0, 1.0, 61.0, 2.0],
        ] {
            let [west, south, east, north] = area;
            let area = BoundingBox::new(west, south, east, north).unwrap();
            let expected: f64 = nodes
                .iter()
                .map(|&(depth, x, y, points)| {
                    let of = footprint(cube(depth, x, y), bounds);
                    points * share(of, Some(&Region::Rectangle(area)))
                })
                .sum();
            let given = density.within(&area, cube, bounds);
            assert!(
                (given - expected).abs() <= 1e-9 * expected,
                "{given} {expected}"
            );
        }
    }
}
