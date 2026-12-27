//! `rasterize` with `connect` (ST-12): the values of a triangulation at the centres of
//! cells, against lasR's, against one chunk and by hand.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use lasrust_algo::pit_fill::Parameters;
use lasrust_core::{Cell, Grid, NODATA, PointCloud};
use lasrust_engine::engine::{Engine, Execute, Message, Own, StageChunk, StageRun, Triangulation};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::ConnectKey;
use lasrust_engine::plan;
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::corpus::Image;
use super::filtered::{filled_of, focal_of};
use super::gaps::{tile, written};
use super::golden::Manifest;
use super::made::{Dir, Input, data, pool, run, text};
use super::random::Rng;
use super::runs::{FAR, Made, WAYS, Way, document, files_of, in_ways, made};

/// The cells of lasR's raster of a case.
fn of_lasr(id: &str, file: &str) -> Image {
    let case = Manifest::load().case(id);
    let header = case.summary(file);
    let of = |v: &Value| v.as_f64().unwrap();
    let cells = std::fs::read(case.dir.join(header["cells"].as_str().unwrap())).unwrap();
    let cells = cells.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b));
    let name = header["bands"][0]["name"].as_str().unwrap().to_owned();
    Image {
        size: ["width", "height"].map(|key| header[key].as_u64().unwrap()),
        origin: [
            of(&header["origin"][0]),
            of(&header["origin"][1]),
            of(&header["resolution"][0]),
        ],
        bands: vec![(name, cells.collect())],
    }
}

/// How many cells differ by more than 1 mm or in having a value, and by how much those
/// with two values at most.
fn differences(a: &Image, b: &Image) -> (usize, f64) {
    assert_eq!((a.size, a.origin), (b.size, b.origin));
    let ([(name, a)], [(other, b)]) = (&a.bands[..], &b.bands[..]) else {
        panic!("one band each")
    };
    assert_eq!(name, other);
    let (mut count, mut most) = (0, 0.0_f64);
    for (&a, &b) in a.iter().zip(b) {
        let by = (f64::from(a) - f64::from(b)).abs();
        let differ = (a == NODATA) != (b == NODATA);
        if !differ {
            most = most.max(by);
        }
        count += usize::from(differ || by > 1e-3);
    }
    (count, most)
}

fn has_value(image: &Image) -> usize {
    let cells = &image.bands[0].1;
    cells.iter().filter(|&&v| v != NODATA).count()
}

/// The [`differences`] of a raster from lasR's of the case, and of how many cells.
pub fn against_lasr(id: &str, file: &str, found: &Image) -> (usize, f64, usize) {
    let lasr = of_lasr(id, file);
    let (count, most) = differences(found, &lasr);
    (count, most, has_value(&lasr))
}

/// The tolerances of the exit of phase 3 (`tests/golden/README.md`), in every way that a
/// run can go. In one chunk there is no warning, but that of a run without a triangle.
fn is_case(id: &str, ways: &[Way]) {
    let made = in_ways(ways, &|dir| document(id, dir));
    let is_of_nothing = |text: &String| text.contains("there is no triangle in the whole run");
    let of_nothing = made.warnings.iter().filter(|w| is_of_nothing(w)).count();
    assert_eq!(of_nothing, usize::from(id == "dtm_no_ground"), "{id}");
    assert_eq!(made.warnings.len(), of_nothing, "{id}: {:?}", made.warnings);
    assert!(!made.files.is_empty());
    for file in made.files.keys() {
        let (found, lasr) = (made.image(file), of_lasr(id, file));
        let (count, most) = differences(&found, &lasr);
        println!("{id} {file}: {count} of {} by {most}", has_value(&lasr));
        assert!(
            count <= (has_value(&lasr) / 5000).max(1),
            "{id} {file}: {count}"
        );
        assert!(most <= 0.1, "{id} {file}: {most}");
    }
}

/// The cases whose ties lasR's noise decides, against the range of its runs.
fn is_in_ranges(id: &str, file: &str, ways: &[Way]) {
    let made = in_ways(ways, &|dir| document(id, dir));
    let (found, ranges) = (made.image(file), Manifest::load().case(id).ranges(file));
    let outside = ranges.outside(0, &found.bands[0].1, 1e-3);
    println!("{id} {file}: {outside} of {} outside", ranges.cells);
    assert!(outside <= (ranges.cells / 1000).max(1), "{id}: {outside}");
}

