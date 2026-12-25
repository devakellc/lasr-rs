//! `independent_files`: each file gives what it gives alone (D442), wherever its edges lie
//! on the lines of the cells, and whichever files lie beside it.

use std::collections::BTreeMap;

use lasr_core::NODATA;
use serde_json::{Value, json};

use super::corpus::Image;
use super::gaps::{run, tile, written};
use super::made::{Dir, text};
use super::random::Rng;
use super::runs::{Made, WAYS, split_or_not};
use super::woods::features;

/// The place of a tree, by its bits.
type Place = [u64; 3];

/// The trees of a raster of crowns, by the place of the tree in each cell.
fn crowns(image: &Image, places: &BTreeMap<usize, Place>) -> Vec<Option<Place>> {
    let cells = image.bands[0].1.iter();
    let tree = |v: &f32| (*v != NODATA).then(|| places[&(*v as usize)]);
    cells.map(tree).collect()
}

/// Files that lie on each side of each other, with a gap, side by side or one over the
/// other, at places of both signs.
fn tiles(r: &mut Rng) -> Vec<[f64; 4]> {
    let mut at = [0, 1].map(|_| r.pick(&[50.0, 80.0, -4.0, -8.0, -60.0, -90.5]));
    let mut all = Vec::new();
    for _ in 0..2 + r.below(2) {
        let side = [0, 1].map(|_| r.pick(&[8.0, 9.3, 14.0]));
        all.push([at[0], at[1], at[0] + side[0], at[1] + side[1]]);
        let axis = r.below(2) as usize;
        let by = side[axis] + r.pick(&[-3.0, 0.0, 0.01, 0.6, 3.0]);
        at[axis] += r.pick(&[by, -by]);
    }
    all
}

/// The stages of a case: a raster, a filter or none, and what takes them. `None` for an
/// output is one of the run, else there is one for each file.
fn stages(r: &mut Rng, res: f64) -> impl Fn(&Dir) -> Value + use<> {
    let maker = match r.below(5) {
        0 => vec![
            json!({"algoname": "triangulate", "uid": "m", "max_edge": 0, "use_attribute": "Z"}),
            json!({"algoname": "rasterize", "connect": "m", "res": res}),
        ],
        1 => vec![json!({"algoname": "spikefree", "res": res, "freeze_distance": res})],
        _ => vec![json!({"algoname": "rasterize", "res": res, "method": "max",
            "window": res * r.pick(&[1.0, 2.0, 3.0, 3.3, 5.0])})],
    };
    let filter = match r.below(3) {
        0 => None,
        1 => Some(json!({"algoname": "focal", "size": 3.0 * res, "fun": "mean"})),
        _ => Some(json!({"algoname": "pit_fill", "lap_size": 3, "med_size": 3})),
    };
    let ws = res * r.pick(&[3.0, 5.0]);
    move |dir: &Dir| {
        let mut all = maker.clone();
        let raster = all.last_mut().unwrap();
        raster["uid"] = "r".into();
        raster["output"] = dir.text("*_r.tif").into();
        let mut last = "r";
        for (uid, output) in [("f", "*_f.tif"), ("g", "f.tif")] {
            if let Some(mut filter) = filter.clone() {
                filter["connect"] = "r".into();
                filter["uid"] = uid.into();
                filter["output"] = dir.text(output).into();
                all.push(filter);
                last = "f";
            }
        }
        for (uid, output) in [("t", "*_t.geojson"), ("a", "t.geojson")] {
            all.push(json!({"algoname": "local_maximum", "uid": uid, "ws": ws,
                "min_height": 1, "connect": last, "output": dir.text(output)}));
        }
        for output in ["*_c.tif", "c.tif"] {
            all.push(
                json!({"algoname": "region_growing", "connect1": last, "connect2": "t",
                "th_tree": 1, "max_cr": 6.0 * res, "output": dir.text(output)}),
            );
        }
        all.push(json!({"algoname": "transform_with", "connect": last, "operator": "-"}));
        all.push(json!({"algoname": "write_las", "output": dir.text("*_p.las")}));
        Value::Array(all)
    }
}

