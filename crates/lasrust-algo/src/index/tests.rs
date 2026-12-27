//! Every query against a loop over all points, on random and on nasty ones.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::ControlFlow;

use lasrust_core::{BoundingBox, Cell, Grid, Schema};

use super::tree::LOOKED_AT;
use super::*;

/// A deterministic sequence (splitmix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// From `-n` to `n`.
    fn around(&mut self, n: i32) -> i32 {
        self.below(2 * n as usize + 1) as i32 - n
    }
}

fn steps(scale: f64) -> Scaling {
    Scaling::new(scale, 0.0).unwrap()
}

type Columns = [Vec<i32>; 3];

fn columns(len: usize, mut point: impl FnMut(usize) -> [i32; 3]) -> Columns {
    let mut columns: Columns = Default::default();
    for i in 0..len {
        for (column, stored) in columns.iter_mut().zip(point(i)) {
            column.push(stored);
        }
    }
    columns
}

/// Clouds that a file can hold.
fn clouds() -> Vec<(&'static str, Columns)> {
    let mut r = Random(1);
    let mut clouds = vec![
        ("none", columns(0, |_| [0; 3])),
        ("one", columns(1, |_| [7, -3, 2])),
        ("two on a spot", columns(2, |_| [5; 3])),
        ("a leaf and one", columns(17, |i| [i as i32, 0, 0])),
        (
            "scattered",
            columns(700, |_| [0; 3].map(|_| r.around(3000))),
        ),
        // Up to 48 neighbours at the same distance, and some points twice.
        ("lattice", columns(600, |_| [0; 3].map(|_| r.around(4)))),
        ("on a spot", columns(400, |_| [i32::MIN, 0, i32::MAX])),
        ("on a line", columns(400, |i| [(i as i32 * 37) % 400, 3, 3])),
        ("on a diagonal", columns(300, |i| [(i as i32 * 7) % 150; 3])),
        (
            "over all numbers",
            columns(300, |_| [0; 3].map(|_| r.next() as i32)),
        ),
        (
            "corners",
            columns(200, |_| {
                [0; 3].map(|_| [i32::MIN, i32::MAX, 0, 1][r.below(4)])
            }),
        ),
    ];
    let mut far = 0;
    clouds.push((
        "two groups far apart",
        columns(900, |i| {
            far = if i % 2 == 0 {
                2_000_000_000
            } else {
                -2_000_000_000
            };
            [far + r.around(20), far + r.around(20), r.around(20)]
        }),
    ));
    clouds
}

/// Scales of the axes: equal, multiples, decimals that are none, negative; two
/// of them for each cloud.
fn scales(cloud: usize) -> [[f64; 3]; 2] {
    let all = [
        [0.01; 3],
        [0.1, 0.25, 0.3],
        [0.01, 0.01, 0.001],
        [0.5, -0.5, 0.25],
    ];
    [all[cloud % 4], all[(cloud + 1) % 4]]
}

/// The square of a distance in steps of the finest scale: the definition, axis
/// by axis.
fn squared<const D: usize>(scale: [f64; D], from: [f64; D], to: [i32; D]) -> f64 {
    let unit = scale.iter().fold(f64::MAX, |a, b| a.min(b.abs()));
    let mut sum = 0.0;
    for axis in 0..D {
        let ratio = scale[axis].abs() / unit;
        let ratio = if (ratio - ratio.round()).abs() < 1e-12 {
            ratio.round()
        } else {
            ratio
        };
        // Not `powi`, whose last digit differs between platforms.
        let d = (from[axis] - f64::from(to[axis])) * ratio;
        sum += d * d;
    }
    sum
}

/// All points of a mask, the nearest first and then by number: what every
/// query of a tree is a part of.
fn by_distance<const D: usize>(
    c: &[&[i32]; D],
    scale: [f64; D],
    from: [f64; D],
    kept: &Mask,
) -> Vec<(f64, u32)> {
    let mut all: Vec<_> = kept
        .iter()
        .map(|i| (squared(scale, from, c.map(|c| c[i])), i as u32))
        .collect();
    all.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    all
}

