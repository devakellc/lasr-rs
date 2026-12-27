//! `classify_with_ptd` against lasR's (AL-10): `tests/golden/delaunay/ptd.txt`,
//! which `tools/reference/run.sh delaunay` computes in the reference image (format
//! in `tools/reference/ptd_cases.cpp`), and for whole clouds `ptd_jittered.txt` and
//! `ptd_large.txt` (format in `tools/reference/delaunay_cases.py`).

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use lasrust_algo::ptd::{Classes, Parameters, classify};
use lasrust_core::Scaling;

struct Set {
    name: String,
    scaling: [Scaling; 3],
    parameters: Parameters,
    columns: [Vec<i32>; 3],
    classes: Vec<u8>,
}

fn read() -> Vec<Set> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/ptd.txt"
    );
    let mut sets: Vec<Set> = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let number = |k: usize| f[k].parse::<f64>().unwrap();
        match f[0] {
            // For the tests of what is written anew of the C++ library.
            "R" | "K" | "O" => {}
            "S" => sets.push(Set {
                name: f[1].to_string(),
                scaling: [Scaling::new(number(3), 0.0).unwrap(); 3],
                parameters: Parameters {
                    distance: number(4),
                    angle: number(5),
                    res: number(6),
                    spacing: number(7),
                    max_iter: f[8].parse().unwrap(),
                    ..Parameters::default()
                },
                columns: Default::default(),
                classes: Vec::new(),
            }),
            "P" => {
                let set = sets.last_mut().unwrap();
                for k in 0..3 {
                    set.columns[k].push(f[k + 1].parse().unwrap());
                }
                set.classes.push(f[4].parse().unwrap());
            }
            tag => panic!("{tag}"),
        }
    }
    sets
}

/// A set of the files that have two points in each digit: its name, its parameters and
/// for each point 1 for ground, 2 for an outlier and 0 for the rest.
fn coded(set: &str) -> (&str, Parameters, Vec<u8>) {
    let mut lines = set.lines();
    let head: Vec<&str> = lines.next().unwrap().split(' ').collect();
    let number = |k: usize| head[k].parse::<f64>().unwrap();
    let digits = lines.flat_map(|line| line["C ".len()..].chars());
    let digits = digits.map(|c| c.to_digit(16).unwrap() as u8);
    let mut want: Vec<u8> = digits.flat_map(|d| [d >> 2, d & 3]).collect();
    want.truncate(head[1].parse().unwrap());
    let parameters = Parameters {
        distance: number(2),
        angle: number(3),
        res: number(4),
        spacing: number(5),
        ..Parameters::default()
    };
    (head[0], parameters, want)
}

/// The same of what was found.
fn codes(classes: &Classes, count: usize) -> Vec<u8> {
    let mut got = vec![0; count];
    for (points, class) in [(&classes.ground, 1), (&classes.outliers, 2)] {
        for &p in points {
            got[p as usize] = class;
        }
    }
    got
}

/// The cloud of `jittered` in `tools/reference/delaunay_cases.py`.
fn jittered() -> [Vec<i32>; 3] {
    let mut seed = 4_u64;
    let mut below = |n: i64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as i64 % n
    };
    let mut columns = [const { Vec::new() }; 3];
    for i in 0..20_000 {
        let x = i % 142 * 14_000 + below(14_000);
        let y = i / 142 * 14_000 + below(14_000);
        let mut z = x / 20 + (y - 1_000_000).abs() / 16 + below(1200);
        match below(40) {
            0..8 => z += below(80_000),
            8 => z -= below(40_000),
            9 => z += below(180_000),
            _ => {}
        }
        for (column, v) in columns.iter_mut().zip([x, y, z]) {
            column.push(v as i32);
        }
    }
    columns
}

