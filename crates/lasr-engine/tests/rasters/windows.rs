//! The raster of a chunk for the stages that connect to it (EN-32, DM-30): `rasterize`
//! as the maker, and a stage of the test in the place of `transform_with`.

use std::collections::BTreeMap;
use std::ops::Range;
use std::slice::from_ref;
use std::sync::{Arc, Mutex};

use lasr_core::{Cell, NODATA, PointCloud};
use lasr_engine::engine::{Engine, Execute, Own, Points, StageChunk, StageRun};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::ConnectKey;
use lasr_engine::plan;
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Dir, Input, data, no_files, pool, run};
use super::runs::image;

type Call<'t> = &'t (dyn Fn(&StageChunk<'_>) + Sync);

/// Looks at the raster of each chunk, also of one without points.
struct Taker<'t>(Call<'t>);

impl Execute for Taker<'_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        (self.0)(chunk);
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// Runs a pipeline whose last stage is that of the test.
fn looked(input: &Input, files: &OutputFiles, look: Call<'_>) {
    let plan = input.plan();
    let last = plan.pipeline().stages().len() - 1;
    let engine = Engine::with(&plan, |setup| {
        (setup.index() == last).then(|| Own::new(Taker(look)))
    });
    let pool = pool(3);
    let ended = run(engine.unwrap(), &pool, files, |_| {});
    assert_eq!(ended.message, None);
}

/// A window, by the places of its cells: the bits of each band of those that have a
/// value, and whether the cell is complete.
#[derive(Debug, Default, PartialEq)]
struct Window {
    values: BTreeMap<[u64; 2], (Vec<Option<u32>>, bool)>,
}

fn key([x, y]: [f64; 2]) -> [u64; 2] {
    [x.to_bits(), y.to_bits()]
}

fn cells(rows: Range<u32>, cols: Range<u32>) -> impl Iterator<Item = Cell> {
    rows.flat_map(move |row| cols.clone().map(move |col| Cell { row, col }))
}

fn window(chunk: &StageChunk<'_>) -> Window {
    let raster = chunk.connected_raster(ConnectKey::Connect).unwrap();
    let [rows, cols] = raster.complete();
    let mut window = Window::default();
    for cell in cells(raster.rows(), raster.cols()) {
        let centre = raster.centre(cell);
        assert_eq!(raster.cell(centre[0], centre[1]), Some(cell));
        let values = (0..raster.bands()).map(|band| raster.value(band, cell).map(f32::to_bits));
        let is_complete = raster.is_complete(cell);
        let is_in = rows.contains(&cell.row) && cols.contains(&cell.col);
        assert!(is_complete || !is_in);
        let of = (values.collect(), is_complete);
        assert!(window.values.insert(key(centre), of).is_none());
    }
    // The block that a stage copies is what the cells say, also beyond the window.
    let around = |r: Range<u32>| r.start.saturating_sub(2)..r.end + 2;
    let (rows, cols) = (around(raster.rows()), around(raster.cols()));
    for band in 0..raster.bands() {
        let mut block = vec![1.0; rows.len() * cols.len()];
        raster.copy_block(band, rows.clone(), cols.clone(), &mut block);
        let of = cells(rows.clone(), cols.clone())
            .map(|cell| raster.value(band, cell).unwrap_or(NODATA));
        assert!(of.eq(block));
    }
    window
}

/// The windows of the chunks of a run over the two files, by their names.
fn windows(catalog: &Value, reader: &Value, stages: &[Value]) -> BTreeMap<String, Window> {
    windows_of(&["coarse.las", "fine.las"], catalog, reader, stages)
}

fn windows_of(
    files: &[&str],
    catalog: &Value,
    reader: &Value,
    stages: &[Value],
) -> BTreeMap<String, Window> {
    let mut all = vec![reader.clone()];
    all.extend(stages.iter().cloned());
    all.push(json!({"algoname": "transform_with", "connect": "r"}));
    let files = files
        .iter()
        .map(|f| data(&format!("synthetic/edges/scales/{f}")));
    let files: Vec<_> = files.collect();
    let mut pipeline = vec![json!({"algoname": "build_catalog", "files": files})];
    let catalog = catalog.as_object().unwrap().clone();
    pipeline[0].as_object_mut().unwrap().extend(catalog);
    pipeline.extend(all);
    let input = Input::of(json!({ "pipeline": pipeline }).to_string().as_bytes());
    let found = Mutex::new(BTreeMap::new());
    looked(&input, &no_files(), &|chunk| {
        let name = format!("{} {}", chunk.plan().place(), chunk.plan().name());
        found.lock().unwrap().insert(name, window(chunk));
    });
    found.into_inner().unwrap()
}

/// The box of the two files.
fn bounds() -> [f64; 4] {
    let files = ["coarse.las", "fine.las"].map(|f| data(&format!("synthetic/edges/scales/{f}")));
    let input = Input::new(&files, &json!({}), &json!([{"algoname": "nothing"}]));
    let sources = input.catalog.sources().iter().map(|s| s.bounds());
    let all = sources.map(|b| [b.xmin(), b.ymin(), b.xmax(), b.ymax()]);
    let all = all.reduce(|a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    });
    all.unwrap()
}