fn check_tree<const D: usize>(name: &str, c: [&[i32]; D], scale: [f64; D], mask: Option<&Mask>) {
    let mut r = Random(D as u64);
    let len = c[0].len();
    let all = Mask::all(len);
    let kept = mask.unwrap_or(&all);
    let points = Points::new(c, scale.map(steps), mask).unwrap();
    let tree = KdTree::new(&points);
    assert_eq!(tree.len(), kept.count());
    assert_eq!(tree.is_empty(), kept.count() == 0);
    let (held, said) = (tree.held(), KdTree::<D>::bytes(tree.len()));
    // A vector has room for four.
    assert!(held <= said + 48, "{name}: {held} bytes of {said}");
    let unit = scale.iter().fold(f64::MAX, |a, b| a.min(b.abs()));
    let mut found = vec![
        Neighbour {
            point: 9,
            distance: 9.0
        };
        3
    ];
    for query in 0..6 {
        // A point, a place beside one, and any place.
        let from: [f64; D] = match (query % 3, len) {
            (0 | 1, 1..) => {
                let point = r.below(len);
                c.map(|c| f64::from(c[point]) + f64::from(r.around(3)) * f64::from(query % 3) / 2.0)
            }
            _ => c.map(|_| f64::from(r.next() as i32)),
        };
        let at = At(from);
        let want = by_distance(&c, scale, from, kept);
        let same = |found: &[Neighbour], want: &[(f64, u32)], what: &str| {
            let got: Vec<_> = found.iter().map(|n| n.point).collect();
            let numbers: Vec<_> = want.iter().map(|w| w.1).collect();
            assert_eq!(got, numbers, "{name}, {scale:?}, {from:?}: {what}");
            for (found, want) in found.iter().zip(want) {
                assert_eq!(found.distance, want.0.sqrt() * unit, "{name}: {what}");
            }
        };
        let nearest: Vec<_> = tree.nearest(&at).into_iter().collect();
        same(&nearest, &want[..want.len().min(1)], "nearest");
        for k in [0, 1, 2, 11, 48, 49, 120, len, len + 5, usize::MAX] {
            tree.k_nearest(&at, k, &mut found);
            same(&found, &want[..want.len().min(k)], "k nearest");
        }
        // Radii of some points, at which these must not be found, and others.
        let radii = [0, 3, want.len() / 2].map(|i| want.get(i).map_or(1.0, |w| w.0.sqrt() * unit));
        for radius in radii.into_iter().chain([0.03, 0.5, 1e9, f64::INFINITY]) {
            let steps = whole(radius / unit);
            let inside = want.partition_point(|w| w.0 < steps * steps);
            let inside = &want[..inside];
            for k in [1, 11, 60, len] {
                tree.k_nearest_within(&at, k, radius, &mut found);
                same(&found, &inside[..inside.len().min(k)], "k nearest within");
            }
            for most in [0, 1, 5, len + 1] {
                let count = tree.count_within(&at, radius, most);
                assert_eq!(count, inside.len().min(most), "{name}: count");
            }
            tree.within(&at, radius, &mut found);
            let mut inside = inside.to_vec();
            inside.sort_by_key(|w| w.1);
            same(&found, &inside, "within");
        }
    }
}

#[test]
fn a_tree_finds_what_a_loop_over_all_points_finds() {
    let mut r = Random(2);
    for (i, (name, [x, y, z])) in clouds().into_iter().enumerate() {
        for scale in scales(i) {
            check_tree(name, [&x, &y, &z], scale, None);
            check_tree(name, [&x, &y], [scale[1], scale[2]], None);
        }
        let mask = Mask::from_fn(x.len(), |_| r.below(3) == 0);
        check_tree(name, [&x, &y, &z], [0.01; 3], Some(&mask));
        let nothing = Mask::from_fn(x.len(), |_| false);
        check_tree(name, [&x, &y], [0.01; 2], Some(&nothing));
    }
}

#[test]
fn clouds_of_every_small_size_are_whole() {
    let mut r = Random(10);
    let (mut neighbours, mut numbers) = (Vec::new(), Vec::new());
    for len in 0..150 {
        let [x, y, z] = columns(len, |_| [0; 3].map(|_| r.around(9)));
        let tree = KdTree::new(&Points::new([&x, &y, &z], [steps(1.0); 3], None).unwrap());
        let plane = Points::new([&x, &y], [steps(1.0); 2], None).unwrap();
        let partition = Partition::new(&plane);
        let every: Vec<u32> = (0..len as u32).collect();
        tree.within(&tree.at_stored([0; 3]), 1e3, &mut neighbours);
        assert!(neighbours.iter().map(|n| n.point).eq(every.iter().copied()));
        partition.in_circle(&partition.at_stored([0; 2]), 1e3, &mut numbers);
        assert_eq!(numbers, every);
        partition.in_box([-9.0; 2], [9.0; 2], &mut numbers);
        assert_eq!(numbers, every);
        for i in 0..len {
            let near = tree.nearest(&tree.at_stored([x[i], y[i], z[i]])).unwrap();
            let first = (0..len).find(|&j| (x[j], y[j], z[j]) == (x[i], y[i], z[i]));
            assert_eq!((Some(near.point as usize), near.distance), (first, 0.0));
        }
    }
}

