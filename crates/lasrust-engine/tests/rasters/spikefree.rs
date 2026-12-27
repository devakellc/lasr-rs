//! `spikefree` on the engine (ST-16), against its kernel (AL-9), whose tests compare it
//! with lasR.

use std::path::Path;
use std::sync::Arc;

use lasrust_algo::spikefree::{Parameters, Surface};
use lasrust_core::{BoundingBox, Grid, NODATA, Scaling};
use lasrust_io::LocalFile;
use lasrust_io::las::{LasFile, Selection};
use serde_json::{Value, json};

use super::corpus::{self, Image};
use super::gaps::las;
use super::golden::{self, Manifest};
use super::made::{Dir, data, text};
use super::random::Rng;
use super::runs::{self, Made, in_two_ways, over};

/// The points of files, in the scales of the first.
struct Points {
    columns: [Vec<i32>; 3],
    scaling: [Scaling; 3],
    /// The box that the headers declare.
    bounds: [f64; 4],
}

impl Points {
    fn of(files: &[&str]) -> Self {
        let mut all: Option<Self> = None;
        for path in files {
            let file = LasFile::open(Arc::new(LocalFile::open(Path::new(path)).unwrap())).unwrap();
            let selected = file.select(&Selection::all());
            let cloud = file.read(0..file.point_count(), &selected).unwrap();
            let own = cloud.schema().coordinates();
            let [x0, y0, _, x1, y1, _] = file.header().bounds();
            let all = all.get_or_insert_with(|| Self {
                columns: Default::default(),
                scaling: own,
                bounds: [x0, y0, x1, y1],
            });
            let [a, b, c, d] = all.bounds;
            all.bounds = [a.min(x0), b.min(y0), c.max(x1), d.max(y1)];
            for (axis, column) in [cloud.x(), cloud.y(), cloud.z()].into_iter().enumerate() {
                let to = all.scaling[axis];
                let stored = column.iter().map(|&v| to.stored(own[axis].coordinate(v)));
                all.columns[axis].extend(stored.map(Option::unwrap));
            }
        }
        all.unwrap()
    }

    /// Those in a box.
    fn within(&self, [x0, y0, x1, y1]: [f64; 4]) -> Self {
        let place = |axis: usize, k: usize| self.scaling[axis].coordinate(self.columns[axis][k]);
        let is_in = |&k: &usize| {
            let (x, y) = (place(0, k), place(1, k));
            x >= x0 && x <= x1 && y >= y0 && y <= y1
        };
        let kept: Vec<usize> = (0..self.columns[0].len()).filter(is_in).collect();
        Self {
            columns: [0, 1, 2].map(|axis| kept.iter().map(|&k| self.columns[axis][k]).collect()),
            ..*self
        }
    }

    /// The raster of the kernel over all of them, over the grid that `bounds` has, with
    /// the coarse cells over the box `coarse`.
    fn raster(
        &self,
        bounds: [f64; 4],
        coarse: [f64; 4],
        res: f64,
        [freeze_distance, height_buffer]: [f64; 2],
    ) -> Image {
        let [x, y, z] = &self.columns;
        let parameters = Parameters {
            freeze_distance,
            height_buffer,
        };
        let coarse = Some(boxed(coarse));
        let columns = [&x[..], y, z];
        let made = Surface::new(columns, self.scaling, None, coarse, parameters, &|| false);
        let grid = Grid::aligned(&boxed(bounds), res).unwrap();
        let mut cells = vec![0.0; grid.ncells() as usize];
        made.unwrap()
            .fill(&grid, 0..grid.nrows(), 0..grid.ncols(), &mut cells);
        Image {
            size: [u64::from(grid.ncols()), u64::from(grid.nrows())],
            origin: [grid.xmin(), grid.ymax(), res],
            bands: vec![(String::new(), cells)],
        }
    }
}

fn boxed([x0, y0, x1, y1]: [f64; 4]) -> BoundingBox {
    BoundingBox::new(x0, y0, x1, y1).unwrap()
}

