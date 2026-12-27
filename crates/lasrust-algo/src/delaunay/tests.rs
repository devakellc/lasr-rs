use std::collections::{HashMap, HashSet};

use robust::{Coord, incircle};

use super::*;
use crate::plane::Place;

mod outline;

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

    fn below(&mut self, n: i32) -> i32 {
        (self.next() % n as u64) as i32
    }

    fn sites(&mut self, n: usize, width: i32, height: i32) -> Vec<Site> {
        (0..n)
            .map(|_| [self.below(width), self.below(height)])
            .collect()
    }

    fn shuffle<T>(&mut self, all: &mut [T]) {
        for i in (1..all.len()).rev() {
            all.swap(i, self.below(i as i32 + 1) as usize);
        }
    }
}

fn scales(x: f64, y: f64) -> [Scaling; 3] {
    [x, y, 0.01].map(|s| Scaling::new(s, 0.0).unwrap())
}

fn of_scaled(sites: &[Site], scaling: [Scaling; 3]) -> Option<Delaunay> {
    let x: Vec<i32> = sites.iter().map(|s| s[0]).collect();
    let y: Vec<i32> = sites.iter().map(|s| s[1]).collect();
    Delaunay::new([&x, &y, &vec![0; x.len()]], scaling, None, &|| false).unwrap()
}

fn of(sites: &[Site]) -> Option<Delaunay> {
    of_scaled(sites, scales(0.01, 0.01))
}

/// Points at random with gaps between them, in a box of about 8 by 8 of `side`.
fn with_gaps(r: &mut Random, count: usize, side: i32) -> Vec<(&'static str, Vec<Site>)> {
    let mut all = |is_in: &dyn Fn(i32, i32, usize) -> bool| {
        let mut sites = Vec::new();
        while sites.len() < count {
            let [x, y] = r.sites(1, 8 * side, 8 * side)[0];
            if is_in(x, y, sites.len()) {
                sites.push([x, y]);
            }
        }
        sites
    };
    let ends = |v: i32| v < side || v >= 7 * side;
    let middle = |v: i32| (2 * side..6 * side).contains(&v);
    vec![
        ("four squares", all(&|x, y, _| ends(x) && ends(y))),
        ("a lake", all(&|x, y, _| !(middle(x) && middle(y)))),
        ("two strips", all(&|x, _, _| ends(x))),
        ("two strips across", all(&|_, y, _| ends(y))),
        (
            "slanted strips",
            all(&|x, y, _| (x + y) % (6 * side) < side),
        ),
        (
            "a few far to the north",
            all(&|x, y, k| {
                x < side
                    && if k % 100 == 0 {
                        y >= 7 * side
                    } else {
                        y < side
                    }
            }),
        ),
        (
            "a few far to the east",
            all(&|x, y, k| {
                y < side
                    && if k % 100 == 0 {
                        x >= 7 * side
                    } else {
                        x < side
                    }
            }),
        ),
    ]
}

/// Sets that are hard in one way or another.
fn nasty() -> Vec<(&'static str, Vec<Site>)> {
    let mut r = Random(7);
    let (lo, hi) = (i32::MIN, i32::MAX);
    let grid = |n: i32, d: i32| (0..n * n).map(move |i| [i % n * d, i / n * d]);
    // All the whole points on the circle of this radius, whose square has
    // many ways to be a sum of two.
    let circle = |square: i64, x0: i32, y0: i32| -> Vec<Site> {
        let r = square.isqrt() as i32;
        let on = |x: i32| {
            let rest = square - i64::from(x) * i64::from(x);
            let y = rest.isqrt();
            (y * y == rest).then_some((x, y as i32))
        };
        let half = (-r..=r).filter_map(on);
        half.flat_map(|(x, y)| [[x0 + x, y0 + y], [x0 + x, y0 - y]])
            .collect()
    };
    let round = 5i64 * 5 * 13 * 13 * 17 * 17 * 29;
    let with = |mut sites: Vec<Site>, more: &[Site]| {
        sites.extend(more);
        sites
    };
    let line = |n: i32| (0..n).map(|i| [3 * i, 2 * i]);
    vec![
        ("grid", grid(16, 1).collect()),
        ("wide grid", grid(12, 100_000_000).collect()),
        (
            "grid, dense",
            with(grid(15, 4).collect(), &r.sites(100, 60, 60)),
        ),
        ("circle", circle(round, 0, 0)),
        ("circle and centre", with(circle(round, 9, -5), &[[9, -5]])),
        (
            "circle and points in it",
            with(circle(round, 0, 0), &r.sites(50, 2000, 2000)),
        ),
        (
            "two circles",
            with(circle(round, 0, 0), &circle(5 * 13 * 17 * 29, 3, 4)),
        ),
        ("line and a point", with(line(100).collect(), &[[7, 90]])),
        (
            "line and one at its end",
            with(line(100).collect(), &[[300, 201]]),
        ),
        (
            "line and two beside it",
            with(line(99).collect(), &[[0, 9], [9, 0]]),
        ),
        (
            "line across and one far away",
            with(
                (-120..120).map(|y| [1_000_000, y]).collect(),
                &[[-1_000_000, 0]],
            ),
        ),
        (
            "two rows",
            (0..250).map(|_| [r.below(100_000), r.below(2)]).collect(),
        ),
        ("parabola", (-110..110).map(|x| [x, x * x]).collect()),
        (
            "corners of the numbers",
            vec![[lo, lo], [lo, hi], [hi, lo], [hi, hi]],
        ),
        (
            "the numbers whole",
            with(
                (0..300)
                    .map(|_| [r.next() as i32, r.next() as i32])
                    .collect(),
                &[
                    [lo, lo],
                    [hi, hi],
                    [lo, hi],
                    [hi, lo],
                    [0, 0],
                    [-1, -1],
                    [lo, 0],
                ],
            ),
        ),
        (
            "most in one corner of the numbers",
            with(
                (0..200).map(|i| [lo + i % 20, lo + i / 20]).collect(),
                &[[hi - 1, hi - 1], [hi - 1, 5]],
            ),
        ),
        ("sliver", vec![[lo, lo], [hi, hi], [0, 1], [1, 0], [0, 0]]),
        ("many at one site", r.sites(500, 5, 5)),
        (
            "cluster and one far away",
            with(r.sites(300, 50, 50), &[[hi, 3]]),
        ),
        ("square and spread", r.sites(300, 1000, 1000)),
        ("strip", r.sites(300, 100_000, 30)),
    ]
}

