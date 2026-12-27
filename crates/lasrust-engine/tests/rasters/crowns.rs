//! `region_growing` (ST-32): the crowns of trees that a stage of the test hands on.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lasrust_algo::cells::Cells;
use lasrust_algo::crowns::{NONE, Parameters, Seed, grow};
use lasrust_algo::walker;
use lasrust_core::{Cell, Grid, NODATA, PointCloud};
use lasrust_engine::engine::{Engine, Execute, Message, Own, StageChunk, StageRun};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{ConnectKey, Operation};
use lasrust_engine::plan::{self, Chunk, Chunks};
use lasrust_engine::raster::{Layout, Merge, MergedCells, Patch, RasterWindow};
use lasrust_engine::result::{StageResult, to_json};
use lasrust_engine::runner::Error;
use lasrust_engine::trees::{Tree, TreeKey, Trees};
use serde_json::{Value, json};

use super::corpus::{self, Image};
use super::gaps::las;
use super::golden::Manifest;
use super::made::{Dir, Input, pool, run, text, tiles};
use super::runs::{FAR, Made, WAYS, Way, files_of, steps, stopped_at};
use super::tiff::Vrt;

/// Of a chunk, before anything of it is given: an error of the test.
type Fails<'t> = &'t (dyn Fn(&Chunk) -> bool + Sync);

/// The stage in the place of `rasterize`: a value for each cell by its centre.
struct Heights<'t> {
    cells: MergedCells,
    chunks: &'t Chunks,
    of: fn([f64; 2]) -> f32,
    /// A chunk that has none.
    empty: Option<usize>,
}

/// The stage in the place of `local_maximum`: in each chunk those of these tops that lie
/// in its region and buffer.
struct Tops<'t> {
    tops: &'t [[f64; 3]],
    chunks: &'t Chunks,
    fails: Fails<'t>,
    /// A chunk that finds none of them.
    blind: Option<usize>,
}

/// How far a place lies beyond the core region of a chunk.
fn beyond(chunk: &Chunk, [x, y, _]: [f64; 3]) -> f64 {
    let Some(core) = chunk.core().bounds() else {
        return f64::INFINITY;
    };
    let of = |at: f64, low: f64, high: f64| (low - at).max(at - high).max(0.0);
    of(x, core.xmin(), core.xmax()).max(of(y, core.ymin(), core.ymax()))
}

/// The chunk that owns a place: the first of the nearest, or none, `usize::MAX`, for one far
/// beside all of them, as around a query.
fn owner(chunks: &Chunks, place: [f64; 3]) -> usize {
    let of = |chunk: Chunk| (beyond(&chunk, place), chunk.place());
    let nearest = chunks.iter().map(of);
    let nearest = nearest.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (by, place) = nearest.unwrap();
    if by > RES { usize::MAX } else { place }
}

macro_rules! no_points {
    () => {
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
    };
}

impl Execute for Heights<'_> {
    no_points!();

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        assert!(self.chunks.len() > chunk.plan().place());
        let cells = self.cells.around(chunk.plan()).unwrap();
        let layout = Layout::new(*cells.grid(), [("max", Merge::Max)]).unwrap();
        let block = cells.block().clone();
        let is_empty = self.empty == Some(chunk.plan().place());
        let values = block.cells().map(|cell| match is_empty {
            true => NODATA,
            false => (self.of)(cells.grid().centre(cell)),
        });
        let patch = Patch::of_values(&layout, block.clone(), values.collect());
        chunk.give(RasterWindow::new(&cells, &block, &layout, vec![patch]))
    }
}

impl Execute for Tops<'_> {
    no_points!();

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        if (self.fails)(chunk.plan()) {
            return Err(Error::Stage("the test".into()));
        }
        // The later chunks end first, now and then.
        if chunk.plan().place().is_multiple_of(3) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let width = self.chunks.buffer().width();
        let seen = self
            .tops
            .iter()
            .filter(|&&place| beyond(chunk.plan(), place) <= width)
            .filter(|_| self.blind != Some(chunk.plan().place()));
        let trees = seen.map(|&place| Tree {
            key: TreeKey::of_point(place[0], place[1]),
            place,
            // By another attribute than Z, which says nothing to the crowns.
            height: 1000.0 - place[2],
            is_owned: owner(self.chunks, place) == chunk.plan().place(),
        });
        // What they hold is counted.
        let mut trees: Vec<_> = trees.collect();
        trees.shrink_to_fit();
        chunk.give(Trees::new(trees))
    }
}

/// The centre of a cell and its value.
type Taken = ([f64; 2], f32);

/// The stage in the place of `transform_with`: keeps the cells that it is given.
struct Takes<'t> {
    to: &'t Mutex<Vec<Taken>>,
    counted: Option<&'t AtomicU64>,
}

impl Execute for Takes<'_> {
    no_points!();

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        let raster = chunk.connected_raster(ConnectKey::Connect)?;
        if let Some(counted) = self.counted {
            counted.store(chunk.runner().counted(), Ordering::Relaxed);
        }
        let mut to = self.to.lock().unwrap();
        for row in raster.rows() {
            for col in raster.cols() {
                let cell = Cell { row, col };
                to.push((raster.centre(cell), raster.value(0, cell).unwrap_or(NODATA)));
            }
        }
        Ok(())
    }
}

/// Where the heights of a run come from.
#[derive(Clone, Copy)]
enum From {
    /// From this function in the place of the first `rasterize`.
    Function(fn([f64; 2]) -> f32),
    /// From the points.
    Points,
}

/// A run of a document whose `local_maximum` finds these tops.
struct Runs<'t> {
    from: From,
    tops: &'t [[f64; 3]],
    way: Way,
    fails: Fails<'t>,
    /// The cells that the stage in the place of `transform_with` takes.
    taken: Option<&'t Mutex<Vec<Taken>>>,
    /// Where the bytes go that the runner counts for the chunk after the crowns.
    counted: Option<&'t AtomicU64>,
    /// Whether the tops are those that the stage itself finds, and not `tops`.
    finds: bool,
    /// The chunk whose stage finds none.
    blind: Option<usize>,
    /// The chunk whose raster holds no height.
    empty: Option<usize>,
}

impl Runs<'_> {
    fn new(from: From, tops: &[[f64; 3]], way: Way) -> Runs<'_> {
        Runs {
            from,
            tops,
            way,
            fails: &|_| false,
            taken: None,
            counted: None,
            finds: false,
            blind: None,
            empty: None,
        }
    }

    fn made(&self, text: &str, dir: &Dir) -> Made {
        self.with(text, dir, |_| ())
    }

    fn with(&self, text: &str, dir: &Dir, chunks: impl FnOnce(&Chunks)) -> Made {
        let input = Input::of(text.as_bytes());
        let plan = input.plan();
        chunks(plan.chunks());
        let engine = Engine::with(&plan, |setup| {
            match (setup.stage().operation(), self.from) {
                (Operation::Rasterize { res, .. }, From::Function(of)) => {
                    let independent = input.pipeline.catalog().independent_files;
                    Some(Own::new(Heights {
                        cells: MergedCells::new(plan.chunks(), *res, *res, independent).unwrap(),
                        chunks: plan.chunks(),
                        of,
                        empty: self.empty,
                    }))
                }
                (Operation::LocalMaximum { .. }, _) if !self.finds => Some(Own::new(Tops {
                    tops: self.tops,
                    chunks: plan.chunks(),
                    fails: self.fails,
                    blind: self.blind,
                })),
                (Operation::TransformWith { .. }, _) => self.taken.map(|to| {
                    let counted = self.counted;
                    Own::new(Takes { to, counted })
                }),
                _ => None,
            }
        });
        let engine = engine.unwrap_or_else(|e| panic!("{e}"));
        let warnings = Mutex::new(engine.warnings().to_vec());
        let tell = |message: Message<'_>| {
            if let Message::Warning(text) = message {
                warnings.lock().unwrap().push(text.to_owned());
            }
        };
        let (pool, files) = (
            pool(self.way.threads),
            OutputFiles::new(false, None).unwrap(),
        );
        let ended = run(engine, &pool, &files, |settings| {
            settings.budget = self.way.budget;
            settings.keep_going = self.way.keep_going;
            settings.tell = &tell;
        });
        Made {
            ended,
            warnings: warnings.into_inner().unwrap(),
            files: files_of(dir),
        }
    }
}

fn never() -> bool {
    false
}

/// The warnings but for those of a budget that is too small.
fn warned(made: &Made) -> Vec<&str> {
    let of_budget = |w: &&String| {
        !w.contains(" of memory, and there ") && !w.contains(" of memory once the chunks are done")
    };
    let warnings = made.warnings.iter().filter(of_budget);
    warnings.map(String::as_str).collect()
}

