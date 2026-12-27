//! Filters of cells over files that do not touch (DM-30, D356, D357): the raster of a run
//! by file or by grid has the cells between them that a run in one chunk has.

use std::collections::BTreeMap;

use lasrust_core::NODATA;
use lasrust_engine::describe::describe;
use lasrust_engine::pipeline;
use serde_json::{Value, json};

use super::corpus::Image;
use super::filtered::focal_of;
use super::made::{Dir, Input, text};
use super::random::Rng;
use super::runs::{FAR, Made, Way, made};
use super::woods::found;

/// A LAS file, version 1.2, of the points that are stored so in this scale.
pub fn las(points: &[[i32; 3]], scale: f64) -> Vec<u8> {
    let mut all = vec![0; 227];
    let mut put = |at: usize, bytes: &[u8]| all[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"LASF");
    put(24, &[1, 2]);
    put(94, &227_u16.to_le_bytes());
    put(96, &227_u32.to_le_bytes());
    put(105, &20_u16.to_le_bytes());
    let count = (points.len() as u32).to_le_bytes();
    put(107, &count);
    put(111, &count);
    for axis in 0..3 {
        put(131 + 8 * axis, &scale.to_le_bytes());
        let of = || points.iter().map(|point| point[axis]);
        let ends = [of().max().unwrap(), of().min().unwrap()];
        for (at, end) in ends.into_iter().enumerate() {
            let end = f64::from(end) * scale;
            put(179 + 16 * axis + 8 * at, &end.to_le_bytes());
        }
    }
    for point in points {
        all.extend(point.iter().flat_map(|v| v.to_le_bytes()));
        all.extend([0, 0, 0b0000_1001, 1, 0, 0, 0, 0]);
    }
    all
}

/// The points of a tile from one corner to another, in metres, with one in each corner.
pub fn tile(r: &mut Rng, [x0, y0, x1, y1]: [f64; 4], count: usize) -> Vec<[i32; 3]> {
    let [x0, y0, x1, y1] = [x0, y0, x1, y1].map(|v| (v * 100.0).round() as i32);
    let mut of = |low: i32, high: i32| low + r.below((high - low) as u64 + 1) as i32;
    let mut all = vec![[x0, y0, 900], [x1, y1, 700], [x0, y1, 500], [x1, y0, 1100]];
    all.extend((0..count).map(|_| [of(x0, x1), of(y0, y1), of(0, 2000)]));
    all
}

/// Files in a directory.
pub fn written(dir: &Dir, tiles: &[Vec<[i32; 3]>]) -> Vec<String> {
    let write = |(at, tile): (usize, &Vec<[i32; 3]>)| {
        let name = dir.text(&format!("tile_{at}.las"));
        std::fs::write(&name, las(tile, 0.01)).unwrap();
        name
    };
    tiles.iter().enumerate().map(write).collect()
}

pub fn run(
    files: &[String],
    catalog: &Value,
    stages: &dyn Fn(&Dir) -> Value,
    threads: usize,
) -> Made {
    let dir = Dir::new();
    let text = String::from_utf8(text(files, catalog, &stages(&dir))).unwrap();
    let way = Way {
        threads,
        budget: 1 << 30,
        keep_going: false,
    };
    made(&text, &dir, way, &|| false).well()
}

/// That a run in chunks makes the rasters of one in one chunk; how many cells of the last
/// of them have a value.
fn is_that_of_one(files: &[String], catalog: &Value, stages: &dyn Fn(&Dir) -> Value) -> usize {
    data_of(&as_one(files, catalog, stages))
}

/// The last raster of a run in one chunk, when one in chunks makes the same rasters.
fn as_one(files: &[String], catalog: &Value, stages: &dyn Fn(&Dir) -> Value) -> Image {
    let one = run(files, &json!({"chunk": 1e6}), stages, 1);
    let mut last = None;
    for name in one.files.keys() {
        let expected = one.image(name);
        for threads in [1, 4] {
            let found = run(files, catalog, stages, threads).image(name);
            assert_eq!((found.size, found.origin), (expected.size, expected.origin));
            for ((_, found), (_, expected)) in found.bands.iter().zip(&expected.bands) {
                let ncols = one.image(name).size[0] as usize;
                let differ = found.iter().zip(expected).enumerate();
                let differ = differ.filter(|(_, (a, b))| a.to_bits() != b.to_bits());
                let differ: Vec<_> = differ
                    .map(|(at, values)| ([at / ncols, at % ncols], values))
                    .collect();
                assert!(
                    differ.is_empty(),
                    "{name} {catalog} {threads}: {} cells, {:?}",
                    differ.len(),
                    &differ[..differ.len().min(4)]
                );
            }
        }
        last = Some(expected);
    }
    last.unwrap()
}