/// Whatever the chunks, a complete cell holds what that of a run in one chunk does, to
/// the bit, and the cells of the core and of the need of the stage that takes them are
/// complete.
#[test]
fn a_complete_cell_is_that_of_one_chunk() {
    let [x0, y0, x1, y1] = bounds();
    let around = json!({"algoname": "reader", "xmin": [x0 - 1.0], "ymin": [y0 - 1.0],
        "xmax": [x1 + 1.0], "ymax": [y1 + 1.0]});
    let (x, y) = (f64::midpoint(x0, x1), f64::midpoint(y0, y1));
    let whole = json!({"algoname": "reader"});
    let (w, h) = (x1 - x0, y1 - y0);
    let circle =
        json!({"algoname": "reader", "xcenter": [x], "ycenter": [y], "radius": [0.3 * w.min(h)]});
    // Its box holds the files, and it does not.
    let wide = json!({"algoname": "reader", "xcenter": [x], "ycenter": [y],
        "radius": [0.51 * w.max(h)]});
    let boxes = json!({"algoname": "reader",
        "xmin": [x0 + 0.1 * w, x + 0.1 * w], "ymin": [y0 + 0.2 * h, y],
        "xmax": [x, x1 + 1.0], "ymax": [y - 0.1 * h, y1 - 0.2 * h]});
    let mut partial = 0;
    let focal = json!({"algoname": "focal", "size": 4, "fun": "sum"});
    let filled = json!({"algoname": "pit_fill"});
    for (raster, filters) in [
        (json!({"res": 1, "method": ["max", "count"]}), vec![]),
        (json!({"res": 1.5, "method": ["z_mean", "count"]}), vec![]),
        (
            json!({"res": 1, "window": 3, "method": ["z_mean", "count", "max"]}),
            vec![],
        ),
        (
            json!({"res": 1, "window": 3, "method": ["z_mean", "count"]}),
            vec![&focal],
        ),
        (json!({"res": 0.5, "method": "max"}), vec![&focal, &filled]),
    ] {
        let mut raster = raster;
        raster["algoname"] = json!("rasterize");
        let mut raster = vec![raster];
        raster.extend(filters.into_iter().cloned());
        let last = raster.len() - 1;
        for (at, stage) in raster.iter_mut().enumerate() {
            stage["uid"] = json!(if at == last {
                "r".into()
            } else {
                format!("r{at}")
            });
            if at > 0 {
                stage["connect"] = json!(format!("r{}", at - 1));
            }
        }
        // A query over all of it, whose window reaches beyond the raster.
        let one = windows(&json!({"buffer": 8}), &around, &raster);
        let one = one.into_values().next().unwrap();
        assert!(one.values.values().all(|(_, is_complete)| *is_complete));
        // Without a query a raster ends with the box of the run, and a filter of its
        // cells takes none beyond.
        let of_box = windows(&json!({"chunk": 1e6}), &whole, &raster);
        let of_box = of_box.into_values().next().unwrap();
        assert!(of_box.values.values().all(|(_, is_complete)| *is_complete));
        for (catalog, reader) in [
            (json!({"chunk": 0}), &whole),
            (json!({"chunk": 7}), &whole),
            (json!({"chunk": 10, "buffer": 5.3}), &whole),
            (json!({"buffer": 4}), &boxes),
            (json!({}), &boxes),
            (json!({"buffer": 4}), &circle),
            (json!({}), &wide),
            (json!({"independent_files": true}), &whole),
        ] {
            let mut compared = 0;
            let is_alone = catalog["independent_files"] == true;
            for (name, window) in windows(&catalog, reader, &raster) {
                // The last row and column of a file that is run alone.
                let mut last_line = [f64::MIN, f64::MAX];
                if is_alone {
                    // It has the values that it has without the other file (D442).
                    let (_, file) = name.split_once(' ').unwrap();
                    let own = windows_of(&[&format!("{file}.las")], &catalog, reader, &raster);
                    let own = own.into_values().next().unwrap();
                    let values = |window: &Window| -> Vec<_> {
                        let cells = window.values.iter();
                        cells
                            .map(|(at, (values, _))| (*at, values.clone()))
                            .collect()
                    };
                    assert!(values(&window) == values(&own), "{name}");
                    for place in window.values.keys() {
                        let [x, y] = place.map(f64::from_bits);
                        last_line = [last_line[0].max(x), last_line[1].min(y)];
                    }
                }
                for (place, (values, is_complete)) in &window.values {
                    // These cells have the points on the edges of the file, and a filter
                    // takes them from there, which the raster of both files has beyond.
                    let [x, y] = place.map(f64::from_bits);
                    if is_alone && (last > 0 || x == last_line[0] || y == last_line[1]) {
                        partial += usize::from(!is_complete);
                        compared += usize::from(values[0].is_some());
                        continue;
                    }
                    if !is_complete {
                        partial += 1;
                        continue;
                    }
                    let empty = (vec![None; values.len()], true);
                    let one = if *reader == whole { &of_box } else { &one };
                    let expected = one.values.get(place).unwrap_or(&empty);
                    assert_eq!(values, &expected.0, "{catalog} {reader} {name} {place:?}");
                    compared += usize::from(values[0].is_some());
                }
            }
            // At the rim of a small circle a filter lacks the points beside the corners of
            // its window, as `rasterize` does those of its cells (D143), and where another file is in its reach all of them.
            let lacks = *reader == circle || is_alone;
            let is_small = last > 0 && lacks;
            assert!(compared > 10 || is_small, "{catalog} {reader}");
        }
    }
    assert!(partial > 100);
}

