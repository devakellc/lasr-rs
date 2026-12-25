//! Points on the edges of the files of chunks (DM-29): in a file as in the raster of the
//! run, whether the window has cells for a buffer or not.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::dtm::las;
use super::made::Dir;
use super::runs::{Made, Way, made};

const WAY: Way = Way {
    threads: 3,
    budget: 1 << 30,
    keep_going: false,
};

/// The heights in all files of a run, in order, each as often as a cell of the plane has
/// it: the files of two chunks can share a cell.
fn heights(made: &Made) -> Vec<i64> {
    let mut cells = BTreeSet::new();
    for name in made.files.keys().filter(|name| name.ends_with(".tif")) {
        let mut image = made.image(name);
        let [west, north, _] = image.origin.map(|at| at as i64);
        let values = (0_i64..).zip(image.bands.remove(0).1);
        let across = image.size[0] as i64;
        let of = |(at, value): (i64, f32)| {
            let height = (f64::from(value) * 100.0).round() as i64;
            (height, west + at % across, north - at / across)
        };
        cells.extend(values.filter(|(_, value)| *value > 0.0).map(of));
    }
    cells.into_iter().map(|(height, ..)| height).collect()
}

/// Every point, one in a cell and each with its own height, is in one file, also on the
/// outer edges of all and on those between two, and where nothing lies beyond.
#[test]
fn a_point_on_the_edge_of_a_file_is_in_one() {
    // Three squares of 10 m that make an L, without that in the south-east. A line between
    // two is of the second.
    let squares = [[1, 1], [1, 2], [2, 2]];
    let end = |square: [i32; 2]| if squares.contains(&square) { 8 } else { 10 };
    let mut number = 100;
    let of_squares = squares.map(|[col, row]| {
        let (across, up) = (end([col + 1, row]), end([col, row + 1]));
        let places = (0..=across).flat_map(|x| (0..=up).map(move |y| [x, y]));
        let places = places.filter(|[x, y]| x % 2 == 0 && y % 2 == 0);
        let point = |[x, y]: [i32; 2]| {
            number += 1;
            [1000 * col + 100 * x, 1000 * row + 100 * y, number]
        };
        places.map(point).collect::<Vec<_>>()
    });
    let taker = json!({"algoname": "local_maximum", "connect": "r", "ws": 3, "min_height": 0});
    let run = |points: &[&[[i32; 3]]], catalog: &Value, is_taken: bool| {
        let dir = Dir::new();
        let name = |i: usize| dir.text(&format!("{i}.las"));
        let names: Vec<String> = (0..points.len()).map(name).collect();
        for (name, points) in names.iter().zip(points) {
            std::fs::write(name, las(points)).unwrap();
        }
        let mut first = json!({"algoname": "build_catalog", "files": names});
        let more = catalog.as_object().unwrap().clone();
        first.as_object_mut().unwrap().extend(more);
        let raster = json!({"algoname": "rasterize", "uid": "r", "res": 1, "method": "max",
            "output": dir.text("*_r.tif")});
        let mut stages = vec![first, json!({"algoname": "reader"}), raster];
        stages.extend(is_taken.then(|| taker.clone()));
        let text = json!({"pipeline": stages}).to_string();
        heights(&made(&text, &dir, WAY, &|| false).well())
    };
    let each: Vec<&[[i32; 3]]> = of_squares.iter().map(Vec::as_slice).collect();
    let whole = of_squares.concat();
    // The box of the north-west ends at the corner where that of the north-east begins, and
    // no file has the cell to the south-east: the point there is of the north-east alone.
    // West of 0 the cell east of the edge is not the north-west's (V435).
    let north_west = [&of_squares[1][..], &[[2000, 2900, 99]]].concat();
    let to_the_west = |points: &[[i32; 3]]| -> Vec<[i32; 3]> {
        points.iter().map(|&[x, y, z]| [x - 5000, y, z]).collect()
    };
    let corner = [each[0], &north_west, each[2]].map(to_the_west);
    let corner = corner.each_ref().map(Vec::as_slice);
    for points in [&each[..], &[&whole], &each[..1], &corner] {
        let mut expected: Vec<i64> = points.concat().iter().map(|p| i64::from(p[2])).collect();
        expected.sort_unstable();
        for catalog in [
            json!({}),
            json!({"independent_files": true}),
            json!({"chunk": 10, "buffer": 2}),
            json!({"chunk": 7}),
            json!({"buffer": 3}),
        ] {
            // The corner is one of files, not of squares.
            if expected[0] == 99 && catalog.get("chunk").is_some() {
                continue;
            }
            for is_taken in [false, true] {
                let what = format!("{} files, {catalog}, {is_taken}", points.len());
                let mut made = run(points, &catalog, is_taken);
                if !is_taken && catalog.get("chunk").is_some() {
                    // Without a buffer two files that share an edge have a point on it.
                    made.dedup();
                }
                assert_eq!(made, expected, "{what}");
            }
        }
    }
}