fn data_of(image: &Image) -> usize {
    let of = |(_, cells): &(String, Vec<f32>)| cells.iter().filter(|v| **v != NODATA).count();
    image.bands.iter().map(of).sum()
}

/// Three tiles of 20 m that lie 6 m apart.
fn three_tiles() -> Vec<Vec<[i32; 3]>> {
    let mut r = Rng(3);
    let places = [0.0, 26.0, 52.0];
    let of = |x: f64| tile(&mut r, [100.0 + x, 200.0, 120.0 + x, 220.0], 4000);
    places.map(of).to_vec()
}

/// Tiles that lie apart: the filters have values between them, whatever cuts the run.
/// Alone `pit_fill` makes none beside a wide gap (ST-22), but it changes those of a
/// `rasterize` with a window.
#[test]
fn filters_reach_over_the_gaps_between_files() {
    let dir = Dir::new();
    // Nearly flat, or most cells are pits and are filled from others that are.
    let flat = |[x, y, z]: [i32; 3]| [x, y, 1000 + z / 100];
    let tiles = three_tiles().into_iter();
    let tiles: Vec<Vec<_>> = tiles.map(|t| t.into_iter().map(flat).collect()).collect();
    let files = written(&dir, &tiles);
    for (window, filter) in [
        (1, json!({"algoname": "focal", "size": 7})),
        (7, json!({"algoname": "pit_fill"})),
        (
            7,
            json!({"algoname": "pit_fill", "lap_size": 5, "med_size": 5, "dil_radius": 1}),
        ),
    ] {
        let stages = |dir: &Dir| {
            let mut filter = filter.clone();
            filter["connect"] = json!("r");
            filter["output"] = dir.text("a.tif").into();
            json!([{"algoname": "rasterize", "uid": "r", "res": 1, "window": window,
                "method": "max"}, filter])
        };
        for catalog in [json!({}), json!({"chunk": 10}), json!({"chunk": 17})] {
            let image = as_one(&files, &catalog, &stages);
            let ncols = image.size[0] as usize;
            let cells = image.bands[0].1.iter().enumerate();
            let between = cells.filter(|(at, v)| {
                let x = image.origin[0] + (at % ncols) as f64;
                (122.0..124.0).contains(&x) && **v != NODATA
            });
            let between = between.count();
            assert!(between > 10, "{filter}");
        }
    }
}

/// Files in an L, of two sizes, and a chain of three stages, each with a file.
#[test]
fn a_chain_reaches_into_the_corner_of_an_l() {
    let mut r = Rng(5);
    let l = [
        tile(&mut r, [10.0, 10.0, 24.0, 24.0], 200),
        tile(&mut r, [24.0, 10.0, 38.3, 24.0], 200),
        tile(&mut r, [10.0, 24.5, 24.0, 40.0], 200),
    ];
    let two = [
        tile(&mut r, [10.0, 10.0, 40.0, 40.0], 900),
        tile(&mut r, [47.0, 22.0, 55.0, 31.0], 80),
    ];
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "rasterize", "uid": "r", "res": 1, "window": 3, "method": ["z_mean"],
                "output": dir.text("a.tif")},
            {"algoname": "focal", "uid": "f", "connect": "r", "size": 5, "fun": "median",
                "output": dir.text("b.tif")},
            {"algoname": "pit_fill", "connect": "f", "output": dir.text("c.tif")},
        ])
    };
    for tiles in [&l[..], &two[..]] {
        let dir = Dir::new();
        let files = written(&dir, tiles);
        for catalog in [json!({}), json!({"chunk": 9})] {
            assert!(is_that_of_one(&files, &catalog, &stages) > 300);
        }
    }
}

