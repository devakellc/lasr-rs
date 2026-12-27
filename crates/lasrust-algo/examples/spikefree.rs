//! Times `spikefree`, and writes its raster.
//!
//! ```text
//! spikefree LAS RES FREEZE_DISTANCE HEIGHT_BUFFER [OUT]
//! spikefree flat SIDE STEP FREEZE_DISTANCE [SLOPE]
//! spikefree LAS RES FREEZE_DISTANCE HEIGHT_BUFFER chunks SIZE BUFFER [own]
//! ```
//!
//! `flat` is a grid of SIDE by SIDE points of one height, STEP steps of 0.01 apart, or SLOPE
//! steps of Z higher with each point, along Y and then X.
//! With `chunks`, the cells of chunks of SIZE with the points up to BUFFER beside
//! them are compared with those of the whole. With `own` the cells of the density
//! lie over the box of each chunk, as in lasR.
//!
//! LAS is an uncompressed file, OUT gets the cells as `f32`, row by row from the
//! north. `RAYON_NUM_THREADS` sets the threads.

use std::time::Instant;

use lasrust_algo::spikefree::{Parameters, Surface};
use lasrust_core::{BoundingBox, Grid, Scaling, raster::NODATA};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let number = |k: usize| args[k].parse::<f64>().expect("a number");
    if args[1] == "flat" {
        let (side, step) = (number(2) as i32, number(3) as i32);
        let slope = args.get(5).map_or(0, |_| number(5) as i32);
        let columns = [
            (0..side * side)
                .map(|k| k / side * step)
                .collect::<Vec<_>>(),
            (0..side * side).map(|k| k % side * step).collect(),
            (0..side * side).map(|k| k * slope).collect(),
        ];
        let parameters = Parameters {
            freeze_distance: number(4),
            height_buffer: 0.5,
        };
        let scaling = [Scaling::new(0.01, 0.0).unwrap(); 3];
        let start = Instant::now();
        let slices = [0, 1, 2].map(|k| &columns[k][..]);
        Surface::new(slices, scaling, None, None, parameters, &|| false).unwrap();
        println!("flat surface {:.3} s", start.elapsed().as_secs_f64());
        return;
    }
    let bytes = std::fs::read(&args[1]).expect("the file");
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let length = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let mut columns = [const { Vec::new() }; 3];
    for record in bytes[u32_at(96) as usize..].chunks_exact(length) {
        for (k, column) in columns.iter_mut().enumerate() {
            column.push(i32::from_le_bytes(record[4 * k..][..4].try_into().unwrap()));
        }
    }
    let scaling = [0, 8, 16].map(|k| Scaling::new(f64_at(131 + k), f64_at(155 + k)).unwrap());
    let end = |k: usize, of: fn(f64, f64) -> f64| {
        let values = columns[k].iter().map(|&v| scaling[k].coordinate(v));
        values.reduce(of).expect("a point")
    };
    let (min, max) = (f64::min, f64::max);
    let bbox = BoundingBox::new(end(0, min), end(1, min), end(0, max), end(1, max)).unwrap();
    let grid = Grid::aligned(&bbox, number(2)).unwrap();
    let mut cells = vec![0.0; grid.ncells() as usize];
    let parameters = Parameters {
        freeze_distance: number(3),
        height_buffer: number(4),
    };
    let start = Instant::now();
    let slices = [0, 1, 2].map(|k| &columns[k][..]);
    let surface = Surface::new(slices, scaling, None, None, parameters, &|| false).unwrap();
    let built = start.elapsed().as_secs_f64();
    surface.fill(&grid, 0..grid.nrows(), 0..grid.ncols(), &mut cells);
    println!(
        "points {} surface {built:.3} s, {} by {} cells {:.3} s, with data {}",
        columns[0].len(),
        grid.ncols(),
        grid.nrows(),
        start.elapsed().as_secs_f64() - built,
        cells.iter().filter(|&&v| v != NODATA).count()
    );
    if args.get(5).is_some_and(|a| a == "chunks") {
        let (size, buffer) = (number(6), number(7));
        // The box of the whole, unless `own` follows.
        let run = args.get(8).is_none().then_some(bbox);
        let at = |k: usize, p: usize| scaling[k].coordinate(columns[k][p]);
        let mut whole = vec![NODATA; cells.len()];
        let (west, south) = ((bbox.xmin() / size).floor(), (bbox.ymin() / size).floor());
        for i in 0..((bbox.xmax() / size).floor() - west) as usize + 1 {
            for j in 0..((bbox.ymax() / size).floor() - south) as usize + 1 {
                let (x, y) = ((west + i as f64) * size, (south + j as f64) * size);
                let kept: Vec<usize> = (0..columns[0].len())
                    .filter(|&p| {
                        let (px, py) = (at(0, p), at(1, p));
                        px >= x - buffer
                            && px < x + size + buffer
                            && py >= y - buffer
                            && py < y + size + buffer
                    })
                    .collect();
                let part = [0, 1, 2].map(|k| kept.iter().map(|&p| columns[k][p]).collect());
                let [a, b, c]: &[Vec<i32>; 3] = &part;
                let surface =
                    Surface::new([a, b, c], scaling, None, run, parameters, &|| false).unwrap();
                for (k, cell) in whole.iter_mut().enumerate() {
                    let (row, column) = (k / grid.ncols() as usize, k % grid.ncols() as usize);
                    let cx = grid.xmin() + (column as f64 + 0.5) * grid.resolution();
                    let cy = grid.ymax() - (row as f64 + 0.5) * grid.resolution();
                    if cx >= x && cx < x + size && cy >= y && cy < y + size {
                        *cell = surface.at(cx, cy).map_or(NODATA, |z| z as f32);
                    }
                }
            }
        }
        let pairs = || cells.iter().zip(&whole).map(|(a, b)| (*a, *b));
        let data = |(a, b): &(f32, f32)| *a != NODATA && *b != NODATA;
        let more = |than: f32| {
            pairs()
                .filter(data)
                .filter(move |(a, b)| (a - b).abs() > than)
        };
        println!(
            "chunks of {size} with {buffer}: data in one only {}, more than 0.001 apart {}, \
             than 0.1 {}, than 1 {}, at most {:.2}",
            pairs()
                .filter(|(a, b)| (*a == NODATA) != (*b == NODATA))
                .count(),
            more(0.001).count(),
            more(0.1).count(),
            more(1.0).count(),
            pairs()
                .filter(data)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max)
        );
    } else if let Some(out) = args.get(5) {
        let bytes: Vec<u8> = cells.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(out, bytes).expect("the output");
    }
}