#[test]
fn a_radius_is_open_in_decimals_too() {
    // 0.3 / 0.1 is not 3 in f64, nor is 0.3 × 0.3 what 3 × 0.1 gives squared.
    let x = [0, 3, -3, 2, 4];
    let y = [0; 5];
    let offsets = [0.0, 0.7, 12_345_678.9];
    for offset in offsets {
        let scaling = Scaling::new(0.1, offset).unwrap();
        let points = Points::new([&x, &y], [scaling; 2], None).unwrap();
        let (tree, partition) = (KdTree::new(&points), Partition::new(&points));
        let (mut found, mut numbers) = (Vec::new(), Vec::new());
        for (radius, want) in [
            (0.3, vec![0, 3]),
            (0.300001, vec![0, 1, 2, 3]),
            (0.2, vec![0]),
            (0.0, vec![]),
            (-1.0, vec![]),
            (f64::NAN, vec![]),
        ] {
            tree.within(&tree.at_stored([0, 0]), radius, &mut found);
            let got: Vec<_> = found.iter().map(|n| n.point).collect();
            assert_eq!(got, want, "{radius}");
            partition.in_circle(&partition.at_stored([0, 0]), radius, &mut numbers);
            assert_eq!(numbers, want, "{radius}");
        }
    }
}

#[test]
fn a_position_that_is_not_one_finds_nothing() {
    let x = [1, 2, 3];
    let points = Points::new([&x, &x, &x], [steps(0.001); 3], None).unwrap();
    let plane = Points::new([&x, &x], [steps(0.001); 2], None).unwrap();
    let (tree, partition) = (KdTree::new(&points), Partition::new(&plane));
    let mut found = Vec::new();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
        let at = tree.at([0.0, bad, 0.0]);
        assert_eq!(tree.nearest(&at), None);
        tree.k_nearest(&at, 2, &mut found);
        assert_eq!(found, []);
        tree.within(&at, f64::INFINITY, &mut found);
        assert_eq!(found, []);
        assert_eq!(tree.count_within(&at, f64::INFINITY, 9), 0);
        let mut numbers = vec![4];
        partition.in_circle(&partition.at([bad, 0.0]), f64::INFINITY, &mut numbers);
        assert_eq!(numbers, []);
    }
    // Far, but a position: all three are as far as f64 can tell.
    let far = tree.nearest(&tree.at([1e90, 0.0, 0.0])).unwrap();
    assert_eq!((far.point, far.distance), (0, 1e90));
    let near = tree.nearest(&tree.at([0.0029, 0.003, 0.0031])).unwrap();
    assert_eq!(near.point, 2);
}

#[test]
fn columns_that_do_not_fit_are_errors() {
    let (x, y) = ([1, 2], [1]);
    let lengths = Points::new([&x[..], &y[..]], [steps(1.0); 2], None).unwrap_err();
    assert_eq!(
        lengths.to_string(),
        "no index of columns of different lengths: 2 and 1 points"
    );
    let mask = Mask::all(3);
    let points = Points::new([&x[..], &x[..]], [steps(1.0); 2], Some(&mask));
    assert!(matches!(points, Err(Error::Lengths { found: 3, .. })));
    for coarse in [1e40, f64::MAX] {
        let scales = Points::new([&x[..], &x[..]], [steps(-1e-3), steps(coarse)], None);
        assert!(matches!(scales, Err(Error::Scales { .. })), "{coarse}");
    }
    let scales = [steps(f64::from_bits(1)); 2];
    let tree = KdTree::new(&Points::new([&x[..], &x[..]], scales, None).unwrap());
    assert_eq!(tree.nearest(&tree.at_stored([2, 2])).unwrap().point, 1);
}

