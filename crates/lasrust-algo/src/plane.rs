//! The plane in which points are triangulated: exact tests on the numbers that
//! a cloud stores (DM-13), and the interpolation in a triangle.
//!
//! A [`Site`] is the place of a point in whole steps of the scale, as the cloud
//! stores it, so that no test sees a rounded coordinate. Every test is one of
//! integers and is exact for every `i32`; offsets play no part. The scales
//! matter to [`Plane::in_circle`] alone, and only where that of X is not that
//! of Y.
//!
//! # Four points on one circle
//!
//! Points on one circle have several Delaunay triangulations, and grids of
//! points have such circles everywhere. [`Plane::in_circle`] decides them by the
//! coordinates alone. A point `p` is lifted to the height `|p|²`; the Delaunay
//! triangulation is the lower hull of the lifted points, seen from below. Let
//! every point be lowered by an amount of its own, infinitesimally small, and
//! infinitely larger for a point than for all those after it in the order of the
//! coordinates, X and then Y. Then:
//!
//! - The test of four points never comes out even. Its determinant is linear in
//!   the four heights, and the factor of each height is twice the area of the
//!   triangle of the other three. When the determinant is 0 the four lie on one
//!   circle, no three points of a circle lie on one line, and so no factor is 0:
//!   the first of the four, whose amount outweighs the others, decides.
//! - The answers fit together. They are those of one set of heights, given to
//!   each point by its place in one order, and not a choice made anew for every
//!   four points, which on five points of a circle could contradict itself. The
//!   lower hull of the lowered points consists of triangles only and is unique.
//!   It is a Delaunay triangulation, since the amounts are too small to change a
//!   test that is not even.
//! - So the triangulation is a function of the set of points: neither the order
//!   in which they come, nor the origin, nor points elsewhere change it. Points
//!   on one empty circle are cut into the fan from the first of them.
//!
//! # Why turning sides ends
//!
//! An algorithm that turns the side between two triangles whenever the far
//! corner of one lies in the circle of the other (`legalize` of delaunator, the
//! flips of an incremental triangulation) replaces, at each turn, the upper two
//! faces of a tetrahedron over the lowered points by its lower two. The surface
//! over the triangulation gets lower there, if only infinitesimally for four
//! points on a circle, and no higher anywhere. No triangulation therefore comes
//! twice, a side that was turned away never comes back, and `n` points have
//! `n (n - 1) / 2` sides at the most: so many turns, and then it ends. This
//! needs a test that is never wrong. With one that rounds, a side can be turned
//! back and forth without end, which is what lasR's pull request 316 repaired
//! (QR-13).

use lasrust_core::Scaling;

/// The place of a point: X and Y in whole steps, as [`Plane::site`] gives them.
/// The order of the sites is that of the coordinates, X first.
pub type Site = [i32; 2];

/// The parts of a step that a [`Place`] can tell apart.
const PARTS: i64 = 1 << 16;

/// A place between the points, such as the centre of a cell, to 1/65536 of a
/// step. [`Plane::place`] makes one from coordinates, and [`From`] one that is
/// exactly that of a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place([i64; 2]);

impl Place {
    /// The site at the place or before it along both axes, `None` beyond the
    /// numbers that can be stored.
    #[inline]
    pub(crate) fn floor(self) -> Option<Site> {
        let [x, y] = self.0.map(|v| i32::try_from(v.div_euclid(PARTS)).ok());
        Some([x?, y?])
    }

    /// The same, but beyond the numbers that can be stored the last of them.
    #[inline]
    pub(crate) fn nearest(self) -> Site {
        let (least, most) = (i64::from(i32::MIN), i64::from(i32::MAX));
        self.0
            .map(|v| v.div_euclid(PARTS).clamp(least, most) as i32)
    }
}

impl From<Site> for Place {
    fn from(site: Site) -> Self {
        Self(site.map(|v| i64::from(v) * PARTS))
    }
}

/// The scales of X and Y are not of one kind: one is more than some four
/// million times the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScalesApart {
    /// The scale of X.
    pub x: f64,
    /// The scale of Y.
    pub y: f64,
}