/// A point on a line of cells counts in one cell farther than the window of these is wide,
/// as its coordinates are rounded (D142), and a filter goes on from there.
#[test]
fn points_on_the_lines_of_cells_reach_one_farther() {
    let mut r = Rng(17);
    let mut farther = 0;
    for (res, cells) in [(0.1, 3.0), (0.1, 5.0), (0.2, 3.0), (0.2, 5.0)] {
        for _ in 0..6 {
            // Edges on lines, and as many cells between the files as nobody reaches.
            let [x, y] = [0, 1].map(|_| r.below(4000) as f64 * res);
            let side = 12.0 * res;
            let of = |x: f64| [x, y, x + side, y + side];
            let tiles = [of(x), of(x + side + 14.0 * res)].map(|b| tile(&mut r, b, 60));
            let dir = Dir::new();
            let files = written(&dir, &tiles);
            let stages = |dir: &Dir| {
                json!([
                    {"algoname": "rasterize", "uid": "r", "res": res, "window": cells * res,
                        "method": "z_mean"},
                    {"algoname": "focal", "connect": "r", "size": 3.0 * res,
                        "output": dir.text("a.tif")},
                ])
            };
            assert!(is_that_of_one(&files, &json!({}), &stages) > 100);
            let plan = Input::new(&files, &json!({}), &stages(&dir));
            let width = plan.plan().chunks().buffer().width();
            let least = ((cells - 1.0) / 2.0 + 1.0) * res;
            farther += usize::from(width > least);
        }
    }
    assert!(farther > 0);
}

/// Nothing is written in the tile of a `noprocess` source, and no more is read for it
/// (D383).
#[test]
fn a_source_that_is_not_asked_for_is_no_gap() {
    let dir = Dir::new();
    let mut r = Rng(23);
    let at = |x: f64| [100.0 + x, 200.0, 120.0 + x, 220.0];
    // The second touches the first, the third is 6 m from it.
    let tiles = [0.0, 20.0, 46.0].map(|x| tile(&mut r, at(x), 2000));
    let files = written(&dir, &tiles);
    let stages = |dir: &Dir| {
        json!([{"algoname": "rasterize", "uid": "r", "res": 1, "method": "max"},
            {"algoname": "focal", "connect": "r", "size": 9, "output": dir.text("a.tif")}])
    };
    let width = |files: &[String], catalog: Value| {
        let input = Input::new(files, &catalog, &stages(&dir));
        input.plan().chunks().buffer().width()
    };
    let touching = width(&files[..2], json!({}));
    assert_eq!(
        width(&files[..2], json!({"noprocess": [false, true]})),
        touching
    );
    // 6 m lie between the second and the third.
    let catalog = json!({"noprocess": [false, true, false]});
    assert!(width(&files, catalog.clone()) > 6.0);
    let all = run(&files, &json!({}), &stages, 1).image("a.tif");
    let found = run(&files, &catalog, &stages, 4).image("a.tif");
    let ncols = found.size[0] as usize;
    let mut between = 0;
    for (at, (value, of_all)) in found.bands[0].1.iter().zip(&all.bands[0].1).enumerate() {
        let x = found.origin[0] + (at % ncols) as f64;
        if (121.0..139.0).contains(&x) {
            assert_eq!(*value, NODATA, "{x}");
        } else if (142.0..145.0).contains(&x) {
            // The third reaches here, with the values of a run that asks for all.
            between += usize::from(*value != NODATA);
            assert!(
                *value == NODATA || value.to_bits() == of_all.to_bits(),
                "{x}"
            );
        }
    }
    assert!(between > 30, "{between}");
}