/// The file of a raster that streams is the same whether a later stage takes it, so that
/// the points are loaded, or none does.
#[test]
fn a_file_does_not_tell_whether_its_raster_is_taken() {
    let [x0, y0, x1, y1] = bounds();
    let files = ["coarse.las", "fine.las"].map(|f| data(&format!("synthetic/edges/scales/{f}")));
    let circle = json!({"xcenter": [f64::midpoint(x0, x1)], "ycenter": [f64::midpoint(y0, y1)],
        "radius": [0.4 * (x1 - x0)]});
    for (name, reader) in [
        ("a.tif", json!({})),
        ("a_*.tif", json!({})),
        ("a.tif", circle),
    ] {
        let of = |is_taken: bool| {
            let dir = Dir::new();
            let mut reader = reader.clone();
            reader["algoname"] = json!("reader");
            let raster = json!({"algoname": "rasterize", "uid": "r", "res": 1,
                "method": ["max", "count"], "output": dir.text(name)});
            // The same buffer.
            let catalog =
                json!({"algoname": "build_catalog", "files": files, "chunk": 6, "buffer": 2});
            let mut catalog = catalog;
            if reader["radius"].is_array() {
                catalog["chunk"] = json!(0);
            }
            let end = match is_taken {
                true => json!({"algoname": "transform_with", "connect": "r"}),
                false => json!({"algoname": "nothing"}),
            };
            let text = json!({"pipeline": [catalog, reader, raster, end]});
            let input = Input::of(text.to_string().as_bytes());
            let to = OutputFiles::new(false, None).unwrap();
            looked(&input, &to, &|chunk| {
                assert_eq!(
                    chunk.connected_raster(ConnectKey::Connect).is_ok(),
                    is_taken
                );
            });
            let names = dir.names().into_iter();
            names
                .map(|name| (name.clone(), std::fs::read(dir.0.join(&name)).unwrap()))
                .collect::<Vec<_>>()
        };
        let taken = of(true);
        assert!(!taken.is_empty() && taken == of(false), "{name} {reader}");
    }
}