impl std::fmt::Display for ScalesApart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { x, y } = self;
        write!(
            f,
            "points with a scale of {x:e} in X and of {y:e} in Y cannot be triangulated"
        )
    }
}

impl std::error::Error for ScalesApart {}

/// The X and Y of a cloud: how stored numbers, coordinates and sites belong
/// together, and the test of the circle.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    axes: [Scaling; 2],
    /// The scales as whole numbers, divided by what they have in common.
    weights: [i64; 2],
}

impl Plane {
    /// The plane of a cloud whose X and Y are stored so.
    ///
    /// Of two scales that are not the same, the ratio is rounded to 22 binary
    /// digits: it is exact for 0.01 and 0.001, or 0.25 and 0.1, and otherwise
    /// some circles are taken as ellipses whose axes differ by a part in four
    /// million.
    ///
    /// # Errors
    ///
    /// When one scale is 2²² times the other, or more.
    pub fn new(x: Scaling, y: Scaling) -> Result<Self, ScalesApart> {
        let [sx, sy] = [x, y].map(|s| s.scale().abs());
        let (large, small) = ratio(sx.max(sy) / sx.min(sy)).ok_or(ScalesApart {
            x: x.scale(),
            y: y.scale(),
        })?;
        let weights = if sx >= sy {
            [large, small]
        } else {
            [small, large]
        };
        Ok(Self {
            axes: [x, y],
            weights,
        })
    }

    /// How X and Y are stored.
    pub fn scalings(&self) -> [Scaling; 2] {
        self.axes
    }

    /// The site of a point with these stored numbers. Along an axis with a
    /// negative scale the numbers are mirrored, so that sites grow with the
    /// coordinates.
    #[inline]
    pub fn site(&self, x: i32, y: i32) -> Site {
        let mirror = |v: i32, axis: Scaling| if axis.scale() < 0.0 { !v } else { v };
        [mirror(x, self.axes[0]), mirror(y, self.axes[1])]
    }

    /// The coordinates of a site.
    pub fn coordinates(&self, site: Site) -> [f64; 2] {
        let [x, y] = self.site(site[0], site[1]);
        [self.axes[0].coordinate(x), self.axes[1].coordinate(y)]
    }

    /// The place of these coordinates, `None` when one is not finite. One that
    /// lies far beyond every number that can be stored is moved nearer, still
    /// beyond them.
    ///
    /// Along each axis it is a whole step when it lies as near to one as `f64`
    /// can tell, so that the coordinates of a point ([`Plane::coordinates`])
    /// give the place of that point. For that `f64` has to tell the steps apart:
    /// it does so to a quarter of a step while `4ε (|v| + |offset|)`, `ε` being
    /// 2⁻⁵², is below that, for a coordinate of 9,000,000 with an offset as large
    /// down to a scale of 7e-8. A place meant to lie on a line between two points
    /// that is not along an axis can come to lie beside it by the rounding.
    pub fn place(&self, x: f64, y: f64) -> Option<Place> {
        const BEYOND: f64 = (1u64 << 32) as f64;
        let along = |v: f64, axis: Scaling| {
            let steps = (v - axis.offset()) / axis.scale();
            let steps = if axis.scale() < 0.0 {
                -1.0 - steps
            } else {
                steps
            };
            let steps = steps.clamp(-BEYOND, BEYOND);
            // The products, sums and the quotient that lead from a stored number
            // to its coordinate and back are together wrong by half of this or
            // less.
            let wrong = 4.0 * f64::EPSILON * ((v.abs() + axis.offset().abs()) / axis.scale().abs());
            let whole = steps.round();
            if (steps - whole).abs() <= wrong.min(0.25) {
                whole as i64 * PARTS
            } else {
                // At most 2^48.
                (steps * PARTS as f64).round() as i64
            }
        };
        (x.is_finite() && y.is_finite())
            .then(|| Place([along(x, self.axes[0]), along(y, self.axes[1])]))
    }

