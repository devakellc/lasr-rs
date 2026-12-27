//! The tops of points and of cells (FX-30 to FX-32) against those that lasR's
//! `local_maximum` finds (`tests/golden/tops`, made by `tools/reference/tops.py`), and
//! the memory that the work says it takes (EN-13).

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use lasrust_algo::cells::Cells;
use lasrust_algo::tops::{Tops, Windows};
use lasrust_core::raster::NODATA;
use lasrust_core::{BoundingBox, Grid, Scaling};

fn repository(parts: &[&str]) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    parts.iter().fold(root, |path, part| path.join(part))
}

/// The stored X, Y and Z of an uncompressed file, and what they mean.
fn read_las(path: &Path) -> ([Vec<i32>; 3], [Scaling; 3]) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let size = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let start = u32_at(96) as usize;
    let column = |field| {
        let points = (0..u32_at(107) as usize).map(|i| u32_at(start + i * size + field) as i32);
        points.collect()
    };
    let scalings = [0, 8, 16].map(|a| Scaling::new(f64_at(131 + a), f64_at(155 + a)).unwrap());
    ([0, 4, 8].map(column), scalings)
}

/// One window, or `<min>/<step>/<window>,…`.
fn windows(text: &str) -> Windows {
    let numbers =
        |text: &str| -> Vec<f64> { text.split(',').map(|v| v.parse().unwrap()).collect() };
    match text.split('/').collect::<Vec<_>>()[..] {
        [window] => Windows::fixed(window.parse().unwrap()).unwrap(),
        [min, step, table] => {
            Windows::table(numbers(min)[0], numbers(step)[0], numbers(table)).unwrap()
        }
        _ => panic!("{text}"),
    }
}