#[test]
fn a_cloud_gives_its_columns_and_scales() {
    let schema = Schema::new(steps(0.5), steps(0.25), steps(2.0));
    let mut cloud = PointCloud::new(schema, 3);
    for (axis, stored) in [[0, 4, 8], [0, 0, 8], [1, 1, 0]].into_iter().enumerate() {
        match cloud.values_mut(axis) {
            lasrust_core::ValuesMut::I32(column) => column.copy_from_slice(&stored),
            other => panic!("{other:?}"),
        }
    }
    let mask = Mask::from_fn(3, |i| i > 0);
    let points = Points::of(&cloud, Some(&mask)).unwrap();
    assert_eq!(points.count(), 2);
    let nearest = KdTree::new(&points);
    let nearest = nearest.nearest(&nearest.at([0.0, 0.0, 2.0])).unwrap();
    assert_eq!((nearest.point, nearest.distance), (1, 2.0));
    let plane = Partition::new(&Points::plane(&cloud, None).unwrap());
    let mut found = Vec::new();
    plane.in_box([2.0, 0.0], [4.0, 2.0], &mut found);
    assert_eq!(found, [1, 2]);
}

/// Whether a point is in a triangle, by the areas that it makes with the edges.
fn in_triangle([a, b, c]: [[i32; 2]; 3], p: [i32; 2]) -> bool {
    let area = |a: [i32; 2], b: [i32; 2], c: [i32; 2]| {
        let [a, b, c] = [a, b, c].map(|p| p.map(i128::from));
        (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1])).abs()
    };
    let within = |axis: usize| {
        let of = [a[axis], b[axis], c[axis]];
        (*of.iter().min().unwrap()..=*of.iter().max().unwrap()).contains(&p[axis])
    };
    area(p, a, b) + area(p, b, c) + area(p, c, a) == area(a, b, c) && within(0) && within(1)
}

fn check_partition(name: &str, c: [&[i32]; 2], scale: [f64; 2], mask: Option<&Mask>) {
    let mut r = Random(3);
    let len = c[0].len();
    let all = Mask::all(len);
    let kept = mask.unwrap_or(&all);
    let scaling = scale.map(|s| Scaling::new(s, 0.3).unwrap());
    let partition = Partition::new(&Points::new(c, scaling, mask).unwrap());
    assert_eq!(partition.len(), kept.count());
    assert_eq!(partition.is_empty(), kept.count() == 0);
    assert!(
        partition.held() <= Partition::bytes(partition.len()),
        "{name}: {} of {}",
        partition.held(),
        Partition::bytes(partition.len())
    );
    let mut found = vec![5];
    let loop_over = |inside: &dyn Fn([i32; 2]) -> bool| -> Vec<u32> {
        let points = kept.iter().filter(|&i| inside(c.map(|c| c[i])));
        points.map(|i| i as u32).collect()
    };
    for query in 0..6 {
        let mut place = || -> [i32; 2] {
            if len == 0 || r.below(8) == 0 {
                return [r.next() as i32, r.next() as i32];
            }
            let point = r.below(len);
            c.map(|c| c[point].saturating_add(r.around(2)))
        };
        let corners = [place(), place(), place()];
        partition.in_triangle(corners, &mut found);
        let want = loop_over(&|p| in_triangle(corners, p));
        assert_eq!(found, want, "{name}: {corners:?}");
        // Without area, on a line and on a spot.
        let [a, b, _] = corners;
        for flat in [[a, b, a], [a; 3]] {
            partition.in_triangle(flat, &mut found);
            assert_eq!(
                found,
                loop_over(&|p| in_triangle(flat, p)),
                "{name}: {flat:?}"
            );
        }

        // Edges on the coordinates of points, which are then inside.
        let of = |p: [i32; 2]| [0, 1].map(|axis| scaling[axis].coordinate(p[axis]));
        let (a, b) = (of(a), of(b));
        let (min, max) = (
            [a[0].min(b[0]), a[1].min(b[1])],
            [a[0].max(b[0]), a[1].max(b[1])],
        );
        for (min, max) in [
            (min, max),
            (max, min),
            ([min[0].next_up(), min[1]], [max[0], max[1].next_down()]),
            ([f64::NEG_INFINITY; 2], max),
            (min, [f64::INFINITY; 2]),
            (min, [f64::NAN, max[1]]),
            ([min[0], f64::NAN], max),
        ] {
            partition.in_box(min, max, &mut found);
            let want = loop_over(&|p| {
                let p = of(p);
                (0..2).all(|axis| p[axis] >= min[axis] && p[axis] <= max[axis])
            });
            assert_eq!(found, want, "{name}: {min:?} {max:?}");
        }

        let unit = scale[0].abs().min(scale[1].abs());
        let centre = corners[query % 3].map(|v| f64::from(v) + (query % 2) as f64 / 4.0);
        for radius in [1.0, 5.0, 14.5, 300.0, 3e9, f64::INFINITY] {
            partition.in_circle(&At(centre), radius * unit, &mut found);
            let steps = whole(radius * unit / unit);
            let want = loop_over(&|p| squared(scale, centre, p) < steps * steps);
            assert_eq!(found, want, "{name}, {scale:?}: {centre:?} {radius}");
        }
    }
}

