use std::collections::{BTreeSet, HashMap};

use lasrust_core::Scaling;
use robust::{Coord, incircle};

use super::*;
use crate::delaunay::Delaunay;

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

fn plane(x: f64, y: f64) -> Plane {
    let [x, y] = [x, y].map(|s| Scaling::new(s, 0.0).unwrap());
    Plane::new(x, y).unwrap()
}

fn empty(points: usize) -> Incremental {
    Incremental::new(plane(1.0, 1.0), [[0, 0], [100, 100]], 1.0, points)
}

fn of(sites: &[Site]) -> Incremental {
    let mut d = empty(sites.len());
    for &site in sites {
        d.insert(site);
    }
    d
}

/// The corners of a triangle, from the least on.
fn turned(mut corners: [Site; 3]) -> [Site; 3] {
    while corners[0] > corners[1] || corners[0] > corners[2] {
        corners.rotate_left(1);
    }
    corners
}

impl Incremental {
    fn sites(&self, triangle: Triangle) -> [Site; 3] {
        self.corners(triangle).map(|v| self.site(v))
    }

    fn all(&self) -> BTreeSet<([Site; 3], bool)> {
        self.triangles()
            .map(|t| (turned(self.sites(t)), self.is_frozen(t)))
            .collect()
    }
}

/// The same by an obvious method: a list of triangles, all of which are looked
/// at for each point. Those that hold the point, and those joined to them whose
/// circles hold it, are taken away, and the point is joined to the border of the
/// hole. Frozen triangles are a wall.
struct Plain {
    plane: Plane,
    faces: Vec<([Site; 3], bool)>,
}

impl Plain {
    fn new(plane: Plane) -> Self {
        let (l, h) = (i32::MIN, i32::MAX);
        let faces = [[[l, l], [l, h], [h, h]], [[l, l], [h, h], [h, l]]];
        Self {
            plane,
            faces: faces.map(|f| (f, false)).to_vec(),
        }
    }

    fn sides([a, b, c]: [Site; 3]) -> [[Site; 2]; 3] {
        [[a, b], [b, c], [c, a]]
    }

    fn holders(&self, site: Site) -> Vec<usize> {
        (0..self.faces.len())
            .filter(|&f| {
                let mut sides = Self::sides(self.faces[f].0).into_iter();
                sides.all(|[a, b]| orient(a, b, site) <= 0)
            })
            .collect()
    }

    /// `None` when it is there, else whether it was inserted.
    fn insert(&mut self, site: Site) -> Option<bool> {
        let mut hole = self.holders(site);
        if hole.iter().any(|&f| self.faces[f].0.contains(&site)) {
            return None;
        }
        if hole.iter().any(|&f| self.faces[f].1) {
            return Some(false);
        }
        let of: HashMap<[Site; 2], usize> = (0..self.faces.len())
            .flat_map(|f| Self::sides(self.faces[f].0).map(|s| (s, f)))
            .collect();
        let mut k = 0;
        while k < hole.len() {
            for [a, b] in Self::sides(self.faces[hole[k]].0) {
                if let Some(&f) = of.get(&[b, a]) {
                    let ([a, b, c], frozen) = self.faces[f];
                    if !frozen && !hole.contains(&f) && self.plane.in_circle(a, b, c, site) {
                        hole.push(f);
                    }
                }
            }
            k += 1;
        }
        let sides: Vec<[Site; 2]> = hole
            .iter()
            .flat_map(|&f| Self::sides(self.faces[f].0))
            .collect();
        let mut f = 0;
        self.faces.retain(|_| {
            f += 1;
            !hole.contains(&(f - 1))
        });
        for &[a, b] in sides.iter().filter(|&&[a, b]| !sides.contains(&[b, a])) {
            assert!(orient(site, a, b) < 0, "the hole is not seen from {site:?}");
            self.faces.push(([site, a, b], false));
        }
        Some(true)
    }

    fn all(&self) -> BTreeSet<([Site; 3], bool)> {
        self.faces.iter().map(|&(f, z)| (turned(f), z)).collect()
    }
}

