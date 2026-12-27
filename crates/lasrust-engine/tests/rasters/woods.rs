//! Woods made at random, whole runs over them with the stages for trees (ST-30 to ST-32,
//! ST-35), and what they write: a run in many chunks finds the trees and the crowns of a run
//! in one, whatever comes before them and beside them. No stage is replaced.

use std::collections::{BTreeMap, BTreeSet};

use lasrust_core::NODATA;
use serde_json::{Value, json};

use super::corpus::Image;
use super::made::{Dir, text};
use super::runs::{FAR, Way, image, made, made_failing};

/// Numbers that a seed gives.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = (self.0.wrapping_mul(6_364_136_223_846_793_005))
            .wrapping_add(1_442_695_040_888_963_407);
        let mixed = (self.0 ^ (self.0 >> 31)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        mixed ^ (mixed >> 29)
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn one_of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u64) as usize].clone()
    }
}

/// The size of a wood, in metres.
const SIZE: [f64; 2] = [60.0, 50.0];

/// Points on cones of several heights and sizes and on the ground between them. Heights are
/// in steps, so that some points of a crown are as high as others.
fn wood(random: &mut Random, count: usize) -> Vec<[f64; 3]> {
    let trees: Vec<[f64; 4]> = (0..45)
        .map(|_| {
            let height = 6.0 + 20.0 * random.unit();
            [
                SIZE[0] * random.unit(),
                SIZE[1] * random.unit(),
                height,
                2.0 + 0.15 * height,
            ]
        })
        .collect();
    let mut point = || {
        let [x, y] = SIZE.map(|size| size * random.unit());
        let heights = trees.iter().map(|[a, b, height, radius]| {
            let far = (x - a).hypot(y - b);
            height * (1.0 - far / radius).max(0.0)
        });
        let z = heights.fold(0.0, f64::max) + 0.5 * random.unit();
        [x, y, (z * 4.0).round() / 4.0]
    };
    (0..count).map(|_| point()).collect()
}