#[test]
fn a_partition_finds_what_a_loop_over_all_points_finds() {
    let mut r = Random(4);
    for (i, (name, [x, y, _])) in clouds().into_iter().enumerate() {
        for scale in scales(i) {
            check_partition(name, [&x, &y], [scale[0], scale[1]], None);
        }
        let mask = Mask::from_fn(x.len(), |_| r.below(2) == 0);
        check_partition(name, [&y, &x], [0.01, 0.02], Some(&mask));
    }
}

#[test]
fn a_partition_of_crowded_points_is_a_tree() {
    for (name, [x, y, _]) in clouds() {
        let points = Points::new([&x, &y], [steps(0.01); 2], None).unwrap();
        let crowded = ["on a spot", "two groups far apart"].contains(&name);
        assert_eq!(Partition::new(&points).is_tree(), crowded, "{name}");
    }
}

#[test]
fn a_visit_ends_when_it_is_told_to() {
    let mut r = Random(5);
    let [x, _, _] = columns(500, |_| [0; 3].map(|_| r.around(20)));
    let crowded = vec![0; 500];
    for x in [&x, &crowded] {
        let points = Points::new([x, x], [steps(1.0); 2], None).unwrap();
        let partition = Partition::new(&points);
        let mut calls = 0;
        let end = partition.visit_circle(&partition.at_stored([0, 0]), 1e3, |point| {
            calls += 1;
            if calls == 7 {
                ControlFlow::Break(point)
            } else {
                ControlFlow::Continue(())
            }
        });
        assert!(end.is_break());
        assert_eq!(calls, 7);
    }
}