/// Everything that holds for a triangulation at any time.
fn check(name: &str, d: &Incremental) {
    let n = d.vertices() as usize;
    assert_eq!(d.triangles().len(), 2 * (n - 4) + 2, "{name}");
    let mut area = 0;
    for t in d.triangles() {
        let face = d.faces[t.0 as usize];
        let sites = d.sites(t);
        let twice = -orient(sites[0], sites[1], sites[2]);
        assert!(twice > 0, "{name}: {sites:?} is not clockwise");
        area += twice;
        for k in 0..3 {
            let [a, b] = [1, 2].map(|i| face.corners[(k + i) % 3]);
            let Some(beyond) = d.faces.get(face.beyond[k] as usize) else {
                assert_eq!(face.beyond[k], NONE);
                assert!(a < OUTER && b < OUTER, "{name}: open side {a} {b}");
                continue;
            };
            let j = beyond.beyond.iter().position(|&u| u == t.0).unwrap();
            let back = [1, 2].map(|i| beyond.corners[(j + i) % 3]);
            assert_eq!(back, [b, a], "{name}");
            if !face.frozen && !beyond.frozen {
                let far = d.site(beyond.corners[j]);
                assert!(
                    !d.plane.in_circle(sites[0], sites[1], sites[2], far),
                    "{name}: {far:?} in the circle of {sites:?}"
                );
            }
        }
    }
    // Clockwise all, and as large as the square together: they do not overlap.
    let side = i128::from(u32::MAX);
    assert_eq!(area, 2 * side * side, "{name}");
    for (v, corner) in (0..).zip(&d.vertices) {
        assert!(
            d.faces[corner.triangle as usize].corners.contains(&v),
            "{name}"
        );
    }
    assert!(d.open.is_empty());
}

/// Sets that are hard in one way or another.
fn nasty() -> Vec<(&'static str, Vec<Site>)> {
    let mut r = Random(7);
    let (lo, hi) = (i32::MIN + 1, i32::MAX - 1);
    let grid = |n: i32, d: i32| (0..n * n).map(move |i| [i % n * d, i / n * d]);
    let circle = |square: i32| -> Vec<Site> {
        let r = square.isqrt();
        let all = (-r..=r).flat_map(|x| (-r..=r).map(move |y| [x, y]));
        all.filter(|[x, y]| x * x + y * y == square).collect()
    };
    let with = |mut sites: Vec<Site>, more: &[Site]| {
        sites.extend(more);
        sites
    };
    vec![
        ("none", vec![]),
        ("one", vec![[5, 5]]),
        ("grid", grid(16, 1).collect()),
        ("wide grid", grid(12, 100_000_000).collect()),
        ("circle", circle(5 * 13 * 17)),
        ("circle and centre", with(circle(5 * 13 * 17), &[[0, 0]])),
        ("line", (0..100).map(|i| [3 * i, 2 * i]).collect()),
        ("column", (0..100).map(|i| [7, i]).collect()),
        ("diagonal", (-50..50).map(|i| [i, i]).collect()),
        ("other diagonal", (-50..50).map(|i| [i, -1 - i]).collect()),
        (
            "two rows",
            (0..200).map(|_| [r.below(9000), r.below(2)]).collect(),
        ),
        ("parabola", (-80..80).map(|x| [x, x * x]).collect()),
        (
            "the numbers whole",
            with(
                (0..200)
                    .map(|_| [r.next() as i32, r.next() as i32])
                    .collect(),
                &[[lo, lo], [hi, hi], [lo, hi], [hi, lo], [0, 0], [lo, 0]],
            ),
        ),
        (
            "one corner of the numbers",
            r.sites(200, 50, 50)
                .iter()
                .map(|s| [hi - s[0], hi - s[1]])
                .collect(),
        ),
        ("sliver", vec![[lo, lo], [hi, hi], [0, 1], [1, 0], [0, 0]]),
        ("many at one site", r.sites(400, 5, 5)),
        (
            "cluster and one far away",
            with(r.sites(200, 50, 50), &[[hi, 3]]),
        ),
        ("spread", r.sites(300, 1000, 1000)),
    ]
}

#[test]
fn nasty_points_give_one_triangulation_in_any_order() {
    let mut r = Random(1);
    for (name, mut sites) in nasty() {
        let d = of(&sites);
        check(name, &d);
        let different: BTreeSet<Site> = sites.iter().copied().collect();
        assert_eq!(d.vertices() as usize, 4 + different.len(), "{name}");
        // Every circle is empty, by a predicate that this crate does not have.
        let coord = |s: Site| Coord {
            x: f64::from(s[0]),
            y: f64::from(s[1]),
        };
        for t in d.triangles() {
            let [a, b, c] = d.sites(t).map(coord);
            for v in &d.vertices {
                assert!(incircle(a, b, c, coord(v.site)) >= 0.0, "{name}");
            }
        }
        for order in 0..3 {
            match order {
                0 => sites.sort_unstable(),
                1 => sites.reverse(),
                _ => r.shuffle(&mut sites),
            }
            assert!(of(&sites).all() == d.all(), "{name}, order {order}");
        }
    }
}