/// A LAS 1.2 file of points in format 0, with this scale and this offset of X.
fn las(points: &[[f64; 3]], scale: f64, east: f64) -> Vec<u8> {
    let stored = |[x, y, z]: [f64; 3]| [x - east, y, z].map(|v| (v / scale).round() as i32);
    let points: Vec<[i32; 3]> = points.iter().map(|&point| stored(point)).collect();
    let offset = [east, 0.0, 0.0];
    let mut bytes = vec![0; 227];
    bytes[..4].copy_from_slice(b"LASF");
    bytes[24..26].copy_from_slice(&[1, 2]);
    bytes[94..96].copy_from_slice(&227_u16.to_le_bytes());
    bytes[96..100].copy_from_slice(&227_u32.to_le_bytes());
    bytes[105..107].copy_from_slice(&20_u16.to_le_bytes());
    bytes[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    for axis in 0..3 {
        let values = || {
            points
                .iter()
                .map(|p| f64::from(p[axis]) * scale + offset[axis])
        };
        for (at, value) in [
            (131 + 8 * axis, scale),
            (155 + 8 * axis, offset[axis]),
            (179 + 16 * axis, values().fold(f64::NEG_INFINITY, f64::max)),
            (187 + 16 * axis, values().fold(f64::INFINITY, f64::min)),
        ] {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    for (number, point) in points.iter().enumerate() {
        point.iter().for_each(|v| bytes.extend(v.to_le_bytes()));
        bytes.extend((number as u16 % 251).to_le_bytes());
        bytes.extend([0b1001, 1, 0, 0, 0, 0]);
    }
    bytes
}

/// What a run writes of trees.
#[derive(Debug, PartialEq)]
pub struct Found {
    /// The places of the tops, in the order of the bits of X, Y and Z.
    pub tops: Vec<[u64; 3]>,
    /// The size and the origin of the raster of crowns, and the place of the tree in each
    /// cell.
    pub crowns: Option<(String, Vec<Option<[u64; 3]>>)>,
    /// The place of each tree of `neighborhood_metrics` and what it says of its neighbours,
    /// in the order of the tops.
    around: Vec<([u64; 3], String)>,
    /// The cells that the file of one chunk alone has, with another tree than the file of
    /// the run.
    beside: usize,
}

impl Found {
    /// What another has that this one has not, for the message of a test.
    fn unlike(&self, other: &Self) -> String {
        let less = |a: &Self, b: &Self| a.tops.iter().filter(|t| !b.tops.contains(t)).count();
        let tops = [less(self, other), less(other, self)];
        if let Some((a, b)) = self.around.iter().zip(&other.around).find(|(a, b)| a != b) {
            return format!("{tops:?} tops of one alone, around {a:?} and {b:?}");
        }
        let (Some(one), Some(two)) = (&self.crowns, &other.crowns) else {
            return format!("{tops:?} tops of one alone");
        };
        let place = |tree: Option<[u64; 3]>| tree.map(|tree| tree.map(f64::from_bits));
        let cells = one.1.iter().zip(&two.1).enumerate();
        let cells = cells.filter(|(_, (a, b))| a != b);
        let cells: Vec<_> = (cells.map(|(at, (a, b))| (at, place(*a), place(*b)))).collect();
        let some = &cells[..cells.len().min(5)];
        let (one, two) = (&one.0, &two.0);
        let beside = [self.beside, other.beside];
        format!(
            "{tops:?} tops of one alone, {one}, {two}, {beside:?} cells of chunks, {} cells: {some:?}",
            cells.len()
        )
    }
}

/// One thread and up to 16, also with a budget that holds back whatever can wait.
const MANY: [Way; 4] = [
    way(1, 1 << 32),
    way(2, 1),
    way(5, 1 << 32),
    way(16, 1 << 32),
];

const fn way(threads: usize, budget: u64) -> Way {
    Way {
        threads,
        budget,
        keep_going: false,
    }
}

/// The files of a run, the same bytes in each of these ways.
fn files_of_run(ways: &[Way], text: &dyn Fn(&Dir) -> String) -> BTreeMap<String, Vec<u8>> {
    let mut first: Option<BTreeMap<String, Vec<u8>>> = None;
    for &way in ways {
        let dir = Dir::new();
        let text = text(&dir);
        let files = made(&text, &dir, way, &|| false).well().files;
        match &first {
            Some(first) => assert!(*first == files, "{way:?} {text}"),
            None => first = Some(files),
        }
    }
    first.unwrap()
}

/// The number and the place of each feature of a file.
pub fn features(file: &[u8]) -> Vec<(usize, [u64; 3])> {
    let layer: Value = serde_json::from_slice(file).unwrap();
    let features = layer["features"].as_array().unwrap().iter();
    features
        .map(|feature| {
            let at = |k: usize| feature["geometry"]["coordinates"][k].as_f64().unwrap();
            let number = feature["id"].as_u64().unwrap() as usize;
            (number, [0, 1, 2].map(|k| at(k).to_bits()))
        })
        .collect()
}

/// Runs the stages in these ways, which write the same bytes: `tops.geojson`, and
/// `crowns.tif` when there are crowns.
pub fn found(
    files: &[String],
    catalog: &Value,
    stages: &dyn Fn(&Dir) -> Value,
    ways: &[Way],
) -> Found {
    let files = files_of_run(ways, &|dir| {
        String::from_utf8(text(files, catalog, &stages(dir))).unwrap()
    });
    let places: Vec<[u64; 3]> = (features(&files["tops.geojson"]).into_iter().enumerate())
        .map(|(at, (number, place))| {
            assert_eq!(number, at);
            place
        })
        .collect();
    let crowns = files.get("crowns.tif").map(|bytes| {
        let image = image(bytes);
        let [(_, cells)] = &image.bands[..] else {
            panic!("{} bands", image.bands.len());
        };
        let tree = |cell: &f32| match *cell == NODATA {
            true => None,
            // A number without a feature would be the ghost of a tree.
            false => Some(places[*cell as usize]),
        };
        (
            format!("{:?} {:?}", image.size, image.origin),
            cells.iter().map(tree).collect(),
        )
    });
    let mut tops = places.clone();
    tops.sort_unstable();
    assert!(tops.windows(2).all(|two| two[0] != two[1]), "a tree twice");
    let around = files.get("around.geojson").map(|bytes| {
        let layer: Value = serde_json::from_slice(bytes).unwrap();
        let said = layer["features"].as_array().unwrap().iter();
        let said = said.map(|feature| {
            let mut said = feature["properties"].clone();
            // The same tree has another number in other chunks.
            assert_eq!(
                said.as_object_mut().unwrap().remove("id"),
                Some(feature["id"].clone())
            );
            said.to_string()
        });
        let mut around: Vec<_> = (features(bytes).into_iter().zip(said))
            .map(|((number, place), said)| {
                assert_eq!(place, places[number], "the number of another tree");
                (place, said)
            })
            .collect();
        around.sort_unstable();
        around
    });
    // The files of the chunks have the trees of that of the run, each once.
    let of_chunks = |end: &'static str| files.iter().filter(move |(name, _)| name.ends_with(end));
    let mut each: Vec<_> = of_chunks("_t.geojson")
        .flat_map(|(_, f)| features(f))
        .collect();
    each.sort_unstable();
    assert!(each.is_empty() || each == features(&files["tops.geojson"]));
    let mut cells: BTreeMap<[i64; 2], Vec<f32>> = BTreeMap::new();
    for (_, file) in of_chunks("_c.tif") {
        for (cell, tree) in all_cells(&image(file)) {
            cells.entry(cell).or_default().push(tree);
        }
    }
    let of_run = match cells.is_empty() {
        true => BTreeMap::new(),
        false => all_cells(&image(&files["crowns.tif"])).collect(),
    };
    let beside = cells.iter().filter(|(cell, trees)| {
        let of_run = of_run.get(*cell).copied().unwrap_or(NODATA);
        trees.len() == 1 && trees[0].to_bits() != of_run.to_bits()
    });
    Found {
        tops,
        crowns,
        around: around.unwrap_or_default(),
        beside: beside.count(),
    }
}

/// The first band of all cells, by their centres in hundredths.
fn all_cells(image: &Image) -> impl Iterator<Item = ([i64; 2], f32)> + use<> {
    let [cols, _] = image.size;
    let [x, y, res] = image.origin;
    let cells = image.bands[0].1.clone().into_iter().zip(0_u64..);
    cells.map(move |(value, at)| {
        let (row, col) = (at / cols, at % cols);
        let centre = [x + (col as f64 + 0.5) * res, y - (row as f64 + 0.5) * res];
        (centre.map(|v| (v * 100.0).round() as i64), value)
    })
}

/// The first seed of the runs that have more: files that meet on a line with points and
/// trees on it, heights above the ground, and files of the chunks beside that of the run.
/// Those before keep what they were.
const MORE: u64 = 5000;

/// Files that meet at a line, or four of them in a corner, with points on the lines, some
/// in the one and some in the other. Gives the points in the order of the files, and how
/// many each has.
fn that_meet(random: &mut Random, points: &[[f64; 3]]) -> (Vec<[f64; 3]>, Vec<usize>) {
    let lines = [
        20.0 + random.below(21) as f64,
        15.0 + random.below(21) as f64,
    ];
    let across = random.below(2) == 0;
    let mut parts = vec![Vec::new(); if across { 4 } else { 2 }];
    for point in points {
        let mut point = *point;
        let mut part = 0;
        for axis in 0..=usize::from(across) {
            // Those of half a metre on it, so that every tree there has some.
            if (point[axis] - lines[axis]).abs() < 0.25 {
                point[axis] = lines[axis];
            }
            let is_beyond = match point[axis] == lines[axis] {
                true => random.below(2) == 0,
                false => point[axis] > lines[axis],
            };
            part += usize::from(is_beyond) << axis;
        }
        parts[part].push(point);
    }
    let counts = parts.iter().map(Vec::len).collect();
    (parts.concat(), counts)
}

/// A run in chunks finds what a run in one does.
fn as_in_one(seed: u64) -> String {
    let mut random = Random(seed);
    let dir = Dir::new();
    let count = 6000 + random.below(5000) as usize;
    let mut points = wood(&mut random, count);
    // In one file, and in two that a line cuts.
    let cut = SIZE[0] * (0.3 + 0.4 * random.unit());
    points.sort_by(|a, b| (a[0] >= cut).cmp(&(b[0] >= cut)));
    let west = points.iter().filter(|p| p[0] < cut).count();
    let mut counts = vec![west, points.len() - west];
    if seed >= MORE {
        (points, counts) = that_meet(&mut random, &points);
    }
    // The scale and the offsets keep every point where it is.
    let whole = dir.text("whole.las");
    let points: Vec<[f64; 3]> = (points.iter())
        .map(|p| p.map(|v| (v * 100.0).round() / 100.0))
        .collect();
    std::fs::write(&whole, las(&points, 0.01, 0.0)).unwrap();
    let (mut parts, mut rest) = (Vec::new(), &points[..]);
    for (at, count) in counts.into_iter().enumerate() {
        let (part, others) = rest.split_at(count);
        parts.push(dir.text(&format!("part{at}.las")));
        std::fs::write(&parts[at], las(part, 0.01, 0.0)).unwrap();
        rest = others;
    }

    let res = random.one_of(&[1.0, 0.7, 2.0]);
    let raster = json!({"algoname": "rasterize", "res": res, "method": "max", "uid": "r"});
    let mesh = json!({"algoname": "triangulate", "max_edge": 9, "use_attribute": "Z", "uid": "m"});
    let mut stages = random.one_of(&[
        vec![raster.clone()],
        vec![
            json!({"algoname": "rasterize", "res": res, "window": 2.5 * res, "method": "z_max",
            "uid": "r"}),
        ],
        vec![
            mesh,
            json!({"algoname": "rasterize", "res": res, "connect": "m", "uid": "r"}),
        ],
    ]);
    // Other rasters made of that one, each of the one before it.
    let focal = json!({"algoname": "focal", "size": 3.0 * res, "fun": "mean"});
    let wide = json!({"algoname": "focal", "size": 5.0 * res, "fun": "max"});
    let filled = json!({"algoname": "pit_fill"});
    let filters = random.one_of(&[
        vec![],
        vec![],
        vec![filled.clone()],
        vec![focal.clone()],
        vec![focal.clone(), wide.clone()],
        vec![filled.clone(), focal],
        vec![wide, filled],
    ]);
    for (at, mut filter) in filters.into_iter().enumerate() {
        let before = format!("r{at}");
        stages.last_mut().unwrap()["uid"] = before.as_str().into();
        filter["connect"] = before.into();
        filter["uid"] = "r".into();
        stages.push(filter);
    }
    // What a chunk makes of its points before.
    let before = random.one_of(&[
        vec![],
        vec![json!({"algoname": "svd", "k": 0, "r": 2.5, "features": "s"})],
        vec![json!({"algoname": "classify_with_ivf", "res": 3, "n": 4, "class": 18})],
        vec![json!({"algoname": "filter", "filter": "Z < 1"})],
    ]);
    let mut above = Vec::new();
    if seed >= MORE && random.below(2) == 0 {
        // The heights above the ground, from its triangles or from a raster of them.
        above.push(
            json!({"algoname": "triangulate", "filter": "Z < 1", "max_edge": 0,
            "use_attribute": "Z", "uid": "g"}),
        );
        let mut from = "g";
        if random.below(2) == 0 {
            above.push(json!({"algoname": "rasterize", "res": 1, "connect": "g", "uid": "d"}));
            from = "d";
        }
        above.push(json!({"algoname": "transform_with", "connect": from, "operator": "-"}));
    }
    let with_chunks = seed >= MORE && random.below(2) == 0;
    let ws = random.one_of(&[3.0, 5.0, 8.0]);
    let mut tops = json!({"algoname": "local_maximum", "ws": ws, "min_height": 2, "uid": "t"});
    match before
        .first()
        .map(|stage| stage["algoname"].as_str().unwrap())
    {
        // Its values near the edge of what a chunk reads are wrong, and so is what is
        // compared with them.
        Some("svd") if random.below(2) == 0 => {
            tops["use_attribute"] = "sphericity".into();
            tops["min_height"] = 0.into();
        }
        Some("classify_with_ivf") => tops["filter"] = "Classification != 18".into(),
        _ if random.below(2) == 0 => tops["connect"] = "r".into(),
        _ => {}
    }
    stages.splice(0..0, before);
    stages.splice(0..0, above);
    let max_cr = random.one_of(&[4.0, 10.0]);
    let [k, r] = random.one_of(&[[0.0, 3.0], [20.0, 2.0], [8.0, 0.0]]);
    let stages = |dir: &Dir| {
        let mut all = stages.clone();
        let mut tops = tops.clone();
        tops["output"] = dir.text("tops.geojson").into();
        all.push(tops);
        all.push(
            json!({"algoname": "region_growing", "connect1": "r", "connect2": "t",
            "max_cr": max_cr, "output": dir.text("crowns.tif")}),
        );
        all.push(
            json!({"algoname": "neighborhood_metrics", "connect": "t", "k": k as u32, "r": r,
            "metrics": ["count", "z_mean", "z_sd", "z_p95"],
            "output": dir.text("around.geojson")}),
        );
        if with_chunks {
            let of = |output: &Value| {
                let mut stages = all.iter().filter(|stage| stage["output"] == *output);
                stages.next().unwrap().clone()
            };
            let mut tops = of(&dir.text("tops.geojson").into());
            let mut crowns = of(&dir.text("crowns.tif").into());
            tops["uid"] = "u".into();
            tops["output"] = dir.text("*_t.geojson").into();
            crowns["connect2"] = "u".into();
            crowns["output"] = dir.text("*_c.tif").into();
            all.extend([tops, crowns]);
        }
        json!(all)
    };
    let one = found(std::slice::from_ref(&whole), &json!({}), &stages, &FAR[..1]);
    let chunk = random.one_of(&[17.0, 25.0, 33.0]);
    let buffer = random.one_of(&[0.0, 0.0, 12.0]);
    let catalog = json!({"chunk": chunk, "buffer": buffer});
    let of = format!("seed {seed}: {catalog} {}", stages(&dir));
    let mut chains = "";
    for (files, catalog, ways) in [
        (&[whole][..], catalog, &FAR[..]),
        (&parts[..], json!({}), &FAR[1..]),
    ] {
        let many = found(files, &catalog, &stages, ways);
        if one == many {
            continue;
        }
        let of = format!(
            "{catalog}, {} files, {of}: {}",
            files.len(),
            one.unlike(&many)
        );
        assert!(
            (&one.tops, &one.around) == (&many.tops, &many.around),
            "{of}"
        );
        // A crown depends on the seeds beside it, theirs on those beside them, and so on
        // (ST-32): what is left of that goes with a buffer that shows a chunk all of them.
        let mut wide = catalog;
        wide["buffer"] = 60.into();
        assert!(one == found(files, &wide, &stages, ways), "{of}");
        chains = " but for a chain of crowns";
    }
    assert!(one.tops.len() > 5, "{} tops, {of}", one.tops.len());
    assert_eq!(one.around.len(), one.tops.len());
    of + chains
}

#[test]
fn trees_and_crowns_of_chunks_are_those_of_one() {
    for seed in [0, 5105] {
        as_in_one(seed);
    }
}

/// The heights of a file, for the tops and for the crowns, are those of the raster itself.
#[test]
fn crowns_on_a_raster_of_a_file_are_those_of_one_chunk() {
    let mut random = Random(77);
    let dir = Dir::new();
    let files = [dir.text("whole.las")];
    std::fs::write(&files[0], las(&wood(&mut random, 9000), 0.01, 0.0)).unwrap();
    let raster = json!({"algoname": "rasterize", "res": 1, "method": "max", "uid": "r"});
    let file = dir.text("heights.tif");
    let mut writes = raster.clone();
    writes["output"] = file.clone().into();
    let text = String::from_utf8(text(&files, &json!({}), &json!([writes]))).unwrap();
    let _ = made(&text, &dir, FAR[0], &|| false).well();
    let load = json!({"algoname": "load_raster", "file": file, "uid": "r"});
    for connected in [true, false] {
        let of = |heights: &Value| {
            let heights = heights.clone();
            move |dir: &Dir| {
                let mut tops = json!({"algoname": "local_maximum", "ws": 5, "min_height": 2,
                    "uid": "t", "output": dir.text("tops.geojson")});
                if connected {
                    tops["connect"] = "r".into();
                }
                json!([heights, tops, {"algoname": "region_growing", "connect1": "r",
                    "connect2": "t", "max_cr": 10, "output": dir.text("crowns.tif")}])
            }
        };
        let expected = found(&files, &json!({}), &of(&raster), &FAR[..1]);
        assert!(expected.tops.len() > 10);
        for catalog in [json!({}), json!({"chunk": 25})] {
            let loaded = found(&files, &catalog, &of(&load), &FAR);
            assert!(loaded == expected, "{connected} {catalog}");
        }
    }
}

/// The cells that only the window of the raster reaches (D142), here north of the lower of
/// two files, have crowns as they have heights.
#[test]
fn crowns_have_the_cells_of_a_window() {
    let dir = Dir::new();
    let points: Vec<[f64; 3]> = (0..=40)
        .flat_map(|x| (0..=20).map(move |y| [f64::from(x) / 2.0, f64::from(y) / 2.0]))
        .filter(|[x, y]| *x < 10.0 || *y < 9.0)
        .map(|[x, y]| [x, y, 20.0 - (x - 15.0).hypot(y - 8.0)])
        .collect();
    let west = points.partition_point(|p| p[0] < 10.0);
    let names = ["whole.las", "west.las", "east.las"].map(|name| dir.text(name));
    for (name, points) in names
        .iter()
        .zip([&points[..], &points[..west], &points[west..]])
    {
        std::fs::write(name, las(points, 0.01, 0.0)).unwrap();
    }
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "rasterize", "res": 1, "window": 4, "method": "max", "uid": "r"},
            {"algoname": "local_maximum", "ws": 5, "min_height": 2, "uid": "t",
                "output": dir.text("tops.geojson")},
            {"algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": 10,
                "output": dir.text("crowns.tif")},
        ])
    };
    let one = found(&names[..1], &json!({}), &stages, &FAR[..1]);
    let by_file = found(&names[1..], &json!({}), &stages, &FAR);
    assert!(one == by_file, "{}", one.unlike(&by_file));
}