/// How many tops lasR has and how many of them are found here, for each line of a file
/// of `tests/golden/tops`.
///
/// Every one that is found is one of lasR's, or of a cell that lasR does not write since
/// its centre is outside the box of the points (V383), which are a third number. Every
/// other one of lasR's has an equal height before it in its window (V380).
fn compare(name: &str, path: &Path) -> Vec<[usize; 3]> {
    let (stored, scalings) = read_las(path);
    let coordinate = |axis: usize, point: usize| scalings[axis].coordinate(stored[axis][point]);
    let golden = repository(&["tests", "golden", "tops", &format!("{name}.txt")]);
    let text = fs::read_to_string(&golden).unwrap_or_else(|e| panic!("{}: {e}", golden.display()));
    let lines = text.lines().filter(|line| !line.starts_with('#'));
    lines
        .map(|line| {
            let [kind, height, window, found] = line.split(' ').collect::<Vec<_>>()[..] else {
                panic!("{line}");
            };
            let tops = Tops {
                min_height: height.parse().unwrap(),
                windows: windows(window),
            };
            // The places of what may be a top, with their heights, and lasR's tops.
            let places: Vec<[f64; 3]>;
            let theirs: BTreeSet<usize>;
            let ours: BTreeSet<usize>;
            let mut unwritten = 0;
            if kind == "points" {
                places = (0..stored[0].len())
                    .map(|p| [0, 1, 2].map(|axis| coordinate(axis, p)))
                    .collect();
                theirs = found.split(',').map(|p| p.parse().unwrap()).collect();
                let columns = [&*stored[0], &stored[1]];
                let plane = [scalings[0], scalings[1]];
                let found = tops.of_points(columns, plane, None, |p| places[p][2]);
                ours = found.unwrap().iter().collect();
            } else {
                let ends = [0, 1].map(|axis| {
                    let all = (0..stored[0].len()).map(|p| coordinate(axis, p));
                    all.fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], v| {
                        [v.min(low), v.max(high)]
                    })
                });
                let [[west, east], [south, north]] = ends;
                let bbox = BoundingBox::new(west, south, east, north).unwrap();
                let grid = Grid::aligned(&bbox, 1.0).unwrap();
                let mut cells = vec![NODATA; grid.ncells() as usize];
                for p in 0..stored[0].len() {
                    let cell = grid.cell(coordinate(0, p), coordinate(1, p)).unwrap();
                    let cell = &mut cells[grid.index(cell) as usize];
                    *cell = cell.max(coordinate(2, p) as f32);
                }
                let (ncols, nrows) = (grid.ncols() as usize, grid.nrows() as usize);
                let centre = |cell: usize| {
                    [
                        grid.xmin() + (cell % ncols) as f64 + 0.5,
                        grid.ymax() - (cell / ncols) as f64 - 0.5,
                    ]
                };
                places = (0..cells.len())
                    .map(|cell| [centre(cell)[0], centre(cell)[1], f64::from(cells[cell])])
                    .collect();
                theirs = found
                    .split(',')
                    .map(|top| {
                        let top: Vec<f64> = top.split('/').map(|v| v.parse().unwrap()).collect();
                        let cell = (grid.ymax() - top[1]).floor() as usize * ncols
                            + (top[0] - grid.xmin()).floor() as usize;
                        assert_eq!(places[cell][..2], top[..2], "{name}, {top:?}");
                        // In a file of centimetres.
                        assert!((places[cell][2] - top[2]).abs() < 2e-3, "{name}, {top:?}");
                        cell
                    })
                    .collect();
                let raster = Cells::new(&cells, ncols, nrows, NODATA).unwrap();
                let found = tops.of_cells(&raster, [1.0; 2]).unwrap();
                let inside = |&cell: &usize| {
                    let [x, y] = centre(cell);
                    x >= west && x <= east && y >= south && y <= north
                };
                let (written, not): (Vec<_>, Vec<_>) = found.iter().partition(inside);
                ours = written.into_iter().collect();
                unwritten = not.len();
            }

            let what = format!("{name}, {line:.30}");
            assert!(
                ours.is_subset(&theirs),
                "{what}: {:?}",
                ours.difference(&theirs)
            );
            for &top in theirs.difference(&ours) {
                let [x, y, z] = places[top];
                let radius = tops.windows.at(z) / 2.0;
                let before = places[..top]
                    .iter()
                    .any(|p| p[2] == z && (p[0] - x).hypot(p[1] - y) < radius);
                assert!(before, "{what}: {top}");
            }
            [theirs.len(), ours.len(), unwritten]
        })
        .collect()
}

#[test]
fn small_fixtures_have_the_tops_of_lasr() {
    for (name, path, numbers) in [
        (
            "Example",
            &["tests", "data", "lasr", "Example.las"][..],
            &[[5, 5, 0], [3, 3, 0]][..],
        ),
        (
            "extra_byte",
            &["tests", "data", "lasr", "extra_byte.las"],
            &[[8, 8, 0], [1, 1, 0], [1, 1, 0]],
        ),
        (
            "window",
            &["tests", "data", "synthetic", "edges", "window.las"],
            // Rows of points of one height, of which here the first is left.
            &[[4, 1, 0], [4, 1, 0], [2, 1, 0], [4, 1, 0]],
        ),
    ] {
        let found = compare(name, &repository(path));
        assert_eq!(found, numbers, "{name}");
    }
}

/// The numbers of the exit of phase 4.
#[test]
#[ignore = "needs lasR's large fixtures in LASRUST_DATA"]
fn large_fixtures_have_the_tops_of_lasr() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    for (name, numbers) in [
        (
            "MixedConifer",
            [[297, 294, 0], [177, 175, 0], [247, 245, 0], [169, 169, 0]],
        ),
        (
            "Megaplot",
            [
                [3743, 3708, 0],
                [1007, 1002, 0],
                [2262, 2239, 0],
                [946, 939, 8],
            ],
        ),
    ] {
        let found = compare(name, &data.join("lasr").join(format!("{name}.las")));
        assert_eq!(found, numbers, "{name}");
    }
}