#[test]
fn scales_that_differ() {
    let mut r = Random(2);
    for [x, y] in [[0.01, 0.001], [0.3, 0.7]] {
        let plane = plane(x, y);
        let sites = r.sites(150, 40, 40);
        let mut d = Incremental::new(plane, [[0, 0], [40, 40]], 0.1, 150);
        let mut plain = Plain::new(plane);
        for &site in &sites {
            d.insert(site);
            plain.insert(site);
        }
        check("scales", &d);
        assert_eq!(d.all(), plain.all());
    }
}

/// The triangles of the batch triangulation, but for those whose circles hold a
/// corner of the outer square.
#[test]
fn without_frozen_triangles_it_is_the_batch_triangulation() {
    let mut r = Random(9);
    let mut sets = nasty();
    sets.push(("dense", r.sites(3000, 60, 60)));
    sets.push(("more", r.sites(3000, 100_000, 100_000)));
    let scaling = [Scaling::new(1.0, 0.0).unwrap(); 3];
    let (mut same, mut lost) = (0, 0);
    for (name, sites) in sets {
        let d = of(&sites);
        let inner: BTreeSet<[Site; 3]> = d
            .triangles()
            .filter(|&t| !d.is_outer(t))
            .map(|t| turned(d.sites(t)))
            .collect();
        let x: Vec<i32> = sites.iter().map(|s| s[0]).collect();
        let y: Vec<i32> = sites.iter().map(|s| s[1]).collect();
        let z = vec![0; x.len()];
        let batch = Delaunay::new([&x, &y, &z], scaling, None, &|| false).unwrap();
        let all: BTreeSet<[Site; 3]> = batch
            .iter()
            .flat_map(|b| (0..b.len() as u32).map(|t| turned(b.sites(t))))
            .collect();
        let far = |[a, b, c]: [Site; 3]| (0..OUTER).any(|v| d.plane.in_circle(a, b, c, d.site(v)));
        let kept: BTreeSet<_> = all.iter().copied().filter(|&t| !far(t)).collect();
        assert!(inner == kept, "{name}");
        same += kept.len();
        lost += all.len() - kept.len();
    }
    assert!(same > 12_000 && lost > 10, "{same} {lost}");
}

/// Points and frozen triangles by chance, against the obvious method, after
/// each step.
#[test]
fn frozen_triangles_are_walls() {
    let mut r = Random(3);
    let (mut refused, mut inserted, mut split_sides) = (0, 0, 0);
    for round in 0..24 {
        let width = [6, 12, 40, 1000][round % 4];
        let freeze = [0, 3, 8][round % 3];
        let mut d = empty(100);
        let mut plain = Plain::new(d.plane);
        for _ in 0..100 {
            let site = [r.below(width), r.below(width)];
            let before = d.vertices();
            let holders = plain.holders(site).len();
            let result = match r.below(3) {
                0 => d.insert(site),
                1 => {
                    let t = d.locate(site).unwrap();
                    d.insert_in(t, site)
                }
                // Any triangle, and a number that none has.
                _ => {
                    let t = Triangle(r.below(d.triangles().len() as i32 + 1) as u32);
                    d.insert_in(t, site)
                }
            };
            match plain.insert(site) {
                None => {
                    let Insertion::Duplicate(v) = result else {
                        panic!("{result:?}")
                    };
                    assert_eq!(d.site(v), site);
                }
                Some(false) => {
                    assert_eq!(result, Insertion::Frozen);
                    refused += 1;
                }
                Some(true) => {
                    assert_eq!(result, Insertion::New(before));
                    assert_eq!(d.site(before), site);
                    inserted += 1;
                    split_sides += usize::from(holders == 2);
                }
            }
            if freeze > 0 && r.below(freeze) == 0 {
                let t = Triangle(r.below(d.triangles().len() as i32) as u32);
                let sites = turned(d.sites(t));
                d.freeze(t);
                let face = plain.faces.iter_mut().find(|f| turned(f.0) == sites);
                face.unwrap().1 = true;
            }
            assert_eq!(d.all(), plain.all());
        }
        check("frozen", &d);
    }
    assert!(
        refused > 100 && inserted > 500 && split_sides > 50,
        "{refused} {inserted} {split_sides}"
    );
}

