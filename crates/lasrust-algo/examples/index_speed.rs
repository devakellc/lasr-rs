//! How long the spatial indexes take, on scan lines made by a formula or on the
//! points of a file (docs/benchmarks.md, section P3a-1):
//!
//! ```sh
//! cargo run --release -p lasrust-algo --example index_speed -- [points or file] [shuffled]
//! ```
//!
//! A file holds X, Y and Z as little-endian `i32` in steps of 0.01. `shuffled`
//! puts the points in an order without sense, as far from that of a scanner as
//! can be. The number of threads is that of `RAYON_NUM_THREADS`. Each search is
//! also done as a loop over all points, for a few of them, and must find the same.

use std::ops::ControlFlow;
use std::time::Instant;

use lasrust_algo::index::{KdTree, Partition, Points};
use lasrust_core::Scaling;
use rayon::prelude::*;

const SCALE: f64 = 0.01;
/// The point itself and ten others.
const K: usize = 11;
/// How many points are looked for with a loop over all.
const LOOPS: usize = 20;

fn main() {
    let argument = std::env::args().nth(1).unwrap_or("2000000".into());
    let mut columns = match argument.parse() {
        Ok(points) => scan_lines(points),
        Err(_) => from_file(&argument),
    };
    if std::env::args().nth(2).is_some_and(|a| a == "shuffled") {
        shuffle(&mut columns);
    }
    let [x, y, z] = columns;
    let n = x.len();
    let threads = rayon::current_num_threads();
    println!("{n} points, {threads} threads; seconds");
    let timed = |what: &str, start: Instant| {
        println!("{what:<44} {:>8.3}", start.elapsed().as_secs_f64());
    };

    let scaling = Scaling::new(SCALE, 0.0).expect("a scale");
    let space = Points::new([&x, &y, &z], [scaling; 3], None).expect("columns");
    let plane = Points::new([&x, &y], [scaling; 2], None).expect("columns");
    let start = Instant::now();
    let tree = KdTree::new(&space);
    timed("k-d tree in space, built", start);
    let start = Instant::now();
    let partition = Partition::new(&plane);
    timed("partition, built", start);
    let per_point = |bytes: u64| bytes as f64 / n as f64;
    println!(
        "bytes a point: {:.1}, {:.1} at most; to build the partition {:.1}",
        per_point(KdTree::<3>::bytes(n)),
        per_point(Partition::bytes(n)),
        per_point(Partition::bytes_to_build(n)),
    );

    let mut farthest = vec![0.0; n];
    let start = Instant::now();
    tree.for_each_point(&mut farthest, |at, _, found| {
        tree.k_nearest(at, K, found);
        found.last().map_or(0.0, |last| last.distance)
    });
    timed("10 nearest of each point", start);
    let start = Instant::now();
    let mut again = vec![0.0; n];
    again
        .par_iter_mut()
        .with_min_len(4096)
        .enumerate()
        .for_each_init(Vec::new, |found, (i, out)| {
            tree.k_nearest(&tree.at_stored([x[i], y[i], z[i]]), K, found);
            *out = found.last().map_or(0.0, |last| last.distance);
        });
    timed("the same, in the order of the points", start);
    assert_eq!(farthest, again);

    let mut within = vec![0; n];
    let start = Instant::now();
    tree.for_each_point(&mut within, |at, _, _| tree.count_within(at, 1.0, 7));
    timed("up to 7 within 1 m of each", start);
    let start = Instant::now();
    let inside: Vec<u32> = (0..n)
        .into_par_iter()
        .with_min_len(4096)
        .map(|i| {
            let mut inside = 0;
            let centre = partition.at_stored([x[i], y[i]]);
            let _ = partition.visit_circle(&centre, 0.5, |_| {
                inside += 1;
                ControlFlow::<()>::Continue(())
            });
            inside
        })
        .collect();
    timed("circles of 0.5 m around each", start);

    let start = Instant::now();
    for i in (0..n).step_by(n.div_ceil(LOOPS).max(1)) {
        let square = |from: &[i32], j: usize| (f64::from(from[i]) - f64::from(from[j])).powi(2);
        let (mut squares, mut in_circle) = (Vec::with_capacity(n), 0);
        for j in 0..n {
            let flat = square(&x, j) + square(&y, j);
            in_circle += u32::from(flat < 2500.0);
            squares.push(flat + square(&z, j));
        }
        assert_eq!(inside[i], in_circle);
        let near = squares.iter().filter(|&&s| s < 10_000.0).count();
        assert_eq!(within[i], near.min(7));
        let last = K.min(n) - 1;
        let (_, nearest, _) = squares.select_nth_unstable_by(last, f64::total_cmp);
        assert_eq!(farthest[i], nearest.sqrt() * SCALE);
    }
    timed("loops over all points, for 20 points", start);
}

fn random(state: &mut u64) -> usize {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1);
    (*state >> 33) as usize
}

fn shuffle(columns: &mut [Vec<i32>; 3]) {
    let mut state = 2;
    for i in (1..columns[0].len()).rev() {
        let other = random(&mut state) % (i + 1);
        columns.iter_mut().for_each(|column| column.swap(i, other));
    }
}

/// Lines of a scanner over rolling ground, some 20 points a square metre, a
/// quarter of them above the ground.
fn scan_lines(n: usize) -> [Vec<i32>; 3] {
    let line = ((n as f64).sqrt() as usize).max(1);
    let mut columns = [(); 3].map(|()| Vec::with_capacity(n));
    let mut state = 1;
    for i in 0..n {
        let mut noise = || (random(&mut state) % 13) as f64;
        let x = (i % line) as f64 * 22.0 + noise();
        let y = (i / line) as f64 * 22.0 + noise();
        let ground = 2000.0 * (x / 9000.0).sin() * (y / 7000.0).cos();
        let above = if i % 4 == 0 { 150.0 * noise() } else { 0.0 };
        for (column, value) in columns.iter_mut().zip([x, y, ground + above + noise()]) {
            column.push(value as i32);
        }
    }
    columns
}

fn from_file(path: &str) -> [Vec<i32>; 3] {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    [0, 4, 8].map(|at| {
        let records = bytes.as_chunks::<12>().0.iter();
        let stored = records.map(|r| i32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]));
        stored.collect()
    })
}