/// The names in the result.
fn result(made: &Made, dir: &Dir) -> Vec<String> {
    let [StageResult::RegionGrowing(names)] = &made.ended.results[..] else {
        panic!("{:?}", made.ended.results);
    };
    let before = dir.0.to_str().unwrap();
    let name = |name: &String| {
        let name = name.strip_prefix(before).unwrap();
        name.trim_start_matches(['/', '\\']).to_owned()
    };
    names.iter().map(name).collect()
}

const RES: f64 = 1.0;

fn stages(output: Value) -> Value {
    json!([
        {"algoname": "rasterize", "res": RES, "method": "max", "uid": "r"},
        {"algoname": "local_maximum", "ws": 3, "min_height": 2, "connect": "r", "uid": "t"},
        {"algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": MAX_CR,
            "output": output},
    ])
}

const MAX_CR: f64 = 9.0;

fn document(catalog: &Value, output: &str) -> String {
    String::from_utf8(text(&tiles(), catalog, &stages(json!(output)))).unwrap()
}

/// The same for the queries of a reader.
fn queried(reader: &Value, output: &str) -> String {
    let mut document: Value = serde_json::from_str(&document(&json!({}), output)).unwrap();
    let stage = document["pipeline"][1].as_object_mut().unwrap();
    stage.extend(reader.as_object().unwrap().clone());
    document.to_string()
}

/// Bumps of several heights and sizes, with a hole now and then.
fn bumps([x, y]: [f64; 2]) -> f32 {
    if (x / 11.0).sin() * (y / 7.0).cos() > 0.96 {
        return NODATA;
    }
    let wave = |a: f64, b: f64, c: f64| (x * a + y * b + c).sin();
    let all = wave(0.8, 0.2, 0.0) + wave(-0.3, 0.7, 1.0) + wave(0.21, 0.13, 2.0);
    (6.0 + 3.5 * all) as f32
}

/// The grid of a run over the two tiles.
fn grid_of(text: &str) -> Grid {
    let input = Input::of(text.as_bytes());
    let plan = input.plan();
    *MergedCells::new(plan.chunks(), RES, RES, false)
        .unwrap()
        .grid()
}

/// The tops of a function on a grid: cells above 2 of which none within two is higher, in
/// rows.
fn tops_of(of: fn([f64; 2]) -> f32, grid: &Grid) -> Vec<[f64; 3]> {
    let at = |row: i64, col: i64| {
        let inside = (0..i64::from(grid.nrows())).contains(&row)
            && (0..i64::from(grid.ncols())).contains(&col);
        inside.then(|| {
            let (row, col) = (row as u32, col as u32);
            let place = grid.centre(Cell { row, col });
            (place, of(place))
        })
    };
    let mut tops = Vec::new();
    for row in 0..i64::from(grid.nrows()) {
        for col in 0..i64::from(grid.ncols()) {
            let ([x, y], height) = at(row, col).unwrap();
            let around = (-2..=2).flat_map(|r| (-2..=2).map(move |c| (row + r, col + c)));
            let mut around = around.filter_map(|(r, c)| at(r, c));
            if height > 2.0 && around.all(|(_, other)| other <= height) {
                tops.push([x, y, height.into()]);
            }
        }
    }
    tops
}

/// The top whose crown has each cell of a grid, by the kernel alone.
fn alone(of: fn([f64; 2]) -> f32, grid: &Grid, tops: &[[f64; 3]]) -> Vec<Option<usize>> {
    let (rows, cols) = (0..grid.nrows(), 0..grid.ncols());
    let centre = |row, col| grid.centre(Cell { row, col });
    let x: Vec<f64> = cols.clone().map(|col| centre(0, col)[0]).collect();
    let y: Vec<f64> = rows.clone().map(|row| centre(row, 0)[1]).collect();
    let values = rows.flat_map(|row| cols.clone().map(move |col| of(centre(row, col))));
    let values: Vec<f32> = values.collect();
    let cells = Cells::new(&values, x.len(), y.len(), NODATA).unwrap();
    let seeds = tops.iter().map(|&[x, y, height]| Seed {
        x,
        y,
        height,
        cell: grid.cell(x, y),
    });
    let parameters = Parameters {
        max_cr: MAX_CR,
        ..Parameters::default()
    };
    let grown = grow(
        &cells,
        [&x, &y],
        &seeds.collect::<Vec<_>>(),
        &parameters,
        &never,
    );
    let labels = grown.unwrap().labels.into_iter();
    labels
        .map(|label| (label != NONE).then_some(label as usize))
        .collect()
}

/// The numbers of the tops in a run: their places among the features, chunk after chunk.
fn numbers(chunks: &Chunks, tops: &[[f64; 3]]) -> Vec<f32> {
    let owners: Vec<_> = tops.iter().map(|&place| owner(chunks, place)).collect();
    let mut order: Vec<_> = (0..tops.len()).collect();
    order.sort_by_key(|&top| owners[top]);
    let mut numbers = vec![NODATA; tops.len()];
    for (number, top) in order.into_iter().enumerate() {
        numbers[top] = number as f32;
    }
    numbers
}

fn parsed(made: &Made, name: &str) -> Vrt {
    Vrt::parse(std::str::from_utf8(&made.files[name]).unwrap())
}

/// The crowns of a run in chunks are those of the whole raster, with the numbers that the
/// features have, in one file, in one for each chunk and in a VRT, for every way to run.
#[test]
fn crowns_of_chunks_are_those_of_one_with_the_numbers_of_the_features() {
    for catalog in [
        json!({}),
        json!({"chunk": 33.3}),
        json!({"chunk": 50, "buffer": 15}),
    ] {
        let grid = grid_of(&document(&catalog, "a.tif"));
        let tops = tops_of(bumps, &grid);
        assert!(tops.len() > 40, "{}", tops.len());
        let crowns = alone(bumps, &grid, &tops);
        let mut expected = None;
        let mut first: Option<Made> = None;
        for way in FAR {
            let dir = Dir::new();
            let text = document(&catalog, &dir.text("a.tif"));
            let runs = Runs::new(From::Function(bumps), &tops, way);
            let made = runs.with(&text, &dir, |chunks| {
                let numbers = numbers(chunks, &tops);
                let of = |top: &Option<usize>| top.map_or(NODATA, |top| numbers[top]);
                expected = Some(crowns.iter().map(of).collect::<Vec<_>>());
            });
            let made = made.well();
            assert_eq!(warned(&made), [""; 0]);
            assert_eq!(result(&made, &dir), ["a.tif"]);
            assert_eq!(dir.names(), ["a.tif"]);
            if let Some(first) = &first {
                assert!(first.files == made.files, "{catalog} {way:?}");
                continue;
            }
            let image = made.image("a.tif");
            assert_eq!(image.bands[0].0, "max");
            assert!(
                image.bands[0].1 == *expected.as_ref().unwrap(),
                "{catalog} {way:?}"
            );
            first = Some(made);
        }
        let expected = expected.unwrap();
        let at = |image: &Image, index: usize| {
            let [west, north, res] = image.origin;
            let (row, col) = (index as u64 / image.size[0], index as u64 % image.size[0]);
            let x = west + (col as f64 + 0.5) * res;
            let cell = grid.cell(x, north - (row as f64 + 0.5) * res).unwrap();
            cell.row as usize * grid.ncols() as usize + cell.col as usize
        };
        let mut files: Option<BTreeMap<String, Vec<u8>>> = None;
        for (name, way) in [
            ("*_a.tif", WAYS[0]),
            ("*_a.tif", WAYS[3]),
            ("a.vrt", WAYS[2]),
        ] {
            let dir = Dir::new();
            let text = document(&catalog, &dir.text(name));
            let runs = Runs::new(From::Function(bumps), &tops, way);
            let mut made = runs.made(&text, &dir).well();
            assert_eq!(warned(&made), [""; 0]);
            if name == "a.vrt" {
                assert_eq!(result(&made, &dir), ["a.vrt"]);
                let vrt = parsed(&made, "a.vrt");
                assert_eq!(vrt.bands[0].name, "max");
                let read = |name: &str| made.files[name.trim_start_matches("./")].clone();
                assert!(vrt.band(0, &read) == expected, "{catalog}");
                made.files.remove("a.vrt");
            } else {
                let names = result(&made, &dir);
                assert!(
                    made.files
                        .keys()
                        .eq(&names.iter().cloned().collect::<BTreeSet<_>>())
                );
            }
            if let Some(files) = &files {
                assert!(*files == made.files, "{catalog} {name}");
                continue;
            }
            for file in made.files.keys() {
                let image = made.image(file);
                for (index, value) in image.bands[0].1.iter().enumerate() {
                    assert_eq!(
                        *value,
                        expected[at(&image, index)],
                        "{catalog} {file} {index}"
                    );
                }
            }
            files = Some(made.files);
        }
    }
}