/// What a triangle that is not frozen promises: a point in its circle is behind
/// a frozen one.
#[test]
fn points_in_a_circle_are_behind_frozen_triangles() {
    let mut r = Random(4);
    let mut hidden = 0;
    for _ in 0..20 {
        let mut d = empty(80);
        for k in 0..80 {
            d.insert([r.below(300), r.below(300)]);
            if k % 6 == 5 {
                d.freeze(Triangle(r.below(d.triangles().len() as i32) as u32));
            }
        }
        // From the middle of a triangle, in thirds of a step.
        let thirds = |s: Site| s.map(|v| 3 * i64::from(v));
        let turn = |a: [i64; 2], b: [i64; 2], c: [i64; 2]| {
            let cross = |k: usize, l: usize| i128::from(b[k] - a[k]) * i128::from(c[l] - a[l]);
            (cross(0, 1) - cross(1, 0)).signum()
        };
        for t in d.triangles().filter(|&t| !d.is_frozen(t)) {
            let [a, b, c] = d.sites(t);
            let middle = [0, 1].map(|k| i64::from(a[k]) + i64::from(b[k]) + i64::from(c[k]));
            for v in 0..d.vertices() {
                let site = d.site(v);
                if [a, b, c].contains(&site) || !d.plane.in_circle(a, b, c, site) {
                    continue;
                }
                hidden += 1;
                let to = thirds(site);
                let met = d.triangles().filter(|&u| d.is_frozen(u)).any(|u| {
                    let [p, q, s] = d.sites(u).map(thirds);
                    [(p, q), (q, s), (s, p)].iter().any(|&(p, q)| {
                        turn(middle, to, p) * turn(middle, to, q) <= 0
                            && turn(p, q, middle) * turn(p, q, to) <= 0
                    })
                });
                assert!(met, "{site:?} is seen from {:?}", [a, b, c]);
            }
        }
    }
    assert!(hidden > 50, "{hidden}");
}

#[test]
fn a_site_belongs_to_one_triangle() {
    let mut r = Random(5);
    let mut several = 0;
    for round in 0..20 {
        // A frame, so that no triangle that holds a site has an outer corner.
        let mut sites = vec![[0, 0], [0, 30], [30, 0], [30, 30]];
        sites.extend(r.sites(60, 31, 31));
        let mut d = of(&sites[..34]);
        if round % 2 == 1 {
            for _ in 0..15 {
                d.freeze(Triangle(r.below(d.triangles().len() as i32) as u32));
            }
            sites[34..].iter().for_each(|&s| _ = d.insert(s));
        }
        let mut order = sites.clone();
        r.shuffle(&mut order);
        let same = of(&order[..]);
        let whole = of(&sites);
        for x in 1..30 {
            for y in 1..30 {
                let t = d.locate([x, y]).unwrap();
                let held = d.sides([x, y], t.0);
                assert!(held.iter().all(|&s| s >= 0));
                several += usize::from(held.contains(&0));
                // A little to the right, and by far less above.
                let beside = d
                    .plane
                    .place(f64::from(x) + 1.0 / 256.0, f64::from(y) + 1.0 / 65536.0)
                    .unwrap();
                assert!(d.sides(beside, t.0).iter().all(|&s| s > 0));
                assert_eq!(d.locate_place(beside), Some(t));
                assert_eq!(d.locate_place([x, y].into()), Some(t));
                // Whatever the numbers are.
                let [a, b] = [&whole, &same].map(|d| turned(d.sites(d.locate([x, y]).unwrap())));
                assert_eq!(a, b);
            }
        }
    }
    assert!(several > 2000, "{several}");
}