/// Behind a matrix that turns the points, trees of points are those of one chunk, each owned
/// by the place where its source has it.
#[test]
fn tops_behind_a_matrix_are_those_of_one_chunk() {
    let mut random = Random(78);
    let dir = Dir::new();
    let files = [dir.text("whole.las")];
    std::fs::write(&files[0], las(&wood(&mut random, 9000), 0.01, 0.0)).unwrap();
    let (sin, cos) = 0.5_f64.sin_cos();
    let matrix = [
        [cos, -sin, 0.0, 30.0],
        [sin, cos, 0.0, -20.0],
        [0.0, 0.0, 1.0, 5.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let matrix: Vec<f64> = matrix.concat();
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "load_matrix", "matrix": matrix, "uid": "x"},
            {"algoname": "transform_with", "connect": "x"},
            {"algoname": "local_maximum", "ws": 5, "min_height": 7,
                "output": dir.text("tops.geojson")},
        ])
    };
    let one = found(&files, &json!({}), &stages, &FAR[..1]);
    assert!(one.tops.len() > 10);
    assert!(one == found(&files, &json!({"chunk": 25}), &stages, &FAR));
}

/// Tops alone, whose need no stage after them hides: among the cells of a raster, and among
/// the points.
#[test]
fn tops_that_nobody_takes_are_those_of_one_chunk() {
    let dir = Dir::new();
    let files = one_file(&dir, 84);
    for connected in [true, false] {
        let stages = |dir: &Dir| {
            let mut tops = json!({"algoname": "local_maximum", "ws": 9, "min_height": 2,
                "output": dir.text("tops.geojson")});
            if connected {
                tops["connect"] = "r".into();
            }
            json!([
                {"algoname": "rasterize", "res": 1, "method": "max", "uid": "r"},
                tops,
            ])
        };
        let one = found(&files, &json!({}), &stages, &FAR[..1]);
        assert!(one.tops.len() > 10);
        for chunk in [10, 17] {
            let many = found(&files, &json!({"chunk": chunk}), &stages, &FAR);
            assert!(one == many, "{connected} {chunk}: {}", one.unlike(&many));
        }
    }
}