/// The files of chunks whose cells take several tiles, in both directions.
#[test]
fn files_of_several_tiles_have_the_cells_of_the_merged_one() {
    let tops = tops_of(bumps, &grid_of(&document(&json!({}), "a.tif")));
    let run = |output: &str| {
        let dir = Dir::new();
        let mut document: Value =
            serde_json::from_str(&document(&json!({}), &dir.text(output))).unwrap();
        document["pipeline"][2]["res"] = json!(0.15);
        let runs = Runs::new(From::Function(bumps), &tops, WAYS[3]);
        runs.made(&document.to_string(), &dir).well()
    };
    let merged = run("a.tif").image("a.tif");
    let made = run("*_a.tif");
    assert_eq!(made.files.len(), 2);
    for name in made.files.keys() {
        let image = made.image(name);
        assert!(image.size.iter().all(|&n| n > 512), "{:?}", image.size);
        let by = [
            image.origin[0] - merged.origin[0],
            merged.origin[1] - image.origin[1],
        ];
        let [col, row] = by.map(|by| (by / 0.15).round() as usize);
        let [ncols, all] = [image.size[0], merged.size[0]].map(|n| n as usize);
        for (at, cells) in image.bands[0].1.chunks(ncols).enumerate() {
            let first = (row + at) * all + col;
            assert!(
                merged.bands[0].1[first..first + ncols] == *cells,
                "{name} {at}"
            );
        }
    }
}

/// Where two chunks write a cell and do not agree, the one that has it says that it is in no
/// crown too.
#[test]
fn the_chunk_of_a_cell_decides_that_it_has_no_crown() {
    let catalog = json!({"chunk": 33.3});
    let dir = Dir::new();
    let text = document(&catalog, &dir.text("a.tif"));
    let tops = tops_of(bumps, &grid_of(&text));
    let mut runs = Runs::new(From::Function(bumps), &tops, WAYS[3]);
    let input = Input::of(text.as_bytes());
    let plan = input.plan();
    let area = |chunk: &Chunk| {
        let core = chunk.core().bounds().unwrap();
        (core.xmax() - core.xmin()) * (core.ymax() - core.ymin())
    };
    let whole = plan.chunks().iter().filter(|chunk| area(chunk) > 1000.0);
    let whole: Vec<Chunk> = whole.collect();
    let blind = &whole[whole.len() / 2];
    runs.blind = Some(blind.place());
    let touches = |chunk: &Chunk, x: f64, y: f64| {
        let core = chunk.core().bounds().unwrap();
        x + 0.5 > core.xmin()
            && x - 0.5 < core.xmax()
            && y + 0.5 > core.ymin()
            && y - 0.5 < core.ymax()
    };
    let made = runs.made(&text, &dir);
    let image = made.well().image("a.tif");
    let [west, north, res] = image.origin;
    let (mut inside, mut shared, mut crowns) = (0, 0, 0);
    for (at, &value) in (0..).zip(&image.bands[0].1) {
        let x = west + ((at % image.size[0]) as f64 + 0.5) * res;
        let y = north - ((at / image.size[0]) as f64 + 0.5) * res;
        // The first that touches a cell has it.
        let first = plan.chunks().iter().find(|chunk| touches(chunk, x, y));
        if first.is_some_and(|chunk| chunk.place() == blind.place()) {
            assert_eq!(value, NODATA, "{x} {y}");
            inside += 1;
            let mut others = plan.chunks().iter().skip(blind.place() + 1);
            shared += u32::from(others.any(|chunk| touches(&chunk, x, y)));
        }
        crowns += u32::from(value != NODATA);
    }
    assert!(inside > 900 && shared > 20, "{inside} {shared}");
    assert!(crowns > 9000, "{crowns}");
}

/// Of two equal trees in a cell the first has the crown in every chunk that sees them,
/// though each chunk owns one of the two.
#[test]
fn equal_trees_at_the_edge_of_two_chunks_have_the_crown_of_the_first() {
    let catalog = json!({"chunk": 20.5, "buffer": 18});
    let dir = Dir::new();
    let text = document(&catalog, &dir.text("a.tif"));
    let grid = grid_of(&text);
    let mut tops = tops_of(bumps, &grid);
    let input = Input::of(text.as_bytes());
    let plan = input.plan();
    let chunks = plan.chunks();
    // Before those that are there and after them, 0.45 to each side of the centres.
    let beside = |by: f64| tops.iter().map(move |&[x, y, z]| [x + by, y + by, z]);
    let (before, after): (Vec<_>, Vec<_>) = (beside(0.45).collect(), beside(-0.45).collect());
    tops = [before, tops, after].concat();
    let third = tops.len() / 3;
    let shared = (0..third)
        .filter(|&top| owner(chunks, tops[top]) != owner(chunks, tops[top + 2 * third]))
        .count();
    assert!(shared > 2, "{shared}");
    let numbers = numbers(chunks, &tops);
    let crowns = alone(bumps, &grid, &tops).into_iter();
    let expected: Vec<f32> = crowns
        .map(|top| top.map_or(NODATA, |top| numbers[top]))
        .collect();
    let first: BTreeSet<_> = numbers[..third].iter().map(|&n| n as u32).collect();
    let shown = expected.iter().filter(|&&n| n != NODATA);
    assert!(shown.clone().all(|&n| first.contains(&(n as u32))));
    let made = Runs::new(From::Function(bumps), &tops, WAYS[3]).made(&text, &dir);
    let made = made.well();
    assert!(made.image("a.tif").bands[0].1 == expected);
    let told = format!("{} trees have no crown", 2 * third);
    assert!(warned(&made)[0].contains(&told), "{:?}", warned(&made));
}

/// What a later stage takes from a run of one chunk: the cells and the file have the same
/// numbers, whether the stage writes the file or not.
#[test]
fn a_later_stage_takes_the_numbers_of_the_file() {
    let grid = grid_of(&document(&json!({}), "a.tif"));
    let mut tops = tops_of(bumps, &grid);
    // Beside each a lower one in its cell, which has no crown.
    let lower: Vec<_> = tops
        .iter()
        .map(|&[x, y, z]| [x + 0.1, y, z - 0.5])
        .collect();
    tops.extend(lower);
    let run = |output: &str, dir: &Dir| {
        let output = if output.is_empty() {
            String::new()
        } else {
            dir.text(output)
        };
        let mut stages = stages(json!(output));
        stages[2]["uid"] = json!("c");
        stages.as_array_mut().unwrap().extend([
            json!({"algoname": "add_attribute", "name": "tree", "data_type": "int",
                "description": "its number"}),
            json!({"algoname": "transform_with", "connect": "c", "operator": "=",
                "store_in_attribute": "tree", "bilinear": false}),
        ]);
        // The disc leaves trees beside it, whose crowns reach into it.
        let center = grid.centre(Cell {
            row: grid.nrows() / 2,
            col: grid.ncols() / 2,
        });
        let mut document: Value =
            serde_json::from_slice(&text(&tiles(), &json!({}), &stages)).unwrap();
        let reader = document["pipeline"][1].as_object_mut().unwrap();
        reader.extend(
            json!({"xcenter": [center[0]], "ycenter": [center[1]], "radius": [12.3]})
                .as_object()
                .unwrap()
                .clone(),
        );
        let taken = Mutex::new(Vec::new());
        let mut runs = Runs::new(From::Function(bumps), &tops, WAYS[1]);
        runs.taken = Some(&taken);
        let made = runs.made(&document.to_string(), dir).well();
        (made, taken.into_inner().unwrap())
    };
    let dir = Dir::new();
    let (made, taken) = run("a.tif", &dir);
    let image = made.image("a.tif");
    let [west, north, res] = image.origin;
    let mut compared = 0;
    for &([x, y], value) in &taken {
        let (col, row) = ((x - west) / res, (north - y) / res);
        if col < 0.0 || row < 0.0 || col as u64 >= image.size[0] || row as u64 >= image.size[1] {
            continue;
        }
        let shown = image.bands[0].1[(row as u64 * image.size[0] + col as u64) as usize];
        // The cells of the file end at the circle.
        if shown != NODATA {
            assert_eq!(value, shown, "{x} {y}");
            compared += 1;
        }
    }
    let shown = image.bands[0].1.iter().filter(|&&v| v != NODATA).count();
    assert!(compared == shown && shown > 200, "{compared} of {shown}");
    let owned = |[x, y]: [f64; 2]| {
        let centre = [
            west + image.size[0] as f64 / 2.0 * res,
            north - image.size[1] as f64 / 2.0 * res,
        ];
        (x - centre[0]).hypot(y - centre[1])
    };
    assert!(taken.iter().any(|&(at, v)| v != NODATA && owned(at) > 13.0));
    // One number for each tree, and none without a tree.
    let numbers: BTreeSet<u32> = taken
        .iter()
        .filter(|t| t.1 != NODATA)
        .map(|t| t.1 as u32)
        .collect();
    assert!((*numbers.last().unwrap() as usize) < tops.len());
    // Those of trees beside the chunk follow the features, without a gap.
    let shown = image.bands[0].1.iter().filter(|&&v| v != NODATA);
    let shown: BTreeSet<usize> = shown.map(|&v| v as usize).collect();
    let bounds = |[x, y, _]: &[f64; 3]| {
        let centre = grid.centre(Cell {
            row: grid.nrows() / 2,
            col: grid.ncols() / 2,
        });
        (x - centre[0]).abs().max((y - centre[1]).abs()) <= 12.3 + RES
    };
    let features = tops.iter().filter(|top| bounds(top)).count();
    let last: Vec<usize> = shown.range(features..).copied().collect();
    let expected: Vec<usize> = (features..features + last.len()).collect();
    assert!(!last.is_empty() && last == expected, "{features}: {last:?}");
    // And then those of trees that only cells beside it have. The trees that the chunk
    // knows and that no cell shows have none.
    let in_file = last.len();
    let last: Vec<u32> = numbers.range(features as u32..).copied().collect();
    let expected: Vec<u32> = (features as u32..).take(last.len()).collect();
    assert!(
        last.len() > in_file && last == expected,
        "{features}: {last:?}"
    );
    let (made, alone) = run("", &Dir::new());
    assert!(made.ended.results.is_empty());
    assert_eq!(alone, taken);
}

