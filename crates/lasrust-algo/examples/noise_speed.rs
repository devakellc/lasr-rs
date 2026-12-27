//! How long `classify_with_sor` and `classify_with_ipf` take (FX-23, FX-24)
//! beside loops over all pairs of points:
//!
//! ```sh
//! cargo run --release -p lasrust-algo --example noise_speed -- [points or file.las]
//! ```
//!
//! The file is LAS, not compressed, of up to 2³² points. `RAYON_NUM_THREADS` sets
//! the number of threads.

use std::time::Instant;

use lasrust_algo::index::Points;
use lasrust_algo::{ipf, sor};
use lasrust_core::Scaling;

/// For how many points the loops look for neighbours.
const LOOPS: usize = 20;

/// Points on 1 km of scan lines and some strays, in steps of 0.01.
fn made(n: usize) -> [Vec<i32>; 3] {
    let line = 1000;
    let column = |f: fn(usize, usize) -> i32| (0..n).map(|i| f(i % line, i / line)).collect();
    [
        column(|along, _| along as i32 * 30),
        column(|along, line| line as i32 * 30 + (along * 7 % 13) as i32),
        column(
            |along, line| match (along * 7919 + line * 104_729) % 10_007 {
                0 => 50_000,
                k => (along as i32 / 3 + line as i32 / 5) % 700 + k as i32 % 9,
            },
        ),
    ]
}

/// The columns of a file and its scale.
fn read(path: &str) -> ([Vec<i32>; 3], f64) {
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
    let scale = f64::from_le_bytes(bytes[131..139].try_into().unwrap());
    ([0, 4, 8].map(column), scale)
}

fn timed<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = run();
    println!("{what:<40} {:>8.3}", start.elapsed().as_secs_f64());
    result
}

fn main() {
    let argument = std::env::args().nth(1);
    let (columns, scale) = match argument.as_deref().map(|a| (a, a.parse())) {
        None => (made(1_000_000), 0.01),
        Some((_, Ok(points))) => (made(points), 0.01),
        Some((path, _)) => read(path),
    };
    let n = columns[0].len();
    println!(
        "{n} points, {} threads; seconds",
        rayon::current_num_threads()
    );
    let scaling = Scaling::new(scale, 0.0).unwrap();
    let points = Points::new([0, 1, 2].map(|a| &*columns[a]), [scaling; 3], None).unwrap();

    let found = timed("sor, k 8, m 6", || sor::outliers(&points, 8, 6.0));
    println!(
        "  {} found, {} bytes at most",
        found.count(),
        sor::bytes(n, n, 8, rayon::current_num_threads())
    );
    let few = timed("ipf, radius 1, n 6", || {
        ipf::isolated(&points, 1.0, 6).unwrap()
    });
    println!(
        "  {} found, {} bytes at most",
        few.count(),
        ipf::bytes(n, n)
    );

    let pairs = timed(&format!("loops over all, for {LOOPS} points"), || {
        let some = (0..n).step_by(n.div_ceil(LOOPS).max(1));
        let within = some.map(|i| {
            let square = |j: usize| {
                let along = columns.iter().map(|c| f64::from(c[i]) - f64::from(c[j]));
                along.map(|d| d * d).sum::<f64>()
            };
            let limit = 1.0 / (scale * scale);
            let mut squares: Vec<f64> = (0..n).map(square).collect();
            let within = squares.iter().filter(|&&s| s < limit).count();
            let last = 8.min(n - 1);
            squares.select_nth_unstable_by(last, f64::total_cmp);
            (
                i,
                within,
                squares[..=last].iter().map(|s| s.sqrt()).sum::<f64>(),
            )
        });
        within.collect::<Vec<_>>()
    });
    for (i, within, sum) in pairs {
        assert_eq!(few.contains(i), within <= 7);
        assert!(sum >= 0.0);
    }
}