#[test]
fn places_between_the_points() {
    let mut r = Random(6);
    let mut d = empty(200);
    for k in 0..200 {
        d.insert([r.below(100), r.below(100)]);
        if k % 5 == 4 {
            d.freeze(Triangle(r.below(d.triangles().len() as i32) as u32));
        }
        let at = [0; 2].map(|_| f64::from(r.below(1 << 24)) / 65536.0 - 78.0);
        let place = d.plane.place(at[0], at[1]).unwrap();
        let t = d.locate_place(place).unwrap();
        assert!(d.sides(place, t.0).iter().all(|&s| s >= 0));
    }
    // The border of the square, and beyond.
    let (lo, hi) = (i32::MIN, i32::MAX);
    for site in [[lo, 0], [hi, 0], [0, lo], [0, hi], [lo, lo], [hi, hi]] {
        assert_eq!(d.locate(site), None);
        assert_eq!(d.locate_place(site.into()), None);
        assert_eq!(d.insert(site), Insertion::Outside);
        assert_eq!(d.insert_in(Triangle(0), site), Insertion::Outside);
    }
    let far = d.plane.place(1e300, -1e300).unwrap();
    assert_eq!(d.locate_place(far), None);
    check("places", &d);
}

#[test]
fn changes_leave_out_nothing() {
    let mut r = Random(8);
    let (mut asked, mut said, mut differ) = (0, 0, 0);
    for (round, cell) in [1.0, 4.0, 100.0, f64::NAN, 1e300, -1.0, 0.0]
        .into_iter()
        .enumerate()
    {
        // The box is smaller than the points in every other round.
        let bounds = [[[0, 0], [64, 64]], [[40, 50], [10, 20]]][round % 2];
        let mut d = Incremental::new(plane(1.0, 1.0), bounds, cell, 2000);
        let probes: Vec<Site> = (-3..70)
            .flat_map(|x| (-3..70).step_by(7).map(move |y| [x, y]))
            .collect();
        let at = |d: &Incremental| -> Vec<[Site; 3]> {
            let corners = |&p: &Site| turned(d.sites(d.locate(p).unwrap()));
            probes.iter().map(corners).collect()
        };
        assert!(probes.iter().all(|&p| d.changed(p, 0)));
        for k in 0..40 {
            let (since, before) = (d.vertices(), at(&d));
            for _ in 0..1 + k % 3 {
                d.insert([r.below(64), r.below(64)]);
            }
            for ((&p, was), is) in probes.iter().zip(before).zip(at(&d)) {
                let changed = d.changed(p, since);
                assert!(changed || was == is, "{p:?}");
                if round == 0 {
                    asked += 1;
                    said += usize::from(changed);
                    differ += usize::from(was != is);
                }
            }
            assert!(probes.iter().all(|&p| !d.changed(p, d.vertices())));
        }
    }
    // With cells of a step, not more than three times what is true.
    assert!(
        said < 3 * differ && said < asked / 2,
        "{asked} {said} {differ}"
    );
}

/// What the head of the module says of slivers along the hull.
#[test]
fn slivers_along_the_hull() {
    let inside = |sites: &[Site]| {
        let d = of(sites);
        d.triangles().filter(|&t| !d.is_outer(t)).count()
    };
    let over = |l: i32| [[0, 0], [l, 0], [l / 2, 1]];
    assert_eq!(inside(&over(92_000)), 1);
    assert_eq!(inside(&over(200_000)), 0);
    // Near a corner of the numbers shorter sides lose more.
    let near = |d: i32| over(1000).map(|[x, y]| [i32::MAX - 1000 - d + x, i32::MAX - d - y]);
    assert_eq!(inside(&near(1_000_000)), 1);
    assert_eq!(inside(&near(50_000)), 0);
}

#[test]
fn memory_is_bounded_by_the_points_alone() {
    let whole = [[i32::MIN; 2], [i32::MAX; 2]];
    for bounds in [
        whole,
        [[0, 0], [0, 0]],
        [[0, 0], [i32::MAX, 0]],
        [[5, 0], [6, 9000]],
        [[0, 0], [300, 300]],
    ] {
        for points in [0, 1, 15, 16, 17, 1000, 4097, 100_000] {
            for cell in [1e-9, 1.0, 1.99, 100.0, 1e9] {
                let d = Incremental::new(plane(1.0, 1.0), bounds, cell, points);
                let bytes = d.vertices.capacity() * size_of::<Corner>()
                    + d.faces.capacity() * size_of::<Face>()
                    + d.cells.near.capacity() * 8
                    + d.cells.quarters.capacity() * 16
                    + d.cells.levels.capacity() * size_of::<Level>();
                let most = Incremental::memory(points as u64);
                assert!(
                    bytes as u64 <= most,
                    "{bounds:?} {points} {cell}: {bytes} {most}"
                );
                let sides = [0, 1].map(|k| f64::from(bounds[1][k]) - f64::from(bounds[0][k]));
                let within = Incremental::memory_within(points as u64, sides, cell);
                assert!(
                    bytes as u64 <= within && within <= most,
                    "{bounds:?} {points} {cell}: {bytes} {within}"
                );
            }
        }
    }
}