fn grown([x0, y0, x1, y1]: [f64; 4], by: f64) -> [f64; 4] {
    [x0 - by, y0 - by, x1 + by, y1 + by]
}

fn stage(res: f64, [distance, height]: [f64; 2], output: &str) -> Value {
    json!({"algoname": "spikefree", "res": res, "freeze_distance": distance,
        "height_buffer": height, "output": output})
}

/// A run of `spikefree` over one file, which writes `a.tif`.
fn made(file: &str, catalog: &Value, before: &[Value], res: f64, given: [f64; 2]) -> Made {
    in_two_ways(&|dir: &Dir| {
        let last = [stage(res, given, &dir.text("a.tif"))];
        let stages = json!([before, &last].concat());
        String::from_utf8(text(&[file.to_owned()], catalog, &stages)).unwrap()
    })
}

/// The cells of the first that are not those of the second, to the bit.
fn others(a: &Image, b: &Image) -> usize {
    assert_eq!((a.size, a.origin), (b.size, b.origin));
    let (a, b) = (a.bands[0].1.iter(), b.bands[0].1.iter());
    a.zip(b).filter(|(a, b)| a.to_bits() != b.to_bits()).count()
}

fn heights() -> String {
    data("heights/topography.laz")
}

/// The stage gives what its kernel does over the points of the run. In chunks that read
/// all points it is the same to the bit: the coarse cells lie over the box of the run,
/// not of the chunk (D306), and points of one height come in one order (D308).
#[test]
fn chunks_that_see_every_point_give_the_surface_of_the_run() {
    let file = heights();
    let points = Points::of(&[&file]);
    for given in [[1.0, 0.5], [0.0, 0.5]] {
        let expected = points.raster(points.bounds, points.bounds, 2.0, given);
        assert!(expected.bands[0].1.iter().any(|&v| v != NODATA));
        for catalog in [json!({}), json!({"chunk": 130, "buffer": 500})] {
            let found = made(&file, &catalog, &[], 2.0, given);
            assert!(found.image("a.tif") == expected, "{given:?} {catalog}");
        }
        // With the buffer of the stage few cells near the edges of chunks are others.
        let cut = made(&file, &json!({"chunk": 130}), &[], 2.0, given).image("a.tif");
        let share = others(&cut, &expected) as f64 / expected.bands[0].1.len() as f64;
        assert!(share < 0.02, "{given:?}: {share}");
    }
}

/// Sources of two scales: every chunk is triangulated in the scales of the first one
/// (D308), whichever it reads.
#[test]
fn chunks_of_sources_of_two_scales_give_one_surface() {
    for names in [["coarse.las", "fine.las"], ["fine.las", "coarse.las"]] {
        let files = names.map(|name| data(&format!("synthetic/edges/scales/{name}")));
        let points = Points::of(&[&files[0], &files[1]]);
        let expected = points.raster(points.bounds, points.bounds, 0.5, [5.0, 0.5]);
        let filled = expected.bands[0].1.iter().filter(|&&v| v != NODATA);
        assert!(filled.count() > 100);
        for catalog in [
            json!({"buffer": 500}),
            json!({"chunk": 7, "buffer": 500}),
            json!({"chunk": 1e6}),
        ] {
            let found = in_two_ways(&|dir| {
                let last = stage(0.5, [5.0, 0.5], &dir.text("a.tif"));
                over(names, catalog.clone(), json!([last]))
            });
            let found = found.image("a.tif");
            // One cell lies in the box of neither file, and so in no chunk of a file.
            let beside = usize::from(catalog.get("chunk").is_none());
            assert_eq!(others(&found, &expected), beside, "{names:?} {catalog}");
        }
    }
}

