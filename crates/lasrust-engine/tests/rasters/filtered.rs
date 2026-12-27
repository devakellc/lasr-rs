//! `focal` and `pit_fill` on the engine (ST-10, ST-21, ST-22), against their kernels over
//! the raster of the whole run, whose tests compare them with lasR.

use std::collections::BTreeMap;

use lasrust_algo::cells::Cells;
use lasrust_algo::focal::{Function, Window, focal};
use lasrust_algo::pit_fill::{Parameters, pit_fill};
use lasrust_core::NODATA;
use serde_json::{Value, json};

use super::corpus::Image;
use super::made::{Dir, data, text};
use super::runs::{Made, in_two_ways};

/// The bands of a raster, each through a function of its cells, columns and rows.
fn each(raster: &Image, filter: impl Fn(&[f32], usize, usize) -> Vec<f32>) -> Image {
    let [ncols, nrows] = raster.size.map(|n| n as usize);
    let bands = raster.bands.iter();
    Image {
        size: raster.size,
        origin: raster.origin,
        bands: bands
            .map(|(name, cells)| (name.clone(), filter(cells, ncols, nrows)))
            .collect(),
    }
}

pub fn focal_of(raster: &Image, size: f64, name: &str) -> Image {
    let window = Window::new(size, raster.origin[2]).unwrap();
    let function = Function::from_name(name).unwrap();
    each(raster, |cells, ncols, nrows| {
        focal(
            &Cells::new(cells, ncols, nrows, NODATA).unwrap(),
            &window,
            function,
        )
    })
}

/// With far more cells without data around the raster than the filter can look at.
pub fn filled_of(raster: &Image, parameters: &Parameters) -> Image {
    const MARGIN: usize = 80;
    each(raster, |cells, ncols, nrows| {
        let wide = ncols + 2 * MARGIN;
        let mut all = vec![NODATA; wide * (nrows + 2 * MARGIN)];
        for (row, from) in cells.chunks(ncols).enumerate() {
            all[(row + MARGIN) * wide + MARGIN..][..ncols].copy_from_slice(from);
        }
        let given = Cells::new(&all, wide, nrows + 2 * MARGIN, NODATA).unwrap();
        let made = pit_fill(&given, parameters);
        let rows = made.chunks(wide).skip(MARGIN).take(nrows);
        rows.flat_map(|row| &row[MARGIN..][..ncols])
            .copied()
            .collect()
    })
}

/// The values of the cells by their places, those without data left out.
fn by_place(image: &Image, band: usize) -> BTreeMap<[i64; 2], u32> {
    let [x, y, res] = image.origin;
    let (ncols, cells) = (image.size[0] as usize, &image.bands[band].1);
    let place = |i: usize| {
        let (row, col) = ((i / ncols) as f64, (i % ncols) as f64);
        [x / res + col, y / res - row].map(|v| v.round() as i64)
    };
    let all = cells.iter().enumerate().filter(|(_, v)| **v != NODATA);
    all.map(|(i, v)| (place(i), v.to_bits())).collect()
}

fn made(file: &str, catalog: &Value, stages: &dyn Fn(&Dir) -> Value) -> Made {
    made_of(file, catalog, &json!({"algoname": "reader"}), stages)
}

/// With another reader than the one of all points.
fn made_of(file: &str, catalog: &Value, reader: &Value, stages: &dyn Fn(&Dir) -> Value) -> Made {
    in_two_ways(&|dir| {
        let text = text(&[file.to_owned()], catalog, &stages(dir));
        let mut document: Value = serde_json::from_slice(&text).unwrap();
        document["pipeline"][1] = reader.clone();
        document.to_string()
    })
}

fn heights() -> String {
    data("heights/topography.laz")
}

fn parameters() -> [Parameters; 2] {
    [
        Parameters::default(),
        Parameters::new(5, 0.8, -1.5, 4, 2).unwrap(),
    ]
}

/// Every filter over a raster of two bands or of one, and one over another.
fn stages(dir: &Dir) -> Value {
    let to = |name: &str| dir.text(name);
    json!([
        {"algoname": "rasterize", "uid": "two", "res": 3, "window": 7,
            "method": ["z_mean", "count"], "output": to("two.tif")},
        {"algoname": "rasterize", "uid": "one", "res": 3, "method": "max",
            "output": to("one.tif")},
        {"algoname": "focal", "connect": "two", "size": 12, "output": to("mean.tif")},
        {"algoname": "focal", "connect": "two", "size": 6, "fun": "median",
            "output": to("median.tif")},
        {"algoname": "focal", "uid": "least", "connect": "one", "size": 13.1, "fun": "min",
            "output": to("min.tif")},
        {"algoname": "focal", "connect": "least", "size": 0, "fun": "sum",
            "output": to("same.tif")},
        {"algoname": "focal", "uid": "wide", "connect": "least", "size": 18, "fun": "sum"},
        {"algoname": "pit_fill", "connect": "one", "output": to("filled.tif")},
        {"algoname": "pit_fill", "connect": "wide", "lap_size": 5, "thr_lap": 0.8,
            "thr_spk": -1.5, "med_size": 4, "dil_radius": 2, "output": to("last.tif")},
    ])
}