#[test]
fn the_cells_are_those_of_lasr() {
    is_case("dtm_collinear", &WAYS);
    is_case("dtm_no_ground", &WAYS);
    is_in_ranges("dtm_lattice", "lattice_4m.tif", &WAYS);
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_cells_are_those_of_lasr() {
    for id in [
        "dtm_topography",
        "dtm_half_metre",
        "dtm_max_edge",
        "dtm_attribute",
    ] {
        is_case(id, &FAR);
    }
    // One cell has two right values, and only this one can say so.
    is_in_ranges("dtm_half_metre", "dtm_half_metre.tif", &FAR);
    is_in_ranges("chm_tin_first", "chm.tif", &FAR);
    is_in_ranges("chm_tin_first", "chm_filled.tif", &FAR);
    let made = in_ways(&FAR, &|dir| document("dtm_chunks", dir));
    let (found, lasr) = (
        made.image("dtm_chunks_2m.tif"),
        of_lasr("dtm_chunks", "dtm_chunks_2m.tif"),
    );
    let (count, most) = differences(&found, &lasr);
    println!("dtm_chunks: {count} of {} by {most}", has_value(&lasr));
    assert!(
        count <= has_value(&lasr) / 5000 && most <= 0.1,
        "{count} {most}"
    );
}

/// The model of the ground of `normalize_raster`, whose query cuts the points. lasR reads
/// 20 m beyond it; a run whose points take the raster reads its cells besides, 24 m. The
/// cells that these points change are the only others, all at the north edge (V330), and
/// with a buffer of 24 m lasR has ours there (run in the reference image).
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_a_model_that_a_query_cuts() {
    let made = in_ways(&FAR, &|dir| document("normalize_raster", dir));
    let (found, lasr) = (
        made.image("dtm.tif"),
        of_lasr("normalize_raster", "dtm.tif"),
    );
    assert_eq!((found.size, found.origin), (lasr.size, lasr.origin));
    let mut at_edge = 0;
    let cells = found.bands[0].1.iter().zip(&lasr.bands[0].1);
    for (at, (&ours, &theirs)) in cells.enumerate() {
        let (row, col) = (at / found.size[0] as usize, at % found.size[0] as usize);
        let by = (f64::from(ours) - f64::from(theirs)).abs();
        if row < 4 && (5..=16).contains(&col) && by > 0.0 {
            assert!(by < 0.0511, "{row} {col}: {by}");
            at_edge += 1;
        } else {
            assert!(by <= 1e-4, "{row} {col}: {by}");
        }
    }
    assert_eq!(at_edge, 33);
}

type Look<'t> = &'t (dyn Fn(&StageChunk<'_>) + Sync);

/// Looks at what a chunk takes from an earlier stage.
struct Taker<'t>(Look<'t>);

impl Execute for Taker<'_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        (self.0)(chunk);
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

/// The number of cells that the warning of ST-11 counts, 0 without one. It names the
/// option that helps, and is one for the run.
fn counted(made: &Made) -> u64 {
    let mut warnings = made
        .warnings
        .iter()
        .filter(|w| w.contains("did not read could"));
    let Some(warning) = warnings.next() else {
        return 0;
    };
    assert!(warning.contains("`buffer`") && warnings.next().is_none());
    let what = warning.split(';').next().unwrap();
    // Those with a value, those without, or both.
    let numbers = what.split(' ').filter_map(|word| word.parse::<u64>().ok());
    numbers.sum()
}

/// D359: the buffer that is named for a `max_edge` leaves no cell without a value in
/// doubt, whatever the cells, the chunks and the queries, and where none is sure to, none
/// is named.
#[test]
fn the_buffer_named_for_a_max_edge_settles_the_empty_cells() {
    let is_open = |w: &&String| w.contains("did not read could") && w.contains("without ");
    let mut named = 0;
    for seed in 0..24 {
        let mut r = Rng(seed);
        let dir = Dir::new();
        let tiles = [[0.0, 0.0, 60.0, 60.0], [60.0, 0.0, 120.0, 60.0]].map(|at| {
            let count = r.pick(&[15, 60, 300]);
            tile(&mut r, at, count)
        });
        let files = written(&dir, &tiles);
        let edge = r.pick(&[22.0, 25.0, 30.0, 40.0]);
        let res = r.pick(&[1.0, 2.0, 5.0]);
        let queries = match r.below(3) {
            0 => {
                json!({"xcenter": [55 + r.below(10)], "ycenter": [30], "radius": [3 + r.below(9)]})
            }
            1 => json!({"xcenter": [30, 90], "ycenter": [10, 50], "radius": [8, 8]}),
            _ => json!({}),
        };
        let chunk = if queries == json!({}) {
            r.pick(&[0, 30])
        } else {
            0
        };
        let is_filtered = r.below(4) == 0;
        let of = |buffer: f64| {
            let stages = |dir: &Dir| {
                let mut reader = json!({"algoname": "reader"});
                let queries = queries.as_object().unwrap().clone();
                reader.as_object_mut().unwrap().extend(queries);
                let catalog = json!({"algoname": "build_catalog", "files": files,
                    "chunk": chunk, "buffer": buffer});
                let mut all = vec![
                    catalog,
                    reader,
                    json!({"algoname": "triangulate", "uid": "g", "max_edge": edge,
                        "use_attribute": "Z"}),
                    json!({"algoname": "rasterize", "uid": "h", "connect": "g", "res": res,
                        "output": dir.text("a.tif")}),
                ];
                if is_filtered {
                    all.push(
                        json!({"algoname": "focal", "connect": "h", "size": 3.0 * res,
                        "fun": "mean", "output": dir.text("f.tif")}),
                    );
                }
                json!({ "pipeline": all }).to_string()
            };
            let dir = Dir::new();
            made(&stages(&dir), &dir, WAYS[1], &|| false)
                .well()
                .warnings
        };
        let few = of(0.0);
        let Some(warning) = few.iter().find(is_open) else {
            continue;
        };
        let Some((_, size)) = warning.split_once("; a `buffer` of ") else {
            assert!(is_filtered, "{warning}");
            continue;
        };
        assert!(!is_filtered, "{warning}");
        let size: f64 = size.split(',').next().unwrap().parse().unwrap();
        assert!(size > edge + res && size < edge + 2.0 * res + 1.0, "{size}");
        let many = of(size);
        assert!(
            !many.iter().any(|w| is_open(&w)),
            "{seed} {edge} {res}: {many:?}"
        );
        named += 1;
    }
    assert!(named > 6, "{named}");
}

/// What each of some cases gives, all at once.
fn at_once<T: Sync, R: Send>(cases: &[T], of: impl Fn(&T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|scope| {
        let threads: Vec<_> = cases.iter().map(|case| scope.spawn(|| of(case))).collect();
        let ended = threads.into_iter().map(|thread| match thread.join() {
            Ok(given) => given,
            Err(what) => std::panic::resume_unwind(what),
        });
        ended.collect()
    })
}

/// A pipeline over files, with the arguments of the catalog and in `reader` those of the
/// reader.
fn text_of(files: &[String], arguments: &Value, stages: &Value) -> Vec<u8> {
    let mut catalog = arguments.clone();
    let reader = catalog.as_object_mut().unwrap().remove("reader");
    let mut document: Value = serde_json::from_slice(&text(files, &catalog, stages)).unwrap();
    if let Some(Value::Object(reader)) = reader {
        let of_reader = document["pipeline"][1].as_object_mut().unwrap();
        of_reader.extend(reader);
    }
    document.to_string().into_bytes()
}

/// A run over chunks against one of one chunk: every cell that differs is one of those
/// that the triangulation of a chunk calls not sure, as many are counted, and the raster
/// that later stages see says the same of its complete cells. Gives how many are not sure
/// and how many differ.
fn chunks_against_one(
    files: &[String],
    [catalog, one]: [&Value; 2],
    before: &[Value],
    filter: &str,
    max_edge: f64,
    res: f64,
) -> (usize, usize) {
    let stages = |output: &str| {
        let made = json!([
            {"algoname": "triangulate", "max_edge": max_edge, "use_attribute": "Z",
                "uid": "t", "filter": [filter]},
            {"algoname": "rasterize", "connect": "t", "res": res, "uid": "r", "output": output},
        ]);
        json!([before, made.as_array().unwrap()].concat())
    };
    let of = |catalog: &Value| {
        let document = |dir: &Dir| text_of(files, catalog, &stages(&dir.text("a.tif")));
        in_ways(&FAR, &|dir| String::from_utf8(document(dir)).unwrap())
    };
    let whole = of(one);
    assert_eq!(counted(&whole), 0, "{:?}", whole.warnings);
    let whole = whole.image("a.tif");
    let [west, north, _] = whole.origin;
    let value = |x: f64, y: f64| {
        let [col, row] = [(x - west) / res, (north - y) / res].map(f64::floor);
        if col < 0.0 || row < 0.0 {
            return None;
        }
        let [col, row] = [col as usize, row as usize];
        let across = whole.size[0] as usize;
        (col < across).then(|| whole.bands[0].1.get(row * across + col).copied())?
    };

    // With a look at what the chunks have, in the same run: a stage that takes a raster
    // can widen the buffer.
    let dir = Dir::new();
    let mut all = stages(&dir.text("a.tif")).as_array().unwrap().clone();
    all.push(json!({"algoname": "transform_with", "connect": "t"}));
    all.push(json!({"algoname": "transform_with", "connect": "r"}));
    let input = Input::of(&text_of(files, catalog, &json!(all)));
    let plan = input.plan();
    // What the chunks say of each cell: whether it is sure, of the first whose core region
    // holds the centre, or the first of all.
    let said: Mutex<BTreeMap<[i64; 2], (bool, usize, bool)>> = Mutex::default();
    let looked = Mutex::new([0_usize; 2]);
    let of_triangles = |chunk: &StageChunk<'_>| {
        let made: &Triangulation = chunk.connected(ConnectKey::Connect).unwrap();
        let mut lookup = made.lookup();
        let grid = Grid::aligned(&chunk.plan().frame(), res).unwrap();
        for row in 0..grid.nrows() {
            for col in 0..grid.ncols() {
                let [x, y] = grid.centre(Cell { row, col });
                let core = chunk.plan().frame();
                let is_in = |v: f64, low: f64, high: f64| low <= v && v <= high;
                let is_in =
                    is_in(x, core.xmin(), core.xmax()) && is_in(y, core.ymin(), core.ymax());
                let is_sure = lookup.find(x, y).is_sure;
                let of = (!is_in, chunk.plan().place(), is_sure);
                let place = [x, y].map(|v| (v * 8.0) as i64);
                let mut said = said.lock().unwrap();
                let first = said.entry(place).or_insert(of);
                *first = of.min(*first);
            }
        }
    };
    let of_raster = |chunk: &StageChunk<'_>| {
        let raster = chunk.connected_raster(ConnectKey::Connect).unwrap();
        let [rows, cols] = raster.complete();
        let mut looked = looked.lock().unwrap();
        looked[1] += raster.rows().len() * raster.cols().len();
        for cell in rows.flat_map(|row| cols.clone().map(move |col| Cell { row, col })) {
            let [x, y] = raster.centre(cell);
            looked[0] += 1;
            let found = raster.value(0, cell).unwrap_or(NODATA);
            // The window goes beyond the raster of a query.
            if let Some(expected) = value(x, y) {
                assert_eq!(found, expected, "{x} {y}");
            }
        }
    };
    let engine = Engine::with(&plan, |setup| {
        match setup.index() - before.len().min(setup.index()) {
            3 => Some(Own::new(Taker(&of_triangles))),
            4 => Some(Own::new(Taker(&of_raster))),
            _ => None,
        }
    });
    let warnings = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            warnings.lock().unwrap().push(text.to_owned());
        }
    };
    let (pool, output) = (pool(3), OutputFiles::new(false, None).unwrap());
    let ended = run(engine.unwrap(), &pool, &output, |settings| {
        settings.tell = &tell;
    });
    assert_eq!(ended.message, None);
    let chunks = Made {
        ended,
        warnings: warnings.into_inner().unwrap(),
        files: files_of(&dir),
    };
    let unsure_of_run = counted(&chunks);
    // The ways of a run agree among themselves in chunks too.
    of(catalog);
    let chunks = chunks.image("a.tif");
    assert_eq!((whole.size, whole.origin), (chunks.size, chunks.origin));
    let said = said.into_inner().unwrap().into_iter();
    let unsure = said.filter(|(_, (_, _, is_sure))| !is_sure);
    let unsure: BTreeSet<[i64; 2]> = unsure.map(|(place, _)| place).collect();
    assert_eq!(unsure.len() as u64, unsure_of_run);
    let [complete, of_windows] = looked.into_inner().unwrap();
    assert!(complete > 0 && (unsure.is_empty() || complete < of_windows));
    let mut differ = 0;
    let cells = whole.bands[0].1.iter().zip(&chunks.bands[0].1);
    for (at, (a, b)) in cells.enumerate() {
        if a.to_bits() != b.to_bits() {
            differ += 1;
            let (row, col) = (at / whole.size[0] as usize, at % whole.size[0] as usize);
            let x = west + (col as f64 + 0.5) * res;
            let y = north - (row as f64 + 0.5) * res;
            let place = [x, y].map(|v| (v * 8.0) as i64);
            assert!(unsure.contains(&place), "{x} {y}: {a} {b}");
        }
    }
    (unsure.len(), differ)
}