/// Everything that a Delaunay triangulation of `sites` is, by tests that share
/// nothing with the code but `orient`: the predicate of the circle is that of
/// the crate `robust`.
fn check(name: &str, sites: &[Site], d: &Delaunay) {
    let different: HashSet<Site> = sites.iter().copied().collect();
    assert_eq!(d.sites.len(), different.len(), "{name}");
    assert_eq!(d.left_out.len(), sites.len() - different.len(), "{name}");
    for &[out, kept] in d.left_out() {
        assert_eq!(sites[out as usize], sites[kept as usize]);
        assert!(kept < out, "{name}");
    }
    // Euler: this many triangles, and none is missing.
    assert_eq!(d.len(), 2 * d.sites.len() - 2 - d.hull.len(), "{name}");

    let mut area = 0;
    let mut used = HashSet::new();
    for t in 0..d.len() as u32 {
        let corners = d.sites(t);
        let twice = -orient(corners[0], corners[1], corners[2]);
        assert!(twice > 0, "{name}: {corners:?} is not clockwise");
        area += twice;
        used.extend(corners);
        for (k, point) in d.points(t).into_iter().enumerate() {
            assert_eq!(sites[point as usize], corners[k], "{name}");
        }
        for side in 3 * t..3 * t + 3 {
            let beyond = d.beyond(side);
            if beyond != NONE {
                assert_eq!(d.beyond(beyond), side, "{name}");
                let [a, b] = d.ends(side);
                assert_eq!(d.ends(beyond), [b, a], "{name}");
            }
        }
    }
    assert_eq!(used, different, "{name}: a point without triangle");

    // The hull is convex, holds every point, starts at the first, and its
    // sides are those without a triangle beyond. Its area is that of the
    // triangles, which therefore do not overlap.
    let hull: Vec<Site> = d.hull().map(|p| sites[p as usize]).collect();
    assert_eq!(hull[0], *different.iter().min().unwrap(), "{name}");
    let around = |k: usize| [hull[k], hull[(k + 1) % hull.len()]];
    let mut whole = 0;
    for k in 0..hull.len() {
        let [a, b] = around(k);
        assert!(different.iter().all(|&s| orient(a, b, s) <= 0), "{name}");
        whole -= orient(hull[0], a, b);
    }
    assert_eq!(area, whole, "{name}");
    let sides: HashSet<[Site; 2]> = (0..hull.len()).map(around).collect();
    let open: Vec<[Site; 2]> = d
        .border(|_| true)
        .map(|side| side.map(|p| sites[p as usize]))
        .collect();
    assert_eq!(open.len(), sides.len(), "{name}");
    assert_eq!(open.into_iter().collect::<HashSet<_>>(), sides, "{name}");

    // Every circle is empty, and of the points on it the first is a corner of
    // each triangle in it: together they are the fan from that point.
    let weights = d.plane.weights();
    let coord = |s: Site| Coord {
        x: (i64::from(s[0]) * weights[0]) as f64,
        y: (i64::from(s[1]) * weights[1]) as f64,
    };
    for t in 0..d.len() as u32 {
        let corners = d.sites(t);
        let [a, b, c] = corners.map(coord);
        let first = corners.into_iter().min().unwrap();
        for &s in &different {
            // Below 0 inside, for corners that are clockwise.
            let side = incircle(a, b, c, coord(s));
            assert!(side >= 0.0, "{name}: {s:?} in the circle of {corners:?}");
            assert!(side > 0.0 || s >= first, "{name}: {s:?} {corners:?}");
        }
    }
}

#[test]
fn nasty_sets_are_triangulated() {
    for (name, sites) in nasty() {
        let d = of(&sites).unwrap();
        check(name, &sites, &d);
        for (x, y) in [(0.001, 0.01), (0.7, 0.3)] {
            let d = of_scaled(&sites, scales(x, y)).unwrap();
            check(name, &sites, &d);
        }
    }
}

#[test]
fn small_sets_are_triangulated() {
    // Nearly every set of a few points on a small grid has points on one
    // circle, on one line and at one site.
    let mut r = Random(1);
    let mut none = 0;
    for round in 0..6000 {
        let n = 3 + r.below(12) as usize;
        let (width, height) = (1 + r.below(6), 1 + r.below(6));
        let sites = r.sites(n, width, height);
        match of(&sites) {
            Some(d) => check(&format!("{round}: {sites:?}"), &sites, &d),
            None => {
                none += 1;
                let mut s = sites.clone();
                s.sort_unstable();
                s.dedup();
                let flat = |t: &[Site]| orient(s[0], s[1], t[0]) == 0;
                assert!(s.len() < 3 || s.chunks(1).all(flat), "{sites:?}");
            }
        }
    }
    assert!((100..3000).contains(&none), "{none}");
}