/// D440: a file that is `noprocess` gives its points to the surfaces that later stages
/// take, up to and beyond its edge: what the others make is what they make in a run of all
/// files. In its own region nothing is written.
#[test]
fn a_source_that_is_not_asked_for_is_in_the_surfaces_of_others() {
    let dir = Dir::new();
    let mut r = Rng(41);
    let trees: Vec<[f64; 3]> = (0..60)
        .map(|_| [r.below(6000), r.below(4000), 500 + r.below(1500)].map(|v| v as f64))
        .collect();
    // Hills of 0 to 20 m over six tiles of 20 m, with no point on an edge of two: the file
    // that has it goes by which are asked for (D266, D430).
    let mut wood = |x: i32, y: i32| {
        let [x, y] = [x, y].map(f64::from);
        let points = tile(&mut r, [x + 0.01, y + 0.01, x + 19.99, y + 19.99], 600);
        let heights = points.into_iter().map(|[x, y, z]| {
            let from = |t: &[f64; 3]| t[2] - 3.0 * (f64::from(x) - t[0]).hypot(f64::from(y) - t[1]);
            let height = trees.iter().map(from).fold(0.0, f64::max);
            [x, y, height.round() as i32 + z % 10]
        });
        heights.collect::<Vec<_>>()
    };
    let tiles: Vec<_> = (0..6).map(|n| wood(n % 3 * 20, n / 3 * 20)).collect();
    let files = written(&dir, &tiles);
    let triangles = json!([{"algoname": "triangulate", "uid": "t", "max_edge": 0,
            "use_attribute": "Z"},
        {"algoname": "rasterize", "uid": "s", "connect": "t", "res": 1}]);
    let surface = json!([{"algoname": "spikefree", "uid": "s", "res": 1, "freeze_distance": 1}]);
    for (first, taken, left_out) in [
        (&triangles, "s", &[1][..]),
        (&triangles, "f", &[0, 4]),
        (&surface, "s", &[0, 4]),
        (&surface, "p", &[1]),
    ] {
        // Files of chunks, which hold the cells of their regions alone, or files of the run.
        let stages = |each: &'static str| {
            move |dir: &Dir| {
                let to = |name: &str| dir.text(&format!("{each}{name}"));
                let mut all = first.as_array().unwrap().clone();
                all.extend([
                    json!({"algoname": "focal", "uid": "f", "connect": "s", "size": 5,
                        "fun": "mean", "output": to("f.tif")}),
                    json!({"algoname": "pit_fill", "uid": "p", "connect": "s",
                        "output": to("p.tif")}),
                    json!({"algoname": "local_maximum", "uid": "l", "connect": "s", "ws": 5,
                        "min_height": 2, "output": dir.text("l.geojson")}),
                    json!({"algoname": "region_growing", "connect1": "s", "connect2": "l",
                        "output": to("g.tif")}),
                    json!({"algoname": "transform_with", "connect": taken}),
                    json!({"algoname": "rasterize", "res": 1, "method": ["max", "min"],
                        "output": to("c.tif")}),
                ]);
                Value::Array(all)
            }
        };
        let is_left_out: Vec<bool> = (0..6).map(|n| left_out.contains(&n)).collect();
        let asked = json!({"buffer": 20, "noprocess": is_left_out});
        let all = run(&files, &json!({"buffer": 20}), &stages("*_"), 4);
        let found = run(&files, &asked, &stages("*_"), 4);
        let mut compared = 0;
        for (name, bytes) in found
            .files
            .iter()
            .filter(|(name, _)| name.ends_with(".tif"))
        {
            let what = format!("{name} {left_out:?} {taken} {}", first[0]["algoname"]);
            if name.ends_with("g.tif") {
                // The trees have other numbers when fewer are in the run.
                let crowns = |of: &Made| -> Vec<bool> {
                    let image = of.image(name);
                    image.bands[0].1.iter().map(|v| *v == NODATA).collect()
                };
                assert!(crowns(&found) == crowns(&all), "{what}");
            } else {
                let bands = |of: &Made| of.image(name).bands;
                let (ours, of_all) = (bands(&found), bands(&all));
                for ((_, ours), (_, of_all)) in ours.iter().zip(&of_all) {
                    let differ = ours.iter().zip(of_all).enumerate();
                    let differ: Vec<_> = differ.filter(|(_, (a, b))| a != b).take(4).collect();
                    assert!(differ.is_empty(), "{what}: {differ:?}");
                }
                assert!(*bytes == all.files[name], "{what}");
            }
            compared += 1;
        }
        assert_eq!(compared, 4 * (6 - left_out.len()));
        let is_in = |[x, y]: [f64; 2]| {
            let tile = (x / 20.0) as usize + 3 * (y / 20.0) as usize;
            left_out.contains(&tile)
        };
        let tops = |of: &Made| -> Vec<[f64; 2]> {
            let made: Value = serde_json::from_slice(&of.files["l.geojson"]).unwrap();
            let features = made["features"].as_array().unwrap().iter();
            let places = features
                .map(|f| [0, 1].map(|axis| f["geometry"]["coordinates"][axis].as_f64().unwrap()));
            let mut places: Vec<_> = places.collect();
            places.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
            places
        };
        let (tops, mut of_all) = (tops(&found), tops(&all));
        of_all.retain(|place| !is_in(*place));
        assert!(tops.len() > 10 && tops == of_all, "{left_out:?} {first}");
        // Nor does a raster of the run have a value there, the edge aside.
        let merged = run(&files, &asked, &stages(""), 2);
        for name in ["f.tif", "p.tif", "g.tif", "c.tif"] {
            let image = merged.image(name);
            let (ncols, [west, north, _]) = (image.size[0] as usize, image.origin);
            let mut inside = 0;
            for (at, value) in image.bands[0].1.iter().enumerate() {
                let place = [
                    west + (at % ncols) as f64 + 0.5,
                    north - (at / ncols) as f64 - 0.5,
                ];
                let is_deep = place.iter().all(|v| (1.0..19.0).contains(&(v % 20.0)));
                if is_deep && is_in(place) {
                    assert_eq!(*value, NODATA, "{name} {place:?}");
                    inside += 1;
                }
            }
            assert_eq!(inside, 18 * 18 * left_out.len());
        }
    }
}

