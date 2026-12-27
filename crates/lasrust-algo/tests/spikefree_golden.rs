//! `spikefree` against that of lasR (ST-16): `tests/golden/delaunay/spikefree.txt`,
//! which `tools/reference/run.sh delaunay` computes in the reference image (format
//! in `tools/reference/spikefree_cases.cpp`).

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use lasrust_algo::mask::Mask;
use lasrust_algo::spikefree::{Parameters, Surface};
use lasrust_core::raster::NODATA;
use lasrust_core::{BoundingBox, Grid, Scaling};

#[derive(Default)]
struct Set {
    name: String,
    distance: f64,
    buffer: f64,
    columns: [Vec<i32>; 3],
    kept: Vec<bool>,
    rows: Vec<Vec<Option<f64>>>,
}

fn read() -> Vec<Set> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/spikefree.txt"
    );
    let mut sets: Vec<Set> = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "S" {
            sets.push(Set {
                name: f[1].to_string(),
                distance: f[3].parse().unwrap(),
                buffer: f[4].parse().unwrap(),
                ..Set::default()
            });
            continue;
        }
        let set = sets.last_mut().unwrap();
        match f[0] {
            "P" => {
                for (column, value) in set.columns.iter_mut().zip(&f[1..]) {
                    column.push(value.parse().unwrap());
                }
                set.kept.push(f[4] == "1");
            }
            "R" => set
                .rows
                .push(f[1..].iter().map(|v| v.parse().ok()).collect()),
            tag => panic!("{tag}"),
        }
    }
    sets
}

#[test]
fn every_cell_is_that_of_lasr() {
    let sets = read();
    assert_eq!(sets.len(), 6);
    let step = Scaling::new(0.001, 0.0).unwrap();
    for set in sets {
        let mut heights: Vec<i32> = set.columns[2].clone();
        heights.sort_unstable();
        heights.dedup();
        assert_eq!(heights.len(), set.kept.len(), "a height for each point");

        let mask = Mask::from_fn(set.kept.len(), |p| set.kept[p]);
        let columns = [0, 1, 2].map(|k| &set.columns[k][..]);
        let parameters = Parameters {
            freeze_distance: set.distance,
            height_buffer: set.buffer,
        };
        let surface =
            Surface::new(columns, [step; 3], Some(&mask), None, parameters, &|| false).unwrap();
        assert_eq!(surface.refused(), 0);
        let end = |k: usize, of: fn(f64, f64) -> f64| {
            let values = columns[k].iter().map(|&v| step.coordinate(v));
            values.reduce(of).unwrap()
        };
        // The cells of the file begin and end at the whole numbers around the points,
        // where a grid of points on such a number would have one cell more.
        let bbox = BoundingBox::new(
            end(0, f64::min).floor() + 0.5,
            end(1, f64::min).floor() + 0.5,
            end(0, f64::max).ceil() - 0.5,
            end(1, f64::max).ceil() - 0.5,
        );
        let grid = Grid::aligned(&bbox.unwrap(), 1.0).unwrap();
        assert_eq!(grid.nrows() as usize, set.rows.len());
        let mut cells = vec![0.0; grid.ncells() as usize];
        surface.fill(&grid, 0..grid.nrows(), 0..grid.ncols(), &mut cells);
        let mut data = 0;
        for (row, (cells, expected)) in cells
            .chunks_exact(grid.ncols() as usize)
            .zip(&set.rows)
            .enumerate()
        {
            assert_eq!(cells.len(), expected.len());
            for (column, (&cell, expected)) in cells.iter().zip(expected).enumerate() {
                let name = &set.name;
                match *expected {
                    // The file has six decimals.
                    Some(z) => {
                        assert!(
                            (f64::from(cell) - z).abs() <= 1e-6 + 1e-5 * z.abs(),
                            "{name}: {cell}, not {z}, in row {row}, column {column}"
                        );
                        data += 1;
                    }
                    None => assert_eq!(cell, NODATA, "{name}: row {row}, column {column}"),
                }
            }
        }
        assert!(data * 3 > cells.len() * 2, "{}: {data} cells", set.name);
    }
}
