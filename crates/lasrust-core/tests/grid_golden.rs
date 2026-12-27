//! Grid alignment (DM-28) and the cell of a point (DM-29) against lasR's own
//! `Grid`: `tests/golden/grid/cells.txt`, which `tools/reference/run.sh
//! grid` computes in the reference image (format in
//! `tools/reference/grid_cases.cpp`). Every aligned edge must be lasR's to the
//! bit, and every cell lasR's, -1 outside the grid.

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use std::fs;
use std::path::{Path, PathBuf};

use lasrust_core::{BoundingBox, Grid};

fn repository(parts: &[&str]) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    for part in parts {
        path.push(part);
    }
    path
}

fn number(field: &str, line: usize) -> f64 {
    field
        .parse()
        .unwrap_or_else(|e| panic!("line {line}: {field}: {e}"))
}

#[test]
fn alignment_and_cells_are_those_of_lasr_grid() {
    let path = repository(&["tests", "golden", "grid", "cells.txt"]);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut grid: Option<Grid> = None;
    let (mut grids, mut points, mut outside, mut negative, mut on_edges) = (0, 0, 0, 0, 0);
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split_ascii_whitespace().collect();
        match f[0] {
            "G" => {
                assert_eq!(f.len(), 13, "line {n}");
                let v: Vec<f64> = f[2..11].iter().map(|s| number(s, n)).collect();
                let bbox = BoundingBox::new(v[0], v[1], v[2], v[3]).unwrap();
                let g = Grid::aligned(&bbox, v[4]).unwrap();
                let edges = [g.xmin(), g.ymin(), g.xmax(), g.ymax()];
                for (got, want) in edges.iter().zip(&v[5..9]) {
                    assert_eq!(got.to_bits(), want.to_bits(), "line {n}: {got} != {want}");
                }
                assert_eq!(g.ncols().to_string(), f[11], "line {n}");
                assert_eq!(g.nrows().to_string(), f[12], "line {n}");
                grid = Some(g);
                grids += 1;
            }
            "P" => {
                assert_eq!(f.len(), 5, "line {n}");
                let g = grid.as_ref().expect("a point before any grid");
                let (x, y) = (number(f[2], n), number(f[3], n));
                let want: i64 = f[4].parse().unwrap();
                let got = g.cell(x, y).map_or(-1, |c| g.index(c) as i64);
                assert_eq!(got, want, "line {n}: ({x}, {y}) in {g:?}");
                points += 1;
                outside += usize::from(want == -1);
                negative += usize::from(x < 0.0 || y < 0.0);
                on_edges += usize::from(x == g.xmax() || y == g.ymin());
            }
            other => panic!("line {n}: unknown record {other}"),
        }
    }
    // The table covers what it claims to.
    assert_eq!((grids, points), (26, 3196));
    assert!(outside > 500, "{outside}");
    assert!(negative > 300, "{negative}");
    assert!(on_edges > 100, "{on_edges}");
}