    /// The length of a step along each axis.
    pub(crate) fn steps(&self) -> [f64; 2] {
        self.axes.map(|axis| axis.scale().abs())
    }

    /// The lengths of the steps as whole numbers, as the test of the circle
    /// takes them.
    pub(crate) fn weights(&self) -> [i64; 2] {
        self.weights
    }

    /// The square of the distance between two sites, in the unit of the
    /// coordinates.
    #[inline]
    pub fn distance2(&self, a: Site, b: Site) -> f64 {
        let along = |k: usize| {
            let steps = i64::from(b[k]) - i64::from(a[k]);
            steps as f64 * self.axes[k].scale()
        };
        let (dx, dy) = (along(0), along(1));
        dx * dx + dy * dy
    }

    /// Whether `d` lies in the circle through `a`, `b` and `c`, which are
    /// clockwise. Exact, and never undecided: when `d` lies on the circle the
    /// first of the four in the order of their coordinates is taken to lie a
    /// little inside that of the other three (see the head of the module).
    ///
    /// The four must be different and the three clockwise; the answer means
    /// nothing otherwise.
    #[inline]
    pub fn in_circle(&self, a: Site, b: Site, c: Site, d: Site) -> bool {
        debug_assert!(orient(a, b, c) < 0, "{a:?} {b:?} {c:?} are not clockwise");
        debug_assert!(d != a && d != b && d != c, "{d:?} twice");
        // Below 0 when d lies inside.
        let side = if self.weights == [1, 1] {
            circle(a, b, c, d).unwrap_or_else(|| self.wide_circle(a, b, c, d))
        } else {
            self.wide_circle(a, b, c, d)
        };
        if side == 0 { tie(a, b, c, d) } else { side < 0 }
    }

    /// The sign of the test of the circle, for scales that differ and for any
    /// distance.
    #[cold]
    fn wide_circle(&self, a: Site, b: Site, c: Site, d: Site) -> i128 {
        const LOW: u32 = 56;
        let [u, v, w] = [a, b, c].map(|p| from(d, p));
        let lift = |p: [i64; 2]| {
            // Below 2^54 each, and 2^109 the sum of the squares.
            let [x, y] = [0, 1].map(|k| i128::from(p[k] * self.weights[k]));
            x * x + y * y
        };
        // The areas are below 2^66: the products are taken in two parts. All
        // three have the weights as a factor, which changes no sign.
        let (mut high, mut low) = (0, 0);
        for (p, q, r) in [(u, v, w), (v, w, u), (w, u, v)] {
            let (lift, area) = (lift(p), cross(q, r));
            high += (lift >> LOW) * area;
            low += (lift & ((1 << LOW) - 1)) * area;
        }
        high += low >> LOW;
        if high == 0 {
            low & ((1 << LOW) - 1)
        } else {
            high
        }
    }
}

/// `r`, from 1, as the quotient of two whole numbers up to 2^22.
fn ratio(r: f64) -> Option<(i64, i64)> {
    const DIGITS: i32 = 22;
    if !(1.0..f64::from(1 << DIGITS)).contains(&r) {
        return None;
    }
    let below = (0..DIGITS)
        .rev()
        .find(|&e| r >= f64::from(1 << e))
        .unwrap_or(0);
    let small = 1i64 << (DIGITS - 1 - below);
    let large = (r * small as f64).round() as i64;
    let common = large.trailing_zeros().min(small.trailing_zeros());
    Some((large >> common, small >> common))
}

/// The way from `a` to `b`: below 2^32 along each axis.
#[inline]
fn from(a: Site, b: Site) -> [i64; 2] {
    [0, 1].map(|k| i64::from(b[k]) - i64::from(a[k]))
}

#[inline]
fn cross(a: [i64; 2], b: [i64; 2]) -> i128 {
    i128::from(a[0]) * i128::from(b[1]) - i128::from(a[1]) * i128::from(b[0])
}

