//! The incremental triangulation with frozen triangles against that of lasR
//! (AL-6): `tests/golden/delaunay/frozen.txt`, which `tools/reference/run.sh
//! delaunay` computes in the reference image (format and rule in
//! `tools/reference/frozen_cases.cpp`).

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use std::collections::{BTreeMap, BTreeSet};

use lasrust_algo::delaunay::incremental::{Incremental, Insertion, OUTER};
use lasrust_algo::plane::{Plane, Site};
use lasrust_core::Scaling;

#[derive(Default)]
struct Set {
    /// The longest side and the least drop that freeze a triangle.
    side: f64,
    drop: i32,
    points: Vec<[i32; 3]>,
    /// The points of the triangles, the least first, and 1 for a frozen one.
    triangles: BTreeSet<[u32; 4]>,
}

fn read() -> BTreeMap<String, Set> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/frozen.txt"
    );
    let mut sets = BTreeMap::new();
    let mut name = String::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "S" {
            name = f[1].to_string();
        }
        let set: &mut Set = sets.entry(name.clone()).or_default();
        match f[0] {
            "S" => (set.side, set.drop) = (f[3].parse().unwrap(), f[4].parse().unwrap()),
            "P" => set.points.push([1, 2, 3].map(|k| f[k].parse().unwrap())),
            "T" => {
                _ = set
                    .triangles
                    .insert([1, 2, 3, 4].map(|k| f[k].parse().unwrap()))
            }
            tag => panic!("{tag}"),
        }
    }
    sets
}

fn triangles(set: &Set) -> BTreeSet<[u32; 4]> {
    let step = Scaling::new(1.0, 0.0).unwrap();
    let plane = Plane::new(step, step).unwrap();
    let end = |of: fn(i32, i32) -> i32| -> Site {
        [0, 1].map(|k| set.points.iter().map(|p| p[k]).reduce(of).unwrap())
    };
    let bounds = [end(i32::min), end(i32::max)];
    let mut d = Incremental::new(plane, bounds, 4000.0, set.points.len());
    let mut points = vec![u32::MAX; OUTER as usize];
    for (p, &[x, y, z]) in (0..).zip(&set.points) {
        let site = plane.site(x, y);
        let t = d.locate(site).unwrap();
        let [a, b, c] = d.corners(t).map(|v| d.site(v));
        let short = [(a, b), (b, c), (c, a)]
            .iter()
            .all(|&(p, q)| plane.distance2(p, q) <= set.side * set.side);
        let above = |v: u32| set.points[points[v as usize] as usize][2] - z >= set.drop;
        if d.is_frozen(t) {
            continue;
        }
        if short && !d.is_outer(t) && d.corners(t).into_iter().all(above) {
            d.freeze(t);
        } else if let Insertion::New(_) = d.insert_in(t, site) {
            points.push(p);
        }
    }
    let of = |t| {
        let mut corners = d.corners(t).map(|v| points[v as usize]);
        while corners[0] > corners[1] || corners[0] > corners[2] {
            corners.rotate_left(1);
        }
        let [a, b, c] = corners;
        [a, b, c, u32::from(d.is_frozen(t))]
    };
    d.triangles().filter(|&t| !d.is_outer(t)).map(of).collect()
}

#[test]
fn frozen_triangles_are_those_of_lasr() {
    for (name, set) in read().iter().filter(|(name, _)| *name != "side") {
        let ours = triangles(set);
        let frozen = |all: &BTreeSet<[u32; 4]>| all.iter().filter(|t| t[3] == 1).count();
        assert!(frozen(&ours) > 80, "{name}");
        let only = |a: &BTreeSet<[u32; 4]>, b| a.difference(b).copied().collect::<Vec<_>>();
        assert_eq!(
            only(&ours, &set.triangles),
            only(&set.triangles, &ours),
            "{name}"
        );
    }
}

/// V321: lasR splits a frozen triangle when a point on its side is found from
/// the triangle beyond.
#[test]
fn a_point_on_the_side_of_a_frozen_triangle_is_refused() {
    let set = &read()["side"];
    let frozen = [0, 1, 2, 1];
    assert!(!set.triangles.contains(&frozen));
    assert!(set.triangles.contains(&[0, 1, 5, 0]));
    let ours = triangles(set);
    assert!(ours.contains(&frozen));
    assert!(ours.iter().all(|t| !t.contains(&5)));
}