/// That a raster of the run has in each cell the value of the first file that has one
/// there, and none where no file has the cell; how many cells several files have.
fn is_first_of<T: PartialEq + Copy + std::fmt::Debug>(
    (image, cells): (&Image, &[Option<T>]),
    files: &[(Image, Vec<Option<T>>)],
    res: f64,
    of: &str,
) -> usize {
    let mut shared = 0;
    for (at, found) in cells.iter().enumerate() {
        let place = [at % image.size[0] as usize, at / image.size[0] as usize];
        let there = files.iter().filter_map(|(file, cells)| {
            let col = ((image.origin[0] - file.origin[0]) / res).round() as i64;
            let row = ((file.origin[1] - image.origin[1]) / res).round() as i64;
            let col = usize::try_from(place[0] as i64 + col).ok()?;
            let row = usize::try_from(place[1] as i64 + row).ok()?;
            let size = file.size.map(|n| n as usize);
            (col < size[0] && row < size[1]).then(|| cells[row * size[0] + col])?
        });
        let there: Vec<T> = there.collect();
        assert_eq!(*found, there.first().copied(), "{of}: {place:?}");
        shared += usize::from(there.len() > 1);
    }
    shared
}

/// What a check has seen.
#[derive(Default)]
struct Seen {
    /// The files with an edge on a line of cells beyond which another file reaches: west,
    /// south, east and north, at coordinates below 0 and above.
    on_lines: [[usize; 4]; 2],
    shared: [usize; 2],
}

impl Seen {
    fn add(&mut self, other: &Self) {
        let of = other.on_lines.iter().flatten().chain(&other.shared);
        let own = self.on_lines.iter_mut().flatten().chain(&mut self.shared);
        own.zip(of).for_each(|(own, of)| *own += of);
    }
}

fn check(seeds: impl IntoIterator<Item = u64>) -> Seen {
    let mut seen = Seen::default();
    for seed in seeds {
        let mut r = Rng(seed);
        let res = r.pick(&[0.5, 1.0, 2.0, 0.1]);
        let boxes = tiles(&mut r);
        for (at, b) in boxes.iter().enumerate() {
            for side in 0..4 {
                let is_beyond = |other: &[f64; 4]| match side {
                    0 | 1 => other[side] < b[side],
                    _ => other[side] > b[side],
                };
                let is_on = ((b[side] / res).round() * res - b[side]).abs() < 1e-9;
                let others = boxes.iter().enumerate().filter(|(other, _)| *other != at);
                if is_on && others.map(|(_, b)| b).any(is_beyond) {
                    seen.on_lines[usize::from(b[side] > 0.0)][side] += 1;
                }
            }
        }
        let points = boxes.iter().map(|&b| {
            let count = 20 + r.below(200) as usize;
            tile(&mut r, b, count)
        });
        let points: Vec<_> = points.collect();
        let stages = stages(&mut r, res);
        let dir = Dir::new();
        let files = written(&dir, &points);
        let catalog = json!({"independent_files": true});
        let of = |files: &[String]| {
            let made = run(files, &catalog, &stages, 2);
            let places = features(&made.files["t.geojson"]);
            (made, places.into_iter().collect::<BTreeMap<_, _>>())
        };
        let (all, places) = of(&files);
        // Every value is sure, since nothing is beside a file.
        let told = all.warnings.iter().any(|text| text.contains("sure"));
        assert!(!told, "seed {seed} {boxes:?}: {:?}", all.warnings);
        let (mut filtered, mut grown) = (Vec::new(), Vec::new());
        for (at, file) in files.iter().enumerate() {
            let (alone, own) = of(std::slice::from_ref(file));
            let stem = format!("tile_{at}");
            let told = |what: &str| format!("seed {seed}, {stem} {boxes:?}: {what}");
            for what in ["r.tif", "f.tif", "p.las"] {
                let name = format!("{stem}_{what}");
                let of = |made: &Made| made.files.get(&name).cloned();
                assert!(of(&all) == of(&alone), "{}", told(what));
            }
            let tops = |made: &Made| -> Vec<Place> {
                let tops = features(&made.files[&format!("{stem}_t.geojson")]);
                tops.into_iter().map(|(_, place)| place).collect()
            };
            assert_eq!(tops(&all), tops(&alone), "{}", told("tops"));
            let name = format!("{stem}_c.tif");
            let image = alone.image(&name);
            let of_alone = crowns(&image, &own);
            assert!(
                crowns(&all.image(&name), &places) == of_alone,
                "{}",
                told("crowns")
            );
            grown.push((image, of_alone));
            if alone.files.contains_key("f.tif") {
                let image = alone.image("f.tif");
                let cells = values(&image);
                filtered.push((image, cells));
            }
        }
        // The rasters of the run hold what the files give, and nothing beyond them.
        let of = format!("seed {seed} {boxes:?}");
        let image = all.image("c.tif");
        let cells = crowns(&image, &places);
        seen.shared[0] += is_first_of((&image, &cells), &grown, res, &of);
        if !filtered.is_empty() {
            let image = all.image("f.tif");
            seen.shared[1] += is_first_of((&image, &values(&image)), &filtered, res, &of);
        }
    }
    seen
}