/// D440 and DM-29: with the region of such a file come the cells beside it that the points
/// on its closed edges bring, also where a gap follows and the edges lie on lines of cells.
#[test]
fn the_edges_of_a_source_that_is_not_asked_for_are_in_the_surfaces_too() {
    const SIDE: i32 = 15;
    for (seed, gap) in [(51, 1), (52, 2), (53, 3), (54, 4)] {
        let dir = Dir::new();
        let mut r = Rng(seed);
        let trees: Vec<[f64; 3]> = (0..60)
            .map(|_| [r.below(4000), r.below(4000), 500 + r.below(1500)].map(|v| v as f64))
            .collect();
        let west_south = |n: i32| [n % 2, n / 2].map(|at| at * (SIDE + gap));
        let mut wood = |n: i32| {
            let [x, y] = west_south(n).map(f64::from);
            let [east, north] = [x, y].map(|v| v + f64::from(SIDE));
            // Beside those in the corners twelve lie on each edge.
            let mut points = tile(&mut r, [x, y, east, north], 300);
            for _ in 0..12 {
                let mut on = |of: [f64; 4]| points.extend(tile(&mut r, of, 1));
                on([x, y, x, north]);
                on([east, y, east, north]);
                on([x, y, east, y]);
                on([x, north, east, north]);
            }
            let heights = points.into_iter().map(|[x, y, z]| {
                let from =
                    |t: &[f64; 3]| t[2] - 3.0 * (f64::from(x) - t[0]).hypot(f64::from(y) - t[1]);
                let height = trees.iter().map(from).fold(0.0, f64::max);
                [x, y, height.round() as i32 + z % 30]
            });
            heights.collect::<Vec<_>>()
        };
        let files = written(&dir, &[0, 1, 2, 3].map(&mut wood));
        let stages = |dir: &Dir| {
            json!([{"algoname": "spikefree", "uid": "s", "res": 1, "freeze_distance": 1,
                    "output": dir.text("*_s.tif")},
                {"algoname": "focal", "connect": "s", "size": 5, "fun": "mean",
                    "output": dir.text("*_f.tif")},
                {"algoname": "pit_fill", "connect": "s", "output": dir.text("*_p.tif")}])
        };
        let all = run(&files, &json!({"buffer": 30}), &stages, 4);
        for left_out in 0..4 {
            let asked = [0, 1, 2, 3].map(|n| n == left_out);
            let found = run(
                &files,
                &json!({"buffer": 30, "noprocess": asked}),
                &stages,
                4,
            );
            let names = found.files.keys().filter(|name| name.ends_with(".tif"));
            let mut compared = 0;
            for name in names {
                let (ours, of_all) = (found.image(name), all.image(name));
                assert_eq!((ours.size, ours.origin), (of_all.size, of_all.origin));
                let ncols = ours.size[0] as usize;
                let pairs = ours.bands[0].1.iter().zip(&of_all.bands[0].1);
                let differ: Vec<_> = pairs
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .map(|(at, pair)| ([at % ncols, at / ncols], pair))
                    .take(4)
                    .collect();
                assert!(
                    differ.is_empty(),
                    "seed {seed}, without {left_out}: {name} {differ:?}"
                );
                compared += 1;
            }
            assert_eq!(compared, 9);
        }
    }
}