/// Where no point lies on a side of a triangle, and lasR leaves out no cell that matters
/// (V322), every point has its class, each outlier too, which D320 does not ask of real clouds; and other parameters give others, so
/// that this would show one that is not used as in lasR.
#[test]
fn every_outlier_of_a_jittered_cloud_is_that_of_lasr() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/ptd_jittered.txt"
    );
    let golden = std::fs::read_to_string(path).unwrap();
    let (_, parameters, want) = coded(&golden["S ".len()..]);
    let [x, y, z] = &jittered();
    let scaling = [Scaling::new(0.00005, 0.0).unwrap(); 3];
    let differ = |parameters: &Parameters| {
        let classes = classify([x, y, z], scaling, None, parameters, &|| false).unwrap();
        let got = codes(&classes, x.len());
        (0..x.len())
            .filter(|&p| got[p] != want[p])
            .collect::<Vec<_>>()
    };
    let outliers = want.iter().filter(|&&c| c == 2).count();
    let ground = want.iter().filter(|&&c| c == 1).count();
    println!("{ground} ground, {outliers} outliers");
    assert!(outliers >= 300 && ground >= 5000, "{ground} {outliers}");
    // The first seed, which lasR forgets (V335).
    let one = differ(&parameters);
    assert!(one.len() == 1 && want[one[0]] == 0, "{one:?}");
    // Without optimization there is time for the first alone.
    if cfg!(debug_assertions) {
        return;
    }
    let p = parameters;
    for other in [
        Parameters { distance: 1.9, ..p },
        Parameters { spacing: 0.3, ..p },
        Parameters { angle: 29.0, ..p },
        Parameters { angle: 31.0, ..p },
        Parameters { res: 9.0, ..p },
        Parameters { res: 10.5, ..p },
        Parameters { outlier: 0.7, ..p },
        Parameters { buffer: 25.0, ..p },
        Parameters { max_iter: 2, ..p },
    ] {
        let points = differ(&other).len();
        println!("{points} points differ with {other:?}");
        assert!(points > 1, "{other:?}");
    }
}

/// D320: of real clouds, where points lie on sides, at most one point in 1,000 is ground
/// or an outlier in one only. Which of the two it is, is not compared (V344).
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_vertices_are_those_of_lasr() {
    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/ptd_large.txt"
    );
    let golden = std::fs::read_to_string(golden).unwrap();
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    let mut clouds = 0;
    for set in golden.split("S ").skip(1) {
        let (name, parameters, want) = coded(set);
        let count = want.len();
        let file = std::path::Path::new(&data).join("lasr");
        let bytes = std::fs::read(file.join(format!("{name}.las"))).unwrap();
        let whole = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let real = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let (start, width) = (
            whole(96) as usize,
            usize::from(u16::from_le_bytes([bytes[105], bytes[106]])),
        );
        assert_eq!((whole(107) as usize, want.len()), (count, count));
        let columns = [0, 4, 8]
            .map(|at| -> Vec<i32> { (0..count).map(|p| whole(start + p * width + at)).collect() });
        let scaling = [0, 8, 16].map(|at| Scaling::new(real(131 + at), real(155 + at)).unwrap());
        let [x, y, z] = &columns;
        let classes = classify([x, y, z], scaling, None, &parameters, &|| false).unwrap();
        let got = codes(&classes, count);
        let differ = |by: fn(u8) -> bool| {
            let points = got.iter().zip(&want);
            points.filter(|&(&a, &b)| by(a) != by(b)).count()
        };
        let (vertices, outliers) = (differ(|c| c != 0), differ(|c| c == 2));
        println!(
            "{}: {count} points, {} ground and {} outliers; in one only {vertices} \
             vertices, {outliers} outliers",
            name,
            classes.ground.len(),
            classes.outliers.len(),
        );
        assert!(classes.ground.len() > count / 20, "{name}");
        assert!(vertices <= count / 1000, "{name}: {vertices}");
        clouds += 1;
    }
    assert_eq!(clouds, 3);
}

#[test]
fn the_classes_are_those_of_lasr_where_no_point_lies_on_a_side() {
    let sets = read();
    assert_eq!(sets.len(), 8);
    let mut seen = [0; 8];
    for set in sets {
        let [x, y, z] = &set.columns;
        let classes = classify([x, y, z], set.scaling, None, &set.parameters, &|| false).unwrap();
        let mut got = vec![1; x.len()];
        for (points, class) in [(classes.ground, 2), (classes.outliers, 7)] {
            for p in points {
                got[p as usize] = class;
            }
        }
        let differ: Vec<usize> = (0..x.len()).filter(|&p| got[p] != set.classes[p]).collect();
        // lasR forgets the first seed, the westernmost (V335), which lies in the
        // first cells of `res`.
        let west = set.scaling[0].coordinate(*x.iter().min().unwrap());
        assert!(differ.len() <= 1, "{}: {differ:?}", set.name);
        for p in differ {
            assert!(got[p] != 1 && set.classes[p] == 1, "{}: {p}", set.name);
            assert!(
                set.scaling[0].coordinate(x[p]) - west < set.parameters.res,
                "{}: {p}",
                set.name
            );
        }
        got.iter().for_each(|&c| seen[usize::from(c)] += 1);
    }
    // All classes are there.
    assert!([1, 2, 7].iter().all(|&c| seen[c] >= 20), "{seen:?}");
}