/// The memory of the crowns is counted: what goes by the cells before the chunk begins, and
/// what goes by the trees when they are known (EN-23).
#[test]
fn the_memory_of_crowns_is_told() {
    let grid = grid_of(&document(&json!({}), "a.tif"));
    let cells = (grid.nrows() * grid.ncols()) as usize;
    let bytes = |seeds: usize| lasrust_algo::crowns::bytes(cells, seeds) as f64;
    let mut tops = tops_of(bumps, &grid);
    let run = |document: &Value, tops: &[[f64; 3]], budget: u64, dir: &Dir| {
        let (taken, counted) = (Mutex::new(Vec::new()), AtomicU64::new(0));
        let mut runs = Runs::new(From::Function(bumps), tops, Way { budget, ..WAYS[0] });
        (runs.taken, runs.counted) = (Some(&taken), Some(&counted));
        let made = runs.made(&document.to_string(), dir).well();
        (made, counted.into_inner() as f64)
    };
    // By the warning of a budget that holds nothing.
    let estimated = |crowns: bool| {
        let dir = Dir::new();
        let text = document(&json!({}), &dir.text("a.tif"));
        let mut document: Value = serde_json::from_str(&text).unwrap();
        if !crowns {
            let all = document["pipeline"].as_array_mut().unwrap();
            all.pop();
            let raster = all.iter_mut().find(|s| s["algoname"] == "rasterize");
            raster.unwrap()["output"] = json!(dir.text("b.tif"));
        }
        let (made, _) = run(&document, &tops, 1, &dir);
        let mut of = made.warnings.iter();
        let of = of.find_map(|w| Some(w.split_once(" of memory, and there ")?.0));
        let of = of.unwrap_or_else(|| panic!("{:?}", made.warnings));
        let words: Vec<_> = of.split(' ').collect();
        let [.., number, unit] = words[..] else {
            panic!("{of}")
        };
        let unit = match unit {
            "KiB" => 1024.0,
            "MiB" => 1024.0 * 1024.0,
            _ => panic!("{of}"),
        };
        number.parse::<f64>().unwrap() * unit
    };
    let [without, with] = [false, true].map(estimated);
    let more = with - without;
    // Beside what the file of the other takes, which the cells of the crowns are more than.
    assert!(more > 0.5 * bytes(0), "{more} for {}", bytes(0));

    let mut stages = stages(json!(""));
    stages[2]["uid"] = json!("c");
    stages.as_array_mut().unwrap().extend([
        json!({"algoname": "add_attribute", "name": "tree", "data_type": "int",
            "description": "its number"}),
        json!({"algoname": "transform_with", "connect": "c", "operator": "=",
            "store_in_attribute": "tree", "bilinear": false}),
    ]);
    let mut document: Value = serde_json::from_slice(&text(&tiles(), &json!({}), &stages)).unwrap();
    // In one chunk.
    let corner = |row, col| grid.centre(Cell { row, col });
    let ([xmin, ymax], [xmax, ymin]) = (corner(0, 0), corner(grid.nrows() - 1, grid.ncols() - 1));
    let reader = document["pipeline"][1].as_object_mut().unwrap();
    for (key, value) in [
        ("xmin", xmin),
        ("ymin", ymin),
        ("xmax", xmax),
        ("ymax", ymax),
    ] {
        reader.insert(key.into(), json!([value]));
    }
    let mut counted = |more: usize| {
        let place = tops[0];
        tops.resize(tops.len() + more, place);
        let (_, counted) = run(&document, &tops, 1 << 30, &Dir::new());
        (counted, tops.len())
    };
    let [few, many] = [100_000; 2].map(&mut counted);
    // Beside the trees themselves.
    let trees = 1e5 * size_of::<Tree>() as f64;
    let (more, of_kernel) = (many.0 - few.0 - trees, bytes(many.1) - bytes(few.1));
    assert!(more > 0.9 * of_kernel, "{more} for {of_kernel}");
}

/// The numbers are known when all chunks have ended (D387).
#[test]
fn a_run_of_several_chunks_says_how_to_take_crowns() {
    let mut stages = stages(json!(""));
    stages[2]["uid"] = json!("c");
    stages.as_array_mut().unwrap().push(json!({
        "algoname": "transform_with", "connect": "c", "operator": "=",
        "store_in_attribute": "tree", "bilinear": false}));
    let input = Input::of(&text(&tiles(), &json!({"chunk": 20}), &stages));
    let refused = input.try_plan().err().unwrap().to_string();
    assert!(refused.contains("stage 6, 'transform_with': it takes the numbers of trees from stage 5, 'region_growing'"), "{refused}");
    assert!(
        refused.contains("take them in a second run by `load_raster`"),
        "{refused}"
    );
    // The automatic split leaves the one chunk whole.
    assert!(
        Input::of(&text(&tiles(), &json!({}), &stages))
            .try_plan()
            .is_err_and(|e| e.to_string().contains("this run has 2"))
    );
}

/// Trees of a chunk that failed keep the crowns that others show, with numbers after
/// those of all features, in the order of their keys; and what a failed chunk did before
/// changes nothing.
#[test]
fn trees_of_a_chunk_that_failed_come_last() {
    let catalog = json!({"chunk": 20});
    let tops = tops_of(bumps, &grid_of(&document(&catalog, "a.tif")));
    for lost in [0, 3] {
        for output in ["a.tif", "*_a.tif"] {
            let mut first: Option<Made> = None;
            for threads in [1, 8] {
                let dir = Dir::new();
                let way = Way { threads, ..WAYS[2] };
                let mut runs = Runs::new(From::Function(bumps), &tops, way);
                let fails = |chunk: &Chunk| chunk.place() == lost;
                runs.fails = &fails;
                let mut owners = Vec::new();
                let made = runs.with(&document(&catalog, &dir.text(output)), &dir, |chunks| {
                    owners = tops.iter().map(|&place| owner(chunks, place)).collect();
                });
                assert_eq!(made.ended.failed.len(), 1);
                if let Some(first) = &first {
                    assert!(first.files == made.files, "{lost} {output}");
                    continue;
                }
                let features = owners.iter().filter(|&&chunk| chunk != lost).count();
                let shown = made.files.keys().flat_map(|name| {
                    let image = made.image(name);
                    let cells = image.bands.into_iter().flat_map(|(_, cells)| cells);
                    cells.filter(|&n| n != NODATA).map(|n| n as usize)
                });
                let shown: BTreeSet<usize> = shown.collect();
                let last: Vec<_> = shown.range(features..).copied().collect();
                assert!(!last.is_empty(), "no crown over the edge");
                // Some may be in cells of a neighbour that another has in the end.
                assert!(*last.last().unwrap() < tops.len(), "{last:?}");
                assert!(shown.range(..features).count() > features / 2);
                first = Some(made);
            }
        }
    }
}