/// The row of the plan: with a buffer of 160 m the raster of one chunk, and with 20 a
/// warning that has every cell that differs.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_chunks_say_which_cells_they_do_not_know() {
    let dir = std::env::var("LASRUST_DATA").unwrap();
    let files = [format!("{dir}/lasr/Topography.las")];
    let one = json!({});
    // With 160 m some cells beside the points are not sure to have no value. With a
    // `max_edge` that the buffer has, all are sure.
    for (buffer, max_edge, expected) in [
        (160.0, 0.0, [1, 0]),
        (20.0, 0.0, [1, 1]),
        (20.0, 10.0, [0, 0]),
        (20.0, -10.0, [1, 1]),
    ] {
        let catalog = json!({"chunk": 100, "buffer": buffer});
        let ground = "Classification %in% 2 9";
        let (unsure, differ) =
            chunks_against_one(&files, [&catalog, &one], &[], ground, max_edge, 2.0);
        println!("buffer {buffer}, {max_edge}: {unsure} not sure, {differ} differ");
        assert_eq!(
            [unsure.min(1), differ.min(1)],
            expected,
            "{unsure} {differ}"
        );
    }
}

/// The same on the fixtures of the repository, by file and by grid.
#[test]
fn chunks_say_which_cells_they_do_not_know() {
    let tiles = ["west", "east"].map(|t| data(&format!("synthetic/edges/tiles/{t}.las")));
    let one = json!({"chunk": 1e6});
    let catalogs = [
        json!({"buffer": 1}),
        json!({"chunk": 20, "buffer": 2}),
        json!({"chunk": 20, "buffer": 20}),
        json!({"chunk": 30, "buffer": 1000}),
    ];
    let unsure = at_once(&catalogs, |catalog| {
        let (unsure, differ) = chunks_against_one(&tiles, [catalog, &one], &[], "", 0.0, 1.0);
        println!("{catalog}: {unsure} not sure, {differ} differ");
        unsure
    });
    assert!(unsure.iter().any(|&unsure| unsure > 0), "{unsure:?}");
}

/// So many points at random over 100 by 60 m, from 0 up.
fn scattered(count: usize) -> Vec<[i32; 3]> {
    let mut state = 11_u64;
    let mut next = |below: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((state >> 33) % below) as i32
    };
    (0..count)
        .map(|_| [next(10_000), next(6000), next(2000)])
        .collect()
}

/// A hole that `max_edge` leaves in the triangles of a chunk is filled in those of all
/// points where a point that the chunk did not read lies in the circle of its triangle.
#[test]
fn a_hole_is_not_sure_when_a_point_could_fill_it() {
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&scattered(60))).unwrap();
    let files = [from.text("a.las")];
    let mut all = [0; 2];
    for max_edge in [22.0, 28.0] {
        let (catalog, one) = (json!({"chunk": 15}), json!({}));
        let (unsure, differ) = chunks_against_one(&files, [&catalog, &one], &[], "", max_edge, 0.5);
        println!("{max_edge}: {unsure} not sure, {differ} differ");
        all = [all[0] + unsure, all[1] + differ];
    }
    assert!(all[0] > all[1] && all[1] > 0, "{all:?}");
}

/// The chunks of queries, whose windows for later stages begin before the raster of the
/// run, against one query over all of them.
#[test]
fn queries_say_which_cells_they_do_not_know() {
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&scattered(600))).unwrap();
    let files = [from.text("a.las")];
    let one = json!({"reader": {"xmin": [30.3], "ymin": [20.7], "xmax": [70.1], "ymax": [40.2]}});
    let parts = json!({"reader": {"xmin": [30.3, 45.6], "ymin": [20.7, 20.7],
        "xmax": [45.6, 70.1], "ymax": [40.2, 40.2]}});
    for res in [0.5, 2.0] {
        let (unsure, differ) = chunks_against_one(&files, [&parts, &one], &[], "", 0.0, res);
        println!("{res}: {unsure} not sure, {differ} differ");
    }
}

/// D344: behind stages that judge points by their neighbours a chunk is wrong near the
/// edge of what it read, and does not call sure what these points say.
#[test]
fn what_judged_points_say_is_not_sure() {
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&scattered(4000))).unwrap();
    let gone = json!({"algoname": "filter", "filter": ["Classification == 18"]});
    // The points with few others around them are gone: more where a chunk ends.
    let ipf = |radius: u32| {
        json!([
            {"algoname": "classify_with_ipf", "radius": radius, "n": radius * radius / 2,
                "class": 18},
            gone,
        ])
    };
    // Those that have two others or fewer in the voxels around them are gone.
    let ivf = json!([{"algoname": "classify_with_ivf", "res": 1, "n": 2, "class": 18}, gone]);
    // The first or the highest of each cell, which a chunk may have cut.
    let sampling = |method: &str| {
        json!([{"algoname": "sampling_pixel", "res": 2, "method": method,
            "use_attribute": "Z", "filter": [""]}])
    };
    let cases = [
        ("radius 2", ipf(2)),
        ("radius 6", ipf(6)),
        ("ivf", ivf),
        ("random", sampling("random")),
        ("max", sampling("max")),
    ];
    let unsure = at_once(&cases, |(name, before)| {
        let files = [from.text("a.las")];
        let (catalog, one) = (json!({"chunk": 25}), json!({}));
        let before = before.as_array().unwrap();
        let (unsure, differ) = chunks_against_one(&files, [&catalog, &one], before, "", 0.0, 0.5);
        println!("{name}: {unsure} not sure, {differ} differ");
        unsure
    });
    assert!(
        unsure[0] + unsure[1] > 0 && unsure[2..].iter().all(|&of| of > 0),
        "{unsure:?}"
    );
}

/// D254, D256: behind a stage with a rule for each chunk, cells that are called sure can
/// differ, which a warning says before a run of several chunks, and only then.
#[test]
fn stages_that_decide_by_chunk_are_named() {
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&scattered(4000))).unwrap();
    let files = [from.text("a.las")];
    let sor = json!({"algoname": "classify_with_sor", "k": 8, "m": 1});
    let csf = json!({"algoname": "classify_with_csf", "cloth_resolution": 5});
    let ptd = json!({"algoname": "classify_with_ptd", "res": 10});
    let ipf = json!({"algoname": "classify_with_ipf", "radius": 2, "n": 2});
    let taken = json!({"algoname": "rasterize", "connect": "t", "res": 5, "output": "@"});
    let of = |(catalog, before, after): &(&Value, Vec<&Value>, Vec<&Value>)| {
        let mut stages: Vec<Value> = before.iter().map(|&stage| stage.clone()).collect();
        stages.push(
            json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
            "uid": "t"}),
        );
        stages.extend(after.iter().map(|&stage| stage.clone()));
        let made = in_ways(&FAR, &|dir| {
            let text = text_of(&files, catalog, &json!(stages));
            String::from_utf8(text)
                .unwrap()
                .replace("\"@\"", &json!(dir.text("a.tif")).to_string())
        });
        let told = made.warnings.into_iter();
        told.filter(|w| w.contains("for each chunk by itself"))
            .collect::<Vec<_>>()
    };
    let (chunks, one) = (json!({"chunk": 25}), json!({}));
    let alone = json!({"independent_files": true});
    let cases = [
        (&chunks, vec![&sor, &csf, &ipf], vec![&taken]),
        (&chunks, vec![&csf], vec![&taken]),
        (&chunks, vec![&ptd], vec![&taken]),
        (&one, vec![&sor], vec![&taken]),
        (&chunks, vec![&ipf], vec![&taken]),
        (&chunks, vec![&sor], vec![]),
        (&alone, vec![&sor], vec![&taken]),
    ];
    let told = at_once(&cases, of);
    assert_eq!(told[0].len(), 1, "{told:?}");
    let names = "'classify_with_sor' and 'classify_with_csf' before it";
    assert!(told[0][0].contains(names), "{told:?}");
    assert!(!told[1][0].contains("sor"));
    assert!(told[2][0].contains("'classify_with_ptd' before"));
    assert!(told[3..].iter().all(Vec::is_empty), "{told:?}");
}