/// Where the regions of the chunks leave no cell out, nothing more is read; else as much
/// as the farthest cell needs, and never more than the filter reaches.
#[test]
fn only_gaps_make_the_buffer_larger() {
    let mut r = Rng(11);
    let mut width = |boxes: &[[f64; 4]], stages: Value, catalog: Value| {
        let dir = Dir::new();
        let tiles: Vec<_> = boxes.iter().map(|b| tile(&mut r, *b, 5)).collect();
        let files = written(&dir, &tiles);
        Input::new(&files, &catalog, &stages)
            .plan()
            .chunks()
            .buffer()
            .width()
    };
    let to = |stage: &str, output: &str| {
        json!([{"algoname": "rasterize", "uid": "r", "res": 1, "method": "max"},
            {"algoname": stage, "connect": "r", "size": 7, "output": output}])
    };
    let pits = |output: &str| {
        json!([{"algoname": "rasterize", "uid": "r", "res": 1, "method": "max"},
            {"algoname": "pit_fill", "connect": "r", "output": output}])
    };
    let at = |x: f64| [100.0 + x, 200.0, 120.0 + x, 220.0];
    let (touch, near) = ([at(0.0), at(20.01)], [at(0.0), at(26.0)]);
    let far = [at(0.0), at(300.0)];
    assert_eq!(width(&touch, pits("a.tif"), json!({})), 24.0);
    assert_eq!(width(&touch, pits("a.tif"), json!({"chunk": 10})), 24.0);
    // Of the columns between them the third is the farthest, or the second when both
    // files are aligned into them.
    let found = width(&near, pits("a.tif"), json!({}));
    assert!((25.0..=27.0).contains(&found), "{found}");
    assert_eq!(width(&far, pits("a.tif"), json!({})), 47.0);
    assert_eq!(width(&far, to("focal", "a.tif"), json!({})), 7.0);
    // Files of chunks have the cells of their regions alone, and without a file nothing
    // is written.
    assert_eq!(width(&far, pits("*_a.tif"), json!({})), 24.0);
    assert_eq!(width(&far, pits("a.vrt"), json!({})), 24.0);
    assert_eq!(width(&far, pits(""), json!({})), 24.0);
}

/// What a surface has between files goes by the points of the chunk, and is no data, also
/// for a filter that takes it (D357).
#[test]
fn a_surface_has_no_values_between_files() {
    let dir = Dir::new();
    let files = written(&dir, &three_tiles());
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "spikefree", "uid": "s", "res": 1, "freeze_distance": 2,
                "output": dir.text("s.tif")},
            {"algoname": "focal", "connect": "s", "size": 3, "output": dir.text("f.tif")},
        ])
    };
    let one = run(&files, &json!({"chunk": 1e6}), &stages, 1);
    let mut before: Option<BTreeMap<String, Vec<u8>>> = None;
    for threads in [1, 4, 8] {
        let found = run(&files, &json!({}), &stages, threads);
        let (surface, focal) = (found.image("s.tif"), found.image("f.tif"));
        let (ncols, origin) = (surface.size[0] as usize, surface.origin[0]);
        for (at, value) in surface.bands[0].1.iter().enumerate() {
            let x = origin + (at % ncols) as f64 + 0.5;
            let is_between = [(121.5, 124.5), (147.5, 150.5)]
                .iter()
                .any(|&(a, b)| a < x && x < b);
            assert!(!is_between || *value == NODATA, "{x}: {value}");
        }
        assert!(data_of(&surface) < data_of(&one.image("s.tif")));
        // The filter takes the raster as it is written, and nothing from between files.
        let expected = focal_of(&surface, 3.0, "mean");
        let bits =
            |image: &Image| -> Vec<u32> { image.bands[0].1.iter().map(|v| v.to_bits()).collect() };
        assert!(bits(&focal) == bits(&expected));
        assert!(
            before.is_none_or(|before| before == found.files),
            "{threads}"
        );
        before = Some(found.files);
    }
}

fn check(seeds: std::ops::Range<u64>) {
    let (with_gap, values) = check_these(seeds);
    assert!(with_gap > 0 && values > 0, "{with_gap} {values}");
}

