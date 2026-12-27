//! The cases of the plan's P2b-1 row against the cells that lasR wrote.

use std::path::PathBuf;
use std::sync::Arc;

use lasrust_algo::MetricSet;
use lasrust_core::{BoundingBox, NODATA, ReadTiles};
use lasrust_engine::pipeline::{self, Operation, Pipeline};
use lasrust_engine::plan::{self, Buffer, Chunks, Cutting};
use lasrust_engine::raster::{FileCells, Store};
use lasrust_io::LocalFile;
use lasrust_io::las::{LasFile, Selection};
use serde_json::{Value, json};

use super::engine::{How, Points, Raster, Source, cells_of, merged, of_file};
use super::golden::{self, Case, Cells, Manifest};

/// A run of a case.
pub struct Run {
    pub case: Case,
    sources: Vec<Source>,
    /// Their stems and declared boxes.
    declared: Vec<plan::Source>,
    pub chunks: Chunks,
    raster: Raster,
    buffer: Buffer,
    independent: bool,
}

/// The document of a case, which writes to this directory.
pub fn text(id: &str, out: &str) -> String {
    let path = golden::path(&format!("tests/corpus/{id}.json"));
    let mut text = std::fs::read_to_string(path).unwrap();
    // Without what Windows puts before a canonical path.
    let quoted = |path: PathBuf| {
        let path = path.to_str().unwrap();
        let text = json!(path.strip_prefix(r"\\?\").unwrap_or(path)).to_string();
        text[1..text.len() - 1].to_owned()
    };
    text = text.replace("@OUT@", &quoted(out.into()));
    text = text.replace("@TESTDATA@", &quoted(golden::path("tests/data")));
    if text.contains("@DATA@") {
        let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
        text = text.replace("@DATA@", &quoted(data.into()));
    }
    text
}

fn document(id: &str) -> Pipeline {
    let text = text(id, "out");
    pipeline::read(text.as_bytes()).unwrap().pipeline
}

fn open(path: &std::path::Path, attributes: &[String]) -> (Points, plan::Source) {
    let file = LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap();
    let selected = file.select(&Selection::all());
    let cloud = file.read(0..file.point_count(), &selected).unwrap();
    let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
    let source = plan::Source {
        stem: path.file_stem().unwrap().to_str().unwrap().to_owned(),
        bounds: BoundingBox::new(xmin, ymin, xmax, ymax).unwrap(),
    };
    (Points::of(&cloud, attributes), source)
}

impl Run {
    pub fn of(id: &str) -> Self {
        let pipeline = document(id);
        let options = pipeline.catalog();
        let mut queries = &[][..];
        let mut raster = None;
        for stage in pipeline.stages() {
            assert!(stage.filter().is_empty(), "{id}: a filter");
            match stage.operation() {
                Operation::Reader(given) => queries = &given[..],
                Operation::Rasterize {
                    res,
                    window,
                    method,
                    ..
                } => {
                    let methods = method.names().iter().map(ToString::to_string).collect();
                    let raster_of = Raster {
                        res: *res,
                        window: *window,
                        methods,
                    };
                    let per_chunk = stage.output().unwrap();
                    let per_chunk = per_chunk.contains(['*', '{']) || per_chunk.ends_with("vrt");
                    raster = Some((raster_of, per_chunk));
                }
                other => panic!("{id}: {other:?}"),
            }
        }
        let (raster, per_chunk) = raster.unwrap();
        let mut attributes = MetricSet::parse(&raster.methods).unwrap().attributes();
        attributes.push("Z".into());
        let opened = options.files.iter().map(|location| {
            let lasrust_io::Location::Local(path) = location else {
                panic!("{location}")
            };
            open(&path.on_disk(), &attributes)
        });
        let (points, declared): (Vec<_>, Vec<_>) = opened.unzip();
        let buffer = if options.independent_files {
            Buffer::NONE
        } else {
            raster.buffer(options.buffer, !queries.is_empty(), per_chunk)
        };
        let cutting = Cutting {
            chunk: options.chunk,
            queries,
            noprocess: options.noprocess.as_deref(),
            buffer,
        };
        Self {
            case: Manifest::load().case(id),
            sources: points.into_iter().map(|points| vec![points]).collect(),
            chunks: Chunks::new(declared.clone(), &cutting).unwrap(),
            declared,
            raster,
            buffer,
            independent: options.independent_files,
        }
    }

    /// The raster in the chunks of the case, in two orders and by several
    /// threads, which give the same.
    pub fn merged(&self) -> Store {
        let how = How {
            independent: self.independent,
            ..How::default()
        };
        let store = merged(&self.chunks, &self.sources, &self.raster, &how);
        let how = How {
            order: (0..self.chunks.len()).rev().collect(),
            threads: 3,
            batch: 1000,
            ..how
        };
        let other = merged(&self.chunks, &self.sources, &self.raster, &how);
        super::engine::assert_same(&other, &store, &self.case.id);
        store
    }

    /// The raster of the points of all files as one chunk.
    fn in_one_chunk(self) -> Store {
        let bounds = self.chunks.bounds();
        let one = plan::Source {
            stem: "all".into(),
            bounds,
        };
        let chunks = Chunks::new(vec![one], &Cutting::default()).unwrap();
        let sources = [self.sources.into_iter().flatten().collect()];
        merged(&chunks, &sources, &self.raster, &How::default())
    }
}

/// What a raster holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// Columns and rows.
    pub size: [u64; 2],
    /// The west edge, the north edge and the resolution.
    pub origin: [f64; 3],
    /// The bands, by name, row by row.
    pub bands: Vec<(String, Vec<f32>)>,
}

impl Image {
    pub fn of(raster: &dyn ReadTiles) -> Self {
        let grid = raster.grid();
        let band = |band| (raster.band_name(band).to_owned(), cells_of(raster, band));
        Self {
            size: [u64::from(grid.ncols()), u64::from(grid.nrows())],
            origin: [grid.xmin(), grid.ymax(), grid.resolution()],
            bands: (0..raster.band_count()).map(band).collect(),
        }
    }
}

/// The cells and the grid of a raster that lasR wrote, but for the cells that a
/// deviation names, whose number is given for each band.
pub fn is_as_lasr(case: &Case, file: &str, found: &Image) -> Vec<usize> {
    let id = &case.id;
    let header = case.summary(file);
    let of = |key: &str| header[key].as_u64().unwrap();
    let [west, north, res] = found.origin;
    assert_eq!([of("width"), of("height")], found.size, "{id} {file}");
    assert_eq!(header["origin"], json!([west, north]), "{id} {file}");
    assert_eq!(header["resolution"][0], json!(res));
    let cells = case.dir.join(header["cells"].as_str().unwrap());
    let cells = std::fs::read(cells).unwrap();
    let cells: Vec<f32> = cells
        .chunks(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let bands: Vec<&Value> = header["bands"].as_array().unwrap().iter().collect();
    assert_eq!(bands.len(), found.bands.len(), "{id} {file}");
    let per_band = cells.chunks((found.size[0] * found.size[1]) as usize);
    let mut skipped = Vec::new();
    for ((golden, header), (band, found)) in per_band.zip(bands).zip(&found.bands) {
        let name = header["name"].as_str().unwrap();
        assert_eq!(name, band, "{id} {file}");
        let skips = match case.skipped_cells(file, name) {
            None => Vec::new(),
            Some(Cells::Some(cells)) => cells,
            Some(Cells::All) => panic!("{id} {file}: every cell differs"),
        };
        skipped.push(skips.len());
        let exact = ["max", "min", "count"].iter().any(|m| name.ends_with(m));
        let ncols = of("width");
        for (i, (&ours, &lasr)) in (0u64..).zip(found.iter().zip(golden)) {
            let at = [i / ncols, i % ncols];
            if skips.contains(&at) {
                continue;
            }
            let near = !exact
                && (ours == NODATA) == (lasr == NODATA)
                && (ours - lasr).abs() <= 1e-5 * lasr.abs();
            assert!(
                ours == lasr || near,
                "{id} {file} {name} {at:?}: {ours}, lasR {lasr}"
            );
        }
    }
    skipped
}

/// The merged raster of a case is lasR's, but for as many cells of each band as
/// deviations name; and, unless the case has queries, which are no parts of one,
/// it is that of a run in one chunk.
fn agrees(id: &str, file: &str, skipped: &[usize]) {
    let run = Run::of(id);
    let store = run.merged();
    assert_eq!(
        is_as_lasr(&run.case, file, &Image::of(&store)),
        skipped,
        "{id}"
    );
    if run.chunks.iter().all(|chunk| chunk.query().is_none()) {
        super::engine::assert_same(&store, &run.in_one_chunk(), id);
    } else {
        assert!(skipped.iter().all(|&n| n == 0), "{id}: nothing shows these");
    }
}

/// A case, its raster, and the number of cells of each band that a deviation names.
pub type Known = (&'static str, &'static str, &'static [usize]);

/// Those over the files of the repository.
pub const CASES: &[Known] = &[
    ("rasterize_l_shape", "l_shape.tif", &[1]),
    ("rasterize_l_shape_negative", "l_shape_negative.tif", &[2]),
    (
        "rasterize_l_shape_query_edge",
        "l_shape_query_edge.tif",
        &[0],
    ),
    ("rasterize_scales_chunks", "scales_count.tif", &[4]),
    ("rasterize_cell_lines_1m", "cell_lines_1m.tif", &[0, 0]),
    ("rasterize_cell_lines_7m", "cell_lines_7m.tif", &[4, 4]),
    ("rasterize_cell_lines_grid", "cell_lines_grid.tif", &[10]),
    ("rasterize_negative", "negative_1m.tif", &[0, 0]),
    ("rasterize_window_whole", "window_whole.tif", &[0]),
    ("rasterize_window_chunks", "window_chunks.tif", &[2]),
    ("rasterize_l_shape_window", "l_shape_window.tif", &[13]),
    (
        "rasterize_l_shape_window_chunks",
        "l_shape_window_chunks.tif",
        &[22],
    ),
    (
        "rasterize_l_shape_window_queries",
        "l_shape_window_queries.tif",
        &[0],
    ),
    (
        "rasterize_l_shape_window_whole",
        "l_shape_window_whole.tif",
        &[0],
    ),
    (
        "rasterize_l_shape_negative_window",
        "l_shape_negative_window.tif",
        &[14],
    ),
    (
        "rasterize_l_shape_negative_window_whole",
        "l_shape_negative_window_whole.tif",
        &[0],
    ),
];

/// Those over the files of `LASRUST_DATA`.
pub const LARGE_CASES: &[Known] = &[
    ("rasterize_circles_buffer", "megaplot_circles.tif", &[0]),
    ("rasterize_circles_buffer0", "megaplot_circles_b0.tif", &[0]),
    (
        "rasterize_circle_rim_streaming",
        "circle_rim.tif",
        &[0, 0, 0],
    ),
    ("rasterize_circle_edge", "megaplot_circle_edge.tif", &[0]),
    (
        "rasterize_circle_covering",
        "megaplot_circle_covering.tif",
        &[0],
    ),
    ("rasterize_bcts_max_1m", "bcts_max_1m.tif", &[16]),
    ("rasterize_grid_chunks", "bcts_grid_7m.tif", &[0, 0]),
    (
        "rasterize_grid_chunks_streaming",
        "bcts_grid_streaming.tif",
        &[311, 592],
    ),
];

#[test]
fn merged_rasters_are_those_of_lasr() {
    for (id, file, skipped) in CASES {
        agrees(id, file, skipped);
    }
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_merged_rasters_are_those_of_lasr() {
    for (id, file, skipped) in LARGE_CASES {
        agrees(id, file, skipped);
    }
}

/// The files of a case that writes one for each chunk: `file` gives the name of
/// that of a chunk.
fn files_agree(id: &str, file: impl Fn(&plan::Chunk) -> String) -> Vec<Store> {
    let run = Run::of(id);
    let grids = FileCells::new(run.buffer, run.raster.res, run.raster.window);
    let mut stores = Vec::new();
    for chunk in run.chunks.iter() {
        let store = of_file(&chunk, &run.chunks, &run.sources, &run.raster).unwrap();
        assert_eq!(grids.grid(&chunk).unwrap().as_ref(), Some(store.grid()));
        let skipped = is_as_lasr(&run.case, &file(&chunk), &Image::of(&store));
        assert!(skipped.iter().all(|&n| n == 0));
        stores.push(store);
    }
    assert_eq!(stores.len(), run.chunks.len());
    assert!(run.declared.len() <= stores.len());
    stores
}

#[test]
fn the_file_of_each_chunk_is_that_of_lasr() {
    let files = files_agree("rasterize_cell_lines_per_chunk", |chunk| {
        format!("{}_count.tif", chunk.name())
    });
    assert!(files.len() > 1);
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_file_of_each_chunk_is_that_of_lasr() {
    files_agree("rasterize_per_chunk", |c| format!("{}_max.tif", c.name()));
    files_agree("rasterize_tags", |chunk| {
        let core = chunk.core().bounds().unwrap();
        let centre = f64::midpoint(core.xmin(), core.xmax());
        format!("count_{centre:.0}_{:.0}.tif", core.ymin())
    });
    let tiles = files_agree("rasterize_vrt", |c| format!("{}_bcts_mean.tif", c.name()));
    // The mosaic: where files overlap the later one shows (IO-58).
    let case = Manifest::load().case("rasterize_vrt");
    let header = case.summary("bcts_mean.vrt");
    let golden = std::fs::read(case.dir.join(header["cells"].as_str().unwrap())).unwrap();
    let [ncols, nrows] = ["width", "height"].map(|k| header[k].as_u64().unwrap() as usize);
    let origin = [0, 1].map(|i| header["origin"][i].as_f64().unwrap());
    let mut mosaic = vec![NODATA; ncols * nrows];
    for tile in &tiles {
        let grid = tile.grid();
        let col = ((grid.xmin() - origin[0]) / grid.resolution()).round() as usize;
        let row = ((origin[1] - grid.ymax()) / grid.resolution()).round() as usize;
        for (i, value) in cells_of(tile, 0).into_iter().enumerate() {
            let (r, c) = (i / grid.ncols() as usize, i % grid.ncols() as usize);
            if value != NODATA {
                mosaic[(row + r) * ncols + col + c] = value;
            }
        }
    }
    for (ours, lasr) in mosaic.iter().zip(golden.chunks(4)) {
        let lasr = f32::from_le_bytes(lasr.try_into().unwrap());
        assert!((ours - lasr).abs() <= 1e-5 * lasr.abs(), "{ours} {lasr}");
    }
}

/// Tiles whose edges the cells do not divide, by file, by grid and in one chunk.
fn at_7_m(files: &[PathBuf], side: f64) {
    let (points, declared): (Vec<_>, Vec<_>) = std::thread::scope(|scope| {
        let open = |file: &PathBuf| {
            let file = file.clone();
            scope.spawn(move || open(&file, &["Z".into()]))
        };
        let opened: Vec<_> = files.iter().map(open).collect();
        opened.into_iter().map(|file| file.join().unwrap()).unzip()
    });
    let mut sources: Vec<Source> = points.into_iter().map(|p| vec![p]).collect();
    let raster = |methods: &[&str]| Raster::new(7.0, 7.0, methods);
    for raster in [
        raster(&["max", "min", "count"]),
        raster(&["z_mean", "z_max", "count"]),
    ] {
        let mut found = Vec::new();
        for chunk in [0.0, side] {
            let cutting = Cutting {
                chunk,
                buffer: raster.buffer(0.0, false, false),
                ..Cutting::default()
            };
            let chunks = Chunks::new(declared.clone(), &cutting).unwrap();
            assert!(chunks.len() >= 4);
            assert!(chunk == 0.0 || chunks.len() > 8);
            let how = How {
                threads: 4,
                batch: 500_000,
                ..How::default()
            };
            found.push((chunks.bounds(), merged(&chunks, &sources, &raster, &how)));
        }
        let one = plan::Source {
            stem: "all".into(),
            bounds: found[0].0,
        };
        let chunks = Chunks::new(vec![one], &Cutting::default()).unwrap();
        // The same points as those of one file, and back.
        let all = [sources.into_iter().flatten().collect()];
        let whole = merged(&chunks, &all, &raster, &How::default());
        let [all] = all;
        sources = all.into_iter().map(|points: Points| vec![points]).collect();
        for (_, store) in &found {
            super::engine::assert_same(store, &whole, "7 m");
        }
        assert!(cells_of(&whole, 0).iter().filter(|&&v| v != NODATA).count() > 1000);
    }
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_bcts_at_7_m() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    let files: Vec<_> = (1..5)
        .map(|i| data.join(format!("lasr/bcts/bcts_{i}.laz")))
        .collect();
    at_7_m(&files, 133.0);
}

/// Not on GitHub, which has not these tiles.
#[test]
#[ignore = "needs the benchmark tiles in the data directory LASRUST_DATA"]
fn large_fixtures_benchmark_tiles_at_7_m() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    let entries = std::fs::read_dir(data.join("benchmark")).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let mut files: Vec<_> = paths
        .filter(|p| p.extension().is_some_and(|e| e == "laz"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 4);
    at_7_m(&files, 333.0);
}