/// A LAS 1.2 file of points in whole centimetres.
pub fn las(points: &[[i32; 3]]) -> Vec<u8> {
    let mut bytes = vec![0; 227];
    bytes[..4].copy_from_slice(b"LASF");
    bytes[24..26].copy_from_slice(&[1, 2]);
    bytes[94..96].copy_from_slice(&227_u16.to_le_bytes());
    bytes[96..100].copy_from_slice(&227_u32.to_le_bytes());
    bytes[105..107].copy_from_slice(&20_u16.to_le_bytes());
    bytes[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    for axis in 0..3 {
        let values = || points.iter().map(|p| f64::from(p[axis]) * 0.01);
        let of = [
            (131 + 8 * axis, 0.01),
            (155 + 8 * axis, 0.0),
            (179 + 16 * axis, values().fold(f64::NEG_INFINITY, f64::max)),
            (187 + 16 * axis, values().fold(f64::INFINITY, f64::min)),
        ];
        for (at, value) in of {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    for (number, point) in (0_u16..).zip(points) {
        point.iter().for_each(|v| bytes.extend(v.to_le_bytes()));
        bytes.extend(number.to_le_bytes());
        bytes.extend([0b1001, 2, 0, 0, 0, 0]);
    }
    bytes
}

/// The raster of some points, all in one chunk.
fn of_points(points: &[[i32; 3]], attribute: &str, res: f64, before: &[Value]) -> Image {
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(points)).unwrap();
    let made = in_ways(&FAR, &|dir| {
        let mut stages = before.to_vec();
        stages.push(json!({"algoname": "triangulate", "max_edge": 0, "uid": "t",
            "use_attribute": attribute}));
        stages.push(json!({"algoname": "rasterize", "connect": "t", "res": res,
            "output": dir.text("a.tif")}));
        let document = text(&[from.text("a.las")], &json!({}), &json!(stages));
        String::from_utf8(document).unwrap()
    });
    assert_eq!(made.warnings, Vec::<String>::new());
    made.image("a.tif")
}

/// The value of the cell that holds a place.
fn value_at(image: &Image, x: f64, y: f64) -> f32 {
    let [west, north, res] = image.origin;
    let [col, row] = [(x - west) / res, (north - y) / res].map(|v| v as usize);
    image.bands[0].1[row * image.size[0] as usize + col]
}

/// QR-13: four points on one circle are cut by the diagonal from the first by X and then
/// Y, whatever the order of the points: here from the south-west corner.
#[test]
fn the_diagonal_of_four_points_on_a_circle() {
    // A square from 0 to 3 m with 3 m in one corner. The centres are at 0.5, 1.5 and 2.5.
    let high = |corner: usize| {
        let mut points = [[0, 0, 0], [0, 300, 0], [300, 0, 0], [300, 300, 0]];
        points[corner][2] = 300;
        points
    };
    // From the north, by hand. With the south-west corner high, the height falls to the
    // far sides: 3 - the larger of x and y. With the south-east one high it is x - y below
    // the diagonal, and 0 above.
    let expected = [
        (0, [[0.5, 0.5, 0.5], [1.5, 1.5, 0.5], [2.5, 1.5, 0.5]]),
        (2, [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 2.0]]),
    ];
    for (corner, expected) in expected {
        for turned in 0..4 {
            let mut points = high(corner);
            points.rotate_left(turned);
            let image = of_points(&points, "Z", 1.0, &[]);
            assert_eq!(has_value(&image), 9);
            for (row, values) in expected.iter().enumerate() {
                for (col, &value) in values.iter().enumerate() {
                    let found = value_at(&image, col as f64 + 0.5, 2.5 - row as f64);
                    assert_eq!(found, value, "{corner} {turned} {row} {col}");
                }
            }
        }
    }
}

/// D249 and D336: at one place the highest point counts, and of equally high ones the one
/// with the largest value.
#[test]
fn the_point_that_counts_of_several_at_one_place() {
    let corners = [[0, 0, 100], [0, 300, 100], [300, 0, 100], [300, 300, 100]];
    // In the middle, where the centre of a cell is.
    let mut points = corners.to_vec();
    points.extend([[150, 150, 200], [150, 150, 700], [150, 150, 400]]);
    let image = of_points(&points, "Z", 1.0, &[]);
    assert_eq!(value_at(&image, 1.5, 1.5), 7.0);
    // The intensity is the number of the point.
    let image = of_points(&points, "Intensity", 1.0, &[]);
    assert_eq!(value_at(&image, 1.5, 1.5), 5.0);
    points.push([150, 150, 700]);
    let image = of_points(&points, "Intensity", 1.0, &[]);
    assert_eq!(value_at(&image, 1.5, 1.5), 7.0);
    points.swap(5, 7);
    let image = of_points(&points, "Intensity", 1.0, &[]);
    assert_eq!(value_at(&image, 1.5, 1.5), 7.0);
}

/// The value of a plane over x and y comes back at each centre, also behind a turn, whose
/// raster lies along the new axes and has the cells that the region touches.
#[test]
fn a_plane_comes_back_behind_a_turn() {
    let mut points = Vec::new();
    for x in (0..=2000).step_by(100) {
        for y in (0..=1000).step_by(100) {
            points.push([x, y, 2 * x + 3 * y]);
        }
    }
    let plain = of_points(&points, "Z", 1.0, &[]);
    let plane = |x: f64, y: f64| 2.0 * x + 3.0 * y;
    let each = |image: &Image, check: &dyn Fn(f64, f64, f32)| {
        let [west, north, res] = image.origin;
        for (at, &value) in image.bands[0].1.iter().enumerate() {
            let (row, col) = (at / image.size[0] as usize, at % image.size[0] as usize);
            check(
                west + (col as f64 + 0.5) * res,
                north - (row as f64 + 0.5) * res,
                value,
            );
        }
    };
    assert_eq!(has_value(&plain), 200);
    each(&plain, &|x, y, v| {
        assert!(v == NODATA || (f64::from(v) - plane(x, y)).abs() < 1e-3);
    });
    // By 30 degrees.
    let (s, c) = std::f64::consts::FRAC_PI_6.sin_cos();
    let matrix = [
        c, -s, 0.0, 50.0, s, c, 0.0, 70.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let turn = [
        json!({"algoname": "load_matrix", "matrix": matrix, "uid": "m"}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ];
    let turned = of_points(&points, "Z", 1.0, &turn);
    assert!(
        (150..=230).contains(&has_value(&turned)),
        "{}",
        has_value(&turned)
    );
    assert!(turned.size[0] > 20 && turned.size[1] > 15);
    each(&turned, &|x, y, v| {
        let (x, y) = (x - 50.0, y - 70.0);
        let (x, y) = (c * x + s * y, c * y - s * x);
        let is_in = |by: f64| (by..=20.0 - by).contains(&x) && (by..=10.0 - by).contains(&y);
        if v == NODATA {
            assert!(!is_in(0.02), "{x} {y}");
        } else {
            assert!(
                is_in(-0.02) && (f64::from(v) - plane(x, y)).abs() < 0.1,
                "{x} {y}"
            );
        }
    });
}

/// D354: the cells between two files that do not touch have no value in a run by file,
/// and no warning counts them; the triangles of one chunk span the gap.
#[test]
fn a_gap_between_files_is_filled_by_one_chunk_alone() {
    let from = Dir::new();
    let names = ["a", "b"].map(|name| from.text(&format!("{name}.las")));
    for (name, west) in names.iter().zip([0, 4000]) {
        let along = |n: i32| 50 + 100 * n;
        let points = (0..400).map(|i| [west + along(i % 20), along(i / 20), 1000]);
        std::fs::write(name, las(&points.collect::<Vec<_>>())).unwrap();
    }
    let of = |catalog: Value| {
        in_ways(&FAR, &|dir| {
            let stages = json!([
                {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
                {"algoname": "rasterize", "connect": "t", "res": 1, "output": dir.text("a.tif")},
            ]);
            String::from_utf8(text(&names, &catalog, &stages)).unwrap()
        })
    };
    // From 19.5 to 40.5 no file has a point: the cells from 20 to 40, without the one
    // that each edge lies in.
    let empty = |made: &Made| {
        let image = made.image("a.tif");
        let across = image.size[0] as usize;
        let west = image.origin[0];
        let cells = image.bands[0].1.iter().enumerate();
        let between = cells.filter(|(at, _)| {
            let x = west + (at % across) as f64 + 0.5;
            (20.0..40.0).contains(&x)
        });
        let between: Vec<bool> = between.map(|(_, &value)| value == NODATA).collect();
        (
            between.len(),
            between.iter().filter(|&&empty| empty).count(),
        )
    };
    let (by_file, one) = (of(json!({"buffer": 30})), of(json!({"chunk": 1000})));
    let (all, without) = empty(&by_file);
    assert!(all > 300 && without == all, "{without} of {all}");
    assert_eq!(counted(&by_file), 0, "{:?}", by_file.warnings);
    let (all, without) = empty(&one);
    assert!(without * 5 < all, "{without} of {all}");
}

/// What a filter makes of the raster of a triangulation (ST-21, D356): the values of the
/// raster as it is written, also between the files, whichever chunk writes them; and the
/// cells that a chunk calls complete are those of a run in one chunk.
#[test]
fn a_filter_of_a_triangulation_has_what_the_raster_has() {
    let from = Dir::new();
    let mut state = 5_u64;
    let mut tile = |name: &str, west: i32, count: usize| {
        let mut next = |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            west + ((state >> 33) % below) as i32
        };
        let mut points = vec![[west, 0, 100], [west + 4000, 4000, 900]];
        points.extend((0..count).map(|_| [next(4001), next(4001) - west, next(2000) - west]));
        std::fs::write(from.0.join(name), las(&points)).unwrap();
        from.text(name)
    };
    let gapped = [tile("a.las", 0, 150), tile("b.las", 4600, 150)];
    let whole = [tile("c.las", 0, 150)];
    let cases = [
        (&gapped[..], json!({})),
        (&gapped[..], json!({"chunk": 20, "buffer": 1})),
        (&whole[..], json!({"chunk": 20, "buffer": 1})),
        (&whole[..], json!({"chunk": 20})),
    ];
    let seen = at_once(&cases, |(files, catalog)| {
        let mut seen = [0; 2];
        for (filter, writes_both) in [
            (
                json!({"algoname": "focal", "size": 7, "connect": "r", "uid": "f"}),
                true,
            ),
            (
                json!({"algoname": "focal", "size": 7, "connect": "r", "uid": "f"}),
                false,
            ),
            (
                json!({"algoname": "pit_fill", "connect": "r", "uid": "f"}),
                false,
            ),
        ] {
            let stages = |dir: &Dir| {
                let of_raster = if writes_both {
                    dir.text("r.tif")
                } else {
                    String::new()
                };
                let mut filter = filter.clone();
                filter["output"] = dir.text("f.tif").into();
                json!([
                    {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
                    {"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r",
                        "output": of_raster},
                    filter,
                ])
            };
            // The bytes of every way are the same in one of them.
            let ways = &FAR[..if writes_both { 2 } else { 1 }];
            let of = |catalog: &Value| {
                in_ways(ways, &|dir| {
                    String::from_utf8(text(files, catalog, &stages(dir))).unwrap()
                })
            };
            let made = of(catalog);
            let filtered = made.image("f.tif");
            let by_file = *catalog == json!({});
            if writes_both {
                let expected = focal_of(&made.image("r.tif"), 7.0, "mean");
                let (differ, _) = differences(&filtered, &expected);
                // The chunks of a grid can differ in what they have beside their regions,
                // where they do not know all points.
                assert!(
                    differ <= if by_file { 0 } else { 40 },
                    "{catalog}: {differ}"
                );
                // Three cells beside a file, of the six between the two.
                if by_file {
                    let [of_raster, of_filter] = ["r.tif", "f.tif"].map(|name| {
                        let image = made.image(name);
                        [42.5, 43.5, 44.5].map(|x| value_at(&image, x, 20.5) != NODATA)
                    });
                    assert_eq!((of_raster, of_filter), ([false; 3], [true; 3]));
                }
            }
            let of_one = of(&json!({"chunk": 1e6})).image("f.tif");
            // What one chunk has between two files, a run by file does not (D354), and
            // the buffer has all of the other file here. A cell of the run in chunks can
            // be wrong where another chunk is sure of it.
            let expected = if by_file { &filtered } else { &of_one };
            // Of each cell what the chunk says that writes it: the one that is nearest.
            let said: Mutex<BTreeMap<[i64; 2], (u64, usize, bool)>> = Mutex::default();
            let looked = Mutex::new([0_usize; 2]);
            let look = |chunk: &StageChunk<'_>| {
                let raster = chunk.connected_raster(ConnectKey::Connect).unwrap();
                let [rows, cols] = [raster.rows(), raster.cols()];
                let mut looked = looked.lock().unwrap();
                looked[1] += rows.len() * cols.len();
                let core = chunk.plan().frame();
                for cell in rows.flat_map(|row| cols.clone().map(move |col| Cell { row, col })) {
                    let [x, y] = raster.centre(cell);
                    let beside = |v: f64, low: f64, high: f64| (low - v).max(v - high).max(0.0);
                    let away = beside(x, core.xmin(), core.xmax()).hypot(beside(
                        y,
                        core.ymin(),
                        core.ymax(),
                    ));
                    let is_complete = raster.is_complete(cell);
                    let of = ((away * 1e6) as u64, chunk.plan().place(), is_complete);
                    let place = [x, y].map(|v| (v * 8.0) as i64);
                    let mut said = said.lock().unwrap();
                    let first = said.entry(place).or_insert(of);
                    *first = of.min(*first);
                    if !is_complete {
                        continue;
                    }
                    looked[0] += 1;
                    let found = raster.value(0, cell).unwrap_or(NODATA);
                    assert_eq!(
                        found,
                        value_at(expected, x, y),
                        "{filter} {catalog}: {x} {y}"
                    );
                }
            };
            let dir = Dir::new();
            let mut all = stages(&dir).as_array().unwrap().clone();
            all.push(json!({"algoname": "transform_with", "connect": "f"}));
            let input = Input::of(&text(files, catalog, &json!(all)));
            let plan = input.plan();
            let last = all.len() - 1;
            let engine = Engine::with(&plan, |setup| {
                let is_last = setup.name().to_string().contains("transform_with");
                (is_last && last > 0).then(|| Own::new(Taker(&look)))
            });
            let (pool, output) = (pool(3), OutputFiles::new(false, None).unwrap());
            let ended = run(engine.unwrap(), &pool, &output, |_| {});
            assert_eq!(ended.message, None);
            let [complete, all] = looked.into_inner().unwrap();
            // Once for the run, by the last stage that writes, whose cells are counted.
            let unsure = counted(&made);
            let told: Vec<_> = made
                .warnings
                .iter()
                .filter(|w| w.contains("could"))
                .collect();
            let name = format!("stage 5, '{}': ", filter["algoname"].as_str().unwrap());
            assert!(told.iter().all(|w| w.starts_with(&name)), "{told:?}");
            let said = said.into_inner().unwrap().into_iter();
            let lacking = said.filter(|(_, (_, _, is_complete))| !is_complete);
            let lacking: BTreeSet<[i64; 2]> = lacking.map(|(place, _)| place).collect();
            // By file, a chunk sees cells between the files that no chunk writes.
            if !by_file {
                assert_eq!(lacking.len() as u64, unsure, "{filter} {catalog}");
            }
            let [west, north, res] = filtered.origin;
            let cells = filtered.bands[0].1.iter().zip(&expected.bands[0].1);
            let mut differ = 0;
            for (at, (a, b)) in cells.enumerate() {
                let across = filtered.size[0] as usize;
                let x = west + ((at % across) as f64 + 0.5) * res;
                let y = north - ((at / across) as f64 + 0.5) * res;
                if a.to_bits() != b.to_bits() {
                    differ += 1;
                    let place = [x, y].map(|v| (v * 8.0) as i64);
                    assert!(lacking.contains(&place), "{filter} {catalog}: {x} {y}");
                }
            }
            assert!(differ <= unsure, "{filter} {catalog}: {differ}, {unsure}");
            println!(
                "{filter} {catalog}: {complete} of {all} complete, {unsure} not sure, {differ} \
                 differ"
            );
            seen = [seen[0] + complete, seen[1] + all - complete];
        }
        seen
    });
    let any = |at: usize| seen.iter().any(|of| of[at] > 0);
    assert!(any(0) && any(1), "{seen:?}");
}

/// D354: where the edge of a file lies on a line between cells, the cells beyond it are in
/// the region of no chunk: a raster of a triangulation has none there, and a filter sees
/// none, though a point on that edge counts there in a raster of points.
#[test]
fn a_filter_sees_no_cell_beyond_an_edge_on_a_cell_line() {
    let from = Dir::new();
    let tile = |name: &str, [west, south]: [i32; 2]| {
        let mut points = Vec::new();
        for i in 0..=20 {
            for j in 0..=20 {
                // On both edges, and between them off the lines.
                let off = |k: i32| k * 100 + if (1..20).contains(&k) { 13 } else { 0 };
                let z = (i * 37 + j * 91 + west / 100) % 23 * 40;
                points.push([west + off(i), south + off(j), z]);
            }
        }
        std::fs::write(from.0.join(name), las(&points)).unwrap();
        from.text(name)
    };
    let files = [
        tile("a.las", [0, 0]),
        tile("b.las", [2600, 0]),
        tile("c.las", [0, 2600]),
        tile("d.las", [2600, 2600]),
    ];
    let focal = json!({"algoname": "focal", "size": 5, "connect": "r"});
    let pit_fill = json!({"algoname": "pit_fill", "connect": "r"});
    let of_triangles = json!([
        {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
        {"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r"},
    ]);
    let surface = json!([{"algoname": "spikefree", "res": 1, "uid": "r"}]);
    // The first buffer has no point of another file. Of a surface that some of a file are
    // read for, each chunk has another.
    let cases = [
        (&of_triangles, &focal, 1),
        (&of_triangles, &focal, 8),
        (&of_triangles, &focal, 100),
        (&of_triangles, &pit_fill, 1),
        (&of_triangles, &pit_fill, 100),
        (&surface, &focal, 100),
        (&surface, &pit_fill, 100),
    ];
    at_once(&cases, |&(before, filter, buffer)| {
        let made = in_ways(&FAR, &|dir| {
            let mut stages = before.as_array().unwrap().clone();
            stages.last_mut().unwrap()["output"] = dir.text("r.tif").into();
            stages.push(filter.clone());
            stages.last_mut().unwrap()["output"] = dir.text("f.tif").into();
            let catalog = json!({"buffer": buffer});
            String::from_utf8(text(&files, &catalog, &json!(stages))).unwrap()
        });
        let raster = made.image("r.tif");
        // Below the southern edge at 26, on which a point is in the row beneath it.
        let has = [25.5, 26.5].map(|y| value_at(&raster, 10.5, y) != NODATA);
        assert_eq!(has, [std::ptr::eq(before, &surface), true]);
        let expected = match std::ptr::eq(filter, &focal) {
            true => focal_of(&raster, 5.0, "mean"),
            false => filled_of(&raster, &Parameters::default()),
        };
        let (differ, most) = differences(&made.image("f.tif"), &expected);
        assert_eq!(differ, 0, "{before} {filter} {buffer}: by up to {most}");
    });
}

/// ST-11: each raster that is written, and of which no other that is written is made, has
/// a warning of its own, with the number that it has alone.
#[test]
fn each_last_raster_of_a_triangulation_warns() {
    let mut points = Vec::new();
    for x in (0..=6000).step_by(1200) {
        for y in (0..=6000).step_by(1200) {
            points.push([x + y % 700, y, (x * 31 + y * 17) % 1000]);
        }
    }
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&points)).unwrap();
    let files = [from.text("a.las")];
    // The stages after the triangulation that are written, of which each takes another. A
    // `write_cog` writes one of them as it is, and its maker has the word.
    let warned = |written: &[&str]| -> Vec<(String, String)> {
        let made = in_ways(&FAR[..1], &|dir| {
            let to = |uid: &str| match written.contains(&uid) {
                true => dir.text(&format!("{uid}.tif")),
                false => String::new(),
            };
            let mut stages = json!([
                {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
                {"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r",
                    "output": to("r")},
                {"algoname": "focal", "size": 3, "connect": "r", "uid": "a",
                    "output": to("a")},
                {"algoname": "focal", "size": 9, "connect": "r", "uid": "b",
                    "output": to("b")},
                {"algoname": "focal", "size": 5, "connect": "b", "uid": "c",
            "output": to("c")},
            ]);
            for uid in written.iter().filter_map(|of| of.strip_prefix("cog of ")) {
                let output = dir.text(&format!("{uid}_cog.tif"));
                let cog = json!({"algoname": "write_cog", "connect": uid, "output": output});
                stages.as_array_mut().unwrap().push(cog);
            }
            String::from_utf8(text(&files, &json!({"chunk": 20, "buffer": 2}), &stages)).unwrap()
        });
        let of_cells = made
            .warnings
            .iter()
            .filter(|w| w.contains("did not read could"));
        let mut all: Vec<_> = of_cells
            .map(|w| w.split_once(": ").unwrap())
            .map(|(stage, what)| (stage.to_string(), what.to_string()))
            .collect();
        all.sort();
        all
    };
    let written: [&[&str]; 14] = [
        &["r"],
        &["a"],
        &["b"],
        &["c"],
        &["r", "a"],
        &["a", "b"],
        &["r", "a", "b", "c"],
        &["r", "c"],
        &["r", "b", "c"],
        &[],
        &["cog of r"],
        &["r", "cog of r"],
        &["r", "cog of c"],
        &["cog of a", "b"],
    ];
    let [r, a, b, c, rest @ ..] = &at_once(&written, |of| warned(of))[..] else {
        panic!("fourteen of them")
    };
    let stages = [r, a, b, c].map(|of| of.iter().map(|w| w.0.as_str()).collect::<Vec<_>>());
    let names = ["4, 'rasterize'", "5, 'focal'", "6, 'focal'", "7, 'focal'"];
    assert_eq!(stages, names.map(|name| vec![format!("stage {name}")]));
    let numbers: BTreeSet<_> = [r, a, b, c].map(|of| of[0].1.clone()).into();
    assert_eq!(numbers.len(), 4, "{numbers:?}");
    let both = |b: &[(String, String)]| [&a[..], b].concat();
    assert_eq!(
        rest,
        [
            a.clone(),
            both(b),
            both(c),
            c.clone(),
            c.clone(),
            vec![],
            r.clone(),
            r.clone(),
            c.clone(),
            both(b)
        ]
    );
}

/// A circle has the cells of its mask, a rectangle its own, each chunk its file, and the
/// values are those of the whole where they are sure.
#[test]
fn queries_and_files_of_chunks() {
    let mut points = Vec::new();
    for x in (0..=6000).step_by(200) {
        for y in (0..=6000).step_by(200) {
            points.push([x, y, x * y / 1000]);
        }
    }
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&points)).unwrap();
    let document = |reader: &Value, catalog: &Value, output: String| {
        let mut reader = reader.clone();
        reader["algoname"] = "reader".into();
        let mut first = catalog.clone();
        first["algoname"] = "build_catalog".into();
        first["files"] = json!([from.text("a.las")]);
        let stages = json!([
            first,
            reader,
            {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
            {"algoname": "rasterize", "connect": "t", "res": 1, "output": output},
        ]);
        json!({ "pipeline": stages }).to_string()
    };
    let of = |reader: Value, catalog: Value, output: &str| {
        in_ways(&FAR, &|dir| document(&reader, &catalog, dir.text(output)))
    };
    let whole = of(json!({}), json!({}), "a.tif").image("a.tif");
    let at = |image: &Image, x: f64, y: f64| {
        let [west, north, res] = image.origin;
        let (col, row) = ((x - west) / res, (north - y) / res);
        let is_in = col >= 0.0 && row >= 0.0 && (col as u64) < image.size[0];
        let place = row as usize * image.size[0] as usize + col as usize;
        image.bands[0].1.get(place).copied().filter(|_| is_in)
    };
    let agree = |image: &Image| {
        let [west, north, _] = image.origin;
        let mut count = 0;
        for (place, &value) in image.bands[0].1.iter().enumerate() {
            let (row, col) = (
                place / image.size[0] as usize,
                place % image.size[0] as usize,
            );
            if value != NODATA {
                let (x, y) = (west + col as f64 + 0.5, north - row as f64 - 0.5);
                assert_eq!(at(&whole, x, y), Some(value), "{x} {y}");
                count += 1;
            }
        }
        count
    };
    assert_eq!(agree(&whole), 3600);
    let circle = json!({"xcenter": [30], "ycenter": [30], "radius": [10]});
    let made = of(circle, json!({}), "a.tif");
    // Of the circle alone, though the buffer has more.
    let count = agree(&made.image("a.tif"));
    assert!((280..=346).contains(&count), "{count}");
    assert_eq!(counted(&made), 0, "{:?}", made.warnings);
    let area = json!({"xmin": [10], "ymin": [20], "xmax": [25], "ymax": [30]});
    let area = of(area, json!({}), "a.tif").image("a.tif");
    assert_eq!(agree(&area) as u64, area.size[0] * area.size[1]);
    let made = of(json!({}), json!({"chunk": 20}), "a_*.tif");
    assert!(made.files.len() >= 9);
    let mut covered = 0;
    for file in made.files.keys() {
        covered += agree(&made.image(file));
    }
    assert!(covered >= 3600, "{covered}");
    let dir = Dir::new();
    let text = document(&json!({}), &json!({"chunk": 20}), dir.text("a.vrt"));
    let with_vrt = self::made(&text, &dir, WAYS[2], &|| false).well();
    assert_eq!(with_vrt.files.len(), made.files.len() + 1);
}

/// A chunk without points has no value, and does not know that there is none.
#[test]
fn cells_of_chunks_without_points_are_counted() {
    let mut points = Vec::new();
    for x in (0..=1000).step_by(100) {
        for y in (0..=1000).step_by(100) {
            points.extend([[x, y, 100], [x + 9000, y, 100]]);
        }
    }
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&points)).unwrap();
    let of = |catalog: Value, change: Value, keep_going: bool| {
        let dir = Dir::new();
        let mut stage = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
            "uid": "t"});
        stage
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let stages = json!([
            stage,
            {"algoname": "rasterize", "connect": "t", "res": 1, "output": dir.text("a.tif")},
        ]);
        let document = text(&[from.text("a.las")], &catalog, &stages);
        let way = Way {
            keep_going,
            ..WAYS[0]
        };
        made(std::str::from_utf8(&document).unwrap(), &dir, way, &|| {
            false
        })
        .well()
    };
    let whole = of(json!({}), json!({}), false);
    assert_eq!(
        (has_value(&whole.image("a.tif")), counted(&whole)),
        (1000, 0)
    );
    for keep_going in [false, true] {
        let chunks = of(json!({"chunk": 20, "buffer": 1}), json!({}), keep_going);
        assert_eq!(has_value(&chunks.image("a.tif")), 200);
        assert!(counted(&chunks) >= 800, "{:?}", chunks.warnings);
        // No point is left at all: no chunk knows it, but the run does, and says so (D455).
        let filter = json!({"filter": ["Classification == 9"]});
        let none = of(json!({"chunk": 20, "buffer": 1}), filter, keep_going);
        let image = none.image("a.tif");
        assert_eq!((has_value(&image), counted(&none)), (0, 0));
        assert!(none.warnings[0].contains("there is no triangle in the whole run"));
    }
}