/// Of two seeds in a cell the higher has the crown, and those without one are told, each
/// once, by the chunk that owns it.
#[test]
fn trees_without_a_crown_are_counted() {
    let catalog = json!({"chunk": 20});
    let grid = grid_of(&document(&catalog, "a.tif"));
    let mut tops = tops_of(bumps, &grid);
    let run = |tops: &[[f64; 3]]| {
        let dir = Dir::new();
        let text = document(&catalog, &dir.text("a.tif"));
        let runs = Runs::new(From::Function(bumps), tops, WAYS[2]);
        let made = runs.made(&text, &dir).well();
        warned(&made)
            .iter()
            .map(|&w| w.to_owned())
            .collect::<Vec<_>>()
    };
    let [x, y, z] = tops[7];
    tops.push([x + 0.1, y, z - 1.0]);
    let because = "because a higher one has";
    let told = run(&tops);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("'region_growing': "), "{told:?}");
    assert!(told[0].contains(&format!("1 tree has no crown, {because} its cell")));
    let cells = (0..grid.nrows()).flat_map(|row| (0..grid.ncols()).map(move |col| (row, col)));
    let mut places = cells.map(|(row, col)| grid.centre(Cell { row, col }));
    let [x, y] = places.find(|&place| bumps(place) == NODATA).unwrap();
    tops.push([x, y, 9.0]);
    let told = run(&tops);
    assert!(told[0].contains(&format!("2 trees have no crown, {because} their cell")));
}

/// A tree without a crown that several queries own is counted once (D408), and one of each
/// file that is run alone.
#[test]
fn trees_without_a_crown_of_several_queries_are_counted_once() {
    // Two trees in one cell, among points that are too low for one.
    let mut points: Vec<_> = (0..400)
        .map(|i| [100 * (i % 20) + 50, 100 * (i / 20) + 50, 100])
        .collect();
    points.extend([[1010, 1010, 900], [1080, 1080, 800]]);
    let boxes = |xmax: f64| {
        json!({"xmin": [2.2, 5.2], "ymin": [2.2, 5.2], "xmax": [xmax, 18.2],
            "ymax": [14.2, 18.2]})
    };
    for (files, catalog, reader, count) in [
        (1, json!({}), json!({}), 1),
        (1, json!({}), boxes(14.2), 1),
        // The first query ends before them.
        (1, json!({}), boxes(8.2), 1),
        (2, json!({"independent_files": true}), json!({}), 2),
    ] {
        let dir = Dir::new();
        let names = (0..files).map(|i| dir.text(&format!("{i}.las")));
        let names: Vec<_> = names.collect();
        for name in &names {
            std::fs::write(name, las(&points, 0.01)).unwrap();
        }
        let mut stages = stages(json!(dir.text("a.tif")));
        let tops = stages[1].as_object_mut().unwrap();
        tops.remove("connect");
        tops.insert("ws".into(), json!(0.5));
        let mut document: Value = serde_json::from_slice(&text(&names, &catalog, &stages)).unwrap();
        let of_reader = document["pipeline"][1].as_object_mut().unwrap();
        of_reader.extend(reader.as_object().unwrap().clone());
        let mut runs = Runs::new(From::Points, &[], WAYS[1]);
        runs.finds = true;
        let made = runs.made(&document.to_string(), &dir).well();
        let expected = match count {
            1 => "1 tree has no crown".to_owned(),
            _ => format!("{count} trees have no crown"),
        };
        let told = warned(&made);
        assert!(
            told.iter().any(|told| told.contains(&expected)),
            "{catalog} {reader}: {told:?}"
        );
    }
}

/// As lasR, for seeds of the points or of another raster.
#[test]
fn seeds_of_something_else_are_told() {
    let tops = [[0.0; 3]; 0];
    for (seeds, of) in [
        (json!({"connect": "r"}), None),
        (json!({}), Some("found in the points")),
        (json!({"connect": "q"}), Some("found in another raster")),
    ] {
        let dir = Dir::new();
        let mut stages = stages(json!(dir.text("a.tif")));
        let stage = stages[1].as_object_mut().unwrap();
        stage.remove("connect");
        stage.extend(seeds.as_object().unwrap().clone());
        let other = json!({"algoname": "rasterize", "res": 2, "method": "max", "uid": "q"});
        stages.as_array_mut().unwrap().insert(0, other);
        let text = String::from_utf8(text(&tiles(), &json!({}), &stages)).unwrap();
        let made = Runs::new(From::Function(bumps), &tops, WAYS[1])
            .made(&text, &dir)
            .well();
        let told = warned(&made);
        assert_eq!(told.len(), usize::from(of.is_some()), "{told:?}");
        assert!(
            told.iter().all(|told| told.contains(of.unwrap())),
            "{told:?}"
        );
        // No tree, no crown, and a file all the same.
        assert!(made.image("a.tif").bands[0].1.iter().all(|&v| v == NODATA));
    }
}

/// The chunks of queries, whose raster has the buffer around it, and files that are run
/// alone: each cell shows the crown that the kernel gives it.
#[test]
fn queries_have_the_crowns_of_the_raster_around_them() {
    let all = document(&json!({}), "a.tif");
    let tops = tops_of(bumps, &grid_of(&all));
    let whole = Runs::new(From::Function(bumps), &tops, WAYS[0]);
    let dir = Dir::new();
    let whole = whole.made(&document(&json!({}), &dir.text("a.tif")), &dir);
    let whole = whole.well().image("a.tif");
    let [west, north, res] = whole.origin;
    let of_whole = |x: f64, y: f64| {
        let (row, col) = (((north - y) / res) as u64, ((x - west) / res) as u64);
        let inside = x > west && y < north && col < whole.size[0] && row < whole.size[1];
        inside.then(|| whole.bands[0].1[(row * whole.size[0] + col) as usize])
    };
    let [x, y] = [
        west + whole.size[0] as f64 * res / 2.0,
        north - whole.size[1] as f64 * res / 2.0,
    ];
    for output in ["a.tif", "*_a.tif"] {
        for reader in [
            json!({"xcenter": [x], "ycenter": [y], "radius": [12.3]}),
            json!({"xmin": [x - 8.2], "ymin": [y - 9.7], "xmax": [x + 11.1], "ymax": [y + 6.0]}),
        ] {
            let mut first: Option<Made> = None;
            for way in FAR {
                let dir = Dir::new();
                let runs = Runs::new(From::Function(bumps), &tops, way);
                let made = runs.made(&queried(&reader, &dir.text(output)), &dir).well();
                if let Some(first) = &first {
                    assert!(first.files == made.files);
                    continue;
                }
                let image = made.image(made.files.keys().next().unwrap());
                let [west, north, res] = image.origin;
                // The numbers are others, for the features are.
                let (mut to, mut back) = (BTreeMap::new(), BTreeMap::new());
                let mut masked = 0;
                for (index, &value) in image.bands[0].1.iter().enumerate() {
                    let row = index as u64 / image.size[0];
                    let col = index as u64 % image.size[0];
                    let x = west + (col as f64 + 0.5) * res;
                    let y = north - (row as f64 + 0.5) * res;
                    let expected = of_whole(x, y).unwrap();
                    if value == NODATA {
                        // Beside the circle too.
                        masked += u32::from(expected != NODATA);
                        continue;
                    }
                    let (value, expected) = (value as u32, expected as i32);
                    assert_eq!(*to.entry(value).or_insert(expected), expected);
                    assert_eq!(*back.entry(expected).or_insert(value), value);
                }
                assert!(to.len() > 4, "{}", to.len());
                assert_eq!(masked > 0, reader.get("radius").is_some(), "{masked}");
                first = Some(made);
            }
        }
    }
}

