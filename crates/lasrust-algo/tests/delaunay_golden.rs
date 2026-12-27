//! The triangulation against that of lasR's own delaunator (AL-1):
//! `tests/golden/delaunay/triangles.txt`, which `tools/reference/run.sh
//! delaunay` computes in the reference image (format in
//! `tools/reference/delaunay_cases.cpp`).

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use std::collections::BTreeSet;

use lasrust_algo::delaunay::Delaunay;
use lasrust_algo::plane::{Site, orient};
use lasrust_core::Scaling;

#[derive(Default)]
struct Set {
    name: String,
    sites: Vec<Site>,
    triangles: Vec<[usize; 3]>,
}

fn read() -> Vec<Set> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/triangles.txt"
    );
    let mut sets: Vec<Set> = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "S" {
            let name = f[1].to_string();
            sets.push(Set {
                name,
                ..Set::default()
            });
            continue;
        }
        let set = sets.last_mut().unwrap();
        match f[0] {
            "P" => set.sites.push([1, 2].map(|k| f[k].parse().unwrap())),
            "T" => set.triangles.push([1, 2, 3].map(|k| f[k].parse().unwrap())),
            tag => panic!("{tag}"),
        }
    }
    sets
}

/// Below 0 for `d` in the circle of `t`, which is clockwise, 0 on it. The
/// numbers of these sets, seen from `d`, are below 2^20.
fn circle(t: [Site; 3], d: Site) -> i128 {
    let [a, b, c] = t.map(|p| [0, 1].map(|k| i128::from(p[k] - d[k])));
    let row = |p: [i128; 2]| [p[0], p[1], p[0] * p[0] + p[1] * p[1]];
    let ([a, b, c], minor) = (
        [row(a), row(b), row(c)],
        |p: [i128; 3], q: [i128; 3], i: usize, j: usize| p[i] * q[j] - p[j] * q[i],
    );
    a[0] * minor(b, c, 1, 2) - a[1] * minor(b, c, 0, 2) + a[2] * minor(b, c, 0, 1)
}

#[test]
fn triangles_are_those_of_lasr_where_no_circle_has_a_fourth_point() {
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 3];
    let (mut alone, mut shared) = (0, 0);
    for Set {
        name,
        sites,
        triangles,
    } in read()
    {
        let x: Vec<i32> = sites.iter().map(|s| s[0]).collect();
        let y: Vec<i32> = sites.iter().map(|s| s[1]).collect();
        let d = Delaunay::new([&x, &y, &vec![0; x.len()]], scaling, None, &|| false);
        let d = d.unwrap().unwrap();
        assert_eq!(d.len(), triangles.len(), "{name}");

        let different: BTreeSet<Site> = sites.iter().copied().collect();
        // The triangles whose circle has no point but their corners.
        let mut unique = |all: Vec<[Site; 3]>| -> BTreeSet<[Site; 3]> {
            let mut unique = BTreeSet::new();
            for mut t in all {
                assert!(orient(t[0], t[1], t[2]) < 0, "{name}: {t:?}");
                let sides = different.iter().map(|&s| circle(t, s));
                let on = sides.fold(0, |on, side| {
                    assert!(side >= 0, "{name}: a point in the circle of {t:?}");
                    on + usize::from(side == 0)
                });
                if on == 3 {
                    t.sort_unstable();
                    unique.insert(t);
                    alone += 1;
                } else {
                    shared += 1;
                }
            }
            unique
        };
        let ours = unique((0..d.len() as u32).map(|t| d.sites(t)).collect());
        let theirs = unique(triangles.iter().map(|t| t.map(|p| sites[p])).collect());
        assert!(ours == theirs, "{name}");
    }
    assert_eq!((alone, shared), (4490, 858));
}