/// The points that the filter leaves out are in no surface, but the box is that of the
/// run.
#[test]
fn a_filter_leaves_the_box_of_the_run() {
    let file = heights();
    let mut points = Points::of(&[&file]);
    let bounds = points.bounds;
    let least = 810.0;
    let z = points.scaling[2];
    let kept: Vec<bool> = points.columns[2]
        .iter()
        .map(|&v| z.coordinate(v) > least)
        .collect();
    for column in &mut points.columns {
        let mut is_kept = kept.iter();
        column.retain(|_| *is_kept.next().unwrap());
    }
    assert!(kept.contains(&false) && kept.contains(&true));
    let expected = points.raster(bounds, bounds, 3.0, [0.0, 0.5]);
    let found = in_two_ways(&|dir| {
        let mut last = stage(3.0, [0.0, 0.5], &dir.text("a.tif"));
        last["filter"] = json!([format!("Z > {least}")]);
        String::from_utf8(text(
            std::slice::from_ref(&file),
            &json!({}),
            &json!([last]),
        ))
        .unwrap()
    });
    assert!(found.image("a.tif") == expected);
}

/// Under queries the coarse cells begin 2 m outside the box of all of them (D330), and
/// each reads the points of 20 m around it (D307), both in the unit of the CRS (D253).
#[test]
fn queries_have_one_box_and_a_buffer_in_metres() {
    let file = heights();
    let points = Points::of(&[&file]);
    let [x0, y0, _, _] = points.bounds;
    let one = [x0 + 60.0, y0 + 50.0, x0 + 140.0, y0 + 120.0];
    let two = [x0 + 180.0, y0 + 150.0, x0 + 230.0, y0 + 215.0];
    let both = [one[0], one[1], two[2], two[3]];
    // A foot of the United States is 1200/3937 m.
    let feet = json!({"algoname": "set_crs", "epsg": 2263, "wkt": ""});
    for (before, unit) in [(vec![], 1.0), (vec![feet], 1200.0 / 3937.0)] {
        for queries in [vec![one], vec![one, two]] {
            let around = queries.iter().copied().reduce(|_, _| both).unwrap();
            let given = [0.0, 0.5];
            let side = |k: usize| queries.iter().map(|q| q[k]).collect::<Vec<_>>();
            let reader = json!({"algoname": "reader", "xmin": side(0), "ymin": side(1),
                "xmax": side(2), "ymax": side(3)});
            let found = in_two_ways(&|dir| {
                let mut all = vec![
                    json!({"algoname": "build_catalog", "files": [file]}),
                    reader.clone(),
                ];
                all.extend(before.iter().cloned());
                all.push(stage(2.0, given, &dir.text("a.tif")));
                json!({ "pipeline": all }).to_string()
            });
            let found = found.image("a.tif");
            let mut compared = 0;
            for query in &queries {
                let read = points.within(grown(*query, 20.0 / unit));
                let expected = read.raster(around, grown(around, 2.0 / unit), 2.0, given);
                assert_eq!((found.size, found.origin), (expected.size, expected.origin));
                let [west, north, res] = found.origin;
                let cells = found.bands[0].1.iter().zip(&expected.bands[0].1);
                for (k, (a, b)) in cells.enumerate() {
                    let (row, col) = (k as u64 / found.size[0], k as u64 % found.size[0]);
                    let x = west + (col as f64 + 0.5) * res;
                    let y = north - (row as f64 + 0.5) * res;
                    if x > query[0] && x < query[2] && y > query[1] && y < query[3] {
                        assert_eq!(a.to_bits(), b.to_bits(), "{unit} {query:?} {x} {y}");
                        compared += 1;
                    }
                }
            }
            assert!(compared > 1000, "{compared}");
        }
    }
}