/// Two circles that overlap, with the tops that the stage finds, among the points or in the
/// raster: each has in the raster of crowns the number that it has in its file, also those
/// that both circles own (D408).
#[test]
fn crowns_of_queries_have_the_numbers_of_the_file_of_tops() {
    let reader = json!({"xcenter": [1050, 1070], "ycenter": [2050, 2050], "radius": [30, 30]});
    for of_points in [true, false] {
        let mut before = None;
        for (output, way) in ["tops.geojson", "*_tops.geojson"]
            .into_iter()
            .flat_map(|output| FAR.map(|way| (output, way)))
        {
            let dir = Dir::new();
            let mut document: Value =
                serde_json::from_str(&queried(&reader, &dir.text("a.tif"))).unwrap();
            let stage = document["pipeline"][3].as_object_mut().unwrap();
            stage.insert("output".into(), json!(dir.text(output)));
            if of_points {
                stage.remove("connect");
            }
            let mut runs = Runs::new(From::Points, &[], way);
            runs.finds = true;
            let made = runs.made(&document.to_string(), &dir).well();
            let image = made.image("a.tif");
            let ([west, north, res], cells) = (image.origin, &image.bands[0].1);
            // How often each number is there.
            let mut tops = BTreeMap::<i64, usize>::new();
            for (name, text) in &made.files {
                if !name.ends_with(".geojson") {
                    continue;
                }
                let file: Value = serde_json::from_slice(text).unwrap();
                for top in file["features"].as_array().unwrap() {
                    let id = top["id"].as_i64().unwrap();
                    let place = &top["geometry"]["coordinates"];
                    let [x, y] = [0, 1].map(|axis| place[axis].as_f64().unwrap());
                    let (row, col) = (((north - y) / res) as u64, ((x - west) / res) as u64);
                    let cell = cells[(row * image.size[0] + col) as usize];
                    assert!(cell == id as f32, "{output}: {id} at {x} {y} is {cell}");
                    *tops.entry(id).or_default() += 1;
                }
            }
            assert!(tops.len() > 40, "{}", tops.len());
            assert!(tops.keys().copied().eq(0..tops.len() as i64), "{tops:?}");
            // Trees around the circles, which no chunk owns, have numbers after these.
            let few = cells.iter().filter(|&&cell| cell >= tops.len() as f32);
            assert!(few.count() < cells.len() / 50);
            let twice = tops.values().filter(|&&count| count == 2).count();
            let expects = output.contains('*');
            assert!(
                (twice > 10) == expects && (expects || twice == 0),
                "{twice}"
            );
            let cells = cells.clone();
            let is_same = |before: Vec<f32>| before == cells;
            assert!(before.replace(cells.clone()).is_none_or(is_same));
        }
    }
}

/// Two files that are run alone and overlap: a tree of both has a number of each.
#[test]
fn files_that_are_run_alone_have_numbers_of_their_own() {
    let mut files = tiles();
    files.push(files[0].clone());
    let dir = Dir::new();
    let stages = stages(json!(dir.text("*_a.tif")));
    let catalog = json!({"independent_files": true});
    let text = String::from_utf8(text(&files[..2], &catalog, &stages)).unwrap();
    let tops = tops_of(bumps, &grid_of(&document(&json!({}), "a.tif")));
    let made = Runs::new(From::Function(bumps), &tops, WAYS[2])
        .made(&text, &dir)
        .well();
    assert_eq!(made.files.len(), 2);
    let shown = made.files.keys().map(|name| {
        let cells = made.image(name).bands.remove(0).1.into_iter();
        let shown = cells.filter(|&n| n != NODATA).map(|n| n as usize);
        shown.collect::<BTreeSet<_>>()
    });
    let shown: Vec<_> = shown.collect();
    assert!(shown.iter().all(|shown| shown.len() > 20));
    assert!(
        shown
            .iter()
            .flatten()
            .all(|&number| number < 2 * tops.len())
    );
}

/// The cells that only the window of the raster reaches or a filter of its cells (D142,
/// D356), here north of the lower of two files, have crowns as they have heights.
#[test]
fn crowns_have_the_cells_beyond_the_files() {
    let points: Vec<_> = (0..=40)
        .flat_map(|x| (0..=20).map(move |y| [50 * x, 50 * y]))
        .filter(|[x, y]| *x < 1000 || *y < 900)
        .map(|[x, y]| {
            let away = f64::from(x - 1500).hypot(f64::from(y - 800));
            [x, y, (2000.0 - away) as i32]
        })
        .collect();
    let west = points.partition_point(|point| point[0] < 1000);
    for (window, filter) in [
        (4, None),
        (1, Some(json!({"algoname": "focal", "size": 5}))),
        (3, Some(json!({"algoname": "focal", "size": 5}))),
    ] {
        // Whether the raster has a file of its own or not.
        let cells = |parts: &[&[[i32; 3]]], way, has_file: bool| {
            let dir = Dir::new();
            let names: Vec<_> = (parts.iter().enumerate())
                .map(|(i, points)| {
                    let name = dir.text(&format!("{i}.las"));
                    std::fs::write(&name, las(points, 0.01)).unwrap();
                    name
                })
                .collect();
            let mut stages = stages(json!(dir.text("a.tif")));
            stages[0]["window"] = json!(window);
            stages[1]["ws"] = json!(5);
            stages[1].as_object_mut().unwrap().remove("connect");
            let all = stages.as_array_mut().unwrap();
            if let Some(filter) = &filter {
                let mut filter = filter.clone();
                filter["connect"] = json!("r");
                filter["uid"] = json!("f");
                filter["output"] = json!(dir.text("heights.tif"));
                all[2]["connect1"] = json!("f");
                all.insert(1, filter);
            } else {
                all[0]["output"] = json!(dir.text("heights.tif"));
            }
            if !has_file {
                let made = &mut all[usize::from(filter.is_some())];
                made.as_object_mut().unwrap().remove("output");
            }
            let document = String::from_utf8(text(&names, &json!({}), &stages)).unwrap();
            let mut runs = Runs::new(From::Points, &[], way);
            runs.finds = true;
            let made = runs.made(&document, &dir).well();
            let of = |name: &str| {
                let image = made.image(name);
                (image.origin, image.size, image.bands[0].1.clone())
            };
            (has_file.then(|| of("heights.tif")), of("a.tif"))
        };
        let (heights, one) = cells(&[&points], FAR[0], true);
        let crowns = one.2.iter().filter(|&&value| value != NODATA).count();
        assert!(crowns > 40, "{crowns}");
        for way in FAR {
            let parts = [&points[..west], &points[west..]];
            assert!(cells(&parts, way, false).1 == one, "{window} {filter:?}");
            let (by_file, crowns) = cells(&parts, way, true);
            assert!(by_file == heights, "{window} {filter:?}");
            assert!(crowns == one, "{window} {filter:?}");
        }
    }
}

/// Of two queries that overlap one has no height there: the crowns of the other hold,
/// whichever comes first (DM-32).
#[test]
fn a_query_without_heights_takes_no_crown_away() {
    let grid = grid_of(&document(&json!({}), "a.tif"));
    let tops = tops_of(bumps, &grid);
    let [x, y] = grid.centre(Cell {
        row: grid.nrows() / 2,
        col: grid.ncols() / 2,
    });
    let boxes = [[x - 20.2, y - 9.7], [x - 4.3, y - 7.2]];
    let image = |order: &[usize], empty: Option<usize>| {
        let of = |axis: usize, more: f64| -> Vec<f64> {
            order.iter().map(|&i| boxes[i][axis] + more).collect()
        };
        let reader = json!({"xmin": of(0, 0.0), "ymin": of(1, 0.0), "xmax": of(0, 24.6),
            "ymax": of(1, 17.1)});
        let dir = Dir::new();
        let mut runs = Runs::new(From::Function(bumps), &tops, WAYS[2]);
        runs.empty = empty.and_then(|empty| order.iter().position(|&i| i == empty));
        let mut owned = Vec::new();
        let made = runs.with(&queried(&reader, &dir.text("a.tif")), &dir, |chunks| {
            let numbers = numbers(chunks, &tops);
            let all = tops.iter().zip(numbers);
            let all = all.filter(|&(&top, _)| Some(owner(chunks, top)) == runs.empty);
            owned.extend(all.map(|(_, number)| number));
        });
        let made = made.well();
        let image = made.image("a.tif");
        // Those that the query without heights owns, but for those whose crown the other has.
        let cells = &image.bands[0].1;
        let without = owned
            .iter()
            .filter(|number| !cells.contains(number))
            .count();
        let told = format!("{without} trees have no crown");
        let warned = warned(&made);
        assert!(empty.is_none() || without > 1 && warned.iter().any(|w| w.contains(&told)));
        assert!(runs.empty != Some(0) || without < owned.len(), "{without}");
        image
    };
    for empty in [0, 1] {
        let alone = image(&[1 - empty], None);
        let shown = |image: &Image| {
            let [west, north, res] = image.origin;
            let cells = (0..).zip(&image.bands[0].1);
            let cells = cells.filter(|&(_, &value)| value != NODATA);
            let cells = cells.map(|(at, _): (u64, _)| {
                let (row, col) = (at / image.size[0], at % image.size[0]);
                [west + col as f64 * res, north - row as f64 * res].map(f64::to_bits)
            });
            cells.collect::<BTreeSet<_>>()
        };
        let expected = shown(&alone);
        let overlap = |cell: &&[u64; 2]| {
            let [x, y] = cell.map(f64::from_bits);
            let [west, south] = boxes[empty];
            x > west && x < west + 24.0 && y > south + 1.0 && y < south + 17.0
        };
        assert!(expected.iter().filter(overlap).count() > 20);
        for order in [[0, 1], [1, 0]] {
            assert!(
                shown(&image(&order, Some(empty))) == expected,
                "{order:?}, {empty}"
            );
        }
    }
}