/// A tree among the cells of a raster file is in the file of the chunk whose core region
/// holds the centre of its cell, also when an earlier one touches the cell.
#[test]
fn tops_of_a_raster_file_are_in_the_file_of_their_chunk() {
    let dir = Dir::new();
    let files = one_file(&dir, 85);
    let heights = dir.text("heights.tif");
    let writes = json!({"algoname": "rasterize", "res": 3, "method": "max", "output": heights});
    let run = |catalog: Value, stages: Value, dir: &Dir, way| {
        let text = String::from_utf8(text(&files, &catalog, &stages)).unwrap();
        made(&text, dir, way, &|| false).well().files
    };
    let _ = run(json!({}), json!([writes]), &dir, FAR[0]);
    let out = Dir::new();
    let stages = json!([
        {"algoname": "load_raster", "file": heights, "uid": "r"},
        {"algoname": "local_maximum", "connect": "r", "ws": 5, "min_height": 2,
            "output": out.text("*_t.geojson")},
    ]);
    // The lines at 25 lie within the cells from 24 to 27, whose centres are of the later
    // square to the east, and of the northern one.
    let mut on_a_line = 0;
    for (name, file) in run(json!({"chunk": 25}), stages, &out, FAR[1]) {
        let squares: BTreeSet<[i64; 2]> = features(&file)
            .into_iter()
            .map(|(_, [x, y, _])| {
                let place = [x, y].map(f64::from_bits);
                on_a_line += usize::from(place.contains(&25.5));
                place.map(|v| (v / 25.0).floor() as i64)
            })
            .collect();
        assert!(squares.len() <= 1, "{name}: {squares:?}");
    }
    assert!(on_a_line > 1);
}