/// A file for each chunk, and the VRT of them, hold the cells of the raster of the run.
#[test]
fn files_of_chunks_hold_the_surface_of_the_run() {
    let file = heights();
    let whole = made(&file, &json!({}), &[], 2.0, [1.0, 0.5]).image("a.tif");
    for output in ["a_*.tif", "a.vrt"] {
        let dir = Dir::new();
        let last = stage(2.0, [1.0, 0.5], &dir.text(output));
        let catalog = json!({"chunk": 130, "buffer": 500});
        let document = text(std::slice::from_ref(&file), &catalog, &json!([last]));
        let document = String::from_utf8(document).unwrap();
        let found = runs::made(&document, &dir, runs::FAR[1], &|| false).well();
        let rasters: Vec<_> = found.files.keys().filter(|n| n.ends_with(".tif")).collect();
        assert!(rasters.len() > 4, "{rasters:?}");
        let mut compared = 0;
        for name in rasters {
            let image = found.image(name);
            let [west, north, res] = image.origin;
            let shift = [
                (west - whole.origin[0]) / res,
                (whole.origin[1] - north) / res,
            ];
            for (k, value) in (0..).zip(&image.bands[0].1) {
                let (row, col) = (k / image.size[0], k % image.size[0]);
                let (row, col) = (row as f64 + shift[1], col as f64 + shift[0]);
                let beyond = row >= whole.size[1] as f64 || col >= whole.size[0] as f64;
                if beyond || row < 0.0 || col < 0.0 || *value == NODATA {
                    continue;
                }
                let at = row as usize * whole.size[0] as usize + col as usize;
                assert_eq!(
                    value.to_bits(),
                    whole.bands[0].1[at].to_bits(),
                    "{name} {k}"
                );
                compared += 1;
            }
        }
        assert!(compared > 15_000, "{compared}");
    }
}