/// Of files that are run alone and of queries, which overlap, the raster of the run has in
/// each cell the first number that one of them has there, and none only where none has one:
/// that a file has no crown in a cell says nothing of the trees of another (ST-30, DM-32).
#[test]
fn a_crown_of_a_later_file_or_query_wins_over_none() {
    // Half of a square each, of which only the diagonal is in both; and two hills whose
    // boxes overlap, with a plain around the first that is too low for a crown.
    let half = |upper: bool| {
        let all = (0..441).map(|i| [i % 21, i / 21]);
        let of = all.filter(move |[x, y]| if upper { x + y >= 19 } else { x + y <= 20 });
        of.map(move |[x, y]| {
            let height = 300 + 40 * ((x * 7 + y * 3) % 11) + if upper { 100 } else { 0 };
            [100 * x + 25, 100 * y + 25, height]
        })
        .collect::<Vec<_>>()
    };
    let hill = |west: i32, centre: i32| {
        let all = (0..3600).map(|i| [i % 60, i / 60]);
        all.map(move |[x, y]| {
            let [x, y] = [west + 50 * x + 25, 50 * y + 25];
            let away = f64::from(x - centre).hypot(f64::from(y - 1500));
            [x, y, 100 + (1500.0 - 2.0 * away).max(0.0) as i32]
        })
        .collect::<Vec<_>>()
    };
    let files = [[half(false), half(true)], [hill(0, 700), hill(1000, 2700)]];
    let alone = json!({"independent_files": true});
    let circles = json!({"xcenter": [8.3, 13.1], "ycenter": [9.2, 11.4], "radius": [8, 8]});
    let boxes = json!({"xmin": [1.3, 7.2], "ymin": [2.4, 4.1], "xmax": [12.6, 19.7],
        "ymax": [14.8, 18.2]});
    for (points, way) in files.iter().flat_map(|files| FAR.map(|way| (files, way))) {
        for (catalog, reader) in [
            (&alone, &json!({})),
            (&json!({}), &circles),
            (&json!({}), &boxes),
        ] {
            let dir = Dir::new();
            let names: Vec<_> = (points.iter().enumerate())
                .map(|(i, points)| {
                    let name = dir.text(&format!("{i}.las"));
                    std::fs::write(&name, las(points, 0.01)).unwrap();
                    name
                })
                .collect();
            let mut stages = stages(json!(dir.text("all.tif")));
            let mut each = stages[2].clone();
            each["output"] = json!(dir.text("*_each.tif"));
            stages.as_array_mut().unwrap().push(each);
            let mut document: Value =
                serde_json::from_slice(&text(&names, catalog, &stages)).unwrap();
            let of_reader = document["pipeline"][1].as_object_mut().unwrap();
            of_reader.extend(reader.as_object().unwrap().clone());
            let mut runs = Runs::new(From::Points, &[], way);
            runs.finds = true;
            let made = runs.made(&document.to_string(), &dir).well();
            let each = made.files.keys().filter(|name| name.ends_with("_each.tif"));
            let each: Vec<_> = each.map(|name| made.image(name)).collect();
            assert_eq!(each.len(), 2);
            let all = made.image("all.tif");
            let [west, north, res] = all.origin;
            let mut later = 0;
            for (at, &value) in (0..).zip(&all.bands[0].1) {
                let x = west + ((at % all.size[0]) as f64 + 0.5) * res;
                let y = north - ((at / all.size[0]) as f64 + 0.5) * res;
                let shown = each.iter().map(|image| {
                    let [west, north, res] = image.origin;
                    let (col, row) = ((x - west) / res, (north - y) / res);
                    let [cols, rows] = image.size;
                    let inside = col > 0.0 && row > 0.0 && col < cols as f64 && row < rows as f64;
                    let at = || (row as u64 * cols + col as u64) as usize;
                    inside.then(|| image.bands[0].1[at()])
                });
                let shown: Vec<_> = shown.collect();
                let expected = shown.iter().flatten().find(|&&value| value != NODATA);
                assert!(
                    value == *expected.unwrap_or(&NODATA),
                    "{catalog} {reader}, {x} {y}: {value} of {shown:?}"
                );
                later += u32::from(shown[0] == Some(NODATA) && value != NODATA);
            }
            // Where the first wrote that it has none.
            assert!(later > 20 || catalog != &alone, "{later}");
        }
    }
}

/// Every file waits for the end of the run, so that a run that is stopped, whenever,
/// leaves what was there before. The signal comes at a step of the run ([`stopped_at`]) and
/// not after a time.
#[test]
fn an_interrupted_run_changes_no_file() {
    for output in ["a.tif", "*_a.tif", "a.vrt"] {
        let of = |at: u32| {
            let dir = Dir::new();
            let older = ["a.tif", "a.vrt", "west_1_a.tif"];
            for name in older {
                std::fs::write(dir.0.join(name), "before").unwrap();
            }
            let text = document(&json!({"chunk": 40}), &dir.text(output));
            let mut document: Value = serde_json::from_str(&text).unwrap();
            document["pipeline"]
                .as_array_mut()
                .unwrap()
                .insert(2, steps());
            let (made, steps) = stopped_at(at, &document.to_string(), &dir, WAYS[1]);
            let changed = made.files.values().any(|bytes| bytes != b"before");
            (made.ended.message, changed, dir.names() == older, steps)
        };
        let (message, changed, _, steps) = of(u32::MAX);
        assert!(message.is_none() && changed, "{output}: {message:?}");
        for at in (0..8).map(|part| steps * part / 8).chain([steps - 1]) {
            let (message, changed, are_older, _) = of(at);
            assert!(message.is_some(), "{output}: {at} of {steps}");
            assert!(!changed && are_older, "{output}: {at} of {steps}");
        }
    }
}

/// ST-38: in one chunk the crowns of the kernel, with the numbers of the features, on any
/// number of threads; in chunks next to no other cell, and a run says why there can be some.
#[test]
fn crowns_of_walkers_are_those_of_the_kernel() {
    let grid = grid_of(&document(&json!({}), "a.tif"));
    let tops = tops_of(bumps, &grid);
    let parameters = walker::Parameters {
        max_cr: MAX_CR,
        beta: 20.0,
        ..walker::Parameters::default()
    };
    let (rows, cols) = (grid.nrows(), grid.ncols());
    let places = (0..rows).flat_map(|row| (0..cols).map(move |col| Cell { row, col }));
    let values: Vec<f32> = places.map(|cell| bumps(grid.centre(cell))).collect();
    let cells = Cells::new(&values, cols as usize, rows as usize, NODATA).unwrap();
    let seeds = tops.iter().map(|&[x, y, height]| Seed {
        x,
        y,
        height,
        cell: grid.cell(x, y),
    });
    let seeds: Vec<_> = seeds.collect();
    let walked = walker::walk(&cells, [RES; 2], &seeds, &parameters, &never).unwrap();

    let run = |catalog: Value, way: Way| {
        let dir = Dir::new();
        let mut stages = stages(json!(dir.text("a.tif")));
        stages[2]["algoname"] = "random_walker".into();
        stages[2]["beta"] = 20.into();
        let text = String::from_utf8(text(&tiles(), &catalog, &stages)).unwrap();
        let mut of_tops = Vec::new();
        let made = Runs::new(From::Function(bumps), &tops, way)
            .with(&text, &dir, |chunks| of_tops = numbers(chunks, &tops))
            .well();
        let json: Value = serde_json::from_str(&to_json(&made.ended.results)).unwrap();
        assert_eq!(json[0]["random_walker"].as_array().unwrap().len(), 1);
        let told = warned(&made).into_iter().map(str::to_owned);
        let (told, image) = (told.collect::<Vec<_>>(), made.image("a.tif"));
        let of = |&label: &u32| match label {
            NONE => NODATA,
            label => of_tops[label as usize],
        };
        let expected: Vec<f32> = walked.labels.iter().map(of).collect();
        let pairs = image.bands[0].1.iter().zip(&expected);
        (pairs.filter(|(a, b)| a != b).count(), told)
    };
    assert!(walked.labels.iter().filter(|&&label| label != NONE).count() > 1000);
    for way in FAR {
        // One square over both files.
        let (others, told) = run(json!({"chunk": 1000}), way);
        assert_eq!((others, &told[..]), (0, &[][..]), "{way:?}");
    }
    let (others, _) = run(json!({"chunk": 33.3}), WAYS[2]);
    assert!(others * 200 < values.len(), "{others} of {}", values.len());
}