/// Each cell of a run counts once, however it is cut: here none is sure, since the run has
/// one point.
#[test]
fn each_cell_counts_once() {
    let mut points = Vec::new();
    for x in (0..=6000).step_by(500) {
        for y in (0..=4000).step_by(500) {
            points.push([x, y, 0]);
        }
    }
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&points)).unwrap();
    let count = |chunk: f64| {
        let dir = Dir::new();
        let stages = json!([
            {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t",
                "filter": ["X <= 0", "Y <= 0"]},
            {"algoname": "rasterize", "connect": "t", "res": 1.7, "output": dir.text("a.tif")},
        ]);
        let catalog = json!({"chunk": chunk, "buffer": 1});
        let document = text(&[from.text("a.las")], &catalog, &stages);
        let document = std::str::from_utf8(&document).unwrap();
        let made = made(document, &dir, WAYS[2], &|| false).well();
        let [cols, rows] = made.image("a.tif").size;
        (counted(&made), cols * rows)
    };
    for chunk in [11.0, 17.0, 25.0] {
        let (unsure, cells) = count(chunk);
        assert_eq!(unsure, cells, "{chunk}");
    }

    // Behind a turn those that a rectangle of 20 by 10 m touches, and not the 420 of the
    // box around it.
    let (s, c) = std::f64::consts::FRAC_PI_6.sin_cos();
    let matrix = [
        c, -s, 0.0, 0.0, s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let dir = Dir::new();
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [from.text("a.las")]},
        {"algoname": "reader", "xmin": [15], "ymin": [15], "xmax": [35], "ymax": [25]},
        {"algoname": "load_matrix", "matrix": matrix, "uid": "m"},
        {"algoname": "transform_with", "connect": "m"},
        {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t",
            "filter": ["Classification == 9"]},
        {"algoname": "rasterize", "connect": "t", "res": 1, "output": dir.text("a.tif")},
    ]});
    let made = made(&document.to_string(), &dir, WAYS[0], &|| false).well();
    assert!((230..300).contains(&counted(&made)), "{:?}", made.warnings);
}

