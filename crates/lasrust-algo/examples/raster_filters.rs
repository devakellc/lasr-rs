//! How long the filters of cells take on 1,000 by 1,000 cells: `focal` on random
//! ones, a tenth without data, beside the obvious loop over the window of each
//! cell, and `pit_fill` on crowns with pits:
//!
//! ```text
//! RAYON_NUM_THREADS=1 cargo run --release -p lasrust-algo --example raster_filters
//! ```
//!
//! With the name of a file, the rasters are written there for other programs:
//! columns, rows (`i32`) and the cells of both (`f32`), little-endian.

use std::hint::black_box;
use std::time::Instant;

use lasrust_algo::cells::Cells;
use lasrust_algo::focal::{Function, Window, focal};
use lasrust_algo::pit_fill::{Parameters, pit_fill};
use lasrust_core::raster::NODATA;

const SIDE: usize = 1000;

fn main() -> std::io::Result<()> {
    let mut state = 1u64;
    let mut unit = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 40) as f32 / (1u64 << 24) as f32
    };
    let values: Vec<f32> = (0..SIDE * SIDE)
        .map(|_| if unit() < 0.1 { NODATA } else { 30.0 * unit() })
        .collect();
    // Crowns of some 10 cells, one cell in 20 of them a pit.
    let canopy: Vec<f32> = (0..SIDE * SIDE)
        .map(|i| {
            let (x, y) = ((i % SIDE) as f32 / 3.0, (i / SIDE) as f32 / 3.0);
            let height = 20.0 + 0.8 * (x.sin() + y.sin());
            if unit() < 0.05 { height - 9.0 } else { height }
        })
        .collect();
    if let Some(path) = std::env::args().nth(1) {
        let mut bytes = Vec::new();
        for side in [SIDE as i32; 2] {
            bytes.extend(side.to_le_bytes());
        }
        bytes.extend(values.iter().chain(&canopy).flat_map(|v| v.to_le_bytes()));
        std::fs::write(path, bytes)?;
    }
    let cells = Cells::new(&values, SIDE, SIDE, NODATA).expect("a square");
    let canopy = Cells::new(&canopy, SIDE, SIDE, NODATA).expect("a square");

    println!("{} threads, milliseconds", rayon::current_num_threads());
    for size in [3.0, 9.0, 21.0] {
        let window = Window::new(size, 1.0).expect("a size");
        for function in [Function::Mean, Function::Max, Function::Median] {
            let fast = time(3, || focal(&cells, &window, function));
            let plain = time(1, || obvious(&values, size, function));
            println!("focal {function:?} of {size} cells: {fast:.1}, obvious {plain:.1}");
        }
    }
    let default = Parameters::default();
    let wide = Parameters::new(7, 0.1, -0.1, 5, 2).expect("sizes above 0");
    for (name, parameters) in [("default", default), ("7, 5 and 2 cells", wide)] {
        let fast = time(3, || pit_fill(&canopy, &parameters));
        println!("pit_fill, {name}: {fast:.1}");
    }
    Ok(())
}

/// The least of some runs.
fn time(runs: usize, run: impl Fn() -> Vec<f32>) -> f64 {
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            black_box(run());
            start.elapsed().as_secs_f64() * 1e3
        })
        .fold(f64::INFINITY, f64::min)
}

/// One cell after another, its values collected and reduced; one thread.
fn obvious(values: &[f32], size: f64, function: Function) -> Vec<f32> {
    let (side, reach) = (SIDE as i64, (size / 2.0) as i64);
    let mut out = vec![NODATA; values.len()];
    let mut window = Vec::new();
    for row in 0..side {
        for col in 0..side {
            window.clear();
            for r in (row - reach).max(0)..=(row + reach).min(side - 1) {
                for c in (col - reach).max(0)..=(col + reach).min(side - 1) {
                    let v = values[(r * side + c) as usize];
                    let square = ((r - row).pow(2) + (c - col).pow(2)) as f64;
                    if v != NODATA && square <= size * size / 4.0 {
                        window.push(v);
                    }
                }
            }
            if window.is_empty() {
                continue;
            }
            let n = window.len();
            out[(row * side + col) as usize] = match function {
                Function::Mean => window.iter().sum::<f32>() / n as f32,
                Function::Max => window.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                _ => {
                    window.sort_by(f32::total_cmp);
                    if n % 2 == 1 {
                        window[n / 2]
                    } else {
                        (window[n / 2 - 1] + window[n / 2]) / 2.0
                    }
                }
            };
        }
    }
    out
}