/// The key of lasR, and nothing for a stage that writes nothing.
#[test]
fn the_result_has_the_key_of_the_stage() {
    let tops = [[0.0; 3]; 0];
    let dir = Dir::new();
    let runs = Runs::new(From::Function(bumps), &tops, WAYS[0]);
    let made = runs
        .made(&document(&json!({}), &dir.text("a.tif")), &dir)
        .well();
    let json: Value = serde_json::from_str(&to_json(&made.ended.results)).unwrap();
    assert_eq!(json[0]["region_growing"].as_array().unwrap().len(), 1);
    let made = runs.made(&document(&json!({}), ""), &dir).well();
    assert!(made.ended.results.is_empty());
}

/// The tops that lasR found in a case, in the order of their numbers.
fn tops_of_lasr(case: &str) -> Vec<[f64; 3]> {
    let case = Manifest::load().case(case);
    let tops = std::fs::read_to_string(case.dir.join("tops.geojson.json")).unwrap();
    let tops: Value = serde_json::from_str(&tops).unwrap();
    let features = tops["features"].as_array().unwrap().iter();
    let mut tops: Vec<_> = features
        .map(|feature| {
            let place = &feature["geometry"]["coordinates"];
            let place = [0, 1, 2].map(|i| place[i].as_f64().unwrap());
            (feature["id"].as_u64().unwrap(), place)
        })
        .collect();
    tops.sort_by_key(|(id, _)| *id);
    tops.into_iter().map(|(_, place)| place).collect()
}

/// The document of a case, over the whole raster or in chunks.
fn of_case(id: &str, chunk: f64, dir: &Dir) -> String {
    let text = corpus::text(id, dir.0.to_str().unwrap());
    let mut document: Value = serde_json::from_str(&text).unwrap();
    document["pipeline"][0]["chunk"] = json!(chunk);
    document["processing"]["chunk"] = json!(chunk);
    document.to_string()
}

/// The cells that lasR wrote in a case.
fn cells_of_lasr(case: &str, file: &str) -> Vec<f32> {
    let cells = Manifest::load().case(case).dir.join(format!("{file}.f32"));
    let cells = std::fs::read(cells).unwrap();
    let (cells, _) = cells.as_chunks();
    cells.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

/// From lasR's tops the crowns are those of lasR in every cell, with its numbers.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_crowns_are_those_of_lasr() {
    for id in ["crowns_raster", "crowns_points", "crowns_parameters"] {
        let tops = tops_of_lasr(id);
        for way in FAR {
            let dir = Dir::new();
            let runs = Runs::new(From::Points, &tops, way);
            let made = runs.made(&of_case(id, 0.0, &dir), &dir).well();
            // The numbers too, since each tree has that of lasR here.
            assert!(
                made.image("crowns.tif").bands[0].1 == cells_of_lasr(id, "crowns.tif"),
                "{id}"
            );
        }
    }
}

/// Crowns in chunks of 50 and 100 m are those of one chunk (V388).
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_crowns_of_chunks_are_those_of_one() {
    for (id, file) in [
        ("crowns_raster", "crowns.tif"),
        ("crowns_points", "crowns.tif"),
        ("crowns_chunks", "crowns.tif"),
        ("crowns_megaplot", "crowns_megaplot.tif"),
    ] {
        let tops = tops_of_lasr(id);
        // Which top has each cell.
        let run = |chunk: f64, way| {
            let dir = Dir::new();
            let runs = Runs::new(From::Points, &tops, way);
            let mut back = BTreeMap::new();
            let made = runs.with(&of_case(id, chunk, &dir), &dir, |chunks| {
                let numbers = numbers(chunks, &tops).into_iter().enumerate();
                back = numbers.map(|(top, number)| (number as i32, top)).collect();
            });
            let cells = made.well().image(file).bands.remove(0).1.into_iter();
            let top = |value: f32| (value != NODATA).then(|| back[&(value as i32)]);
            cells.map(top).collect::<Vec<_>>()
        };
        let one = run(0.0, WAYS[0]);
        assert!(one.iter().flatten().count() > 5000);
        for chunk in [50.0, 100.0] {
            assert!(run(chunk, WAYS[3]) == one, "{id} {chunk}");
        }
    }
}

/// The exit of phase 4: where tops and crowns are both found in chunks of 50 and 100 m, on
/// any number of threads, the trees are as many as those of one chunk and have its places,
/// and each cell has the crown of the tree of the same place.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_trees_and_crowns_of_chunks_are_those_of_one() {
    for (id, file, trees, least) in [
        ("crowns_raster", "crowns.tif", 169, 5000),
        ("crowns_megaplot", "crowns_megaplot.tif", 947, 30_000),
    ] {
        // The places of the trees, and that of the tree of each cell.
        let run = |chunk: f64, way| {
            let dir = Dir::new();
            let mut runs = Runs::new(From::Points, &[], way);
            runs.finds = true;
            let made = runs.made(&of_case(id, chunk, &dir), &dir).well();
            let tops: Value = serde_json::from_slice(&made.files["tops.geojson"]).unwrap();
            let features = tops["features"].as_array().unwrap().iter();
            let of = |feature: &Value| {
                let place = feature["geometry"]["coordinates"].to_string();
                (feature["id"].as_i64().unwrap() as i32, place)
            };
            let of: BTreeMap<i32, String> = features.map(of).collect();
            assert_eq!(of.len(), trees, "{id} {chunk}");
            let cells = made.image(file).bands.remove(0).1.into_iter();
            let place = |value: f32| (value != NODATA).then(|| of[&(value as i32)].clone());
            let cells: Vec<_> = cells.map(place).collect();
            (of.into_values().collect::<BTreeSet<_>>(), cells)
        };
        let one = run(0.0, WAYS[0]);
        assert_eq!(one.0.len(), trees, "{id}");
        assert!(one.1.iter().flatten().count() > least, "{id}");
        for chunk in [50.0, 100.0] {
            for way in WAYS {
                let (places, cells) = run(chunk, way);
                assert!(places == one.0, "{id} {chunk} {way:?}: other trees");
                assert!(cells == one.1, "{id} {chunk} {way:?}: other crowns");
            }
        }
    }
}

/// The exit of phase 4: from the tops that are found here, the crowns are those of lasR,
/// matched by the places of their tops, in every cell on the one cloud, and on the other
/// but for those around the 7 tops that are not found here, since they have an equal height beside them (V380).
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_crowns_of_found_tops_are_those_of_lasr() {
    for (id, file, others) in [
        ("crowns_raster", "crowns.tif", 0),
        ("crowns_megaplot", "crowns_megaplot.tif", 205),
    ] {
        let dir = Dir::new();
        let mut runs = Runs::new(From::Points, &[], WAYS[1]);
        runs.finds = true;
        let made = runs.made(&of_case(id, 0.0, &dir), &dir).well();
        let (ours, lasr) = (made.image(file).bands.remove(0).1, cells_of_lasr(id, file));
        assert_eq!(ours.len(), lasr.len());
        // How many cells the crowns of the two share.
        let mut shared = BTreeMap::<(i32, i32), usize>::new();
        for (a, b) in lasr.iter().zip(&ours) {
            *shared.entry((*a as i32, *b as i32)).or_default() += 1;
        }
        // The crown of lasR whose top lies in the same place. Of a top that lasR leaves out of
        // its file (V383) that with which it shares the most.
        let id_and_place = |feature: &Value| {
            let place = &feature["geometry"]["coordinates"];
            let place = [0, 1].map(|axis| place[axis].as_f64().unwrap().to_bits());
            (place, feature["id"].as_i64().unwrap() as i32)
        };
        let all = |text: &[u8]| -> BTreeMap<[u64; 2], i32> {
            let read: Value = serde_json::from_slice(text).unwrap();
            let features = read["features"].as_array().unwrap().iter();
            features.map(id_and_place).collect()
        };
        let golden = Manifest::load().case(id).dir.join("tops.geojson.json");
        let named = all(&std::fs::read(golden).unwrap());
        let mut of = BTreeMap::from([(NODATA as i32, NODATA as i32)]);
        for (place, number) in all(&made.files["tops.geojson"]) {
            let unnamed = |(a, b): &(i32, i32)| {
                *b == number && *a != NODATA as i32 && !named.values().any(|id| id == a)
            };
            let most = shared.iter().filter(|(both, _)| unnamed(both));
            let most = most
                .max_by_key(|(_, count)| **count)
                .map(|(both, _)| both.0);
            if let Some(top) = named.get(&place).copied().or(most) {
                of.insert(number, top);
            }
        }
        let differs = lasr.iter().zip(&ours);
        let differs =
            differs.filter(|(a, b)| of.get(&(**b as i32)).is_none_or(|of| *of != **a as i32));
        let in_crowns = lasr.iter().filter(|&&value| value != NODATA).count();
        println!("{id}: {} of {in_crowns}", differs.clone().count());
        assert_eq!(differs.count(), others, "{id}");
    }
}