/// The cells of rasters by their south-west corners, of several at one place that of the
/// first that has a value.
fn first_of<'a>(images: impl IntoIterator<Item = &'a Image>) -> BTreeMap<[i64; 2], f32> {
    let mut cells = BTreeMap::new();
    for image in images {
        let [west, north, res] = image.origin;
        assert_eq!(res, 1.0);
        for (at, &value) in (0..).zip(&image.bands[0].1) {
            let [row, col] = [at / image.size[0] as i64, at % image.size[0] as i64];
            if value != NODATA {
                let place = [west as i64 + col, north as i64 - row - 1];
                cells.entry(place).or_insert(value);
            }
        }
    }
    cells
}

/// Two halves of a square, cut along its diagonal and with a strip in both: a triangle
/// of each lies in the box of the other, where it has no points. With `independent_files`
/// each file has cells without a value there, sure as they are, and the value of the other
/// wins (DM-32). In a file for each chunk nothing comes from the other.
#[test]
fn a_file_without_a_value_leaves_the_cell_to_another() {
    let half = |is_in: fn(i32) -> bool, height: fn(i32) -> i32| {
        let all = (0..=10).flat_map(|x| (0..=10).map(move |y| [x, y]));
        let of_half = all.filter(|[x, y]| is_in(x + y));
        let points = of_half.map(|[x, y]| [100 * x, 100 * y, height(x)]);
        las(&points.collect::<Vec<_>>())
    };
    let from = Dir::new();
    let halves = [
        half(|at| at < 12, |x| 100 * x),
        half(|at| at > 8, |x| 5000 + 30 * x),
    ];
    let catalog = json!({"independent_files": true});
    // The corners that a half does not have are of triangles with longer edges.
    let of = |files: &[String], output: &str| {
        let made = in_ways(&FAR, &|dir| {
            let stages = json!([
                {"algoname": "triangulate", "max_edge": 2, "use_attribute": "Z", "uid": "t"},
                {"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r",
                    "output": dir.text(&format!("r{output}"))},
                {"algoname": "focal", "connect": "r", "size": 1, "fun": "max",
                    "output": dir.text(&format!("f{output}"))},
            ]);
            String::from_utf8(text(files, &catalog, &stages)).unwrap()
        });
        assert_eq!(made.warnings, Vec::<String>::new());
        made
    };
    for order in [[0, 1], [1, 0]] {
        let files = order.map(|half| {
            let name = format!("{}{half}.las", ["a", "b"][usize::from(half != order[0])]);
            std::fs::write(from.0.join(&name), &halves[half]).unwrap();
            from.text(&name)
        });
        let both = of(&files, ".tif");
        let parts = of(&files, "_*.tif");
        for stage in ["r", "f"] {
            let alone = files.each_ref().map(|file| {
                let made = of(std::slice::from_ref(file), ".tif");
                made.image(&format!("{stage}.tif"))
            });
            let [first, second] = alone.each_ref().map(|one| first_of([one]).len());
            let expected = first_of(&alone);
            assert!(first < 100 && second < 100 && first + second > 100);
            assert_eq!(expected.len(), 100);
            let found = first_of([&both.image(&format!("{stage}.tif"))]);
            assert_eq!(found, expected, "{stage} {order:?}");
            for (half, alone) in order.iter().zip(&alone) {
                let letter = ["a", "b"][usize::from(*half != order[0])];
                let part = parts.image(&format!("{stage}_{letter}{half}.tif"));
                assert!(part == *alone, "{stage} {order:?}");
            }
        }
    }
}

