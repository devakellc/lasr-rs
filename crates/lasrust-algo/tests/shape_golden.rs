//! The shapes of neighbours against those of lasR's `svd` (FX-35), which
//! `tools/reference/shape.py` records in `tests/golden/shape`.

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use lasrust_algo::index::{KdTree, Points};
use lasrust_algo::shape::{Near, Shape, shapes};
use lasrust_core::Scaling;

/// What two values may differ in, as a share: lasR's are `f32`.
const TOLERANCE: f64 = 1e-5;

fn repository(parts: &[&str]) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    path.extend(parts);
    path
}

/// The coordinates of an uncompressed LAS file, up to version 1.3.
fn read_las(path: &Path) -> ([Vec<i32>; 3], [Scaling; 3]) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let size = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let column = |axis: usize| {
        let at = |i: usize| u32_at(96) as usize + i * size + 4 * axis;
        let points = 0..u32_at(107) as usize;
        points.map(|i| u32_at(at(i)) as i32).collect()
    };
    let scaling = |a: usize| Scaling::new(f64_at(131 + 8 * a), f64_at(155 + 8 * a)).unwrap();
    ([0, 1, 2].map(column), [0, 1, 2].map(scaling))
}

/// Compares with a golden file, and returns how many points were.
fn compare(name: &str, source: &Path) -> usize {
    let (columns, scalings) = read_las(source);
    let [x, y, z] = &columns;
    let points = Points::new([x, y, z], scalings, None).unwrap();
    let tree = KdTree::new(&points);
    let path = repository(&["tests", "golden", "shape", name]);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .peekable();
    let every: usize = lines.next().unwrap()["every ".len()..].parse().unwrap();
    let (mut compared, mut tied, mut undirected, mut few) = (0, 0, 0, 0);
    while let Some(run) = lines.next() {
        let words: Vec<&str> = run.split(' ').collect();
        assert_eq!([words[0], words[2]], ["k", "r"], "{run}");
        let k = NonZeroUsize::new(words[1].parse().unwrap());
        let radius: f64 = words[3].parse().unwrap();
        let near = match k {
            Some(k) if radius == 0.0 => Near::Nearest(k),
            Some(k) => Near::NearestWithin(k, radius),
            None => Near::Within(radius),
        };
        let found = shapes(&points, near, |around| Some((around.shape, around.count))).unwrap();
        let mut more = Vec::new();
        for point in (0..found.len()).step_by(every) {
            let line = lines.next().unwrap();
            let (shape, count) = found[point].unwrap();
            if let Some(k) = k.filter(|k| k.get() == count) {
                // Which of two that are as far is the last, lasR leaves to its index.
                let at = [0, 1, 2].map(|a| scalings[a].coordinate(columns[a][point]));
                tree.k_nearest(&tree.at(at), k.get() + 1, &mut more);
                let last = &more[k.get() - 1..];
                if last.len() == 2 && last[1].distance - last[0].distance < 1e-9 {
                    tied += 1;
                    continue;
                }
            }
            if count < 3 {
                few_points(&shape, count, line);
                few += 1;
                continue;
            }
            undirected += same(&shape, line, &format!("{name}, {run}, point {point}"));
            compared += 1;
        }
        assert!(lines.peek().is_none_or(|line| line.starts_with('k')));
    }
    println!(
        "{name}: {compared} compared, {tied} tied, {undirected} directions left out, {few} of few"
    );
    assert!(tied * 5 < compared && undirected * 20 < compared);
    compared
}

/// V445: lasR has a λ1 of two points, and nothing that is a number of one.
fn few_points(shape: &Shape, count: usize, line: &str) {
    assert_eq!(shape.values, [0.0; 3]);
    assert!(shape.directions.iter().flatten().all(|v| v.is_nan()));
    let first = line.split(' ').nth(9).unwrap();
    assert_eq!(first == "nan", count == 1, "{line}");
}

/// Compares a shape with a line of the file; returns how many directions have a value
/// too near to another's.
fn same(shape: &Shape, line: &str, name: &str) -> usize {
    let theirs: Vec<f64> = line
        .split(' ')
        .map(|word| match word {
            "nan" => f64::NAN,
            _ => f64::from(f32::from_bits(u32::from_str_radix(word, 16).unwrap())),
        })
        .collect();
    let [first, second, third] = shape.values;
    let ours = [
        first,
        second,
        third,
        shape.anisotropy(),
        shape.planarity(),
        shape.sphericity(),
        shape.linearity(),
        shape.omnivariance(),
        shape.curvature(),
        shape.eigensum(),
    ];
    assert_eq!(theirs.len(), 9 + ours.len() + 1);
    // Below this λ3 is what the coordinates of lasR, not relative to the point, leave.
    let flat = third <= 1e-12 * first;
    for (i, (ours, theirs)) in ours.iter().zip(&theirs[9..]).enumerate() {
        if ours.is_nan() || theirs.is_nan() {
            // lasR's λ3 may be below 0 where ours is 0, and its root is then none.
            assert!(
                ours.is_nan() && theirs.is_nan() || flat && i == 7,
                "{name}, {i}"
            );
            continue;
        }
        let allowed = match i {
            _ if !flat => TOLERANCE * ours.abs(),
            // The values and their sum, beside λ1.
            0..=2 | 9 => 1e-7 * first,
            // The cube root of what is nearly 0.
            7 => 1e-5 * first,
            // Shares of λ1.
            _ => 1e-7,
        };
        let off = (ours - theirs).abs();
        assert!(off <= allowed, "{name}, {i}: {ours} {theirs}");
    }
    if first == 0.0 {
        assert!(shape.directions[2][2].is_nan() && shape.inclination().is_nan());
        return 0;
    }
    let gaps = [
        first - second,
        (first - second).min(second - third),
        second - third,
    ];
    let mut left_out = 0;
    for (value, gap) in gaps.into_iter().enumerate() {
        if gap < 1e-6 * first {
            left_out += 1;
            continue;
        }
        let (ours, theirs) = (shape.directions[value], &theirs[3 * value..][..3]);
        let along: f64 = ours.iter().zip(theirs).map(|(a, b)| a * b).sum();
        for (a, b) in ours.iter().zip(theirs) {
            let off = (a - b * along.signum()).abs();
            assert!(
                off <= TOLERANCE,
                "{name}, direction {value}: {ours:?} {theirs:?}"
            );
        }
        if value == 2 {
            let (ours, theirs) = (shape.inclination(), line.rsplit(' ').next().unwrap());
            let theirs = f32::from_bits(u32::from_str_radix(theirs, 16).unwrap());
            let off = (ours - f64::from(theirs)).abs();
            assert!(off <= TOLERANCE * 90.0, "{name}: {ours} {theirs}");
        }
    }
    left_out
}

#[test]
fn a_small_cloud_has_the_shapes_of_lasr() {
    let west = repository(&["tests", "data", "synthetic", "edges", "tiles", "west.las"]);
    assert!(compare("west.txt", &west) > 50);
}

#[test]
#[ignore = "needs lasR's large fixtures in LASRUST_DATA"]
fn large_fixtures_have_the_shapes_of_lasr() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    assert!(
        compare(
            "MixedConifer.txt",
            &data.join("lasr").join("MixedConifer.las")
        ) > 600
    );
}
