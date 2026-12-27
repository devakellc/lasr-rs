//! The least of an engine for rasters: the points of each chunk, by the test of
//! the product, its cells, by the product, its values, by the metrics of the
//! product, and the store of the product, in which several threads merge the
//! chunks in an order that is given.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasrust_algo::{MetricSet, Sample};
use lasrust_core::flags::BUFFERED;
use lasrust_core::{
    Cell, Column, Grid, NODATA, PointCloud, ReadTiles, Scaling, Schema, SourcePlaces, TILE_CELLS,
    TILE_SIZE, Tile,
};
use lasrust_engine::output::{Claims, OutputFiles, OutputName, ScratchFile};
use lasrust_engine::pipeline::Query;
use lasrust_engine::plan::{Buffer, Chunk, Chunks, Need, Place};
use lasrust_engine::raster::{
    ChunkCells, Cloud, FileCells, Layout, Merge, MergedCells, Metrics, Patch, Store,
};

/// Points in one scale and offset, as their file stores them.
pub struct Points {
    pub scaling: [Scaling; 2],
    pub x: Vec<i32>,
    pub y: Vec<i32>,
    /// The attributes that metrics read, by name.
    pub values: BTreeMap<String, Vec<f64>>,
}

impl Points {
    /// Those of a cloud in the scale of its source.
    pub fn of(cloud: &PointCloud, attributes: &[String]) -> Self {
        let [x, y, _] = cloud.schema().coordinates();
        let read = |name: &String| {
            let id = cloud.schema().find(name).unwrap();
            let mut values = vec![0.0; cloud.len()];
            cloud.read_f64(id, 0, &mut values).unwrap();
            (name.clone(), values)
        };
        Self {
            scaling: [x, y],
            x: cloud.x().to_vec(),
            y: cloud.y().to_vec(),
            values: attributes.iter().map(read).collect(),
        }
    }
}

/// A source: points that may be in several scales, as those of several files
/// that are read as one.
pub type Source = Vec<Points>;

/// A `rasterize`.
#[derive(Clone, Debug)]
pub struct Raster {
    pub res: f64,
    pub window: f64,
    pub methods: Vec<String>,
}

impl Raster {
    pub fn new(res: f64, window: f64, methods: &[&str]) -> Self {
        Self {
            res,
            window,
            methods: methods.iter().map(ToString::to_string).collect(),
        }
    }

    /// FX-13.
    pub fn streams(&self) -> bool {
        let streams = |m: &String| ["max", "min", "count", "z_max", "z_min"].contains(&&m[..]);
        self.window <= self.res && self.methods.iter().all(streams)
    }

    /// The buffer that it needs (FX-15).
    pub fn need(&self, by_query: bool, per_chunk: bool) -> Option<Need> {
        let half = ((self.window - self.res) / 2.0).max(0.0);
        let more = if by_query || per_chunk { 0.0 } else { half };
        (!self.streams()).then_some(Need {
            distance: half + self.res + more,
            cell: self.res,
        })
    }

    pub fn buffer(&self, asked: f64, by_query: bool, per_chunk: bool) -> Buffer {
        Buffer::new(asked, self.need(by_query, per_chunk)).unwrap()
    }

    pub fn layout(&self, grid: Grid) -> Layout {
        let rule = |method: &String| match &method[method.rfind('_').map_or(0, |i| i + 1)..] {
            _ if !self.streams() => Merge::First,
            "max" => Merge::Max,
            "min" => Merge::Min,
            _ => Merge::Count,
        };
        Layout::new(grid, self.methods.iter().map(|m| (m.clone(), rule(m)))).unwrap()
    }
}

/// How a run goes.
#[derive(Clone, Debug, Default)]
pub struct How {
    /// The places of the chunks in the order in which they start; empty for
    /// their own.
    pub order: Vec<usize>,
    /// 0 for one.
    pub threads: usize,
    /// The points of a batch, where the metrics stream; 0 for the chunk.
    pub batch: usize,
    /// The memory of the store when it has a scratch file.
    pub limit: Option<u64>,
    pub independent: bool,
    /// Whether the product computes the values of the cells too, which then come
    /// from Z alone.
    pub product: bool,
}

/// A scratch file as the product makes it.
pub fn scratch() -> ScratchFile {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("raster.tif");
    let name = OutputName::new("test", path.to_str().unwrap()).unwrap();
    let output = Claims::new([]).unwrap().claim(&name, None).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    files.scratch(&output).unwrap()
}

/// A point that a chunk reads.
struct Kept<'a> {
    x: f64,
    y: f64,
    core: bool,
    of: &'a Points,
    index: usize,
}

fn read<'a>(chunk: &Chunk, sources: &'a [Source]) -> Vec<Kept<'a>> {
    let mut kept = Vec::new();
    let mut places = Vec::new();
    for source in chunk.sources() {
        for points in &sources[source.index] {
            let test = chunk.test(source.index, points.scaling);
            test.places(&points.x, &points.y, &mut places);
            for (index, place) in places.iter().enumerate() {
                if *place != Place::Dropped {
                    kept.push(Kept {
                        x: points.scaling[0].coordinate(points.x[index]),
                        y: points.scaling[1].coordinate(points.y[index]),
                        core: *place == Place::Core,
                        of: points,
                        index,
                    });
                }
            }
        }
    }
    kept
}