/// Queries that overlap read other points, and one writes and counts a cell. Where it has
/// no value and another is sure of one, the cell has that; one that is not sure of its own
/// leaves the cell empty, as the first could be sure that it is (DM-32, ST-12).
#[test]
fn a_query_without_a_value_leaves_the_cell_to_a_sure_one() {
    let from = Dir::new();
    std::fs::write(from.0.join("a.las"), las(&scattered(4000))).unwrap();
    let one = json!({"reader": {"xmin": [20], "ymin": [10], "xmax": [80], "ymax": [50]}});
    let parts = json!({"reader": {"xmin": [20, 40, 30], "ymin": [10, 10, 20],
        "xmax": [60, 80, 70], "ymax": [50, 50, 40]}});
    let files = [from.text("a.las")];
    let (unsure, differ) = chunks_against_one(&files, [&parts, &one], &[], "", 0.0, 1.0);
    println!("{unsure} not sure, {differ} differ");

    // Points on both sides of 54 m without any.
    let sides = [0, 200, 400, 600, 800, 6200, 6400, 6600, 6800, 7000];
    let points = sides.map(|x| (0..=35).map(move |y| [x, 200 * y, x]));
    let points: Vec<_> = points.into_iter().flatten().collect();
    std::fs::write(from.0.join("b.las"), las(&points)).unwrap();
    let files = [from.text("b.las")];
    // The first query reads no point, and the second those of both sides.
    let of = |second: [f64; 4], [a, b]: [usize; 2], output: &str| {
        let first = [30.2, 30.2, 39.8, 39.8];
        let at = |side: usize| {
            let of = [first[side], second[side]];
            json!([of[a], of[b]])
        };
        let reader = json!({"xmin": at(0), "ymin": at(1), "xmax": at(2), "ymax": at(3)});
        in_ways(&FAR, &|dir| {
            let stages = json!([
                {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"},
                {"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r",
                    "output": dir.text(&format!("r{output}"))},
                {"algoname": "focal", "connect": "r", "size": 1, "fun": "max",
                    "output": dir.text(&format!("f{output}"))},
            ]);
            let text = text_of(&files, &json!({"reader": reader}), &stages);
            String::from_utf8(text).unwrap()
        })
    };
    // High enough for the circles of the triangles in the middle, or not.
    for (second, is_sure) in [
        ([2.2, 2.2, 67.8, 67.8], true),
        ([10.2, 30.2, 59.8, 39.8], false),
    ] {
        let orders = [[0, 1], [1, 0]];
        let [empty, full] = orders.map(|order| of(second, order, ".tif"));
        for file in ["r.tif", "f.tif"] {
            let [empty, full] = [&empty, &full].map(|made| first_of([&made.image(file)]));
            let lacks = full.len() - empty.len();
            assert_eq!(lacks, if is_sure { 0 } else { 100 }, "{file}");
            assert!(empty.iter().all(|(place, value)| full[place] == *value));
        }
        // It counts what its own query does not know.
        assert!(counted(&empty) >= 100, "{:?}", empty.warnings);
        // In files of their own the order says nothing.
        let cells = orders.map(|order| {
            let made = of(second, order, "_*.tif");
            let cells = made.files.keys().map(|f| first_of([&made.image(f)]));
            let mut cells: Vec<_> = cells.collect();
            cells.sort_by_key(BTreeMap::len);
            cells
        });
        assert_eq!(cells[0], cells[1]);
        let full = first_of([&full.image("r.tif")]).len();
        let found: Vec<_> = cells[0].iter().map(BTreeMap::len).collect();
        assert_eq!(found, [0, 0, full, full]);
    }
}

/// Of three queries the first is stopped, the second has no value and the third is sure of
/// one: the first writes and counts nothing (D424), so that the raster has the values of the
/// third, and the warning the cells of the second (D427), as without the first. The filter
/// over it does the same.
#[test]
fn a_stopped_query_leaves_its_cells_to_a_sure_one() {
    let from = Dir::new();
    let sides = [0, 200, 400, 600, 800, 6200, 6400, 6600, 6800, 7000];
    let points = sides.map(|x| (0..=35).map(move |y| [x, 200 * y, x]));
    let points: Vec<_> = points.into_iter().flatten().collect();
    std::fs::write(from.0.join("a.las"), las(&points)).unwrap();
    let files = [from.text("a.las")];
    let (large, empty) = ([2.2, 2.2, 67.8, 67.8], [30.2, 30.2, 39.8, 39.8]);
    let of = |queries: &[[f64; 4]], stops: bool| {
        let side = |at: usize| json!(queries.iter().map(|query| query[at]).collect::<Vec<_>>());
        let reader = json!({"xmin": side(0), "ymin": side(1), "xmax": side(2), "ymax": side(3)});
        in_ways(&FAR, &|dir| {
            let mut stages = vec![
                json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
                    "uid": "t"}),
                json!({"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r",
                    "output": dir.text("r.tif")}),
                json!({"algoname": "focal", "connect": "r", "size": 1, "fun": "max",
                    "output": dir.text("f.tif")}),
            ];
            if stops {
                let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below",
                    "index": 2});
                stages.insert(0, stop);
            }
            let text = text_of(&files, &json!({"reader": reader}), &json!(stages));
            String::from_utf8(text).unwrap()
        })
    };
    let without = of(&[empty, large], false);
    // The first alone would have written every cell; or none, where it has no points.
    for first in [large, empty] {
        let made = of(&[first, empty, large], true);
        for file in ["r.tif", "f.tif"] {
            assert!(made.image(file) == without.image(file), "{file}");
            assert!(first_of([&made.image(file)]).len() > 4000);
        }
        assert_eq!(counted(&made), counted(&without));
        assert!(counted(&made) >= 100);
    }
    // Stopped too, the only one with values leaves none.
    let made = of(&[large, empty], true);
    assert!(first_of([&made.image("r.tif")]).is_empty());
}