/// The trees of a run in the order of their numbers, and the raster of its crowns.
struct Numbered {
    places: Vec<[u64; 3]>,
    image: Image,
}

impl Numbered {
    fn of(files: &BTreeMap<String, Vec<u8>>) -> Self {
        Self {
            places: features(&files["tops.geojson"])
                .into_iter()
                .map(|(_, place)| place)
                .collect(),
            image: image(&files["crowns.tif"]),
        }
    }

    /// The numbers in the cells, by the centres of these in hundredths.
    fn cells(&self) -> BTreeMap<[i64; 2], usize> {
        let [cols, _] = self.image.size;
        let [x, y, res] = self.image.origin;
        let cells = self.image.bands[0].1.iter().enumerate();
        let shown = cells.filter(|(_, number)| **number != NODATA);
        shown
            .map(|(at, number)| {
                let (row, col) = (at as u64 / cols, at as u64 % cols);
                let centre = [x + (col as f64 + 0.5) * res, y - (row as f64 + 0.5) * res];
                (centre.map(|v| (v * 100.0).round() as i64), *number as usize)
            })
            .collect()
    }
}

/// A wood in one file.
fn one_file(dir: &Dir, seed: u64) -> [String; 1] {
    let files = [dir.text("whole.las")];
    std::fs::write(&files[0], las(&wood(&mut Random(seed), 9000), 0.01, 0.0)).unwrap();
    files
}

/// Tops of points or of the raster, and their crowns, each in one file and in a file of
/// each chunk.
fn both(dir: &Dir, connected: bool) -> Vec<Value> {
    let mut tops = json!({"algoname": "local_maximum", "ws": 5, "min_height": 2, "uid": "t",
        "output": dir.text("tops.geojson")});
    if connected {
        tops["connect"] = "r".into();
    }
    let crowns = json!({"algoname": "region_growing", "connect1": "r", "connect2": "t",
        "max_cr": 10, "output": dir.text("crowns.tif")});
    let mut each = [tops.clone(), crowns.clone()];
    each[0]["output"] = dir.text("*_t.geojson").into();
    each[1]["output"] = dir.text("*_c.tif").into();
    let raster = json!({"algoname": "rasterize", "res": 1, "method": "max", "uid": "r"});
    let [each_tops, each_crowns] = each;
    let mut own = each_tops;
    own["uid"] = "u".into();
    let mut of_own = each_crowns;
    of_own["connect2"] = "u".into();
    vec![raster, tops, crowns, own, of_own]
}

