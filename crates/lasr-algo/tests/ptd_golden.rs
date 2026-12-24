//! `classify_with_ptd` against lasR's (AL-10): `tests/golden/delaunay/ptd.txt`,
//! which `tools/reference/run.sh delaunay` computes in the reference image (format
//! in `tools/reference/ptd_cases.cpp`), and for whole clouds `ptd_large.txt` (format in
//! `tools/reference/delaunay_cases.py`).

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use lasr_algo::ptd::{Parameters, classify};
use lasr_core::Scaling;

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

/// D320: of real clouds, where points lie on sides, at most one point in 1,000 is ground
/// or an outlier in one only. Which of the two it is, is not compared (V344).
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_vertices_are_those_of_lasr() {
    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/delaunay/ptd_large.txt"
    );
    let golden = std::fs::read_to_string(golden).unwrap();
    let data = std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA");
    let mut clouds = 0;
    for set in golden.split("S ").skip(1) {
        let mut lines = set.lines();
        let head: Vec<&str> = lines.next().unwrap().split(' ').collect();
        let number = |k: usize| head[k].parse::<f64>().unwrap();
        let count: usize = head[1].parse().unwrap();
        let digits = lines.flat_map(|line| line["C ".len()..].chars());
        let digits = digits.map(|c| c.to_digit(16).unwrap() as u8);
        let mut want: Vec<u8> = digits.flat_map(|d| [d >> 2, d & 3]).collect();
        want.truncate(count);

        let file = std::path::Path::new(&data).join("lasr");
        let bytes = std::fs::read(file.join(format!("{}.las", head[0]))).unwrap();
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
        let parameters = Parameters {
            distance: number(2),
            angle: number(3),
            res: number(4),
            spacing: number(5),
            ..Parameters::default()
        };
        let [x, y, z] = &columns;
        let classes = classify([x, y, z], scaling, None, &parameters, &|| false).unwrap();
        let mut got = vec![0; count];
        for (points, class) in [(&classes.ground, 1), (&classes.outliers, 2)] {
            for &p in points {
                got[p as usize] = class;
            }
        }
        let differ = |by: fn(u8) -> bool| {
            let points = got.iter().zip(&want);
            points.filter(|&(&a, &b)| by(a) != by(b)).count()
        };
        let (vertices, outliers) = (differ(|c| c != 0), differ(|c| c == 2));
        println!(
            "{}: {count} points, {} ground and {} outliers; in one only {vertices} \
             vertices, {outliers} outliers",
            head[0],
            classes.ground.len(),
            classes.outliers.len(),
        );
        assert!(classes.ground.len() > count / 20, "{}", head[0]);
        assert!(vertices <= count / 1000, "{}: {vertices}", head[0]);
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