#[test]
fn too_few_points_have_no_triangles() {
    for sites in [
        vec![],
        vec![[5, 5]],
        vec![[5, 5]; 9],
        vec![[0, 0], [i32::MAX, i32::MIN]],
        vec![[0, 0], [1, 1], [0, 0], [1, 1]],
        (0..500).map(|i| [7 * i, -3 * i]).collect(),
        vec![[i32::MIN; 2], [0, 0], [i32::MAX; 2], [-9, -9]],
    ] {
        assert!(of(&sites).is_none(), "{sites:?}");
    }
    // Nearly on one line is not on it.
    let sites = [[i32::MIN; 2], [0, 1], [i32::MAX; 2]];
    assert_eq!(of(&sites).unwrap().len(), 1);
}

/// The triangles by their sites, in the order in which they are, and the hull.
fn drawn(d: &Delaunay) -> (Vec<[Site; 3]>, Vec<Site>) {
    let hull = d.hull.iter().map(|&p| d.sites[p as usize]).collect();
    ((0..d.len() as u32).map(|t| d.sites(t)).collect(), hull)
}

#[test]
fn neither_order_nor_origin_nor_threads_change_the_result() {
    let mut r = Random(3);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .build()
        .unwrap();
    let mut all = nasty();
    all.push(("large", r.sites(8000, 200, 200)));
    for (name, mut sites) in all {
        let want = drawn(&of(&sites).unwrap());
        for _ in 0..2 {
            r.shuffle(&mut sites);
            assert!(drawn(&of(&sites).unwrap()) == want, "{name}");
        }
        assert!(
            pool.install(|| drawn(&of(&sites).unwrap())) == want,
            "{name}"
        );
        let within = |s: &Site| s.iter().all(|v| v.unsigned_abs() < 1 << 30);
        if sites.iter().all(within) {
            let moved: Vec<Site> = sites
                .iter()
                .map(|s| [s[0] + 77, s[1] - (1 << 30)])
                .collect();
            let (mut triangles, hull) = want;
            let back = |s: Site| [s[0] - 77, s[1] + (1 << 30)];
            // The centre is rounded another way, and with it the order.
            let set = |t: Vec<[Site; 3]>| -> HashSet<[Site; 3]> {
                t.into_iter()
                    .map(|mut t| {
                        t.sort_unstable();
                        t
                    })
                    .collect()
            };
            let (other, other_hull) = drawn(&of(&moved).unwrap());
            triangles.iter_mut().for_each(|t| t.sort_unstable());
            assert_eq!(
                set(other.into_iter().map(|t| t.map(back)).collect()),
                set(triangles)
            );
            assert_eq!(other_hull.into_iter().map(back).collect::<Vec<_>>(), hull);
        }
    }
}

/// The sides that a point sees are found beside its direction, however large the cloud:
/// a walk from an unrelated point goes over a part of the hull, which grows with it.
#[test]
fn a_point_takes_no_more_steps_along_the_hull_in_a_larger_cloud() {
    let mut r = Random(31);
    for n in [10_000, 100_000] {
        let side = 20 * (n as f64).sqrt() as i32;
        let mut sites = r.sites(n, side, side);
        sites.sort_unstable();
        sites.dedup();
        let d = of(&sites).unwrap();
        let centre = Extent::of(sites.iter().copied()).centre().unwrap();
        let swept = sweep::swept(&d.plane, &d.sites, centre, &|| false);
        let sweep = swept.unwrap().unwrap();
        let [steps, looks] = [sweep.steps, sweep.looks].map(|all| all as f64 / n as f64);
        println!("{n} points: {steps:.2} steps, {looks:.2} buckets");
        assert!(steps < 1.03 && looks < 12.0, "{n}: {steps} {looks}");
    }
}

#[test]
fn points_on_one_circle_are_cut_into_a_fan() {
    let cut = |sites: &[Site]| {
        let mut t = drawn(&of(sites).unwrap()).0;
        t.iter_mut().for_each(|t| t.sort_unstable());
        t.sort_unstable();
        t
    };
    assert_eq!(
        cut(&[[1, 1], [0, 1], [1, 0], [0, 0]]),
        [[[0, 0], [0, 1], [1, 1]], [[0, 0], [1, 0], [1, 1]]]
    );
    let octagon = [
        [1, 0],
        [2, 0],
        [3, 1],
        [3, 2],
        [2, 3],
        [1, 3],
        [0, 2],
        [0, 1],
    ];
    let fan = cut(&octagon);
    assert_eq!(fan.len(), 6);
    assert!(fan.iter().all(|t| t[0] == [0, 1]), "{fan:?}");
}