/// D408: a tree that several queries own is in the file of the run once, with the first
/// number, and has it in the file and in the crowns of each query. The trees of a query are
/// those that it has alone.
#[test]
fn queries_that_overlap_share_their_trees() {
    let dir = Dir::new();
    let files = one_file(&dir, 79);
    let queries = [[20.0, 25.0, 14.0], [28.0, 25.0, 14.0], [25.0, 38.0, 9.0]];
    for connected in [false, true] {
        let ran = |queries: &[[f64; 3]], ways: &[Way]| {
            let of = |at: usize| queries.iter().map(|query| query[at]).collect::<Vec<_>>();
            let reader = json!({"algoname": "reader", "xcenter": of(0), "ycenter": of(1),
                "radius": of(2)});
            files_of_run(ways, &|dir| {
                let stages = json!(both(dir, connected));
                let all = text(&files, &json!({}), &stages);
                let mut all: Value = serde_json::from_slice(&all).unwrap();
                all["pipeline"][1] = reader.clone();
                all.to_string()
            })
        };
        let all = ran(&queries, &MANY);
        let together = Numbered::of(&all);
        // The trees of each query alone, in the order of the queries, each once.
        let mut expected: Vec<[u64; 3]> = Vec::new();
        let mut repeats = 0;
        let alone: Vec<_> = (queries.iter())
            .map(|query| Numbered::of(&ran(std::slice::from_ref(query), &MANY[..1])))
            .collect();
        for place in alone.iter().flat_map(|alone| &alone.places) {
            match expected.contains(place) {
                true => repeats += 1,
                false => expected.push(*place),
            }
        }
        assert!(repeats > 2, "{repeats}");
        assert_eq!(together.places, expected);
        // The files of the queries, by their names, which begin with the same.
        let mut of_queries: Vec<Vec<(usize, [u64; 3])>> = (all.iter())
            .filter(|(name, _)| name.ends_with("_t.geojson"))
            .map(|(_, bytes)| features(bytes))
            .collect();
        let mut of_alone: Vec<Vec<(usize, [u64; 3])>> = (alone.iter())
            .map(|alone| {
                let number = |place| expected.iter().position(|other| other == place).unwrap();
                alone
                    .places
                    .iter()
                    .map(|place| (number(place), *place))
                    .collect()
            })
            .collect();
        of_queries.sort();
        of_alone.sort();
        assert_eq!(of_queries, of_alone);
        // A cell has the tree that the first query with a crown there has alone.
        let cells = together.cells();
        let mut seen = std::collections::BTreeSet::new();
        let mut compared = 0;
        for alone in &alone {
            for (cell, number) in alone.cells() {
                // A tree beyond the query has no feature there, and may have one here.
                if let (true, Some(place)) = (seen.insert(cell), alone.places.get(number)) {
                    assert_eq!(together.places.get(cells[&cell]), Some(place), "{cell:?}");
                    compared += 1;
                }
            }
        }
        assert_eq!(seen.len(), cells.len());
        assert!(compared > 300, "{compared}");
    }
}

/// With `independent_files` each file has the trees and crowns that it has alone, and the
/// numbers go on from file to file, also of trees that two files have.
#[test]
fn files_that_are_run_alone_have_their_own_trees() {
    let dir = Dir::new();
    let points = wood(&mut Random(80), 9000);
    let names = [dir.text("a.las"), dir.text("b.las")];
    for (name, [from, to]) in names.iter().zip([[0.0, 35.0], [25.0, 60.0]]) {
        let part: Vec<_> = points
            .iter()
            .copied()
            .filter(|p| p[0] >= from && p[0] < to)
            .collect();
        std::fs::write(name, las(&part, 0.01, 0.0)).unwrap();
    }
    for connected in [false, true] {
        let ran = |files: &[String], ways: &[Way]| {
            files_of_run(ways, &|dir| {
                let catalog = json!({"independent_files": true});
                let stages = json!(both(dir, connected));
                String::from_utf8(text(files, &catalog, &stages)).unwrap()
            })
        };
        let both = ran(&names, &MANY);
        let alone = [0, 1].map(|at| Numbered::of(&ran(&names[at..=at], &MANY[..1])));
        let together = Numbered::of(&both);
        let all = [&alone[0].places[..], &alone[1].places[..]].concat();
        assert!(together.places == all);
        assert!(
            alone[0]
                .places
                .iter()
                .any(|place| alone[1].places.contains(place))
        );
        // The file of each chunk has the numbers of the run.
        let second = features(&both["b_t.geojson"]);
        let from = alone[0].places.len();
        let numbers: Vec<_> = second.iter().map(|(number, _)| *number).collect();
        assert_eq!(numbers, (from..all.len()).collect::<Vec<_>>());
        for (name, alone, from) in [("a_c.tif", &alone[0], 0), ("b_c.tif", &alone[1], from)] {
            let of_chunk = Numbered {
                places: Vec::new(),
                image: image(&both[name]),
            };
            let found = of_chunk.cells();
            let expected = alone.cells();
            assert!(found.len() > 500, "{}", found.len());
            assert_eq!(found.len(), expected.len(), "{name}");
            for (cell, number) in expected {
                assert_eq!(found[&cell], from + number, "{name} {cell:?}");
            }
        }
        // And in the raster of the run each cell one of the two.
        let [a, b] = ["a_c.tif", "b_c.tif"].map(|name| {
            let image = image(&both[name]);
            Numbered {
                places: Vec::new(),
                image,
            }
            .cells()
        });
        for (cell, number) in together.cells() {
            assert!(a.get(&cell) == Some(&number) || b.get(&cell) == Some(&number));
        }
    }
}