/// Twice the area of the triangle `a`, `b`, `c` in steps, above 0 when they are
/// counterclockwise, below when they are clockwise, 0 on one line. Exact.
#[inline]
pub fn orient(a: Site, b: Site, c: Site) -> i128 {
    cross(from(a, b), from(a, c))
}

/// As [`orient`], for a place: above 0 when it lies to the left of the way from
/// `a` to `b`. In another unit: only the sign and ratios mean something.
#[inline]
pub fn orient_place(a: Site, b: Site, place: Place) -> i128 {
    let Place([x, y]) = a.into();
    // Below 2^32 and 2^49.
    cross(from(a, b), [place.0[0] - x, place.0[1] - y])
}

/// The determinant of the test of the circle, below 0 when `d` lies inside, for
/// scales that are the same; `None` when `d` is too far from the others.
#[inline]
fn circle(a: Site, b: Site, c: Site, d: Site) -> Option<i128> {
    const NEAR: i64 = 1 << 30;
    let [u, v, w] = [a, b, c].map(|p| from(d, p));
    // One test for the six: each lies from -2^30 to 2^30 - 1.
    let near = [u, v, w]
        .iter()
        .flatten()
        .fold(0, |all, v| all | (v + NEAR) as u64);
    if near >= 1 << 31 {
        return None;
    }
    // Squares and areas are at most 2^61, the sum of the products 3 * 2^122.
    let lift = |p: [i64; 2]| i128::from(p[0] * p[0] + p[1] * p[1]);
    let area = |p: [i64; 2], q: [i64; 2]| i128::from(p[0] * q[1] - p[1] * q[0]);
    Some(lift(u) * area(v, w) + lift(v) * area(w, u) + lift(w) * area(u, v))
}

/// Four points on one circle: whether `d` counts as inside.
#[cold]
fn tie(a: Site, b: Site, c: Site, d: Site) -> bool {
    // The determinant changes by the lowered height of the first point times
    // the area of the other three, seen from d.
    let first = a.min(b).min(c).min(d);
    if first == a {
        orient(b, c, d) > 0
    } else if first == b {
        orient(c, a, d) > 0
    } else if first == c {
        orient(a, b, d) > 0
    } else {
        true
    }
}

/// The value at `place` of the plane through the three `corners`, whose values
/// are `values`; beyond the triangle that plane goes on. NaN for corners on one
/// line.
///
/// The result is the same, to the last bit, in whatever order the corners come.
/// At a corner it is the value there, and on a side it depends on the two ends
/// alone, so that two triangles agree on the side between them. Three equal
/// values give that value.
pub fn interpolate(corners: [Site; 3], values: [f64; 3], place: Place) -> f64 {
    let mut order = [0, 1, 2];
    order.sort_unstable_by_key(|&k| corners[k]);
    let [a, b, c] = order.map(|k| corners[k]);
    let [va, vb, vc] = order.map(|k| values[k]);
    let area = orient(a, b, c) * i128::from(PARTS);
    if area == 0 {
        return f64::NAN;
    }
    let (wb, wc) = (orient_place(c, a, place), orient_place(a, b, place));
    match (area - wb - wc == 0, wb == 0, wc == 0) {
        (true, _, _) => between([b, c], [vb, vc], place),
        (_, true, _) => between([a, c], [va, vc], place),
        (_, _, true) => between([a, b], [va, vb], place),
        _ => va + (wb as f64 * (vb - va) + wc as f64 * (vc - va)) / area as f64,
    }
}

/// The value at a place on the line through two sites.
fn between(ends: [Site; 2], values: [f64; 2], place: Place) -> f64 {
    let [a, b] = ends.map(|e| Place::from(e).0);
    let k = usize::from((b[1] - a[1]).abs() > (b[0] - a[0]).abs());
    // Below 2^50, and so exact.
    let (way, whole) = ((place.0[k] - a[k]) as f64, (b[k] - a[k]) as f64);
    if way == whole {
        values[1]
    } else if way == 0.0 {
        values[0]
    } else {
        values[0] + way / whole * (values[1] - values[0])
    }
}

#[cfg(test)]
mod tests {
    use robust::{Coord, incircle, orient2d};

