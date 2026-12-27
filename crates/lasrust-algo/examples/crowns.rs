//! How long the crowns of a raster take (FX-33): trees on 2,000 by 2,000 cells, the
//! same with a rough canopy, and what no forest has: one crown over noise, which takes
//! some 20 seconds.
//!
//! ```text
//! cargo run --release -p lasrust-algo --example crowns [FILE]
//! ```
//!
//! With the name of a file, each raster is written there, with a number from 0 behind the
//! name, as `tools/reference/crown_cases.cpp` reads it, which times lasR.

use std::hint::black_box;
use std::time::Instant;

use lasrust_algo::cells::Cells;
use lasrust_algo::crowns::{NONE, Parameters, Seed, grow};
use lasrust_core::Cell;
use lasrust_core::raster::NODATA;

const SIDE: usize = 2000;

fn main() -> std::io::Result<()> {
    let mut state = 1u64;
    let mut unit = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 40) as f64 / (1u64 << 24) as f64
    };
    let path = std::env::args().nth(1);
    let default = Parameters::default();
    let wide = Parameters {
        max_cr: 1e6,
        ..default
    };
    let rasters = [
        ("trees 6 cells apart", 6, 1.0, default),
        ("trees 12 cells apart, rough", 12, 12.0, default),
        ("one crown", SIDE, 25.0, wide),
    ];
    for (n, (name, apart, rough, parameters)) in rasters.into_iter().enumerate() {
        // A tree somewhere in each square of so many cells, and the height of a cell is
        // that of the nearest of the trees around, less for each cell from it.
        let across = SIDE.div_ceil(apart);
        let tops: Vec<[f64; 3]> = (0..across * across)
            .map(|i| {
                let place = |square: usize, unit: f64| {
                    let place = ((square as f64 + unit) * apart as f64).floor();
                    place.min((SIDE - 1) as f64) + 0.5
                };
                let (x, y) = (place(i % across, unit()), place(i / across, unit()));
                [x, y, 30.0 + 10.0 * unit()]
            })
            .collect();
        let slope = 12.0 / apart as f64;
        let mut heights = vec![NODATA; SIDE * SIDE];
        for (i, height) in heights.iter_mut().enumerate() {
            let (col, row) = (i % SIDE, i / SIDE);
            let mut highest = 0.0f64;
            for r in (row / apart).saturating_sub(1)..=(row / apart + 1).min(across - 1) {
                for c in (col / apart).saturating_sub(1)..=(col / apart + 1).min(across - 1) {
                    let [x, y, top] = tops[r * across + c];
                    let far = (x - col as f64 - 0.5).hypot(y - row as f64 - 0.5);
                    highest = highest.max(top - slope * far);
                }
            }
            *height = (highest - rough * unit()) as f32;
        }
        for &[x, y, top] in &tops {
            heights[y as usize * SIDE + x as usize] = top as f32;
        }
        let seeds: Vec<Seed> = tops
            .iter()
            .map(|&[x, y, height]| Seed {
                x,
                y,
                height,
                cell: Some(Cell {
                    row: y as u32,
                    col: x as u32,
                }),
            })
            .collect();
        let centres: Vec<f64> = (0..SIDE).map(|i| i as f64 + 0.5).collect();
        let cells = Cells::new(&heights, SIDE, SIDE, NODATA).expect("a square");
        let mut least = f64::INFINITY;
        let mut in_crowns = 0;
        for _ in 0..if apart < SIDE { 5 } else { 1 } {
            let start = Instant::now();
            let crowns = grow(&cells, [&centres; 2], &seeds, &parameters, &|| false);
            let labels = black_box(crowns).expect("good parameters").labels;
            least = least.min(start.elapsed().as_secs_f64() * 1e3);
            in_crowns = labels.iter().filter(|&&label| label != NONE).count();
        }
        let trees = seeds.len();
        println!("{name}: {trees} trees, {in_crowns} cells in crowns, {least:.0} ms");

        let Some(path) = &path else { continue };
        // Y grows to the north in the file.
        let mut bytes = Vec::new();
        bytes.extend([SIDE as i32; 2].iter().flat_map(|v| v.to_le_bytes()));
        let edges = [0.0, SIDE as f64, 1.0];
        bytes.extend(edges.iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend(heights.iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend(1i32.to_le_bytes());
        let p = parameters;
        let p = [p.th_tree, p.th_seed, p.th_cr, p.max_cr];
        bytes.extend(p.iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend((trees as i32).to_le_bytes());
        let places = tops.iter().flat_map(|&[x, y, z]| [x, SIDE as f64 - y, z]);
        bytes.extend(places.flat_map(f64::to_le_bytes));
        std::fs::write(format!("{path}{n}"), bytes)?;
    }
    Ok(())
}