/// Whether a point lies in a query.
fn holds(query: &Query, x: f64, y: f64) -> bool {
    match *query {
        Query::Circle {
            x: cx,
            y: cy,
            radius,
        } => (cx - x).powi(2) + (cy - y).powi(2) <= radius * radius,
        Query::Rectangle(b) => {
            (b.xmin()..=b.xmax()).contains(&x) && (b.ymin()..=b.ymax()).contains(&y)
        }
    }
}

/// Whether a metric that streams takes a point of the buffer (DM-32): with queries, and of
/// those around the pieces of one, the piece in which the nearest place of the query lies.
fn takes(chunk: &Chunk, chunks: &Chunks, point: &Kept<'_>) -> bool {
    if chunk.query().is_none() || chunks.buffer().width() == 0.0 {
        return false;
    }
    let (Some(piece), Some(core)) = (chunk.piece(), chunk.core().bounds()) else {
        return true;
    };
    let whole = piece.whole;
    let x = point.x.clamp(whole.xmin(), whole.xmax());
    let y = point.y.clamp(whole.ymin(), whole.ymax());
    let is_beyond = (x, y) != (point.x, point.y);
    is_beyond
        && x >= core.xmin()
        && (x < core.xmax() || core.xmax() == whole.xmax())
        && y <= core.ymax()
        && (y > core.ymin() || core.ymin() == whole.ymin())
}

/// The merged raster of a run.
pub fn merged(chunks: &Chunks, sources: &[Source], raster: &Raster, how: &How) -> Store {
    let cells = MergedCells::new(chunks, raster.res, raster.window, how.independent).unwrap();
    let layout = raster.layout(*cells.grid());
    let layout = layout.of_queries(cells.tells_queries());
    let store = match how.limit {
        Some(limit) => Store::with_scratch(layout, limit, scratch()),
        None => Store::in_memory(layout),
    };
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..how.threads.max(1) {
            scope.spawn(|| {
                loop {
                    let turn = next.fetch_add(1, Ordering::Relaxed);
                    let place = how.order.get(turn).copied().unwrap_or(turn);
                    let Some(chunk) = chunks.get(place).filter(|_| turn < chunks.len()) else {
                        break;
                    };
                    let mut points = read(&chunk, sources);
                    let mut cells = cells.of(&chunk).unwrap();
                    if raster.streams() && how.product {
                        cells = cells.counted_once(chunks, &chunk, |_| true);
                    } else if raster.streams() && chunks.buffer().width() == 0.0 {
                        let mut before = chunks.iter().filter(|c| c.index() < chunk.index());
                        let earlier: Vec<Query> =
                            before.by_ref().filter_map(|c| c.query()).collect();
                        points.retain(|p| p.core && !earlier.iter().any(|q| holds(q, p.x, p.y)));
                    } else if raster.streams() {
                        points.retain(|point| point.core || takes(&chunk, chunks, point));
                    }
                    if how.product {
                        give_by_product(&store, &cells, &points, raster, how.batch);
                    } else {
                        give(&store, &cells, &points, raster, how.batch);
                    }
                }
            });
        }
    });
    store
}

/// The raster of the file of a chunk (DM-33), which goes by the files of the other chunks
/// of its run too (DM-29): with queries by those of the pieces of its own alone.
pub fn of_file(
    chunk: &Chunk,
    chunks: &Chunks,
    sources: &[Source],
    raster: &Raster,
) -> Option<Store> {
    let others = chunks.iter().filter(|other| {
        let is_beside = chunk.query().is_none() || other.index() == chunk.index();
        is_beside && other.place() != chunk.place()
    });
    let cells = FileCells::new(chunks.buffer(), raster.res, raster.window);
    let cells = cells.of(chunk, &others.collect::<Vec<_>>()).unwrap()?;
    let store = Store::in_memory(raster.layout(*cells.grid()));
    give(&store, &cells, &read(chunk, sources), raster, 0);
    Some(store)
}