#[test]
fn of_points_at_one_site_the_highest_is_kept_then_the_first() {
    let x = [0, 5, 0, 9, 5, 0, 5];
    let y = [0, 0, 0, 9, 0, 0, 0];
    let z = [-4, -1, -3, 0, -1, -3, -2];
    let scaling = scales(0.01, 0.01);
    let kept = |d: Delaunay| {
        let mut out = d.left_out().to_vec();
        out.sort_unstable();
        let mut points = d.points(0);
        points.sort_unstable();
        (d.len(), points, out)
    };
    let d = Delaunay::new([&x, &y, &z], scaling, None, &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(
        kept(d),
        (1, [1, 2, 3], vec![[0, 2], [4, 1], [5, 2], [6, 1]])
    );
    // Heights that fall as the stored numbers grow.
    let down = Scaling::new(-0.01, 0.0).unwrap();
    let d = Delaunay::new([&x, &y, &z], [scaling[0], scaling[1], down], None, &|| {
        false
    });
    assert_eq!(
        kept(d.unwrap().unwrap()),
        (1, [0, 3, 6], vec![[1, 6], [2, 0], [4, 6], [5, 0]])
    );
    // What the mask leaves out is not there.
    let mask = Mask::from_fn(7, |p| p != 2 && p != 1);
    let d = Delaunay::new([&x, &y, &z], scaling, Some(&mask), &|| false);
    assert_eq!(
        kept(d.unwrap().unwrap()),
        (1, [3, 4, 5], vec![[0, 5], [6, 4]])
    );
    let mask = Mask::from_fn(7, |p| p != 3);
    assert!(
        Delaunay::new([&x, &y, &z], scaling, Some(&mask), &|| false)
            .unwrap()
            .is_none()
    );
}

#[test]
fn scales_that_do_not_go_together_are_an_error() {
    let none: [&[i32]; 3] = [&[], &[], &[]];
    let error = Delaunay::new(none, scales(1.0, 1e-9), None, &|| false).unwrap_err();
    assert_eq!(error, Error::ScalesApart(ScalesApart { x: 1.0, y: 1e-9 }));
    let error = Error::TooManyPoints { points: 1 << 30 };
    assert_eq!(
        error.to_string(),
        "1073741824 points are too many for a triangulation, which takes 715827882"
    );
}

#[test]
fn axes_with_other_scales_are_those_of_the_coordinates() {
    // The same points with X in steps of 0.01 and Y in steps of 0.001, and with
    // an axis turned round.
    let mut r = Random(5);
    let sites = r.sites(800, 60, 60);
    let set = |d: &Delaunay| -> HashSet<[[i64; 2]; 3]> {
        (0..d.len() as u32)
            .map(|t| {
                let mut t = d.sites(t).map(|s| {
                    let [x, y] = d.plane.coordinates(s);
                    [(x * 1000.0).round() as i64, (y * 1000.0).round() as i64]
                });
                t.sort_unstable();
                t
            })
            .collect()
    };
    let want = set(&of(&sites).unwrap());
    let fine: Vec<Site> = sites.iter().map(|s| [s[0], 10 * s[1]]).collect();
    assert_eq!(set(&of_scaled(&fine, scales(0.01, 0.001)).unwrap()), want);
    let turned: Vec<Site> = sites.iter().map(|s| [-s[0], s[1]]).collect();
    assert_eq!(set(&of_scaled(&turned, scales(-0.01, 0.01)).unwrap()), want);
}

#[test]
fn sure_triangles_are_those_of_the_whole_set() {
    let mut r = Random(11);
    let (mut sure, mut lost, mut others) = (0, 0, 0);
    let mut sets = vec![
        r.sites(3000, 4000, 4000),
        r.sites(3000, 60, 60),
        r.sites(3000, 4000, 200),
        (0..3600).map(|i| [i % 60 * 25, i / 60 * 25]).collect(),
    ];
    // With a hole, whose circles are large.
    sets.push(
        r.sites(3000, 4000, 4000)
            .into_iter()
            .filter(|s| (s[0] - 1900).pow(2) + (s[1] - 1900).pow(2) > 500 * 500)
            .collect(),
    );
    for sites in sets {
        for (x, y) in [(0.01, 0.01), (0.01, 0.03)] {
            let scaling = [
                Scaling::new(x, 500_000.0).unwrap(),
                Scaling::new(y, 5_000_000.0).unwrap(),
                Scaling::new(0.01, 0.0).unwrap(),
            ];
            let whole = of_scaled(&sites, scaling).unwrap();
            let set: HashSet<[Site; 3]> = drawn(&whole).0.into_iter().collect();
            let same = |t: [Site; 3]| {
                let [a, b, c] = t;
                [[a, b, c], [b, c, a], [c, a, b]]
                    .iter()
                    .any(|t| set.contains(t))
            };
            let widest = sites.iter().map(|s| s[0]).max().unwrap();
            let (west, east) = (widest / 5, widest * 3 / 5);
            let part: Vec<Site> = sites
                .iter()
                .copied()
                .filter(|s| (west..=east).contains(&s[0]))
                .collect();
            let part = of_scaled(&part, scaling).unwrap();
            let edge = |v: i32| scaling[0].coordinate(v);
            let region = BoundingBox::new(edge(west), 4e6, edge(east), 6e6).unwrap();
            for t in 0..part.len() as u32 {
                match (part.is_sure(t, &region), same(part.sites(t))) {
                    (true, same) => {
                        assert!(same, "{:?}", part.sites(t));
                        sure += 1;
                    }
                    (false, true) => lost += 1,
                    (false, false) => others += 1,
                }
            }
        }
    }
    // Few are unsure that are the same all the same.
    assert!(sure > 8 * lost && others > 100, "{sure} {lost} {others}");
}

#[test]
fn circles_hold_their_corners_and_little_more() {
    let mut r = Random(13);
    let scaling = [
        Scaling::new(0.01, 500_000.0).unwrap(),
        Scaling::new(0.01, 5_000_000.0).unwrap(),
        Scaling::new(0.01, 0.0).unwrap(),
    ];
    // A right angle: the centre is in the middle of the long side.
    let d = of_scaled(&[[0, 0], [600, 0], [0, 800]], scaling).unwrap();
    let c = d.circle(0);
    assert!((c.x - 500_003.0).abs() < 1e-8 && (c.y - 5_000_004.0).abs() < 1e-8);
    assert!((5.01..5.0101).contains(&c.radius), "{c:?}");
    // Sure in a region that has a step more on each side, and in no smaller.
    let box_of = |short: usize| {
        let far = |side: usize| if side == short { 5.005 } else { 5.0101 };
        let (x, y) = (500_003.0, 5_000_004.0);
        BoundingBox::new(x - far(0), y - far(1), x + far(2), y + far(3)).unwrap()
    };
    assert!(d.is_sure(0, &box_of(4)));
    assert!((0..4).all(|short| !d.is_sure(0, &box_of(short))));
    for bits in [3, 8, 16, 31] {
        for _ in 0..3000 {
            let sites = [0; 3].map(|_| [0; 2].map(|_| (r.next() as i32) >> (32 - bits)));
            let Some(d) = of_scaled(&sites, scaling) else {
                continue;
            };
            let c = d.circle(0);
            for s in sites {
                let [x, y] = d.plane.coordinates(s);
                let far = (x - c.x).hypot(y - c.y);
                assert!(far <= c.radius, "{sites:?} {c:?} {far}");
            }
        }
    }
    // Two close together and one far away: the products lose nearly all that
    // they have, and the centre is off by hundreds of steps.
    for _ in 0..3000 {
        let near = [0; 2].map(|_| i32::MAX - r.below(1000));
        let sites = [
            [0; 2].map(|_| i32::MIN + r.below(1 << 30)),
            near,
            [near[0] - r.below(4), near[1] - r.below(4)],
        ];
        let Some(d) = of(&sites) else { continue };
        let c = d.circle(0);
        for s in sites {
            let [x, y] = d.plane.coordinates(s);
            assert!((x - c.x).hypot(y - c.y) <= c.radius, "{sites:?} {c:?}");
        }
    }
    // The step that is added is the longer of the two.
    for (x, y, sites) in [
        (0.01, 0.03, [[0, 0], [900, 0], [0, 400]]),
        (0.03, 0.01, [[0, 0], [300, 0], [0, 1200]]),
    ] {
        let c = of_scaled(&sites, scales(x, y)).unwrap().circle(0);
        assert!((7.53..7.5301).contains(&c.radius), "{c:?}");
    }
    // Where a step is finer than `f64` tells coordinates apart, the coordinates
    // decide what is added.
    for origin in [[9e6, 0.0], [0.0, -9e6]] {
        let [x, y] = origin.map(|o| Scaling::new(1e-9, o).unwrap());
        let d = of_scaled(&[[0, 0], [600, 0], [0, 800]], [x, y, x]).unwrap();
        assert!(d.circle(0).radius > 5e-7 + 4.0 * f64::EPSILON * 9e6);
    }
    // A circle that touches the border of the region is not sure, for a point
    // on the border can have been read by the neighbour alone.
    let d = of(&[[0, 0], [600, 0], [0, 800]]).unwrap();
    let Circle { x, y, radius } = d.circle(0);
    let ends = [x - radius, y - radius, x + radius, y + radius];
    for side in 0..4 {
        let mut far = [-99.0, -99.0, 99.0, 99.0];
        far[side] = ends[side];
        let region = |[a, b, c, d]: [f64; 4]| BoundingBox::new(a, b, c, d).unwrap();
        assert!(!d.is_sure(0, &region(far)), "{side}");
        far[side] = if side < 2 {
            ends[side].next_down()
        } else {
            ends[side].next_up()
        };
        assert!(d.is_sure(0, &region(far)), "{side}");
    }
    // Three points on nearly one line, over all the numbers.
    let d = of(&[[i32::MIN; 2], [0, 1], [i32::MAX; 2]]).unwrap();
    assert!(d.circle(0).radius > 1e15);
    let region = BoundingBox::new(-1e15, -1e15, 1e15, 1e15).unwrap();
    assert!(!d.is_sure(0, &region));
}

/// The triangles that hold a place, by all of them.
fn holding(d: &Delaunay, place: Place) -> Vec<u32> {
    let inside = |&t: &u32| {
        let [a, b, c] = d.sites(t);
        [(a, b), (b, c), (c, a)]
            .iter()
            .all(|&(p, q)| crate::plane::orient_place(p, q, place) <= 0)
    };
    (0..d.len() as u32).filter(inside).collect()
}

#[test]
fn places_are_found_in_every_triangle_that_holds_them() {
    let mut r = Random(17);
    let mut counts = HashMap::new();
    let mut all = nasty();
    // Small, so that places lie on sides and corners.
    for side in [3, 40, 1000] {
        all.extend(with_gaps(&mut r, 250, side));
    }
    for (name, sites) in all {
        let d = of(&sites).unwrap();
        let locator = Locator::new(&d, &|| false).unwrap();
        let mut near = locator.cursor();
        let mut places: Vec<Place> = (0..40)
            .map(|_| sites[r.below(sites.len() as i32) as usize].into())
            .collect();
        for _ in 0..80 {
            // On a side, half way, and somewhere in a triangle.
            let t = r.below(d.len() as i32) as u32;
            let [a, b, c] = d.sites(t).map(|s| d.plane.coordinates(s));
            let mix = |p: f64, q: f64, s: f64| [0, 1].map(|k| p * a[k] + q * b[k] + s * c[k]);
            let v = r.below(1000) as f64 / 1000.0;
            for [x, y] in [mix(0.5, 0.5, 0.0), mix(0.3, 0.7 * v, 0.7 * (1.0 - v))] {
                places.push(d.plane.place(x, y).unwrap());
            }
        }
        for (x, y) in [(-1e9, 0.0), (1e300, 1e300), (0.0, -1e9), (-0.0001, -0.0001)] {
            places.push(d.plane.place(x, y).unwrap());
        }
        for place in places {
            let want = holding(&d, place);
            *counts.entry(want.len().min(3)).or_insert(0) += 1;
            for position in [near.find(place), locator.cursor().find(place)] {
                let mut got = HashSet::new();
                let first = d.holds(position, |t| {
                    got.insert(t);
                    false
                });
                assert_eq!(first, None);
                assert_eq!(got.len(), want.len(), "{name} {place:?}");
                assert!(want.iter().all(|t| got.contains(t)), "{name} {place:?}");
                for &t in &want {
                    assert_eq!(d.holds(position, |u| u == t), Some(t));
                }
                // Of several the least by its sites, whichever way it was found.
                for keep in [|_| true, |t: u32| t % 3 != 1] {
                    let least = want.iter().copied().filter(|&t| keep(t)).min_by_key(|&t| {
                        let mut sites = d.sites(t);
                        sites.sort_unstable();
                        sites
                    });
                    assert_eq!(d.holds(position, keep), least, "{name} {place:?}");
                }
            }
        }
    }
    assert!((0..4).all(|k| counts[&k] > 50), "{counts:?}");
}

/// The work for each place is the same for sixteen times as many points, also where
/// they leave gaps, and so is that for each cell of the locator.
#[test]
fn walks_do_not_get_longer_with_more_points() {
    const CELLS: i32 = 60;
    let mut r = Random(37);
    let sizes = if cfg!(miri) {
        [200, 400]
    } else {
        [2000, 32_000]
    };
    for (k, count) in sizes.into_iter().enumerate() {
        let side = 1000 << (2 * k);
        for (name, sites) in with_gaps(&mut r, count, side) {
            let d = of(&sites).unwrap();
            let locator = Locator::new(&d, &|| false).unwrap();
            let made = locator.steps() as f64 / locator.cells() as f64;
            assert!(made < 4.0, "{name}, {count}: {made} steps for each cell");
            // The centres of the cells of a raster, row by row.
            let centre = |k: i32| (8 * side / CELLS) * (2 * k + 1) / 2;
            let place = |k: i32| Place::from([centre(k % CELLS), centre(k / CELLS)]);
            let steps = |order: &mut dyn Iterator<Item = i32>| {
                let mut cursor = locator.cursor();
                order.for_each(|k| {
                    cursor.find(place(k));
                });
                cursor.steps() as f64 / f64::from(CELLS * CELLS)
            };
            let by_row = steps(&mut (0..CELLS * CELLS));
            assert!(by_row < 3.3, "{name}, {count}: {by_row} steps");
            // In no order, for whoever asks for points. Beyond the grid, where a few points
            // far away are, only places near the last are found so fast.
            if !name.starts_with("a few") {
                let mixed = steps(&mut (0..CELLS * CELLS).map(|k| k * 1847 % (CELLS * CELLS)));
                assert!(mixed < 4.0, "{name}, {count}: {mixed} steps, mixed");
            }
        }
    }
}

/// Between two lines every triangle goes from one to the other. From cell to cell along the
/// gap a walk passes more of them the more points there are, from line to line hardly any:
/// a locator goes there the short way, whichever that is.
#[test]
fn a_gap_is_crossed_the_short_way() {
    const SIDE: i32 = 1 << 20;
    let mut r = Random(47);
    let sizes = if cfg!(miri) {
        [100, 200]
    } else {
        [2000, 32_000]
    };
    for (count, along) in sizes.into_iter().flat_map(|n| [(n, 0), (n, 1)]) {
        let sites = r
            .sites(count, SIDE, SIDE)
            .into_iter()
            .zip([0, SIDE].into_iter().cycle());
        let sites = sites.map(|(site, line)| {
            if along == 0 {
                [site[0], line]
            } else {
                [line, site[0]]
            }
        });
        let d = of(&sites.collect::<Vec<Site>>()).unwrap();
        let locator = Locator::new(&d, &|| false).unwrap();
        let made = locator.steps() as f64 / locator.cells() as f64;
        assert!(
            made < 12.0,
            "along {along}, {count}: {made} steps for each cell"
        );
    }
}

#[test]
fn values_are_those_of_the_plane_and_of_the_kept_triangles() {
    let mut r = Random(19);
    let sites = r.sites(600, 280, 280);
    let d = of(&sites).unwrap();
    let height = |p: u32| {
        let [x, y] = sites[p as usize];
        f64::from(3 * x - 2 * y) * 0.01
    };
    let locator = Locator::new(&d, &|| false).unwrap();
    let mut cursor = locator.cursor();
    let mut seen = [0; 2];
    for _ in 0..1000 {
        let [x, y] = [0; 2].map(|_| f64::from(r.below(2800)) * 0.001);
        let place = d.plane().place(x, y).unwrap();
        let position = cursor.find(place);
        let all = d.interpolate(position, place, |_| true, height);
        assert_eq!(all.is_some(), !holding(&d, place).is_empty());
        if let Some(z) = all {
            assert!((z - (3.0 * x - 2.0 * y)).abs() < 1e-6, "{x} {y} {z}");
        }
        let short = d.interpolate(position, place, |t| d.keeps(t, 0.15), height);
        assert_eq!(
            short.is_some(),
            holding(&d, place).iter().any(|&t| d.keeps(t, 0.15))
        );
        assert!(short.is_none() || short == all);
        seen[usize::from(short.is_some())] += 1;
    }
    assert!(seen[0] > 100 && seen[1] > 100, "{seen:?}");
}

#[test]
fn the_coordinates_of_a_point_give_its_value() {
    // Steps so fine that a northing in `f64` is off by thousandths of one.
    let scaling = [
        Scaling::new(1e-4, 500_000.0).unwrap(),
        Scaling::new(1e-4, 0.0).unwrap(),
        Scaling::new(0.01, 0.0).unwrap(),
    ];
    let mut r = Random(23);
    let mut sites = r.sites(2000, 1_000_000, 1_000_000);
    for s in &mut sites {
        s[1] += 2_100_000_000;
    }
    for offset in [0.0, 8_900_000.0] {
        let scaling = [scaling[0], Scaling::new(1e-4, offset).unwrap(), scaling[2]];
        let d = of_scaled(&sites, scaling).unwrap();
        let locator = Locator::new(&d, &|| false).unwrap();
        let mut cursor = locator.cursor();
        for t in 0..d.len() as u32 {
            for (p, s) in d.points(t).into_iter().zip(d.sites(t)) {
                let [x, y] = d.plane().coordinates(s);
                let place = d.plane().place(x, y).unwrap();
                let position = cursor.find(place);
                let value = d.interpolate(position, place, |_| true, f64::from);
                assert_eq!(value, Some(f64::from(p)));
            }
        }
    }
}

#[test]
fn the_memory_is_what_is_told_beforehand() {
    let mut r = Random(29);
    for n in [3, 50, 1000, 5000] {
        let mut sites = r.sites(n - 1, 1 << 20, 1 << 20);
        // Far away, and not in the extent of the grid of the locator.
        sites.push([i32::MAX; 2]);
        let d = of(&sites).unwrap();
        let points = n as u64;
        let stay = size_of_val(&d.triangles[..])
            + size_of_val(&d.sites[..])
            + size_of_val(&d.points[..])
            + size_of_val(&d.hull[..]);
        assert!(stay as u64 <= 60 * points, "{n}: {stay}");
        let hash = 4 * sweep::buckets(n) as u64;
        assert_eq!(Delaunay::memory(points), 72 * points + hash);
        let cells = 4 * Locator::new(&d, &|| false).unwrap().cells() as u64;
        let told = Locator::memory(points);
        assert!(
            cells <= told && told <= 2 * points + 4,
            "{n}: {cells} {told}"
        );
        assert!(n < 1000 || told < cells * 11 / 10, "{n}: {cells} {told}");
    }
}

#[test]
fn max_edge_and_the_border_of_what_it_keeps() {
    // Two squares of 1, 3 apart: between them long sides.
    let sites = [
        [0, 0],
        [100, 0],
        [0, 100],
        [100, 100],
        [400, 0],
        [500, 0],
        [400, 100],
        [500, 100],
    ];
    let d = of(&sites).unwrap();
    assert_eq!(d.len(), 6);
    let count = |max: f64| (0..6).filter(|&t| d.keeps(t, max)).count();
    assert_eq!(
        [count(0.0), count(2.0), count(-2.0), count(1.4), count(9.0)],
        [6, 4, 2, 0, 6]
    );
    // Longer or shorter, never as long.
    let d = of(&[[0, 0], [300, 0], [0, 400]]).unwrap();
    assert!(!d.keeps(0, 5.0) && !d.keeps(0, -5.0) && d.keeps(0, 5.01) && d.keeps(0, -4.99));

    let d = of(&sites).unwrap();
    let mut border: Vec<[u32; 2]> = d.border(|t| d.keeps(t, 2.0)).collect();
    border.sort_unstable();
    assert_eq!(
        border,
        [
            [0, 2],
            [1, 0],
            [2, 3],
            [3, 1],
            [4, 6],
            [5, 4],
            [6, 7],
            [7, 5]
        ]
    );
    for t in 0..6 {
        for n in d.neighbours(t).into_iter().flatten() {
            assert!(d.neighbours(n).contains(&Some(t)));
        }
    }
}

/// Centres of cells on the outline, and on the sides of a hole that `max_edge` leaves, are
/// in the triangles beside them: 139 cells are empty in lasR's raster too, of these points
/// (`triangulate` with 3 m and `rasterize` with 1 m, run in the reference image).
#[test]
fn a_hole_has_no_place_on_its_sides() {
    let lattice = (0..=30).flat_map(|x| (0..=25).map(move |y| [200 * x, 200 * y]));
    let is_there = |&[x, y]: &Site| !((1000..=2000).contains(&x) && (2000..=2800).contains(&y));
    let sites: Vec<Site> = lattice.filter(is_there).collect();
    let d = of(&sites).unwrap();
    let locator = Locator::new(&d, &|| false).unwrap();
    let mut cursor = locator.cursor();
    let mut is_empty = |x: i32, y: i32| {
        let position = cursor.find([100 * x, 100 * y].into());
        d.holds(position, |t| d.keeps(t, 3.0)).is_none()
    };
    let mut empty = 0;
    for x in 0..=60 {
        for y in 0..=50 {
            let is_within = (9..=21).contains(&x) && (19..=29).contains(&y);
            // The triangles in its corners have no longer side than those of the squares.
            let is_corner = [9, 21].contains(&x) && [19, 29].contains(&y);
            assert_eq!(is_empty(x, y), is_within && !is_corner, "{x} {y}");
            empty += usize::from(is_within && !is_corner);
        }
    }
    assert_eq!(empty, 139);
}

/// What the walk says of a place outside, and of those sides of the hull beyond which
/// it lies, is what each side says for itself.
#[test]
fn a_place_is_beyond_the_sides_of_the_hull_that_see_it() {
    let mut r = Random(11);
    let mut seen = [0; 2];
    for (name, sites) in nasty() {
        let Some(d) = of(&sites) else { continue };
        let hull: Vec<Site> = d.hull.iter().map(|&p| d.sites[p as usize]).collect();
        let ends: Vec<_> = (0..hull.len())
            .map(|k| [hull[k], hull[(k + 1) % hull.len()]])
            .collect();
        if ends.len() > 2000 {
            continue;
        }
        let locator = Locator::new(&d, &|| false).unwrap();
        let mut cursor = locator.cursor();
        let extent = |k: usize| {
            let of = || hull.iter().map(|s| i64::from(s[k]));
            (of().min().unwrap(), of().max().unwrap())
        };
        for one_in in [1, 3, 40, 100_000] {
            let mut is_taken: Vec<bool> = ends.iter().map(|_| r.below(one_in) == 0).collect();
            if one_in == 40 && ends.len() < 40 {
                is_taken[0] = true;
            }
            let mut each = is_taken.iter();
            let sides = d.hull_sides(|_| *each.next().unwrap());
            for _ in 0..60 {
                let [x, y] = [0, 1].map(|k| {
                    let (least, most) = extent(k);
                    let width = most - least + 3;
                    let at = least - width / 2 + (r.next() % (2 * width) as u64) as i64;
                    at.clamp(i32::MIN.into(), i32::MAX.into()) as i32
                });
                let place = Place::from([x, y]);
                let beyond = |&[a, b]: &[Site; 2]| crate::plane::orient_place(a, b, place) > 0;
                let position = cursor.find(place);
                assert_eq!(position.is_outside(), ends.iter().any(beyond), "{name}");
                let by_all = ends
                    .iter()
                    .zip(&is_taken)
                    .any(|(ends, t)| *t && beyond(ends));
                assert_eq!(d.is_beyond(position, place, &sides), by_all, "{name}");
                seen[usize::from(by_all)] += 1;
            }
        }
    }
    assert!(seen.iter().all(|&n| n > 500), "{seen:?}");
}

/// Beyond every number that can be stored too, where a cell can lie, one of the sides
/// is found.
#[test]
fn a_place_far_away_is_outside() {
    let (lo, hi) = (i32::MIN, i32::MAX);
    for sites in [[[0, 0], [5, 0], [0, 5]], [[lo, lo], [hi, lo], [0, hi]]] {
        let d = of(&sites).unwrap();
        let locator = Locator::new(&d, &|| false).unwrap();
        let sides = d.hull_sides(|_| true);
        for [x, y] in [[1e300, 0.0], [-1e300, 1e300], [3e7, -3e7], [0.0, -2.2e7]] {
            let place = d.plane().place(x, y).unwrap();
            let position = locator.cursor().find(place);
            assert!(position.is_outside() && d.is_beyond(position, place, &sides));
            assert_eq!(d.holds(position, |_| true), None);
        }
    }
}

/// A triangulation that forgets its cloud: the same triangles, by other numbers.
#[test]
fn points_can_be_named_by_themselves() {
    let sites = Random(5).sites(500, 40, 40);
    let mut d = of(&sites).unwrap();
    let (before, held) = (d.clone(), d.held());
    let places = d.renumber();
    assert!(!before.left_out().is_empty() && d.left_out().is_empty());
    for t in 0..d.len() as u32 {
        let points = d.points(t).map(|p| places[p as usize]);
        assert_eq!((points, d.sites(t)), (before.points(t), before.sites(t)));
    }
    assert!(held > d.held() && d.held() >= 60 * places.len() - 120);
}

/// While it finds triangles for the cells in a gap, a locator asks whether to stop, too:
/// after a quarter of a million steps and the walk that is on its way then.
#[test]
#[cfg_attr(miri, ignore = "too many steps")]
fn a_locator_can_be_stopped_while_it_crosses_a_gap() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    // Two lines far apart, along no axis: the most work there is.
    const SIDE: i32 = 1 << 20;
    let sites = Random(43).sites(26_000, SIDE, SIDE);
    let sites = sites.iter().zip([0, SIDE].into_iter().cycle());
    let sites: Vec<Site> = sites.map(|(&[x, _], up)| [x, x + up]).collect();
    let d = of(&sites).unwrap();
    let run = |last: usize| {
        let asked = AtomicUsize::new(0);
        let made = Locator::new(&d, &|| asked.fetch_add(1, Relaxed) >= last);
        (made.map(|locator| locator.steps()), asked.into_inner())
    };
    let (steps, asks) = run(usize::MAX);
    let steps = steps.unwrap();
    // The first time is before the triangles are given to their cells.
    let often = 1 + (steps >> 18) as usize;
    assert!(often > 1 && asks == often, "{asks} times in {steps} steps");
    for last in 0..asks {
        assert_eq!(run(last), (Err(Error::Stopped), last + 1));
    }
}