/// The bits of the values, `None` without data.
fn values(image: &Image) -> Vec<Option<u32>> {
    let cells = image.bands[0].1.iter();
    cells.map(|v| (*v != NODATA).then(|| v.to_bits())).collect()
}

#[test]
fn files_give_what_they_give_alone() {
    // Edges on lines on each side, at places of both signs, and cells of several files.
    let seen = check([42, 78, 152, 190]);
    assert!(seen.shared.iter().all(|&n| n > 0), "{:?}", seen.shared);
}

/// More of them. The name is that of the tests that the nightly run takes.
#[test]
#[ignore = "takes minutes without optimizations"]
fn large_fixtures_many_files_give_what_they_give_alone() {
    let mut seen = Seen::default();
    // One of four parts each.
    std::thread::scope(|scope| {
        let part = |from: u64| scope.spawn(move || check((from..300).step_by(4)));
        for part in [0, 1, 2, 3].map(part) {
            seen.add(&part.join().unwrap());
        }
    });
    let on_lines = seen.on_lines.iter().flatten();
    assert!(on_lines.clone().all(|&n| n > 5), "{:?}", seen.on_lines);
    assert!(seen.shared.iter().all(|&n| n > 100), "{:?}", seen.shared);
}

/// Nor do the stages that look at triangles and neighbours call anything not sure in a file
/// that is run alone, or advise a `buffer`, which they do in a run over both files.
#[test]
fn no_stage_advises_a_buffer_for_a_file_alone() {
    let dir = Dir::new();
    let mut r = Rng(5);
    let boxes = [[0.0, 0.0, 140.0, 90.0], [140.6, 0.0, 300.0, 90.0]];
    let files = written(&dir, &boxes.map(|b| tile(&mut r, b, 12)));
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "triangulate", "uid": "m", "max_edge": 0, "use_attribute": "Z",
                "output": dir.text("*_m.geojson")},
            {"algoname": "rasterize", "uid": "r", "connect": "m", "res": 1,
                "output": dir.text("*_r.tif")},
            {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean",
                "output": dir.text("*_f.tif")},
            {"algoname": "hulls", "connect": "m", "output": dir.text("*_h.geojson")},
            {"algoname": "svd", "k": 8, "r": 0, "features": "s"},
            {"algoname": "transform_with", "connect": "m"},
        ])
    };
    let warnings = |catalog: Value| -> Vec<String> {
        let told = run(&files, &catalog, &stages, 2).warnings.into_iter();
        told.filter(|w| w.contains("buffer") || w.contains("sure"))
            .collect()
    };
    let both = warnings(json!({}));
    println!("{both:?}");
    assert!(both.len() > 2, "{both:?}");
    let alone = warnings(json!({"independent_files": true}));
    assert!(alone.is_empty(), "{alone:?}");
}