/// Tiles, and a chain of filters behind a raster whose stages are named by their numbers.
fn tiles_and_chain(r: &mut Rng) -> (Vec<Vec<[i32; 3]>>, Vec<Value>, f64) {
    let res = r.pick(&[0.1, 0.2, 0.5, 0.7, 1.0, 2.0]);
    let (mut tiles, mut at) = (Vec::new(), [50.0, 80.0]);
    for _ in 0..2 + r.below(3) {
        let side = [0, 1].map(|_| r.pick(&[4.0, 6.0, 9.3, 14.0]));
        let count = 5 + r.below(120) as usize;
        let ends = [at[0], at[1], at[0] + side[0], at[1] + side[1]];
        tiles.push(tile(r, ends, count));
        let axis = r.below(2) as usize;
        at[axis] += side[axis] + r.pick(&[0.0, 0.01, 0.6, 3.0, 6.0, 20.0]);
    }
    let mut chain = vec![json!({"algoname": "rasterize", "uid": "0", "res": res,
        "window": res * r.pick(&[1.0, 2.0, 3.0, 3.3, 5.0]),
        "method": r.pick(&["max", "z_mean", "count"])})];
    for number in 1..2 + r.below(3) {
        let mut stage = match r.below(2) {
            0 => json!({"algoname": "focal", "size": res * r.pick(&[1.5, 3.0, 5.0, 7.0]),
                "fun": r.pick(&["max", "mean", "median", "sum"])}),
            _ => json!({"algoname": "pit_fill", "lap_size": r.pick(&[3, 4, 5]),
                "thr_lap": 0.1, "thr_spk": -0.1, "med_size": r.pick(&[2, 3, 5]),
                "dil_radius": r.below(2)}),
        };
        stage["uid"] = number.to_string().into();
        stage["connect"] = (number - 1).to_string().into();
        chain.push(stage);
    }
    (tiles, chain, res)
}

fn check_these(seeds: std::ops::Range<u64>) -> (usize, usize) {
    let (mut with_gap, mut values) = (0, 0);
    for seed in seeds {
        let mut r = Rng(seed);
        let (tiles, chain, res) = tiles_and_chain(&mut r);
        let stages = |dir: &Dir| {
            let with = chain.iter().enumerate().map(|(at, stage)| {
                let mut stage = stage.clone();
                stage["output"] = dir.text(&format!("{at}.tif")).into();
                stage
            });
            Value::Array(with.collect())
        };
        let dir = Dir::new();
        let files = written(&dir, &tiles);
        let grid = json!({"chunk": r.pick(&[5.0, 7.7, 12.0])});
        println!("seed {seed}: {chain:?}");
        for catalog in [json!({}), grid] {
            values += is_that_of_one(&files, &catalog, &stages);
        }
        let text = text(&files, &json!({}), &stages(&dir));
        let read = pipeline::read(&text).unwrap().pipeline;
        let alone = describe(&read).into_iter().filter_map(|d| d.buffer);
        let alone: f64 = alone.map(|need| need.by_area).sum();
        let plan = Input::of(&text);
        with_gap += usize::from(plan.plan().chunks().buffer().width() > alone + 0.5 * res);
    }
    (with_gap, values)
}

/// The box of a region and the cells of the points on its lines leave a corner of the
/// block around both: a filter writes the value that it has there too (DM-30).
#[test]
fn a_corner_beside_the_cells_of_a_region_is_written() {
    check_these(137..138);
}

/// Crowns on that raster are those of a run in one chunk too, with a file of the filter and
/// without one: the raster that they grow on has the corner.
#[test]
fn crowns_have_a_corner_beside_the_cells_of_a_region() {
    let (tiles, mut chain, res) = tiles_and_chain(&mut Rng(137));
    // The first filter is the one without a cell beyond the regions.
    chain.truncate(2);
    let dir = Dir::new();
    let files = written(&dir, &tiles);
    for with_file in [false, true] {
        let stages = |dir: &Dir| {
            let mut all = chain.clone();
            let last = all.last_mut().unwrap();
            if with_file {
                last["output"] = dir.text("filtered.tif").into();
            }
            let last = last["uid"].clone();
            all.push(
                json!({"algoname": "local_maximum", "uid": "t", "connect": last,
                "ws": res, "min_height": 0, "output": dir.text("tops.geojson")}),
            );
            all.push(
                json!({"algoname": "region_growing", "connect1": last, "connect2": "t",
                "th_tree": 0, "th_seed": 0.1, "th_cr": 0.1, "max_cr": 10.0 * res,
                "output": dir.text("crowns.tif")}),
            );
            Value::Array(all)
        };
        let one = found(&files, &json!({"chunk": 1e6}), &stages, &FAR[..1]);
        // Each cell with a value is a tree, that of the corner too.
        let crowns = one.crowns.iter().flat_map(|(_, cells)| cells);
        assert_eq!(crowns.flatten().count(), one.tops.len());
        let by_file = found(&files, &json!({}), &stages, &FAR);
        assert!(one == by_file, "{with_file}");
    }
}

