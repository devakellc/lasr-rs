//! `classify_with_ptd` against lasR's (AL-9): `tests/golden/delaunay/ptd.txt`,
//! which `tools/reference/run.sh delaunay` computes in the reference image (format
//! in `tools/reference/ptd_cases.cpp`).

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

#[test]
fn the_classes_are_those_of_lasr_where_no_point_lies_on_a_side() {
    let sets = read();
    assert_eq!(sets.len(), 7);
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
