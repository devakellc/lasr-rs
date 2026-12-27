//! How long the tops of points take (FX-30), beside a search through all points for
//! some of them:
//!
//! ```sh
//! cargo run --release -p lasrust-algo --example tops_speed -- [points or file.las]
//!     [window] [min height]
//! ```
//!
//! The file is LAS, not compressed, of up to 2³² points. `RAYON_NUM_THREADS` sets the
//! number of threads.

use std::time::Instant;

use lasrust_algo::tops::{self, Tops, Windows};
use lasrust_core::Scaling;

/// For how many points all are searched.
const LOOPS: usize = 20;

/// Crowns 6 m apart over 1 km of scan lines, in steps of 0.01.
fn made(n: usize) -> [Vec<i32>; 3] {
    let line = 1000;
    let column = |f: fn(usize, usize) -> i32| (0..n).map(|i| f(i % line, i / line)).collect();
    [
        column(|along, _| along as i32 * 30),
        column(|along, line| line as i32 * 30 + (along * 7 % 13) as i32),
        column(|along, line| {
            let from_top = |v: usize| (v as i32 % 20 - 10).pow(2);
            let tree = along / 20 * 7919 + line / 20 * 104_729;
            let below = 8 * (from_top(along) + from_top(line)) + (along * 31 % 17) as i32;
            1000 + (tree % 1009) as i32 - below
        }),
    ]
}

/// The columns of a file and the scale of each.
fn read(path: &str) -> ([Vec<i32>; 3], [f64; 3]) {
    let bytes = std::fs::read(path).expect("a file");
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let size = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let count = match u32_at(107) {
        0 => u32_at(247),
        count => count,
    };
    let start = u32_at(96) as usize;
    let column = |field| {
        let points = (0..count as usize).map(|i| u32_at(start + i * size + field) as i32);
        points.collect()
    };
    let scale = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    ([0, 4, 8].map(column), [131, 139, 147].map(scale))
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize, other| arguments.get(i).map_or(other, |v| v.parse().unwrap());
    let ([x, y, z], scales) = match arguments.first().map(|a| (a, a.parse())) {
        None => (made(1_000_000), [0.01; 3]),
        Some((_, Ok(points))) => (made(points), [0.01; 3]),
        Some((path, _)) => read(path),
    };
    let (window, min_height) = (number(1, 5.0), number(2, 2.0));
    let n = x.len();
    println!(
        "{n} points, window {window}, from {min_height}, {} threads; seconds",
        rayon::current_num_threads()
    );
    let [sx, sy, sz] = scales.map(|scale| Scaling::new(scale, 0.0).unwrap());
    let height = |p: usize| sz.coordinate(z[p]);
    let what = Tops {
        min_height,
        windows: Windows::fixed(window).unwrap(),
    };
    let start = Instant::now();
    let found = what.of_points([&x, &y], [sx, sy], None, height).unwrap();
    println!(
        "tops {:.3}: {} found, {} bytes at most",
        start.elapsed().as_secs_f64(),
        found.count(),
        tops::bytes(n, n)
    );

    let start = Instant::now();
    let limit = (window / 2.0).powi(2);
    // Half of them tops.
    let some = found
        .iter()
        .step_by(found.count().div_ceil(LOOPS / 2).max(1));
    let others = (0..n).step_by(n.div_ceil(LOOPS / 2).max(1));
    let mut looked = 0;
    for p in some.chain(others) {
        let excluded = (0..n).any(|q| {
            let dx = (f64::from(x[p]) - f64::from(x[q])) * sx.scale();
            let dy = (f64::from(y[p]) - f64::from(y[q])) * sy.scale();
            dx * dx + dy * dy < limit && (z[q] > z[p] || (z[q] == z[p] && q < p))
        });
        assert_eq!(found.contains(p), height(p) >= min_height && !excluded);
        looked += 1;
    }
    println!(
        "a search through all points {:.3} for {looked} points",
        start.elapsed().as_secs_f64()
    );
}