/// Whatever the chunks, the rasters are what the kernels make of the raster of the whole
/// run, to the bit: the needs of the stages add up (EN-15).
#[test]
fn chunks_give_what_the_kernel_makes_of_the_whole() {
    let file = heights();
    let mut first: Option<Made> = None;
    for catalog in [json!({}), json!({"chunk": 100}), json!({"chunk": 71})] {
        let found = made(&file, &catalog, &stages);
        if let Some(first) = &first {
            assert!(found.files == first.files, "{catalog}");
            continue;
        }
        let of = |name: &str| found.image(&format!("{name}.tif"));
        let (one, two) = (of("one"), of("two"));
        assert_eq!(two.bands.len(), 2);
        assert!(of("mean") == focal_of(&two, 12.0, "mean"));
        assert!(of("median") == focal_of(&two, 6.0, "median"));
        let least = focal_of(&one, 13.1, "min");
        assert!(of("min") == least && of("same") == least);
        let [default, other] = parameters();
        assert!(of("filled") == filled_of(&one, &default));
        let wide = focal_of(&least, 18.0, "sum");
        let last = filled_of(&wide, &other);
        assert!(of("last") == last);
        // Neither is without data, nor what was given.
        for (a, b) in [(&of("filled"), &one), (&last, &wide), (&of("min"), &one)] {
            let (a, b) = (by_place(a, 0), by_place(b, 0));
            assert!(a.len() > 100 && a != b, "{} {}", a.len(), b.len());
        }
        first = Some(found);
    }
}

/// The files of chunks hold the cells of the raster of the run, and so do the rasters of
/// queries.
#[test]
fn files_and_queries_hold_the_cells_of_the_whole() {
    let file = heights();
    let whole = made(&file, &json!({}), &stages);
    let chm = whole.image("one.tif");
    let (names, bounds) = (["mean", "min", "filled", "last"], chm.origin);
    let place = |x: f64, y: f64| [bounds[0] + x, bounds[1] - y];
    let first = [bounds[0] / 3.0, bounds[1] / 3.0].map(|v| v.round() as i64);
    let [ncols, nrows] = chm.size.map(|n| n as i64);
    let is_within = |&[col, row]: &[i64; 2], margin: i64| {
        (margin..ncols - margin).contains(&(col - first[0]))
            && (margin..nrows - margin).contains(&(first[1] - row))
    };
    let ([x0, y1], [x1, y0]) = (place(20.5, 31.0), place(101.0, 90.0));
    let ([x2, y3], [x3, y2]) = (place(96.0, 60.0), place(190.0, 170.3));
    let ([x, y], radius) = (place(140.0, 130.0), 47.0);
    let boxes = json!({"algoname": "reader", "xmin": [x0, x2], "ymin": [y0, y2],
        "xmax": [x1, x3], "ymax": [y1, y3]});
    let circle = json!({"algoname": "reader", "xcenter": [x], "ycenter": [y],
        "radius": [radius]});
    for (catalog, reader, star) in [
        (json!({"chunk": 100}), &json!({"algoname": "reader"}), "_*"),
        (json!({}), &boxes, ""),
        (json!({}), &boxes, "_*"),
        (json!({}), &circle, ""),
    ] {
        let found = made_of(&file, &catalog, reader, &|dir| {
            let mut stages = stages(dir);
            for stage in stages.as_array_mut().unwrap() {
                if let Some(output) = stage["output"].as_str() {
                    stage["output"] = output.replace(".tif", &format!("{star}.tif")).into();
                }
            }
            stages
        });
        for name in names {
            let of_whole = by_place(&whole.image(&format!("{name}.tif")), 0);
            let files = found.files.keys().filter(|file| file.starts_with(name));
            let mut count = 0;
            // The window of a query goes on beyond the raster of the run (DM-30), where a
            // `focal` has values that a run of the whole does not have: `pit_fill` takes
            // them for the cells that are no farther from the edge than it reaches.
            let margin = match name {
                "last" => i64::from(parameters()[1].reach()),
                _ => 0,
            };
            for file in files.clone() {
                let cells = by_place(&found.image(file), 0);
                for (place, value) in &cells {
                    let expected = of_whole.get(place);
                    if !is_within(place, margin) {
                        continue;
                    }
                    count += 1;
                    assert_eq!(expected, Some(value), "{catalog} {file} {place:?}");
                }
            }
            assert!(count > 200, "{name}: {count}");
            assert_eq!(files.count() > 1, star == "_*", "{name}");
        }
    }
}

/// A chunk whose points a filter took all has the cells of its neighbours around it, and
/// so gets values.
#[test]
fn a_chunk_without_points_is_filtered_too() {
    let file = heights();
    let stages = |dir: &Dir| {
        json!([
            {"algoname": "filter", "filter": ["Z > 808"]},
            {"algoname": "rasterize", "uid": "r", "res": 3, "method": "count",
                "output": dir.text("chm.tif")},
            {"algoname": "focal", "connect": "r", "size": 36, "fun": "max",
                "output": dir.text("max.tif")},
        ])
    };
    let whole = made(&file, &json!({}), &stages);
    let expected = focal_of(&whole.image("chm.tif"), 36.0, "max");
    assert!(whole.image("max.tif") == expected);
    let cut = made(&file, &json!({"chunk": 20}), &stages);
    assert!(cut.image("max.tif") == expected);
    let of = |name| by_place(&whole.image(name), 0).len();
    assert!(of("chm.tif") > 0 && of("chm.tif") < of("max.tif"));
}

/// Behind a matrix the raster that is taken is over the moved points, and so are these.
#[test]
fn a_matrix_moves_what_is_filtered() {
    let (s, c) = 0.5_f64.sin_cos();
    let matrix = [c, -s, 0., 0., s, c, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
    let found = made(&heights(), &json!({}), &|dir| {
        let mut all = vec![
            json!({"algoname": "load_matrix", "uid": "m", "matrix": matrix}),
            json!({"algoname": "transform_with", "connect": "m"}),
        ];
        all.extend(stages(dir).as_array().unwrap().iter().cloned());
        all.into()
    });
    let one = found.image("one.tif");
    let least = focal_of(&one, 13.1, "min");
    assert!(found.image("min.tif") == least);
    assert!(found.image("filled.tif") == filled_of(&one, &Parameters::default()));
}