/// ST-11: the warning counts the cells of the raster of the run, which a `write_cog` writes,
/// also when the chunks write files of their own, whose borders have some cells twice.
#[test]
fn the_cells_that_are_not_sure_count_once_beside_files_of_the_chunks() {
    let tiles = ["west", "east"].map(|t| data(&format!("synthetic/edges/tiles/{t}.las")));
    let of = |filter: Option<Value>, output: &str, with_cog: bool| {
        let made = in_ways(&FAR, &|dir| {
            let mut stages = vec![
                json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
                    "uid": "t"}),
                json!({"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r",
                    "output": ""}),
            ];
            stages.extend(filter.clone());
            let last = stages.last_mut().unwrap();
            (last["uid"], last["output"]) = ("last".into(), dir.text(output).into());
            if let Some(filter) = stages.get_mut(2) {
                filter["connect"] = "r".into();
                stages[1]["uid"] = "r".into();
            }
            if with_cog {
                stages.push(json!({"algoname": "write_cog", "connect": "last",
                    "output": dir.text("cog.tif")}));
            }
            // Cells of 1 m lie across the borders of chunks of 20.5 m.
            let catalog = json!({"chunk": 20.5, "buffer": 2});
            String::from_utf8(text_of(&tiles, &catalog, &json!(stages))).unwrap()
        });
        counted(&made)
    };
    let focal = json!({"algoname": "focal", "size": 3, "fun": "mean"});
    for filter in [None, Some(focal)] {
        let of_run = of(filter.clone(), "a.tif", false);
        assert!(of_run > 0);
        assert_eq!(of(filter.clone(), "*_a.tif", true), of_run);
        // Else the case shows nothing.
        assert_ne!(of(filter, "*_a.tif", false), of_run);
    }
}

/// With `independent_files` a filter of a triangulation leaves its cells to the ranks: where
/// the first of two files over one area has no value, the other one gives it.
#[test]
fn a_filter_of_independent_files_fills_the_holes_of_one_from_the_other() {
    let from = Dir::new();
    let corners = [[0, 0, 0], [10_000, 0, 0], [0, 6000, 0], [10_000, 6000, 0]];
    let files = [("a.las", 60), ("b.las", 600)].map(|(name, count)| {
        let points = [&corners[..], &scattered(count)].concat();
        std::fs::write(from.0.join(name), las(&points)).unwrap();
        from.text(name)
    });
    let of = |files: &[String]| {
        let made = in_ways(&FAR, &|dir| {
            let stages = json!([
                {"algoname": "triangulate", "max_edge": 12, "use_attribute": "Z", "uid": "t"},
                {"algoname": "rasterize", "connect": "t", "res": 1, "uid": "r", "output": ""},
                {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean",
                    "output": dir.text("f.tif")},
            ]);
            let catalog = json!({"independent_files": true});
            String::from_utf8(text_of(files, &catalog, &stages)).unwrap()
        });
        made.image("f.tif").bands.remove(0).1
    };
    let [first, other, both] = [&files[..1], &files[1..], &files[..]].map(of);
    let mut filled = 0;
    for ((first, other), both) in first.iter().zip(&other).zip(&both) {
        let expected = if *first == NODATA { other } else { first };
        filled += u32::from(expected != first);
        assert_eq!(both, expected);
    }
    assert!(filled > 100, "{filled}");
}