/// `--keep-going`: a chunk that fails has no trees. The others have those of a run in one,
/// their numbers have no gap, and the trees of the chunk that failed keep the crowns that
/// others show, with numbers beyond.
#[test]
fn a_chunk_that_fails_takes_only_its_own_trees() {
    let dir = Dir::new();
    let files = one_file(&dir, 81);
    for connected in [false, true] {
        let ran = |way: Way, breaks: bool| {
            let dir = Dir::new();
            let mut stages = both(&dir, connected);
            stages.truncate(3);
            // No point lies there: the stage in its place is what fails.
            stages.push(json!({"algoname": "filter", "filter": "Z < -1"}));
            let text = text(&files, &json!({"chunk": 20}), &json!(stages));
            let text = String::from_utf8(text).unwrap();
            // One with others around it.
            made_failing(&text, &dir, way, &|| false, breaks.then_some(4))
        };
        let whole = ran(MANY[0], false).well();
        let whole = Numbered::of(&whole.files);
        let mut first: Option<BTreeMap<String, Vec<u8>>> = None;
        for way in MANY {
            let way = Way {
                keep_going: true,
                ..way
            };
            let made = ran(way, true);
            assert_eq!(made.ended.failed.len(), 1, "{:?}", made.ended.message);
            assert!(
                *first.get_or_insert(made.files.clone()) == made.files,
                "{way:?}"
            );
        }
        let left = Numbered::of(&first.unwrap());
        assert!(left.places.len() < whole.places.len());
        // In the same order without those that went.
        let mut rest = whole.places.iter();
        assert!(
            left.places
                .iter()
                .all(|place| rest.any(|other| other == place))
        );
        // A cell that is left has its tree, and a tree without a feature one number.
        let before = whole.cells();
        let mut beyond = BTreeMap::new();
        for (cell, number) in left.cells() {
            let place = whole.places[before[&cell]];
            match left.places.get(number) {
                Some(found) => assert_eq!(*found, place, "{cell:?}"),
                None => assert_eq!(*beyond.entry(number).or_insert(place), place),
            }
        }
        assert!(
            !beyond.is_empty(),
            "no crown of the chunk comes over its edge"
        );
        let numbers: Vec<_> = beyond.keys().copied().collect();
        let from = left.places.len();
        assert_eq!(numbers, (from..from + numbers.len()).collect::<Vec<_>>());
    }
}

/// D419: a file of a chunk that cannot get its name ends the run, whatever its format and
/// also when it keeps going. The message names it, and says how many files are there.
#[test]
fn a_file_of_a_chunk_that_cannot_be_written_ends_the_run() {
    let source = Dir::new();
    let files = one_file(&source, 82);
    let stages: [(&str, Value); 3] = [
        ("las", json!({"algoname": "write_las"})),
        (
            "tif",
            json!({"algoname": "rasterize", "res": 1, "method": "max"}),
        ),
        (
            "geojson",
            json!({"algoname": "triangulate", "max_edge": 5, "use_attribute": "Z"}),
        ),
    ];
    for (format, stage) in stages {
        let mut most = 0;
        for (threads, keep_going) in [(1, true), (8, true)] {
            let dir = Dir::new();
            let mut stage = stage.clone();
            stage["output"] = dir.text(&format!("*_x.{format}")).into();
            let text = text(&files, &json!({"chunk": 20}), &json!([stage]));
            // It is there from the first question of the run on: the plan would refuse it.
            let (blocked, began) = (format!("whole_6_x.{format}"), std::sync::Once::new());
            let blocks = || {
                began.call_once(|| {
                    std::fs::create_dir(dir.0.join(&blocked)).unwrap();
                });
                false
            };
            let way = Way {
                keep_going,
                ..way(threads, 1 << 32)
            };
            let made = made(&String::from_utf8(text).unwrap(), &dir, way, &blocks);
            let ended = made.ended;
            assert!(ended.error.is_some() && ended.failed.is_empty(), "{format}");
            assert!(ended.results.is_empty(), "{format}");
            // The whole files alone, and nothing under a temporary name.
            let there = made.files.len();
            assert!(
                made.files
                    .keys()
                    .all(|name| name.ends_with(&format!("_x.{format}")))
            );
            let count = match there {
                0 => "; the run ends, and no file of a chunk is there".to_owned(),
                1 => "; the run ends, and one file of a chunk is there".to_owned(),
                _ => format!("; the run ends, and {there} files of chunks are there"),
            };
            let message = ended.message.unwrap();
            assert!(
                message.contains(&blocked) && message.ends_with(&count),
                "{message}"
            );
            // The report names them (D454), those too that are written in turn.
            let report: Value = serde_json::from_str(&ended.report.to_json()).unwrap();
            let listed = report["new_files"]["listed"].as_array().unwrap().iter();
            let mut listed: Vec<_> = listed.map(|name| name.as_str().unwrap()).collect();
            listed.sort_unstable();
            let names = made.files.keys().map(|name| dir.text(name));
            assert!(names.eq(listed), "{format}: {report}");
            most = most.max(there);
        }
        assert!(most > 1, "{format}: {most} files");
    }
}

/// The shapes of neighbours that stages after `svd` see, in small cells: those of a run in
/// one chunk, in squares, by files whose boxes overlap, and in each query as far as its
/// cells are whole.
#[test]
fn shapes_in_chunks_are_those_of_one() {
    let mut random = Random(82);
    let dir = Dir::new();
    let points = wood(&mut random, 1500);
    let [whole, two] = in_strips(&dir, &points, &mut random);
    // The nearest alone lie within the 10 m of the need here.
    for (k, r) in [(6, 0.0), (9, 2.0)] {
        let stages = |dir: &Dir| {
            json!([
                {"algoname": "svd", "k": k, "r": r, "features": "*"},
                {"algoname": "rasterize", "res": 0.5,
                    "method": ["sphericity_max", "lambda1_min", "normalX_sum", "coeff12_max"],
                    "output": dir.text("shapes.tif")},
            ])
        };
        let ran = |files: &[String], catalog: &Value, reader: Option<&Value>, ways: &[Way]| {
            let files = files_of_run(ways, &|dir| {
                let all = text(files, catalog, &stages(dir));
                let mut all: Value = serde_json::from_slice(&all).unwrap();
                if let Some(reader) = reader {
                    all["pipeline"][1] = reader.clone();
                }
                all.to_string()
            });
            image(&files["shapes.tif"])
        };
        let one = ran(&whole, &json!({}), None, &FAR[..1]);
        assert_eq!(one.bands.len(), 4);
        for (files, catalog) in [(&two, json!({"chunk": 17})), (&two, json!({}))] {
            let many = ran(files, &catalog, None, &FAR[1..]);
            assert_eq!((many.size, many.origin), (one.size, one.origin));
            for (many, one) in many.bands.iter().zip(&one.bands) {
                let cells = many.1.iter().zip(&one.1).enumerate();
                // By the bits: the ratios of a point alone are NaN.
                let other = cells.filter(|(_, (many, one))| many.to_bits() != one.to_bits());
                let other: Vec<_> = other.collect();
                assert!(other.is_empty(), "{k} {r} {catalog} {}: {other:?}", many.0);
            }
        }
        let circles = [[20.0, 25.0, 14.0], [28.0, 25.0, 14.0]];
        let of = |at: usize| circles.map(|circle| circle[at]);
        let reader = json!({"algoname": "reader", "xcenter": of(0), "ycenter": of(1),
            "radius": of(2)});
        let some = ran(&two, &json!({}), Some(&reader), &FAR[1..]);
        let expected = cells_of(&one);
        let mut compared = 0;
        for (cell, values) in cells_of(&some) {
            let [x, y] = cell.map(|v| v as f64 / 100.0);
            // At the rim of a circle cells can miss points (D143), and the first query that
            // writes a cell has it (DM-32).
            let from = circles.map(|[a, b, r]| (x - a).hypot(y - b) - r);
            if from.iter().any(|away| *away < 0.0) && from.iter().all(|away| away.abs() > 0.8) {
                assert_eq!(values, expected[&cell], "{k} {r} {cell:?}");
                compared += 1;
            }
        }
        assert!(compared > 200, "{compared}");
    }
}