/// Merges what the points of a chunk give to its cells.
fn give(store: &Store, cells: &ChunkCells, points: &[Kept<'_>], raster: &Raster, batch: usize) {
    let set = MetricSet::parse(&raster.methods).unwrap();
    let value = |point: &Kept<'_>, name: &str| point.of.values[name][point.index];
    if raster.streams() {
        let batch = if batch == 0 { usize::MAX } else { batch };
        for (number, points) in points.chunks(batch).enumerate() {
            let placed = || {
                points
                    .iter()
                    .filter_map(|p| Some((p, cells.cell(p.x, p.y)?)))
            };
            // The two forms of a patch in turn, when the block has every cell.
            let of_cells = Patch::of_cells(store.layout(), placed().map(|(_, c)| c).collect());
            let of_block = Patch::of_block(store.layout(), cells.block().clone());
            let mut patch = of_cells;
            if number % 2 == 1 && placed().all(|(_, c)| of_block.slot(c).is_some()) {
                patch = of_block;
            }
            for (point, cell) in placed() {
                let slot = patch.slot(cell).unwrap();
                for band in 0..raster.methods.len() {
                    patch.add(band, slot, value(point, "Z") as f32);
                }
            }
            store.merge(cells, &patch).unwrap();
        }
        return;
    }
    let mut patch = Patch::of_block(store.layout(), cells.block().clone());
    let mut of_slot: Vec<(usize, usize)> = Vec::new();
    for (i, point) in points.iter().enumerate() {
        if cells.has_window() {
            let met = cells.window(point.x, point.y).cells();
            of_slot.extend(met.map(|cell| (patch.slot(cell).unwrap(), i)));
        } else if let Some(cell) = cells.cell(point.x, point.y) {
            of_slot.extend(patch.slot(cell).map(|slot| (slot, i)));
        }
    }
    of_slot.sort_unstable();
    let mut sample = Sample::new();
    for of_cell in of_slot.chunk_by(|a, b| a.0 == b.0) {
        for (band, metric) in set.metrics().iter().enumerate() {
            sample.clear();
            let name = metric.operand().to_string();
            for &(_, i) in of_cell {
                sample.push(value(&points[i], &name));
            }
            patch.add(
                band,
                of_cell[0].0,
                sample.evaluate(metric.function()).unwrap(),
            );
        }
    }
    store.merge(cells, &patch).unwrap();
}

/// The points as a stage gets them, with the places that their sources give.
fn cloud(points: &[Kept<'_>]) -> PointCloud {
    let [one, quarter] = [1.0, 0.25].map(|scale| Scaling::new(scale, 0.0).unwrap());
    let z = |p: &Kept<'_>| quarter.stored(p.of.values["Z"][p.index]).unwrap();
    let columns = vec![
        // What a raster must not look at.
        Column::from(vec![0i32; points.len()]),
        Column::from(vec![0i32; points.len()]),
        Column::from(points.iter().map(z).collect::<Vec<i32>>()),
    ];
    let flag = |p: &Kept<'_>| if p.core { 0 } else { BUFFERED };
    let flags = points.iter().map(flag).collect();
    let schema = Schema::new(one, one, quarter);
    let mut cloud = PointCloud::from_columns(schema, columns, flags).unwrap();
    let parts: Vec<_> = points
        .chunk_by(|a, b| std::ptr::eq(a.of, b.of))
        .map(|part| {
            let x = part.iter().map(|p| p.of.x[p.index]).collect();
            let y = part.iter().map(|p| p.of.y[p.index]).collect();
            SourcePlaces::new(x, y, part[0].of.scaling)
        })
        .collect();
    cloud.set_source_places(Some(SourcePlaces::joined(&parts)));
    cloud
}

/// [`give`], by the product.
fn give_by_product(
    store: &Store,
    cells: &ChunkCells,
    points: &[Kept<'_>],
    raster: &Raster,
    batch: usize,
) {
    let set = MetricSet::parse(&raster.methods).unwrap();
    let metrics = Metrics::new(&raster.methods, set, raster.streams(), None);
    let batch = if batch == 0 || !raster.streams() {
        usize::MAX
    } else {
        batch
    };
    for points in points.chunks(batch) {
        let cloud = Cloud {
            points: &cloud(points),
            filter: None,
            metrics: &metrics,
            cells,
            layout: store.layout(),
        };
        let patches = if raster.streams() {
            cloud.streamed()
        } else {
            vec![cloud.whole(0, || Ok::<_, ()>(())).unwrap()]
        };
        for patch in patches {
            store.merge(cells, &patch).unwrap();
        }
    }
}

/// The cells of a band, row by row.
pub fn cells_of(raster: &dyn ReadTiles, band: usize) -> Vec<f32> {
    let grid = *raster.grid();
    let mut out = vec![NODATA; grid.ncells() as usize];
    let mut cells = vec![0.0; TILE_CELLS];
    for row in 0..grid.tile_rows() {
        for col in 0..grid.tile_cols() {
            let tile = Tile { row, col };
            if !raster.read_tile(band, tile, &mut cells).unwrap() {
                continue;
            }
            let [rows, cols] = grid.tile_extent(tile);
            for (row, line) in rows.zip(cells.chunks(TILE_SIZE as usize)) {
                for (col, value) in cols.clone().zip(line) {
                    out[grid.index(Cell { row, col }) as usize] = *value;
                }
            }
        }
    }
    out
}

/// Fails when two rasters differ in the bits of a cell.
pub fn assert_same(found: &dyn ReadTiles, expected: &dyn ReadTiles, what: &str) {
    assert_eq!(found.grid(), expected.grid(), "{what}");
    for band in 0..expected.band_count() {
        let (a, b) = (cells_of(found, band), cells_of(expected, band));
        let ncols = found.grid().ncols() as usize;
        for (i, (a, b)) in a.iter().zip(&b).enumerate() {
            let (name, row, col) = (found.band_name(band), i / ncols, i % ncols);
            assert!(
                a.to_bits() == b.to_bits(),
                "{what}: {name} in row {row}, column {col}: {a}, and {b} expected"
            );
        }
    }
}