/// Behind a matrix the points have the coordinates that it gave them, and so has the box:
/// moved by whole coarse cells, the surface is the same elsewhere.
#[test]
fn a_matrix_moves_the_surface_with_its_points() {
    let file = heights();
    let matrix = json!([
        json!({"algoname": "load_matrix", "uid": "m", "check": true,
            "matrix": [1, 0, 0, 100, 0, 1, 0, -200, 0, 0, 1, 10, 0, 0, 0, 1]}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ]);
    let before = matrix.as_array().unwrap();
    let still = made(&file, &json!({}), &[], 2.0, [0.0, 0.5]).image("a.tif");
    let moved = made(&file, &json!({}), before, 2.0, [0.0, 0.5]).image("a.tif");
    assert_eq!(moved.size, still.size);
    let [x, y, res] = still.origin;
    assert_eq!(moved.origin, [x + 100.0, y - 200.0, res]);
    let cells = moved.bands[0].1.iter().zip(&still.bands[0].1);
    let far = cells.filter(|(a, b)| (**a - **b - 10.0).abs() > 0.01 && **b != NODATA);
    // A height that a centre on a side of two triangles takes can be the other's.
    assert!(far.count() < 20);
}

/// Moved by less than a coarse cell, the coarse cells and those of the density begin at
/// the corner of the moved box, not where they lay before.
#[test]
fn the_coarse_cells_lie_over_the_moved_box() {
    let file = heights();
    let mut points = Points::of(&[&file]);
    let by = [103.5, -201.75, 10.0];
    for (axis, column) in points.columns.iter_mut().enumerate() {
        let steps = (by[axis] / points.scaling[axis].scale()).round() as i32;
        column.iter_mut().for_each(|v| *v += steps);
    }
    let [x0, y0, x1, y1] = points.bounds;
    let bounds = [x0 + by[0], y0 + by[1], x1 + by[0], y1 + by[1]];
    let given = [0.0, 0.5];
    let expected = points.raster(bounds, bounds, 2.0, given);
    let elsewhere = points.raster(bounds, points.bounds, 2.0, given);
    let before = [
        json!({"algoname": "load_matrix", "uid": "m", "check": true,
            "matrix": [1, 0, 0, by[0], 0, 1, 0, by[1], 0, 0, 1, by[2], 0, 0, 0, 1]}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ];
    let found = made(&file, &json!({}), &before, 2.0, given).image("a.tif");
    assert!(others(&elsewhere, &expected) > 20);
    assert_eq!(others(&found, &expected), 0);
}

/// Behind a matrix the points have the scales that they came with, those of the first
/// source, and the coordinates that it gave them.
#[test]
fn sources_of_two_scales_are_moved_as_one() {
    let names = ["fine.las", "coarse.las"];
    let still = |before: Vec<Value>| {
        in_two_ways(&|dir| {
            let mut stages = before.clone();
            stages.push(stage(0.5, [5.0, 0.5], &dir.text("a.tif")));
            over(names, json!({"chunk": 1e6}), Value::Array(stages))
        })
        .image("a.tif")
    };
    let moved = still(vec![
        json!({"algoname": "load_matrix", "uid": "m", "check": true,
            "matrix": [1, 0, 0, 20, 0, 1, 0, 40, 0, 0, 1, 0, 0, 0, 0, 1]}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ]);
    let still = still(vec![]);
    let [x, y, res] = still.origin;
    assert_eq!(moved.origin, [x + 20.0, y + 40.0, res]);
    assert_eq!(moved.size, still.size);
    let cells = moved.bands[0].1.iter().zip(&still.bands[0].1);
    let far = cells.filter(|(a, b)| (**a - **b).abs() > 0.05).count();
    let filled = still.bands[0].1.iter().filter(|v| **v != NODATA).count();
    assert!(filled > 100 && far * 50 < filled, "{far} of {filled}");
}

/// The scales are those of the first source that a chunk brings as far as the stage: a
/// chunk that `stop_if` ends before does not count, unless another reads its points for the
/// buffer.
#[test]
fn a_chunk_that_is_stopped_gives_no_scale() {
    let mut r = Rng(9);
    let mut tile = |x0: i32, side: i32, high: i32| -> Vec<[i32; 3]> {
        let mut of = |low: i32, side: i32| low + r.below(side as u64 + 1) as i32;
        (0..300)
            .map(|_| [of(x0, side), of(0, side), of(0, high)])
            .collect()
    };
    // From 0 to 20 in steps of 0.5, and from 60 to 80 in steps of 0.01.
    let tiles = [(tile(0, 40, 20), 0.5), (tile(6000, 2000, 1000), 0.01)];
    let dir = Dir::new();
    let files = [0, 1].map(|k| dir.text(&format!("{k}.las")));
    for (file, (points, scale)) in files.iter().zip(&tiles) {
        std::fs::write(file, las(points, *scale)).unwrap();
    }
    let both = Points::of(&[&files[0], &files[1]]);
    let fine = Points::of(&[&files[1]]);
    let [x0, y0, x1, y1] = fine.bounds;
    let of = |points: &Points| points.raster(both.bounds, both.bounds, 0.5, [5.0, 0.5]);
    let [expected, other] = [of(&fine), of(&both.within(fine.bounds))];
    let found = in_two_ways(&|dir| {
        // Behind a stage that reads points: else the chunk is no part of the run.
        let stages = json!([
            {"algoname": "summarise"},
            {"algoname": "stop_if", "condition": "outside_bbox", "xmin": x0 + 1.0,
                "ymin": y0, "xmax": x1, "ymax": y1},
            stage(0.5, [5.0, 0.5], &dir.text("a.tif")),
        ]);
        String::from_utf8(text(&files, &json!({}), &stages)).unwrap()
    });
    let found = found.image("a.tif");
    let differ = |image: &Image| {
        assert_eq!((image.size, image.origin), (found.size, found.origin));
        let cells = found.bands[0].1.iter().zip(&image.bands[0].1);
        let cells = cells.filter(|(a, _)| **a != NODATA);
        let differ = |(a, b): &(&f32, &f32)| a.to_bits() != b.to_bits();
        (cells.clone().count(), cells.filter(differ).count())
    };
    let ((count, wrong), (_, others)) = (differ(&expected), differ(&other));
    assert!(count > 500 && others > 100, "{count} {others}");
    assert_eq!(wrong, 0);
}

/// The case of a query and an adaptive freeze distance, with the buffer of lasR, 2 m, in
/// the place of the 20 of the stage (D307): its cells are then lasR's, by the tolerance of
/// `tests/golden/README.md`. The tests of `lasrust run` have the stage as it is.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_a_query_with_the_buffer_of_lasr_has_its_cells() {
    let id = "spikefree_adaptive";
    let document: Value = serde_json::from_str(&corpus::text(id, "out")).unwrap();
    let file = document["pipeline"][0]["files"][0].as_str().unwrap();
    let reader = &document["pipeline"][1];
    let query = ["xmin", "ymin", "xmax", "ymax"].map(|k| reader[k][0].as_f64().unwrap());
    let last = &document["pipeline"][2];
    let of = |key: &str| last[key].as_f64().unwrap();
    let around = grown(query, 2.0);
    let given = [of("freeze_distance"), of("height_buffer")];
    let found = Points::of(&[file])
        .within(around)
        .raster(query, around, of("res"), given);
    let case = Manifest::load().case(id);
    let header = case.summary("adaptive.tif");
    assert_eq!(header["width"].as_u64(), Some(found.size[0]));
    let cells = std::fs::read(golden::path(&format!("tests/golden/{id}/adaptive.tif.f32")));
    let cells = cells.unwrap();
    let lasr = cells
        .chunks(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()));
    let found = &found.bands[0].1;
    assert_eq!(found.len(), cells.len() / 4);
    let near = |(a, b): (&f32, f32)| (a - b).abs() <= 1e-5 * b.abs();
    let others = found.iter().zip(lasr).filter(|&pair| !near(pair)).count();
    assert!(others <= found.len() / 200, "{others} of {}", found.len());
}

/// Centres of cells on the four sides and at the corners of the outline of the points
/// have no value (D421), in whatever order the points come and however the run is cut.
/// All others have one, on the sides between triangles too, frozen or not, and where a
/// chunk ends.
#[test]
fn a_cell_on_the_outline_has_no_value() {
    let dir = Dir::new();
    let file = dir.text("lattice.las");
    // Each 2 m from 100.5 to 160.5 and from 200.5 to 250.5, on a plane that freezes
    // nothing.
    let whole = (0..=30).flat_map(|x| (0..=25).map(move |y| [x, y]));
    let whole = whole.map(|[x, y]| [10_050 + 200 * x, 20_050 + 200 * y, 1000 + 2 * x + y]);
    let whole: Vec<_> = whole.collect();
    let inside = whole.iter().filter(|p| p[0] < 16_050 && p[1] < 25_050);
    // Points 5 m below, one or two in each of the triangles, which they freeze.
    let low = inside.flat_map(|&[x, y, z]| {
        [[50, 100], [150, 100], [100, 50], [100, 150]].map(|[i, j]| [x + i, y + j, z - 500])
    });
    let frozen: Vec<_> = low.chain(whole.iter().copied()).collect();
    // Without those in the middle of the west side, which the surface spans.
    let bay = |p: &&[i32; 3]| p[0] >= 11_050 || !(22_050..=22_850).contains(&p[1]);
    let bay: Vec<_> = whole.iter().filter(bay).copied().collect();
    for (name, mut points) in [("whole", whole), ("frozen", frozen), ("bay", bay)] {
        for order in 0..3 {
            match order {
                0 => {}
                1 => points.reverse(),
                _ => points.sort_by_key(|p| (p[1], p[0] * 7919 % 1009)),
            }
            std::fs::write(&file, las(&points, 0.01)).unwrap();
            let cuts = [json!({}), json!({"chunk": 17}), json!({"chunk": 25})];
            for catalog in cuts.iter().take(if order == 0 { 3 } else { 1 }) {
                let found = made(&file, catalog, &[], 1.0, [3.0, 0.5]).image("a.tif");
                assert_eq!((found.size, found.origin), ([61, 51], [100.0, 251.0, 1.0]));
                for (at, value) in found.bands[0].1.iter().enumerate() {
                    let (row, col) = (at / 61, at % 61);
                    let plane = 10.0 + (2.0 * col as f64 + (50.0 - row as f64)) / 200.0;
                    let is_rim = [0, 50].contains(&row) || [0, 60].contains(&col);
                    let expected = if is_rim { -9999.0 } else { plane };
                    assert!(
                        (f64::from(*value) - expected).abs() < 1e-4,
                        "{name} {order} {catalog} {row} {col}: {value}, not {expected}"
                    );
                }
            }
        }
    }
}
