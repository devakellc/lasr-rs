//! The spatial indexes against lasR's own: `tests/golden/index/queries.txt`,
//! which `tools/reference/run.sh index` makes in the reference image (format in
//! `tools/reference/index_cases.cpp`).
//!
//! The points found must be lasR's. Of points at the same distance lasR's order,
//! and which it leaves out, depend on rounding (V306): of the nearest the
//! distances are compared. The radius of a sphere is the root of the one lasR was
//! given (V305).

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use std::fs;
use std::path::{Path, PathBuf};

use lasrust_algo::index::{KdTree, Partition, Points};
use lasrust_core::Scaling;

/// More than the rounding of lasR's distances, and less than what tells two
/// distances of the fixtures apart.
const ROUNDING: f64 = 1e-7;

fn repository(parts: &[&str]) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    path.extend(parts);
    path
}

struct Cloud {
    columns: [Vec<i32>; 3],
    scalings: [Scaling; 3],
}

impl Cloud {
    /// The points of an uncompressed LAS file, read as `index_cases.cpp` does.
    fn read(path: &Path) -> Self {
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let start = u32_at(96) as usize;
        let length = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
        let records = (0..u32_at(107) as usize).map(|i| start + i * length);
        Self {
            columns: [0, 4, 8].map(|field| {
                let stored = records.clone().map(|record| u32_at(record + field) as i32);
                stored.collect()
            }),
            scalings: [0, 8, 16]
                .map(|axis| Scaling::new(f64_at(131 + axis), f64_at(155 + axis)).unwrap()),
        }
    }

    /// The distance of two points, computed on their coordinates as lasR does.
    fn distance(&self, a: usize, b: usize) -> f64 {
        let squares = (0..3).map(|axis| {
            let at = |point: usize| self.scalings[axis].coordinate(self.columns[axis][point]);
            (at(a) - at(b)).powi(2)
        });
        squares.sum::<f64>().sqrt()
    }
}

#[test]
fn neighbours_and_points_of_shapes_are_those_of_lasr() {
    let path = repository(&["tests", "golden", "index", "queries.txt"]);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().enumerate().peekable();
    // Of each kind.
    let mut queries = [0; 6];
    while let Some((_, line)) = lines.next() {
        let Some(file) = line.strip_prefix("F ") else {
            assert!(line.starts_with('#'), "{line}");
            continue;
        };
        let mut parts = vec!["tests", "data"];
        parts.extend(file.split('/'));
        let cloud = Cloud::read(&repository(&parts));
        let [x, y, z] = &cloud.columns;
        let [sx, sy, sz] = cloud.scalings;
        let tree = KdTree::new(&Points::new([x, y, z], [sx, sy, sz], None).unwrap());
        let partition = Partition::new(&Points::new([x, y], [sx, sy], None).unwrap());

        while let Some((i, line)) = lines.next_if(|(_, line)| !line.starts_with('F')) {
            let n = i + 1;
            let (query, found) = line.split_once(" :").unwrap();
            let fields: Vec<&str> = query.split(' ').collect();
            let number = |i: usize| -> f64 { fields[i].parse().unwrap() };
            let point = |i: usize| -> usize { fields[i].parse().unwrap() };
            let want: Vec<u32> = found
                .split_ascii_whitespace()
                .map(|p| p.parse().unwrap())
                .collect();
            let (mut neighbours, mut points) = (Vec::new(), Vec::new());
            let place = |point: usize| [x[point], y[point], z[point]];
            let plane = |point: usize| [x[point], y[point]];

            // Of the nearest, the distances must be the same one by one.
            let same_distances = |want: &[u32], got: &[(u32, f64)], from: usize| {
                assert_eq!(want.len(), got.len(), "line {n}");
                for (&want, &(p, distance)) in want.iter().zip(got) {
                    let theirs = cloud.distance(from, want as usize);
                    let ours = cloud.distance(from, p as usize);
                    assert!(
                        (theirs - ours).abs() < ROUNDING,
                        "line {n}: {want}, not {p}"
                    );
                    assert!((distance - ours).abs() < ROUNDING, "line {n}: {distance}");
                }
            };
            match fields[0] {
                "K" => {
                    tree.k_nearest(&tree.at_stored(place(point(1))), point(2), &mut neighbours);
                    let got: Vec<_> = neighbours.iter().map(|n| (n.point, n.distance)).collect();
                    same_distances(&want, &got, point(1));
                    queries[0] += 1;
                }
                "S" => {
                    let radius = number(2).sqrt();
                    let at = tree.at_stored(place(point(1)));
                    tree.within(&at, radius, &mut neighbours);
                    let got: Vec<u32> = neighbours.iter().map(|n| n.point).collect();
                    assert_eq!(tree.count_within(&at, radius, 1000), got.len(), "line {n}");
                    assert_eq!(got, want, "line {n}");
                    queries[1] += 1;
                }
                "Q" => {
                    let radius = number(3).sqrt();
                    let at = tree.at_stored(place(point(1)));
                    tree.k_nearest_within(&at, point(2), radius, &mut neighbours);
                    let got: Vec<_> = neighbours.iter().map(|n| (n.point, n.distance)).collect();
                    same_distances(&want, &got, point(1));
                    queries[2] += 1;
                }
                "C" => {
                    let at = partition.at_stored(plane(point(1)));
                    partition.in_circle(&at, number(2), &mut points);
                    assert_eq!(points, want, "line {n}");
                    queries[3] += 1;
                }
                "R" => {
                    let (min, max) = ([number(1), number(2)], [number(3), number(4)]);
                    partition.in_box(min, max, &mut points);
                    assert_eq!(points, want, "line {n}");
                    queries[4] += 1;
                }
                "T" => {
                    partition.in_triangle([1, 2, 3].map(|i| plane(point(i))), &mut points);
                    assert_eq!(points, want, "line {n}");
                    queries[5] += 1;
                }
                other => panic!("line {n}: {other}"),
            }
        }
    }
    assert!(queries.iter().all(|&n| n >= 61), "{queries:?}");
}