/// As many turns as there can be: the points of a curve from one end, seen from
/// a point beyond the other. `turn` itself holds the limit in debug builds.
#[test]
fn no_point_goes_in_beyond_the_limit() {
    let mut d = empty(3);
    assert_eq!(d.most, MAX_POINTS);
    // The numbers of the triangles of so many points fit.
    assert!(2 * (u64::from(MAX_POINTS) + u64::from(OUTER)) < u64::from(NONE));
    d.most = 3;
    for (vertex, site) in (4..).zip([[0, 0], [0, 90], [90, 0]]) {
        assert_eq!(d.insert(site), Insertion::New(vertex));
    }
    let before = d.all();
    let inside = d.locate([30, 30]).unwrap();
    // Inside, on a side, and in a triangle of the outer square.
    for site in [[30, 30], [45, 45], [500, 500]] {
        assert_eq!(d.insert(site), Insertion::Full);
        let triangle = d.locate(site).unwrap();
        assert_eq!(d.insert_in(triangle, site), Insertion::Full);
    }
    assert_eq!((d.vertices(), d.all()), (7, before));
    assert!(!d.changed([30, 30], 7));
    // What would not go in anyway says why.
    assert_eq!(d.insert([0, 90]), Insertion::Duplicate(5));
    assert_eq!(d.insert([i32::MAX, 0]), Insertion::Outside);
    d.freeze(inside);
    assert_eq!(d.insert([30, 30]), Insertion::Frozen);
}

#[test]
fn turning_ends() {
    let mut sites: Vec<Site> = (0..700).map(|x| [x, x * x]).collect();
    let d = of(&sites);
    check("parabola", &d);
    sites.push([-1_000_000, 200_000]);
    let e = of(&sites);
    check("parabola from outside", &e);
}

/// A place on the outline of the points, on a side or at a corner of it, is outside,
/// whatever the order of the points and the numbers of the triangles. One on a side
/// between two triangles of the points is not.
#[test]
fn a_place_on_the_outline_is_outside() {
    let mut r = Random(31);
    let (mut on_sides, mut at_corners) = (0, 0);
    for round in 0..60 {
        // A lattice, a part of one, or points at random, turned in some rounds so that
        // the outline has slanted sides with places on them.
        let mut sites: Vec<Site> = match round % 3 {
            0 => (0..5)
                .flat_map(|x| (0..4).map(move |y| [4 * x, 4 * y]))
                .collect(),
            1 => (0..24).map(|_| [4 * r.below(6), 4 * r.below(6)]).collect(),
            _ => r.sites(9, 20, 20),
        };
        if round % 2 == 1 {
            sites
                .iter_mut()
                .for_each(|[x, y]| (*x, *y) = (*x + *y, *y - *x));
        }
        r.shuffle(&mut sites);
        let d = of(&sites);
        r.shuffle(&mut sites);
        let same = of(&sites);
        for x in -2..84 {
            for y in -42..84 {
                // Each half of a step.
                let place = d
                    .plane
                    .place(f64::from(x) / 2.0, f64::from(y) / 2.0)
                    .unwrap();
                let holds = |t: Triangle| d.sides(place, t.0).iter().all(|&s| s >= 0);
                let is_outside = d.triangles().any(|t| d.is_outer(t) && holds(t));
                let found = d.locate_place(place).unwrap();
                assert!(holds(found));
                assert_eq!(d.is_outer(found), is_outside, "{x} {y} {sites:?}");
                if is_outside {
                    if d.triangles().any(|t| !d.is_outer(t) && holds(t)) {
                        let is_corner = sites.iter().any(|&site| place.is_at(site));
                        on_sides += usize::from(!is_corner);
                        at_corners += usize::from(is_corner);
                    }
                    let other = same.locate_place(place).unwrap();
                    assert!(same.is_outer(other));
                    continue;
                }
                let other = same.locate_place(place).unwrap();
                assert_eq!(turned(d.sites(found)), turned(same.sites(other)));
                if x % 2 == 0 && y % 2 == 0 {
                    assert_eq!(d.locate([x / 2, y / 2]), Some(found));
                }
            }
        }
    }
    assert!(
        on_sides > 500 && at_corners > 200,
        "{on_sides} {at_corners}"
    );
}