/// The bits of all bands in the cells with a value, by their centres in hundredths.
fn cells_of(image: &Image) -> BTreeMap<[i64; 2], Vec<u32>> {
    let [cols, rows] = image.size;
    let [x, y, res] = image.origin;
    let mut cells = BTreeMap::new();
    for at in 0..cols * rows {
        let values: Vec<f32> = image.bands.iter().map(|band| band.1[at as usize]).collect();
        if values.iter().any(|value| *value != NODATA) {
            let (row, col) = (at / cols, at % cols);
            let centre = [x + (col as f64 + 0.5) * res, y - (row as f64 + 0.5) * res];
            let centre = centre.map(|v| (v * 100.0).round() as i64);
            cells.insert(centre, values.into_iter().map(f32::to_bits).collect());
        }
    }
    cells
}

/// These points in one file, and in two whose boxes overlap in a strip, where each point is
/// in one of the two. The order in the one is that of the two.
fn in_strips(dir: &Dir, points: &[[f64; 3]], random: &mut Random) -> [Vec<String>; 2] {
    let (west, east): (Vec<[f64; 3]>, Vec<_>) = (points.iter())
        .partition(|point| point[0] < 25.0 || (point[0] < 35.0 && random.below(2) == 0));
    let names = ["whole.las", "a.las", "b.las"].map(|name| dir.text(name));
    let all = [&west[..], &east[..]].concat();
    for (name, points) in names.iter().zip([&all, &west, &east]) {
        std::fs::write(name, las(points, 0.01, 0.0)).unwrap();
    }
    let [whole, a, b] = names;
    [vec![whole], vec![a, b]]
}

/// The triangles of a wood, each once, and the area of the outlines are those of one chunk,
/// in squares and by files whose boxes overlap (ST-33, ST-34, D407).
#[test]
fn outlines_of_chunks_are_those_of_one() {
    let mut random = Random(83);
    let dir = Dir::new();
    let points = wood(&mut random, 3000);
    let [whole, two] = in_strips(&dir, &points, &mut random);
    let ran = |files: &[String], catalog: &Value, ways: &[Way]| {
        let files = files_of_run(ways, &|dir| {
            let stages = json!([
                {"algoname": "filter", "filter": "Z < 1"},
                {"algoname": "triangulate", "uid": "m", "max_edge": 2, "use_attribute": "Z",
                    "output": dir.text("mesh.geojson")},
                {"algoname": "hulls", "connect": "m", "output": dir.text("hulls.geojson")},
            ]);
            String::from_utf8(text(files, catalog, &stages)).unwrap()
        });
        let [mut triangles, hulls] =
            ["mesh.geojson", "hulls.geojson"].map(|name| rings(&files[name]));
        let areas = [&triangles, &hulls].map(|rings| rings.iter().map(|r| area(r)).sum::<i64>());
        triangles.sort_unstable();
        (triangles, areas)
    };
    let one = ran(&whole, &json!({}), &FAR[..1]);
    assert!(one.0.len() > 1000, "{}", one.0.len());
    assert_eq!(one.1[0], one.1[1]);
    for (files, catalog) in [
        (&whole, json!({"chunk": 17})),
        (&two, json!({})),
        (&two, json!({"chunk": 25})),
    ] {
        let many = ran(files, &catalog, &FAR);
        assert_eq!(many.1, one.1, "{catalog}");
        assert!(many.0 == one.0, "{catalog}");
    }
}

/// The rings of all polygons of a file, X and Y in hundredths.
fn rings(file: &[u8]) -> Vec<Vec<[i64; 2]>> {
    let layer: Value = serde_json::from_slice(file).unwrap();
    let mut rings = Vec::new();
    for feature in layer["features"].as_array().unwrap() {
        for polygon in feature["geometry"]["coordinates"].as_array().unwrap() {
            for ring in polygon.as_array().unwrap() {
                let places = ring.as_array().unwrap().iter();
                let at = |place: &Value, k: usize| (place[k].as_f64().unwrap() * 100.0).round();
                rings.push(places.map(|p| [0, 1].map(|k| at(p, k) as i64)).collect());
            }
        }
    }
    rings
}

/// Twice the area of a ring, below 0 for a hole.
fn area(ring: &[[i64; 2]]) -> i64 {
    let cross = |pair: &[[i64; 2]]| pair[0][0] * pair[1][1] - pair[1][0] * pair[0][1];
    ring.windows(2).map(cross).sum()
}

#[test]
#[ignore = "takes minutes"]
fn many_woods_are_the_same_in_chunks() {
    let from = std::env::var("LASRUST_SEED").map_or(1000, |seed| seed.parse().unwrap());
    let mut failed = Vec::new();
    for seed in from..from + 300 {
        match std::panic::catch_unwind(|| as_in_one(seed)) {
            Ok(of) => println!("same: {of}"),
            Err(_) => failed.push(seed),
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