/// A stage that takes a raster sees the same cells from both makers: those that
/// `rasterize` made of the points of the chunk, and those that `load_raster` reads of the
/// file that an earlier run wrote of them.
#[test]
fn both_makers_give_the_same_cells() {
    let dir = Dir::new();
    let file = dir.text("whole.tif");
    let files = ["coarse.las", "fine.las"].map(|f| data(&format!("synthetic/edges/scales/{f}")));
    let made = json!({"algoname": "rasterize", "uid": "r", "res": 1.5, "method": "z_mean"});
    let mut written = made.clone();
    written["output"] = json!(file);
    let input = Input::new(&files, &json!({}), &json!([written]));
    let plan = input.plan();
    let to = OutputFiles::new(false, None).unwrap();
    let ended = run(Engine::new(&plan).unwrap(), &pool(2), &to, |_| {});
    assert_eq!(ended.message, None);

    let loaded = json!({"algoname": "load_raster", "uid": "r", "file": file});
    let whole = json!({"algoname": "reader"});
    let [x0, y0, x1, y1] = bounds();
    let (x, y, w) = (f64::midpoint(x0, x1), f64::midpoint(y0, y1), x1 - x0);
    let boxes = json!({"algoname": "reader", "xmin": [x0, x], "ymin": [y0 + 3.0, y0 - 2.0],
        "xmax": [x, x1 - 2.0], "ymax": [y, y1 + 2.0]});
    let circle = json!({"algoname": "reader", "xcenter": [x], "ycenter": [y], "radius": [0.4 * w]});
    for (catalog, reader) in [
        (json!({}), &whole),
        (json!({"chunk": 7}), &whole),
        (json!({"chunk": 10, "buffer": 5.3}), &whole),
        (json!({"independent_files": true}), &whole),
        (json!({"buffer": 3}), &boxes),
        (json!({"buffer": 3}), &circle),
    ] {
        let of_points = windows(&catalog, reader, from_ref(&made));
        let of_file = windows(&catalog, reader, from_ref(&loaded));
        assert!(of_points.keys().eq(of_file.keys()));
        let mut compared = 0;
        for (name, window) in &of_points {
            let of_file = &of_file[name].values;
            assert!(of_file.values().all(|(_, is_complete)| *is_complete));
            for (place, (values, is_complete)) in &window.values {
                if *is_complete {
                    // The file ends with the raster of the run.
                    let found = of_file.get(place).map_or(&[None][..], |(found, _)| found);
                    assert_eq!(values, found, "{catalog} {reader} {name} {place:?}");
                    compared += usize::from(values[0].is_some());
                }
            }
        }
        assert!(compared > 10, "{catalog} {reader}");
    }
}