    use super::*;

    /// SplitMix64.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        /// Of `bits` bits, around 0, and often at one of the ends.
        fn number(&mut self, bits: u32) -> i32 {
            let v = (self.next() as i32) >> (32 - bits);
            match self.next() % 8 {
                0 => i32::MIN >> (32 - bits),
                1 => i32::MAX >> (32 - bits),
                _ => v,
            }
        }

        fn site(&mut self, bits: u32) -> Site {
            [self.number(bits), self.number(bits)]
        }
    }

    fn scaling(scale: f64) -> Scaling {
        Scaling::new(scale, 0.0).unwrap()
    }

    fn plane(x: f64, y: f64) -> Plane {
        Plane::new(scaling(x), scaling(y)).unwrap()
    }

    /// The predicates of Shewchuk, in the port of the crate `robust`.
    fn coord(p: Site, weights: [i64; 2]) -> Coord<f64> {
        let [x, y] = [0, 1].map(|k| (i64::from(p[k]) * weights[k]) as f64);
        Coord { x, y }
    }

    fn clockwise(mut t: [Site; 3]) -> Option<[Site; 3]> {
        match orient(t[0], t[1], t[2]) {
            0 => return None,
            1.. => t.swap(1, 2),
            _ => {}
        }
        Some(t)
    }

    #[test]
    fn exact_tests_agree_with_those_of_shewchuk() {
        let mut r = Random(1);
        let (mut even, mut lines, mut wide) = (0, 0, 0);
        for scales in [
            [0.01, 0.01],
            [0.01, 0.001],
            [0.001, 0.01],
            [0.3, 0.7],
            [4e6, 1.0],
        ] {
            let plane = plane(scales[0], scales[1]);
            for bits in [2, 3, 5, 12, 24, 30, 31, 32] {
                for _ in 0..4000 {
                    let [a, b, c, d] = [0; 4].map(|_| r.site(bits));
                    let [p, q, s] = [a, b, c].map(|p| coord(p, [1, 1]));
                    let want = orient2d(p, q, s);
                    let got = orient(a, b, c);
                    assert_eq!(
                        got.signum() as f64,
                        want.partial_cmp(&0.0).unwrap() as i8 as f64
                    );
                    let Some([a, b, c]) = clockwise([a, b, c]) else {
                        lines += 1;
                        continue;
                    };
                    if [a, b, c].contains(&d) {
                        continue;
                    }
                    wide += usize::from(circle(a, b, c, d).is_none());
                    let [p, q, s, t] = [a, b, c, d].map(|p| coord(p, plane.weights));
                    let want = incircle(p, q, s, t);
                    if want == 0.0 {
                        even += 1;
                        assert_eq!(plane.wide_circle(a, b, c, d), 0);
                        assert_eq!(plane.in_circle(a, b, c, d), tie(a, b, c, d));
                    } else {
                        assert_eq!(
                            plane.in_circle(a, b, c, d),
                            want < 0.0,
                            "{a:?} {b:?} {c:?} {d:?}"
                        );
                    }
                }
            }
        }
        assert!(
            even > 500 && lines > 1000 && wide > 1000,
            "{even} {lines} {wide}"
        );
    }

    /// The rule against heights that are lowered in fact: by 2^40, 2^20, 1 and
    /// 0 parts of 2^-70 for the first to the last of the four.
    #[test]
    fn four_points_on_a_circle_follow_the_lowered_heights() {
        let plane = plane(0.01, 0.01);
        let sites: Vec<Site> = (0..25).map(|i| [i / 5, i % 5]).collect();
        let mut even = 0;
        for &a in &sites {
            for &b in &sites {
                for &c in &sites {
                    if orient(a, b, c) >= 0 {
                        continue;
                    }
                    for &d in sites.iter().filter(|d| ![a, b, c].contains(d)) {
                        let mut order = [a, b, c, d];
                        order.sort_unstable();
                        let height = |p: Site| {
                            let place = order.iter().position(|&q| q == p).unwrap();
                            let square = i128::from(p[0] * p[0] + p[1] * p[1]);
                            (square << 70) - [1 << 40, 1 << 20, 1, 0][place]
                        };
                        let [u, v, w] = [a, b, c].map(|p| (height(p) - height(d), from(d, p)));
                        let side =
                            u.0 * cross(v.1, w.1) + v.0 * cross(w.1, u.1) + w.0 * cross(u.1, v.1);
                        assert_ne!(side, 0);
                        assert_eq!(
                            plane.in_circle(a, b, c, d),
                            side < 0,
                            "{a:?} {b:?} {c:?} {d:?}"
                        );
                        even += usize::from(circle(a, b, c, d) == Some(0));
                    }
                }
            }
        }
        assert!(even > 1000, "{even}");
    }

    #[test]
    fn of_the_two_ways_to_cut_four_points_one_holds() {
        // On a circle and off it, of a cut a-c and a cut b-d of a convex
        // quadrilateral exactly one passes the test.
        let plane = plane(0.5, 0.5);
        let mut r = Random(2);
        let mut seen = 0;
        for _ in 0..200_000 {
            let [a, b, c, d] = [0; 4].map(|_| r.site(4));
            let round = [(a, b, c), (b, c, d), (c, d, a), (d, a, b)];
            if round.iter().any(|&(p, q, s)| orient(p, q, s) >= 0) {
                continue;
            }
            seen += 1;
            assert_eq!(plane.in_circle(a, b, c, d), plane.in_circle(c, d, a, b));
            assert_ne!(plane.in_circle(a, b, c, d), plane.in_circle(b, c, d, a));
        }
        assert!(seen > 1000, "{seen}");
    }

    #[test]
    fn scales_become_whole_numbers() {
        for (x, y, weights) in [
            (0.01, 0.01, [1, 1]),
            (0.01, 0.001, [10, 1]),
            (0.001, -0.01, [1, 10]),
            (0.003, 0.001, [3, 1]),
            (0.25, 0.1, [5, 2]),
            (4e6, 1.0, [4_000_000, 1]),
        ] {
            assert_eq!(plane(x, y).weights, weights, "{x} {y}");
        }
        let [x, y] = plane(1.0, 0.3).weights;
        assert!((x as f64 / y as f64 * 0.3 - 1.0).abs() < 2.5e-7);
        for (x, y) in [(4_194_304.0, 1.0), (1e-300, 1e300), (5e-324, 1.0)] {
            let error = Plane::new(scaling(x), scaling(y)).unwrap_err();
            assert_eq!(error, ScalesApart { x, y });
        }
        let error = Plane::new(scaling(1.0), scaling(1e-9)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "points with a scale of 1e0 in X and of 1e-9 in Y cannot be triangulated"
        );
    }

    #[test]
    fn sites_grow_with_the_coordinates() {
        let x = Scaling::new(-0.01, 500_000.0).unwrap();
        let y = Scaling::new(0.001, 5_000_000.0).unwrap();
        let plane = Plane::new(x, y).unwrap();
        for stored in [i32::MIN, -7, 0, 7, i32::MAX] {
            let site = plane.site(stored, stored);
            assert_eq!(site, [!stored, stored]);
            let [cx, cy] = plane.coordinates(site);
            assert_eq!([cx, cy], [x.coordinate(stored), y.coordinate(stored)]);
            // The coordinates of a point give back its place, though rounded.
            assert_eq!(plane.place(cx, cy), Some(site.into()));
        }
        assert!(plane.site(3, 0) < plane.site(2, 0));
        assert_eq!(plane.place(f64::NAN, 0.0), None);
        assert_eq!(plane.place(0.0, f64::NEG_INFINITY), None);
        // Far away, but on the side where it is.
        let far = plane.place(-1e300, 1e300).unwrap();
        assert!(orient_place([i32::MIN, 0], [i32::MIN, 1], far) > 0);
        assert!(orient_place([0, i32::MAX], [1, i32::MAX], far) > 0);
        assert_eq!(plane.distance2([0, 0], [300, 4000]), 25.0);
    }

    #[test]
    fn the_coordinates_of_a_point_give_its_place() {
        let mut r = Random(5);
        for scale in [0.01, 1e-3, 1e-4, -1e-4, 1e-5, 1e-6, 1e-7, 0.3, 7.0] {
            for offset in [0.0, 500_000.0, 9_000_000.0, -9_123_456.7] {
                let axis = Scaling::new(scale, offset).unwrap();
                let plane = Plane::new(axis, axis).unwrap();
                for _ in 0..500 {
                    let site = r.site(32);
                    let [x, y] = plane.coordinates(site);
                    assert_eq!(plane.place(x, y), Some(site.into()), "{scale} {offset}");
                }
                // What lies between stays there: half a step is no point.
                let half = plane.place(offset + 10.5 * scale, offset).unwrap();
                assert!(half.0[0].rem_euclid(PARTS).abs_diff(PARTS / 2) < 2000);
            }
        }
    }

    #[test]
    fn interpolation_follows_the_plane_and_no_order() {
        let plane = plane(1.0, 1.0);
        let mut r = Random(3);
        let mut inside = 0;
        for _ in 0..20_000 {
            let Some([a, b, c]) = clockwise([0; 3].map(|_| r.site(6))) else {
                continue;
            };
            let z = |x: f64, y: f64| 100.0 + 0.25 * x - 3.0 * y;
            let values = [a, b, c].map(|[x, y]| z(x.into(), y.into()));
            let at = [0; 2].map(|_| f64::from(r.number(12)) / 64.0);
            let place = plane.place(at[0], at[1]).unwrap();
            let got = interpolate([a, b, c], values, place);
            assert!(
                (got - z(at[0], at[1])).abs() < 1e-9 * (1.0 + got.abs()),
                "{got}"
            );
            let values = [0.1, 0.7, 1e5 / 3.0];
            let got = interpolate([a, b, c], values, place);
            let again = interpolate([c, a, b], [values[2], values[0], values[1]], place);
            assert_eq!(got.to_bits(), again.to_bits());
            let again = interpolate([b, a, c], [values[1], values[0], values[2]], place);
            assert_eq!(got.to_bits(), again.to_bits());
            assert_eq!(interpolate([a, b, c], [0.1; 3], place), 0.1);
            for (corner, value) in [a, b, c].into_iter().zip(values) {
                assert_eq!(interpolate([a, b, c], values, corner.into()), value);
            }
            inside += 1;
        }
        assert!(inside > 10_000);
    }

    #[test]
    fn two_triangles_agree_on_their_side() {
        // The side from (0, 0) to (3, 7) at each whole part of it, with a third
        // corner before, between and behind its ends in the order of the sites.
        let (a, b) = ([0, 0], [3, 7]);
        let [va, vb] = [1.0 / 3.0, 1e3 / 7.0];
        for k in 0..=PARTS {
            let place = Place([3 * k, 7 * k]);
            let first = interpolate([a, [-5, 2], b], [va, 9e9, vb], place);
            for third in [[2, -1], [9, 1], [3, 8]] {
                let other = interpolate([third, b, a], [f64::NAN, vb, va], place);
                assert_eq!(first.to_bits(), other.to_bits());
            }
            assert!((va..=vb).contains(&first));
        }
        assert!(interpolate([a, b, [6, 14]], [1.0; 3], a.into()).is_nan());
    }

    #[test]
    fn interpolation_at_the_ends_of_the_numbers() {
        let (lo, hi) = (i32::MIN, i32::MAX);
        let corners = [[lo, lo], [lo, hi], [hi, lo]];
        let half = Place([-PARTS / 2; 2]);
        assert_eq!(interpolate(corners, [1.0, 3.0, 5.0], half), 4.0);
        let near = Place([i64::from(lo) * PARTS + 1; 2]);
        let got = interpolate(corners, [0.0, 0.0, 1.0], near);
        assert!((got * ((1i64 << 48) as f64) - 1.0).abs() < 1e-6, "{got}");
    }
}
