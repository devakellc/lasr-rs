//! Times the incremental triangulation, beside `tools/bench/incremental.cpp`,
//! which does the same with lasR's.
//!
//! ```text
//! incremental gen KIND N OUT           points: spread, grid, stray
//! incremental insert IN [OUT]          all points, the lowest first
//! incremental spikefree IN [OUT]       the highest first, with the rule by which
//!                                      spikefree freezes triangles (2 m, 0.5 m)
//! ```
//!
//! The first point in each square of 10 m goes before all others, as both stages
//! of lasR do it.
//!
//! IN holds X, Y and Z as `i32` with a scale of 0.01, OUT the triangles without
//! an outer corner, as the places of their points in IN, sorted.

use std::time::Instant;

use lasrust_algo::delaunay::incremental::{Incremental, Insertion, OUTER, Vertex};
use lasrust_algo::plane::{Plane, Site};
use lasrust_core::Scaling;

fn peak_mb() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("VmHWM"));
    let kb = line.and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok());
    kb.unwrap_or(f64::NAN) / 1024.0
}

fn generate(kind: &str, n: usize) -> Vec<[i32; 3]> {
    let mut state = 1u64;
    let mut below = |n: u64| {
        // SplitMix64.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n) as i32
    };
    // Two points for each square metre, or a grid of them.
    let side = (n as f64 / 2.0).sqrt() * 100.0;
    let columns = (n as f64).sqrt().ceil() as i32;
    let mut points: Vec<[i32; 3]> = (0..n as i32)
        .map(|i| match kind {
            "grid" => [i % columns * 100, i / columns * 100, below(10_000)],
            _ => [below(side as u64), below(side as u64), below(10_000)],
        })
        .collect();
    if kind == "stray" {
        points[0] = [1_000_000_000, 1_000_000_000, 0];
    }
    points
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (mode, input, output) = match args[..] {
        ["gen", kind, n, out] => {
            let points = generate(kind, n.parse().expect("a number"));
            let bytes: Vec<u8> = points
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            return std::fs::write(out, bytes).expect("the output");
        }
        [mode @ ("insert" | "spikefree"), input] => (mode, input, None),
        [mode @ ("insert" | "spikefree"), input, out] => (mode, input, Some(out)),
        _ => panic!("see the head of the source"),
    };
    let bytes = std::fs::read(input).expect("the input");
    let values: Vec<i32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| i32::from_le_bytes(b))
        .collect();
    let points = values.as_chunks::<3>().0;
    let mut order: Vec<u32> = (0..points.len() as u32).collect();
    let freezes = mode == "spikefree";
    order.sort_unstable_by_key(|&p| {
        let z = i64::from(points[p as usize][2]);
        (if freezes { -z } else { z }, p)
    });
    let mut seen = std::collections::HashSet::new();
    let (mut first, rest): (Vec<u32>, Vec<u32>) = order.iter().partition(|&&p| {
        let [x, y, _] = points[p as usize];
        seen.insert([x.div_euclid(1000), y.div_euclid(1000)])
    });
    first.extend(rest);
    let order = first;
    let scaling = Scaling::new(0.01, 0.0).expect("a scale");
    let plane = Plane::new(scaling, scaling).expect("a plane");
    let end = |of: fn(i32, i32) -> i32| {
        [0, 1].map(|k| points.iter().map(|p| p[k]).reduce(of).unwrap_or(0))
    };
    let bounds: [Site; 2] = [end(i32::min), end(i32::max)];

    let before = peak_mb();
    let start = Instant::now();
    let mut d = Incremental::new(plane, bounds, 1.0, points.len());
    // The points of the vertices.
    let mut inserted: Vec<u32> = vec![u32::MAX; OUTER as usize];
    let mut frozen = 0;
    for p in order {
        let [x, y, z] = points[p as usize];
        let site = plane.site(x, y);
        let result = if freezes {
            let Some(t) = d.locate(site) else { continue };
            if d.is_frozen(t) {
                continue;
            }
            let corners = d.corners(t);
            if !d.is_outer(t) {
                let [a, b, c] = corners.map(|v| d.site(v));
                let longest = [(a, b), (b, c), (c, a)].map(|(p, q)| plane.distance2(p, q));
                let lowest = corners.map(|v| points[inserted[v as usize] as usize][2]);
                if longest.iter().all(|&l| l <= 4.0) && lowest.iter().all(|h| h - z >= 50) {
                    d.freeze(t);
                    frozen += 1;
                    continue;
                }
            }
            d.insert_in(t, site)
        } else {
            d.insert(site)
        };
        if let Insertion::New(_) = result {
            inserted.push(p);
        }
    }
    println!(
        "vertices {} frozen {frozen} seconds {:.3} peak_mb {:.0}",
        d.vertices() - OUTER,
        start.elapsed().as_secs_f64(),
        peak_mb() - before
    );
    if let Some(out) = output {
        let of = |v: Vertex| inserted[v as usize];
        let mut triangles: Vec<[u32; 3]> = d
            .triangles()
            .filter(|&t| !d.is_outer(t))
            .map(|t| d.corners(t).map(of))
            .collect();
        triangles.iter_mut().for_each(|t| t.sort_unstable());
        triangles.sort_unstable();
        let bytes: Vec<u8> = triangles
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        std::fs::write(out, bytes).expect("the output");
    }
}