/// D251, ST-14: behind a matrix the raster lies over the moved points, each of which is
/// in its cell; the points of the buffer, which lie beside the turned region too, are in
/// the window alone.
#[test]
fn a_raster_behind_a_matrix_is_over_the_moved_points() {
    let [x0, y0, x1, y1] = bounds();
    let files = ["coarse.las", "fine.las"].map(|f| data(&format!("synthetic/edges/scales/{f}")));
    let query = json!({"xmin": [x0 + 0.3 * (x1 - x0)], "ymin": [y0 + 0.3 * (y1 - y0)],
        "xmax": [x1 - 0.2 * (x1 - x0)], "ymax": [y1 - 0.2 * (y1 - y0)]});
    for (angle, reader, method) in [
        (0.6_f64, json!({}), json!(["count", "max"])),
        (-2.0, query.clone(), json!(["count", "max"])),
        (0.7, query, json!(["count", "z_mean"])),
    ] {
        let dir = Dir::new();
        let (s, c) = angle.sin_cos();
        let matrix = [
            c, -s, 0., 5000., s, c, 0., -300., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        let mut reader = reader.clone();
        reader["algoname"] = json!("reader");
        let has_query = reader["xmin"].is_array();
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": files, "chunk": if has_query { 0 } else { 1000 },
                "buffer": 2},
            reader,
            {"algoname": "load_matrix", "uid": "m", "matrix": matrix},
            {"algoname": "transform_with", "connect": "m"},
            {"algoname": "rasterize", "uid": "r", "res": 1, "method": method,
                "output": dir.text("a.tif")},
            {"algoname": "nothing"},
            {"algoname": "transform_with", "connect": "r"},
        ]});
        let input = Input::of(text.to_string().as_bytes());
        let plan = input.plan();
        let last = plan.pipeline().stages().len() - 1;
        let points = Mutex::new(Vec::new());
        let seen = Mutex::new(BTreeMap::new());
        let look = |chunk: &StageChunk<'_>| {
            let raster = chunk.connected_raster(ConnectKey::Connect).unwrap();
            let mut seen = seen.lock().unwrap();
            for &(x, y, _) in points.lock().unwrap().iter() {
                let cell = raster.cell(x, y).unwrap();
                let place = raster.centre(cell).map(f64::floor);
                assert_eq!(place, [x.floor(), y.floor()]);
                *seen.entry(place.map(|v| v as i64)).or_insert(0.0) += 1.0;
                assert!(raster.value(0, cell).is_some());
            }
            for cell in cells(raster.rows(), raster.cols()) {
                let place = raster.centre(cell).map(|v| v.floor() as i64);
                assert_eq!(raster.value(0, cell), seen.get(&place).copied());
            }
        };
        let engine = Engine::with(&plan, |setup| {
            let keep = |_: &StageChunk<'_>, cloud: &mut PointCloud| {
                let [x, y, _] = cloud.schema().coordinates();
                let all = cloud.x().iter().zip(cloud.y()).enumerate();
                let all = all
                    .map(|(i, (&a, &b))| (x.coordinate(a), y.coordinate(b), cloud.is_buffered(i)));
                points.lock().unwrap().extend(all);
                Ok(())
            };
            match setup.index() {
                index if index == last => Some(Own::new(Taker(&look))),
                4 => Some(Own::new(Points(keep))),
                _ => None,
            }
        });
        let to = OutputFiles::new(false, None).unwrap();
        let ended = run(engine.unwrap(), &pool(2), &to, |_| {});
        assert_eq!(ended.message, None);
        let points = points.into_inner().unwrap();
        let core: Vec<_> = points.iter().filter(|point| !point.2).collect();
        assert!(!core.is_empty());
        assert_eq!(core.len() < points.len(), has_query);
        let raster = image(&std::fs::read(dir.0.join("a.tif")).unwrap());
        let [ncols, _] = raster.size;
        let streams = method[1] == "max";
        let mut held: BTreeMap<[i64; 2], [f32; 2]> = BTreeMap::new();
        for &(x, y, is_buffer) in &points {
            let count = held
                .entry([x.floor() as i64, y.floor() as i64])
                .or_default();
            count[0] += f32::from(u8::from(!is_buffer));
            count[1] += 1.0;
        }
        for (index, &value) in raster.bands[0].1.iter().enumerate() {
            let (row, col) = (index as u64 / ncols, index as u64 % ncols);
            let place = [
                raster.origin[0] as i64 + col as i64,
                raster.origin[1] as i64 - 1 - row as i64,
            ];
            let expected = match held.get(&place) {
                Some(&[core, all]) if core > 0.0 => {
                    if streams {
                        core
                    } else {
                        all
                    }
                }
                _ => NODATA,
            };
            assert_eq!(value, expected, "{angle} {place:?}");
        }
    }
}