/// Two files that lie apart, and points without a cell that has a value, which take the
/// nearest one. With both files in one run that can lie in the other, or beyond what a
/// chunk has read, and a warning says so. A file that is run alone has no other: each value
/// is sure, whether of `rasterize` or of a filter. A raster of another run can go on beside
/// the file, and there no larger `buffer` is advised, which `independent_files` excludes.
#[test]
fn a_file_alone_is_sure_of_its_nearest_cells() {
    let dir = Dir::new();
    // The first points of each file are low, and only these are in the raster.
    let points = |x: i32, low: i32| -> Vec<[i32; 3]> {
        let of = |i: i32| [x + 100 * i + 50, 50 + 100 * (i % 5), 2000];
        let mut all: Vec<_> = (0..20).map(of).collect();
        all.extend((0..5).map(|i| [low, 50 + 100 * i, 100 + i]));
        all
    };
    let files = written(&dir, &[points(0, 50), points(2300, 2350)]);
    let raster = json!({"algoname": "rasterize", "uid": "r", "res": 1, "method": "max",
        "filter": "Z < 10"});
    let whole = dir.text("whole.tif");
    let mut written = raster.clone();
    written["output"] = whole.clone().into();
    let made = run(&files, &json!({}), &|_| json!([written]), 1);
    assert!(made.warnings.is_empty());
    let loaded = json!({"algoname": "load_raster", "uid": "r", "file": whole});
    let focal = json!({"algoname": "focal", "uid": "f", "connect": "r", "size": 1, "fun": "max"});
    let alone = json!({"independent_files": true});
    for (stages, is_loaded) in [
        (vec![raster.clone()], false),
        (vec![raster, focal], false),
        (vec![loaded], true),
    ] {
        for (catalog, is_alone) in [(json!({}), false), (alone.clone(), true)] {
            let of = |dir: &Dir| {
                let mut all = stages.clone();
                let last = all.last().unwrap()["uid"].clone();
                all.push(json!({"algoname": "transform_with", "connect": last}));
                all.push(json!({"algoname": "write_las", "output": dir.text("*.las")}));
                Value::Array(all)
            };
            let warnings = run(&files, &catalog, &of, 2).warnings;
            let unsure: Vec<_> = warnings.iter().filter(|w| w.contains("not sure")).collect();
            println!("{is_loaded} {is_alone}: {warnings:?}");
            assert_eq!(
                unsure.len(),
                usize::from(is_loaded || !is_alone),
                "{warnings:?}"
            );
            for warning in unsure {
                assert_eq!(warning.contains("larger than"), !is_alone, "{warning}");
                let helps = "; a `buffer`, without `independent_files`, makes them fewer";
                assert_eq!(warning.ends_with(helps), is_alone, "{warning}");
            }
        }
    }
}

/// COPC files of these points, which a loaded run can cut into pieces.
fn copc(dir: &Dir, points: &[Vec<[i32; 3]>]) -> Vec<String> {
    let of = |(at, file): (usize, String)| {
        let made = run(
            &[file],
            &json!({}),
            &|dir| json!([{"algoname": "write_las", "output": dir.text("a.copc.laz")}]),
            1,
        );
        let name = dir.text(&format!("cut_{at}.copc.laz"));
        std::fs::write(&name, &made.files["a.copc.laz"]).unwrap();
        name
    };
    written(dir, points)
        .into_iter()
        .enumerate()
        .map(of)
        .collect()
}

/// A run of files alone, those of more points than `target` cut, and how many pieces it has.
fn cut(files: &[String], stages: &dyn Fn(&Dir) -> Value, target: Option<u64>) -> (Made, usize) {
    let dir = Dir::new();
    let catalog = json!({"independent_files": true});
    let text = String::from_utf8(text(files, &catalog, &stages(&dir))).unwrap();
    split_or_not(&text, &dir, WAYS[2], target)
}

/// The pieces of a file see trees of each other, and none of another file has their number,
/// though trees there have the same row and column: in a run over cut files each has the
/// crowns that it has in a run of its own that cuts it. That holds too for a crown whose
/// tree is no feature, since the piece that would own it does not find it.
#[test]
fn the_crowns_of_cut_files_have_no_tree_of_another() {
    crowns_of_cut_files(40.0, 0..2);
}