/// The raster of a file has values where no chunk is: a filter of it gives those of the
/// whole file in the regions of the chunks, wherever the file begins and ends, and none
/// between them.
#[test]
fn a_filter_of_a_file_has_values_in_the_regions_alone() {
    let dir = Dir::new();
    let files = written(&dir, &three_tiles());
    let mut r = Rng(5);
    // Farther than the tiles to the west, the north and the south, and less to the east.
    let whole = Dir::new();
    let ends = tile(&mut r, [90.0, 193.0, 165.0, 225.0], 9000);
    let of_whole = written(&whole, &[ends]);
    let base = |to: &Dir| {
        json!([{"algoname": "rasterize", "res": 1, "method": "max",
            "output": to.text("base.tif")}])
    };
    let made = run(&of_whole, &json!({}), &base, 1);
    let file = whole.text("base.tif");
    std::fs::write(&file, &made.files["base.tif"]).unwrap();
    let raster = made.image("base.tif");
    let place = |image: &Image, at: usize| {
        let ncols = image.size[0] as usize;
        let [col, row] = [at % ncols, at / ncols].map(|v| v as f64);
        [image.origin[0] + col + 0.5, image.origin[1] - row - 0.5]
    };
    let value = |image: &Image, [x, y]: [f64; 2]| {
        let [col, row] = [x - image.origin[0], image.origin[1] - y].map(f64::floor);
        let is_in =
            col >= 0.0 && row >= 0.0 && col < image.size[0] as f64 && row < image.size[1] as f64;
        let at = is_in.then(|| row as usize * image.size[0] as usize + col as usize);
        at.map_or(NODATA, |at| image.bands[0].1[at])
    };
    let expected = focal_of(&raster, 7.0, "mean");
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "load_raster", "uid": "r", "file": file},
            {"algoname": "focal", "uid": "a", "connect": "r", "size": 7,
                "output": dir.text("a.tif")},
            {"algoname": "pit_fill", "uid": "b", "connect": "a", "output": dir.text("b.tif")},
            {"algoname": "focal", "connect": "b", "size": 3, "fun": "max",
                "output": dir.text("c.tif")},
        ])
    };
    let one = run(&files, &json!({"chunk": 1e6}), &stages, 1);
    // Squares go on where their files end: nothing lies between them here.
    let is_by_file = |catalog: &Value| *catalog == json!({});
    let mut before = None;
    for (catalog, threads) in [
        (json!({"chunk": 1e6}), 1),
        (json!({}), 1),
        (json!({}), 4),
        (json!({"chunk": 9}), 4),
    ] {
        let found = run(&files, &catalog, &stages, threads);
        for name in ["a.tif", "b.tif", "c.tif"] {
            let (image, of_one) = (found.image(name), one.image(name));
            assert_eq!((image.size, image.origin), (of_one.size, of_one.origin));
            let (mut inside, mut between) = (0, 0);
            for (at, found) in image.bands[0].1.iter().enumerate() {
                let [x, y] = place(&image, at);
                let of_file = match name {
                    "a.tif" => value(&expected, [x, y]),
                    _ => of_one.bands[0].1[at],
                };
                let is_between = [(121.0, 126.0), (147.0, 152.0)]
                    .iter()
                    .any(|&(a, b)| a < x && x < b);
                if is_between && is_by_file(&catalog) {
                    between += usize::from(of_file != NODATA);
                    assert_eq!(*found, NODATA, "{name} {catalog} {x} {y}");
                } else {
                    inside += usize::from(of_file != NODATA);
                    assert_eq!(
                        found.to_bits(),
                        of_file.to_bits(),
                        "{name} {catalog} {x} {y}: {found} {of_file}"
                    );
                }
            }
            assert!(
                inside > 1000 && (!is_by_file(&catalog) || between > 100),
                "{inside} {between}"
            );
        }
        if is_by_file(&catalog) {
            let files = found.files;
            assert!(before.is_none_or(|before| before == files));
            before = Some(files);
        }
    }
    // For the gaps nothing more is read than the filters take around a cell.
    let width = Input::new(&files, &json!({}), &stages(&dir));
    assert_eq!(width.plan().chunks().buffer().width(), 3.0 + 23.0 + 1.0);
}

#[test]
fn chains_of_filters_do_not_depend_on_the_chunks() {
    check(0..4);
}

/// More of them. The name is that of the tests that the nightly run takes.
#[test]
#[ignore = "takes minutes without optimizations"]
fn large_fixtures_many_chains_of_filters_do_not_depend_on_the_chunks() {
    check(4..150);
}