/// Half of the points are on a spot, half on another that is in the box of each
/// shape and not in the shape: the time of a query may not be theirs (SX-6).
#[test]
fn a_spot_outside_a_shape_is_not_looked_at() {
    const FAR: i32 = 2_000_000_000;
    let looked_at = |query: &mut dyn FnMut()| {
        LOOKED_AT.set(0);
        query();
        LOOKED_AT.get()
    };
    // On either side, and along each axis.
    for (sx, sy) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
        let (x, y) = (80 * sx, 80 * sy);
        let mut c = [vec![0; 20_000], vec![0; 20_000]];
        c[0][..10_000].fill(x);
        c[1][..10_000].fill(y);
        // So that they are crowded in the cells of a grid.
        c.iter_mut().for_each(|c| c.push(FAR));
        let points = Points::new([&c[0], &c[1]], [steps(1.0); 2], None).unwrap();
        let partition = Partition::new(&points);
        assert!(partition.is_tree());
        let mut found = Vec::new();
        let mut some = 0;
        let looked = looked_at(&mut || {
            let _ = partition.visit_circle(&partition.at_stored([0; 2]), 100.0, |_| {
                some += 1;
                if some == 7 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
        });
        assert!(some == 7 && looked < 100, "{looked}");
        // Beside both spots: the box holds them, the shapes are empty.
        let beside = partition.at_stored([60 * sx, 20 * sy]);
        let looked = looked_at(&mut || partition.in_circle(&beside, 62.0, &mut found));
        assert!(found.is_empty() && looked < 1500, "{looked}");
        let corners = [[-10, -20], [100, 90], [100, -20]].map(|[x, y]| [x * sx, y * sy]);
        for [a, b, c] in [[0, 1, 2], [2, 1, 0]] {
            let corners = [corners[a], corners[b], corners[c]];
            let looked = looked_at(&mut || partition.in_triangle(corners, &mut found));
            assert!(found.is_empty() && looked < 1500, "{looked}");
        }
        let looked = looked_at(&mut || partition.in_box([-79.0; 2], [79.0, -1.0], &mut found));
        assert!(found.is_empty() && looked < 1500, "{looked}");
    }
}

/// A fan of thin triangles from one place to each piece of a dense line: a tree that
/// is cut along the longer axis alone looks at a part of the line for each.
#[test]
fn thin_triangles_along_a_slanted_line_look_at_few_points() {
    const N: i32 = 20_000;
    for (dx, dy) in [(2, 1), (1, 2), (-7, 1), (1, -7)] {
        let far = [dx * N, 2 * dy * N];
        let line = (0..N).map(|i| [dx * i, dy * i]).chain([far]);
        let c = [0, 1].map(|axis| line.clone().map(|p| p[axis]).collect::<Vec<_>>());
        let partition =
            Partition::new(&Points::new([&c[0], &c[1]], [steps(0.01); 2], None).unwrap());
        assert!(partition.is_tree());
        let mut found = Vec::new();
        for i in (0..N - 1).step_by(1999) {
            LOOKED_AT.set(0);
            partition.in_triangle(
                [[dx * i, dy * i], [dx * (i + 1), dy * (i + 1)], far],
                &mut found,
            );
            assert!(found.len() >= 3, "{found:?}");
            assert!(LOOKED_AT.get() < 2000, "{dx} {dy}: {}", LOOKED_AT.get());
        }
    }
}

#[test]
fn a_point_is_within_any_radius_of_itself() {
    let x = [0, 1, 2, 1];
    let points = Points::new([&x, &x], [steps(0.01); 2], None).unwrap();
    let (tree, partition) = (KdTree::new(&points), Partition::new(&points));
    let at = tree.at_stored([1, 1]);
    // The squares of most are 0 in f64.
    for radius in [1e-10, 1e-160, 1e-164, f64::MIN_POSITIVE, 5e-324] {
        assert_eq!(tree.count_within(&at, radius, 9), 2, "{radius}");
        let mut found = Vec::new();
        partition.in_circle(&at, radius, &mut found);
        assert_eq!(found, [1, 3], "{radius}");
    }
}

/// What building in a pool of some threads and a query of each point give.
fn with_threads(threads: usize, [x, y, z]: &Columns) -> (String, Vec<[u32; 3]>) {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap();
    pool.install(|| {
        let tree = KdTree::new(&Points::new([x, y, z], [steps(0.01); 3], None).unwrap());
        let partition = Partition::new(&Points::new([x, y], [steps(0.01); 2], None).unwrap());
        let groups = Groups::new(x.len(), |i| {
            (x[i] > 0).then_some(y[i].unsigned_abs().into())
        });
        let mut out = vec![[0; 3]; x.len()];
        tree.for_each_point(&mut out, |at, point, found| {
            assert_eq!(*at, tree.at_stored([x, y, z].map(|c| c[point as usize])));
            tree.k_nearest(at, 3, found);
            std::array::from_fn(|i| found[i].point)
        });
        (format!("{tree:?} {partition:?} {groups:?}"), out)
    })
}

#[test]
fn an_index_does_not_depend_on_the_number_of_threads() {
    let mut r = Random(6);
    // More than one block of every kind, and many at the same distance.
    let c = columns(9_000, |_| [0; 3].map(|_| r.around(12)));
    let one = with_threads(1, &c);
    assert!(one == with_threads(4, &c));
    let [x, y, z] = &c;
    let all = Mask::all(x.len());
    for (i, got) in one.1.iter().enumerate().step_by(501) {
        let from = [x, y, z].map(|c| f64::from(c[i]));
        let want = by_distance(&[x, y, z], [0.01; 3], from, &all);
        assert_eq!(got.map(|p| p), [want[0].1, want[1].1, want[2].1]);
    }
}

#[test]
fn values_are_put_at_the_points_of_the_index_alone() {
    let mut r = Random(7);
    let [x, y, _] = columns(10_000, |_| [0; 3].map(|_| r.around(50)));
    let mask = Mask::from_fn(x.len(), |i| i % 3 == 1);
    let tree = KdTree::new(&Points::new([&x, &y], [steps(1.0); 2], Some(&mask)).unwrap());
    let mut out = vec![u32::MAX; x.len()];
    tree.for_each_point(&mut out, |_, point, _| point);
    for (i, &value) in out.iter().enumerate() {
        assert_eq!(value, if i % 3 == 1 { i as u32 } else { u32::MAX });
    }
}

#[test]
fn groups_are_the_points_of_each_key() {
    let mut r = Random(8);
    for len in [0, 1, 5_000] {
        let keys: Vec<Option<u64>> = (0..len)
            .map(|_| match r.below(40) {
                0 => None,
                1 => Some(u64::MAX),
                key => Some(key as u64),
            })
            .collect();
        let mut want: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
        for (i, key) in keys.iter().enumerate() {
            if let Some(key) = key {
                want.entry(*key).or_default().push(i as u32);
            }
        }
        let groups = Groups::new(len, |i| keys[i]);
        assert_eq!(groups.len(), want.len());
        assert_eq!(groups.is_empty(), want.is_empty());
        for (i, (key, points)) in want.iter().enumerate() {
            assert_eq!(groups.group(i), (*key, points.as_slice()));
            assert_eq!(groups.get(*key), points);
        }
        assert_eq!(groups.get(1), []);
    }
}

#[test]
fn groups_of_cells_are_the_points_of_a_raster() {
    let mut r = Random(9);
    // Steps of half a cell: many points are on the lines, some outside.
    let [x, y, _] = columns(800, |_| [0; 3].map(|_| r.around(12)));
    let scaling = Scaling::new(0.5, 100.0).unwrap();
    let mask = Mask::from_fn(x.len(), |i| i % 5 > 0);
    let points = Points::new([&x, &y], [scaling; 2], Some(&mask)).unwrap();
    let grid = Grid::aligned(&BoundingBox::new(97.0, 95.0, 105.0, 104.0).unwrap(), 1.0).unwrap();
    let groups = Groups::of_cells(&points, &grid);
    let mut total = 0;
    for row in 0..grid.nrows() {
        for col in 0..grid.ncols() {
            let cell = Cell { row, col };
            let want: Vec<u32> = (0..x.len())
                .filter(|&i| i % 5 > 0)
                .filter(|&i| {
                    grid.cell(scaling.coordinate(x[i]), scaling.coordinate(y[i])) == Some(cell)
                })
                .map(|i| i as u32)
                .collect();
            assert_eq!(groups.cell(cell), want, "{cell:?}");
            total += want.len();
        }
    }
    assert!(total > 300 && total < mask.count(), "{total}");
    for i in 0..groups.len() {
        let (key, points) = groups.group(i);
        let first = points[0] as usize;
        let cell = grid.cell(scaling.coordinate(x[first]), scaling.coordinate(y[first]));
        assert_eq!(Some(Groups::cell_of(key)), cell);
    }
    let in_groups = (0..groups.len()).map(|i| groups.group(i).1.len());
    assert_eq!(in_groups.sum::<usize>(), total);
    for i in 1..groups.len() {
        let [a, b] = [i - 1, i].map(|i| Groups::cell_of(groups.group(i).0));
        assert_eq!((a.row, a.col).cmp(&(b.row, b.col)), Ordering::Less);
    }
}

/// A tree is stopped at whichever question, and is that of [`KdTree::new`] when it is not.
#[test]
fn a_tree_can_be_stopped() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut r = Random(8);
    let [x, y, _] = columns(2000, |_| [0; 3].map(|_| r.around(3000)));
    let points = Points::new([&x, &y], [steps(0.01); 2], None).unwrap();
    let asked = AtomicUsize::new(0);
    let until = |last: usize| {
        asked.store(0, Ordering::Relaxed);
        KdTree::new_unless(&points, &|| asked.fetch_add(1, Ordering::Relaxed) >= last)
    };
    let (tree, whole) = (until(usize::MAX).unwrap(), KdTree::new(&points));
    let questions = asked.load(Ordering::Relaxed);
    assert!(questions > 30, "{questions}");
    for i in 0..x.len() {
        let of = |tree: &KdTree<2>| {
            let near = tree.nearest(&tree.at_stored([x[i] + 1, y[i]])).unwrap();
            (near.point, near.distance)
        };
        assert_eq!(of(&tree), of(&whole));
    }
    for last in 0..questions {
        assert!(until(last).is_none(), "{last}");
    }
}