/// Told to stop at any of the times at which it asks, it ends with that error.
#[test]
fn it_can_be_stopped_wherever_it_asks() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    // Enough for two parts of all that is done part by part.
    let sites = Random(3).sites(if cfg!(miri) { 300 } else { 150_000 }, 1 << 20, 1 << 20);
    let [x, y] = [0, 1].map(|k| sites.iter().map(|s| s[k]).collect::<Vec<i32>>());
    let z = vec![0; x.len()];
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build();
    let pool = pool.unwrap();
    let run = |last: usize| {
        let asked = AtomicUsize::new(0);
        let stop = || asked.fetch_add(1, Relaxed) >= last;
        let made = pool.install(|| Delaunay::new([&x, &y, &z], scales(0.01, 0.01), None, &stop));
        (made.map(|d| d.unwrap().len()), asked.into_inner())
    };
    let (whole, asks) = run(usize::MAX);
    assert!(whole.is_ok());
    assert!(asks > if cfg!(miri) { 4 } else { 60 }, "{asks}");
    for last in (0..asks).step_by(1 + asks / 12) {
        let (made, asked) = run(last);
        assert_eq!(made, Err(Error::Stopped), "{last} of {asks}");
        // The parts that are sorted side by side may ask once more each.
        assert!(asked <= last + 8, "{asked} after {last}");
    }
    let d = Delaunay::new([&x, &y, &z], scales(0.01, 0.01), None, &|| false);
    let d = d.unwrap().unwrap();
    assert_eq!(Locator::new(&d, &|| true).unwrap_err(), Error::Stopped);
}