/// The same where the files overlap, and cells between them have trees of both.
#[test]
fn the_crowns_of_cut_files_that_overlap_have_no_tree_of_another() {
    crowns_of_cut_files(5.0, 0..2);
}

/// Two files, the second so far to the east of the first.
fn crowns_of_cut_files(by: f64, seeds: std::ops::Range<u64>) {
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "rasterize", "uid": "r", "res": 1, "method": "max"},
            {"algoname": "local_maximum", "uid": "t", "ws": 3, "min_height": 1, "connect": "r",
                "output": dir.text("t.geojson")},
            {"algoname": "region_growing", "connect1": "r", "connect2": "t", "th_tree": 1,
                "max_cr": 6, "output": dir.text("c.tif")},
        ])
    };
    // A crown without a feature has no place, and is like any other such.
    let of = |files: &[String]| -> (Image, Vec<Option<Option<Place>>>, usize) {
        let (made, pieces) = cut(files, &stages, Some(100));
        assert!(pieces > 3 * files.len(), "{pieces}");
        let places: BTreeMap<_, _> = features(&made.files["t.geojson"]).into_iter().collect();
        let image = made.image("c.tif");
        let cells = image.bands[0].1.iter();
        let tree = |v: &f32| (*v != NODATA).then(|| places.get(&(*v as usize)).copied());
        let cells: Vec<_> = cells.map(tree).collect();
        let without = cells.iter().filter(|cell| **cell == Some(None)).count();
        (image, cells, without)
    };
    let mut without = 0;
    for seed in seeds {
        let mut r = Rng(seed);
        let dir = Dir::new();
        let points = [0.0, by].map(|x| tile(&mut r, [x, 0.0, x + 20.0, 20.0], 600));
        let files = copc(&dir, &points);
        let (image, cells, _) = of(&files);
        let alone = files.iter().map(|file| {
            let (image, cells, count) = of(std::slice::from_ref(file));
            without += count;
            (image, cells)
        });
        let alone: Vec<_> = alone.collect();
        is_first_of((&image, &cells), &alone, 1.0, &format!("seed {seed}, {by}"));
    }
    assert!(without > 0);
}

/// The pieces of a file that was cut have no buffer, so a value can go by points or cells
/// of another piece, and is said not to be sure. Of the file as a whole each is, and a
/// file beside it changes nothing.
#[test]
fn a_cut_file_is_not_sure_of_its_values() {
    let dir = Dir::new();
    let mut r = Rng(1);
    let points = [0.3, 20.2].map(|x| tile(&mut r, [x, 0.3, x + 19.7, 20.0], 900));
    let files = copc(&dir, &points);
    let unsure = |files: &[String], mid: &Value, target| -> (usize, usize) {
        let stages = |dir: &Dir| {
            let mut all = mid.as_array().unwrap().clone();
            all.push(json!({"algoname": "transform_with", "connect": "g"}));
            all.push(json!({"algoname": "write_las", "output": dir.text("o.las")}));
            Value::Array(all)
        };
        let (made, pieces) = cut(files, &stages, target);
        let told = made.warnings.iter().filter(|w| w.contains("not sure"));
        let count = told.map(|w| {
            let count = w.split("the value of ").nth(1).unwrap();
            count.split(' ').next().unwrap().parse::<usize>().unwrap()
        });
        (count.sum(), pieces)
    };
    let mean = json!([{"algoname": "rasterize", "uid": "g", "res": 1, "method": "mean"}]);
    let focal = json!([{"algoname": "rasterize", "uid": "a", "res": 1, "method": "max"},
        {"algoname": "focal", "uid": "g", "connect": "a", "size": 5, "fun": "mean"}]);
    for mid in [mean, focal] {
        assert_eq!(unsure(&files, &mid, None), (0, 0));
        let [a, b] = [0, 1].map(|at| unsure(&files[at..=at], &mid, Some(250)));
        assert!(a.0 > 50 && b.0 > 50 && a.1 > 3 && b.1 > 3, "{a:?} {b:?}");
        assert_eq!(unsure(&files, &mid, Some(250)), (a.0 + b.0, a.1 + b.1));
    }
}
