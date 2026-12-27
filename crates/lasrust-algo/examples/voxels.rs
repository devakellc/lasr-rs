//! How long the kernels on voxels and cells take, each beside the obvious way
//! to do the same, which keeps a map of voxels and looks at one point after the
//! other:
//!
//! ```sh
//! cargo run --release -p lasrust-algo --example voxels -- <threads> [<points or LAS file> [<name>]]
//! ```
//!
//! Without a file it makes points as a scanner does, 10 million by default: lines
//! from side to side over a square of about 20 points a square metre, some of
//! them above the ground. A file is an uncompressed one, whose coordinates are
//! read and nothing else. With a name, the kernels whose line holds it. The memory for a kernel is not measured.

use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

use lasrust_algo::sampling::{self, Choice, Extreme, Order};
use lasrust_algo::{Coordinates, Mask, isolated, sorting};
use lasrust_core::attribute::Scaling;

fn main() {
    let mut arguments = std::env::args().skip(1);
    let threads = arguments.next().map_or(1, |n| n.parse().expect("threads"));
    let (stored, scaling) = match arguments.next() {
        None => scan(10_000_000),
        Some(text) => match text.parse() {
            Ok(n) => scan(n),
            Err(_) => read(&text),
        },
    };
    let coordinates = Coordinates::new([0, 1, 2].map(|axis| &*stored[axis]), scaling);
    let points = Mask::all(coordinates.len());
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
    println!("{} points, {threads} threads", coordinates.len());
    pool.build().expect("threads").install(|| {
        kernels(&coordinates, &points);
        if threads == 1 {
            obvious(&coordinates);
        }
    });
}

fn kernels(coordinates: &Coordinates, points: &Mask) {
    let kept = |gone: Mask| points.count() - gone.count();
    let random = Order::Random(1);
    let cloud = Order::Cloud;
    for res in [0.5, 2.0] {
        let voxels = |order| kept(sampling::voxels(coordinates, points, res, order).unwrap());
        time(&format!("voxels {res} random"), || voxels(random));
        time(&format!("voxels {res} first"), || voxels(cloud));
        let pixels = || sampling::pixels(coordinates, points, res, Choice::First(random));
        time(&format!("pixels {res} random"), || kept(pixels().unwrap()));
        let grid = || sampling::grid(coordinates, points, res, Extreme::Highest);
        time(&format!("grid {res} highest"), || kept(grid().unwrap()));
        let poisson = |order| kept(sampling::poisson(coordinates, points, res, order).unwrap());
        time(&format!("poisson {res} random"), || poisson(random));
        time(&format!("poisson {res} first"), || poisson(cloud));
    }
    for res in [1.0, 5.0] {
        let few = || isolated::isolated(coordinates, points, [res; 3], 6);
        time(&format!("isolated {res}"), || few().unwrap().count());
    }
    time("sort 50", || {
        sorting::by_cells(coordinates, sorting::CELL).unwrap().len()
    });
}

fn time(name: &str, run: impl Fn() -> usize) {
    if std::env::args()
        .nth(3)
        .is_some_and(|only| !name.contains(&only))
    {
        return;
    }
    let mut best = f64::INFINITY;
    let mut result = 0;
    for _ in 0..3 {
        let start = Instant::now();
        result = black_box(run());
        best = best.min(start.elapsed().as_secs_f64());
    }
    println!("{name:<24} {:7.0} ms {result:>10}", best * 1e3);
}

/// What a map of voxels gives, one point after the other.
fn obvious(coordinates: &Coordinates) {
    let n = coordinates.len();
    let voxel = |point: usize, res: f64| coordinates.at(point).map(|v| (v / res).floor() as i64);
    for res in [0.5, 2.0] {
        time(&format!("obvious: voxels {res}"), || {
            let mut map = HashMap::new();
            (0..n).for_each(|i| {
                map.entry(voxel(i, res)).or_insert(i);
            });
            map.len()
        });
        time(&format!("obvious: poisson {res}"), || {
            let mut map = HashMap::<[i64; 3], Vec<[f64; 3]>>::new();
            let mut kept = 0;
            for i in 0..n {
                let at = coordinates.at(i);
                let [x, y, z] = voxel(i, res);
                let near = (0..27).any(|k| {
                    let around = [x + k % 3 - 1, y + k / 3 % 3 - 1, z + k / 9 - 1];
                    map.get(&around).is_some_and(|others| {
                        others.iter().any(|other| {
                            let d = [0, 1, 2].map(|i| (at[i] - other[i]) * (at[i] - other[i]));
                            d[0] + d[1] + d[2] < res * res
                        })
                    })
                });
                if !near {
                    map.entry([x, y, z]).or_default().push(at);
                    kept += 1;
                }
            }
            kept
        });
    }
}

type Cloud = ([Vec<i32>; 3], [Scaling; 3]);

fn scan(n: usize) -> Cloud {
    let side = (n as f64 / 20.0).sqrt();
    let line = (side * 4.0) as usize;
    let mut state = 1u64;
    let mut below = |n: f64| {
        state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        (state >> 33) as f64 / (1u64 << 31) as f64 * n
    };
    let mut stored = [0; 3].map(|_| Vec::with_capacity(n));
    for i in 0..n {
        let x = (i % line) as f64 * side / line as f64 + below(0.1);
        let y = i as f64 / n as f64 * side + below(0.3);
        let ground = 20.0 * (x / 90.0).sin() + 10.0 * (y / 70.0).cos();
        let above = if below(1.0) < 0.4 {
            below(25.0)
        } else {
            below(0.1)
        };
        for (stored, v) in stored.iter_mut().zip([x, y, ground + above]) {
            stored.push((v * 100.0) as i32);
        }
    }
    let scaling = [300_000.0, 5_000_000.0, 0.0].map(|offset| Scaling::new(0.01, offset));
    (stored, scaling.map(|scaling| scaling.expect("a scale")))
}

fn read(path: &str) -> Cloud {
    let las = std::fs::read(path).expect("the file");
    let short = |at: usize| usize::from(u16::from_le_bytes([las[at], las[at + 1]]));
    let word = |at: usize| i32::from_le_bytes(las[at..at + 4].try_into().unwrap());
    let double = |at: usize| f64::from_le_bytes(las[at..at + 8].try_into().unwrap());
    let records = las[word(96) as usize..].len() / short(105);
    let stored = [0, 4, 8].map(|field| {
        (0..records)
            .map(|i| word(word(96) as usize + i * short(105) + field))
            .collect()
    });
    let scaling = [131, 139, 147].map(|at| Scaling::new(double(at), double(at + 24)));
    (stored, scaling.map(|scaling| scaling.expect("a scale")))
}
